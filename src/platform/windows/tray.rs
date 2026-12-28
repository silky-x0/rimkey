use std::os::windows::process::CommandExt;
use std::process::Command;
use std::sync::OnceLock;
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::*;
use windows::Win32::System::Threading::CREATE_NO_WINDOW;
use windows::Win32::UI::HiDpi::{GetDpiForSystem, GetSystemMetricsForDpi};
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR, w};

use super::{claim, daemon_running};

const CLASS: PCWSTR = w!("RimkeyTray");
const SETTINGS_TITLE: PCWSTR = w!("Rimkey settings");
/// Its number in `build.rs`.
const ICON: PCWSTR = PCWSTR(1 as _);
const CLICKED: u32 = WM_APP;
/// `NIN_SELECT` with the keyboard.
const NIN_KEYSELECT: u32 = NIN_SELECT | NINF_KEY;
const SETTINGS: usize = 1;
const START_AT_LOGIN: usize = 2;
const QUIT: usize = 3;
const SHOW_ICON: usize = 1;
const SHOW_ICON_AGAIN_MS: u32 = 1000;
const START_TIME: Duration = Duration::from_secs(2);
const SETTINGS_START_TIME: Duration = Duration::from_secs(5);
const RUN_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const RUN_VALUE: PCWSTR = w!("Rimkey");
/// Where Startup Apps in Windows' settings keeps its switches, under the name in the Run key.
const STARTUP_APPS_KEY: PCWSTR =
    w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\Run");
/// Exists while a settings window is open.
const SETTINGS_OPEN: PCWSTR = w!("Local\\RimkeySettings");

/// The icon beside the clock. Needs a message loop on its thread.
pub struct Tray(HWND);

impl Tray {
    pub fn new() -> Result<Self, String> {
        let open = || {
            // SAFETY: the names are static, and all pointers outlive the calls.
            unsafe {
                let instance = GetModuleHandleW(None)?;
                RegisterClassW(&WNDCLASSW {
                    lpfnWndProc: Some(on_message),
                    hInstance: instance.into(),
                    lpszClassName: CLASS,
                    ..Default::default()
                });
                CreateWindowExW(
                    WINDOW_EX_STYLE::default(),
                    CLASS,
                    w!("Rimkey"),
                    WINDOW_STYLE::default(),
                    0,
                    0,
                    0,
                    0,
                    None,
                    None,
                    Some(instance.into()),
                    None,
                )
            }
        };
        let window = open().map_err(|error| error.message())?;
        show_icon(window);
        Ok(Self(window))
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        hide_icon(self.0);
    }
}

unsafe extern "system" fn on_message(
    window: HWND,
    message: u32,
    value: WPARAM,
    pointer: LPARAM,
) -> LRESULT {
    match message {
        CLICKED => match pointer.0 as u32 & 0xffff {
            WM_CONTEXTMENU => menu(window),
            NIN_SELECT | NIN_KEYSELECT => open_settings(),
            _ => {}
        },
        WM_COMMAND => match value.0 & 0xffff {
            SETTINGS => open_settings(),
            START_AT_LOGIN => set_start_at_login(!starts_at_login()),
            QUIT => quit(window),
            _ => {}
        },
        WM_CLOSE => quit(window),
        WM_TIMER if value.0 == SHOW_ICON => show_icon(window),
        WM_ENDSESSION if value.0 != 0 => quit(window),
        _ if message == taskbar_created() => show_icon(window),
        // SAFETY: passes on what Windows gave.
        _ => return unsafe { DefWindowProcW(window, message, value, pointer) },
    }
    LRESULT(0)
}

/// Explorer sends this when it starts, and has then forgotten every icon.
fn taskbar_created() -> u32 {
    static MESSAGE: OnceLock<u32> = OnceLock::new();
    // SAFETY: the name is static.
    *MESSAGE.get_or_init(|| unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) })
}

/// Windows removes the hooks and Raw Input of a process that ends.
fn quit(window: HWND) -> ! {
    hide_icon(window);
    std::process::exit(0)
}

fn icon_data(window: HWND) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: window,
        uID: 1,
        ..Default::default()
    }
}

fn show_icon(window: HWND) {
    let mut data = icon_data(window);
    data.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP;
    data.uCallbackMessage = CLICKED;
    data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
    data.szTip[..6].copy_from_slice(&"Rimkey".encode_utf16().collect::<Vec<_>>());
    // SAFETY: `data` is filled in and outlives the calls.
    unsafe {
        data.hIcon = app_icon(GetSystemMetricsForDpi(SM_CXSMICON, GetDpiForSystem()));
        // A taskbar that is not there yet or busy refuses, or adds the icon after the answer is due.
        let shown = Shell_NotifyIconW(NIM_ADD, &data).as_bool()
            || Shell_NotifyIconW(NIM_MODIFY, &data).as_bool();
        if shown {
            let _ = Shell_NotifyIconW(NIM_SETVERSION, &data);
            let _ = KillTimer(Some(window), SHOW_ICON);
        } else {
            SetTimer(Some(window), SHOW_ICON, SHOW_ICON_AGAIN_MS, None);
        }
        let _ = DestroyIcon(data.hIcon);
    }
}

fn hide_icon(window: HWND) {
    // SAFETY: the data outlives the call.
    let _ = unsafe { Shell_NotifyIconW(NIM_DELETE, &icon_data(window)) };
}

fn menu(window: HWND) {
    let checked = if starts_at_login() {
        MF_CHECKED
    } else {
        MF_UNCHECKED
    };
    let mut at = POINT::default();
    // SAFETY: the texts are static, and the menu is destroyed here.
    unsafe {
        let Ok(menu) = CreatePopupMenu() else {
            return;
        };
        let _ = AppendMenuW(menu, MF_STRING, SETTINGS, w!("Settings"));
        let _ = AppendMenuW(
            menu,
            MF_STRING | checked,
            START_AT_LOGIN,
            w!("Start at login"),
        );
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
        let _ = AppendMenuW(menu, MF_STRING, QUIT, w!("Quit"));
        let _ = GetCursorPos(&mut at);
        // Without this the menu stays open when the user clicks elsewhere.
        let _ = SetForegroundWindow(window);
        let _ = TrackPopupMenu(menu, TPM_RIGHTBUTTON, at.x, at.y, None, window, None);
        let _ = DestroyMenu(menu);
    }
}

fn open_settings() {
    if !raise_settings()
        && let Err(problem) = start("settings")
    {
        eprintln!("{problem}");
    }
}

/// `false` if no settings window is open.
fn raise_settings() -> bool {
    // SAFETY: the title is static.
    unsafe {
        let Ok(window) = FindWindowW(None, SETTINGS_TITLE) else {
            return false;
        };
        if IsIconic(window).as_bool() {
            let _ = ShowWindow(window, SW_RESTORE);
        }
        let _ = SetForegroundWindow(window);
    }
    true
}

/// `false` if this process is the one that opens the settings window.
pub fn show_open_settings() -> bool {
    let deadline = Instant::now() + SETTINGS_START_TIME;
    while Instant::now() < deadline {
        match claim(SETTINGS_OPEN) {
            Ok(None) => {}
            // Kept until the process ends.
            Ok(Some(mark)) => {
                std::mem::forget(mark);
                return false;
            }
            Err(_) => return false,
        }
        if raise_settings() {
            return true;
        }
        thread::sleep(Duration::from_millis(20));
    }
    false
}

fn start(subcommand: &str) -> Result<(), String> {
    std::env::current_exe()
        .and_then(|rimkey| {
            Command::new(rimkey)
                .arg(subcommand)
                .creation_flags(CREATE_NO_WINDOW.0)
                .spawn()
        })
        .map(drop)
        .map_err(|error| format!("cannot start Rimkey {subcommand}: {error}"))
}

/// The Start menu and Explorer start Rimkey without a subcommand.
pub fn open_from_shell() -> Result<(), String> {
    if !daemon_running() {
        start("daemon")?;
        // The settings window says whether Rimkey is running.
        let deadline = Instant::now() + START_TIME;
        while !daemon_running() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
        }
    }
    open_settings();
    Ok(())
}

fn starts_at_login() -> bool {
    let mut switch = [0u8; 12];
    let mut size = switch.len() as u32;
    // SAFETY: the first call only asks whether the value exists, and `size` is that of `switch`.
    unsafe {
        let has_command = RegGetValueW(
            HKEY_CURRENT_USER,
            RUN_KEY,
            RUN_VALUE,
            RRF_RT_REG_SZ,
            None,
            None,
            None,
        );
        let has_switch = RegGetValueW(
            HKEY_CURRENT_USER,
            STARTUP_APPS_KEY,
            RUN_VALUE,
            RRF_RT_REG_BINARY,
            None,
            Some(switch.as_mut_ptr().cast()),
            Some(&mut size),
        );
        has_command.is_ok() && (has_switch.is_err() || is_switched_on(&switch))
    }
}

/// Startup Apps writes an even number first for on and an odd one for off.
fn is_switched_on(switch: &[u8]) -> bool {
    switch.first().is_none_or(|state| state % 2 == 0)
}

fn set_start_at_login(wanted: bool) {
    let Ok(rimkey) = std::env::current_exe() else {
        return;
    };
    let command = HSTRING::from(format!("\"{}\" daemon", rimkey.display()));
    // SAFETY: the length covers the text and its closing zero.
    let result = unsafe {
        // Without its switch the program counts as switched on.
        let switch = RegDeleteKeyValueW(HKEY_CURRENT_USER, STARTUP_APPS_KEY, RUN_VALUE);
        let changed = if wanted {
            let size = (command.len() + 1) * 2;
            let command = Some(command.as_ptr().cast());
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                RUN_KEY,
                RUN_VALUE,
                REG_SZ.0,
                command,
                size as u32,
            )
        } else {
            RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, RUN_VALUE)
        };
        [switch, changed]
    };
    for result in result {
        if !matches!(result, ERROR_SUCCESS | ERROR_FILE_NOT_FOUND) {
            eprintln!("cannot change start at login: {result:?}");
        }
    }
}

/// An empty icon if the .exe has none.
pub fn app_icon(size: i32) -> HICON {
    // SAFETY: `ICON` is a number and not a pointer.
    unsafe {
        GetModuleHandleW(None)
            .and_then(|exe| {
                LoadImageW(
                    Some(exe.into()),
                    ICON,
                    IMAGE_ICON,
                    size,
                    size,
                    LR_DEFAULTCOLOR,
                )
            })
            .map_or_else(|_| HICON::default(), |icon| HICON(icon.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_apps_can_switch_rimkey_off() {
        assert!(is_switched_on(&[2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]));
        assert!(is_switched_on(&[6, 0, 0, 0]));
        assert!(!is_switched_on(&[3, 0, 0, 0, 0x5b, 0x1c, 0x92, 0x6e]));
        assert!(!is_switched_on(&[7, 0, 0, 0]));
        assert!(is_switched_on(&[]));
    }
}
