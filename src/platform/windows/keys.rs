use std::sync::atomic::{AtomicU8, Ordering};

use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Input::RAWKEYBOARD;
use windows::Win32::UI::WindowsAndMessaging::{RI_KEY_BREAK, RI_KEY_E0};

use crate::config::TriggerKey;
use crate::engine::Input;

/// Keyboards send this around some keys. It is not a key.
const FAKE_KEY: u16 = 0xff;
const ALT_SCAN_CODE: u16 = 0x38;
pub const MODIFIERS: [VIRTUAL_KEY; 8] = [
    VK_LMENU,
    VK_RMENU,
    VK_LCONTROL,
    VK_RCONTROL,
    VK_LSHIFT,
    VK_RSHIFT,
    VK_LWIN,
    VK_RWIN,
];
/// What `Keys::publish` last told, as bits in the order of `MODIFIERS`.
static HELD: AtomicU8 = AtomicU8::new(0);

/// Which keys are held on which keyboard.
#[derive(Default)]
pub struct Keys {
    trigger: u16,
    held: Vec<(isize, u16)>,
}

impl Keys {
    pub fn set_trigger(&mut self, trigger: u16) {
        self.trigger = trigger;
    }

    pub fn trigger_held(&self) -> bool {
        self.is_held(self.trigger)
    }

    /// `is_down` asks Windows, because a key may be released unseen while a password prompt or a
    /// window with more rights has the keyboard.
    pub fn change(
        &mut self,
        keyboard: isize,
        key: u16,
        down: bool,
        is_down: impl Fn(u16) -> bool,
    ) -> Option<Input> {
        if self.held.contains(&(keyboard, key)) == down {
            return None;
        }
        let trigger_held = self.trigger_held();
        if down {
            if key == self.trigger {
                self.held.retain(|&(_, held)| held == key || is_down(held));
            }
            let other_key_held = self.held.iter().any(|&(_, held)| held != self.trigger);
            self.held.push((keyboard, key));
            if key != self.trigger {
                return Some(Input::OtherKeyDown);
            }
            return (!trigger_held).then_some(Input::TriggerDown { other_key_held });
        }
        self.held.retain(|&held| held != (keyboard, key));
        (trigger_held && !self.trigger_held()).then_some(Input::TriggerUp)
    }

    /// The Menu key's release is kept from Windows on purpose.
    pub fn menu_held(&self) -> bool {
        self.trigger == VK_APPS.0 && self.trigger_held()
    }

    /// Whether Windows takes a modifier for held that no keyboard holds.
    pub fn is_stuck(&self, key: u16, is_down: impl Fn(u16) -> bool) -> bool {
        MODIFIERS.contains(&VIRTUAL_KEY(key)) && !self.is_held(key) && is_down(key)
    }

    /// Tells `held_modifiers`.
    pub fn publish(&self) {
        let bits = (0..).zip(MODIFIERS).filter(|(_, key)| self.is_held(key.0));
        let bits = bits.fold(0, |bits, (index, _)| bits | 1 << index);
        HELD.store(bits, Ordering::SeqCst);
    }

    fn is_held(&self, key: u16) -> bool {
        self.held.iter().any(|&(_, held)| held == key)
    }

    /// Notices a Trigger Key that was released unseen.
    pub fn check_trigger(&mut self, is_down: impl Fn(u16) -> bool) -> Option<Input> {
        if !self.trigger_held() || is_down(self.trigger) {
            return None;
        }
        self.held.retain(|&(_, held)| held != self.trigger);
        Some(Input::TriggerUp)
    }
}

/// The modifiers that keyboards hold, whatever programs pressed or released.
pub fn held_modifiers() -> Vec<VIRTUAL_KEY> {
    let bits = HELD.load(Ordering::SeqCst);
    let held = (0..)
        .zip(MODIFIERS)
        .filter(|(index, _)| bits & 1 << index != 0);
    held.map(|(_, key)| key).collect()
}

/// What must be up once a modifier is up. The Ctrl of AltGr stays down if a window with another
/// layout came to the front meanwhile.
pub fn up_with(modifier: VIRTUAL_KEY) -> impl Iterator<Item = VIRTUAL_KEY> {
    let ctrl = (modifier == VK_RMENU).then_some(VK_LCONTROL);
    std::iter::once(modifier).chain(ctrl)
}

/// Which key it is, telling left from right, and whether it went down.
pub fn decode(keyboard: &RAWKEYBOARD) -> Option<(u16, bool)> {
    // On layouts with AltGr, Windows puts a Ctrl key before Right Alt.
    let is_alt_gr = keyboard.VKey == VK_CONTROL.0 && keyboard.MakeCode == ALT_SCAN_CODE;
    if keyboard.VKey == FAKE_KEY || is_alt_gr {
        return None;
    }
    let flags = u32::from(keyboard.Flags);
    let extended = flags & RI_KEY_E0 != 0;
    let key = match (VIRTUAL_KEY(keyboard.VKey), extended) {
        (VK_MENU, false) => VK_LMENU,
        (VK_MENU, true) => VK_RMENU,
        (VK_CONTROL, false) => VK_LCONTROL,
        (VK_CONTROL, true) => VK_RCONTROL,
        (key, _) => key,
    };
    Some((key.0, flags & RI_KEY_BREAK == 0))
}

pub fn is_down(key: u16) -> bool {
    // SAFETY: takes no pointers.
    unsafe { GetAsyncKeyState(key.into()) < 0 }
}

pub fn key_code(trigger_key: TriggerKey) -> u16 {
    match trigger_key {
        TriggerKey::LeftAlt => VK_LMENU,
        TriggerKey::RightAlt => VK_RMENU,
        TriggerKey::LeftCtrl => VK_LCONTROL,
        TriggerKey::RightCtrl => VK_RCONTROL,
        TriggerKey::LeftSuper => VK_LWIN,
        TriggerKey::RightSuper => VK_RWIN,
        TriggerKey::Menu => VK_APPS,
    }
    .0
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALT: u16 = VK_LMENU.0;
    const A: u16 = VK_A.0;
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
        assert_eq!(keys.change(1, ALT, true, |_| true), DOWN);
        assert_eq!(keys.change(1, ALT, true, |_| true), None, "a repeat");
        assert_eq!(keys.change(2, ALT, true, |_| true), None);
        assert_eq!(keys.change(1, ALT, false, |_| true), None);
        assert_eq!(keys.change(2, ALT, false, |_| true), Some(Input::TriggerUp));
    }

    #[test]
    fn a_held_key_counts_only_while_windows_says_so() {
        let mut keys = keys();
        assert_eq!(keys.change(1, A, true, |_| true), Some(Input::OtherKeyDown));
        assert_eq!(
            keys.change(2, ALT, true, |_| true),
            Some(Input::TriggerDown {
                other_key_held: true
            })
        );
        keys.change(2, ALT, false, |_| true);
        assert_eq!(keys.change(2, ALT, true, |key| key != A), DOWN);
    }

    #[test]
    fn a_trigger_released_unseen_is_noticed_once() {
        let mut keys = keys();
        keys.change(1, ALT, true, |_| true);
        assert_eq!(keys.check_trigger(|_| true), None);
        assert_eq!(keys.check_trigger(|_| false), Some(Input::TriggerUp));
        assert_eq!(keys.check_trigger(|_| false), None);
        assert_eq!(keys.change(1, ALT, true, |_| true), DOWN);
    }

    #[test]
    fn a_modifier_is_stuck_if_only_windows_holds_it() {
        const MENU: u16 = VK_APPS.0;
        let mut keys = keys();
        assert!(keys.is_stuck(ALT, |_| true));
        assert!(!keys.is_stuck(ALT, |_| false));
        assert!(!keys.is_stuck(A, |_| true), "may be another program's");
        assert!(!keys.is_stuck(MENU, |_| true), "kept back on purpose");
        keys.change(1, ALT, true, |_| true);
        keys.change(2, ALT, true, |_| true);
        keys.change(1, ALT, false, |_| true);
        assert!(!keys.is_stuck(ALT, |_| true), "the other keyboard holds it");
    }

    #[test]
    fn held_modifiers_are_told_to_other_threads() {
        let mut keys = keys();
        keys.change(1, VK_RWIN.0, true, |_| true);
        keys.change(1, A, true, |_| true);
        keys.change(1, ALT, true, |_| true);
        keys.publish();
        assert_eq!(held_modifiers(), [VK_LMENU, VK_RWIN]);
        keys.change(1, ALT, false, |_| true);
        keys.publish();
        assert_eq!(held_modifiers(), [VK_RWIN]);
    }

    #[test]
    fn left_and_right_are_told_apart() {
        let raw = |key: VIRTUAL_KEY, flags: u32| {
            decode(&RAWKEYBOARD {
                VKey: key.0,
                Flags: flags as u16,
                ..Default::default()
            })
        };
        assert_eq!(raw(VK_MENU, 0), Some((VK_LMENU.0, true)));
        assert_eq!(
            raw(VK_MENU, RI_KEY_E0 | RI_KEY_BREAK),
            Some((VK_RMENU.0, false))
        );
        assert_eq!(raw(VK_CONTROL, RI_KEY_E0), Some((VK_RCONTROL.0, true)));
        assert_eq!(raw(VIRTUAL_KEY(FAKE_KEY), RI_KEY_E0), None);
    }

    #[test]
    fn the_ctrl_of_alt_gr_goes_up_with_it() {
        let up = |key| up_with(key).collect::<Vec<_>>();
        assert_eq!(up(VK_RMENU), [VK_RMENU, VK_LCONTROL]);
        assert_eq!(up(VK_LMENU), [VK_LMENU]);
    }

    #[test]
    fn the_ctrl_of_alt_gr_is_no_key() {
        let mut alt_gr = RAWKEYBOARD {
            VKey: VK_CONTROL.0,
            MakeCode: 0x38,
            Flags: RI_KEY_E0 as u16,
            ..Default::default()
        };
        assert_eq!(decode(&alt_gr), None);
        alt_gr.VKey = VK_MENU.0;
        assert_eq!(decode(&alt_gr), Some((VK_RMENU.0, true)));
    }
}
