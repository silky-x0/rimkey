use std::cell::RefCell;
use std::ffi::c_void;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread;

use iced::advanced::graphics;
use iced::advanced::renderer::{Headless, Style};
use iced::futures::StreamExt;
use iced::futures::channel::mpsc::UnboundedReceiver;
use iced::futures::executor::block_on;
use iced::{Color, Renderer, Size, Theme, mouse};
use iced_runtime::UserInterface;
use iced_runtime::user_interface::Cache;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, w};

use super::{Event, State, Surface, Waited};
use crate::pad_view;
use crate::platform::Tray;

pub const CLASS: PCWSTR = w!("RimkeyOverlay");
const DISTANCE_FROM_TASKBAR: f32 = 16.0;
const STANDARD_DPI: f32 = 96.0;
const TEXT_SIZE: f32 = 16.0;
const MESSAGES: u32 = WM_APP;

enum Message {
    Event(Box<Event>),
    Waited(Waited),
}

struct Overlay {
    window: HWND,
    messages: Receiver<Message>,
    sender: Sender<Message>,
    state: State,
    renderer: Renderer,
    cache: Cache,
    /// What is on the screen, and where.
    shown: Option<(Surface, Place)>,
}

/// Bottom centre of a screen, in its own pixels.
#[derive(Debug, Clone, Copy)]
struct Place {
    centre: i32,
    bottom: i32,
    scale: f32,
}

thread_local! {
    static OVERLAY: RefCell<Option<Overlay>> = const { RefCell::new(None) };
}

/// Blocks the calling thread until `events` closes. Also shows the tray icon.
pub fn run(mut events: UnboundedReceiver<Event>) -> Result<(), String> {
    let window = open().map_err(|error| error.message())?;
    let _tray = Tray::new()?;
    let (sender, messages) = channel();
    let target = window.0 as isize;
    let mut fonts = graphics::text::font_system()
        .write()
        .map_err(|error| error.to_string())?;
    for font in pad_view::FONTS {
        fonts.load_font(font.into());
    }
    drop(fonts);
    let renderer = block_on(<Renderer as Headless>::new(
        pad_view::SANS,
        TEXT_SIZE.into(),
        None,
    ))
    .ok_or("the overlay cannot draw")?;
    OVERLAY.set(Some(Overlay {
        window,
        messages,
        sender: sender.clone(),
        state: State::default(),
        renderer,
        cache: Cache::default(),
        shown: None,
    }));
    thread::spawn(move || {
        while let Some(event) = block_on(events.next()) {
            if sender.send(Message::Event(event.into())).is_err() {
                return;
            }
            post(target, MESSAGES);
        }
        post(target, WM_CLOSE);
    });
    let mut message = MSG::default();
    // SAFETY: `message` is valid.
    unsafe {
        while GetMessageW(&mut message, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
    OVERLAY.set(None);
    Ok(())
}

fn post(window: isize, message: u32) {
    // SAFETY: the messages carry no pointers.
    let _ = unsafe { PostMessageW(Some(HWND(window as _)), message, WPARAM(0), LPARAM(0)) };
}

fn open() -> windows::core::Result<HWND> {
    // SAFETY: the names are static, and all pointers outlive the calls.
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let instance = GetModuleHandleW(None)?;
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(on_message),
            hInstance: instance.into(),
            lpszClassName: CLASS,
            ..Default::default()
        });
        CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            CLASS,
            w!("Rimkey"),
            WS_POPUP,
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
}

unsafe extern "system" fn on_message(
    window: HWND,
    message: u32,
    value: WPARAM,
    pointer: LPARAM,
) -> LRESULT {
    match message {
        MESSAGES => {
            OVERLAY.with(|overlay| {
                if let Ok(mut overlay) = overlay.try_borrow_mut()
                    && let Some(overlay) = overlay.as_mut()
                {
                    overlay.take_messages();
                    overlay.refresh();
                }
            });
            LRESULT(0)
        }
        WM_DESTROY => {
            // SAFETY: takes no pointers.
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        // SAFETY: passes on what Windows gave.
        _ => unsafe { DefWindowProcW(window, message, value, pointer) },
    }
}

impl Overlay {
    fn take_messages(&mut self) {
        while let Ok(message) = self.messages.try_recv() {
            match message {
                Message::Event(event) => {
                    for (time, waited) in self.state.update(*event) {
                        let (window, sender) = (self.window.0 as isize, self.sender.clone());
                        thread::spawn(move || {
                            thread::sleep(time);
                            if sender.send(Message::Waited(waited)).is_ok() {
                                post(window, MESSAGES);
                            }
                        });
                    }
                }
                Message::Waited(waited) => self.state.finish(waited),
            }
        }
    }

    fn refresh(&mut self) {
        let surface = self.state.surface();
        let Some(surface) = surface else {
            if self.shown.take().is_some() {
                // SAFETY: the window belongs to this thread.
                let _ = unsafe { ShowWindow(self.window, SW_HIDE) };
            }
            return;
        };
        let place = match self.shown {
            Some((shown, place)) if shown == surface => place,
            _ => Place::now(),
        };
        let image = self.draw(surface.size(), place.scale);
        if let Err(error) = show(self.window, &image, place) {
            eprintln!("cannot show the overlay: {error}");
        }
        self.shown = Some((surface, place));
    }

    fn draw(&mut self, size: Size, scale: f32) -> Image {
        let cache = std::mem::take(&mut self.cache);
        let mut interface = UserInterface::<(), Theme, Renderer>::build(
            self.state.view(),
            size,
            cache,
            &mut self.renderer,
        );
        interface.draw(
            &mut self.renderer,
            &Theme::Dark,
            &Style {
                text_color: pad_view::INK,
            },
            mouse::Cursor::Unavailable,
        );
        self.cache = interface.into_cache();
        let pixels = |length: f32| (length * scale).round() as u32;
        let size = Size::new(pixels(size.width), pixels(size.height));
        let mut pixels = self.renderer.screenshot(size, scale, Color::TRANSPARENT);
        // Windows wants blue first.
        for pixel in pixels.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        Image { size, pixels }
    }
}

struct Image {
    size: Size<u32>,
    pixels: Vec<u8>,
}

impl Place {
    /// On the screen of the window in front.
    fn now() -> Self {
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let (mut dpi, mut same) = (0, 0);
        // SAFETY: all pointers outlive the calls.
        unsafe {
            let monitor = MonitorFromWindow(GetForegroundWindow(), MONITOR_DEFAULTTOPRIMARY);
            let _ = GetMonitorInfoW(monitor, &mut info);
            let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut same);
        }
        let scale = if dpi == 0 {
            1.0
        } else {
            dpi as f32 / STANDARD_DPI
        };
        Self {
            centre: (info.rcWork.left + info.rcWork.right) / 2,
            bottom: info.rcWork.bottom - (DISTANCE_FROM_TASKBAR * scale).round() as i32,
            scale,
        }
    }
}

fn show(window: HWND, image: &Image, place: Place) -> windows::core::Result<()> {
    let size = SIZE {
        cx: image.size.width as i32,
        cy: image.size.height as i32,
    };
    let position = POINT {
        x: place.centre - size.cx / 2,
        y: place.bottom - size.cy,
    };
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: size.cx,
            // Negative puts the first row at the top.
            biHeight: -size.cy,
            biPlanes: 1,
            biBitCount: 32,
            ..Default::default()
        },
        ..Default::default()
    };
    let blend = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        SourceConstantAlpha: 255,
        AlphaFormat: AC_SRC_ALPHA as u8,
        ..Default::default()
    };
    // SAFETY: the bitmap has the size of `image`, and everything made here is freed here.
    unsafe {
        let mut bits: *mut c_void = std::ptr::null_mut();
        let bitmap = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0)?;
        std::ptr::copy_nonoverlapping(image.pixels.as_ptr(), bits.cast(), image.pixels.len());
        let memory = CreateCompatibleDC(None);
        let old = SelectObject(memory, bitmap.into());
        let updated = UpdateLayeredWindow(
            window,
            None,
            Some(&position),
            Some(&size),
            Some(memory),
            Some(&POINT::default()),
            COLORREF(0),
            Some(&blend),
            ULW_ALPHA,
        );
        SelectObject(memory, old);
        let _ = DeleteDC(memory);
        let _ = DeleteObject(bitmap.into());
        updated?;
        // Again each time, because a later topmost window goes above.
        SetWindowPos(
            window,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
        )
    }
}
