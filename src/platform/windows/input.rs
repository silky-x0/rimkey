use std::cell::RefCell;
use std::io;
use std::mem::offset_of;
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Input::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, w};

use super::keys::{self, Keys};
use super::pointer::Pointer;
use super::touchpad::Touchpad;
use crate::engine::Input;
use crate::geometry::Pad;

/// Marks input that Rimkey made itself.
pub const OWN_INPUT: usize = 0x52_69_6d_6b;
/// Marks a modifier that Rimkey lifted for one chord and already queued to put down again.
pub const LIFTED: usize = OWN_INPUT + 1;
/// Marks a modifier that Rimkey put down again for whoever held it.
pub const RESTORED: usize = OWN_INPUT + 2;
/// No keyboard has this key and Windows gives it no meaning.
pub const MASK_KEY: VIRTUAL_KEY = VIRTUAL_KEY(0xe8);

const SET_GRAB: u32 = WM_APP;
const GRAB_WHEN_IDLE: u32 = WM_APP + 1;
const SET_TRIGGER: u32 = WM_APP + 2;
const PRESS_MASK_KEY: u32 = WM_APP + 3;

/// An answer to `SET_GRAB`. The others are 0 and Windows' error codes.
const IN_USE: isize = -1;

const CHECK_TRIGGER: usize = 1;
const CHECK_TRIGGER_MS: u32 = 250;
const END_GRAB: usize = 2;
/// Tap clicks and the wheel's run-out come after the finger has lifted.
const END_GRAB_MS: u32 = 2000;
const CHECK_TOUCHES: usize = 3;
/// Precision touchpads report a finger all the time, even one that does not move.
const SILENT: Duration = Duration::from_millis(100);
const CLASS: PCWSTR = w!("RimkeyInput");

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Message {
    Input(Input),
    /// The touchpad came, changed or went.
    Pad(Option<Pad>),
}

/// Reads the touchpad, and the keyboards if asked, on its own thread until dropped. Windows drops a
/// mouse hook that answers slowly, so that thread does nothing else.
pub struct Reader {
    window: isize,
    thread: Option<JoinHandle<()>>,
}

struct State {
    window: HWND,
    sink: Box<dyn FnMut(Message)>,
    touchpad: Option<Touchpad>,
    /// `None` if the keyboards are not read.
    keys: Option<Keys>,
    /// Present while the mask key was pressed for a held Menu key.
    menu_hook: Option<Hook>,
    pointer: Pointer,
    /// Present only from a grab until what its touches caused is over.
    mouse_hook: Option<Hook>,
    grab_when_idle: bool,
    last_report: Instant,
}

/// Windows drops a hook that answered too slowly and does not tell, so each use gets a new one.
struct Hook(HHOOK);

impl Hook {
    fn new(event: WINDOWS_HOOK_ID, procedure: HOOKPROC) -> windows::core::Result<Self> {
        // SAFETY: the hook procedures are functions of this program.
        unsafe { SetWindowsHookExW(event, procedure, None, 0) }.map(Self)
    }
}

impl Drop for Hook {
    fn drop(&mut self) {
        // SAFETY: the hook is removed once.
        let _ = unsafe { UnhookWindowsHookEx(self.0) };
    }
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
    static BUFFER: RefCell<Vec<u64>> = const { RefCell::new(Vec::new()) };
}

impl Reader {
    /// `sink` runs on the reading thread and must be quick.
    pub fn start(
        read_keys: bool,
        sink: impl FnMut(Message) + Send + 'static,
    ) -> Result<Self, String> {
        let (started, start) = mpsc::channel();
        let thread = thread::spawn(move || {
            let window = match open(read_keys, Box::new(sink)) {
                Ok(window) => window,
                Err(error) => {
                    let _ = started.send(Err(error.to_string()));
                    return;
                }
            };
            let _ = started.send(Ok(window.0 as isize));
            let mut message = MSG::default();
            // SAFETY: `message` is valid, and the window belongs to this thread.
            unsafe {
                while GetMessageW(&mut message, None, 0, 0).0 > 0 {
                    DispatchMessageW(&message);
                }
            }
        });
        let window = start
            .recv()
            .unwrap_or_else(|_| Err("the input thread stopped".into()))?;
        Ok(Self {
            window,
            thread: Some(thread),
        })
    }

    /// Takes the touchpad from the pointer, or gives it back. `false` if the touchpad is in use, so
    /// nothing changed.
    pub fn set_grab(&self, wanted: bool) -> io::Result<bool> {
        match self.send(SET_GRAB, wanted.into()) {
            0 => Ok(true),
            IN_USE => Ok(false),
            error => Err(io::Error::from_raw_os_error(error as i32)),
        }
    }

    /// Takes the touchpad as soon as nothing touches it.
    pub fn grab_when_idle(&self) {
        self.send(GRAB_WHEN_IDLE, 0);
    }

    pub fn set_trigger(&self, key: u16) {
        self.send(SET_TRIGGER, key.into());
    }

    pub fn press_mask_key(&self) {
        self.send(PRESS_MASK_KEY, 0);
    }

    /// Returns once the reading thread is done with it.
    fn send(&self, message: u32, value: usize) -> isize {
        let window = HWND(self.window as _);
        // SAFETY: the window procedure takes no pointers in these messages.
        unsafe { SendMessageW(window, message, Some(WPARAM(value)), None).0 }
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        self.send(WM_CLOSE, 0);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// The first message is the touchpad, before any input.
fn open(read_keys: bool, sink: Box<dyn FnMut(Message)>) -> windows::core::Result<HWND> {
    // SAFETY: the class name is static, and all pointers outlive the calls.
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL);
        let instance = GetModuleHandleW(None)?;
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(on_message),
            hInstance: instance.into(),
            lpszClassName: CLASS,
            ..Default::default()
        });
        let window = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            CLASS,
            CLASS,
            WINDOW_STYLE::default(),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            Some(instance.into()),
            None,
        )?;
        let mut state = State {
            window,
            sink,
            touchpad: Touchpad::find(),
            keys: read_keys.then(Keys::default),
            menu_hook: None,
            pointer: Pointer::default(),
            mouse_hook: None,
            grab_when_idle: false,
            last_report: Instant::now(),
        };
        state.report_pad();
        STATE.set(Some(state));

        ask_for((0x0d, 0x05), RIDEV_INPUTSINK | RIDEV_DEVNOTIFY, window)?;
        if read_keys {
            ask_for((0x01, 0x06), RIDEV_INPUTSINK, window)?;
        }
        Ok(window)
    }
}

const MOUSE: (u16, u16) = (0x01, 0x02);

fn ask_for(
    (page, usage): (u16, u16),
    flags: RAWINPUTDEVICE_FLAGS,
    window: HWND,
) -> windows::core::Result<()> {
    let device = RAWINPUTDEVICE {
        usUsagePage: page,
        usUsage: usage,
        dwFlags: flags,
        hwndTarget: window,
    };
    // SAFETY: the size is that of the structure.
    unsafe { RegisterRawInputDevices(&[device], size_of::<RAWINPUTDEVICE>() as u32) }
}

/// Ends every `Reader` of this process, so the touchpad belongs to the pointer again.
pub fn stop_readers() {
    let mut last = None;
    // SAFETY: the class name is static, and `owner` outlives the call.
    unsafe {
        while let Ok(window) = FindWindowExW(Some(HWND_MESSAGE), last, CLASS, None) {
            let mut owner = 0;
            GetWindowThreadProcessId(window, Some(&mut owner));
            if owner == GetCurrentProcessId() {
                SendMessageW(window, WM_CLOSE, None, None);
            } else {
                last = Some(window);
            }
        }
    }
}

/// `None` while the state is in use further up the stack, or gone.
fn with_state<T>(use_it: impl FnOnce(&mut State) -> T) -> Option<T> {
    STATE.with(|state| Some(use_it(state.try_borrow_mut().ok()?.as_mut()?)))
}

unsafe extern "system" fn on_message(
    window: HWND,
    message: u32,
    value: WPARAM,
    pointer: LPARAM,
) -> LRESULT {
    match message {
        WM_INPUT => {
            let replay = read_raw(HRAWINPUT(pointer.0 as _), |raw| {
                with_state(|state| state.raw_input(raw)).flatten()
            });
            // Sent once the state is free again, because it can call the hook.
            if let Some(input) = replay.flatten() {
                send_input(&[input]);
            }
        }
        WM_INPUT_DEVICE_CHANGE => {
            let device = HANDLE(pointer.0 as _);
            with_state(|state| state.device_change(value.0 as u32, device));
            return LRESULT(0);
        }
        WM_TIMER => {
            with_state(|state| state.timer(value.0));
            return LRESULT(0);
        }
        SET_GRAB => {
            let answer = match with_state(|state| state.set_grab(value.0 != 0)) {
                Some(Ok(true)) => 0,
                Some(Ok(false)) | None => IN_USE,
                Some(Err(error)) => {
                    WIN32_ERROR::from_error(&error).map_or(1, |code| code.0 as isize)
                }
            };
            return LRESULT(answer);
        }
        GRAB_WHEN_IDLE => {
            with_state(|state| {
                state.grab_when_idle = true;
                state.became_idle();
            });
            return LRESULT(0);
        }
        SET_TRIGGER => {
            with_state(|state| state.set_trigger(value.0 as u16));
            return LRESULT(0);
        }
        PRESS_MASK_KEY => {
            with_state(State::hook_menu_key);
            send_input(&[key(MASK_KEY, true), key(MASK_KEY, false)]);
            return LRESULT(0);
        }
        WM_DESTROY => {
            STATE.take();
            // SAFETY: takes no pointers.
            unsafe { PostQuitMessage(0) };
            return LRESULT(0);
        }
        _ => {}
    }
    // SAFETY: passes on what Windows gave.
    unsafe { DefWindowProcW(window, message, value, pointer) }
}

/// `use_it` gets a `RAWINPUT` and all that follows it.
fn read_raw<T>(handle: HRAWINPUT, use_it: impl FnOnce(&mut [u64]) -> T) -> Option<T> {
    BUFFER.with(|buffer| {
        let mut buffer = buffer.try_borrow_mut().ok()?;
        let header = size_of::<RAWINPUTHEADER>() as u32;
        let mut size = 0;
        // SAFETY: the buffer holds `size` bytes, is aligned to 8 and is at least one `RAWINPUT`.
        unsafe {
            GetRawInputData(handle, RID_INPUT, None, &mut size, header);
            buffer.clear();
            buffer.resize((size as usize).max(size_of::<RAWINPUT>()).div_ceil(8), 0);
            let data = Some(buffer.as_mut_ptr().cast());
            let read = GetRawInputData(handle, RID_INPUT, data, &mut size, header);
            (read != u32::MAX && read > 0).then(|| use_it(&mut buffer))
        }
    })
}

unsafe extern "system" fn on_mouse(code: i32, message: WPARAM, pointer: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        // SAFETY: Windows passes this structure for `HC_ACTION`.
        let event = unsafe { &*(pointer.0 as *const MSLLHOOKSTRUCT) };
        if event.flags & LLMHF_INJECTED == 0 {
            drain_raw_input();
            let hide = with_state(|state| {
                let finger = state.touchpad.as_ref().is_some_and(Touchpad::any_finger);
                let (message, data) = (message.0 as u32, event.mouseData >> 16);
                state.pointer.hides(message, data, finger, Instant::now())
            });
            if hide == Some(true) {
                return LRESULT(1);
            }
        }
    }
    // SAFETY: passes on what Windows gave.
    unsafe { CallNextHookEx(None, code, message, pointer) }
}

/// Reads what Windows queued before it called the hook: the touch or button behind the event.
fn drain_raw_input() {
    let Some(window) = with_state(|state| state.window) else {
        return;
    };
    let mut message = MSG::default();
    // SAFETY: `message` is valid, and the window belongs to this thread.
    unsafe {
        while PeekMessageW(&mut message, Some(window), WM_INPUT, WM_INPUT, PM_REMOVE).as_bool() {
            DispatchMessageW(&message);
        }
    }
}

/// Programs open their context menu when the Menu key goes up, whatever was pressed before.
unsafe extern "system" fn on_menu_key(code: i32, message: WPARAM, pointer: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && message.0 as u32 == WM_KEYUP {
        // SAFETY: Windows passes this structure for `HC_ACTION`.
        let event = unsafe { &*(pointer.0 as *const KBDLLHOOKSTRUCT) };
        if event.vkCode == VK_APPS.0.into()
            && with_state(|state| state.menu_hook.take())
                .flatten()
                .is_some()
        {
            // Raw Input does not report a key-up that is kept back here.
            with_state(|state| state.check_trigger(|_| false));
            return LRESULT(1);
        }
    }
    // SAFETY: passes on what Windows gave.
    unsafe { CallNextHookEx(None, code, message, pointer) }
}

impl State {
    /// Returns a mouse movement to repeat.
    fn raw_input(&mut self, buffer: &mut [u64]) -> Option<INPUT> {
        // SAFETY: the buffer starts with a `RAWINPUT`, and `dwType` says which part of `data` is
        // filled in. Any bit pattern is a valid `u8`.
        unsafe {
            let raw = &*buffer.as_ptr().cast::<RAWINPUT>();
            let device = raw.header.hDevice;
            match RID_DEVICE_INFO_TYPE(raw.header.dwType) {
                RIM_TYPEHID => {
                    let hid = &raw.data.hid;
                    let (size, count) = (hid.dwSizeHid as usize, hid.dwCount as usize);
                    let start = offset_of!(RAWINPUT, data) + offset_of!(RAWHID, bRawData);
                    let bytes = buffer.align_to_mut::<u8>().1;
                    let reports = bytes.get_mut(start..start + size * count)?;
                    if size > 0 {
                        reports
                            .chunks_exact_mut(size)
                            .for_each(|report| self.touch_report(device, report));
                    }
                }
                RIM_TYPEKEYBOARD => self.key_event(device, &raw.data.keyboard),
                RIM_TYPEMOUSE => return self.mouse_event(device, &raw.data.mouse),
                _ => {}
            }
        }
        None
    }

    fn touch_report(&mut self, device: HANDLE, report: &mut [u8]) {
        let Some(touchpad) = self.touchpad.as_mut().filter(|pad| pad.device == device) else {
            return;
        };
        let had_finger = touchpad.any_finger();
        let touches = touchpad.read(report);
        let has_finger = touchpad.any_finger();
        self.last_report = Instant::now();
        if has_finger && !had_finger {
            self.set_timer(CHECK_TOUCHES, SILENT.as_millis() as u32);
            if self.pointer.is_ending() {
                self.leave_mouse();
            }
            self.check_trigger(keys::is_down);
        }
        self.touched(had_finger, touches);
    }

    fn touched(&mut self, had_finger: bool, touches: Vec<Input>) {
        if had_finger && !self.touchpad.as_ref().is_some_and(Touchpad::any_finger) {
            self.kill_timer(CHECK_TOUCHES);
            self.pointer.fingers_lifted(Instant::now());
        }
        self.became_idle();
        for touch in touches {
            (self.sink)(Message::Input(touch));
        }
    }

    /// Without this, fingers whose lift got lost would keep the touchpad in use.
    fn check_touches(&mut self) {
        if self.last_report.elapsed() < SILENT {
            return;
        }
        if let Some(touchpad) = &mut self.touchpad {
            let had_finger = touchpad.any_finger();
            let touches = touchpad.lose_touches();
            self.touched(had_finger, touches);
        }
    }

    fn became_idle(&mut self) {
        if !self.grab_when_idle {
            return;
        }
        match self.set_grab(true) {
            Ok(false) => return,
            Ok(true) => {}
            Err(error) => eprintln!("cannot take the touchpad: {error}"),
        }
        self.grab_when_idle = false;
    }

    fn key_event(&mut self, device: HANDLE, keyboard: &RAWKEYBOARD) {
        let Some(keys) = &mut self.keys else {
            return;
        };
        let Some((changed, down)) = keys::decode(keyboard) else {
            return;
        };
        match keyboard.ExtraInformation as usize {
            // Windows took every key event before this one, so its holders are known by now.
            RESTORED if down && keys.let_go(changed) => {
                send_input(&[
                    key(VIRTUAL_KEY(changed), false),
                    key(MASK_KEY, true),
                    key(MASK_KEY, false),
                ]);
                return;
            }
            OWN_INPUT if !down => {
                if keys.holds(changed) {
                    send_input(&[
                        marked(VIRTUAL_KEY(changed), true, RESTORED),
                        key(MASK_KEY, true),
                        key(MASK_KEY, false),
                    ]);
                } else {
                    keys.record_released(changed);
                }
                return;
            }
            LIFTED | RESTORED | OWN_INPUT => return,
            _ => {}
        }
        let was_held = keys.trigger_held();
        let input = keys.change(device.0 as isize, changed, down, keys::is_down);
        let held = keys.trigger_held();
        if held && !was_held {
            self.menu_hook = None;
            self.set_timer(CHECK_TRIGGER, CHECK_TRIGGER_MS);
        } else if was_held && !held {
            self.kill_timer(CHECK_TRIGGER);
        }
        if let Some(input) = input {
            (self.sink)(Message::Input(input));
        }
    }

    fn mouse_event(&mut self, device: HANDLE, mouse: &RAWMOUSE) -> Option<INPUT> {
        // Windows gives no device for what a precision touchpad does to the pointer.
        let from_pad = device.is_invalid();
        // SAFETY: both fields of the union are plain numbers.
        let buttons = unsafe { mouse.Anonymous.Anonymous.usButtonFlags };
        let still = mouse.lLastX == 0 && mouse.lLastY == 0;
        if !self.pointer.moved_by(from_pad, buttons != 0, still) {
            return None;
        }
        let mut flags = MOUSEEVENTF_MOVE;
        if mouse.usFlags.0 & MOUSE_MOVE_ABSOLUTE.0 != 0 {
            flags |= MOUSEEVENTF_ABSOLUTE;
        }
        if mouse.usFlags.0 & MOUSE_VIRTUAL_DESKTOP.0 != 0 {
            flags |= MOUSEEVENTF_VIRTUALDESK;
        }
        Some(INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx: mouse.lLastX,
                    dy: mouse.lLastY,
                    dwFlags: flags,
                    dwExtraInfo: OWN_INPUT,
                    ..Default::default()
                },
            },
        })
    }

    fn set_grab(&mut self, wanted: bool) -> windows::core::Result<bool> {
        let idle = self.touchpad.as_ref().is_none_or(Touchpad::is_idle);
        if !self.pointer.set_grab(wanted, idle) {
            return Ok(false);
        }
        if wanted {
            self.kill_timer(END_GRAB);
            if let Err(error) = self.watch_mouse() {
                self.leave_mouse();
                return Err(error);
            }
        } else if self.pointer.is_ending() {
            self.set_timer(END_GRAB, END_GRAB_MS);
        }
        Ok(true)
    }

    fn watch_mouse(&mut self) -> windows::core::Result<()> {
        ask_for(MOUSE, RIDEV_INPUTSINK, self.window)?;
        self.mouse_hook = Some(Hook::new(WH_MOUSE_LL, Some(on_mouse))?);
        Ok(())
    }

    fn leave_mouse(&mut self) {
        self.kill_timer(END_GRAB);
        self.pointer.end();
        self.mouse_hook = None;
        let _ = ask_for(MOUSE, RIDEV_REMOVE, HWND::default());
    }

    fn set_trigger(&mut self, trigger: u16) {
        if let Some(keys) = &mut self.keys {
            keys.set_trigger(trigger);
            self.menu_hook = None;
        }
    }

    fn hook_menu_key(&mut self) {
        if self.keys.as_ref().is_some_and(Keys::menu_held) {
            self.menu_hook = Hook::new(WH_KEYBOARD_LL, Some(on_menu_key)).ok();
        }
    }

    fn timer(&mut self, timer: usize) {
        match timer {
            CHECK_TRIGGER => self.check_trigger(keys::is_down),
            END_GRAB => self.leave_mouse(),
            CHECK_TOUCHES => self.check_touches(),
            _ => {}
        }
    }

    fn check_trigger(&mut self, is_down: impl Fn(u16) -> bool) {
        let released = self
            .keys
            .as_mut()
            .and_then(|keys| keys.check_trigger(is_down));
        if let Some(released) = released {
            self.menu_hook = None;
            self.kill_timer(CHECK_TRIGGER);
            (self.sink)(Message::Input(released));
        }
    }

    fn device_change(&mut self, change: u32, device: HANDLE) {
        let ours = self.touchpad.as_ref().map(|pad| pad.device);
        let lost = change == GIDC_REMOVAL && ours == Some(device);
        if lost {
            (self.sink)(Message::Input(Input::PadLost));
        }
        if lost || (change == GIDC_ARRIVAL && ours.is_none()) {
            self.touchpad = Touchpad::find();
            self.report_pad();
        }
    }

    fn report_pad(&mut self) {
        match &self.touchpad {
            Some(touchpad) => eprintln!("touchpad: {}", touchpad.name),
            None => eprintln!("no precision touchpad"),
        }
        (self.sink)(Message::Pad(self.touchpad.as_ref().map(Touchpad::pad)));
    }

    fn set_timer(&self, timer: usize, milliseconds: u32) {
        // SAFETY: the window belongs to this thread.
        unsafe { SetTimer(Some(self.window), timer, milliseconds, None) };
    }

    fn kill_timer(&self, timer: usize) {
        // SAFETY: the window belongs to this thread.
        let _ = unsafe { KillTimer(Some(self.window), timer) };
    }
}

pub fn key(key: VIRTUAL_KEY, down: bool) -> INPUT {
    marked(key, down, OWN_INPUT)
}

pub fn marked(key: VIRTUAL_KEY, down: bool, mark: usize) -> INPUT {
    let mut flags = KEYBD_EVENT_FLAGS::default();
    if !down {
        flags |= KEYEVENTF_KEYUP;
    }
    if matches!(key, VK_RMENU | VK_RCONTROL | VK_LWIN | VK_RWIN | VK_APPS) {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: key,
                // Raw Input tells left Shift from right only by this.
                // SAFETY: takes no pointers.
                wScan: unsafe { MapVirtualKeyW(key.0.into(), MAPVK_VK_TO_VSC) } as u16,
                dwFlags: flags,
                dwExtraInfo: mark,
                ..Default::default()
            },
        },
    }
}

/// `false` if Windows refused, as it does while a window with more rights has the keyboard.
pub fn send_input(inputs: &[INPUT]) -> bool {
    // SAFETY: the size is that of the elements.
    unsafe { SendInput(inputs, size_of::<INPUT>() as i32) as usize == inputs.len() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reader_takes_the_touchpad_until_it_is_stopped() {
        let mut reader = Reader::start(true, |_| {}).unwrap();
        assert!(reader.set_grab(true).unwrap());
        assert!(reader.set_grab(false).unwrap());
        assert!(reader.set_grab(true).unwrap());
        stop_readers();
        reader.thread.take().unwrap().join().unwrap();
        // SAFETY: takes no pointers.
        let exists = unsafe { IsWindow(Some(HWND(reader.window as _))) };
        assert!(!exists.as_bool());
    }
}
