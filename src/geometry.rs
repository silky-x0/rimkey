//! Where each Zone and Button lies on the touchpad. Millimetres, origin top-left.

use crate::config::{Behavior, Edges};

pub type Point = [f32; 2];

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pad {
    pub width_mm: f32,
    pub height_mm: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub min: Point,
    pub max: Point,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
    Top,
    Bottom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Zone {
    Edge(Side),
    Canvas,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ZoneArea {
    pub zone: Zone,
    pub rect: Rect,
    /// Empty unless the Zone is a Button Row.
    pub buttons: Vec<Rect>,
}

/// The enabled Zones, Canvas last.
#[derive(Debug, Clone, PartialEq)]
pub struct Layout {
    pub pad: Pad,
    pub areas: Vec<ZoneArea>,
}

impl Side {
    pub const ALL: [Side; 4] = [Side::Left, Side::Right, Side::Top, Side::Bottom];

    /// 0 for x, 1 for y.
    pub fn long_axis(self) -> usize {
        match self {
            Side::Left | Side::Right => 1,
            Side::Top | Side::Bottom => 0,
        }
    }
}

impl Rect {
    pub fn width(&self) -> f32 {
        self.max[0] - self.min[0]
    }

    pub fn height(&self) -> f32 {
        self.max[1] - self.min[1]
    }

    pub fn contains(&self, p: Point) -> bool {
        (0..2).all(|axis| self.min[axis] <= p[axis] && p[axis] <= self.max[axis])
    }

    fn split(&self, axis: usize, count: usize) -> Vec<Rect> {
        let (start, end) = (self.min[axis], self.max[axis]);
        let boundary = |i: usize| {
            if i == count {
                end
            } else {
                start + (end - start) * i as f32 / count as f32
            }
        };
        (0..count)
            .map(|i| {
                let mut part = *self;
                part.min[axis] = boundary(i);
                part.max[axis] = boundary(i + 1);
                part
            })
            .collect()
    }
}

impl Layout {
    pub fn new(edges: &Edges, pad: Pad) -> Self {
        let size = |side| {
            let edge = edges.get(side);
            if edge.enabled { edge.size_mm } else { 0.0 }
        };
        let (left, right) = (size(Side::Left), pad.width_mm - size(Side::Right));
        let (top, bottom) = (size(Side::Top), pad.height_mm - size(Side::Bottom));
        let rect = |zone| {
            let (min, max) = match zone {
                Zone::Edge(Side::Left) => ([0.0, top], [left, bottom]),
                Zone::Edge(Side::Right) => ([right, top], [pad.width_mm, bottom]),
                Zone::Edge(Side::Top) => ([0.0, 0.0], [pad.width_mm, top]),
                Zone::Edge(Side::Bottom) => ([0.0, bottom], [pad.width_mm, pad.height_mm]),
                Zone::Canvas => ([left, top], [right, bottom]),
            };
            Rect { min, max }
        };
        let mut areas: Vec<_> = Side::ALL
            .into_iter()
            .filter(|&side| edges.get(side).enabled)
            .map(|side| {
                let rect = rect(Zone::Edge(side));
                let buttons = match &edges.get(side).behavior {
                    Behavior::Buttons(buttons) => rect.split(side.long_axis(), buttons.len()),
                    _ => Vec::new(),
                };
                ZoneArea {
                    zone: Zone::Edge(side),
                    rect,
                    buttons,
                }
            })
            .collect();
        areas.push(ZoneArea {
            zone: Zone::Canvas,
            rect: rect(Zone::Canvas),
            buttons: Vec::new(),
        });
        Self { pad, areas }
    }

    pub fn area(&self, zone: Zone) -> Option<&ZoneArea> {
        self.areas.iter().find(|area| area.zone == zone)
    }

    pub fn canvas(&self) -> Rect {
        self.areas[self.areas.len() - 1].rect
    }

    pub fn zone_at(&self, p: Point) -> Zone {
        let p = self.nearest_on_pad(p);
        self.areas
            .iter()
            .find(|area| area.rect.contains(p))
            .map_or(Zone::Canvas, |area| area.zone)
    }

    /// Index of the Button under `p`, if `p` is inside `zone` and it is a Button Row.
    pub fn button_at(&self, zone: Zone, p: Point) -> Option<usize> {
        let p = self.nearest_on_pad(p);
        let buttons = &self.area(zone)?.buttons;
        buttons.iter().position(|button| button.contains(p))
    }

    fn nearest_on_pad(&self, p: Point) -> Point {
        [
            p[0].clamp(0.0, self.pad.width_mm),
            p[1].clamp(0.0, self.pad.height_mm),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Action, Button, Config};

    const PAD: Pad = Pad {
        width_mm: 100.0,
        height_mm: 50.0,
    };

    fn edges(left: f32, right: f32, top: f32, bottom: f32) -> Edges {
        let mut edges = Config::default().edges;
        edges.left.size_mm = left;
        edges.right.size_mm = right;
        edges.top.size_mm = top;
        edges.bottom.size_mm = bottom;
        edges
    }

    fn corners(layout: &Layout, zone: Zone) -> (Point, Point) {
        let rect = layout.area(zone).unwrap().rect;
        (rect.min, rect.max)
    }

    #[test]
    fn top_and_bottom_span_the_width_and_sides_fill_between_them() {
        let layout = Layout::new(&edges(10.0, 12.0, 8.0, 6.0), PAD);
        let at = |zone| corners(&layout, zone);
        assert_eq!(at(Zone::Edge(Side::Top)), ([0.0, 0.0], [100.0, 8.0]));
        assert_eq!(at(Zone::Edge(Side::Bottom)), ([0.0, 44.0], [100.0, 50.0]));
        assert_eq!(at(Zone::Edge(Side::Left)), ([0.0, 8.0], [10.0, 44.0]));
        assert_eq!(at(Zone::Edge(Side::Right)), ([88.0, 8.0], [100.0, 44.0]));
        assert_eq!(at(Zone::Canvas), ([10.0, 8.0], [88.0, 44.0]));
    }

    #[test]
    fn disabled_edges_give_their_space_to_the_neighbours() {
        let mut edges = edges(10.0, 12.0, 8.0, 6.0);
        edges.top.enabled = false;
        edges.right.enabled = false;
        let layout = Layout::new(&edges, PAD);
        assert_eq!(layout.area(Zone::Edge(Side::Top)), None);
        assert_eq!(layout.area(Zone::Edge(Side::Right)), None);
        assert_eq!(
            corners(&layout, Zone::Edge(Side::Left)),
            ([0.0, 0.0], [10.0, 44.0])
        );
        assert_eq!(corners(&layout, Zone::Canvas), ([10.0, 0.0], [100.0, 44.0]));
        assert_eq!(layout.zone_at([50.0, 1.0]), Zone::Canvas);
        assert_eq!(layout.zone_at([1.0, 1.0]), Zone::Edge(Side::Left));
    }

    #[test]
    fn every_point_belongs_to_one_zone_including_the_pad_border() {
        let layout = Layout::new(&edges(10.0, 12.0, 8.0, 6.0), PAD);
        for (p, zone) in [
            ([0.0, 0.0], Zone::Edge(Side::Top)),
            ([100.0, 0.0], Zone::Edge(Side::Top)),
            ([0.0, 50.0], Zone::Edge(Side::Bottom)),
            ([100.0, 50.0], Zone::Edge(Side::Bottom)),
            ([0.0, 25.0], Zone::Edge(Side::Left)),
            ([100.0, 25.0], Zone::Edge(Side::Right)),
            ([50.0, 25.0], Zone::Canvas),
            ([100.5, 25.0], Zone::Edge(Side::Right)),
        ] {
            assert_eq!(layout.zone_at(p), zone, "{p:?}");
        }
    }

    #[test]
    fn buttons_split_a_horizontal_edge_equally() {
        let layout = Layout::new(&edges(10.0, 12.0, 8.0, 6.0), PAD);
        let top = Zone::Edge(Side::Top);
        let buttons = &layout.area(top).unwrap().buttons;
        assert_eq!(buttons.len(), 5);
        assert_eq!((buttons[1].min, buttons[1].max), ([20.0, 0.0], [40.0, 8.0]));
        assert_eq!(layout.button_at(top, [0.0, 0.0]), Some(0));
        assert_eq!(layout.button_at(top, [39.0, 4.0]), Some(1));
        assert_eq!(layout.button_at(top, [41.0, 4.0]), Some(2));
        assert_eq!(layout.button_at(top, [100.0, 4.0]), Some(4));
        assert_eq!(layout.button_at(top, [39.0, 9.0]), None);
    }

    #[test]
    fn buttons_split_a_vertical_edge_from_top_to_bottom() {
        let mut edges = edges(10.0, 12.0, 8.0, 6.0);
        let button = Button {
            label: "Mute".into(),
            action: Action::Mute,
        };
        edges.left.behavior = Behavior::Buttons(vec![button; 3]);
        let layout = Layout::new(&edges, PAD);
        let left = Zone::Edge(Side::Left);
        let last = layout.area(left).unwrap().buttons[2];
        assert_eq!((last.min, last.max), ([0.0, 32.0], [10.0, 44.0]));
        assert_eq!(layout.button_at(left, [5.0, 31.0]), Some(1));
        assert_eq!(layout.button_at(left, [5.0, 33.0]), Some(2));
    }

    #[test]
    fn zones_without_buttons_have_none() {
        let layout = Layout::new(&edges(10.0, 12.0, 8.0, 6.0), PAD);
        assert_eq!(layout.button_at(Zone::Canvas, [50.0, 25.0]), None);
        assert_eq!(layout.button_at(Zone::Edge(Side::Left), [5.0, 25.0]), None);
    }

    #[test]
    fn zone_and_button_agree_just_outside_the_pad() {
        let mut edges = Config::default().edges;
        edges.bottom.behavior = edges.top.behavior.clone();
        let layout = Layout::new(&edges, PAD);
        for (p, side, button) in [
            ([30.0, -0.03], Side::Top, 1),
            ([-0.03, 5.0], Side::Top, 0),
            ([100.03, 5.0], Side::Top, 4),
            ([30.0, 50.03], Side::Bottom, 1),
        ] {
            let zone = layout.zone_at(p);
            assert_eq!(zone, Zone::Edge(side), "{p:?}");
            assert_eq!(layout.button_at(zone, p), Some(button), "{p:?}");
        }
    }
}
