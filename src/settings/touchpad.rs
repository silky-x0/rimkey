//! The picture of the touchpad in the settings, where a click selects and a border can be dragged.

use iced::border::Radius;
use iced::keyboard::key::Named;
use iced::touch::{self, Finger};
use iced::widget::canvas::{self, Canvas, Frame, Geometry, Path, Stroke};
use iced::widget::{Id, Stack, pin, space};
use iced::{Element, Point, Rectangle, Renderer, Size, Theme, Vector, mouse};

use super::focus::framed_focus;
use super::state::{Message, SIZE_STEP, Selection, Settings};
use crate::config::Behavior;
use crate::engine::View;
use crate::geometry::{self, Layout, Side, Zone, ZoneArea};
use crate::pad_view::{CORNER, PadView, Projection, WHITE, cell_shape};

/// An edge is at least this deep in the picture, so that it can be clicked even when it is off.
const RAIL: f32 = 16.0;
/// How far from a border it can be grabbed.
const GRAB: f32 = 5.0;
const FINGER_GRAB: f32 = 12.0;
/// How far a press must move before it drags a border, so that a tap or click that slips does not.
const DRAG: f32 = 4.0;
const FINGER_DRAG: f32 = 10.0;
const HANDLE: Size = Size::new(6.0, 40.0);

struct Touchpad<'a> {
    settings: &'a Settings,
    picture: PadView<'a>,
}

struct BorderDrag {
    side: Side,
    beside: f32,
    finger: Option<Finger>,
    start: Point,
    moved: bool,
}

/// The border being dragged, how many millimetres beside it it was grabbed, and the finger that
/// did, if it was not the pointer.
type Drag = Option<BorderDrag>;

enum Target {
    Border(Side),
    Select,
}

/// `size` has the proportions of the pad.
pub fn touchpad(settings: &Settings, size: Size) -> Element<'_, Message> {
    let to_px = Projection::new(settings.pad, size);
    let mut edges = settings.draft.edges.clone();
    for side in Side::ALL {
        let edge = edges.get_mut(side);
        let shown = if edge.enabled { edge.size_mm } else { 0.0 };
        edge.size_mm = shown.max(RAIL / to_px.scale());
        edge.enabled = true;
    }
    let layout = Layout::new(&edges, settings.pad);
    let mut stops: Vec<(Selection, Rectangle)> = Vec::new();
    for zone in [
        Zone::Edge(Side::Top),
        Zone::Edge(Side::Left),
        Zone::Canvas,
        Zone::Edge(Side::Right),
        Zone::Edge(Side::Bottom),
    ] {
        let Some(area) = layout.area(zone) else {
            continue;
        };
        let Zone::Edge(side) = zone else {
            stops.push((Selection::Shapes, to_px.rect(&area.rect)));
            continue;
        };
        if has_buttons(settings, side) {
            let cells = area.buttons.iter().enumerate();
            stops.extend(cells.map(|(i, cell)| (Selection::Button(side, i), to_px.rect(cell))));
        } else {
            stops.push((Selection::Edge(side), to_px.rect(&area.rect)));
        }
    }
    let selected = match settings.selection {
        Selection::Edge(side) => Some((side, None)),
        Selection::Button(side, i) => Some((side, Some(i))),
        Selection::Shapes | Selection::Shape(_) | Selection::Touchpad => None,
    };
    let picture = PadView {
        config: &settings.draft,
        layout,
        view: View::default(),
        status: None,
        failure: None,
        shape: None,
        hint: "No shapes yet",
        selected,
        ghost: false,
    };
    let picture = Canvas::new(Touchpad { settings, picture })
        .width(size.width)
        .height(size.height);
    let stops = stops.into_iter().map(|(selection, cell)| {
        let stop = space().width(cell.width).height(cell.height);
        let (min, inner, radius) = cell_shape(Rectangle::with_size(size), cell, CORNER);
        let frame = (
            Rectangle::new(min, inner) - Vector::new(cell.x, cell.y),
            radius,
        );
        let on_key = move |key| match key {
            Named::Enter | Named::Space => Some(Message::Open(selection)),
            _ => nudge(settings, selection, key),
        };
        let stop = framed_focus(place_id(selection), stop, Some(frame), on_key);
        pin(stop).position(cell.position()).into()
    });
    Stack::with_children([picture.into()].into_iter().chain(stops))
        .width(size.width)
        .height(size.height)
        .into()
}

/// The place of `selection` on the pad.
pub fn place_id(selection: Selection) -> Id {
    format!("{selection:?}").into()
}

/// An arrow key moves the border of the edge with the focus. Buttons have the focus of their edge
/// while all of it is selected.
fn nudge(settings: &Settings, place: Selection, key: Named) -> Option<Message> {
    let side = place.side()?;
    let edge = settings.draft.edges.get(side);
    let is_edge =
        matches!(place, Selection::Edge(_)) || settings.selection == Selection::Edge(side);
    if !is_edge || !edge.enabled || settings.question.is_some() {
        return None;
    }
    let (smaller, larger) = match side {
        Side::Left => (Named::ArrowLeft, Named::ArrowRight),
        Side::Right => (Named::ArrowRight, Named::ArrowLeft),
        Side::Top => (Named::ArrowUp, Named::ArrowDown),
        Side::Bottom => (Named::ArrowDown, Named::ArrowUp),
    };
    let by = match key {
        _ if key == larger => SIZE_STEP,
        _ if key == smaller => -SIZE_STEP,
        _ => return None,
    };
    Some(Message::Resize(side, edge.size_mm + by))
}

fn has_buttons(settings: &Settings, side: Side) -> bool {
    let edge = settings.draft.edges.get(side);
    edge.enabled && matches!(edge.behavior, Behavior::Buttons(_))
}

/// The inner border of `area`: its place across the edge, and the edge's size up to `at`.
fn border(side: Side, area: &ZoneArea, pad: geometry::Pad, at: geometry::Point) -> (f32, f32) {
    match side {
        Side::Left => (area.rect.max[0], at[0]),
        Side::Right => (pad.width_mm - area.rect.min[0], pad.width_mm - at[0]),
        Side::Top => (area.rect.max[1], at[1]),
        Side::Bottom => (pad.height_mm - area.rect.min[1], pad.height_mm - at[1]),
    }
}

impl Touchpad<'_> {
    fn selection_at(&self, bounds: Rectangle, at: Point) -> Option<Selection> {
        if !bounds.contains(at) {
            return None;
        }
        let layout = &self.picture.layout;
        let to_px = Projection::new(layout.pad, bounds.size());
        let at = to_px.mm(at - Vector::new(bounds.x, bounds.y));
        let zone = layout.zone_at(at);
        Some(match zone {
            Zone::Canvas => Selection::Shapes,
            Zone::Edge(side) => match layout.button_at(zone, at) {
                Some(i) if has_buttons(self.settings, side) => Selection::Button(side, i),
                _ => Selection::Edge(side),
            },
        })
    }

    fn target(&self, bounds: Rectangle, at: Point, grab: f32) -> Option<Target> {
        if !bounds.contains(at) {
            return None;
        }
        let layout = &self.picture.layout;
        let to_px = Projection::new(layout.pad, bounds.size());
        let at_mm = to_px.mm(at - Vector::new(bounds.x, bounds.y));
        let zone = layout.zone_at(at_mm);
        for area in &layout.areas {
            let Zone::Edge(side) = area.zone else {
                continue;
            };
            let along = side.long_axis();
            let (size, reached) = border(side, area, layout.pad, at_mm);
            // Another edge can end at the border, and its Buttons can be hardly larger than `grab`.
            if (zone == area.zone || zone == Zone::Canvas)
                && self.settings.draft.edges.get(side).enabled
                && (size - reached).abs() * to_px.scale() <= grab
                && (area.rect.min[along]..=area.rect.max[along]).contains(&at_mm[along])
            {
                return Some(Target::Border(side));
            }
        }
        self.selection_at(bounds, at).map(|_| Target::Select)
    }
}

impl canvas::Program<Message> for Touchpad<'_> {
    type State = Drag;

    fn update(
        &self,
        drag: &mut Drag,
        event: &canvas::Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<canvas::Action<Message>> {
        use mouse::Event::{ButtonPressed, ButtonReleased, CursorMoved};
        use touch::Event::{FingerLifted, FingerLost, FingerMoved, FingerPressed};
        let layout = &self.picture.layout;
        let to_px = Projection::new(layout.pad, bounds.size());
        let reached = |side, at: Point| {
            let at = to_px.mm(at - Vector::new(bounds.x, bounds.y));
            let area = layout.area(Zone::Edge(side))?;
            Some(border(side, area, layout.pad, at).1)
        };
        let (at, finger, is_press) = match *event {
            canvas::Event::Mouse(ButtonPressed(mouse::Button::Left)) => {
                (cursor.position()?, None, true)
            }
            canvas::Event::Mouse(CursorMoved { .. }) => (cursor.position()?, None, false),
            canvas::Event::Touch(FingerPressed { id, position }) => (position, Some(id), true),
            canvas::Event::Touch(FingerMoved { id, position }) => (position, Some(id), false),
            canvas::Event::Mouse(ButtonReleased(mouse::Button::Left)) => {
                drag.take_if(|drag| drag.finger.is_none());
                return None;
            }
            canvas::Event::Touch(FingerLifted { id, .. } | FingerLost { id, .. }) => {
                drag.take_if(|drag| drag.finger == Some(id));
                return None;
            }
            _ => return None,
        };
        let message = if is_press {
            let selection = self.selection_at(bounds, at)?;
            let grab = finger.map_or(GRAB, |_| FINGER_GRAB);
            if let Some(Target::Border(side)) = self.target(bounds, at, grab)
                && let Some(reached) = reached(side, at)
            {
                let size = self.settings.draft.edges.get(side).size_mm;
                *drag = Some(BorderDrag {
                    side,
                    beside: reached - size,
                    finger,
                    start: at,
                    moved: false,
                });
            }
            Message::Select(selection)
        } else {
            let state = drag.as_mut().filter(|drag| {
                drag.finger == finger && self.settings.draft.edges.get(drag.side).enabled
            })?;
            let threshold = finger.map_or(DRAG, |_| FINGER_DRAG);
            if !state.moved && at.distance(state.start) <= threshold {
                return None;
            }
            state.moved = true;
            Message::Resize(state.side, reached(state.side, at)? - state.beside)
        };
        Some(canvas::Action::publish(message).and_capture())
    }

    fn draw(
        &self,
        _: &Drag,
        renderer: &Renderer,
        _: &Theme,
        bounds: Rectangle,
        _: mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        self.picture.draw_on(&mut frame);
        let layout = &self.picture.layout;
        let to_px = Projection::new(layout.pad, bounds.size());
        match self.settings.selection {
            Selection::Edge(side) if self.settings.draft.edges.get(side).enabled => {
                if let Some(area) = layout.area(Zone::Edge(side)) {
                    let cell = to_px.rect(&area.rect);
                    let (center, size) = match side {
                        Side::Left => (Point::new(cell.x + cell.width, cell.center_y()), HANDLE),
                        Side::Right => (Point::new(cell.x, cell.center_y()), HANDLE),
                        Side::Top => (Point::new(cell.center_x(), cell.y + cell.height), turned()),
                        Side::Bottom => (Point::new(cell.center_x(), cell.y), turned()),
                    };
                    let corner = center - Vector::new(size.width, size.height) * 0.5;
                    let handle = Path::rounded_rectangle(corner, size, Radius::from(3.0));
                    frame.fill(&handle, WHITE);
                }
            }
            Selection::Shapes | Selection::Shape(_) => {
                let canvas = to_px.rect(&layout.canvas()).shrink(2.0);
                let ring = Path::rectangle(canvas.position(), canvas.size());
                let line = Stroke::default().with_width(2.0).with_color(WHITE);
                frame.stroke(&ring, line);
            }
            _ => {}
        }
        vec![frame.into_geometry()]
    }

    fn mouse_interaction(
        &self,
        drag: &Drag,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        let target = match drag {
            Some(drag) => Some(Target::Border(drag.side)),
            None => cursor
                .position()
                .and_then(|at| self.target(bounds, at, GRAB)),
        };
        match target {
            Some(Target::Border(side)) if side.long_axis() == 1 => {
                mouse::Interaction::ResizingHorizontally
            }
            Some(Target::Border(_)) => mouse::Interaction::ResizingVertically,
            Some(Target::Select) => mouse::Interaction::Pointer,
            None => mouse::Interaction::None,
        }
    }
}

fn turned() -> Size {
    Size::new(HANDLE.height, HANDLE.width)
}
