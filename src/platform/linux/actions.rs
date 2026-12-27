use std::fs::File;
use std::io::{self, Read};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use super::poll;
use crate::config::Action;
use crate::daemon::CloseOnPanic;
use crate::engine::Level;
use crate::overlay::Status;
use crate::platform::Job;
use crate::platform::jobs::{ANSWER_TIME, Done, Events, NO_ANSWER, check_session, report};

const SPEAKERS: &str = "@DEFAULT_AUDIO_SINK@";
const MICROPHONE: &str = "@DEFAULT_AUDIO_SOURCE@";
const LAUNCHERS: [&[&str]; 3] = [
    &["rofi", "-show", "drun"],
    &["fuzzel"],
    &["wofi", "--show", "drun"],
];
/// A command that fails later than this did start, so its exit status says little.
const START_TIME: Duration = Duration::from_secs(5);
/// What a tool may print before it counts as broken. Well above what a pipe holds, which a long
/// list of programs from ps can pass.
const MAX_OUTPUT: usize = 256 * 1024;
/// How long the screen may take to lock.
const LOCK_TIME: Duration = Duration::from_secs(3);
/// How long grim may take to save a screenshot. It encodes a PNG, which for a large region on a
/// slow laptop takes longer than a tool that only answers.
const SAVE_TIME: Duration = Duration::from_secs(15);
/// Lockers that do not tell logind that the screen is locked.
const LOCKERS: [&str; 5] = ["hyprlock", "swaylock", "waylock", "gtklock", "i3lock"];
/// Wayland desktops that set LockedHint whenever they lock. Their own locker is the only one,
/// because neither Mutter nor KWin lets other programs lock the session.
const HINTING_DESKTOPS: [&str; 2] = ["gnome-shell", "kwin_wayland"];

/// What one thread keeps between its jobs.
#[derive(Default)]
pub struct Worker {
    brightness_carry: i64,
    selecting_region: Arc<AtomicBool>,
    launcher_open: Arc<AtomicBool>,
}

impl Worker {
    pub fn perform(&mut self, job: Job, events: &Events) -> Done {
        let status = match job {
            Job::Adjust {
                level: Level::Volume,
                percent,
            } => {
                // The limit would pull a louder volume down to it at once.
                if percent > 0
                    && let louder @ Status::Level { percent: 101.., .. } = volume()?
                {
                    return Ok(Some(louder));
                }
                let step = step(percent, "%");
                let limit: &[&str] = if percent > 0 { &["-l", "1.0"] } else { &[] };
                let args = [&["set-volume"], limit, &[SPEAKERS, &step]].concat();
                run("wpctl", &args, no_sound_output)?;
                volume()?
            }
            Job::Adjust {
                level: Level::Brightness,
                percent,
            } => brightness(percent, &mut self.brightness_carry)?,
            Job::Seek { seconds } => {
                media(&["position", &step(seconds, "")])?;
                Status::Seek { seconds }
            }
            Job::Run { name, action } => {
                return act(
                    name,
                    action,
                    events,
                    &self.selecting_region,
                    &self.launcher_open,
                );
            }
        };
        Ok(Some(status))
    }
}

fn act(
    name: String,
    action: Action,
    events: &Events,
    selecting: &Arc<AtomicBool>,
    launcher_open: &Arc<AtomicBool>,
) -> Done {
    check_session(&action, why_not_usable)?;
    match action {
        Action::PlayPause => media(&["play-pause"])?,
        Action::NextTrack => media(&["next"])?,
        Action::PreviousTrack => media(&["previous"])?,
        Action::Mute => {
            run("wpctl", &["set-mute", SPEAKERS, "toggle"], no_sound_output)?;
            return volume().map(Some);
        }
        Action::MicMute => {
            run("wpctl", &["set-mute", MICROPHONE, "toggle"], no_microphone)?;
            let answer = run("wpctl", &["get-volume", MICROPHONE], no_microphone)?;
            let (_, muted) = parse_volume(&answer).ok_or_else(|| no_microphone(&answer))?;
            let state = if muted {
                "Microphone muted"
            } else {
                "Microphone on"
            };
            return Ok(Some(Status::Ran(state.into())));
        }
        Action::EmptyWorkspace => empty_workspace()?,
        Action::LockScreen => {
            let events = events.clone();
            thread::spawn(move || {
                let _close = CloseOnPanic(events.clone());
                report(&events, lock_screen().map(|()| Some(Status::Ran(name))));
            });
            return Ok(None);
        }
        Action::Launcher => {
            // A launcher that is open already refuses a second copy at once.
            if launcher_open.swap(true, Ordering::SeqCst) {
                return Ok(None);
            }
            open_launcher(&name, events, launcher_open)?
        }
        Action::Command { command } => {
            let mut shell = Command::new("sh");
            shell.args(["-c", &command]);
            launch(
                shell,
                report_early_failure(name.clone(), events.clone(), None),
            )
            .map_err(|error| cannot_start("sh", &error))?;
        }
        Action::Screenshot => {
            // The selector that is open already takes this tap.
            if selecting.swap(true, Ordering::SeqCst) {
                return Ok(None);
            }
            let events = events.clone();
            let selecting = selecting.clone();
            thread::spawn(move || {
                let _close = CloseOnPanic(events.clone());
                let taken = screenshot(&selecting).map(|taken| taken.then_some(Status::Ran(name)));
                report(&events, taken);
            });
            return Ok(None);
        }
    }
    Ok(Some(Status::Ran(name)))
}

fn command_problem(name: &str, status: ExitStatus) -> String {
    match status.code() {
        Some(126) => format!("{name}: the command may not be run"),
        Some(127) => format!("{name}: command not found"),
        Some(code) => format!("{name} failed with code {code}"),
        None => format!("{name} was stopped"),
    }
}

/// Why Actions that `check_session` does not always allow must not run now. Another user may be at
/// the touchpad.
fn why_not_usable() -> Result<Option<&'static str>, String> {
    let session = session()?;
    if !session.contains(&"Active=yes".to_owned()) {
        return Ok(Some("Another session is on the screen"));
    }
    // Any hint is enough here.
    let locked = !session.contains(&"LockedHint=no".to_owned())
        || match hyprland_locked()? {
            Some(locked) => locked || is_running(&LOCKERS)?,
            None => {
                let running = running_programs()?;
                let runs = |programs: &[&str]| {
                    running.iter().any(|name| programs.contains(&name.as_str()))
                };
                let tells = session.contains(&"Type=wayland".to_owned()) && runs(&HINTING_DESKTOPS);
                if !tells && !runs(&LOCKERS) {
                    return Ok(Some(
                        "This desktop does not tell whether the screen is locked",
                    ));
                }
                runs(&LOCKERS)
            }
        };
    Ok(locked.then_some("The screen is locked"))
}

fn lock_state_unknown(_: &str) -> String {
    "Cannot tell whether the screen is locked".into()
}

fn session() -> Result<Vec<String>, String> {
    let properties = [
        "show-session",
        "auto",
        "-p",
        "Active",
        "-p",
        "LockedHint",
        "-p",
        "Type",
    ];
    let session = run("loginctl", &properties, lock_state_unknown)?;
    Ok(session.lines().map(Into::into).collect())
}

/// `None` without Hyprland.
fn hyprland_locked() -> Result<Option<bool>, String> {
    let Some(instance) = hyprland()? else {
        return Ok(None);
    };
    // It also succeeds when Hyprland does not know the request.
    match run("hyprctl", &["-i", &instance, "locked"], lock_state_unknown)?.as_str() {
        "true" => Ok(Some(true)),
        "false" => Ok(Some(false)),
        unknown => Err(lock_state_unknown(unknown)),
    }
}

/// The running Hyprland, even if Rimkey was not started by it. The one that started it, if any,
/// because another one may be on another seat.
fn hyprland() -> Result<Option<String>, String> {
    let listed = match run("hyprctl", &["instances"], |_| "Cannot ask Hyprland".into()) {
        Err(problem) if problem == not_installed("hyprctl") => return Ok(None),
        listed => listed?,
    };
    let mut instances = listed
        .lines()
        .filter_map(|line| line.strip_prefix("instance ")?.strip_suffix(':'));
    let own = std::env::var("HYPRLAND_INSTANCE_SIGNATURE").unwrap_or_default();
    let Some(first) = instances.next() else {
        return Ok(None);
    };
    if own.is_empty() {
        return Ok(Some(first.into()));
    }
    [first]
        .into_iter()
        .chain(instances)
        .find(|instance| *instance == own)
        .map(|instance| Some(instance.into()))
        .ok_or_else(|| "The Hyprland that started Rimkey has ended, restart Rimkey".into())
}

/// Whether this user runs one of `programs`.
fn is_running(programs: &[&str]) -> Result<bool, String> {
    Ok(running_programs()?
        .iter()
        .any(|name| programs.contains(&name.as_str())))
}

fn running_programs() -> Result<Vec<String>, String> {
    // SAFETY: the call has no requirements.
    let user = unsafe { libc::getuid() }.to_string();
    let running = run("ps", &["-U", &user, "-o", "comm="], |_| {
        "Cannot list the running programs".into()
    })?;
    Ok(running.lines().map(|name| name.trim().into()).collect())
}

/// The dispatchers are called in one way with a Lua config and in another with the classic one.
fn empty_workspace() -> Result<(), String> {
    let instance = hyprland()?.ok_or("Empty workspace works only on Hyprland")?;
    let problem = |_: &str| "Cannot switch the workspace".to_owned();
    let dispatch = |call: &[&str]| {
        let args = [&["-i", &instance, "dispatch"], call].concat();
        let answer = run("hyprctl", &args, problem)?;
        (answer == "ok")
            .then_some(())
            .ok_or_else(|| problem(&answer))
    };
    dispatch(&[r#"hl.dsp.focus({ workspace = "empty" })"#])
        .or_else(|_| dispatch(&["workspace", "empty"]))
}

fn media(args: &[&str]) -> Result<(), String> {
    run("playerctl", args, |printed| {
        if printed.contains("No players found") {
            "Nothing is playing".into()
        } else {
            "The media player cannot do this now".into()
        }
    })
    .map(drop)
}

fn no_sound_output(printed: &str) -> String {
    no_sound(printed, "No sound output found")
}

fn no_microphone(printed: &str) -> String {
    no_sound(printed, "No microphone found")
}

fn no_sound(printed: &str, missing: &str) -> String {
    if printed.contains("connect to PipeWire") {
        "The sound system is not running".into()
    } else {
        missing.into()
    }
}

fn volume() -> Result<Status, String> {
    let answer = run("wpctl", &["get-volume", SPEAKERS], no_sound_output)?;
    let (percent, muted) = parse_volume(&answer).ok_or_else(|| no_sound_output(&answer))?;
    Ok(Status::Level {
        level: Level::Volume,
        percent,
        muted,
    })
}

/// `Volume: 0.45 [MUTED]`
fn parse_volume(text: &str) -> Option<(u32, bool)> {
    let mut words = text.split_whitespace().skip(1);
    let volume: f32 = words.next()?.parse().ok()?;
    let muted = words.next() == Some("[MUTED]");
    Some(((volume * 100.0).round() as u32, muted))
}

fn brightness(percent: i32, carry: &mut i64) -> Result<Status, String> {
    let backlight = |args: &[&str]| {
        let problem = |printed: &str| {
            if printed.contains("ermission denied") {
                "Rimkey may not change the brightness".to_owned()
            } else {
                "This screen has no brightness control".to_owned()
            }
        };
        let args = [&["-c", "backlight", "-m"], args].concat();
        let answer = run("brightnessctl", &args, problem)?;
        parse_brightness(&answer).ok_or_else(|| problem(&answer))
    };
    let (now, max) = backlight(&["info"])?;
    let target = target_brightness(now, max, percent, carry);
    let (now, max) = backlight(&["set", &target.to_string()])?;
    Ok(Status::Level {
        level: Level::Brightness,
        percent: (now as f32 * 100.0 / max as f32).round() as u32,
        muted: false,
    })
}

/// `intel_backlight,backlight,500,50%,1000` gives 500 and 1000.
fn parse_brightness(text: &str) -> Option<(i64, i64)> {
    let mut fields = text.lines().next()?.split(',').skip(2);
    let now = fields.next()?.parse().ok()?;
    let max = fields.nth(1)?.parse().ok()?;
    (max > 0).then_some((now, max))
}

/// Stops at 1%, where the screen is still visible. `carry` keeps what is less than one hardware
/// step, in hundredths, so that a slow slide gets as far as a fast one.
fn target_brightness(now: i64, max: i64, percent: i32, carry: &mut i64) -> i64 {
    let hundredths = i64::from(percent) * max + *carry;
    *carry = hundredths % 100;
    let lowest = (max + 99) / 100;
    (now + hundredths / 100).clamp(lowest, max)
}

/// `5%+` or `5%-`
fn step(amount: i32, unit: &str) -> String {
    let sign = if amount < 0 { '-' } else { '+' };
    format!("{}{unit}{sign}", amount.unsigned_abs())
}

/// Fails unless the screen really gets locked: an idle daemon may have no command for it, and a
/// locker may start and then give up.
fn lock_screen() -> Result<(), String> {
    let hinted = || session().map(|session| session.contains(&"LockedHint=yes".to_owned()));
    let hyprland = hyprland_locked();
    if hyprland == Ok(Some(true)) || hyprland == Ok(None) && is_running(&LOCKERS) == Ok(true) {
        return Ok(());
    }
    // One that is there already is out of date.
    let trust_hint = hyprland == Ok(None) && hinted() == Ok(false);
    let is_locked = || match hyprland_locked()? {
        Some(locked) => Ok(locked),
        None => Ok(trust_hint && hinted()?),
    };
    let lingers = || hyprland == Ok(None) && is_running(&["hyprlock"]) == Ok(true);

    let problem = |_: &str| "Cannot lock the screen".to_owned();
    if is_running(&["hypridle", "swayidle"]) == Ok(true)
        && run("loginctl", &["lock-session"], problem).is_ok()
        && wait_for_lock(is_locked, lingers).is_ok()
    {
        return Ok(());
    }
    launch(Command::new("hyprlock"), |_, _| {})
        .map_err(|error| cannot_start("hyprlock", &error))?;
    wait_for_lock(is_locked, lingers)
}

/// It must be seen locked twice, because a locker that gives up also runs for a moment. Without
/// Hyprland, a locker that still runs at the end of the time counts too, as it cannot say so itself.
fn wait_for_lock(
    is_locked: impl Fn() -> Result<bool, String>,
    lingers: impl Fn() -> bool,
) -> Result<(), String> {
    let deadline = Instant::now() + LOCK_TIME;
    let mut was_locked = false;
    loop {
        let locked = is_locked();
        if was_locked && locked == Ok(true) {
            return Ok(());
        }
        was_locked = locked == Ok(true);
        if Instant::now() >= deadline {
            if lingers() {
                return Ok(());
            }
            return Err(locked.err().unwrap_or("The screen did not lock".into()));
        }
        thread::sleep(LOCK_TIME / 6);
    }
}

fn report_early_failure(
    name: String,
    events: Events,
    ignore_code: Option<i32>,
) -> impl FnOnce(ExitStatus, Duration) + Send + 'static {
    move |status, ran_for| {
        let ignored = ignore_code.is_some() && status.code() == ignore_code;
        if !status.success() && !ignored && ran_for < START_TIME {
            report(&events, Err(command_problem(&name, status)));
        }
    }
}

fn open_launcher(name: &str, events: &Events, open: &Arc<AtomicBool>) -> Result<(), String> {
    let closed = || open.store(false, Ordering::SeqCst);
    for launcher in LAUNCHERS {
        let mut command = Command::new(launcher[0]);
        command.args(&launcher[1..]);
        // wofi exits with 1 on Esc as well as on errors; rofi -show drun and fuzzel (since 1.7.0)
        // exit with 0.
        let ignore = (launcher[0] == "wofi").then_some(1);
        let ended = report_early_failure(name.to_owned(), events.clone(), ignore);
        let flag = open.clone();
        let ended = move |status: ExitStatus, ran_for: Duration| {
            flag.store(false, Ordering::SeqCst);
            ended(status, ran_for)
        };
        match launch(command, ended) {
            Ok(()) => return Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => {
                closed();
                return Err(cannot_start(launcher[0], &error));
            }
        }
    }
    closed();
    Err("rofi, fuzzel or wofi is not installed".into())
}

/// `false` if the user cancelled the selection.
fn screenshot(selecting: &AtomicBool) -> Result<bool, String> {
    let failed = |_: &str| "Cannot take the screenshot".to_owned();
    // The user takes as long as they like.
    let selected = finish(Command::new("slurp"), None, |printed| printed.into());
    selecting.store(false, Ordering::SeqCst);
    let region = match selected {
        Ok(region) => region,
        Err(problem) if problem.contains("cancelled") => return Ok(false),
        Err(problem) if problem == not_installed("slurp") => return Err(problem),
        Err(problem) => return Err(failed(&problem)),
    };
    let folder = dirs::picture_dir()
        .ok_or("No Pictures folder is set")?
        .join("Screenshots");
    let time = run("date", &["+%Y-%m-%d_%H-%M-%S"], failed)?;
    let (path, image) =
        reserve(&folder, &time).map_err(|_| format!("Cannot save to {}", folder.display()))?;
    let mut grim = Command::new("grim");
    grim.args(["-g", &region]).arg(&path).stdin(Stdio::null());
    if let Err(problem) = finish(grim, Some(SAVE_TIME), failed) {
        let _ = std::fs::remove_file(&path);
        return Err(problem);
    }
    let mut copy = Command::new("wl-copy");
    copy.args(["--type", "image/png"]).stdin(image);
    finish(copy, Some(ANSWER_TIME), |_| {
        "Screenshot saved, but not copied".into()
    })?;
    Ok(true)
}

/// Creates the first free one of `name.png`, `name_2.png` and so on.
fn reserve(folder: &Path, name: &str) -> io::Result<(PathBuf, File)> {
    std::fs::create_dir_all(folder)?;
    let mut path = folder.join(format!("{name}.png"));
    let mut number = 1;
    loop {
        match File::options()
            .read(true)
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
        {
            Ok(file) => return Ok((path, file)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                number += 1;
                path = folder.join(format!("{name}_{number}.png"));
            }
            Err(error) => return Err(error),
        }
    }
}

/// Runs a tool that answers at once and returns what it printed. `explain` turns what a failed one
/// printed into plain words.
fn run(program: &str, args: &[&str], explain: impl Fn(&str) -> String) -> Result<String, String> {
    let mut command = Command::new(program);
    command.args(args).stdin(Stdio::null());
    finish(command, Some(ANSWER_TIME), explain)
}

/// Waits for the end of `command`, or kills it after `limit`.
fn finish(
    mut command: Command,
    limit: Option<Duration>,
    explain: impl Fn(&str) -> String,
) -> Result<String, String> {
    let program = command.get_program().to_string_lossy().into_owned();
    let deadline = limit.map(|limit| Instant::now() + limit);
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn()
        .map_err(|error| cannot_start(&program, &error))?;
    let mut pipes = [
        child.stdout.take().map(OwnedFd::from),
        child.stderr.take().map(OwnedFd::from),
    ]
    .map(|pipe| pipe.map(File::from));
    let mut output = [Vec::new(), Vec::new()];
    let ended = wait_until(&child, deadline, &mut pipes, &mut output);
    if !matches!(ended, Ok(true)) {
        // SAFETY: no memory is involved, and the child was not waited for, so its id is still its own.
        unsafe { libc::kill(-(child.id() as libc::pid_t), libc::SIGKILL) };
    }
    let status = child.wait();
    for (pipe, text) in pipes.iter_mut().zip(&mut output) {
        if let Some(pipe) = pipe {
            read_ready(pipe, text);
        }
    }
    if output.iter().map(Vec::len).sum::<usize>() > MAX_OUTPUT {
        eprintln!("{program} failed: it printed more than {MAX_OUTPUT} bytes");
        return Err(format!("{program} printed too much"));
    }
    let [printed, problems] = output.map(|text| String::from_utf8_lossy(&text).into_owned());
    if matches!(ended, Ok(true)) && status.is_ok_and(|status| status.success()) {
        return Ok(printed.trim().to_owned());
    }
    eprintln!("{program} failed: {}", (problems.clone() + &printed).trim());
    Err(match ended {
        Ok(false) => format!("{program} {NO_ANSWER}"),
        _ => explain(&(problems + &printed)),
    })
}

/// `false` if `child` still runs at the deadline, or has printed more than `MAX_OUTPUT`. Meanwhile
/// it reads `pipes` into `output`, so that a child that prints more than a pipe holds can go on. A
/// pipe that has ended becomes `None`.
fn wait_until(
    child: &Child,
    deadline: Option<Instant>,
    pipes: &mut [Option<File>; 2],
    output: &mut [Vec<u8>; 2],
) -> io::Result<bool> {
    // SAFETY: no pointers are passed, and the new descriptor has no other owner.
    let ended = unsafe {
        let fd = libc::syscall(libc::SYS_pidfd_open, child.id() as libc::pid_t, 0);
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        OwnedFd::from_raw_fd(fd as libc::c_int)
    };
    loop {
        if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
            return Ok(false);
        }
        let open = pipes.iter().flatten().map(AsRawFd::as_raw_fd);
        let fds: Vec<_> = [ended.as_raw_fd()].into_iter().chain(open).collect();
        let ready = poll(&fds, deadline)?;
        if ready.contains(&ended.as_raw_fd()) {
            return Ok(true);
        }
        if ready.is_empty() {
            return Ok(false);
        }
        for (pipe, text) in pipes.iter_mut().zip(output.iter_mut()) {
            if let Some(file) = pipe
                && ready.contains(&file.as_raw_fd())
                && !read_some(file, text)
            {
                *pipe = None;
            }
        }
        if output.iter().map(Vec::len).sum::<usize>() > MAX_OUTPUT {
            return Ok(false);
        }
    }
}

/// What an ended program left in its pipe. A child it left behind, like that of wl-copy, may keep
/// the pipe open.
fn read_ready(pipe: &mut File, text: &mut Vec<u8>) {
    while text.len() <= MAX_OUTPUT
        && poll(&[pipe.as_raw_fd()], Some(Instant::now())).is_ok_and(|ready| !ready.is_empty())
        && read_some(pipe, text)
    {}
}

/// `false` once the pipe has ended.
fn read_some(pipe: &mut File, text: &mut Vec<u8>) -> bool {
    let mut buffer = [0; 4096];
    match pipe.read(&mut buffer) {
        Ok(0) => false,
        Ok(read) => {
            text.extend(&buffer[..read]);
            true
        }
        Err(error) => error.kind() == io::ErrorKind::Interrupted,
    }
}

/// Starts a program that outlives Rimkey. `ended` gets its exit status and how long it ran.
fn launch(
    mut command: Command,
    ended: impl FnOnce(ExitStatus, Duration) + Send + 'static,
) -> io::Result<()> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .process_group(0)
        .spawn()?;
    let started = Instant::now();
    thread::spawn(move || {
        if let Ok(status) = child.wait() {
            ended(status, started.elapsed());
        }
    });
    Ok(())
}

fn cannot_start(program: &str, error: &io::Error) -> String {
    match error.kind() {
        io::ErrorKind::NotFound => not_installed(program),
        _ => format!("{program} cannot be started"),
    }
}

fn not_installed(program: &str) -> String {
    format!("{program} is not installed")
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use iced::futures::channel::mpsc::{UnboundedReceiver, unbounded};
    use iced::futures::{StreamExt, executor::block_on};

    use super::*;
    use crate::overlay::Event;
    use crate::platform::Actions;

    fn volume(percent: i32) -> Job {
        Job::Adjust {
            level: Level::Volume,
            percent,
        }
    }

    fn brightness(percent: i32) -> Job {
        Job::Adjust {
            level: Level::Brightness,
            percent,
        }
    }

    #[test]
    fn reads_the_answers_of_wpctl_and_brightnessctl() {
        assert_eq!(parse_volume("Volume: 0.45"), Some((45, false)));
        assert_eq!(parse_volume("Volume: 1.00 [MUTED]"), Some((100, true)));
        assert_eq!(parse_volume(""), None);
        assert_eq!(
            parse_brightness("intel_backlight,backlight,500,50%,1000"),
            Some((500, 1000))
        );
        assert_eq!(parse_brightness("x,backlight,0,0%,0"), None);
        assert_eq!(parse_brightness(""), None);
    }

    #[test]
    fn brightness_stays_visible_and_loses_no_distance() {
        let slide = |mut now, max, steps: &[i32]| {
            let mut carry = 0;
            for &percent in steps {
                now = target_brightness(now, max, percent, &mut carry);
            }
            now
        };
        assert_eq!(slide(50, 100, &[7]), 57);
        assert_eq!(slide(3, 100, &[-7]), 1);
        assert_eq!(slide(98, 100, &[7]), 100);
        assert_eq!(slide(0, 19200, &[-1]), 192);
        for max in [7, 15, 255, 937, 19393] {
            let (low, high) = (max / 5, max / 5 + 60 * max / 100);
            assert!((slide(low, max, &[1; 60]) - high).abs() <= 1, "{max} up");
            assert!((slide(high, max, &[-1; 60]) - low).abs() <= 1, "{max} down");
            assert_eq!(slide(low, max, &[1, -1].repeat(50)), low, "{max} still");
        }
    }

    #[test]
    fn steps_are_written_as_the_tools_expect() {
        assert_eq!(step(5, "%"), "5%+");
        assert_eq!(step(-5, "%"), "5%-");
        assert_eq!(step(-10, ""), "10-");
    }

    /// Runs the rest of the test in a process that finds only these programs. `None` outside it.
    fn with_programs(test: &str, programs: &[(&str, &str)]) -> Option<PathBuf> {
        const FOLDER: &str = "RIMKEY_TEST_PROGRAMS";
        if let Some(folder) = std::env::var_os(FOLDER) {
            let folder = PathBuf::from(folder);
            std::fs::write(folder.join("entered"), "").unwrap();
            return Some(folder);
        }
        let folder = std::env::temp_dir().join(format!("rimkey-{test}-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        for (name, script) in programs {
            let path = folder.join(name);
            std::fs::write(
                &path,
                format!("#!/bin/sh\ncd {}\n{script}\n", folder.display()),
            )
            .unwrap();
            std::fs::set_permissions(&path, PermissionsExt::from_mode(0o755)).unwrap();
        }
        let status = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                &format!("{}::{test}", module_path!().split_once("::").unwrap().1),
            ])
            .arg("--nocapture")
            .env(FOLDER, &folder)
            .env("PATH", &folder)
            .env("XDG_CONFIG_HOME", &folder)
            .env("HYPRLAND_INSTANCE_SIGNATURE", "test")
            .status()
            .unwrap();
        assert!(status.success() && folder.join("entered").exists());
        std::fs::remove_dir_all(folder).unwrap();
        None
    }

    const UNLOCKED: [(&str, &str); 3] = [
        ("loginctl", "echo Active=yes; echo LockedHint=no"),
        (
            "hyprctl",
            "[ $1 = instances ] && echo instance test: || { [ $3 = locked ] && echo false; }",
        ),
        ("ps", ""),
    ];

    struct Rig {
        actions: Actions,
        statuses: UnboundedReceiver<Event>,
    }

    impl Rig {
        fn new() -> Self {
            let (events, statuses) = unbounded();
            Self {
                actions: Actions::start(&events),
                statuses,
            }
        }

        fn send(&self, job: Job) {
            self.actions.run(job).unwrap();
        }

        fn run(&self, name: &str, action: Action) {
            let name = name.into();
            self.send(Job::Run { name, action });
        }

        fn status(&mut self) -> Status {
            match block_on(self.statuses.next()).unwrap() {
                Event::Status(status) => status,
                event => panic!("{event:?}"),
            }
        }

        /// Every status until the workers and the programs they started have ended.
        fn rest(self) -> Vec<Status> {
            drop(self.actions);
            let events: Vec<_> = block_on(self.statuses.collect());
            let status = |event| match event {
                Event::Status(status) => status,
                event => panic!("{event:?}"),
            };
            events.into_iter().map(status).collect()
        }
    }

    fn command(command: &str) -> Action {
        Action::Command {
            command: command.into(),
        }
    }

    fn failed(problem: &str) -> Status {
        Status::Failed(problem.into())
    }

    #[test]
    fn a_stuck_tool_is_killed_and_holds_up_no_other() {
        let programs = [
            // The child would keep a pipe open and must be killed too.
            (
                "playerctl",
                "echo $$ >> pids; /bin/sleep 60 & echo $! >> pids; wait",
            ),
            ("wpctl", "echo Volume: 0.40"),
            ("sh", "exec /bin/sh \"$@\""),
        ];
        let programs = [&programs[..], &UNLOCKED].concat();
        let test = "a_stuck_tool_is_killed_and_holds_up_no_other";
        let Some(folder) = with_programs(test, &programs) else {
            return;
        };
        let mut rig = Rig::new();
        let start = Instant::now();
        (0..5).for_each(|_| rig.run("Play", Action::PlayPause));
        rig.send(Job::Seek { seconds: 5 });
        rig.run("Slow", command("/bin/sleep 3; echo done > slow"));
        assert_eq!(rig.status(), Status::Ran("Slow".into()));
        rig.send(volume(1));
        assert!(matches!(rig.status(), Status::Level { percent: 40, .. }));
        let problem = "playerctl does not answer, dropped Play, seek";
        assert_eq!(rig.status(), failed(problem));
        assert!(start.elapsed() < ANSWER_TIME + Duration::from_secs(5));
        assert_eq!(rig.rest(), [], "the other taps must not come late");

        let pids = std::fs::read_to_string(folder.join("pids")).unwrap();
        assert_eq!(pids.lines().count(), 2);
        for pid in pids.lines() {
            // The orphan's new parent may take a moment to reap it.
            let state = || std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
            assert!(state().is_empty() || state().contains(") Z "), "{pid} runs");
        }
        assert!(folder.join("slow").exists(), "commands may take their time");
    }

    #[test]
    fn a_slow_job_drops_nothing_and_a_stuck_one_never_a_lock() {
        let slow = "/bin/sleep 0.8;";
        let loginctl =
            format!("[ -e stuck ] && /bin/sleep 60; {slow} echo Active=yes; echo LockedHint=no");
        let hyprctl = format!(
            "{slow} [ $1 = instances ] && echo instance test: || {{ [ -e locked ] && echo true || echo false; }}"
        );
        let programs = [
            ("loginctl", loginctl.as_str()),
            ("hyprctl", &hyprctl),
            ("ps", ""),
            ("sh", ""),
            ("hyprlock", ": > locked"),
        ];
        let test = "a_slow_job_drops_nothing_and_a_stuck_one_never_a_lock";
        let Some(folder) = with_programs(test, &programs) else {
            return;
        };
        let mut rig = Rig::new();
        let start = Instant::now();
        rig.run("Apps", Action::Launcher);
        rig.run("Two", command("true"));
        let problem = "rofi, fuzzel or wofi is not installed";
        assert_eq!(rig.status(), failed(problem));
        assert!(start.elapsed() > ANSWER_TIME);
        assert_eq!(rig.status(), Status::Ran("Two".into()));

        std::fs::write(folder.join("stuck"), "").unwrap();
        rig.run("One", command("true"));
        rig.run("Two", command("true"));
        rig.run("Lock", Action::LockScreen);
        rig.run("Apps", Action::Launcher);
        let problem = "loginctl does not answer, dropped Two, Apps";
        assert_eq!(rig.status(), failed(problem));
        assert_eq!(rig.status(), Status::Ran("Lock".into()));
        assert_eq!(rig.rest(), []);
    }

    #[test]
    fn a_panic_in_a_worker_ends_the_overlay() {
        let Some(_) = with_programs("a_panic_in_a_worker_ends_the_overlay", &[]) else {
            return;
        };
        let mut rig = Rig::new();
        // Without a limit left, the thread that locks the screen cannot start.
        let none = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        // SAFETY: `none` outlives the call.
        assert_eq!(unsafe { libc::setrlimit(libc::RLIMIT_NPROC, &none) }, 0);
        if thread::Builder::new().spawn(|| ()).is_ok() {
            // Root has no such limit.
            return;
        }
        rig.run("Lock", Action::LockScreen);
        let start = Instant::now();
        while !matches!(rig.statuses.try_recv(), Err(error) if error.is_closed()) {
            assert!(start.elapsed() < Duration::from_secs(20), "still open");
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn jobs_for_one_tool_never_overlap() {
        let log = "echo start >> calls; /bin/sleep 0.1; echo end >> calls;";
        let wpctl = format!("{log} echo Volume: 0.40");
        let programs = [("wpctl", wpctl.as_str()), ("playerctl", log)];
        let programs = [&programs[..], &UNLOCKED].concat();
        let Some(folder) = with_programs("jobs_for_one_tool_never_overlap", &programs) else {
            return;
        };
        let run = |action| Job::Run {
            name: "Tap".into(),
            action,
        };
        for jobs in [
            [volume(-1), run(Action::Mute), run(Action::MicMute)],
            [
                Job::Seek { seconds: 5 },
                run(Action::PlayPause),
                run(Action::NextTrack),
            ],
        ] {
            let rig = Rig::new();
            jobs.into_iter().for_each(|job| rig.send(job));
            assert_eq!(rig.rest().len(), 3);
        }
        let calls = std::fs::read_to_string(folder.join("calls")).unwrap();
        assert_eq!(calls, "start\nend\n".repeat(9));
    }

    #[test]
    fn a_slow_brightness_slide_adds_up() {
        let programs = [(
            "brightnessctl",
            "[ $4 = set ] && echo $5 > now; read now < now; echo x,backlight,$now,0%,7",
        )];
        let Some(folder) = with_programs("a_slow_brightness_slide_adds_up", &programs) else {
            return;
        };
        std::fs::write(folder.join("now"), "3\n").unwrap();
        let mut rig = Rig::new();
        for _ in 0..15 {
            rig.send(brightness(1));
            rig.status();
        }
        assert_eq!(std::fs::read_to_string(folder.join("now")).unwrap(), "4\n");
    }

    #[test]
    fn an_empty_workspace_needs_hyprland_with_either_config() {
        let programs = [
            ("loginctl", "echo Active=yes; echo LockedHint=no; echo Type=wayland"),
            ("ps", "echo gnome-shell"),
            (
                "hyprctl",
                "[ $1 = instances ] && { echo \"$instances\"; exit; }
                 [ $3 = locked ] && { echo false; exit; }
                 shift 3; echo \"$@\" >> calls
                 case $config$1 in luahl.*|classicworkspace) echo ok;; *) echo Invalid; exit $code;; esac",
            ),
        ];
        let test = "an_empty_workspace_needs_hyprland_with_either_config";
        let Some(folder) = with_programs(test, &programs) else {
            return;
        };
        let lua = "hl.dsp.focus({ workspace = \"empty\" })\n";
        let both = format!("{lua}workspace empty\n");
        let done = Status::Ran("Tap".into());
        let none = failed("Empty workspace works only on Hyprland");
        for (instances, config, code, status, called) in [
            ("instance test:", "lua", "7", &done, lua),
            ("instance test:", "classic", "0", &done, &both),
            ("instance test:", "classic", "1", &done, &both),
            (
                "instance test:",
                "broken",
                "1",
                &failed("Cannot switch the workspace"),
                &both,
            ),
            ("", "lua", "7", &none, ""),
        ] {
            let calls = folder.join("calls");
            std::fs::write(&calls, "").unwrap();
            let script = std::fs::read_to_string(folder.join("hyprctl")).unwrap();
            let settings =
                format!("#!/bin/sh\ninstances='{instances}' config={config} code={code}\n");
            std::fs::write(folder.join("hyprctl"), settings + &script).unwrap();
            let mut rig = Rig::new();
            rig.run("Tap", Action::EmptyWorkspace);
            assert_eq!(rig.status(), *status, "{config}");
            assert_eq!(std::fs::read_to_string(&calls).unwrap(), called);
            std::fs::write(folder.join("hyprctl"), script).unwrap();
        }
        std::fs::remove_file(folder.join("hyprctl")).unwrap();
        let mut rig = Rig::new();
        rig.run("Tap", Action::EmptyWorkspace);
        assert_eq!(rig.status(), none);
    }

    #[test]
    fn a_locked_or_inactive_session_allows_only_sound_and_media() {
        let programs = [
            (
                "loginctl",
                "[ $1 = lock-session ] && echo lock-session >> calls
                 read answer < session; echo \"$answer\" | /usr/bin/tr , '\\n'",
            ),
            (
                "hyprctl",
                "[ $1 = instances ] && { /bin/cat instances; exit; }
                 echo \"$@\" >> calls; read answer < hyprland; echo $answer",
            ),
            ("ps", "[ $1 = -U ] && /bin/cat programs"),
            ("hyprlock", "echo hyprlock >> calls"),
            ("sh", "echo sh >> calls"),
            ("slurp", "echo slurp >> calls; exit 1"),
            ("rofi", "echo rofi >> calls"),
            ("wpctl", "echo Volume: 0.40"),
            ("playerctl", ""),
        ];
        let test = "a_locked_or_inactive_session_allows_only_sound_and_media";
        let Some(folder) = with_programs(test, &programs) else {
            return;
        };
        let locked = "The screen is locked";
        let unknown = "Cannot tell whether the screen is locked";
        let unlocked = "Active=yes,LockedHint=no";
        let write = |name: &str, text: &str| {
            std::fs::write(folder.join(name), format!("{text}\n")).unwrap();
        };
        // The one in the environment, not the first one.
        write(
            "instances",
            "instance other:\n\tpid: 1\ninstance test:\n\tpid: 2",
        );
        for (session, hyprland, programs, problem) in [
            ("Active=yes,LockedHint=yes", "false", "", locked),
            (unlocked, "true", "", locked),
            (unlocked, "false", "bash\nswaylock", locked),
            (
                "Active=no,LockedHint=no",
                "false",
                "",
                "Another session is on the screen",
            ),
            ("", "false", "", "Another session is on the screen"),
            ("Active=yes", "false", "", locked),
            (unlocked, "unknown request", "", unknown),
            (unlocked, "", "", unknown),
        ] {
            write("session", session);
            write("hyprland", hyprland);
            write("programs", programs);
            let mut rig = Rig::new();
            for action in [
                command("true"),
                Action::Screenshot,
                Action::Launcher,
                Action::EmptyWorkspace,
                Action::MicMute,
            ] {
                rig.run("Tap", action.clone());
                assert_eq!(rig.status(), failed(problem), "{action:?} in {session}");
            }
            rig.run("Tap", Action::PlayPause);
            assert_eq!(rig.status(), Status::Ran("Tap".into()));
            rig.run("Tap", Action::Mute);
            assert!(matches!(rig.status(), Status::Level { .. }));
            assert_eq!(rig.rest(), []);
        }
        let calls = std::fs::read_to_string(folder.join("calls")).unwrap();
        assert!(
            calls.lines().all(|call| call == "-i test locked"),
            "{calls}"
        );

        write("calls", "");
        write("session", "Active=yes,LockedHint=no,Type=wayland");
        write("instances", "");
        write("programs", "gnome-shell\nswaylockish");
        let mut rig = Rig::new();
        rig.run("Tap", command("true"));
        assert_eq!(rig.status(), Status::Ran("Tap".into()));
        std::fs::remove_file(folder.join("loginctl")).unwrap();
        for action in [command("true"), Action::MicMute] {
            rig.run("Tap", action);
            assert_eq!(rig.status(), failed("loginctl is not installed"));
        }
        assert_eq!(rig.rest(), []);
    }

    #[test]
    fn a_desktop_that_does_not_tell_the_lock_state_allows_only_sound_and_media() {
        let programs = [
            (
                "loginctl",
                "read answer < session; echo \"$answer\" | /usr/bin/tr , '\\n'",
            ),
            (
                "hyprctl",
                "[ $1 = instances ] && { /bin/cat instances; exit; }; echo false",
            ),
            ("ps", "/bin/cat programs"),
            ("sh", ""),
            ("wpctl", "echo Volume: 0.40"),
            ("playerctl", ""),
        ];
        let test = "a_desktop_that_does_not_tell_the_lock_state_allows_only_sound_and_media";
        let Some(folder) = with_programs(test, &programs) else {
            return;
        };
        let write = |name: &str, text: &str| {
            std::fs::write(folder.join(name), format!("{text}\n")).unwrap();
        };
        let wayland = "Active=yes,LockedHint=no,Type=wayland";
        let unknown = failed("This desktop does not tell whether the screen is locked");
        let ended = failed("The Hyprland that started Rimkey has ended, restart Rimkey");
        let ran = Status::Ran("Tap".into());
        for (session, instances, programs, status) in [
            (wayland, "", "gnome-shell", &ran),
            (wayland, "", "kwin_wayland", &ran),
            (wayland, "", "sway\nswayidle", &unknown),
            (wayland, "", "niri", &unknown),
            (wayland, "", "gnome-shellish", &unknown),
            (
                "Active=yes,LockedHint=no,Type=x11",
                "",
                "gnome-shell",
                &unknown,
            ),
            ("Active=yes,LockedHint=no", "", "kwin_wayland", &unknown),
            (
                wayland,
                "",
                "sway\nswaylock",
                &failed("The screen is locked"),
            ),
            (wayland, "instance other:", "gnome-shell", &ended),
        ] {
            write("session", session);
            write("instances", instances);
            write("programs", programs);
            let mut rig = Rig::new();
            rig.run("Tap", command("true"));
            assert_eq!(
                rig.status(),
                *status,
                "{session} {programs:?} {instances:?}"
            );
            rig.run("Tap", Action::PlayPause);
            assert_eq!(rig.status(), ran);
            rig.run("Tap", Action::Mute);
            assert!(matches!(rig.status(), Status::Level { .. }));
            assert_eq!(rig.rest(), []);
        }
    }

    #[test]
    fn a_lock_counts_only_when_the_screen_is_locked() {
        let programs = [
            (
                "loginctl",
                "[ $1 = lock-session ] || { echo Active=yes; [ -e hint ] && echo LockedHint=yes || echo LockedHint=no; exit; }
                 echo asked >> calls; [ -e refuses ] && exit 1; [ -e has_command ] && : > locked; [ -e hints ] && : > hint; exit 0",
            ),
            (
                "hyprctl",
                "[ $1 = instances ] && { [ -e hyprland ] && echo instance test:; exit 0; }
                 [ -e too_old ] && { echo unknown request; exit; }
                 [ -e locked ] && echo true || echo false",
            ),
            (
                "ps",
                "[ -e idle_daemon ] && echo hypridle; [ -e runs ] && echo hyprlock; [ -e swaylocked ] && echo swaylock; exit 0",
            ),
            (
                "hyprlock",
                "echo hyprlock >> calls; : > runs
                 [ -e gives_up ] && { /bin/sleep 0.2; /bin/rm runs; exit 1; }
                 [ -e quits_later ] && { /bin/sleep 1; /bin/rm runs; exit 1; }; : > locked",
            ),
            ("sh", ""),
        ];
        let test = "a_lock_counts_only_when_the_screen_is_locked";
        let Some(folder) = with_programs(test, &programs) else {
            return;
        };
        let unknown = "Cannot tell whether the screen is locked";
        let gave_up = "The screen did not lock";
        for (files, problem, called) in [
            ("hyprland too_old", unknown, "hyprlock\n"),
            ("hyprland idle_daemon has_command", "", "asked\n"),
            ("hyprland idle_daemon", "", "asked\nhyprlock\n"),
            ("hyprland idle_daemon refuses", "", "asked\nhyprlock\n"),
            ("hyprland hint", "", "hyprlock\n"),
            ("hyprland gives_up", gave_up, "hyprlock\n"),
            ("hyprland locked", "", ""),
            ("", "", "hyprlock\n"),
            ("idle_daemon hints", "", "asked\n"),
            ("gives_up hint", gave_up, "hyprlock\n"),
            ("quits_later", gave_up, "hyprlock\n"),
            ("runs", "", ""),
            ("swaylocked", "", ""),
        ] {
            for file in files.split_whitespace().chain(["calls"]) {
                std::fs::write(folder.join(file), "").unwrap();
            }
            let mut rig = Rig::new();
            rig.run("Lock", Action::LockScreen);
            if files == "hyprland idle_daemon" {
                rig.run("Other", command("true"));
                assert_eq!(rig.status(), Status::Ran("Other".into()), "held up");
            }
            let expected = match problem {
                "" => Status::Ran("Lock".into()),
                _ => failed(problem),
            };
            assert_eq!(rig.status(), expected, "{files:?}");
            let calls = std::fs::read_to_string(folder.join("calls")).unwrap();
            assert_eq!(calls, called, "{files:?}");
            for file in std::fs::read_dir(&folder).unwrap().flatten() {
                let is_stand_in = file.metadata().unwrap().permissions().mode() & 0o100 != 0;
                if !is_stand_in && file.file_name() != "entered" {
                    std::fs::remove_file(file.path()).unwrap();
                }
            }
        }
    }

    #[test]
    fn raising_the_volume_stops_at_100_and_leaves_a_louder_one_alone() {
        let programs = [(
            "wpctl",
            "[ $1 = set-volume ] && echo \"$@\" >> calls; read now < now; echo Volume: $now",
        )];
        let test = "raising_the_volume_stops_at_100_and_leaves_a_louder_one_alone";
        let Some(folder) = with_programs(test, &programs) else {
            return;
        };
        let mut rig = Rig::new();
        for (now, change, call) in [
            ("1.20", 3, ""),
            ("1.20", -2, "set-volume @DEFAULT_AUDIO_SINK@ 2%-\n"),
            ("1.00", 3, "set-volume -l 1.0 @DEFAULT_AUDIO_SINK@ 3%+\n"),
        ] {
            std::fs::write(folder.join("now"), format!("{now}\n")).unwrap();
            std::fs::write(folder.join("calls"), "").unwrap();
            rig.send(volume(change));
            let level = |percent| Status::Level {
                level: Level::Volume,
                percent,
                muted: false,
            };
            let percent = if now == "1.20" { 120 } else { 100 };
            assert_eq!(rig.status(), level(percent));
            let calls = std::fs::read_to_string(folder.join("calls")).unwrap();
            assert_eq!(calls, call, "{change} at {now}");
        }
    }

    #[test]
    fn the_microphone_state_is_named_whatever_the_button_is_called() {
        let programs = [(
            "wpctl",
            "[ $1 = set-mute ] && { [ -e on ] && /bin/rm on || : > on; exit 0; }
             [ -e on ] && echo 'Volume: 0.94 [MUTED]' || echo Volume: 0.94",
        )];
        let programs = [&programs[..], &UNLOCKED].concat();
        let test = "the_microphone_state_is_named_whatever_the_button_is_called";
        let Some(_) = with_programs(test, &programs) else {
            return;
        };
        let mut rig = Rig::new();
        for state in ["Microphone muted", "Microphone on"] {
            rig.run("Mic", Action::MicMute);
            assert_eq!(rig.status(), Status::Ran(state.into()));
        }
    }

    #[test]
    fn screenshots_in_the_same_second_are_all_kept() {
        let programs = [
            ("slurp", "echo 0,0 10x10"),
            ("date", "echo now"),
            ("grim", "echo shot $$ > \"$3\""),
            (
                "wl-copy",
                "/bin/cat >> copied; /bin/sleep 60 & echo $! >> pids",
            ),
        ];
        let programs = [&programs[..], &UNLOCKED].concat();
        let test = "screenshots_in_the_same_second_are_all_kept";
        let Some(folder) = with_programs(test, &programs) else {
            return;
        };
        let pictures = format!("XDG_PICTURES_DIR=\"{}\"\n", folder.join("pics").display());
        std::fs::write(folder.join("user-dirs.dirs"), pictures).unwrap();
        let mut rig = Rig::new();
        let start = Instant::now();
        for _ in 0..3 {
            rig.run("Shot", Action::Screenshot);
            assert_eq!(rig.status(), Status::Ran("Shot".into()));
        }
        assert_eq!(rig.rest(), []);
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "waited for wl-copy"
        );
        let mut shots: Vec<_> = ["now.png", "now_2.png", "now_3.png"]
            .map(|name| {
                std::fs::read_to_string(folder.join("pics/Screenshots").join(name)).unwrap()
            })
            .into();
        shots.sort();
        let copied = std::fs::read_to_string(folder.join("copied")).unwrap();
        let mut copied: Vec<_> = copied.lines().map(|line| format!("{line}\n")).collect();
        copied.sort();
        assert_eq!(shots, copied);
        for pid in std::fs::read_to_string(folder.join("pids"))
            .unwrap()
            .lines()
        {
            // SAFETY: no memory is involved.
            unsafe { libc::kill(pid.parse().unwrap(), libc::SIGKILL) };
        }
    }

    #[test]
    fn a_screenshot_that_takes_long_to_save_is_kept() {
        let programs = [
            ("slurp", "echo 0,0 10x10"),
            ("date", "echo now"),
            ("grim", "/bin/sleep 3; echo shot > \"$3\""),
            ("wl-copy", "/bin/cat > copied"),
        ];
        let programs = [&programs[..], &UNLOCKED].concat();
        let test = "a_screenshot_that_takes_long_to_save_is_kept";
        let Some(folder) = with_programs(test, &programs) else {
            return;
        };
        let pictures = format!("XDG_PICTURES_DIR=\"{}\"\n", folder.join("pics").display());
        std::fs::write(folder.join("user-dirs.dirs"), pictures).unwrap();
        let rig = Rig::new();
        rig.run("Shot", Action::Screenshot);
        assert_eq!(rig.rest(), [Status::Ran("Shot".into())]);
        let shot = folder.join("pics/Screenshots/now.png");
        assert_eq!(std::fs::read_to_string(shot).unwrap(), "shot\n");
    }

    #[test]
    fn a_screenshot_file_is_readable_by_its_owner_only() {
        let folder = std::env::temp_dir().join(format!("rimkey-reserve-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let (path, _) = reserve(&folder, "now").unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        std::fs::remove_dir_all(folder).unwrap();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn a_second_launcher_tap_while_one_is_open_is_ignored() {
        let programs = [(
            "rofi",
            "[ -e open ] && { echo already open >&2; exit 1; }; : > open
             while [ ! -e release ]; do /bin/sleep 0.05; done",
        )];
        let programs = [&programs[..], &UNLOCKED].concat();
        let test = "a_second_launcher_tap_while_one_is_open_is_ignored";
        let Some(folder) = with_programs(test, &programs) else {
            return;
        };
        let mut rig = Rig::new();
        rig.run("Open", Action::Launcher);
        assert_eq!(rig.status(), Status::Ran("Open".into()));
        for _ in 0..200 {
            if folder.join("open").exists() {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        rig.run("Again", Action::Launcher);
        thread::sleep(Duration::from_millis(300));
        std::fs::write(folder.join("release"), "").unwrap();
        assert_eq!(rig.rest(), []);
    }

    #[test]
    fn a_tool_that_prints_without_end_is_stopped() {
        let slurp = "echo $$ > pid; line=$(printf '%01024d' 0)
            i=0; while [ $i -lt 2048 ]; do echo $line; i=$((i+1)); done
            exec /bin/sleep 30";
        let programs = [("slurp", slurp)];
        let programs = [&programs[..], &UNLOCKED].concat();
        let test = "a_tool_that_prints_without_end_is_stopped";
        let Some(folder) = with_programs(test, &programs) else {
            return;
        };
        let start = Instant::now();
        let rig = Rig::new();
        rig.run("Shot", Action::Screenshot);
        assert_eq!(rig.rest(), [failed("Cannot take the screenshot")]);
        assert!(start.elapsed() < Duration::from_secs(10));
        let pid = std::fs::read_to_string(folder.join("pid")).unwrap();
        let state = std::fs::read_to_string(format!("/proc/{}/stat", pid.trim()));
        assert!(
            state.is_err() || state.unwrap().contains(") Z "),
            "slurp runs"
        );
    }

    #[test]
    fn a_tool_that_never_stops_printing_is_stopped_at_its_limit() {
        let start = Instant::now();
        let result = finish(Command::new("yes"), Some(ANSWER_TIME), |_| String::new());
        assert!(result.is_err());
        assert!(
            start.elapsed() < ANSWER_TIME + Duration::from_secs(1),
            "{:?}",
            start.elapsed()
        );
    }

    #[test]
    fn problems_become_short_messages() {
        let programs = [
            (
                "wpctl",
                "echo Usage: >&2; echo '  wpctl [OPTION...] COMMAND'; exit 1",
            ),
            (
                "brightnessctl",
                "echo \"Failed to read any devices of class 'backlight'.\"; exit 1",
            ),
            ("playerctl", "echo No players found >&2; exit 1"),
            ("sh", "exec /bin/sh \"$@\""),
            ("slurp", "echo selection cancelled >&2; exit 1"),
        ];
        let programs = [&programs[..], &UNLOCKED].concat();
        let Some(folder) = with_programs("problems_become_short_messages", &programs) else {
            return;
        };
        let mut rig = Rig::new();
        let tap = |action| Job::Run {
            name: "Mine".into(),
            action,
        };
        let expect = |rig: &mut Rig, job: &Job, problem: &str| {
            rig.send(job.clone());
            loop {
                match rig.status() {
                    // A command that starts and then fails reports both, in any order.
                    Status::Ran(_) => {}
                    status => break assert_eq!(status, failed(problem), "{job:?}"),
                }
            }
        };
        for (job, problem) in [
            (volume(1), "No sound output found"),
            (tap(Action::Mute), "No sound output found"),
            (tap(Action::MicMute), "No microphone found"),
            (brightness(1), "This screen has no brightness control"),
            (Job::Seek { seconds: 5 }, "Nothing is playing"),
            (tap(Action::NextTrack), "Nothing is playing"),
            (tap(Action::EmptyWorkspace), "Cannot switch the workspace"),
            (
                tap(Action::Launcher),
                "rofi, fuzzel or wofi is not installed",
            ),
            (tap(Action::LockScreen), "hyprlock is not installed"),
            (tap(command("no-such-thing")), "Mine: command not found"),
            (tap(command("exit 7")), "Mine failed with code 7"),
            (tap(command("kill -9 $$")), "Mine was stopped"),
        ] {
            expect(&mut rig, &job, problem);
        }

        let write = |name: &str, script: &str| {
            std::fs::write(folder.join(name), format!("#!/bin/sh\n{script}\n")).unwrap();
        };
        write("wpctl", "echo Could not connect to PipeWire >&2; exit 2");
        expect(&mut rig, &volume(1), "The sound system is not running");
        write(
            "brightnessctl",
            "echo \"Can't modify brightness: Permission denied\" >&2; exit 1",
        );
        expect(
            &mut rig,
            &brightness(1),
            "Rimkey may not change the brightness",
        );
        write("playerctl", "echo Could not execute command: >&2; exit 1");
        let refused = "The media player cannot do this now";
        expect(&mut rig, &Job::Seek { seconds: 5 }, refused);
        for name in ["wpctl", "brightnessctl", "playerctl"] {
            std::fs::remove_file(folder.join(name)).unwrap();
        }
        expect(&mut rig, &volume(1), "wpctl is not installed");
        expect(&mut rig, &brightness(1), "brightnessctl is not installed");
        expect(
            &mut rig,
            &tap(Action::PlayPause),
            "playerctl is not installed",
        );

        rig.run("Shot", Action::Screenshot);
        assert_eq!(rig.rest(), [], "cancelled by the user");
        let pictures = format!("XDG_PICTURES_DIR=\"{}\"\n", folder.join("pics").display());
        std::fs::write(folder.join("user-dirs.dirs"), pictures).unwrap();
        let mut rig = Rig::new();
        write("slurp", "echo 0,0 10x10");
        expect(&mut rig, &tap(Action::Screenshot), "date is not installed");
        write("slurp", "echo no display >&2; exit 1");
        expect(
            &mut rig,
            &tap(Action::Screenshot),
            "Cannot take the screenshot",
        );
        std::fs::remove_file(folder.join("slurp")).unwrap();
        expect(&mut rig, &tap(Action::Screenshot), "slurp is not installed");
    }

    #[test]
    fn a_launcher_that_fails_at_once_is_reported() {
        let programs = [("rofi", "echo 'config error' >&2; exit 1")];
        let programs = [&programs[..], &UNLOCKED].concat();
        let test = "a_launcher_that_fails_at_once_is_reported";
        let Some(_) = with_programs(test, &programs) else {
            return;
        };
        let rig = Rig::new();
        rig.run("Apps", Action::Launcher);
        let statuses = rig.rest();
        assert!(
            statuses.iter().any(|s| matches!(s, Status::Failed(_))),
            "{statuses:?}"
        );
    }

    #[test]
    fn launcher_escape_exits_without_error() {
        let programs = [("fuzzel", "exit 0"), ("wofi", "exit 1")];
        let programs = [&programs[..], &UNLOCKED].concat();
        let test = "launcher_escape_exits_without_error";
        let Some(folder) = with_programs(test, &programs) else {
            return;
        };
        let rig = Rig::new();
        rig.run("Apps", Action::Launcher);
        assert_eq!(rig.rest(), [Status::Ran("Apps".into())]);
        std::fs::remove_file(folder.join("fuzzel")).unwrap();
        let rig = Rig::new();
        rig.run("Apps", Action::Launcher);
        assert_eq!(rig.rest(), [Status::Ran("Apps".into())]);
    }

    #[test]
    fn a_second_screenshot_tap_opens_no_second_selector() {
        let programs = [("slurp", "echo open >> opened; /bin/sleep 1; exit 1")];
        let programs = [&programs[..], &UNLOCKED].concat();
        let test = "a_second_screenshot_tap_opens_no_second_selector";
        let Some(folder) = with_programs(test, &programs) else {
            return;
        };
        let rig = Rig::new();
        rig.run("Shot", Action::Screenshot);
        rig.run("Shot", Action::Screenshot);
        rig.rest();
        let opened = std::fs::read_to_string(folder.join("opened")).unwrap();
        assert_eq!(opened, "open\n");
    }

    #[test]
    fn merged_volume_steps_respect_the_limit_in_order() {
        // Volume in percent; `-l 1.0` caps at 100 as the real tool does.
        let wpctl = "read now < now
            if [ $1 = set-volume ]; then
              /bin/sleep 0.5
              for last; do :; done
              n=${last%\\%*}
              case $last in *+) now=$((now + n));; *) now=$((now - n));; esac
              [ $2 = -l ] && [ $now -gt 100 ] && now=100
              echo $now > now
            fi
            echo Volume: $((now / 100)).$((now / 10 % 10))$((now % 10))";
        let programs = [("wpctl", wpctl)];
        let test = "merged_volume_steps_respect_the_limit_in_order";
        let Some(folder) = with_programs(test, &programs) else {
            return;
        };
        std::fs::write(folder.join("now"), "99\n").unwrap();
        let rig = Rig::new();
        rig.send(volume(1));
        thread::sleep(Duration::from_millis(200));
        rig.send(volume(20));
        rig.send(volume(-10));
        rig.rest();
        // 99 +1 = 100, +20 stays 100, -10 = 90.
        assert_eq!(std::fs::read_to_string(folder.join("now")).unwrap(), "90\n");
    }

    #[test]
    fn a_tool_that_prints_more_than_a_pipe_holds_still_answers() {
        // About 9000 processes of this user.
        let ps = "i=0; while [ $i -lt 9000 ]; do echo kworker; i=$((i+1)); done";
        let programs = [UNLOCKED[0], UNLOCKED[1], ("ps", ps), ("sh", "")];
        let test = "a_tool_that_prints_more_than_a_pipe_holds_still_answers";
        let Some(_) = with_programs(test, &programs) else {
            return;
        };
        let mut rig = Rig::new();
        rig.run("Mine", command("true"));
        assert_eq!(rig.status(), Status::Ran("Mine".into()));
    }
}
