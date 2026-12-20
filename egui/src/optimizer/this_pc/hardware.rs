//! Local WMI inventory. The worker owns its COM apartment and releases all objects before exiting.
use super::{Specs, wide};
use crate::optimizer::specs::{Disk, Gpu};
use std::{collections::HashMap, ptr::null_mut};
use windows::{
    Win32::System::{
        Com::*,
        Rpc::{RPC_C_AUTHN_WINNT, RPC_C_AUTHZ_NONE},
        Variant::VARIANT,
        Wmi::*,
    },
    core::{BSTR, HSTRING, PCWSTR},
};
use windows_sys::Win32::System::Registry::*;

pub(crate) struct Apartment;
impl Apartment {
    pub(crate) fn enter() -> windows::core::Result<Self> {
        // SAFETY: called on a worker thread. Drop balances successful initialization.
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.ok()?;
        Ok(Self)
    }
}
impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: created only after successful CoInitializeEx on this same worker thread.
        unsafe { CoUninitialize() }
    }
}

pub(crate) fn connect(ns: &str) -> windows::core::Result<IWbemServices> {
    let empty = BSTR::new();
    // SAFETY: the apartment is initialized. Only local namespaces and the current user are used.
    unsafe {
        let locator: IWbemLocator = CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER)?;
        let service = locator.ConnectServer(&ns.into(), &empty, &empty, &empty, WBEM_FLAG_CONNECT_USE_MAX_WAIT.0, &empty, None)?;
        CoSetProxyBlanket(
            &service,
            RPC_C_AUTHN_WINNT,
            RPC_C_AUTHZ_NONE,
            PCWSTR::null(),
            RPC_C_AUTHN_LEVEL_CALL,
            RPC_C_IMP_LEVEL_IMPERSONATE,
            None,
            EOAC_NONE,
        )?;
        Ok(service)
    }
}

pub(crate) struct Row(IWbemClassObject);
impl Row {
    pub(crate) fn text(&self, name: &str) -> String {
        let mut value = VARIANT::default();
        // SAFETY: the output variant is initialized, owned and cleared by the Windows bindings.
        if unsafe { self.0.Get(&HSTRING::from(name), 0, &mut value, None, None) }.is_err() {
            return String::new();
        }
        value.to_string()
    }
    fn number(&self, name: &str) -> f64 {
        self.text(name).parse().unwrap_or_default()
    }
}

pub(crate) fn query(service: &IWbemServices, class: &str) -> Vec<Row> {
    let mut rows = Vec::new();
    let flags = WBEM_FLAG_RETURN_IMMEDIATELY | WBEM_FLAG_FORWARD_ONLY;
    let sql = BSTR::from(format!("SELECT * FROM {class}").as_str());
    // SAFETY: the service and all returned objects stay in the calling apartment.
    let Ok(iter) = (unsafe { service.ExecQuery(&BSTR::from("WQL"), &sql, flags, None) }) else { return rows };
    loop {
        let mut entry = [None];
        let mut count = 0;
        // SAFETY: Next receives a one-element slice and a valid count pointer.
        let status = unsafe { iter.Next(10000, &mut entry, &mut count) };
        if status.is_err() || count == 0 {
            break;
        }
        if let Some(object) = entry[0].take() {
            rows.push(Row(object));
        }
    }
    rows
}

fn machine_value(key: &str, name: &str, flags: u32, buf: &mut [u16]) -> Option<usize> {
    let mut len = std::mem::size_of_val(buf) as u32;
    // SAFETY: output capacity is expressed in bytes and both input strings are NUL terminated.
    let code = unsafe {
        RegGetValueW(HKEY_LOCAL_MACHINE, wide(key).as_ptr(), wide(name).as_ptr(), flags, null_mut(), buf.as_mut_ptr().cast(), &mut len)
    };
    (code == 0).then_some(len as usize / 2)
}

// WMI AdapterRAM is only 32 bits. Prefer the display driver's full 64-bit memory size.
fn video_memory() -> HashMap<String, u64> {
    const CLASS: &str = r"SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}";
    let mut sizes = HashMap::new();
    let mut key = null_mut();
    // SAFETY: key is closed below and only used on success.
    if unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, wide(CLASS).as_ptr(), 0, KEY_ENUMERATE_SUB_KEYS, &mut key) } != 0 {
        return sizes;
    }
    for i in 0.. {
        let mut name = [0u16; 256];
        let mut len = name.len() as u32;
        // SAFETY: the buffer is len wide characters. Unused outputs are optional.
        if unsafe { RegEnumKeyExW(key, i, name.as_mut_ptr(), &mut len, null_mut(), null_mut(), null_mut(), null_mut()) } != 0 {
            break;
        }
        let sub = format!(r"{CLASS}\{}", String::from_utf16_lossy(&name[..len as usize]));
        let mut desc = [0u16; 512];
        let Some(n) = machine_value(&sub, "DriverDesc", RRF_RT_REG_SZ, &mut desc) else { continue };
        let mut words = [0u16; 4];
        if machine_value(&sub, "HardwareInformation.qwMemorySize", RRF_RT_REG_QWORD | RRF_RT_REG_BINARY, &mut words) == Some(4) {
            let bytes = words.into_iter().rev().fold(0u64, |v, w| (v << 16) | u64::from(w));
            if bytes > 0 {
                sizes.insert(String::from_utf16_lossy(&desc[..n]).trim_end_matches('\0').to_lowercase(), bytes);
            }
        }
    }
    // SAFETY: owned handle from the successful open.
    unsafe {
        RegCloseKey(key);
    }
    sizes
}

fn gigabytes(bytes: f64) -> f64 {
    (bytes * 10. / 1073741824.).round_ties_even() / 10.
}
pub(crate) fn driver_date(s: &str) -> String {
    s.get(..8).and_then(|d| chrono::NaiveDate::parse_from_str(d, "%Y%m%d").ok()).map(|d| d.to_string()).unwrap_or_default()
}

pub fn scan() -> Result<Specs, String> {
    let _apartment = Apartment::enter().map_err(|e| e.to_string())?;
    let cim = connect(r"ROOT\CIMV2").map_err(|e| format!("Could not read Windows hardware details. {e}"))?;
    let mut s = Specs::default();
    if let Some(c) = query(&cim, "Win32_Processor").first() {
        s.cpu.name = c.text("Name").trim().into();
        s.cpu.cores = c.number("NumberOfCores");
        s.cpu.threads = c.number("NumberOfLogicalProcessors");
        s.cpu.mhz = c.number("MaxClockSpeed");
    }
    let memory = query(&cim, "Win32_PhysicalMemory");
    s.ram.gb = gigabytes(memory.iter().map(|m| m.number("Capacity")).sum());
    s.ram.sticks = memory.len() as f64;
    if let Some(m) = memory.first() {
        s.ram.mhz = m.number("ConfiguredClockSpeed");
        s.ram.kind = m.number("SMBIOSMemoryType");
    }
    s.laptop = !query(&cim, "Win32_Battery").is_empty();
    if let Some(os) = query(&cim, "Win32_OperatingSystem").first() {
        s.os = os.text("Caption");
    }
    let memory = video_memory();
    for g in query(&cim, "Win32_VideoController") {
        let name = g.text("Name");
        let bytes = memory.get(&name.to_lowercase()).map_or_else(|| g.number("AdapterRAM") as i64 as u32 as f64, |v| *v as f64);
        s.gpus.push(Gpu {
            name,
            vram: gigabytes(bytes),
            drv: g.text("DriverVersion"),
            date: driver_date(&g.text("DriverDate")),
            w: g.number("CurrentHorizontalResolution"),
            h: g.number("CurrentVerticalResolution"),
            hz: g.number("CurrentRefreshRate"),
        });
    }
    let mut hags = [0u16; 2];
    if machine_value(r"SYSTEM\CurrentControlSet\Control\GraphicsDrivers", "HwSchMode", RRF_RT_REG_DWORD, &mut hags) == Some(2) {
        s.hags = hags[0] as f64;
    }
    if let Ok(storage) = connect(r"ROOT\Microsoft\Windows\Storage") {
        for d in query(&storage, "MSFT_PhysicalDisk") {
            let kind = match d.number("MediaType") as u32 {
                3 => "HDD",
                4 => "SSD",
                5 => "SCM",
                _ => "Unspecified",
            };
            let bus = match d.number("BusType") as u32 {
                17 => "NVMe",
                11 => "SATA",
                7 => "USB",
                10 => "SAS",
                8 => "RAID",
                _ => "Drive",
            };
            s.disks.push(Disk {
                name: d.text("FriendlyName"),
                kind: kind.into(),
                bus: bus.into(),
                gb: (d.number("Size") / 1073741824.).round_ties_even(),
            });
        }
    }
    Ok(s)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cim_dates_and_memory() {
        assert_eq!(driver_date("20251118120000.000000+000"), "2025-11-18");
        assert_eq!(driver_date(""), "");
        assert_eq!(gigabytes(12884901888.), 12.);
    }
}
