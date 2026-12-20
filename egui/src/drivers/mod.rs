//! Windows driver inventory, Microsoft Update and manufacturer checks.
mod update;
pub mod vendor;
use crate::optimizer::this_pc::hardware::{Apartment, connect, driver_date, query};
use serde::{Deserialize, Serialize};
pub use update::{helper, install, scan};
use windows_sys::Win32::System::Registry::*;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Preferences {
    pub restore: bool,
    pub startup: bool,
    pub automatic: bool,
    pub last: Option<Summary>,
}
impl Default for Preferences {
    fn default() -> Self {
        Self { restore: true, startup: true, automatic: false, last: None }
    }
}
impl Preferences {
    pub fn is_default(&self) -> bool {
        self == &Self::default()
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Summary {
    pub at: i64,
    pub count: usize,
    pub names: Vec<String>,
}
impl Summary {
    pub fn new(rows: &[Driver]) -> Self {
        Self { at: chrono::Local::now().timestamp(), count: rows.len(), names: rows.iter().take(3).map(|d| d.name.clone()).collect() }
    }
    pub fn label(&self) -> String {
        let date = chrono::DateTime::from_timestamp(self.at, 0)
            .map(|t| t.with_timezone(&chrono::Local).format("%b %-d, %H:%M").to_string())
            .unwrap_or_default();
        format!("{} update{} found  ·  {date}", self.count, if self.count == 1 { "" } else { "s" })
    }
}
#[derive(Default, Clone, Debug)]
pub struct Driver {
    pub id: String,
    pub name: String,
    pub maker: String,
    pub class: String,
    pub version: String,
    pub date: String,
    pub mb: f64,
    pub provider: String,
}
impl Driver {
    pub fn matches(&self, q: &str, older: bool, today: chrono::NaiveDate) -> bool {
        (!older
            || chrono::NaiveDate::parse_from_str(&self.date, "%Y-%m-%d").is_ok_and(|d| today.signed_duration_since(d).num_days() > 1095))
            && (q.is_empty()
                || [&self.name, &self.maker, &self.class, &self.version, &self.provider].iter().any(|s| s.to_lowercase().contains(q)))
    }
}
#[derive(Default)]
pub struct Inventory {
    pub devices: Vec<Driver>,
    apps: Vec<Driver>,
    maker: String,
    model: String,
    build: u32,
}
pub fn inventory() -> Result<Inventory, String> {
    let _apt = Apartment::enter().map_err(|e| e.to_string())?;
    let cim = connect(r"ROOT\CIMV2").map_err(|e| e.to_string())?;
    let mut inv = Inventory::default();
    for r in query(&cim, "Win32_PnPSignedDriver") {
        let mut name = r.text("DeviceName");
        if name.eq_ignore_ascii_case("Audio Endpoint") {
            let friendly = r.text("FriendlyName");
            if !friendly.trim().is_empty() {
                name = friendly
            }
        }
        if name.trim().is_empty() {
            continue;
        }
        inv.devices.push(Driver {
            name,
            maker: r.text("Manufacturer"),
            class: r.text("DeviceClass"),
            version: r.text("DriverVersion"),
            date: driver_date(&r.text("DriverDate")),
            provider: r.text("DriverProviderName"),
            id: r.text("DeviceID"),
            ..Default::default()
        });
    }
    if inv.devices.is_empty() {
        return Err("Windows returned no signed driver inventory. Check the WMI service and try again.".into());
    }
    inv.devices.sort_by(|a, b| (&a.class, &a.name).cmp(&(&b.class, &b.name)));
    if let Some(pc) = query(&cim, "Win32_ComputerSystem").first() {
        inv.model = pc.text("Model");
        inv.maker = pc.text("Manufacturer")
    }
    if ["", "system manufacturer", "default string", "to be filled by o.e.m."].contains(&inv.maker.trim().to_lowercase().as_str())
        && let Some(board) = query(&cim, "Win32_BaseBoard").first()
    {
        inv.maker = board.text("Manufacturer");
        inv.model = board.text("Product")
    }
    if let Some(os) = query(&cim, "Win32_OperatingSystem").first() {
        inv.build = os.text("BuildNumber").parse().unwrap_or_default()
    }
    inv.apps = chipsets();
    Ok(inv)
}
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}
fn chipsets() -> Vec<Driver> {
    use std::ptr::{null, null_mut};
    let mut out = vec![];
    for path in [r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall", r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall"]
    {
        let mut key = null_mut();
        // SAFETY: read-only key, valid UTF-16 input, bounded buffers and a single close.
        unsafe {
            if RegOpenKeyExW(HKEY_LOCAL_MACHINE, wide(path).as_ptr(), 0, KEY_READ, &mut key) != 0 {
                continue;
            }
            for i in 0.. {
                let mut sub = [0u16; 256];
                let mut n = sub.len() as u32;
                if RegEnumKeyExW(key, i, sub.as_mut_ptr(), &mut n, null(), null_mut(), null_mut(), null_mut()) != 0 {
                    break;
                }
                let read = |field: &str| {
                    let mut data = [0u16; 512];
                    let mut size = std::mem::size_of_val(&data) as u32;
                    if RegGetValueW(key, sub.as_ptr(), wide(field).as_ptr(), RRF_RT_REG_SZ, null_mut(), data.as_mut_ptr().cast(), &mut size)
                        != 0
                    {
                        return String::new();
                    }
                    String::from_utf16_lossy(&data[..size as usize / 2]).trim_end_matches('\0').into()
                };
                let name = read("DisplayName");
                if name.to_lowercase().contains("chipset") {
                    out.push(Driver { name, maker: read("Publisher"), version: read("DisplayVersion"), ..Default::default() })
                }
            }
            RegCloseKey(key);
        }
    }
    out
}
#[derive(Debug, Serialize, Deserialize)]
pub enum Progress {
    Status(String),
    Warning(String),
    Item { title: String, code: i32, reboot: bool },
    Done { message: String, reboot: bool },
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn inventory_filter() {
        let d = Driver {
            name: "Adapter".into(),
            maker: "Intel".into(),
            date: "2020-02-01".into(),
            version: "1.2".into(),
            ..Default::default()
        };
        let date = chrono::NaiveDate::from_ymd_opt(2024, 2, 1).unwrap();
        assert!(d.matches("intel", true, date));
        assert!(d.matches("1.2", false, date));
        assert!(!d.matches("amd", false, date));
        assert!(!Driver::default().matches("", true, date));
        assert!(!Preferences::default().automatic);
    }
}
