//! Manufacturer comparisons. Only fixed support pages and public series/OS
//! numbers are queried. No serial numbers or device IDs are uploaded.
use super::{Driver, Inventory};
use chrono::{Datelike, Local, Months};
use regex::Regex;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::{LazyLock, Mutex},
    time::{Duration, Instant},
};
use url::Url;
mod download;
pub use download::{Installer, download};
const NV_HOST: &str = "https://gfwsl.geforce.com";
const NV_LOOKUP: &str = "https://www.nvidia.com/Download/API/lookupValueSearch.aspx";
const NV_PAGE: &str = "https://www.nvidia.com/en-us/drivers/";
const AMD_PAGE: &str = "https://www.amd.com/en/support/download/drivers.html";
const INTEL_ARC: &str = "https://www.intel.com/content/www/us/en/download/785597/intel-arc-iris-xe-graphics-windows.html";
const INTEL_XE: &str =
    "https://www.intel.com/content/www/us/en/support/products/211012/graphics/processor-graphics/intel-iris-xe-graphics-family.html";
const AMD_NOTES: &str = "https://www.amd.com/en/resources/support-articles/release-notes/RN-RAD-WIN-";
const INTEL_WIFI: &str =
    "https://www.intel.com/content/www/us/en/download/19351/intel-wireless-wi-fi-drivers-for-windows-10-and-windows-11.html";
const INTEL_BT: &str =
    "https://www.intel.com/content/www/us/en/download/18649/intel-wireless-bluetooth-drivers-for-windows-10-and-windows-11.html";
const INTEL_CHIPSET: &str = "https://www.intel.com/content/www/us/en/download/19347/chipset-inf-utility.html";
const INTEL_DSA: &str = "https://www.intel.com/content/www/us/en/support/detect.html";
const AMD_CHIPSET: &str =
    "https://www.amd.com/en/support/downloads/drivers.html/chipsets/laptop-chipsets/amd-ryzen-and-athlon-mobile-chipset.html";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Newer,
    Current,
    Unknown,
    Manual,
}
#[derive(Debug)]
pub struct Finding {
    pub category: &'static str,
    pub name: String,
    pub installed: String,
    pub latest: String,
    pub page: String,
    pub note: String,
    pub status: Status,
    pub download: Option<String>,
    pub released: String,
    pub size: String,
}
impl Finding {
    fn new(d: &Driver, category: &'static str, page: &str) -> Self {
        Self {
            category,
            name: d.name.clone(),
            installed: d.version.clone(),
            latest: String::new(),
            page: page.into(),
            status: Status::Unknown,
            note: "Check the manufacturer's page for this device.".into(),
            download: None,
            released: String::new(),
            size: String::new(),
        }
    }
    fn compare(&mut self, v: &str) {
        self.latest = v.to_owned();
        if let (Some(old), Some(new)) = (version(&self.installed), version(v)) {
            self.status = if new > old { Status::Newer } else { Status::Current };
            self.note.clear();
        }
    }
}
fn version(v: &str) -> Option<[u32; 4]> {
    let mut parts = [0; 4];
    for (i, p) in v.trim().split('.').enumerate() {
        *parts.get_mut(i)? = p.parse().ok()?
    }
    Some(parts)
}
fn capture(text: &str, pattern: &str) -> String {
    Regex::new(pattern).unwrap().captures(text).map(|m| m[1].to_owned()).unwrap_or_default()
}
fn text(html: &str) -> String {
    Regex::new(r"<[^>]*>|&nbsp;|&#160;").unwrap().replace_all(html, " ").split_whitespace().collect::<Vec<_>>().join(" ")
}
fn valid_url(u: &Url) -> bool {
    u.scheme() == "https" && u.username().is_empty() && u.password().is_none() && u.port().is_none()
}
fn nv_link(s: &str) -> bool {
    let Ok(u) = Url::parse(s) else { return false };
    valid_url(&u)
        && u.host_str().is_some_and(|h| h == "download.nvidia.com" || h.ends_with(".download.nvidia.com"))
        && u.query().is_none()
        && u.fragment().is_none()
        && u.path().to_lowercase().ends_with(".exe")
        && !s.contains(['\\', ' ', '\n', '\r', '\t'])
}
type Cache = HashMap<String, (Instant, String)>;
fn get(raw: &str) -> Result<String, String> {
    static CACHE: LazyLock<Mutex<Cache>> = LazyLock::new(Default::default);
    if let Some((at, s)) = CACHE.lock().unwrap().get(raw)
        && at.elapsed() < Duration::from_secs(1800)
    {
        return Ok(s.clone());
    }
    let mut url = Url::parse(raw).map_err(|e| e.to_string())?;
    let agent = crate::web_games::agent();
    for _ in 0..5 {
        if !valid_url(&url) || !matches!(url.host_str(), Some("www.nvidia.com" | "gfwsl.geforce.com" | "www.amd.com" | "www.intel.com")) {
            return Err("Unexpected manufacturer address".into());
        }
        let mut r =
            agent.get(url.as_str()).header("User-Agent", "ZanesUtilities/1.0 (driver version check)").call().map_err(|e| e.to_string())?;
        if r.status().is_redirection() {
            url = r.headers().get("location").and_then(|s| s.to_str().ok()).and_then(|s| url.join(s).ok()).ok_or("Invalid redirect")?;
            continue;
        }
        if !r.status().is_success() {
            return Err(format!("HTTP {}", r.status().as_u16()));
        }
        let body = r.body_mut().with_config().limit(3_000_000).read_to_string().map_err(|e| e.to_string())?;
        let mut cache = CACHE.lock().unwrap();
        if cache.len() > 32 {
            cache.clear()
        }
        cache.insert(raw.into(), (Instant::now(), body.clone()));
        return Ok(body);
    }
    Err("Too many redirects".into())
}
fn series(name: &str) -> Option<String> {
    let name = name.to_lowercase();
    if Regex::new(r"quadro|tesla|rtx\s*(a\d|pro)|\bada\b|\bt\d{3,4}\b").unwrap().is_match(&name) {
        return None;
    }
    let mobile = Regex::new(r"laptop|notebook|max-q|mobile|\b\d{3,4}m\b").unwrap().is_match(&name);
    let m = Regex::new(r"\b(rtx|gtx|gt|mx)\s*(\d{3,4})").unwrap().captures(&name)?;
    let n = m[2].parse::<u32>().ok()?;
    let generation = n / 100;
    let line = match &m[1] {
        "mx" => return Some(format!("GeForce MX{generation}00 Series (Notebooks)")),
        "rtx" if n >= 1000 => format!("RTX {generation}"),
        _ if generation == 16 && mobile => "GTX 16".into(),
        _ if generation == 16 || generation == 10 => generation.to_string(),
        _ if (6..10).contains(&generation) => format!("{generation}00{}", if mobile { "M" } else { "" }),
        _ => return None,
    };
    Some(format!("GeForce {line} Series{}", if mobile { " (Notebooks)" } else { "" }))
}
fn lookup(xml: &str, want: &str, series: bool) -> Option<u32> {
    let doc = roxmltree::Document::parse(xml).ok()?;
    let norm = |s: &str| s.to_lowercase().replace("(notebook)", "(notebooks)").split_whitespace().collect::<Vec<_>>().join(" ");
    doc.descendants().filter(|n| n.has_tag_name("LookupValue") && (!series || n.attribute("ParentID") == Some("1"))).find_map(|n| {
        let field = |key: &str| n.children().find(|v| v.has_tag_name(key))?.text();
        if norm(field("Name")?) == norm(want) { field("Value")?.trim().parse().ok() } else { None }
    })
}
fn nv_version(v: &str) -> String {
    let digits: String = v.chars().filter(char::is_ascii_digit).collect();
    if digits.len() < 5 {
        return String::new();
    }
    let d = &digits[digits.len() - 5..];
    format!("{}.{}", &d[..3], &d[3..])
}
fn nvidia(f: &mut Finding, build: u32) -> Result<(), String> {
    f.installed = nv_version(&f.installed);
    let name = series(&f.name).ok_or("No matching GeForce series")?;
    let id = lookup(&get(&format!("{NV_LOOKUP}?TypeID=2"))?, &name, true).ok_or("Series missing from NVIDIA lookup")?;
    let (os, default) = if build >= 22000 {
        ("Windows 11", 135)
    } else if build >= 10240 {
        ("Windows 10 64-bit", 57)
    } else {
        return Err("Unsupported Windows build".into());
    };
    let osid = get(&format!("{NV_LOOKUP}?TypeID=4")).ok().and_then(|x| lookup(&x, os, false)).unwrap_or(default);
    let body = get(&format!(
        "{NV_HOST}/services_toolkit/services/com/nvidia/services/AjaxDriverService.php?func=DriverManualLookup&psid={id}&osID={osid}&languageCode=1033&beta=0&isWHQL=1&dltype=-1&dch=1&upCRD=0&qnf=0&sort1=0&numberOfResults=1"
    ))?;
    let json: serde_json::Value = serde_json::from_str(&body).map_err(|_| "Unexpected NVIDIA response")?;
    let info = &json["IDS"][0]["downloadInfo"];
    let value = |key: &str| info[key].as_str().unwrap_or("").trim();
    let latest = value("Version");
    version(latest).ok_or("Missing NVIDIA version")?;
    f.compare(latest);
    f.released = value("ReleaseDateTime").into();
    f.size = value("DownloadURLFileSize").into();
    let dl = value("DownloadURL").replacen("http://", "https://", 1);
    if nv_link(&dl) && f.status == Status::Newer {
        f.download = Some(dl)
    }
    let details = value("DetailsURL");
    let page = url::form_urlencoded::parse(format!("page={details}").as_bytes()).next().map(|(_, s)| s.into_owned()).unwrap_or_default();
    if Url::parse(&page).is_ok_and(|u| valid_url(&u) && u.host_str().is_some_and(|h| h == "nvidia.com" || h.ends_with(".nvidia.com"))) {
        f.page = page
    }
    f.note = format!("Game Ready driver for {name}. Check your exact model before installing.");
    Ok(())
}
fn amd_notes(f: &mut Finding, s: &str) -> bool {
    let versions: Vec<_> =
        Regex::new(r"(?i)driver store version\s*(\d+\.\d+\.\d+\.\d+)").unwrap().captures_iter(s).map(|c| c[1].to_owned()).collect();
    if versions.is_empty() {
        return false;
    }
    let branch = |v: &str| v.split('.').nth(2)?.get(..2).map(str::to_owned);
    let pkg = capture(s, r"(?i)Adrenalin Edition\s+(\d+\.\d+\.\d+)");
    f.released = capture(s, r"(?i)(?:last updated|date)\s*:?\s*([a-z]+ \d{1,2}\s*(?:st|nd|rd|th)?,? \d{4})");
    if let Some(v) = versions.iter().filter(|v| branch(v).is_some() && branch(v) == branch(&f.installed)).max_by_key(|v| version(v)) {
        f.compare(v);
        if !pkg.is_empty() {
            f.latest = format!("{pkg} (driver {v})")
        }
    } else {
        f.note = "No driver in these release notes matches the installed AMD branch.".into()
    }
    true
}
fn amd(f: &mut Finding) -> Result<(), String> {
    for back in 0..3 {
        let date = Local::now().date_naive() - Months::new(back);
        for n in (1..=6).rev() {
            let page = format!("{AMD_NOTES}{}-{}-{n}.html", date.format("%y"), date.month());
            match get(&page) {
                Ok(body) if amd_notes(f, &text(&body)) => {
                    f.page = page;
                    return Ok(());
                }
                Err(e) if e != "HTTP 404" => return Err(e),
                _ => {}
            }
        }
    }
    Err("No comparable AMD release notes".into())
}

fn intel_wireless(f: &mut Finding, s: &str) {
    let model = capture(&f.name, r"(?i)\b(BE\d{3}|AX\d{3}|AC[- ]?\d{4}|[789]\d{3}|3165|3168)\b").replace(' ', "").to_lowercase();
    let newer_line = |v: &str| version(v).is_some_and(|p| p[0] >= 20);
    let mut candidates = vec![];
    for hit in Regex::new(r"(?i)driver version\s*:?\s*(\d+\.\d+\.\d+\.\d+)").unwrap().captures_iter(s) {
        let v = &hit[1];
        let near = s[hit.get(1).unwrap().end()..].chars().take(400).collect::<String>().to_lowercase().replace(' ', "");
        if newer_line(v) == newer_line(&f.installed) && (model.is_empty() || near.contains(&model)) {
            candidates.push(v.to_owned())
        }
    }
    if let Some(v) = candidates.iter().max_by_key(|s| version(s)) {
        f.compare(v)
    }
}
fn check(f: &mut Finding, build: u32) -> Result<(), String> {
    match f.page.as_str() {
        NV_PAGE => return nvidia(f, build),
        AMD_PAGE => return amd(f),
        _ => {}
    }
    let s = text(&get(&f.page)?);
    match f.page.as_str() {
        INTEL_WIFI | INTEL_BT => intel_wireless(f, &s),
        INTEL_CHIPSET => f.compare(&capture(&s, r"(?i)utility version\s+(\d+\.\d+\.\d+\.\d+)")),
        AMD_CHIPSET => {
            f.compare(&capture(&s, r"(?i)AMD Chipset Drivers\s+Revision Number\s+(\d+\.\d+\.\d+\.\d+)"));
            f.released = capture(&s, r"(?i)AMD Chipset Drivers.{0,240}?Release Date\s+(\d{4}-\d\d-\d\d)");
        }
        _ => {
            let pattern =
                if f.page == INTEL_ARC { r"(?i)graphics driver\s+(\d+\.\d+\.\d+\.\d+)" } else { r"(?i)version:\s*(\d+\.\d+\.\d+\.\d+)" };
            let v = capture(&s, pattern);
            if let (Some(a), Some(b)) = (version(&f.installed), version(&v))
                && a[..2] == b[..2]
            {
                f.compare(&v)
            } else {
                f.note = "No matching Intel graphics driver track was found.".into()
            }
        }
    }
    Ok(())
}
fn oem(maker: &str) -> &'static str {
    let m = maker.to_lowercase();
    for (keywords, url) in [
        ("dell|alienware", "https://www.dell.com/support/home/en-us"),
        ("hp|hewlett", "https://support.hp.com/us-en/drivers"),
        ("lenovo", "https://support.lenovo.com/us/en/"),
        ("asus", "https://www.asus.com/support/download-center/"),
        ("micro-star|msi", "https://www.msi.com/support/download/"),
        ("gigabyte", "https://www.gigabyte.com/Support"),
        ("acer", "https://www.acer.com/us-en/support/drivers-and-manuals"),
        ("microsoft", "https://support.microsoft.com/surface"),
    ] {
        if keywords.split('|').any(|x| m.contains(x)) {
            return url;
        }
    }
    ""
}
fn targets(inv: &Inventory) -> Vec<Finding> {
    let mut out = vec![];
    let mut seen = HashSet::new();
    let mut groups: BTreeMap<String, Vec<&str>> = BTreeMap::new();
    let mut chipset = false;
    let skip = Regex::new("basic display|remote display|virtual|parsec|indirect|citrix|vmware|hyper-v|displaylink|meta ").unwrap();
    let wifi = Regex::new(r"wi-?fi|wireless|wlan|802\.11").unwrap();
    let excluded = Regex::new(r"virtual|direct|miniport|\bwan\b|enumerator|rfcomm|gatt|generic").unwrap();
    let amd_chip =
        Regex::new(r"amd (psp|gpio|i2c|uart|smbus|pci|pmf|sfh|iov|usb4|micropep|s0i3|wireless button|3d v-cache|hsmp|ams mailbox|ppm)")
            .unwrap();
    let cleanup =
        Regex::new(r"(?i)\((r|tm)\)|[,.]?\s*\b(inc|corporation|corp|co|ltd|llc|gmbh|technologies|technology|semiconductor)\b\.?").unwrap();
    let generic = Regex::new(r"(?i)^(microsoft|\(standard|standard|generic|windows|unknown|nvidia)|^$").unwrap();
    for d in &inv.devices {
        let name = d.name.to_lowercase();
        let maker = format!("{} {} {}", d.maker, d.provider, d.id).to_lowercase();
        let intel = maker.contains("intel") || maker.contains("ven_8086");
        let graphics = format!("{maker} {name}");
        let found = if d.class.eq_ignore_ascii_case("display") {
            if skip.is_match(&graphics) {
                continue;
            }
            let url = if graphics.contains("nvidia") || graphics.contains("geforce") {
                NV_PAGE
            } else if graphics.contains("amd") || graphics.contains("radeon") || graphics.contains("advanced micro") {
                AMD_PAGE
            } else if intel && name.contains("arc") {
                INTEL_ARC
            } else if intel {
                INTEL_XE
            } else {
                continue;
            };
            Finding::new(d, "Graphics", url)
        } else if intel && !excluded.is_match(&name) && d.class.eq_ignore_ascii_case("net") && wifi.is_match(&name) {
            Finding::new(d, "Wi-Fi", INTEL_WIFI)
        } else if intel && !excluded.is_match(&name) && name.contains("bluetooth") {
            Finding::new(d, "Bluetooth", INTEL_BT)
        } else if amd_chip.is_match(&name) {
            chipset = true;
            continue;
        } else {
            let v = cleanup.replace_all(if d.provider.is_empty() { &d.maker } else { &d.provider }, "").trim().to_string();
            if !generic.is_match(&v) {
                groups.entry(v).or_default().push(&d.name)
            }
            continue;
        };
        if seen.insert((d.name.clone(), d.version.clone())) {
            out.push(found)
        }
    }
    for (brand, page) in [("intel", INTEL_CHIPSET), ("amd", AMD_CHIPSET)] {
        if let Some(app) = inv.apps.iter().find(|d| {
            let s = format!("{} {}", d.name, d.maker).to_lowercase();
            s.contains(brand) || brand == "amd" && s.contains("advanced micro")
        }) {
            out.push(Finding::new(app, "Chipset", page))
        } else if brand == "amd" && chipset {
            out.push(Finding::new(&Driver { name: "AMD chipset drivers".into(), ..Default::default() }, "Chipset", page))
        }
    }
    out.sort_by_key(|f| match f.category {
        "Graphics" => 0,
        "Wi-Fi" => 1,
        "Bluetooth" => 2,
        _ => 3,
    });
    let support = oem(&inv.maker);
    let mut groups: Vec<_> = groups.into_iter().collect();
    groups.sort_by_key(|(_, v)| std::cmp::Reverse(v.len()));
    for (brand, names) in groups.into_iter().take(8) {
        let page = if brand.to_lowercase().starts_with("intel") { INTEL_DSA } else { support };
        let mut f =
            Finding::new(&Driver { name: format!("{brand} devices ({})", names.len()), ..Default::default() }, "Other devices", page);
        f.status = Status::Manual;
        f.note = names[..names.len().min(3)].join(", ");
        out.push(f)
    }
    if !support.is_empty() {
        let mut f = Finding::new(&Driver { name: format!("{} {}", inv.maker, inv.model), ..Default::default() }, "PC maker", support);
        f.status = Status::Manual;
        f.note = "Select your model on the manufacturer's support page.".into();
        out.push(f)
    }
    out
}
pub fn compare(inv: &Inventory, mut progress: impl FnMut(String)) -> Vec<Finding> {
    let mut out = targets(inv);
    for f in &mut out {
        if f.status == Status::Manual {
            continue;
        }
        progress(format!("Checking {}…", f.name));
        if let Err(e) = check(f, inv.build) {
            f.note = format!("{e}. Check the manufacturer's page manually.")
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn nv_series_and_lookup() {
        assert_eq!(series("NVIDIA GeForce RTX 4060 Laptop GPU").unwrap(), "GeForce RTX 40 Series (Notebooks)");
        assert_eq!(series("GTX 1660").unwrap(), "GeForce 16 Series");
        assert!(series("NVIDIA Quadro RTX 5000").is_none());
        assert_eq!(nv_version("32.0.15.6094"), "560.94");
        assert_eq!(
            lookup(
                r#"<items><LookupValue ParentID="1"><Name>GeForce 16 Series</Name><Value>42</Value></LookupValue></items>"#,
                "geforce 16 series",
                true
            ),
            Some(42)
        );
        assert!(nv_link("https://us.download.nvidia.com/a.exe"));
        for bad in [
            "https://download.nvidia.com.evil.org/a.exe",
            "http://download.nvidia.com/a.exe",
            "https://evil@download.nvidia.com/a.exe",
            "https://download.nvidia.com/a.exe?b",
        ] {
            assert!(!nv_link(bad))
        }
    }
    #[test]
    fn versions_respect_tracks() {
        assert!(version("2.10") > version("2.9.99"));
        assert!(version("abc").is_none());
        let mut f = Finding::new(&Driver { version: "32.0.12000.1".into(), ..Default::default() }, "Graphics", AMD_PAGE);
        assert!(amd_notes(&mut f, "Driver Store Version 32.0.13000.2"));
        assert_eq!(f.status, Status::Unknown);
        amd_notes(&mut f, "Driver Store Version 32.0.12000.10");
        assert_eq!(f.status, Status::Newer);
        let mut w =
            Finding::new(&Driver { name: "Intel AX210".into(), version: "22.0.0.1".into(), ..Default::default() }, "Wi-Fi", INTEL_WIFI);
        intel_wireless(&mut w, "Driver version 23.0.0.2 for AX210. Driver version 24.0.0.1 for BE200");
        assert_eq!(w.latest, "23.0.0.2");
    }
    #[test]
    fn groups_and_skips_virtual_devices() {
        let d = Driver { maker: "Intel".into(), name: "Intel Wireless".into(), class: "NET".into(), ..Default::default() };
        let inv = Inventory {
            devices: vec![d.clone(), d, Driver { class: "Display".into(), name: "NVIDIA virtual".into(), ..Default::default() }],
            maker: "Dell".into(),
            ..Default::default()
        };
        let findings = targets(&inv);
        assert_eq!(findings.len(), 2);
        assert_eq!(findings[0].category, "Wi-Fi");
        assert_eq!(findings[1].status, Status::Manual)
    }
}
