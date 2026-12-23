mod focus;
mod state;
mod touchpad;
mod view;
#[cfg(windows)]
mod windows;

use std::any::Any;
use std::thread;
use std::time::Duration;

use iced::futures::channel::mpsc::{self, UnboundedReceiver};
use iced::futures::{Stream, StreamExt};
use iced::keyboard::{self, Key, key::Named};
use iced::widget::{Id, operation};
use iced::{Element, Event, Size, Subscription, Task, clipboard, event, task, window};

use crate::config::Config;
use crate::pad_view;
use crate::platform::{self, RecordEvent, Recorder};
use state::{Message, Selection, Settings};

/// Holds the touchpad until dropped.
type Hold = Box<dyn Any>;
type Started = Result<(Hold, UnboundedReceiver<RecordEvent>), String>;

struct App {
    settings: Settings,
    record: fn() -> Started,
    /// The handle ends the stream of events.
    recorder: Option<(Hold, task::Handle)>,
    /// The control that had the focus before the question.
    asked_from: Option<Id>,
}

/// Blocks until the window closes.
pub fn run() -> Result<(), String> {
    let path = Config::default_path().ok_or("there is no config folder")?;
    let boot = move || {
        let mut settings = Settings::new(path.clone(), platform::pad());
        settings.running = platform::daemon_running();
        let app = App {
            settings,
            record: || {
                Recorder::start().map(|(recorder, events)| (Box::new(recorder) as _, events))
            },
            recorder: None,
            asked_from: None,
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
            size: Size::new(960.0, 720.0),
            min_size: Some(Size::new(800.0, 600.0)),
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
        let (question, selection) = (self.settings.question, self.settings.selection);
        let find = || focus::hidden_focus().map(Message::ScrollToFocus);
        let focus = |id: Option<Id>| operation::focus(id.unwrap_or_else(Id::unique));
        let mut next = Task::none();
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
            Message::Ask(_) | Message::Save | Message::CloseRequested if question.is_none() => {
                // The question takes the place of controls, so this has to be known before it.
                let then = move |id| Message::From(id, Box::new(message.clone()));
                return focus::focused().map(then);
            }
            Message::From(id, message) => {
                self.settings.update(*message);
                self.asked_from = id;
            }
            Message::CheckTouchpad => self.settings.update(Message::Pad(platform::pad())),
            Message::Focused => {
                let running = platform::daemon_running();
                self.settings.update(Message::Running(running));
            }
            message => {
                let is_answer = matches!(
                    message,
                    Message::Yes | Message::No | Message::Escape | Message::Reload
                );
                let (is_open, is_show) = (
                    matches!(message, Message::Open(_)),
                    matches!(message, Message::ShowProblem),
                );
                self.settings.update(message);
                if self.settings.selection != selection {
                    let top = operation::AbsoluteOffset {
                        x: None,
                        y: Some(0.0),
                    };
                    next = operation::scroll_to(view::SCROLL, top);
                }
                if is_answer && question.is_some() && self.settings.question.is_none() {
                    next = focus(self.asked_from.take());
                } else if is_open || self.is_named_anew(selection) {
                    let first = view::first_control(&self.settings);
                    next = next
                        .chain(operation::focus(first.clone()))
                        .chain(operation::move_cursor_to_end(first))
                        .chain(find());
                } else if is_show && self.settings.selection == selection {
                    next = operation::focus(view::DELAY);
                }
            }
        }
        if self.settings.closing {
            self.recorder = None;
            return iced::exit();
        }
        if self.settings.question.is_some() && self.settings.question != question {
            // Otherwise the focus could be on the button that says yes.
            next = operation::focus(view::CANCEL);
        }
        if !self.settings.is_capturing() {
            self.recorder = None;
            return next;
        }
        if self.recorder.is_some() {
            return next;
        }
        match (self.record)() {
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

    /// Whether something else with a name to type is selected.
    fn is_named_anew(&self, before: Selection) -> bool {
        let selection = self.settings.selection;
        selection != before && matches!(selection, Selection::Button(..) | Selection::Shape(_))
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
            Key::Named(
                arrow @ (Named::ArrowLeft | Named::ArrowRight | Named::ArrowUp | Named::ArrowDown),
            ) => Some(Message::Arrow(arrow)),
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

#[cfg(test)]
mod tests;
