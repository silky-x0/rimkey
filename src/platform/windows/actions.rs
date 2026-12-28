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
use super::input::{LIFTED, MASK_KEY, OWN_INPUT, RESTORED, marked, send_input};
use super::keys::{MODIFIERS, is_down};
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
    let mut held = MODIFIERS.to_vec();
    held.retain(|modifier| is_down(modifier.0));
    let inputs: Vec<_> = chord(&held, keys)
        .into_iter()
        .map(|(pressed, down, mark)| marked(pressed, down, mark))
        .collect();
    if send_input(&inputs) {
        Ok(())
    } else {
        Err("The window in front does not let Rimkey press keys".into())
    }
}

/// Puts `held` up and down again after the keys. The input thread repairs a mismatch once
/// Windows has taken every key event before it. The mask keeps Alt and Win from opening a menu.
fn chord(held: &[VIRTUAL_KEY], keys: &[VIRTUAL_KEY]) -> Vec<(VIRTUAL_KEY, bool, usize)> {
    let mask = [(MASK_KEY, true, OWN_INPUT), (MASK_KEY, false, OWN_INPUT)];
    let mask = if held.is_empty() { &[][..] } else { &mask };
    let mut inputs = mask.to_vec();
    inputs.extend(held.iter().map(|&held| (held, false, LIFTED)));
    inputs.extend(keys.iter().map(|&pressed| (pressed, true, OWN_INPUT)));
    inputs.extend(
        keys.iter()
            .rev()
            .map(|&pressed| (pressed, false, OWN_INPUT)),
    );
    inputs.extend(held.iter().map(|&held| (held, true, RESTORED)));
    inputs.extend(mask);
    inputs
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
    use crate::platform::windows::keys::{Keys, up_with};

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
        let alone = [(VK_LWIN, true, OWN_INPUT), (VK_LWIN, false, OWN_INPUT)];
        assert_eq!(chord(&[], &[VK_LWIN]), alone);
        let mask = [(MASK_KEY, true, OWN_INPUT), (MASK_KEY, false, OWN_INPUT)];
        let pressed = [
            (VK_LMENU, false, LIFTED),
            (VK_LWIN, true, OWN_INPUT),
            (VK_D, true, OWN_INPUT),
            (VK_D, false, OWN_INPUT),
            (VK_LWIN, false, OWN_INPUT),
            (VK_LMENU, true, RESTORED),
        ];
        let expected = [&mask[..], &pressed, &mask].concat();
        assert_eq!(chord(&[VK_LMENU], &[VK_LWIN, VK_D]), expected);
    }

    /// Windows takes key events in the order they come, each once every program's hook has let it
    /// through, and the input thread reads them later in that order. A keyboard event comes at any
    /// point around one or two chords, and every order of the threads ends with the modifiers that
    /// the keyboard holds down and no others.
    #[test]
    fn no_order_of_a_key_event_and_a_chord_leaves_a_modifier_wrong() {
        const KEYBOARD: usize = 1;

        #[derive(Clone)]
        struct Run {
            queue: Vec<(VIRTUAL_KEY, bool, usize)>,
            taken: usize,
            read: usize,
            // What Windows takes for held, and what the keyboard holds.
            down: Vec<VIRTUAL_KEY>,
            holds: Vec<VIRTUAL_KEY>,
            keys: Keys,
            event: Option<(VIRTUAL_KEY, bool)>,
            chords_left: usize,
        }

        #[derive(PartialEq, Eq, Hash)]
        struct RunKey {
            queue: Vec<(u16, bool, usize)>,
            taken: usize,
            read: usize,
            down: Vec<u16>,
            holds: Vec<u16>,
            keys: Keys,
            event: Option<(u16, bool)>,
            chords_left: usize,
        }

        impl Run {
            fn set(keys: &mut Vec<VIRTUAL_KEY>, key: VIRTUAL_KEY, down: bool) {
                keys.retain(|&other| other != key);
                if down {
                    keys.push(key);
                }
            }

            /// The keyboard's AltGr comes with a Ctrl that the input thread does not read.
            fn with_alt_gr(key: VIRTUAL_KEY) -> Vec<VIRTUAL_KEY> {
                up_with(key).collect()
            }

            fn state_key(&self) -> RunKey {
                RunKey {
                    queue: self
                        .queue
                        .iter()
                        .map(|&(k, down, mark)| (k.0, down, mark))
                        .collect(),
                    taken: self.taken,
                    read: self.read,
                    down: self.down.iter().map(|k| k.0).collect(),
                    holds: self.holds.iter().map(|k| k.0).collect(),
                    keys: self.keys.clone(),
                    event: self.event.map(|(k, down)| (k.0, down)),
                    chords_left: self.chords_left,
                }
            }

            fn steps(&self) -> Vec<Run> {
                let mut next = Vec::new();
                if let Some((key, down)) = self.event {
                    let mut run = self.clone();
                    run.queue.push((key, down, KEYBOARD));
                    for key in Self::with_alt_gr(key) {
                        Self::set(&mut run.holds, key, down);
                    }
                    run.event = None;
                    next.push(run);
                }
                if self.chords_left > 0 {
                    let mut run = self.clone();
                    let mut held = MODIFIERS.to_vec();
                    held.retain(|modifier| run.down.contains(modifier));
                    run.queue.extend(chord(&held, &[VK_LWIN]));
                    run.chords_left -= 1;
                    next.push(run);
                }
                if self.taken < self.queue.len() {
                    let mut run = self.clone();
                    let (key, down, mark) = run.queue[run.taken];
                    let keys = if mark == KEYBOARD {
                        Self::with_alt_gr(key)
                    } else {
                        vec![key]
                    };
                    for key in keys {
                        Self::set(&mut run.down, key, down);
                    }
                    run.taken += 1;
                    next.push(run);
                }
                if self.read < self.taken {
                    let mut run = self.clone();
                    let (key, down, mark) = run.queue[run.read];
                    match mark {
                        RESTORED if down && run.keys.let_go(key.0) => {
                            run.queue.extend([
                                (key, false, OWN_INPUT),
                                (MASK_KEY, true, OWN_INPUT),
                                (MASK_KEY, false, OWN_INPUT),
                            ]);
                        }
                        OWN_INPUT if !down => {
                            if run.keys.holds(key.0) {
                                run.queue.extend([
                                    (key, true, RESTORED),
                                    (MASK_KEY, true, OWN_INPUT),
                                    (MASK_KEY, false, OWN_INPUT),
                                ]);
                            } else {
                                run.keys.record_released(key.0);
                            }
                        }
                        LIFTED | RESTORED | OWN_INPUT => {}
                        _ => {
                            let windows = &run.down;
                            let is_down = |key| windows.contains(&VIRTUAL_KEY(key));
                            run.keys.change(1, key.0, down, is_down);
                        }
                    }
                    run.read += 1;
                    assert!(run.queue.len() < 40, "{:?} repeats", run.queue);
                    next.push(run);
                }
                next
            }
        }

        let cases = [
            // (seen_by_keys, down_at_start, keyboard_event, chords)
            (&[VK_LMENU][..], &[VK_LMENU][..], Some((VK_LMENU, false)), 1),
            (&[], &[], Some((VK_LMENU, true)), 1),
            (&[VK_LWIN], &[VK_LWIN], Some((VK_LWIN, false)), 1),
            (&[], &[], Some((VK_LWIN, true)), 1),
            (&[VK_RMENU], &[VK_RMENU], Some((VK_RMENU, false)), 1),
            (&[], &[], Some((VK_RMENU, true)), 1),
            // Pressed while an elevated window had focus: Keys never saw the press.
            (&[], &[VK_LMENU], None, 1),
            (&[], &[VK_LMENU], Some((VK_LMENU, false)), 1),
            // Two back-to-back chords around a release never loop or leave Alt down.
            (&[VK_LMENU], &[VK_LMENU], Some((VK_LMENU, false)), 2),
        ];
        for (seen_keys, start, event, chords) in cases {
            let mut keys = Keys::default();
            for &key in seen_keys {
                keys.change(1, key.0, true, |_| true);
            }
            let holds: Vec<_> = start.iter().copied().flat_map(Run::with_alt_gr).collect();
            let mut seen = std::collections::HashSet::new();
            let mut runs = vec![Run {
                queue: Vec::new(),
                taken: 0,
                read: 0,
                down: holds.clone(),
                holds,
                keys,
                event,
                chords_left: chords,
            }];
            let mut ended = 0;
            while let Some(run) = runs.pop() {
                if !seen.insert(run.state_key()) {
                    continue;
                }
                let next = run.steps();
                if next.is_empty() {
                    let (mut down, mut holds) = (run.down.clone(), run.holds.clone());
                    down.sort_by_key(|key| key.0);
                    holds.sort_by_key(|key| key.0);
                    assert_eq!(
                        down, holds,
                        "{event:?} seen={seen_keys:?} start={start:?}: {:?}",
                        run.queue
                    );
                    ended += 1;
                }
                runs.extend(next);
            }
            assert!(ended > 0, "{ended}");
        }
    }
}
