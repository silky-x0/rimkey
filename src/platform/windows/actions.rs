use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::channel;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession as Session,
    GlobalSystemMediaTransportControlsSessionManager as SessionManager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus as PlaybackStatus,
};
use windows::Win32::Foundation::MAX_PATH;
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::RemoteDesktop::*;
use windows::Win32::System::Shutdown::LockWorkStation;
use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows::Win32::System::Threading::CREATE_NO_WINDOW;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, SW_SHOWNORMAL};
use windows::core::{PWSTR, w};
use windows_future::IAsyncOperation;

use super::brightness::Brightness;
use super::input::{MASK_KEY, key, send_input};
use super::keys::{MODIFIERS, held_modifiers, is_down, up_with};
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
/// How long a player may take to tell its position after a seek.
const SEEK_TOLD: i64 = 2 * TICKS_PER_SECOND;
/// Seconds from 1601, where Windows starts to count, to 1970.
const UNIX_EPOCH_SECONDS: i64 = 11_644_473_600;
/// What one thread keeps between its jobs.
#[derive(Default)]
pub struct Worker {
    brightness: Brightness,
    last_seek: Option<Position>,
}

/// Where a player was at a time, both in Windows' ticks of 100 ns.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Position {
    position: i64,
    at: i64,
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
                let last = self.last_seek.take();
                let sought = limited(NO_PLAYER_ANSWER, move || seek(seconds, last))?;
                self.last_seek = Some(sought);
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
        Action::Screenshot => limited("The Snipping Tool does not answer", open_snipping_overlay)?,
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

/// Why Actions that `check_session` does not always allow must not run now.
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

/// Returns where the player is now.
fn seek(seconds: i32, last_seek: Option<Position>) -> Result<Position, String> {
    let player = player()?;
    let target = || {
        let timeline = player.GetTimelineProperties()?;
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        let now = UNIX_EPOCH_SECONDS * TICKS_PER_SECOND + (now.as_nanos() / 100) as i64;
        let info = player.GetPlaybackInfo()?;
        let playing = info.PlaybackStatus()? == PlaybackStatus::Playing;
        // A player that does not tell its rate gives no object.
        let rate = info.PlaybackRate().and_then(|rate| rate.Value());
        let told = Position {
            position: timeline.Position()?.Duration,
            at: timeline.LastUpdatedTime()?.UniversalTime,
        };
        let range = (
            timeline.MinSeekTime()?.Duration,
            timeline.MaxSeekTime()?.Duration,
        );
        let rate = if playing { rate.unwrap_or(1.0) } else { 0.0 };
        Ok::<_, windows::core::Error>(Position {
            position: seek_target(newest(told, last_seek, now), now, rate, seconds, range),
            at: now,
        })
    };
    let target = target().map_err(|_| PLAYER_REFUSED)?;
    answered(player.TryChangePlaybackPositionAsync(target.position))?;
    Ok(target)
}

/// A player tells its new position some time after a seek, and until then the old one.
fn newest(told: Position, last_seek: Option<Position>, now: i64) -> Position {
    last_seek
        .filter(|seek| seek.at > told.at && now - seek.at < SEEK_TOLD)
        .unwrap_or(told)
}

/// The time is in Windows' ticks of 100 ns.
fn seek_target(
    from: Position,
    now: i64,
    rate: f64,
    seconds: i32,
    (first, last): (i64, i64),
) -> i64 {
    let since = ((now - from.at).max(0) as f64 * rate) as i64;
    let target = from.position + since + i64::from(seconds) * TICKS_PER_SECOND;
    // A player that does not know its range reports an empty one.
    if last > first {
        target.clamp(first, last)
    } else {
        target.max(0)
    }
}

/// Presses keys together. The held Trigger Key would turn them into another shortcut, so it goes up
/// for that moment.
fn press(keys: &[VIRTUAL_KEY]) -> Result<(), String> {
    let by_keyboards = held_modifiers();
    let mut held = MODIFIERS.to_vec();
    held.retain(|modifier| is_down(modifier.0));
    let again = still_held(&held, &by_keyboards);
    let inputs: Vec<_> = chord(&held, &again, keys)
        .into_iter()
        .map(|(pressed, down)| key(pressed, down))
        .collect();
    let sent = send_input(&inputs);
    let released: Vec<_> = released_meanwhile(&again, &by_keyboards, &held_modifiers())
        .map(|modifier| key(modifier, false))
        .collect();
    if !released.is_empty() {
        send_input(&released);
    }
    if sent {
        Ok(())
    } else {
        Err("The window in front does not let Rimkey press keys".into())
    }
}

/// Which modifiers to put down again. Windows takes a key for held while another program's hook
/// still looks at its release, and that release would come before this press.
fn still_held(held: &[VIRTUAL_KEY], by_keyboards: &[VIRTUAL_KEY]) -> Vec<VIRTUAL_KEY> {
    let by_keyboards: Vec<_> = by_keyboards.iter().copied().flat_map(up_with).collect();
    let mut again = held.to_vec();
    again.retain(|modifier| by_keyboards.contains(modifier));
    again
}

/// Puts `held` up and `again` down after the keys. The mask keeps Alt and Win from opening a menu.
fn chord(
    held: &[VIRTUAL_KEY],
    again: &[VIRTUAL_KEY],
    keys: &[VIRTUAL_KEY],
) -> Vec<(VIRTUAL_KEY, bool)> {
    let mask = [(MASK_KEY, true), (MASK_KEY, false)];
    let mask = if held.is_empty() { &[][..] } else { &mask };
    let mut inputs = mask.to_vec();
    inputs.extend(held.iter().map(|&held| (held, false)));
    inputs.extend(keys.iter().map(|&pressed| (pressed, true)));
    inputs.extend(keys.iter().rev().map(|&pressed| (pressed, false)));
    inputs.extend(again.iter().map(|&held| (held, true)));
    inputs.extend(mask);
    inputs
}

/// Which of the modifiers that `press` put down again have been released by hand since. The input
/// thread repairs a release that it reads later than this.
fn released_meanwhile(
    pressed_again: &[VIRTUAL_KEY],
    before: &[VIRTUAL_KEY],
    now: &[VIRTUAL_KEY],
) -> impl Iterator<Item = VIRTUAL_KEY> {
    let released = |key: &&VIRTUAL_KEY| before.contains(key) && !now.contains(key);
    let up = before.iter().filter(released).copied().flat_map(up_with);
    up.filter(|key| pressed_again.contains(key) && !now.contains(key))
}

/// Snipping Tool copies the screen as it opens, so the Overlay must be off it.
fn wait_for_overlay_to_hide() {
    let deadline = Instant::now() + ANSWER_TIME / 4;
    // SAFETY: the name is static.
    unsafe {
        while FindWindowW(overlay::CLASS, None).is_ok() && Instant::now() < deadline {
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

/// By its full path, because Windows looks for a bare name in Rimkey's own folder first.
fn cmd() -> Result<PathBuf, String> {
    let mut folder = [0; MAX_PATH as usize];
    // SAFETY: takes only the buffer.
    let length = unsafe { GetSystemDirectoryW(Some(&mut folder)) } as usize;
    match folder.get(..length) {
        Some(folder) if length > 0 => Ok(Path::new(&OsString::from_wide(folder)).join("cmd.exe")),
        _ => Err("Cannot find the folder of cmd".into()),
    }
}

fn run_command(name: String, command: &str, events: Events) -> Result<(), String> {
    let mut child = Command::new(cmd()?)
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
    fn commands_run_in_the_cmd_of_windows() {
        let cmd = cmd().unwrap();
        assert!(cmd.is_absolute() && cmd.exists(), "{cmd:?}");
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
        let target = |position, since, rate, seconds, last| {
            let from = Position {
                position,
                at: 7 * S,
            };
            seek_target(from, 7 * S + since, rate, seconds, (0, last))
        };
        assert_eq!(target(10 * S, 3 * S, 1.0, 5, 100 * S), 18 * S);
        assert_eq!(target(10 * S, 60 * S, 2.0, 5, 200 * S), 135 * S);
        assert_eq!(target(10 * S, 60 * S, 0.0, 5, 200 * S), 15 * S, "paused");
        assert_eq!(target(10 * S, 0, 1.0, -15, 100 * S), 0);
        assert_eq!(target(98 * S, 0, 1.0, 5, 100 * S), 100 * S);
        assert_eq!(target(98 * S, -S, 1.0, 5, 0), 103 * S);
    }

    #[test]
    fn a_seek_counts_from_the_one_before_until_the_player_tells() {
        const S: i64 = TICKS_PER_SECOND;
        let seek = Position {
            position: 50 * S,
            at: 20 * S,
        };
        let told = |at| Position {
            position: 10 * S,
            at,
        };
        let newest = |told, now| newest(told, Some(seek), now);
        assert_eq!(newest(told(3 * S), 20 * S + 1), seek);
        assert_eq!(newest(told(20 * S + 1), 21 * S), told(20 * S + 1));
        let never_told = told(3 * S);
        assert_eq!(newest(never_told, 20 * S + SEEK_TOLD), never_told);
    }

    #[test]
    fn a_chord_puts_held_modifiers_up_and_down_again() {
        let alone = [(VK_LWIN, true), (VK_LWIN, false)];
        assert_eq!(chord(&[], &[], &[VK_LWIN]), alone);
        let mask = [(MASK_KEY, true), (MASK_KEY, false)];
        let pressed = [
            (VK_LMENU, false),
            (VK_LWIN, true),
            (VK_D, true),
            (VK_D, false),
            (VK_LWIN, false),
            (VK_LMENU, true),
        ];
        let expected = [&mask[..], &pressed, &mask].concat();
        let alt = [VK_LMENU];
        assert_eq!(chord(&alt, &alt, &[VK_LWIN, VK_D]), expected);
    }

    #[test]
    fn only_modifiers_that_keyboards_hold_go_down_again() {
        assert_eq!(still_held(&[VK_LMENU], &[VK_LMENU]), [VK_LMENU]);
        assert!(still_held(&[VK_LMENU], &[]).is_empty(), "its release waits");
        assert!(still_held(&[], &[VK_LMENU]).is_empty(), "a hook took it");
        let alt_gr = [VK_RMENU, VK_LCONTROL];
        assert_eq!(still_held(&alt_gr, &[VK_RMENU]), alt_gr);
    }

    /// The steps of a release and of `press` in every order that threads can mix them. Other
    /// programs' hooks delay when Windows takes the key for released.
    #[test]
    fn no_order_of_a_release_and_a_chord_leaves_the_modifier_down() {
        #[derive(Clone, Default)]
        struct Run {
            steps: [usize; 3],
            // What Windows and the input thread take for held.
            down: Vec<VIRTUAL_KEY>,
            by_keyboards: Vec<VIRTUAL_KEY>,
            before: Vec<VIRTUAL_KEY>,
            held: Vec<VIRTUAL_KEY>,
            again: Vec<VIRTUAL_KEY>,
            sent: Vec<(VIRTUAL_KEY, bool)>,
        }
        const STEPS: [usize; 3] = [1, 3, 5];

        impl Run {
            fn send(&mut self, (key, down): (VIRTUAL_KEY, bool)) {
                self.down.retain(|&other| other != key);
                if down {
                    self.down.push(key);
                }
            }

            fn step(&mut self, thread: usize) {
                match (thread, self.steps[thread]) {
                    (0, _) => self.send((VK_LMENU, false)),
                    (1, 0) => self.by_keyboards.clear(),
                    (1, 1) => self.sent = self.down.iter().map(|&key| (key, false)).collect(),
                    (1, _) => {
                        for input in std::mem::take(&mut self.sent) {
                            self.send(input);
                        }
                    }
                    (_, 0) => self.before = self.by_keyboards.clone(),
                    (_, 1) => self.held = self.down.clone(),
                    (_, 2) => {
                        self.again = still_held(&self.held, &self.before);
                        for input in chord(&self.held, &self.again, &[VK_LWIN]) {
                            self.send(input);
                        }
                    }
                    (_, 3) => {
                        let up = released_meanwhile(&self.again, &self.before, &self.by_keyboards);
                        self.before = up.collect();
                    }
                    (_, _) => {
                        for key in std::mem::take(&mut self.before) {
                            self.send((key, false));
                        }
                    }
                }
                self.steps[thread] += 1;
            }
        }

        let mut runs = vec![Run {
            down: vec![VK_LMENU],
            by_keyboards: vec![VK_LMENU],
            ..Run::default()
        }];
        let mut ended = 0;
        while let Some(run) = runs.pop() {
            let threads = (0..3).filter(|&thread| run.steps[thread] < STEPS[thread]);
            let next = threads.map(|thread| {
                let mut next = run.clone();
                next.step(thread);
                next
            });
            let before = runs.len();
            runs.extend(next);
            if runs.len() == before {
                assert!(run.down.is_empty(), "{:?} stay down", run.down);
                ended += 1;
            }
        }
        assert_eq!(ended, 504);
    }

    #[test]
    fn a_modifier_released_during_a_chord_goes_up() {
        let released = |before: &[_], now: &[_]| {
            released_meanwhile(&[VK_LMENU, VK_LWIN], before, now).collect::<Vec<_>>()
        };
        assert_eq!(released(&[VK_LMENU], &[]), [VK_LMENU]);
        assert_eq!(released(&[VK_LMENU, VK_LWIN], &[VK_LWIN]), [VK_LMENU]);
        let alt_gr = [VK_RMENU, VK_LCONTROL];
        let released_alt_gr = |now| released_meanwhile(&alt_gr, &[VK_RMENU], now);
        assert!(released_alt_gr(&[]).eq(alt_gr));
        assert!(
            released_alt_gr(&[VK_LCONTROL]).eq([VK_RMENU]),
            "Ctrl is held"
        );
        assert!(released(&[], &[]).is_empty(), "another program holds them");
        assert!(
            released(&[VK_RSHIFT], &[]).is_empty(),
            "it was not pressed again"
        );
    }
}
