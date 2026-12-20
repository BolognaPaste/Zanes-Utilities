//! Local, previewable support reports. Data comes from an allowlist, never from a profile or log file.
use crate::{app::native_tools, pages::dialog::Pending, theme};
use eframe::egui::{self, Ui};
use std::{
    fs::File,
    io::Write,
    path::{Path, PathBuf},
    thread::JoinHandle,
    time::{Duration, Instant},
};
use windows_sys::Win32::System::{
    Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW},
    SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX},
};

fn machine_string(key: &str, value: &str) -> Option<String> {
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<_>>();
    let mut buf = [0u16; 256];
    let mut len = std::mem::size_of_val(&buf) as u32;
    // SAFETY: inputs are NUL-terminated and the output size is in bytes.
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            wide(key).as_ptr(),
            wide(value).as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            buf.as_mut_ptr().cast(),
            &mut len,
        )
    };
    if status != 0 {
        return None;
    }
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Some(String::from_utf16_lossy(&buf[..end]).trim().to_string())
}
fn report(started: Instant, init: Duration) -> String {
    let mut mem = MEMORYSTATUSEX { dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    // SAFETY: a writable MEMORYSTATUSEX has its required size filled in above.
    let available = unsafe { GlobalMemoryStatusEx(&mut mem) } != 0;
    let data = serde_json::json!({
        "schema":1,
        "generated":chrono::Utc::now().to_rfc3339(),
        "app":{"name":"Zane's Utilities","version":env!("CARGO_PKG_VERSION"),"build":if cfg!(debug_assertions){"debug"}else{"release"}},
        "runtime":{"native":"Rust","ui":"egui"},
        "system":{
            "platform":std::env::consts::OS,
            "arch":std::env::consts::ARCH,
            "build":machine_string(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion","CurrentBuildNumber"),
            "cpu":machine_string(r"HARDWARE\DESCRIPTION\System\CentralProcessor\0","ProcessorNameString"),
            "logicalCpus":std::thread::available_parallelism().ok().map(|n|n.get()),
            "ramMB":available.then_some(mem.ullTotalPhys/1048576),
            "freeRamMB":available.then_some(mem.ullAvailPhys/1048576)
        },
        "timingsMs":{"initialization":init.as_millis(),"session":started.elapsed().as_millis()},
        "nativeTools":native_tools().collect::<Vec<_>>()
    });
    format!("{data:#}\n")
}

fn save(path: &Path, content: &str) -> std::io::Result<()> {
    if !path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("json")) {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "Use a .json filename."));
    }
    let mut file = File::create_new(path)?;
    file.write_all(content.as_bytes())?;
    file.sync_all()
}

#[derive(Default)]
pub(super) struct Diagnostics {
    text: String,
    picker: Option<Pending<PathBuf>>,
    writing: Option<JoinHandle<std::io::Result<()>>>,
    result: Option<Result<String, String>>,
}
impl Diagnostics {
    pub fn show(&mut self, ui: &mut Ui, started: Instant, init: Duration, preview: bool) {
        if self.text.is_empty() {
            self.text = report(started, init)
        }
        if let Some(choice) = self.picker.as_ref().and_then(Pending::poll) {
            self.picker = None;
            if let Some(path) = choice {
                let text = self.text.clone();
                self.writing = Some(std::thread::spawn(move || save(&path, &text)))
            }
        }
        if self.writing.as_ref().is_some_and(|job| job.is_finished()) {
            let job = self.writing.take().unwrap();
            self.result = Some(match job.join() {
                Ok(Ok(())) => Ok("Diagnostics saved.".into()),
                Ok(Err(e)) if e.kind() == std::io::ErrorKind::AlreadyExists => Err("Choose a new name. The existing file was kept.".into()),
                Ok(Err(e)) => Err(format!("Could not save the report. {e}")),
                Err(_) => Err("The export stopped unexpectedly.".into()),
            });
        }
        if self.writing.is_some() {
            ui.ctx().request_repaint_after(Duration::from_millis(100))
        }
        let idle = self.picker.is_none() && self.writing.is_none();
        ui.label(theme::muted("Review the report before saving a local copy. It includes app and system details, memory, timings and the list of tools. It excludes logs, accounts, file paths and settings."));
        ui.add_space(6.);
        ui.add_enabled_ui(idle, |ui| {
            ui.horizontal_wrapped(|ui| {
                if ui.add_enabled(!preview, theme::primary_button("Export diagnostics…")).clicked() {
                    self.result = None;
                    self.picker = Some(Pending::open(ui.ctx(), |d| {
                        d.set_title("Export diagnostics")
                            .add_filter("JSON report", &["json"])
                            .set_file_name(format!("zanes-utilities-diagnostics-{}.json", chrono::Local::now().format("%Y%m%d-%H%M%S")))
                            .save_file()
                    }));
                }
                if ui.button("Copy report").clicked() {
                    ui.ctx().copy_text(self.text.clone());
                    self.result = Some(Ok("Copied to clipboard.".into()))
                }
                if ui.button("Refresh").clicked() {
                    self.text = report(started, init);
                    self.result = None;
                }
            });
        });
        if let Some(r) = &self.result {
            match r {
                Ok(s) => {
                    ui.colored_label(theme::pal().ok, s);
                }
                Err(e) => {
                    ui.colored_label(theme::pal().warn, e);
                }
            }
        }
        ui.add_space(6.);
        theme::section(ui, "Report preview");
        theme::inset().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.add(egui::Label::new(egui::RichText::new(&self.text).monospace().size(13.)).wrap().selectable(true));
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn export_matches_preview_and_keeps_existing_files() {
        let text = report(Instant::now(), Duration::from_millis(12));
        let data: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(data["timingsMs"]["initialization"], 12);
        assert_eq!(data["app"]["version"], env!("CARGO_PKG_VERSION"));
        assert_eq!(data["nativeTools"].as_array().unwrap().len(), crate::app::TOOL_COUNT);
        for field in ["settings", "log", "user", "paths", "hostname", "profiles"] {
            assert!(data.get(field).is_none());
        }
        let path =
            std::env::temp_dir().join(format!("zu-diagnostics-{}-{}.json", std::process::id(), chrono::Utc::now().timestamp_micros()));
        assert_eq!(save(&path.with_extension("exe"), &text).unwrap_err().kind(), std::io::ErrorKind::InvalidInput);
        save(&path, &text).unwrap();
        assert_eq!(save(&path, "changed").unwrap_err().kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        std::fs::remove_file(path).unwrap();
    }
}
