//! Runs widgets without a screen, for tests.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::task::{Context, Poll, Wake};
use std::time::Instant;

use iced::advanced::renderer::{Headless, Style};
use iced::advanced::widget::operation::Outcome;
use iced::advanced::{clipboard, widget};
use iced::futures::{StreamExt, executor::block_on};
use iced::{Color, Element, Event, Point, Rectangle, Renderer, Size, Task, Theme, mouse, window};
use iced_runtime::user_interface::{Cache, UserInterface};
use iced_runtime::{Action, task};

use crate::pad_view::{FONTS, INK, SANS};

/// Hebrew, Arabic, both directions in one line, and one too long for a Button.
pub const RIGHT_TO_LEFT: [&str; 5] = [
    "שלום",
    "مرحبا",
    "مرحبا بالعالم",
    "Play שלום",
    "مرحبا بالعالم مرحبا بالعالم مرحبا بالعالم",
];

/// Unlike any color of the windows.
const BACKGROUND: Color = Color::from_rgb8(0x40, 0x00, 0x80);

pub fn load_fonts() {
    let mut system = iced::advanced::graphics::text::font_system()
        .write()
        .unwrap();
    for font in FONTS {
        system.load_font(font.into());
    }
}

struct Woken(AtomicBool);

impl Wake for Woken {
    fn wake(self: Arc<Self>) {
        self.0.store(true, Relaxed);
    }
}

pub struct Screen {
    pub renderer: Renderer,
    pub background: Color,
    /// Where the pointer is while it draws.
    pub pointer: Option<Point>,
    size: Size,
    cache: Option<Cache>,
}

impl Screen {
    pub fn new(size: Size) -> Self {
        load_fonts();
        let renderer = block_on(<Renderer as Headless>::new(SANS, 16.0.into(), None));
        Self {
            renderer: renderer.unwrap(),
            background: BACKGROUND,
            pointer: None,
            size,
            cache: Some(Cache::new()),
        }
    }

    fn with<Message, T>(
        &mut self,
        view: Element<'_, Message>,
        act: impl FnOnce(&mut UserInterface<'_, Message, Theme, Renderer>, &mut Renderer) -> T,
    ) -> T {
        let cache = self.cache.take().unwrap();
        let mut ui = UserInterface::build(view, self.size, cache, &mut self.renderer);
        let result = act(&mut ui, &mut self.renderer);
        self.cache = Some(ui.into_cache());
        result
    }

    /// What the widgets answer to `event`, and whether one of them took it.
    pub fn event<Message>(
        &mut self,
        view: Element<'_, Message>,
        event: &Event,
        pointer: Option<Point>,
    ) -> (Vec<Message>, iced::event::Status) {
        let mut messages = Vec::new();
        let cursor = pointer.map_or(mouse::Cursor::Unavailable, mouse::Cursor::Available);
        let (_, statuses) = self.with(view, |ui, renderer| {
            let events = std::slice::from_ref(event);
            ui.update(
                events,
                cursor,
                renderer,
                &mut clipboard::Null,
                &mut messages,
            )
        });
        (messages, statuses[0])
    }

    /// Runs `task` as far as it gets without waiting.
    pub fn run<'a, Message: 'static>(
        &mut self,
        view: impl Fn() -> Element<'a, Message>,
        task: Task<Message>,
    ) -> Vec<Message> {
        let mut messages = Vec::new();
        let Some(mut actions) = task::into_stream(task).map(StreamExt::fuse) else {
            return messages;
        };
        let woken = Arc::new(Woken(AtomicBool::new(true)));
        let waker = woken.clone().into();
        let mut context = Context::from_waker(&waker);
        while woken.0.swap(false, Relaxed) {
            while let Poll::Ready(Some(action)) = actions.poll_next_unpin(&mut context) {
                match action {
                    Action::Output(message) => messages.push(message),
                    Action::Widget(operation) => self.operate(&view, operation),
                    _ => {}
                }
            }
        }
        messages
    }

    pub fn operate<'a, Message>(
        &mut self,
        view: impl Fn() -> Element<'a, Message>,
        operation: Box<dyn widget::Operation>,
    ) {
        let mut next = Some(operation);
        while let Some(mut operation) = next.take() {
            self.with(view(), |ui, renderer| {
                ui.operate(renderer, &mut *operation);
            });
            if let Outcome::Chain(operation) = operation.finish() {
                next = Some(operation);
            }
        }
    }

    pub fn draw<Message>(&mut self, view: Element<'_, Message>) -> Picture {
        let cursor = self
            .pointer
            .map_or(mouse::Cursor::Unavailable, mouse::Cursor::Available);
        let redraw = Event::Window(window::Event::RedrawRequested(Instant::now()));
        self.with(view, |ui, renderer| {
            let mut messages = Vec::new();
            ui.update(
                &[redraw],
                cursor,
                renderer,
                &mut clipboard::Null,
                &mut messages,
            );
            ui.draw(renderer, &Theme::Dark, &Style { text_color: INK }, cursor);
        });
        self.picture()
    }

    /// What the renderer drew last.
    pub fn picture(&mut self) -> Picture {
        let (width, height) = (self.size.width as u32, self.size.height as u32);
        let pixels = self
            .renderer
            .screenshot(Size::new(width, height), 1.0, self.background);
        Picture {
            width: width as usize,
            pixels: pixels
                .as_chunks()
                .0
                .iter()
                .map(|&[r, g, b, _]| [r, g, b])
                .collect(),
        }
    }
}

#[derive(PartialEq)]
pub struct Picture {
    width: usize,
    pixels: Vec<[u8; 3]>,
}

impl Picture {
    /// The bounds of the pixels in `area` that `wanted` accepts.
    pub fn find(&self, area: Rectangle, wanted: impl Fn([u8; 3]) -> bool) -> Option<Rectangle> {
        let mut found: Option<Rectangle> = None;
        for (i, &pixel) in self.pixels.iter().enumerate() {
            let at = Point::new((i % self.width) as f32, (i / self.width) as f32);
            if area.contains(at) && wanted(pixel) {
                let pixel = Rectangle::new(at, Size::new(1.0, 1.0));
                found = Some(found.map_or(pixel, |all| all.union(&pixel)));
            }
        }
        found
    }

    /// For looking at it: `P6` image data.
    pub fn save(&self, name: &str) {
        let Some(folder) = std::env::var_os("RIMKEY_PICTURES") else {
            return;
        };
        let height = self.pixels.len() / self.width;
        let mut data = format!("P6\n{} {height}\n255\n", self.width).into_bytes();
        data.extend(self.pixels.iter().flatten());
        std::fs::write(
            std::path::Path::new(&folder).join(format!("{name}.ppm")),
            data,
        )
        .unwrap();
    }
}

/// Light and without a hue, as `INK` is.
pub fn is_ink([r, g, b]: [u8; 3]) -> bool {
    r.min(g).min(b) > 0xa0
}

#[cfg(test)]
mod tests {
    use iced::advanced::Renderer as _;
    use iced::advanced::text::{self, Renderer as _};
    use iced::alignment::Vertical;
    use iced::widget::canvas;

    use super::*;
    use crate::config::Config;
    use crate::engine::{Level, View};
    use crate::geometry::{Layout, Pad};
    use crate::overlay::Status;
    use crate::pad_view::{PadView, Projection};

    /// The menus and text fields of iced clip to a viewport, which a scrolled area cuts.
    #[test]
    fn text_is_cut_at_the_edge_of_its_layer() {
        let size = Size::new(200.0, 60.0);
        let mut screen = Screen::new(size);
        let layer = Rectangle::with_size(Size::new(200.0, 30.0));
        screen.draw(Element::<()>::from(iced::widget::space()));
        screen.renderer.with_layer(layer, |renderer| {
            let text = text::Text {
                content: "Empty workspace".into(),
                bounds: Size::new(200.0, 16.0),
                size: 13.0.into(),
                line_height: text::LineHeight::Absolute(16.0.into()),
                font: SANS,
                align_x: text::Alignment::Default,
                align_y: Vertical::Center,
                shaping: text::Shaping::Advanced,
                wrapping: text::Wrapping::None,
            };
            renderer.fill_text(text, Point::new(8.0, 30.0), INK, layer);
        });
        let picture = screen.picture();
        assert!(picture.find(layer, is_ink).is_some());
        let below = Rectangle::new(Point::new(0.0, 30.0), Size::new(200.0, 30.0));
        assert_eq!(picture.find(below, is_ink), None);
    }

    const PAD: Pad = Pad {
        width_mm: 101.0,
        height_mm: 52.0,
    };
    const FULL: Size = Size::new(480.0, 247.0);

    fn pad(config: &Config, status: Option<&Status>, failure: Option<&str>) -> Picture {
        let view = PadView {
            config,
            layout: Layout::new(&config.edges, PAD),
            view: View::default(),
            status,
            failure,
            shape: None,
            hint: "No shapes yet",
            selected: None,
            ghost: false,
        };
        let c = canvas::Canvas::new(view)
            .width(FULL.width)
            .height(FULL.height);
        Screen::new(FULL).draw(Element::<()>::from(c))
    }

    /// Pixels that differ between `a` and `b` outside `inside`.
    fn changed_outside(a: &Picture, b: &Picture, inside: Rectangle) -> Option<Rectangle> {
        let mut found: Option<Rectangle> = None;
        for (i, (x, y)) in a.pixels.iter().zip(&b.pixels).enumerate() {
            let at = Point::new((i % a.width) as f32, (i / a.width) as f32);
            if x != y && !inside.contains(at) {
                let pixel = Rectangle::new(at, Size::new(1.0, 1.0));
                found = Some(found.map_or(pixel, |all| all.union(&pixel)));
            }
        }
        found
    }

    /// The smallest Canvas the config accepts: 11 mm by 10 mm.
    fn smallest_canvas() -> Config {
        let mut config = Config::default();
        config.edges.left.size_mm = 45.0;
        config.edges.right.size_mm = 45.0;
        config.edges.top.size_mm = 21.0;
        config.edges.bottom.size_mm = 21.0;
        config.validate(PAD).expect("a valid config");
        config
    }

    #[test]
    fn a_readout_stays_on_the_smallest_valid_canvas() {
        let config = smallest_canvas();
        let canvas = Projection::new(PAD, FULL).rect(&Layout::new(&config.edges, PAD).canvas());
        let empty = pad(&config, None, None);
        let level = Status::Level {
            level: Level::Brightness,
            percent: 100,
            muted: false,
        };
        let with = pad(&config, Some(&level), None);
        with.save("smallest-canvas-readout");
        assert_eq!(
            changed_outside(&empty, &with, canvas),
            None,
            "canvas {canvas:?}"
        );
        assert!(with.find(canvas, is_ink).is_some(), "no readout drawn");
    }

    #[test]
    fn a_failure_stays_on_the_smallest_valid_canvas() {
        let config = smallest_canvas();
        let canvas = Projection::new(PAD, FULL).rect(&Layout::new(&config.edges, PAD).canvas());
        let empty = pad(&config, None, None);
        let with = pad(&config, None, Some("Mute failed: wpctl was not found"));
        with.save("smallest-canvas-failure");
        assert_eq!(
            changed_outside(&empty, &with, canvas),
            None,
            "canvas {canvas:?}"
        );
    }

    #[test]
    fn a_failure_with_a_readout_stays_on_the_smallest_valid_canvas() {
        let config = smallest_canvas();
        let canvas = Projection::new(PAD, FULL).rect(&Layout::new(&config.edges, PAD).canvas());
        let empty = pad(&config, None, None);
        let level = Status::Level {
            level: Level::Brightness,
            percent: 100,
            muted: false,
        };
        let with = pad(
            &config,
            Some(&level),
            Some("Mute failed: wpctl was not found"),
        );
        with.save("smallest-canvas-readout-failure");
        assert_eq!(
            changed_outside(&empty, &with, canvas),
            None,
            "canvas {canvas:?}"
        );
        let is_failure = |[r, g, _]: [u8; 3]| r > 0xb0 && g < 0xa0;
        if let (Some(figure), Some(failure)) =
            (with.find(canvas, is_ink), with.find(canvas, is_failure))
        {
            assert!(
                !failure.intersects(&figure),
                "failure {failure:?} over figure {figure:?}"
            );
        }
    }
}
