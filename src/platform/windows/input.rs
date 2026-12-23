use std::cell::RefCell;
use std::io;
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Input::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::w;

use super::keys::{self, Keys};
use super::touchpad::Touchpad;
use crate::engine::Input;
use crate::geometry::Pad;

/// Marks input that Rimkey made itself.
pub const OWN_INPUT: usize = 0x52_69_6d_6b;
/// No keyboard has this key and Windows gives it no meaning.
pub const MASK_KEY: VIRTUAL_KEY = VIRTUAL_KEY(0xe8);

const SET_GRAB: u32 = WM_APP;
const SET_TRIGGER: u32 = WM_APP + 1;
const PRESS_MASK_KEY: u32 = WM_APP + 2;

/// An answer to `SET_GRAB`. The others are 0 and Windows' error codes.
const IN_USE: isize = -1;

const CHECK_TRIGGER: usize = 1;
const CHECK_TRIGGER_MS: u32 = 250;
const END_GRAB: usize = 2;
/// Tap clicks and the wheel's run-out come after the finger has lifted.
const END_GRAB_MS: u32 = 2000;
/// The pointer runs a few frames behind the finger.
const LAST_MOVES: Duration = Duration::from_millis(100);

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
    /// Set while the mask key was pressed for a held Menu key.
    menu_masked: bool,
    menu_hook: Option<HHOOK>,
    grabbed: bool,
    /// Present only from a grab until what its touches caused is over.
    mouse_hook: Option<HHOOK>,
    /// Buttons whose press was kept from other programs, as bits.
    hidden_buttons: u32,
    /// Windows names the device just before it calls the hook for a button or the wheel.
    button_from_pad: bool,
    /// When the last finger lifted.
    lifted: Option<Instant>,
    /// It names the device of a movement only after the hook.
    last_move_hidden: bool,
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
    let class = w!("RimkeyInput");
    // SAFETY: the class name is static, and all pointers outlive the calls.
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL);
        let instance = GetModuleHandleW(None)?;
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(on_message),
            hInstance: instance.into(),
            lpszClassName: class,
            ..Default::default()
        });
        let window = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            class,
            class,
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
            menu_masked: false,
            menu_hook: None,
            grabbed: false,
            mouse_hook: None,
            hidden_buttons: 0,
            button_from_pad: false,
            lifted: None,
            last_move_hidden: false,
        };
        state.report_pad();
        STATE.set(Some(state));

        let device = |page, usage, flags| RAWINPUTDEVICE {
            usUsagePage: page,
            usUsage: usage,
            dwFlags: RIDEV_INPUTSINK | flags,
            hwndTarget: window,
        };
        let mut devices = vec![
            device(0x0d, 0x05, RIDEV_DEVNOTIFY),
            device(0x01, 0x02, RAWINPUTDEVICE_FLAGS::default()),
        ];
        if read_keys {
            devices.push(device(0x01, 0x06, RAWINPUTDEVICE_FLAGS::default()));
        }
        RegisterRawInputDevices(&devices, size_of::<RAWINPUTDEVICE>() as u32)?;
        Ok(window)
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
        SET_TRIGGER => {
            with_state(|state| state.set_trigger(value.0 as u16));
            return LRESULT(0);
        }
        PRESS_MASK_KEY => {
            with_state(|state| state.menu_masked = state.menu_hook.is_some());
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

fn read_raw<T>(handle: HRAWINPUT, use_it: impl FnOnce(&mut RAWINPUT) -> T) -> Option<T> {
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
            (read != u32::MAX && read > 0)
                .then(|| use_it(&mut *buffer.as_mut_ptr().cast::<RAWINPUT>()))
        }
    })
}

unsafe extern "system" fn on_mouse(code: i32, message: WPARAM, pointer: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        // SAFETY: Windows passes this structure for `HC_ACTION`.
        let event = unsafe { &*(pointer.0 as *const MSLLHOOKSTRUCT) };
        if event.flags & LLMHF_INJECTED == 0 {
            drain_raw_input();
            let hide = with_state(|state| state.hides(message.0 as u32, event.mouseData >> 16));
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
            && with_state(|state| std::mem::take(&mut state.menu_masked)) == Some(true)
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
    fn raw_input(&mut self, raw: &mut RAWINPUT) -> Option<INPUT> {
        let device = raw.header.hDevice;
        // SAFETY: `dwType` says which part of `data` is filled in, and `dwSizeHid * dwCount` how
        // long the reports are.
        unsafe {
            match RID_DEVICE_INFO_TYPE(raw.header.dwType) {
                RIM_TYPEHID => {
                    let hid = &mut raw.data.hid;
                    let (size, count) = (hid.dwSizeHid as usize, hid.dwCount as usize);
                    if size > 0 {
                        let data = hid.bRawData.as_mut_ptr();
                        let reports = std::slice::from_raw_parts_mut(data, size * count);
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
        let landed = !had_finger && touchpad.any_finger();
        if had_finger && !touchpad.any_finger() {
            self.lifted = Some(Instant::now());
        }
        if landed && !self.grabbed {
            self.remove_mouse_hook();
        }
        if landed {
            self.check_trigger(keys::is_down);
        }
        for touch in touches {
            (self.sink)(Message::Input(touch));
        }
    }

    fn key_event(&mut self, device: HANDLE, keyboard: &RAWKEYBOARD) {
        if keyboard.ExtraInformation as usize == OWN_INPUT {
            return;
        }
        let Some(keys) = &mut self.keys else {
            return;
        };
        let was_held = keys.trigger_held();
        let input = keys::decode(keyboard)
            .and_then(|(key, down)| keys.change(device.0 as isize, key, down, keys::is_down));
        let held = keys.trigger_held();
        if held && !was_held {
            self.menu_masked = false;
            self.set_timer(CHECK_TRIGGER, CHECK_TRIGGER_MS);
        } else if was_held && !held {
            // An Action may have pressed the Trigger Key again just after its real release.
            if let Some(trigger) = keys.trigger_stuck() {
                send_input(&[key(trigger, false)]);
            }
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
        if buttons != 0 {
            self.button_from_pad = from_pad;
        }
        let still = mouse.lLastX == 0 && mouse.lLastY == 0;
        if from_pad || still || !std::mem::take(&mut self.last_move_hidden) {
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

    /// Whether to keep a mouse event from every program.
    fn hides(&mut self, message: u32, data: u32) -> bool {
        let button = match message {
            WM_MOUSEMOVE => {
                let finger = self.touchpad.as_ref().is_some_and(Touchpad::any_finger);
                self.last_move_hidden =
                    finger || self.lifted.is_some_and(|at| at.elapsed() < LAST_MOVES);
                return self.last_move_hidden;
            }
            WM_MOUSEWHEEL | WM_MOUSEHWHEEL => return self.button_from_pad,
            WM_LBUTTONDOWN | WM_LBUTTONUP => 1,
            WM_RBUTTONDOWN | WM_RBUTTONUP => 2,
            WM_MBUTTONDOWN | WM_MBUTTONUP => 4,
            WM_XBUTTONDOWN | WM_XBUTTONUP => 8 << data,
            _ => return false,
        };
        if !self.button_from_pad {
            return false;
        }
        let down = matches!(
            message,
            WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN
        );
        let hidden = self.hidden_buttons & button != 0;
        if down {
            self.hidden_buttons |= button;
        } else {
            self.hidden_buttons &= !button;
        }
        down || hidden
    }

    fn set_grab(&mut self, wanted: bool) -> windows::core::Result<bool> {
        if !self.touchpad.as_ref().is_none_or(Touchpad::is_idle) {
            return Ok(false);
        }
        if wanted {
            if self.mouse_hook.is_none() {
                self.hidden_buttons = 0;
                self.button_from_pad = false;
                // SAFETY: the hook procedure is a function of this program.
                self.mouse_hook =
                    Some(unsafe { SetWindowsHookExW(WH_MOUSE_LL, Some(on_mouse), None, 0)? });
            }
            self.kill_timer(END_GRAB);
        } else if self.grabbed {
            self.set_timer(END_GRAB, END_GRAB_MS);
        }
        self.grabbed = wanted;
        Ok(true)
    }

    fn remove_mouse_hook(&mut self) {
        self.kill_timer(END_GRAB);
        if let Some(hook) = self.mouse_hook.take() {
            // SAFETY: the hook is removed once.
            let _ = unsafe { UnhookWindowsHookEx(hook) };
        }
    }

    fn set_trigger(&mut self, trigger: u16) {
        let Some(keys) = &mut self.keys else {
            return;
        };
        keys.set_trigger(trigger);
        let is_menu = trigger == VK_APPS.0;
        if is_menu == self.menu_hook.is_some() {
            return;
        }
        // SAFETY: the hook procedure is a function of this program, and a hook is removed once.
        unsafe {
            match self.menu_hook.take() {
                Some(hook) => drop(UnhookWindowsHookEx(hook)),
                None => {
                    self.menu_hook =
                        SetWindowsHookExW(WH_KEYBOARD_LL, Some(on_menu_key), None, 0).ok();
                }
            }
        }
    }

    fn timer(&mut self, timer: usize) {
        match timer {
            CHECK_TRIGGER => self.check_trigger(keys::is_down),
            END_GRAB => self.remove_mouse_hook(),
            _ => {}
        }
    }

    fn check_trigger(&mut self, is_down: impl Fn(u16) -> bool) {
        let released = self
            .keys
            .as_mut()
            .and_then(|keys| keys.check_trigger(is_down));
        if let Some(released) = released {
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

impl Drop for State {
    fn drop(&mut self) {
        self.remove_mouse_hook();
        if let Some(hook) = self.menu_hook.take() {
            // SAFETY: the hook is removed once.
            let _ = unsafe { UnhookWindowsHookEx(hook) };
        }
    }
}

pub fn key(key: VIRTUAL_KEY, down: bool) -> INPUT {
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
                dwFlags: flags,
                dwExtraInfo: OWN_INPUT,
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
