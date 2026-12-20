//! File dialogs that do not freeze the window.
//!
//! A Windows file dialog blocks the thread that opens it until it closes. Opened on the UI thread, it would stop the
//! window from being drawn, so the app lock could engage without its lock screen ever covering the page, and the
//! dialog's answer would then be acted on as if nothing had happened. Here each dialog runs on its own thread, owned
//! by the main window so it still behaves as modal there, and the window keeps drawing. Locking the app cancels every
//! open dialog's answer: whatever is picked after that is thrown away.

use std::num::NonZeroIsize;
use std::path::PathBuf;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError, channel};

use eframe::egui;
use raw_window_handle::{DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, RawWindowHandle, Win32WindowHandle, WindowHandle};

/// The main window's handle (`HWND`), or 0 before the first frame.
static OWNER: AtomicIsize = AtomicIsize::new(0);

/// Remembers the main window, so dialogs opened from now on belong to it. Called every frame.
pub fn set_owner(window: &impl HasWindowHandle) {
    if let Ok(handle) = window.window_handle()
        && let RawWindowHandle::Win32(win32) = handle.as_raw()
    {
        OWNER.store(win32.hwnd.get(), Ordering::Relaxed);
    }
}

/// Where the window keeps its count of locks: bumped by `cancel_all`, so a dialog opened before the bump has its
/// answer ignored. It lives in the window's egui context, so separate windows (and tests) do not affect each other.
fn epoch_id() -> egui::Id {
    egui::Id::unique("zu-dialog-epoch")
}

fn epoch(ctx: &egui::Context) -> u64 {
    ctx.data(|data| data.get_temp(epoch_id())).unwrap_or(0)
}

/// Throws away the answer of every dialog this window has open now. Called when the app locks.
pub fn cancel_all(ctx: &egui::Context) {
    ctx.data_mut(|data| *data.get_temp_mut_or_default::<u64>(epoch_id()) += 1);
}

/// The main window, as a parent the dialog library accepts.
struct Owner(NonZeroIsize);

impl HasWindowHandle for Owner {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        // SAFETY: the handle is the app's own main window, which outlives every dialog (closing the window ends
        // the process). Windows checks a stale handle anyway and the dialog then opens without an owner.
        Ok(unsafe { WindowHandle::borrow_raw(RawWindowHandle::Win32(Win32WindowHandle::new(self.0))) })
    }
}

impl HasDisplayHandle for Owner {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        Ok(DisplayHandle::windows())
    }
}

/// A dialog that is open, or has just closed.
pub struct Pending<T> {
    answer: Receiver<Option<T>>,
    ctx: egui::Context,
    epoch: u64,
}

impl<T: Send + 'static> Pending<T> {
    /// Opens a dialog on its own thread. `show` gets a dialog that already belongs to the main window, adds its
    /// title and filters, and shows it; it returns `None` when the dialog was cancelled.
    pub fn open(ctx: &egui::Context, show: impl FnOnce(rfd::FileDialog) -> Option<T> + Send + 'static) -> Self {
        let (send, answer) = channel();
        let (repaint, owner) = (ctx.clone(), OWNER.load(Ordering::Relaxed));
        std::thread::spawn(move || {
            let mut dialog = rfd::FileDialog::new();
            if let Some(owner) = NonZeroIsize::new(owner) {
                dialog = dialog.set_parent(&Owner(owner));
            }
            let _ = send.send(show(dialog));
            repaint.request_repaint();
        });
        Self { answer, ctx: ctx.clone(), epoch: epoch(ctx) }
    }

    /// `None` while the dialog is open. Once it has closed: `Some(Some(answer))`, or `Some(None)` when it was
    /// cancelled, failed, or the app locked while it was open.
    pub fn poll(&self) -> Option<Option<T>> {
        if self.epoch != epoch(&self.ctx) {
            return Some(None);
        }
        match self.answer.try_recv() {
            Ok(answer) => Some(answer),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(None),
        }
    }
}

/// The usual answer: the picked files or folders.
pub type Paths = Pending<Vec<PathBuf>>;

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    fn wait<T: Send + 'static>(pending: &Pending<T>) -> Option<T> {
        let started = Instant::now();
        loop {
            if let Some(answer) = pending.poll() {
                return answer;
            }
            assert!(started.elapsed() < Duration::from_secs(5), "the dialog thread never answered");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn an_answer_comes_back_unless_the_app_locked_first() {
        let ctx = egui::Context::default();
        // Stand-ins for a real dialog: they answer without showing anything.
        let picked = Pending::open(&ctx, |_| Some(vec![PathBuf::from("a.txt")]));
        assert_eq!(wait(&picked), Some(vec![PathBuf::from("a.txt")]));
        let cancelled: Paths = Pending::open(&ctx, |_| None);
        assert_eq!(wait(&cancelled), None);

        // The app locks while the dialog is open: whatever is picked afterwards is thrown away.
        let (release, gate) = channel::<()>();
        let late = Pending::open(&ctx, move |_| {
            gate.recv().ok();
            Some(vec![PathBuf::from("picked by someone else")])
        });
        assert_eq!(late.poll(), None, "still open");
        cancel_all(&ctx);
        release.send(()).unwrap();
        assert_eq!(wait(&late), None);

        // Dialogs opened after the lock work normally again.
        let after = Pending::open(&ctx, |_| Some(vec![PathBuf::from("b.txt")]));
        assert_eq!(wait(&after), Some(vec![PathBuf::from("b.txt")]));

        // A dialog thread that dies counts as cancelled.
        let broken: Paths = Pending::open(&ctx, |_| panic!("the dialog failed"));
        assert_eq!(wait(&broken), None);
    }
}
