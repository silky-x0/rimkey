#[cfg(target_os = "linux")]
mod linux;

#[cfg(target_os = "linux")]
pub use linux::{Devices, Only, Recorder, exit_on_signals, pad, start_actions};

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

/// Whether `rimkey daemon` runs in this session.
pub fn daemon_running() -> bool {
    false
}

/// Work for the thread behind `start_actions`.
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
