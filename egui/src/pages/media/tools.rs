//! FFmpeg is only used for previews and optional audio conversion.
use eframe::egui::{self, ColorImage, TextureHandle};
use std::{
    io::{BufRead, BufReader},
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::mpsc::{Receiver, channel},
    time::Duration,
};
use zanes_utilities::media::Video;

fn ffmpeg() -> Option<Command> {
    let exe = std::env::current_exe().ok()?;
    let adjacent = exe.with_file_name("ffmpeg.exe");
    let dev = Path::new(env!("CARGO_MANIFEST_DIR")).join("../node_modules/ffmpeg-static/ffmpeg.exe");
    let path = if adjacent.is_file() {
        adjacent
    } else if exe.starts_with(Path::new(env!("CARGO_MANIFEST_DIR")).join("target")) && dev.is_file() {
        dev
    } else {
        return None;
    };
    let mut cmd = Command::new(path);
    cmd.creation_flags(0x08000000).args(["-nostdin", "-loglevel", "error", "-protocol_whitelist", "file,pipe", "-threads", "2"]);
    Some(cmd)
}
fn image(path: &Path, art: bool) -> Option<ColorImage> {
    if art
        && let Ok(reader) = image::ImageReader::open(path)
        && let Ok(pic) = reader.decode()
    {
        let small = pic.thumbnail(448, 252).into_rgba8();
        return Some(ColorImage::from_rgba_unmultiplied([small.width() as usize, small.height() as usize], small.as_raw()));
    }
    let mut cmd = ffmpeg()?;
    // Select from the first few scaled frames, including clips shorter than a seek interval.
    cmd.args([
        "-format_whitelist",
        "mov,mp4,m4a,3gp,3g2,mj2,matroska,webm,avi,asf,flv,mpeg,mpegts,ogg,image2,webp_pipe,png_pipe,jpeg_pipe",
    ]);
    let out = cmd
        .arg("-i")
        .arg(path)
        .args([
            "-frames:v",
            "1",
            "-vf",
            "scale=448:252:force_original_aspect_ratio=decrease,thumbnail=8,pad=448:252:(ow-iw)/2:(oh-ih)/2:color=black@0,format=rgba",
            "-f",
            "rawvideo",
            "pipe:1",
        ])
        .output()
        .ok()?;
    (out.stdout.len() == 448 * 252 * 4).then(|| ColorImage::from_rgba_unmultiplied([448, 252], &out.stdout))
}
type Pair<T> = (Option<T>, Option<T>);
#[derive(Default)]
pub struct Covers {
    cache: std::collections::HashMap<usize, Pair<TextureHandle>>,
    loading: Vec<(usize, Receiver<Pair<ColorImage>>)>,
}
impl Covers {
    pub fn poll(&mut self, ctx: &egui::Context) {
        self.loading.retain(|(id, rx)| {
            let pair = match rx.try_recv() {
                Ok(p) => p,
                Err(std::sync::mpsc::TryRecvError::Empty) => return true,
                Err(_) => (None, None),
            };
            let load = |img| ctx.load_texture("media cover", img, egui::TextureOptions::LINEAR);
            if self.cache.len() >= 96 {
                self.cache.clear()
            }
            self.cache.insert(*id, (pair.0.map(load), pair.1.map(load)));
            false
        });
    }
    pub fn busy(&self) -> bool {
        !self.loading.is_empty()
    }
    pub fn get(&mut self, ctx: &egui::Context, id: usize, video: &Video) -> Option<&Pair<TextureHandle>> {
        if !self.cache.contains_key(&id) && self.loading.len() < 2 && !self.loading.iter().any(|(i, _)| *i == id) {
            let (tx, rx) = channel();
            let (cover, logo, path) = (video.cover.clone(), video.logo.clone(), video.path().to_owned());
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                let pic = cover.and_then(|p| image(&p, true)).or_else(|| image(&path, false));
                let _ = tx.send((pic, logo.and_then(|p| image(&p, true))));
                ctx.request_repaint();
            });
            self.loading.push((id, rx));
        }
        self.cache.get(&id)
    }
}

pub struct Repair {
    child: Child,
    progress: Receiver<f64>,
    pub seconds: f64,
    pub path: PathBuf,
}
impl Repair {
    pub fn start(movie: &Path, dir: &Path) -> Result<Self, String> {
        let mut cmd = ffmpeg().ok_or("Put ffmpeg.exe beside Zane's Utilities to convert audio.")?;
        let dir = dir.join("video-audio-fixed");
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let path = dir.join(format!("{:016x}.mp4", getrandom::u64().map_err(|e| e.to_string())?));
        let mut child = cmd
            .args(["-format_whitelist", "mov,mp4,m4a,3gp,3g2,mj2,matroska,webm,avi,asf,flv,mpeg,mpegts,ogg"])
            .arg("-i")
            .arg(movie)
            .args([
                "-n",
                "-map",
                "0:v:0",
                "-map",
                "0:a:0",
                "-c:v",
                "copy",
                "-c:a",
                "aac",
                "-b:a",
                "192k",
                "-ac",
                "2",
                "-sn",
                "-dn",
                "-movflags",
                "+faststart",
                "-progress",
                "pipe:1",
                "-nostats",
            ])
            .arg(&path)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| e.to_string())?;
        let pipe = child.stdout.take().unwrap();
        let (tx, progress) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(pipe).lines().map_while(Result::ok) {
                if let Some(t) = line.strip_prefix("out_time_us=").and_then(|v| v.parse::<f64>().ok()) {
                    let _ = tx.send(t / 1e6);
                }
            }
        });
        Ok(Self { child, path, progress, seconds: 0. })
    }
    pub fn poll(&mut self, ctx: &egui::Context) -> Option<bool> {
        if let Some(s) = self.progress.try_iter().last() {
            self.seconds = s
        }
        ctx.request_repaint_after(Duration::from_millis(150));
        match self.child.try_wait() {
            Ok(status) => status.map(|s| s.success()),
            Err(_) => Some(false),
        }
    }
}
impl Drop for Repair {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_file(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn repair_preserves_source_and_cleans_up() {
        let Some(mut gen_clip) = ffmpeg() else { return };
        let root = std::env::temp_dir().join(format!("zu-audio-{}", getrandom::u64().unwrap()));
        std::fs::create_dir(&root).unwrap();
        let src = root.join("source.mkv");
        assert!(
            gen_clip
                .args([
                    "-f",
                    "lavfi",
                    "-i",
                    "testsrc2=size=160x90",
                    "-f",
                    "lavfi",
                    "-i",
                    "anullsrc=r=48000:cl=stereo",
                    "-t",
                    "0.08",
                    "-c:v",
                    "libx264",
                    "-c:a",
                    "ac3"
                ])
                .arg(&src)
                .status()
                .unwrap()
                .success()
        );
        let original = std::fs::read(&src).unwrap();
        let mut job = Repair::start(&src, &root).unwrap();
        let out = job.path.clone();
        assert!(job.child.wait().unwrap().success());
        assert!(image(&out, false).is_some());
        assert!(std::fs::read(&out).unwrap().windows(4).any(|b| b == b"mp4a"));
        drop(job);
        assert!(!out.exists());
        let cancelled = Repair::start(&src, &root).unwrap();
        let partial = cancelled.path.clone();
        drop(cancelled);
        assert!(!partial.exists());
        assert_eq!(std::fs::read(&src).unwrap(), original);
        std::fs::remove_dir_all(root).unwrap();
    }
}
