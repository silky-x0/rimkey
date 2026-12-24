use windows::Win32::System::Com::*;
use windows::Win32::System::Ole::{SafeArrayAccessData, SafeArrayUnaccessData};
use windows::Win32::System::Rpc::{RPC_C_AUTHN_WINNT, RPC_C_AUTHZ_NONE};
use windows::Win32::System::Variant::*;
use windows::Win32::System::Wmi::*;
use windows::core::{BSTR, HRESULT, PCWSTR, Result, w};

use crate::platform::jobs::ANSWER_TIME;

const ANSWER_MS: i32 = ANSWER_TIME.as_millis() as i32;
const NO_BACKLIGHT: &str = "This screen has no brightness control";

/// The backlight of the built-in screen.
#[derive(Default)]
pub struct Brightness {
    screens: Option<IWbemServices>,
    /// What was asked for last, and what the screen made of it.
    last: Option<(i32, i32)>,
}

impl Brightness {
    /// Returns the new brightness in percent.
    pub fn change(&mut self, percent: i32) -> std::result::Result<u32, String> {
        self.try_change(percent)
            .inspect_err(|_| self.screens = None)
            .map_err(|error| match WBEMSTATUS(error.code().0) {
                WBEM_E_ACCESS_DENIED => "Rimkey may not change the brightness".into(),
                WBEM_S_TIMEDOUT => "The screen does not answer".into(),
                _ => NO_BACKLIGHT.into(),
            })
    }

    fn try_change(&mut self, percent: i32) -> Result<u32> {
        let screens = match &self.screens {
            Some(screens) => screens,
            None => self.screens.insert(connect(w!("ROOT\\WMI"))?),
        };
        let screen = first(
            screens,
            "SELECT * FROM WmiMonitorBrightness WHERE Active = TRUE",
        )?;
        let now = u32::try_from(&get(&screen, w!("CurrentBrightness"))?)? as i32;
        let levels = bytes(&get(&screen, w!("Level"))?)?;
        // A screen with few levels rounds small steps away, so they are added up here.
        let from = match self.last {
            Some((wanted, made)) if made == now => wanted,
            _ => now,
        };
        let wanted = (from + percent).clamp(1, 100);
        let level = nearest(&levels, wanted);
        if level != now {
            let methods = first(
                screens,
                "SELECT * FROM WmiMonitorBrightnessMethods WHERE Active = TRUE",
            )?;
            call(
                screens,
                &methods,
                w!("WmiSetBrightness"),
                &[
                    (w!("Timeout"), VARIANT::from(0i32)),
                    (w!("Brightness"), VARIANT::from(level as u8)),
                ],
            )?;
        }
        self.last = Some((wanted, level));
        Ok(level as u32)
    }
}

/// Zero may switch the screen off.
fn nearest(levels: &[u8], wanted: i32) -> i32 {
    levels
        .iter()
        .map(|&level| i32::from(level))
        .filter(|&level| level > 0)
        .min_by_key(|level| (level - wanted).abs())
        .unwrap_or(wanted)
}

fn connect(namespace: PCWSTR) -> Result<IWbemServices> {
    // SAFETY: all pointers outlive the calls.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let locator: IWbemLocator = CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER)?;
        let none = BSTR::new();
        let services = locator.ConnectServer(
            &BSTR::from_wide(namespace.as_wide()),
            &none,
            &none,
            &none,
            WBEM_FLAG_CONNECT_USE_MAX_WAIT.0,
            &none,
            None,
        )?;
        CoSetProxyBlanket(
            &services,
            RPC_C_AUTHN_WINNT,
            RPC_C_AUTHZ_NONE,
            None,
            RPC_C_AUTHN_LEVEL_CALL,
            RPC_C_IMP_LEVEL_IMPERSONATE,
            None,
            EOAC_NONE,
        )?;
        Ok(services)
    }
}

fn first(services: &IWbemServices, query: &str) -> Result<IWbemClassObject> {
    let flags = WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY;
    let mut found = [None];
    let mut count = 0;
    // SAFETY: `found` has room for the one object asked for.
    let status = unsafe {
        services
            .ExecQuery(&BSTR::from("WQL"), &BSTR::from(query), flags, None)?
            .Next(ANSWER_MS, &mut found, &mut count)
    };
    // Both an empty answer and a late one are successes to `HRESULT::ok`.
    found[0].take().ok_or_else(|| status.into())
}

fn get(object: &IWbemClassObject, name: PCWSTR) -> Result<VARIANT> {
    let mut value = VARIANT::default();
    // SAFETY: `value` is an empty variant.
    unsafe { object.Get(name, 0, &mut value, None, None)? };
    Ok(value)
}

fn bytes(value: &VARIANT) -> Result<Vec<u8>> {
    // SAFETY: the type tag says that `parray` is an array of bytes.
    unsafe {
        let value = &value.Anonymous.Anonymous;
        if value.vt != VT_ARRAY | VT_UI1 {
            return Ok(Vec::new());
        }
        let array = value.Anonymous.parray;
        let mut data = std::ptr::null_mut();
        SafeArrayAccessData(array, &mut data)?;
        let count = (*array).rgsabound[0].cElements as usize;
        // An empty array may have no data at all.
        let bytes = match count {
            0 => Vec::new(),
            _ => std::slice::from_raw_parts(data.cast::<u8>(), count).to_vec(),
        };
        SafeArrayUnaccessData(array)?;
        Ok(bytes)
    }
}

fn call(
    services: &IWbemServices,
    object: &IWbemClassObject,
    method: PCWSTR,
    arguments: &[(PCWSTR, VARIANT)],
) -> Result<()> {
    let path = BSTR::try_from(&get(object, w!("__PATH"))?)?;
    let class = BSTR::try_from(&get(object, w!("__CLASS"))?)?;
    let mut definition = None;
    let mut inputs = None;
    // SAFETY: all pointers outlive the calls.
    unsafe {
        services.GetObject(
            &class,
            WBEM_GENERIC_FLAG_TYPE::default(),
            None,
            Some(&mut definition),
            None,
        )?;
        let missing = || HRESULT(WBEM_E_INVALID_METHOD.0);
        let definition = definition.ok_or_else(missing)?;
        definition.GetMethod(method, 0, &mut inputs, std::ptr::null_mut())?;
        let inputs = inputs.ok_or_else(missing)?.SpawnInstance(0)?;
        for (name, value) in arguments {
            inputs.Put(*name, 0, value, 0)?;
        }
        let mut answer = None;
        services.ExecMethod(
            &path,
            &BSTR::from_wide(method.as_wide()),
            WBEM_FLAG_RETURN_IMMEDIATELY,
            None,
            &inputs,
            None,
            Some(&mut answer),
        )?;
        let answer = answer.ok_or_else(missing)?;
        HRESULT(answer.GetCallStatus(ANSWER_MS)?).ok()
    }
}

#[cfg(test)]
mod tests {
    use windows::Win32::System::Ole::{SafeArrayCreateVector, SafeArrayPutElement};

    use super::*;

    #[test]
    fn a_list_may_be_empty() {
        for list in [&[][..], &[0, 40, 100]] {
            let mut value = VARIANT::default();
            // SAFETY: `value` owns the array, and its type tag is set to match.
            unsafe {
                let array = SafeArrayCreateVector(VT_UI1, 0, list.len() as u32);
                for (index, level) in (0..).zip(list) {
                    SafeArrayPutElement(array, &index, std::ptr::from_ref(level).cast()).unwrap();
                }
                let inner = &mut *value.Anonymous.Anonymous;
                inner.vt = VT_ARRAY | VT_UI1;
                inner.Anonymous.parray = array;
            }
            assert_eq!(bytes(&value).unwrap(), list);
        }
    }

    #[test]
    fn a_step_goes_to_the_nearest_level_but_never_to_black() {
        assert_eq!(nearest(&[0, 20, 40, 60], 45), 40);
        assert_eq!(nearest(&[0, 20, 40, 60], 1), 20);
        assert_eq!(nearest(&[0, 20, 40, 60], 100), 60);
        assert_eq!(nearest(&[], 33), 33);
    }

    /// The backlight needs a laptop. Another class shows that methods get their arguments.
    #[test]
    fn a_method_receives_its_arguments() {
        let services = connect(w!("ROOT\\CIMV2")).unwrap();
        let me = std::process::id();
        let query = format!("SELECT * FROM Win32_Process WHERE ProcessId = {me}");
        let process = first(&services, &query).unwrap();
        call(
            &services,
            &process,
            w!("SetPriority"),
            &[(w!("Priority"), VARIANT::from(0x4000i32))],
        )
        .unwrap();
        let process = first(&services, &query).unwrap();
        let priority = get(&process, w!("Priority")).unwrap();
        assert_eq!(i32::try_from(&priority).unwrap(), 6, "below normal");
    }
}
