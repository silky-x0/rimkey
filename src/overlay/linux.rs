use std::cell::Cell;
use std::thread;
use std::time::Duration;

use iced::futures::channel::mpsc::UnboundedReceiver;
use iced::futures::channel::oneshot;
use iced::futures::{StreamExt, stream};
use iced::widget::space;
use iced::{Color, Element, Task, Theme, theme, window};
use iced_layershell::reexport::{
    Anchor, KeyboardInteractivity, Layer, NewLayerShellSettings, OutputOption,
};
use iced_layershell::settings::{LayerShellSettings, StartMode};
use iced_layershell::to_layer_message;

use super::{Event, FAILURE_SIZE, FAILURE_TIME, State, Surface};
use crate::pad_view;

const DISTANCE_FROM_SCREEN_EDGE: i32 = 40;

#[to_layer_message(multi)]
#[derive(Debug, Clone)]
enum Message {
    Event(Event),
    FailureOver { number: u32 },
    Closed,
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
        self.state.view()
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
    use crate::overlay::Status;

    fn failed() -> Event {
        Event::Status(Status::Failed("no player".into()))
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
