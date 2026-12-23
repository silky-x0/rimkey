#[cfg(target_os = "linux")]
mod linux;

#[cfg(target_os = "linux")]
pub use linux::{
    Actions, Devices, Only, Recorder, daemon_running, exit_on_signals, lock_instance, pad,
};

use crate::config::Action;
use crate::engine::Level;
use crate::geometry::Point;

#[derive(Debug, Clone, PartialEq)]
pub enum RecordEvent {
    Point(Point),
    /// The finger lifted, so the stroke is complete.
    Lift,
    Failed(String),
}

/// Work for `Actions`.
#[derive(Debug, Clone, PartialEq)]
pub enum Job {
    Adjust {
        level: Level,
        percent: i32,
    },
    Seek {
        seconds: i32,
    },
    /// `name` is the Button label or Shape name.
    Run {
        name: String,
        action: Action,
    },
}
