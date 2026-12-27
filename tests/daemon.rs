//! Drives the real binary in a dry run with a virtual touchpad and keyboard.
#![cfg(target_os = "linux")]

mod compositor;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{OpenOptionsExt, symlink};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::thread;
use std::time::{Duration, Instant};

use evdev::raw_stream::RawDevice;
use evdev::uinput::VirtualDevice;
use evdev::{
    AbsInfo, AbsoluteAxisCode as Abs, AttributeSet, EventType, InputEvent, KeyCode, PropType,
    UinputAbsSetup,
};

const UNITS_PER_MM: f32 = 32.0;
const SLOTS: usize = 5;
const TIMEOUT: Duration = Duration::from_secs(20);
const ALT: KeyCode = KeyCode::KEY_LEFTALT;
const OTHER: KeyCode = KeyCode::KEY_B;
const LEFT_BUTTON: KeyCode = KeyCode::BTN_LEFT;

/// Default Zones on the 101 x 52 mm touchpad.
const LEFT: [f32; 2] = [5.0, 30.0];
const RIGHT: [f32; 2] = [96.0, 30.0];
const BOTTOM: [f32; 2] = [50.0, 47.0];
const PLAY_PAUSE: [f32; 2] = [30.0, 5.0];
const CANVAS: [f32; 2] = [50.0, 25.0];

struct Rig {
    folder: PathBuf,
    pad: Option<VirtualDevice>,
    keyboard: Option<VirtualDevice>,
    daemon: Child,
    outputs: Receiver<(String, Instant)>,
    log: Receiver<(String, Instant)>,
    next_finger: i32,
}

impl Rig {
    /// `None` skips the test.
    fn start() -> Option<Self> {
        Self::with(|_| {})
    }

    fn with(prepare: impl FnOnce(&mut Self)) -> Option<Self> {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        if let Err(error) = fs::File::options().write(true).open("/dev/uinput") {
            // Written directly because the test harness hides what passing tests print.
            let _ = writeln!(
                io::stderr(),
                "SKIPPED: this test needs write access to /dev/uinput: {error}"
            );
            return None;
        }
        let folder = std::env::temp_dir().join(format!(
            "rimkey-test-{}-{}",
            std::process::id(),
            COUNT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(folder.join("config")).unwrap();
        let mut rig = Self {
            daemon: Command::new("true").spawn().unwrap(),
            pad: None,
            keyboard: None,
            outputs: channel().1,
            log: channel().1,
            next_finger: 0,
            folder,
        };
        rig.plug_pad();
        rig.plug_keyboard();
        prepare(&mut rig);
        rig.daemon.wait().unwrap();
        rig.daemon = rig.command().spawn().unwrap();
        rig.outputs = lines(rig.daemon.stdout.take().unwrap());
        rig.log = lines(rig.daemon.stderr.take().unwrap());
        rig.expect_log("ready");
        Some(rig)
    }

    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_rimkey"));
        command
            .args(["daemon", "--dry-run", "--touchpad"])
            .arg(self.folder.join("pad"))
            .arg("--keyboard")
            .arg(self.folder.join("keyboard"))
            .env("XDG_CONFIG_HOME", self.folder.join("config"))
            .env("XDG_RUNTIME_DIR", &self.folder)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // A non-interactive runner may mask SIGHUP with SIG_IGN.
        // SAFETY: `signal` is async-signal-safe and takes no pointers.
        unsafe {
            command.pre_exec(|| {
                libc::signal(libc::SIGHUP, libc::SIG_DFL);
                Ok(())
            });
        }
        command
    }

    fn plug_pad(&mut self) {
        self.plug_pad_of_width(3234);
    }

    fn plug_pad_of_width(&mut self, width: i32) {
        let mut pad = retry(|| virtual_pad(width)).unwrap();
        link(&mut pad, &self.folder.join("pad"));
        self.pad = Some(pad);
    }

    fn plug_keyboard(&mut self) {
        let mut keyboard = retry(virtual_keyboard).unwrap();
        link(&mut keyboard, &self.folder.join("keyboard"));
        self.keyboard = Some(keyboard);
    }

    /// Another test's device may get the same event number, so the link must go first.
    fn unplug(&self, link: &str) {
        fs::remove_file(self.folder.join(link)).unwrap();
    }

    fn key(&mut self, key: KeyCode, down: bool) {
        let event = InputEvent::new(EventType::KEY.0, key.0, down.into());
        self.keyboard.as_mut().unwrap().emit(&[event]).unwrap();
    }

    fn button(&mut self, button: KeyCode, down: bool) {
        let event = InputEvent::new(EventType::KEY.0, button.0, down.into());
        self.pad.as_mut().unwrap().emit(&[event]).unwrap();
    }

    fn frame(&mut self, changes: &[(Abs, i32)]) {
        let events: Vec<_> = changes
            .iter()
            .map(|&(axis, value)| InputEvent::new(EventType::ABSOLUTE.0, axis.0, value))
            .collect();
        self.pad.as_mut().unwrap().emit(&events).unwrap();
    }

    fn down(&mut self, at: [f32; 2]) {
        self.next_finger += 1;
        let id = self.next_finger;
        self.frame(&[
            (Abs::ABS_MT_TRACKING_ID, id),
            (Abs::ABS_MT_POSITION_X, (at[0] * UNITS_PER_MM) as i32),
            (Abs::ABS_MT_POSITION_Y, (at[1] * UNITS_PER_MM) as i32),
        ]);
    }

    fn slide(&mut self, to: [f32; 2]) {
        self.frame(&[
            (Abs::ABS_MT_POSITION_X, (to[0] * UNITS_PER_MM) as i32),
            (Abs::ABS_MT_POSITION_Y, (to[1] * UNITS_PER_MM) as i32),
        ]);
    }

    fn up(&mut self) {
        self.frame(&[(Abs::ABS_MT_TRACKING_ID, -1)]);
    }

    /// Exactly these outputs come next.
    #[track_caller]
    fn expect(&self, outputs: &[&str]) {
        for expected in outputs {
            match self.outputs.recv_timeout(TIMEOUT) {
                Ok((output, _)) => assert_eq!(output, *expected),
                Err(error) => panic!("no {expected}: {error}"),
            }
        }
    }

    #[track_caller]
    fn expect_silence(&self) {
        let output = self.outputs.recv_timeout(Duration::from_millis(250));
        assert_eq!(output, Err(RecvTimeoutError::Timeout));
    }

    #[track_caller]
    fn expect_log(&self, start: &str) {
        let mut seen = Vec::new();
        while let Ok((line, _)) = self.log.recv_timeout(TIMEOUT) {
            if line.starts_with(start) {
                return;
            }
            seen.push(line);
        }
        panic!("no {start:?} in {seen:#?}");
    }

    /// Zone Mode with the Overlay up and no finger down.
    fn enter(&mut self) {
        self.key(ALT, true);
        self.expect(&["Grab"]);
        self.down(CANVAS);
        self.expect(&["ShowOverlay", "MaskKey"]);
        self.up();
    }

    fn leave(&mut self) {
        self.key(ALT, false);
        self.expect(&["HideOverlay", "Release"]);
    }

    /// Whether another program can take the touchpad.
    fn is_free(&self) -> bool {
        let mut other = retry(|| RawDevice::open(self.folder.join("pad"))).unwrap();
        match retry(|| other.grab()) {
            Ok(()) => {
                // Closing is not enough: a child being started by another test shares the file.
                retry(|| other.ungrab()).unwrap();
                true
            }
            Err(error) if error.raw_os_error() == Some(libc::EBUSY) => false,
            Err(error) => panic!("{error}"),
        }
    }

    fn signal(&self, signal: i32) {
        // SAFETY: no memory is involved, and the child has not been waited for.
        assert_eq!(
            unsafe { libc::kill(self.daemon.id() as i32, signal) },
            0,
            "kill"
        );
    }

    /// Returns only once the daemon has stopped. Until then it could still see a part of what
    /// happens next.
    fn stall(&self) {
        self.signal(libc::SIGSTOP);
        let mut status = 0;
        // SAFETY: `status` is valid, and `Child` has not waited for the process.
        unsafe { libc::waitpid(self.daemon.id() as i32, &mut status, libc::WUNTRACED) };
        assert!(libc::WIFSTOPPED(status), "{status}");
    }

    fn write_config(&self, text: &str) {
        let folder = self.folder.join("config/rimkey");
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("config.toml"), text).unwrap();
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = self.daemon.kill();
        let _ = self.daemon.wait();
        let _ = fs::remove_dir_all(&self.folder);
    }
}

/// Knows of the touchpad what a compositor knows: the state when it was opened and every change since.
struct Reader {
    pad: RawDevice,
    state: PadState,
}

/// The current slot, the values of every slot for each axis, and the keys that are down.
type PadState = (i32, BTreeMap<u16, [i32; SLOTS]>, BTreeSet<u16>);

impl Reader {
    fn open(rig: &Rig) -> Self {
        let file = fs::File::options()
            .read(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(rig.folder.join("pad"))
            .unwrap();
        let pad = retry(|| RawDevice::from_fd(file.try_clone()?.into())).unwrap();
        let state = Self::truth(&pad);
        Self { pad, state }
    }

    /// What the kernel knows.
    fn truth(pad: &RawDevice) -> PadState {
        let slots = |axis: Abs| {
            let mut buffer = [0i32; SLOTS + 1];
            buffer[0] = axis.0.into();
            let eviocgmtslots = 0x8000_450a | (size_of_val(&buffer) as u64) << 16;
            // SAFETY: the kernel writes at most the size in the request, which is the buffer's.
            retry(|| {
                match unsafe {
                    libc::ioctl(pad.as_raw_fd(), eviocgmtslots as _, buffer.as_mut_ptr())
                } {
                    0.. => Ok(()),
                    _ => Err(io::Error::last_os_error()),
                }
            })
            .unwrap();
            (axis.0, buffer[1..].try_into().unwrap())
        };
        let axes = [
            Abs::ABS_MT_TRACKING_ID,
            Abs::ABS_MT_TOOL_TYPE,
            Abs::ABS_MT_POSITION_X,
            Abs::ABS_MT_POSITION_Y,
        ];
        let slot = retry(|| pad.get_abs_state()).unwrap()[usize::from(Abs::ABS_MT_SLOT.0)].value;
        let keys = retry(|| pad.get_key_state()).unwrap();
        (
            slot,
            axes.map(slots).into(),
            keys.iter().map(|key| key.0).collect(),
        )
    }

    fn read(&mut self) {
        let (slot, axes, keys) = &mut self.state;
        while let Ok(events) = retry(|| Ok(self.pad.fetch_events()?.collect::<Vec<_>>())) {
            for event in events {
                match (event.event_type(), event.code()) {
                    (EventType::ABSOLUTE, code) if code == Abs::ABS_MT_SLOT.0 => {
                        *slot = event.value();
                    }
                    (EventType::ABSOLUTE, code) => {
                        if let Some(values) = axes.get_mut(&code) {
                            values[*slot as usize] = event.value();
                        }
                    }
                    (EventType::KEY, code) if event.value() == 0 => {
                        keys.remove(&code);
                    }
                    (EventType::KEY, code) => {
                        keys.insert(code);
                    }
                    _ => {}
                }
            }
        }
    }

    #[track_caller]
    fn expect_the_truth(&mut self) {
        let start = Instant::now();
        loop {
            self.read();
            let truth = Self::truth(&self.pad);
            if self.state == truth {
                return;
            }
            if start.elapsed() > Duration::from_secs(2) {
                assert_eq!(self.state, truth);
            }
            thread::sleep(Duration::from_millis(5));
        }
    }
}

fn lines(stream: impl Read + Send + 'static) -> Receiver<(String, Instant)> {
    let (sender, receiver) = channel();
    thread::spawn(move || {
        for line in BufReader::new(stream).lines().map_while(Result::ok) {
            if sender.send((line, Instant::now())).is_err() {
                break;
            }
        }
    });
    receiver
}

/// A config with one Button on the top edge.
fn button(action: &str) -> String {
    format!("[edges.top.behavior]\nbuttons = [{{ label = \"B\", action = \"{action}\" }}]\n")
}

/// Points `link` at the device once it may be opened.
fn link(device: &mut VirtualDevice, link: &Path) {
    let node = device
        .enumerate_dev_nodes_blocking()
        .unwrap()
        .next()
        .unwrap()
        .unwrap();
    let start = Instant::now();
    while let Err(error) = fs::File::open(&node) {
        assert!(start.elapsed() < TIMEOUT, "{}: {error}", node.display());
        thread::sleep(Duration::from_millis(5));
    }
    let _ = fs::remove_file(link);
    symlink(node, link).unwrap();
}

/// The kernel may interrupt any request to an input device.
fn retry<T>(mut request: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    loop {
        match request() {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            result => return result,
        }
    }
}

/// libinput rejects a device with only one of ABS_X and ABS_Y, so the real pointer never moves.
fn virtual_pad(width: i32) -> io::Result<VirtualDevice> {
    let axis = |code, max, resolution| {
        UinputAbsSetup::new(code, AbsInfo::new(0, 0, max, 0, 0, resolution))
    };
    let mut builder = VirtualDevice::builder()?
        .name("Rimkey test touchpad")
        .with_properties(&AttributeSet::from_iter([PropType::POINTER]))?
        .with_keys(&AttributeSet::from_iter([
            KeyCode::BTN_TOUCH,
            KeyCode::BTN_TOOL_FINGER,
            LEFT_BUTTON,
            KeyCode::BTN_RIGHT,
        ]))?;
    for axis in [
        axis(Abs::ABS_X, 3234, 32),
        axis(Abs::ABS_MT_SLOT, SLOTS as i32 - 1, 0),
        axis(Abs::ABS_MT_TRACKING_ID, 65535, 0),
        axis(Abs::ABS_MT_TOOL_TYPE, 2, 0),
        axis(Abs::ABS_MT_POSITION_X, width, 32),
        axis(Abs::ABS_MT_POSITION_Y, 1661, 32),
    ] {
        builder = builder.with_absolute_axis(&axis)?;
    }
    builder.build()
}

/// libinput ignores joysticks, so no window sees the keys. Without KEY_A a Rimkey that is already
/// running does not take it for a keyboard.
fn virtual_keyboard() -> io::Result<VirtualDevice> {
    let axis = |code| UinputAbsSetup::new(code, AbsInfo::new(0, -100, 100, 0, 0, 0));
    VirtualDevice::builder()?
        .name("Rimkey test keyboard")
        .with_keys(&AttributeSet::from_iter([
            ALT,
            OTHER,
            KeyCode::KEY_RIGHTCTRL,
            KeyCode::BTN_TRIGGER,
            KeyCode::BTN_THUMB,
            KeyCode::BTN_THUMB2,
        ]))?
        .with_absolute_axis(&axis(Abs::ABS_X))?
        .with_absolute_axis(&axis(Abs::ABS_Y))?
        .build()
}

#[test]
fn slides_on_every_edge() {
    let Some(mut rig) = Rig::start() else { return };
    rig.enter();
    for (start, end, output) in [
        (RIGHT, [96.0, 25.0], "Adjust { level: Volume, percent: 10 }"),
        (
            LEFT,
            [5.0, 35.0],
            "Adjust { level: Brightness, percent: -10 }",
        ),
        (BOTTOM, [58.5, 47.0], "Seek { seconds: 5 }"),
        (BOTTOM, [33.5, 47.0], "Seek { seconds: -10 }"),
    ] {
        rig.down(start);
        rig.slide(end);
        rig.expect(&[output]);
        rig.up();
    }
    rig.leave();
    rig.expect_silence();
}

#[test]
fn buttons_and_shapes() {
    let Some(mut rig) = Rig::start() else { return };
    rig.enter();
    rig.down(PLAY_PAUSE);
    rig.expect_silence();
    rig.up();
    rig.expect(&["Run(PlayPause)"]);

    rig.down(PLAY_PAUSE);
    rig.slide(CANVAS);
    rig.up();

    let circle = |i: i32| {
        let angle = i as f32 / 40.0 * std::f32::consts::TAU;
        [50.0 + 10.0 * angle.cos(), 25.0 + 10.0 * angle.sin()]
    };
    rig.down(circle(0));
    (1..=40).for_each(|i| rig.slide(circle(i)));
    rig.up();
    rig.expect(&["ShapeMatched { name: \"Circle\" }", "Run(Launcher)"]);

    rig.down([30.0, 25.0]);
    (31..=70).for_each(|x| rig.slide([x as f32, 25.0]));
    rig.up();
    rig.expect(&["ShapeUnknown"]);
    rig.leave();
}

#[test]
fn another_key_ends_zone_mode_until_the_next_press() {
    let Some(mut rig) = Rig::start() else { return };
    rig.enter();
    rig.down(PLAY_PAUSE);
    rig.key(OTHER, true);
    rig.expect(&["HideOverlay"]);
    assert!(!rig.is_free(), "still taken while the finger is down");
    rig.up();
    rig.expect(&["Release"]);
    rig.key(OTHER, false);
    rig.down(PLAY_PAUSE);
    rig.up();
    rig.key(ALT, false);
    rig.expect_silence();

    rig.key(OTHER, true);
    rig.key(ALT, true);
    rig.expect_silence();
    rig.key(ALT, false);
    rig.key(OTHER, false);
    rig.enter();
    rig.leave();
}

#[test]
fn a_resting_finger_delays_the_grab() {
    let Some(mut rig) = Rig::with(|rig| rig.down(CANVAS)) else {
        return;
    };
    rig.key(ALT, true);
    rig.expect_silence();
    assert!(rig.is_free());
    rig.up();
    rig.expect(&["Grab", "ShowOverlay"]);
    assert!(!rig.is_free());
    rig.down(PLAY_PAUSE);
    rig.expect(&["MaskKey"]);
    rig.up();
    rig.expect(&["Run(PlayPause)"]);
    rig.leave();
}

#[test]
fn a_finger_that_lands_right_after_a_lift_delays_the_grab() {
    let Some(mut rig) = Rig::with(|rig| rig.down(CANVAS)) else {
        return;
    };
    rig.key(ALT, true);
    rig.expect_silence();
    rig.stall();
    rig.up();
    rig.down(CANVAS);
    rig.signal(libc::SIGCONT);
    rig.expect(&["Grab"]);
    assert!(rig.is_free(), "refused, the pointer has the second finger");
    rig.slide(PLAY_PAUSE);
    rig.up();
    rig.expect(&["Grab", "ShowOverlay"]);
    assert!(!rig.is_free());
    rig.leave();
}

#[test]
fn a_tap_that_the_pointer_got_runs_nothing() {
    let Some(mut rig) = Rig::start() else { return };
    rig.stall();
    rig.key(ALT, true);
    rig.down(PLAY_PAUSE);
    rig.up();
    rig.signal(libc::SIGCONT);
    rig.expect(&["Grab", "ShowOverlay"]);
    rig.expect_silence();
    rig.down(PLAY_PAUSE);
    rig.up();
    rig.expect(&["MaskKey", "Run(PlayPause)"]);
    rig.leave();
}

#[test]
fn a_held_pad_button_delays_grab_and_release() {
    let Some(mut rig) = Rig::start() else { return };
    rig.button(LEFT_BUTTON, true);
    rig.key(ALT, true);
    rig.down(PLAY_PAUSE);
    rig.expect_silence();
    assert!(rig.is_free());
    rig.up();
    rig.button(KeyCode::BTN_RIGHT, true);
    rig.button(LEFT_BUTTON, false);
    rig.expect_silence();
    assert!(rig.is_free(), "the other button is still down");
    rig.button(KeyCode::BTN_RIGHT, false);
    rig.expect(&["Grab", "ShowOverlay"]);
    assert!(!rig.is_free());

    rig.button(LEFT_BUTTON, true);
    rig.key(ALT, false);
    rig.expect(&["HideOverlay"]);
    rig.expect_silence();
    assert!(!rig.is_free());
    rig.button(LEFT_BUTTON, false);
    rig.expect(&["Release"]);
    assert!(rig.is_free());
}

#[test]
fn a_pad_button_held_at_startup_delays_the_grab() {
    let Some(mut rig) = Rig::with(|rig| rig.button(LEFT_BUTTON, true)) else {
        return;
    };
    rig.key(ALT, true);
    rig.expect_silence();
    rig.button(LEFT_BUTTON, false);
    rig.expect(&["Grab", "ShowOverlay"]);
}

#[test]
fn releasing_the_trigger_key_mid_touch_runs_nothing() {
    let Some(mut rig) = Rig::start() else { return };
    rig.enter();
    rig.down(PLAY_PAUSE);
    rig.key(ALT, false);
    rig.expect(&["HideOverlay"]);
    rig.expect_silence();
    assert!(!rig.is_free());
    rig.up();
    rig.expect(&["Release"]);
    assert!(rig.is_free());
    rig.expect_silence();
}

#[test]
fn a_palm_runs_nothing() {
    let Some(mut rig) = Rig::start() else { return };
    rig.enter();
    rig.down(PLAY_PAUSE);
    rig.frame(&[(Abs::ABS_MT_TOOL_TYPE, 2)]);
    rig.up();
    rig.down(PLAY_PAUSE);
    rig.up();
    rig.expect_silence();
    rig.leave();
}

#[test]
fn the_touchpad_is_free_after_every_kind_of_exit() {
    for signal in [libc::SIGKILL, libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
        let Some(mut rig) = Rig::start() else { return };
        assert!(rig.is_free());
        rig.enter();
        rig.down(RIGHT);
        assert!(!rig.is_free());
        rig.signal(signal);
        let status = rig.daemon.wait().unwrap();
        assert_eq!(status.success(), signal != libc::SIGKILL, "{status}");
        assert!(rig.is_free());
    }
}

#[test]
fn a_signal_in_zone_mode_leaves_the_touchpad_as_it_was() {
    for (signal, finger_down) in [
        (libc::SIGTERM, false),
        (libc::SIGTERM, true),
        (libc::SIGINT, true),
        (libc::SIGHUP, true),
    ] {
        let Some(mut rig) = Rig::start() else { return };
        let mut compositor = Reader::open(&rig);
        rig.enter();
        rig.frame(&[(Abs::ABS_MT_SLOT, 1)]);
        rig.down(CANVAS);
        rig.up();
        if finger_down {
            rig.frame(&[(Abs::ABS_MT_SLOT, 2)]);
            rig.down(PLAY_PAUSE);
        }
        rig.signal(signal);
        assert!(rig.daemon.wait().unwrap().success());
        compositor.expect_the_truth();
        rig.up();
        rig.down(CANVAS);
        compositor.expect_the_truth();
    }
}

#[test]
fn a_finger_in_the_slot_of_an_earlier_palm_is_a_finger_after_zone_mode() {
    let Some(mut rig) = Rig::start() else { return };
    let mut compositor = Reader::open(&rig);
    rig.frame(&[(Abs::ABS_MT_TOOL_TYPE, 2)]);
    rig.down(LEFT);
    rig.up();
    rig.key(ALT, true);
    rig.expect(&["Grab"]);
    rig.frame(&[(Abs::ABS_MT_TOOL_TYPE, 0)]);
    rig.down(CANVAS);
    rig.expect(&["ShowOverlay", "MaskKey"]);
    rig.up();
    rig.leave();
    compositor.expect_the_truth();
    rig.frame(&[(Abs::ABS_MT_TOOL_TYPE, 0)]);
    rig.down(CANVAS);
    compositor.expect_the_truth();
}

#[test]
fn a_resting_palm_does_not_keep_rimkey_from_the_touchpad() {
    for lifts_inside in [true, false] {
        let Some(mut rig) = Rig::start() else { return };
        let mut compositor = Reader::open(&rig);
        rig.frame(&[(Abs::ABS_MT_SLOT, 1), (Abs::ABS_MT_TOOL_TYPE, 2)]);
        rig.down(LEFT);
        compositor.expect_the_truth();
        rig.key(ALT, true);
        // The palm is lifted first.
        rig.expect(&["Grab", "Grab", "Grab"]);
        compositor.expect_the_truth();
        // The driver reports the palm that Rimkey lifted as a new one.
        rig.down(LEFT);
        if lifts_inside {
            rig.up();
        }
        rig.frame(&[(Abs::ABS_MT_SLOT, 0)]);
        rig.down(CANVAS);
        rig.expect(&["ShowOverlay", "MaskKey"]);
        rig.up();
        rig.leave();
        if !lifts_inside {
            rig.frame(&[(Abs::ABS_MT_SLOT, 1)]);
            rig.up();
        }
        compositor.expect_the_truth();
        rig.frame(&[(Abs::ABS_MT_SLOT, 0)]);
        rig.down(CANVAS);
        compositor.expect_the_truth();
    }
}

#[test]
fn zone_mode_restores_the_slot_and_axes_after_release() {
    let Some(mut rig) = Rig::start() else { return };
    let mut compositor = Reader::open(&rig);
    rig.frame(&[(Abs::ABS_MT_SLOT, 1)]);
    rig.down(RIGHT);
    rig.up();
    compositor.expect_the_truth();

    rig.key(ALT, true);
    rig.expect(&["Grab"]);
    rig.frame(&[(Abs::ABS_MT_SLOT, 0)]);
    rig.down(LEFT);
    rig.expect(&["ShowOverlay", "MaskKey"]);
    rig.up();
    rig.leave();
    compositor.expect_the_truth();

    // Without repeating the slot or coordinates, the next touch lands in slot 1 at RIGHT.
    rig.next_finger += 1;
    let id = rig.next_finger;
    rig.frame(&[(Abs::ABS_MT_TRACKING_ID, id)]);
    compositor.expect_the_truth();
}

#[test]
fn a_btn_touch_down_during_zone_mode_is_released_safely_on_signal() {
    for signal in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
        let Some(mut rig) = Rig::start() else { return };
        let mut compositor = Reader::open(&rig);
        rig.enter();
        rig.frame(&[(Abs::ABS_MT_SLOT, 2)]);
        rig.stall();
        let finger = [
            InputEvent::new(EventType::ABSOLUTE.0, Abs::ABS_MT_TRACKING_ID.0, 9),
            InputEvent::new(
                EventType::ABSOLUTE.0,
                Abs::ABS_MT_POSITION_X.0,
                (PLAY_PAUSE[0] * UNITS_PER_MM) as i32,
            ),
            InputEvent::new(
                EventType::ABSOLUTE.0,
                Abs::ABS_MT_POSITION_Y.0,
                (PLAY_PAUSE[1] * UNITS_PER_MM) as i32,
            ),
            InputEvent::new(EventType::KEY.0, KeyCode::BTN_TOUCH.0, 1),
            InputEvent::new(EventType::KEY.0, KeyCode::BTN_TOOL_FINGER.0, 1),
        ];
        rig.pad.as_mut().unwrap().emit(&finger).unwrap();
        rig.signal(signal);
        rig.signal(libc::SIGCONT);
        assert!(rig.daemon.wait().unwrap().success());
        assert!(rig.is_free());
        compositor.expect_the_truth();
        rig.up();
        rig.button(KeyCode::BTN_TOUCH, false);
        rig.button(KeyCode::BTN_TOOL_FINGER, false);
        rig.down(CANVAS);
        rig.button(KeyCode::BTN_TOUCH, true);
        rig.button(KeyCode::BTN_TOOL_FINGER, true);
        compositor.expect_the_truth();
    }
}

#[test]
fn only_the_touchpad_is_opened_for_writing() {
    let Some(rig) = Rig::start() else { return };
    let process = PathBuf::from(format!("/proc/{}", rig.daemon.id()));
    let writable = |link: &str| {
        let node = fs::canonicalize(rig.folder.join(link)).unwrap();
        let open: Vec<_> = fs::read_dir(process.join("fd"))
            .unwrap()
            .map(|fd| fd.unwrap())
            .filter(|fd| fs::read_link(fd.path()).is_ok_and(|to| to == node))
            .map(|fd| fs::read_to_string(process.join("fdinfo").join(fd.file_name())).unwrap())
            .collect();
        assert_eq!(open.len(), 1, "{link}");
        let flags = open[0].lines().find_map(|line| line.strip_prefix("flags:"));
        !flags.unwrap().trim().ends_with('0')
    };
    assert!(writable("pad"));
    assert!(!writable("keyboard"));
}

#[test]
fn survives_unplugging() {
    let Some(mut rig) = Rig::start() else { return };
    rig.enter();
    rig.down(PLAY_PAUSE);
    rig.expect_silence();
    rig.unplug("pad");
    rig.pad = None;
    rig.expect_log("lost the touchpad");
    rig.expect(&["HideOverlay", "Release"]);
    rig.key(ALT, false);
    rig.plug_pad();
    rig.expect_log("touchpad: ");
    rig.enter();
    assert!(!rig.is_free());
    rig.down(RIGHT);
    rig.slide([96.0, 29.0]);
    rig.expect(&["Adjust { level: Volume, percent: 2 }"]);
    rig.up();

    rig.unplug("keyboard");
    rig.keyboard = None;
    rig.expect(&["HideOverlay", "Release"]);
    rig.plug_keyboard();
    rig.expect_log("keyboard: ");
    rig.enter();
    rig.leave();
}

#[test]
fn a_smaller_touchpad_works_even_with_a_broken_config() {
    let Some(mut rig) = Rig::start() else { return };
    // Leaves 10 mm for the Canvas now, and none on the smaller touchpad.
    rig.write_config("edges.left.size_mm = 79.0");
    rig.expect_log("config reloaded");
    rig.unplug("pad");
    rig.pad = None;
    rig.expect_log("lost the touchpad");
    rig.plug_pad_of_width(1600);
    rig.expect_log("touchpad: ");
    rig.expect_log("config not loaded");
    rig.enter();
    rig.down([48.0, 30.0]);
    rig.slide([48.0, 29.0]);
    rig.expect(&["Adjust { level: Volume, percent: 2 }"]);
    rig.up();
    rig.leave();
}

#[test]
fn survives_dropped_events() {
    let Some(mut rig) = Rig::start() else { return };
    rig.enter();
    rig.down(RIGHT);
    rig.stall();
    for i in 0..5000 {
        rig.slide([96.0, 20.0 + (i % 10) as f32]);
    }
    rig.up();
    rig.signal(libc::SIGCONT);
    rig.expect_silence();
    rig.down(RIGHT);
    rig.slide([96.0, 29.0]);
    rig.expect(&["Adjust { level: Volume, percent: 2 }"]);
    rig.up();

    rig.stall();
    for _ in 0..5000 {
        rig.key(OTHER, true);
        rig.key(OTHER, false);
    }
    rig.key(ALT, false);
    rig.signal(libc::SIGCONT);
    rig.expect(&["HideOverlay", "Release"]);
    rig.enter();
    rig.leave();
}

#[test]
fn follows_the_config_file() {
    let Some(mut rig) = Rig::start() else { return };
    let press = |rig: &mut Rig, output: &str| {
        rig.enter();
        rig.down(PLAY_PAUSE);
        rig.up();
        rig.expect(&[output]);
        rig.leave();
    };
    press(&mut rig, "Run(PlayPause)");

    // Rimkey's config folder did not exist until now.
    rig.write_config(&button("next_track"));
    rig.expect_log("config reloaded");
    press(&mut rig, "Run(NextTrack)");

    rig.write_config("overlay_delay_ms = -1");
    rig.expect_log("config not loaded");
    press(&mut rig, "Run(NextTrack)");

    let path = rig.folder.join("config/rimkey/config.toml");
    let new = path.with_extension("new");
    fs::write(&new, button("previous_track")).unwrap();
    fs::rename(&new, &path).unwrap();
    rig.expect_log("config reloaded");
    press(&mut rig, "Run(PreviousTrack)");

    rig.write_config("trigger_key = \"right_ctrl\"");
    rig.expect_log("config reloaded");
    rig.key(ALT, true);
    rig.key(ALT, false);
    rig.expect_silence();
    rig.key(KeyCode::KEY_RIGHTCTRL, true);
    rig.expect(&["Grab", "ShowOverlay"]);
}

#[test]
fn follows_a_linked_config_whose_folder_is_replaced() {
    let Some(mut rig) = Rig::with(|rig| {
        let target = rig.folder.join("dotfiles/deep/rimkey");
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join("config.toml"), button("next_track")).unwrap();
        fs::create_dir(rig.folder.join("config/rimkey")).unwrap();
        // A relative link to a link.
        symlink(
            "../../link.toml",
            rig.folder.join("config/rimkey/config.toml"),
        )
        .unwrap();
        symlink(target.join("config.toml"), rig.folder.join("link.toml")).unwrap();
    }) else {
        return;
    };
    let press = |rig: &mut Rig, output: &str| {
        rig.enter();
        rig.down(PLAY_PAUSE);
        rig.up();
        rig.expect(&[output]);
        rig.leave();
    };
    press(&mut rig, "Run(NextTrack)");
    for (i, (folder, action)) in [
        ("dotfiles/deep/rimkey", "previous_track"),
        ("dotfiles", "mute"),
        ("dotfiles/deep", "mic_mute"),
    ]
    .into_iter()
    .enumerate()
    {
        fs::rename(rig.folder.join(folder), rig.folder.join(format!("old{i}"))).unwrap();
        rig.expect_log("config reloaded");
        let target = rig.folder.join("dotfiles/deep/rimkey");
        fs::create_dir_all(&target).unwrap();
        thread::sleep(Duration::from_millis(200));
        fs::write(target.join("config.toml"), button(action)).unwrap();
        rig.expect_log("config reloaded");
    }
    press(&mut rig, "Run(MicMute)");
}

#[test]
fn follows_a_config_whose_folders_are_replaced() {
    let Some(rig) = Rig::with(|rig| rig.write_config(&button("next_track"))) else {
        return;
    };
    for (i, folder) in ["config", "config/rimkey", "config"]
        .into_iter()
        .enumerate()
    {
        fs::rename(rig.folder.join(folder), rig.folder.join(format!("old{i}"))).unwrap();
        rig.expect_log("config reloaded");
        fs::create_dir_all(rig.folder.join("config/rimkey")).unwrap();
        thread::sleep(Duration::from_millis(200));
        rig.write_config(&button("mute"));
        rig.expect_log("config reloaded");
    }
}

#[test]
fn follows_the_config_beside_a_busy_file() {
    let Some(rig) = Rig::start() else { return };
    let noise = rig.folder.join("config/noise");
    let written = (0..100).find(|i| {
        fs::write(&noise, "x").unwrap();
        thread::sleep(Duration::from_millis(30));
        if *i == 0 {
            rig.write_config(&button("mute"));
        }
        rig.log
            .try_iter()
            .any(|(line, _)| line == "config reloaded")
    });
    assert!(written.is_some());
}

#[test]
fn a_running_rimkey_does_not_use_the_test_keyboard() {
    let Some(mut rig) = Rig::start() else { return };
    rig.daemon.kill().unwrap();
    rig.daemon.wait().unwrap();
    rig.daemon = Command::new(env!("CARGO_BIN_EXE_rimkey"))
        .args(["daemon", "--dry-run", "--touchpad"])
        .arg(rig.folder.join("pad"))
        .env("XDG_CONFIG_HOME", rig.folder.join("config"))
        .env("XDG_RUNTIME_DIR", &rig.folder)
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let log = lines(rig.daemon.stderr.take().unwrap());
    // A computer without a keyboard gives a message instead of "ready".
    let is_last = |line: &str| line == "ready" || line.starts_with("No keyboard found.");
    let mut line = String::new();
    while !is_last(&line) {
        line = log.recv_timeout(TIMEOUT).unwrap().0;
        assert!(!line.contains("Rimkey test keyboard"), "{line}");
    }
}

#[test]
fn says_why_it_cannot_start() {
    let Some(rig) = Rig::start() else { return };
    let start = |command: &mut Command| {
        let output = command.output().unwrap();
        assert_eq!(output.status.code(), Some(1));
        String::from_utf8(output.stderr).unwrap()
    };
    assert_eq!(start(&mut rig.command()), "Rimkey is already running.\n");

    let elsewhere = rig.folder.join("elsewhere");
    fs::create_dir(&elsewhere).unwrap();
    let mut command = rig.command();
    command.env("XDG_RUNTIME_DIR", &elsewhere);
    let pad = rig.folder.join("pad");
    let keyboard = rig.folder.join("keyboard");
    for (flag, path, problem) in [
        ("--touchpad", &keyboard, "is not a touchpad."),
        ("--keyboard", &pad, "is not a keyboard."),
        (
            "--touchpad",
            &elsewhere.join("none"),
            "elsewhere/none does not exist.",
        ),
    ] {
        let mut command = rig.command();
        command
            .env("XDG_RUNTIME_DIR", &elsewhere)
            .arg(flag)
            .arg(path);
        let message = start(&mut command);
        assert!(message.contains(problem), "{message}");
    }

    let mut homeless = rig.command();
    homeless.env_remove("XDG_RUNTIME_DIR");
    let message = start(&mut homeless);
    assert!(
        message.starts_with("XDG_RUNTIME_DIR is not set"),
        "{message}"
    );

    rig.write_config("nonsense = 1");
    let message = start(&mut command);
    assert!(message.contains("rimkey/config.toml: "), "{message}");
}

/// Prints how long the daemon takes from a touch to an output.
#[test]
fn latency() {
    let Some(mut rig) = Rig::start() else { return };
    rig.enter();
    rig.down(RIGHT);
    let mut delays: Vec<_> = (1..=200)
        .map(|i| {
            thread::sleep(Duration::from_millis(7));
            let sent = Instant::now();
            rig.slide([96.0, if i % 2 == 0 { 30.0 } else { 29.0 }]);
            let (_, received) = rig.outputs.recv_timeout(TIMEOUT).unwrap();
            received - sent
        })
        .collect();
    delays.sort();
    println!("median {:?}, worst {:?}", delays[100], delays[199]);
    // Only the fastest tenth says something about Rimkey when the computer is busy.
    assert!(delays[20] < Duration::from_millis(5));
}

/// Outside a dry run, with a compositor that goes away.
#[test]
fn a_lost_wayland_connection_ends_rimkey_with_a_message() {
    const GLOBALS: [(&str, u32); 6] = [
        compositor::LAYER_SHELL,
        ("wl_compositor", 5),
        ("wl_shm", 1),
        ("wl_seat", 1),
        ("xdg_wm_base", 2),
        ("zxdg_output_manager_v1", 3),
    ];
    let Some(rig) = Rig::start() else { return };
    // While the Overlay connects, and once it runs.
    for asks in [1, 2] {
        let session = rig.folder.join(asks.to_string());
        fs::create_dir(&session).unwrap();
        compositor::start(&session.join("wayland"), &GLOBALS, asks);
        let output = Command::new(env!("CARGO_BIN_EXE_rimkey"))
            .arg("daemon")
            .arg("--touchpad")
            .arg(rig.folder.join("pad"))
            .arg("--keyboard")
            .arg(rig.folder.join("keyboard"))
            .env("XDG_CONFIG_HOME", rig.folder.join("config"))
            .env("XDG_RUNTIME_DIR", &session)
            .env("WAYLAND_DISPLAY", "wayland")
            .env_remove("WAYLAND_SOCKET")
            .output()
            .unwrap();
        let log = String::from_utf8(output.stderr).unwrap();
        assert_eq!(output.status.code(), Some(1), "{log}");
        assert!(!log.contains("panicked"), "{log}");
        let lost = "The connection to the Wayland session was lost.\n";
        assert!(log.ends_with(lost), "{log}");
    }
}

#[test]
fn a_lost_wayland_connection_restores_the_touchpad_after_grab() {
    const GLOBALS: [(&str, u32); 6] = [
        compositor::LAYER_SHELL,
        ("wl_compositor", 5),
        ("wl_shm", 1),
        ("wl_seat", 1),
        ("xdg_wm_base", 2),
        ("zxdg_output_manager_v1", 3),
    ];
    let Some(mut rig) = Rig::start() else { return };
    rig.daemon.kill().unwrap();
    rig.daemon.wait().unwrap();

    let session = rig.folder.join("session");
    fs::create_dir(&session).unwrap();
    let close = compositor::start_closable(&session.join("wayland"), &GLOBALS);
    let mut daemon = Command::new(env!("CARGO_BIN_EXE_rimkey"))
        .arg("daemon")
        .arg("--touchpad")
        .arg(rig.folder.join("pad"))
        .arg("--keyboard")
        .arg(rig.folder.join("keyboard"))
        .env("XDG_CONFIG_HOME", rig.folder.join("config"))
        .env("XDG_RUNTIME_DIR", &session)
        .env("WAYLAND_DISPLAY", "wayland")
        .env_remove("WAYLAND_SOCKET")
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let log = lines(daemon.stderr.take().unwrap());
    let mut seen = Vec::new();
    while let Ok((line, _)) = log.recv_timeout(TIMEOUT) {
        if line == "ready" {
            break;
        }
        seen.push(line);
    }

    let mut reader = Reader::open(&rig);
    rig.key(ALT, true);
    let start = Instant::now();
    while rig.is_free() {
        assert!(start.elapsed() < TIMEOUT);
        thread::sleep(Duration::from_millis(5));
    }
    rig.frame(&[(Abs::ABS_MT_SLOT, 1)]);
    rig.down(CANVAS);
    rig.up();
    thread::sleep(Duration::from_millis(50));

    drop(close);
    let status = daemon.wait().unwrap();
    let rest: Vec<_> = log.iter().map(|(line, _)| line).collect();
    seen.extend(rest);
    let text = seen.join("\n");
    assert_eq!(status.code(), Some(1), "{text}");
    assert!(!text.contains("panicked"), "{text}");
    assert!(
        text.ends_with("The connection to the Wayland session was lost."),
        "{text}"
    );
    assert!(rig.is_free());
    reader.expect_the_truth();
}
