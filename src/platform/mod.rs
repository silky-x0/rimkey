mod jobs;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(windows)]
mod windows;

pub use jobs::Actions;
#[cfg(target_os = "linux")]
use linux::Worker;
#[cfg(target_os = "linux")]
pub use linux::{
    Devices, Only, Recorder, Stop, check_wayland, connect_overlay, daemon_running, exit_on_signals,
    lock_instance, pad, stopped,
};
#[cfg(windows)]
use windows::Worker;
#[cfg(windows)]
pub use windows::{
    Devices, Only, Recorder, Stop, Tray, app_icon, attach_console, daemon_running, exit_on_signals,
    lock_instance, open_from_shell, pad, show_problem, stopped,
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
