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
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, w};

use super::{Event, State, Surface, Waited};
use crate::pad_view;
use crate::platform::Tray;

pub const CLASS: PCWSTR = w!("RimkeyOverlay");
const STANDARD_DPI: f32 = 96.0;
const TEXT_SIZE: f32 = 16.0;
const MESSAGES: u32 = WM_APP;

enum Message {
    Event(Box<Event>),
    Waited(Waited),
}

struct Overlay {
    /// Gets the messages and is never on the screen.
    window: HWND,
    messages: Receiver<Message>,
    sender: Sender<Message>,
    state: State,
    renderer: Renderer,
    shown: Vec<Shown>,
    /// Stays the same while anything is shown.
    screen: Option<Screen>,
}

/// A surface on the screen. Each one has its own window.
struct Shown {
    surface: Surface,
    window: HWND,
    cache: Cache,
}

struct Place {
    size: Size,
    /// Across and down the part of the screen that the taskbar leaves free: 0 is its start, 0.5
    /// its centre and 1 its end.
    anchor: [f32; 2],
    /// Distance from the borders of that part.
    margin: f32,
}

#[derive(Debug, Clone, Copy)]
struct Screen {
    /// Without the taskbar.
    free: RECT,
    scale: f32,
}

thread_local! {
    static OVERLAY: RefCell<Option<Overlay>> = const { RefCell::new(None) };
}

/// The mouse and the keyboard go to the windows below.
const SURFACE: WINDOW_EX_STYLE = WINDOW_EX_STYLE(
    WS_EX_LAYERED.0
        | WS_EX_TRANSPARENT.0
        | WS_EX_NOACTIVATE.0
        | WS_EX_TOOLWINDOW.0
        | WS_EX_TOPMOST.0,
);

/// Blocks the calling thread until `events` closes. Also shows the tray icon.
pub fn run(mut events: UnboundedReceiver<Event>) -> Result<(), String> {
    let window = register().map_err(|error| error.message())?;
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
        shown: Vec::new(),
        screen: None,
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

/// Returns the window that gets the messages.
fn register() -> windows::core::Result<HWND> {
    // SAFETY: the names are static, and all pointers outlive the calls.
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(on_message),
            hInstance: GetModuleHandleW(None)?.into(),
            lpszClassName: CLASS,
            ..Default::default()
        });
    }
    create(WINDOW_EX_STYLE::default(), Some(HWND_MESSAGE))
}

fn create(style: WINDOW_EX_STYLE, parent: Option<HWND>) -> windows::core::Result<HWND> {
    // SAFETY: the names are static.
    unsafe {
        let instance = GetModuleHandleW(None)?.into();
        CreateWindowExW(
            style,
            CLASS,
            w!("Rimkey"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            parent,
            None,
            Some(instance),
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
                    // Each message is posted once, but the first takes all that wait.
                    if overlay.take_messages() {
                        overlay.refresh();
                        // SAFETY: takes no pointers. What comes before the next frame shares a draw.
                        let _ = unsafe { DwmFlush() };
                    }
                }
            });
            LRESULT(0)
        }
        WM_CLOSE => {
            // SAFETY: takes no pointers.
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        // SAFETY: passes on what Windows gave.
        _ => unsafe { DefWindowProcW(window, message, value, pointer) },
    }
}

impl Overlay {
    /// `false` if there were none.
    fn take_messages(&mut self) -> bool {
        let mut took = false;
        while let Ok(message) = self.messages.try_recv() {
            took = true;
            match message {
                Message::Event(event) => {
                    if matches!(*event, Event::Show { .. }) {
                        self.screen = None;
                    }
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
        took
    }

    fn refresh(&mut self) {
        let wanted: Vec<Surface> = self.state.surface().into_iter().collect();
        if wanted.is_empty() {
            self.screen = None;
        } else {
            let screen = *self
                .screen
                .get_or_insert_with(Screen::of_the_window_in_front);
            for &surface in &wanted {
                if let Err(error) = self.show(surface, screen) {
                    eprintln!("cannot show the overlay: {error}");
                }
            }
        }
        // Last, so that nothing blinks when one surface takes the place of another.
        self.shown.retain(|shown| wanted.contains(&shown.surface));
    }

    fn show(&mut self, surface: Surface, screen: Screen) -> windows::core::Result<()> {
        let place = surface.place();
        let index = match self.shown.iter().position(|shown| shown.surface == surface) {
            Some(index) => index,
            None => {
                self.shown.push(Shown {
                    surface,
                    window: create(SURFACE, None)?,
                    cache: Cache::default(),
                });
                self.shown.len() - 1
            }
        };
        let image = self.draw(index, place.size, screen.scale);
        paint(
            self.shown[index].window,
            &image,
            screen.position(&place, image.size),
        )
    }

    fn draw(&mut self, index: usize, size: Size, scale: f32) -> Image {
        let cache = std::mem::take(&mut self.shown[index].cache);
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
        self.shown[index].cache = interface.into_cache();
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

impl Drop for Shown {
    fn drop(&mut self) {
        // SAFETY: the window belongs to this thread.
        let _ = unsafe { DestroyWindow(self.window) };
    }
}

impl Surface {
    fn place(self) -> Place {
        Place {
            size: self.size(),
            anchor: [0.5, 1.0],
            margin: 16.0,
        }
    }
}

struct Image {
    size: Size<u32>,
    pixels: Vec<u8>,
}

impl Screen {
    fn of_the_window_in_front() -> Self {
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
            free: info.rcWork,
            scale,
        }
    }

    fn position(&self, place: &Place, size: Size<u32>) -> POINT {
        let margin = (place.margin * self.scale).round();
        let along = |start: i32, end: i32, length: u32, anchor: f32| {
            let room = (end - start) as f32 - 2.0 * margin - length as f32;
            start + (margin + room * anchor).round() as i32
        };
        let (free, [across, down]) = (self.free, place.anchor);
        POINT {
            x: along(free.left, free.right, size.width, across),
            y: along(free.top, free.bottom, size.height, down),
        }
    }
}

fn paint(window: HWND, image: &Image, position: POINT) -> windows::core::Result<()> {
    let size = SIZE {
        cx: image.size.width as i32,
        cy: image.size.height as i32,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_surface_floats_above_all_and_takes_no_input() {
        register().unwrap();
        let window = create(SURFACE, None).unwrap();
        // SAFETY: the window was made on this thread, and is destroyed once.
        let style = unsafe {
            let style = GetWindowLongW(window, GWL_EXSTYLE) as u32;
            DestroyWindow(window).unwrap();
            style
        };
        for needed in [
            WS_EX_LAYERED,
            WS_EX_TRANSPARENT,
            WS_EX_NOACTIVATE,
            WS_EX_TOOLWINDOW,
            WS_EX_TOPMOST,
        ] {
            assert!(style & needed.0 != 0, "{needed:?}");
        }
    }

    #[test]
    fn surfaces_keep_their_distance_from_the_borders_of_the_free_part() {
        let screen = Screen {
            free: RECT {
                left: -1920,
                top: 0,
                right: 0,
                bottom: 1020,
            },
            scale: 1.5,
        };
        let position = |anchor| {
            let place = Place {
                size: Size::new(200.0, 100.0),
                anchor,
                margin: 16.0,
            };
            let POINT { x, y } = screen.position(&place, Size::new(300, 150));
            (x, y)
        };
        assert_eq!(position([0.0, 0.0]), (-1896, 24));
        assert_eq!(position([0.5, 1.0]), (-1110, 846));
        assert_eq!(position([1.0, 0.5]), (-324, 435));
    }
}
