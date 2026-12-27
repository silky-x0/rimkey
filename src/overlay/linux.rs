use std::cell::Cell;
use std::time::Duration;
use std::{panic, thread};

use iced::futures::channel::mpsc::UnboundedReceiver;
use iced::futures::channel::oneshot;
use iced::futures::{StreamExt, stream};
use iced::widget::space;
use iced::{Color, Element, Task, Theme, theme, window};
use iced_layershell::reexport::{
    Anchor, KeyboardInteractivity, Layer, NewLayerShellSettings, OutputOption,
};
use iced_layershell::settings::{LayerShellSettings, Settings, StartMode};
use iced_layershell::to_layer_message;
use wayland_client::Connection;

use super::{Event, State, Surface, Waited};
use crate::pad_view;

const DISTANCE_FROM_SCREEN_EDGE: i32 = 40;
const LOST: &str = "The connection to the Wayland session was lost.";

#[to_layer_message(multi)]
#[derive(Debug, Clone)]
enum Message {
    Event(Event),
    Waited(Waited),
    Closed,
}

struct App {
    state: State,
    surface: Option<(window::Id, Surface)>,
}

/// Blocks the calling thread until `events` closes.
pub fn run(events: UnboundedReceiver<Event>, connection: Connection) -> Result<(), String> {
    iced_layershell::disable_clipboard();
    let shared = connection.clone();
    let is_lost = move || {
        let _ = shared.flush();
        shared.backend().last_error().is_some()
    };
    // The toolkit panics in many places if the compositor ends.
    let (lost, report) = (is_lost.clone(), panic::take_hook());
    panic::set_hook(Box::new(move |info| {
        if !lost() {
            report(info);
        }
    }));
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
    let result = panic::catch_unwind(panic::AssertUnwindSafe(|| {
        let app = iced_layershell::daemon(boot, || "rimkey".to_string(), App::update, App::view)
            .settings(Settings {
                with_connection: Some(connection.into()),
                ..Default::default()
            });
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
    }));
    match result {
        Ok(Ok(())) => Ok(()),
        Ok(Err(error)) => Err(if is_lost() {
            LOST.into()
        } else {
            error.to_string()
        }),
        Err(_) if is_lost() => Err(LOST.into()),
        Err(payload) => panic::resume_unwind(payload),
    }
}

impl App {
    fn update(&mut self, message: Message) -> Task<Message> {
        let mut tasks = Vec::new();
        match message {
            Message::Event(event) => {
                let waits = self.state.update(event).into_iter();
                tasks.extend(waits.map(|(time, waited)| after(time, Message::Waited(waited))));
            }
            Message::Waited(waited) => self.state.finish(waited),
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
        self.state.view()
    }
}

fn surface_settings(surface: Surface) -> NewLayerShellSettings {
    let size = surface.size();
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
    use crate::overlay::PAD_SIZE;

    #[test]
    fn the_overlay_takes_no_input() {
        for surface in [Surface::Pad(PAD_SIZE), Surface::Compact, Surface::Note] {
            let settings = surface_settings(surface);
            assert!(settings.events_transparent, "{surface:?}");
            let keyboard = settings.keyboard_interactivity;
            assert_eq!(keyboard, KeyboardInteractivity::None, "{surface:?}");
        }
    }
}
