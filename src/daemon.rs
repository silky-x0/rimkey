use std::fs::{File, TryLockError};
use std::path::PathBuf;
use std::sync::mpsc::Sender;
use std::thread;
use std::time::{Duration, Instant};

use iced::futures::channel::mpsc::{UnboundedSender, unbounded};

use crate::config::{Action, Behavior, Config};
use crate::engine::{Engine, Input, Output, View};
use crate::geometry::Zone;
use crate::overlay::{self, Event, Status};
use crate::platform::{self, Devices, Job, Only};

/// Editors write a file in several steps. Wait this long after the last one.
const RELOAD_DELAY: Duration = Duration::from_millis(100);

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
    jobs: Option<Sender<Job>>,
    view: View,
    /// Waits until the Overlay is hidden and the pointer works again.
    screenshot: Option<Job>,
    config_path: PathBuf,
    /// The last result of reading the config file.
    loaded: Result<Config, String>,
    reload_at: Option<Instant>,
}

/// Closes the Overlay when the input thread ends, even by a panic.
struct CloseOnDrop(UnboundedSender<Event>);

impl Drop for CloseOnDrop {
    fn drop(&mut self) {
        self.0.close_channel();
    }
}

/// Runs until a signal or an error. The Overlay needs the main thread.
pub fn run(options: Options) -> Result<(), String> {
    platform::exit_on_signals();
    let _lock = lock()?;
    let dry_run = options.dry_run;
    let (events, receiver) = unbounded();
    let (daemon, touches) = Daemon::new(options, events.clone())?;
    eprintln!("ready");
    if dry_run {
        return daemon.run(touches);
    }
    let input = thread::spawn(move || {
        let _close = CloseOnDrop(events);
        daemon.run(touches)
    });
    overlay::run(receiver)?;
    input
        .join()
        .unwrap_or_else(|_| Err("Rimkey stopped reading input after an internal error".into()))
}

/// Held until the process ends.
fn lock() -> Result<File, String> {
    let path = dirs::runtime_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("rimkey.lock");
    let problem = |error| format!("{}: {error}", path.display());
    let file = File::create(&path).map_err(problem)?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(TryLockError::WouldBlock) => Err("Rimkey is already running.".into()),
        Err(TryLockError::Error(error)) => Err(problem(error)),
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
            jobs: (!options.dry_run).then(|| platform::start_actions(events.clone())),
            events,
            view: View::default(),
            screenshot: None,
            config_path,
            loaded: Ok(config),
            reload_at: None,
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
            for input in wake.inputs {
                self.handle(input);
            }
            self.follow_pad()?;
            let now = Instant::now();
            if self.engine.deadline().is_some_and(|at| at <= now) {
                self.handle(Input::Tick);
            }
            if wake.config_touched {
                self.reload_at = Some(now + RELOAD_DELAY);
            }
            if self.reload_at.take_if(|at| *at <= now).is_some() {
                self.reload();
            }
        }
    }

    fn handle(&mut self, input: Input) {
        let mut name = self.pressed_label();
        for output in self.engine.handle(input, Instant::now()) {
            let printed = self.jobs.is_none().then(|| format!("{output:?}"));
            match output {
                Output::Grab => self.set_grab(true),
                Output::Release => {
                    self.set_grab(false);
                    if let Some(job) = self.screenshot.take() {
                        self.send_job(job);
                    }
                }
                Output::ShowOverlay => self.send(Event::Show {
                    config: self.engine.config().clone(),
                    layout: self.engine.layout().clone(),
                    compact: false,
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
        if let Err(error) = self.devices.set_grab(wanted) {
            eprintln!("cannot take or release the touchpad: {error}");
            self.fail("Another program is using the touchpad".into());
        }
    }

    /// A touchpad of another size needs a new `Layout`.
    fn follow_pad(&mut self) -> Result<(), String> {
        let Some(pad) = self
            .devices
            .pad()
            .filter(|pad| *pad != self.engine.layout().pad)
        else {
            return Ok(());
        };
        self.handle(Input::TriggerUp);
        self.set_grab(false);
        let config = Config::load(&self.config_path, pad).map_err(|error| error.to_string())?;
        self.engine = Engine::new(config.clone(), pad);
        self.loaded = Ok(config);
        Ok(())
    }

    fn reload(&mut self) {
        let loaded = Config::load(&self.config_path, self.engine.layout().pad)
            .map_err(|error| error.to_string());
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
            Err(problem) => {
                eprintln!("config not loaded, the old one stays: {problem}");
                self.fail(problem.clone());
            }
        }
    }

    fn fail(&self, problem: String) {
        self.send(Event::Status(Status::Failed(problem)));
    }

    fn send(&self, event: Event) {
        let _ = self.events.unbounded_send(event);
    }

    fn send_job(&self, job: Job) {
        if let Some(jobs) = &self.jobs {
            let _ = jobs.send(job);
        }
    }
}
