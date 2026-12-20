//! The hardware details: what ps/specs.ps1 prints, read as optimizer-ipc.js `opt:specs` reads it. Fields that are
//! missing or of the wrong type get harmless defaults, so a strange PC can never stop the page.

use serde::de::{DeserializeOwned, Deserializer};
use serde::{Deserialize, Serialize};
use serde_json::Value;

const NOT_OBJECT: &str = "The hardware details are not a JSON object.";

/// Everything the script prints. The field order is the script's key order.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Specs {
    /// The processor.
    #[serde(deserialize_with = "object")]
    pub cpu: Cpu,
    /// The memory.
    #[serde(deserialize_with = "object")]
    pub ram: Ram,
    /// The graphics chips.
    #[serde(deserialize_with = "list")]
    pub gpus: Vec<Gpu>,
    /// The drives.
    #[serde(deserialize_with = "list")]
    pub disks: Vec<Disk>,
    /// The Windows name.
    #[serde(deserialize_with = "text")]
    pub os: String,
    /// True when the PC has a battery.
    #[serde(deserialize_with = "truthy")]
    pub laptop: bool,
    /// Hardware-accelerated GPU scheduling (HwSchMode): 2 on, 1 off, 0 unknown.
    #[serde(deserialize_with = "number")]
    pub hags: f64,
}

/// The processor.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Cpu {
    /// The processor's name.
    #[serde(deserialize_with = "text")]
    pub name: String,
    /// Physical cores.
    #[serde(deserialize_with = "number")]
    pub cores: f64,
    /// Logical processors.
    #[serde(deserialize_with = "number")]
    pub threads: f64,
    /// The top clock speed in MHz.
    #[serde(deserialize_with = "number")]
    pub mhz: f64,
}

/// The memory.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Ram {
    /// The total size in GB.
    #[serde(deserialize_with = "number")]
    pub gb: f64,
    /// The number of sticks.
    #[serde(deserialize_with = "number")]
    pub sticks: f64,
    /// The configured speed in MHz.
    #[serde(deserialize_with = "number")]
    pub mhz: f64,
    /// The SMBIOS memory type: 26 DDR4, 34 DDR5.
    #[serde(rename = "type", deserialize_with = "number")]
    pub kind: f64,
}

/// A graphics chip.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Gpu {
    /// The chip's name.
    #[serde(deserialize_with = "text")]
    pub name: String,
    /// The video memory in GB.
    #[serde(deserialize_with = "number")]
    pub vram: f64,
    /// The driver version.
    #[serde(deserialize_with = "text")]
    pub drv: String,
    /// The driver date as "yyyy-MM-dd", or empty.
    #[serde(deserialize_with = "text")]
    pub date: String,
    /// The screen width in pixels (0 when no screen is on this chip).
    #[serde(deserialize_with = "number")]
    pub w: f64,
    /// The screen height in pixels.
    #[serde(deserialize_with = "number")]
    pub h: f64,
    /// The screen refresh rate in Hz.
    #[serde(deserialize_with = "number")]
    pub hz: f64,
}

/// A drive.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Disk {
    /// The drive's name.
    #[serde(deserialize_with = "text")]
    pub name: String,
    /// The media type, such as "SSD" or "HDD".
    #[serde(rename = "type", deserialize_with = "text")]
    pub kind: String,
    /// The connection, such as "NVMe" or "SATA".
    #[serde(deserialize_with = "text")]
    pub bus: String,
    /// The size in GB.
    #[serde(deserialize_with = "number")]
    pub gb: f64,
}

fn number<'de, D: Deserializer<'de>>(d: D) -> Result<f64, D::Error> {
    Ok(to_number(&Value::deserialize(d)?))
}

fn to_number(value: &Value) -> f64 {
    match value {
        Value::Number(n) => n.as_f64().unwrap_or(0.0),
        // An empty string fails to parse, so it gives 0.
        Value::String(s) => s.trim().parse::<f64>().ok().filter(|x| x.is_finite()).unwrap_or(0.0),
        Value::Bool(b) => f64::from(u8::from(*b)),
        _ => 0.0,
    }
}

fn text<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    Ok(match Value::deserialize(d)? {
        Value::String(s) => s,
        Value::Number(n) => match (n.as_i64(), n.as_u64()) {
            (Some(i), _) => i.to_string(),
            (_, Some(u)) => u.to_string(),
            _ => n.as_f64().unwrap_or(0.0).to_string(),
        },
        _ => String::new(),
    })
}

/// JavaScript truthiness.
fn truthy<'de, D: Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
    Ok(match Value::deserialize(d)? {
        Value::Bool(b) => b,
        Value::Number(n) => n.as_f64().is_some_and(|x| x != 0.0 && !x.is_nan()),
        Value::String(s) => !s.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
        Value::Null => false,
    })
}

fn object<'de, D: Deserializer<'de>, T: DeserializeOwned + Default>(d: D) -> Result<T, D::Error> {
    let value = Value::deserialize(d)?;
    Ok(if value.is_object() { serde_json::from_value(value).unwrap_or_default() } else { T::default() })
}

/// optimizer-ipc.js turns a single object into a one-item list and anything else into an empty one. Items that are
/// not objects are skipped.
fn list<'de, D: Deserializer<'de>, T: DeserializeOwned>(d: D) -> Result<Vec<T>, D::Error> {
    Ok(match Value::deserialize(d)? {
        Value::Array(items) => items.into_iter().filter(Value::is_object).filter_map(|item| serde_json::from_value(item).ok()).collect(),
        item @ Value::Object(_) => serde_json::from_value(item).ok().into_iter().collect(),
        _ => Vec::new(),
    })
}

/// JavaScript's String.prototype.trim: Rust's whitespace without U+0085, plus U+FEFF.
fn js_trim(text: &str) -> &str {
    text.trim_matches(|c: char| (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}')
}

/// Reads the details from JSON text (used by `--opt-specs`). A leading byte order mark is ignored.
pub fn parse(json: &str) -> Result<Specs, String> {
    let text = js_trim(json);
    let value: Value = serde_json::from_str(text).map_err(|err| err.to_string())?;
    if !value.is_object() {
        return Err(NOT_OBJECT.into());
    }
    serde_json::from_value(value).map_err(|err| err.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = include_str!("../../tests/fixtures/optimizer-pc.json");

    #[test]
    fn single_gpu_object_becomes_a_list() {
        let specs = parse(r#"{"gpus":{"name":"X","vram":4}}"#).unwrap();
        assert_eq!(specs.gpus.len(), 1);
        assert_eq!(specs.gpus[0].name, "X");
        assert_eq!(specs.gpus[0].vram, 4.0);
    }

    #[test]
    fn missing_or_null_lists_are_empty() {
        let specs = parse("{}").unwrap();
        assert!(specs.gpus.is_empty() && specs.disks.is_empty());
        let specs = parse(r#"{"disks":null,"gpus":"x"}"#).unwrap();
        assert!(specs.gpus.is_empty() && specs.disks.is_empty());
        let specs = parse(r#"{"disks":[{"name":"A"},null,5,"s"]}"#).unwrap();
        assert_eq!(specs.disks.len(), 1);
        assert_eq!(specs.disks[0].name, "A");
    }

    #[test]
    fn numbers_and_strings_are_lenient() {
        let json =
            r#"{"cpu":{"cores":"8","threads":" 16 ","mhz":"abc"},"ram":{"gb":"15.7","sticks":true,"type":null},"hags":"inf","os":11}"#;
        let specs = parse(json).unwrap();
        assert_eq!(specs.cpu.cores, 8.0);
        assert_eq!(specs.cpu.threads, 16.0);
        assert_eq!(specs.cpu.mhz, 0.0);
        assert_eq!(specs.ram.gb, 15.7);
        assert_eq!(specs.ram.sticks, 1.0);
        assert_eq!(specs.ram.kind, 0.0);
        assert_eq!(specs.hags, 0.0);
        assert_eq!(specs.os, "11");
        let specs = parse(r#"{"gpus":[{"name":null,"drv":5,"date":false}]}"#).unwrap();
        assert_eq!(specs.gpus[0].name, "");
        assert_eq!(specs.gpus[0].drv, "5");
        assert_eq!(specs.gpus[0].date, "");
    }

    #[test]
    fn laptop_follows_javascript_truthiness() {
        for yes in ["true", "1", r#""yes""#, "{}", "[]"] {
            assert!(parse(&format!(r#"{{"laptop":{yes}}}"#)).unwrap().laptop, "{yes}");
        }
        for no in ["false", "0", r#""""#, "null"] {
            assert!(!parse(&format!(r#"{{"laptop":{no}}}"#)).unwrap().laptop, "{no}");
        }
        assert!(!parse("{}").unwrap().laptop);
    }

    #[test]
    fn cpu_and_ram_must_be_objects() {
        let specs = parse(r#"{"cpu":"x","ram":[1]}"#).unwrap();
        assert_eq!(specs.cpu, Cpu::default());
        assert_eq!(specs.ram, Ram::default());
    }

    #[test]
    fn bom_and_non_objects() {
        assert_eq!(parse("\u{feff}{\"os\":\"W\"}").unwrap().os, "W");
        assert_eq!(parse("[1]"), Err("The hardware details are not a JSON object.".into()));
        assert_eq!(parse("5"), Err("The hardware details are not a JSON object.".into()));
        assert!(parse("{").is_err_and(|message| !message.is_empty()));
    }

    #[test]
    fn sample_pc_fixture_parses() {
        let specs = parse(SAMPLE).unwrap();
        assert!(specs.laptop);
        assert_eq!(specs.gpus.len(), 2);
        assert_eq!(specs.disks.len(), 2);
        assert_eq!(specs.cpu.name, "Intel(R) Core(TM) i7-12700H");
        assert_eq!((specs.cpu.cores, specs.cpu.threads), (14.0, 20.0));
        assert_eq!((specs.ram.gb, specs.ram.kind), (15.7, 26.0));
        assert_eq!((specs.gpus[0].vram, specs.gpus[0].hz), (0.1, 144.0));
        assert_eq!(specs.gpus[1].name, "NVIDIA GeForce RTX 4060 Laptop GPU");
        assert_eq!(specs.gpus[1].date, "2024-08-14");
        assert_eq!(specs.disks[1].kind, "HDD");
        assert_eq!(specs.os, "Microsoft Windows 11 Home");
        assert_eq!(specs.hags, 2.0);
    }

    #[test]
    fn serialize_keeps_the_script_shape() {
        let specs = parse(SAMPLE).unwrap();
        let value = serde_json::to_value(&specs).unwrap();
        let keys: Vec<&str> = value.as_object().unwrap().keys().map(String::as_str).collect();
        assert_eq!(keys, ["cpu", "ram", "gpus", "disks", "os", "laptop", "hags"]);
        assert!(value["ram"].get("type").is_some() && value["ram"].get("kind").is_none());
        assert_eq!(value["disks"][0]["type"], "SSD");
        assert_eq!(parse(&serde_json::to_string(&specs).unwrap()).unwrap(), specs);
    }
}
