use std::io;
use std::os::fd::AsRawFd;
use std::time::{Instant, SystemTime};

use evdev::raw_stream::RawDevice;
use evdev::{
    AbsoluteAxisCode as Abs, EventType, InputEvent, KeyCode, PropType, SynchronizationCode,
};

use super::{Timed, poll, read_events, retry};
use crate::engine::{Input, Phase};
use crate::geometry::{Pad, Point};

const TOOL_PALM: i32 = 2;
/// BTN_LEFT to BTN_TASK.
const PAD_BUTTONS: std::ops::RangeInclusive<u16> = 0x110..=0x117;
/// What libinput assumes when a touchpad does not report its resolution.
const FALLBACK_SIZE_MM: [f32; 2] = [69.0, 50.0];

pub struct Touchpad {
    pub device: RawDevice,
    contacts: Contacts,
    held_buttons: Vec<u16>,
    reported_held: bool,
    /// The kernel names a slot only when it changes, so the compositor must find its last one again
    /// after a grab.
    slot_at_grab: Option<usize>,
}

#[derive(Debug, Clone, Copy)]
struct Axis {
    min: f32,
    max: f32,
    units_per_mm: f32,
}

/// Turns the kernel's multitouch slots into touches.
struct Contacts {
    axes: [Axis; 2],
    slot: usize,
    slots: Vec<Slot>,
}

/// The kernel reports only what differs from the slot's last contact, so values outlive a lift.
#[derive(Debug, Clone, Default)]
struct Slot {
    tracking_id: i32,
    raw: [i32; 2],
    tool: i32,
    contact: Option<Contact>,
}

#[derive(Debug, Clone, Copy)]
struct Contact {
    id: i32,
    at: Point,
    palm: bool,
}

impl Touchpad {
    /// `None` if the device is not a touchpad.
    pub fn new(device: RawDevice) -> io::Result<Option<Self>> {
        let axes = device.supported_absolute_axes();
        let is_touchpad = device.properties().contains(PropType::POINTER)
            && device
                .supported_keys()
                .is_some_and(|keys| keys.contains(KeyCode::BTN_TOOL_FINGER))
            && [
                Abs::ABS_MT_SLOT,
                Abs::ABS_MT_TRACKING_ID,
                Abs::ABS_MT_POSITION_X,
                Abs::ABS_MT_POSITION_Y,
            ]
            .into_iter()
            .all(|axis| axes.is_some_and(|axes| axes.contains(axis)));
        if !is_touchpad {
            return Ok(None);
        }
        let info = retry(|| device.get_abs_state())?;
        let axis = |code: Abs, fallback_mm| {
            let info = info[usize::from(code.0)];
            Axis::new(info.minimum, info.maximum, info.resolution, fallback_mm)
        };
        let slot_count = info[usize::from(Abs::ABS_MT_SLOT.0)].maximum + 1;
        let contacts = Contacts {
            axes: [
                axis(Abs::ABS_MT_POSITION_X, FALLBACK_SIZE_MM[0]),
                axis(Abs::ABS_MT_POSITION_Y, FALLBACK_SIZE_MM[1]),
            ],
            slot: 0,
            slots: vec![Slot::default(); slot_count.max(1) as usize],
        };
        Ok(Some(Self {
            device,
            contacts,
            held_buttons: Vec::new(),
            reported_held: false,
            slot_at_grab: None,
        }))
    }

    pub fn pad(&self) -> Pad {
        let [width_mm, height_mm] = self.contacts.axes.map(|axis| axis.mm(axis.max));
        Pad {
            width_mm,
            height_mm,
        }
    }

    pub fn read(&mut self) -> io::Result<Vec<Timed>> {
        let Some(events) = read_events(&mut self.device)? else {
            let now = SystemTime::now();
            return Ok(self.resync()?.into_iter().map(|t| (now, t)).collect());
        };
        let mut inputs = Vec::new();
        for event in events {
            match event.event_type() {
                EventType::ABSOLUTE => self.contacts.change(Abs(event.code()), event.value()),
                EventType::SYNCHRONIZATION if event.code() == SynchronizationCode::SYN_REPORT.0 => {
                    let frame = self.frame(Phase::Up).into_iter();
                    inputs.extend(frame.map(|input| (event.timestamp(), input)));
                }
                EventType::KEY if PAD_BUTTONS.contains(&event.code()) => {
                    self.held_buttons.retain(|&button| button != event.code());
                    if event.value() != 0 {
                        self.held_buttons.push(event.code());
                    }
                }
                _ => {}
            }
        }
        Ok(inputs)
    }

    fn frame(&mut self, gone: Phase) -> Vec<Input> {
        let mut inputs = self.contacts.frame(gone);
        let held = !self.held_buttons.is_empty();
        if self.reported_held != held {
            self.reported_held = held;
            inputs.push(Input::PadButtons { held });
        }
        inputs
    }

    /// Reads the fingers and buttons that are down now. A finger that lifted unseen is cancelled.
    pub fn resync(&mut self) -> io::Result<Vec<Input>> {
        let slot = self.kernel_slot()?;
        for axis in [
            Abs::ABS_MT_TRACKING_ID,
            Abs::ABS_MT_POSITION_X,
            Abs::ABS_MT_POSITION_Y,
            Abs::ABS_MT_TOOL_TYPE,
        ] {
            for (slot, value) in self.read_slots(axis)?.into_iter().enumerate() {
                self.contacts.change(Abs::ABS_MT_SLOT, slot as i32);
                self.contacts.change(axis, value);
            }
        }
        self.contacts.change(Abs::ABS_MT_SLOT, slot);
        self.held_buttons = retry(|| self.device.get_key_state())?
            .iter()
            .map(|key| key.0)
            .filter(|key| PAD_BUTTONS.contains(key))
            .collect();
        Ok(self.frame(Phase::Cancel))
    }

    pub fn is_grabbed(&self) -> bool {
        self.device.is_grabbed()
    }

    /// `false` if the touchpad is in use. The compositor must see every finger and button both go
    /// down and up, so the grab only changes while none is down.
    pub fn set_grab(&mut self, wanted: bool) -> io::Result<bool> {
        if self.is_grabbed() == wanted {
            return Ok(true);
        }
        if self.contacts.any_finger() || !self.held_buttons.is_empty() {
            return Ok(false);
        }
        if !wanted {
            if !self.restore_slot()? {
                return Ok(false);
            }
            retry(|| self.device.ungrab())?;
            self.slot_at_grab = None;
            return Ok(true);
        }
        // Whatever happened since the last read also went to the compositor, but what happens
        // between a grab and its undoing does not.
        if self.has_unread()? {
            return Ok(false);
        }
        retry(|| self.device.grab())?;
        // An event that the kernel was delivering during the grab still went to the compositor.
        // This request waits until it can be read here too.
        retry(|| self.device.get_led_state())?;
        if self.has_unread()? {
            retry(|| self.device.ungrab())?;
            return Ok(false);
        }
        self.slot_at_grab = Some(self.contacts.slot);
        Ok(true)
    }

    fn has_unread(&self) -> io::Result<bool> {
        Ok(!poll(&[self.device.as_raw_fd()], Some(Instant::now()))?.is_empty())
    }

    /// `false` if a finger landed meanwhile. Without write access the slot stays as it is.
    fn restore_slot(&mut self) -> io::Result<bool> {
        let Some(wanted) = self.slot_at_grab else {
            return Ok(true);
        };
        if self.kernel_slot()? as usize == wanted {
            return Ok(true);
        }
        // The kernel passes the slot on only together with a value that changes in it.
        let x = self.read_slots(Abs::ABS_MT_POSITION_X)?[wanted];
        let other_x = self.contacts.axes[0].far_from(x);
        let absolute = |axis: Abs, value| InputEvent::new(EventType::ABSOLUTE.0, axis.0, value);
        let events = [
            absolute(Abs::ABS_MT_SLOT, wanted as i32),
            absolute(Abs::ABS_MT_POSITION_X, other_x),
            InputEvent::new(
                EventType::SYNCHRONIZATION.0,
                SynchronizationCode::SYN_REPORT.0,
                0,
            ),
        ];
        match retry(|| self.device.send_events(&events)) {
            Ok(()) => Ok(self.kernel_slot()? as usize == wanted),
            Err(error) if error.raw_os_error() == Some(libc::EBADF) => Ok(true),
            Err(error) => Err(error),
        }
    }

    fn kernel_slot(&self) -> io::Result<i32> {
        Ok(retry(|| self.device.get_abs_state())?[usize::from(Abs::ABS_MT_SLOT.0)].value)
    }

    fn read_slots(&self, axis: Abs) -> io::Result<Vec<i32>> {
        const EVIOCGMTSLOTS: u64 = 0x8000_450a;
        let mut buffer = vec![0i32; self.contacts.slots.len() + 1];
        buffer[0] = axis.0.into();
        let request = EVIOCGMTSLOTS | (size_of_val(&buffer[..]) as u64) << 16;
        // SAFETY: the kernel writes at most the size encoded in `request`, which is the buffer's.
        retry(|| {
            match unsafe {
                libc::ioctl(
                    self.device.as_raw_fd(),
                    request as libc::Ioctl,
                    buffer.as_mut_ptr(),
                )
            } {
                0.. => Ok(()),
                _ => Err(io::Error::last_os_error()),
            }
        })?;
        buffer.remove(0);
        Ok(buffer)
    }
}

impl Drop for Touchpad {
    fn drop(&mut self) {
        let _ = self.restore_slot();
    }
}

impl Axis {
    fn new(min: i32, max: i32, units_per_mm: i32, fallback_mm: f32) -> Self {
        let (min, max) = (min as f32, max as f32);
        Self {
            min,
            max,
            units_per_mm: if units_per_mm > 0 {
                units_per_mm as f32
            } else {
                (max - min).max(1.0) / fallback_mm
            },
        }
    }

    fn mm(&self, value: f32) -> f32 {
        (value - self.min) / self.units_per_mm
    }

    /// Half the axis away from `value`, so the kernel cannot take it for noise.
    fn far_from(&self, value: i32) -> i32 {
        let half = (self.max - self.min) / 2.0;
        let value = value as f32;
        (if value < self.min + half {
            value + half
        } else {
            value - half
        }) as i32
    }
}

impl Contacts {
    fn change(&mut self, axis: Abs, value: i32) {
        if axis == Abs::ABS_MT_SLOT {
            self.slot = value as usize;
        }
        let Some(slot) = self.slots.get_mut(self.slot) else {
            return;
        };
        match axis {
            Abs::ABS_MT_TRACKING_ID => slot.tracking_id = value,
            Abs::ABS_MT_POSITION_X => slot.raw[0] = value,
            Abs::ABS_MT_POSITION_Y => slot.raw[1] = value,
            Abs::ABS_MT_TOOL_TYPE => slot.tool = value,
            _ => {}
        }
    }

    /// What changed since the last frame. `gone` is how a finger that left is reported.
    fn frame(&mut self, gone: Phase) -> Vec<Input> {
        let mut touches = Vec::new();
        for slot in &mut self.slots {
            let mut report = |contact: Contact, phase| {
                touches.push(Input::Touch {
                    id: contact.id,
                    phase,
                    at: contact.at,
                });
            };
            if let Some(contact) = slot.contact.take_if(|c| c.id != slot.tracking_id)
                && !contact.palm
            {
                report(contact, gone);
            }
            if slot.tracking_id < 0 {
                continue;
            }
            let palm = slot.tool == TOOL_PALM;
            let at = [0, 1].map(|i| self.axes[i].mm(slot.raw[i] as f32));
            match &mut slot.contact {
                None => {
                    let contact = Contact {
                        id: slot.tracking_id,
                        at,
                        palm,
                    };
                    slot.contact = Some(contact);
                    if !palm {
                        report(contact, Phase::Down);
                    }
                }
                Some(contact) if contact.palm => {}
                Some(contact) if palm => {
                    contact.palm = true;
                    report(*contact, Phase::Cancel);
                }
                Some(contact) if contact.at != at => {
                    contact.at = at;
                    report(*contact, Phase::Move);
                }
                Some(_) => {}
            }
        }
        touches
    }

    fn any_finger(&self) -> bool {
        self.slots
            .iter()
            .any(|slot| slot.contact.is_some_and(|contact| !contact.palm))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const X: Abs = Abs::ABS_MT_POSITION_X;
    const Y: Abs = Abs::ABS_MT_POSITION_Y;
    const SLOT: Abs = Abs::ABS_MT_SLOT;
    const ID: Abs = Abs::ABS_MT_TRACKING_ID;
    const TOOL: Abs = Abs::ABS_MT_TOOL_TYPE;

    fn contacts() -> Contacts {
        let slot = Slot {
            tracking_id: -1,
            ..Slot::default()
        };
        Contacts {
            axes: [Axis::new(0, 3234, 32, 69.0), Axis::new(100, 1700, 32, 50.0)],
            slot: 0,
            slots: vec![slot; 5],
        }
    }

    fn feed(contacts: &mut Contacts, changes: &[(Abs, i32)]) -> Vec<Input> {
        for &(axis, value) in changes {
            contacts.change(axis, value);
        }
        contacts.frame(Phase::Up)
    }

    fn touch(id: i32, phase: Phase, at: Point) -> Input {
        Input::Touch { id, phase, at }
    }

    #[test]
    fn units_become_millimetres_from_the_top_left_corner() {
        let real = Axis::new(100, 1700, 32, 50.0);
        assert_eq!(real.mm(real.min), 0.0);
        assert_eq!(real.mm(real.max), 50.0);
        assert_eq!(real.mm(420.0), 10.0);
        let unknown = Axis::new(-500, 500, 0, 50.0);
        assert_eq!(unknown.mm(unknown.max), 50.0);
        assert_eq!(unknown.mm(0.0), 25.0);
    }

    #[test]
    fn a_finger_lands_moves_and_lifts() {
        let mut contacts = contacts();
        assert_eq!(
            feed(&mut contacts, &[(ID, 7), (X, 320), (Y, 420)]),
            [touch(7, Phase::Down, [10.0, 10.0])]
        );
        assert!(contacts.any_finger());
        assert_eq!(feed(&mut contacts, &[]), []);
        assert_eq!(
            feed(&mut contacts, &[(X, 352)]),
            [touch(7, Phase::Move, [11.0, 10.0])]
        );
        assert_eq!(
            feed(&mut contacts, &[(ID, -1)]),
            [touch(7, Phase::Up, [11.0, 10.0])]
        );
        assert!(!contacts.any_finger());
    }

    #[test]
    fn a_new_finger_inherits_the_values_the_kernel_does_not_repeat() {
        let mut contacts = contacts();
        feed(&mut contacts, &[(ID, 7), (X, 320), (Y, 420)]);
        feed(&mut contacts, &[(ID, -1)]);
        assert_eq!(
            feed(&mut contacts, &[(ID, 8), (Y, 740)]),
            [touch(8, Phase::Down, [10.0, 20.0])]
        );
    }

    #[test]
    fn slots_are_separate_fingers_and_the_slot_outlives_the_frame() {
        let mut contacts = contacts();
        feed(&mut contacts, &[(ID, 1), (X, 320), (Y, 420)]);
        assert_eq!(
            feed(&mut contacts, &[(SLOT, 1), (ID, 2), (X, 640), (Y, 420)]),
            [touch(2, Phase::Down, [20.0, 10.0])]
        );
        assert_eq!(
            feed(&mut contacts, &[(X, 672), (SLOT, 0), (ID, -1)]),
            [
                touch(1, Phase::Up, [10.0, 10.0]),
                touch(2, Phase::Move, [21.0, 10.0])
            ]
        );
    }

    #[test]
    fn a_replaced_finger_in_one_frame_is_a_lift_and_a_landing() {
        let mut contacts = contacts();
        feed(&mut contacts, &[(ID, 1), (X, 320), (Y, 420)]);
        assert_eq!(
            feed(&mut contacts, &[(ID, -1), (ID, 2)]),
            [
                touch(1, Phase::Up, [10.0, 10.0]),
                touch(2, Phase::Down, [10.0, 10.0])
            ]
        );
    }

    #[test]
    fn palms_are_ignored_and_a_finger_that_turns_into_a_palm_is_cancelled() {
        let mut contacts = contacts();
        assert_eq!(
            feed(&mut contacts, &[(ID, 1), (X, 320), (Y, 420), (TOOL, 2)]),
            []
        );
        assert!(!contacts.any_finger());
        assert_eq!(feed(&mut contacts, &[(TOOL, 0), (X, 400)]), []);
        assert_eq!(feed(&mut contacts, &[(ID, -1)]), []);

        assert_eq!(
            feed(&mut contacts, &[(ID, 2), (X, 320)]),
            [touch(2, Phase::Down, [10.0, 10.0])]
        );
        assert_eq!(
            feed(&mut contacts, &[(TOOL, 2)]),
            [touch(2, Phase::Cancel, [10.0, 10.0])]
        );
        assert_eq!(feed(&mut contacts, &[(ID, -1)]), []);
    }

    #[test]
    fn an_unknown_slot_is_ignored() {
        let mut contacts = contacts();
        assert_eq!(feed(&mut contacts, &[(SLOT, 9), (ID, 1), (X, 5)]), []);
        assert_eq!(feed(&mut contacts, &[(SLOT, -1), (ID, 1), (X, 5)]), []);
    }
}
