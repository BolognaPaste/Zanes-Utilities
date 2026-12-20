//! SFTP operations use a separate channel on the authenticated transport. Remote names are always treated as data.
use super::{Client, Event, Result};
use russh_sftp::{client::SftpSession, protocol::OpenFlags};
use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use tokio::{
    fs,
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    sync::{mpsc, oneshot},
};

pub struct Entry {
    pub name: String,
    pub directory: bool,
    pub link: bool,
    pub size: u64,
    pub modified: Option<u32>,
}
pub struct Listing {
    pub path: String,
    pub entries: Vec<Entry>,
    pub message: String,
}
pub enum Op {
    List,
    Create(String),
    Rename(String, String),
    Remove(Vec<String>),
    Upload(Vec<PathBuf>, bool),
    Download(Vec<String>, PathBuf),
}
pub struct Request {
    pub dir: String,
    pub op: Op,
    pub cancel: oneshot::Receiver<()>,
}
pub fn valid_name(s: &str) -> bool {
    !matches!(s, "" | "." | "..") && !s.contains(['/', '\0'])
}
pub fn join(dir: &str, name: &str) -> String {
    format!("{}/{}", dir.trim_end_matches('/'), name)
}
fn child(dir: &str, name: &str) -> Result<String> {
    if !valid_name(name) {
        return Err("Enter a single file or folder name.".into());
    }
    Ok(join(dir, name))
}
fn safe_name(s: &str) -> String {
    let clean: String = s
        .chars()
        .map(|c| if c.is_control() || r#"<>:"/\|?*"#.contains(c) { '_' } else { c })
        .scan(0, |len, c| {
            *len += c.len_utf16();
            (*len <= 200).then_some(c)
        })
        .collect();
    let clean = clean.trim_end_matches(['.', ' ']);
    let stem = clean.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
        || ["COM", "LPT"]
            .iter()
            .any(|prefix| stem.strip_prefix(prefix).is_some_and(|n| n.chars().count() == 1 && "123456789¹²³".contains(n)));
    if clean.is_empty() || reserved { format!("_{clean}") } else { clean.into() }
}
fn numbered(base: &Path, n: u32) -> PathBuf {
    if n == 0 {
        return base.to_owned();
    }
    let stem = base.file_stem().unwrap_or_default().to_string_lossy();
    let ext = base.extension().map(|s| format!(".{}", s.to_string_lossy())).unwrap_or_default();
    base.with_file_name(format!("{stem} ({n}){ext}"))
}
fn check_limit(count: usize, depth: usize) -> Result<()> {
    if count > 50000 || depth > 40 {
        return Err("Transfer exceeds the limit of 50,000 items or 40 nested folders.".into());
    }
    Ok(())
}
pub(super) async fn serve(client: &Client, mut requests: mpsc::Receiver<Request>, tx: &mpsc::Sender<Event>) {
    while let Some(mut req) = requests.recv().await {
        let mut partial = None;
        let open = async {
            let ch = client.channel_open_session().await?;
            ch.request_subsystem(true, "sftp").await?;
            let s = SftpSession::new(ch.into_stream()).await?;
            s.set_timeout(30);
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(s)
        };
        let result = tokio::select! {
            _=&mut req.cancel=>Err("Cancelled.".into()),
            res=tokio::time::timeout(Duration::from_secs(20),open)=>match res{
                Ok(Ok(s))=>{
                    let result=tokio::select!{
                        _=&mut req.cancel=>Err("Cancelled. Completed files were kept.".into()),
                        result=operate(&s,&req.dir,req.op,tx,&mut partial)=>result.map_err(|e|e.to_string()),
                    };
                    if let Some(path)=partial{let _=s.remove_file(path).await;}
                    let _=s.close().await;
                    result
                }
                Ok(Err(e))=>Err(format!("SFTP unavailable. {e}")),
                Err(_)=>Err("The server did not open SFTP in time.".into())
            }
        };
        if tx.send(Event::Files(result)).await.is_err() {
            break;
        }
    }
}
async fn operate(s: &SftpSession, dir: &str, op: Op, tx: &mpsc::Sender<Event>, partial: &mut Option<String>) -> Result<Listing> {
    let path = s.canonicalize(if dir.is_empty() { "." } else { dir }).await?;
    let mut message = String::new();
    let mut progress = Progress { tx, bytes: 0, files: 0, skipped: 0, last: Instant::now() };
    match op {
        Op::List => {}
        Op::Create(name) => {
            s.create_dir(child(&path, &name)?).await?;
            message = "Folder created.".into()
        }
        Op::Rename(old, new) => {
            s.rename(child(&path, &old)?, child(&path, &new)?).await?;
            message = "Renamed.".into()
        }
        Op::Remove(names) => {
            let mut removed = 0;
            let mut failed = 0;
            for name in names {
                let file = child(&path, &name)?;
                let res = match s.symlink_metadata(&file).await {
                    Ok(m) if m.is_dir() => s.remove_dir(file).await,
                    Ok(_) => s.remove_file(file).await,
                    Err(e) => Err(e),
                };
                if res.is_ok() { removed += 1 } else { failed += 1 }
            }
            message = format!("{removed} removed, {failed} failed. Only empty folders can be removed.");
        }
        Op::Download(names, root) => {
            download(s, &path, names, root, &mut progress).await?;
            message = progress.summary("Downloaded");
        }
        Op::Upload(paths, replace) => {
            upload(s, &path, paths, replace, &mut progress, partial).await?;
            message = progress.summary("Uploaded");
        }
    }
    let mut entries = Vec::new();
    for e in s.read_dir(&path).await? {
        let name = e.file_name();
        if !valid_name(&name) {
            continue;
        }
        if entries.len() == 5000 {
            message.push_str(" Showing the first 5,000 items.");
            break;
        }
        let m = e.metadata();
        entries.push(Entry { name, directory: m.is_dir(), link: m.is_symlink(), size: m.len(), modified: m.mtime });
    }
    entries.sort_by_cached_key(|e| (!e.directory, e.name.to_lowercase()));
    Ok(Listing { path, entries, message })
}
struct Progress<'a> {
    tx: &'a mpsc::Sender<Event>,
    bytes: u64,
    files: u32,
    skipped: u32,
    last: Instant,
}
impl Progress<'_> {
    fn summary(&self, verb: &str) -> String {
        format!("{verb} {} files ({}), {} skipped.", self.files, crate::shred::size_text(self.bytes), self.skipped)
    }
    async fn copy(&mut self, name: &str, mut from: impl AsyncRead + Unpin, mut to: impl AsyncWrite + Unpin) -> Result<()> {
        let mut buf = vec![0; 65536];
        loop {
            let n = from.read(&mut buf).await?;
            if n == 0 {
                break;
            }
            to.write_all(&buf[..n]).await?;
            self.bytes += n as u64;
            if self.last.elapsed() >= Duration::from_millis(120) {
                let _ = self.tx.try_send(Event::Progress(format!("{name}   ·   {} transferred", crate::shred::size_text(self.bytes))));
                self.last = Instant::now();
            }
        }
        to.flush().await?;
        self.files += 1;
        Ok(())
    }
}
// Always create a new local item. Recursion only enters folders we just created.
struct Partial(PathBuf);
impl Drop for Partial {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}
async fn download(s: &SftpSession, dir: &str, names: Vec<String>, root: PathBuf, p: &mut Progress<'_>) -> Result<()> {
    let mut items: Vec<_> = names.into_iter().map(|n| (dir.to_owned(), n, root.clone(), 0)).collect();
    let mut count = items.len();
    while let Some((parent, name, local, depth)) = items.pop() {
        check_limit(count, depth)?;
        let remote = child(&parent, &name)?;
        let meta = s.symlink_metadata(&remote).await?;
        if meta.is_symlink() || !(meta.is_dir() || meta.is_regular()) {
            p.skipped += 1;
            continue;
        }
        let base = local.join(safe_name(&name));
        let mut i = 0;
        loop {
            let dest = numbered(&base, i);
            if meta.is_dir() {
                match fs::create_dir(&dest).await {
                    Ok(()) => {
                        for entry in s.read_dir(&remote).await? {
                            if !valid_name(&entry.file_name()) {
                                continue;
                            }
                            count += 1;
                            check_limit(count, depth + 1)?;
                            items.push((remote.clone(), entry.file_name(), dest.clone(), depth + 1))
                        }
                        break;
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                    Err(e) => return Err(e.into()),
                }
            } else {
                let temp = local.join(format!(".zu-{}.part", crate::store::random_hex(12)?));
                let mut f = fs::File::create_new(&temp).await?;
                let _guard = Partial(temp.clone());
                p.copy(&name, s.open(&remote).await?, &mut f).await?;
                drop(f);
                // Windows MoveFile with no replace flag, including on volumes without hard links.
                loop {
                    let dest = numbered(&base, i);
                    match move_new(&temp, &dest) {
                        Ok(()) => break,
                        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => i += 1,
                        Err(e) => return Err(e.into()),
                    }
                }
                break;
            }
            i += 1;
        }
    }
    Ok(())
}
fn move_new(from: &Path, to: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    let wide = |p: &Path| p.as_os_str().encode_wide().chain([0]).collect::<Vec<u16>>();
    let (src, dst) = (wide(from), wide(to));
    // SAFETY: both paths are terminated UTF-16 buffers alive for this call.
    if unsafe { windows_sys::Win32::Storage::FileSystem::MoveFileW(src.as_ptr(), dst.as_ptr()) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

async fn upload(
    s: &SftpSession,
    dir: &str,
    paths: Vec<PathBuf>,
    replace: bool,
    p: &mut Progress<'_>,
    partial: &mut Option<String>,
) -> Result<()> {
    use std::os::windows::fs::MetadataExt;
    let mut items: Vec<_> = paths.into_iter().map(|path| (path, dir.to_owned(), 0)).collect();
    let mut count = items.len();
    while let Some((local, parent, depth)) = items.pop() {
        check_limit(count, depth)?;
        let name = local.file_name().and_then(|n| n.to_str()).ok_or("Unsupported file name.")?;
        let path = child(&parent, name)?;
        let m = fs::symlink_metadata(&local).await?;
        if m.file_attributes() & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT != 0 || !(m.is_dir() || m.is_file())
        {
            p.skipped += 1;
            continue;
        }
        let exists = match s.symlink_metadata(&path).await {
            Ok(remote) => {
                if !replace || remote.is_symlink() || m.is_dir() != remote.is_dir() || m.is_file() != remote.is_regular() {
                    p.skipped += 1;
                    continue;
                }
                true
            }
            Err(russh_sftp::client::error::Error::Status(status)) if status.status_code == russh_sftp::protocol::StatusCode::NoSuchFile => {
                false
            }
            Err(e) => return Err(e.into()),
        };
        if m.is_dir() {
            if !exists {
                s.create_dir(&path).await?
            }
            let mut dir = fs::read_dir(&local).await?;
            while let Some(entry) = dir.next_entry().await? {
                count += 1;
                check_limit(count, depth + 1)?;
                items.push((entry.path(), path.clone(), depth + 1));
            }
        } else {
            let tmp = join(&parent, &format!(".zu-{}.part", crate::store::random_hex(12)?));
            let mut file = s.open_with_flags(&tmp, OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::EXCLUDE).await?;
            *partial = Some(tmp.clone());
            p.copy(name, fs::File::open(&local).await?, &mut file).await?;
            file.close().await?;
            if exists {
                if !s.posix_rename(&tmp, &path).await? {
                    return Err("This server cannot replace files atomically. Rename the destination first.".into());
                }
            } else {
                s.rename(&tmp, &path).await?
            }
            *partial = None;
        }
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn names_cannot_escape_download_folder() {
        for n in ["", ".", "..", "a/b", "\0x"] {
            assert!(!valid_name(n))
        }
        for n in ["..\\outside", "a:b", "CON.txt", "LPT2.", "file. ", "aux .png", r"\\server\share"] {
            let clean = safe_name(n);
            assert_eq!(Path::new(&clean).components().count(), 1);
            assert_ne!(clean, n);
        }
        assert_eq!(safe_name("CON.txt"), "_CON.txt");
        assert_eq!(numbered(Path::new("a.txt"), 2), Path::new("a (2).txt"));
        assert_eq!(join("/", "tmp"), "/tmp");
        assert!(check_limit(50001, 1).is_err() && check_limit(1, 41).is_err());
    }
}
