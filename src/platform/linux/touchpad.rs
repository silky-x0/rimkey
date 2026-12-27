use std::collections::BTreeSet;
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
/// ABS_MT_TOUCH_MAJOR to ABS_MT_TOOL_Y, which each slot has its own values for.
const FIRST_SLOT_AXIS: u16 = 0x30;
const SLOT_AXES: usize = 14;
const X: usize = slot_axis(Abs::ABS_MT_POSITION_X);
const Y: usize = slot_axis(Abs::ABS_MT_POSITION_Y);
const TOOL_TYPE: usize = slot_axis(Abs::ABS_MT_TOOL_TYPE);
const TRACKING_ID: usize = slot_axis(Abs::ABS_MT_TRACKING_ID);
/// BTN_LEFT to BTN_TASK.
const PAD_BUTTONS: std::ops::RangeInclusive<u16> = 0x110..=0x117;
/// What libinput assumes when a touchpad does not report its resolution.
const FALLBACK_SIZE_MM: [f32; 2] = [69.0, 50.0];

pub struct Touchpad {
    pub device: RawDevice,
    contacts: Contacts,
    held_keys: BTreeSet<u16>,
    reported_held: bool,
    at_grab: Option<Seen>,
}

/// What the compositor knows of the touchpad. The kernel reports only changes, so after a grab it
/// must start from here again.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Seen {
    slot: usize,
    values: Vec<Values>,
    keys: BTreeSet<u16>,
}

type Values = [i32; SLOT_AXES];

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
    values: Values,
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
            held_keys: BTreeSet::new(),
            reported_held: false,
            at_grab: None,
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
                EventType::KEY => {
                    if event.value() != 0 {
                        self.held_keys.insert(event.code());
                    } else {
                        self.held_keys.remove(&event.code());
                    }
                }
                _ => {}
            }
        }
        Ok(inputs)
    }

    fn frame(&mut self, gone: Phase) -> Vec<Input> {
        let mut inputs = self.contacts.frame(gone);
        let held = self.any_button();
        if self.reported_held != held {
            self.reported_held = held;
            inputs.push(Input::PadButtons { held });
        }
        inputs
    }

    /// Reads the fingers and buttons that are down now. A finger that lifted unseen is cancelled.
    pub fn resync(&mut self) -> io::Result<Vec<Input>> {
        let slot = retry(|| self.device.get_abs_state())?[usize::from(Abs::ABS_MT_SLOT.0)].value;
        let supported: Vec<_> = self
            .device
            .supported_absolute_axes()
            .map_or(Vec::new(), |axes| {
                axes.iter()
                    .filter(|&axis| slot_axis(axis) < SLOT_AXES)
                    .collect()
            });
        for axis in supported {
            for (slot, value) in self.read_slots(axis)?.into_iter().enumerate() {
                self.contacts.change(Abs::ABS_MT_SLOT, slot as i32);
                self.contacts.change(axis, value);
            }
        }
        self.contacts.change(Abs::ABS_MT_SLOT, slot);
        self.held_keys = retry(|| self.device.get_key_state())?
            .iter()
            .map(|key| key.0)
            .collect();
        Ok(self.frame(Phase::Cancel))
    }

    pub fn is_grabbed(&self) -> bool {
        self.device.is_grabbed()
    }

    /// `false` if the touchpad is in use. The compositor must see every finger and button both go
    /// down and up, so the grab only changes while none is down. A palm may rest, but it gets
    /// lifted for the compositor first. Its next report gives it a new id.
    pub fn set_grab(&mut self, wanted: bool) -> io::Result<bool> {
        if self.is_grabbed() == wanted {
            return Ok(true);
        }
        // Whatever happened since the last read also went to the compositor, but what happens
        // between a grab and its undoing does not.
        if self.contacts.any_finger() || self.any_button() || self.has_unread()? {
            return Ok(false);
        }
        if !wanted {
            self.release()?;
            return Ok(true);
        }
        let lifted = self.now().lifted();
        if self.now() != lifted && self.write(self.now().changes_to(&lifted)).is_ok() {
            // Asked again once this has been read.
            return Ok(false);
        }
        retry(|| self.device.grab())?;
        // An event that the kernel was delivering during the grab still went to the compositor.
        // This request waits until it can be read here too.
        retry(|| self.device.get_led_state())?;
        if self.has_unread()? {
            self.release()?;
            return Ok(false);
        }
        self.at_grab = Some(self.now());
        Ok(true)
    }

    /// The kernel goes back to what the compositor knows, while only Rimkey hears of it. Without
    /// write access this fails, but the touchpad must be released in any case.
    fn release(&mut self) -> io::Result<()> {
        if let Some(seen) = self.at_grab.take() {
            // Read any unread touches or stuck keys (such as BTN_TOUCH) before restoring `seen`.
            let _ = self.resync();
            let _ = self.write(self.back_to(&seen));
        }
        retry(|| self.device.ungrab())?;
        let _ = self.repeat_tool_types();
        Ok(())
    }

    /// A finger that lands just before the ungrab stays hidden. If it also turned a slot from palm to
    /// finger, the compositor would take every later finger there for a palm.
    fn repeat_tool_types(&mut self) -> io::Result<()> {
        let axis = Abs::ABS_MT_TOOL_TYPE;
        let axes = self.device.supported_absolute_axes();
        if !axes.is_some_and(|axes| axes.contains(axis)) {
            return Ok(());
        }
        let slots = self.read_slots(axis)?.into_iter().enumerate();
        let events = slots.flat_map(|(slot, tool)| {
            [
                absolute(Abs::ABS_MT_SLOT, slot as i32),
                absolute(axis, if tool == 0 { TOOL_PALM } else { 0 }),
                absolute(axis, tool),
            ]
        });
        self.write(events.collect())
    }

    pub(super) fn now(&self) -> Seen {
        Seen {
            slot: self.contacts.slot,
            values: self.contacts.slots.iter().map(|slot| slot.values).collect(),
            keys: self.held_keys.clone(),
        }
    }

    fn back_to(&self, seen: &Seen) -> Vec<InputEvent> {
        let mut events = self.now().changes_to(seen);
        // The kernel passes a slot on only together with a value that changes in it.
        if let Some(values) = seen.values.get(seen.slot) {
            let x = values[X];
            events.extend([
                absolute(Abs::ABS_MT_SLOT, seen.slot as i32),
                absolute(Abs::ABS_MT_POSITION_X, self.contacts.axes[0].far_from(x)),
                absolute(Abs::ABS_MT_POSITION_X, x),
            ]);
        }
        events
    }

    fn write(&mut self, mut events: Vec<InputEvent>) -> io::Result<()> {
        if events.is_empty() {
            return Ok(());
        }
        let report = SynchronizationCode::SYN_REPORT.0;
        events.push(InputEvent::new(EventType::SYNCHRONIZATION.0, report, 0));
        retry(|| self.device.send_events(&events))
    }

    fn any_button(&self) -> bool {
        self.held_keys.iter().any(|key| PAD_BUTTONS.contains(key))
    }

    fn has_unread(&self) -> io::Result<bool> {
        Ok(!poll(&[self.device.as_raw_fd()], Some(Instant::now()))?.is_empty())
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
        if self.is_grabbed() {
            let _ = self.release();
        }
    }
}

impl Seen {
    fn lifted(mut self) -> Self {
        for values in &mut self.values {
            values[TRACKING_ID] = -1;
        }
        self.keys.clear();
        self
    }

    fn changes_to(&self, other: &Self) -> Vec<InputEvent> {
        let mut events = Vec::new();
        for (slot, (from, to)) in self.values.iter().zip(&other.values).enumerate() {
            if from != to {
                events.push(absolute(Abs::ABS_MT_SLOT, slot as i32));
            }
            let axes = (FIRST_SLOT_AXIS..).zip(from.iter().zip(to));
            let changed = axes.filter(|(_, (from, to))| from != to);
            events.extend(changed.map(|(axis, (_, &to))| absolute(Abs(axis), to)));
        }
        let key = |value| move |&key| InputEvent::new(EventType::KEY.0, key, value);
        events.extend(self.keys.difference(&other.keys).map(key(0)));
        events.extend(other.keys.difference(&self.keys).map(key(1)));
        events
    }
}

fn absolute(axis: Abs, value: i32) -> InputEvent {
    InputEvent::new(EventType::ABSOLUTE.0, axis.0, value)
}

/// Where a slot keeps this axis. Out of range for one that is not kept per slot.
const fn slot_axis(axis: Abs) -> usize {
    axis.0.wrapping_sub(FIRST_SLOT_AXIS) as usize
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
        if let Some(old) = slot.values.get_mut(slot_axis(axis)) {
            *old = value;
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
            if let Some(contact) = slot.contact.take_if(|c| c.id != slot.values[TRACKING_ID])
                && !contact.palm
            {
                report(contact, gone);
            }
            if slot.values[TRACKING_ID] < 0 {
                continue;
            }
            let palm = slot.values[TOOL_TYPE] == TOOL_PALM;
            let at = [X, Y].map(|axis| self.axes[axis - X].mm(slot.values[axis] as f32));
            match &mut slot.contact {
                None => {
                    let contact = Contact {
                        id: slot.values[TRACKING_ID],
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
        let mut slot = Slot::default();
        slot.values[TRACKING_ID] = -1;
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
    fn a_lift_and_a_landing_in_one_frame_report_the_lift_first() {
        for (leaves, phase) in [((ID, -1), Phase::Up), ((TOOL, 2), Phase::Cancel)] {
            let mut contacts = contacts();
            feed(&mut contacts, &[(SLOT, 1), (ID, 1), (X, 320), (Y, 420)]);
            assert_eq!(
                feed(
                    &mut contacts,
                    &[leaves, (SLOT, 0), (ID, 2), (X, 640), (Y, 420)]
                ),
                [
                    touch(1, phase, [10.0, 10.0]),
                    touch(2, Phase::Down, [20.0, 10.0])
                ]
            );
        }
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

    #[test]
    fn seen_changes_to_restores_slots_and_keys() {
        let mut before = Seen {
            slot: 1,
            values: vec![[0; SLOT_AXES]; 2],
            keys: BTreeSet::new(),
        };
        before.values[0][TRACKING_ID] = -1;
        before.values[1][TRACKING_ID] = -1;
        before.values[1][super::X] = 320;

        let mut during = before.clone();
        during.slot = 0;
        during.values[0][TRACKING_ID] = 4;
        during.values[0][super::X] = 640;
        during.values[1][TOOL_TYPE] = TOOL_PALM;
        during.keys.insert(KeyCode::BTN_TOUCH.0);

        let events = during.changes_to(&before);
        let pairs: Vec<_> = events
            .iter()
            .map(|event| (event.event_type(), event.code(), event.value()))
            .collect();
        assert_eq!(
            pairs,
            [
                (EventType::ABSOLUTE, Abs::ABS_MT_SLOT.0, 0),
                (EventType::ABSOLUTE, Abs::ABS_MT_POSITION_X.0, 0),
                (EventType::ABSOLUTE, Abs::ABS_MT_TRACKING_ID.0, -1),
                (EventType::ABSOLUTE, Abs::ABS_MT_SLOT.0, 1),
                (EventType::ABSOLUTE, Abs::ABS_MT_TOOL_TYPE.0, 0),
                (EventType::KEY, KeyCode::BTN_TOUCH.0, 0),
            ]
        );
        assert_eq!(Axis::new(0, 1000, 10, 69.0).far_from(320), 820);
        assert_eq!(Axis::new(0, 1000, 10, 69.0).far_from(700), 200);
    }
}
