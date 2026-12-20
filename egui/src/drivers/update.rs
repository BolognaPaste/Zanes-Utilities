//! Windows Update Agent. Only the installation worker requests elevation.
//! It re-queries Windows for offered driver updates and takes only exact IDs.
use super::{Apartment, Driver, Progress, wide};
use crate::optimizer::tweaks::valid_guid;
use std::{
    io::{BufRead, BufReader, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    os::windows::ffi::OsStrExt,
    time::{Duration, Instant},
};
use windows::{
    Win32::System::{Com::*, Ole::VarR8FromDec, Restore::*, UpdateAgent::*},
    core::{BSTR, Interface},
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, WAIT_TIMEOUT},
    System::Threading::WaitForSingleObject,
    UI::Shell::*,
};

fn offered() -> windows::core::Result<(IUpdateSession, IUpdateCollection)> {
    // SAFETY: callers hold a COM apartment for all returned objects. No user-supplied query text.
    unsafe {
        let session: IUpdateSession = CoCreateInstance(&UpdateSession, None, CLSCTX_INPROC_SERVER)?;
        session.SetClientApplicationID(&BSTR::from("ZanesUtilities"))?;
        let result = session.CreateUpdateSearcher()?.Search(&BSTR::from("IsInstalled=0 and Type='Driver' and IsHidden=0"))?;
        if result.ResultCode()? != orcSucceeded {
            return Err(windows::core::Error::new(
                windows::core::HRESULT(0x80004005u32 as i32),
                "Windows Update returned incomplete results. Try again.",
            ));
        }
        Ok((session, result.Updates()?))
    }
}
fn list() -> windows::core::Result<Vec<Driver>> {
    let _apt = Apartment::enter()?;
    let (_session, updates) = offered()?;
    let mut rows = vec![];
    // SAFETY: indices come from this collection and each interface is used on the creating worker.
    unsafe {
        for i in 0..updates.Count()? {
            let item = updates.get_Item(i)?;
            let driver = item.cast::<IWindowsDriverUpdate>()?;
            let date = driver
                .DriverVerDate()
                .ok()
                .filter(|n| *n > 0.)
                .and_then(|n| chrono::NaiveDate::from_ymd_opt(1899, 12, 30)?.checked_add_days(chrono::Days::new(n as u64)))
                .map(|d| d.to_string())
                .unwrap_or_default();
            let mb = item.MaxDownloadSize().and_then(|size| VarR8FromDec(&size)).unwrap_or_default() / 1048576.;
            rows.push(Driver {
                id: item.Identity()?.UpdateID()?.to_string(),
                name: item.Title()?.to_string(),
                maker: driver.DriverManufacturer().unwrap_or_default().to_string(),
                class: driver.DriverClass().unwrap_or_default().to_string(),
                mb,
                date,
                ..Default::default()
            });
        }
    }
    Ok(rows)
}
pub fn scan() -> Result<Vec<Driver>, String> {
    list().map_err(|e| format!("Windows Update could not finish the scan. {e}"))
}

fn validated(ids: &[String]) -> Result<Vec<String>, String> {
    if ids.is_empty() || ids.len() > 150 || ids.iter().any(|s| !valid_guid(s)) {
        return Err("Select between 1 and 150 valid driver updates.".into());
    }
    let mut ids: Vec<_> = ids.iter().map(|s| s.to_ascii_lowercase()).collect();
    ids.sort();
    ids.dedup();
    Ok(ids)
}
struct Restore(i64);
impl Restore {
    fn start() -> Result<Self, u32> {
        let mut description = [0; 256];
        for (dest, c) in description.iter_mut().zip("Zane's Utilities driver update".encode_utf16()) {
            *dest = c;
        }
        let request = RESTOREPOINTINFOW {
            dwEventType: BEGIN_SYSTEM_CHANGE,
            dwRestorePtType: DEVICE_DRIVER_INSTALL,
            szDescription: description,
            ..Default::default()
        };
        let mut status = STATEMGRSTATUS::default();
        // SAFETY: both native structs live through this synchronous call.
        if unsafe { SRSetRestorePointW(&request, &mut status) }.as_bool() {
            Ok(Self(status.llSequenceNumber))
        } else {
            Err(status.nStatus.0)
        }
    }
}
impl Drop for Restore {
    fn drop(&mut self) {
        let end = RESTOREPOINTINFOW {
            dwEventType: END_SYSTEM_CHANGE,
            dwRestorePtType: DEVICE_DRIVER_INSTALL,
            llSequenceNumber: self.0,
            ..Default::default()
        };
        // SAFETY: balances the successful begin even if Windows Update returned an error.
        unsafe {
            let _ = SRSetRestorePointW(&end, &mut STATEMGRSTATUS::default());
        }
    }
}
fn apply(ids: &[String], restore: bool, send: &mut impl FnMut(Progress)) -> windows::core::Result<Progress> {
    let _apt = Apartment::enter()?;
    send(Progress::Status("Checking that Windows still offers the selected drivers…".into()));
    let (session, updates) = offered()?;
    // SAFETY: WUA objects never leave this apartment. Only signed driver offers from the fresh search can enter the collection.
    unsafe {
        let chosen: IUpdateCollection = CoCreateInstance(&UpdateCollection, None, CLSCTX_INPROC_SERVER)?;
        for i in 0..updates.Count()? {
            let item = updates.get_Item(i)?;
            if ids.contains(&item.Identity()?.UpdateID()?.to_string().to_lowercase()) && item.cast::<IWindowsDriverUpdate>().is_ok() {
                if !item.EulaAccepted()?.as_bool() {
                    item.AcceptEula()?
                }
                chosen.Add(&item)?;
            }
        }
        let count = chosen.Count()?;
        if count == 0 {
            return Ok(Progress::Done { message: "Windows no longer offers the selected drivers.".into(), reboot: false });
        }
        if count as usize != ids.len() {
            send(Progress::Warning(format!("Windows still offers {count} of {} selected drivers.", ids.len())))
        }
        send(Progress::Status(format!("Downloading {count} driver updates…")));
        let dl = session.CreateUpdateDownloader()?;
        dl.SetUpdates(&chosen)?;
        let result = dl.Download()?;
        if result.ResultCode()? != orcSucceeded {
            return Ok(Progress::Done { message: "Download incomplete. No installation was started.".into(), reboot: false });
        }
        let installer = session.CreateUpdateInstaller()?;
        installer.SetUpdates(&chosen)?;
        if installer.RebootRequiredBeforeInstallation()?.as_bool() {
            return Ok(Progress::Done { message: "Restart before installing the drivers.".into(), reboot: true });
        }
        let _point = if restore {
            send(Progress::Status("Requesting a restore point…".into()));
            Restore::start()
                .map_err(|code| send(Progress::Warning(format!("Windows could not create a restore point (error {code})."))))
                .ok()
        } else {
            None
        };
        send(Progress::Status("Installing selected drivers. The display may flicker.".into()));
        let finished = installer.Install()?;
        for i in 0..count {
            let r = finished.GetUpdateResult(i)?;
            send(Progress::Item {
                title: chosen.get_Item(i)?.Title()?.to_string(),
                code: r.ResultCode()?.0,
                reboot: r.RebootRequired()?.as_bool(),
            });
        }
        Ok(Progress::Done {
            message: if finished.ResultCode()? == orcSucceeded {
                "Installation completed."
            } else {
                "Some updates did not install cleanly. Review the results."
            }
            .into(),
            reboot: finished.RebootRequired()?.as_bool(),
        })
    }
}

/// Elevated entry point. Only validated command-line IDs determine the update set.
/// The local connection carries progress to the user interface, never installation commands.
pub fn helper(args: &[String]) -> Result<(), String> {
    let [port, token, flag, raw] = args else { return Err("Invalid request".into()) };
    let ids = validated(&raw.split(',').map(String::from).collect::<Vec<_>>())?;
    if !matches!(flag.as_str(), "0" | "1") || token.len() != 32 || !token.bytes().all(|c| c.is_ascii_hexdigit()) {
        return Err("Invalid options".into());
    }
    let port: u16 = port.parse().map_err(|_| "Invalid port")?;
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).map_err(|e| e.to_string())?;
    stream.set_write_timeout(Some(Duration::from_secs(3))).map_err(|e| e.to_string())?;
    writeln!(stream, "{token}").map_err(|e| e.to_string())?;
    let mut send = |event| {
        let _ = writeln!(stream, "{}", serde_json::to_string(&event).unwrap());
    };
    let result = apply(&ids, flag == "1", &mut send)
        .unwrap_or_else(|e| Progress::Done { message: format!("Windows Update reported an error. {e}"), reboot: false });
    send(result);
    Ok(())
}
struct Process(windows_sys::Win32::Foundation::HANDLE);
impl Drop for Process {
    fn drop(&mut self) {
        // SAFETY: this is the one handle returned with SEE_MASK_NOCLOSEPROCESS.
        unsafe {
            CloseHandle(self.0);
        }
    }
}
pub fn install(ids: &[String], restore: bool, mut report: impl FnMut(Progress)) -> Result<(), String> {
    let ids = validated(ids)?;
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).map_err(|e| e.to_string())?;
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let token = crate::store::random_hex(16).map_err(|e| e.to_string())?;
    let args = wide(&format!("--driver-install {port} {token} {} {}", u8::from(restore), ids.join(",")));
    let exe: Vec<_> = std::env::current_exe().map_err(|e| e.to_string())?.as_os_str().encode_wide().chain([0]).collect();
    let verb = wide("runas");
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        lpFile: exe.as_ptr(),
        lpVerb: verb.as_ptr(),
        lpParameters: args.as_ptr(),
        ..Default::default()
    };
    // SAFETY: this fresh worker owns the COM apartment. The API borrows these UTF-16 buffers until it returns.
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.ok().map_err(|e| e.to_string())?;
    let _apt = Apartment;
    if unsafe { ShellExecuteExW(&mut info) } == 0 || info.hProcess.is_null() {
        return Err("Administrator approval was cancelled or the Windows helper could not start.".into());
    }
    let child = Process(info.hProcess);
    let start = Instant::now();
    loop {
        if let Ok((socket, _)) = listener.accept() {
            // Winsock can inherit nonblocking mode from the listening socket.
            socket.set_nonblocking(false).map_err(|e| e.to_string())?;
            socket.set_read_timeout(Some(Duration::from_secs(2))).map_err(|e| e.to_string())?;
            let mut reader = BufReader::new(socket);
            let mut hello = String::new();
            use std::io::Read;
            if reader.by_ref().take(35).read_line(&mut hello).is_err() || hello.trim() != token {
                continue;
            }
            reader.get_ref().set_read_timeout(None).map_err(|e| e.to_string())?;
            for line in reader.lines().map_while(Result::ok) {
                if let Ok(event) = serde_json::from_str(&line) {
                    let done = matches!(event, Progress::Done { .. });
                    report(event);
                    if done {
                        return Ok(());
                    }
                }
            }
            break;
        }
        // SAFETY: child owns the live process handle for the duration of the wait.
        if unsafe { WaitForSingleObject(child.0, 100) } != WAIT_TIMEOUT || start.elapsed().as_secs() > 60 {
            break;
        }
    }
    Err("Lost contact with the driver installer. Check Windows Update before trying again.".into())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_valid_ids() {
        let id = "11223344-5566-7788-99aa-1234567890ab".to_string();
        assert_eq!(validated(&[id.clone(), id.to_uppercase()]).unwrap(), vec![id.clone()]);
        assert!(validated(&[]).is_err());
        assert!(validated(&vec![id; 151]).is_err());
        assert!(validated(&["other".into()]).is_err());
    }
}
