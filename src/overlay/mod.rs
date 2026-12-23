use std::cell::Cell;
use std::thread;
use std::time::Duration;

use iced::futures::channel::mpsc::UnboundedReceiver;
use iced::futures::channel::oneshot;
use iced::futures::{StreamExt, stream};
use iced::widget::{canvas, container, space, text};
use iced::{Color, Element, Length, Size, Task, Theme, border, theme, window};
use iced_layershell::reexport::{
    Anchor, KeyboardInteractivity, Layer, NewLayerShellSettings, OutputOption,
};
use iced_layershell::settings::{LayerShellSettings, StartMode};
use iced_layershell::to_layer_message;

use crate::config::Config;
use crate::engine::{Level, View};
use crate::geometry::Layout;
use crate::pad_view::{self, Compact, PadView};

const PAD_SIZE: Size = Size::new(480.0, 300.0);
const COMPACT_SIZE: Size = Size::new(260.0, 72.0);
const NOTE_SIZE: Size = Size::new(460.0, 96.0);
const NOTE_TEXT: f32 = 14.0;
const NOTE_PADDING: f32 = 20.0;
const FAILURE_CHARS: usize = 150;
const FAILURE_TIME: Duration = Duration::from_secs(3);
/// How long "No match" outlives the pad.
const MISS_TIME: Duration = Duration::from_millis(700);
/// Without a finger for this long, the compact form becomes the whole pad.
const REST_TIME: Duration = Duration::from_millis(800);
const DISTANCE_FROM_SCREEN_EDGE: i32 = 40;

#[derive(Debug, Clone)]
pub enum Event {
    Show {
        config: Config,
        layout: Layout,
        /// A finger landed before the delay was over, so the whole pad would only distract.
        compact: bool,
    },
    View(View),
    Status(Status),
    Hide,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    Level {
        level: Level,
        percent: u32,
        muted: bool,
    },
    /// The newest step. The Overlay adds up the steps of one touch.
    Seek {
        seconds: i32,
    },
    /// A Button label or Shape name whose Action ran.
    Ran(String),
    ShapeUnknown,
    Failed(String),
}

#[to_layer_message(multi)]
#[derive(Debug, Clone)]
enum Message {
    Event(Event),
    FailureOver { number: u32 },
    MissOver { number: u32 },
    Rested { number: u32 },
    Closed,
}

#[derive(Default)]
struct State {
    pad: Option<(Config, Layout)>,
    compact: bool,
    view: View,
    /// The newest view with a finger in it.
    touched: View,
    /// Counts touches and lifts.
    changes: u32,
    status: Option<Status>,
    failure: Option<String>,
    failures: u32,
    missed: bool,
    misses: u32,
}

/// What is on the screen. A note is a failure or "No match" after the pad is gone.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Surface {
    Pad(Size),
    Compact,
    Note,
}

struct App {
    state: State,
    surface: Option<(window::Id, Surface)>,
}

/// Blocks the calling thread until `events` closes.
pub fn run(events: UnboundedReceiver<Event>) -> Result<(), String> {
    iced_layershell::disable_clipboard();
    let events = Cell::new(Some(events));
    let boot = move || {
        let app = App {
            state: State::default(),
            surface: None,
        };
        let events = events.take().map_or_else(Task::none, |events| {
            let closed = stream::once(async { Message::Closed });
            Task::stream(events.map(Message::Event).chain(closed))
        });
        (app, events)
    };
    let app = iced_layershell::daemon(boot, || "rimkey".to_string(), App::update, App::view);
    pad_view::FONTS
        .into_iter()
        .fold(app, |app, font| app.font(font))
        .default_font(pad_view::SANS)
        .style(|_, _| theme::Style {
            background_color: Color::TRANSPARENT,
            text_color: pad_view::INK,
        })
        .theme(|_: &App, _| Theme::Dark)
        .antialiasing(true)
        .layer_settings(LayerShellSettings {
            start_mode: StartMode::Background,
            events_transparent: true,
            keyboard_interactivity: KeyboardInteractivity::None,
            ..Default::default()
        })
        .run()
        .map_err(|e| e.to_string())
}

impl State {
    fn handle(&mut self, event: Event) {
        match event {
            Event::Show {
                config,
                layout,
                compact,
            } => {
                self.pad = Some((config, layout));
                self.compact = compact;
                self.view = View::default();
                self.touched = View::default();
                self.changes += 1;
                self.status = None;
                self.missed = false;
            }
            Event::Hide => {
                self.pad = None;
                if self.status.take() == Some(Status::ShapeUnknown) {
                    self.missed = true;
                    self.misses += 1;
                }
            }
            Event::View(view) => {
                if view.touch.is_some() {
                    self.touched = view.clone();
                }
                if view.touch.is_some() != self.view.touch.is_some() {
                    self.changes += 1;
                    if view.touch.is_some() {
                        self.status = None;
                    }
                }
                self.view = view;
            }
            Event::Status(Status::Failed(text)) => {
                self.failure = Some(text.split_whitespace().collect::<Vec<_>>().join(" "));
                self.failures += 1;
            }
            Event::Status(Status::Seek { seconds }) => {
                let before = match self.status {
                    Some(Status::Seek { seconds }) => seconds,
                    _ => 0,
                };
                let seconds = before.saturating_add(seconds);
                self.status = Some(Status::Seek { seconds });
            }
            Event::Status(status) => self.status = Some(status),
        }
    }

    fn surface(&self) -> Option<Surface> {
        match &self.pad {
            Some(_) if self.compact => Some(Surface::Compact),
            Some((_, layout)) => Some(Surface::Pad(pad_view::pad_size(layout.pad, PAD_SIZE))),
            None => (self.failure.is_some() || self.missed).then_some(Surface::Note),
        }
    }

    fn note(&self) -> (String, Color) {
        let Some(failure) = &self.failure else {
            return (pad_view::NO_MATCH.into(), pad_view::INK);
        };
        let mut shown: String = failure.chars().take(FAILURE_CHARS).collect();
        if shown.len() < failure.len() {
            shown.push('…');
        }
        (shown, pad_view::ERROR)
    }

    /// Compact with no finger on the touchpad.
    fn is_resting(&self) -> bool {
        self.pad.is_some() && self.compact && self.view.touch.is_none()
    }
}

impl App {
    fn update(&mut self, message: Message) -> Task<Message> {
        let mut tasks = Vec::new();
        let state = &mut self.state;
        match message {
            Message::Event(event) => {
                let before = (state.failures, state.misses, state.changes);
                state.handle(event);
                let (failures, misses, changes) = (state.failures, state.misses, state.changes);
                if failures != before.0 {
                    tasks.push(after(
                        FAILURE_TIME,
                        Message::FailureOver { number: failures },
                    ));
                }
                if misses != before.1 {
                    tasks.push(after(MISS_TIME, Message::MissOver { number: misses }));
                }
                if changes != before.2 && state.is_resting() {
                    tasks.push(after(REST_TIME, Message::Rested { number: changes }));
                }
            }
            Message::FailureOver { number } if number == state.failures => state.failure = None,
            Message::MissOver { number } if number == state.misses => state.missed = false,
            Message::Rested { number } if number == state.changes && state.is_resting() => {
                state.compact = false;
            }
            Message::Closed => return iced::exit(),
            _ => {}
        }

        let wanted = self.state.surface();
        if wanted == self.surface.map(|(_, surface)| surface) {
            return Task::batch(tasks);
        }
        let close = self
            .surface
            .take()
            .map_or_else(Task::none, |(id, _)| window::close(id));
        let open = wanted.map_or_else(Task::none, |surface| {
            let (id, open) = Message::layershell_open(surface_settings(surface));
            self.surface = Some((id, surface));
            open
        });
        tasks.extend([close, open]);
        Task::batch(tasks)
    }

    fn view(&self, id: window::Id) -> Element<'_, Message> {
        // A closed surface can still ask for one more frame.
        if self.surface.is_none_or(|(surface, _)| surface != id) {
            return space().into();
        }
        if let Some((config, layout)) = &self.state.pad {
            if self.state.compact {
                return canvas(Compact {
                    config,
                    layout,
                    view: &self.state.touched,
                    status: self.state.status.as_ref(),
                    failure: self.state.failure.as_deref(),
                })
                .width(Length::Fill)
                .height(Length::Fill)
                .into();
            }
            let has_shapes = config.shapes.iter().any(|shape| shape.enabled);
            return canvas(PadView {
                config,
                layout: layout.clone(),
                view: self.state.view.clone(),
                status: self.state.status.as_ref(),
                failure: self.state.failure.as_deref(),
                hint: if has_shapes { "Draw a shape" } else { "" },
                on_zone: None,
                ghost: false,
            })
            .width(Length::Fill)
            .height(Length::Fill)
            .into();
        }
        let (shown, color) = self.state.note();
        let width = pad_view::text_width(&shown, NOTE_TEXT, pad_view::SANS);
        // See `pad_view::draw_text` for right-to-left text in one line.
        let align = if width <= NOTE_SIZE.width - 2.0 * NOTE_PADDING {
            text::Alignment::Default
        } else {
            text::Alignment::Center
        };
        let plate = container(
            text(shown)
                .size(NOTE_TEXT)
                .color(color)
                .align_x(align)
                .wrapping(text::Wrapping::WordOrGlyph),
        )
        .padding([12.0, NOTE_PADDING])
        .style(|_| {
            container::background(pad_view::PLATE)
                .border(border::rounded(12).width(1).color(pad_view::BORDER))
        });
        container(plate)
            .center_x(Length::Fill)
            .align_bottom(Length::Fill)
            .into()
    }
}

fn surface_settings(surface: Surface) -> NewLayerShellSettings {
    let size = match surface {
        Surface::Pad(size) => size,
        Surface::Compact => COMPACT_SIZE,
        Surface::Note => NOTE_SIZE,
    };
    NewLayerShellSettings {
        size: Some((size.width.round() as u32, size.height.round() as u32)),
        layer: Layer::Overlay,
        anchor: Anchor::Bottom,
        exclusive_zone: Some(0),
        margin: Some((0, 0, DISTANCE_FROM_SCREEN_EDGE, 0)),
        keyboard_interactivity: KeyboardInteractivity::None,
        output_option: OutputOption::Active,
        events_transparent: true,
        namespace: Some("rimkey".into()),
    }
}

fn after(delay: Duration, message: Message) -> Task<Message> {
    let (done, wait) = oneshot::channel();
    thread::spawn(move || {
        thread::sleep(delay);
        let _ = done.send(message);
    });
    Task::future(wait).then(|message| message.map_or_else(|_| Task::none(), Task::done))
}

#[cfg(test)]
mod tests {
    use iced::Rectangle;

    use super::*;
    use crate::geometry::Pad;
    use crate::headless::{Picture, RIGHT_TO_LEFT, Screen};

    const PAD: Pad = Pad {
        width_mm: 100.0,
        height_mm: 50.0,
    };

    fn state(events: impl IntoIterator<Item = Event>) -> State {
        let mut state = State::default();
        events.into_iter().for_each(|event| state.handle(event));
        state
    }

    fn show() -> Event {
        let config = Config::default();
        let layout = Layout::new(&config.edges, PAD);
        Event::Show {
            config,
            layout,
            compact: false,
        }
    }

    fn show_compact() -> Event {
        let Event::Show { config, layout, .. } = show() else {
            unreachable!()
        };
        Event::Show {
            config,
            layout,
            compact: true,
        }
    }

    fn view(touch: Option<[f32; 2]>) -> Event {
        Event::View(View {
            touch,
            ..View::default()
        })
    }

    fn seek(seconds: i32) -> Event {
        Event::Status(Status::Seek { seconds })
    }

    fn failed() -> Event {
        Event::Status(Status::Failed("no player".into()))
    }

    #[test]
    fn seek_steps_add_up_until_the_next_touch() {
        let touch = Some([50.0, 45.0]);
        let slide = [show(), view(touch), seek(5), view(touch), seek(5)];
        let mut state = state(slide);
        assert_eq!(state.status, Some(Status::Seek { seconds: 10 }));
        state.handle(view(None));
        assert_eq!(state.status, Some(Status::Seek { seconds: 10 }));
        state.handle(view(touch));
        assert_eq!(state.status, None);
        state.handle(seek(-5));
        assert_eq!(state.status, Some(Status::Seek { seconds: -5 }));
    }

    #[test]
    fn a_failure_outlives_the_pad_and_other_messages_do_not() {
        let pad = Some(Surface::Pad(pad_view::pad_size(PAD, PAD_SIZE)));
        assert_eq!(state([show()]).surface(), pad);
        assert_eq!(state([show(), failed()]).surface(), pad);
        assert_eq!(
            state([show(), failed(), Event::Hide]).surface(),
            Some(Surface::Note)
        );
        assert_eq!(
            state([show(), Event::Hide, failed()]).surface(),
            Some(Surface::Note)
        );
        assert_eq!(state([show(), seek(5), Event::Hide]).surface(), None);
        assert_eq!(state([show(), Event::Hide, seek(5)]).surface(), None);
    }

    #[test]
    fn no_match_outlives_the_pad_for_a_moment() {
        let miss = || Event::Status(Status::ShapeUnknown);
        let mut app = App {
            state: state([show(), miss()]),
            surface: None,
        };
        let _ = app.update(Message::Event(Event::Hide));
        assert_eq!(app.state.surface(), Some(Surface::Note));
        let _ = app.update(Message::MissOver { number: 1 });
        assert_eq!(app.state.surface(), None);
        // A new touch takes the old result away.
        let touch = view(Some([50.0, 25.0]));
        let state = state([show(), miss(), touch, Event::Hide]);
        assert_eq!(state.surface(), None);
    }

    #[test]
    fn the_compact_form_becomes_the_pad_once_the_finger_rests() {
        let mut app = App {
            state: State::default(),
            surface: None,
        };
        let touch = Some([95.0, 25.0]);
        for event in [show_compact(), view(touch), view(None), view(touch)] {
            let _ = app.update(Message::Event(event));
        }
        assert_eq!(app.state.surface(), Some(Surface::Compact));
        // The finger came back before the time was over.
        let _ = app.update(Message::Rested { number: 3 });
        let _ = app.update(Message::Rested { number: 4 });
        assert_eq!(app.state.surface(), Some(Surface::Compact));
        let _ = app.update(Message::Event(view(None)));
        assert_eq!(app.state.touched.touch, touch);
        let _ = app.update(Message::Rested { number: 5 });
        assert!(matches!(app.state.surface(), Some(Surface::Pad(_))));
    }

    fn note(app: &mut App) -> Picture {
        let id = window::Id::unique();
        app.surface = Some((id, Surface::Note));
        Screen::new(NOTE_SIZE).draw(app.view(id))
    }

    #[test]
    fn a_right_to_left_failure_is_drawn_on_its_plate() {
        let is_error = |[r, g, _]: [u8; 3]| r > 0xb0 && g < 0xa0;
        for name in RIGHT_TO_LEFT {
            let failed = Event::Status(Status::Failed(name.into()));
            let mut app = App {
                state: state([failed]),
                surface: None,
            };
            let picture = note(&mut app);
            picture.save(&format!("note-{}", name.len()));
            let all = Rectangle::with_size(NOTE_SIZE);
            let ink = picture.find(all, is_error);
            let ink = ink.unwrap_or_else(|| panic!("{name}: nothing drawn"));
            let off = ink.center_x() - all.center_x();
            assert!(off.abs() < 4.0, "{name}: {off} px off the center");
        }
    }

    #[test]
    fn a_long_failure_ends_in_an_ellipsis() {
        let shown = |text: String| {
            let state = state([Event::Status(Status::Failed(text))]);
            state.note().0
        };
        assert_eq!(shown("ä".repeat(FAILURE_CHARS)), "ä".repeat(FAILURE_CHARS));
        let cut = shown("ä".repeat(FAILURE_CHARS + 1));
        assert_eq!(cut, "ä".repeat(FAILURE_CHARS) + "…");
        assert_eq!(state([]).note().0, pad_view::NO_MATCH);
    }

    #[test]
    fn showing_again_forgets_the_last_time() {
        let miss = || Event::Status(Status::ShapeUnknown);
        for old in [miss(), seek(5)] {
            assert_eq!(state([show(), old, show()]).status, None);
        }
        let state = state([show(), miss(), Event::Hide, show()]);
        assert!(!state.missed && state.status.is_none());
        assert!(matches!(state.surface(), Some(Surface::Pad(_))));
    }

    #[test]
    fn an_old_timer_leaves_a_newer_no_match_alone() {
        let miss = || Event::Status(Status::ShapeUnknown);
        let mut app = App {
            state: State::default(),
            surface: None,
        };
        for event in [show(), miss(), Event::Hide, show(), miss(), Event::Hide] {
            let _ = app.update(Message::Event(event));
        }
        let _ = app.update(Message::MissOver { number: 1 });
        assert_eq!(app.state.surface(), Some(Surface::Note));
        let _ = app.update(Message::MissOver { number: 2 });
        assert_eq!(app.state.surface(), None);
    }

    #[test]
    fn the_overlay_takes_no_input() {
        for surface in [Surface::Pad(PAD_SIZE), Surface::Compact, Surface::Note] {
            let settings = surface_settings(surface);
            assert!(settings.events_transparent, "{surface:?}");
            let keyboard = settings.keyboard_interactivity;
            assert_eq!(keyboard, KeyboardInteractivity::None, "{surface:?}");
        }
    }

    #[test]
    fn a_failure_of_several_lines_becomes_one_paragraph() {
        let text = "error at line 5\n  |\n5 | size_mm = x\n";
        let state = state([Event::Status(Status::Failed(text.into()))]);
        let shown = state.failure.as_deref();
        assert_eq!(shown, Some("error at line 5 | 5 | size_mm = x"));
    }

    #[test]
    fn a_failure_stays_for_its_full_time() {
        let mut app = App {
            state: State::default(),
            surface: None,
        };
        let _ = app.update(Message::Event(failed()));
        let _ = app.update(Message::Event(failed()));
        let _ = app.update(Message::FailureOver { number: 1 });
        assert!(app.surface.is_some());
        let _ = app.update(Message::FailureOver { number: 2 });
        assert!(app.surface.is_none());
    }
}
