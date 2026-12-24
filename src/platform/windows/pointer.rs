use std::time::{Duration, Instant};

use windows::Win32::UI::WindowsAndMessaging::*;

/// The pointer runs a few frames behind the finger.
const LAST_MOVES: Duration = Duration::from_millis(100);

#[derive(Debug, Default, PartialEq)]
enum Grab {
    #[default]
    Off,
    On,
    /// Over, but what its touches caused may still come.
    Ending,
}

/// Decides which mouse events no other program gets: those the touchpad causes during a grab.
#[derive(Default)]
pub struct Pointer {
    grab: Grab,
    /// Buttons whose press was kept from other programs, as bits.
    hidden_buttons: u32,
    /// Windows names the device just before it calls the hook for a button or the wheel.
    button_from_pad: bool,
    /// When the last finger lifted.
    lifted: Option<Instant>,
    /// It names the device of a movement only after the hook.
    last_move_hidden: bool,
}

impl Pointer {
    /// `false` if the touchpad is in use, so nothing changed.
    pub fn set_grab(&mut self, wanted: bool, idle: bool) -> bool {
        if !idle {
            return false;
        }
        match (wanted, &self.grab) {
            (true, Grab::Off) => {
                *self = Self {
                    grab: Grab::On,
                    lifted: self.lifted,
                    ..Self::default()
                }
            }
            (true, _) => self.grab = Grab::On,
            (false, Grab::On) => self.grab = Grab::Ending,
            (false, _) => {}
        }
        true
    }

    /// Whether the grab only waits for `end`.
    pub fn is_ending(&self) -> bool {
        self.grab == Grab::Ending
    }

    pub fn end(&mut self) {
        self.grab = Grab::Off;
    }

    pub fn fingers_lifted(&mut self, now: Instant) {
        self.lifted = Some(now);
    }

    /// Takes what a mouse did. `true` if it was a movement that `hides` kept back although the
    /// touchpad did not make it.
    pub fn moved_by(&mut self, from_pad: bool, has_buttons: bool, still: bool) -> bool {
        if has_buttons {
            self.button_from_pad = from_pad;
        }
        !from_pad && !still && std::mem::take(&mut self.last_move_hidden)
    }

    /// Whether to keep a mouse event from every program. `data` is the number of an extra button.
    pub fn hides(&mut self, message: u32, data: u32, has_finger: bool, now: Instant) -> bool {
        let button = match message {
            WM_MOUSEMOVE => {
                let lifted_now = |at| now.duration_since(at) < LAST_MOVES;
                self.last_move_hidden = has_finger || self.lifted.is_some_and(lifted_now);
                return self.last_move_hidden;
            }
            WM_MOUSEWHEEL | WM_MOUSEHWHEEL => return self.button_from_pad,
            WM_LBUTTONDOWN | WM_LBUTTONUP => 1,
            WM_RBUTTONDOWN | WM_RBUTTONUP => 2,
            WM_MBUTTONDOWN | WM_MBUTTONUP => 4,
            WM_XBUTTONDOWN | WM_XBUTTONUP => 8 << data,
            _ => return false,
        };
        if !self.button_from_pad {
            return false;
        }
        let down = matches!(
            message,
            WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN
        );
        let hidden = self.hidden_buttons & button != 0;
        if down {
            self.hidden_buttons |= button;
        } else {
            self.hidden_buttons &= !button;
        }
        down || hidden
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grabbed() -> Pointer {
        let mut pointer = Pointer::default();
        assert!(pointer.set_grab(true, true));
        pointer
    }

    #[test]
    fn a_grab_starts_and_ends_only_while_the_touchpad_is_idle() {
        let mut pointer = Pointer::default();
        assert!(!pointer.set_grab(true, false));
        assert_eq!(pointer.grab, Grab::Off);
        assert!(pointer.set_grab(true, true));
        assert!(!pointer.set_grab(false, false));
        assert_eq!(pointer.grab, Grab::On);
    }

    #[test]
    fn a_grab_ends_late_unless_it_starts_again() {
        let mut pointer = grabbed();
        pointer.set_grab(false, true);
        assert!(pointer.is_ending());
        pointer.set_grab(true, true);
        assert_eq!(pointer.grab, Grab::On);
        pointer.set_grab(false, true);
        pointer.end();
        pointer.set_grab(false, true);
        assert_eq!(pointer.grab, Grab::Off, "there was no grab to end");
    }

    #[test]
    fn movement_is_hidden_while_a_finger_is_down_and_just_after() {
        let mut pointer = grabbed();
        let now = Instant::now();
        assert!(!pointer.hides(WM_MOUSEMOVE, 0, false, now));
        assert!(pointer.hides(WM_MOUSEMOVE, 0, true, now));
        pointer.fingers_lifted(now);
        assert!(pointer.hides(WM_MOUSEMOVE, 0, false, now + LAST_MOVES / 2));
        assert!(!pointer.hides(WM_MOUSEMOVE, 0, false, now + LAST_MOVES));
    }

    #[test]
    fn a_hidden_movement_of_a_mouse_is_repeated_once() {
        let mut pointer = grabbed();
        let now = Instant::now();
        pointer.hides(WM_MOUSEMOVE, 0, true, now);
        assert!(!pointer.moved_by(true, false, false), "the touchpad's own");
        assert!(!pointer.moved_by(false, true, true), "only a button");
        assert!(pointer.moved_by(false, false, false));
        assert!(!pointer.moved_by(false, false, false));
        pointer.hides(WM_MOUSEMOVE, 0, false, now);
        assert!(!pointer.moved_by(false, false, false), "it was let through");
    }

    #[test]
    fn nothing_hidden_before_a_grab_is_repeated_in_it() {
        let mut pointer = grabbed();
        pointer.hides(WM_MOUSEMOVE, 0, true, Instant::now());
        pointer.end();
        pointer.set_grab(true, true);
        assert!(!pointer.moved_by(false, false, false));
    }

    #[test]
    fn buttons_and_the_wheel_are_hidden_only_from_the_touchpad() {
        let mut pointer = grabbed();
        let now = Instant::now();
        let mut hides = |from_pad, message, data| {
            pointer.moved_by(from_pad, true, true);
            pointer.hides(message, data, true, now)
        };
        assert!(!hides(false, WM_LBUTTONDOWN, 0));
        assert!(!hides(false, WM_MOUSEWHEEL, 0));
        assert!(hides(true, WM_MOUSEHWHEEL, 0));
        assert!(hides(true, WM_RBUTTONDOWN, 0));
        assert!(hides(true, WM_XBUTTONDOWN, 1));
        assert!(!hides(true, WM_XBUTTONUP, 2), "another button");
        assert!(hides(true, WM_XBUTTONUP, 1));
        assert!(hides(true, WM_RBUTTONUP, 0));
        assert!(!hides(true, WM_RBUTTONUP, 0), "its press was let through");
    }
}
