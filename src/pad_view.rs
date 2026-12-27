//! Draws the touchpad with its Zones. The Overlay and settings show the same picture.

use iced::advanced::graphics::text::Paragraph;
use iced::advanced::text::{self, Paragraph as _};
use iced::alignment::Vertical;
use iced::border::Radius;
use iced::widget::canvas::{self, Frame, Geometry, LineCap, LineJoin, Path, Stroke, Text};
use iced::{Color, Font, Point, Rectangle, Renderer, Size, Theme, Vector, mouse};
use unicode_segmentation::UnicodeSegmentation;

use crate::config::{self, Action, Behavior, Config};
use crate::engine::{Level, View};
use crate::geometry::{self, Layout, Pad, Rect, Side, Zone, ZoneArea};
use crate::overlay::Status;
use crate::words;

/// Loaded by both windows, so text looks and measures the same on every system.
pub const FONTS: [&[u8]; 3] = [
    include_bytes!("../assets/fonts/IBMPlexSans-Regular.ttf"),
    include_bytes!("../assets/fonts/IBMPlexSans-Medium.ttf"),
    include_bytes!("../assets/fonts/IBMPlexMono-Regular.ttf"),
];
pub const SANS: Font = Font::with_name("IBM Plex Sans");
pub const MONO: Font = Font::with_name("IBM Plex Mono");

pub const INK: Color = Color::from_rgb8(0xec, 0xee, 0xf0);
pub const SECONDARY: Color = Color::from_rgb8(0xa9, 0xae, 0xb4);
pub const WHITE: Color = Color::from_rgb8(0xf1, 0xf3, 0xf5);
pub const ERROR: Color = Color::from_rgb8(0xf2, 0x84, 0x82);
/// Keys, and the Canvas.
pub const KEY: Color = Color::from_rgb8(0x16, 0x18, 0x1a);
/// A key that does nothing, and an edge that is off.
pub const FLAT: Color = Color::from_rgb8(0x23, 0x26, 0x29);
/// A Zone at rest.
pub const REST: Color = Color::from_rgb8(0x3a, 0x3e, 0x42);
/// Buttons, and the other Buttons of a touched Button Row.
pub const RAISED: Color = Color::from_rgb8(0x44, 0x49, 0x4e);
pub const TRACK: Color = Color::from_rgb8(0x5b, 0x60, 0x66);

pub const PLATE: Color = Color { a: 0.94, ..KEY };
/// The rim of every plate. It shows on black, where the plate itself does not.
pub const BORDER: Color = Color::from_rgb8(0x6b, 0x70, 0x76);

/// How much of its color a touched Zone takes on.
const TINT: f32 = 0.22;
pub const CORNER: f32 = 12.0;
/// Where the marks on the rim start, clear of the round corners.
const RULER_START: f32 = 16.0;
const LABEL_SIZES: [f32; 3] = [13.0, 12.0, 11.0];
const LINE_HEIGHT: f32 = 1.3;
/// How far below the baseline a line of `LINE_HEIGHT` ends, in font sizes.
const DESCENT: f32 = 0.275;
const TICK: f32 = 8.0;
const LONGEST_TICK: f32 = 12.0;
const TICK_MM: f32 = 1.7;
/// The mark in the middle is thicker and longer than the others.
const CENTER_WIDTH: f32 = 2.0;
const CENTER_LENGTH: f32 = 1.35;
const CUE: f32 = 3.0;
const BAR: f32 = 4.0;
/// Shows how far along the rim the finger is. No deeper than a tick, to leave the label free.
const THUMB: Size = Size::new(16.0, TICK);
/// The least room in which a Shape can be told from another.
const SHAPE_ROOM: f32 = 36.0;
/// Room for two lines.
const FAILURE_HEIGHT: f32 = 2.0 * 13.0 * LINE_HEIGHT;

pub struct PadView<'a> {
    pub config: &'a Config,
    pub layout: Layout,
    pub view: View,
    pub status: Option<&'a Status>,
    pub failure: Option<&'a str>,
    /// The Shape whose Action ran.
    pub shape: Option<&'a str>,
    /// Shown on the Canvas while nothing else is, not even a Shape.
    pub hint: &'a str,
    /// An edge or one of its Buttons, filled with its color.
    pub selected: Option<(Side, Option<usize>)>,
    /// Only outlines the edges, to show how much room a Shape has.
    pub ghost: bool,
}

/// For a finger that lands before the map is up: the Zone it is in, and what it does there.
pub struct Compact<'a> {
    pub config: &'a Config,
    pub layout: &'a Layout,
    /// The current touch, or the last one.
    pub view: &'a View,
    pub status: Option<&'a Status>,
    pub failure: Option<&'a str>,
    /// The Shape whose Action ran.
    pub shape: Option<&'a str>,
}

/// The largest rectangle inside `available` with the shape of `pad`.
pub fn pad_size(pad: Pad, available: Size) -> Size {
    let scale = (available.width / pad.width_mm).min(available.height / pad.height_mm);
    Size::new(pad.width_mm * scale, pad.height_mm * scale)
}

pub fn mix(from: Color, to: Color, amount: f32) -> Color {
    let part = |a: f32, b: f32| a + (b - a) * amount;
    Color::from_rgb(part(from.r, to.r), part(from.g, to.g), part(from.b, to.b))
}

/// `color`, lightened until a thin line of it shows on `background`.
fn line_on(background: Color, color: Color) -> Color {
    (0..=10)
        .map(|i| mix(color, Color::WHITE, i as f32 / 10.0))
        .find(|line| line.relative_contrast(background) >= 3.0)
        .unwrap_or(Color::WHITE)
}

pub fn rgb(color: config::Color) -> Color {
    Color::from_rgb8(color.r, color.g, color.b)
}

/// Maps millimetres to the part of `bounds` that shows the pad.
#[derive(Clone, Copy)]
pub struct Projection {
    origin: Point,
    scale: f32,
}

impl Projection {
    pub fn new(pad: Pad, bounds: Size) -> Self {
        let size = pad_size(pad, bounds);
        Self {
            origin: Point::new(
                (bounds.width - size.width) / 2.0,
                (bounds.height - size.height) / 2.0,
            ),
            scale: size.width / pad.width_mm,
        }
    }

    pub fn scale(&self) -> f32 {
        self.scale
    }

    pub fn point(&self, [x, y]: geometry::Point) -> Point {
        self.origin + Vector::new(x, y) * self.scale
    }

    pub fn mm(&self, at: Point) -> geometry::Point {
        [
            (at.x - self.origin.x) / self.scale,
            (at.y - self.origin.y) / self.scale,
        ]
    }

    pub fn rect(&self, rect: &Rect) -> Rectangle {
        Rectangle::new(
            self.point(rect.min),
            Size::new(rect.width(), rect.height()) * self.scale,
        )
    }
}

/// The colors of one Zone or Button.
#[derive(Clone, Copy)]
struct Paint {
    fill: Color,
    ink: Color,
    mark: Color,
}

impl Paint {
    fn on(fill: Color, color: Color) -> Self {
        Self {
            fill,
            ink: INK,
            mark: line_on(REST, color),
        }
    }

    fn selected(color: Color) -> Self {
        let is_readable = |ink: &Color| color.relative_contrast(*ink) >= 4.5;
        let inks = [KEY, INK, Color::BLACK];
        let ink = inks.into_iter().find(is_readable).unwrap_or(Color::WHITE);
        Self {
            fill: color,
            ink,
            mark: (6..=10)
                .map(|i| mix(color, ink, i as f32 / 10.0))
                .find(|mark| mark.relative_contrast(color) >= 3.0)
                .unwrap_or(ink),
        }
    }
}

impl<Message> canvas::Program<Message> for PadView<'_> {
    type State = ();

    fn draw(
        &self,
        _: &(),
        renderer: &Renderer,
        _: &Theme,
        bounds: Rectangle,
        _: mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        let plate = self.draw_on(&mut frame);
        draw_border(&mut frame, plate, CORNER);
        vec![frame.into_geometry()]
    }
}

impl PadView<'_> {
    /// Returns where the pad is.
    pub fn draw_on(&self, frame: &mut Frame) -> Rectangle {
        let to_px = Projection::new(self.layout.pad, frame.size());
        let plate = to_px.rect(&Rect {
            min: [0.0, 0.0],
            max: [self.layout.pad.width_mm, self.layout.pad.height_mm],
        });
        fill_cell(frame, plate, plate, CORNER, PLATE);
        for area in &self.layout.areas {
            let Zone::Edge(side) = area.zone else {
                continue;
            };
            let cell = to_px.rect(&area.rect);
            if self.ghost {
                fill_cell(frame, plate, cell, CORNER, REST);
                fill_cell(frame, plate, cell.shrink(1.0), CORNER, FLAT);
            } else {
                self.draw_edge(frame, plate, side, area, to_px);
                if let Some((_, button)) = self.selected.filter(|&(at, _)| at == side) {
                    let part = button.and_then(|i| area.buttons.get(i));
                    draw_outline(frame, plate, part.map_or(cell, |part| to_px.rect(part)));
                }
            }
        }

        let canvas = to_px.rect(&self.layout.canvas()).shrink(8.0);
        if self.view.stroke.is_empty() {
            self.draw_message(frame, canvas);
        } else {
            let points: Vec<_> = self.view.stroke.iter().map(|&p| to_px.point(p)).collect();
            draw_stroke(frame, &points, 4.0, WHITE);
            draw_failure(frame, canvas, Vertical::Bottom, self.failure);
        }
        if let Some(&tip) = self.view.stroke.last() {
            frame.fill(&Path::circle(to_px.point(tip), 9.0), WHITE);
        }
        plate
    }

    fn draw_edge(
        &self,
        frame: &mut Frame,
        plate: Rectangle,
        side: Side,
        area: &ZoneArea,
        to_px: Projection,
    ) {
        let cell = to_px.rect(&area.rect);
        let edge = self.config.edges.get(side);
        let color = rgb(edge.color);
        let rest = Paint::on(REST, color);
        let lit = Paint::on(mix(REST, color, TINT), color);
        let selected = |button| {
            let (_, part) = self.selected.filter(|&(at, _)| at == side)?;
            (part.is_none() || part == button).then(|| Paint::selected(color))
        };
        if !edge.enabled {
            let off = Paint {
                fill: FLAT,
                ink: SECONDARY,
                mark: SECONDARY,
            };
            let paint = selected(None).unwrap_or(off);
            fill_cell(frame, plate, cell, CORNER, paint.fill);
            let upright = side.long_axis() == 1;
            draw_label(frame, "Off", cell.shrink(1.0), upright, &[11.0], paint.ink);
            return;
        }
        let active = self.view.zone == Some(area.zone);
        let touch = self.view.touch.filter(|_| active);
        if let Behavior::Buttons(buttons) = &edge.behavior {
            let cells: Vec<_> = area.buttons.iter().map(|rect| to_px.rect(rect)).collect();
            let rooms = cells.iter().map(|&cell| beside_cue(side, cell).size());
            let size = shared_size(buttons.iter().map(|b| b.label.as_str()).zip(rooms));
            for (i, (button, &cell)) in buttons.iter().zip(&cells).enumerate() {
                let is_lit = active && (touch.is_none() || self.view.pressed_button == Some(i));
                let chosen = selected(Some(i));
                let paint = match chosen {
                    Some(paint) => paint,
                    None if is_lit => lit,
                    None if active => Paint::on(RAISED, color),
                    None => rest,
                };
                fill_cell(frame, plate, cell, CORNER, paint.fill);
                if is_lit {
                    draw_bar(frame, side, plate, cell, paint.mark);
                } else if chosen.is_none() {
                    draw_cue(frame, side, cell, paint.mark);
                }
                let room = beside_cue(side, cell);
                draw_label(frame, &button.label, room, false, &[size], paint.ink);
            }
            return;
        }

        let is_seek = matches!(edge.behavior, Behavior::Seek { .. });
        let paint = selected(None).unwrap_or(if active { lit } else { rest });
        fill_cell(frame, plate, cell, CORNER, paint.fill);
        if active {
            draw_bar(frame, side, plate, cell, paint.mark);
        }
        draw_ruler(frame, side, cell, to_px.scale, paint.mark, is_seek);
        let upright = cell.height > 1.5 * cell.width;
        let label = match edge.behavior {
            Behavior::Seek { seconds } => format!("Seek {seconds} s"),
            _ => behavior_name(&edge.behavior).into(),
        };
        let room = beside_ruler(side, cell, to_px.scale, is_seek);
        draw_label(frame, &label, room, upright, &LABEL_SIZES, paint.ink);
        if let Some(touch) = touch {
            draw_thumb(frame, side, plate, cell, to_px.point(touch), paint.fill);
        }
    }

    /// The latest Status in the middle of the Canvas, with a failure below it.
    fn draw_message(&self, frame: &mut Frame, area: Rectangle) {
        let failure = self.failure.map_or(0.0, |_| FAILURE_HEIGHT);
        let area_for_status = Rectangle {
            height: (area.height - failure).max(0.0),
            ..area
        };
        match self.status {
            Some(status) if let Some(readout) = Readout::of(status) => {
                readout.draw(frame, area_for_status);
            }
            Some(Status::Ran(name)) => draw_ran(frame, area_for_status, name, self.shape),
            Some(Status::ShapeUnknown) => draw_title(frame, area_for_status, NO_MATCH),
            _ => match touched_name(self.config, &self.view) {
                Some(name) if self.view.touch.is_some() => {
                    draw_title(frame, area_for_status, name);
                }
                _ if self.failure.is_none() && self.view.touch.is_none() => {
                    let shapes = self.config.shapes.iter().filter(|shape| shape.enabled);
                    let shapes: Vec<_> = shapes.map(|shape| shape.samples[0].as_slice()).collect();
                    if self.ghost || shapes.is_empty() {
                        let hint = shorten(self.hint, 13.0, SANS, area.width);
                        draw_text(frame, label(hint, area.center(), 13.0, SECONDARY, SANS));
                    } else {
                        draw_shapes(frame, area, &shapes);
                    }
                }
                _ => return draw_failure(frame, area, Vertical::Center, self.failure),
            },
        }
        draw_failure(frame, area, Vertical::Bottom, self.failure);
    }
}

impl<Message> canvas::Program<Message> for Compact<'_> {
    type State = ();

    fn draw(
        &self,
        _: &(),
        renderer: &Renderer,
        _: &Theme,
        bounds: Rectangle,
        _: mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        let plate = Rectangle::with_size(bounds.size());
        fill_cell(&mut frame, plate, plate, CORNER, PLATE);
        if let Some(Zone::Edge(side)) = self.view.zone {
            let color = line_on(REST, rgb(self.config.edges.get(side).color));
            draw_bar(&mut frame, Side::Left, plate, plate, color);
        }
        draw_border(&mut frame, plate, CORNER);

        let area = plate.shrink([8.0, 20.0]);
        let mut name = |name: &str| {
            let at = Point::new(area.x, area.center_y());
            if let Some((lines, size, _)) = fit(name, area.size(), &[16.0, 13.0]) {
                draw_text(
                    &mut frame,
                    Text {
                        align_x: text::Alignment::Left,
                        ..label(lines, at, size, INK, SANS)
                    },
                );
            }
        };
        match self.status {
            Some(status) if let Some(readout) = Readout::of(status) => {
                name(&readout.label);
                let from = Point::new(area.x + area.width, area.center_y() + 28.0 * 0.65);
                readout.draw_figure(&mut frame, from, 1.0, 28.0);
            }
            _ if self.failure.is_some() => {
                draw_failure(&mut frame, area, Vertical::Center, self.failure);
            }
            Some(Status::Ran(done)) => {
                name(done);
                if let Some(shape) = self.shape {
                    let used = text_width(done, 16.0, SANS) + 16.0;
                    if used + text_width(shape, 13.0, SANS) <= area.width {
                        let at = Point::new(area.x + area.width, area.center_y());
                        let shape = Text {
                            align_x: text::Alignment::Right,
                            ..label(shape.into(), at, 13.0, SECONDARY, SANS)
                        };
                        draw_text(&mut frame, shape);
                    }
                }
            }
            Some(Status::ShapeUnknown) => name(NO_MATCH),
            _ if !self.view.stroke.is_empty() => {
                let canvas = self.layout.canvas();
                let room = plate.shrink(8.0);
                let scale = (room.width / canvas.width()).min(room.height / canvas.height());
                let to_px = Projection {
                    origin: room.center()
                        - Vector::new(
                            canvas.min[0] + canvas.width() / 2.0,
                            canvas.min[1] + canvas.height() / 2.0,
                        ) * scale,
                    scale,
                };
                let points: Vec<_> = self.view.stroke.iter().map(|&p| to_px.point(p)).collect();
                draw_stroke(&mut frame, &points, 3.0, WHITE);
                if let Some(&tip) = points.last() {
                    frame.fill(&Path::circle(tip, 5.0), WHITE);
                }
            }
            _ => name(touched_name(self.config, self.view).unwrap_or_default()),
        }
        vec![frame.into_geometry()]
    }
}

pub const NO_MATCH: &str = "No match";

/// The Slider, Seek Strip or Button that `view` touches.
fn touched_name<'a>(config: &'a Config, view: &View) -> Option<&'a str> {
    let Zone::Edge(side) = view.zone? else {
        return None;
    };
    match &config.edges.get(side).behavior {
        Behavior::Buttons(buttons) => Some(&buttons.get(view.pressed_button?)?.label),
        behavior => Some(behavior_name(behavior)),
    }
}

fn behavior_name(behavior: &Behavior) -> &'static str {
    match behavior {
        Behavior::Volume => "Volume",
        Behavior::Brightness => "Brightness",
        Behavior::Seek { .. } => "Seek",
        Behavior::Buttons(_) => "Buttons",
    }
}

pub fn action_name(action: &Action) -> &'static str {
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

/// What ran, and below it the Shape that did it if there is room.
fn draw_ran(frame: &mut Frame, area: Rectangle, name: &str, shape: Option<&str>) {
    const LINE: f32 = 20.0;
    let fits =
        |shape: &&str| area.height >= 3.0 * LINE && text_width(shape, 13.0, SANS) <= area.width;
    let Some(shape) = shape.filter(fits) else {
        return draw_title(frame, area, name);
    };
    let above = Rectangle {
        height: area.height - LINE,
        ..area
    };
    draw_title(frame, above, name);
    let at = Point::new(area.center_x(), above.center_y() + 1.5 * LINE);
    draw_text(frame, label(shape.into(), at, 13.0, SECONDARY, SANS));
}

fn draw_title(frame: &mut Frame, area: Rectangle, name: &str) {
    if area.height < 13.0 * LINE_HEIGHT {
        return;
    }
    if let Some((lines, size, _)) = fit(name, area.size(), &[24.0, 20.0, 16.0, 13.0]) {
        draw_text(frame, label(lines, area.center(), size, INK, SANS));
    }
}

/// Seconds at the ends of the seek scale, doubled until `seconds` is on it.
fn seek_scale_end(seconds: i32) -> i64 {
    let mut end = 30;
    while end < i64::from(seconds).abs() {
        end *= 2;
    }
    end
}

/// A label, a figure and the figure on a scale. `from` and `to` are fractions of the scale.
struct Readout {
    label: String,
    figure: String,
    unit: &'static str,
    from: f32,
    to: f32,
    dim: bool,
}

impl Readout {
    fn of(status: &Status) -> Option<Self> {
        match *status {
            Status::Level {
                level,
                percent,
                muted,
            } => {
                let name = match level {
                    Level::Volume => "Volume",
                    Level::Brightness => "Brightness",
                };
                Some(Self {
                    label: if muted {
                        format!("{name}, muted")
                    } else {
                        name.into()
                    },
                    figure: percent.to_string(),
                    unit: "%",
                    from: 0.0,
                    to: percent.min(100) as f32 / 100.0,
                    dim: muted,
                })
            }
            Status::Seek { seconds } => Some(Self {
                label: "Seek".into(),
                figure: format!("{seconds:+}"),
                unit: "s",
                from: 0.5,
                to: 0.5 + seconds as f32 / seek_scale_end(seconds) as f32 / 2.0,
                dim: false,
            }),
            Status::Ran(_) | Status::ShapeUnknown | Status::Failed(_) => None,
        }
    }

    fn figure_width(&self, big: f32) -> f32 {
        let unit = (big * 0.45).max(11.0);
        text_width(&self.figure, big, MONO) + 2.0 + text_width(self.unit, unit, SANS)
    }

    /// Drops the scale first, then the label, then shrinks the figure until it fits `area`.
    fn draw(&self, frame: &mut Frame, area: Rectangle) {
        if area.width <= 0.0 || area.height <= 0.0 {
            return;
        }
        let has_scale = area.height > 110.0;
        let scale = if has_scale { 28.0 } else { 0.0 };
        let preferred = (area.height * 0.27).clamp(13.0, 44.0);
        let has_label = area.height >= (13.0 + preferred) * LINE_HEIGHT + scale;
        let top = if has_label { 13.0 * LINE_HEIGHT } else { 0.0 };
        let mut big = preferred.min((area.height - top - scale) / LINE_HEIGHT);
        while big > 1.0 && self.figure_width(big) > area.width {
            big -= 1.0;
        }
        if big <= 1.0 || self.figure_width(big) > area.width {
            return;
        }
        let y = area.center_y() - (top + big * LINE_HEIGHT + scale) / 2.0;

        if has_label {
            let above = Point::new(area.center_x(), y + top / 2.0);
            let shown = shorten(&self.label, 13.0, SANS, area.width);
            draw_text(frame, label(shown, above, 13.0, SECONDARY, SANS));
        }
        let below = y + top + big * LINE_HEIGHT;
        self.draw_figure(frame, Point::new(area.center_x(), below), 0.5, big);

        if has_scale {
            let width = (area.width * 0.62).min(260.0);
            let start = Point::new(area.center_x() - width / 2.0, below + 10.0);
            draw_scale(frame, start, width, [self.from, self.to], self.dim);
        }
    }

    /// The figure and its unit above `at`, of whose width `before` lies to the left of it.
    fn draw_figure(&self, frame: &mut Frame, at: Point, before: f32, big: f32) {
        let unit = (big * 0.45).max(11.0);
        let gap = 2.0;
        let figure_width = text_width(&self.figure, big, MONO);
        let width = figure_width + gap + text_width(self.unit, unit, SANS);
        let start = at - Vector::new(width * before, 0.0);
        let mut piece = |content: &str, x, size: f32, color, font| {
            let below_baseline = DESCENT * (big - size);
            let at = start + Vector::new(x, -below_baseline);
            draw_text(
                frame,
                Text {
                    align_x: text::Alignment::Left,
                    align_y: Vertical::Bottom,
                    ..label(content.into(), at, size, color, font)
                },
            );
        };
        let color = if self.dim { SECONDARY } else { INK };
        piece(&self.figure, 0.0, big, color, MONO);
        piece(self.unit, figure_width + gap, unit, SECONDARY, SANS);
    }
}

fn draw_failure(frame: &mut Frame, area: Rectangle, align: Vertical, failure: Option<&str>) {
    let Some(failure) = failure else {
        return;
    };
    let y = match align {
        Vertical::Bottom => area.y + area.height,
        _ => area.center_y(),
    };
    if area.height < 12.0 * LINE_HEIGHT {
        return;
    }
    let room = Size::new(area.width, FAILURE_HEIGHT.min(area.height));
    if let Some((lines, size, _)) = fit(failure, room, &[13.0, 12.0]) {
        draw_text(
            frame,
            Text {
                align_y: align,
                ..label(lines, Point::new(area.center_x(), y), size, ERROR, SANS)
            },
        );
    }
}

fn draw_scale(frame: &mut Frame, start: Point, width: f32, [from, to]: [f32; 2], dim: bool) {
    let x = |fraction: f32| start.x + width * fraction;
    for i in 0..=20 {
        let height = if i % 5 == 0 { TICK } else { TICK / 2.0 };
        let at = Point::new(x(i as f32 / 20.0) - 0.5, start.y + 6.0);
        frame.fill_rectangle(at, Size::new(1.0, height), SECONDARY);
    }
    let mut track = |from: f32, to: f32, color| {
        let at = Point::new(x(from.min(to)), start.y);
        frame.fill_rectangle(at, Size::new(width * (to - from).abs(), 3.0), color);
    };
    track(0.0, 1.0, TRACK);
    track(from, to, if dim { SECONDARY } else { INK });
    let needle = Path::new(|path| {
        path.move_to(Point::new(x(to), start.y + 4.0));
        path.line_to(Point::new(x(to) - 6.0, start.y - 6.0));
        path.line_to(Point::new(x(to) + 6.0, start.y - 6.0));
        path.close();
    });
    frame.fill(&needle, if dim { SECONDARY } else { INK });
}

fn near(a: f32, b: f32) -> bool {
    (a - b).abs() < 1.1
}

/// Fills a Zone or Button. Only the corners of the pad itself are round.
fn fill_cell(frame: &mut Frame, plate: Rectangle, cell: Rectangle, corner: f32, color: Color) {
    let (min, size, radius) = cell_shape(plate, cell, corner);
    frame.fill(&Path::rounded_rectangle(min, size, radius), color);
}

/// Shows a selected cell whatever its color is.
fn draw_outline(frame: &mut Frame, plate: Rectangle, cell: Rectangle) {
    let (min, size, radius) = cell_shape(plate, cell, CORNER);
    let inner = Rectangle::new(min, size).shrink(1.0);
    let radius = Radius {
        top_left: radius.top_left - 1.0,
        top_right: radius.top_right - 1.0,
        bottom_right: radius.bottom_right - 1.0,
        bottom_left: radius.bottom_left - 1.0,
    };
    let outline = Path::rounded_rectangle(inner.position(), inner.size(), radius);
    let line = Stroke::default().with_width(2.0).with_color(WHITE);
    frame.stroke(&outline, line);
}

pub fn cell_shape(plate: Rectangle, cell: Rectangle, corner: f32) -> (Point, Size, Radius) {
    let left = near(cell.x, plate.x);
    let right = near(cell.x + cell.width, plate.x + plate.width);
    let top = near(cell.y, plate.y);
    let bottom = near(cell.y + cell.height, plate.y + plate.height);
    let radius = |outer| {
        let radius = if outer { corner } else { 2.0 };
        radius.min(cell.width / 2.0).min(cell.height / 2.0)
    };
    let gap = |outer| if outer { 0.0 } else { 1.0 };
    let min = Point::new(cell.x + gap(left), cell.y + gap(top));
    let size = Size::new(
        (cell.width - gap(left) - gap(right)).max(0.0),
        (cell.height - gap(top) - gap(bottom)).max(0.0),
    );
    let radius = Radius {
        top_left: radius(left && top),
        top_right: radius(right && top),
        bottom_right: radius(right && bottom),
        bottom_left: radius(left && bottom),
    };
    (min, size, radius)
}

fn draw_border(frame: &mut Frame, plate: Rectangle, corner: f32) {
    let rim = plate.shrink(0.5);
    let corner = (corner - 0.5).min(rim.width / 2.0).min(rim.height / 2.0);
    frame.stroke(
        &Path::rounded_rectangle(rim.position(), rim.size(), Radius::from(corner)),
        Stroke::default().with_width(1.0).with_color(BORDER),
    );
}

/// The solid rim of a lit cell. Its ends follow the round corners of the plate.
fn draw_bar(frame: &mut Frame, side: Side, plate: Rectangle, cell: Rectangle, color: Color) {
    const STEPS: i32 = 8;
    let (_, long) = from_rim(side, cell);
    let corner = CORNER.min(cell.width / 2.0).min(cell.height / 2.0);
    let ends = outer_ends(side, plate, cell);
    let inset = |outer, depth: f32| {
        if outer {
            let up = (corner - depth).max(0.0);
            corner - (corner * corner - up * up).sqrt()
        } else {
            1.0
        }
    };
    // Closer together at the rim, where the corner bends most.
    let depths = (0..=STEPS).map(|i| BAR * (i as f32 / STEPS as f32).powi(2));
    let at = |along, depth| {
        let mark = rim_mark(side, cell, along, 0.0, depth);
        match side {
            Side::Left => Point::new(mark.x + mark.width, mark.y),
            Side::Top => Point::new(mark.x, mark.y + mark.height),
            Side::Right | Side::Bottom => mark.position(),
        }
    };
    let path = Path::new(|path| {
        path.move_to(at(inset(ends[0], BAR), BAR));
        for depth in depths.clone().rev() {
            path.line_to(at(inset(ends[0], depth), depth));
        }
        for depth in depths {
            path.line_to(at(long - inset(ends[1], depth), depth));
        }
        path.close();
    });
    frame.fill(&path, color);
}

/// Whether each end of the rim of `cell` is a corner of the plate.
fn outer_ends(side: Side, plate: Rectangle, cell: Rectangle) -> [bool; 2] {
    let (plate, cell) = match side.long_axis() {
        0 => ((plate.x, plate.width), (cell.x, cell.width)),
        _ => ((plate.y, plate.height), (cell.y, cell.height)),
    };
    [
        near(cell.0, plate.0),
        near(cell.0 + cell.1, plate.0 + plate.1),
    ]
}

fn draw_thumb(
    frame: &mut Frame,
    side: Side,
    plate: Rectangle,
    cell: Rectangle,
    finger: Point,
    below: Color,
) {
    const GAP: f32 = 2.0;
    let (_, long) = from_rim(side, cell);
    let along = match side.long_axis() {
        0 => finger.x - cell.x,
        _ => finger.y - cell.y,
    };
    let [start, end] = outer_ends(side, plate, cell)
        .map(|outer| if outer { CORNER } else { GAP } + THUMB.width / 2.0);
    let along = along.min(long - end).max(start) - THUMB.width / 2.0;
    let gap = rim_mark(side, cell, along - GAP, THUMB.width + 2.0 * GAP, BAR);
    frame.fill_rectangle(gap.position(), gap.size(), below);
    let thumb = rim_mark(side, cell, along, THUMB.width, THUMB.height);
    let thumb = Path::rounded_rectangle(thumb.position(), thumb.size(), Radius::from(2.0));
    frame.fill(&thumb, INK);
}

/// How deep and how long a cell is, seen from the rim.
fn from_rim(side: Side, cell: Rectangle) -> (f32, f32) {
    match side.long_axis() {
        0 => (cell.height, cell.width),
        _ => (cell.width, cell.height),
    }
}

/// A mark on the rim that reaches `depth` into the cell, `along` it from its start.
fn rim_mark(side: Side, cell: Rectangle, along: f32, length: f32, depth: f32) -> Rectangle {
    let (deep, _) = from_rim(side, cell);
    let from_rim = match side {
        Side::Left | Side::Top => 0.0,
        Side::Right | Side::Bottom => deep - depth,
    };
    let (offset, size) = match side.long_axis() {
        0 => (Vector::new(along, from_rim), Size::new(length, depth)),
        _ => (Vector::new(from_rim, along), Size::new(depth, length)),
    };
    Rectangle::new(cell.position() + offset, size)
}

/// Millimetre marks along the rim. They say "slide here" and carry the color of the Zone. A Seek
/// Strip has a middle, which a Slider has not.
fn draw_ruler(
    frame: &mut Frame,
    side: Side,
    cell: Rectangle,
    scale: f32,
    color: Color,
    has_center: bool,
) {
    let (deep, long) = from_rim(side, cell);
    let [tick, center] = [false, true].map(|center| mark_depth(tick(scale, center), deep));
    let step = 2.0 * scale;
    let reach = ((long / 2.0 - RULER_START) / step) as i32;
    for i in -reach..=reach {
        let (thick, depth) = match i {
            0 if has_center => (CENTER_WIDTH, center),
            _ if i % 5 == 0 => (1.0, tick),
            _ => (1.0, tick / 2.0),
        };
        let along = long / 2.0 + i as f32 * step - thick / 2.0;
        let mark = rim_mark(side, cell, along, thick, depth);
        frame.fill_rectangle(mark.position(), mark.size(), color);
    }
}

/// The color of a Button at rest, on the side of the Canvas. The rim is for marks that a finger
/// slides along.
fn draw_cue(frame: &mut Frame, side: Side, cell: Rectangle, color: Color) {
    let cell = cell.shrink(1.0);
    let (_, long) = from_rim(side, cell);
    let mark = rim_mark(opposite(side), cell, 0.0, long, CUE);
    frame.fill_rectangle(mark.position(), mark.size(), color);
}

fn opposite(side: Side) -> Side {
    match side {
        Side::Left => Side::Right,
        Side::Right => Side::Left,
        Side::Top => Side::Bottom,
        Side::Bottom => Side::Top,
    }
}

fn beside_cue(side: Side, cell: Rectangle) -> Rectangle {
    let toward_rim = match side {
        Side::Left => Vector::new(-1.0, 0.0),
        Side::Right => Vector::new(1.0, 0.0),
        Side::Top => Vector::new(0.0, -1.0),
        Side::Bottom => Vector::new(0.0, 1.0),
    };
    cell.shrink([4.0, 5.0]) + toward_rim * (CUE / 2.0)
}

/// How far a mark every 10 mm reaches into the cell, or the one in the middle.
fn tick(scale: f32, center: bool) -> f32 {
    let tick = (TICK_MM * scale).clamp(TICK, LONGEST_TICK);
    if center { tick * CENTER_LENGTH } else { tick }
}

/// Marks get shorter in a thin cell, so that a line of the smallest label fits beside them.
fn mark_depth(full: f32, deep: f32) -> f32 {
    let label = LABEL_SIZES[LABEL_SIZES.len() - 1] * LINE_HEIGHT;
    (deep - label).clamp(2.0, full)
}

fn beside_ruler(side: Side, cell: Rectangle, scale: f32, has_center: bool) -> Rectangle {
    let mut area = cell.shrink(4.0);
    let (deep, _) = from_rim(side, cell);
    let taken = mark_depth(tick(scale, has_center), deep).max(BAR) - 4.0;
    match side {
        Side::Left => area.x += taken,
        Side::Top => area.y += taken,
        Side::Right | Side::Bottom => {}
    }
    match side.long_axis() {
        1 => area.width -= taken,
        _ => area.height -= taken,
    }
    area
}

/// The number of columns that gives each of `count` cells the most room, and that room.
fn grid(count: usize, area: Size) -> (usize, f32) {
    let room = |columns: usize| {
        let rows = count.div_ceil(columns);
        let room = (area.width / columns as f32).min(area.height / rows as f32);
        (columns, room)
    };
    (1..=count)
        .map(room)
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .unwrap_or((1, 0.0))
}

/// The first Shapes, as many as can be told apart in `area`.
fn draw_shapes(frame: &mut Frame, area: Rectangle, shapes: &[&[geometry::Point]]) {
    let fits = |&count: &usize| grid(count, area.size()).1 >= SHAPE_ROOM;
    let Some(count) = (1..=shapes.len()).rev().find(fits) else {
        return;
    };
    let (columns, room) = grid(count, area.size());
    let rows = count.div_ceil(columns);
    let size = 8.0 + 0.45 * room;
    let pitch = area.width / columns as f32;
    for (row, shapes) in shapes[..count].chunks(columns).enumerate() {
        let y = area.y + area.height * (row as f32 + 0.5) / rows as f32;
        for (i, shape) in shapes.iter().enumerate() {
            let from_middle = i as f32 - (shapes.len() - 1) as f32 / 2.0;
            let at = Point::new(area.center_x() + pitch * from_middle, y);
            let line = (size * 0.065).clamp(2.0, 5.0);
            draw_fitted(frame, shape, at, Size::new(size, size), line, INK);
        }
    }
}

/// A stroke around `center`, as large as fits `room`.
pub fn draw_fitted(
    frame: &mut Frame,
    points: &[geometry::Point],
    center: Point,
    room: Size,
    line: f32,
    color: Color,
) {
    let range = |axis: usize| {
        let values = points.iter().map(|p| p[axis]);
        let min = values.clone().fold(f32::INFINITY, f32::min);
        (min, values.fold(f32::NEG_INFINITY, f32::max))
    };
    let ((left, right), (top, bottom)) = (range(0), range(1));
    let scale = (room.width / (right - left).max(1.0)).min(room.height / (bottom - top).max(1.0));
    let middle = [(left + right) / 2.0, (top + bottom) / 2.0];
    let points: Vec<_> = points
        .iter()
        .map(|p| center + Vector::new(p[0] - middle[0], p[1] - middle[1]) * scale)
        .collect();
    draw_stroke(frame, &points, line, color);
}

pub fn draw_stroke(frame: &mut Frame, points: &[Point], width: f32, color: Color) {
    let Some((&first, rest)) = points.split_first() else {
        return;
    };
    let path = Path::new(|path| {
        path.move_to(first);
        for &point in rest {
            path.line_to(point);
        }
    });
    let stroke = Stroke::default()
        .with_width(width)
        .with_color(color)
        .with_line_cap(LineCap::Round)
        .with_line_join(LineJoin::Round);
    frame.stroke(&path, stroke);
}

fn label(content: String, position: Point, size: f32, color: Color, font: Font) -> Text {
    Text {
        content,
        position,
        color,
        size: size.into(),
        line_height: text::LineHeight::Relative(LINE_HEIGHT),
        font,
        align_x: text::Alignment::Center,
        align_y: Vertical::Center,
        ..Text::default()
    }
}

/// iced lays out a single right-to-left line in the wrong place, or endlessly far away, unless its
/// alignment is the default one.
fn draw_text(frame: &mut Frame, mut text: Text) {
    if !text.content.contains('\n') {
        let before = match text.align_x {
            text::Alignment::Center => 0.5,
            text::Alignment::Right => 1.0,
            _ => 0.0,
        };
        text.position.x -= before * text_width(&text.content, text.size.0, text.font);
        text.align_x = text::Alignment::Default;
    }
    frame.fill_text(text);
}

/// Centred in `area`. `upright` turns it to read from bottom to top.
fn draw_label(
    frame: &mut Frame,
    content: &str,
    area: Rectangle,
    upright: bool,
    sizes: &[f32],
    ink: Color,
) {
    let mut room = area.size();
    if upright {
        room = Size::new(room.height, room.width);
    }
    let Some((content, size, _)) = fit(content, room, sizes) else {
        return;
    };
    if upright {
        frame.with_save(|frame| {
            frame.translate(area.center() - Point::ORIGIN);
            frame.rotate(-std::f32::consts::FRAC_PI_2);
            draw_text(frame, label(content, Point::ORIGIN, size, ink, SANS));
        });
    } else {
        draw_text(frame, label(content, area.center(), size, ink, SANS));
    }
}

pub fn text_width(content: &str, size: f32, font: Font) -> f32 {
    Paragraph::with_text(text::Text {
        content,
        bounds: Size::INFINITE,
        size: size.into(),
        line_height: text::LineHeight::default(),
        font,
        align_x: text::Alignment::Default,
        align_y: Vertical::Top,
        shaping: text::Shaping::default(),
        wrapping: text::Wrapping::None,
    })
    .min_width()
}

/// The largest size at which every label of a Button Row fits, so that a row has one size.
fn shared_size<'a>(labels: impl Iterator<Item = (&'a str, Size)> + Clone) -> f32 {
    let fits = |size: f32| {
        labels
            .clone()
            .all(|(content, room)| fit(content, room, &[size]).is_none_or(|(_, _, cut)| !cut))
    };
    let smallest = LABEL_SIZES[LABEL_SIZES.len() - 1];
    LABEL_SIZES
        .into_iter()
        .find(|&size| fits(size))
        .unwrap_or(smallest)
}

/// Breaks `content` between words at the largest size that fits `room`, or cuts it at the
/// smallest, down to one letter and an ellipsis. `None` without `content`. The flag tells whether
/// it was cut.
fn fit(content: &str, room: Size, sizes: &[f32]) -> Option<(String, f32, bool)> {
    let width = |line: &str, size| text_width(line, size, SANS);
    let wrap = |size: f32| {
        let mut lines: Vec<String> = Vec::new();
        for word in content.split_whitespace() {
            match lines.last_mut() {
                Some(line) if width(&format!("{line} {word}"), size) <= room.width => {
                    *line += " ";
                    *line += word;
                }
                _ => lines.push(word.into()),
            }
        }
        lines
    };
    let max_lines = |size: f32| (room.height / (size * LINE_HEIGHT)) as usize;
    for &size in sizes {
        let lines = wrap(size);
        if lines.len() <= max_lines(size)
            && lines.iter().all(|line| width(line, size) <= room.width)
        {
            return Some((lines.join("\n"), size, false));
        }
    }

    let size = *sizes.last()?;
    let mut lines = wrap(size);
    let last = max_lines(size).max(1).min(lines.len()).checked_sub(1)?;
    let rest = lines.split_off(last).join(" ");
    lines.push(rest);
    let mut was_cut = false;
    for line in &mut lines {
        let cut = shorten(line, size, SANS, room.width);
        let cut = match line.graphemes(true).next() {
            Some(first) if cut.is_empty() => format!("{first}…"),
            _ => cut,
        };
        was_cut |= cut != *line;
        *line = cut;
    }
    Some((lines.join("\n"), size, was_cut))
}

/// One line, cut with an ellipsis if it is wider than `width`. Empty if nothing fits.
pub fn shorten(content: &str, size: f32, font: Font, width: f32) -> String {
    cut_to_fit(content, |text| text_width(text, size, font) <= width)
}

/// Wrapped as a text widget wraps it, and cut with an ellipsis if it is taller than `room`.
pub fn shorten_lines(content: &str, size: f32, font: Font, room: Size) -> String {
    let height = |content: &str| {
        Paragraph::with_text(text::Text {
            content,
            bounds: Size::new(room.width, f32::INFINITY),
            size: size.into(),
            line_height: text::LineHeight::default(),
            font,
            align_x: text::Alignment::Default,
            align_y: Vertical::Top,
            shaping: text::Shaping::default(),
            wrapping: text::Wrapping::WordOrGlyph,
        })
        .min_bounds()
        .height
    };
    cut_to_fit(content, |text| height(text) <= room.height)
}

/// `content` if it `fits`, or its longest start that fits with an ellipsis. Empty if nothing does.
fn cut_to_fit(content: &str, fits: impl Fn(&str) -> bool) -> String {
    if fits(content) {
        return content.into();
    }
    let letters: Vec<&str> = content.graphemes(true).collect();
    let cut = |count: usize| format!("{}…", letters[..count].concat().trim_end());
    let (mut fitting, mut too_long) = (0, letters.len());
    while too_long - fitting > 1 {
        let middle = (fitting + too_long) / 2;
        if fits(&cut(middle)) {
            fitting = middle;
        } else {
            too_long = middle;
        }
    }
    if fitting == 0 {
        return String::new();
    }
    cut(fitting)
}

#[cfg(test)]
mod tests {
    use iced::Element;

    use super::*;
    use crate::config::Button;
    use crate::headless::{Picture, RIGHT_TO_LEFT, Screen, is_ink, load_fonts};

    fn over(top: Color, below: Color) -> Color {
        mix(below, top, top.a)
    }

    const PAD: Pad = Pad {
        width_mm: 101.0,
        height_mm: 52.0,
    };
    const FULL: Size = Size::new(480.0, 247.0);

    fn with_buttons(labels: &[&str]) -> Config {
        let mut config = Config::default();
        let buttons = labels.iter().map(|&label| Button {
            label: label.into(),
            action: Action::Mute,
        });
        config.edges.top.behavior = Behavior::Buttons(buttons.collect());
        config
    }

    fn draw(
        config: &Config,
        view: View,
        status: Option<&Status>,
        failure: Option<&str>,
    ) -> Picture {
        draw_at(FULL, config, view, status, failure)
    }

    fn draw_at(
        size: Size,
        config: &Config,
        view: View,
        status: Option<&Status>,
        failure: Option<&str>,
    ) -> Picture {
        let picture = PadView {
            config,
            layout: Layout::new(&config.edges, PAD),
            view,
            status,
            failure,
            shape: None,
            hint: "",
            selected: None,
            ghost: false,
        };
        let picture = canvas::Canvas::new(picture)
            .width(size.width)
            .height(size.height);
        Screen::new(size).draw(Element::<()>::from(picture))
    }

    fn draw_compact(status: Option<&Status>, failure: Option<&str>) -> Picture {
        let config = Config::default();
        let compact = Compact {
            config: &config,
            layout: &Layout::new(&config.edges, PAD),
            view: &View::default(),
            status,
            failure,
            shape: None,
        };
        let size = Size::new(260.0, 72.0);
        let compact = canvas::Canvas::new(compact)
            .width(size.width)
            .height(size.height);
        Screen::new(size).draw(Element::<()>::from(compact))
    }

    #[test]
    fn right_to_left_text_is_drawn_in_its_place() {
        let is_error = |[r, g, _]: [u8; 3]| r > 0xb0 && g < 0xa0;
        for name in RIGHT_TO_LEFT {
            let config = with_buttons(&[name, "OK"]);
            let layout = Layout::new(&config.edges, PAD);
            let to_px = Projection::new(PAD, FULL);
            let centered = |ink: Option<Rectangle>, area: Rectangle| {
                let ink = ink.unwrap_or_else(|| panic!("{name}: nothing drawn"));
                let off = ink.center_x() - area.center_x();
                assert!(off.abs() < 4.0, "{name}: {off} px off the center");
                assert!(ink.is_within(&area), "{name}: {ink:?} outside {area:?}");
            };

            let ran = Status::Ran(name.into());
            let picture = draw(&config, View::default(), Some(&ran), None);
            picture.save(&format!("rtl-{}", name.len()));
            let row = layout.areas.iter().find(|area| !area.buttons.is_empty());
            let button = to_px.rect(&row.unwrap().buttons[0]);
            centered(picture.find(button, is_ink), button);
            let canvas = to_px.rect(&layout.canvas());
            centered(picture.find(canvas, is_ink), canvas);
            let picture = draw(&config, View::default(), None, Some(name));
            centered(picture.find(canvas, is_error), canvas);

            let all = Rectangle::with_size(Size::new(260.0, 72.0));
            let ink = draw_compact(Some(&ran), None).find(all.shrink(4.0), is_ink);
            let start = ink.unwrap_or_else(|| panic!("{name}: nothing drawn")).x;
            assert!((start - 20.0).abs() < 4.0, "{name}: starts at {start}");
            let picture = draw_compact(None, Some(name));
            centered(picture.find(all, is_error), all);
        }
    }

    #[test]
    fn the_marks_of_a_seek_strip_leave_its_label_free() {
        let is_green = |[r, g, _]: [u8; 3]| i32::from(g) - i32::from(r) > 60;
        let config = Config::default();
        for width in [150.0, 200.0, 250.0, 312.0, 400.0, 480.0] {
            let size = pad_size(PAD, Size::new(width, 1000.0));
            let size = Size::new(size.width.round(), size.height.round());
            for zone in [None, Some(Zone::Edge(Side::Bottom))] {
                let view = View {
                    zone,
                    ..View::default()
                };
                let picture = draw_at(size, &config, view, None, None);
                picture.save(&format!("seek-{width}-{}", zone.is_some()));
                let layout = Layout::new(&config.edges, PAD);
                let strip = layout
                    .areas
                    .iter()
                    .find(|a| a.zone == Zone::Edge(Side::Bottom));
                let strip = Projection::new(PAD, size).rect(&strip.unwrap().rect);
                let middle = Rectangle {
                    x: strip.center_x() - 24.0,
                    width: 48.0,
                    ..strip
                };
                let label = picture.find(middle, is_ink).unwrap();
                let marks = picture.find(middle, is_green).unwrap();
                assert!(
                    label.y + label.height <= marks.y,
                    "{width} {zone:?}: {label:?} {marks:?}"
                );
            }
        }
    }

    #[test]
    fn marks_sit_on_the_outer_rim() {
        let cell = Rectangle::new(Point::new(10.0, 20.0), Size::new(100.0, 60.0));
        let mark = |side| rim_mark(side, cell, 5.0, 16.0, 8.0);
        let expected = |x, y, width, height| Rectangle {
            x,
            y,
            width,
            height,
        };
        assert_eq!(mark(Side::Left), expected(10.0, 25.0, 8.0, 16.0));
        assert_eq!(mark(Side::Right), expected(102.0, 25.0, 8.0, 16.0));
        assert_eq!(mark(Side::Top), expected(15.0, 20.0, 16.0, 8.0));
        assert_eq!(mark(Side::Bottom), expected(15.0, 72.0, 16.0, 8.0));
    }

    #[test]
    fn a_slider_marks_where_the_finger_is() {
        let config = Config::default();
        let to_px = Projection::new(PAD, FULL);
        let is_white = |[r, g, b]: [u8; 3]| r.min(g).min(b) > 0xd0;
        for y in [15.0, 35.0] {
            let touch = [PAD.width_mm - 3.0, y];
            let view = |touch| View {
                zone: Some(Zone::Edge(Side::Right)),
                touch,
                ..View::default()
            };
            let mark = Rectangle::new(to_px.point(touch), Size::ZERO).expand(8.0);
            let marked = |view| draw(&config, view, None, None).find(mark, is_white);
            assert!(marked(view(Some(touch))).is_some());
            assert_eq!(marked(view(None)), None);
        }
    }

    #[test]
    fn the_rim_follows_the_round_corners() {
        let config = Config::default();
        let view = View {
            zone: Some(Zone::Edge(Side::Right)),
            ..View::default()
        };
        for size in [FULL, Size::new(260.0, 72.0)] {
            let mut screen = Screen::new(size);
            screen.background = Color::WHITE;
            let layout = Layout::new(&config.edges, PAD);
            let picture = if size == FULL {
                let pad = PadView {
                    config: &config,
                    layout: Layout::new(&config.edges, pad_of(size)),
                    view: view.clone(),
                    status: None,
                    failure: None,
                    hint: "",
                    selected: None,
                    ghost: false,
                    shape: None,
                };
                let pad = canvas::Canvas::new(pad)
                    .width(size.width)
                    .height(size.height);
                screen.draw(Element::<()>::from(pad))
            } else {
                let compact = Compact {
                    config: &config,
                    layout: &layout,
                    view: &view,
                    status: None,
                    failure: None,
                    shape: None,
                };
                let compact = canvas::Canvas::new(compact)
                    .width(size.width)
                    .height(size.height);
                screen.draw(Element::<()>::from(compact))
            };
            for x in 0..12 {
                for y in 0..12 {
                    let from_center = |i: i32| 12.0 - (i as f32 + 0.5);
                    let distance = from_center(x).hypot(from_center(y));
                    for (right, bottom) in
                        [(false, false), (true, false), (false, true), (true, true)]
                    {
                        let at = |i: i32, end: bool, length: f32| {
                            if end {
                                length - 1.0 - i as f32
                            } else {
                                i as f32
                            }
                        };
                        let at = Point::new(at(x, right, size.width), at(y, bottom, size.height));
                        let pixel = Rectangle::new(at, Size::new(1.0, 1.0));
                        let is =
                            |wanted: fn([u8; 3]) -> bool| picture.find(pixel, wanted).is_some();
                        if distance > 12.8 {
                            assert!(is(|p| p == [0xff; 3]), "{size:?} {at:?}");
                        } else if distance > 11.5 && x.min(y) >= 2 {
                            // `PLATE` is darker than `BORDER`, and shows where the two part.
                            assert!(
                                is(|p| p.into_iter().any(|part| part >= 98)),
                                "{size:?} {at:?}"
                            );
                        }
                    }
                }
            }
        }
    }

    /// A pad with the proportions of `size`, so that it fills the picture.
    fn pad_of(size: Size) -> Pad {
        Pad {
            width_mm: PAD.width_mm,
            height_mm: PAD.width_mm * size.height / size.width,
        }
    }

    #[test]
    fn a_touch_is_named_after_its_button_or_edge() {
        let config = with_buttons(&["One", "Two"]);
        let name = |zone, pressed_button| {
            let view = View {
                zone: Some(zone),
                pressed_button,
                ..View::default()
            };
            touched_name(&config, &view).map(str::to_owned)
        };
        let top = Zone::Edge(Side::Top);
        assert_eq!(name(top, Some(1)).as_deref(), Some("Two"));
        assert_eq!(name(top, None), None);
        assert_eq!(
            name(Zone::Edge(Side::Left), None).as_deref(),
            Some("Brightness")
        );
        assert_eq!(name(Zone::Canvas, None), None);
    }

    #[test]
    fn text_is_readable_on_any_zone_color_and_wallpaper() {
        let steps = [0, 51, 102, 128, 153, 204, 255];
        for r in steps {
            for g in steps {
                for b in steps {
                    let color = Color::from_rgb8(r, g, b);
                    let lit = mix(REST, color, TINT);
                    let contrast = lit.relative_contrast(INK);
                    assert!(contrast >= 4.5, "{r} {g} {b}: {contrast}");
                    let contrast = color.relative_contrast(Paint::selected(color).ink);
                    assert!(contrast >= 4.5, "{r} {g} {b} selected: {contrast}");
                    let contrast = color.relative_contrast(Paint::selected(color).mark);
                    assert!(contrast >= 3.0, "{r} {g} {b} marks: {contrast}");
                    let contrast = REST.relative_contrast(line_on(REST, color));
                    assert!(contrast >= 3.0, "{r} {g} {b} line: {contrast}");
                }
            }
        }
        for fill in [REST, RAISED] {
            assert!(fill.relative_contrast(INK) >= 4.5);
        }
        let black = Color::BLACK;
        assert!(BORDER.relative_contrast(black) >= 3.0);
        assert!(BORDER.relative_contrast(over(PLATE, black)) >= 3.0);
        for wallpaper in [Color::BLACK, Color::WHITE] {
            for ink in [INK, SECONDARY, ERROR, WHITE] {
                let contrast = over(PLATE, wallpaper).relative_contrast(ink);
                assert!(contrast >= 4.5, "{ink:?} on {wallpaper:?}: {contrast}");
            }
        }
    }

    #[test]
    fn a_button_row_has_one_label_size() {
        load_fonts();
        let room = Size::new(58.0, 50.0);
        let size = |labels: &[&'static str]| shared_size(labels.iter().map(|&l| (l, room)));
        assert_eq!(size(&["Mute", "Mic mute"]), 13.0);
        assert!(size(&["Mute", "Screenshot"]) < 13.0);
        assert_eq!(size(&["Mute", "Donaudampfschifffahrt"]), 11.0);
    }

    #[test]
    fn an_ellipsis_typed_in_a_label_is_not_a_cut() {
        load_fonts();
        let room = Size::new(100.0, 40.0);
        let size = |labels: &[&'static str]| shared_size(labels.iter().map(|&l| (l, room)));
        assert_eq!(size(&["Mute", "More"]), 13.0);
        assert_eq!(size(&["Mute", "More…"]), 13.0);
    }

    #[test]
    fn the_default_labels_are_never_cut() {
        load_fonts();
        let config = Config::default();
        let layout = Layout::new(&config.edges, PAD);
        for width in [440.0, 480.0, 660.0, 926.0] {
            let to_px = Projection::new(PAD, pad_size(PAD, Size::new(width, 1000.0)));
            for area in &layout.areas {
                let Zone::Edge(side) = area.zone else {
                    continue;
                };
                let cell = to_px.rect(&area.rect);
                let labels: Vec<_> = match &config.edges.get(side).behavior {
                    Behavior::Buttons(buttons) => {
                        let rooms = area.buttons.iter();
                        let rooms = rooms.map(|rect| beside_cue(side, to_px.rect(rect)).size());
                        let labels = buttons.iter().map(|button| button.label.as_str());
                        labels.zip(rooms).collect()
                    }
                    behavior => {
                        let is_seek = matches!(behavior, Behavior::Seek { .. });
                        let room = beside_ruler(side, cell, to_px.scale, is_seek).size();
                        let room = match side.long_axis() {
                            1 => Size::new(room.height, room.width),
                            _ => room,
                        };
                        vec![(behavior_name(behavior), room)]
                    }
                };
                for (label, room) in labels {
                    let (shown, ..) = fit(label, room, &LABEL_SIZES).expect(label);
                    assert_eq!(shown.replace('\n', " "), label, "{width}");
                }
            }
        }
    }

    #[test]
    fn the_seek_scale_holds_every_distance() {
        assert_eq!([0, 30, -31, 60].map(seek_scale_end), [30, 30, 60, 60]);
        assert!(seek_scale_end(i32::MIN) >= 1 << 31);
    }

    #[test]
    fn labels_fit_their_room() {
        load_fonts();
        let fits = |content, width, height| fit(content, Size::new(width, height), &LABEL_SIZES);
        assert_eq!(
            fits("Mute", 100.0, 40.0),
            Some(("Mute".into(), 13.0, false))
        );
        assert_eq!(
            fits("Empty workspace", 80.0, 40.0),
            Some(("Empty\nworkspace".into(), 13.0, false))
        );
        let long = "Donaudampfschifffahrtsgesellschaft ".repeat(50);
        let (cut, size, _) = fits(&long, 60.0, 40.0).unwrap();
        assert!(cut.ends_with('…'));
        assert!(cut.lines().all(|line| text_width(line, size, SANS) <= 60.0));
        let (cut, ..) = fits(
            "The command could not be started because it was not found",
            90.0,
            30.0,
        )
        .unwrap();
        assert!(
            cut.starts_with("The command\n") && cut.ends_with('…'),
            "{cut}"
        );
        assert_eq!(shorten("Volume", 13.0, SANS, 0.0), "");
        assert_eq!(
            fits("Volume", 60.0, 5.0),
            Some(("Volume".into(), 11.0, false))
        );
        for name in ["Volume", "暗い画面"] {
            let (cut, ..) = fits(name, 5.0, 40.0).unwrap();
            let first = name.chars().next().unwrap();
            assert_eq!(cut, format!("{first}…"));
        }
        assert_eq!(fits(" ", 60.0, 40.0), Some((String::new(), 13.0, false)));
    }

    #[test]
    fn a_cut_keeps_whole_letters() {
        load_fonts();
        let family = "👨\u{200d}👩\u{200d}👧\u{200d}👦";
        let words = [
            "e\u{301}".repeat(30),
            family.repeat(10),
            "क्षत्रिय".repeat(10),
            "🇩🇪".repeat(10),
        ];
        let joins =
            |c: char| matches!(c, '\u{200d}' | '\u{300}'..='\u{36f}' | '\u{93e}'..='\u{94d}');
        let mut bad = Vec::new();
        for content in &words {
            for width in (5..200).step_by(3) {
                let cuts = [
                    shorten(content, 13.0, SANS, width as f32),
                    fit(content, Size::new(width as f32, 20.0), &[13.0])
                        .unwrap()
                        .0,
                ];
                for cut in cuts {
                    let Some(kept) = cut.strip_suffix('…') else {
                        continue;
                    };
                    let next = content[kept.len()..].chars().next();
                    let flags = kept
                        .chars()
                        .filter(|c| ('\u{1f1e6}'..='\u{1f1ff}').contains(c));
                    if next.is_some_and(joins)
                        || kept.ends_with('\u{200d}')
                        || flags.count() % 2 == 1
                    {
                        bad.push(format!("{width}px: {kept:?}"));
                    }
                }
            }
        }
        assert!(bad.is_empty(), "{bad:#?}");
        let at_most = |count| move |text: &str| text.chars().count() <= count;
        assert_eq!(cut_to_fit("e\u{301}x", at_most(2)), "");
        assert_eq!(cut_to_fit("e\u{301}xy", at_most(3)), "e\u{301}…");
    }

    #[test]
    fn the_picture_keeps_the_pads_aspect_ratio() {
        let pad = Pad {
            width_mm: 100.0,
            height_mm: 50.0,
        };
        assert_eq!(
            pad_size(pad, Size::new(400.0, 400.0)),
            Size::new(400.0, 200.0)
        );
        assert_eq!(
            pad_size(pad, Size::new(400.0, 100.0)),
            Size::new(200.0, 100.0)
        );
        let to_px = Projection::new(pad, Size::new(400.0, 100.0));
        assert_eq!(to_px.point([100.0, 50.0]), Point::new(300.0, 100.0));
        assert_eq!(to_px.mm(Point::new(300.0, 100.0)), [100.0, 50.0]);
    }
}
