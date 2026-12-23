mod focus;
mod state;
mod view;
#[cfg(windows)]
mod windows;

use std::thread;
use std::time::Duration;

use iced::futures::channel::mpsc;
use iced::futures::{Stream, StreamExt};
use iced::keyboard::{self, Key, key::Named};
use iced::widget::operation;
use iced::{Element, Event, Size, Subscription, Task, clipboard, event, task, window};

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
    let boot = move || {
        let mut settings = Settings::new(path.clone(), platform::pad());
        settings.running = platform::daemon_running();
        let app = App {
            settings,
            recorder: None,
        };
        #[cfg(windows)]
        return (app, windows::dress());
        #[cfg(not(windows))]
        app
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
            Message::CopyCommand => {
                let copy = self.settings.commands().map(clipboard::write);
                self.settings.update(Message::CopyCommand);
                return copy.unwrap_or_else(Task::none);
            }
            Message::CheckTouchpad => self.settings.update(Message::Pad(platform::pad())),
            Message::Focused => {
                let running = platform::daemon_running();
                self.settings.update(Message::Running(running));
            }
            message => self.settings.update(message),
        }
        if self.settings.closing {
            self.recorder = None;
            return iced::exit();
        }
        if !self.settings.is_capturing() {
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
            event::listen_with(|event, status, _| shortcut(&event, status)),
            window::close_requests().map(|_| Message::CloseRequested),
            if self.settings.is_capturing() {
                Subscription::run(seconds)
            } else {
                Subscription::none()
            },
        ])
    }
}

fn shortcut(event: &Event, status: event::Status) -> Option<Message> {
    match event {
        Event::Window(window::Event::Unfocused) => Some(Message::Unfocused),
        Event::Window(window::Event::Focused) => Some(Message::Focused),
        Event::Keyboard(keyboard::Event::KeyPressed { key, modifiers, .. }) => match key.as_ref() {
            Key::Named(Named::Tab) if modifiers.shift() => Some(Message::FocusPrevious),
            Key::Named(Named::Tab) => Some(Message::FocusNext),
            Key::Named(Named::Escape) => Some(Message::Escape),
            // A captured key went to a text field or to the button with the focus.
            _ if status == event::Status::Captured && !modifiers.command() => None,
            Key::Named(Named::Backspace) => Some(Message::Undo),
            Key::Named(Named::Enter) => Some(Message::Accept),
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
