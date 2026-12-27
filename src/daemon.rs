use std::path::PathBuf;
use std::sync::mpsc::channel;
use std::thread;
use std::time::{Duration, Instant};

use iced::futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};

use crate::config::{Action, Behavior, Config};
use crate::engine::{Engine, Input, Output, Phase, View};
use crate::geometry::Zone;
use crate::overlay::{self, Event, Status};
use crate::platform::{self, Actions, Devices, Job, Only};

/// Editors write a file in several steps. Wait this long after the last one.
const RELOAD_DELAY: Duration = Duration::from_millis(100);
/// Something else may change files near the config without a pause.
const MAX_RELOAD_DELAY: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, Default)]
pub struct Options {
    /// Print each Engine output instead of running Actions, without the Overlay.
    pub dry_run: bool,
    pub only: Only,
}

struct Daemon {
    devices: Devices,
    engine: Engine,
    events: UnboundedSender<Event>,
    /// `None` in a dry run.
    actions: Option<Actions>,
    view: View,
    /// Waits until the Overlay is hidden and the pointer works again.
    screenshot: Option<Job>,
    config_path: PathBuf,
    /// The last result of reading the config file.
    loaded: Result<Config, String>,
    reload_at: Option<Instant>,
    /// The first change that has not been loaded.
    touched_at: Option<Instant>,
    /// The touchpad was taken after the inputs being handled were read.
    just_grabbed: bool,
}

/// Ends the Overlay, and with it Rimkey, when a thread that must not die panics.
pub struct CloseOnPanic(pub UnboundedSender<Event>);

impl Drop for CloseOnPanic {
    fn drop(&mut self) {
        if thread::panicking() {
            self.0.close_channel();
        }
    }
}

/// Runs until a signal or an error.
pub fn run(options: Options) -> Result<(), String> {
    platform::exit_on_signals();
    let _lock = platform::lock_instance()?;
    let dry_run = options.dry_run;
    #[cfg(target_os = "linux")]
    let overlay = {
        let connection = (!dry_run).then(platform::connect_overlay).transpose()?;
        move |events| connection.map_or(Ok(()), |shared| overlay::run(events, shared))
    };
    #[cfg(windows)]
    let overlay = overlay::run;
    let (events, receiver) = unbounded();
    let (mut daemon, touches) = Daemon::new(options, events.clone())?;
    eprintln!("ready");
    if dry_run {
        return daemon.run(touches);
    }
    let stop = daemon.devices.stopper();
    run_beside_overlay(
        events,
        receiver,
        move || {
            if let Some(stop) = stop {
                stop.stop();
            }
        },
        move || daemon.run(touches),
        overlay,
    )
}

/// `overlay` needs the main thread. Stops and joins the input thread before returning or unwinding
/// so the touchpad is always restored.
fn run_beside_overlay(
    events: UnboundedSender<Event>,
    receiver: UnboundedReceiver<Event>,
    stop: impl FnOnce(),
    input: impl FnOnce() -> Result<(), String> + Send + 'static,
    overlay: impl FnOnce(UnboundedReceiver<Event>) -> Result<(), String>,
) -> Result<(), String> {
    struct JoinOnDrop<F: FnOnce()> {
        stop: Option<F>,
        thread: Option<thread::JoinHandle<()>>,
    }
    impl<F: FnOnce()> Drop for JoinOnDrop<F> {
        fn drop(&mut self) {
            if let Some(stop) = self.stop.take() {
                stop();
            }
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }

    let (ended, input_result) = channel();
    let thread = thread::spawn(move || {
        let _close = CloseOnPanic(events.clone());
        let _ = ended.send(input());
        events.close_channel();
    });
    let guard = JoinOnDrop {
        stop: Some(stop),
        thread: Some(thread),
    };
    let overlay_result = overlay(receiver);
    let early = input_result.try_recv();
    drop(guard);
    overlay_result?;
    match early {
        Ok(result) => result,
        Err(_) => match input_result.try_recv() {
            Ok(Err(error)) => Err(error),
            _ => Err("Rimkey stopped after an internal error.".into()),
        },
    }
}

impl Daemon {
    fn new(options: Options, events: UnboundedSender<Event>) -> Result<(Self, Vec<Input>), String> {
        let config_path = Config::default_path().ok_or("The home folder is not known.")?;
        let (mut devices, touches) =
            Devices::open(options.only, config_path.clone(), !options.dry_run)?;
        let pad = devices.pad().ok_or("The touchpad was unplugged.")?;
        let config = Config::load(&config_path, pad).map_err(|error| error.to_string())?;
        devices.set_trigger_key(config.trigger_key);
        let daemon = Self {
            devices,
            engine: Engine::new(config.clone(), pad),
            actions: (!options.dry_run).then(|| Actions::start(&events)),
            events,
            view: View::default(),
            screenshot: None,
            config_path,
            loaded: Ok(config),
            reload_at: None,
            touched_at: None,
            just_grabbed: false,
        };
        Ok((daemon, touches))
    }

    fn run(mut self, touches: Vec<Input>) -> Result<(), String> {
        for touch in touches {
            self.handle(touch);
        }
        loop {
            let deadline = self.engine.deadline().into_iter().chain(self.reload_at);
            let wake = self
                .devices
                .wait(deadline.min())
                .map_err(|error| format!("Waiting for input failed: {error}"))?;
            if wake.stop {
                return Ok(());
            }
            self.follow_pad()?;
            self.just_grabbed = false;
            for input in wake.inputs {
                // These touches went to the pointer.
                if self.just_grabbed && matches!(input, Input::Touch { .. }) {
                    continue;
                }
                self.handle(input);
            }
            // Shows a due Overlay, and asks again for a refused Grab.
            self.handle(Input::Tick);
            let now = Instant::now();
            if wake.config_touched {
                let latest = *self.touched_at.get_or_insert(now) + MAX_RELOAD_DELAY;
                self.reload_at = Some(latest.min(now + RELOAD_DELAY));
            }
            if self.reload_at.take_if(|at| *at <= now).is_some() {
                self.touched_at = None;
                self.reload();
            }
        }
    }

    fn handle(&mut self, input: Input) {
        let mut name = self.pressed_label();
        for output in self.engine.handle(input, Instant::now()) {
            let printed = self.actions.is_none().then(|| format!("{output:?}"));
            match output {
                Output::Grab => self.set_grab(true),
                Output::Release => self.set_grab(false),
                Output::ShowOverlay => self.send(Event::Show {
                    config: self.engine.config().clone(),
                    layout: self.engine.layout().clone(),
                    compact: is_landing(input),
                }),
                Output::HideOverlay => self.send(Event::Hide),
                Output::MaskKey => {
                    if let Err(error) = self.devices.press_mask_key() {
                        eprintln!("cannot press the mask key: {error}");
                    }
                }
                Output::Adjust { level, percent } => self.send_job(Job::Adjust { level, percent }),
                Output::Seek { seconds } => self.send_job(Job::Seek { seconds }),
                Output::ShapeMatched { name: shape } => name = shape,
                Output::ShapeUnknown => self.send(Event::Status(Status::ShapeUnknown)),
                Output::Run(action) => {
                    let name = std::mem::take(&mut name);
                    let screenshot = action == Action::Screenshot;
                    let job = Job::Run { name, action };
                    if screenshot {
                        self.screenshot = Some(job);
                    } else {
                        self.send_job(job);
                    }
                }
            }
            if let Some(output) = printed {
                println!("{output}");
            }
        }
        // A changed config takes effect only while idle.
        self.devices
            .set_trigger_key(self.engine.config().trigger_key);
        let view = self.engine.view();
        if view != self.view {
            self.view = view;
            self.send(Event::View(self.view.clone()));
        }
    }

    /// Label of the Button under the finger. A lift leaves the position as it was.
    fn pressed_label(&self) -> String {
        let label = || {
            let Zone::Edge(side) = self.view.zone? else {
                return None;
            };
            let Behavior::Buttons(buttons) = &self.engine.config().edges.get(side).behavior else {
                return None;
            };
            Some(buttons.get(self.view.pressed_button?)?.label.clone())
        };
        label().unwrap_or_default()
    }

    fn set_grab(&mut self, wanted: bool) {
        let result = self.devices.set_grab(wanted);
        self.engine.set_grabbed(self.devices.is_grabbed());
        match result {
            Ok(true) => {
                self.just_grabbed = wanted;
                if !wanted && let Some(job) = self.screenshot.take() {
                    self.send_job(job);
                }
            }
            Ok(false) => {}
            Err(error) => {
                eprintln!("cannot take or release the touchpad: {error}");
                if wanted {
                    self.fail("Another program is using the touchpad".into());
                    // Trying again for as long as the Trigger Key is held would repeat the message.
                    self.handle(Input::OtherKeyDown);
                }
            }
        }
    }

    /// A touchpad of another size needs a new `Layout`. The loss of the old one left the Engine idle.
    fn follow_pad(&mut self) -> Result<(), String> {
        let Some(pad) = self
            .devices
            .pad()
            .filter(|pad| *pad != self.engine.layout().pad)
        else {
            return Ok(());
        };
        self.loaded = Config::load(&self.config_path, pad).map_err(|error| error.problem);
        let config = match &self.loaded {
            Ok(config) => config.clone(),
            Err(problem) => {
                self.report_config(problem);
                let current = self.engine.config();
                match current.validate(pad) {
                    Ok(()) => current.clone(),
                    Err(_) => Config::defaults_for(pad)?,
                }
            }
        };
        self.engine = Engine::new(config, pad);
        Ok(())
    }

    fn reload(&mut self) {
        let loaded = Config::load(&self.config_path, self.engine.layout().pad)
            .map_err(|error| error.problem);
        if loaded == self.loaded {
            return;
        }
        self.loaded = loaded;
        match &self.loaded {
            Ok(config) => {
                eprintln!("config reloaded");
                self.engine.set_config(config.clone());
                self.devices
                    .set_trigger_key(self.engine.config().trigger_key);
            }
            Err(problem) => self.report_config(problem),
        }
    }

    fn report_config(&self, problem: &str) {
        eprintln!(
            "config not loaded, the old one stays: {}: {problem}",
            self.config_path.display()
        );
        self.fail(short_config_problem(problem));
    }

    fn fail(&self, problem: String) {
        self.send(Event::Status(Status::Failed(problem)));
    }

    fn send(&self, event: Event) {
        let _ = self.events.unbounded_send(event);
    }

    fn send_job(&self, job: Job) {
        // A dead thread has closed the Overlay already, which ends Rimkey.
        if let Some(actions) = &self.actions
            && let Err(error) = actions.run(job)
        {
            eprintln!("cannot run: {error}");
        }
    }
}

/// The Overlay that this causes was not waited for.
fn is_landing(input: Input) -> bool {
    matches!(
        input,
        Input::Touch {
            phase: Phase::Down,
            ..
        }
    )
}

/// One short line for the Overlay. The parser says where on its first line and what on its last.
fn short_config_problem(problem: &str) -> String {
    let what = problem.lines().last().unwrap_or_default();
    let what = what.split(" (os error").next().unwrap_or_default();
    let quoted = || what.split('`').nth(1).unwrap_or_default();
    let what = if let Some((_, expected)) = what
        .split_once(", expected ")
        .filter(|_| what.starts_with("invalid "))
    {
        let expected = match expected {
            "f32" | "f64" => "a number",
            "u8" | "u16" | "u32" | "u64" | "usize" => "a whole number of 0 or more",
            "a boolean" => "true or false",
            "a string" => "text in quotes",
            "a sequence" => "a list in [ ]",
            other => other,
        };
        format!("expected {expected}")
    } else if what.starts_with("unknown field") {
        format!("unknown setting {}", quoted())
    } else if what.starts_with("unknown variant") {
        format!("unknown value {}", quoted())
    } else {
        what.trim_end_matches('.').to_owned()
    };
    let line = problem
        .split_once("at line ")
        .map(|(_, rest)| rest.chars().take_while(char::is_ascii_digit).collect())
        .filter(|line: &String| !line.is_empty() && problem.contains('\n'));
    match line {
        Some(line) => format!("Config line {line}: {what}"),
        None => format!("Config: {what}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::Pad;
    use iced::futures::{StreamExt, executor::block_on};

    #[test]
    fn only_a_landing_before_the_delay_ends_is_compact() {
        let pad = Pad {
            width_mm: 101.0,
            height_mm: 52.0,
        };
        let landing = Input::Touch {
            id: 1,
            phase: Phase::Down,
            at: [50.0, 25.0],
        };
        for (later, input, compact) in [(20, landing, true), (200, Input::Tick, false)] {
            let mut engine = Engine::new(Config::default(), pad);
            let start = Instant::now();
            let trigger = Input::TriggerDown {
                other_key_held: false,
            };
            engine.handle(trigger, start);
            let outputs = engine.handle(input, start + Duration::from_millis(later));
            assert!(outputs.contains(&Output::ShowOverlay));
            assert_eq!(is_landing(input), compact);
        }
    }

    #[test]
    fn config_problems_fit_on_the_overlay() {
        let path = std::env::temp_dir().join(format!("rimkey-config-{}", std::process::id()));
        let pad = Pad {
            width_mm: 101.0,
            height_mm: 52.0,
        };
        for (text, expected) in [
            (
                "\n\n[edges.left]\n\nsize_mm = 'x'",
                "Config line 5: expected a number",
            ),
            (
                "overlay_delay_ms = true",
                "Config line 1: expected a whole number of 0 or more",
            ),
            (
                "overlay_delay_ms = -1",
                "Config line 1: expected a whole number of 0 or more",
            ),
            (
                "[edges.left]\nenabled = 1",
                "Config line 2: expected true or false",
            ),
            ("colour = 1", "Config line 1: unknown setting colour"),
            (
                "trigger_key = 'space'",
                "Config line 1: unknown value space",
            ),
            (
                "[edges.top]\ncolor = 'red'",
                "Config line 2: color \"red\" is not #rrggbb",
            ),
            (
                "[edges.top]\nbehavior = 'buttons'",
                r#"Config line 2: write { buttons = [{ label = "Mute", action = "mute" }] }"#,
            ),
            (
                "[edges.top.behavior]\nbuttons = 5",
                "Config line 2: expected a list in [ ]",
            ),
            (
                "[edges.top.behavior]\nseek = 5",
                "Config line 2: expected a table such as { seconds = 5 }",
            ),
            (
                "[edges.top.behavior]\nvolume = 5",
                "Config line 2: expected only the name in quotes",
            ),
            (
                "[edges.top]\nbehavior = 5",
                "Config line 2: expected a name in quotes or a table",
            ),
            (
                "[edges.top.behavior]\nseek = {}\nvolume = {}",
                "Config line 3: an edge has only one behavior, remove this one",
            ),
            (
                "[edges.top.behavior]\nbuttons = [\n{ label = 'a', action = 'command' }]",
                "Config line 3: write { command = \"kitty\" }, with your command",
            ),
            (
                "[edges.top.behavior]\nbuttons = [\n{ label = 'a', action = { command = { command = 'b' } } }]",
                "Config line 3: expected text in quotes, as in { command = \"kitty\" }",
            ),
            (
                "[[shapes]]\n[shapes.action]\ncommand = 'b'\nmute = 1",
                "Config line 4: only one action is possible, remove this one",
            ),
            (
                "[edges.top]\nbehavior = {}",
                "Config line 2: expected a name in quotes or in { }",
            ),
            (
                "edges.left.size_mm = 200",
                "Config line 1: edges.left.size_mm is 200, must be from 1 to 100",
            ),
            (
                "[edges.left]\nsize_mm = 60\n[edges.right]\nsize_mm = 60",
                "Config: the left and right edges leave -19 mm for the Canvas, which needs at least 10 mm",
            ),
        ] {
            std::fs::write(&path, text).unwrap();
            let problem = Config::load(&path, pad).unwrap_err().problem;
            assert_eq!(short_config_problem(&problem), expected, "{problem}");
        }
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        let problem = Config::load(&path, pad).unwrap_err().problem;
        assert_eq!(
            short_config_problem(&problem),
            if cfg!(windows) {
                "Config: Access is denied"
            } else {
                "Config: Is a directory"
            }
        );
        std::fs::remove_dir(&path).unwrap();
    }

    fn until_closed(mut events: UnboundedReceiver<Event>) -> Result<(), String> {
        while block_on(events.next()).is_some() {}
        Ok(())
    }

    #[test]
    fn an_overlay_that_ends_early_ends_rimkey() {
        let (events, receiver) = unbounded();
        let (stop, stopped) = channel::<()>();
        let input = move || {
            let _ = stopped.recv();
            Ok(())
        };
        let result = run_beside_overlay(events, receiver, move || drop(stop), input, |_| Ok(()));
        assert!(result.is_err());
    }

    #[test]
    fn the_result_of_the_input_thread_is_kept() {
        for expected in [Ok(()), Err("no touchpad".to_owned())] {
            let (events, receiver) = unbounded();
            let result = expected.clone();
            assert_eq!(
                run_beside_overlay(events, receiver, || {}, move || result, until_closed),
                expected
            );
        }
    }

    #[test]
    fn a_panic_in_any_guarded_thread_ends_rimkey() {
        let (events, receiver) = unbounded();
        let input = || panic!("on purpose");
        assert!(run_beside_overlay(events, receiver, || {}, input, until_closed).is_err());

        let (events, receiver) = unbounded();
        let worker_events = events.clone();
        let (stop, stopped) = channel::<()>();
        let input = move || {
            let worker = thread::spawn(move || {
                let _close = CloseOnPanic(worker_events);
                panic!("on purpose");
            });
            let _ = worker.join();
            let _ = stopped.recv();
            Ok(())
        };
        assert!(
            run_beside_overlay(events, receiver, move || drop(stop), input, until_closed).is_err()
        );
    }

    #[test]
    fn overlay_exit_and_panic_join_and_restore_the_input_thread() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};

        struct Restore(Arc<AtomicBool>);
        impl Drop for Restore {
            fn drop(&mut self) {
                thread::sleep(Duration::from_millis(20));
                self.0.store(true, Ordering::SeqCst);
            }
        }

        for exit in ["early", "error", "panic"] {
            let (events, receiver) = unbounded();
            let (stop, stopped) = channel::<()>();
            let restored = Arc::new(AtomicBool::new(false));
            let flag = Arc::clone(&restored);
            let input = move || {
                let _restore = Restore(flag);
                let _ = stopped.recv();
                Ok(())
            };
            let run = || {
                run_beside_overlay(
                    events,
                    receiver,
                    move || drop(stop),
                    input,
                    move |_| match exit {
                        "early" => Ok(()),
                        "error" => Err("overlay failed".into()),
                        "panic" => panic!("overlay panicked"),
                        _ => unreachable!(),
                    },
                )
            };
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(run));
            if exit == "panic" {
                assert!(result.is_err());
            } else {
                assert!(result.unwrap().is_err());
            }
            assert!(restored.load(Ordering::SeqCst), "{exit}");
        }
    }
}
