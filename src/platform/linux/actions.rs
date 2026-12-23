use std::collections::VecDeque;
use std::fs;
use std::io;
use std::os::unix::process::CommandExt;
use std::process::{Command, ExitStatus, Stdio};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread;
use std::time::{Duration, Instant};

use iced::futures::channel::mpsc::UnboundedSender;

use crate::config::Action;
use crate::engine::Level;
use crate::overlay::{Event, Status};
use crate::platform::Job;

const SPEAKERS: &str = "@DEFAULT_AUDIO_SINK@";
const MICROPHONE: &str = "@DEFAULT_AUDIO_SOURCE@";
const LAUNCHERS: [&[&str]; 3] = [
    &["rofi", "-show", "drun"],
    &["fuzzel"],
    &["wofi", "--show", "drun"],
];
/// A command that fails later than this did start, so its exit status says little.
const START_TIME: Duration = Duration::from_secs(5);

type Events = UnboundedSender<Event>;

/// Runs jobs in order on their own thread until the sender is dropped.
pub fn start(events: Events) -> Sender<Job> {
    let (sender, jobs) = channel();
    thread::spawn(move || work(&jobs, &events));
    sender
}

fn work(jobs: &Receiver<Job>, events: &Events) {
    let mut queue = VecDeque::new();
    while let Ok(job) = jobs.recv() {
        enqueue(&mut queue, job);
        loop {
            jobs.try_iter().for_each(|job| enqueue(&mut queue, job));
            let Some(job) = queue.pop_front() else {
                break;
            };
            report(events, perform(job, events));
        }
    }
}

/// Merges steps that wait behind a slow command, so the level keeps up with the finger.
fn enqueue(queue: &mut VecDeque<Job>, job: Job) {
    match (queue.back_mut(), &job) {
        (
            Some(Job::Adjust { level, percent }),
            Job::Adjust {
                level: same,
                percent: more,
            },
        ) if level == same => *percent += more,
        (Some(Job::Seek { seconds }), Job::Seek { seconds: more }) => *seconds += more,
        _ => queue.push_back(job),
    }
}

fn report(events: &Events, result: Result<Option<Status>, String>) {
    if let Some(status) = result.unwrap_or_else(|problem| Some(Status::Failed(problem))) {
        let _ = events.unbounded_send(Event::Status(status));
    }
}

fn perform(job: Job, events: &Events) -> Result<Option<Status>, String> {
    let status = match job {
        Job::Adjust {
            level: Level::Volume,
            percent,
        } => {
            let step = step(percent, "%");
            run("wpctl", &["set-volume", "-l", "1.0", SPEAKERS, &step])?;
            volume()?
        }
        Job::Adjust {
            level: Level::Brightness,
            percent,
        } => brightness(percent)?,
        Job::Seek { seconds } => {
            run("playerctl", &["position", &step(seconds, "")])?;
            Status::Seek { seconds }
        }
        Job::Run { name, action } => return act(name, action, events),
    };
    Ok(Some(status))
}

fn act(name: String, action: Action, events: &Events) -> Result<Option<Status>, String> {
    match action {
        Action::PlayPause => run("playerctl", &["play-pause"])?,
        Action::NextTrack => run("playerctl", &["next"])?,
        Action::PreviousTrack => run("playerctl", &["previous"])?,
        Action::Mute => {
            run("wpctl", &["set-mute", SPEAKERS, "toggle"])?;
            return volume().map(Some);
        }
        Action::MicMute => {
            run("wpctl", &["set-mute", MICROPHONE, "toggle"])?;
            let (_, muted) = parse_volume(&run("wpctl", &["get-volume", MICROPHONE])?)?;
            let state = if muted { "on" } else { "off" };
            return Ok(Some(Status::Ran(format!("{name}: {state}"))));
        }
        Action::EmptyWorkspace => run(
            "hyprctl",
            &["dispatch", r#"hl.dsp.focus({ workspace = "empty" })"#],
        )?,
        Action::LockScreen => lock_screen()?,
        Action::Launcher => {
            open_launcher()?;
            String::new()
        }
        Action::Command { command } => {
            let mut shell = Command::new("sh");
            shell.args(["-c", &command]);
            let events = events.clone();
            let failed = name.clone();
            launch(shell, move |status, ran_for| {
                if !status.success() && ran_for < START_TIME {
                    report(&events, Err(format!("{failed} failed ({status})")));
                }
            })
            .map_err(|error| cannot_start("sh", &error))?;
            String::new()
        }
        Action::Screenshot => {
            let events = events.clone();
            thread::spawn(move || {
                let taken = screenshot().map(|taken| taken.then_some(Status::Ran(name)));
                report(&events, taken);
            });
            return Ok(None);
        }
    };
    Ok(Some(Status::Ran(name)))
}

fn volume() -> Result<Status, String> {
    let (percent, muted) = parse_volume(&run("wpctl", &["get-volume", SPEAKERS])?)?;
    Ok(Status::Level {
        level: Level::Volume,
        percent,
        muted,
    })
}

/// `Volume: 0.45 [MUTED]`
fn parse_volume(text: &str) -> Result<(u32, bool), String> {
    let mut words = text.split_whitespace().skip(1);
    let volume: f32 = words
        .next()
        .and_then(|word| word.parse().ok())
        .ok_or_else(|| format!("wpctl: unexpected answer {text:?}"))?;
    let muted = words.next() == Some("[MUTED]");
    Ok(((volume * 100.0).round() as u32, muted))
}

fn brightness(percent: i32) -> Result<Status, String> {
    let backlight = |args: &[&str]| {
        let text = run(
            "brightnessctl",
            &[&["-c", "backlight", "-m"], args].concat(),
        )?;
        parse_brightness(&text).ok_or_else(|| format!("brightnessctl: unexpected answer {text:?}"))
    };
    let (now, max) = backlight(&["info"])?;
    let target = target_brightness(now, max, percent);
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

/// Moves at least one hardware step and stops at 1%, where the screen is still visible.
fn target_brightness(now: i64, max: i64, percent: i32) -> i64 {
    let percent = i64::from(percent);
    let step = (percent.abs() * max / 100).max(1) * percent.signum();
    let lowest = (max + 99) / 100;
    (now + step).clamp(lowest, max)
}

/// `5%+` or `5%-`
fn step(amount: i32, unit: &str) -> String {
    let sign = if amount < 0 { '-' } else { '+' };
    format!("{}{unit}{sign}", amount.unsigned_abs())
}

/// `loginctl` only asks: without a daemon that listens, nothing would lock.
fn lock_screen() -> Result<String, String> {
    if run("pgrep", &["-x", "hypridle|swayidle"]).is_ok() {
        return run("loginctl", &["lock-session"]);
    }
    launch(Command::new("hyprlock"), |_, _| {})
        .map(|()| String::new())
        .map_err(|error| cannot_start("hyprlock", &error))
}

fn open_launcher() -> Result<(), String> {
    for launcher in LAUNCHERS {
        let mut command = Command::new(launcher[0]);
        command.args(&launcher[1..]);
        match launch(command, |_, _| {}) {
            Ok(()) => return Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(cannot_start(launcher[0], &error)),
        }
    }
    Err("No launcher found: install rofi, fuzzel or wofi".into())
}

/// `false` if the user cancelled the selection.
fn screenshot() -> Result<bool, String> {
    let region = match run("slurp", &[]) {
        Ok(region) => region,
        Err(problem) if problem.contains("cancelled") => return Ok(false),
        Err(problem) => return Err(problem),
    };
    let folder = dirs::picture_dir()
        .ok_or("No Pictures folder is set")?
        .join("Screenshots");
    fs::create_dir_all(&folder).map_err(|error| format!("{}: {error}", folder.display()))?;
    let time = run("date", &["+%Y-%m-%d_%H-%M-%S"])?;
    let path = folder.join(format!("{time}.png"));
    run("grim", &["-g", &region, &path.to_string_lossy()])?;

    // wl-copy leaves a child behind that would keep an output pipe open.
    let image = fs::File::open(&path).map_err(|error| error.to_string())?;
    let copied = Command::new("wl-copy")
        .args(["--type", "image/png"])
        .stdin(image)
        .stdout(Stdio::null())
        .process_group(0)
        .status()
        .map_err(|error| cannot_start("wl-copy", &error))?;
    if !copied.success() {
        return Err("Screenshot saved, but not copied to the clipboard".into());
    }
    Ok(true)
}

/// Runs a short command to its end and returns what it printed.
fn run(program: &str, args: &[&str]) -> Result<String, String> {
    let output = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|error| cannot_start(program, &error))?;
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).trim().to_owned();
    if output.status.success() {
        return Ok(text(&output.stdout));
    }
    let printed = text(&output.stderr) + "\n" + &text(&output.stdout);
    let problem = printed.lines().find(|line| !line.trim().is_empty());
    Err(match problem {
        Some(problem) => format!("{program}: {problem}"),
        None => format!("{program} failed ({})", output.status),
    })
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
        io::ErrorKind::NotFound => format!("{program} is not installed"),
        _ => format!("{program}: {error}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

    fn play() -> Job {
        Job::Run {
            name: "Play".into(),
            action: Action::PlayPause,
        }
    }

    #[test]
    fn waiting_steps_merge_but_never_past_another_job() {
        let seek = |seconds| Job::Seek { seconds };
        let mut queue = VecDeque::new();
        for job in [
            volume(1),
            volume(2),
            volume(-1),
            brightness(4),
            volume(5),
            play(),
            play(),
            volume(1),
            seek(5),
            seek(-10),
        ] {
            enqueue(&mut queue, job);
        }
        assert_eq!(
            queue,
            [
                volume(2),
                brightness(4),
                volume(5),
                play(),
                play(),
                volume(1),
                seek(-5)
            ]
        );
    }

    #[test]
    fn reads_the_answers_of_wpctl_and_brightnessctl() {
        assert_eq!(parse_volume("Volume: 0.45"), Ok((45, false)));
        assert_eq!(parse_volume("Volume: 1.00 [MUTED]"), Ok((100, true)));
        assert!(parse_volume("").is_err());
        assert_eq!(
            parse_brightness("intel_backlight,backlight,500,50%,1000"),
            Some((500, 1000))
        );
        assert_eq!(parse_brightness("x,backlight,0,0%,0"), None);
        assert_eq!(parse_brightness(""), None);
    }

    #[test]
    fn brightness_stays_visible_and_always_moves() {
        assert_eq!(target_brightness(50, 100, 7), 57);
        assert_eq!(target_brightness(3, 100, -7), 1);
        assert_eq!(target_brightness(98, 100, 7), 100);
        assert_eq!(target_brightness(0, 19200, -1), 192);
        assert_eq!(target_brightness(7, 15, 1), 8);
        assert_eq!(target_brightness(7, 15, -1), 6);
        assert_eq!(target_brightness(1, 15, -1), 1);
    }

    #[test]
    fn steps_are_written_as_the_tools_expect() {
        assert_eq!(step(5, "%"), "5%+");
        assert_eq!(step(-5, "%"), "5%-");
        assert_eq!(step(-10, ""), "10-");
    }

    #[test]
    fn problems_become_short_messages() {
        assert_eq!(
            run("rimkey-no-such-tool", &[]),
            Err("rimkey-no-such-tool is not installed".into())
        );
        assert_eq!(
            run(
                "sh",
                &["-c", "echo; echo first >&2; echo second >&2; exit 3"]
            ),
            Err("sh: first".into())
        );
        assert_eq!(
            run("sh", &["-c", "exit 3"]),
            Err("sh failed (exit status: 3)".into())
        );
    }

    #[test]
    fn a_command_that_fails_at_once_is_reported() {
        let (events, mut received) = iced::futures::channel::mpsc::unbounded();
        let jobs = start(events);
        let action = Action::Command {
            command: "exit 7".into(),
        };
        let name = "Mine".to_owned();
        jobs.send(Job::Run { name, action }).unwrap();
        drop(jobs);
        let mut statuses = Vec::new();
        while let Some(event) =
            iced::futures::executor::block_on(iced::futures::StreamExt::next(&mut received))
        {
            let Event::Status(status) = event else {
                panic!("{event:?}")
            };
            statuses.push(status);
        }
        statuses.sort_by_key(|status| matches!(status, Status::Failed(_)));
        assert_eq!(
            statuses,
            [
                Status::Ran("Mine".into()),
                Status::Failed("Mine failed (exit status: 7)".into())
            ]
        );
    }
}
