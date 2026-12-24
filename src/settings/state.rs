//! What the settings window knows and how each Message changes it. No window, no touchpad.

use std::fs;
use std::path::PathBuf;

use crate::config::{
    self, Action, BUTTON_COUNT, Behavior, Button, Color, Config, Edge, Edges, MAX_SAMPLE_POINTS,
    MIN_CANVAS_MM, Shape, TriggerKey,
};
use crate::geometry::{Layout, Pad, Point, Side, Zone};
use crate::overlay::Status;
use crate::platform::RecordEvent;
use crate::shapes;

pub const SAMPLES: usize = 3;
pub const IDLE_LIMIT_SECONDS: u8 = 20;
/// Assumed while there is no touchpad to ask.
const USUAL_PAD: Pad = Pad {
    width_mm: 100.0,
    height_mm: 52.0,
};
const LARGEST_PAD: Pad = Pad {
    width_mm: *config::PAD_WIDTH_MM.end(),
    height_mm: *config::PAD_HEIGHT_MM.end(),
};

pub struct Settings {
    pub path: PathBuf,
    pub pad: Pad,
    /// Why the touchpad could not be found. Recording needs it.
    pub pad_problem: Option<String>,
    /// Whether `rimkey daemon` runs.
    pub running: bool,
    /// There was no config file yet.
    pub first_run: bool,
    /// Why the config file could not be read. Nothing is saved while this is set.
    pub broken: Option<String>,
    /// The text of the file when it was last read or written.
    file: Option<String>,
    pub saved: Config,
    pub draft: Config,
    pub delay_text: String,
    pub edge_texts: [EdgeText; 4],
    /// The last custom command of each Shape, for when the user comes back to it.
    pub shape_commands: Vec<String>,
    pub page: Page,
    pub zone: Zone,
    pub shape: usize,
    pub recording: Option<Recording>,
    pub question: Option<Question>,
    pub notice: Option<Notice>,
    pub closing: bool,
}

/// Text being typed. It reaches the draft only while it is valid.
#[derive(Debug, Clone)]
pub struct EdgeText {
    pub color: String,
    pub seek: String,
    /// The Buttons this edge had, in case the user comes back to a Button Row.
    buttons: Vec<Button>,
    /// The last custom command of each of them.
    pub commands: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Zones,
    Shapes,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BehaviorKind {
    Volume,
    Brightness,
    Seek,
    Buttons,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Question {
    Reset,
    ReplaceBroken,
    /// The file changed on disk after it was read.
    Overwrite,
    Close,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Notice {
    Done(String),
    Problem(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Take {
    NewShape,
    /// Replaces the Samples of this Shape.
    Again(usize),
    /// Any number of strokes, to see which Shape each one matches.
    Try,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Recording {
    pub take: Take,
    pub strokes: Vec<Vec<Point>>,
    pub stroke: Vec<Point>,
    pub idle_seconds: u8,
    pub too_short: bool,
    /// What the Overlay would say to each stroke of a test.
    pub results: Vec<Status>,
    /// What speaks against the finished Samples.
    pub warnings: Vec<String>,
}

impl Recording {
    fn new(take: Take) -> Self {
        Self {
            take,
            strokes: Vec::new(),
            stroke: Vec::new(),
            idle_seconds: 0,
            too_short: false,
            results: Vec::new(),
            warnings: Vec::new(),
        }
    }

    /// All Samples are drawn and wait for an answer. The touchpad is free again.
    pub fn is_complete(&self) -> bool {
        self.take != Take::Try && self.strokes.len() == SAMPLES
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Delay,
    Size(Side),
    Color(Side),
    Seek(Side),
    Command(Side, usize),
    ShapeName(usize),
    ShapeCommand(usize),
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub field: Field,
    pub text: String,
}

#[derive(Debug, Clone)]
pub enum Message {
    Page(Page),
    Zone(Zone),
    TriggerKey(TriggerKey),
    Delay(String),
    Enabled(bool),
    Behavior(BehaviorKind),
    Size(f32),
    Sensitivity(f32),
    Color(String),
    Seek(String),
    AddButton,
    RemoveButton(usize),
    /// Swaps a Button with the one after it.
    SwapButton(usize),
    ButtonLabel(usize, String),
    ButtonAction(usize, Action),
    Shape(usize),
    ShapeEnabled(bool),
    ShapeName(String),
    ShapeAction(Action),
    DeleteShape,
    Record(Take),
    Recorder(RecordEvent),
    Second,
    StopRecording,
    /// Takes back the last stroke.
    Undo,
    /// Starts the same recording again.
    Redo,
    Accept,
    Unfocused,
    Focused,
    Running(bool),
    CopyCommand,
    CheckTouchpad,
    Pad(Result<Pad, String>),
    Escape,
    Save,
    Revert,
    Ask(Question),
    Yes,
    No,
    Reload,
    ShowProblem,
    CloseRequested,
    FocusNext,
    FocusPrevious,
    ScrollToFocus(Option<(iced::widget::Id, f32)>),
}

impl Edge {
    fn text(&self) -> EdgeText {
        let buttons = match &self.behavior {
            Behavior::Buttons(buttons) => buttons.clone(),
            _ => vec![new_button()],
        };
        EdgeText {
            color: String::from(self.color),
            seek: match self.behavior {
                Behavior::Seek { seconds } => seconds.to_string(),
                _ => "5".into(),
            },
            commands: buttons.iter().map(|b| command_of(&b.action)).collect(),
            buttons,
        }
    }
}

fn command_of(action: &Action) -> String {
    match action {
        Action::Command { command } => command.clone(),
        _ => String::new(),
    }
}

/// `USUAL_PAD`, larger if `edges` would not fit it.
fn pad_around(edges: &Edges) -> Pad {
    let canvas = Layout::new(edges, USUAL_PAD).canvas();
    let missing = |room: f32| (MIN_CANVAS_MM - room).max(0.0).ceil();
    Pad {
        width_mm: USUAL_PAD.width_mm + missing(canvas.width()),
        height_mm: USUAL_PAD.height_mm + missing(canvas.height()),
    }
}

fn new_button() -> Button {
    Button {
        label: "New button".into(),
        action: Action::Screenshot,
    }
}

impl BehaviorKind {
    pub const ALL: [Self; 4] = [Self::Volume, Self::Brightness, Self::Seek, Self::Buttons];

    pub fn of(behavior: &Behavior) -> Self {
        match behavior {
            Behavior::Volume => Self::Volume,
            Behavior::Brightness => Self::Brightness,
            Behavior::Seek { .. } => Self::Seek,
            Behavior::Buttons(_) => Self::Buttons,
        }
    }
}

impl Settings {
    pub fn new(path: PathBuf, pad: Result<Pad, String>) -> Self {
        let (pad, pad_problem) = match pad {
            Ok(pad) => (pad, None),
            Err(problem) => (USUAL_PAD, Some(without_code(&problem).into())),
        };
        let config = Config::default();
        let mut settings = Self {
            first_run: !path.exists(),
            running: false,
            path,
            pad,
            pad_problem,
            broken: None,
            file: None,
            delay_text: String::new(),
            edge_texts: Side::ALL.map(|side| config.edges.get(side).text()),
            shape_commands: Vec::new(),
            saved: config.clone(),
            draft: config,
            page: Page::Zones,
            zone: Zone::Edge(Side::Right),
            shape: 0,
            recording: None,
            question: None,
            notice: None,
            closing: false,
        };
        settings.load();
        settings
    }

    fn text_on_disk(&self) -> Option<String> {
        fs::read_to_string(&self.path).ok()
    }

    fn load(&mut self) {
        self.file = self.text_on_disk();
        let mut loaded = Config::load(&self.path, self.pad);
        // The size of the touchpad is only a guess then, and so is a problem with it.
        if self.pad_problem.is_some()
            && loaded.is_err()
            && let Ok(config) = Config::load(&self.path, LARGEST_PAD)
        {
            self.pad = pad_around(&config.edges);
            loaded = Ok(config);
        }
        match loaded {
            Ok(config) => {
                self.broken = None;
                self.saved = config.clone();
                self.set_draft(config);
            }
            Err(error) => self.broken = Some(without_code(&error.problem).into()),
        }
    }

    fn set_draft(&mut self, config: Config) {
        self.delay_text = config.overlay_delay_ms.to_string();
        self.edge_texts = Side::ALL.map(|side| config.edges.get(side).text());
        let shapes = config.shapes.iter();
        self.shape_commands = shapes.map(|shape| command_of(&shape.action)).collect();
        self.shape = self.shape.min(config.shapes.len().saturating_sub(1));
        self.draft = config;
    }

    fn pad_checked(&mut self, pad: Result<Pad, String>) {
        match pad {
            Ok(pad) => {
                let reload = pad != self.pad && (self.broken.is_some() || !self.changed());
                self.pad = pad;
                self.pad_problem = None;
                self.notice = Some(Notice::Done("Touchpad found".into()));
                if reload {
                    self.load();
                } else if self.text_on_disk() == self.file
                    && let Ok(config) = Config::load(&self.path, pad)
                {
                    // The defaults of missing settings depend on the size.
                    self.saved = config;
                }
            }
            Err(problem) => {
                self.pad_problem = Some(without_code(&problem).into());
                self.notice = Some(Notice::Done(
                    "Checked, the touchpad is still missing".into(),
                ));
            }
        }
    }

    /// The shell commands in the touchpad problem, which are its indented lines.
    pub fn commands(&self) -> Option<String> {
        let lines = self.pad_problem.as_deref()?.lines();
        let commands: Vec<_> = lines.filter_map(|line| line.strip_prefix("  ")).collect();
        (!commands.is_empty()).then(|| commands.join("\n"))
    }

    pub fn update(&mut self, message: Message) {
        match message {
            Message::Running(running) => return self.running = running,
            Message::Pad(pad) => return self.pad_checked(pad),
            _ => {}
        }
        // While the file is broken there is no draft to change, only the choice to replace it.
        if self.broken.is_some() {
            match message {
                Message::Reload => {
                    self.notice = None;
                    self.load();
                }
                Message::Ask(question) => {
                    self.notice = None;
                    self.question = Some(question);
                }
                Message::Yes if self.question == Some(Question::ReplaceBroken) => {
                    self.question = None;
                    match Config::defaults_for(self.pad) {
                        Ok(config) => {
                            self.set_draft(config);
                            self.write();
                        }
                        Err(problem) => self.broken = Some(problem),
                    }
                }
                Message::No | Message::Escape => self.question = None,
                Message::CloseRequested => self.closing = true,
                _ => {}
            }
            return;
        }

        match message {
            Message::Recorder(event) => return self.recorded(event),
            Message::Second => return self.second_passed(),
            Message::StopRecording => {
                if let Some(recording) = self.recording.take() {
                    let text = match recording.take {
                        Take::Try => "Test ended",
                        _ => "Recording stopped, nothing changed",
                    };
                    self.notice = Some(Notice::Done(text.into()));
                }
                return;
            }
            // Without the focus Esc no longer reaches this window.
            Message::Unfocused => {
                if self.is_capturing() {
                    self.update(Message::StopRecording);
                }
                return;
            }
            Message::Undo => {
                self.question = None;
                if let Some(recording) = &mut self.recording {
                    if !recording.too_short {
                        recording.strokes.pop();
                        recording.results.pop();
                    }
                    recording.too_short = false;
                    recording.idle_seconds = 0;
                }
                return;
            }
            Message::Redo => {
                self.question = None;
                if let Some(recording) = &mut self.recording {
                    *recording = Recording::new(recording.take);
                }
                return;
            }
            Message::Accept => {
                self.question = None;
                return self.accept();
            }
            Message::CopyCommand => {
                return self.notice = Some(Notice::Done("Command copied".into()));
            }
            Message::Escape if self.recording.is_some() && self.question.is_none() => {
                return self.update(Message::StopRecording);
            }
            Message::Escape | Message::No => return self.question = None,
            Message::CloseRequested => {
                if self.is_capturing() {
                    self.recording = None;
                }
                if self.is_unsaved() {
                    self.question = Some(Question::Close);
                } else {
                    self.closing = true;
                }
                return;
            }
            Message::FocusNext
            | Message::FocusPrevious
            | Message::ScrollToFocus(_)
            | Message::Focused
            | Message::CheckTouchpad => return,
            _ => {}
        }
        // The only question during a recording is whether to close the window.
        if self.recording.is_some() && !matches!(message, Message::Yes) {
            return;
        }
        self.notice = None;
        let answered = self.question.take();
        match message {
            Message::Page(page) => self.page = page,
            Message::Zone(zone) => self.zone = zone,
            Message::TriggerKey(key) => self.draft.trigger_key = key,
            Message::Delay(text) => {
                if let Ok(ms) = number(&text, config::OVERLAY_DELAY_MS) {
                    self.draft.overlay_delay_ms = ms;
                }
                self.delay_text = text;
            }
            Message::Shape(index) => self.shape = index,
            Message::ShapeEnabled(enabled) => self.edit_shape(|shape| shape.enabled = enabled),
            Message::ShapeName(name) => self.edit_shape(|shape| shape.name = name),
            Message::ShapeAction(action) => {
                remember(&mut self.shape_commands, self.shape, &action);
                self.edit_shape(|shape| shape.action = action);
            }
            Message::DeleteShape => {
                if self.shape < self.draft.shapes.len() {
                    self.draft.shapes.remove(self.shape);
                    self.shape_commands.remove(self.shape);
                    self.shape = self.shape.min(self.draft.shapes.len().saturating_sub(1));
                }
            }
            Message::Record(take) => {
                self.page = Page::Shapes;
                self.recording = Some(Recording::new(take));
            }
            Message::Save => self.save(),
            Message::Reload => {
                self.load();
                self.notice = Some(Notice::Done("The file is read again".into()));
            }
            Message::Revert => self.set_draft(self.saved.clone()),
            Message::Ask(question) => self.question = Some(question),
            Message::Yes => match answered {
                Some(Question::Reset) => match Config::defaults_for(self.pad) {
                    Ok(config) => self.set_draft(config),
                    Err(problem) => self.notice = Some(Notice::Problem(problem)),
                },
                Some(Question::Overwrite) => self.write(),
                Some(Question::Close) => self.closing = true,
                Some(Question::ReplaceBroken) | None => {}
            },
            Message::ShowProblem => {
                if let Some(problem) = self.problems().first() {
                    self.show(problem.field);
                }
            }
            message => {
                if let Zone::Edge(side) = self.zone {
                    self.edit_edge(side, message);
                }
            }
        }
    }

    fn edit_shape(&mut self, edit: impl FnOnce(&mut Shape)) {
        if let Some(shape) = self.draft.shapes.get_mut(self.shape) {
            edit(shape);
        }
    }

    fn edit_edge(&mut self, side: Side, message: Message) {
        let edges = &mut self.draft.edges;
        let edge = match side {
            Side::Left => &mut edges.left,
            Side::Right => &mut edges.right,
            Side::Top => &mut edges.top,
            Side::Bottom => &mut edges.bottom,
        };
        let text = &mut self.edge_texts[side as usize];
        match message {
            Message::Enabled(enabled) => edge.enabled = enabled,
            Message::Size(mm) => edge.size_mm = tenths(mm),
            Message::Sensitivity(factor) => edge.sensitivity = tenths(factor),
            Message::Color(hex) => {
                if let Ok(color) = Color::try_from(hex.clone()) {
                    edge.color = color;
                }
                text.color = hex;
            }
            Message::Seek(seconds) => {
                if let Ok(seconds) = number(&seconds, config::SEEK_SECONDS) {
                    edge.behavior = Behavior::Seek { seconds };
                }
                text.seek = seconds;
            }
            Message::Behavior(kind) => {
                if kind == BehaviorKind::of(&edge.behavior) {
                    return;
                }
                if let Behavior::Buttons(buttons) = &edge.behavior {
                    text.buttons.clone_from(buttons);
                }
                edge.behavior = match kind {
                    BehaviorKind::Volume => Behavior::Volume,
                    BehaviorKind::Brightness => Behavior::Brightness,
                    BehaviorKind::Seek => {
                        let seconds = number(&text.seek, config::SEEK_SECONDS).unwrap_or(5);
                        text.seek = seconds.to_string();
                        Behavior::Seek { seconds }
                    }
                    BehaviorKind::Buttons => Behavior::Buttons(text.buttons.clone()),
                };
            }
            message => {
                if let Behavior::Buttons(buttons) = &mut edge.behavior {
                    edit_buttons(buttons, &mut text.commands, message);
                }
            }
        }
    }

    /// Whether the touchpad belongs to a recording.
    pub fn is_capturing(&self) -> bool {
        self.recording.as_ref().is_some_and(|r| !r.is_complete())
    }

    fn recorded(&mut self, event: RecordEvent) {
        // The last events of a recording can arrive after it ended.
        let Some(recording) = self.recording.as_mut().filter(|r| !r.is_complete()) else {
            return;
        };
        recording.idle_seconds = 0;
        match event {
            RecordEvent::Point(point) => {
                recording.too_short = false;
                recording.stroke.push(point);
            }
            RecordEvent::Failed(problem) => {
                self.recording = None;
                self.notice = Some(Notice::Problem(format!(
                    "Recording failed: {}",
                    without_code(&problem)
                )));
            }
            RecordEvent::Lift => {
                // Thinning shortens a stroke a little, and the file gets the thinned one.
                let stroke = thinned(std::mem::take(&mut recording.stroke));
                recording.too_short = shapes::length(&stroke) < shapes::MIN_LENGTH_MM;
                if recording.too_short {
                    return;
                }
                recording.strokes.push(stroke);
                let (stroke, shapes) = (recording.strokes.last(), &self.draft.shapes);
                if recording.take == Take::Try {
                    let matched = stroke.and_then(|stroke| shapes::recognise(stroke, shapes));
                    recording.results.push(match matched {
                        Some(shape) => Status::Ran(shape.name.clone()),
                        None => Status::ShapeUnknown,
                    });
                } else if recording.is_complete() {
                    recording.warnings = warnings(recording, shapes);
                }
            }
        }
    }

    fn accept(&mut self) {
        let Some(recording) = self.recording.take_if(|r| r.is_complete()) else {
            return;
        };
        let Ok(samples) = <[Vec<Point>; SAMPLES]>::try_from(recording.strokes) else {
            return;
        };
        let shapes = &mut self.draft.shapes;
        if let Take::Again(index) = recording.take {
            if let Some(shape) = shapes.get_mut(index) {
                shape.samples = samples;
            }
            return;
        }
        let name = (1..)
            .map(|n| format!("Shape {n}"))
            .find(|name| shapes.iter().all(|shape| shape.name != *name));
        shapes.push(Shape {
            name: name.unwrap_or_default(),
            action: Action::Screenshot,
            enabled: true,
            samples,
        });
        self.shape = shapes.len() - 1;
        self.shape_commands.push(String::new());
    }

    fn second_passed(&mut self) {
        let Some(recording) = self.recording.as_mut().filter(|r| !r.is_complete()) else {
            return;
        };
        if recording.stroke.is_empty() {
            recording.idle_seconds += 1;
        }
        if recording.idle_seconds >= IDLE_LIMIT_SECONDS {
            self.recording = None;
            let text = format!("Stopped after {IDLE_LIMIT_SECONDS} seconds without a touch");
            self.notice = Some(Notice::Done(text));
        }
    }

    pub fn changed(&self) -> bool {
        self.draft != self.saved || !self.problems().is_empty()
    }

    /// Whether closing the window would lose something.
    pub fn is_unsaved(&self) -> bool {
        self.recording.as_ref().is_some_and(Recording::is_complete) || self.changed()
    }

    fn save(&mut self) {
        if !self.changed() || !self.problems().is_empty() {
            return;
        }
        if self.text_on_disk() == self.file {
            self.write();
        } else {
            self.question = Some(Question::Overwrite);
        }
    }

    fn write(&mut self) {
        match self.draft.save(&self.path, self.pad) {
            Ok(()) => {
                self.broken = None;
                self.file = self.text_on_disk();
                self.saved = self.draft.clone();
                self.first_run = false;
                let text = match self.pad_problem {
                    Some(_) => "Saved, but the sizes are not checked against your touchpad",
                    None => "Saved",
                };
                self.notice = Some(Notice::Done(text.into()));
            }
            Err(error) => {
                self.notice = Some(Notice::Problem(format!(
                    "Not saved: {}",
                    without_code(&error.problem)
                )));
            }
        }
    }

    /// Everything that keeps the draft from being saved.
    pub fn problems(&self) -> Vec<Problem> {
        let mut problems = Vec::new();
        let mut add = |field, text: String| problems.push(Problem { field, text });
        if let Err(text) = number(&self.delay_text, config::OVERLAY_DELAY_MS) {
            add(Field::Delay, text);
        }
        for side in Side::ALL {
            let edge = self.draft.edges.get(side);
            let text = &self.edge_texts[side as usize];
            if Color::try_from(text.color.clone()).is_err() {
                add(Field::Color(side), "Write it as #rrggbb".into());
            }
            match &edge.behavior {
                Behavior::Seek { .. } => {
                    if let Err(text) = number(&text.seek, config::SEEK_SECONDS) {
                        add(Field::Seek(side), text);
                    }
                }
                Behavior::Buttons(buttons) => {
                    for (i, button) in buttons.iter().enumerate() {
                        if needs_command(&button.action) {
                            add(Field::Command(side, i), "Write a command to run".into());
                        }
                    }
                }
                Behavior::Volume | Behavior::Brightness => {}
            }
        }
        let canvas = Layout::new(&self.draft.edges, self.pad).canvas();
        for (sides, names, room) in [
            ([Side::Left, Side::Right], "Left and right", canvas.width()),
            ([Side::Top, Side::Bottom], "Top and bottom", canvas.height()),
        ] {
            if room < MIN_CANVAS_MM {
                let room = room.max(0.0);
                let text = format!(
                    "{names} together leave {room:.1} mm for the canvas, which needs {MIN_CANVAS_MM} mm"
                );
                for side in sides {
                    add(Field::Size(side), text.clone());
                }
            }
        }
        for (i, shape) in self.draft.shapes.iter().enumerate() {
            if shape.name.trim().is_empty() {
                add(Field::ShapeName(i), "Give it a name".into());
            }
            if needs_command(&shape.action) {
                add(Field::ShapeCommand(i), "Write a command to run".into());
            }
        }
        if problems.is_empty()
            && let Err(text) = self.draft.validate(self.pad)
        {
            let field = Field::Other;
            problems.push(Problem { field, text });
        }
        problems
    }

    fn show(&mut self, field: Field) {
        match field {
            Field::Delay | Field::Other => self.page = Page::Zones,
            Field::Size(side)
            | Field::Color(side)
            | Field::Seek(side)
            | Field::Command(side, _) => {
                self.page = Page::Zones;
                self.zone = Zone::Edge(side);
            }
            Field::ShapeName(index) | Field::ShapeCommand(index) => {
                self.page = Page::Shapes;
                self.shape = index;
            }
        }
    }
}

fn warnings(recording: &Recording, shapes: &[Shape]) -> Vec<String> {
    let mut warnings = Vec::new();
    if shapes::differ(&recording.strokes) {
        let text = "These three strokes differ a lot, so the shape may be hard to match";
        warnings.push(text.into());
    }
    let mut others = shapes.to_vec();
    if let Take::Again(index) = recording.take {
        others.remove(index);
    }
    let mut strokes = recording.strokes.iter();
    if let Some(shape) = strokes.find_map(|stroke| shapes::closest(stroke, &others)) {
        let name = &shape.name;
        warnings.push(format!(
            "This looks like {name}, so the two may be mixed up"
        ));
    }
    warnings
}

fn remember(commands: &mut [String], index: usize, action: &Action) {
    if let (Some(last), Action::Command { command }) = (commands.get_mut(index), action) {
        last.clone_from(command);
    }
}

/// `commands` has the last custom command of each Button.
fn edit_buttons(buttons: &mut Vec<Button>, commands: &mut Vec<String>, message: Message) {
    match message {
        Message::AddButton if buttons.len() < *BUTTON_COUNT.end() => {
            buttons.push(new_button());
            commands.push(String::new());
        }
        Message::RemoveButton(i) if buttons.len() > *BUTTON_COUNT.start() && i < buttons.len() => {
            buttons.remove(i);
            commands.remove(i);
        }
        Message::SwapButton(i) if i + 1 < buttons.len() => {
            buttons.swap(i, i + 1);
            commands.swap(i, i + 1);
        }
        Message::ButtonLabel(i, label) => {
            if let Some(button) = buttons.get_mut(i) {
                button.label = label;
            }
        }
        Message::ButtonAction(i, action) => {
            remember(commands, i, &action);
            if let Some(button) = buttons.get_mut(i) {
                button.action = action;
            }
        }
        _ => {}
    }
}

fn needs_command(action: &Action) -> bool {
    matches!(action, Action::Command { command } if command.trim().is_empty())
}

/// System errors end in a number that means nothing to the user.
fn without_code(problem: &str) -> &str {
    problem
        .split_once(" (os error")
        .map_or(problem, |(text, _)| text)
}

/// Sliders give values such as 1.1000001.
fn tenths(value: f32) -> f32 {
    (value * 10.0).round() / 10.0
}

fn number<T>(text: &str, range: std::ops::RangeInclusive<T>) -> Result<T, String>
where
    T: std::str::FromStr + PartialOrd + std::fmt::Display,
{
    text.trim()
        .parse()
        .ok()
        .filter(|value| range.contains(value))
        .ok_or_else(|| {
            let (min, max) = range.into_inner();
            format!("Write a whole number from {min} to {max}")
        })
}

/// A slow stroke can have more points than a Sample may.
fn thinned(stroke: Vec<Point>) -> Vec<Point> {
    let step = stroke.len().div_ceil(MAX_SAMPLE_POINTS - 1).max(1);
    let last = stroke.last().copied();
    let mut kept: Vec<_> = stroke.into_iter().step_by(step).collect();
    if kept.last().copied() != last {
        kept.extend(last);
    }
    kept
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    const PAD: Pad = Pad {
        width_mm: 101.0,
        height_mm: 52.0,
    };

    /// Settings over a config file of its own, removed afterwards.
    struct Rig {
        settings: Settings,
        folder: PathBuf,
    }

    impl Rig {
        fn new(name: &str) -> Self {
            Self::with_file(name, None)
        }

        fn with_file(name: &str, text: Option<&str>) -> Self {
            let id = std::process::id();
            let folder = std::env::temp_dir().join(format!("rimkey-settings-{id}-{name}"));
            fs::create_dir_all(&folder).unwrap();
            let path = folder.join("config.toml");
            if let Some(text) = text {
                fs::write(&path, text).unwrap();
            }
            let settings = Settings::new(path, Ok(PAD));
            Self { settings, folder }
        }

        fn send(&mut self, messages: impl IntoIterator<Item = Message>) -> &mut Settings {
            for message in messages {
                self.settings.update(message);
            }
            &mut self.settings
        }

        fn draw(&mut self, stroke: &[Point]) -> &mut Settings {
            let points = stroke.iter().map(|&point| RecordEvent::Point(point));
            let events: Vec<_> = points.chain([RecordEvent::Lift]).collect();
            self.send(events.into_iter().map(Message::Recorder))
        }

        fn on_disk(&self) -> Config {
            Config::load(&self.settings.path, PAD).unwrap()
        }

        fn problem(&self) -> Option<Problem> {
            self.settings.problems().into_iter().next()
        }
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.folder);
        }
    }

    const LEFT: Message = Message::Zone(Zone::Edge(Side::Left));
    const TOP: Message = Message::Zone(Zone::Edge(Side::Top));

    fn tick() -> Vec<Point> {
        shapes::tick_samples()[0].clone()
    }

    /// Three sides of a square, unlike any default Shape.
    fn cup() -> Vec<Point> {
        vec![[0.0, 0.0], [0.0, 20.0], [20.0, 20.0], [20.0, 0.0]]
    }

    #[test]
    fn edits_reach_the_file_only_on_save() {
        let mut rig = Rig::new("save");
        assert!(!rig.settings.changed());
        let settings = rig.send([
            LEFT,
            Message::Size(15.04),
            Message::Sensitivity(1.300_000_1),
            Message::Color("#102030".into()),
            Message::Behavior(BehaviorKind::Seek),
            Message::Seek("30".into()),
            Message::TriggerKey(TriggerKey::Menu),
            Message::Delay("0".into()),
        ]);
        assert!(settings.changed() && !settings.path.exists());
        settings.update(Message::Save);
        assert!(!settings.changed());
        let config = rig.on_disk();
        assert_eq!(config, rig.settings.draft);
        let left = &config.edges.left;
        assert_eq!((left.size_mm, left.sensitivity), (15.0, 1.3));
        assert_eq!(String::from(left.color), "#102030");
        assert_eq!(left.behavior, Behavior::Seek { seconds: 30 });
        assert_eq!(config.trigger_key, TriggerKey::Menu);
        assert_eq!(config.overlay_delay_ms, 0);
    }

    #[test]
    fn revert_and_reset_replace_the_draft_but_not_the_file() {
        let mut rig = Rig::new("revert");
        rig.send([Message::Delay("300".into()), Message::Save]);
        rig.send([Message::Delay("nonsense".into()), Message::DeleteShape]);
        assert!(rig.settings.changed());
        let settings = rig.send([Message::Revert]);
        assert!(!settings.changed());
        assert_eq!(settings.delay_text, "300");

        let settings = rig.send([Message::Ask(Question::Reset), Message::No]);
        assert!(!settings.changed());
        let settings = rig.send([Message::Ask(Question::Reset), Message::Yes]);
        assert_eq!(settings.draft, Config::default());
        assert!(settings.changed());
        assert_eq!(rig.on_disk().overlay_delay_ms, 300);
        // An edit in between withdraws the question.
        rig.send([Message::Revert, Message::Ask(Question::Reset), LEFT]);
        assert!(!rig.send([Message::Yes]).changed());
    }

    #[test]
    fn the_defaults_fit_a_small_touchpad() {
        let pad = Pad {
            width_mm: 32.0,
            height_mm: 22.0,
        };
        assert!(Config::default().validate(pad).is_err());
        let rig = Rig::with_file("small", Some("trigger_key = 7"));
        let path = rig.settings.path.clone();
        let mut settings = Settings::new(path.clone(), Ok(pad));
        settings.update(Message::Ask(Question::ReplaceBroken));
        settings.update(Message::Yes);
        assert_eq!(settings.broken, None);
        assert_eq!(
            Config::load(&path, pad).unwrap(),
            Config::defaults_for(pad).unwrap()
        );
        settings.update(Message::Delay("7".into()));
        settings.update(Message::Ask(Question::Reset));
        settings.update(Message::Yes);
        assert_eq!(settings.problems(), []);
        assert_eq!(settings.draft, settings.saved);
    }

    #[test]
    fn invalid_fields_are_named_and_block_saving() {
        let command = |command: &str| Action::Command {
            command: command.into(),
        };
        let cases = [
            (vec![Message::Delay("5001".into())], Field::Delay),
            (vec![Message::Delay(String::new())], Field::Delay),
            (
                vec![LEFT, Message::Color("red".into())],
                Field::Color(Side::Left),
            ),
            (
                vec![
                    LEFT,
                    Message::Behavior(BehaviorKind::Seek),
                    Message::Seek("0".into()),
                ],
                Field::Seek(Side::Left),
            ),
            (vec![LEFT, Message::Size(85.0)], Field::Size(Side::Left)),
            (
                vec![TOP, Message::ButtonAction(2, command(" "))],
                Field::Command(Side::Top, 2),
            ),
            (
                vec![Message::Shape(1), Message::ShapeName(" ".into())],
                Field::ShapeName(1),
            ),
            (
                vec![Message::Shape(2), Message::ShapeAction(command(""))],
                Field::ShapeCommand(2),
            ),
        ];
        for (i, (messages, field)) in cases.into_iter().enumerate() {
            let mut rig = Rig::new(&format!("invalid-{i}"));
            rig.send(messages);
            assert_eq!(rig.problem().map(|p| p.field), Some(field));
            let elsewhere = [Message::Page(Page::Shapes), Message::Shape(0), TOP];
            let settings = rig.send(elsewhere);
            settings.update(Message::Save);
            assert!(settings.changed() && !settings.path.exists());
            settings.update(Message::ShowProblem);
            let shown = match field {
                Field::Delay | Field::Other => settings.page == Page::Zones,
                Field::ShapeName(index) | Field::ShapeCommand(index) => {
                    settings.page == Page::Shapes && settings.shape == index
                }
                Field::Size(side)
                | Field::Color(side)
                | Field::Seek(side)
                | Field::Command(side, _) => {
                    settings.page == Page::Zones && settings.zone == Zone::Edge(side)
                }
            };
            assert!(shown, "{field:?}");
        }
    }

    #[test]
    fn buttons_can_be_added_removed_reordered_and_kept() {
        let mut rig = Rig::new("buttons");
        let labels = |settings: &Settings| match &settings.draft.edges.top.behavior {
            Behavior::Buttons(buttons) => buttons.iter().map(|b| b.label.clone()).collect(),
            _ => Vec::new(),
        };
        let settings = rig.send([
            TOP,
            Message::RemoveButton(1),
            Message::SwapButton(0),
            Message::AddButton,
            Message::ButtonLabel(4, "Next".into()),
            Message::ButtonAction(4, Action::NextTrack),
        ]);
        let expected = [
            "Mute",
            "Screenshot",
            "Mic mute",
            crate::words::EMPTY_WORKSPACE,
            "Next",
        ];
        assert_eq!(labels(settings), expected);
        let there_and_back = [BehaviorKind::Volume, BehaviorKind::Buttons];
        let settings = rig.send(there_and_back.map(Message::Behavior));
        assert_eq!(labels(settings), expected);

        let settings = rig.send((0..20).map(|_| Message::AddButton));
        assert_eq!(labels(settings).len(), 10);
        let settings = rig.send((0..20).map(|_| Message::RemoveButton(0)));
        assert_eq!(labels(settings).len(), 1);
        assert_eq!(rig.problem(), None);
    }

    #[test]
    fn three_strokes_make_a_shape_that_a_test_stroke_matches() {
        let mut rig = Rig::new("record");
        rig.send([Message::Record(Take::NewShape)]);
        rig.draw(&cup());
        let settings = rig.draw(&[[0.0, 0.0], [1.0, 0.0]]);
        let recording = settings.recording.as_ref().unwrap();
        assert!(recording.too_short && recording.strokes.len() == 1);
        // Nothing but the end of the recording can change the draft meanwhile.
        assert!(!rig.send([Message::DeleteShape, Message::Save]).changed());
        rig.draw(&cup());
        // Too early to accept.
        assert!(!rig.send([Message::Accept]).changed());
        let settings = rig.draw(&cup());
        assert!(!settings.is_capturing() && !settings.changed());
        assert!(settings.recording.as_ref().unwrap().warnings.is_empty());
        let settings = rig.send([Message::Accept]);
        assert_eq!(settings.recording, None);
        assert_eq!((settings.draft.shapes.len(), settings.shape), (4, 3));
        settings.update(Message::ShapeName("Cup".into()));

        rig.send([Message::Record(Take::Try)]);
        rig.draw(&cup());
        rig.draw(&[[0.0, 0.0], [30.0, 0.0]]);
        let settings = rig.draw(&tick());
        assert!(settings.is_capturing());
        let expected = [
            Status::Ran("Cup".into()),
            Status::ShapeUnknown,
            Status::Ran("Tick".into()),
        ];
        assert_eq!(settings.recording.as_ref().unwrap().results, expected);
        assert_eq!(rig.send([Message::Escape]).recording, None);

        rig.send([Message::Save]);
        rig.send([Message::Record(Take::Again(3))]);
        for _ in 0..3 {
            rig.draw(&tick());
        }
        let warnings = &rig.settings.recording.as_ref().unwrap().warnings;
        assert!(warnings.len() == 1 && warnings[0].contains("Tick"));
        // The old Samples stay until the new ones are accepted.
        assert!(!rig.send([Message::Unfocused]).changed());
        let settings = rig.send([Message::Accept]);
        assert_eq!(settings.draft.shapes.len(), 4);
        assert_eq!(settings.draft.shapes[3].samples[2], tick());
        settings.update(Message::Save);
        assert_eq!(rig.on_disk().shapes.len(), 4);
    }

    #[test]
    fn strokes_can_be_taken_back_and_unlike_ones_are_questioned() {
        let mut rig = Rig::new("undo");
        let strokes = |settings: &Settings| settings.recording.as_ref().unwrap().strokes.len();
        rig.send([Message::Undo, Message::Record(Take::NewShape)]);
        rig.draw(&cup());
        rig.draw(&tick());
        let settings = rig.draw(&cup());
        assert!(!settings.is_capturing());
        let warnings = settings.recording.as_ref().unwrap().warnings.clone();
        assert_eq!(warnings.len(), 2, "{warnings:?}");
        let settings = rig.send([Message::Undo, Message::Undo]);
        assert!(settings.is_capturing());
        assert_eq!(strokes(settings), 1);
        assert_eq!(strokes(rig.send([Message::Redo])), 0);
        for _ in 0..3 {
            rig.draw(&cup());
        }
        assert_eq!(rig.send([Message::Accept]).draft.shapes.len(), 4);
    }

    #[test]
    fn recording_ends_without_a_change_on_esc_idle_or_failure() {
        let mut rig = Rig::new("stop");
        let start = || Message::Record(Take::NewShape);
        rig.send([start()]);
        rig.draw(&cup());
        assert_eq!(rig.send([Message::Escape]).recording, None);
        // Events still on their way when it ended.
        rig.draw(&cup());

        rig.send([start()]);
        rig.send((0..19).map(|_| Message::Second));
        rig.draw(&cup());
        rig.send((0..19).map(|_| Message::Second));
        assert!(rig.settings.recording.is_some());
        rig.send([Message::Recorder(RecordEvent::Point([1.0, 1.0]))]);
        rig.send((0..30).map(|_| Message::Second));
        assert!(rig.settings.recording.is_some(), "a finger is on the pad");
        rig.send([Message::Recorder(RecordEvent::Lift)]);
        assert_eq!(rig.send((0..20).map(|_| Message::Second)).recording, None);

        let failed = Message::Recorder(RecordEvent::Failed("unplugged".into()));
        let settings = rig.send([start(), failed]);
        assert_eq!(settings.recording, None);
        assert!(
            matches!(&settings.notice, Some(Notice::Problem(text)) if text.contains("unplugged"))
        );
        assert!(!settings.changed());
    }

    #[test]
    fn closing_never_drops_work_without_a_question() {
        let mut rig = Rig::new("close-edits");
        rig.send([Message::Delay("300".into()), Message::Record(Take::Try)]);
        let settings = rig.send([Message::CloseRequested]);
        assert_eq!(settings.recording, None);
        assert_eq!(settings.question, Some(Question::Close));
        assert!(!settings.closing);
        assert!(rig.send([Message::Yes]).closing);

        let mut rig = Rig::new("close-samples");
        rig.send([Message::Record(Take::NewShape)]);
        for _ in 0..3 {
            rig.draw(&cup());
        }
        let settings = rig.send([Message::CloseRequested]);
        assert!(!settings.closing);
        assert_eq!(settings.question, Some(Question::Close));
        // Esc answers the question first, and the Samples stay.
        let settings = rig.send([Message::Escape]);
        assert_eq!(settings.question, None);
        assert!(settings.recording.is_some());
        rig.send([Message::CloseRequested, Message::Accept]);
        assert_eq!(rig.settings.question, None);
        assert_eq!(rig.settings.draft.shapes.len(), 4);

        let mut rig = Rig::new("close-samples-anyway");
        rig.send([Message::Record(Take::NewShape)]);
        for _ in 0..3 {
            rig.draw(&cup());
        }
        assert!(rig.send([Message::CloseRequested, Message::Yes]).closing);

        // Nothing to lose.
        let mut rig = Rig::new("close-unfinished");
        rig.send([Message::Record(Take::NewShape)]);
        rig.draw(&cup());
        assert!(rig.send([Message::CloseRequested]).closing);
    }

    #[test]
    fn a_stroke_that_is_accepted_can_be_saved() {
        // Long only by its jitter, which thinning takes away.
        let shaky = |i| [i as f32 * 0.0022, if i % 2 == 0 { 0.0 } else { 0.5 }];
        let shaky: Vec<Point> = (0..1998).map(shaky).collect();
        assert!(shapes::length(&shaky) > shapes::MIN_LENGTH_MM);
        let mut rig = Rig::new("thinned");
        rig.send([Message::Record(Take::NewShape)]);
        assert!(rig.draw(&shaky).recording.as_ref().unwrap().too_short);

        // Slow half circles, barely long enough, on the grid of a touchpad.
        for count in (1000..2500).step_by(151) {
            for tenth in 0..12 {
                let radius = (5.0 + tenth as f32 / 20.0) / std::f32::consts::PI;
                let point = |i: i32| {
                    let angle = i as f32 / count as f32 * std::f32::consts::PI;
                    [angle.cos(), angle.sin()].map(|v| (radius * v * 32.0).round() / 32.0)
                };
                let stroke: Vec<Point> = (0..count).map(point).collect();
                rig.send([Message::Escape, Message::Record(Take::NewShape)]);
                for _ in 0..3 {
                    rig.draw(&stroke);
                }
                let settings = rig.send([Message::Accept]);
                assert_eq!(settings.problems(), [], "{count} points, radius {radius}");
                rig.send([Message::Escape, Message::Revert]);
            }
        }
    }

    #[test]
    fn undo_after_a_stroke_that_was_too_short_keeps_the_good_ones() {
        let mut rig = Rig::new("undo-short");
        rig.send([Message::Record(Take::NewShape)]);
        rig.draw(&cup());
        rig.draw(&[[0.0, 0.0], [1.0, 0.0]]);
        let recording = |settings: &Settings| {
            let recording = settings.recording.as_ref().unwrap();
            (recording.strokes.len(), recording.too_short)
        };
        assert_eq!(recording(&rig.settings), (1, true));
        assert_eq!(recording(rig.send([Message::Undo])), (1, false));
        assert_eq!(recording(rig.send([Message::Undo])), (0, false));
    }

    #[test]
    fn a_file_changed_elsewhere_can_be_read_instead() {
        let mut rig = Rig::new("read-instead");
        let other = "overlay_delay_ms = 7";
        fs::write(&rig.settings.path, other).unwrap();
        rig.send([Message::Delay("300".into()), Message::Save]);
        let settings = rig.send([Message::Reload]);
        assert_eq!(settings.question, None);
        assert_eq!(settings.delay_text, "7");
        assert!(!settings.changed());
        assert_eq!(fs::read_to_string(&settings.path).unwrap(), other);
    }

    #[test]
    fn saving_without_a_touchpad_says_that_nothing_was_checked() {
        let mut rig = Rig::new("save-unchecked");
        let path = rig.settings.path.clone();
        rig.settings = Settings::new(path, Err("gone".into()));
        let settings = rig.send([Message::Delay("300".into()), Message::Save]);
        assert!(!settings.changed());
        let said = |settings: &Settings| match &settings.notice {
            Some(Notice::Done(text) | Notice::Problem(text)) => text.clone(),
            None => String::new(),
        };
        assert!(said(settings).contains("touchpad"), "{}", said(settings));

        // The touchpad turns out to be smaller, which is no change to the file.
        rig.send([LEFT, Message::Size(60.0), Message::Save]);
        rig.send([Message::Size(61.0)]);
        let small = Pad {
            width_mm: 60.0,
            ..PAD
        };
        let settings = rig.send([Message::Pad(Ok(small))]);
        assert!(!settings.problems().is_empty());
        let settings = rig.send([Message::Size(20.0), Message::Save]);
        assert_eq!((settings.question, settings.changed()), (None, false));
        assert_eq!(said(settings), "Saved");
    }

    #[test]
    fn a_slow_stroke_is_thinned_to_a_valid_sample() {
        for count in [1, 999, 1000, 1001, 1999, 5000] {
            let stroke: Vec<Point> = (0..count).map(|i| [i as f32 / 100.0, 0.0]).collect();
            let kept = thinned(stroke.clone());
            assert!(kept.len() <= MAX_SAMPLE_POINTS, "{count}");
            assert_eq!((kept[0], kept.last()), (stroke[0], stroke.last()));
        }
    }

    #[test]
    fn a_broken_file_stays_until_the_user_replaces_it() {
        let text = "trigger_key = 7";
        let mut rig = Rig::with_file("broken", Some(text));
        let file = |rig: &Rig| fs::read_to_string(&rig.settings.path).unwrap();
        assert!(rig.settings.broken.is_some());
        rig.send([
            Message::Delay("1".into()),
            Message::Save,
            Message::Yes,
            Message::Ask(Question::Reset),
            Message::Yes,
            Message::Reload,
            Message::Ask(Question::ReplaceBroken),
            Message::No,
            Message::Yes,
        ]);
        assert!(rig.settings.broken.is_some());
        assert_eq!(file(&rig), text);

        let settings = rig.send([Message::Ask(Question::ReplaceBroken), Message::Yes]);
        assert!(settings.broken.is_none() && !settings.changed());
        assert_eq!(rig.on_disk(), Config::default());

        let mut rig = Rig::with_file("corrected", Some(text));
        fs::write(&rig.settings.path, "overlay_delay_ms = 7").unwrap();
        let settings = rig.send([Message::Reload]);
        assert!(settings.broken.is_none() && !settings.changed());
        assert_eq!(settings.delay_text, "7");
    }

    #[test]
    fn a_file_changed_elsewhere_is_replaced_only_after_a_question() {
        let mut rig = Rig::new("elsewhere");
        for other in ["overlay_delay_ms = 7", "not toml"] {
            fs::write(&rig.settings.path, other).unwrap();
            let settings = rig.send([Message::Delay("300".into()), Message::Save]);
            assert_eq!(settings.question, Some(Question::Overwrite));
            assert_eq!(fs::read_to_string(&settings.path).unwrap(), other);
            rig.send([Message::No]);
        }
        rig.send([Message::Save, Message::Yes]);
        assert_eq!(rig.on_disk().overlay_delay_ms, 300);
        assert!(!rig.settings.changed());
    }

    #[test]
    fn closing_asks_only_about_unsaved_changes() {
        assert!(Rig::new("close").send([Message::CloseRequested]).closing);
        let mut rig = Rig::new("close-changed");
        let settings = rig.send([Message::DeleteShape, Message::CloseRequested]);
        assert!(!settings.closing);
        assert!(rig.send([Message::Yes]).closing);
    }

    #[test]
    fn without_a_touchpad_the_window_still_opens() {
        let settings = Settings::new("/nonexistent/rimkey.toml".into(), Err("none".into()));
        assert_eq!(
            (settings.pad.width_mm, settings.pad.height_mm),
            (100.0, 52.0)
        );
        assert!(settings.pad_problem.is_some() && settings.broken.is_none());
        assert_eq!(settings.commands(), None);
    }

    #[test]
    fn a_touchpad_found_later_is_used() {
        let problem = "Not allowed. Run\n  sudo one\n  sudo two\nthen log in again.";
        let mut rig = Rig::new("later");
        let path = rig.settings.path.clone();
        rig.settings = Settings::new(path, Err(problem.into()));
        assert!(rig.settings.first_run);
        assert_eq!(
            rig.settings.commands().as_deref(),
            Some("sudo one\nsudo two")
        );
        let settings = rig.send([Message::Pad(Err("gone".into()))]);
        assert_eq!(settings.pad_problem.as_deref(), Some("gone"));
        let settings = rig.send([Message::Pad(Ok(PAD))]);
        assert_eq!((settings.pad, &settings.pad_problem), (PAD, &None));
        // Unsaved changes survive another touchpad.
        rig.send([Message::Delay("300".into())]);
        let small = Pad {
            width_mm: 80.0,
            ..PAD
        };
        let settings = rig.send([Message::Pad(Ok(small))]);
        assert_eq!(settings.draft.overlay_delay_ms, 300);
        settings.update(Message::Save);
        assert!(!rig.settings.first_run);
    }
}
