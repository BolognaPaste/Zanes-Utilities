//! Local movie catalog. Only regular files beneath a chosen folder can become videos.
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs, io,
    path::{Path, PathBuf},
    sync::LazyLock,
};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MediaSettings {
    pub folder: Option<PathBuf>,
    pub server: String,
    pub rows: bool,
    pub stop_after: bool,
}
impl MediaSettings {
    pub fn is_default(&self) -> bool {
        self == &Self::default()
    }
}

#[derive(Debug)]
pub struct Video {
    path: PathBuf,
    pub title: String,
    pub relative: String,
    pub size: u64,
    pub cover: Option<PathBuf>,
    pub logo: Option<PathBuf>,
}
impl Video {
    pub fn path(&self) -> &Path {
        &self.path
    }
    pub fn open_external(&self) -> Result<(), String> {
        if !regular(&self.path) {
            return Err("That video is no longer available. Refresh the folder.".into());
        }
        crate::library::launch::shell_open(self.path.as_os_str(), None)
    }
    pub fn matches(&self, query: &str) -> bool {
        query.is_empty() || self.relative.to_lowercase().contains(query) || self.title.to_lowercase().contains(query)
    }
}

fn regular(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_file() && !link(&m))
}
fn link(m: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        m.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        m.is_symlink()
    }
}
fn title(name: &str) -> String {
    static TAG: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"(?i)\b(2160p|1080p|720p|480p|4k|uhd|blu-?ray|brrip|bdrip|web-?dl|webrip|hdtv|dvdrip|x26[45]|h[ .]?26[45]|hevc|hdr10?|remux|proper|extended|unrated|imax)\b").unwrap()
    });
    let pretty = name.replace(['.', '_'], " ").split_whitespace().collect::<Vec<_>>().join(" ");
    let end = TAG.find(&pretty).filter(|m| m.start() > 0).map_or(pretty.len(), |m| m.start());
    let clean = pretty[..end].trim_end_matches([' ', '-', '[', '(']);
    if clean.is_empty() { name.into() } else { clean.into() }
}

#[derive(Default)]
pub struct Catalog {
    pub files: Vec<Video>,
    pub truncated: bool,
    pub skipped: usize,
}
const LIMIT: usize = 5000;
pub fn scan(root: &Path) -> io::Result<Catalog> {
    if !root.is_absolute() {
        return Err(io::Error::other("Choose an absolute folder path."));
    }
    let mut out = Catalog::default();
    let mut todo = vec![(root.to_owned(), 0)];
    while let Some((dir, depth)) = todo.pop() {
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(e) if depth == 0 => return Err(e),
            Err(_) => {
                out.skipped += 1;
                continue;
            }
        };
        let mut images = HashMap::new();
        let mut movies = vec![];
        for item in entries {
            let Ok(entry) = item else {
                out.skipped += 1;
                continue;
            };
            let Ok(meta) = entry.metadata() else { continue };
            if link(&meta) {
                continue;
            }
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().to_lowercase();
            if meta.is_dir() {
                if depth < 8
                    && !name.starts_with('.')
                    && !matches!(name.as_str(), "$recycle.bin" | "system volume information" | "node_modules")
                {
                    todo.push((path, depth + 1))
                }
            } else if meta.is_file() {
                match name.rsplit_once('.').map(|(_, ext)| ext) {
                    Some(
                        "mp4" | "m4v" | "mkv" | "webm" | "mov" | "avi" | "wmv" | "flv" | "mpg" | "mpeg" | "ts" | "m2ts" | "ogv" | "3gp",
                    ) => {
                        if movies.len() + out.files.len() >= LIMIT {
                            out.truncated = true;
                            break;
                        }
                        movies.push((path, meta.len()))
                    }
                    Some("jpg" | "jpeg" | "png" | "webp") => {
                        images.insert(name, path);
                    }
                    _ => {}
                }
            }
        }
        let single = movies.len() == 1;
        for (path, size) in movies {
            let base = path.file_stem().unwrap_or_default().to_string_lossy();
            let art = |names: &[&str], poster: bool| {
                let mut keys: Vec<_> = names.iter().map(|n| format!("{}-{n}", base.to_lowercase())).collect();
                if poster {
                    keys.push(base.to_lowercase())
                }
                if single {
                    keys.extend(names.iter().map(|n| n.to_string()))
                }
                keys.iter().find_map(|k| ["jpg", "jpeg", "png", "webp"].iter().find_map(|ext| images.get(&format!("{k}.{ext}")).cloned()))
            };
            let cover = art(&["landscape", "banner", "thumb", "fanart", "backdrop", "background"], false)
                .or_else(|| art(&["poster", "folder", "cover", "movie", "default"], true));
            let logo = art(&["clearlogo", "logo"], false);
            let relative = path.strip_prefix(root).unwrap_or(&path).to_string_lossy().into_owned();
            out.files.push(Video { title: title(&base), relative, size, cover, logo, path });
        }
        if out.truncated {
            break;
        }
    }
    out.files.sort_by_cached_key(|v| v.relative.to_lowercase());
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn movies_and_art() {
        let dir = std::env::temp_dir().join(format!("zu-media-{}", std::process::id()));
        for name in ["a", "b", ".cache", "node_modules", "1/2/3/4/5/6/7/8/9"] {
            fs::create_dir_all(dir.join(name)).unwrap()
        }
        for file in [
            "a/A.Movie.2024.1080p.MKV",
            "a/Poster.JPG",
            "a/logo.png",
            "b/Two.webm",
            "b/Three.mp4",
            "b/Two-banner.png",
            "b/cover.jpg",
            "b/bad.mp4.exe",
            ".cache/no.mp4",
            "node_modules/no.ts",
            "1/2/3/4/5/6/7/8/9/no.mov",
        ] {
            fs::write(dir.join(file), b"test").unwrap()
        }
        let c = scan(&dir).unwrap();
        assert_eq!(c.files.len(), 3);
        let first = &c.files[0];
        assert_eq!(first.title, "A Movie 2024");
        assert!(first.matches("a movie"));
        assert_eq!(first.cover.as_ref().unwrap(), &dir.join("a/Poster.JPG"));
        assert!(first.logo.is_some());
        assert!(c.files[1].cover.is_none());
        assert!(c.files[2].cover.as_ref().unwrap().ends_with("Two-banner.png"));
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn refuses_relative_roots() {
        assert!(scan(Path::new(".")).is_err())
    }
}
