use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::mpsc::channel;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession as Session,
    GlobalSystemMediaTransportControlsSessionManager as SessionManager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus as PlaybackStatus,
};
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::RemoteDesktop::*;
use windows::Win32::System::Shutdown::LockWorkStation;
use windows::Win32::System::Threading::CREATE_NO_WINDOW;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, IsWindowVisible, SW_SHOWNORMAL};
use windows::core::{PWSTR, w};
use windows_future::IAsyncOperation;

use super::brightness::Brightness;
use super::input::{MASK_KEY, key, send_input};
use super::keys::is_down;
use crate::config::Action;
use crate::engine::Level;
use crate::overlay::{self, Status};
use crate::platform::Job;
use crate::platform::jobs::{ANSWER_TIME, Done, Events, check_session, report};

/// A command that fails later than this did start, so its exit status says little.
const START_TIME: Duration = Duration::from_secs(5);
const NO_SPEAKERS: &str = "No sound output found";
const NO_SOUND_ANSWER: &str = "The sound system does not answer";
const NO_PLAYER_ANSWER: &str = "The media player does not answer";
const PLAYER_REFUSED: &str = "The media player cannot do this now";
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

/// What one thread keeps between its jobs.
#[derive(Default)]
pub struct Worker {
    brightness: Brightness,
}

impl Worker {
    pub fn perform(&mut self, job: Job, events: &Events) -> Done {
        let status = match job {
            Job::Adjust {
                level: Level::Volume,
                percent,
            } => limited(NO_SOUND_ANSWER, move || change_volume(percent))?,
            Job::Adjust {
                level: Level::Brightness,
                percent,
            } => Status::Level {
                level: Level::Brightness,
                percent: self.brightness.change(percent)?,
                muted: false,
            },
            Job::Seek { seconds } => {
                limited(NO_PLAYER_ANSWER, move || seek(seconds))?;
                Status::Seek { seconds }
            }
            Job::Run { name, action } => return act(name, action, events),
        };
        Ok(Some(status))
    }
}

fn act(name: String, action: Action, events: &Events) -> Done {
    check_session(&action, why_not_usable)?;
    match action {
        Action::PlayPause => ask_player(Session::TryTogglePlayPauseAsync)?,
        Action::NextTrack => ask_player(Session::TrySkipNextAsync)?,
        Action::PreviousTrack => ask_player(Session::TrySkipPreviousAsync)?,
        Action::Mute => return limited(NO_SOUND_ANSWER, toggle_mute).map(Some),
        Action::MicMute => {
            let state = if limited(NO_SOUND_ANSWER, toggle_mic_mute)? {
                "Microphone muted"
            } else {
                "Microphone on"
            };
            return Ok(Some(Status::Ran(state.into())));
        }
        Action::EmptyWorkspace => press(&[VK_LCONTROL, VK_LWIN, VK_D])?,
        Action::Launcher => press(&[VK_LWIN])?,
        Action::LockScreen => {
            // SAFETY: takes no pointers.
            unsafe { LockWorkStation() }.map_err(|_| "Cannot lock the screen")?;
        }
        Action::Screenshot => limited("Cannot take the screenshot", open_snipping_overlay)?,
        Action::Command { command } => run_command(name.clone(), &command, events.clone())?,
    }
    Ok(Some(Status::Ran(name)))
}

/// Windows has no time limit for these calls, so one that hangs keeps a thread of its own.
fn limited<T: Send + 'static>(
    no_answer: &str,
    call: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let (done, answer) = channel();
    thread::spawn(move || {
        // SAFETY: takes no pointers. A failure shows up in the first call that needs COM.
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let _ = done.send(call());
    });
    answer
        .recv_timeout(ANSWER_TIME)
        .unwrap_or_else(|_| Err(no_answer.into()))
}

/// Why Actions that reach beyond sound and media must not run now.
fn why_not_usable() -> Result<Option<&'static str>, String> {
    let mut buffer = PWSTR::null();
    let mut size = 0;
    // SAFETY: for this question Windows returns a `WTSINFOEXW`, freed once it is read.
    let session = unsafe {
        let asked = WTSQuerySessionInformationW(
            None,
            WTS_CURRENT_SESSION,
            WTSSessionInfoEx,
            &mut buffer,
            &mut size,
        );
        let known = asked.is_ok() && size as usize >= size_of::<WTSINFOEXW>();
        let info = known.then(|| buffer.0.cast::<WTSINFOEXW>().read_unaligned());
        if !buffer.is_null() {
            WTSFreeMemory(buffer.0.cast());
        }
        info.filter(|info| info.Level == 1)
            .map(|info| info.Data.WTSInfoExLevel1)
    };
    let unknown = || "Cannot tell whether the screen is locked".to_owned();
    let session = session.ok_or_else(unknown)?;
    if session.SessionState != WTSActive {
        return Ok(Some("Another session is on the screen"));
    }
    match session.SessionFlags as u32 {
        WTS_SESSIONSTATE_UNLOCK => Ok(None),
        WTS_SESSIONSTATE_LOCK => Ok(Some("The screen is locked")),
        _ => Err(unknown()),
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

fn change_volume(percent: i32) -> Result<Status, String> {
    let change = || {
        let speakers = endpoint(eRender)?;
        // SAFETY: the event context may be null.
        unsafe {
            let volume = speakers.GetMasterVolumeLevelScalar()? + percent as f32 / 100.0;
            speakers.SetMasterVolumeLevelScalar(volume.clamp(0.0, 1.0), std::ptr::null())?;
        }
        volume(&speakers)
    };
    change().map_err(|_| NO_SPEAKERS.into())
}

fn toggle_mute() -> Result<Status, String> {
    let toggle = || {
        let speakers = endpoint(eRender)?;
        // SAFETY: the event context may be null.
        unsafe { speakers.SetMute(!speakers.GetMute()?.as_bool(), std::ptr::null())? };
        volume(&speakers)
    };
    toggle().map_err(|_| NO_SPEAKERS.into())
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
    toggle().map_err(|_: windows::core::Error| "No microphone found".into())
}

/// The player Windows shows in its own media controls.
fn player() -> Result<Session, String> {
    SessionManager::RequestAsync()
        .and_then(|request| request.join())
        .and_then(|manager| manager.GetCurrentSession())
        .map_err(|_| "Nothing is playing".into())
}

fn ask_player(
    ask: fn(&Session) -> windows::core::Result<IAsyncOperation<bool>>,
) -> Result<(), String> {
    limited(NO_PLAYER_ANSWER, move || answered(ask(&player()?)))
}

fn answered(asked: windows::core::Result<IAsyncOperation<bool>>) -> Result<(), String> {
    match asked.and_then(|answer| answer.join()) {
        Ok(true) => Ok(()),
        _ => Err(PLAYER_REFUSED.into()),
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
    let target = target().map_err(|_| PLAYER_REFUSED)?;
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

/// Snipping Tool copies the screen as it opens, so the Overlay must be off it.
fn wait_for_overlay_to_hide() {
    let deadline = Instant::now() + ANSWER_TIME / 4;
    // SAFETY: the name is static.
    unsafe {
        while let Ok(overlay) = FindWindowW(overlay::CLASS, None)
            && IsWindowVisible(overlay).as_bool()
            && Instant::now() < deadline
        {
            thread::sleep(Duration::from_millis(5));
        }
        // The next frame no longer has it.
        let _ = DwmFlush();
    }
}

fn open_snipping_overlay() -> Result<(), String> {
    wait_for_overlay_to_hide();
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
            let problem = match status.code() {
                Some(code) => format!("{name} failed with code {code}"),
                None => format!("{name} was stopped"),
            };
            report(&events, Err(problem));
        }
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use iced::futures::channel::mpsc::unbounded;
    use iced::futures::{StreamExt, executor::block_on};

    use super::*;
    use crate::overlay::Event;

    /// Every message after the start, once the command has ended.
    fn run(command: &str) -> Vec<Event> {
        let (events, received) = unbounded();
        run_command("Mine".into(), command, events).unwrap();
        block_on(received.collect())
    }

    #[test]
    fn a_command_that_fails_at_once_is_reported() {
        let events = run("exit 7");
        let [Event::Status(status)] = &events[..] else {
            panic!("{events:?}");
        };
        assert_eq!(*status, Status::Failed("Mine failed with code 7".into()));
    }

    #[test]
    fn a_command_keeps_its_quotes() {
        let path = std::env::temp_dir().join(format!("rimkey quotes {}.txt", std::process::id()));
        let command = format!("echo \"a & b\"> \"{}\"", path.display());
        assert!(run(&command).is_empty());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "\"a & b\"\r\n");
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn a_call_that_hangs_is_given_up() {
        let answer = limited("late", || {
            thread::sleep(ANSWER_TIME * 2);
            Ok(())
        });
        assert_eq!(answer, Err("late".into()));
        assert_eq!(limited("late", || Ok(1)), Ok(1));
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
