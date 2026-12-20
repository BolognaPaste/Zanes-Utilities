use super::*;
use crate::{
    app::{TOOL_COUNT, native_tools},
    pages::fmhy::Fmhy,
};
use egui_kittest::{Harness, kittest::Queryable};
use zanes_utilities::protect::Protection;

#[test]
fn all_native_tools_have_unique_entries() {
    let tools: std::collections::HashSet<_> = native_tools().collect();
    assert_eq!(native_tools().count(), TOOL_COUNT);
    assert_eq!(tools.len(), TOOL_COUNT);
    assert!(tools.contains("App lock") && tools.contains("Settings"));
    assert!(!tools.contains("Home") && !tools.contains("Past scans"));
}

#[test]
fn direct_links_cover_the_settings_menu() {
    for (key, section) in ["appearance", "lock", "data", "fmhy", "blocker", "diagnostics"].into_iter().zip(Section::ALL) {
        assert_eq!(Section::from_key(key), Some(section));
    }
    assert_eq!(Section::from_key("unknown"), None);
}

#[test]
fn switching_sections_keeps_blocker_changes_and_shows_only_the_active_panel() {
    struct State {
        page: SettingsPage,
        lock: LockPage,
        fmhy: Fmhy,
        settings: Settings,
    }
    let dir = std::env::temp_dir().join(format!("zu-preferences-{}-{}", std::process::id(), chrono::Utc::now().timestamp_micros()));
    let path = dir.join("settings.json");
    let state = State {
        page: SettingsPage::new(Instant::now(), true),
        lock: LockPage::new(&dir, Protection::none()),
        fmhy: Fmhy::new(&dir),
        settings: Settings::load(&path),
    };
    let mut ui =
        Harness::builder().with_size([900., 710.]).with_context_setup(theme::install).with_accessibility_check(false).build_ui_state(
            |ui, state: &mut State| {
                state.page.show(ui, &mut state.lock, &mut state.fmhy, &mut state.settings);
            },
            state,
        );
    ui.run_steps(3);
    ui.get_by_label("Moving backdrop and effects");
    ui.get_by_label("FMHY shortcuts").click();
    ui.run_steps(3);
    ui.get_by_label("Save links");
    assert!(ui.query_by_label("Block ads and trackers").is_none());
    ui.get_by_label("Ad blocker").click();
    ui.run_steps(3);
    ui.get_by_label("Block ads and trackers").click();
    ui.run_steps(3);
    assert!(!ui.state().settings.fmhy.block);
    ui.get_by_label("FMHY shortcuts").click();
    ui.run_steps(3);
    ui.get_by_label("Save links").click();
    ui.run_steps(3);
    assert!(!Settings::load(&path).fmhy.block);
    ui.get_by_label("Diagnostics").click();
    ui.run_steps(3);
    ui.get_by_label("Copy report");
    assert!(ui.query_by_label("Save links").is_none());
    ui.get_by_label("App lock").click();
    ui.run_steps(3);
    ui.get_by_label("Turn on app lock");
    drop(ui);
    std::fs::remove_dir_all(dir).unwrap();
}
