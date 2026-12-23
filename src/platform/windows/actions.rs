use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::mpsc::Sender;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession as Session,
    GlobalSystemMediaTransportControlsSessionManager as SessionManager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus as PlaybackStatus,
};
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::RemoteDesktop::*;
use windows::Win32::System::Shutdown::LockWorkStation;
use windows::Win32::System::Threading::CREATE_NO_WINDOW;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{PWSTR, w};
use windows_future::IAsyncOperation;

use super::brightness::Brightness;
use super::input::{MASK_KEY, key, send_input};
use super::keys::is_down;
use crate::config::Action;
use crate::engine::Level;
use crate::overlay::{Event, Status};
use crate::platform::Job;
use crate::platform::jobs::{self, Done, Events, report};

/// A command that fails later than this did start, so its exit status says little.
const START_TIME: Duration = Duration::from_secs(5);
const TICKS_PER_SECOND: i64 = 10_000_000;
/// Seconds from 1601, where Windows starts to count, to 1970.
const UNIX_EPOCH_SECONDS: i64 = 11_644_473_600;
const MODIFIERS: [VIRTUAL_KEY; 8] = [
    VK_LMENU,
    VK_RMENU,
    VK_LCONTROL,
    VK_RCONTROL,
    VK_LSHIFT,
    VK_RSHIFT,
    VK_LWIN,
    VK_RWIN,
];

/// Runs jobs in order on their own thread until the sender is dropped.
pub fn start(events: iced::futures::channel::mpsc::UnboundedSender<Event>) -> Sender<Job> {
    jobs::start(events, || {
        // SAFETY: takes no pointers. A failure shows up in the first call that needs COM.
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let mut brightness = Brightness::default();
        move |job, events: &Events| perform(job, events, &mut brightness)
    })
}

fn perform(job: Job, events: &Events, brightness: &mut Brightness) -> Done {
    let status = match job {
        Job::Adjust {
            level: Level::Volume,
            percent,
        } => change_volume(percent).map_err(audio_error)?,
        Job::Adjust {
            level: Level::Brightness,
            percent,
        } => Status::Level {
            level: Level::Brightness,
            percent: brightness.change(percent)?,
            muted: false,
        },
        Job::Seek { seconds } => {
            seek(seconds)?;
            Status::Seek { seconds }
        }
        Job::Run { name, action } => return act(name, action, events),
    };
    Ok(Some(status))
}

fn act(name: String, action: Action, events: &Events) -> Done {
    if !works_while_locked(&action) && is_locked() {
        return Err("Not while the screen is locked".into());
    }
    match action {
        Action::PlayPause => ask_player(Session::TryTogglePlayPauseAsync)?,
        Action::NextTrack => ask_player(Session::TrySkipNextAsync)?,
        Action::PreviousTrack => ask_player(Session::TrySkipPreviousAsync)?,
        Action::Mute => return toggle_mute().map(Some).map_err(audio_error),
        Action::MicMute => {
            let state = if toggle_mic_mute()? { "on" } else { "off" };
            return Ok(Some(Status::Ran(format!("{name}: {state}"))));
        }
        Action::EmptyWorkspace => press(&[VK_LCONTROL, VK_LWIN, VK_D])?,
        Action::Launcher => press(&[VK_LWIN])?,
        Action::LockScreen => {
            // SAFETY: takes no pointers.
            unsafe { LockWorkStation() }.map_err(|error| error.message())?;
        }
        Action::Screenshot => open_snipping_overlay()?,
        Action::Command { command } => run_command(name.clone(), &command, events.clone())?,
    }
    Ok(Some(Status::Ran(name)))
}

fn works_while_locked(action: &Action) -> bool {
    matches!(
        action,
        Action::PlayPause | Action::NextTrack | Action::PreviousTrack | Action::Mute
    )
}

fn is_locked() -> bool {
    let mut buffer = PWSTR::null();
    let mut size = 0;
    // SAFETY: for this question Windows returns a `WTSINFOEXW`, freed once it is read.
    unsafe {
        let asked = WTSQuerySessionInformationW(
            None,
            WTS_CURRENT_SESSION,
            WTSSessionInfoEx,
            &mut buffer,
            &mut size,
        );
        if asked.is_err() || (size as usize) < size_of::<WTSINFOEXW>() {
            return false;
        }
        let info = buffer.0.cast::<WTSINFOEXW>().read_unaligned();
        WTSFreeMemory(buffer.0.cast());
        info.Level == 1 && info.Data.WTSInfoExLevel1.SessionFlags == WTS_SESSIONSTATE_LOCK as i32
    }
}

fn endpoint(flow: EDataFlow) -> windows::core::Result<IAudioEndpointVolume> {
    // SAFETY: COM is set up on this thread.
    unsafe {
        let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        devices
            .GetDefaultAudioEndpoint(flow, eConsole)?
            .Activate(CLSCTX_ALL, None)
    }
}

fn change_volume(percent: i32) -> windows::core::Result<Status> {
    let speakers = endpoint(eRender)?;
    // SAFETY: the event context may be null.
    unsafe {
        let volume = speakers.GetMasterVolumeLevelScalar()? + percent as f32 / 100.0;
        speakers.SetMasterVolumeLevelScalar(volume.clamp(0.0, 1.0), std::ptr::null())?;
    }
    volume(&speakers)
}

fn toggle_mute() -> windows::core::Result<Status> {
    let speakers = endpoint(eRender)?;
    // SAFETY: the event context may be null.
    unsafe { speakers.SetMute(!speakers.GetMute()?.as_bool(), std::ptr::null())? };
    volume(&speakers)
}

fn volume(speakers: &IAudioEndpointVolume) -> windows::core::Result<Status> {
    // SAFETY: takes no pointers.
    unsafe {
        Ok(Status::Level {
            level: Level::Volume,
            percent: (speakers.GetMasterVolumeLevelScalar()? * 100.0).round() as u32,
            muted: speakers.GetMute()?.as_bool(),
        })
    }
}

fn toggle_mic_mute() -> Result<bool, String> {
    let toggle = || {
        let microphone = endpoint(eCapture)?;
        // SAFETY: the event context may be null.
        unsafe {
            let muted = !microphone.GetMute()?.as_bool();
            microphone.SetMute(muted, std::ptr::null())?;
            Ok(muted)
        }
    };
    toggle().map_err(|error: windows::core::Error| match error.code() {
        ERROR_NO_DEVICE => "No microphone found".into(),
        _ => format!("Microphone: {}", error.message()),
    })
}

/// What Windows answers when there is no default device.
const ERROR_NO_DEVICE: windows::core::HRESULT =
    windows::Win32::Foundation::ERROR_NOT_FOUND.to_hresult();

fn audio_error(error: windows::core::Error) -> String {
    match error.code() {
        ERROR_NO_DEVICE => "No speakers found".into(),
        _ => format!("Volume: {}", error.message()),
    }
}

/// The player Windows shows in its own media controls.
fn player() -> Result<Session, String> {
    SessionManager::RequestAsync()
        .and_then(|request| request.join())
        .and_then(|manager| manager.GetCurrentSession())
        .map_err(|_| "No player found".into())
}

fn ask_player(
    ask: fn(&Session) -> windows::core::Result<IAsyncOperation<bool>>,
) -> Result<(), String> {
    answered(ask(&player()?))
}

fn answered(asked: windows::core::Result<IAsyncOperation<bool>>) -> Result<(), String> {
    match asked.and_then(|answer| answer.join()) {
        Ok(true) => Ok(()),
        Ok(false) => Err("The player cannot do that".into()),
        Err(error) => Err(format!("The player failed: {}", error.message())),
    }
}

fn seek(seconds: i32) -> Result<(), String> {
    let player = player()?;
    let target = || {
        let timeline = player.GetTimelineProperties()?;
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        let now = UNIX_EPOCH_SECONDS * TICKS_PER_SECOND + (now.as_nanos() / 100) as i64;
        let info = player.GetPlaybackInfo()?;
        let playing = info.PlaybackStatus()? == PlaybackStatus::Playing;
        // Players report where they were at a time in the past.
        let since = if playing {
            now - timeline.LastUpdatedTime()?.UniversalTime
        } else {
            0
        };
        Ok::<_, windows::core::Error>(seek_target(
            timeline.Position()?.Duration,
            since,
            seconds,
            (
                timeline.MinSeekTime()?.Duration,
                timeline.MaxSeekTime()?.Duration,
            ),
        ))
    };
    let target = target().map_err(|error| format!("The player failed: {}", error.message()))?;
    answered(player.TryChangePlaybackPositionAsync(target))
}

/// Everything but `seconds` is in Windows' ticks of 100 ns.
fn seek_target(position: i64, since: i64, seconds: i32, (first, last): (i64, i64)) -> i64 {
    let target = position + since.max(0) + i64::from(seconds) * TICKS_PER_SECOND;
    // A player that does not know its range reports an empty one.
    if last > first {
        target.clamp(first, last)
    } else {
        target.max(0)
    }
}

/// Presses keys together. The held Trigger Key would turn them into another shortcut, so it goes up
/// for that moment. `State::key_event` repairs a release that falls in between.
fn press(keys: &[VIRTUAL_KEY]) -> Result<(), String> {
    let held: Vec<_> = MODIFIERS
        .into_iter()
        .filter(|modifier| is_down(modifier.0))
        .collect();
    let mask = [key(MASK_KEY, true), key(MASK_KEY, false)];
    let mut inputs = Vec::new();
    if !held.is_empty() {
        inputs.extend(mask);
    }
    inputs.extend(held.iter().map(|&held| key(held, false)));
    inputs.extend(keys.iter().map(|&pressed| key(pressed, true)));
    inputs.extend(keys.iter().rev().map(|&pressed| key(pressed, false)));
    inputs.extend(held.iter().map(|&held| key(held, true)));
    if !held.is_empty() {
        inputs.extend(mask);
    }
    if send_input(&inputs) {
        Ok(())
    } else {
        Err("The window in front does not let Rimkey press keys".into())
    }
}

fn open_snipping_overlay() -> Result<(), String> {
    // SAFETY: both strings are static.
    let result = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            w!("ms-screenclip:"),
            None,
            None,
            SW_SHOWNORMAL,
        )
    };
    // Windows returns an error up to 32 in place of a handle.
    if result.0 as usize > 32 {
        Ok(())
    } else {
        Err("Snipping Tool is not installed".into())
    }
}

fn run_command(name: String, command: &str, events: Events) -> Result<(), String> {
    let mut child = Command::new("cmd")
        // With /S only the outer quotes go, so the command keeps its own.
        .raw_arg(format!("/D /S /C \"{command}\""))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW.0)
        .spawn()
        .map_err(|error| format!("cmd: {error}"))?;
    let started = Instant::now();
    thread::spawn(move || {
        if let Ok(status) = child.wait()
            && !status.success()
            && started.elapsed() < START_TIME
        {
            report(&events, Err(format!("{name} failed ({status})")));
        }
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use iced::futures::StreamExt;
    use iced::futures::executor::block_on;

    fn statuses(command: &str) -> Vec<Status> {
        let (events, received) = iced::futures::channel::mpsc::unbounded();
        let jobs = start(events);
        let action = Action::Command {
            command: command.into(),
        };
        let name = "Mine".to_owned();
        jobs.send(Job::Run { name, action }).unwrap();
        drop(jobs);
        block_on(
            received
                .map(|event| match event {
                    Event::Status(status) => status,
                    _ => panic!("{event:?}"),
                })
                .collect(),
        )
    }

    #[test]
    fn a_command_that_fails_at_once_is_reported() {
        let mut statuses = statuses("exit 7");
        statuses.sort_by_key(|status| matches!(status, Status::Failed(_)));
        assert_eq!(
            statuses,
            [
                Status::Ran("Mine".into()),
                Status::Failed("Mine failed (exit code: 7)".into())
            ]
        );
    }

    #[test]
    fn a_command_keeps_its_quotes() {
        let path = std::env::temp_dir().join(format!("rimkey quotes {}.txt", std::process::id()));
        let command = format!("echo \"a & b\"> \"{}\"", path.display());
        assert_eq!(statuses(&command), [Status::Ran("Mine".into())]);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "\"a & b\"\r\n");
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn seeking_counts_from_where_the_player_is_now() {
        const S: i64 = TICKS_PER_SECOND;
        assert_eq!(seek_target(10 * S, 3 * S, 5, (0, 100 * S)), 18 * S);
        assert_eq!(seek_target(10 * S, 0, -15, (0, 100 * S)), 0);
        assert_eq!(seek_target(98 * S, 0, 5, (0, 100 * S)), 100 * S);
        assert_eq!(seek_target(98 * S, -S, 5, (0, 0)), 103 * S);
    }
}
