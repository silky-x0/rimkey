//! The picture of the touchpad in the settings, where a click selects and a border can be dragged.

use iced::border::Radius;
use iced::keyboard::key::Named;
use iced::widget::canvas::{self, Canvas, Frame, Geometry, Path, Stroke};
use iced::widget::{Stack, pin, space};
use iced::{Element, Point, Rectangle, Renderer, Size, Theme, mouse};

use super::focus::focus;
use super::state::{Message, Selection, Settings};
use crate::config::Behavior;
use crate::engine::View;
use crate::geometry::{self, Layout, Side, Zone, ZoneArea};
use crate::pad_view::{PadView, Projection, WHITE};

/// An edge is at least this deep in the picture, so that it can be clicked even when it is off.
const RAIL: f32 = 16.0;
/// How far from a border it can be grabbed.
const GRAB: f32 = 5.0;
const HANDLE: Size = Size::new(6.0, 40.0);

struct Touchpad<'a> {
    settings: &'a Settings,
    picture: PadView<'a>,
}

/// The border being dragged, and how many millimetres beside it the pointer grabbed it.
type Drag = Option<(Side, f32)>;

enum Target {
    Border(Side),
    Select(Selection),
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
        hint: "Click here to record a shape",
        selected,
        ghost: false,
    };
    let picture = Canvas::new(Touchpad { settings, picture })
        .width(size.width)
        .height(size.height);
    let stops = stops.into_iter().map(|(selection, cell)| {
        let stop = space().width(cell.width).height(cell.height);
        let stop = focus(format!("{selection:?}"), stop, move |key| {
            matches!(key, Named::Enter | Named::Space).then_some(Message::Open(selection))
        });
        pin(stop).position(cell.position()).into()
    });
    Stack::with_children([picture.into()].into_iter().chain(stops))
        .width(size.width)
        .height(size.height)
        .into()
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
    fn target(&self, bounds: Rectangle, cursor: mouse::Cursor) -> Option<Target> {
        let layout = &self.picture.layout;
        let to_px = Projection::new(layout.pad, bounds.size());
        let at = to_px.mm(cursor.position_in(bounds)?);
        for area in &layout.areas {
            let Zone::Edge(side) = area.zone else {
                continue;
            };
            let along = side.long_axis();
            let (size, reached) = border(side, area, layout.pad, at);
            if self.settings.draft.edges.get(side).enabled
                && (size - reached).abs() * to_px.scale() <= GRAB
                && (area.rect.min[along]..=area.rect.max[along]).contains(&at[along])
            {
                return Some(Target::Border(side));
            }
        }
        let zone = layout.zone_at(at);
        Some(Target::Select(match zone {
            Zone::Canvas => Selection::Shapes,
            Zone::Edge(side) => match layout.button_at(zone, at) {
                Some(i) if has_buttons(self.settings, side) => Selection::Button(side, i),
                _ => Selection::Edge(side),
            },
        }))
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
        let canvas::Event::Mouse(event) = event else {
            return None;
        };
        let layout = &self.picture.layout;
        let to_px = Projection::new(layout.pad, bounds.size());
        let reached = |side| {
            let at = to_px.mm(cursor.position()? - iced::Vector::new(bounds.x, bounds.y));
            let area = layout.area(Zone::Edge(side))?;
            Some(border(side, area, layout.pad, at).1)
        };
        let message = match event {
            mouse::Event::ButtonPressed(mouse::Button::Left) => {
                match self.target(bounds, cursor)? {
                    Target::Border(side) => {
                        let size = self.settings.draft.edges.get(side).size_mm;
                        *drag = Some((side, reached(side)? - size));
                        Message::Resize(side, size)
                    }
                    Target::Select(selection) => Message::Select(selection),
                }
            }
            mouse::Event::CursorMoved { .. } => {
                let (side, beside) = (*drag)?;
                Message::Resize(side, reached(side)? - beside)
            }
            mouse::Event::ButtonReleased(mouse::Button::Left) => {
                *drag = None;
                return None;
            }
            _ => return None,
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
                    let corner = center - iced::Vector::new(size.width, size.height) * 0.5;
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
            Some((side, _)) => Some(Target::Border(*side)),
            None => self.target(bounds, cursor),
        };
        match target {
            Some(Target::Border(side)) if side.long_axis() == 1 => {
                mouse::Interaction::ResizingHorizontally
            }
            Some(Target::Border(_)) => mouse::Interaction::ResizingVertically,
            Some(Target::Select(_)) => mouse::Interaction::Pointer,
            None => mouse::Interaction::None,
        }
    }
}

fn turned() -> Size {
    Size::new(HANDLE.height, HANDLE.width)
}
