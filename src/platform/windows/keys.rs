use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Input::RAWKEYBOARD;
use windows::Win32::UI::WindowsAndMessaging::{RI_KEY_BREAK, RI_KEY_E0};

use crate::config::TriggerKey;
use crate::engine::Input;

/// Keyboards send this around some keys. It is not a key.
const FAKE_KEY: u16 = 0xff;
const ALT_SCAN_CODE: u16 = 0x38;
const RIGHT_SHIFT_SCAN_CODE: u16 = 0x36;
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

/// Which keys are held on which keyboard.
#[derive(Clone, Default, PartialEq, Eq, Hash)]
pub struct Keys {
    trigger: u16,
    held: Vec<(isize, u16)>,
    /// Modifiers released while `Keys` watched, so `let_go` tells a release from an unseen hold.
    released: Vec<u16>,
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
        if !down {
            let trigger_held = self.trigger_held();
            self.held.retain(|&held| held != (keyboard, key));
            self.record_released(key);
            return (trigger_held && !self.trigger_held()).then_some(Input::TriggerUp);
        }
        if self.held.contains(&(keyboard, key)) {
            return None;
        }
        let trigger_held = self.trigger_held();
        if key == self.trigger {
            self.held.retain(|&(_, held)| held == key || is_down(held));
            self.released.retain(|&modifier| is_down(modifier));
        }
        for with in up_with(VIRTUAL_KEY(key)) {
            self.released.retain(|&modifier| modifier != with.0);
        }
        let other_key_held = self.held.iter().any(|&(_, held)| held != self.trigger);
        self.held.push((keyboard, key));
        if key != self.trigger {
            return Some(Input::OtherKeyDown);
        }
        // Raw Input does not show a modifier pressed while a window with more rights was in
        // front.
        let unseen = MODIFIERS
            .into_iter()
            .filter(|&modifier| !up_with(VIRTUAL_KEY(key)).any(|with| with == modifier))
            .any(|modifier| is_down(modifier.0));
        (!trigger_held).then_some(Input::TriggerDown {
            other_key_held: other_key_held || unseen,
        })
    }

    /// The Menu key's release is kept from Windows on purpose.
    pub fn menu_held(&self) -> bool {
        self.trigger == VK_APPS.0 && self.trigger_held()
    }

    /// Whether a modifier is held by any keyboard, directly or as the Ctrl of AltGr.
    pub fn holds(&self, modifier: u16) -> bool {
        MODIFIERS.contains(&VIRTUAL_KEY(modifier)) && self.is_held_by_any(modifier)
    }

    /// Whether a modifier that an Action put down again was released since and has no holder left.
    pub fn let_go(&self, modifier: u16) -> bool {
        !self.is_held_by_any(modifier) && self.released.contains(&modifier)
    }

    pub fn record_released(&mut self, key: u16) {
        for with in up_with(VIRTUAL_KEY(key)) {
            if MODIFIERS.contains(&with)
                && !self.is_held_by_any(with.0)
                && !self.released.contains(&with.0)
            {
                self.released.push(with.0);
            }
        }
    }

    fn is_held_by_any(&self, modifier: u16) -> bool {
        self.held
            .iter()
            .flat_map(|&(_, held)| up_with(VIRTUAL_KEY(held)))
            .any(|with| with.0 == modifier)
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
        self.record_released(self.trigger);
        Some(Input::TriggerUp)
    }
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
        (VK_SHIFT, _) if keyboard.MakeCode == RIGHT_SHIFT_SCAN_CODE => VK_RSHIFT,
        (VK_SHIFT, _) => VK_LSHIFT,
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

    /// Windows holds only what these tests press.
    fn pressed(key: u16) -> bool {
        key == ALT || key == A
    }

    #[test]
    fn trigger_on_two_keyboards_is_one_trigger() {
        let mut keys = keys();
        assert_eq!(keys.change(1, ALT, true, pressed), DOWN);
        assert_eq!(keys.change(1, ALT, true, pressed), None, "a repeat");
        assert_eq!(keys.change(2, ALT, true, pressed), None);
        assert_eq!(keys.change(1, ALT, false, pressed), None);
        assert_eq!(keys.change(2, ALT, false, pressed), Some(Input::TriggerUp));
    }

    #[test]
    fn a_held_key_counts_only_while_windows_says_so() {
        let mut keys = keys();
        assert_eq!(keys.change(1, A, true, pressed), Some(Input::OtherKeyDown));
        assert_eq!(
            keys.change(2, ALT, true, pressed),
            Some(Input::TriggerDown {
                other_key_held: true
            })
        );
        keys.change(2, ALT, false, pressed);
        assert_eq!(keys.change(2, ALT, true, |key| key == ALT), DOWN);
    }

    #[test]
    fn a_modifier_held_unseen_is_another_key() {
        let mut keys = keys();
        let windows_holds = |key| key == ALT || key == VK_LWIN.0;
        let other_key_held = Some(Input::TriggerDown {
            other_key_held: true,
        });
        assert_eq!(keys.change(1, ALT, true, windows_holds), other_key_held);
        let mut alt_gr = Keys {
            trigger: VK_RMENU.0,
            ..Keys::default()
        };
        let windows_holds = |key| key == VK_RMENU.0 || key == VK_LCONTROL.0;
        assert_eq!(
            alt_gr.change(1, VK_RMENU.0, true, windows_holds),
            DOWN,
            "the Ctrl of AltGr"
        );
    }

    #[test]
    fn a_trigger_released_unseen_is_noticed_once() {
        let mut keys = keys();
        keys.change(1, ALT, true, pressed);
        assert_eq!(keys.check_trigger(|_| true), None);
        assert_eq!(keys.check_trigger(|_| false), Some(Input::TriggerUp));
        assert_eq!(keys.check_trigger(|_| false), None);
        assert_eq!(keys.change(1, ALT, true, pressed), DOWN);
    }

    #[test]
    fn a_modifier_put_down_again_is_let_go_once_nobody_holds_it() {
        let mut keys = keys();
        assert!(
            !keys.let_go(ALT),
            "may have been held while another window had focus"
        );
        keys.change(1, ALT, true, pressed);
        assert!(keys.holds(ALT));
        keys.change(2, ALT, true, pressed);
        keys.change(1, ALT, false, pressed);
        assert!(!keys.let_go(ALT), "the other keyboard holds it");
        keys.change(2, ALT, false, pressed);
        assert!(keys.let_go(ALT));
        keys.change(1, A, true, pressed);
        assert!(!keys.holds(A), "only modifiers are tracked");
        keys.change(0, VK_RMENU.0, true, pressed);
        assert!(!keys.let_go(VK_LCONTROL.0), "the Ctrl of AltGr");
        assert!(keys.holds(VK_LCONTROL.0));
        keys.change(0, VK_RMENU.0, false, pressed);
        assert!(keys.let_go(VK_RMENU.0) && keys.let_go(VK_LCONTROL.0));
    }

    #[test]
    fn an_unseen_modifier_release_is_still_noticed() {
        let mut keys = keys();
        assert_eq!(keys.change(1, VK_LWIN.0, false, |_| false), None);
        assert!(keys.let_go(VK_LWIN.0));
        keys.change(1, ALT, true, |key| key == ALT);
        assert!(!keys.let_go(VK_LWIN.0), "cleared once no longer down");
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
        assert_eq!(raw(VK_SHIFT, 0), Some((VK_LSHIFT.0, true)));
        let right_shift = RAWKEYBOARD {
            VKey: VK_SHIFT.0,
            MakeCode: RIGHT_SHIFT_SCAN_CODE,
            ..Default::default()
        };
        assert_eq!(decode(&right_shift), Some((VK_RSHIFT.0, true)));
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
