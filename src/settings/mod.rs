mod focus;
mod state;
mod view;
#[cfg(windows)]
mod windows;

use std::any::Any;
use std::thread;
use std::time::Duration;

use iced::futures::channel::mpsc::{self, UnboundedReceiver};
use iced::futures::{Stream, StreamExt};
use iced::keyboard::{self, Key, key::Named};
use iced::widget::operation;
use iced::{Element, Event, Size, Subscription, Task, clipboard, event, task, window};

use crate::config::Config;
use crate::pad_view;
use crate::platform::{self, RecordEvent, Recorder};
use state::{Message, Settings};

/// Holds the touchpad until dropped.
type Hold = Box<dyn Any>;
type Started = Result<(Hold, UnboundedReceiver<RecordEvent>), String>;

struct App {
    settings: Settings,
    record: fn() -> Started,
    /// The handle ends the stream of events.
    recorder: Option<(Hold, task::Handle)>,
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
        let asked = self.settings.question;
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
            return match self.settings.question {
                // Otherwise the focus could be on the button that says yes.
                question if question.is_some() && question != asked => {
                    operation::focus(view::CANCEL)
                }
                _ => Task::none(),
            };
        }
        if self.recorder.is_some() {
            return Task::none();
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

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::sync::Arc;

    use iced::Rectangle;
    use iced::keyboard::{Location, Modifiers, key};

    use super::*;
    use crate::config::{Action, Behavior};
    use crate::geometry::{Pad, Side, Zone};
    use crate::headless::{Picture, Screen, is_ink};
    use state::{Page, Question, Take};

    const PAD: Pad = Pad {
        width_mm: 101.0,
        height_mm: 52.0,
    };
    const WINDOW: Size = Size::new(900.0, 640.0);

    /// The window over a config file of its own, removed afterwards.
    type End = fn(&mut Rig);
    type ActionOf = fn(&Rig) -> Action;

    struct Rig {
        app: App,
        screen: Screen,
        folder: PathBuf,
    }

    impl Rig {
        fn new(name: &str) -> Self {
            Self::with_file(name, None, Ok(PAD))
        }

        fn with_file(name: &str, text: Option<&str>, pad: Result<Pad, String>) -> Self {
            let id = std::process::id();
            let folder = std::env::temp_dir().join(format!("rimkey-window-{id}-{name}"));
            fs::create_dir_all(&folder).unwrap();
            let path = folder.join("config.toml");
            if let Some(text) = text {
                fs::write(&path, text).unwrap();
            }
            let app = App {
                settings: Settings::new(path, pad),
                record: || Err("no touchpad in tests".into()),
                recorder: None,
            };
            Self {
                app,
                screen: Screen::new(WINDOW),
                folder,
            }
        }

        fn send(&mut self, message: Message) -> &mut Settings {
            let task = self.app.update(message);
            let app = &self.app;
            for message in self.screen.run(|| app.view(), task) {
                self.send(message);
            }
            &mut self.app.settings
        }

        fn event(&mut self, event: &Event) {
            let (messages, status) = self.screen.event(self.app.view(), event);
            for message in messages.into_iter().chain(shortcut(event, status)) {
                self.send(message);
            }
        }

        fn key(&mut self, named: Named) {
            self.event(&pressed(Key::Named(named)));
        }

        fn draw(&mut self) -> Picture {
            self.screen.draw(self.app.view())
        }
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.folder);
        }
    }

    fn pressed(key: Key) -> Event {
        Event::Keyboard(keyboard::Event::KeyPressed {
            key: key.clone(),
            modified_key: key,
            physical_key: key::Physical::Unidentified(key::NativeCode::Unidentified),
            location: Location::Standard,
            modifiers: Modifiers::empty(),
            text: None,
            repeat: false,
        })
    }

    fn command(text: &str) -> Action {
        Action::Command {
            command: text.into(),
        }
    }

    #[test]
    fn losing_the_focus_ends_a_recording_and_frees_the_touchpad() {
        // Its only other owner is the recorder that the window holds.
        thread_local! {
            static TOUCHPAD: Arc<()> = Arc::new(());
        }
        let is_held = || TOUCHPAD.with(|touchpad| Arc::strong_count(touchpad) > 1);
        let mut rig = Rig::new("focus-loss");
        rig.app.record = || {
            let (events, receiver) = mpsc::unbounded();
            let hold = (TOUCHPAD.with(Arc::clone), events);
            Ok((Box::new(hold), receiver))
        };
        let ends: [(&str, End); 4] = [
            ("focus", |rig| {
                rig.event(&Event::Window(window::Event::Unfocused))
            }),
            ("Esc", |rig| rig.key(Named::Escape)),
            ("third stroke", |rig| {
                for x in [0.0, 20.0, 0.0, 20.0, 0.0, 20.0] {
                    rig.send(Message::Recorder(RecordEvent::Point([x, 0.0])));
                    if x > 0.0 {
                        rig.send(Message::Recorder(RecordEvent::Lift));
                    }
                }
            }),
            ("closing", |rig| {
                rig.send(Message::CloseRequested);
            }),
        ];
        for (name, end) in ends {
            rig.send(Message::StopRecording);
            rig.send(Message::Record(Take::NewShape));
            assert!(is_held() && rig.app.settings.is_capturing(), "{name}");
            end(&mut rig);
            assert!(!is_held() && !rig.app.settings.is_capturing(), "{name}");
        }
    }

    #[test]
    fn esc_works_wherever_the_focus_is() {
        for status in [event::Status::Captured, event::Status::Ignored] {
            let message = shortcut(&pressed(Key::Named(Named::Escape)), status);
            assert!(matches!(message, Some(Message::Escape)), "{status:?}");
        }
        // Keys that a text field or a button took do nothing else.
        for named in [Named::Backspace, Named::Enter] {
            let message = shortcut(&pressed(Key::Named(named)), event::Status::Captured);
            assert!(message.is_none(), "{named:?}");
        }
        let message = shortcut(&pressed(Key::Named(Named::Enter)), event::Status::Ignored);
        assert!(matches!(message, Some(Message::Accept)));
        let message = shortcut(
            &pressed(Key::Named(Named::Backspace)),
            event::Status::Ignored,
        );
        assert!(matches!(message, Some(Message::Undo)));
    }

    #[test]
    fn enter_on_a_new_question_changes_nothing() {
        for question in [Question::Close, Question::Reset, Question::Overwrite] {
            for tabs in 0..32 {
                let mut rig = Rig::new("question");
                rig.send(Message::Delay("300".into()));
                for _ in 0..tabs {
                    rig.key(Named::Tab);
                }
                rig.send(match question {
                    Question::Close => Message::CloseRequested,
                    question => Message::Ask(question),
                });
                assert_eq!(rig.app.settings.question, Some(question));
                rig.key(Named::Enter);
                let settings = &rig.app.settings;
                assert_eq!(settings.question, None, "{question:?} after {tabs} tabs");
                assert!(!settings.closing, "{question:?} after {tabs} tabs");
                assert_eq!(settings.draft.overlay_delay_ms, 300);
                assert!(!settings.path.exists());
            }
        }
        for tabs in 0..4 {
            let mut rig = Rig::with_file("question-broken", Some("trigger_key = 7"), Ok(PAD));
            for _ in 0..tabs {
                rig.key(Named::Tab);
            }
            rig.send(Message::Ask(Question::ReplaceBroken));
            rig.key(Named::Enter);
            assert!(rig.app.settings.broken.is_some(), "{tabs} tabs");
            assert_eq!(rig.app.settings.question, None);
        }
    }

    #[test]
    fn a_failed_replacement_of_the_file_says_so() {
        let mut rig = Rig::with_file("replace-fails", Some("trigger_key = 7"), Ok(PAD));
        rig.send(Message::Ask(Question::ReplaceBroken));
        let before = {
            rig.send(Message::No);
            rig.draw()
        };
        // Nothing can be written below a path that is a file.
        fs::remove_dir_all(&rig.folder).unwrap();
        fs::write(&rig.folder, "").unwrap();
        rig.send(Message::Ask(Question::ReplaceBroken));
        rig.send(Message::Yes);
        assert!(rig.app.settings.broken.is_some());
        let after = rig.draw();
        after.save("replace-fails");
        fs::remove_file(&rig.folder).unwrap();
        assert!(before != after, "the window looks as if nothing happened");
    }

    #[test]
    fn a_look_at_the_other_actions_keeps_the_command() {
        let text = "notify-send one | tee two";
        let shape = |rig: &Rig| rig.app.settings.draft.shapes[0].action.clone();
        let button = |rig: &Rig| match &rig.app.settings.draft.edges.top.behavior {
            Behavior::Buttons(buttons) => buttons[1].action.clone(),
            _ => panic!("no buttons"),
        };
        let mut shapes = Rig::new("command-shape");
        shapes.send(Message::Page(Page::Shapes));
        shapes.send(Message::ShapeAction(command(text)));
        let mut buttons = Rig::new("command-button");
        buttons.send(Message::Zone(Zone::Edge(Side::Top)));
        buttons.send(Message::ButtonAction(2, command(text)));
        buttons.send(Message::SwapButton(1));
        let cases: [(&mut Rig, ActionOf); 2] = [(&mut shapes, shape), (&mut buttons, button)];
        for (rig, action) in cases {
            assert_eq!(action(rig), command(text));
            // The arrow keys step through the list that has the focus.
            for _ in 0..40 {
                rig.key(Named::Tab);
                rig.key(Named::ArrowUp);
                if action(rig) != command(text) {
                    break;
                }
            }
            assert_eq!(action(rig), Action::LockScreen);
            rig.key(Named::ArrowUp);
            rig.key(Named::ArrowDown);
            rig.key(Named::ArrowDown);
            assert_eq!(action(rig), command(text));
        }
    }

    #[test]
    fn a_long_shape_name_stays_off_the_other_texts() {
        let buttons = Rectangle::new(iced::Point::new(500.0, 585.0), Size::new(400.0, 55.0));
        let picture = |name: &str| {
            let mut rig = Rig::new("long-name");
            rig.send(Message::Page(Page::Shapes));
            rig.send(Message::ShapeName(name.into()));
            rig.send(Message::ShapeAction(command("")));
            assert!(!rig.app.settings.problems().is_empty());
            let picture = rig.draw();
            picture.save(&format!("name-{}", name.len()));
            picture
        };
        let long = "W".repeat(200);
        let (short, long) = (picture("Wave"), picture(&long));
        assert!(short.find(buttons, is_ink).is_some());
        assert!(short.cut(buttons) == long.cut(buttons));

        // The list of the Canvas has a margin on its right.
        let mut rig = Rig::new("long-name-canvas");
        rig.send(Message::Page(Page::Shapes));
        rig.send(Message::ShapeName("W".repeat(60)));
        rig.send(Message::Page(Page::Zones));
        rig.send(Message::Zone(Zone::Canvas));
        let picture = rig.draw();
        picture.save("name-canvas");
        let margin = Rectangle::new(iced::Point::new(880.0, 60.0), Size::new(20.0, 520.0));
        assert_eq!(picture.find(margin, is_ink), None);
    }

    #[test]
    fn a_size_problem_without_a_touchpad_never_offers_to_replace_the_file() {
        let text = "[edges.top]\nsize_mm = 30\n[edges.bottom]\nsize_mm = 24\n";
        let missing = || Err("Not allowed. Run\n  sudo one\nthen log in again.".into());
        let mut rig = Rig::with_file("no-pad", Some(text), missing());
        rig.draw().save("no-pad-large-edges");
        let settings = &mut rig.app.settings;
        assert_eq!(settings.broken, None);
        assert_eq!(settings.problems(), []);
        assert_eq!(settings.draft.edges.top.size_mm, 30.0);
        assert!(!settings.changed() && settings.pad_problem.is_some());

        // A file that no touchpad could use is still broken, and the touchpad can be checked.
        let rig = Rig::with_file(
            "no-pad-broken",
            Some("[edges.top]\nsize_mm = 3000"),
            missing(),
        );
        assert!(rig.app.settings.broken.is_some());
    }
}
