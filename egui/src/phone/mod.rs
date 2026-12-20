//! Android mirroring and quick controls. All device commands target one selected adb serial.
mod mirror;
mod process;
#[cfg(test)]
mod tests;
pub use mirror::{Log, Mirror};
pub use process::Cancel;
use process::{command, message, run};
use serde::{Deserialize, Serialize};
use std::{
    env, fs,
    io::Write,
    path::{Path, PathBuf},
    process::Command,
};

pub const SIZES: [u16; 6] = [0, 800, 1024, 1280, 1920, 2560];
pub const RATES: [u16; 6] = [2, 4, 8, 16, 32, 64];
pub const FPS: [u16; 5] = [15, 30, 60, 90, 120];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Preferences {
    pub serial: String,
    pub size: u16,
    pub rate: u16,
    pub fps: u16,
    pub audio: bool,
    pub awake: bool,
    pub screen_off: bool,
    pub touches: bool,
    pub top: bool,
    pub fullscreen: bool,
    pub view_only: bool,
    pub off_on_close: bool,
    pub record: bool,
}
impl Default for Preferences {
    fn default() -> Self {
        Self {
            serial: String::new(),
            size: 1920,
            rate: 8,
            fps: 60,
            audio: true,
            awake: true,
            screen_off: false,
            touches: false,
            top: false,
            fullscreen: false,
            view_only: false,
            off_on_close: false,
            record: false,
        }
    }
}
impl Preferences {
    pub fn is_default(&self) -> bool {
        self == &Self::default()
    }
    pub fn normalized(mut self) -> Self {
        let defaults = Self::default();
        if !SIZES.contains(&self.size) {
            self.size = defaults.size
        }
        if !RATES.contains(&self.rate) {
            self.rate = defaults.rate
        }
        if !FPS.contains(&self.fps) {
            self.fps = defaults.fps
        }
        if !valid(&self.serial) {
            self.serial.clear()
        }
        self
    }
}

fn valid(s: &str) -> bool {
    (1..=64).contains(&s.len()) && !s.starts_with('-') && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"_.:-".contains(&b))
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Device {
    serial: String,
    state: String,
    usb: bool,
    maker: String,
    model: String,
    android: String,
}
impl Device {
    pub fn serial(&self) -> &str {
        &self.serial
    }
    pub fn name(&self) -> String {
        if self.model.is_empty() {
            return "Android device".into();
        }
        if self.model.to_lowercase().starts_with(&self.maker.to_lowercase()) {
            self.model.clone()
        } else {
            format!("{} {}", self.maker, self.model)
        }
    }
    pub fn details(&self) -> String {
        let link = if self.usb {
            "USB"
        } else if self.serial.contains(':') {
            "Network"
        } else {
            "ADB"
        };
        let version = if self.android.is_empty() { String::new() } else { format!("Android {}  ·  ", self.android) };
        format!("{version}{link}  ·  {}", self.serial)
    }
    pub fn ready(&self) -> bool {
        self.state == "device" && valid(&self.serial)
    }
    pub fn help(&self) -> String {
        match self.state.as_str() {
            "unauthorized" => "Unlock your phone and allow USB debugging for this PC.".into(),
            "offline" => "Offline. Reconnect the USB cable and refresh.".into(),
            _ => format!("Device unavailable ({}).", self.state),
        }
    }
    fn metadata(&mut self, bytes: &[u8]) {
        let info = String::from_utf8_lossy(bytes);
        let mut lines = info.lines().map(|s| s.trim().chars().take(100).collect::<String>());
        if let (Some(maker), Some(model), Some(android)) = (lines.next(), lines.next(), lines.next())
            && !model.is_empty()
        {
            self.maker = maker;
            self.model = model;
            self.android = android;
        }
    }
}
fn parse_devices(bytes: &[u8]) -> Result<Vec<Device>, String> {
    let text = String::from_utf8_lossy(bytes);
    let mut lines = text.lines();
    if !lines.any(|l| l.trim().eq_ignore_ascii_case("List of devices attached")) {
        return Err("ADB did not return a device list. Press Refresh to retry.".into());
    }
    let mut devices = Vec::new();
    for line in lines {
        let mut fields = line.split_whitespace();
        let (Some(serial), Some(state)) = (fields.next(), fields.next()) else { continue };
        if !valid(serial) || devices.iter().any(|d: &Device| d.serial == serial) {
            continue;
        }
        let mut d = Device { serial: serial.into(), state: state.chars().take(48).collect(), ..Default::default() };
        for field in fields {
            if field.starts_with("usb:") {
                d.usb = true
            }
            if let Some(model) = field.strip_prefix("model:") {
                d.model = model.chars().take(100).collect::<String>().replace('_', " ")
            }
        }
        devices.push(d);
    }
    Ok(devices)
}

#[derive(Debug, Clone, PartialEq)]
pub struct Tools {
    scrcpy: PathBuf,
    adb: PathBuf,
}
impl Tools {
    pub fn find(dir: &Path) -> Option<Self> {
        let mut dirs = vec![dir.join("scrcpy")];
        if let Ok(exe) = env::current_exe()
            && let Some(base) = exe.parent()
        {
            dirs.extend([base.join("scrcpy"), base.join("resources/scrcpy"), base.join("resources/app.asar.unpacked/scrcpy")]);
            // Also support the repository layout for cargo run and local release builds.
            if let Some(target) = base.parent()
                && target.ends_with("target")
                && let Some(root) = target.parent().and_then(Path::parent)
                && root.join("egui/Cargo.toml").is_file()
            {
                dirs.push(root.join("scrcpy"));
            }
        }
        if let Some(data) = env::var_os("APPDATA") {
            dirs.push(PathBuf::from(data).join("zanes-utilities/scrcpy"));
        }
        if let Some(path) = env::var_os("PATH") {
            dirs.extend(env::split_paths(&path))
        }
        Self::locate(&dirs)
    }
    fn locate(dirs: &[PathBuf]) -> Option<Self> {
        let find = |exe: &str| dirs.iter().filter(|dir| dir.is_absolute()).map(|dir| dir.join(exe)).find(|p| p.is_file());
        let scrcpy = find("scrcpy.exe")?;
        let sibling = scrcpy.with_file_name("adb.exe");
        let adb = if sibling.is_file() { sibling } else { find("adb.exe")? };
        Some(Self { scrcpy, adb })
    }
    pub fn path(&self) -> &Path {
        &self.scrcpy
    }
    pub fn version(&self, cancel: &Cancel) -> String {
        let Ok(bytes) = run(command(&self.scrcpy).arg("--version"), 8, 65536, cancel) else { return String::new() };
        let text = String::from_utf8_lossy(&bytes);
        text.split_whitespace().skip_while(|s| !s.eq_ignore_ascii_case("scrcpy")).nth(1).unwrap_or("").chars().take(24).collect()
    }
    fn target(&self, d: &Device) -> Result<Command, String> {
        if !d.ready() {
            return Err(d.help());
        }
        let mut cmd = command(&self.adb);
        cmd.args(["-s", &d.serial]);
        Ok(cmd)
    }
    pub fn devices(&self, cache: &[Device], cancel: &Cancel) -> Result<Vec<Device>, String> {
        let bytes = run(command(&self.adb).args(["devices", "-l"]), 20, 1_000_000, cancel)?;
        let mut devices = parse_devices(&bytes)?;
        for d in devices.iter_mut().filter(|d| d.ready()) {
            if let Some(old) = cache.iter().find(|a| a.ready() && a.serial == d.serial && !a.android.is_empty()) {
                d.maker.clone_from(&old.maker);
                d.model.clone_from(&old.model);
                d.android.clone_from(&old.android);
            } else {
                let mut cmd = self.target(d)?;
                cmd.args(["shell", "getprop ro.product.manufacturer; getprop ro.product.model; getprop ro.build.version.release"]);
                if let Ok(out) = run(&mut cmd, 8, 8192, cancel) {
                    d.metadata(&out)
                }
            }
        }
        cancel.check()?;
        Ok(devices)
    }
    pub fn action(&self, d: &Device, action: Action, cancel: &Cancel) -> Result<Option<PathBuf>, String> {
        let mut cmd = self.target(d)?;
        match action {
            Action::Key(k) => {
                cmd.arg("shell");
                if let Some(code) = k.code() {
                    cmd.args(["input", "keyevent", code]);
                } else {
                    cmd.args(["cmd", "statusbar", "expand-notifications"]);
                }
                run(&mut cmd, 8, 65536, cancel)?;
            }
            Action::Screenshot => {
                cmd.args(["exec-out", "screencap", "-p"]);
                let bytes = run(&mut cmd, 20, 60_000_000, cancel)?;
                cancel.check()?;
                return save_png(&bytes, &output("png")?).map(Some);
            }
            Action::Install(file) => {
                if !file.is_absolute() || !file.extension().is_some_and(|s| s.eq_ignore_ascii_case("apk")) || !file.is_file() {
                    return Err("Choose an existing APK file.".into());
                }
                cmd.args(["install", "-r"]).arg(file);
                let bytes = run(&mut cmd, 300, 1_000_000, cancel)?;
                if !String::from_utf8_lossy(&bytes).lines().any(|s| s.trim() == "Success") {
                    return Err(format!("Android did not confirm installation. {}", message(&bytes)));
                }
            }
        }
        Ok(None)
    }
}
pub enum Action {
    Key(Key),
    Screenshot,
    Install(PathBuf),
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Key {
    Back,
    Home,
    Recents,
    Notifications,
    Wake,
    Power,
    VolumeUp,
    VolumeDown,
}
impl Key {
    pub const ALL: [(Self, &'static str); 8] = [
        (Self::Back, "Back"),
        (Self::Home, "Home"),
        (Self::Recents, "Recent apps"),
        (Self::Notifications, "Notifications"),
        (Self::Wake, "Wake screen"),
        (Self::Power, "Power"),
        (Self::VolumeUp, "Volume up"),
        (Self::VolumeDown, "Volume down"),
    ];
    fn code(self) -> Option<&'static str> {
        Some(match self {
            Self::Back => "4",
            Self::Home => "3",
            Self::Recents => "187",
            Self::Notifications => return None,
            Self::Wake => "224",
            Self::Power => "26",
            Self::VolumeUp => "24",
            Self::VolumeDown => "25",
        })
    }
}
fn output(ext: &str) -> Result<PathBuf, String> {
    let dir = crate::store::downloads()?;
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S-%3f");
    let path = dir.join(format!("phone-{stamp}.{ext}"));
    if path.exists() {
        return Err("That filename is already in use. Please retry.".into());
    }
    Ok(path)
}
fn save_png(bytes: &[u8], path: &Path) -> Result<PathBuf, String> {
    if !bytes.starts_with(b"\x89PNG\r\n\x1a\n") || !bytes.ends_with(b"IEND\xaeB\x60\x82") {
        return Err("The phone did not return a complete picture. The screen may be protected.".into());
    }
    let mut file = fs::File::create_new(path).map_err(|e| e.to_string())?;
    file.write_all(bytes).map_err(|e| e.to_string())?;
    Ok(path.to_owned())
}
pub fn open_folder(path: &Path) -> Result<(), String> {
    fs::create_dir_all(path).map_err(|e| e.to_string())?;
    crate::library::launch::shell_open(path.as_os_str(), None)
}
pub fn reveal(file: &Path) -> Result<(), String> {
    if !file.is_file() {
        return Err("The saved file is no longer available.".into());
    }
    let windows = env::var_os("WINDIR").ok_or("Cannot find Explorer.")?;
    Command::new(PathBuf::from(windows).join("explorer.exe")).arg("/select,").arg(file).spawn().map(|_| ()).map_err(|e| e.to_string())
}
