//! Small shared pieces: writing the app's data files and getting random bytes.

use std::path::Path;

/// Resolve the user's Downloads folder, including redirected profiles.
pub(crate) fn downloads() -> Result<std::path::PathBuf, String> {
    use std::ptr::null_mut;
    use windows_sys::Win32::{
        System::Com::CoTaskMemFree,
        UI::Shell::{FOLDERID_Downloads, SHGetKnownFolderPath},
    };
    let mut raw = null_mut();
    // SAFETY: the shell returns a CoTaskMem-owned, nul-terminated path.
    unsafe {
        if SHGetKnownFolderPath(&FOLDERID_Downloads, 0, null_mut(), &mut raw) < 0 || raw.is_null() {
            return Err("Cannot locate Downloads.".into());
        }
        let path = windows::core::PWSTR(raw).to_string();
        CoTaskMemFree(raw.cast());
        Ok(std::path::PathBuf::from(path.map_err(|e| e.to_string())?).join("ZanesUtilities"))
    }
}

/// Writes a whole file: the data goes to a temporary file first and is then swapped in, so a crash never leaves half a file.
pub(crate) fn write_whole(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)
}

/// Bytes as lower-case hex digits.
pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// `n` random bytes as hex digits.
pub(crate) fn random_hex(n: usize) -> std::io::Result<String> {
    let mut buf = vec![0u8; n];
    random_bytes(&mut buf)?;
    Ok(hex(&buf))
}

/// Fills `buf` with random bytes from the operating system.
pub(crate) fn random_bytes(buf: &mut [u8]) -> std::io::Result<()> {
    getrandom::fill(buf).map_err(|err| std::io::Error::other(format!("no random data: {err}")))
}
