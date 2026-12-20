use serde_json::{Value, json};
use std::process::Command;
use zanes_utilities::optimizer::{Goal, Specs, rating::analyze};

#[test]
fn compare_with_electron() {
    let out = Command::new("node").arg("tests/fixtures/optimizer-reference.js").output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let cases: Vec<(Specs, Value)> = serde_json::from_slice(&out.stdout).unwrap();
    assert!(cases.len() > 90);
    for (s, expected) in cases {
        let a = analyze(&s);
        assert_eq!(json!([a.tier, a.graphics, a.processor, a.memory]), expected["tiers"], "{s:?}");
        assert_eq!(a.cards[0].name, expected["best"], "{s:?}");
        for (idx, goal) in Goal::ALL.into_iter().enumerate() {
            let plan = a.recommend(goal);
            let reference = &expected["plans"][idx];
            assert_eq!(json!(plan.rows), reference["rows"], "{s:?}, {goal:?}");
            let c = plan.cfg;
            let cfg = &reference["cfg"];
            assert_eq!(Some(c.scale), cfg["scale"].as_f64());
            assert_eq!(Some(c.fps), cfg["fps"].as_f64());
            for (key, value) in [("shadow", c.shadow), ("aa", c.aa), ("fx", c.fx), ("tex", c.tex)] {
                assert_eq!(Some(value), cfg["q"][key].as_f64(), "{s:?}, {goal:?}, {key}");
            }
        }
    }
}

use std::{fs, path::PathBuf, sync::Arc};
use zanes_utilities::{
    optimizer::{GameCfg, HIGH, Optimizer, ReadOnly, System, fake::FakeSystem, ini},
    protect::Protection,
};
const BALANCED: &str = "381b4222-f694-41f0-9685-ff5bb260df2e";
const ORIGINAL: &str = "\u{feff}; user settings\r\n[ScalabilityGroups]\r\nsg.ShadowQuality=4\r\n[Other]\r\nCustom=keep\r\n";
struct TestPc {
    dir: PathBuf,
    sys: Arc<FakeSystem>,
    opt: Optimizer,
}
impl TestPc {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("zu-opt-{}-{tag}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let sys = Arc::new(FakeSystem { local: Some(dir.join("local")), ..Default::default() });
        sys.set_active_scheme(BALANCED);
        let opt = Optimizer::new(dir.join("data"), Protection::none(), sys.clone());
        Self { dir, sys, opt }
    }
    fn game(&self) -> (String, PathBuf) {
        let exe = self.dir.join(r"Steam\Sample\Binaries\Win64\Sample-Win64-Shipping.exe");
        fs::create_dir_all(exe.parent().unwrap()).unwrap();
        fs::write(&exe, b"").unwrap();
        let file = self.dir.join(r"local\Sample\Saved\Config\WindowsNoEditor\GameUserSettings.ini");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, ORIGINAL).unwrap();
        (exe.to_str().unwrap().into(), file)
    }
}
impl Drop for TestPc {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn tweaks_preserve_absent_values_and_first_backup() {
    let pc = TestPc::new("tweaks");
    pc.sys.set_dword(r"Software\Microsoft\GameBar", "AllowAutoGameMode", 0);
    let before = pc.sys.registry.lock().unwrap().clone();
    assert_eq!(pc.opt.state().unwrap().enabled, [false, false, false]);
    pc.opt.apply_tweaks([true; 3]).unwrap();
    pc.opt.apply_tweaks([true; 3]).unwrap();
    assert_eq!(pc.opt.state().unwrap().enabled, [true; 3]);
    let b: Value = serde_json::from_slice(&fs::read(pc.opt.backup_path()).unwrap()).unwrap();
    assert_eq!(b["power"], BALANCED);
    assert_eq!(b["regs"][r"HKCU\Software\Microsoft\GameBar|AllowAutoGameMode"], 0);
    *pc.sys.fail.lock().unwrap() = Some("GameDVR_Enabled".into());
    assert!(pc.opt.undo_tweaks().is_err());
    assert!(pc.opt.state().unwrap().has_backup);
    *pc.sys.fail.lock().unwrap() = None;
    pc.opt.undo_tweaks().unwrap();
    assert!(!pc.opt.state().unwrap().has_backup);
    assert_eq!(*pc.sys.registry.lock().unwrap(), before);
    assert_eq!(pc.sys.active_scheme().guid, BALANCED);
}
#[test]
fn failed_backup_prevents_writes_and_duplicate_plan_can_be_undone() {
    let pc = TestPc::new("power");
    fs::create_dir_all(pc.opt.backup_path()).unwrap();
    assert!(pc.opt.apply_tweaks([true; 3]).is_err());
    assert!(pc.sys.registry.lock().unwrap().is_empty());
    assert_eq!(pc.sys.active_scheme().guid, BALANCED);
    fs::remove_dir(pc.opt.backup_path()).unwrap();
    *pc.sys.fail.lock().unwrap() = Some(HIGH.into());
    pc.opt.apply_tweaks([false, false, true]).unwrap();
    assert!(pc.opt.state().unwrap().enabled[2]);
    pc.opt.undo_tweaks().unwrap();
    assert_eq!(pc.sys.active_scheme().guid, BALANCED);
}
#[test]
fn gpu_preferences_and_read_only_guard() {
    let pc = TestPc::new("gpu");
    let (game, file) = pc.game();
    let paths = [game.clone(), r"C:\bad.txt".into()];
    pc.opt.add_games(&paths).unwrap();
    pc.opt.set_gpu(&paths).unwrap();
    assert_eq!(pc.opt.state().unwrap().gpu, [(game.clone(), 2)]);
    let ro = Optimizer::new(pc.opt.dir(), Protection::none(), Arc::new(ReadOnly(pc.sys.clone())));
    assert!(ro.remove_gpu(&game).is_err());
    assert!(ro.apply_tweaks([true; 3]).is_err());
    assert!(ro.apply_games(GameCfg::default(), true).is_err());
    assert!(ro.remove_game(&game).is_err());
    assert_eq!(fs::read_to_string(file).unwrap(), ORIGINAL);
    pc.opt.remove_gpu(&game).unwrap();
    assert!(pc.opt.state().unwrap().gpu.is_empty());
}
#[test]
fn reapply_and_remove_still_restore_the_first_original() {
    let pc = TestPc::new("games");
    let (game, file) = pc.game();
    pc.opt.add_games(&[game.clone(), game.to_uppercase()]).unwrap();
    let view = pc.opt.games().unwrap();
    assert_eq!(view.games.len(), 1);
    assert_eq!(view.games[0].files, 1);
    pc.opt.apply_games(GameCfg { fps: 144., ..Default::default() }, true).unwrap();
    let result = fs::read_to_string(&file).unwrap();
    assert!(result.contains("FrameRateLimit=144.000000\r\n"));
    assert!(result.contains("Custom=keep\r\n"));
    assert!(pc.opt.games().unwrap().games[0].applied);
    pc.opt.apply_games(GameCfg::default(), false).unwrap();
    pc.opt.remove_game(&game).unwrap();
    assert!(pc.opt.games().unwrap().has_backup);
    let reopened = Optimizer::new(pc.opt.dir(), Protection::none(), pc.sys.clone());
    fs::remove_file(&file).unwrap();
    reopened.undo_games().unwrap();
    assert_eq!(fs::read_to_string(file).unwrap(), ORIGINAL);
    assert!(!pc.opt.games().unwrap().has_backup);
    assert_eq!(pc.opt.state().unwrap().gpu, [(game, 2)]);
}
#[test]
fn malformed_settings_and_missing_backups_never_overwrite_the_game() {
    let pc = TestPc::new("invalid");
    let (game, file) = pc.game();
    pc.opt.add_games(&[game]).unwrap();
    fs::write(&file, b"x\0x").unwrap();
    assert!(pc.opt.apply_games(GameCfg::default(), false).is_err());
    assert_eq!(fs::read(&file).unwrap(), b"x\0x");
    fs::write(&file, ORIGINAL).unwrap();
    pc.opt.apply_games(GameCfg::default(), false).unwrap();
    let copy = fs::read_dir(pc.opt.games_dir()).unwrap().next().unwrap().unwrap().path();
    fs::remove_file(copy).unwrap();
    assert!(pc.opt.undo_games().is_err());
    assert!(pc.opt.games().unwrap().has_backup);
    assert!(pc.opt.apply_games(GameCfg::default(), false).is_err());
}

#[test]
fn ini_output_matches_electron() {
    let script = r#"const {ueEdit}=require('../optimizer-ipc')._test;
 const inputs=['','[Other]\nKey=value','[SCALABILITYGROUPS]\r\n sg.shadowQuality =3\r\n[Other]\r\nsg.TextureQuality=2\r\n','[/Script/Engine.GameUserSettings]\nFrameRateLimit=0\n'];
 console.log(JSON.stringify(inputs.map(s=>[s,ueEdit(s,{scale:77,fps:90,q:{aa:1,fx:2,tex:3,shadow:4}})])))"#;
    let out = Command::new("node").args(["-e", script]).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let cases: Vec<(String, String)> = serde_json::from_slice(&out.stdout).unwrap();
    for (input, expected) in cases {
        let cfg = GameCfg { scale: 77., fps: 90., aa: 1., fx: 2., tex: 3., shadow: 4. };
        assert_eq!(ini::edit(&input, cfg), expected);
        assert_eq!(ini::edit(&expected, cfg), expected);
    }
}
