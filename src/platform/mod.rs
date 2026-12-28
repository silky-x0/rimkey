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
    Devices, Recorder, Stop, check_wayland, connect_overlay, daemon_running, exit_on_signals,
    lock_instance, pad, stopped,
};
#[cfg(windows)]
use windows::Worker;
#[cfg(windows)]
pub use windows::{
    Devices, Recorder, Stop, Tray, app_icon, attach_console, daemon_running, exit_on_signals,
    lock_instance, open_from_shell, pad, show_open_settings, show_problem, stopped,
};

use crate::config::Action;
use std::path::PathBuf;

use crate::engine::{Input, Level, Phase};
use crate::geometry::Point;

pub const NO_INPUT_PERMISSION: &str = "Rimkey may not read the touchpad and keyboard. Run\n  \
     sudo usermod -aG input $USER\nthen log out and back in.";
pub const NO_UINPUT_PERMISSION: &str = "Rimkey may not use /dev/uinput. Run\n  \
     echo 'KERNEL==\"uinput\", GROUP=\"input\", MODE=\"0660\", OPTIONS+=\"static_node=uinput\"' | sudo tee /etc/udev/rules.d/60-rimkey.rules\n  \
     sudo usermod -aG input $USER\nthen restart the computer.";

#[derive(Debug, Clone, PartialEq)]
pub enum RecordEvent {
    Point(Point),
    /// The finger lifted, so the stroke is complete.
    Lift,
    /// The touchpad cancelled the touch, e.g. for a palm.
    Cancel,
    Failed(String),
}

impl RecordEvent {
    pub(crate) fn end(phase: Phase) -> Self {
        match phase {
            Phase::Cancel => Self::Cancel,
            _ => Self::Lift,
        }
    }
}

fn landings_last(touches: &mut [Input]) {
    // The engine follows a landing finger only if no other is down.
    touches.sort_by_key(|input| {
        matches!(
            input,
            Input::Touch {
                phase: Phase::Down,
                ..
            }
        )
    });
}

/// Device files to use instead of searching for them.
/// Windows does not tell keyboards and touchpads apart by file, so there these must stay empty.
#[derive(Debug, Clone, Default)]
pub struct Only {
    pub touchpad: Option<PathBuf>,
    pub keyboard: Option<PathBuf>,
}

pub struct Wake {
    pub inputs: Vec<Input>,
    pub config_touched: bool,
    pub stop: bool,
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

#[cfg(test)]
mod tests {
    use super::RecordEvent;
    use crate::engine::Phase;

    #[test]
    fn a_cancelled_touch_ends_as_cancel_and_any_other_as_lift() {
        assert_eq!(RecordEvent::end(Phase::Cancel), RecordEvent::Cancel);
        assert_eq!(RecordEvent::end(Phase::Up), RecordEvent::Lift);
    }
}
