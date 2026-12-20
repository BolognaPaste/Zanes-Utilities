//! Windows registry, power plans and hardware inventory.
use super::Specs;
pub(crate) mod hardware;
use super::{Scheme, System};
pub use hardware::scan;
use std::{
    path::PathBuf,
    ptr::{null, null_mut},
};
use windows_sys::{
    Win32::{
        Foundation::{ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_NO_MORE_ITEMS, ERROR_PATH_NOT_FOUND, LocalFree},
        System::{Power::*, Registry::*},
    },
    core::GUID,
};

pub struct ThisPc;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}
fn guid(text: &str) -> Option<GUID> {
    if !super::tweaks::valid_guid(text) {
        return None;
    }
    u128::from_str_radix(&text.replace('-', ""), 16).ok().map(GUID::from_u128)
}
fn guid_text(g: GUID) -> String {
    let tail = u64::from_be_bytes(g.data4);
    format!("{:08x}-{:04x}-{:04x}-{:04x}-{:012x}", g.data1, g.data2, g.data3, tail >> 48, tail & 0xffffffffffff)
}

impl System for ThisPc {
    fn specs(&self) -> Result<Specs, String> {
        scan()
    }
    fn dword(&self, key: &str, name: &str) -> Option<u32> {
        self.original(key, name).ok().flatten()
    }
    fn original(&self, key: &str, name: &str) -> Result<Option<u32>, String> {
        let mut value = 0u32;
        let mut bytes = 4;
        // SAFETY: terminated names and a four-byte output buffer for REG_DWORD.
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                wide(key).as_ptr(),
                wide(name).as_ptr(),
                RRF_RT_REG_DWORD,
                null_mut(),
                (&raw mut value).cast(),
                &mut bytes,
            )
        };
        match status {
            0 if bytes == 4 => Ok(Some(value)),
            ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => Ok(None),
            _ => Err(format!("Cannot back up {name} (Windows error {status}).")),
        }
    }
    fn set_dword(&self, key: &str, name: &str, value: u32) -> bool {
        // SAFETY: Windows copies the four bytes before returning.
        unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, wide(key).as_ptr(), wide(name).as_ptr(), REG_DWORD, (&raw const value).cast(), 4) == 0 }
    }
    fn set_string(&self, key: &str, name: &str, data: &str) -> bool {
        let data = wide(data);
        // SAFETY: length includes the terminating wide NUL.
        unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                wide(key).as_ptr(),
                wide(name).as_ptr(),
                REG_SZ,
                data.as_ptr().cast(),
                (data.len() * 2) as u32,
            ) == 0
        }
    }
    fn delete_value(&self, key: &str, name: &str) -> bool {
        // SAFETY: both names live until the call returns.
        unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, wide(key).as_ptr(), wide(name).as_ptr()) == 0 }
    }
    fn strings(&self, key: &str) -> Vec<(String, String)> {
        let mut handle = null_mut();
        let mut rows = Vec::new();
        // SAFETY: handle is used only after a successful open and closed once below.
        if unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, wide(key).as_ptr(), 0, KEY_QUERY_VALUE, &mut handle) } != 0 {
            return rows;
        }
        let mut name = vec![0u16; 16384];
        let mut data = vec![0u16; 32768];
        for i in 0.. {
            let (mut n, mut len, mut kind) = (name.len() as u32, (data.len() * 2) as u32, 0);
            // SAFETY: n counts UTF-16 characters, len counts bytes. Only read successful results.
            match unsafe { RegEnumValueW(handle, i, name.as_mut_ptr(), &mut n, null(), &mut kind, data.as_mut_ptr().cast(), &mut len) } {
                0 if kind == REG_SZ => {
                    let Ok(path) = String::from_utf16(&name[..n as usize]) else { continue };
                    let value = String::from_utf16_lossy(&data[..len as usize / 2]);
                    rows.push((path, value.trim_end_matches('\0').to_owned()));
                }
                0 | ERROR_MORE_DATA => continue,
                ERROR_NO_MORE_ITEMS => break,
                _ => break,
            }
        }
        // SAFETY: valid owned key from RegOpenKeyExW.
        unsafe {
            RegCloseKey(handle);
        }
        rows
    }
    fn active_scheme(&self) -> Scheme {
        let mut ptr = null_mut();
        // SAFETY: on success the API supplies a GUID allocated with LocalAlloc.
        if unsafe { PowerGetActiveScheme(null_mut(), &mut ptr) } != 0 || ptr.is_null() {
            return Scheme::default();
        }
        let mut name = [0u16; 512];
        let mut size = std::mem::size_of_val(&name) as u32;
        // SAFETY: ptr remains live for the name lookup and is freed once copied.
        unsafe {
            let status = PowerReadFriendlyName(null_mut(), ptr, null(), null(), name.as_mut_ptr().cast(), &mut size);
            let text = guid_text(*ptr);
            LocalFree(ptr.cast());
            let name = if status == 0 {
                String::from_utf16_lossy(&name[..size as usize / 2]).trim_end_matches('\0').to_owned()
            } else {
                String::new()
            };
            Scheme { guid: text, name }
        }
    }
    fn set_active_scheme(&self, id: &str) -> bool {
        // SAFETY: id is a parsed GUID, borrowed only for this call.
        guid(id).is_some_and(|id| unsafe { PowerSetActiveScheme(null_mut(), &id) == 0 })
    }
    fn duplicate_scheme(&self, id: &str) -> Option<String> {
        let source = guid(id)?;
        let mut ptr = null_mut();
        // SAFETY: as for PowerGetActiveScheme, the output is owned on success.
        unsafe {
            if PowerDuplicateScheme(null_mut(), &source, &mut ptr) != 0 || ptr.is_null() {
                return None;
            }
            let text = guid_text(*ptr);
            LocalFree(ptr.cast());
            Some(text)
        }
    }
    fn local_app_data(&self) -> Option<PathBuf> {
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
    }
}
