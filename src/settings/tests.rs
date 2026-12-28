use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use iced::advanced::widget::Operation;
use iced::advanced::widget::operation::{Focusable, Scrollable, TextInput};
use iced::keyboard::{Location, Modifiers, key};
use iced::{Point, Rectangle, Vector, mouse, touch};

use super::*;
use crate::config::{Action, Behavior, Button, TriggerKey};
use crate::geometry::{Pad, Side};
use crate::headless::{Picture, RIGHT_TO_LEFT, Screen, is_ink};
use crate::pad_view::{
    ERROR, FLAT, INK, KEY, MONO, RAISED, REST, SANS, SECONDARY, TRACK, WHITE, shorten, text_width,
};
use crate::platform::{NO_INPUT_PERMISSION, NO_UINPUT_PERMISSION};
use crate::words;
use state::{BehaviorKind, Notice, Question, SAMPLES, Take};

const PAD: Pad = Pad {
    width_mm: 101.0,
    height_mm: 52.0,
};
const SMALLEST: Size = Size::new(800.0, 600.0);
const USUAL: Size = Size::new(960.0, 720.0);
const LARGE: Size = Size::new(1600.0, 1000.0);

type End = fn(&mut Rig);
type ActionOf = fn(&Rig) -> Action;

/// The window over a config file of its own, removed afterwards.
struct Rig {
    app: App,
    screen: Screen,
    folder: PathBuf,
}

fn screen(size: Size) -> Screen {
    let mut screen = Screen::new(size);
    screen.background = view::DECK;
    screen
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
            asked_from: None,
        };
        Self {
            app,
            screen: screen(USUAL),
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
        self.event_at(event, None);
    }

    fn event_at(&mut self, event: &Event, pointer: Option<Point>) {
        let (messages, status) = self.screen.event(self.app.view(), event, pointer);
        for message in messages.into_iter().chain(shortcut(event, status)) {
            self.send(message);
        }
    }

    fn key(&mut self, named: Named) {
        self.event(&pressed(Key::Named(named)));
    }

    fn mouse(&mut self, event: mouse::Event, at: Point) {
        self.event_at(&Event::Mouse(event), Some(at));
    }

    fn click(&mut self, at: Point) {
        self.mouse(mouse::Event::ButtonPressed(mouse::Button::Left), at);
        self.mouse(mouse::Event::ButtonReleased(mouse::Button::Left), at);
    }

    fn draw(&mut self) -> Picture {
        self.screen.draw(self.app.view())
    }

    fn save(&mut self, name: &str) {
        if std::env::var_os("RIMKEY_PICTURES").is_some() {
            self.draw().save(name);
        }
    }

    fn resize(&mut self, size: Size) {
        self.screen = screen(size);
    }

    /// Everything the window shows, as it is laid out.
    fn look(&mut self) -> Contents {
        let found = Arc::new(Mutex::new(Contents::default()));
        let look = Look {
            contents: found.clone(),
            next: None,
            visible: Rectangle::INFINITE,
            moved: Vector::ZERO,
        };
        let app = &self.app;
        self.screen.operate(|| app.view(), Box::new(look));
        let mut contents = found.lock().unwrap();
        std::mem::take(&mut *contents)
    }

    /// Clicks the control with this id.
    fn press(&mut self, id: &str) {
        let look = self.look();
        let controls = look.controls.iter();
        let found = controls.filter(|control| control.id == Id::from(id.to_owned()));
        let found: Vec<_> = found.map(|control| control.bounds.center()).collect();
        assert_eq!(found.len(), 1, "{id}: {:?}", look.controls);
        self.click(found[0]);
    }

    fn focused(&mut self) -> Option<Id> {
        let controls = self.look().controls;
        let mut focused = controls.into_iter().filter(|c| c.is_focused);
        let first = focused.next().map(|control| control.id);
        assert!(focused.next().is_none(), "two controls have the focus");
        first
    }

    fn focus(&mut self, id: Id) {
        let app = &self.app;
        let task = operation::focus::<Message>(id);
        self.screen.run(|| app.view(), task);
    }

    fn select(&mut self, selection: Selection) -> &mut Settings {
        self.send(Message::Select(selection))
    }
}

#[derive(Debug)]
struct Control {
    id: Id,
    bounds: Rectangle,
    is_focused: bool,
}

#[derive(Default)]
struct Contents {
    /// With what is visible of each.
    texts: Vec<(String, Rectangle, Rectangle)>,
    controls: Vec<Control>,
}

impl Contents {
    fn has(&self, text: &str) -> bool {
        self.texts.iter().any(|(found, ..)| found.contains(text))
    }

    fn has_control(&self, id: &str) -> bool {
        let id = Id::from(id.to_owned());
        self.controls.iter().any(|control| control.id == id)
    }
}

struct Look {
    contents: Arc<Mutex<Contents>>,
    /// The scrolled area that the next `traverse` goes into.
    next: Option<(Rectangle, Vector)>,
    visible: Rectangle,
    moved: Vector,
}

impl Operation for Look {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
        let before = (self.visible, self.moved);
        if let Some((window, moved)) = self.next.take() {
            (self.visible, self.moved) = (window, moved);
        }
        operate(self);
        (self.visible, self.moved) = before;
    }

    fn scrollable(
        &mut self,
        _: Option<&Id>,
        bounds: Rectangle,
        _: Rectangle,
        translation: Vector,
        _: &mut dyn Scrollable,
    ) {
        self.next = Some((bounds, translation));
    }

    fn focusable(&mut self, id: Option<&Id>, bounds: Rectangle, state: &mut dyn Focusable) {
        let control = Control {
            id: id.expect("every control has an id").clone(),
            bounds: bounds - self.moved,
            is_focused: state.is_focused(),
        };
        self.contents.lock().unwrap().controls.push(control);
    }

    fn text_input(&mut self, _: Option<&Id>, _: Rectangle, _: &mut dyn TextInput) {}

    fn text(&mut self, _: Option<&Id>, bounds: Rectangle, text: &str) {
        let bounds = bounds - self.moved;
        let visible = bounds.intersection(&self.visible).unwrap_or_default();
        let text = (text.to_owned(), bounds, visible);
        self.contents.lock().unwrap().texts.push(text);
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
fn the_window_follows_the_daemon_and_the_file_while_it_keeps_the_focus() {
    use iced::futures::FutureExt;
    use std::sync::atomic::{AtomicBool, Ordering};
    static RUNNING: AtomicBool = AtomicBool::new(true);
    let mut rig = Rig::new("watch");
    let path = rig.app.settings.path.clone();
    let mut watch = watch(&(path.clone(), || RUNNING.load(Ordering::Relaxed)));
    let mut next = |rig: &mut Rig| {
        let message = iced::futures::executor::block_on(watch.next()).unwrap();
        let name = format!("{message:?}");
        rig.send(message);
        name
    };
    let write = |text: &str| {
        let whole = path.with_extension("new");
        fs::write(&whole, text).unwrap();
        fs::rename(whole, &path).unwrap();
    };
    assert_eq!(next(&mut rig), "Running(true)");
    assert_eq!(next(&mut rig), "FileChanged");
    assert!(rig.look().has("Running"));

    RUNNING.store(false, Ordering::Relaxed);
    assert_eq!(next(&mut rig), "Running(false)");
    assert!(rig.look().has("Not running"));

    write("trigger_key = 7");
    assert_eq!(next(&mut rig), "FileChanged");
    let look = rig.look();
    assert!(rig.app.settings.broken.is_some());
    assert!(look.has("cannot read its config file") && !look.has("To start it"));

    write("overlay_delay_ms = 300");
    assert_eq!(next(&mut rig), "FileChanged");
    assert!(rig.app.settings.broken.is_none());
    assert_eq!(rig.app.settings.draft.overlay_delay_ms, 300);

    // What was typed here stays, and Save asks before it replaces the file.
    rig.send(Message::Delay("400".into()));
    write("overlay_delay_ms = 500");
    assert_eq!(next(&mut rig), "FileChanged");
    assert_eq!(rig.app.settings.draft.overlay_delay_ms, 400);

    // Nothing to say, so nothing to draw.
    thread::sleep(Duration::from_millis(2500));
    let mut watch = watch;
    assert!(watch.next().now_or_never().is_none());
}

#[test]
fn not_running_says_how_to_start_rimkey_however_it_is_started() {
    let mut rig = Rig::new("how-to-start");
    rig.app.settings.running = false;
    let how = if cfg!(windows) {
        "open Rimkey from the Start menu"
    } else {
        "run rimkey daemon, or see Start at login in the README"
    };
    assert!(rig.look().has(&format!("Not running. To start it, {how}")));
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
        for tabs in 0..40 {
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
    shapes.select(Selection::Shape(0));
    shapes.send(Message::ShapeAction(command(text)));
    let mut buttons = Rig::new("command-button");
    buttons.select(Selection::Button(Side::Top, 2));
    buttons.send(Message::ButtonAction(2, command(text)));
    buttons.send(Message::SwapButton(1));
    let cases: [(&mut Rig, ActionOf); 2] = [(&mut shapes, shape), (&mut buttons, button)];
    for (rig, action) in cases {
        assert_eq!(action(rig), command(text));
        rig.press("word Lock screen");
        assert_eq!(action(rig), Action::LockScreen);
        assert!(!rig.look().has_control("Command text"));
        rig.press("word Command");
        assert_eq!(action(rig), command(text));
    }
}

#[test]
fn a_size_problem_without_a_touchpad_never_offers_to_replace_the_file() {
    let text = "[edges.top]\nsize_mm = 30\n[edges.bottom]\nsize_mm = 24\n";
    let missing = || Err("Not allowed. Run\n  sudo one\nthen log in again.".into());
    let mut rig = Rig::with_file("no-pad", Some(text), missing());
    rig.save("no-pad-large-edges");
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

const EDGES: [Selection; 4] = [
    Selection::Edge(Side::Top),
    Selection::Edge(Side::Left),
    Selection::Edge(Side::Right),
    Selection::Edge(Side::Bottom),
];

/// The cell of `selection` on the touchpad.
fn cell(rig: &mut Rig, selection: Selection) -> Rectangle {
    let id = Id::from(format!("{selection:?}"));
    let controls = rig.look().controls;
    let found = controls.iter().find(|control| control.id == id);
    found.unwrap_or_else(|| panic!("{selection:?}")).bounds
}

#[test]
fn a_click_on_a_key_makes_it_the_trigger_key() {
    let mut rig = Rig::new("keys");
    for key in [
        TriggerKey::RightAlt,
        TriggerKey::LeftAlt,
        TriggerKey::LeftCtrl,
        TriggerKey::RightCtrl,
        TriggerKey::LeftSuper,
        TriggerKey::RightSuper,
        TriggerKey::Menu,
    ] {
        rig.press(&format!("{key:?}"));
        assert_eq!(rig.app.settings.draft.trigger_key, key);
        // The chosen key is white.
        let id = Id::from(format!("{key:?}"));
        let controls = rig.look().controls;
        let bounds = controls.iter().find(|c| c.id == id).unwrap().bounds;
        let corner = Rectangle::new(bounds.position(), Size::new(12.0, 12.0));
        let corner = corner.shrink(4.0);
        assert_eq!(rig.draw().find(corner, is_ink), Some(corner), "{key:?}");
    }
}

#[test]
fn a_click_on_the_pad_selects_and_a_drag_resizes() {
    let mut rig = Rig::new("pad");
    for i in 0..5 {
        let button = Selection::Button(Side::Top, i);
        let at = cell(&mut rig, button).center();
        rig.click(at);
        assert_eq!(rig.app.settings.selection, button);
    }
    let at = cell(&mut rig, Selection::Shapes).center();
    rig.click(at);
    assert_eq!(rig.app.settings.selection, Selection::Shapes);

    rig.app.settings.draft.edges.top.behavior = Behavior::Volume;
    for (selection, toward_canvas) in EDGES.into_iter().zip([
        Vector::new(0.0, 1.0),
        Vector::new(1.0, 0.0),
        Vector::new(-1.0, 0.0),
        Vector::new(0.0, -1.0),
    ]) {
        let side = selection.side().unwrap();
        let size = |rig: &Rig| rig.app.settings.draft.edges.get(side).size_mm;
        let before = size(&rig);
        let area = cell(&mut rig, selection);
        let half = Vector::new(area.width / 2.0, area.height / 2.0);
        let border =
            area.center() + Vector::new(toward_canvas.x * half.x, toward_canvas.y * half.y);
        // A grab beside the border must not make it jump.
        let grab = border - toward_canvas * 3.0;
        rig.mouse(mouse::Event::ButtonPressed(mouse::Button::Left), grab);
        assert_eq!(rig.app.settings.selection, selection);
        assert_eq!(size(&rig), before);
        let drag = |rig: &mut Rig, px: f32| {
            let position = grab + toward_canvas * px;
            rig.mouse(mouse::Event::CursorMoved { position }, position);
            size(rig)
        };
        let scale = 660.0 / PAD.width_mm;
        let larger = drag(&mut rig, 20.0) - before;
        assert!((larger - 20.0 / scale).abs() < 0.11, "{side:?} {larger}");
        assert_eq!(drag(&mut rig, -900.0), 1.0);
        drag(&mut rig, 900.0);
        assert_eq!(rig.app.settings.problems(), [], "{side:?}");
        let last = drag(&mut rig, 5.0);
        rig.mouse(mouse::Event::ButtonReleased(mouse::Button::Left), grab);
        let position = grab + toward_canvas * 40.0;
        rig.mouse(mouse::Event::CursorMoved { position }, position);
        assert_eq!(size(&rig), last, "it was let go");
        rig.send(Message::Revert);
        rig.app.settings.draft.edges.top.behavior = Behavior::Volume;
    }
}

#[test]
fn an_edge_that_is_off_can_be_clicked_and_turned_on() {
    let mut rig = Rig::new("rail");
    for selection in EDGES {
        rig.select(selection);
        rig.press("word Off");
    }
    rig.save("all-off");
    for selection in EDGES {
        let side = selection.side().unwrap();
        assert!(!rig.app.settings.draft.edges.get(side).enabled);
        let rail = cell(&mut rig, selection);
        assert!((rail.width.min(rail.height) - 16.0).abs() < 0.1, "{rail:?}");
        rig.select(Selection::Shapes);
        rig.click(rail.center());
        assert_eq!(rig.app.settings.selection, selection);
        assert!(!rig.look().has_control("Speed slider"));
        rig.press("word Brightness");
        assert!(rig.app.settings.draft.edges.get(side).enabled);
    }
}

#[test]
fn each_selection_shows_its_own_controls() {
    let mut rig = Rig::new("controls");
    let kinds = [
        "word Volume",
        "word Brightness",
        "word Seek",
        "word Buttons",
        "word Off",
        "Colour",
    ];
    let launcher = format!("word {}", words::LAUNCHER);
    let actions = ["word Play/Pause", &launcher, "word Command"];
    let of_buttons = ["Add", "Whole edge", "Left", "Right"];
    let of_shapes = ["Test shapes", "Record a new shape", "tile 0", "tile 2"];
    let of_shape = ["Record again", "All shapes", "Turn off", "name of Shape(1)"];
    let right = Selection::Edge(Side::Right);
    let button = Selection::Button(Side::Top, 1);
    for (selection, shown) in [
        (
            right,
            [&kinds[..], &["Width", "Width slider", "Speed"]].concat(),
        ),
        (
            Selection::Edge(Side::Bottom),
            [&kinds[..], &["Height", "Step"]].concat(),
        ),
        (
            Selection::Edge(Side::Top),
            [&kinds[..], &["Height"]].concat(),
        ),
        (
            button,
            [&actions[..], &of_buttons, &["name of Button(Top, 1)"]].concat(),
        ),
        (Selection::Shapes, of_shapes.to_vec()),
        (Selection::Shape(1), [&actions[..], &of_shape].concat()),
    ] {
        rig.select(selection);
        let look = rig.look();
        for all in [&kinds[..], &actions, &of_buttons, &of_shapes, &of_shape] {
            for id in all {
                let expected = shown.contains(id);
                assert_eq!(look.has_control(id), expected, "{selection:?} {id}");
            }
        }
        for id in shown {
            assert!(look.has_control(id), "{selection:?} {id}");
        }
        assert!(!look.has_control("Command text"));
        assert!(!look.has_control("Save") && !look.has_control("Revert"));
    }
    rig.select(button);
    rig.press("word Command");
    let look = rig.look();
    assert!(look.has_control("Command text") && look.has("Write a command to run"));
    assert!(look.has_control("Revert") && look.has("Cannot save: Top edge button 2"));
    rig.press("Whole edge");
    assert_eq!(rig.app.settings.selection, Selection::Edge(Side::Top));
    rig.press("Show");
    assert_eq!(rig.app.settings.selection, button);
}

#[test]
fn typing_renames_the_selected_button_or_shape() {
    let mut rig = Rig::new("rename");
    let at = cell(&mut rig, Selection::Button(Side::Top, 1)).center();
    rig.click(at);
    let write = |rig: &mut Rig, text: &str| {
        let mut event = pressed(Key::Character(text.into()));
        if let Event::Keyboard(keyboard::Event::KeyPressed { text: typed, .. }) = &mut event {
            *typed = Some(text.into());
        }
        rig.event(&event);
    };
    write(&mut rig, "!");
    let Behavior::Buttons(buttons) = &rig.app.settings.draft.edges.top.behavior else {
        panic!("no buttons");
    };
    assert_eq!(buttons[1].label, "Play/Pause!");
    rig.select(Selection::Shapes);
    rig.press("tile 1");
    write(&mut rig, "s");
    assert_eq!(rig.app.settings.draft.shapes[1].name, "Ticks");
}

/// Config with something of everything that can be too long or too many.
fn crowded() -> Settings {
    let mut settings = Settings::new("/nonexistent/rimkey.toml".into(), Ok(PAD));
    let shape = settings.draft.shapes[1].clone();
    while settings.draft.shapes.len() < 20 {
        settings.draft.shapes.push(shape.clone());
        settings.shape_commands.push(String::new());
    }
    settings.draft.edges.top.behavior = Behavior::Buttons(ten_buttons());
    settings.draft.edges.left.behavior = Behavior::Buttons(ten_buttons());
    settings
}

fn ten_buttons() -> Vec<Button> {
    let labels = [
        "Screenshot",
        "OK",
        RIGHT_TO_LEFT[2],
        RIGHT_TO_LEFT[0],
        "Donaudampfschifffahrtsgesellschaft",
        "Move this window to an empty workspace on the other monitor",
        "8",
        "",
        "Mute",
        "Next",
    ];
    let button = |label: &str| Button {
        label: label.into(),
        action: Action::Mute,
    };
    labels.map(button).into()
}

/// Every state that a user can bring about, with English texts.
fn states() -> Vec<(&'static str, Rig)> {
    let mut states = Vec::new();
    let mut add = |name: &'static str, change: &dyn Fn(&mut Rig)| {
        let mut rig = Rig::new(name);
        rig.app.settings.running = true;
        change(&mut rig);
        states.push((name, rig));
    };
    let top = Selection::Edge(Side::Top);
    let button = Selection::Button(Side::Top, 1);
    let stroke = |rig: &mut Rig, points: &[[f32; 2]]| {
        let settings = &mut rig.app.settings;
        for &point in points {
            settings.update(Message::Recorder(RecordEvent::Point(point)));
        }
    };
    let lift = |rig: &mut Rig| {
        let lift = Message::Recorder(RecordEvent::Lift);
        rig.app.settings.update(lift);
    };
    let shift = |stroke: &[[f32; 2]]| -> Vec<_> {
        stroke.iter().map(|p| [p[0] + 35.0, p[1] + 15.0]).collect()
    };
    let circle = shift(&crate::shapes::circle_samples()[0]);
    let tick = shift(&crate::shapes::tick_samples()[0]);
    let record = |rig: &mut Rig, take| rig.app.settings.update(Message::Record(take));

    add("shapes", &|rig| _ = rig.select(Selection::Shapes));
    add("shape", &|rig| _ = rig.select(Selection::Shape(0)));
    add("shape-off", &|rig| {
        rig.select(Selection::Shape(1));
        rig.send(Message::ShapeEnabled(false));
    });
    add("shape-command", &|rig| {
        rig.select(Selection::Shape(1));
        rig.send(Message::ShapeAction(command("")));
    });
    add("shape-no-name", &|rig| {
        rig.select(Selection::Shape(2));
        rig.send(Message::ShapeName(String::new()));
    });
    add("no-shapes", &|rig| {
        for _ in 0..3 {
            rig.select(Selection::Shape(0));
            rig.send(Message::DeleteShape);
        }
    });
    add("volume", &|_| {});
    add("seek", &|rig| _ = rig.select(Selection::Edge(Side::Bottom)));
    add("whole-edge", &|rig| _ = rig.select(top));
    add("off", &|rig| {
        rig.select(top);
        rig.send(Message::Enabled(false));
    });
    add("all-wrong", &|rig| {
        rig.select(Selection::Edge(Side::Bottom));
        for message in [
            Message::Seek("9999".into()),
            Message::Color("blue".into()),
            Message::SizeText("x".into()),
            Message::SensitivityText("".into()),
            Message::Delay("x".into()),
        ] {
            rig.send(message);
        }
    });
    add("button", &|rig| _ = rig.select(button));
    add("button-command", &|rig| {
        rig.select(button);
        rig.send(Message::ButtonAction(
            1,
            command("notify-send one | tee two"),
        ));
    });
    add("button-long", &|rig| {
        _ = rig.select(Selection::Button(Side::Top, 4))
    });
    add("button-side", &|rig| {
        rig.select(Selection::Edge(Side::Left));
        rig.send(Message::Behavior(BehaviorKind::Buttons));
        rig.send(Message::AddButton);
    });
    add("record", &|rig| record(rig, Take::NewShape));
    add("record-second", &|rig| {
        record(rig, Take::NewShape);
        stroke(rig, &circle);
        lift(rig);
        stroke(rig, &circle[..circle.len() / 2]);
    });
    add("record-too-short", &|rig| {
        record(rig, Take::Again(1));
        stroke(rig, &circle[..2]);
        lift(rig);
        rig.app.settings.update(Message::Second);
    });
    add("review", &|rig| {
        record(rig, Take::Again(0));
        for _ in 0..SAMPLES {
            stroke(rig, &circle);
            lift(rig);
        }
    });
    add("review-warnings", &|rig| {
        record(rig, Take::NewShape);
        for points in [&circle, &tick, &circle] {
            stroke(rig, points);
            lift(rig);
        }
    });
    add("review-close", &|rig| {
        record(rig, Take::Again(0));
        for _ in 0..SAMPLES {
            stroke(rig, &circle);
            lift(rig);
        }
        rig.send(Message::CloseRequested);
    });
    add("try", &|rig| record(rig, Take::Try));
    add("try-results", &|rig| {
        record(rig, Take::Try);
        for points in [
            &circle,
            &tick,
            &[[20.0, 20.0], [60.0, 20.0]].to_vec(),
            &tick,
        ] {
            stroke(rig, points);
            lift(rig);
        }
    });
    add("record-failed", &|rig| {
        rig.send(Message::Record(Take::NewShape));
    });
    add("record-needs-touchpad", &|rig| {
        record(rig, Take::NewShape);
        stroke(rig, &circle);
        lift(rig);
        rig.app
            .settings
            .update(Message::Recorder(RecordEvent::Failed(
                "The touchpad was disconnected".into(),
            )));
    });
    add("ask-reset", &|rig| {
        _ = rig.send(Message::Ask(Question::Reset))
    });
    add("ask-close", &|rig| {
        rig.send(Message::Delay("300".into()));
        rig.send(Message::CloseRequested);
    });
    add("ask-overwrite", &|rig| {
        fs::write(&rig.app.settings.path, "overlay_delay_ms = 7").unwrap();
        rig.send(Message::Delay("300".into()));
        rig.send(Message::Save);
    });
    add("saved", &|rig| {
        rig.send(Message::Delay("300".into()));
        rig.send(Message::Save);
    });
    add("not-running", &|rig| {
        rig.send(Message::Delay("300".into()));
        rig.app.settings.running = false;
    });
    add("not-running-wrong", &|rig| {
        rig.send(Message::SizeText("99".into()));
        rig.app.settings.running = false;
    });

    let missing = || Err(NO_INPUT_PERMISSION.into());
    states.push((
        "no-touchpad",
        Rig::with_file("no-touchpad", None, missing()),
    ));
    let mut rig = Rig::with_file("no-touchpad-shapes", None, missing());
    rig.select(Selection::Shapes);
    states.push(("no-touchpad-shapes", rig));
    let mut rig = Rig::with_file("no-touchpad-saved", None, missing());
    rig.select(Selection::Edge(Side::Left));
    rig.send(Message::Size(20.0));
    rig.send(Message::Save);
    states.push(("no-touchpad-saved", rig));
    let text = Some("trigger_key = 7");
    states.push(("broken", Rig::with_file("broken", text, Ok(PAD))));
    let mut rig = Rig::with_file("broken-ask", text, missing());
    rig.send(Message::Ask(Question::ReplaceBroken));
    states.push(("broken-ask", rig));
    states
}

/// `text` in the size that its height in the window tells.
fn is_cut(text: &str, bounds: Rectangle) -> bool {
    // The size and the height of its lines, as the window uses them.
    let size = match bounds.height {
        20.0 => 15.0,
        48.0 => {
            let sizes = [44.0, 36.0];
            let widths = sizes.map(|size| text_width(text, size, view::medium()));
            return widths.iter().all(|width| *width > bounds.width + 1.0);
        }
        _ => 13.0,
    };
    let line = if size == 13.0 { 16.0 } else { 20.0 };
    let lines = (bounds.height / line).round();
    // Lines that break between words leave some room.
    // Windows may take each weight of a name in another script from another font.
    let widths = [SANS, MONO, view::medium()].map(|font| text_width(text, size, font));
    let room = lines * bounds.width + 1.0;
    if cfg!(target_os = "linux") {
        // Medium is the widest but for Mono. A box may only be too small for it if it was made for
        // the text in another font.
        let is_own = |width: &f32| (width - bounds.width).abs() < 0.1;
        return widths[2] > room && !widths[..2].iter().any(is_own);
    }
    widths.iter().all(|width| *width > room)
}

#[test]
fn no_text_is_cut_or_drawn_over_another_at_any_size() {
    for (size, suffix) in [(SMALLEST, "small"), (USUAL, "usual"), (LARGE, "large")] {
        for (name, mut rig) in states() {
            rig.resize(size);
            let window = Rectangle::with_size(size);
            rig.save(&format!("{name}-{suffix}"));
            let texts = rig.look().texts;
            assert!(!texts.is_empty());
            for (i, (text, bounds, visible)) in texts.iter().enumerate() {
                let place = format!("{name} at {suffix}: {text:?} {bounds:?}");
                assert!(visible.is_within(&window), "outside, {place}");
                assert!(!is_cut(text, *bounds), "cut, {place}");
                let shortened = text.ends_with('…');
                assert!(!shortened, "shortened, {place}");
                for (other, _, there) in &texts[..i] {
                    let over = visible.intersection(there);
                    let over = over.filter(|over| over.width > 0.5 && over.height > 0.5);
                    assert_eq!(over, None, "over {other:?}, {place}");
                }
            }
            let controls = rig.look().controls;
            for (i, control) in controls.iter().enumerate() {
                let same = controls[..i].iter().any(|other| other.id == control.id);
                assert!(!same, "{name}: two controls {:?}", control.id);
            }
        }
    }
}

#[test]
fn text_is_readable_on_every_ground() {
    for ground in [view::DECK, REST, FLAT, KEY] {
        for ink in [INK, SECONDARY, WHITE] {
            assert!(ground.relative_contrast(ink) >= 4.5, "{ink:?} {ground:?}");
        }
    }
    for (ground, ink) in [
        (view::DECK, ERROR),
        (FLAT, ERROR),
        (KEY, ERROR),
        (RAISED, INK),
        (TRACK, INK),
        (WHITE, KEY),
    ] {
        assert!(ground.relative_contrast(ink) >= 4.5, "{ink:?} {ground:?}");
    }
}

#[test]
fn the_last_control_ends_where_the_keys_end() {
    for size in [SMALLEST, USUAL, LARGE] {
        let mut rig = Rig::new("margin");
        rig.resize(size);
        for (last, message) in [
            ("Reset to defaults", Message::Revert),
            ("Save", Message::Delay("300".into())),
        ] {
            rig.send(message);
            let look = rig.look();
            let end = |id: &str| {
                let id = Id::from(id.to_owned());
                let control = look.controls.iter().find(|control| control.id == id);
                let bounds = control.unwrap().bounds;
                bounds.x + bounds.width
            };
            assert!((end(last) - end("RightCtrl")).abs() < 0.5, "{last}");
        }
    }
}

#[test]
fn action_words_break_only_between_words() {
    for size in [SMALLEST, USUAL, LARGE] {
        for selection in [Selection::Button(Side::Top, 0), Selection::Shape(0)] {
            let mut rig = Rig::new("words");
            rig.resize(size);
            rig.select(selection);
            let look = rig.look();
            for word in ["Mic mute", "Previous track", crate::words::EMPTY_WORKSPACE] {
                let mut words = look
                    .texts
                    .iter()
                    .filter(|(text, bounds, _)| text == word && bounds.height == 20.0);
                let (_, bounds, _) = words.next().expect(word);
                assert!(bounds.width >= text_width(word, 15.0, SANS) - 1.0);
            }
        }
    }
}

#[test]
fn tab_reaches_every_control_in_reading_order() {
    for size in [SMALLEST, USUAL] {
        for (name, mut rig) in states() {
            rig.resize(size);
            let all: Vec<_> = rig.look().controls.into_iter().map(|c| c.id).collect();
            let mut reached = Vec::new();
            rig.event(&Event::Mouse(mouse::Event::CursorLeft));
            let first = rig.focused();
            loop {
                rig.key(Named::Tab);
                let look = rig.look();
                let Some(focused) = look.controls.iter().find(|c| c.is_focused) else {
                    break;
                };
                assert!(!reached.contains(&focused.id), "{name}: {:?}", focused.id);
                let window = Rectangle::with_size(size);
                let shown = focused.bounds.is_within(&window);
                assert!(shown, "{name}: {:?} {:?}", focused.id, focused.bounds);
                reached.push(focused.id.clone());
            }
            let missed = all.iter().filter(|id| !reached.contains(id));
            assert_eq!(missed.collect::<Vec<_>>(), Vec::<&Id>::new(), "{name}");
            if first.is_none() {
                assert_eq!(reached, all, "{name}");
            }
        }
    }
}

#[test]
fn the_focus_returns_to_where_it_was_before_a_question() {
    let answers = [Message::No, Message::Escape, Message::Yes, Message::Reload];
    for question in [Question::Reset, Question::Close, Question::Overwrite] {
        for answer in &answers {
            if question == Question::Close && matches!(answer, Message::Yes) {
                continue;
            }
            let start = |name| {
                let mut rig = Rig::new(name);
                rig.select(Selection::Edge(Side::Bottom));
                if question == Question::Overwrite {
                    fs::write(&rig.app.settings.path, "overlay_delay_ms = 7").unwrap();
                }
                rig.send(Message::Delay("300".into()));
                rig
            };
            let all = start("focus-all").look().controls;
            assert!(all.len() > 30);
            for before in all.into_iter().map(|c| Some(c.id)).chain([None]) {
                let mut rig = start("focus-back");
                rig.focus(before.clone().unwrap_or_else(Id::unique));
                assert_eq!(rig.focused(), before);
                rig.send(match question {
                    Question::Close => Message::CloseRequested,
                    Question::Overwrite => Message::Save,
                    question => Message::Ask(question),
                });
                assert_eq!(rig.app.settings.question, Some(question));
                assert_eq!(rig.focused(), Some(Id::new(view::CANCEL)));
                rig.send(answer.clone());
                assert_eq!(rig.app.settings.question, None);
                let controls = rig.look().controls;
                let case = format!("{question:?} {answer:?} {before:?}");
                let expected = before.map(|id| {
                    if controls.iter().any(|c| c.id == id) {
                        id
                    } else {
                        Id::new("Reset to defaults")
                    }
                });
                assert_eq!(rig.focused(), expected, "{case}");
            }
        }
    }
    // The buttons that ask, pressed with the keyboard.
    for id in ["Reset to defaults", "Save"] {
        let mut rig = Rig::new("focus-back-button");
        fs::write(&rig.app.settings.path, "overlay_delay_ms = 7").unwrap();
        rig.send(Message::Delay("300".into()));
        let id = Id::new(id);
        while rig.focused().as_ref() != Some(&id) {
            rig.key(Named::Tab);
        }
        rig.key(Named::Enter);
        assert!(rig.app.settings.question.is_some());
        rig.key(Named::Enter);
        assert_eq!(rig.app.settings.question, None);
        assert_eq!(rig.focused(), Some(id));
    }
    // Answering Overwrite with Yes removes Save, so focus moves to Reset to defaults.
    let mut rig = Rig::new("focus-overwrite-yes");
    fs::write(&rig.app.settings.path, "overlay_delay_ms = 7").unwrap();
    rig.send(Message::Delay("300".into()));
    let save = Id::new("Save");
    while rig.focused().as_ref() != Some(&save) {
        rig.key(Named::Tab);
    }
    rig.key(Named::Enter);
    assert_eq!(rig.app.settings.question, Some(Question::Overwrite));
    rig.send(Message::Yes);
    assert_eq!(rig.app.settings.question, None);
    assert_eq!(rig.focused(), Some(Id::new("Reset to defaults")));
    for answer in [Message::No, Message::Escape] {
        let mut rig = Rig::with_file("focus-broken", Some("trigger_key = 7"), Ok(PAD));
        let id = Id::new("Replace with defaults");
        while rig.focused().as_ref() != Some(&id) {
            rig.key(Named::Tab);
        }
        rig.key(Named::Enter);
        assert_eq!(rig.focused(), Some(Id::new(view::CANCEL)));
        rig.send(answer);
        assert_eq!(rig.focused(), Some(id));
    }
}

#[test]
fn the_focus_never_moves_to_another_control_by_itself() {
    let mut rig = Rig::new("focus-stays");
    let id = Id::new("Reset to defaults");
    rig.focus(id.clone());
    for message in [
        Message::Delay("x".into()),
        Message::Pad(Err("gone".into())),
        Message::Delay("300".into()),
        Message::Pad(Ok(PAD)),
        Message::Save,
        Message::Running(true),
    ] {
        rig.send(message);
        assert_eq!(rig.focused().as_ref(), Some(&id));
    }
    // The word that is pressed is gone afterwards.
    while rig.focused() != Some(Id::from(format!("{:?}", Selection::Button(Side::Top, 0)))) {
        rig.key(Named::Tab);
    }
    rig.key(Named::Enter);
    let name = Id::from("name of Button(Top, 0)");
    assert_eq!(rig.focused(), Some(name));
    while rig.focused() != Some(Id::new("Whole edge")) {
        rig.key(Named::Tab);
    }
    rig.key(Named::Enter);
    assert_eq!(rig.focused(), Some(Id::from("word Buttons")));
}

#[test]
fn twenty_shapes_and_ten_buttons_can_be_used() {
    for (size, suffix) in [(SMALLEST, "small"), (USUAL, "usual"), (LARGE, "large")] {
        let mut rig = Rig::new("crowded");
        let path = rig.app.settings.path.clone();
        rig.app.settings = crowded();
        rig.app.settings.path = path;
        rig.resize(size);
        rig.select(Selection::Shapes);
        rig.save(&format!("crowded-shapes-{suffix}"));
        // Tab scrolls the last tile into view.
        while rig.focused() != Some(Id::from("tile 19")) {
            rig.key(Named::Tab);
        }
        rig.save(&format!("crowded-shapes-last-{suffix}"));
        rig.key(Named::Enter);
        assert_eq!(rig.app.settings.selection, Selection::Shape(19));
        for side in [Side::Top, Side::Left] {
            for i in 0..10 {
                let button = Selection::Button(side, i);
                let at = cell(&mut rig, button).center();
                rig.click(at);
                assert_eq!(rig.app.settings.selection, button);
                if [2, 4, 5].contains(&i) {
                    rig.save(&format!("crowded-{side:?}-{i}-{suffix}"));
                }
            }
        }
        assert!(!rig.look().has_control("Add"), "ten is the most");
    }
}

#[test]
fn long_and_right_to_left_names_stay_in_their_place() {
    let long = "W".repeat(200);
    for (size, suffix) in [(SMALLEST, "small"), (USUAL, "usual"), (LARGE, "large")] {
        for (i, name) in RIGHT_TO_LEFT.into_iter().chain([long.as_str()]).enumerate() {
            let mut rig = Rig::new("names");
            rig.resize(size);
            rig.select(Selection::Shape(0));
            rig.send(Message::ShapeName(name.into()));
            rig.send(Message::ShapeAction(command("")));
            rig.save(&format!("name-{i}-{suffix}"));
            let look = rig.look();
            assert!(look.has("Cannot save"));
            rig.select(Selection::Shapes);
            rig.save(&format!("name-tile-{i}-{suffix}"));
            for (text, bounds, visible) in rig.look().texts.into_iter().chain(look.texts) {
                assert!(!is_cut(&text, bounds), "{text}");
                assert!(visible.is_within(&Rectangle::with_size(size)), "{text}");
            }
            let short = shorten(name, 13.0, view::medium(), 108.0);
            assert!(rig.look().has(&short), "{name}");
        }
    }
}

const ARROWS: [Named; 4] = [
    Named::ArrowLeft,
    Named::ArrowRight,
    Named::ArrowUp,
    Named::ArrowDown,
];

fn with_ctrl(named: Named) -> Event {
    let Event::Keyboard(keyboard::Event::KeyPressed {
        key,
        modified_key,
        physical_key,
        location,
        text,
        repeat,
        ..
    }) = pressed(Key::Named(named))
    else {
        unreachable!()
    };
    Event::Keyboard(keyboard::Event::KeyPressed {
        key,
        modified_key,
        physical_key,
        location,
        modifiers: Modifiers::CTRL,
        text,
        repeat,
    })
}

fn sizes(rig: &Rig) -> [f32; 4] {
    Side::ALL.map(|side| rig.app.settings.draft.edges.get(side).size_mm)
}

#[test]
fn arrows_resize_only_the_edge_whose_place_has_the_focus() {
    use Named::{ArrowDown, ArrowLeft, ArrowRight, ArrowUp};
    let mut rig = Rig::new("arrows");
    rig.app.settings.draft.edges.top.behavior = Behavior::Volume;
    for (side, smaller, larger) in [
        (Side::Left, ArrowLeft, ArrowRight),
        (Side::Right, ArrowRight, ArrowLeft),
        (Side::Top, ArrowUp, ArrowDown),
        (Side::Bottom, ArrowDown, ArrowUp),
    ] {
        let place = Id::from(format!("{:?}", Selection::Edge(side)));
        let before = sizes(&rig);
        let mut after = |keys: &[Named]| {
            rig.focus(place.clone());
            keys.iter().for_each(|&key| rig.key(key));
            assert_eq!(rig.focused().as_ref(), Some(&place));
            let after = sizes(&rig);
            for other in Side::ALL.into_iter().filter(|&other| other != side) {
                assert_eq!(after[other as usize], before[other as usize]);
            }
            after[side as usize] - before[side as usize]
        };
        let others = ARROWS.into_iter().filter(|&k| k != smaller && k != larger);
        assert_eq!(after(&others.collect::<Vec<_>>()), 0.0, "{side:?}");
        assert_eq!(after(&[larger, larger]), 1.0, "{side:?}");
        assert_eq!(after(&[smaller; 3]), -0.5, "{side:?}");
        assert_eq!(rig.app.settings.selection, Selection::Edge(side));
    }
}

#[test]
fn arrows_leave_a_selected_button_and_its_edge_alone() {
    let mut rig = Rig::new("arrow-button");
    let button = Selection::Button(Side::Top, 1);
    let place = Id::from(format!("{button:?}"));
    let before = rig.app.settings.draft.clone();
    let sizes_before = sizes(&rig);
    let at = cell(&mut rig, button).center();
    rig.click(at);
    rig.focus(place.clone());
    for key in ARROWS {
        rig.key(key);
        assert_eq!(sizes(&rig), sizes_before, "{key:?}");
        assert!(rig.app.settings.draft == before, "{key:?}");
    }
    assert_eq!(rig.app.settings.selection, button);
    // While all of the edge is selected, the same place moves its border.
    rig.select(Selection::Edge(Side::Top));
    rig.focus(place);
    rig.key(Named::ArrowDown);
    assert_ne!(rig.app.settings.draft, before);
}

#[test]
fn arrows_leave_a_question_and_every_other_control_alone() {
    for question in [Question::Reset, Question::Close, Question::Overwrite] {
        for place in ["Edge(Right)", view::CANCEL] {
            let mut rig = Rig::new("arrow-question");
            rig.send(Message::Delay("300".into()));
            rig.app.settings.question = Some(question);
            rig.focus(Id::new(place));
            let before = rig.app.settings.draft.clone();
            ARROWS.into_iter().for_each(|key| rig.key(key));
            assert_eq!(rig.app.settings.question, Some(question), "{place}");
            assert_eq!(rig.app.settings.draft, before, "{place}");
        }
    }
    for side in [Side::Right, Side::Bottom] {
        let mut rig = Rig::new("arrow-controls");
        rig.select(Selection::Edge(side));
        rig.send(Message::Delay("300".into()));
        let place = |side| Id::from(format!("{:?}", Selection::Edge(side)));
        let places = [Side::Left, Side::Right, Side::Bottom].map(place);
        let size_slider = [Id::new("Width slider"), Id::new("Height slider")];
        let before = sizes(&rig);
        for control in rig.look().controls {
            if places.contains(&control.id) || size_slider.contains(&control.id) {
                continue;
            }
            rig.focus(control.id.clone());
            for key in ARROWS {
                rig.key(key);
                rig.event(&with_ctrl(key));
            }
            assert_eq!(sizes(&rig), before, "{:?}", control.id);
        }
    }
}

#[test]
fn a_button_moves_on_with_each_press_of_enter() {
    let mut rig = Rig::new("swap");
    let labels = |rig: &Rig| match &rig.app.settings.draft.edges.top.behavior {
        Behavior::Buttons(buttons) => buttons.iter().map(|b| b.label.clone()).collect(),
        _ => Vec::new(),
    };
    let first = labels(&rig)[0].clone();
    let last = labels(&rig).len() - 1;
    rig.select(Selection::Button(Side::Top, 0));
    rig.focus(Id::new("Right"));
    for i in 1..last {
        rig.key(Named::Enter);
        assert_eq!(labels(&rig)[i], first);
        assert_eq!(rig.focused(), Some(Id::new("Right")));
    }
    // At the end, holding Enter must not bounce the Button back.
    rig.key(Named::Enter);
    assert_eq!(labels(&rig)[last], first);
    assert_ne!(rig.focused(), Some(Id::new("Left")));
    rig.key(Named::Enter);
    assert_eq!(labels(&rig)[last], first);

    rig.focus(Id::new("Left"));
    for _ in 0..last {
        assert_eq!(rig.focused(), Some(Id::new("Left")));
        rig.key(Named::Enter);
    }
    assert_eq!(labels(&rig)[0], first);
    assert_ne!(rig.focused(), Some(Id::new("Right")));
    rig.key(Named::Enter);
    assert_eq!(labels(&rig)[0], first);

    rig.select(Selection::Button(Side::Top, last));
    rig.focus(Id::new("Remove"));
    for _ in 0..last {
        assert_eq!(rig.focused(), Some(Id::new("Remove")));
        rig.key(Named::Enter);
    }
    assert_eq!(labels(&rig).len(), 1);
    assert_ne!(rig.focused(), Some(Id::new("Add")));
    rig.key(Named::Enter);
    assert_eq!(labels(&rig).len(), 1);
}

#[test]
fn a_click_on_the_selected_button_keeps_its_name_ready_to_type() {
    let mut rig = Rig::new("second-click");
    let button = Selection::Button(Side::Top, 1);
    let at = cell(&mut rig, button).center();
    for _ in 0..3 {
        rig.click(at);
        assert_eq!(rig.focused(), Some(Id::new("name of Button(Top, 1)")));
    }
}

#[test]
fn typing_replaces_the_made_up_name_of_a_new_shape_or_button() {
    let mut rig = Rig::new("new-name");
    rig.app.record = || {
        let (events, receiver) = mpsc::unbounded();
        Ok((Box::new(events), receiver))
    };
    let write = |rig: &mut Rig, text: &str| {
        for c in text.chars() {
            let mut event = pressed(Key::Character(c.to_string().into()));
            if let Event::Keyboard(keyboard::Event::KeyPressed { text: typed, .. }) = &mut event {
                *typed = Some(c.to_string().into());
            }
            rig.event(&event);
        }
    };
    rig.send(Message::Record(Take::NewShape));
    for x in [0.0, 20.0, 0.0, 20.0, 0.0, 20.0] {
        rig.send(Message::Recorder(RecordEvent::Point([x, 0.0])));
        if x > 0.0 {
            rig.send(Message::Recorder(RecordEvent::Lift));
        }
    }
    rig.send(Message::Accept);
    write(&mut rig, "Slash");
    assert_eq!(rig.app.settings.draft.shapes.last().unwrap().name, "Slash");

    rig.select(Selection::Button(Side::Top, 0));
    rig.send(Message::AddButton);
    write(&mut rig, "Mute");
    let Behavior::Buttons(buttons) = &rig.app.settings.draft.edges.top.behavior else {
        panic!("no buttons");
    };
    assert_eq!(buttons.last().unwrap().label, "Mute");

    // A name that was chosen is kept.
    rig.select(Selection::Shape(0));
    write(&mut rig, "!");
    assert!(rig.app.settings.draft.shapes[0].name.ends_with('!'));
}

#[test]
fn the_focus_finds_a_place_when_the_shapes_go() {
    let mut rig = Rig::new("shapes-go");
    for (selected, next) in [(1, "tile 1"), (1, "tile 0"), (0, "Record a new shape")] {
        rig.select(Selection::Shape(selected));
        rig.focus(Id::new("Remove"));
        rig.key(Named::Enter);
        assert_eq!(rig.focused(), Some(Id::new(next)));
    }
    rig.focus(Id::new("Shapes"));
    rig.key(Named::Enter);
    assert_eq!(rig.focused(), Some(Id::new("Record a new shape")));
    // Nothing can be recorded without a touchpad.
    let mut rig = Rig::with_file("shapes-go-no-pad", Some("shapes = []"), Err("gone".into()));
    assert!(rig.app.settings.broken.is_none());
    rig.focus(Id::new("Shapes"));
    rig.key(Named::Enter);
    assert_eq!(rig.focused(), Some(Id::new("Shapes")));
}

#[test]
fn show_goes_to_the_field_that_is_wrong() {
    let edge = Selection::Edge(Side::Bottom);
    let button = Selection::Button(Side::Top, 1);
    let shape = Selection::Shape(0);
    let cases: [(Selection, Message, &str); 9] = [
        (edge, Message::Delay("x".into()), view::DELAY),
        (edge, Message::SizeText("x".into()), "Height"),
        (
            Selection::Edge(Side::Right),
            Message::SizeText("x".into()),
            "Width",
        ),
        (edge, Message::SensitivityText("x".into()), "Speed"),
        (edge, Message::Seek("x".into()), "Step"),
        (edge, Message::Color("x".into()), "Colour"),
        (
            button,
            Message::ButtonAction(1, command("")),
            "Command text",
        ),
        (shape, Message::ShapeName(String::new()), "name of Shape(0)"),
        (shape, Message::ShapeAction(command("")), "Command text"),
    ];
    for (selection, wrong, field) in cases {
        for elsewhere in [
            None,
            Some(Selection::Shapes),
            Some(Selection::Edge(Side::Left)),
        ] {
            let mut rig = Rig::new("show");
            rig.resize(SMALLEST);
            rig.select(selection);
            rig.send(wrong.clone());
            if let Some(elsewhere) = elsewhere {
                rig.select(elsewhere);
            }
            rig.press("Show");
            let case = format!("{wrong:?} from {elsewhere:?}");
            assert_eq!(rig.focused(), Some(Id::new(field)), "{case}");
            let look = rig.look();
            let control = look.controls.iter().find(|c| c.is_focused).unwrap();
            assert!(
                control.bounds.is_within(&Rectangle::with_size(SMALLEST)),
                "{case}"
            );
        }
    }
    // Buttons have no speed, but a wrong one still keeps the file from being saved.
    let mut rig = Rig::new("show-hidden");
    rig.select(edge);
    rig.send(Message::SensitivityText("x".into()));
    rig.send(Message::Behavior(BehaviorKind::Buttons));
    rig.press("Show");
    assert_eq!(rig.focused(), Some(Id::new("Speed")));
}

#[test]
fn an_off_edge_never_blocks_saving_or_opens_on_show() {
    let mut rig = Rig::new("off-empty-command");
    rig.select(Selection::Button(Side::Top, 1));
    rig.send(Message::ButtonAction(1, command("")));
    rig.select(Selection::Edge(Side::Top));
    rig.send(Message::Enabled(false));
    assert_eq!(rig.app.settings.problems(), []);
    assert!(!rig.look().has_control("Show"));

    // Another problem exists: Show goes to it, never to the Off edge.
    rig.send(Message::Delay("x".into()));
    rig.select(Selection::Shapes);
    rig.press("Show");
    assert_eq!(rig.app.settings.selection, Selection::Shapes);
    assert_eq!(rig.focused(), Some(Id::new(view::DELAY)));

    // Without other problems, Save succeeds even with the empty command on the Off edge.
    rig.send(Message::Delay("200".into()));
    rig.press("Save");
    assert!(!rig.app.settings.changed());
    assert!(rig.app.settings.path.exists());

    // Turning the edge back on brings the problem back.
    rig.select(Selection::Edge(Side::Top));
    rig.send(Message::Behavior(BehaviorKind::Buttons));
    assert!(!rig.app.settings.problems().is_empty());
    rig.select(Selection::Shapes);
    rig.press("Show");
    assert_eq!(rig.app.settings.selection, Selection::Button(Side::Top, 1));
}

#[test]
fn too_little_room_for_the_canvas_names_only_the_edges_that_are_on() {
    let mut rig = Rig::new("off-room");
    rig.select(Selection::Edge(Side::Left));
    rig.send(Message::Enabled(false));
    rig.select(Selection::Edge(Side::Right));
    rig.send(Message::SizeText("90".into()));
    assert_eq!(rig.app.settings.problems(), []);
    let small = Pad {
        width_mm: 60.0,
        ..PAD
    };
    rig.send(Message::Pad(Ok(small)));
    rig.select(Selection::Shapes);
    let look = rig.look();
    let said = "Cannot save: Right edge size, the right edge leaves 0.0 mm for the canvas";
    assert!(look.has(said));
    assert!(!look.has("left and right"));
    rig.press("Show");
    assert_eq!(rig.app.settings.selection, Selection::Edge(Side::Right));
    assert_eq!(rig.focused(), Some(Id::new("Width")));
}

#[test]
fn a_reverted_edge_that_is_off_shows_no_button() {
    let mut rig = Rig::with_file(
        "revert-off",
        Some("[edges.top]\nenabled = false\n"),
        Ok(PAD),
    );
    rig.select(Selection::Edge(Side::Top));
    rig.send(Message::Behavior(BehaviorKind::Buttons));
    rig.select(Selection::Button(Side::Top, 0));
    rig.send(Message::Revert);
    assert!(!rig.app.settings.draft.edges.top.enabled);
    assert_eq!(rig.app.settings.selection, Selection::Edge(Side::Top));
}

#[test]
fn a_finger_on_a_touchscreen_selects_and_drags() {
    let mut rig = Rig::new("finger");
    let id = touch::Finger(7);
    let finger = |rig: &mut Rig, event| rig.event(&Event::Touch(event));
    let button = Selection::Button(Side::Top, 2);
    for selection in [button, Selection::Shapes, Selection::Edge(Side::Left)] {
        let position = cell(&mut rig, selection).center();
        finger(&mut rig, touch::Event::FingerPressed { id, position });
        finger(&mut rig, touch::Event::FingerLifted { id, position });
        assert_eq!(rig.app.settings.selection, selection);
    }
    // A tap near a border with no movement still selects what it lands on.
    let area = cell(&mut rig, button);
    let near_bottom = Point::new(area.center_x(), area.y + area.height - 2.0);
    rig.select(Selection::Shapes);
    finger(
        &mut rig,
        touch::Event::FingerPressed {
            id,
            position: near_bottom,
        },
    );
    finger(
        &mut rig,
        touch::Event::FingerLifted {
            id,
            position: near_bottom,
        },
    );
    assert_eq!(rig.app.settings.selection, button);
    rig.select(Selection::Shapes);
    rig.click(near_bottom);
    assert_eq!(rig.app.settings.selection, button);
    // Tapping on the Canvas near a border does not select the Edge.
    let on_canvas = Point::new(area.center_x(), area.y + area.height + 2.0);
    rig.select(Selection::Edge(Side::Left));
    finger(
        &mut rig,
        touch::Event::FingerPressed {
            id,
            position: on_canvas,
        },
    );
    finger(
        &mut rig,
        touch::Event::FingerLifted {
            id,
            position: on_canvas,
        },
    );
    assert_eq!(rig.app.settings.selection, Selection::Shapes);
    let left = |rig: &Rig| rig.app.settings.draft.edges.left.size_mm;
    let before = left(&rig);
    let area = cell(&mut rig, Selection::Edge(Side::Left));
    let at = |x: f32| Point::new(area.x + area.width + x, area.center_y());
    let position = at(8.0);
    finger(&mut rig, touch::Event::FingerPressed { id, position });
    assert_eq!(left(&rig), before);
    let position = at(28.0);
    finger(&mut rig, touch::Event::FingerMoved { id, position });
    let larger = left(&rig) - before;
    assert!(
        (larger - 20.0 * PAD.width_mm / 660.0).abs() < 0.11,
        "{larger}"
    );
    // Another finger does not take the border away.
    let other = touch::Finger(8);
    let position = at(90.0);
    finger(
        &mut rig,
        touch::Event::FingerMoved {
            id: other,
            position,
        },
    );
    assert_eq!(left(&rig) - before, larger);
    finger(&mut rig, touch::Event::FingerLost { id, position });
    finger(&mut rig, touch::Event::FingerMoved { id, position });
    assert_eq!(left(&rig) - before, larger);
}

#[test]
fn a_tap_or_click_that_slips_a_little_resizes_nothing() {
    use mouse::Event::{ButtonPressed, ButtonReleased, CursorMoved};
    use touch::Event::{FingerLifted, FingerMoved, FingerPressed};
    let mut rig = Rig::new("slip");
    let area = cell(&mut rig, Selection::Button(Side::Top, 2));
    let start = Point::new(area.center_x(), area.y + area.height + 2.0);
    let before = sizes(&rig);
    let id = touch::Finger(4);
    let press = |rig: &mut Rig, by_finger: bool, slip: f32| {
        let position = start + Vector::new(slip, slip);
        if by_finger {
            let finger = |rig: &mut Rig, event| rig.event(&Event::Touch(event));
            finger(
                rig,
                FingerPressed {
                    id,
                    position: start,
                },
            );
            finger(rig, FingerMoved { id, position });
            finger(rig, FingerLifted { id, position });
        } else {
            rig.mouse(ButtonPressed(mouse::Button::Left), start);
            rig.mouse(CursorMoved { position }, position);
            rig.mouse(ButtonReleased(mouse::Button::Left), position);
        }
    };
    for (by_finger, slip) in [(false, 0.5), (false, 2.5), (true, 0.5), (true, 6.0)] {
        press(&mut rig, by_finger, slip);
        assert_eq!(rig.app.settings.selection, Selection::Shapes, "{slip}");
        assert_eq!(sizes(&rig), before, "{slip}");
    }
    for (by_finger, slip) in [(false, 4.0), (true, 9.0)] {
        press(&mut rig, by_finger, slip);
        assert_eq!(rig.app.settings.selection, Selection::Edge(Side::Top));
        assert!(sizes(&rig)[Side::Top as usize] > before[Side::Top as usize]);
        rig.send(Message::Revert);
        rig.select(Selection::Shapes);
    }
}

#[test]
fn the_space_bar_names_the_key_with_its_side() {
    let super_key = crate::words::SUPER;
    for size in [SMALLEST, USUAL, LARGE] {
        let mut rig = Rig::new("hint");
        rig.resize(size);
        for (key, name) in [
            (TriggerKey::LeftAlt, "Left Alt".to_owned()),
            (TriggerKey::RightAlt, "Right Alt".into()),
            (TriggerKey::LeftCtrl, "Left Ctrl".into()),
            (TriggerKey::RightCtrl, "Right Ctrl".into()),
            (TriggerKey::LeftSuper, format!("Left {super_key}")),
            (TriggerKey::RightSuper, format!("Right {super_key}")),
            (TriggerKey::Menu, "Menu".into()),
        ] {
            rig.send(Message::TriggerKey(key));
            let look = rig.look();
            let hold = format!("Hold {name}");
            let hint = look.texts.iter().find(|(text, ..)| text.starts_with(&hold));
            let (text, bounds, _) = hint.unwrap_or_else(|| panic!("{hold}"));
            assert!(!is_cut(text, *bounds), "{text}");
            let control = |id| look.controls.iter().find(|c| c.id == Id::new(id)).unwrap();
            assert!(bounds.x > control("LeftAlt").bounds.x + control("LeftAlt").bounds.width);
            assert!(
                bounds.x + bounds.width < control(view::DELAY).bounds.x,
                "{text}"
            );
        }
    }
}

#[test]
fn ten_buttons_on_a_side_can_be_clicked_from_top_to_bottom_in_the_smallest_window() {
    let mut rig = Rig::new("side-clicks");
    rig.app.settings.draft.edges.left.behavior = Behavior::Buttons(ten_buttons());
    rig.app.settings.edge_texts[Side::Left as usize].commands = vec![String::new(); 10];
    rig.resize(SMALLEST);
    for i in 0..10 {
        let button = Selection::Button(Side::Left, i);
        let area = cell(&mut rig, button);
        assert!(area.height > 13.0, "{area:?}");
        for y in [area.y + 1.0, area.center_y(), area.y + area.height - 1.0] {
            rig.select(Selection::Shapes);
            rig.click(Point::new(area.x + 10.0, y));
            assert_eq!(rig.app.settings.selection, button, "{y} in {area:?}");
        }
        let name = ten_buttons()[i].label.clone();
        let name_id = Id::from(format!("name of {button:?}"));
        assert_eq!(rig.focused(), Some(name_id), "{name}");
    }
}

#[test]
fn the_input_group_comes_with_a_warning_and_the_way_back() {
    let warning = "can read all your keys";
    // The longest message there is.
    let uinput_problem = NO_UINPUT_PERMISSION;
    let mut rig = Rig::with_file("warning", None, Err(uinput_problem.into()));
    rig.resize(SMALLEST);
    rig.select(Selection::Touchpad);
    let look = rig.look();
    for text in [
        "sudo gpasswd -d $USER input",
        "rules.d/60-rimkey.rules",
        "restart the computer",
        warning,
    ] {
        let mut seen = look.texts.iter().filter(|(found, ..)| found.contains(text));
        let (_, bounds, visible) = seen.next_back().unwrap_or_else(|| panic!("{text}"));
        assert!(bounds.is_within(&visible.expand(0.01)), "{text}");
    }
    assert!(
        look.texts
            .iter()
            .any(|(found, ..)| found.contains("sudo gpasswd")
                && found.contains("restart the computer")),
        "{:?}",
        look.texts
    );
    assert!(
        !look
            .texts
            .iter()
            .any(|(found, ..)| found.contains("log out")),
        "uinput setup asks to restart, not log out"
    );
    let footer = bounds_of(&mut rig, "Reset to defaults").y;
    for id in ["Copy command", "Check again"] {
        let button = bounds_of(&mut rig, id);
        assert!(button.y + button.height < footer, "{id}");
    }

    let input_problem = NO_INPUT_PERMISSION;
    let mut rig = Rig::with_file("warning-input", None, Err(input_problem.into()));
    rig.resize(SMALLEST);
    rig.select(Selection::Touchpad);
    let look = rig.look();
    for text in [
        "sudo gpasswd -d $USER input",
        "restart the computer",
        warning,
    ] {
        assert!(look.has(text), "{text}");
    }
    assert!(!look.has("60-rimkey.rules"));

    let mut rig = Rig::with_file("no-warning", None, Err("No touchpad found".into()));
    rig.select(Selection::Touchpad);
    assert!(!rig.look().has(warning));
}

fn bounds_of(rig: &mut Rig, id: &str) -> Rectangle {
    let controls = rig.look().controls;
    let found = controls.iter().find(|c| c.id == Id::from(id.to_owned()));
    found.unwrap_or_else(|| panic!("{id}")).bounds
}

fn is_white(pixel: [u8; 3]) -> bool {
    pixel.into_iter().all(|part| part > 0xe4)
}

/// A few pixels in the middle of one side of `area`, `away` from it.
fn beside(area: Rectangle, side: Side, away: f32) -> Rectangle {
    let center = area.center();
    let at = match side {
        Side::Left => Point::new(area.x - away, center.y),
        Side::Right => Point::new(area.x + area.width + away, center.y),
        Side::Top => Point::new(center.x, area.y - away),
        Side::Bottom => Point::new(center.x, area.y + area.height + away),
    };
    Rectangle::new(at, Size::ZERO).expand(1.0)
}

#[test]
fn the_control_with_the_focus_has_a_white_ring() {
    let mut rig = Rig::new("ring");
    for id in ["LeftCtrl", "word Seek", "Reset to defaults", "Speed slider"] {
        let bounds = bounds_of(&mut rig, id);
        for side in Side::ALL {
            let ring = beside(bounds, side, 2.0);
            rig.focus(Id::unique());
            assert_eq!(rig.draw().find(ring, is_white), None, "{id} {side:?}");
            rig.focus(Id::from(id.to_owned()));
            assert!(rig.draw().find(ring, is_white).is_some(), "{id} {side:?}");
        }
    }
}

#[test]
fn the_selected_zone_has_its_color_an_outline_and_a_handle() {
    let mut rig = Rig::new("selected");
    for hex in ["#4da3ff", "#3a3e42", "#ffffff", "#000000"] {
        for selection in [
            Selection::Edge(Side::Right),
            Selection::Edge(Side::Left),
            Selection::Button(Side::Top, 1),
        ] {
            let side = selection.side().unwrap();
            rig.select(Selection::Edge(side));
            rig.send(Message::Color(hex.into()));
            let area = cell(&mut rig, selection);
            // Away from labels and marks.
            let spot = Rectangle::new(
                Point::new(area.center_x() - 1.0, area.y + 6.0),
                Size::new(2.0, 2.0),
            );
            let color = rig.app.settings.draft.edges.get(side).color;
            let is_color = |[r, g, b]: [u8; 3]| (r, g, b) == (color.r, color.g, color.b);
            let handle_at = match side {
                Side::Left => Side::Right,
                _ => Side::Left,
            };
            rig.select(Selection::Edge(Side::Bottom));
            rig.focus(Id::unique());
            let picture = rig.draw();
            assert!(hex == "#3a3e42" || picture.find(spot, is_color).is_none());
            assert_eq!(picture.find(beside(area, handle_at, 2.0), is_white), None);
            rig.select(selection);
            rig.focus(Id::unique());
            let picture = rig.draw();
            assert!(
                picture.find(spot, is_color).is_some(),
                "{hex} {selection:?}"
            );
            for side in Side::ALL {
                let outline = picture.find(beside(area, side, -2.0), is_white);
                assert!(outline.is_some(), "{hex} {selection:?} {side:?}");
            }
            if matches!(selection, Selection::Edge(_)) {
                let handle = picture.find(beside(area, handle_at, 2.0), is_white);
                assert!(handle.is_some(), "{hex} {selection:?}");
            }
        }
    }
}

#[test]
fn the_canvas_has_a_ring_only_while_it_is_selected() {
    let mut rig = Rig::new("canvas-ring");
    let canvas = cell(&mut rig, Selection::Shapes);
    for (selection, has_ring) in [
        (Selection::Shapes, true),
        (Selection::Shape(0), true),
        (Selection::Button(Side::Top, 0), false),
    ] {
        rig.select(selection);
        rig.focus(Id::unique());
        let picture = rig.draw();
        for side in Side::ALL {
            let ring = picture.find(beside(canvas, side, -2.0), is_white);
            assert_eq!(ring.is_some(), has_ring, "{selection:?} {side:?}");
        }
    }
}

#[test]
fn an_edge_that_is_off_says_so_and_its_border_stays() {
    let mut rig = Rig::new("off-border");
    for selection in EDGES {
        let side = selection.side().unwrap();
        rig.select(selection);
        rig.send(Message::Enabled(false));
        rig.select(Selection::Shapes);
        rig.focus(Id::unique());
        let rail = cell(&mut rig, selection);
        let word = Rectangle::new(rail.center(), Size::ZERO).expand(6.0);
        let is_text = |[r, g, b]: [u8; 3]| r.min(g).min(b) > 0x80;
        assert!(rig.draw().find(word, is_text).is_some(), "{side:?}");
        let before = rig.app.settings.draft.clone();
        let (inner, into) = match side {
            Side::Left => (Side::Right, Vector::new(40.0, 0.0)),
            Side::Right => (Side::Left, Vector::new(-40.0, 0.0)),
            Side::Top => (Side::Bottom, Vector::new(0.0, 40.0)),
            Side::Bottom => (Side::Top, Vector::new(0.0, -40.0)),
        };
        let at = beside(rail, inner, -2.0).center();
        rig.mouse(mouse::Event::ButtonPressed(mouse::Button::Left), at);
        let position = at + into;
        rig.mouse(mouse::Event::CursorMoved { position }, position);
        rig.mouse(mouse::Event::ButtonReleased(mouse::Button::Left), position);
        assert_eq!(rig.app.settings.draft, before, "{side:?}");
        assert_eq!(rig.app.settings.selection, selection);
    }
}

#[test]
fn only_the_current_color_has_a_ring_and_the_colors_line_up_with_the_sliders() {
    let mut rig = Rig::new("swatches");
    let controls = rig.look().controls;
    let is_swatch = |id: &Id| format!("{id:?}").contains("Color {");
    let swatches: Vec<_> = controls.into_iter().filter(|c| is_swatch(&c.id)).collect();
    assert_eq!(swatches.len(), 7);
    for chosen in &swatches {
        rig.click(chosen.bounds.center());
        let picture = rig.draw();
        for swatch in &swatches {
            let ring = picture.find(beside(swatch.bounds, Side::Top, -1.0), is_white);
            assert_eq!(ring.is_some(), swatch.id == chosen.id, "{:?}", swatch.id);
        }
    }
    let slider = bounds_of(&mut rig, "Width slider");
    assert_eq!(swatches[0].bounds.x + 4.0, slider.x);
}

#[test]
fn links_are_level_with_the_text_beside_them() {
    for (selection, link, beside) in [
        (Selection::Button(Side::Top, 1), "Whole edge", "Remove"),
        (
            Selection::Shape(0),
            "All shapes",
            "Shape 1 of 3. Type to rename",
        ),
    ] {
        let mut rig = Rig::new("level");
        rig.select(selection);
        let look = rig.look();
        let center = |wanted: &str| {
            let text = look.texts.iter().find(|(text, ..)| text == wanted);
            text.unwrap_or_else(|| panic!("{wanted}")).1.center_y()
        };
        assert!((center(link) - center(beside)).abs() < 0.6, "{link}");
    }
}

#[test]
fn a_new_selection_starts_at_the_top_of_its_settings() {
    let mut rig = Rig::new("scroll-top");
    rig.resize(SMALLEST);
    for side in [Side::Right, Side::Bottom] {
        rig.select(Selection::Edge(side));
        for wrong in [
            Message::SizeText("x".into()),
            Message::SensitivityText("x".into()),
            Message::Seek("x".into()),
            Message::Color("x".into()),
        ] {
            rig.send(wrong);
        }
    }
    rig.send(Message::Behavior(BehaviorKind::Seek));
    let top = bounds_of(&mut rig, "word Seek").y;
    while rig.focused() != Some(Id::new("Colour")) {
        rig.key(Named::Tab);
    }
    assert!(bounds_of(&mut rig, "word Seek").y < top);
    rig.select(Selection::Edge(Side::Right));
    assert_eq!(bounds_of(&mut rig, "word Volume").y, top);
}

#[test]
fn unusual_names_and_touchpads_can_be_shown_and_changed() {
    for name in [
        "",
        " ",
        "👨‍👩‍👧‍👦🎉",
        "a\nb\tc",
        "e\u{301}\u{301}",
        "\u{202e}abc",
        "漢字かな交じり文",
    ] {
        let mut rig = Rig::new("unusual-name");
        rig.select(Selection::Button(Side::Top, 0));
        rig.send(Message::ButtonLabel(0, name.into()));
        rig.draw();
        rig.select(Selection::Shape(0));
        rig.send(Message::ShapeName(name.into()));
        rig.draw();
        rig.select(Selection::Shapes);
        rig.draw();
        assert_eq!(
            rig.app.settings.problems().is_empty(),
            !name.trim().is_empty()
        );
    }
    for (width_mm, height_mm) in [(30.0, 20.0), (160.0, 100.0), (60.0, 90.0), (1000.0, 1000.0)] {
        let pad = Pad {
            width_mm,
            height_mm,
        };
        let mut rig = Rig::with_file("unusual-pad", None, Ok(pad));
        for side in Side::ALL {
            for mm in [9999.0, -9999.0, 9999.0] {
                rig.send(Message::Resize(side, mm));
                assert_eq!(rig.app.settings.problems(), [], "{pad:?}");
            }
        }
        rig.draw();
    }
}

#[test]
fn a_drag_ends_well_when_its_edge_changes() {
    let mut rig = Rig::new("drag-changes");
    let right = cell(&mut rig, Selection::Edge(Side::Right));
    let at = Point::new(right.x, right.center_y());
    let position = at - Vector::new(50.0, 0.0);
    rig.mouse(mouse::Event::ButtonPressed(mouse::Button::Left), at);
    rig.send(Message::Enabled(false));
    let before = sizes(&rig);
    rig.mouse(mouse::Event::CursorMoved { position }, position);
    assert_eq!(sizes(&rig), before);
    assert!(!rig.app.settings.draft.edges.right.enabled);
}

#[test]
fn the_delay_explains_the_compact_readout() {
    let mut rig = Rig::new("tip");
    let field = bounds_of(&mut rig, view::DELAY);
    let below = Rectangle::new(
        Point::new(field.x, field.y + field.height + 8.0),
        Size::new(field.width, 20.0),
    );
    assert_eq!(rig.draw().find(below, is_ink), None);
    rig.screen.pointer = Some(field.center());
    assert!(rig.draw().find(below, is_ink).is_some());
}

#[test]
fn a_zone_never_has_two_frames() {
    let mut rig = Rig::new("one-frame");
    let selection = Selection::Edge(Side::Right);
    let area = cell(&mut rig, selection);
    let id = Id::from(format!("{selection:?}"));
    // Where a second frame would be, and where only the thicker one for the keyboard reaches.
    let outside = [Side::Top, Side::Right, Side::Bottom].map(|side| beside(area, side, 3.0));
    let inside = beside(area, Side::Top, -4.0);
    rig.click(area.center());
    assert_eq!(rig.focused().as_ref(), Some(&id));
    let clicked = rig.draw();
    rig.key(Named::ArrowUp);
    let by_key = rig.draw();
    for picture in [&clicked, &by_key] {
        for place in outside {
            assert_eq!(picture.find(place, is_white), None);
        }
        assert!(
            picture
                .find(beside(area, Side::Top, -2.0), is_white)
                .is_some()
        );
    }
    assert_eq!(clicked.find(inside, is_white), None);
    assert!(by_key.find(inside, is_white).is_some());
    // A zone that is not selected shows the focus too.
    let area = cell(&mut rig, Selection::Edge(Side::Bottom));
    let edge = beside(area, Side::Left, -2.0);
    assert_eq!(rig.draw().find(edge, is_white), None);
    rig.key(Named::Tab);
    assert_eq!(rig.focused(), Some(Id::new("Edge(Bottom)")));
    assert!(rig.draw().find(edge, is_white).is_some());
}

#[test]
fn a_tap_hides_the_focus_frame_until_the_next_key() {
    let mut rig = Rig::new("tap-frame");
    let selection = Selection::Edge(Side::Right);
    let area = cell(&mut rig, selection);
    let id = Id::from(format!("{selection:?}"));
    let frame = beside(area, Side::Top, -4.0);
    rig.focus(id.clone());
    assert!(rig.draw().find(frame, is_white).is_some());
    let finger = touch::Finger(3);
    let position = area.center();
    rig.event(&Event::Touch(touch::Event::FingerPressed {
        id: finger,
        position,
    }));
    rig.event(&Event::Touch(touch::Event::FingerLifted {
        id: finger,
        position,
    }));
    assert_eq!(rig.focused().as_ref(), Some(&id));
    assert_eq!(
        rig.draw().find(frame, is_white),
        None,
        "the tap left the frame"
    );
    rig.key(Named::ArrowUp);
    assert!(rig.draw().find(frame, is_white).is_some());
}

#[test]
fn a_small_buttons_focus_frame_leaves_its_label_readable() {
    let mut rig = Rig::new("small-button-frame");
    rig.app.settings.draft.edges.left.behavior = Behavior::Buttons(ten_buttons());
    rig.app.settings.edge_texts[Side::Left as usize].commands = vec![String::new(); 10];
    rig.resize(SMALLEST);
    let button = Selection::Button(Side::Left, 1);
    let area = cell(&mut rig, button);
    rig.focus(Id::unique());
    let unfocused = rig.draw();
    let center = Rectangle::new(
        Point::new(area.x + 12.0, area.y + 1.0),
        Size::new(area.width - 24.0, area.height - 2.0),
    );
    let label = unfocused.find(center, is_ink).unwrap();

    let frame_top = Rectangle::new(Point::new(area.x + 6.0, area.y + 1.5), Size::ZERO).expand(1.0);
    assert_eq!(unfocused.find(frame_top, is_ink), None);

    rig.focus(Id::from(format!("{button:?}")));
    let focused = rig.draw();
    assert!(
        focused.find(frame_top, is_ink).is_some(),
        "focus frame missing"
    );
    let is_dark = |[r, g, b]: [u8; 3]| r.max(g).max(b) < 0x60;
    for y in [label.y, label.y + label.height - 1.0] {
        let strip = Rectangle::new(Point::new(label.x, y), Size::new(label.width, 1.0));
        assert!(
            focused.find(strip, is_dark).is_some(),
            "focus frame covered label row {y} in {area:?} (label {label:?})"
        );
    }
}

#[test]
fn the_values_of_an_edge_end_where_the_keys_end() {
    for size in [SMALLEST, USUAL, LARGE] {
        let mut rig = Rig::new("value-margin");
        rig.resize(size);
        let end = |rig: &mut Rig, id| {
            let bounds = bounds_of(rig, id);
            bounds.x + bounds.width
        };
        let keys = end(&mut rig, "RightCtrl");
        assert!((end(&mut rig, "Colour") - keys).abs() < 0.5, "{size:?}");
        let look = rig.look();
        let unit = look.texts.iter().find(|(text, ..)| text == "mm").unwrap().1;
        assert!(
            (unit.x + unit.width - keys).abs() < 3.0,
            "{size:?} {unit:?}"
        );
    }
}

fn recorder() -> Started {
    let (_, events) = mpsc::unbounded();
    Ok((Box::new(()), events))
}

#[test]
fn backspace_on_the_review_without_a_touchpad_keeps_the_good_samples() {
    let mut rig = Rig::new("unplugged");
    rig.app.record = recorder;
    rig.send(Message::Record(Take::NewShape));
    for _ in 0..3 {
        for point in [[20.0, 10.0], [27.0, 30.0], [45.0, 8.0]] {
            rig.send(Message::Recorder(RecordEvent::Point(point)));
        }
        rig.send(Message::Recorder(RecordEvent::Lift));
    }
    // Unplugged while the question about the Samples is on screen.
    rig.app.record = || Err("The touchpad was disconnected".into());
    rig.key(Named::Backspace);
    let recording = rig.app.settings.recording.as_ref();
    assert_eq!(
        recording.map(|r| r.strokes.len()),
        Some(2),
        "{:?}",
        rig.app.settings.notice
    );
    assert_eq!(
        rig.app.settings.notice,
        Some(Notice::Problem("The touchpad was disconnected".into()))
    );
    assert!(rig.look().has("The touchpad is needed to record another"));
    for _ in 0..25 {
        rig.send(Message::Second);
    }
    assert_eq!(
        rig.app.settings.recording.as_ref().map(|r| r.strokes.len()),
        Some(2)
    );
}

#[test]
fn losing_the_touchpad_while_testing_asks_for_it_in_test_words() {
    let mut rig = Rig::new("test-unplugged");
    rig.app.record = recorder;
    rig.send(Message::Record(Take::Try));
    for point in [[20.0, 20.0], [40.0, 35.0], [60.0, 20.0]] {
        rig.send(Message::Recorder(RecordEvent::Point(point)));
    }
    rig.send(Message::Recorder(RecordEvent::Lift));
    rig.send(Message::Recorder(RecordEvent::Failed(
        "The touchpad was disconnected".into(),
    )));
    let look = rig.look();
    assert!(look.has("The touchpad is needed to test another drawing"));
    assert!(!look.has("record another"));
}

#[test]
fn a_touchpad_lost_mid_stroke_keeps_the_strokes_before_it() {
    let mut rig = Rig::new("lost-mid-stroke");
    rig.app.record = recorder;
    rig.send(Message::Record(Take::NewShape));
    for point in [[20.0, 10.0], [27.0, 30.0], [45.0, 8.0]] {
        rig.send(Message::Recorder(RecordEvent::Point(point)));
    }
    rig.send(Message::Recorder(RecordEvent::Lift));
    rig.send(Message::Recorder(RecordEvent::Point([20.0, 10.0])));
    let lost = "Another program is using the touchpad (os error 16)";
    rig.send(Message::Recorder(RecordEvent::Failed(lost.into())));
    assert!(rig.app.recorder.is_none() && !rig.app.settings.is_capturing());
    assert_eq!(
        rig.app.settings.notice,
        Some(Notice::Problem(
            "Another program is using the touchpad".into()
        ))
    );
    for _ in 0..25 {
        rig.send(Message::Second);
    }
    let recording = rig.app.settings.recording.as_ref();
    assert_eq!(
        recording.map(|r| (r.strokes.len(), r.stroke.len())),
        Some((1, 0))
    );
}

#[test]
fn checking_for_the_touchpad_again_keeps_the_samples_until_it_records_on() {
    let mut rig = Rig::new("check-again");
    rig.app.record = recorder;
    rig.send(Message::Record(Take::NewShape));
    for point in [[20.0, 10.0], [27.0, 30.0], [45.0, 8.0]] {
        rig.send(Message::Recorder(RecordEvent::Point(point)));
    }
    rig.send(Message::Recorder(RecordEvent::Lift));
    rig.send(Message::Recorder(RecordEvent::Failed("gone".into())));
    let kept = |rig: &Rig| rig.app.settings.recording.as_ref().map(|r| r.strokes.len());

    rig.app.record = || Err("gone".into());
    rig.send(Message::Pad(Err("gone".into())));
    rig.send(Message::Unfocused);
    assert_eq!(kept(&rig), Some(1));
    assert!(rig.app.recorder.is_none());

    rig.app.record = recorder;
    let other = Pad {
        width_mm: 90.0,
        ..PAD
    };
    rig.send(Message::Pad(Ok(other)));
    assert_eq!((kept(&rig), rig.app.settings.pad), (Some(1), other));
    assert!(rig.app.recorder.is_some() && rig.app.settings.is_capturing());
}

fn changed_within(
    events: &mut iced::futures::channel::mpsc::UnboundedReceiver<Message>,
    time: Duration,
) -> bool {
    let end = std::time::Instant::now() + time;
    while std::time::Instant::now() < end {
        while let Ok(message) = events.try_recv() {
            if matches!(message, Message::FileChanged) {
                return true;
            }
        }
        thread::sleep(Duration::from_millis(50));
    }
    false
}

#[test]
fn a_config_that_turns_unreadable_counts_as_changed() {
    let folder =
        std::env::temp_dir().join(format!("rimkey-watch-{}-unreadable", std::process::id()));
    let _ = fs::remove_dir_all(&folder);
    fs::create_dir_all(&folder).unwrap();
    let path = folder.join("config.toml");
    let running: fn() -> bool = || false;
    let mut events = watch(&(path.clone(), running));
    assert!(
        changed_within(&mut events, Duration::from_secs(2)),
        "missing at first"
    );
    fs::create_dir(&path).unwrap();
    let changed = changed_within(&mut events, Duration::from_secs(4));
    drop(events);
    fs::remove_dir_all(&folder).unwrap();
    assert!(changed, "missing turned unreadable without a change");
}
