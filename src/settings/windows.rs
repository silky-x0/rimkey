use iced::{Task, window};
use iced_runtime::window::raw_window_handle::RawWindowHandle;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::platform::app_icon;

/// `#2b2e31`, blue first.
static TITLE_BAR: COLORREF = COLORREF(0x31_2e_2b);

/// Gives the open window its icon and title bar colour, and moves it off the taskbar.
pub fn dress<T: Send + 'static>() -> Task<T> {
    window::oldest()
        .and_then(|id| {
            window::run(id, |window| {
                if let Ok(handle) = window.window_handle()
                    && let RawWindowHandle::Win32(handle) = handle.as_raw()
                {
                    dress_window(HWND(handle.hwnd.get() as _));
                }
            })
        })
        .discard()
}

fn dress_window(window: HWND) {
    // SAFETY: the window is open, and all pointers outlive the calls.
    unsafe {
        // Windows 10 has no such attribute and keeps its own dark title bar.
        let _ = DwmSetWindowAttribute(
            window,
            DWMWA_CAPTION_COLOR,
            (&raw const TITLE_BAR).cast(),
            size_of::<COLORREF>() as u32,
        );
        let dpi = GetDpiForWindow(window);
        for (kind, size) in [(ICON_SMALL, SM_CXSMICON), (ICON_BIG, SM_CXICON)] {
            let icon = app_icon(GetSystemMetricsForDpi(size, dpi));
            let (kind, icon) = (WPARAM(kind as usize), LPARAM(icon.0 as isize));
            SendMessageW(window, WM_SETICON, Some(kind), Some(icon));
        }
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let monitor = MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST);
        let mut place = RECT::default();
        if GetMonitorInfoW(monitor, &mut info).as_bool()
            && GetWindowRect(window, &mut place).is_ok()
        {
            let screen = info.rcWork;
            let width = (place.right - place.left).min(screen.right - screen.left);
            let height = (place.bottom - place.top).min(screen.bottom - screen.top);
            let left = place.left.min(screen.right - width).max(screen.left);
            let top = place.top.min(screen.bottom - height).max(screen.top);
            let flags = SWP_NOZORDER | SWP_NOACTIVATE;
            let _ = SetWindowPos(window, None, left, top, width, height, flags);
        }
    }
}
