//! The window looks like the lower half of the laptop: keys, touchpad and palm rest. The palm rest
//! has the settings of what is selected on the touchpad.

use std::mem::discriminant;
use std::ops::RangeInclusive;

use iced::alignment::Vertical;
use iced::font::Weight;
use iced::keyboard::key::Named;
use iced::theme::Palette;
use iced::widget::canvas::{self, Canvas, Frame};
use iced::widget::{
    Column, Id, Row, button, column, container, responsive, row, scrollable, slider, space, text,
    text_input, tooltip,
};
use iced::{
    Border, Color, Element, Fill, Font, Padding, Point, Rectangle, Renderer, Size, Theme, border,
    mouse,
};

use super::focus::focus;
use super::state::{
    BehaviorKind, EdgeText, Field, IDLE_LIMIT_SECONDS, Message, Notice, Problem, Question,
    Recording, SAMPLES, SIZE_STEP, Selection, Settings, Take, largest_size,
};
use super::touchpad::{place_id, touchpad};
use crate::config::{
    self, Action, BUTTON_COUNT, Behavior, Button, Edge, SENSITIVITY, Shape, TriggerKey,
};
use crate::engine::View;
use crate::geometry::{self, Layout, Side};
use crate::overlay::Status;
use crate::pad_view::{
    self, ERROR, FLAT, INK, KEY, MONO, PadView, RAISED, REST, SANS, SECONDARY, TRACK, WHITE,
    draw_fitted, draw_stroke, mix, rgb,
};
use crate::{shapes, words};

pub const DECK: Color = Color::from_rgb8(0x2b, 0x2e, 0x31);

/// The button that says no to a question.
pub const CANCEL: &str = "cancel";
pub const DELAY: &str = "delay";
pub const SCROLL: &str = "scroll";
const RECORD: &str = "Record a new shape";

const SIDE: f32 = 24.0;
/// Room for focus rings inside an area that scrolls.
const RING: f32 = 6.0;
const GAP: f32 = 20.0;
const KEY_HEIGHT: f32 = 44.0;
const KEY_GAP: f32 = 6.0;
const CONTROL_HEIGHT: f32 = 32.0;
const LINE: f32 = 16.0;
const LARGEST_WIDTH: f32 = 1280.0;
const TITLE_SIZES: [f32; 4] = [44.0, 36.0, 28.0, 22.0];
const TITLE_HEIGHT: f32 = 48.0;
const FIELDS_WIDTH: f32 = 440.0;
const FIELD_GAP: f32 = 12.0;
const LABEL_WIDTH: f32 = 64.0;
const UNIT_WIDTH: f32 = 24.0;
const TILE: Size = Size::new(132.0, 140.0);

const SWATCH_RING: f32 = 4.0;
const SWATCHES: [config::Color; 7] = [
    swatch(0xf5b83d),
    swatch(0xe0524d),
    swatch(0xe5738f),
    swatch(0x4da3ff),
    swatch(0x3fc1c9),
    swatch(0x4fd19c),
    swatch(0xc9ccd1),
];

const fn swatch(rgb: u32) -> config::Color {
    let [_, r, g, b] = rgb.to_be_bytes();
    config::Color { r, g, b }
}

pub fn theme(_: &impl Sized) -> Theme {
    Theme::custom(
        "Rimkey",
        Palette {
            background: DECK,
            text: INK,
            primary: WHITE,
            success: INK,
            warning: INK,
            danger: ERROR,
        },
    )
}

/// The controls that come first in the settings of the selected thing. Only one of them is there.
pub fn first_controls(settings: &Settings) -> Vec<Id> {
    match settings.selection {
        Selection::Edge(side) => {
            let edge = settings.draft.edges.get(side);
            let kind = BehaviorKind::of(&edge.behavior);
            vec![word_id(if edge.enabled { kind_name(kind) } else { "Off" })]
        }
        Selection::Button(..) | Selection::Shape(_) => vec![name_id(settings.selection)],
        Selection::Shapes => vec![tile_id(0), RECORD.into(), place_id(Selection::Shapes)],
        Selection::Touchpad => vec!["Check again".into()],
    }
}

/// Where a value for `field` is typed.
pub fn field_id(field: Field) -> Option<Id> {
    Some(match field {
        Field::Delay => DELAY.into(),
        Field::Size(side) => size_name(side).into(),
        Field::Sensitivity(_) => "Speed".into(),
        Field::Color(_) => "Colour".into(),
        Field::Seek(_) => "Step".into(),
        Field::Command(..) | Field::ShapeCommand(_) => "Command text".into(),
        Field::ShapeName(i) => name_id(Selection::Shape(i)),
        Field::Other => return None,
    })
}

/// How large an edge is across it.
fn size_name(side: Side) -> &'static str {
    match side.long_axis() {
        1 => "Width",
        _ => "Height",
    }
}

fn word_id(word: &str) -> Id {
    format!("word {word}").into()
}

fn name_id(selection: Selection) -> Id {
    format!("name of {selection:?}").into()
}

pub fn tile_id(shape: usize) -> Id {
    format!("tile {shape}").into()
}

fn kind_name(kind: BehaviorKind) -> &'static str {
    match kind {
        BehaviorKind::Volume => "Volume",
        BehaviorKind::Brightness => "Brightness",
        BehaviorKind::Seek => "Seek",
        BehaviorKind::Buttons => "Buttons",
    }
}

pub fn view(settings: &Settings) -> Element<'_, Message> {
    if let Some(problem) = &settings.broken {
        return broken(settings, problem);
    }
    responsive(move |window| {
        let problems = settings.problems();
        let width = (window.width - 2.0 * SIDE).min(LARGEST_WIDTH);
        let room = window.height - 3.0 * GAP - KEY_HEIGHT - CONTROL_HEIGHT - 2.0 * LINE;
        let palm_height = (room * 0.384).max(200.0);
        let pad = pad_view::pad_size(
            settings.pad,
            Size::new(width * 0.7237, (room - palm_height).max(80.0)),
        );
        let (pad, palm) = match &settings.recording {
            Some(recording) => (
                recording_pad(settings, recording, pad),
                recording_palm(recording),
            ),
            None => (touchpad(settings, pad), palm(settings, &problems, width)),
        };
        let palm = container(palm).width(width + 2.0 * RING).height(Fill);
        let deck = column![
            container(keys(settings, &problems, width)).width(width),
            space().height(GAP),
            pad,
            space().height(GAP - RING),
            palm,
            space().height(LINE - RING),
            container(footer(settings, &problems)).width(width),
        ]
        .align_x(iced::Alignment::Center);
        container(deck)
            .padding(Padding::ZERO.top(GAP).bottom(LINE))
            .center_x(Fill)
            .height(Fill)
            .into()
    })
    .into()
}

fn keys<'a>(settings: &'a Settings, problems: &[Problem], width: f32) -> Element<'a, Message> {
    const LEFT: [(TriggerKey, f32); 3] = [
        (TriggerKey::LeftCtrl, 72.0),
        (TriggerKey::LeftSuper, 60.0),
        (TriggerKey::LeftAlt, 56.0),
    ];
    const RIGHT: [(TriggerKey, f32); 4] = [
        (TriggerKey::RightAlt, 56.0),
        (TriggerKey::RightSuper, 60.0),
        (TriggerKey::Menu, 60.0),
        (TriggerKey::RightCtrl, 72.0),
    ];
    const FN_WIDTH: f32 = 48.0;
    let scale = (width / 912.0).clamp(0.8, 1.2);
    let idle = settings.recording.is_none();
    let key = |(key, width): (TriggerKey, f32)| {
        let chosen = settings.draft.trigger_key == key;
        let message = idle.then_some(Message::TriggerKey(key));
        let face = button(cap(key_name(key), chosen))
            .width(width * scale)
            .height(KEY_HEIGHT)
            .padding(0)
            .style(move |_, status| match (chosen, status) {
                (true, _) => flat(WHITE, KEY),
                (false, button::Status::Hovered | button::Status::Pressed) => flat(RAISED, INK),
                (false, _) => flat(KEY, INK),
            });
        press(format!("{key:?}"), face, message)
    };
    let dead = container(cap("Fn", false).color(SECONDARY))
        .width(FN_WIDTH * scale)
        .height(KEY_HEIGHT)
        .style(|_| filled(FLAT));
    let [ctrl, rest @ ..] = LEFT.map(key);
    let taken: f32 = LEFT.iter().chain(&RIGHT).map(|(_, width)| width).sum();
    let space_bar = width - (taken + FN_WIDTH) * scale - 8.0 * KEY_GAP;
    Row::with_children([ctrl, dead.into()].into_iter().chain(rest))
        .push(space_key(settings, problems, space_bar))
        .extend(RIGHT.map(key))
        .spacing(KEY_GAP)
        .into()
}

fn cap(name: &str, chosen: bool) -> text::Text<'_> {
    text(name)
        .size(13)
        .font(if chosen { medium() } else { SANS })
        .wrapping(text::Wrapping::None)
        .center()
        .width(Fill)
        .height(Fill)
}

fn space_key<'a>(settings: &'a Settings, problems: &[Problem], width: f32) -> Element<'a, Message> {
    const INPUT: f32 = 52.0;
    let error = error_of(problems, Field::Delay);
    let is_wrong = error.is_some();
    let key = settings.draft.trigger_key;
    let hold = match key {
        TriggerKey::LeftAlt | TriggerKey::LeftCtrl | TriggerKey::LeftSuper => {
            format!("Hold Left {}", key_name(key))
        }
        TriggerKey::RightAlt | TriggerKey::RightCtrl | TriggerKey::RightSuper => {
            format!("Hold Right {}", key_name(key))
        }
        TriggerKey::Menu => "Hold Menu".into(),
    };
    let choices = match error {
        Some(error) => {
            let (from, to) = config::OVERLAY_DELAY_MS.into_inner();
            vec![error, format!("Write {from} to {to}")]
        }
        None => vec![
            format!("{hold} and touch the pad. The Overlay shows after"),
            format!("{hold} and touch the pad. Overlay after"),
            format!("{hold}. Overlay after"),
        ],
    };
    let room = width - INPUT - 60.0;
    let fits = |hint: &&String| pad_view::text_width(hint, 13.0, SANS) <= room;
    let hint = choices.iter().find(fits).or(choices.last());
    let field = input("", &settings.delay_text, is_wrong, Message::Delay)
        .id(DELAY)
        .font(MONO)
        .align_x(iced::alignment::Horizontal::Center)
        .width(INPUT)
        .on_input_maybe(settings.recording.is_none().then_some(Message::Delay));
    let field = with_tip(field, "Touch sooner for a compact readout");
    let line = row![
        note(
            hint.cloned().unwrap_or_default(),
            if is_wrong { ERROR } else { SECONDARY }
        ),
        field,
        note("ms", SECONDARY),
    ]
    .spacing(8)
    .align_y(Vertical::Center);
    container(line)
        .center_x(width)
        .center_y(KEY_HEIGHT)
        .style(|_| filled(FLAT))
        .into()
}

fn palm<'a>(settings: &'a Settings, problems: &[Problem], width: f32) -> Element<'a, Message> {
    match settings.selection {
        Selection::Edge(side) => edge_palm(settings, side, problems, width),
        Selection::Button(side, i) => button_palm(settings, side, i, problems, width),
        Selection::Shapes => shapes_palm(settings),
        Selection::Shape(i) => shape_palm(settings, i, problems, width),
        Selection::Touchpad => scroll(padded(touchpad_problem(settings))),
    }
}

/// The selected thing on the left, what it does on the right. `heading` has the room for a focus
/// ring on its left.
fn halves<'a>(
    width: f32,
    heading: impl Into<Element<'a, Message>>,
    left: impl Into<Element<'a, Message>>,
    right: impl Into<Element<'a, Message>>,
) -> Element<'a, Message> {
    let left = container(left).padding(Padding::ZERO.left(RING));
    let halves = row![
        column![heading.into(), left]
            .width(left_width(width) + RING)
            .spacing(8),
        container(right).width(Fill)
    ];
    let halves = container(halves.spacing(width * 0.044));
    scroll(halves.padding(Padding::ZERO.top(RING).bottom(RING).right(RING)))
}

fn left_width(width: f32) -> f32 {
    (width * 0.377).clamp(312.0, 420.0)
}

fn scroll<'a>(content: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    let bar = scrollable::Scrollbar::new()
        .width(6)
        .scroller_width(6)
        .margin(0);
    scrollable(content)
        .id(SCROLL)
        .direction(scrollable::Direction::Vertical(bar))
        .width(Fill)
        .height(Fill)
        .style(|theme, status| {
            let mut style = scrollable::default(theme, status);
            style.vertical_rail.background = None;
            style.vertical_rail.scroller.background = TRACK.into();
            style.vertical_rail.scroller.border = border::rounded(3);
            style
        })
        .into()
}

fn padded<'a>(content: impl Into<Element<'a, Message>>) -> container::Container<'a, Message> {
    container(content).padding(RING)
}

fn title<'a>(content: impl text::IntoFragment<'a>, size: f32) -> Element<'a, Message> {
    text(content)
        .size(size)
        .font(medium())
        .line_height(text::LineHeight::Absolute(TITLE_HEIGHT.into()))
        .into()
}

/// The name is the title, and typing changes it.
fn name_field<'a>(
    of: Selection,
    name: &'a str,
    wrong: bool,
    width: f32,
    message: impl Fn(String) -> Message + 'a,
) -> Element<'a, Message> {
    let fits = |size: &f32| pad_view::text_width(name, *size, medium()) < left_width(width) - 8.0;
    let size = TITLE_SIZES.into_iter().find(fits);
    text_input("Name", name)
        .id(name_id(of))
        .on_input(message)
        .size(size.unwrap_or(TITLE_SIZES[TITLE_SIZES.len() - 1]))
        .font(medium())
        .line_height(text::LineHeight::Absolute(TITLE_HEIGHT.into()))
        .padding([0.0, RING])
        .style(move |_, status| {
            let focused = matches!(status, text_input::Status::Focused { .. });
            let color = if wrong { ERROR } else { WHITE };
            input_style(Color::TRANSPARENT, color, focused || wrong)
        })
        .into()
}

fn edge_palm<'a>(
    settings: &'a Settings,
    side: Side,
    problems: &[Problem],
    width: f32,
) -> Element<'a, Message> {
    let edge = settings.draft.edges.get(side);
    let texts = &settings.edge_texts[side as usize];
    let kind = BehaviorKind::of(&edge.behavior);
    let mut words: Vec<_> = BehaviorKind::ALL
        .map(|option| {
            let chosen = edge.enabled && option == kind;
            word(kind_name(option), chosen, Message::Behavior(option))
        })
        .into();
    words.push(word("Off", !edge.enabled, Message::Enabled(false)));
    let hint = match (edge.enabled, kind) {
        (false, _) => Some(
            "Slides do nothing here. The canvas reaches to the rim, so you can draw shapes here too",
        ),
        (true, BehaviorKind::Buttons) => Some("Click a button on the pad to change it"),
        _ => None,
    };
    let heading =
        container(title(side_name(side), TITLE_SIZES[0])).padding(Padding::ZERO.left(RING));
    let left = column![Row::with_children(words).spacing(14)]
        .push(hint.map(|hint| note(hint, SECONDARY)))
        .spacing(10);

    let of_this_edge = |problem: &Problem| {
        [
            Field::Size(side),
            Field::Sensitivity(side),
            Field::Color(side),
            Field::Seek(side),
        ]
        .contains(&problem.field)
    };
    if !edge.enabled && !problems.iter().any(of_this_edge) {
        return halves(width, heading, left, space());
    }
    let smallest = *config::EDGE_SIZE_MM.start();
    let largest = largest_size(&settings.draft.edges, side, settings.pad);
    let size_error = error_of(problems, Field::Size(side));
    let mut fields = column![slider_field(
        size_name(side),
        smallest..=largest,
        (edge.size_mm, &texts.size, size_error.is_some()),
        "mm",
        SIZE_STEP,
        (Message::Size, Message::SizeText),
    )]
    .push(field_error(size_error))
    .spacing(FIELD_GAP);
    let error = error_of(problems, Field::Sensitivity(side));
    if kind != BehaviorKind::Buttons || error.is_some() {
        fields = fields
            .push(slider_field(
                "Speed",
                SENSITIVITY,
                (edge.sensitivity, &texts.sensitivity, error.is_some()),
                "x",
                0.1,
                (Message::Sensitivity, Message::SensitivityText),
            ))
            .push(field_error(error));
    }
    if kind == BehaviorKind::Seek {
        let error = error_of(problems, Field::Seek(side));
        let number = number_input("Step", &texts.seek, error.is_some(), Message::Seek);
        fields = fields
            .push(field(
                "Step",
                row![space::horizontal(), number, unit("s")].align_y(Vertical::Center),
            ))
            .push(field_error(error));
    }
    let error = error_of(problems, Field::Color(side));
    fields = fields.push(color_field(edge, texts, error));
    halves(width, heading, left, fields.max_width(FIELDS_WIDTH))
}

fn color_field<'a>(
    edge: &Edge,
    texts: &'a EdgeText,
    error: Option<String>,
) -> Element<'a, Message> {
    let current = edge.color;
    let swatches = SWATCHES.map(|color| {
        let message = Message::Color(color.into());
        let press = message.clone();
        let face = button(space().width(Fill).height(Fill))
            .width(26)
            .height(26)
            .on_press(message)
            .style(move |_, _| flat(rgb(color), INK));
        let ring = if color == current {
            WHITE
        } else {
            Color::TRANSPARENT
        };
        let face = container(face).padding(SWATCH_RING).style(move |_| {
            container::Style::default().border(border::rounded(8).width(2).color(ring))
        });
        focus(format!("{color:?}"), face, move |key| {
            pressed(key).then(|| press.clone())
        })
    });
    let input = input("#rrggbb", &texts.color, error.is_some(), Message::Color)
        .id("Colour")
        .font(MONO)
        .width(96);
    // The first colour lines up with the sliders, and its ring goes beyond them.
    let name = line("Colour")
        .color(SECONDARY)
        .width(LABEL_WIDTH - SWATCH_RING);
    column![
        row![
            name,
            Row::with_children(swatches),
            space::horizontal(),
            input
        ]
        .height(CONTROL_HEIGHT)
        .align_y(Vertical::Center)
    ]
    .push(field_error(error))
    .spacing(FIELD_GAP)
    .into()
}

fn button_palm<'a>(
    settings: &'a Settings,
    side: Side,
    i: usize,
    problems: &[Problem],
    width: f32,
) -> Element<'a, Message> {
    let Behavior::Buttons(buttons) = &settings.draft.edges.get(side).behavior else {
        return space().into();
    };
    let Some(Button { label, action }) = buttons.get(i) else {
        return space().into();
    };
    let count = buttons.len();
    let when = |possible: bool, message| possible.then_some(message);
    let (back, forth) = match side.long_axis() {
        0 => (Arrow::Left, Arrow::Right),
        _ => (Arrow::Up, Arrow::Down),
    };
    let controls = row![
        arrow_button(back, when(i > 0, Message::SwapButton(i.wrapping_sub(1)))),
        arrow_button(forth, when(i + 1 < count, Message::SwapButton(i))),
        action_button(
            "Add",
            Tone::Quiet,
            when(count < *BUTTON_COUNT.end(), Message::AddButton)
        ),
        action_button(
            "Remove",
            Tone::Quiet,
            when(count > *BUTTON_COUNT.start(), Message::RemoveButton(i))
        ),
        space().width(4),
        link("Whole edge", Selection::Edge(side)),
    ]
    .spacing(4)
    .align_y(Vertical::Center);
    let place = format!(
        "Button {} of {count} on the {}. Type to rename",
        i + 1,
        side_name(side).to_lowercase()
    );
    let name = name_field(settings.selection, label, false, width, move |label| {
        Message::ButtonLabel(i, label)
    });
    let left = column![note(place, SECONDARY), space().height(4), controls,].spacing(8);
    let command = settings.edge_texts[side as usize].commands.get(i);
    let error = error_of(problems, Field::Command(side, i));
    let right = action_field(action, command, error, move |action| {
        Message::ButtonAction(i, action)
    });
    halves(width, name, left, right)
}

/// Every Action as a word. The last custom command comes back with its word.
fn action_field<'a>(
    current: &Action,
    command: Option<&String>,
    error: Option<String>,
    message: impl Fn(Action) -> Message + Clone + 'a,
) -> Element<'a, Message> {
    let actions = [
        Action::PlayPause,
        Action::NextTrack,
        Action::PreviousTrack,
        Action::Mute,
        Action::MicMute,
        Action::Screenshot,
        Action::Launcher,
        Action::LockScreen,
        Action::EmptyWorkspace,
        Action::Command {
            command: command.cloned().unwrap_or_default(),
        },
    ];
    let words = actions.map(|action| {
        let chosen = discriminant(&action) == discriminant(current);
        word(action_name(&action), chosen, message(action))
    });
    let words = Row::with_children(words)
        .spacing(20)
        .wrap()
        .vertical_spacing(4);
    let field = if let Action::Command { command } = current {
        let field = input("Shell command", command, error.is_some(), move |command| {
            message(Action::Command { command })
        });
        Some(field.id("Command text").font(MONO))
    } else {
        None
    };
    column![words]
        .push(field)
        .push(error.map(|error| note(error, ERROR)))
        .spacing(8)
        .into()
}

fn shapes_palm(settings: &Settings) -> Element<'_, Message> {
    let shapes = &settings.draft.shapes;
    let canvas = Layout::new(&settings.draft.edges, settings.pad).canvas();
    let about = if settings.pad_problem.is_some() {
        "Recording and testing need the touchpad, which is missing".into()
    } else {
        format!(
            "Draw one on the canvas, now {:.0} x {:.0} mm, to run its action",
            canvas.width().max(0.0),
            canvas.height().max(0.0)
        )
    };
    let record = |take| {
        let possible = settings.pad_problem.is_none() && (take != Take::Try || !shapes.is_empty());
        possible.then_some(Message::Record(take))
    };
    let tip = "Takes the touchpad away from the pointer until you finish or press Esc";
    let head = row![
        title("Shapes", TITLE_SIZES[0]),
        container(note(about, SECONDARY))
            .padding(Padding::ZERO.left(8))
            .width(Fill),
        with_tip(
            action_button("Test shapes", Tone::Quiet, record(Take::Try)),
            tip
        ),
        with_tip(
            action_button(RECORD, Tone::Quiet, record(Take::NewShape)),
            tip
        ),
    ]
    .spacing(8)
    .align_y(Vertical::Center);
    let list: Element<'_, Message> = if shapes.is_empty() {
        let tips = [
            "No shapes yet. Record one, then draw it on the canvas to run an action.".into(),
            "Draw it in one stroke, without lifting your finger.".into(),
            format!("Make it at least {} mm long.", shapes::MIN_LENGTH_MM),
            "The direction does not matter.".into(),
        ];
        let tips = tips.map(|tip| note(tip, SECONDARY));
        scroll(padded(Column::with_children(tips).spacing(8)))
    } else {
        let tiles = shapes.iter().enumerate();
        let tiles = tiles.map(|(i, shape)| shape_tile(shape, i));
        let tiles = Row::with_children(tiles).spacing(12).wrap();
        scroll(padded(tiles.vertical_spacing(12)))
    };
    column![padded(head), list].into()
}

fn shape_tile<'a>(shape: &'a Shape, index: usize) -> Element<'a, Message> {
    let (ink, action) = if shape.enabled {
        (INK, action_name(&shape.action))
    } else {
        (SECONDARY, "Off")
    };
    let name = pad_view::shorten(&shape.name, 13.0, medium(), TILE.width - 24.0);
    let face = column![
        drawing(&shape.samples[0], ink)
            .width(Fill)
            .height(TILE.height - 24.0 - 8.0 - 2.0 * LINE),
        space().height(8),
        line(name).font(medium()).color(ink),
        line(action).color(SECONDARY),
    ];
    let tile = button(face)
        .width(TILE.width)
        .height(TILE.height)
        .padding(12)
        .on_press(Message::Select(Selection::Shape(index)))
        .style(|_, status| match status {
            button::Status::Hovered | button::Status::Pressed => flat(mix(REST, DECK, 0.4), INK),
            _ => flat(REST, INK),
        });
    focus(tile_id(index), tile, move |key| {
        pressed(key).then_some(Message::Open(Selection::Shape(index)))
    })
}

fn shape_palm<'a>(
    settings: &'a Settings,
    i: usize,
    problems: &[Problem],
    width: f32,
) -> Element<'a, Message> {
    let Some(shape) = settings.draft.shapes.get(i) else {
        return space().into();
    };
    let name_error = error_of(problems, Field::ShapeName(i));
    let place = match &name_error {
        Some(error) => note(error.clone(), ERROR),
        None => {
            let count = settings.draft.shapes.len();
            note(
                format!("Shape {} of {count}. Type to rename", i + 1),
                SECONDARY,
            )
        }
    };
    let can_record = settings.pad_problem.is_none();
    let again = can_record.then_some(Message::Record(Take::Again(i)));
    let (switch, turned) = if shape.enabled {
        ("Turn off", false)
    } else {
        ("Turn on", true)
    };
    let controls = row![
        action_button("Record again", Tone::Quiet, again),
        action_button(switch, Tone::Quiet, Some(Message::ShapeEnabled(turned))),
        action_button("Remove", Tone::Quiet, Some(Message::DeleteShape)),
    ]
    .spacing(4);
    let samples = shape.samples.iter().map(|sample| sample_slot(sample, INK));
    let name = name_field(
        settings.selection,
        &shape.name,
        name_error.is_some(),
        width,
        Message::ShapeName,
    );
    let left = column![
        row![
            container(place).width(Fill),
            link("All shapes", Selection::Shapes)
        ]
        .align_y(Vertical::Center),
        controls,
        Row::with_children(samples).spacing(8),
    ]
    .spacing(8);
    let command = settings.shape_commands.get(i);
    let error = error_of(problems, Field::ShapeCommand(i));
    let right = action_field(&shape.action, command, error, Message::ShapeAction);
    halves(width, name, left, right)
}

fn recording_pad<'a>(
    settings: &'a Settings,
    recording: &'a Recording,
    size: Size,
) -> Element<'a, Message> {
    let picture = PadView {
        config: &settings.draft,
        layout: Layout::new(&settings.draft.edges, settings.pad),
        view: View {
            touch: recording.stroke.last().copied(),
            stroke: recording.stroke.clone(),
            ..View::default()
        },
        status: recording.results.last(),
        failure: recording.too_short.then_some("Too short, draw it larger"),
        hint: if recording.is_complete() {
            "The touchpad moves the pointer again"
        } else {
            "Draw on the touchpad"
        },
        selected: None,
        ghost: true,
    };
    Canvas::new(picture)
        .width(size.width)
        .height(size.height)
        .into()
}

fn recording_palm(recording: &Recording) -> Element<'_, Message> {
    let (left, right) = if recording.is_complete() {
        review(recording)
    } else {
        capture(recording)
    };
    let halves = row![container(left).width(Fill), container(right).width(Fill)];
    scroll(padded(halves.spacing(40)))
}

fn capture(recording: &Recording) -> (Element<'_, Message>, Element<'_, Message>) {
    let is_try = recording.take == Take::Try;
    let left_seconds = IDLE_LIMIT_SECONDS - recording.idle_seconds;
    let seconds = if left_seconds == 1 {
        "second"
    } else {
        "seconds"
    };
    let (heading, how, keys, stop, drawn) = if is_try {
        (
            "Draw to test".into(),
            "Every stroke is a new test, as many as you like.",
            "Esc to stop.",
            "Stop",
            test_results(recording),
        )
    } else {
        (
            format!("Draw it, {} of {SAMPLES}", recording.strokes.len() + 1),
            "Draw the same shape three times, each in one stroke.",
            "Esc to cancel, Backspace to undo.",
            "Cancel",
            sample_slots(recording),
        )
    };
    let left = column![
        title(heading, TITLE_SIZES[0]),
        note("The touchpad does not move the pointer now.", INK),
        note(how, SECONDARY),
        note(
            format!("{keys} Stops in {left_seconds} {seconds} without a touch."),
            SECONDARY
        ),
        space().height(4),
        action_button(stop, Tone::Quiet, Some(Message::StopRecording)),
    ]
    .spacing(6);
    (left.into(), column![space().height(4), drawn].into())
}

/// The newest result is first.
fn test_results(recording: &Recording) -> Element<'_, Message> {
    let results = recording.strokes.iter().zip(&recording.results).rev();
    let tiles = results.take(4).map(|(stroke, result)| {
        let (name, color) = match result {
            Status::Ran(name) => (name.as_str(), INK),
            _ => (pad_view::NO_MATCH, SECONDARY),
        };
        let name = pad_view::shorten(name, 13.0, SANS, 80.0);
        column![
            container(drawing(stroke, color).width(80).height(64)).style(|_| filled(KEY)),
            line(name).color(color).width(80),
        ]
        .spacing(6)
        .into()
    });
    Row::with_children(tiles).spacing(8).into()
}

fn sample_slots(recording: &Recording) -> Element<'_, Message> {
    let slots = (0..SAMPLES).map(|i| match recording.strokes.get(i) {
        Some(stroke) => sample_slot(stroke, INK),
        None if i == recording.strokes.len() => sample_slot(&recording.stroke, INK),
        None => sample_slot(&[], INK),
    });
    Row::with_children(slots).spacing(8).into()
}

fn review(recording: &Recording) -> (Element<'_, Message>, Element<'_, Message>) {
    let verdict = if recording.warnings.is_empty() {
        column![note(
            "They are alike and unlike your other shapes.",
            SECONDARY
        )]
    } else {
        let warnings = recording.warnings.iter();
        Column::with_children(warnings.map(|text| note(text.as_str(), INK)))
    };
    let left = column![
        title("Use these samples?", 36.0),
        verdict.spacing(4),
        note(
            "Enter to use them, Backspace to draw the last one again, Esc to cancel.",
            SECONDARY
        ),
        space().height(4),
        row![
            action_button("Use these", Tone::Main, Some(Message::Accept)),
            action_button("Record again", Tone::Quiet, Some(Message::Redo)),
            action_button("Cancel", Tone::Quiet, Some(Message::StopRecording)),
        ]
        .spacing(8),
    ]
    .spacing(6);
    let right = column![space().height(4), sample_slots(recording)];
    (left.into(), right.into())
}

fn sample_slot(points: &[geometry::Point], color: Color) -> Element<'_, Message> {
    container(drawing(points, color).width(Fill).height(56))
        .width(Fill)
        .style(|_| filled(KEY))
        .into()
}

fn touchpad_problem(settings: &Settings) -> Element<'_, Message> {
    let lines = settings.pad_problem.iter().flat_map(|problem| {
        problem.lines().map(|line| {
            let is_command = line.starts_with("  ");
            text(line.trim())
                .size(13)
                .font(if is_command { MONO } else { SANS })
                .wrapping(text::Wrapping::WordOrGlyph)
                .into()
        })
    });
    let until_then = format!(
        "Until then Rimkey assumes a {:.0} x {:.0} mm touchpad. Shapes cannot be recorded and sizes cannot be checked.",
        settings.pad.width_mm, settings.pad.height_mm
    );
    let copy = settings
        .commands()
        .map(|_| action_button("Copy command", Tone::Quiet, Some(Message::CopyCommand)));
    // Whoever is in this group reads every key, so the way back belongs next to the way in.
    let is_group = |commands: &String| commands.contains(" input ");
    let warning = settings.commands().filter(is_group).map(|_| {
        note(
            "In this group, every program you run can read all your keys.\nTo undo it, run sudo gpasswd -d $USER input, delete /etc/udev/rules.d/60-rimkey.rules and log out.",
            INK,
        )
    });
    let check = action_button("Check again", Tone::Quiet, Some(Message::CheckTouchpad));
    let head = row![title("No touchpad", TITLE_SIZES[0]), space::horizontal()]
        .push(copy)
        .push(check)
        .spacing(8)
        .align_y(Vertical::Center);
    column![head, Column::with_children(lines).spacing(4),]
        .push(warning)
        .push(note(until_then, SECONDARY))
        .spacing(8)
        .into()
}

fn footer<'a>(settings: &'a Settings, problems: &[Problem]) -> Element<'a, Message> {
    let name = text("Rimkey")
        .size(13)
        .font(medium())
        .wrapping(text::Wrapping::None);
    let answers = if let Some(question) = settings.question {
        let (ask, yes) = match question {
            Question::Reset => (
                "Reset everything, including your buttons and shapes? You can revert until you save.",
                "Reset to defaults",
            ),
            Question::Overwrite => (
                "The config file changed after this window read it. Replace it, or read it and lose the changes made here?",
                "Replace the file",
            ),
            _ => ("Close without saving your changes?", "Discard changes"),
        };
        let read = (question == Question::Overwrite)
            .then(|| action_button("Read the file", Tone::Quiet, Some(Message::Reload)));
        row![container(note(ask, INK)).width(Fill), cancel_button()]
            .push(read)
            .push(action_button(yes, Tone::Main, Some(Message::Yes)))
            .spacing(8)
    } else {
        let idle = settings.recording.is_none();
        let changed = idle && settings.changed();
        let missing =
            (idle && settings.pad_problem.is_some() && settings.selection != Selection::Touchpad)
                .then(|| {
                    let message = Some(Message::Select(Selection::Touchpad));
                    action_button("No touchpad", Tone::Quiet, message)
                });
        let show = (!problems.is_empty())
            .then(|| action_button("Show", Tone::Quiet, Some(Message::ShowProblem)));
        let reset = idle.then_some(Message::Ask(Question::Reset));
        let save = problems.is_empty().then_some(Message::Save);
        let revert = changed.then(|| action_button("Revert", Tone::Quiet, Some(Message::Revert)));
        // Each has a place of its own, or the focus would move on when one before it goes.
        row![
            container(name).padding(Padding::ZERO.right(12)),
            status(settings, problems),
            slot(show),
            slot(missing),
            container(action_button("Reset to defaults", Tone::Bare, reset))
                .padding(Padding::ZERO.left(22).right(if changed { 14 } else { 0 })),
            slot(revert),
            slot(changed.then(|| action_button("Save", Tone::Main, save))),
        ]
    };
    answers.align_y(Vertical::Center).into()
}

fn slot(control: Option<Element<'_, Message>>) -> Element<'_, Message> {
    match control {
        Some(control) => container(control).padding(Padding::ZERO.left(8)).into(),
        None => space().into(),
    }
}

/// Whether the daemon runs, and what there is to say about the changes.
fn status<'a>(settings: &'a Settings, problems: &[Problem]) -> Element<'a, Message> {
    let news = match (problems.first(), &settings.notice) {
        (Some(problem), _) => {
            let problem = format!("Cannot save: {}", describe(settings, problem));
            Some(note(problem, ERROR))
        }
        (None, Some(notice)) => Some(notice_text(notice)),
        (None, None) => None,
    };
    let mut daemon = if settings.running {
        "Running".into()
    } else {
        format!("Not running. To start it, {}", words::START_RIMKEY)
    };
    if news.is_none() && settings.is_unsaved() {
        daemon += if settings.running {
            ", changes not saved"
        } else {
            ". Changes not saved"
        };
    }
    let daemon = (news.is_none() || !settings.running).then(|| note(daemon, SECONDARY));
    column![].push(daemon).push(news).width(Fill).into()
}

fn notice_text(notice: &Notice) -> Element<'_, Message> {
    match notice {
        Notice::Problem(problem) => note(problem, ERROR),
        Notice::Done(done) => note(done, INK),
    }
}

fn describe(settings: &Settings, problem: &Problem) -> String {
    let edge = |side, what| format!("{} {what}", side_name(side));
    let shape = |i: usize| match settings.draft.shapes.get(i) {
        Some(shape) if !shape.name.trim().is_empty() => {
            pad_view::shorten(&shape.name, 13.0, SANS, 200.0)
        }
        _ => format!("Shape number {}", i + 1),
    };
    let place = match problem.field {
        Field::Delay => "Delay".into(),
        Field::Size(side) => edge(side, "size"),
        Field::Sensitivity(side) => edge(side, "speed"),
        Field::Color(side) => edge(side, "colour"),
        Field::Seek(side) => edge(side, "step"),
        Field::Command(side, i) => edge(side, &format!("button {}", i + 1)),
        Field::ShapeName(i) | Field::ShapeCommand(i) => shape(i),
        Field::Other => return problem.text.clone(),
    };
    let (first, rest) = problem.text.split_at(1);
    format!("{place}, {}{rest}", first.to_lowercase())
}

fn broken<'a>(settings: &'a Settings, problem: &'a str) -> Element<'a, Message> {
    let choices = if settings.question == Some(Question::ReplaceBroken) {
        column![
            note("This deletes what is in the file now", INK),
            row![
                cancel_button(),
                action_button("Replace the file", Tone::Main, Some(Message::Yes)),
            ]
            .spacing(8),
        ]
    } else {
        column![
            note(
                "Correct the file and read it again, or replace it with the defaults",
                INK
            ),
            row![
                action_button("Read it again", Tone::Quiet, Some(Message::Reload)),
                action_button(
                    "Replace with defaults",
                    Tone::Quiet,
                    Some(Message::Ask(Question::ReplaceBroken))
                ),
            ]
            .spacing(8),
        ]
    };
    let error = text(problem)
        .size(13)
        .font(MONO)
        .color(ERROR)
        .width(Fill)
        .wrapping(text::Wrapping::WordOrGlyph);
    let error = container(scrollable(container(error).padding(16)))
        .max_height(300)
        .style(|_| filled(KEY));
    let path = text(settings.path.display().to_string())
        .size(13)
        .font(MONO)
        .color(SECONDARY)
        .wrapping(text::Wrapping::WordOrGlyph);
    let missing = settings
        .pad_problem
        .is_some()
        .then(|| column![space().height(16), touchpad_problem(settings)]);
    let page = column![
        title("Rimkey cannot read its config file", 36.0),
        path,
        error,
        choices.spacing(12),
    ]
    .push(settings.notice.as_ref().map(notice_text))
    .push(missing)
    .spacing(16)
    .max_width(720);
    scroll(container(page).padding(34).center_x(Fill))
}

/// A stroke made as large as fits.
struct Drawing<'a> {
    points: &'a [geometry::Point],
    color: Color,
}

fn drawing(points: &[geometry::Point], color: Color) -> Canvas<Drawing<'_>, Message> {
    Canvas::new(Drawing { points, color })
}

impl canvas::Program<Message> for Drawing<'_> {
    type State = ();

    fn draw(
        &self,
        _: &(),
        renderer: &Renderer,
        _: &Theme,
        bounds: Rectangle,
        _: mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        let room = Size::new(bounds.width - 20.0, bounds.height - 20.0);
        let line = (room.height * 0.065).clamp(2.0, 5.0);
        let center = frame.center();
        draw_fitted(&mut frame, self.points, center, room, line, self.color);
        vec![frame.into_geometry()]
    }
}

#[derive(Debug, Clone, Copy)]
enum Arrow {
    Left,
    Right,
    Up,
    Down,
}

struct Icon {
    arrow: Arrow,
    color: Color,
}

impl canvas::Program<Message> for Icon {
    type State = ();

    fn draw(
        &self,
        _: &(),
        renderer: &Renderer,
        _: &Theme,
        bounds: Rectangle,
        _: mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        let center = frame.center();
        // Points of an arrow to the right, then turned.
        let mut line = |points: &[(f32, f32)]| {
            let turned = points.iter().map(|&(x, y)| {
                let (x, y) = match self.arrow {
                    Arrow::Right => (x, y),
                    Arrow::Left => (-x, y),
                    Arrow::Down => (y, x),
                    Arrow::Up => (y, -x),
                };
                Point::new(center.x + x, center.y + y)
            });
            draw_stroke(&mut frame, &turned.collect::<Vec<_>>(), 1.5, self.color);
        };
        line(&[(-5.0, 0.0), (5.0, 0.0)]);
        line(&[(1.5, -3.5), (5.0, 0.0), (1.5, 3.5)]);
        vec![frame.into_geometry()]
    }
}

pub fn medium() -> Font {
    Font {
        weight: Weight::Medium,
        ..SANS
    }
}

fn filled(color: Color) -> container::Style {
    container::background(color).border(border::rounded(6))
}

fn flat(background: Color, text_color: Color) -> button::Style {
    button::Style {
        background: Some(background.into()),
        text_color,
        border: border::rounded(6),
        ..button::Style::default()
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Tone {
    Main,
    Quiet,
    /// Only text.
    Bare,
}

fn tone_style(tone: Tone, status: button::Status) -> button::Style {
    let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
    match (tone, hovered) {
        _ if status == button::Status::Disabled => {
            let background = match tone {
                Tone::Bare => Color::TRANSPARENT,
                _ => FLAT,
            };
            flat(background, mix(FLAT, SECONDARY, 0.55))
        }
        (Tone::Main, false) => flat(WHITE, KEY),
        (Tone::Main, true) => flat(Color::WHITE, KEY),
        (Tone::Quiet, false) => flat(RAISED, INK),
        (Tone::Quiet, true) => flat(TRACK, INK),
        (Tone::Bare, false) => flat(Color::TRANSPARENT, SECONDARY),
        (Tone::Bare, true) => flat(Color::TRANSPARENT, INK),
    }
}

fn pressed(key: Named) -> bool {
    matches!(key, Named::Enter | Named::Space)
}

/// A button that Tab reaches while it can be pressed.
fn press<'a>(
    id: impl Into<Id>,
    content: button::Button<'a, Message>,
    message: Option<Message>,
) -> Element<'a, Message> {
    let content = content.on_press_maybe(message.clone());
    match message {
        Some(message) => focus(id, content, move |key| {
            pressed(key).then(|| message.clone())
        }),
        None => content.into(),
    }
}

fn line<'a>(content: impl text::IntoFragment<'a>) -> text::Text<'a> {
    text(content)
        .size(13)
        .line_height(text::LineHeight::Absolute(LINE.into()))
        .wrapping(text::Wrapping::None)
}

fn action_button<'a>(
    label: &'static str,
    tone: Tone,
    message: Option<Message>,
) -> Element<'a, Message> {
    press(label, plain_button(label, tone), message)
}

fn cancel_button<'a>() -> Element<'a, Message> {
    let content = plain_button("Cancel", Tone::Quiet).on_press(Message::No);
    focus(CANCEL, content, |key| pressed(key).then_some(Message::No))
}

fn plain_button(label: &str, tone: Tone) -> button::Button<'_, Message> {
    let font = if tone == Tone::Main { medium() } else { SANS };
    let beside = if tone == Tone::Bare { 0 } else { 14 };
    button(line(label).font(font))
        .padding([8, beside])
        .style(move |_, status| tone_style(tone, status))
}

fn arrow_button<'a>(arrow: Arrow, message: Option<Message>) -> Element<'a, Message> {
    let color = match message {
        Some(_) => INK,
        None => mix(FLAT, SECONDARY, 0.55),
    };
    let icon = Canvas::new(Icon { arrow, color }).width(38).height(Fill);
    let content = button(icon)
        .padding(0)
        .height(CONTROL_HEIGHT)
        .style(|_, status| tone_style(Tone::Quiet, status));
    press(format!("{arrow:?}"), content, message)
}

/// Underlined text that selects something else.
fn link<'a>(label: &'static str, selection: Selection) -> Element<'a, Message> {
    let content = underlined(line(label), SECONDARY, 1.0)
        // The line below takes up 4 px, and the text has to be in the middle.
        .padding(Padding::ZERO.top(8).bottom(4))
        .on_press(Message::Select(selection));
    focus(label, content, move |key| {
        pressed(key).then_some(Message::Open(selection))
    })
}

/// One of several words, of which the chosen one is underlined.
fn word<'a>(word: &'a str, chosen: bool, message: Message) -> Element<'a, Message> {
    let press = message.clone();
    let label = text(word)
        .size(15)
        .line_height(text::LineHeight::Absolute(20.0.into()))
        .wrapping(text::Wrapping::None);
    let color = if chosen { WHITE } else { Color::TRANSPARENT };
    let content = underlined(label, color, 2.0)
        .on_press(message)
        .style(move |_, status| button::Style {
            text_color: match status {
                _ if chosen => INK,
                button::Status::Hovered | button::Status::Pressed => INK,
                _ => SECONDARY,
            },
            ..button::Style::default()
        });
    focus(word_id(word), content, move |key| {
        pressed(key).then(|| press.clone())
    })
}

fn underlined<'a>(
    label: text::Text<'a>,
    color: Color,
    thickness: f32,
) -> button::Button<'a, Message> {
    let label = container(label).padding(Padding::ZERO.bottom(4));
    // The line is as wide as the label, which `stack` lays out first.
    let line = container(space().width(Fill).height(thickness))
        .style(move |_| container::background(color));
    let content = iced::widget::stack![label, container(line).align_bottom(Fill)];
    button(content)
        .padding([4, 0])
        .style(|_, status| tone_style(Tone::Bare, status))
}

fn with_tip<'a>(
    content: impl Into<Element<'a, Message>>,
    tip: &'static str,
) -> Element<'a, Message> {
    let tip = container(note(tip, INK))
        .padding([6, 10])
        .max_width(280)
        .style(|_| filled(KEY));
    tooltip(content, tip, tooltip::Position::Bottom)
        .gap(6)
        .into()
}

fn field<'a>(name: &'a str, control: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    row![
        line(name).color(SECONDARY).width(LABEL_WIDTH),
        control.into()
    ]
    .height(CONTROL_HEIGHT)
    .align_y(Vertical::Center)
    .into()
}

type Typed = fn(String) -> Message;

/// `value` is the number, its text and whether that is wrong.
fn slider_field<'a>(
    name: &'static str,
    range: RangeInclusive<f32>,
    value: (f32, &str, bool),
    of: &'a str,
    step: f32,
    (slide, typed): (fn(f32) -> Message, Typed),
) -> Element<'a, Message> {
    let (value, shown, wrong) = value;
    let (min, max) = (*range.start(), *range.end());
    let track = slider(range, value, slide)
        .step(step)
        .style(|_, _| slider::Style {
            rail: slider::Rail {
                backgrounds: (TRACK.into(), TRACK.into()),
                width: 4.0,
                border: border::rounded(2),
            },
            handle: slider::Handle {
                shape: slider::HandleShape::Rectangle {
                    width: 8,
                    border_radius: border::radius(3),
                },
                background: WHITE.into(),
                border_width: 0.0,
                border_color: Color::TRANSPARENT,
            },
        });
    let track = focus(format!("{name} slider"), track, move |key| {
        let by = match key {
            Named::ArrowRight | Named::ArrowUp => step,
            Named::ArrowLeft | Named::ArrowDown => -step,
            _ => return None,
        };
        Some(slide((value + by).clamp(min, max)))
    });
    let number = number_input(name, shown, wrong, typed);
    field(
        name,
        row![track, space().width(12), number, unit(of)].align_y(Vertical::Center),
    )
}

fn unit<'a>(unit: &'a str) -> Element<'a, Message> {
    container(line(unit).color(SECONDARY))
        .padding(Padding::ZERO.left(8))
        .width(UNIT_WIDTH + 8.0)
        .into()
}

fn input_style(background: Color, border: Color, has_border: bool) -> text_input::Style {
    text_input::Style {
        background: background.into(),
        border: Border {
            color: border,
            width: if has_border { 2.0 } else { 0.0 },
            radius: border::radius(6),
        },
        icon: SECONDARY,
        placeholder: SECONDARY,
        value: INK,
        selection: TRACK,
    }
}

fn input<'a>(
    placeholder: &'a str,
    value: &str,
    wrong: bool,
    message: impl Fn(String) -> Message + 'a,
) -> text_input::TextInput<'a, Message> {
    text_input(placeholder, value)
        .on_input(message)
        .size(13)
        .line_height(text::LineHeight::Absolute(LINE.into()))
        .padding([8, 10])
        .style(move |_, status| {
            let focused = matches!(status, text_input::Status::Focused { .. });
            let color = if focused { WHITE } else { ERROR };
            input_style(KEY, color, focused || wrong)
        })
}

fn number_input<'a>(
    id: &'static str,
    value: &str,
    wrong: bool,
    message: Typed,
) -> Element<'a, Message> {
    input("", value, wrong, message)
        .id(id)
        .font(MONO)
        .align_x(iced::alignment::Horizontal::Right)
        .width(64)
        .into()
}

fn error_of(problems: &[Problem], field: Field) -> Option<String> {
    let problem = problems.iter().find(|problem| problem.field == field)?;
    Some(problem.text.clone())
}

/// Lines up with the control above it.
fn field_error<'a>(error: Option<String>) -> Option<Element<'a, Message>> {
    error.map(|error| {
        row![
            space().width(LABEL_WIDTH),
            container(note(error, ERROR)).width(Fill)
        ]
        .into()
    })
}

fn note<'a>(content: impl text::IntoFragment<'a>, color: Color) -> Element<'a, Message> {
    text(content)
        .size(13)
        .line_height(text::LineHeight::Absolute(LINE.into()))
        .color(color)
        .wrapping(text::Wrapping::WordOrGlyph)
        .into()
}

fn key_name(key: TriggerKey) -> &'static str {
    match key {
        TriggerKey::LeftAlt | TriggerKey::RightAlt => "Alt",
        TriggerKey::LeftCtrl | TriggerKey::RightCtrl => "Ctrl",
        TriggerKey::LeftSuper | TriggerKey::RightSuper => words::SUPER,
        TriggerKey::Menu => "Menu",
    }
}

fn action_name(action: &Action) -> &'static str {
    match action {
        Action::Screenshot => "Screenshot",
        Action::PlayPause => "Play/Pause",
        Action::NextTrack => "Next track",
        Action::PreviousTrack => "Previous track",
        Action::Mute => "Mute",
        Action::MicMute => "Mic mute",
        Action::EmptyWorkspace => words::EMPTY_WORKSPACE,
        Action::Launcher => words::LAUNCHER,
        Action::LockScreen => "Lock screen",
        Action::Command { .. } => "Command",
    }
}

fn side_name(side: Side) -> &'static str {
    match side {
        Side::Left => "Left edge",
        Side::Right => "Right edge",
        Side::Top => "Top edge",
        Side::Bottom => "Bottom edge",
    }
}
