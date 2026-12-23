//! Draws the touchpad with its Zones. The Overlay and settings show the same picture.

use iced::advanced::graphics::cache::{Cached as _, Group};
use iced::advanced::graphics::text::Paragraph;
use iced::advanced::text::{self, Paragraph as _};
use iced::alignment::Vertical;
use iced::border::Radius;
use iced::widget::canvas::{self, Frame, Geometry, LineCap, LineJoin, Path, Stroke, Text};
use iced::{Color, Font, Point, Rectangle, Renderer, Size, Theme, Vector, mouse};

use crate::config::{self, Behavior, Config};
use crate::engine::{Level, View};
use crate::geometry::{self, Layout, Pad, Rect, Side, Zone};
use crate::overlay::Status;

/// Loaded by both windows, so text looks and measures the same on every system.
pub const FONTS: [&[u8]; 3] = [
    include_bytes!("../assets/fonts/IBMPlexSans-Regular.ttf"),
    include_bytes!("../assets/fonts/IBMPlexSans-Medium.ttf"),
    include_bytes!("../assets/fonts/IBMPlexMono-Regular.ttf"),
];
pub const SANS: Font = Font::with_name("IBM Plex Sans");
pub const MONO: Font = Font::with_name("IBM Plex Mono");

pub const INK: Color = Color::from_rgb8(0xed, 0xed, 0xed);
pub const SECONDARY: Color = Color::from_rgb8(0xa1, 0xa1, 0xa6);
pub const HAIRLINE: Color = Color { a: 0.08, ..INK };
pub const ACCENT: Color = Color::from_rgb8(0xff, 0x8a, 0x3d);
pub const ERROR: Color = Color::from_rgb8(0xf2, 0x84, 0x82);

pub const PLATE: Color = Color::from_rgba8(0x0f, 0x0f, 0x10, 0.94);
/// A Zone at rest, and the other Buttons of a touched Button Row.
const REST: Color = Color::from_rgb8(0x2a, 0x2a, 0x2d);
const RAISED: Color = Color::from_rgb8(0x3a, 0x3a, 0x3e);
const TRACK: Color = Color::from_rgb8(0x45, 0x45, 0x4a);

const CORNER_MM: f32 = 5.0;
const LABEL_SIZES: [f32; 3] = [13.0, 12.0, 11.0];
const LINE_HEIGHT: f32 = 1.3;
/// How far below the baseline a line of `LINE_HEIGHT` ends, in font sizes.
const DESCENT: f32 = 0.275;
const TICK: f32 = 8.0;
const CUE: Size = Size::new(24.0, 3.0);
/// Room for two lines.
const FAILURE_HEIGHT: f32 = 2.0 * 13.0 * LINE_HEIGHT;

pub struct PadView<'a, Message> {
    pub config: &'a Config,
    pub layout: Layout,
    pub view: View,
    pub status: Option<&'a Status>,
    pub failure: Option<&'a str>,
    /// Shown on the Canvas while nothing else is.
    pub hint: &'a str,
    pub on_zone: Option<fn(Zone) -> Message>,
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

/// Black or white, whichever is easier to read on `background`.
pub fn ink_on(background: Color) -> Color {
    if background.relative_contrast(Color::WHITE) >= background.relative_contrast(Color::BLACK) {
        Color::WHITE
    } else {
        Color::BLACK
    }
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

    pub fn point(&self, [x, y]: geometry::Point) -> Point {
        self.origin + Vector::new(x, y) * self.scale
    }

    fn mm(&self, at: Point) -> geometry::Point {
        [
            (at.x - self.origin.x) / self.scale,
            (at.y - self.origin.y) / self.scale,
        ]
    }

    fn rect(&self, rect: &Rect) -> Rectangle {
        Rectangle::new(
            self.point(rect.min),
            Size::new(rect.width(), rect.height()) * self.scale,
        )
    }
}

impl<Message> canvas::Program<Message> for PadView<'_, Message> {
    type State = ();

    fn update(
        &self,
        _: &mut (),
        event: &canvas::Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<canvas::Action<Message>> {
        let canvas::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) = event else {
            return None;
        };
        let zone = self.zone_under(bounds, cursor)?;
        Some(canvas::Action::publish(self.on_zone?(zone)).and_capture())
    }

    fn mouse_interaction(
        &self,
        _: &(),
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        match self.on_zone.and(self.zone_under(bounds, cursor)) {
            Some(_) => mouse::Interaction::Pointer,
            None => mouse::Interaction::None,
        }
    }

    fn draw(
        &self,
        _: &(),
        renderer: &Renderer,
        _: &Theme,
        bounds: Rectangle,
        _: mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        let to_px = Projection::new(self.layout.pad, bounds.size());
        let plate = to_px.rect(&Rect {
            min: [0.0, 0.0],
            max: [self.layout.pad.width_mm, self.layout.pad.height_mm],
        });
        fill_cell(&mut frame, plate, plate, to_px.scale, PLATE);
        let corner = Radius::from(CORNER_MM * to_px.scale);
        let rim = plate.shrink(0.5);
        frame.stroke(
            &Path::rounded_rectangle(rim.position(), rim.size(), corner),
            Stroke::default().with_width(1.0).with_color(HAIRLINE),
        );

        for area in &self.layout.areas {
            let Zone::Edge(side) = area.zone else {
                continue;
            };
            let edge = self.config.edges.get(side);
            let color = rgb(edge.color);
            let active = self.view.zone == Some(area.zone);
            let touched = active && self.view.touch.is_some();
            let under_finger = |cell: Rectangle| {
                self.view
                    .touch
                    .is_some_and(|touch| cell.contains(to_px.point(touch)))
            };
            if let Behavior::Buttons(buttons) = &edge.behavior {
                let cells: Vec<_> = area.buttons.iter().map(|rect| to_px.rect(rect)).collect();
                let rooms = cells.iter().map(|&cell| beside_cue(side, cell).size());
                let size = shared_size(buttons.iter().map(|b| b.label.as_str()).zip(rooms));
                for (i, (button, &cell)) in buttons.iter().zip(&cells).enumerate() {
                    let fill = match (active, touched, self.view.pressed_button == Some(i)) {
                        (true, true, true) | (true, false, _) => color,
                        (true, true, false) => RAISED,
                        (false, ..) => REST,
                    };
                    fill_cell(&mut frame, plate, cell, to_px.scale, fill);
                    draw_cue(&mut frame, side, cell, fill, color);
                    if !under_finger(cell) {
                        draw_label(
                            &mut frame,
                            &button.label,
                            beside_cue(side, cell),
                            false,
                            fill,
                            &[size],
                        );
                    }
                }
            } else {
                let fill = if active { color } else { REST };
                let cell = to_px.rect(&area.rect);
                fill_cell(&mut frame, plate, cell, to_px.scale, fill);
                draw_ruler(&mut frame, side, cell, to_px.scale, fill, color);
                if !touched && !under_finger(cell) {
                    let upright = cell.height > 1.5 * cell.width;
                    let label = match edge.behavior {
                        Behavior::Seek { seconds } => format!("Seek {seconds} s"),
                        _ => behavior_name(&edge.behavior).into(),
                    };
                    let room = beside_ruler(side, cell);
                    draw_label(&mut frame, &label, room, upright, fill, &LABEL_SIZES);
                }
            }
        }

        let canvas = to_px.rect(&self.layout.canvas()).shrink(8.0);
        if self.view.stroke.is_empty() {
            self.draw_message(&mut frame, canvas);
        } else {
            let points: Vec<_> = self.view.stroke.iter().map(|&p| to_px.point(p)).collect();
            draw_stroke(&mut frame, &points, 4.0, ACCENT);
            draw_failure(&mut frame, canvas, Vertical::Bottom, self.failure);
        }
        if let Some(touch) = self.view.touch {
            let at = to_px.point(touch);
            if self.view.stroke.is_empty() {
                let below = match self.view.zone {
                    Some(Zone::Edge(side)) if self.layout.zone_at(touch) == Zone::Edge(side) => {
                        rgb(self.config.edges.get(side).color)
                    }
                    _ => REST,
                };
                let ring = Stroke::default().with_width(3.0).with_color(ink_on(below));
                frame.stroke(&Path::circle(at, 11.0), ring);
            } else {
                frame.fill(&Path::circle(at, 9.0), ACCENT);
            }
        }
        finish(frame)
    }
}

impl<Message> PadView<'_, Message> {
    fn zone_under(&self, bounds: Rectangle, cursor: mouse::Cursor) -> Option<Zone> {
        let at = Projection::new(self.layout.pad, bounds.size()).mm(cursor.position_in(bounds)?);
        let pad = self.layout.pad;
        let inside =
            (0.0..=pad.width_mm).contains(&at[0]) && (0.0..=pad.height_mm).contains(&at[1]);
        inside.then(|| self.layout.zone_at(at))
    }

    /// The latest Status in the middle of the Canvas, with a failure below it.
    fn draw_message(&self, frame: &mut Frame, area: Rectangle) {
        let failure = self.failure.map_or(0.0, |_| FAILURE_HEIGHT);
        let area_for_status = Rectangle {
            height: area.height - failure,
            ..area
        };
        match self.status {
            Some(&Status::Level {
                level,
                percent,
                muted,
            }) => {
                let name = match level {
                    Level::Volume => "Volume",
                    Level::Brightness => "Brightness",
                };
                let readout = Readout {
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
                };
                readout.draw(frame, area_for_status);
            }
            Some(&Status::Seek { seconds }) => {
                let end = seek_scale_end(seconds);
                let readout = Readout {
                    label: "Seek".into(),
                    figure: format!("{seconds:+}"),
                    unit: "s",
                    from: 0.5,
                    to: 0.5 + seconds as f32 / end as f32 / 2.0,
                    dim: false,
                };
                readout.draw(frame, area_for_status);
            }
            Some(Status::Ran(name)) => draw_title(frame, area_for_status, name),
            Some(Status::ShapeUnknown) => draw_title(frame, area_for_status, "No match"),
            Some(Status::Failed(_)) | None => match self.touched_name() {
                Some(name) => draw_title(frame, area_for_status, name),
                None if self.failure.is_none() && self.view.touch.is_none() => {
                    let hint = shorten(self.hint, 13.0, SANS, area.width);
                    frame.fill_text(label(hint, area.center(), 13.0, SECONDARY, SANS));
                }
                None => return draw_failure(frame, area, Vertical::Center, self.failure),
            },
        }
        draw_failure(frame, area, Vertical::Bottom, self.failure);
    }

    /// The Slider or Button under the finger, whose own label the finger covers.
    fn touched_name(&self) -> Option<&str> {
        self.view.touch?;
        let Zone::Edge(side) = self.view.zone? else {
            return None;
        };
        match &self.config.edges.get(side).behavior {
            Behavior::Buttons(buttons) => {
                let button = buttons.get(self.view.pressed_button?)?;
                Some(&button.label)
            }
            behavior => Some(behavior_name(behavior)),
        }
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

fn draw_title(frame: &mut Frame, area: Rectangle, name: &str) {
    if let Some((lines, size)) = fit(name, area.size(), &[24.0, 20.0, 16.0, 13.0]) {
        frame.fill_text(label(lines, area.center(), size, INK, SANS));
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
    fn draw(self, frame: &mut Frame, area: Rectangle) {
        let big = (area.height * 0.27).clamp(13.0, 44.0);
        let unit = (big * 0.45).max(11.0);
        let has_scale = area.height > 110.0;
        let (top, scale) = (13.0 * LINE_HEIGHT, if has_scale { 28.0 } else { 0.0 });
        let y = area.center_y() - (top + big * LINE_HEIGHT + scale) / 2.0;
        let color = if self.dim { SECONDARY } else { INK };

        let above = Point::new(area.center_x(), y + top / 2.0);
        frame.fill_text(label(self.label, above, 13.0, SECONDARY, SANS));

        let figure_width = text_width(&self.figure, big, MONO);
        let gap = 2.0;
        let width = figure_width + gap + text_width(self.unit, unit, SANS);
        let start = Point::new(area.center_x() - width / 2.0, y + top + big * LINE_HEIGHT);
        let mut piece = |content: String, x, size: f32, color, font| {
            let below_baseline = DESCENT * (big - size);
            frame.fill_text(Text {
                align_x: text::Alignment::Left,
                align_y: Vertical::Bottom,
                ..label(
                    content,
                    start + Vector::new(x, -below_baseline),
                    size,
                    color,
                    font,
                )
            });
        };
        piece(self.figure, 0.0, big, color, MONO);
        piece(self.unit.into(), figure_width + gap, unit, SECONDARY, SANS);

        if has_scale {
            let width = (area.width * 0.62).min(260.0);
            let start = Point::new(area.center_x() - width / 2.0, start.y + 10.0);
            draw_scale(frame, start, width, [self.from, self.to], self.dim);
        }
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
    let room = Size::new(area.width, FAILURE_HEIGHT);
    if let Some((lines, size)) = fit(failure, room, &[13.0, 12.0]) {
        frame.fill_text(Text {
            align_y: align,
            ..label(lines, Point::new(area.center_x(), y), size, ERROR, SANS)
        });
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
    frame.fill(&needle, if dim { SECONDARY } else { ACCENT });
}

/// Fills a Zone or Button. Only the corners of the pad itself are round.
fn fill_cell(frame: &mut Frame, plate: Rectangle, cell: Rectangle, scale: f32, color: Color) {
    let near = |a: f32, b: f32| (a - b).abs() < 0.5;
    let left = near(cell.x, plate.x);
    let right = near(cell.x + cell.width, plate.x + plate.width);
    let top = near(cell.y, plate.y);
    let bottom = near(cell.y + cell.height, plate.y + plate.height);
    let radius = |outer| {
        let radius = if outer { CORNER_MM * scale } else { 2.0 };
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
    frame.fill(&Path::rounded_rectangle(min, size, radius), color);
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

fn mark_color(fill: Color, color: Color) -> Color {
    if fill == color {
        Color {
            a: 0.6,
            ..ink_on(fill)
        }
    } else {
        line_on(fill, color)
    }
}

/// Millimetre marks along the rim. They say "slide here" and carry the color of a Zone at rest.
fn draw_ruler(
    frame: &mut Frame,
    side: Side,
    cell: Rectangle,
    scale: f32,
    fill: Color,
    color: Color,
) {
    let (deep, long) = from_rim(side, cell);
    let tick = TICK.min(deep / 2.0);
    let step = 2.0 * scale;
    let reach = ((long / 2.0 - CORNER_MM * scale) / step) as i32;
    for i in -reach..=reach {
        let along = long / 2.0 + i as f32 * step - 0.5;
        let depth = if i % 5 == 0 { tick } else { tick / 2.0 };
        let mark = rim_mark(side, cell, along, 1.0, depth);
        frame.fill_rectangle(mark.position(), mark.size(), mark_color(fill, color));
    }
}

/// The color of a Button at rest: a short line on the rim, which measures nothing.
fn draw_cue(frame: &mut Frame, side: Side, cell: Rectangle, fill: Color, color: Color) {
    if fill == color {
        return;
    }
    let (_, long) = from_rim(side, cell);
    let length = CUE.width.min(long / 2.0);
    let mark = rim_mark(side, cell, (long - length) / 2.0, length, CUE.height);
    frame.fill_rectangle(mark.position(), mark.size(), mark_color(fill, color));
}

fn beside_cue(side: Side, cell: Rectangle) -> Rectangle {
    let away = match side {
        Side::Left => 2.0,
        Side::Right => -2.0,
        Side::Top | Side::Bottom => 0.0,
    };
    cell.shrink(4.0) + Vector::new(away, 0.0)
}

fn beside_ruler(side: Side, cell: Rectangle) -> Rectangle {
    let mut area = cell.shrink(4.0);
    let (deep, _) = from_rim(side, cell);
    let taken = TICK.min(deep / 2.0) - 4.0;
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

/// Live geometry repaints the bounds of its paths without the line width, which
/// leaves half a line behind. Cached geometry repaints the whole canvas.
pub fn finish(frame: Frame) -> Vec<Geometry> {
    let cache = frame.into_geometry().cache(Group::unique(), None);
    vec![<Geometry>::load(&cache)]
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

/// Centred in `area`. `upright` turns it to read from bottom to top.
fn draw_label(
    frame: &mut Frame,
    content: &str,
    area: Rectangle,
    upright: bool,
    fill: Color,
    sizes: &[f32],
) {
    let mut room = area.size();
    if upright {
        room = Size::new(room.height, room.width);
    }
    let Some((content, size)) = fit(content, room, sizes) else {
        return;
    };
    let color = ink_on(fill);
    if upright {
        frame.with_save(|frame| {
            frame.translate(area.center() - Point::ORIGIN);
            frame.rotate(-std::f32::consts::FRAC_PI_2);
            frame.fill_text(label(content, Point::ORIGIN, size, color, SANS));
        });
    } else {
        frame.fill_text(label(content, area.center(), size, color, SANS));
    }
}

fn text_width(content: &str, size: f32, font: Font) -> f32 {
    Paragraph::with_text(text::Text {
        content,
        bounds: Size::INFINITE,
        size: size.into(),
        line_height: text::LineHeight::default(),
        font,
        align_x: text::Alignment::Left,
        align_y: Vertical::Top,
        shaping: text::Shaping::default(),
        wrapping: text::Wrapping::None,
    })
    .min_width()
}

/// The largest size at which every label of a Button Row fits, so that a row has one size.
fn shared_size<'a>(labels: impl Iterator<Item = (&'a str, Size)> + Clone) -> f32 {
    let fits = |size: f32| {
        labels.clone().all(|(content, room)| {
            fit(content, room, &[size]).is_none_or(|(lines, _)| !lines.contains('…'))
        })
    };
    let smallest = LABEL_SIZES[LABEL_SIZES.len() - 1];
    LABEL_SIZES
        .into_iter()
        .find(|&size| fits(size))
        .unwrap_or(smallest)
}

/// Breaks `content` between words at the largest size that fits `room`, or cuts it at the
/// smallest. `None` if not even that fits.
fn fit(content: &str, room: Size, sizes: &[f32]) -> Option<(String, f32)> {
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
            return Some((lines.join("\n"), size));
        }
    }

    let size = *sizes.last()?;
    let mut lines = wrap(size);
    let last = max_lines(size).min(lines.len()).checked_sub(1)?;
    let rest = lines.split_off(last).join(" ");
    lines.push(rest);
    for line in &mut lines {
        *line = shorten(line, size, SANS, room.width);
    }
    let shortest = lines.iter().map(|line| line.chars().count()).min()?;
    (shortest > 2).then(|| (lines.join("\n"), size))
}

/// One line, cut with an ellipsis if it is wider than `width`. Empty if nothing fits.
pub fn shorten(content: &str, size: f32, font: Font, width: f32) -> String {
    if text_width(content, size, font) <= width {
        return content.into();
    }
    let chars: Vec<char> = content.chars().collect();
    let cut = |count: usize| {
        let start: String = chars[..count].iter().collect();
        format!("{}…", start.trim_end())
    };
    let (mut fits, mut too_long) = (0, chars.len());
    while too_long - fits > 1 {
        let middle = (fits + too_long) / 2;
        if text_width(&cut(middle), size, font) <= width {
            fits = middle;
        } else {
            too_long = middle;
        }
    }
    if fits == 0 {
        return String::new();
    }
    cut(fits)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn over(top: Color, below: Color) -> Color {
        mix(below, top, top.a)
    }

    fn load_fonts() {
        let mut system = iced::advanced::graphics::text::font_system()
            .write()
            .unwrap();
        for font in FONTS {
            system.load_font(font.into());
        }
    }

    #[test]
    fn text_is_readable_on_any_zone_color_and_wallpaper() {
        let steps = [0, 51, 102, 128, 153, 204, 255];
        for r in steps {
            for g in steps {
                for b in steps {
                    let color = Color::from_rgb8(r, g, b);
                    let contrast = color.relative_contrast(ink_on(color));
                    assert!(contrast >= 4.5, "{r} {g} {b}: {contrast}");
                    for fill in [REST, RAISED] {
                        let contrast = fill.relative_contrast(line_on(fill, color));
                        assert!(contrast >= 3.0, "{r} {g} {b} line: {contrast}");
                    }
                }
            }
        }
        for fill in [REST, RAISED] {
            assert!(fill.relative_contrast(ink_on(fill)) >= 4.5);
        }
        for wallpaper in [Color::BLACK, Color::WHITE] {
            for ink in [INK, SECONDARY, ERROR, ACCENT] {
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
    fn the_seek_scale_holds_every_distance() {
        assert_eq!([0, 30, -31, 60].map(seek_scale_end), [30, 30, 60, 60]);
        assert!(seek_scale_end(i32::MIN) >= 1 << 31);
    }

    #[test]
    fn labels_fit_their_room() {
        load_fonts();
        let fits = |content, width, height| fit(content, Size::new(width, height), &LABEL_SIZES);
        assert_eq!(fits("Mute", 100.0, 40.0), Some(("Mute".into(), 13.0)));
        assert_eq!(
            fits("Empty workspace", 80.0, 40.0),
            Some(("Empty\nworkspace".into(), 13.0))
        );
        let long = "Donaudampfschifffahrtsgesellschaft ".repeat(50);
        let (cut, size) = fits(&long, 60.0, 40.0).unwrap();
        assert!(cut.ends_with('…'));
        assert!(cut.lines().all(|line| text_width(line, size, SANS) <= 60.0));
        let (cut, _) = fits(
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
        assert_eq!(fits("Volume", 60.0, 5.0), None);
        assert_eq!(fits("Volume", 5.0, 60.0), None);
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
