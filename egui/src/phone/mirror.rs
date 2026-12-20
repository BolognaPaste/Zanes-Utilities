use super::{Cancel, Device, Preferences, Tools, output, process};
use std::{
    collections::VecDeque,
    io::Read,
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, Mutex},
    thread::{self, JoinHandle},
    time::Duration,
};

#[derive(Clone, Default)]
pub struct Log(Arc<Mutex<VecDeque<String>>>);
impl Log {
    fn push(&self, bytes: &[u8]) {
        let text = String::from_utf8_lossy(bytes);
        let text = text.trim();
        if text.is_empty() {
            return;
        }
        let mut lines = self.0.lock().unwrap();
        if lines.len() == 60 {
            lines.pop_front();
        }
        lines.push_back(text.chars().take(300).collect());
    }
    pub fn text(&self) -> String {
        self.0.lock().unwrap().iter().cloned().collect::<Vec<_>>().join("\n")
    }
    fn error(&self) -> String {
        let lines = self.0.lock().unwrap();
        lines
            .iter()
            .rev()
            .find(|l| {
                let s = l.to_lowercase();
                ["error", "failed", "cannot", "could not", "unknown option"].iter().any(|k| s.contains(k))
            })
            .or_else(|| lines.back())
            .cloned()
            .unwrap_or_else(|| "Check the connection and retry.".into())
    }
    fn feed(&self, mut pipe: impl Read + Send + 'static) -> JoinHandle<()> {
        let log = self.clone();
        thread::spawn(move || {
            let mut chunk = [0; 2048];
            let mut line = Vec::new();
            while let Ok(n) = pipe.read(&mut chunk) {
                if n == 0 {
                    break;
                }
                for &b in &chunk[..n] {
                    if matches!(b, b'\r' | b'\n') {
                        log.push(&line);
                        line.clear()
                    } else if line.len() < 1200 {
                        line.push(b)
                    }
                }
            }
            log.push(&line);
        })
    }
}

impl Tools {
    fn mirror_command(&self, d: &Device, p: &Preferences, file: Option<&Path>) -> Result<Command, String> {
        if !d.ready() {
            return Err(d.help());
        }
        let mut cmd = process::command(&self.scrcpy);
        let title: String = d.name().chars().filter(|c| c.is_alphanumeric() || " .-_".contains(*c)).collect();
        cmd.env("ADB", &self.adb).args(["-s", d.serial()]).arg(format!("--window-title={title}"));
        if p.size != 0 {
            cmd.arg(format!("--max-size={}", p.size));
        }
        cmd.arg(format!("--video-bit-rate={}M", p.rate)).arg(format!("--max-fps={}", p.fps));
        for (enabled, flag) in [
            (!p.audio, "--no-audio"),
            (p.top, "--always-on-top"),
            (p.fullscreen, "--fullscreen"),
            (p.view_only, "--no-control"),
            (!p.view_only && p.awake, "--stay-awake"),
            (!p.view_only && p.screen_off, "--turn-screen-off"),
            (!p.view_only && p.touches, "--show-touches"),
            (!p.view_only && p.off_on_close, "--power-off-on-close"),
        ] {
            if enabled {
                cmd.arg(flag);
            }
        }
        if let Some(path) = file {
            let mut rec = std::ffi::OsString::from("--record=");
            rec.push(path);
            cmd.arg(rec);
        }
        Ok(cmd)
    }
}

pub struct Mirror {
    stop: Cancel,
    worker: Option<JoinHandle<Result<Option<PathBuf>, String>>>,
}
impl Mirror {
    pub fn start(tools: Tools, device: Device, prefs: Preferences, lock: Cancel, log: Log) -> Self {
        let stop = Cancel::default();
        let cancel = stop.clone();
        let worker = thread::spawn(move || {
            let rec = prefs.record.then(|| output("mkv")).transpose()?;
            let mut cmd = tools.mirror_command(&device, &prefs.normalized(), rec.as_deref())?;
            lock.check()?;
            cancel.check()?;
            let mut child = cmd.spawn().map_err(|e| format!("Could not start scrcpy. {e}"))?;
            let stdout = log.feed(child.stdout.take().unwrap());
            let stderr = log.feed(child.stderr.take().unwrap());
            let result = loop {
                match child.try_wait() {
                    Ok(Some(status)) => break status.success(),
                    Err(e) => {
                        process::close(&mut child);
                        return Err(e.to_string());
                    }
                    Ok(None) => {}
                }
                if lock.stopped() || cancel.stopped() {
                    process::close(&mut child);
                    break true;
                }
                thread::sleep(Duration::from_millis(50));
            };
            for _ in 0..20 {
                if stdout.is_finished() && stderr.is_finished() {
                    break;
                }
                thread::sleep(Duration::from_millis(10));
            }
            if !result {
                return Err(format!("scrcpy stopped. {}", log.error()));
            }
            if let Some(file) = &rec
                && !file.metadata().is_ok_and(|m| m.len() > 0)
            {
                return Err("scrcpy closed without saving a recording.".into());
            }
            Ok(rec)
        });
        Self { stop, worker: Some(worker) }
    }
    pub fn stop(&self) {
        self.stop.stop()
    }
    pub fn stopping(&self) -> bool {
        self.stop.stopped()
    }
    pub fn poll(&mut self) -> Option<Result<Option<PathBuf>, String>> {
        if !self.worker.as_ref()?.is_finished() {
            return None;
        }
        Some(self.worker.take()?.join().unwrap_or_else(|_| Err("The mirroring worker stopped unexpectedly.".into())))
    }
}
impl Drop for Mirror {
    fn drop(&mut self) {
        self.stop();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn view_only_excludes_control_flags() {
        let t = Tools { scrcpy: "scrcpy.exe".into(), adb: "adb.exe".into() };
        let mut d = super::super::parse_devices(b"List of devices attached\nabc device model:Pixel_8\n").unwrap().remove(0);
        let mut p = Preferences {
            audio: false,
            fullscreen: true,
            top: true,
            size: 0,
            screen_off: true,
            off_on_close: true,
            touches: true,
            view_only: true,
            ..Default::default()
        };
        let cmd = t.mirror_command(&d, &p, Some(Path::new("D:/my folder/movie.mkv"))).unwrap();
        let args: Vec<_> = cmd.get_args().map(|a| a.to_str().unwrap()).collect();
        assert_eq!(
            args,
            [
                "-s",
                "abc",
                "--window-title=Pixel 8",
                "--video-bit-rate=8M",
                "--max-fps=60",
                "--no-audio",
                "--always-on-top",
                "--fullscreen",
                "--no-control",
                "--record=D:/my folder/movie.mkv"
            ]
        );
        p.view_only = false;
        let cmd = t.mirror_command(&d, &p, None).unwrap();
        for flag in ["--stay-awake", "--turn-screen-off", "--show-touches", "--power-off-on-close"] {
            assert!(cmd.get_args().any(|a| a == flag))
        }
        d.state = "offline".into();
        assert!(t.mirror_command(&d, &p, None).is_err());
    }
    #[test]
    fn bounded_log_preserves_errors() {
        let log = Log::default();
        for i in 0..100 {
            log.push(i.to_string().as_bytes())
        }
        log.push(b"ERROR: phone disconnected");
        log.push(b"done");
        assert_eq!(log.error(), "ERROR: phone disconnected");
        assert_eq!(log.text().lines().count(), 60);
    }
}
