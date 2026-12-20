//! Optimizer game list and original Unreal settings. Keep undo records even after removing a game.
use super::{GameCfg, Optimizer, ini, is_exe_path};
use crate::store;
use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Library {
    games: Vec<String>,
    bak: BTreeMap<String, Original>,
}
#[derive(Serialize, Deserialize)]
struct Original {
    file: PathBuf,
    copy: PathBuf,
}

#[derive(Default, Debug)]
pub struct Games {
    pub games: Vec<Game>,
    pub has_backup: bool,
}
#[derive(Debug)]
pub struct Game {
    pub path: String,
    pub exists: bool,
    pub files: usize,
    pub applied: bool,
}

fn id(file: &Path) -> String {
    store::hex(&Sha1::digest(file.to_string_lossy().to_lowercase().as_bytes()))
}

fn create(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut f = fs::File::create_new(path)?;
    if let Err(e) = f.write_all(bytes).and_then(|_| f.sync_all()) {
        drop(f);
        let _ = fs::remove_file(path);
        return Err(e);
    }
    Ok(())
}

// Never truncate the old file or follow a pre-existing temporary file.
fn replace(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let tmp = path.with_extension(format!("{}.tmp", store::random_hex(12)?));
    create(&tmp, bytes)?;
    if let Err(e) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(())
}

impl Optimizer {
    fn library(&self) -> Result<Library, String> {
        let mut data: Library = self.load(&self.games_path())?;
        data.games.retain(|p| is_exe_path(p) && !p.contains('\0'));
        Ok(data)
    }
    pub fn games(&self) -> Result<Games, String> {
        let data = self.library()?;
        let root = self.system().local_app_data();
        let games = data
            .games
            .into_iter()
            .map(|path| {
                let exe = Path::new(&path);
                let files = root.as_ref().map(|r| ini::files(r, exe)).unwrap_or_default();
                Game { exists: exe.is_file(), files: files.len(), applied: files.iter().any(|f| data.bak.contains_key(&id(f))), path }
            })
            .collect();
        Ok(Games { games, has_backup: !data.bak.is_empty() })
    }

    pub fn add_games(&self, paths: &[String]) -> Result<(), String> {
        self.writable()?;
        let mut data = self.library()?;
        let before = data.games.len();
        for p in paths {
            if data.games.len() >= 100 {
                break;
            }
            if is_exe_path(p) && Path::new(p).is_file() && !data.games.iter().any(|g| g.to_lowercase() == p.to_lowercase()) {
                data.games.push(p.clone());
            }
        }
        if before == data.games.len() {
            return Err("No new game executables found. The list holds up to 100 games.".into());
        }
        self.save(&self.games_path(), &data)
    }
    pub fn remove_game(&self, path: &str) -> Result<(), String> {
        self.writable()?;
        let mut data = self.library()?;
        data.games.retain(|p| p.to_lowercase() != path.to_lowercase());
        self.save(&self.games_path(), &data)
    }

    fn checked_copy(&self, key: &str, entry: &Original) -> Result<Vec<u8>, String> {
        if id(&entry.file) != key {
            return Err("Original backup missing or invalid".into());
        }
        let original = self.games_dir().join(format!("{key}.bak"));
        if self.protection().is_database() {
            return self.protection().read(&original).map_err(|e| e.to_string());
        }
        if entry.copy != original || !fs::symlink_metadata(&entry.copy).is_ok_and(|m| m.is_file() && !m.is_symlink()) {
            return Err("Original backup missing or invalid".into());
        }
        fs::read(&entry.copy).map_err(|e| e.to_string())
    }

    fn apply_file(&self, data: &mut Library, file: &Path, cfg: GameCfg) -> Result<(), String> {
        let text = fs::read_to_string(file).map_err(|e| e.to_string())?;
        if text.contains('\0') {
            return Err("Unsupported text encoding".into());
        }
        let key = id(file);
        if let Some(entry) = data.bak.get(&key) {
            self.checked_copy(&key, entry)?;
        } else {
            let copy = self.games_dir().join(format!("{key}.bak"));
            if self.protection().is_database() {
                self.protection().create_record(&copy, text.as_bytes())
            } else {
                create(&copy, text.as_bytes())
            }
            .map_err(|e| e.to_string())?;
            data.bak.insert(key.clone(), Original { file: file.to_owned(), copy: copy.clone() });
            if let Err(e) = self.save(&self.games_path(), data) {
                data.bak.remove(&key);
                let _ = self.protection().remove(&copy);
                return Err(e);
            }
        }
        replace(file, ini::edit(&text, cfg).as_bytes()).map_err(|e| e.to_string())
    }

    pub fn apply_games(&self, cfg: GameCfg, gpu: bool) -> Result<String, String> {
        self.writable()?;
        let mut data = self.library()?;
        if data.games.is_empty() {
            return Err("Add some games first.".into());
        }
        let root = self.system().local_app_data().ok_or("Local AppData is unavailable.")?;
        fs::create_dir_all(self.games_dir()).map_err(|e| e.to_string())?;
        let mut updated = 0;
        let mut unsupported = 0;
        let mut errors = Vec::new();
        for path in data.games.clone() {
            let exe = Path::new(&path);
            if !exe.is_file() {
                errors.push(format!("{path} was not found."));
                continue;
            }
            let files = ini::files(&root, exe);
            if files.is_empty() {
                unsupported += 1;
            }
            let mut done = false;
            for file in files {
                match self.apply_file(&mut data, &file, cfg) {
                    Ok(()) => done = true,
                    Err(e) => errors.push(format!("{} — {e}", file.display())),
                }
            }
            if done {
                updated += 1;
            }
            if gpu && let Err(e) = self.set_gpu(std::slice::from_ref(&path)) {
                errors.push(format!("{path} — {e}"));
            }
        }
        let summary = format!("{updated} updated, {unsupported} without supported settings.");
        if errors.is_empty() { Ok(summary) } else { Err(format!("{summary} {}", errors.join(" "))) }
    }

    pub fn undo_games(&self) -> Result<(), String> {
        self.writable()?;
        let root = self.system().local_app_data().ok_or("Local AppData is unavailable.")?;
        let mut data = self.library()?;
        let mut restored = Vec::new();
        let mut failed = Vec::new();
        data.bak.retain(|key, entry| {
            if ini::target(&root, &entry.file)
                && let Ok(bytes) = self.checked_copy(key, entry)
                && replace(&entry.file, &bytes).is_ok()
            {
                restored.push(self.games_dir().join(format!("{key}.bak")));
                false
            } else {
                failed.push(entry.file.display().to_string());
                true
            }
        });
        self.save(&self.games_path(), &data)?;
        for copy in restored {
            self.protection().remove(&copy).map_err(|e| format!("Restored settings but could not remove {}. {e}", copy.display()))?;
        }
        if !failed.is_empty() {
            return Err(format!("Could not restore {}. Check the backup and close the game before retrying.", failed.join(", ")));
        }
        Ok(())
    }
}
