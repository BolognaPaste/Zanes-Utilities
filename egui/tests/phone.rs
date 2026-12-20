use std::{thread, time::Duration};
use zanes_utilities::phone::*;

struct Sandbox(std::path::PathBuf);
impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Use a disposable pair of executables. Never send a test command to an attached device.
#[test]
fn simulated_adb_and_scrcpy() {
    let dir = std::env::temp_dir().join(format!("zu-phone-{:016x}", getrandom::u64().unwrap()));
    std::fs::create_dir(&dir).unwrap();
    let _sandbox = Sandbox(dir.clone());
    let bin = dir.join("scrcpy");
    std::fs::create_dir(&bin).unwrap();
    let standin = bin.join("scrcpy.exe");
    assert!(
        std::process::Command::new("rustc")
            .args(["--edition=2024", "tests/fixtures/phone_tools.rs", "-o"])
            .arg(&standin)
            .status()
            .unwrap()
            .success()
    );
    std::fs::copy(&standin, bin.join("adb.exe")).unwrap();
    let t = Tools::find(&dir).unwrap();
    assert_eq!(t.path(), dir.join("scrcpy/scrcpy.exe"));
    let cancel = Cancel::default();
    assert_eq!(t.version(&cancel), "3.2");
    let list = t.devices(&[], &cancel).unwrap();
    assert_eq!(list.len(), 2);
    assert!(list[0].ready() && !list[1].ready());
    assert_eq!(list[0].name(), "Maker My Phone");
    assert_eq!(list[0].details(), "Android 15  ·  USB  ·  sample_1");
    assert_eq!(t.devices(&list, &cancel).unwrap(), list);
    for key in [Key::Home, Key::Notifications] {
        t.action(&list[0], Action::Key(key), &cancel).unwrap();
    }
    let file = dir.join("test app.apk");
    std::fs::write(&file, b"fake APK for mock only").unwrap();
    t.action(&list[0], Action::Install(file), &cancel).unwrap();
    let log = Log::default();
    let mut mirror = Mirror::start(t, list[0].clone(), Preferences::default(), cancel.clone(), log.clone());
    for _ in 0..100 {
        if log.text().contains("mock screen open") {
            break;
        }
        thread::sleep(Duration::from_millis(30))
    }
    assert!(log.text().contains("mock screen open"), "{}", log.text());
    cancel.stop();
    for _ in 0..100 {
        if let Some(result) = mirror.poll() {
            result.unwrap();
            return;
        }
        thread::sleep(Duration::from_millis(50))
    }
    panic!("Mirror worker timeout")
}
