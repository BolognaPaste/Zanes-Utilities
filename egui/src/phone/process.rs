//! Small synchronous helpers for the Phone Link worker threads.
use std::{
    io::Read,
    os::windows::process::CommandExt,
    path::Path,
    process::{Child, Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{Foundation::HWND, System::Threading::CREATE_NO_WINDOW, UI::WindowsAndMessaging::*};

#[derive(Clone, Default)]
pub struct Cancel(Arc<AtomicBool>);
impl Cancel {
    pub fn stop(&self) {
        self.0.store(true, Ordering::Release);
    }
    pub fn stopped(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
    pub fn check(&self) -> Result<(), String> {
        if self.stopped() { Err("Cancelled.".into()) } else { Ok(()) }
    }
}

pub(super) fn command(bin: &Path) -> Command {
    let mut c = Command::new(bin);
    c.creation_flags(CREATE_NO_WINDOW).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    c
}

fn drain(pipe: impl Read + Send + 'static, limit: usize) -> mpsc::Receiver<Result<Vec<u8>, String>> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut buf = Vec::new();
        let result = pipe
            .take(limit as u64 + 1)
            .read_to_end(&mut buf)
            .map_err(|e| e.to_string())
            .and_then(|n| if n > limit { Err("Phone Link received too much data.".into()) } else { Ok(buf) });
        let _ = tx.send(result);
    });
    rx
}

pub(super) fn message(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).lines().rev().map(str::trim).find(|s| !s.is_empty()).unwrap_or("").chars().take(320).collect()
}

pub(super) fn run(cmd: &mut Command, seconds: u64, limit: usize, cancel: &Cancel) -> Result<Vec<u8>, String> {
    cancel.check()?;
    let mut child = cmd.spawn().map_err(|e| format!("Could not start {}. {e}", cmd.get_program().to_string_lossy()))?;
    let stdout = drain(child.stdout.take().unwrap(), limit);
    let stderr = drain(child.stderr.take().unwrap(), 64 * 1024);
    let begin = Instant::now();
    let status = loop {
        let timeout = begin.elapsed() >= Duration::from_secs(seconds);
        if timeout || cancel.stopped() {
            let _ = child.kill();
            let _ = child.wait();
            cancel.check()?;
            return Err("The command timed out. Check the phone for a confirmation prompt.".into());
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => thread::sleep(Duration::from_millis(25)),
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(e.to_string());
            }
        }
    };
    // A background adb server can outlive its client. Never wait indefinitely for inherited handles.
    let out = stdout.recv_timeout(Duration::from_secs(2)).map_err(|_| "Could not read the phone response.")??;
    if !status.success() {
        let err = stderr.recv_timeout(Duration::from_secs(1)).ok().and_then(Result::ok).unwrap_or_default();
        return Err([message(&err), message(&out)]
            .into_iter()
            .find(|s| !s.is_empty())
            .unwrap_or_else(|| format!("Command failed ({status}).")));
    }
    Ok(out)
}

unsafe extern "system" fn close_window(window: HWND, pid: isize) -> i32 {
    let mut owner = 0;
    // SAFETY: EnumWindows supplied the HWND. Only post to our live child's windows.
    unsafe {
        GetWindowThreadProcessId(window, &mut owner);
        if owner == pid as u32 {
            PostMessageW(window, WM_CLOSE, 0, 0);
        }
    }
    1
}

/// Ask SDL to finish writing the recording first. Bound the wait on lock and shutdown.
pub(super) fn close(child: &mut Child) {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(3) {
        if matches!(child.try_wait(), Ok(Some(_))) {
            return;
        }
        // SAFETY: the callback receives only a process ID and does not retain any pointers.
        unsafe {
            EnumWindows(Some(close_window), child.id() as isize);
        }
        thread::sleep(Duration::from_millis(100));
    }
    let _ = child.kill();
    let _ = child.wait();
}
