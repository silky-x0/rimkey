use std::fmt;
use std::ops::RangeInclusive;

use iced::alignment::Vertical;
use iced::font::Weight;
use iced::keyboard::key::Named;
use iced::theme::Palette;
use iced::widget::canvas::{self, Frame, Path, Stroke};
use iced::widget::{
    Column, Row, button, canvas as canvas_widget, column, container, pick_list, responsive, row,
    scrollable, slider, space, stack, text, text_input, toggler,
};
use iced::{
    Border, Color, Element, Fill, Font, Length, Point, Rectangle, Renderer, Size, Theme, border,
    mouse,
};

use super::focus::{focus, focus_as};
use super::state::{
    BehaviorKind, EdgeText, Field, IDLE_LIMIT_SECONDS, Message, Notice, Page, Problem, Question,
    Recording, SAMPLES, Settings, Take,
};
use crate::config::{
    self, Action, BUTTON_COUNT, Behavior, Button, Edge, Edges, MIN_CANVAS_MM, SENSITIVITY, Shape,
    TriggerKey,
};
use crate::engine::View;
use crate::geometry::{self, Layout, Side, Zone};
use crate::overlay::Status;
use crate::pad_view::{
    self, ACCENT, ERROR, HAIRLINE, INK, MONO, PadView, SANS, SECONDARY, draw_stroke, mix, rgb,
};
use crate::{shapes, words};

const WINDOW: Color = Color::from_rgb8(0x14, 0x14, 0x15);
const PANEL: Color = Color::from_rgb8(0x19, 0x19, 0x1b);
const CONTROL: Color = Color::from_rgb8(0x23, 0x23, 0x25);
const LIFTED: Color = Color::from_rgb8(0x30, 0x30, 0x33);
const MUTED: Color = Color::from_rgb8(0x85, 0x85, 0x8b);

/// The button that says no to a question.
pub const CANCEL: &str = "cancel";

const PAGE_PADDING: f32 = 24.0;
const PANEL_WIDTH: f32 = 412.0;
const LABEL_WIDTH: f32 = 104.0;
const UNIT_WIDTH: f32 = 24.0;
const CONTROL_HEIGHT: f32 = 32.0;
const LINE: f32 = 16.0;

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
            background: WINDOW,
            text: INK,
            primary: ACCENT,
            success: INK,
            warning: ACCENT,
            danger: ERROR,
        },
    )
}

pub fn view(settings: &Settings) -> Element<'_, Message> {
    if let Some(problem) = &settings.broken {
        return broken(settings, problem);
    }
    let problems = settings.problems();
    let page = match (settings.page, &settings.recording) {
        (_, Some(recording)) => recording_page(settings, recording),
        (Page::Zones, _) => zones_page(settings, &problems),
        (Page::Shapes, _) => shapes_page(settings, &problems),
    };
    column![header(settings), horizontal_line()]
        .push(touchpad_banner(settings))
        .push(page)
        .push(horizontal_line())
        .push(footer(settings, &problems))
        .into()
}

fn horizontal_line<'a>() -> Element<'a, Message> {
    container(space().width(Fill).height(1))
        .style(|_| container::background(HAIRLINE))
        .into()
}

fn vertical_line<'a>() -> Element<'a, Message> {
    container(space().width(1).height(Fill))
        .style(|_| container::background(HAIRLINE))
        .into()
}

fn header(settings: &Settings) -> Element<'_, Message> {
    let tab = |name, page| {
        let open = settings.recording.is_none().then_some(Message::Page(page));
        tab_button(name, settings.page == page, open)
    };
    let title = row![
        icon(Icon::Mark, SECONDARY, Size::new(20.0, 20.0)),
        text("Rimkey").size(16).font(medium()),
    ]
    .spacing(8)
    .align_y(Vertical::Center);
    container(
        row![
            title,
            container(daemon_status(settings)).width(Fill),
            tab("Zones", Page::Zones),
            tab("Shapes", Page::Shapes),
        ]
        .spacing(16)
        .align_y(Vertical::Center),
    )
    .padding([12, 24])
    .into()
}

fn daemon_status(settings: &Settings) -> Element<'_, Message> {
    let (color, status) = if settings.running {
        (INK, "Running".into())
    } else {
        let start = format!("Not running. To start it, {}", words::START_RIMKEY);
        (MUTED, start)
    };
    let dot = container(space().width(6).height(6))
        .style(move |_| container::background(color).border(border::rounded(3)));
    row![dot, note(status, SECONDARY)]
        .spacing(8)
        .align_y(Vertical::Center)
        .into()
}

fn footer<'a>(settings: &'a Settings, problems: &[Problem]) -> Element<'a, Message> {
    let line: Row<'_, Message> = if let Some(question) = settings.question {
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
        row![footer_text(ask, INK), cancel_button()]
            .push(read)
            .push(action_button(yes, Tone::Main, Some(Message::Yes)))
    } else {
        let changed = settings.changed();
        let idle = settings.recording.is_none();
        let state: Element<'_, Message> = match (problems.first(), &settings.notice) {
            (Some(problem), _) => row![
                footer_text(
                    format!("Cannot save: {}", describe(settings, problem)),
                    ERROR
                ),
                action_button("Show", Tone::Quiet, Some(Message::ShowProblem)),
            ]
            .spacing(16)
            .align_y(Vertical::Center)
            .width(Fill)
            .into(),
            (None, Some(notice)) => notice_text(notice),
            (None, None) if settings.is_unsaved() => footer_text("Unsaved changes", INK),
            (None, None) => footer_text("No unsaved changes", SECONDARY),
        };
        let when = |possible, message| (possible && idle).then_some(message);
        row![
            state,
            action_button(
                "Reset to defaults",
                Tone::Quiet,
                when(true, Message::Ask(Question::Reset))
            ),
            action_button("Revert", Tone::Quiet, when(changed, Message::Revert)),
            action_button(
                "Save",
                Tone::Main,
                when(changed && problems.is_empty(), Message::Save)
            ),
        ]
    };
    container(line.spacing(8).align_y(Vertical::Center))
        .padding([12, 24])
        .style(|_| container::background(PANEL))
        .into()
}

fn footer_text<'a>(content: impl text::IntoFragment<'a>, color: Color) -> Element<'a, Message> {
    container(note(content, color)).width(Fill).into()
}

fn notice_text(notice: &Notice) -> Element<'_, Message> {
    match notice {
        Notice::Problem(problem) => footer_text(problem, ERROR),
        Notice::Done(done) => footer_text(done, SECONDARY),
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
        Field::Delay => "Overlay delay".into(),
        Field::Size(_) => return problem.text.clone(),
        Field::Color(side) => edge(side, "color"),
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
            text("This deletes what is in the file now").size(13),
            row![
                cancel_button(),
                action_button("Replace the file", Tone::Main, Some(Message::Yes)),
            ]
            .spacing(8),
        ]
    } else {
        column![
            text("Correct the file and read it again, or replace it with the defaults").size(13),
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
    let error = container(scrollable(
        text(problem)
            .size(13)
            .font(MONO)
            .color(ERROR)
            .width(Fill)
            .wrapping(text::Wrapping::WordOrGlyph),
    ))
    .padding(16)
    .width(Fill)
    .max_height(300)
    .style(|_| container::background(PANEL).border(border::rounded(8)));
    let page = column![
        text("Rimkey cannot read its config file")
            .size(20)
            .font(medium()),
        text(settings.path.display().to_string())
            .size(13)
            .font(MONO)
            .color(SECONDARY)
            .wrapping(text::Wrapping::WordOrGlyph),
        error,
        choices.spacing(12),
    ]
    .push(settings.notice.as_ref().map(notice_text))
    .spacing(16)
    .max_width(720);
    let page = container(page).padding(40).center_x(Fill);
    scroll(
        "broken",
        column![].push(touchpad_banner(settings)).push(page),
    )
}

fn page<'a>(
    left: impl Into<Element<'a, Message>>,
    panel: impl Into<Element<'a, Message>>,
) -> Element<'a, Message> {
    let panel = scroll("panel", container(panel).padding(24));
    row![
        container(left).width(Fill).height(Fill),
        vertical_line(),
        container(panel)
            .width(PANEL_WIDTH)
            .height(Fill)
            .style(|_| container::background(PANEL)),
    ]
    .height(Fill)
    .into()
}

fn scroll<'a>(id: &'static str, content: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    let bar = scrollable::Scrollbar::new()
        .width(6)
        .scroller_width(6)
        .margin(3);
    scrollable(content)
        .id(id)
        .direction(scrollable::Direction::Vertical(bar))
        .width(Fill)
        .height(Fill)
        .style(|theme, status| {
            let mut style = scrollable::default(theme, status);
            style.vertical_rail.background = None;
            style.vertical_rail.scroller.background = LIFTED.into();
            style.vertical_rail.scroller.border = border::rounded(3);
            style
        })
        .into()
}

/// The pad as wide as the column, unless that leaves less than `below` for the rest.
fn pad_canvas<'a>(
    settings: &Settings,
    picture: PadView<'a, Message>,
    room: Size,
    below: f32,
) -> Element<'a, Message> {
    let room = Size::new(room.width, (room.height - below).max(80.0));
    let size = pad_view::pad_size(settings.pad, room);
    canvas_widget(picture)
        .width(size.width)
        .height(size.height)
        .into()
}

fn zones_page<'a>(settings: &'a Settings, problems: &[Problem]) -> Element<'a, Message> {
    let delay_error = error_of(problems, Field::Delay);
    let left = responsive(move |room| {
        let picture = PadView {
            config: &settings.draft,
            layout: Layout::new(&settings.draft.edges, settings.pad),
            view: View {
                zone: Some(settings.zone),
                ..View::default()
            },
            status: None,
            failure: None,
            hint: "Canvas",
            on_zone: Some(Message::Zone),
            ghost: false,
        };
        let zones = Side::ALL.map(Zone::Edge).into_iter().chain([Zone::Canvas]);
        let zones = zones.map(|zone| {
            let name = match zone {
                Zone::Edge(side) if !settings.draft.edges.get(side).enabled => {
                    format!("{} (off)", short_name(side))
                }
                Zone::Edge(side) => short_name(side).into(),
                Zone::Canvas => "Canvas".into(),
            };
            choice_button(name, settings.zone == zone, Some(Message::Zone(zone)))
        });
        let trigger_key = field(
            "Trigger key",
            pick(
                trigger_keys(),
                trigger_key_name(settings.draft.trigger_key),
                Length::Fixed(144.0),
                Message::TriggerKey,
            ),
        );
        let delay = field(
            "Overlay delay",
            number_input(
                &settings.delay_text,
                "ms",
                delay_error.is_some(),
                Message::Delay,
            ),
        );
        let (hint, color) = match delay_error.clone() {
            Some(error) => (error, ERROR),
            None => ("Touch sooner for a compact readout".into(), MUTED),
        };
        let delay = column![delay, under_field(hint, color)].spacing(8);
        let wide = room.width >= 640.0;
        let mut below = if wide { 128.0 } else { 172.0 };
        if settings.first_run {
            below += 32.0;
        }
        let fields: Element<'_, Message> = if wide {
            row![trigger_key, delay].spacing(32).into()
        } else {
            column![trigger_key, delay].spacing(12).into()
        };
        let welcome = settings.first_run.then(|| {
            let key = trigger_key_name(settings.draft.trigger_key);
            note(format!("Hold {key} to see the overlay"), INK)
        });
        column![
            pad_canvas(settings, picture, room, below),
            Row::with_children(zones).spacing(4),
            fields,
        ]
        .push(welcome)
        .spacing(12)
        .into()
    });
    let panel = match settings.zone {
        Zone::Canvas => canvas_panel(settings),
        Zone::Edge(side) => edge_panel(settings, side, problems),
    };
    page(container(left).padding(PAGE_PADDING), panel)
}

fn touchpad_banner(settings: &Settings) -> Option<Element<'_, Message>> {
    let problem = settings.pad_problem.as_ref()?;
    let lines = problem.lines().map(|line| {
        let is_command = line.starts_with("  ");
        text(line.trim())
            .size(13)
            .font(if is_command { MONO } else { SANS })
            .into()
    });
    let until_then = format!(
        "Until then the picture is {:.0} x {:.0} mm, shapes cannot be recorded and sizes cannot be checked",
        settings.pad.width_mm, settings.pad.height_mm
    );
    let copy = settings
        .commands()
        .map(|_| action_button("Copy command", Tone::Quiet, Some(Message::CopyCommand)));
    let banner = row![
        Column::with_children(lines)
            .push(note(until_then, SECONDARY))
            .spacing(4)
            .width(Fill)
    ]
    .push(copy)
    .push(action_button(
        "Check again",
        Tone::Quiet,
        Some(Message::CheckTouchpad),
    ))
    .spacing(8)
    .align_y(Vertical::Center);
    let banner = container(banner)
        .padding(16)
        .style(|_| container::background(PANEL).border(border::rounded(8).width(1).color(ERROR)));
    Some(container(banner).padding([16, 24]).into())
}

fn canvas_panel(settings: &Settings) -> Element<'_, Message> {
    let canvas = Layout::new(&settings.draft.edges, settings.pad).canvas();
    let mut shapes = settings
        .draft
        .shapes
        .iter()
        .filter(|shape| shape.enabled)
        .peekable();
    let list = if shapes.peek().is_none() {
        shape_tips()
    } else {
        let rows = shapes.map(|shape| {
            let drawing = canvas_widget(Drawing {
                points: &shape.samples[0],
                color: INK,
            });
            let action = note(action_name(&shape.action), SECONDARY);
            row![
                container(drawing.width(48).height(40))
                    .style(|_| container::background(WINDOW).border(border::rounded(8))),
                column![note(shape.name.as_str(), INK), action],
            ]
            .spacing(12)
            .align_y(Vertical::Center)
            .into()
        });
        Column::with_children(rows).spacing(8).into()
    };
    column![
        text("Canvas").size(16).font(medium()),
        note(
            format!(
                "Draw a shape here to run its action. The canvas is what the edges leave free, now {:.0} x {:.0} mm.",
                canvas.width(),
                canvas.height()
            ),
            SECONDARY
        ),
        list,
        action_button("Edit shapes", Tone::Quiet, Some(Message::Page(Page::Shapes))),
    ]
    .spacing(16)
    .into()
}

fn shape_tips<'a>() -> Element<'a, Message> {
    column![
        text("Drawing a shape").size(13).font(medium()),
        note(
            "Draw it in one stroke, without lifting your finger",
            SECONDARY
        ),
        note(
            format!("Make it at least {} mm long", shapes::MIN_LENGTH_MM),
            SECONDARY
        ),
        note("The direction does not matter", SECONDARY),
    ]
    .spacing(8)
    .into()
}

fn edge_panel<'a>(
    settings: &'a Settings,
    side: Side,
    problems: &[Problem],
) -> Element<'a, Message> {
    let edge = settings.draft.edges.get(side);
    let texts = &settings.edge_texts[side as usize];
    let kind = BehaviorKind::of(&edge.behavior);
    let kinds = BehaviorKind::ALL.map(|option| {
        let name = match option {
            BehaviorKind::Volume => "Volume",
            BehaviorKind::Brightness => "Brightness",
            BehaviorKind::Seek => "Seek",
            BehaviorKind::Buttons => "Buttons",
        };
        choice_button(name, option == kind, Some(Message::Behavior(option)))
    });
    let mut panel = column![
        row![
            text(side_name(side)).size(16).font(medium()).width(Fill),
            switch(edge.enabled, Message::Enabled),
        ]
        .align_y(Vertical::Center),
        Row::with_children(kinds).spacing(4),
        slider_field(
            "Size",
            1.0..=largest_size(&settings.draft.edges, side, settings.pad),
            edge.size_mm,
            "mm",
            0.5,
            Message::Size,
        ),
    ]
    .push(field_error(error_of(problems, Field::Size(side))))
    .spacing(12);

    if kind != BehaviorKind::Buttons {
        panel = panel.push(slider_field(
            "Sensitivity",
            SENSITIVITY,
            edge.sensitivity,
            "x",
            0.1,
            Message::Sensitivity,
        ));
    }
    if kind == BehaviorKind::Seek {
        let error = error_of(problems, Field::Seek(side));
        panel = panel
            .push(field(
                "Step",
                row![
                    space::horizontal(),
                    number_input(&texts.seek, "s", error.is_some(), Message::Seek),
                ],
            ))
            .push(field_error(error));
    }
    panel = panel.push(color_field(
        edge,
        texts,
        error_of(problems, Field::Color(side)),
    ));
    if let Behavior::Buttons(buttons) = &edge.behavior {
        panel = panel.push(button_list(buttons, &texts.commands, side, problems));
    }
    panel.into()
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
        let swatch = button(space().width(Fill).height(Fill))
            .width(24)
            .height(24)
            .on_press(message)
            .style(move |_, _| button::Style {
                background: Some(rgb(color).into()),
                border: Border {
                    color: INK,
                    width: if color == current { 2.0 } else { 0.0 },
                    radius: border::radius(8),
                },
                ..button::Style::default()
            });
        focus(swatch, move |key| pressed(key).then(|| press.clone()))
    });
    let shown = container(space())
        .width(CONTROL_HEIGHT)
        .height(CONTROL_HEIGHT)
        .style(move |_| container::background(rgb(current)).border(border::rounded(8)));
    let input = input("#rrggbb", &texts.color, error.is_some(), Message::Color)
        .font(MONO)
        .width(104);
    column![
        field("Color", row![shown, input].spacing(8)),
        field_error(error),
        row![
            space().width(LABEL_WIDTH),
            Row::with_children(swatches).spacing(8)
        ],
    ]
    .spacing(8)
    .into()
}

fn button_list<'a>(
    buttons: &'a [Button],
    commands: &[String],
    side: Side,
    problems: &[Problem],
) -> Element<'a, Message> {
    let count = buttons.len();
    let rows = buttons.iter().enumerate().map(|(i, button)| {
        let when = |possible: bool, message| possible.then_some(message);
        let line = row![
            input("Label", &button.label, false, move |label| {
                Message::ButtonLabel(i, label)
            }),
            pick(
                actions(commands.get(i)),
                action_name(&button.action),
                Length::Fixed(144.0),
                move |action| Message::ButtonAction(i, action)
            ),
            row![
                icon_button(
                    Icon::Up,
                    when(i > 0, Message::SwapButton(i.wrapping_sub(1)))
                ),
                icon_button(Icon::Down, when(i + 1 < count, Message::SwapButton(i))),
                icon_button(
                    Icon::Remove,
                    when(count > *BUTTON_COUNT.start(), Message::RemoveButton(i))
                ),
            ],
        ]
        .spacing(4)
        .align_y(Vertical::Center);
        column![line]
            .push(command_input(
                &button.action,
                error_of(problems, Field::Command(side, i)),
                move |action| Message::ButtonAction(i, action),
            ))
            .spacing(4)
            .into()
    });
    let add = (count < *BUTTON_COUNT.end()).then_some(Message::AddButton);
    let order = match side.long_axis() {
        0 => "Buttons, left to right",
        _ => "Buttons, top to bottom",
    };
    column![
        text(order).size(13).color(SECONDARY),
        Column::with_children(rows).spacing(12),
        action_button("Add a button", Tone::Quiet, add),
    ]
    .spacing(12)
    .into()
}

fn shapes_page<'a>(settings: &'a Settings, problems: &[Problem]) -> Element<'a, Message> {
    let can_record = settings.pad_problem.is_none();
    let shapes = &settings.draft.shapes;
    let list: Element<'_, Message> = if shapes.is_empty() {
        let none = "No shapes yet. Record one, then draw it on the canvas to run an action.";
        container(note(none, SECONDARY))
            .padding(PAGE_PADDING)
            .height(Fill)
            .into()
    } else {
        responsive(move |outer| {
            let room = Size::new(
                outer.width - 2.0 * PAGE_PADDING,
                outer.height - 2.0 * PAGE_PADDING,
            );
            let tiles = container(gallery(settings, room)).padding(PAGE_PADDING);
            scroll("shapes", tiles)
        })
        .into()
    };
    let record = |take| can_record.then_some(Message::Record(take));
    let controls = column![
        row![
            action_button("Record a new shape", Tone::Quiet, record(Take::NewShape)),
            action_button(
                "Test shapes",
                Tone::Quiet,
                record(Take::Try).filter(|_| !shapes.is_empty())
            ),
        ]
        .spacing(8),
        note(
            "Both take the touchpad away from the pointer until you finish or press Esc",
            MUTED,
        ),
    ]
    .spacing(12);
    let left = column![
        list,
        horizontal_line(),
        container(controls).padding([16, 24])
    ];
    let panel = match settings.draft.shapes.get(settings.shape) {
        Some(shape) => {
            let command = settings.shape_commands.get(settings.shape);
            shape_panel(shape, settings.shape, command, problems, can_record)
        }
        None => shape_tips(),
    };
    page(left, panel)
}

/// Tiles that fill the width, and as much of the height as their drawings can use.
fn gallery(settings: &Settings, room: Size) -> Element<'_, Message> {
    const GAP: f32 = 8.0;
    // Padding, a gap and the two lines of text.
    const TEXT_HEIGHT: f32 = 64.0;
    let shapes = &settings.draft.shapes;
    let fitting = ((room.width + GAP) / (128.0 + GAP)) as usize;
    let columns = fitting.min(shapes.len().max(3)).max(1);
    let rows = shapes.len().div_ceil(columns) as f32;
    let width = ((room.width + GAP) / columns as f32 - GAP).floor();
    let height = ((room.height + GAP) / rows - GAP - TEXT_HEIGHT)
        .min(width)
        .max(64.0)
        .floor();
    let tiles = shapes
        .iter()
        .enumerate()
        .map(|(i, shape)| shape_tile(shape, i, i == settings.shape, Size::new(width, height)));
    let mut tiles = tiles.collect::<Vec<_>>().into_iter();
    let mut lines = column![].spacing(GAP);
    for _ in 0..rows as usize {
        lines = lines.push(Row::with_children(tiles.by_ref().take(columns)).spacing(GAP));
    }
    lines.into()
}

fn shape_tile(shape: &Shape, index: usize, selected: bool, size: Size) -> Element<'_, Message> {
    let ink = if shape.enabled { INK } else { MUTED };
    let action = if shape.enabled {
        action_name(&shape.action)
    } else {
        "Off"
    };
    let name = pad_view::shorten(&shape.name, 13.0, SANS, size.width - 24.0);
    let line = |content: String| {
        text(content)
            .size(13)
            .line_height(text::LineHeight::Absolute(LINE.into()))
            .wrapping(text::Wrapping::None)
            .width(Fill)
    };
    let drawing = canvas_widget(Drawing {
        points: &shape.samples[0],
        color: ink,
    });
    let tile = button(column![
        drawing.width(Fill).height(size.height),
        space().height(8),
        line(name).color(if shape.enabled { INK } else { SECONDARY }),
        line(action.into()).color(SECONDARY),
    ])
    .width(size.width)
    .padding(12)
    .clip(true)
    .on_press(Message::Shape(index))
    .style(move |_, status| tile_style(selected, status));
    focus(tile, move |key| {
        pressed(key).then_some(Message::Shape(index))
    })
}

fn shape_panel<'a>(
    shape: &'a Shape,
    index: usize,
    command: Option<&String>,
    problems: &[Problem],
    can_record: bool,
) -> Element<'a, Message> {
    let name_error = error_of(problems, Field::ShapeName(index));
    let samples = shape.samples.iter().map(|sample| sample_slot(sample, INK));
    let again = can_record.then_some(Message::Record(Take::Again(index)));
    column![
        row![
            text("Shape").size(16).font(medium()).width(Fill),
            switch(shape.enabled, Message::ShapeEnabled),
        ]
        .align_y(Vertical::Center),
        field(
            "Name",
            input(
                "Name",
                &shape.name,
                name_error.is_some(),
                Message::ShapeName
            )
        ),
        field_error(name_error),
        field(
            "Action",
            pick(
                actions(command),
                action_name(&shape.action),
                Fill,
                Message::ShapeAction
            )
        ),
        command_input(
            &shape.action,
            error_of(problems, Field::ShapeCommand(index)),
            Message::ShapeAction
        ),
        text("Samples").size(13).color(SECONDARY),
        Row::with_children(samples).spacing(8),
        row![
            action_button("Record again", Tone::Quiet, again),
            action_button("Delete shape", Tone::Quiet, Some(Message::DeleteShape)),
        ]
        .spacing(8),
    ]
    .spacing(12)
    .into()
}

fn recording_page<'a>(settings: &'a Settings, recording: &'a Recording) -> Element<'a, Message> {
    let is_try = recording.take == Take::Try;
    let done = recording.strokes.len();
    let title = if is_try {
        "Draw shapes to test them".into()
    } else if recording.is_complete() {
        "Check the three samples".into()
    } else {
        format!("Draw the shape, {} of {SAMPLES}", done + 1)
    };
    let left = responsive(move |room| {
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
            on_zone: None,
            ghost: true,
        };
        column![
            text(title.clone()).size(16).font(medium()),
            pad_canvas(settings, picture, room, 40.0),
        ]
        .spacing(16)
        .into()
    });
    let panel = if recording.is_complete() {
        review_panel(recording)
    } else {
        capture_panel(recording, is_try)
    };
    page(container(left).padding(PAGE_PADDING), panel)
}

fn capture_panel(recording: &Recording, is_try: bool) -> Element<'_, Message> {
    let left_seconds = IDLE_LIMIT_SECONDS - recording.idle_seconds;
    let seconds = if left_seconds == 1 {
        "second"
    } else {
        "seconds"
    };
    let (how, keys, drawn) = if is_try {
        (
            "Every stroke is a new test, as many as you like.",
            "Esc to stop",
            test_results(recording),
        )
    } else {
        (
            "Draw the same shape three times, each in one stroke.",
            "Esc to cancel, Backspace to undo",
            sample_slots(recording),
        )
    };
    column![
        text("The touchpad does not move the pointer now").size(16),
        note(how, SECONDARY),
        drawn,
        text(keys).size(13),
        note(
            format!("Stops in {left_seconds} {seconds} without a touch"),
            MUTED
        ),
        action_button(
            if is_try { "Stop" } else { "Cancel" },
            Tone::Quiet,
            Some(Message::StopRecording),
        ),
    ]
    .spacing(16)
    .into()
}

/// The newest result is first.
fn test_results(recording: &Recording) -> Element<'_, Message> {
    let results = recording.strokes.iter().zip(&recording.results).rev();
    let rows = results.take(5).map(|(stroke, result)| {
        let (name, color) = match result {
            Status::Ran(name) => (name.as_str(), INK),
            _ => (pad_view::NO_MATCH, SECONDARY),
        };
        let drawing = canvas_widget(Drawing {
            points: stroke,
            color,
        });
        row![
            container(drawing.width(64).height(48))
                .style(|_| container::background(WINDOW).border(border::rounded(8))),
            note(name, color),
        ]
        .spacing(12)
        .align_y(Vertical::Center)
        .into()
    });
    Column::with_children(rows).spacing(8).into()
}

fn sample_slots(recording: &Recording) -> Element<'_, Message> {
    let slots = (0..SAMPLES).map(|i| match recording.strokes.get(i) {
        Some(stroke) => sample_slot(stroke, INK),
        None if i == recording.strokes.len() => sample_slot(&recording.stroke, ACCENT),
        None => sample_slot(&[], SECONDARY),
    });
    Row::with_children(slots).spacing(8).into()
}

fn review_panel(recording: &Recording) -> Element<'_, Message> {
    let verdict = if recording.warnings.is_empty() {
        column![note(
            "They are alike and unlike your other shapes",
            SECONDARY
        )]
    } else {
        let warnings = recording.warnings.iter();
        Column::with_children(warnings.map(|text| note(text.as_str(), INK)))
    };
    column![
        text("Use these samples?").size(16),
        sample_slots(recording),
        verdict.spacing(8),
        row![
            action_button("Use these", Tone::Main, Some(Message::Accept)),
            action_button("Record again", Tone::Quiet, Some(Message::Redo)),
            action_button("Cancel", Tone::Quiet, Some(Message::StopRecording)),
        ]
        .spacing(8),
        note(
            "Enter to use them, Backspace to draw the last one again, Esc to cancel",
            MUTED
        ),
    ]
    .spacing(16)
    .into()
}

fn sample_slot(points: &[geometry::Point], color: Color) -> Element<'_, Message> {
    container(
        canvas_widget(Drawing { points, color })
            .width(Fill)
            .height(84),
    )
    .width(Fill)
    .style(|_| container::background(WINDOW).border(border::rounded(8)))
    .into()
}

/// A stroke made as large as fits.
struct Drawing<'a> {
    points: &'a [geometry::Point],
    color: Color,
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
        let range = |axis: usize| {
            let values = self.points.iter().map(|p| p[axis]);
            let min = values.clone().fold(f32::INFINITY, f32::min);
            (min, values.fold(f32::NEG_INFINITY, f32::max))
        };
        let ((left, right), (top, bottom)) = (range(0), range(1));
        let (width, height) = ((right - left).max(1.0), (bottom - top).max(1.0));
        let margin = (bounds.height / 3.0).min(24.0);
        let scale = ((bounds.width - margin) / width).min((bounds.height - margin) / height);
        let points: Vec<_> = self
            .points
            .iter()
            .map(|p| {
                Point::new(
                    bounds.width / 2.0 + (p[0] - (left + right) / 2.0) * scale,
                    bounds.height / 2.0 + (p[1] - (top + bottom) / 2.0) * scale,
                )
            })
            .collect();
        let line = (bounds.height / 28.0).clamp(2.0, 3.0);
        draw_stroke(&mut frame, &points, line, self.color);
        vec![frame.into_geometry()]
    }
}

#[derive(Clone, Copy)]
enum Icon {
    Mark,
    Up,
    Down,
    Remove,
}

struct Glyph {
    icon: Icon,
    color: Color,
}

impl canvas::Program<Message> for Glyph {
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
        let center = Point::new(bounds.width / 2.0, bounds.height / 2.0);
        let at = |(x, y): (f32, f32)| Point::new(center.x + x, center.y + y);
        let mut line = |points: &[(f32, f32)]| {
            let points: Vec<_> = points.iter().copied().map(at).collect();
            draw_stroke(&mut frame, &points, 1.75, self.color);
        };
        match self.icon {
            Icon::Up => line(&[(-4.0, 2.0), (0.0, -2.0), (4.0, 2.0)]),
            Icon::Down => line(&[(-4.0, -2.0), (0.0, 2.0), (4.0, -2.0)]),
            Icon::Remove => {
                line(&[(-3.5, -3.5), (3.5, 3.5)]);
                line(&[(-3.5, 3.5), (3.5, -3.5)]);
            }
            Icon::Mark => {
                // packaging/rimkey.svg. The scale of a frame does not reach the width of a line.
                let scale = bounds.height / 64.0;
                frame.scale(scale);
                let pad = Path::new(|path| {
                    path.move_to(Point::new(16.0, 12.0));
                    path.arc_to(Point::new(60.0, 12.0), Point::new(60.0, 32.0), 8.0);
                    path.arc_to(Point::new(60.0, 52.0), Point::new(16.0, 52.0), 8.0);
                    path.line_to(Point::new(16.0, 52.0));
                });
                let line = Stroke::default()
                    .with_width(8.0 * scale)
                    .with_color(self.color);
                frame.stroke(&pad, line);
                let edge = Size::new(12.0, 64.0);
                let edge = Path::rounded_rectangle(Point::new(8.0, 0.0), edge, border::radius(4));
                frame.fill(&edge, INK);
                frame.fill(&Path::circle(Point::new(14.0, 32.0), 14.0), INK);
            }
        }
        vec![frame.into_geometry()]
    }
}

fn icon<'a>(icon: Icon, color: Color, size: Size) -> Element<'a, Message> {
    canvas_widget(Glyph { icon, color })
        .width(size.width)
        .height(size.height)
        .into()
}

fn medium() -> Font {
    Font {
        weight: Weight::Medium,
        ..SANS
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Tone {
    Main,
    Quiet,
}

fn pressed(key: Named) -> bool {
    matches!(key, Named::Enter | Named::Space)
}

/// A button that Tab reaches while it can be pressed.
fn press<'a>(
    content: button::Button<'a, Message>,
    message: Option<Message>,
) -> Element<'a, Message> {
    let content = content.on_press_maybe(message.clone());
    match message {
        Some(message) => focus(content, move |key| pressed(key).then(|| message.clone())),
        None => content.into(),
    }
}

/// One line, so that every control is `CONTROL_HEIGHT` high with a padding of 8.
fn control_text<'a>(label: impl text::IntoFragment<'a>) -> text::Text<'a> {
    text(label)
        .size(13)
        .line_height(text::LineHeight::Absolute(LINE.into()))
        .wrapping(text::Wrapping::None)
}

fn action_button<'a>(label: &'a str, tone: Tone, message: Option<Message>) -> Element<'a, Message> {
    press(plain_button(label, tone), message)
}

fn cancel_button<'a>() -> Element<'a, Message> {
    let content = plain_button("Cancel", Tone::Quiet).on_press(Message::No);
    focus_as(CANCEL, content, |key| pressed(key).then_some(Message::No))
}

fn plain_button(label: &str, tone: Tone) -> button::Button<'_, Message> {
    button(control_text(label))
        .padding([8, 16])
        .style(move |_, status| {
            let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
            let (background, ink) = match (tone, hovered) {
                (_, _) if status == button::Status::Disabled => {
                    (Color::TRANSPARENT, mix(PANEL, MUTED, 0.6))
                }
                (Tone::Main, false) => (ACCENT, WINDOW),
                (Tone::Main, true) => (mix(ACCENT, INK, 0.25), WINDOW),
                (Tone::Quiet, false) => (CONTROL, INK),
                (Tone::Quiet, true) => (LIFTED, INK),
            };
            flat(background, ink)
        })
}

fn choice_button<'a>(
    label: impl text::IntoFragment<'a>,
    selected: bool,
    message: Option<Message>,
) -> Element<'a, Message> {
    let content = button(control_text(label))
        .padding([8, 12])
        .style(move |_, status| control_style(selected, status));
    press(content, message)
}

/// Text over a line in the accent when selected.
fn tab_button<'a>(
    label: &'a str,
    selected: bool,
    message: Option<Message>,
) -> Element<'a, Message> {
    let line = selected
        .then(|| container(space().width(Fill).height(2)).style(|_| container::background(ACCENT)));
    let label = container(control_text(label)).padding([8, 4]);
    let content = button(stack![label].push(line.map(|line| container(line).align_bottom(Fill))))
        .padding(0)
        .style(move |_, status| button::Style {
            text_color: match status {
                _ if selected => INK,
                button::Status::Hovered | button::Status::Pressed => INK,
                _ => SECONDARY,
            },
            ..button::Style::default()
        });
    press(content, message)
}

fn icon_button<'a>(which: Icon, message: Option<Message>) -> Element<'a, Message> {
    let color = match message {
        Some(_) => INK,
        None => mix(PANEL, SECONDARY, 0.4),
    };
    let content = button(icon(which, color, Size::new(24.0, CONTROL_HEIGHT)))
        .padding(0)
        .style(|_, status| control_style(false, status));
    press(content, message)
}

fn flat(background: Color, text_color: Color) -> button::Style {
    button::Style {
        background: Some(background.into()),
        text_color,
        border: border::rounded(8).width(1).color(HAIRLINE),
        ..button::Style::default()
    }
}

/// Raised when selected, bare otherwise.
fn control_style(selected: bool, status: button::Status) -> button::Style {
    match (selected, status) {
        (true, _) => flat(LIFTED, INK),
        (false, button::Status::Hovered | button::Status::Pressed) => flat(CONTROL, INK),
        (false, _) => button::Style {
            border: border::rounded(8),
            ..flat(Color::TRANSPARENT, SECONDARY)
        },
    }
}

fn tile_style(selected: bool, status: button::Status) -> button::Style {
    let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
    let mut style = flat(if hovered { CONTROL } else { PANEL }, INK);
    if selected {
        style.border = border::rounded(8).width(2).color(ACCENT);
    }
    style
}

fn switch<'a>(on: bool, message: fn(bool) -> Message) -> Element<'a, Message> {
    let toggle = toggler(on)
        .label(if on { "On" } else { "Off" })
        .size(20)
        .text_size(13)
        .spacing(8)
        .on_toggle(message)
        .style(|_, status| {
            let (toggler::Status::Active { is_toggled }
            | toggler::Status::Hovered { is_toggled }
            | toggler::Status::Disabled { is_toggled }) = status;
            toggler::Style {
                background: if is_toggled { INK } else { LIFTED }.into(),
                background_border_width: 0.0,
                background_border_color: Color::TRANSPARENT,
                foreground: if is_toggled { WINDOW } else { SECONDARY }.into(),
                foreground_border_width: 0.0,
                foreground_border_color: Color::TRANSPARENT,
                text_color: Some(INK),
                border_radius: None,
                padding_ratio: 0.15,
            }
        });
    focus(toggle, move |key| pressed(key).then(|| message(!on)))
}

fn field<'a>(name: &'a str, control: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    row![
        text(name).size(13).color(SECONDARY).width(LABEL_WIDTH),
        control.into()
    ]
    .height(CONTROL_HEIGHT)
    .align_y(Vertical::Center)
    .into()
}

fn slider_field<'a>(
    name: &'a str,
    range: RangeInclusive<f32>,
    value: f32,
    unit: &'a str,
    step: f32,
    message: fn(f32) -> Message,
) -> Element<'a, Message> {
    let (min, max) = (*range.start(), *range.end());
    let track = slider(range, value, message).step(step).style(|_, status| {
        let filled = match status {
            slider::Status::Active => MUTED,
            slider::Status::Hovered | slider::Status::Dragged => SECONDARY,
        };
        slider::Style {
            rail: slider::Rail {
                backgrounds: (filled.into(), LIFTED.into()),
                width: 3.0,
                border: border::rounded(1),
            },
            handle: slider::Handle {
                shape: slider::HandleShape::Rectangle {
                    width: 8,
                    border_radius: border::radius(2),
                },
                background: INK.into(),
                border_width: 0.0,
                border_color: Color::TRANSPARENT,
            },
        }
    });
    let track = focus(track, move |key| {
        let by = match key {
            Named::ArrowRight | Named::ArrowUp => step,
            Named::ArrowLeft | Named::ArrowDown => -step,
            _ => return None,
        };
        Some(message((value + by).clamp(min, max)))
    });
    let figure = text(format!("{value:.1}"))
        .size(13)
        .font(MONO)
        .width(48)
        .align_x(text::Alignment::Right);
    field(
        name,
        row![track, figure, space().width(8), unit_text(unit)].align_y(Vertical::Center),
    )
}

/// The other edge and the Canvas keep their room.
fn largest_size(edges: &Edges, side: Side, pad: geometry::Pad) -> f32 {
    let (opposite, length) = match side {
        Side::Left => (&edges.right, pad.width_mm),
        Side::Right => (&edges.left, pad.width_mm),
        Side::Top => (&edges.bottom, pad.height_mm),
        Side::Bottom => (&edges.top, pad.height_mm),
    };
    let taken = if opposite.enabled {
        opposite.size_mm
    } else {
        0.0
    };
    (length - MIN_CANVAS_MM - taken)
        .floor()
        .min(*config::EDGE_SIZE_MM.end())
        .max(edges.get(side).size_mm)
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
        .padding(8)
        .style(move |_, status| {
            let focused = matches!(status, text_input::Status::Focused { .. });
            let (width, color) = match (focused, wrong) {
                (true, _) => (2.0, INK),
                (false, true) => (1.0, ERROR),
                (false, false) => (1.0, HAIRLINE),
            };
            text_input::Style {
                background: CONTROL.into(),
                border: Border {
                    color,
                    width,
                    radius: border::radius(8),
                },
                icon: SECONDARY,
                placeholder: SECONDARY,
                value: INK,
                selection: MUTED,
            }
        })
}

fn unit_text<'a>(unit: &'a str) -> text::Text<'a> {
    text(unit).size(13).color(MUTED).width(UNIT_WIDTH)
}

fn number_input<'a>(
    value: &str,
    unit: &'a str,
    wrong: bool,
    message: fn(String) -> Message,
) -> Element<'a, Message> {
    let field = input("", value, wrong, message)
        .font(MONO)
        .align_x(iced::alignment::Horizontal::Right)
        .width(72);
    // The padding of the field puts its figure under the figures of the sliders.
    row![field, unit_text(unit)]
        .spacing(8)
        .align_y(Vertical::Center)
        .into()
}

fn command_input<'a>(
    action: &Action,
    error: Option<String>,
    message: impl Fn(Action) -> Message + 'a,
) -> Option<Element<'a, Message>> {
    let Action::Command { command } = action else {
        return None;
    };
    let field = input("Shell command", command, error.is_some(), move |command| {
        message(Action::Command { command })
    });
    Some(
        column![field.font(MONO)]
            .push(error_line(error))
            .spacing(4)
            .into(),
    )
}

fn error_of(problems: &[Problem], field: Field) -> Option<String> {
    let problem = problems.iter().find(|problem| problem.field == field)?;
    Some(problem.text.clone())
}

fn field_error<'a>(error: Option<String>) -> Option<Element<'a, Message>> {
    error.map(|error| under_field(error, ERROR))
}

fn error_line<'a>(error: Option<String>) -> Option<Element<'a, Message>> {
    error.map(|error| note(error, ERROR))
}

/// A note that lines up with the control above it.
fn under_field<'a>(content: impl text::IntoFragment<'a>, color: Color) -> Element<'a, Message> {
    row![
        space().width(LABEL_WIDTH),
        container(note(content, color)).width(Fill)
    ]
    .into()
}

fn note<'a>(content: impl text::IntoFragment<'a>, color: Color) -> Element<'a, Message> {
    text(content)
        .size(13)
        .color(color)
        .wrapping(text::Wrapping::WordOrGlyph)
        .into()
}

#[derive(Clone)]
struct Choice<T> {
    name: &'static str,
    value: T,
}

impl<T> PartialEq for Choice<T> {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name
    }
}

impl<T> fmt::Display for Choice<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name)
    }
}

/// A list to pick from. The arrow keys step through it while it has the focus.
fn pick<'a, T: Clone + 'a>(
    choices: Vec<Choice<T>>,
    selected: &'static str,
    width: Length,
    message: impl Fn(T) -> Message + Clone + 'a,
) -> Element<'a, Message> {
    let current = choices.iter().position(|choice| choice.name == selected);
    let near = |step: isize| {
        let next = current?.checked_add_signed(step)?;
        choices
            .get(next)
            .map(|choice| message(choice.value.clone()))
    };
    let (previous, next) = (near(-1), near(1));
    let selected = current.map(|i| choices[i].clone());
    let list = pick_list(choices, selected, move |choice| message(choice.value))
        .text_size(13)
        .text_line_height(text::LineHeight::Absolute(LINE.into()))
        .padding(8)
        .width(width)
        .handle(pick_list::Handle::Arrow {
            size: Some(12.into()),
        })
        .style(|_, status| pick_list::Style {
            text_color: INK,
            placeholder_color: SECONDARY,
            handle_color: SECONDARY,
            background: match status {
                pick_list::Status::Active => CONTROL,
                _ => LIFTED,
            }
            .into(),
            border: border::rounded(8).width(1).color(HAIRLINE),
        })
        .menu_style(|_| iced::overlay::menu::Style {
            background: CONTROL.into(),
            border: Border {
                color: HAIRLINE,
                width: 1.0,
                radius: border::radius(8),
            },
            text_color: INK,
            selected_text_color: INK,
            selected_background: LIFTED.into(),
            shadow: iced::Shadow::default(),
        });
    focus(list, move |key| match key {
        Named::ArrowUp | Named::ArrowLeft => previous.clone(),
        Named::ArrowDown | Named::ArrowRight => next.clone(),
        _ => None,
    })
}

fn trigger_keys() -> Vec<Choice<TriggerKey>> {
    [
        TriggerKey::LeftAlt,
        TriggerKey::RightAlt,
        TriggerKey::LeftCtrl,
        TriggerKey::RightCtrl,
        TriggerKey::LeftSuper,
        TriggerKey::RightSuper,
        TriggerKey::Menu,
    ]
    .map(|value| Choice {
        name: trigger_key_name(value),
        value,
    })
    .into()
}

fn trigger_key_name(key: TriggerKey) -> &'static str {
    match key {
        TriggerKey::LeftAlt => "Left Alt",
        TriggerKey::RightAlt => "Right Alt",
        TriggerKey::LeftCtrl => "Left Ctrl",
        TriggerKey::RightCtrl => "Right Ctrl",
        TriggerKey::LeftSuper => words::LEFT_SUPER,
        TriggerKey::RightSuper => words::RIGHT_SUPER,
        TriggerKey::Menu => "Menu",
    }
}

/// Every Action, with the last custom command.
fn actions(command: Option<&String>) -> Vec<Choice<Action>> {
    let command = Action::Command {
        command: command.cloned().unwrap_or_default(),
    };
    [
        Action::Screenshot,
        Action::PlayPause,
        Action::NextTrack,
        Action::PreviousTrack,
        Action::Mute,
        Action::MicMute,
        Action::EmptyWorkspace,
        Action::Launcher,
        Action::LockScreen,
        command,
    ]
    .map(|value| Choice {
        name: action_name(&value),
        value,
    })
    .into()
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
        Action::Command { .. } => "Custom command",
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

fn short_name(side: Side) -> &'static str {
    match side {
        Side::Left => "Left",
        Side::Right => "Right",
        Side::Top => "Top",
        Side::Bottom => "Bottom",
    }
}
