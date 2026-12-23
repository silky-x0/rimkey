mod focus;
mod state;
mod view;

use std::thread;
use std::time::Duration;

use iced::futures::channel::mpsc;
use iced::futures::{Stream, StreamExt};
use iced::keyboard::{self, Key, key::Named};
use iced::widget::operation;
use iced::{Element, Event, Size, Subscription, Task, event, task, window};

use crate::config::Config;
use crate::pad_view;
use crate::platform::{self, RecordEvent, Recorder};
use state::{Message, Settings};

struct App {
    settings: Settings,
    /// Holds the touchpad. The handle ends the stream of its events.
    recorder: Option<(Recorder, task::Handle)>,
}

/// Blocks until the window closes.
pub fn run() -> Result<(), String> {
    let path = Config::default_path().ok_or("there is no config folder")?;
    let boot = move || App {
        settings: Settings::new(path.clone(), platform::pad()),
        recorder: None,
    };
    let app = iced::application(boot, App::update, App::view);
    pad_view::FONTS
        .into_iter()
        .fold(app, |app, font| app.font(font))
        .default_font(pad_view::SANS)
        .title("Rimkey settings")
        .theme(view::theme)
        .subscription(App::subscription)
        .antialiasing(true)
        .window(window::Settings {
            size: Size::new(1000.0, 700.0),
            min_size: Some(Size::new(900.0, 640.0)),
            exit_on_close_request: false,
            #[cfg(target_os = "linux")]
            platform_specific: window::settings::PlatformSpecific {
                application_id: "rimkey".into(),
                ..Default::default()
            },
            ..Default::default()
        })
        .run()
        .map_err(|e| e.to_string())
}

impl App {
    fn update(&mut self, message: Message) -> Task<Message> {
        let find = || focus::hidden_focus().map(Message::ScrollToFocus);
        match message {
            Message::FocusNext => return operation::focus_next().chain(find()),
            Message::FocusPrevious => return operation::focus_previous().chain(find()),
            Message::ScrollToFocus(target) => {
                return target.map_or_else(Task::none, focus::scroll_to);
            }
            message => self.settings.update(message),
        }
        if self.settings.closing {
            self.recorder = None;
            return iced::exit();
        }
        if self.settings.recording.is_none() {
            self.recorder = None;
            return Task::none();
        }
        if self.recorder.is_some() {
            return Task::none();
        }
        match Recorder::start() {
            Ok((recorder, events)) => {
                let (events, handle) = Task::stream(events).map(Message::Recorder).abortable();
                self.recorder = Some((recorder, handle.abort_on_drop()));
                events
            }
            Err(problem) => {
                let failed = RecordEvent::Failed(problem);
                self.settings.update(Message::Recorder(failed));
                Task::none()
            }
        }
    }

    fn view(&self) -> Element<'_, Message> {
        view::view(&self.settings)
    }

    fn subscription(&self) -> Subscription<Message> {
        Subscription::batch([
            event::listen_with(|event, _, _| shortcut(&event)),
            window::close_requests().map(|_| Message::CloseRequested),
            if self.settings.recording.is_some() {
                Subscription::run(seconds)
            } else {
                Subscription::none()
            },
        ])
    }
}

fn shortcut(event: &Event) -> Option<Message> {
    match event {
        // Without the focus Esc no longer reaches this window.
        Event::Window(window::Event::Unfocused) => Some(Message::StopRecording),
        Event::Keyboard(keyboard::Event::KeyPressed { key, modifiers, .. }) => match key.as_ref() {
            Key::Named(Named::Tab) if modifiers.shift() => Some(Message::FocusPrevious),
            Key::Named(Named::Tab) => Some(Message::FocusNext),
            Key::Named(Named::Escape) => Some(Message::Escape),
            Key::Character("s") if modifiers.command() => Some(Message::Save),
            _ => None,
        },
        _ => None,
    }
}

fn seconds() -> impl Stream<Item = Message> {
    let (tx, rx) = mpsc::unbounded();
    thread::spawn(move || {
        while tx.unbounded_send(()).is_ok() {
            thread::sleep(Duration::from_secs(1));
        }
    });
    // The first one comes at once, before any second has passed.
    rx.skip(1).map(|()| Message::Second)
}
