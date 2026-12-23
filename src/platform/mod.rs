use iced::futures::channel::mpsc::UnboundedReceiver;

use crate::geometry::{Pad, Point};

#[derive(Debug, Clone, PartialEq)]
pub enum RecordEvent {
    Point(Point),
    /// The finger lifted, so the stroke is complete.
    Lift,
    Failed(String),
}

/// Takes the touchpad from the pointer until dropped.
pub struct Recorder {}

impl Recorder {
    pub fn start() -> Result<(Self, UnboundedReceiver<RecordEvent>), String> {
        Err("recording is not built yet".into())
    }
}

/// Size of the touchpad Rimkey uses.
pub fn pad() -> Result<Pad, String> {
    Err("touchpad detection is not built yet".into())
}
