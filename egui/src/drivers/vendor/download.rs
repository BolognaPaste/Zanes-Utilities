//! NVIDIA-only downloads. Keep an open read handle denying write/delete
//! access from the final signature check through the Windows launch.
use super::nv_link;
use crate::store::downloads;
use std::{
    fs::{self, File},
    io::{Read, Write},
    os::windows::{ffi::OsStrExt, fs::OpenOptionsExt, io::AsRawHandle},
    path::{Path, PathBuf},
    ptr::{null, null_mut},
    time::{Duration, Instant},
};
use windows_sys::Win32::Security::{Cryptography::*, WinTrust::*};
const MAX: u64 = 4 * 1024 * 1024 * 1024;
#[derive(Clone)]
pub struct Installer(PathBuf);
impl Installer {
    pub fn path(&self) -> &Path {
        &self.0
    }
    pub fn launch(&self) -> Result<(), String> {
        let _guard = verify(&self.0)?;
        crate::library::launch::shell_open(self.0.as_os_str(), self.0.parent())
    }
}
fn verify(path: &Path) -> Result<File, String> {
    let guard = File::options().read(true).share_mode(1).open(path).map_err(|e| e.to_string())?;
    let name: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut file = WINTRUST_FILE_INFO {
        cbStruct: size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: name.as_ptr(),
        hFile: guard.as_raw_handle(),
        ..Default::default()
    };
    let mut data = WINTRUST_DATA {
        cbStruct: size_of::<WINTRUST_DATA>() as u32,
        dwUIChoice: WTD_UI_NONE,
        fdwRevocationChecks: WTD_REVOKE_WHOLECHAIN,
        dwProvFlags: WTD_REVOCATION_CHECK_CHAIN_EXCLUDE_ROOT,
        dwUnionChoice: WTD_CHOICE_FILE,
        Anonymous: WINTRUST_DATA_0 { pFile: &mut file },
        dwStateAction: WTD_STATEACTION_VERIFY,
        ..Default::default()
    };
    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    // SAFETY: file, name and handle outlive the trust state. Read the signer
    // from that very state and close it on both successful and failed checks.
    let valid = unsafe {
        let result = WinVerifyTrust(null_mut(), &mut action, (&raw mut data).cast());
        let mut ok = false;
        if result == 0 && !data.hWVTStateData.is_null() {
            let provider = WTHelperProvDataFromStateData(data.hWVTStateData);
            if !provider.is_null() {
                let signer = WTHelperGetProvSignerFromChain(provider, 0, 0, 0);
                if !signer.is_null()
                    && let Some(cert) = WTHelperGetProvCertFromChain(signer, 0).as_ref()
                    && !cert.pCert.is_null()
                {
                    let mut buf = [0u16; 512];
                    let n = CertGetNameStringW(cert.pCert, CERT_NAME_SIMPLE_DISPLAY_TYPE, 0, null(), buf.as_mut_ptr(), buf.len() as u32);
                    ok = n > 1 && String::from_utf16_lossy(&buf[..n as usize - 1]) == "NVIDIA Corporation";
                }
            }
        }
        data.dwStateAction = WTD_STATEACTION_CLOSE;
        WinVerifyTrust(null_mut(), &mut action, (&raw mut data).cast());
        ok
    };
    if !valid {
        return Err("Windows could not verify a valid NVIDIA Corporation signature. The installer was not started.".into());
    }
    Ok(guard)
}
fn transfer(mut source: impl Read, mut file: impl Write, total: u64, mut progress: impl FnMut(u64, u64)) -> Result<(), String> {
    if total > MAX {
        return Err("Installer exceeds 4 GB.".into());
    }
    let mut bytes = vec![0; 128 * 1024];
    let mut got = 0;
    let mut last = Instant::now();
    loop {
        let n = source.read(&mut bytes).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        got += n as u64;
        if got > MAX {
            return Err("Installer exceeds 4 GB.".into());
        }
        file.write_all(&bytes[..n]).map_err(|e| e.to_string())?;
        if last.elapsed().as_millis() > 200 {
            progress(got, total);
            last = Instant::now()
        }
    }
    if got == 0 || total > 0 && got != total {
        return Err("Incomplete installer download.".into());
    }
    progress(got, total);
    Ok(())
}
pub fn download(address: &str, mut progress: impl FnMut(u64, u64)) -> Result<Installer, String> {
    let agent = ureq::Agent::new_with_config(
        ureq::Agent::config_builder()
            .max_redirects(0)
            .timeout_global(Some(Duration::from_secs(3600)))
            .timeout_recv_body(Some(Duration::from_secs(60)))
            .build(),
    );
    let mut url = url::Url::parse(address).map_err(|e| e.to_string())?;
    for _ in 0..5 {
        if !nv_link(url.as_str()) {
            return Err("Unexpected NVIDIA download address.".into());
        }
        let mut response =
            agent.get(url.as_str()).header("User-Agent", "ZanesUtilities/1.0 (driver download)").call().map_err(|e| e.to_string())?;
        if response.status().is_redirection() {
            url = response
                .headers()
                .get("location")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| url.join(v).ok())
                .ok_or("Invalid NVIDIA redirect")?;
            continue;
        }
        if response.status().as_u16() != 200 {
            return Err("NVIDIA did not return a complete file.".into());
        }
        let len = response.headers().get("content-length").and_then(|v| v.to_str().ok()).and_then(|s| s.parse().ok()).unwrap_or(0);
        let dir = downloads()?;
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let tag = crate::store::random_hex(8).map_err(|e| e.to_string())?;
        let part = dir.join(format!("NVIDIA-{tag}.part"));
        let dest = dir.join(format!("NVIDIA-{tag}.exe"));
        let file = File::create_new(&part).map_err(|e| e.to_string())?;
        let result = (|| {
            transfer(response.body_mut().as_reader(), file, len, &mut progress)?;
            progress(0, 0);
            verify(&part)?;
            fs::rename(&part, &dest).map_err(|e| e.to_string())?;
            Ok(Installer(dest))
        })();
        if result.is_err() {
            let _ = fs::remove_file(&part);
        }
        return result;
    }
    Err("Too many redirects.".into())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounded_transfer() {
        let mut data = vec![];
        transfer(&b"test"[..], &mut data, 4, |_, _| {}).unwrap();
        assert_eq!(data, b"test");
        for size in [5, MAX + 1] {
            assert!(transfer(&b"test"[..], Vec::new(), size, |_, _| {}).is_err())
        }
    }
    #[test]
    fn rejects_unsigned_executable() {
        assert!(verify(&std::env::current_exe().unwrap()).is_err());
    }
}
