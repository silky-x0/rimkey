mod focus;
mod state;
mod touchpad;
mod view;
#[cfg(windows)]
mod windows;

use std::any::Any;
use std::path::PathBuf;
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
use state::{DiskFile, Message, Selection, Settings};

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
    #[cfg(target_os = "linux")]
    platform::check_wayland()?;
    platform::exit_on_signals();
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
            // These can take away the control with the focus, so it has to be known before.
            Message::Ask(_) | Message::Save | Message::CloseRequested if question.is_none() => {
                return ask_focus(message);
            }
            Message::SwapButton(_) | Message::RemoveButton(_) | Message::Revert => {
                return ask_focus(message);
            }
            Message::From(id, message) => {
                let is_button_edit =
                    matches!(*message, Message::SwapButton(_) | Message::RemoveButton(_));
                self.settings.update(*message);
                if id.is_some() {
                    let others = if is_button_edit {
                        view::first_controls(&self.settings)
                    } else {
                        vec![Id::new("Reset to defaults")]
                    };
                    next = focus::focus_if_lost(others);
                }
                self.asked_from = id;
            }
            Message::CheckTouchpad => self.settings.update(Message::Pad(platform::pad())),
            Message::Signal => {
                self.recorder = None;
                return iced::exit();
            }
            message => {
                let is_answer = matches!(
                    message,
                    Message::Yes | Message::No | Message::Escape | Message::Reload
                );
                let was_recording = self.settings.recording.is_some();
                let shapes = self.settings.draft.shapes.len();
                self.settings.update(message.clone());
                if self.settings.selection != selection {
                    let top = operation::AbsoluteOffset {
                        x: None,
                        y: Some(0.0),
                    };
                    next = operation::scroll_to(view::SCROLL, top);
                }
                if is_answer && question.is_some() && self.settings.question.is_none() {
                    next = match self.asked_from.take() {
                        Some(id) => focus(Some(id))
                            .chain(focus::focus_if_lost(vec![Id::new("Reset to defaults")])),
                        None => focus(None),
                    };
                } else {
                    let ids = self.focus_after(&message, selection, was_recording);
                    if let Some(first) = ids.first().cloned() {
                        next = next.chain(focus::focus_first(ids));
                        // The name of a new Button or Shape is made up, so typing replaces it.
                        if matches!(message, Message::AddButton)
                            || self.settings.draft.shapes.len() > shapes
                        {
                            next = next.chain(operation::select_all(first));
                        }
                        next = next.chain(find());
                    }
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

    /// The controls to focus after `message`, the best one first.
    fn focus_after(&self, message: &Message, before: Selection, was_recording: bool) -> Vec<Id> {
        let settings = &self.settings;
        match message {
            Message::Select(Selection::Edge(_)) => vec![touchpad::place_id(settings.selection)],
            Message::Select(Selection::Button(..) | Selection::Shape(_) | Selection::Touchpad)
            | Message::Open(_)
            | Message::AddButton => view::first_controls(settings),
            Message::Accept if was_recording => view::first_controls(settings),
            Message::DeleteShape => {
                let mut ids = view::first_controls(settings);
                if let Selection::Shape(i) = before {
                    ids.insert(
                        0,
                        view::tile_id(i.min(settings.draft.shapes.len().max(1) - 1)),
                    );
                }
                ids
            }
            Message::ShowProblem => {
                let problem = settings.problems().into_iter().next();
                let field = problem.and_then(|problem| view::field_id(problem.field));
                field.into_iter().collect()
            }
            _ => Vec::new(),
        }
    }

    fn view(&self) -> Element<'_, Message> {
        view::view(&self.settings)
    }

    fn subscription(&self) -> Subscription<Message> {
        let running: fn() -> bool = platform::daemon_running;
        Subscription::batch([
            event::listen_with(|event, status, _| shortcut(&event, status)),
            window::close_requests().map(|_| Message::CloseRequested),
            Subscription::run(platform::stopped).map(|()| Message::Signal),
            Subscription::run_with((self.settings.path.clone(), running), watch),
            if self.settings.is_capturing() {
                Subscription::run(seconds)
            } else {
                Subscription::none()
            },
        ])
    }
}

/// Reads what has the focus, and then does what `message` says.
fn ask_focus(message: Message) -> Task<Message> {
    focus::focused().map(move |id| Message::From(id, Box::new(message.clone())))
}

fn shortcut(event: &Event, status: event::Status) -> Option<Message> {
    match event {
        Event::Window(window::Event::Unfocused) => Some(Message::Unfocused),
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

/// Says when the daemon starts or stops and when the config file changes, and nothing else.
fn watch((path, running): &(PathBuf, fn() -> bool)) -> UnboundedReceiver<Message> {
    let (path, running) = (path.clone(), *running);
    let (tx, rx) = mpsc::unbounded();
    thread::spawn(move || {
        let (mut was_running, mut text) = (None, None);
        while !tx.is_closed() {
            let is_running = running();
            if was_running.replace(is_running) != Some(is_running) {
                let _ = tx.unbounded_send(Message::Running(is_running));
            }
            let read = DiskFile::read(&path);
            if text.as_ref() != Some(&read) {
                text = Some(read);
                let _ = tx.unbounded_send(Message::FileChanged);
            }
            thread::sleep(Duration::from_secs(1));
        }
    });
    rx
}

#[cfg(test)]
mod tests;
