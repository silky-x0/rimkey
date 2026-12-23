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
use crate::pad_view::{self, PadView};

const PAD_SIZE: Size = Size::new(560.0, 360.0);
const FAILURE_SIZE: Size = Size::new(460.0, 96.0);
const FAILURE_CHARS: usize = 150;
const FAILURE_TIME: Duration = Duration::from_secs(3);
const DISTANCE_FROM_SCREEN_EDGE: i32 = 40;

#[derive(Debug, Clone)]
pub enum Event {
    Show {
        config: Config,
        layout: Layout,
        /// A finger landed before the delay ended.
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
    Closed,
}

#[derive(Default)]
struct State {
    pad: Option<(Config, Layout)>,
    view: View,
    status: Option<Status>,
    failure: Option<String>,
    failures: u32,
}

/// What is on the screen. A failure gets its own small surface once the pad is gone.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Surface {
    Pad(Size),
    Failure,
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
            Event::Show { config, layout, .. } => {
                self.pad = Some((config, layout));
                self.view = View::default();
                self.status = None;
            }
            Event::Hide => self.pad = None,
            Event::View(view) => {
                if view.touch.is_some() && self.view.touch.is_none() {
                    self.status = None;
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
        match (&self.pad, &self.failure) {
            (Some((_, layout)), _) => Some(Surface::Pad(pad_view::pad_size(layout.pad, PAD_SIZE))),
            (None, Some(_)) => Some(Surface::Failure),
            (None, None) => None,
        }
    }
}

impl App {
    fn update(&mut self, message: Message) -> Task<Message> {
        let mut task = Task::none();
        match message {
            Message::Event(event) => {
                let failures = self.state.failures;
                self.state.handle(event);
                let number = self.state.failures;
                if number != failures {
                    task = after(FAILURE_TIME, Message::FailureOver { number });
                }
            }
            Message::FailureOver { number } => {
                if number == self.state.failures {
                    self.state.failure = None;
                }
            }
            Message::Closed => return iced::exit(),
            _ => {}
        }

        let wanted = self.state.surface();
        if wanted == self.surface.map(|(_, surface)| surface) {
            return task;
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
        Task::batch([close, open, task])
    }

    fn view(&self, id: window::Id) -> Element<'_, Message> {
        // A closed surface can still ask for one more frame.
        if self.surface.is_none_or(|(surface, _)| surface != id) {
            return space().into();
        }
        if let Some((config, layout)) = &self.state.pad {
            let has_shapes = config.shapes.iter().any(|shape| shape.enabled);
            return canvas(PadView {
                config,
                layout: layout.clone(),
                view: self.state.view.clone(),
                status: self.state.status.as_ref(),
                failure: self.state.failure.as_deref(),
                hint: if has_shapes { "Draw a shape" } else { "" },
                on_zone: None,
            })
            .width(Length::Fill)
            .height(Length::Fill)
            .into();
        }
        let failure = self.state.failure.as_deref().unwrap_or_default();
        let mut shown: String = failure.chars().take(FAILURE_CHARS).collect();
        if shown.len() < failure.len() {
            shown.push('…');
        }
        let plate = container(
            text(shown)
                .size(14)
                .color(pad_view::ERROR)
                .center()
                .wrapping(text::Wrapping::WordOrGlyph),
        )
        .padding([12, 20])
        .style(|_| container::background(pad_view::PLATE).border(border::rounded(12)));
        container(plate)
            .center_x(Length::Fill)
            .align_bottom(Length::Fill)
            .into()
    }
}

fn surface_settings(surface: Surface) -> NewLayerShellSettings {
    let size = match surface {
        Surface::Pad(size) => size,
        Surface::Failure => FAILURE_SIZE,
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
    use super::*;
    use crate::geometry::Pad;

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
        let pad = Some(Surface::Pad(Size::new(560.0, 280.0)));
        assert_eq!(state([show()]).surface(), pad);
        assert_eq!(state([show(), failed()]).surface(), pad);
        assert_eq!(
            state([show(), failed(), Event::Hide]).surface(),
            Some(Surface::Failure)
        );
        assert_eq!(
            state([show(), Event::Hide, failed()]).surface(),
            Some(Surface::Failure)
        );
        assert_eq!(state([show(), seek(5), Event::Hide]).surface(), None);
        assert_eq!(state([show(), Event::Hide, seek(5)]).surface(), None);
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
