use iced::futures::channel::mpsc::UnboundedReceiver;

use crate::config::Config;
use crate::engine::{Level, View};
use crate::geometry::Layout;

#[derive(Debug, Clone)]
pub enum Event {
    Show { config: Config, layout: Layout },
    View(View),
    Status(Status),
    Hide,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    Level {
        level: Level,
        percent: u32,
        muted: bool,
    },
    Seek {
        seconds: i32,
    },
    /// A Button label or Shape name whose Action ran.
    Ran(String),
    ShapeUnknown,
    Failed(String),
}

/// Blocks the calling thread until `events` closes.
pub fn run(events: UnboundedReceiver<Event>) -> Result<(), String> {
    drop(events);
    Err("the overlay is not built yet".into())
}
