mod actions;
mod brightness;
mod input;
mod keys;
mod touchpad;
mod tray;

use std::fs;
use std::io;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::thread;
use std::time::{Duration, Instant};

use iced::futures::channel::mpsc::{UnboundedReceiver, unbounded};
use windows::Win32::Foundation::{CloseHandle, ERROR_BUSY, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Console::{
    ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_ERROR_HANDLE,
};
use windows::Win32::System::Threading::*;
use windows::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MessageBoxW};
use windows::core::{HSTRING, PCWSTR, w};

pub use actions::Worker;
pub use tray::{Tray, app_icon, open_from_shell};

use super::RecordEvent;
use crate::config::TriggerKey;
use crate::engine::{Input, Phase};
use crate::geometry::Pad;
use input::{Message, Reader};
use touchpad::Touchpad;

const NO_TOUCHPAD: &str = "Rimkey needs a precision touchpad and Windows reports none. If this \
     computer has a touchpad, its driver shows it to Windows as a mouse. Look for a precision \
     touchpad driver from the maker of the computer, or check that the touchpad is switched on.";
/// Exists while the daemon runs.
const DAEMON: PCWSTR = w!("Local\\RimkeyDaemon");
/// Exists while a `Recorder` has the touchpad.
const RECORDING: PCWSTR = w!("Local\\RimkeyRecording");
/// Frames of a finger that was already down come sooner than this.
const LANDED_BEFORE: Duration = Duration::from_millis(100);

/// Windows does not tell keyboards and touchpads apart by file, so these must stay empty.
#[derive(Debug, Clone, Default)]
pub struct Only {
    pub touchpad: Option<PathBuf>,
    pub keyboard: Option<PathBuf>,
}

const WATCH_AGAIN: Duration = Duration::from_secs(1);

enum Event {
    Read(Message),
    ConfigTouched,
    Stop,
}

/// The touchpad and keyboards, followed as they come and go.
pub struct Devices {
    reader: Reader,
    events: Receiver<Event>,
    sender: Sender<Event>,
    /// An event that must not come with the inputs before it.
    next: Option<Event>,
    pad: Option<Pad>,
    trigger_key: Option<TriggerKey>,
    grabbed: bool,
    mask: bool,
}

/// Wakes [`Devices::wait`] so the input loop ends cleanly.
pub struct Stop(Sender<Event>);

impl Stop {
    pub fn stop(self) {
        let _ = self.0.send(Event::Stop);
    }
}

pub struct Wake {
    pub inputs: Vec<Input>,
    pub config_touched: bool,
    pub stop: bool,
}

/// Takes the touchpad from the pointer until dropped.
pub struct Recorder {
    _reader: Reader,
    _recording: Handle,
}

struct Handle(HANDLE);

// SAFETY: a mutex handle may be closed from any thread.
unsafe impl Send for Handle {}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: the handle is closed once.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

impl Devices {
    /// `mask` allows `press_mask_key`.
    pub fn open(
        only: Only,
        config_path: PathBuf,
        mask: bool,
    ) -> Result<(Self, Vec<Input>), String> {
        if only.touchpad.is_some() || only.keyboard.is_some() {
            return Err("--touchpad and --keyboard do not work on Windows.".into());
        }
        let (sender, events) = channel();
        watch_config(config_path, sender.clone())?;
        let reader_sender = sender.clone();
        let reader = Reader::start(true, move |message| {
            let _ = reader_sender.send(Event::Read(message));
        })?;
        let mut devices = Self {
            reader,
            events,
            sender,
            next: None,
            pad: None,
            trigger_key: None,
            grabbed: false,
            mask,
        };
        let inputs = devices
            .wait(Some(Instant::now()))
            .map_err(|error| error.to_string())?
            .inputs;
        if devices.pad.is_none() {
            return Err(NO_TOUCHPAD.into());
        }
        Ok((devices, inputs))
    }

    /// Returns a handle that wakes [`Devices::wait`].
    pub fn stopper(&mut self) -> Option<Stop> {
        Some(Stop(self.sender.clone()))
    }

    /// Size of the touchpad, unless it is unplugged.
    pub fn pad(&self) -> Option<Pad> {
        self.pad
    }

    pub fn set_trigger_key(&mut self, trigger_key: TriggerKey) {
        if self.trigger_key.replace(trigger_key) != Some(trigger_key) {
            self.reader.set_trigger(keys::key_code(trigger_key));
        }
    }

    /// `false` if the touchpad is in use, so nothing changed.
    pub fn set_grab(&mut self, wanted: bool) -> io::Result<bool> {
        if wanted && self.pad.is_none() {
            return Ok(false);
        }
        if wanted && exists(RECORDING) {
            return Err(io::Error::from_raw_os_error(ERROR_BUSY.0 as i32));
        }
        let changed = self.reader.set_grab(wanted)?;
        if changed {
            self.grabbed = wanted;
        }
        Ok(changed)
    }

    pub fn is_grabbed(&self) -> bool {
        self.grabbed
    }

    pub fn press_mask_key(&mut self) -> io::Result<()> {
        if self.mask {
            self.reader.press_mask_key();
        }
        Ok(())
    }

    /// Waits for input, for a change near the config file, or until `deadline`.
    pub fn wait(&mut self, deadline: Option<Instant>) -> io::Result<Wake> {
        let mut wake = Wake {
            inputs: Vec::new(),
            config_touched: false,
            stop: false,
        };
        let first = match (self.next.take(), deadline) {
            (Some(next), _) => next,
            (None, None) => self.events.recv().map_err(io::Error::other)?,
            (None, Some(deadline)) => {
                let left = deadline.saturating_duration_since(Instant::now());
                match self.events.recv_timeout(left) {
                    Ok(event) => event,
                    Err(RecvTimeoutError::Timeout) => return Ok(wake),
                    Err(error) => return Err(io::Error::other(error)),
                }
            }
        };
        for event in std::iter::once(first).chain(self.events.try_iter()) {
            match event {
                Event::Read(Message::Input(input)) => wake.inputs.push(input),
                // Another touchpad may differ in size, so its touches must not come with older ones.
                Event::Read(Message::Pad(_)) if !wake.inputs.is_empty() => {
                    self.next = Some(event);
                    break;
                }
                Event::Read(Message::Pad(pad)) => self.pad = pad,
                Event::ConfigTouched => wake.config_touched = true,
                Event::Stop => {
                    wake.stop = true;
                    break;
                }
            }
        }
        Ok(wake)
    }
}

/// Reports changes in the folder of the config file until the receiver is gone.
fn watch_config(config_path: PathBuf, sender: Sender<Event>) -> Result<(), String> {
    let folder = config_path.parent().ok_or("The config has no folder.")?;
    let folder = folder.to_path_buf();
    thread::spawn(move || {
        while sender.send(Event::ConfigTouched).is_ok() {
            // A folder must exist to be watched. If it is deleted, this starts over.
            let watched = fs::create_dir_all(&folder)
                .map_err(windows::core::Error::from)
                .and_then(|()| report_changes(&HSTRING::from(folder.as_path()), &sender));
            if let Err(error) = watched {
                eprintln!("cannot watch {}: {error}", folder.display());
            }
            thread::sleep(WATCH_AGAIN);
        }
    });
    Ok(())
}

fn report_changes(folder: &HSTRING, sender: &Sender<Event>) -> windows::core::Result<()> {
    let filter = FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_LAST_WRITE;
    // SAFETY: `folder` outlives the call, and the handle is closed once.
    unsafe {
        let changes = FindFirstChangeNotificationW(folder, false, filter)?;
        while WaitForSingleObject(changes, INFINITE) == WAIT_OBJECT_0
            && sender.send(Event::ConfigTouched).is_ok()
            && FindNextChangeNotification(changes).is_ok()
        {}
        FindCloseChangeNotification(changes)
    }
}

impl Recorder {
    /// Records strokes that start once every finger has lifted.
    pub fn start() -> Result<(Self, UnboundedReceiver<RecordEvent>), String> {
        let recording = mark(RECORDING)?;
        if Touchpad::find().is_none() {
            return Err(NO_TOUCHPAD.into());
        }
        let (events, receiver) = unbounded();
        let started = Instant::now();
        let mut finger = None;
        let mut stale = Vec::new();
        let reader = Reader::start(false, move |message| {
            let (id, phase, at) = match message {
                Message::Input(Input::Touch { id, phase, at }) => (id, phase, at),
                Message::Input(Input::PadLost) => {
                    let gone = "The touchpad was disconnected".into();
                    let _ = events.unbounded_send(RecordEvent::Failed(gone));
                    return;
                }
                _ => return,
            };
            if phase == Phase::Down {
                if started.elapsed() < LANDED_BEFORE {
                    stale.push(id);
                } else if finger.is_none() && stale.is_empty() {
                    finger = Some(id);
                }
            }
            let lifted = matches!(phase, Phase::Up | Phase::Cancel);
            if lifted {
                stale.retain(|&other| other != id);
            }
            if finger != Some(id) {
                return;
            }
            let event = if lifted {
                finger = None;
                RecordEvent::end(phase)
            } else {
                RecordEvent::Point(at)
            };
            let _ = events.unbounded_send(event);
        })?;
        reader.set_grab(true).map_err(|error| error.to_string())?;
        let recorder = Self {
            _reader: reader,
            _recording: recording,
        };
        Ok((recorder, receiver))
    }
}

/// Makes this the only daemon until the result is dropped.
pub fn lock_instance() -> Result<impl Sized, String> {
    if daemon_running() {
        return Err("Rimkey is already running.".into());
    }
    mark(DAEMON)
}

pub fn daemon_running() -> bool {
    exists(DAEMON)
}

/// Windows removes the mark when the process ends.
fn mark(name: PCWSTR) -> Result<Handle, String> {
    // SAFETY: the name is static, and the handle is closed by `Handle`.
    unsafe { CreateMutexW(None, false, name) }
        .map(Handle)
        .map_err(|error| error.message())
}

fn exists(name: PCWSTR) -> bool {
    // SAFETY: the name is static, and the handle is closed by `Handle`.
    unsafe { OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, false, name) }
        .map(Handle)
        .is_ok()
}

/// Size of the touchpad Rimkey uses.
pub fn pad() -> Result<Pad, String> {
    Touchpad::find()
        .map(|touchpad| touchpad.pad())
        .ok_or_else(|| NO_TOUCHPAD.into())
}

/// Windows ends the process on Ctrl+C by itself and then removes its hooks.
pub fn exit_on_signals() {}

pub fn stopped() -> impl iced::futures::Stream<Item = ()> {
    iced::futures::stream::pending()
}

/// A window program has no console, so what it prints goes to the one it was started from.
pub fn attach_console() {
    if !can_print() {
        // SAFETY: takes no pointers. Without such a console nothing changes.
        let _ = unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
    }
}

/// In a window if nobody would see it otherwise.
pub fn show_problem(problem: &str) {
    if can_print() {
        eprintln!("{problem}");
        return;
    }
    // SAFETY: the texts outlive the call.
    unsafe { MessageBoxW(None, &HSTRING::from(problem), w!("Rimkey"), MB_ICONERROR) };
}

fn can_print() -> bool {
    // SAFETY: takes no pointers.
    unsafe { GetStdHandle(STD_ERROR_HANDLE) }.is_ok_and(|handle| !handle.0.is_null())
}
