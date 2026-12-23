use std::os::fd::RawFd;

use evdev::{AttributeSetRef, KeyCode};

use crate::engine::Input;

const MOUSE_AND_PAD_BUTTONS: std::ops::Range<u16> = 0x100..0x160;

/// Which keys are held on which keyboard.
#[derive(Default)]
pub struct Keys {
    pub trigger: u16,
    held: Vec<(RawFd, u16)>,
}

impl Keys {
    pub fn change(&mut self, keyboard: RawFd, key: u16, down: bool) -> Option<Input> {
        let known = self.held.contains(&(keyboard, key));
        if known == down || MOUSE_AND_PAD_BUTTONS.contains(&key) {
            return None;
        }
        let trigger_held = self.held.iter().any(|&(_, held)| held == self.trigger);
        if down {
            let other_key_held = self.held.iter().any(|&(_, held)| held != self.trigger);
            self.held.push((keyboard, key));
            if key != self.trigger {
                return Some(Input::OtherKeyDown);
            }
            return (!trigger_held).then_some(Input::TriggerDown { other_key_held });
        }
        self.held.retain(|&held| held != (keyboard, key));
        let released = trigger_held && !self.held.iter().any(|&(_, held)| held == self.trigger);
        released.then_some(Input::TriggerUp)
    }

    /// Takes over the state of a keyboard whose events were not seen. A Trigger Key found held does
    /// not start Zone Mode, because it is unknown what was pressed since.
    pub fn resync(&mut self, keyboard: RawFd, now: &AttributeSetRef<KeyCode>) -> Vec<Input> {
        let mut inputs = Vec::new();
        for (id, key) in self.held.clone() {
            if id == keyboard && !now.contains(KeyCode(key)) {
                inputs.extend(self.change(keyboard, key, false));
            }
        }
        for key in now.iter() {
            let input = self.change(keyboard, key.0, true);
            inputs.extend(input.filter(|input| *input == Input::OtherKeyDown));
        }
        inputs
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use evdev::AttributeSet;

    const ALT: u16 = KeyCode::KEY_LEFTALT.0;
    const A: u16 = KeyCode::KEY_A.0;
    const DOWN: Option<Input> = Some(Input::TriggerDown {
        other_key_held: false,
    });

    fn keys() -> Keys {
        Keys {
            trigger: ALT,
            ..Keys::default()
        }
    }

    #[test]
    fn trigger_on_two_keyboards_is_one_trigger() {
        let mut keys = keys();
        assert_eq!(keys.change(1, ALT, true), DOWN);
        assert_eq!(keys.change(2, ALT, true), None);
        assert_eq!(keys.change(1, ALT, false), None);
        assert_eq!(keys.change(2, ALT, false), Some(Input::TriggerUp));
    }

    #[test]
    fn a_key_held_on_any_keyboard_counts_as_held() {
        let mut keys = keys();
        assert_eq!(keys.change(1, A, true), Some(Input::OtherKeyDown));
        assert_eq!(
            keys.change(2, ALT, true),
            Some(Input::TriggerDown {
                other_key_held: true
            })
        );
        assert_eq!(keys.change(1, A, false), None);
        assert_eq!(keys.change(2, ALT, false), Some(Input::TriggerUp));
        assert_eq!(keys.change(2, ALT, true), DOWN);
    }

    #[test]
    fn mouse_buttons_are_not_keys() {
        let mut keys = keys();
        assert_eq!(keys.change(1, KeyCode::BTN_LEFT.0, true), None);
        assert_eq!(keys.change(1, ALT, true), DOWN);
    }

    #[test]
    fn resync_releases_what_is_up_and_does_not_trigger() {
        let mut keys = keys();
        keys.change(1, ALT, true);
        keys.change(1, A, true);
        assert_eq!(
            keys.resync(1, &AttributeSet::new()),
            [Input::TriggerUp],
            "a lost keyboard"
        );
        let alt = AttributeSet::from_iter([KeyCode::KEY_LEFTALT]);
        assert_eq!(keys.resync(1, &alt), []);
        assert_eq!(keys.change(1, ALT, false), Some(Input::TriggerUp));
        assert_eq!(keys.change(1, ALT, true), DOWN);
    }
}
