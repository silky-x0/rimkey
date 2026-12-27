mod actions;
mod instance;
mod keys;
mod touchpad;
mod wayland;

use std::fs::{File, OpenOptions};
use std::io::{self, PipeReader, PipeWriter, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

use evdev::raw_stream::RawDevice;
use evdev::uinput::VirtualDevice;
use evdev::{AttributeSet, EventType, InputEvent, KeyCode, SynchronizationCode};
use iced::futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};

pub use actions::Worker;
pub use instance::{daemon_running, lock_instance};
pub use wayland::{check_wayland, connect_overlay};

use super::{NO_INPUT_PERMISSION, NO_UINPUT_PERMISSION, RecordEvent};
use crate::config::TriggerKey;
use crate::engine::{Input, Phase};
use crate::geometry::Pad;
use keys::Keys;
use touchpad::Touchpad;

const INPUT_FOLDER: &str = "/dev/input";
const CONFIG_WATCH_EVENTS: u32 = libc::IN_CREATE
    | libc::IN_CLOSE_WRITE
    | libc::IN_MOVED_TO
    | libc::IN_MOVED_FROM
    | libc::IN_DELETE
    | libc::IN_ATTRIB;
/// Readable once a signal asks Rimkey to end.
static STOP: OnceLock<(PipeReader, PipeWriter)> = OnceLock::new();
/// Codes below this are keys, not buttons.
const BUTTONS_START: u16 = 0x100;
/// Does nothing outside Japanese input methods. A key without a symbol does not work: GTK hides it
/// from programs, which would then still see a bare tap of the Trigger Key. Function keys do not
/// either: kitty types an escape sequence for them.
const MASK_KEY: KeyCode = KeyCode::KEY_MUHENKAN;

const NO_UINPUT: &str = "The kernel module uinput is not loaded. Run\n  \
     echo uinput | sudo tee /etc/modules-load.d/uinput.conf\n  \
     sudo modprobe uinput";

/// Device files to use instead of searching for them.
#[derive(Debug, Clone, Default)]
pub struct Only {
    pub touchpad: Option<PathBuf>,
    pub keyboard: Option<PathBuf>,
}

/// The touchpad and keyboards, followed as they come and go.
pub struct Devices {
    only: Only,
    touchpad: Option<Touchpad>,
    keyboards: Vec<Keyboard>,
    keys: Keys,
    mask: Option<VirtualDevice>,
    input_folders: Watch,
    config: Watch,
    config_path: PathBuf,
    stop_rx: PipeReader,
    stop_tx: Option<PipeWriter>,
}

/// Wakes [`Devices::wait`] so the input loop ends cleanly.
pub struct Stop(PipeWriter);

impl Stop {
    pub fn stop(mut self) {
        let _ = self.0.write(&[0]);
    }
}

/// When the kernel saw it.
type Timed = (SystemTime, Input);

struct Keyboard {
    path: PathBuf,
    device: RawDevice,
}

pub struct Wake {
    pub inputs: Vec<Input>,
    pub config_touched: bool,
    pub stop: bool,
}

/// Tells when something in a set of folders changes.
struct Watch {
    inotify: File,
    events: u32,
}

/// Takes the touchpad from the pointer until dropped.
pub struct Recorder {
    /// Closing it stops the thread.
    stop: Option<PipeWriter>,
    thread: Option<JoinHandle<()>>,
}

impl Devices {
    /// Also returns the fingers that are down already. `mask` allows `press_mask_key`, which needs
    /// /dev/uinput.
    pub fn open(
        only: Only,
        config_path: PathBuf,
        mask: bool,
    ) -> Result<(Self, Vec<Input>), String> {
        let watch = |events| Watch::new(events).map_err(|e| format!("inotify: {e}"));
        let (stop_rx, stop_tx) = io::pipe().map_err(|e| format!("pipe: {e}"))?;
        let mut devices = Self {
            only,
            touchpad: None,
            keyboards: Vec::new(),
            keys: Keys::default(),
            mask: mask.then(mask_device).transpose()?,
            input_folders: watch(libc::IN_CREATE | libc::IN_MOVED_TO | libc::IN_ATTRIB)?,
            config: watch(CONFIG_WATCH_EVENTS)?,
            config_path,
            stop_rx,
            stop_tx: Some(stop_tx),
        };
        devices.watch_input_folders();
        devices.watch_config_folders();
        let inputs = devices.connect();
        if devices.touchpad.is_none() {
            return Err(why_missing("touchpad", devices.only.touchpad.as_deref()));
        }
        if devices.keyboards.is_empty() {
            return Err(why_missing("keyboard", devices.only.keyboard.as_deref()));
        }
        Ok((devices, inputs))
    }

    /// Returns a handle that wakes [`Devices::wait`].
    pub fn stopper(&mut self) -> Option<Stop> {
        self.stop_tx.take().map(Stop)
    }

    /// Size of the touchpad, unless it is unplugged.
    pub fn pad(&self) -> Option<Pad> {
        self.touchpad.as_ref().map(Touchpad::pad)
    }

    pub fn set_trigger_key(&mut self, trigger_key: TriggerKey) {
        self.keys.trigger = key_code(trigger_key);
    }

    /// `false` if the touchpad is in use, so nothing changed.
    pub fn set_grab(&mut self, wanted: bool) -> io::Result<bool> {
        match &mut self.touchpad {
            Some(touchpad) => touchpad.set_grab(wanted),
            None => Ok(!wanted),
        }
    }

    pub fn is_grabbed(&self) -> bool {
        self.touchpad.as_ref().is_some_and(Touchpad::is_grabbed)
    }

    pub fn press_mask_key(&mut self) -> io::Result<()> {
        let Some(mask) = &mut self.mask else {
            return Ok(());
        };
        for value in [1, 0] {
            mask.emit(&[InputEvent::new(EventType::KEY.0, MASK_KEY.0, value)])?;
        }
        Ok(())
    }

    /// Picks up every device that is there but not in use yet.
    fn connect(&mut self) -> Vec<Input> {
        let mut inputs = Vec::new();
        for path in nodes(self.only.keyboard.as_deref()) {
            if self.keyboards.iter().any(|keyboard| keyboard.path == path) {
                continue;
            }
            if let Ok(device) = open(&path)
                && is_keyboard(&device, self.only.keyboard.is_some())
                && let Ok(held) = retry(|| device.get_key_state())
            {
                inputs.extend(self.keys.resync(device.as_raw_fd(), &held));
                log_device("keyboard", &path, &device);
                self.keyboards.push(Keyboard { path, device });
            }
        }
        if self.touchpad.is_none()
            && let Ok((path, mut touchpad)) = find_touchpad(self.only.touchpad.as_deref())
            && let Ok(touches) = touchpad.resync()
        {
            inputs.extend(touches);
            log_device("touchpad", &path, &touchpad.device);
            self.touchpad = Some(touchpad);
        }
        inputs
    }

    /// Waits for input, for a change near the config file, or until `deadline`.
    pub fn wait(&mut self, deadline: Option<Instant>) -> io::Result<Wake> {
        let mut fds = vec![
            self.input_folders.inotify.as_raw_fd(),
            self.config.inotify.as_raw_fd(),
        ];
        fds.extend(self.keyboards.iter().map(|k| k.device.as_raw_fd()));
        fds.extend(self.touchpad.iter().map(|t| t.device.as_raw_fd()));
        fds.push(self.stop_rx.as_raw_fd());
        let signal = STOP.get().map(|(stop, _)| stop.as_raw_fd());
        fds.extend(signal);
        let ready = poll(&fds, deadline)?;
        let is_ready = |fd: RawFd| ready.contains(&fd);
        if is_ready(self.stop_rx.as_raw_fd()) || signal.is_some_and(is_ready) {
            return Ok(Wake {
                inputs: Vec::new(),
                config_touched: false,
                stop: true,
            });
        }

        let mut timed = Vec::new();
        let lost = |inputs: Vec<Input>| {
            let now = SystemTime::now();
            inputs.into_iter().map(move |input| (now, input))
        };
        self.keyboards.retain_mut(|keyboard| {
            let id = keyboard.device.as_raw_fd();
            if !is_ready(id) {
                return true;
            }
            match read_keys(&mut self.keys, &mut keyboard.device) {
                Ok(read) => timed.extend(read),
                Err(error) => {
                    eprintln!("lost keyboard {}: {error}", keyboard.path.display());
                    timed.extend(lost(self.keys.resync(id, &AttributeSet::new())));
                    return false;
                }
            }
            true
        });
        if let Some(mut touchpad) = self
            .touchpad
            .take_if(|touchpad| is_ready(touchpad.device.as_raw_fd()))
        {
            match touchpad.read() {
                Ok(read) => {
                    timed.extend(read);
                    self.touchpad = Some(touchpad);
                }
                Err(error) => {
                    eprintln!("lost the touchpad: {error}");
                    timed.extend(lost(vec![Input::PadLost]));
                }
            }
        }
        // A key and a touch that arrive together must keep their order.
        timed.sort_by_key(|&(time, _)| time);
        let mut inputs: Vec<_> = timed.into_iter().map(|(_, input)| input).collect();

        // Another touchpad may differ in size, so its touches must not come with the loss of the old
        // one. The next wait returns at once.
        let pad_lost = inputs.contains(&Input::PadLost);
        if !pad_lost && is_ready(self.input_folders.inotify.as_raw_fd()) {
            self.input_folders.clear();
            self.watch_input_folders();
            inputs.extend(self.connect());
        }
        let config_touched = is_ready(self.config.inotify.as_raw_fd());
        if config_touched {
            self.config.clear();
            self.watch_config_folders();
        }
        Ok(Wake {
            inputs,
            config_touched,
            stop: false,
        })
    }

    fn watch_input_folders(&self) {
        self.input_folders.add(Path::new(INPUT_FOLDER));
        for path in [&self.only.touchpad, &self.only.keyboard]
            .into_iter()
            .flatten()
        {
            path.parent()
                .inspect(|folder| self.input_folders.add(folder));
        }
    }

    fn watch_config_folders(&self) {
        for path in link_chain(&self.config_path) {
            // From the top, so the parent reports a folder that is still missing.
            let folders: Vec<_> = path.ancestors().skip(1).collect();
            for folder in folders.into_iter().rev() {
                self.config.add(folder);
            }
        }
    }
}

/// Every link on the way to `path`, then the real path. Editing a linked file does not touch the
/// link, and the target may be missing for a while.
fn link_chain(path: &Path) -> Vec<PathBuf> {
    // The kernel gives up after as many links.
    const MAX_LINKS: usize = 40;
    let mut chain = vec![path.to_path_buf()];
    while chain.len() <= MAX_LINKS {
        let path = &chain[chain.len() - 1];
        let ancestors: Vec<_> = path.ancestors().collect();
        let link = ancestors
            .into_iter()
            .rev()
            .find_map(|link| Some((link, link.read_link().ok()?)));
        let Some((link, target)) = link else { break };
        let Ok(rest) = path.strip_prefix(link) else {
            break;
        };
        let folder = link.parent().unwrap_or(link);
        let mut next = folder.join(target);
        if !rest.as_os_str().is_empty() {
            next.push(rest);
        }
        let link = link.to_path_buf();
        let last = chain.len() - 1;
        chain[last] = link;
        chain.push(next);
    }
    chain
}

impl Watch {
    fn new(events: u32) -> io::Result<Self> {
        // SAFETY: no pointers are passed, and the new descriptor has no other owner.
        let inotify = unsafe {
            let fd = libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC);
            if fd < 0 {
                return Err(io::Error::last_os_error());
            }
            File::from_raw_fd(fd)
        };
        Ok(Self { inotify, events })
    }

    /// Does nothing if the folder is missing or watched already.
    fn add(&self, folder: &Path) {
        if let Ok(folder) = std::ffi::CString::new(folder.as_os_str().as_bytes()) {
            // SAFETY: `folder` is a C string that outlives the call.
            unsafe {
                libc::inotify_add_watch(self.inotify.as_raw_fd(), folder.as_ptr(), self.events);
            }
        }
    }

    fn clear(&mut self) {
        let mut buffer = [0; 4096];
        while self.inotify.read(&mut buffer).is_ok_and(|read| read > 0) {}
    }
}

impl Recorder {
    /// Records strokes that start once the touchpad is taken, which waits for every finger to lift.
    pub fn start() -> Result<(Self, UnboundedReceiver<RecordEvent>), String> {
        let (_, touchpad) = find_touchpad(None)?;
        Self::start_on(touchpad)
    }

    fn start_on(mut touchpad: Touchpad) -> Result<(Self, UnboundedReceiver<RecordEvent>), String> {
        touchpad
            .resync()
            .and_then(|_| touchpad.set_grab(true))
            .map_err(|error| recorder_error(&error))?;
        let (stopped, stop) = io::pipe().map_err(|e| e.to_string())?;
        let (events, receiver) = unbounded();
        let thread = thread::spawn(move || {
            if let Err(error) = record(touchpad, stopped.as_raw_fd(), &events) {
                let _ = events.unbounded_send(RecordEvent::Failed(recorder_error(&error)));
            }
        });
        let recorder = Self {
            stop: Some(stop),
            thread: Some(thread),
        };
        Ok((recorder, receiver))
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.stop = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn record(
    mut touchpad: Touchpad,
    stopped: RawFd,
    events: &UnboundedSender<RecordEvent>,
) -> io::Result<()> {
    let mut finger = None;
    let stop = STOP.get().map(|(stop, _)| stop.as_raw_fd());
    loop {
        let mut fds = vec![touchpad.device.as_raw_fd(), stopped];
        fds.extend(stop);
        let ready = poll(&fds, None)?;
        if ready.contains(&stopped) || stop.is_some_and(|fd| ready.contains(&fd)) {
            return Ok(());
        }
        for (_, touch) in touchpad.read()? {
            let Input::Touch { id, phase, at } = touch else {
                continue;
            };
            if phase == Phase::Down && finger.is_none() && touchpad.is_grabbed() {
                finger = Some(id);
            }
            if finger != Some(id) {
                continue;
            }
            let event = match phase {
                Phase::Down | Phase::Move => RecordEvent::Point(at),
                Phase::Up | Phase::Cancel => {
                    finger = None;
                    RecordEvent::end(phase)
                }
            };
            let _ = events.unbounded_send(event);
        }
        touchpad.set_grab(true)?;
    }
}

fn recorder_error(error: &io::Error) -> String {
    match error.raw_os_error() {
        Some(libc::EBUSY) => "Another program is using the touchpad".into(),
        _ => "The touchpad was disconnected".into(),
    }
}

/// Size of the touchpad Rimkey uses.
pub fn pad() -> Result<Pad, String> {
    find_touchpad(None).map(|(_, touchpad)| touchpad.pad())
}

/// Completes once a signal handled by [`exit_on_signals`] arrives.
pub fn stopped() -> impl iced::futures::Stream<Item = ()> {
    let (tx, rx) = unbounded();
    if let Some((stop, _)) = STOP.get() {
        let stop = stop.as_raw_fd();
        thread::spawn(move || {
            if poll(&[stop], None).is_ok() {
                let _ = tx.unbounded_send(());
            }
        });
    }
    rx
}

/// Lets `Devices::wait` end the process on SIGTERM, SIGINT and SIGHUP, after it has released the
/// touchpad. A second signal ends it at once.
pub fn exit_on_signals() {
    extern "C" fn stop(_: libc::c_int) {
        if let Some((_, stop)) = STOP.get() {
            // SAFETY: `write` is allowed in a signal handler, and the byte outlives the call.
            unsafe { libc::write(stop.as_raw_fd(), [0u8].as_ptr().cast(), 1) };
        }
    }
    if let Ok(pipe) = io::pipe() {
        let _ = STOP.set(pipe);
    }
    // SAFETY: all zeros is valid for `sigaction`, and the handler only calls `write`.
    unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        action.sa_sigaction = stop as extern "C" fn(libc::c_int) as libc::sighandler_t;
        action.sa_flags = libc::SA_RESTART | libc::SA_RESETHAND;
        for signal in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
            libc::sigaction(signal, &action, std::ptr::null_mut());
        }
    }
}

fn find_touchpad(only: Option<&Path>) -> Result<(PathBuf, Touchpad), String> {
    nodes(only)
        .into_iter()
        .find_map(|path| {
            let touchpad = open(&path).and_then(Touchpad::new).ok()??;
            // Only the touchpad is ever written to, see `Touchpad::release`.
            let writable = open_with(&path, File::options().read(true).write(true));
            let writable = writable.and_then(Touchpad::new).ok().flatten();
            Some((path, writable.unwrap_or(touchpad)))
        })
        .ok_or_else(|| why_missing("touchpad", only))
}

fn why_missing(what: &str, only: Option<&Path>) -> String {
    let error = nodes(only).iter().find_map(|path| match open(path) {
        Err(error) if only.is_some() || error.kind() == io::ErrorKind::PermissionDenied => {
            Some(error)
        }
        _ => None,
    });
    match (error, only) {
        (Some(error), _) if error.kind() == io::ErrorKind::PermissionDenied => {
            NO_INPUT_PERMISSION.into()
        }
        (Some(error), Some(path)) if error.kind() == io::ErrorKind::NotFound => {
            format!("{} does not exist.", path.display())
        }
        (Some(error), Some(path)) => format!("Cannot open {}: {}", path.display(), error.kind()),
        (_, Some(path)) => format!("{} is not a {what}.", path.display()),
        (_, None) => format!(
            "No {what} found. Check that it is connected and switched on, then start Rimkey again."
        ),
    }
}

fn nodes(only: Option<&Path>) -> Vec<PathBuf> {
    if let Some(path) = only {
        return vec![path.into()];
    }
    let mut nodes: Vec<(u32, PathBuf)> = std::fs::read_dir(INPUT_FOLDER)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let number = entry.file_name().to_str()?.strip_prefix("event")?.parse();
            Some((number.ok()?, entry.path()))
        })
        .collect();
    nodes.sort();
    nodes.into_iter().map(|(_, path)| path).collect()
}

fn open(path: &Path) -> io::Result<RawDevice> {
    open_with(path, File::options().read(true))
}

fn open_with(path: &Path, options: &mut OpenOptions) -> io::Result<RawDevice> {
    options.custom_flags(libc::O_NONBLOCK);
    retry(|| RawDevice::from_fd(options.open(path)?.into()))
}

/// The kernel may interrupt any request to an input device, even without a signal handler.
fn retry<T>(mut request: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    loop {
        match request() {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            result => return result,
        }
    }
}

/// Rimkey's own device has no letters, so it is never taken for a keyboard. A device that was named
/// needs only some key.
fn is_keyboard(device: &RawDevice, named: bool) -> bool {
    device.supported_keys().is_some_and(|keys| {
        keys.contains(KeyCode::KEY_A) || named && keys.iter().any(|key| key.0 < BUTTONS_START)
    })
}

fn log_device(what: &str, path: &Path, device: &RawDevice) {
    let name = device.name().unwrap_or("unnamed");
    eprintln!("{what}: {name} ({})", path.display());
}

fn read_keys(keys: &mut Keys, device: &mut RawDevice) -> io::Result<Vec<Timed>> {
    let id = device.as_raw_fd();
    Ok(match read_events(device)? {
        Some(events) => events
            .into_iter()
            .filter(|event| event.event_type() == EventType::KEY)
            .filter_map(|event| {
                let input = match event.value() {
                    0 => keys.change(id, event.code(), false),
                    1 => keys.change(id, event.code(), true),
                    _ => None,
                };
                Some((event.timestamp(), input?))
            })
            .collect(),
        None => {
            let now = SystemTime::now();
            let inputs = keys
                .resync(id, &retry(|| device.get_key_state())?)
                .into_iter();
            inputs.map(|input| (now, input)).collect()
        }
    })
}

/// `None` if the kernel dropped events. The state must then be read from the device.
fn read_events(device: &mut RawDevice) -> io::Result<Option<Vec<InputEvent>>> {
    let mut events = Vec::new();
    loop {
        match device.fetch_events() {
            Ok(more) => events.extend(more),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    let dropped = events.iter().any(|event| {
        event.event_type() == EventType::SYNCHRONIZATION
            && event.code() == SynchronizationCode::SYN_DROPPED.0
    });
    Ok((!dropped).then_some(events))
}

/// The descriptors that are readable or closed by the other side.
fn poll(fds: &[RawFd], deadline: Option<Instant>) -> io::Result<Vec<RawFd>> {
    let mut polled: Vec<_> = fds
        .iter()
        .map(|&fd| libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        })
        .collect();
    retry(|| {
        let timeout_ms = deadline.map_or(-1, |deadline| {
            let left = deadline.saturating_duration_since(Instant::now());
            // Rounded up, so the deadline has passed when the wait ends.
            (left + Duration::from_nanos(999_999)).as_millis() as libc::c_int
        });
        // SAFETY: the pointer and length describe `polled`.
        match unsafe { libc::poll(polled.as_mut_ptr(), polled.len() as _, timeout_ms) } {
            0.. => Ok(()),
            _ => Err(io::Error::last_os_error()),
        }
    })?;
    polled.retain(|poll| poll.revents != 0);
    Ok(polled.into_iter().map(|poll| poll.fd).collect())
}

fn mask_device() -> Result<VirtualDevice, String> {
    let build = || {
        VirtualDevice::builder()?
            .name("Rimkey")
            .with_keys(&AttributeSet::from_iter([MASK_KEY]))?
            .build()
    };
    retry(build).map_err(|error| match error.kind() {
        io::ErrorKind::PermissionDenied => NO_UINPUT_PERMISSION.into(),
        io::ErrorKind::NotFound => NO_UINPUT.into(),
        _ => format!("/dev/uinput: {error}"),
    })
}

fn key_code(trigger_key: TriggerKey) -> u16 {
    match trigger_key {
        TriggerKey::LeftAlt => KeyCode::KEY_LEFTALT,
        TriggerKey::RightAlt => KeyCode::KEY_RIGHTALT,
        TriggerKey::LeftCtrl => KeyCode::KEY_LEFTCTRL,
        TriggerKey::RightCtrl => KeyCode::KEY_RIGHTCTRL,
        TriggerKey::LeftSuper => KeyCode::KEY_LEFTMETA,
        TriggerKey::RightSuper => KeyCode::KEY_RIGHTMETA,
        TriggerKey::Menu => KeyCode::KEY_COMPOSE,
    }
    .0
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::os::unix::fs::PermissionsExt;

    use evdev::{AbsInfo, AbsoluteAxisCode as Abs, PropType, UinputAbsSetup};
    use iced::futures::{StreamExt, executor::block_on};

    use super::*;

    /// Like the one in tests/daemon.rs, libinput rejects it because it has no ABS_Y.
    fn virtual_pad() -> io::Result<VirtualDevice> {
        let axis = |code, max, resolution| {
            UinputAbsSetup::new(code, AbsInfo::new(0, 0, max, 0, 0, resolution))
        };
        VirtualDevice::builder()?
            .name("Rimkey test touchpad")
            .with_properties(&AttributeSet::from_iter([PropType::POINTER]))?
            .with_keys(&AttributeSet::from_iter([
                KeyCode::BTN_TOUCH,
                KeyCode::BTN_TOOL_FINGER,
                KeyCode::BTN_LEFT,
            ]))?
            .with_absolute_axis(&axis(Abs::ABS_X, 1000, 10))?
            .with_absolute_axis(&axis(Abs::ABS_MT_SLOT, 1, 0))?
            .with_absolute_axis(&axis(Abs::ABS_MT_TRACKING_ID, 65535, 0))?
            .with_absolute_axis(&axis(Abs::ABS_MT_TOOL_TYPE, 2, 0))?
            .with_absolute_axis(&axis(Abs::ABS_MT_PRESSURE, 255, 0))?
            .with_absolute_axis(&axis(Abs::ABS_MT_POSITION_X, 1000, 10))?
            .with_absolute_axis(&axis(Abs::ABS_MT_POSITION_Y, 500, 10))?
            .build()
    }

    fn is_free(path: &Path) -> bool {
        let mut other = open(path).unwrap();
        let free = retry(|| other.grab()).is_ok();
        retry(|| other.ungrab()).unwrap();
        free
    }

    /// The device and its path, or `None` to skip the test.
    fn plug_pad() -> Option<(VirtualDevice, PathBuf)> {
        if let Err(error) = File::options().write(true).open("/dev/uinput") {
            let _ = writeln!(
                io::stderr(),
                "SKIPPED: this test needs write access to /dev/uinput: {error}"
            );
            return None;
        }
        let mut pad = retry(virtual_pad).unwrap();
        let mut nodes = pad.enumerate_dev_nodes_blocking().unwrap();
        let path = nodes.next().unwrap().unwrap();
        let start = Instant::now();
        while open(&path).is_err() {
            assert!(start.elapsed() < Duration::from_secs(60));
            thread::sleep(Duration::from_millis(5));
        }
        Some((pad, path))
    }

    #[test]
    fn a_grab_is_refused_when_something_was_pressed_since_the_last_read() {
        let Some((mut pad, path)) = plug_pad() else {
            return;
        };
        let mut touchpad = Touchpad::new(open(&path).unwrap()).unwrap().unwrap();
        assert_eq!(touchpad.resync().unwrap(), []);
        let button = |value| InputEvent::new(EventType::KEY.0, KeyCode::BTN_LEFT.0, value);
        let finger = |id| InputEvent::new(EventType::ABSOLUTE.0, Abs::ABS_MT_TRACKING_ID.0, id);
        for (down, up) in [(button(1), button(0)), (finger(5), finger(-1))] {
            pad.emit(&[down]).unwrap();
            assert!(!touchpad.set_grab(true).unwrap());
            assert!(is_free(&path));
            touchpad.read().unwrap();
            assert!(!touchpad.set_grab(true).unwrap());
            pad.emit(&[up]).unwrap();
            touchpad.read().unwrap();
            assert!(touchpad.set_grab(true).unwrap());
            assert!(!is_free(&path));

            pad.emit(&[down]).unwrap();
            assert!(!touchpad.set_grab(false).unwrap());
            touchpad.read().unwrap();
            assert!(!touchpad.set_grab(false).unwrap());
            pad.emit(&[up]).unwrap();
            touchpad.read().unwrap();
            assert!(touchpad.set_grab(false).unwrap());
        }
    }

    /// Clicks arrive all the time, so some fall between the grab and the check after it.
    #[test]
    fn a_refused_grab_is_undone() {
        let Some((mut pad, path)) = plug_pad() else {
            return;
        };
        let mut touchpad = touchpad(&path);
        let (stop, stopped) = std::sync::mpsc::channel::<()>();
        let clicks = thread::spawn(move || {
            while stopped.try_recv() == Err(std::sync::mpsc::TryRecvError::Empty) {
                for value in [1, 0] {
                    let button = InputEvent::new(EventType::KEY.0, KeyCode::BTN_LEFT.0, value);
                    pad.emit(&[button]).unwrap();
                }
            }
            pad
        });
        for _ in 0..20_000 {
            touchpad.read().unwrap();
            let grabbed = touchpad.set_grab(true).unwrap();
            assert_eq!(touchpad.is_grabbed(), grabbed);
            while !touchpad.set_grab(false).unwrap() {
                touchpad.read().unwrap();
            }
        }
        drop(stop);
        let _pad = clicks.join().unwrap();
        assert!(is_free(&path));
    }

    fn tap(pad: &mut VirtualDevice, slot: i32, id: i32) {
        let event = |axis: Abs, value| InputEvent::new(EventType::ABSOLUTE.0, axis.0, value);
        for id in [id, -1] {
            pad.emit(&[
                event(Abs::ABS_MT_SLOT, slot),
                event(Abs::ABS_MT_TRACKING_ID, id),
            ])
            .unwrap();
        }
    }

    fn touchpad(path: &Path) -> Touchpad {
        let (_, mut touchpad) = find_touchpad(Some(path)).unwrap();
        touchpad.resync().unwrap();
        touchpad
    }

    /// The compositor adds up the changes it gets, so after every release it must know what the
    /// kernel knows, whatever happened during the grab.
    #[test]
    fn the_compositor_misses_nothing_of_a_grab() {
        let Some((mut pad, path)) = plug_pad() else {
            return;
        };
        let mut compositor = touchpad(&path);
        let mut rimkey = touchpad(&path);
        let mut seed = 1u32;
        let mut random = |below: i32| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 16) as i32 % below
        };
        // Tracking id and palm of each slot.
        let mut contacts = [(-1, false); 2];
        let (mut releases, mut palms) = (0, 0);
        for id in 1..2000 {
            let slot = random(2) as usize;
            let (down, palm) = contacts[slot];
            contacts[slot] = if down < 0 {
                (id, random(2) == 0)
            } else if random(2) == 0 {
                (-1, palm)
            } else {
                (down, palm || random(4) == 0)
            };
            let (tracking_id, palm) = contacts[slot];
            let mut changes = vec![
                (Abs::ABS_MT_SLOT, slot as i32),
                (Abs::ABS_MT_TRACKING_ID, tracking_id),
            ];
            if tracking_id >= 0 {
                changes.extend([
                    (Abs::ABS_MT_TOOL_TYPE, if palm { 2 } else { 0 }),
                    (Abs::ABS_MT_PRESSURE, random(255)),
                    (Abs::ABS_MT_POSITION_X, random(1000)),
                    (Abs::ABS_MT_POSITION_Y, random(500)),
                ]);
            }
            let any = contacts.iter().any(|&(id, _)| id >= 0);
            let changes = changes
                .into_iter()
                .map(|(axis, value)| InputEvent::new(EventType::ABSOLUTE.0, axis.0, value));
            let keys = [KeyCode::BTN_TOUCH, KeyCode::BTN_TOOL_FINGER]
                .map(|key| InputEvent::new(EventType::KEY.0, key.0, any.into()));
            pad.emit(&changes.chain(keys).collect::<Vec<_>>()).unwrap();
            rimkey.read().unwrap();

            if random(3) == 0 {
                let was_grabbed = rimkey.is_grabbed();
                if random(20) == 0 {
                    drop(rimkey);
                    rimkey = touchpad(&path);
                } else if !rimkey.set_grab(!was_grabbed).unwrap() {
                    // A palm is lifted first.
                    rimkey.read().unwrap();
                    if !rimkey.set_grab(!was_grabbed).unwrap() {
                        continue;
                    }
                }
                rimkey.read().unwrap();
                if was_grabbed {
                    releases += 1;
                    palms += i32::from(any);
                }
            }
            if !rimkey.is_grabbed() && random(3) == 0 {
                compositor.read().unwrap();
                assert_eq!(
                    compositor.now(),
                    touchpad(&path).now(),
                    "{id}: {contacts:?}"
                );
            }
        }
        assert!(releases > 100 && palms > 20, "{releases} {palms}");
    }

    #[test]
    fn a_slot_does_not_stay_a_palm_because_of_a_finger_nobody_read() {
        let Some((mut pad, path)) = plug_pad() else {
            return;
        };
        let mut compositor = touchpad(&path);
        let mut rimkey = touchpad(&path);
        let mut touch = |tracking_id, tool| {
            for tracking_id in [tracking_id, -1] {
                pad.emit(&[
                    InputEvent::new(
                        EventType::ABSOLUTE.0,
                        Abs::ABS_MT_TRACKING_ID.0,
                        tracking_id,
                    ),
                    InputEvent::new(EventType::ABSOLUTE.0, Abs::ABS_MT_TOOL_TYPE.0, tool),
                ])
                .unwrap();
            }
        };
        touch(1, 2);
        rimkey.read().unwrap();
        assert!(rimkey.set_grab(true).unwrap());
        touch(2, 0);
        drop(rimkey);
        touch(3, 0);
        let phases: Vec<_> = compositor
            .read()
            .unwrap()
            .into_iter()
            .filter_map(|(_, input)| match input {
                Input::Touch { id: 3, phase, .. } => Some(phase),
                _ => None,
            })
            .collect();
        assert_eq!(phases, [Phase::Down, Phase::Up]);
    }

    #[test]
    fn a_btn_touch_stuck_down_during_a_grab_is_released_safely() {
        let Some((mut pad, path)) = plug_pad() else {
            return;
        };
        let mut compositor = touchpad(&path);
        let mut rimkey = touchpad(&path);
        assert!(rimkey.set_grab(true).unwrap());

        // A touch lands with BTN_TOUCH and BTN_TOOL_FINGER, and Rimkey drops before reading it.
        pad.emit(&[
            InputEvent::new(EventType::ABSOLUTE.0, Abs::ABS_MT_SLOT.0, 1),
            InputEvent::new(EventType::ABSOLUTE.0, Abs::ABS_MT_TRACKING_ID.0, 5),
            InputEvent::new(EventType::ABSOLUTE.0, Abs::ABS_MT_POSITION_X.0, 400),
            InputEvent::new(EventType::ABSOLUTE.0, Abs::ABS_MT_POSITION_Y.0, 200),
            InputEvent::new(EventType::KEY.0, KeyCode::BTN_TOUCH.0, 1),
            InputEvent::new(EventType::KEY.0, KeyCode::BTN_TOOL_FINGER.0, 1),
        ])
        .unwrap();
        drop(rimkey);

        compositor.read().unwrap();
        assert_eq!(compositor.now(), touchpad(&path).now());

        // Also when BTN_TOUCH stays stuck down after the tracking id lifts before set_grab(false).
        let mut rimkey = touchpad(&path);
        pad.emit(&[
            InputEvent::new(EventType::ABSOLUTE.0, Abs::ABS_MT_TRACKING_ID.0, -1),
            InputEvent::new(EventType::KEY.0, KeyCode::BTN_TOUCH.0, 0),
            InputEvent::new(EventType::KEY.0, KeyCode::BTN_TOOL_FINGER.0, 0),
        ])
        .unwrap();
        rimkey.read().unwrap();
        compositor.read().unwrap();
        assert!(rimkey.set_grab(true).unwrap());
        pad.emit(&[
            InputEvent::new(EventType::ABSOLUTE.0, Abs::ABS_MT_TRACKING_ID.0, 6),
            InputEvent::new(EventType::KEY.0, KeyCode::BTN_TOUCH.0, 1),
            InputEvent::new(EventType::KEY.0, KeyCode::BTN_TOOL_FINGER.0, 1),
        ])
        .unwrap();
        pad.emit(&[InputEvent::new(
            EventType::ABSOLUTE.0,
            Abs::ABS_MT_TRACKING_ID.0,
            -1,
        )])
        .unwrap();
        rimkey.read().unwrap();
        assert!(rimkey.set_grab(false).unwrap());
        compositor.read().unwrap();
        assert_eq!(compositor.now(), touchpad(&path).now());
    }

    #[test]
    fn repeat_tool_types_restores_every_slot_tool_type_on_release() {
        let Some((mut pad, path)) = plug_pad() else {
            return;
        };
        let mut compositor = touchpad(&path);
        let mut emit = |changes: &[(Abs, i32)]| {
            let events: Vec<_> = changes
                .iter()
                .map(|&(axis, value)| InputEvent::new(EventType::ABSOLUTE.0, axis.0, value))
                .collect();
            pad.emit(&events).unwrap();
        };

        for use_drop in [false, true] {
            let mut rimkey = touchpad(&path);
            emit(&[
                (Abs::ABS_MT_SLOT, 0),
                (Abs::ABS_MT_TRACKING_ID, 1),
                (Abs::ABS_MT_TOOL_TYPE, 2),
            ]);
            emit(&[(Abs::ABS_MT_TRACKING_ID, -1)]);
            emit(&[
                (Abs::ABS_MT_SLOT, 1),
                (Abs::ABS_MT_TRACKING_ID, 2),
                (Abs::ABS_MT_TOOL_TYPE, 0),
            ]);
            emit(&[(Abs::ABS_MT_TRACKING_ID, -1)]);
            rimkey.read().unwrap();
            compositor.read().unwrap();

            assert!(rimkey.set_grab(true).unwrap());
            emit(&[
                (Abs::ABS_MT_SLOT, 0),
                (Abs::ABS_MT_TRACKING_ID, 3),
                (Abs::ABS_MT_TOOL_TYPE, 0),
            ]);
            emit(&[(Abs::ABS_MT_TRACKING_ID, -1)]);
            emit(&[
                (Abs::ABS_MT_SLOT, 1),
                (Abs::ABS_MT_TRACKING_ID, 4),
                (Abs::ABS_MT_TOOL_TYPE, 2),
            ]);
            emit(&[(Abs::ABS_MT_TRACKING_ID, -1)]);
            rimkey.read().unwrap();
            if use_drop {
                drop(rimkey);
            } else {
                assert!(rimkey.set_grab(false).unwrap());
            }

            compositor.read().unwrap();
            assert_eq!(compositor.now(), touchpad(&path).now(), "{use_drop}");

            emit(&[
                (Abs::ABS_MT_SLOT, 0),
                (Abs::ABS_MT_TRACKING_ID, 5),
                (Abs::ABS_MT_TOOL_TYPE, 0),
            ]);
            emit(&[(Abs::ABS_MT_TRACKING_ID, -1)]);
            let inputs = compositor.read().unwrap();
            assert!(
                inputs.iter().any(|(_, input)| matches!(
                    input,
                    Input::Touch {
                        id: 5,
                        phase: Phase::Down,
                        ..
                    }
                )),
                "{use_drop}"
            );
        }
    }

    #[test]
    fn a_resting_palm_is_lifted_before_grab_and_restored_on_release() {
        let Some((mut pad, path)) = plug_pad() else {
            return;
        };
        let mut compositor = touchpad(&path);
        let mut rimkey = touchpad(&path);
        let mut emit = |abs: &[(Abs, i32)], keys: &[(KeyCode, i32)]| {
            let events: Vec<_> = abs
                .iter()
                .map(|&(axis, value)| InputEvent::new(EventType::ABSOLUTE.0, axis.0, value))
                .chain(
                    keys.iter()
                        .map(|&(key, value)| InputEvent::new(EventType::KEY.0, key.0, value)),
                )
                .collect();
            pad.emit(&events).unwrap();
        };

        emit(
            &[
                (Abs::ABS_MT_SLOT, 1),
                (Abs::ABS_MT_TRACKING_ID, 1),
                (Abs::ABS_MT_TOOL_TYPE, 2),
                (Abs::ABS_MT_POSITION_X, 200),
                (Abs::ABS_MT_POSITION_Y, 100),
            ],
            &[(KeyCode::BTN_TOUCH, 1), (KeyCode::BTN_TOOL_FINGER, 1)],
        );
        rimkey.read().unwrap();
        compositor.read().unwrap();

        // First attempt lifts the palm for the compositor; second takes the pad.
        assert!(!rimkey.set_grab(true).unwrap());
        compositor.read().unwrap();
        assert_eq!(compositor.now(), touchpad(&path).now());
        rimkey.read().unwrap();
        assert!(rimkey.set_grab(true).unwrap());

        // Driver re-reports the palm while grabbed, and a finger taps slot 0.
        emit(
            &[
                (Abs::ABS_MT_SLOT, 1),
                (Abs::ABS_MT_TRACKING_ID, 2),
                (Abs::ABS_MT_TOOL_TYPE, 2),
                (Abs::ABS_MT_SLOT, 0),
                (Abs::ABS_MT_TRACKING_ID, 3),
                (Abs::ABS_MT_TOOL_TYPE, 0),
                (Abs::ABS_MT_POSITION_X, 600),
                (Abs::ABS_MT_POSITION_Y, 300),
            ],
            &[],
        );
        emit(&[(Abs::ABS_MT_SLOT, 0), (Abs::ABS_MT_TRACKING_ID, -1)], &[]);
        rimkey.read().unwrap();
        assert!(rimkey.set_grab(false).unwrap());

        compositor.read().unwrap();
        assert_eq!(compositor.now(), touchpad(&path).now());
    }

    #[test]
    fn back_to_restores_slot_and_axes_after_release() {
        let Some((mut pad, path)) = plug_pad() else {
            return;
        };
        let mut compositor = touchpad(&path);
        let mut rimkey = touchpad(&path);
        let mut emit = |changes: &[(Abs, i32)]| {
            let events: Vec<_> = changes
                .iter()
                .map(|&(axis, value)| InputEvent::new(EventType::ABSOLUTE.0, axis.0, value))
                .collect();
            pad.emit(&events).unwrap();
        };

        emit(&[
            (Abs::ABS_MT_SLOT, 1),
            (Abs::ABS_MT_TRACKING_ID, 1),
            (Abs::ABS_MT_POSITION_X, 750),
            (Abs::ABS_MT_POSITION_Y, 250),
            (Abs::ABS_MT_PRESSURE, 90),
        ]);
        emit(&[(Abs::ABS_MT_TRACKING_ID, -1)]);
        rimkey.read().unwrap();
        compositor.read().unwrap();

        assert!(rimkey.set_grab(true).unwrap());
        emit(&[
            (Abs::ABS_MT_SLOT, 0),
            (Abs::ABS_MT_TRACKING_ID, 2),
            (Abs::ABS_MT_POSITION_X, 100),
            (Abs::ABS_MT_POSITION_Y, 50),
            (Abs::ABS_MT_PRESSURE, 20),
        ]);
        emit(&[(Abs::ABS_MT_TRACKING_ID, -1)]);
        rimkey.read().unwrap();
        assert!(rimkey.set_grab(false).unwrap());

        compositor.read().unwrap();
        assert_eq!(compositor.now(), touchpad(&path).now());

        // Touch again without repeating slot or coordinates: compositor sees slot 1 at (750, 250).
        emit(&[(Abs::ABS_MT_TRACKING_ID, 3)]);
        let inputs = compositor.read().unwrap();
        assert_eq!(
            inputs,
            [(
                inputs[0].0,
                Input::Touch {
                    id: 3,
                    phase: Phase::Down,
                    at: [75.0, 25.0],
                }
            )]
        );
    }

    /// Two ids in a row without a lift between them would be one too many for the compositor.
    #[test]
    fn a_palm_that_takes_the_place_of_another_during_a_grab_is_a_lift_and_a_landing() {
        let Some((mut pad, path)) = plug_pad() else {
            return;
        };
        let mut compositor = open(&path).unwrap();
        let mut rimkey = touchpad(&path);
        let mut set = |tracking_id| {
            let event = |axis: Abs, value| InputEvent::new(EventType::ABSOLUTE.0, axis.0, value);
            pad.emit(&[
                event(Abs::ABS_MT_TRACKING_ID, tracking_id),
                event(Abs::ABS_MT_TOOL_TYPE, 2),
            ])
            .unwrap();
        };
        set(1);
        rimkey.read().unwrap();
        assert!(!rimkey.set_grab(true).unwrap(), "the palm is lifted first");
        rimkey.read().unwrap();
        assert!(rimkey.set_grab(true).unwrap());
        set(-1);
        set(2);
        rimkey.read().unwrap();
        assert!(rimkey.set_grab(false).unwrap());
        set(2);
        let ids: Vec<_> = read_events(&mut compositor)
            .unwrap()
            .unwrap()
            .into_iter()
            .filter(|event| event.code() == Abs::ABS_MT_TRACKING_ID.0)
            .map(|event| event.value())
            .collect();
        assert_eq!(ids, [1, -1, 2]);
    }

    #[test]
    fn a_touchpad_without_write_access_can_be_taken_and_released() {
        let Some((mut pad, path)) = plug_pad() else {
            return;
        };
        let mut touchpad = Touchpad::new(open(&path).unwrap()).unwrap().unwrap();
        touchpad.resync().unwrap();
        assert!(touchpad.set_grab(true).unwrap());
        tap(&mut pad, 1, 5);
        touchpad.read().unwrap();
        assert!(touchpad.set_grab(false).unwrap());
        assert!(is_free(&path));
    }

    #[test]
    fn every_link_on_the_way_is_watched() {
        let folder = std::env::temp_dir().join(format!("rimkey-links-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(folder.join("config")).unwrap();
        let folder = folder.canonicalize().unwrap();
        let link = std::os::unix::fs::symlink::<&str, PathBuf>;
        link("../dots/rimkey", folder.join("config/rimkey")).unwrap();
        assert_eq!(
            link_chain(&folder.join("config/rimkey/config.toml")),
            [
                folder.join("config/rimkey"),
                folder.join("config/../dots/rimkey/config.toml")
            ]
        );
        link("loop", folder.join("loop")).unwrap();
        assert_eq!(link_chain(&folder.join("loop")).len(), 41);
        let plain = folder.join("config/other.toml");
        assert_eq!(link_chain(&plain), [plain]);
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn recorder_waits_for_a_lift_and_gives_the_touchpad_back() {
        let Some((mut pad, path)) = plug_pad() else {
            return;
        };
        let start = Instant::now();
        let mut touch = |id, x, y| {
            let event = |axis: Abs, value| InputEvent::new(EventType::ABSOLUTE.0, axis.0, value);
            pad.emit(&[
                event(Abs::ABS_MT_TRACKING_ID, id),
                event(Abs::ABS_MT_POSITION_X, x),
                event(Abs::ABS_MT_POSITION_Y, y),
            ])
            .unwrap();
        };

        touch(1, 100, 100);
        let touchpad = Touchpad::new(open(&path).unwrap()).unwrap().unwrap();
        assert_eq!(touchpad.pad().width_mm, 100.0);
        let (recorder, mut events) = Recorder::start_on(touchpad).unwrap();
        assert!(is_free(&path), "the finger that clicked is still down");
        touch(1, 110, 100);
        touch(-1, 110, 100);

        // Strokes from before the Recorder has the touchpad are not reported.
        let mut received = Vec::new();
        while received.is_empty() {
            assert!(start.elapsed() < Duration::from_secs(60));
            touch(2, 200, 300);
            touch(2, 210, 300);
            touch(-1, 210, 300);
            thread::sleep(Duration::from_millis(20));
            received.extend(events.try_recv());
        }
        assert!(!is_free(&path));
        received.extend((0..2).map(|_| block_on(events.next()).unwrap()));
        assert_eq!(
            received,
            [
                RecordEvent::Point([20.0, 30.0]),
                RecordEvent::Point([21.0, 30.0]),
                RecordEvent::Lift
            ]
        );

        touch(3, 200, 300);
        drop(recorder);
        assert!(is_free(&path), "free as soon as the drop returns");

        let touchpad = Touchpad::new(open(&path).unwrap()).unwrap().unwrap();
        let (_recorder, mut events) = Recorder::start_on(touchpad).unwrap();
        drop(pad);
        assert!(matches!(
            block_on(events.next()),
            Some(RecordEvent::Failed(_))
        ));
    }

    #[test]
    fn recorder_restores_the_touchpad_on_a_signal() {
        use std::io::{BufRead, BufReader};
        use std::os::unix::process::CommandExt;
        use std::process::{Command, Stdio};

        if let Some(path) = std::env::var_os("RIMKEY_RECORDER_TEST_PAD") {
            exit_on_signals();
            let (_, touchpad) = find_touchpad(Some(Path::new(&path))).unwrap();
            let (recorder, mut events) = Recorder::start_on(touchpad).unwrap();
            println!("grabbed");
            let _ = io::stdout().flush();
            while let Some(event) = block_on(events.next()) {
                if matches!(event, RecordEvent::Lift) {
                    println!("lifted");
                    let _ = io::stdout().flush();
                }
            }
            drop(recorder);
            return;
        }

        for signal in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
            let Some((mut pad, path)) = plug_pad() else {
                return;
            };
            let mut compositor = touchpad(&path);
            let mut emit = |changes: &[(Abs, i32)]| {
                let events: Vec<_> = changes
                    .iter()
                    .map(|&(axis, value)| InputEvent::new(EventType::ABSOLUTE.0, axis.0, value))
                    .collect();
                pad.emit(&events).unwrap();
            };

            emit(&[
                (Abs::ABS_MT_SLOT, 1),
                (Abs::ABS_MT_TRACKING_ID, 1),
                (Abs::ABS_MT_TOOL_TYPE, 2),
                (Abs::ABS_MT_POSITION_X, 100),
                (Abs::ABS_MT_POSITION_Y, 100),
            ]);
            emit(&[(Abs::ABS_MT_TRACKING_ID, -1)]);
            compositor.read().unwrap();

            let mut command = Command::new(std::env::current_exe().unwrap());
            command
                .args([
                    "--exact",
                    "platform::linux::tests::recorder_restores_the_touchpad_on_a_signal",
                    "--nocapture",
                ])
                .env("RIMKEY_RECORDER_TEST_PAD", &path)
                .stdout(Stdio::piped());
            // SAFETY: `signal` is async-signal-safe and takes no pointers.
            unsafe {
                command.pre_exec(|| {
                    libc::signal(libc::SIGHUP, libc::SIG_DFL);
                    Ok(())
                });
            }
            let mut child = command.spawn().unwrap();
            let mut stdout = BufReader::new(child.stdout.take().unwrap()).lines();
            let mut expect_line = |wanted: &str| {
                for line in &mut stdout {
                    if line.unwrap() == wanted {
                        return;
                    }
                }
                panic!("never saw {wanted:?}");
            };
            expect_line("grabbed");
            assert!(!is_free(&path));

            emit(&[
                (Abs::ABS_MT_SLOT, 1),
                (Abs::ABS_MT_TRACKING_ID, 2),
                (Abs::ABS_MT_TOOL_TYPE, 0),
                (Abs::ABS_MT_POSITION_X, 120),
                (Abs::ABS_MT_POSITION_Y, 120),
            ]);
            emit(&[(Abs::ABS_MT_TRACKING_ID, -1)]);
            expect_line("lifted");

            emit(&[
                (Abs::ABS_MT_SLOT, 0),
                (Abs::ABS_MT_TRACKING_ID, 3),
                (Abs::ABS_MT_TOOL_TYPE, 0),
                (Abs::ABS_MT_POSITION_X, 200),
                (Abs::ABS_MT_POSITION_Y, 200),
            ]);
            emit(&[(Abs::ABS_MT_TRACKING_ID, -1)]);
            expect_line("lifted");

            // SAFETY: child is still alive and has not been waited for.
            assert_eq!(unsafe { libc::kill(child.id() as i32, signal) }, 0);
            let start = Instant::now();
            let status = loop {
                if let Some(status) = child.try_wait().unwrap() {
                    break status;
                }
                if start.elapsed() > Duration::from_secs(2) {
                    let _ = child.kill();
                    let _ = child.wait();
                    panic!("recorder did not exit on signal {signal}");
                }
                thread::sleep(Duration::from_millis(10));
            };
            assert!(status.success(), "{signal}: {status}");
            assert!(is_free(&path));

            compositor.read().unwrap();
            assert_eq!(compositor.now(), touchpad(&path).now(), "{signal}");

            // Slot 1 must still be known as a finger slot and current in the compositor.
            emit(&[
                (Abs::ABS_MT_TRACKING_ID, 4),
                (Abs::ABS_MT_TOOL_TYPE, 0),
                (Abs::ABS_MT_POSITION_X, 150),
                (Abs::ABS_MT_POSITION_Y, 150),
            ]);
            emit(&[(Abs::ABS_MT_TRACKING_ID, -1)]);
            let phases: Vec<_> = compositor
                .read()
                .unwrap()
                .into_iter()
                .filter_map(|(_, input)| match input {
                    Input::Touch { id: 4, phase, .. } => Some(phase),
                    _ => None,
                })
                .collect();
            assert_eq!(phases, [Phase::Down, Phase::Up], "{signal}");
        }
    }

    #[test]
    fn a_permission_fix_is_noticed() {
        let dir = std::env::temp_dir().join(format!("rimkey-test-watch-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("config.toml");
        std::fs::write(&file, "").unwrap();
        let watch = Watch::new(CONFIG_WATCH_EVENTS).unwrap();
        watch.add(&dir);
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
        let read = (&watch.inotify).read(&mut [0u8; 4096]);
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(
            read.is_ok_and(|n| n > 0),
            "no event, the daemon never reads again"
        );
    }
}
