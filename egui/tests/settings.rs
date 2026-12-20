//! The saved look of the app: skin and animation.

use std::path::PathBuf;

use zanes_utilities::settings::{Appearance, Settings, Skin};

/// A settings file in a fresh temp folder that is removed when the guard drops.
struct TempSettings(PathBuf);

impl TempSettings {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("zu-settings-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        Self(dir)
    }

    fn file(&self) -> PathBuf {
        self.0.join("nested").join("settings.json")
    }
}

impl Drop for TempSettings {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn phone_settings_round_trip_and_invalid_values_are_reset() {
    let tmp = TempSettings::new("phone");
    let mut s = Settings::load(tmp.file());
    assert!(s.phone.is_default());
    s.phone.serial = "sample_1".into();
    s.phone.record = true;
    s.phone.size = 0;
    s.phone.rate = 16;
    s.phone.fps = 90;
    s.save();
    assert_eq!(Settings::load(tmp.file()).phone, s.phone);
    s.phone.serial = "--bad".into();
    s.phone.size = 22;
    s.phone.rate = 99;
    s.phone.fps = 0;
    s.save();
    let p = Settings::load(tmp.file()).phone;
    assert!(p.serial.is_empty() && p.record);
    assert_eq!((p.size, p.rate, p.fps), (1920, 8, 60));
}

#[test]
fn a_first_start_gets_the_animated_cyberdeck() {
    let tmp = TempSettings::new("default");
    let settings = Settings::load(tmp.file());
    assert_eq!(settings.appearance, Appearance { skin: Skin::Cyberdeck, animate: true });
    assert!(!tmp.file().exists(), "loading alone writes nothing");
}

#[test]
fn the_chosen_look_survives_a_restart() {
    let tmp = TempSettings::new("roundtrip");
    let mut settings = Settings::load(tmp.file());
    settings.appearance = Appearance { skin: Skin::Bridge, animate: false };
    settings.save();
    assert!(!settings.save_failed);
    assert_eq!(Settings::load(tmp.file()).appearance, Appearance { skin: Skin::Bridge, animate: false });
    assert_eq!(std::fs::read_to_string(tmp.file()).unwrap(), r#"{"skin":"bridge","animate":false}"#);
}

#[test]
fn a_damaged_or_partial_file_falls_back_to_the_defaults() {
    let tmp = TempSettings::new("damaged");
    std::fs::create_dir_all(tmp.file().parent().unwrap()).unwrap();
    std::fs::write(tmp.file(), b"{not json").unwrap();
    assert_eq!(Settings::load(tmp.file()).appearance, Appearance::default());
    // A file that only names the skin keeps animation on; unknown fields are ignored.
    std::fs::write(tmp.file(), br#"{"skin":"bridge","future":1}"#).unwrap();
    assert_eq!(Settings::load(tmp.file()).appearance, Appearance { skin: Skin::Bridge, animate: true });
    // An unknown skin name is not guessed at.
    std::fs::write(tmp.file(), br#"{"skin":"vaporwave"}"#).unwrap();
    assert_eq!(Settings::load(tmp.file()).appearance, Appearance::default());
}

#[test]
fn driver_preferences_and_last_scan_survive_restart() {
    use zanes_utilities::drivers::{Driver, Summary};
    let tmp = TempSettings::new("driver-scan");
    let mut s = Settings::load(tmp.file());
    assert!(s.drivers.startup && s.drivers.restore && !s.drivers.automatic);
    s.drivers.startup = false;
    s.drivers.last = Some(Summary::new(&vec![Driver { name: "Sample".into(), id: "not-saved".into(), ..Default::default() }; 5]));
    s.save();
    let saved = Settings::load(tmp.file());
    assert_eq!(s.drivers, saved.drivers);
    let summary = saved.drivers.last.unwrap();
    assert_eq!(summary.count, 5);
    assert_eq!(summary.names.len(), 3);
    assert!(!std::fs::read_to_string(tmp.file()).unwrap().contains("not-saved"));
}

#[test]
fn fmhy_shortcuts_and_blocker_roundtrip() {
    let tmp = TempSettings::new("fmhy");
    let mut settings = Settings::load(tmp.file());
    assert!(settings.fmhy.block);
    settings.fmhy.links[3].url = "example.org".into();
    settings.fmhy = settings.fmhy.normalized().unwrap();
    settings.fmhy.block = false;
    settings.save();
    let loaded = Settings::load(tmp.file());
    assert_eq!(loaded.fmhy, settings.fmhy);
    assert_eq!(loaded.fmhy.links[3].name, "example.org");
    assert!(loaded.fmhy.links[0].url.is_empty());
}

#[test]
fn local_media_and_jellyfin_survive_appearance_changes() {
    let tmp = TempSettings::new("media");
    let mut settings = Settings::load(tmp.file());
    assert!(settings.media.is_default());
    settings.media.folder = Some(tmp.0.join("Movies"));
    settings.media.server = "https://example.org/jellyfin".into();
    settings.media.rows = true;
    settings.media.stop_after = true;
    settings.save();
    let mut reopened = Settings::load(tmp.file());
    reopened.appearance.skin = Skin::Bridge;
    reopened.save();
    assert_eq!(Settings::load(tmp.file()).media, settings.media);
}

#[test]
fn skins_cycle_and_are_found_by_name() {
    assert_eq!(Skin::Cyberdeck.next(), Skin::Bridge);
    assert_eq!(Skin::Bridge.next(), Skin::Cyberdeck);
    for skin in Skin::ALL {
        assert_eq!(Skin::from_name(skin.name()), Some(skin));
        assert_eq!(Skin::from_name(&skin.name().to_uppercase()), Some(skin));
    }
    assert_eq!(Skin::from_name("nope"), None);
}
