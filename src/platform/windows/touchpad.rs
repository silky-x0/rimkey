use windows::Win32::Devices::HumanInterfaceDevice::*;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::UI::Input::*;

use crate::engine::{Input, Phase};
use crate::geometry::{Pad, Point};

/// What a touchpad is taken for when it does not report its size. libinput uses the same.
const FALLBACK_SIZE_MM: [f32; 2] = [69.0, 50.0];

const HID_USAGE_DIGITIZER_CONFIDENCE: u16 = 0x47;
const HID_USAGE_DIGITIZER_CONTACT_ID: u16 = 0x51;
const HID_USAGE_DIGITIZER_CONTACT_COUNT: u16 = 0x54;

/// A precision touchpad, read through its HID reports.
pub struct Touchpad {
    pub device: HANDLE,
    pub name: String,
    /// Aligned like the structures Windows keeps in it.
    preparsed: Vec<u64>,
    axes: [Axis; 2],
    /// One HID collection for each finger that fits in a report.
    fingers: Vec<u16>,
    has_confidence: bool,
    contacts: Contacts,
}

#[derive(Debug, Clone, Copy)]
struct Axis {
    min: f32,
    max: f32,
    units_per_mm: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Finger {
    id: i32,
    at: Point,
    touching: bool,
    palm: bool,
}

/// Puts frames together and turns them into touches.
#[derive(Default)]
struct Contacts {
    /// Fingers of a frame that needs more reports, and how many it has in all.
    partial: Vec<Finger>,
    expected: usize,
    down: Vec<Finger>,
}

impl Touchpad {
    /// The first precision touchpad.
    pub fn find() -> Option<Self> {
        let size = size_of::<RAWINPUTDEVICELIST>() as u32;
        let mut count = 0;
        // SAFETY: `count` limits what is written to `list`.
        let list = unsafe {
            GetRawInputDeviceList(None, &mut count, size);
            let mut list = vec![RAWINPUTDEVICELIST::default(); count as usize];
            let read = GetRawInputDeviceList(Some(list.as_mut_ptr()), &mut count, size);
            list.truncate(if read == u32::MAX { 0 } else { read as usize });
            list
        };
        list.into_iter()
            .filter(|device| device.dwType == RIM_TYPEHID)
            .find_map(|device| Self::open(device.hDevice))
    }

    /// `None` if the device is not a precision touchpad.
    pub fn open(device: HANDLE) -> Option<Self> {
        let mut info = RID_DEVICE_INFO::default();
        let mut size = size_of_val(&info) as u32;
        info.cbSize = size;
        // SAFETY: `size` limits what is written to `info`.
        let read = unsafe {
            let info = Some((&raw mut info).cast());
            GetRawInputDeviceInfoW(Some(device), RIDI_DEVICEINFO, info, &mut size)
        };
        if read == u32::MAX || read == 0 || info.dwType != RIM_TYPEHID {
            return None;
        }
        // SAFETY: `dwType` says that `hid` is filled in.
        let hid = unsafe { info.Anonymous.hid };
        if (hid.usUsagePage, hid.usUsage)
            != (HID_USAGE_PAGE_DIGITIZER, HID_USAGE_DIGITIZER_TOUCH_PAD)
        {
            return None;
        }
        let name = device_info(device, RIDI_DEVICENAME, 2);
        // SAFETY: any bit pattern is a valid `u16`.
        let name = unsafe { name.align_to::<u16>().1 };
        let preparsed = device_info(device, RIDI_PREPARSEDDATA, 1);

        let values = value_caps(&preparsed);
        let axis = |usage, fallback_mm| {
            values
                .iter()
                .find(|value| is(value, HID_USAGE_PAGE_GENERIC, usage))
                .map(|value| Axis::new(value, fallback_mm))
        };
        let fingers: Vec<_> = values
            .iter()
            .filter(|value| {
                is(
                    value,
                    HID_USAGE_PAGE_DIGITIZER,
                    HID_USAGE_DIGITIZER_CONTACT_ID,
                )
            })
            .map(|value| value.LinkCollection)
            .collect();
        if fingers.is_empty() {
            return None;
        }
        Some(Self {
            device,
            name: String::from_utf16_lossy(name)
                .trim_end_matches('\0')
                .to_owned(),
            axes: [
                axis(HID_USAGE_GENERIC_X, FALLBACK_SIZE_MM[0])?,
                axis(HID_USAGE_GENERIC_Y, FALLBACK_SIZE_MM[1])?,
            ],
            has_confidence: has_confidence(&preparsed),
            preparsed,
            fingers,
            contacts: Contacts::default(),
        })
    }

    pub fn pad(&self) -> Pad {
        let [width_mm, height_mm] = self.axes.map(|axis| axis.mm(axis.max));
        Pad {
            width_mm,
            height_mm,
        }
    }

    pub fn read(&mut self, report: &mut [u8]) -> Vec<Input> {
        let Some(count) = self.value(
            0,
            HID_USAGE_PAGE_DIGITIZER,
            HID_USAGE_DIGITIZER_CONTACT_COUNT,
            report,
        ) else {
            return Vec::new();
        };
        let left = self.contacts.begin_report(count as usize);
        let fingers = self.fingers.iter().take(left);
        let read = fingers
            .filter_map(|&finger| self.finger(finger, report))
            .collect();
        self.contacts.end_report(read)
    }

    /// The touches to report when the touchpad can no longer be followed.
    pub fn cancel_all(&mut self) -> Vec<Input> {
        std::mem::take(&mut self.contacts).cancel_all()
    }

    pub fn any_finger(&self) -> bool {
        !self.contacts.down.is_empty()
    }

    fn finger(&self, collection: u16, report: &mut [u8]) -> Option<Finger> {
        let raw = |page, usage| Some(self.value(collection, page, usage, report)? as i32);
        let id = raw(HID_USAGE_PAGE_DIGITIZER, HID_USAGE_DIGITIZER_CONTACT_ID)?;
        let x = raw(HID_USAGE_PAGE_GENERIC, HID_USAGE_GENERIC_X)?;
        let y = raw(HID_USAGE_PAGE_GENERIC, HID_USAGE_GENERIC_Y)?;
        let mut pressed = [0; 16];
        let mut count = pressed.len() as u32;
        // SAFETY: `count` limits what is written to `pressed`.
        let status = unsafe {
            HidP_GetUsages(
                HidP_Input,
                HID_USAGE_PAGE_DIGITIZER,
                Some(collection),
                pressed.as_mut_ptr(),
                &mut count,
                preparsed(&self.preparsed),
                report,
            )
        };
        if status != HIDP_STATUS_SUCCESS {
            return None;
        }
        let pressed = &pressed[..count as usize];
        Some(Finger {
            id,
            at: [self.axes[0].mm(x as f32), self.axes[1].mm(y as f32)],
            touching: pressed.contains(&HID_USAGE_DIGITIZER_TIP_SWITCH),
            palm: self.has_confidence && !pressed.contains(&HID_USAGE_DIGITIZER_CONFIDENCE),
        })
    }

    /// `None` if this kind of report does not have the value.
    fn value(&self, collection: u16, page: u16, usage: u16, report: &[u8]) -> Option<u32> {
        let mut value = 0;
        // SAFETY: `preparsed` came from this device and `report` carries its length.
        let status = unsafe {
            HidP_GetUsageValue(
                HidP_Input,
                page,
                Some(collection),
                usage,
                &mut value,
                preparsed(&self.preparsed),
                report,
            )
        };
        (status == HIDP_STATUS_SUCCESS).then_some(value)
    }
}

impl Axis {
    fn new(value: &HIDP_VALUE_CAPS, fallback_mm: f32) -> Self {
        let (min, max) = (value.LogicalMin as f32, value.LogicalMax as f32);
        let size_mm = (value.PhysicalMax - value.PhysicalMin) as f32
            * unit_mm(value.Units, value.UnitsExp).unwrap_or(0.0);
        let size_mm = if size_mm > 0.0 { size_mm } else { fallback_mm };
        Self {
            min,
            max,
            units_per_mm: (max - min).max(1.0) / size_mm,
        }
    }

    fn mm(&self, value: f32) -> f32 {
        (value - self.min) / self.units_per_mm
    }
}

/// Length of a HID unit. The lowest nibble names the system, the next one the power of length, and
/// the exponent is a signed nibble.
fn unit_mm(units: u32, exponent: u32) -> Option<f32> {
    let base_mm = match units & 0xff {
        0x11 => 10.0,
        0x13 => 25.4,
        _ => return None,
    };
    let exponent = ((exponent & 0xf) as i32 ^ 8) - 8;
    Some(base_mm * 10f32.powi(exponent))
}

impl Contacts {
    /// Returns how many fingers are still to come. Only the first report of a frame has a count.
    fn begin_report(&mut self, count: usize) -> usize {
        if count > 0 || self.partial.len() >= self.expected {
            self.partial.clear();
            self.expected = count;
        }
        self.expected - self.partial.len()
    }

    fn end_report(&mut self, read: Vec<Finger>) -> Vec<Input> {
        let stuck = read.is_empty() && self.expected > 0;
        self.partial.extend(read);
        if self.partial.len() < self.expected && !stuck {
            return Vec::new();
        }
        self.expected = 0;
        let frame = std::mem::take(&mut self.partial);
        self.frame(&frame)
    }

    fn frame(&mut self, frame: &[Finger]) -> Vec<Input> {
        let mut touches = Vec::new();
        let mut report = |finger: &Finger, phase| {
            touches.push(Input::Touch {
                id: finger.id,
                phase,
                at: finger.at,
            });
        };
        let touching = |id| frame.iter().find(|new| new.id == id && new.touching);
        self.down.retain(|finger| {
            let stays = touching(finger.id).is_some();
            if !stays && !finger.palm {
                report(finger, Phase::Up);
            }
            stays
        });
        for new in frame.iter().filter(|new| new.touching) {
            match self.down.iter_mut().find(|finger| finger.id == new.id) {
                None => {
                    self.down.push(*new);
                    if !new.palm {
                        report(new, Phase::Down);
                    }
                }
                Some(finger) if finger.palm => {}
                Some(finger) if new.palm => {
                    finger.palm = true;
                    report(finger, Phase::Cancel);
                }
                Some(finger) if finger.at != new.at => {
                    finger.at = new.at;
                    report(finger, Phase::Move);
                }
                Some(_) => {}
            }
        }
        touches
    }

    fn cancel_all(self) -> Vec<Input> {
        self.down
            .into_iter()
            .filter(|finger| !finger.palm)
            .map(|finger| Input::Touch {
                id: finger.id,
                phase: Phase::Cancel,
                at: finger.at,
            })
            .collect()
    }
}

fn is(value: &HIDP_VALUE_CAPS, page: u16, usage: u16) -> bool {
    // SAFETY: `NotRange.Usage` and `Range.UsageMin` share their place.
    value.UsagePage == page && unsafe { value.Anonymous.NotRange.Usage } == usage
}

/// `unit` is the size in bytes of what Windows counts in.
fn device_info(device: HANDLE, what: RAW_INPUT_DEVICE_INFO_COMMAND, unit: usize) -> Vec<u64> {
    let mut size = 0;
    // SAFETY: the second call writes at most `size` units, which the buffer holds.
    unsafe {
        GetRawInputDeviceInfoW(Some(device), what, None, &mut size);
        let mut buffer = vec![0u64; (size as usize * unit).div_ceil(8)];
        GetRawInputDeviceInfoW(
            Some(device),
            what,
            Some(buffer.as_mut_ptr().cast()),
            &mut size,
        );
        buffer
    }
}

fn preparsed(data: &[u64]) -> PHIDP_PREPARSED_DATA {
    PHIDP_PREPARSED_DATA(data.as_ptr() as isize)
}

fn caps(data: &[u64]) -> HIDP_CAPS {
    let mut caps = HIDP_CAPS::default();
    // SAFETY: a failure leaves the counts at zero.
    let _ = unsafe { HidP_GetCaps(preparsed(data), &mut caps) };
    caps
}

fn value_caps(data: &[u64]) -> Vec<HIDP_VALUE_CAPS> {
    let mut count = caps(data).NumberInputValueCaps;
    let mut values = vec![HIDP_VALUE_CAPS::default(); count.into()];
    // SAFETY: `count` limits what is written to `values`.
    let status =
        unsafe { HidP_GetValueCaps(HidP_Input, values.as_mut_ptr(), &mut count, preparsed(data)) };
    if status != HIDP_STATUS_SUCCESS {
        values.clear();
    }
    values
}

fn has_confidence(data: &[u64]) -> bool {
    let mut count = caps(data).NumberInputButtonCaps;
    let mut buttons = vec![HIDP_BUTTON_CAPS::default(); count.into()];
    // SAFETY: `count` limits what is written to `buttons`.
    let _ = unsafe {
        HidP_GetButtonCaps(
            HidP_Input,
            buttons.as_mut_ptr(),
            &mut count,
            preparsed(data),
        )
    };
    buttons.iter().any(|button| {
        // SAFETY: `IsRange` says which one is filled in.
        let (first, last) = unsafe {
            if button.IsRange {
                let range = button.Anonymous.Range;
                (range.UsageMin, range.UsageMax)
            } else {
                let usage = button.Anonymous.NotRange.Usage;
                (usage, usage)
            }
        };
        button.UsagePage == HID_USAGE_PAGE_DIGITIZER
            && (first..=last).contains(&HID_USAGE_DIGITIZER_CONFIDENCE)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn finger(id: i32, x: f32) -> Finger {
        Finger {
            id,
            at: [x, 1.0],
            touching: true,
            palm: false,
        }
    }

    fn lifted(id: i32, x: f32) -> Finger {
        Finger {
            touching: false,
            ..finger(id, x)
        }
    }

    fn palm(id: i32, x: f32) -> Finger {
        Finger {
            palm: true,
            ..finger(id, x)
        }
    }

    fn touch(id: i32, phase: Phase, x: f32) -> Input {
        Input::Touch {
            id,
            phase,
            at: [x, 1.0],
        }
    }

    /// One report with room for two fingers.
    fn report(contacts: &mut Contacts, count: usize, fingers: &[Finger]) -> Vec<Input> {
        let left = contacts.begin_report(count);
        contacts.end_report(fingers.iter().take(left.min(2)).copied().collect())
    }

    #[test]
    fn a_finger_lands_moves_and_lifts() {
        let mut contacts = Contacts::default();
        let mut one = |finger| report(&mut contacts, 1, &[finger, lifted(0, 0.0)]);
        assert_eq!(one(finger(7, 1.0)), [touch(7, Phase::Down, 1.0)]);
        assert_eq!(one(finger(7, 1.0)), []);
        assert_eq!(one(finger(7, 2.0)), [touch(7, Phase::Move, 2.0)]);
        assert_eq!(one(lifted(7, 9.0)), [touch(7, Phase::Up, 2.0)]);
        assert_eq!(one(finger(7, 3.0)), [touch(7, Phase::Down, 3.0)]);
    }

    #[test]
    fn a_frame_spread_over_reports_counts_once_it_is_whole() {
        let mut contacts = Contacts::default();
        assert_eq!(
            report(&mut contacts, 3, &[finger(1, 1.0), finger(2, 2.0)]),
            []
        );
        assert_eq!(
            report(&mut contacts, 0, &[finger(3, 3.0), lifted(0, 0.0)]),
            [
                touch(1, Phase::Down, 1.0),
                touch(2, Phase::Down, 2.0),
                touch(3, Phase::Down, 3.0),
            ]
        );
        report(&mut contacts, 3, &[finger(1, 1.0), finger(2, 2.0)]);
        assert_eq!(
            report(&mut contacts, 0, &[lifted(3, 3.0)]),
            [touch(3, Phase::Up, 3.0)]
        );
    }

    #[test]
    fn a_cut_off_frame_is_dropped() {
        let mut contacts = Contacts::default();
        report(&mut contacts, 1, &[finger(1, 1.0)]);
        report(&mut contacts, 3, &[finger(1, 5.0), finger(2, 2.0)]);
        assert_eq!(
            report(&mut contacts, 1, &[finger(1, 6.0)]),
            [touch(1, Phase::Move, 6.0)]
        );
    }

    #[test]
    fn a_finger_missing_from_a_frame_has_lifted() {
        let mut contacts = Contacts::default();
        report(&mut contacts, 2, &[finger(1, 1.0), finger(2, 2.0)]);
        assert_eq!(
            report(&mut contacts, 1, &[finger(2, 2.0)]),
            [touch(1, Phase::Up, 1.0)]
        );
        assert_eq!(report(&mut contacts, 0, &[]), [touch(2, Phase::Up, 2.0)]);
    }

    #[test]
    fn a_palm_never_becomes_a_finger_again() {
        let mut contacts = Contacts::default();
        report(&mut contacts, 1, &[finger(1, 1.0)]);
        assert_eq!(
            report(&mut contacts, 1, &[palm(1, 1.0)]),
            [touch(1, Phase::Cancel, 1.0)]
        );
        assert_eq!(report(&mut contacts, 1, &[finger(1, 4.0)]), []);
        assert_eq!(report(&mut contacts, 1, &[lifted(1, 4.0)]), []);
        assert_eq!(report(&mut contacts, 1, &[palm(2, 1.0)]), []);
        assert_eq!(contacts.cancel_all(), []);
    }

    #[test]
    fn losing_the_touchpad_cancels_its_fingers() {
        let mut contacts = Contacts::default();
        report(&mut contacts, 2, &[finger(1, 1.0), palm(2, 2.0)]);
        assert_eq!(contacts.cancel_all(), [touch(1, Phase::Cancel, 1.0)]);
    }

    #[test]
    fn physical_ranges_become_millimetres() {
        let axis = |units, exponent, physical| {
            let caps = HIDP_VALUE_CAPS {
                LogicalMax: 3200,
                PhysicalMax: physical,
                Units: units,
                UnitsExp: exponent,
                ..Default::default()
            };
            Axis::new(&caps, 69.0).mm(3200.0)
        };
        let near = |a: f32, b: f32| assert!((a - b).abs() < 0.01, "{a} {b}");
        near(axis(0x11, 0xe, 1010), 101.0);
        near(axis(0x11, -2i32 as u32, 1010), 101.0);
        near(axis(0x13, 0xd, 4000), 101.6);
        near(axis(0x11, 0, 10), 100.0);
        near(axis(0, 0, 0), 69.0);
        near(axis(0, 0xe, 1010), 69.0);
    }
}
