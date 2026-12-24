// =============================================================================
// File        : platform.rs
// Project     : Roadie for ProPresenter (https://github.com/id10tmau5/roadie-pp)
// Description : Everything that differs between macOS and Windows, behind
//               one small interface. Locations always come from the OS
//               (macOS home folders; Windows Known Folders, which follow
//               redirection to any drive letter or partition). System
//               tools are run by absolute path. Also finds running
//               ProPresenter processes and freezes, resumes or closes them
//               for the launch guard. Nothing here changes a system
//               setting except Roadie's own keep-awake request.
// Author      : Rocky Cooper (id10tmau5)
// Version     : 1.0.0
// Created     : 2026-12-21
// License     : MIT
// =============================================================================

use crate::model::{AppPaths, Locations, Platform};
use crate::support::run_tool;
use std::path::{Path, PathBuf};

pub const APP_FOLDER: &str = "Roadie for ProPresenter";

/// This user's home folder.
pub fn home() -> PathBuf {
    dirs::home_dir().unwrap_or_else(|| PathBuf::from("."))
}

/// Windows' system folder (where reg.exe and PowerShell live).
pub fn windows_system32() -> PathBuf {
    let root = std::env::var_os("SystemRoot").or_else(|| std::env::var_os("windir")).map(PathBuf::from);
    root.unwrap_or_else(|| PathBuf::from(r"C:\Windows")).join("System32")
}

/// Where ProPresenter keeps things on this computer.
pub fn default_locations() -> Locations {
    let home = home();
    match Platform::current() {
        Platform::Macos => {
            let docs = dirs::document_dir().unwrap_or_else(|| home.join("Documents")).join("ProPresenter");
            let rv = home.join("Library/Application Support/RenewedVision");
            let support = ["ProPresenter", "ProPresenter7", "ProPresenter 7"]
                .iter()
                .map(|n| rv.join(n))
                .find(|p| p.exists())
                .unwrap_or_else(|| rv.join("ProPresenter"));
            Locations { platform: Platform::Macos, docs, support, prefs: Some(home.join("Library/Preferences")), home }
        }
        Platform::Windows => {
            // Known Folders: correct even when Documents/AppData live on
            // another partition or are redirected.
            let docs = dirs::document_dir().unwrap_or_else(|| home.join("Documents")).join("ProPresenter");
            let roaming = dirs::config_dir().unwrap_or_else(|| home.join("AppData").join("Roaming"));
            let support = roaming.join("RenewedVision").join("ProPresenter");
            Locations { platform: Platform::Windows, docs, support, prefs: None, home }
        }
        Platform::Other => Locations {
            platform: Platform::Other,
            docs: home.join("Documents/ProPresenter"),
            support: home.join(".local/share/RenewedVision/ProPresenter"),
            prefs: None,
            home,
        },
    }
}

/// Roadie's own folders.
pub fn default_app_paths() -> AppPaths {
    let home = home();
    match Platform::current() {
        Platform::Macos => {
            AppPaths::new(home.join("Library/Application Support").join(APP_FOLDER), home.join("Library/Logs").join(APP_FOLDER))
        }
        _ => {
            let root = dirs::data_local_dir().unwrap_or_else(|| home.join(".local/share")).join(APP_FOLDER);
            let logs = root.join("Logs");
            AppPaths::new(root, logs)
        }
    }
}

/// True when running as root (macOS/Linux). Windows elevation is allowed
/// but warned about elsewhere.
pub fn is_root() -> bool {
    #[cfg(unix)]
    {
        // SAFETY: geteuid has no preconditions and cannot fail.
        unsafe { libc::geteuid() == 0 }
    }
    #[cfg(not(unix))]
    {
        false
    }
}

/// True while ProPresenter is open.
pub fn propresenter_running() -> bool {
    !propresenter_pids().is_empty()
}

/// Process IDs of ProPresenter (and its helper processes on Windows).
pub fn propresenter_pids() -> Vec<u32> {
    match Platform::current() {
        // Linux isn't a supported target, but the same check there lets the
        // launch guard be tested on a development machine.
        // ps rather than pgrep, so a process that has already exited but not
        // been cleaned up yet (a "zombie") doesn't count as running.
        Platform::Macos | Platform::Other => run_tool("/bin/ps", &["-axo", "pid=,stat=,ucomm="])
            .map(|o| o.stdout.lines().filter_map(parse_ps_line).collect())
            .unwrap_or_default(),
        Platform::Windows => windows_processes()
            .into_iter()
            .filter(|(_, name)| {
                let n = name.to_ascii_lowercase();
                n.starts_with("propresenter") && n.ends_with(".exe")
            })
            .map(|(pid, _)| pid)
            .collect(),
    }
}

/// Every running process (ID, program name), asked from Windows directly:
/// this runs several times a second during a task.
fn windows_processes() -> Vec<(u32, String)> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
        use windows_sys::Win32::System::Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
        };
        let mut out = Vec::new();
        // SAFETY: the entry is zeroed with its size set as documented, and
        // the snapshot handle is closed on every path.
        unsafe {
            let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snap == INVALID_HANDLE_VALUE {
                return out;
            }
            let mut e: PROCESSENTRY32W = std::mem::zeroed();
            e.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
            let mut more = Process32FirstW(snap, &mut e) != 0;
            while more {
                let len = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(e.szExeFile.len());
                out.push((e.th32ProcessID, String::from_utf16_lossy(&e.szExeFile[..len])));
                more = Process32NextW(snap, &mut e) != 0;
            }
            CloseHandle(snap);
        }
        out
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

/// "  123 S    ProPresenter" -> 123, for ProPresenter (or "ProPresenter 7")
/// processes that are alive.
fn parse_ps_line(line: &str) -> Option<u32> {
    let mut parts = line.split_whitespace();
    let pid = parts.next()?.parse().ok()?;
    let stat = parts.next()?;
    let name = parts.collect::<Vec<_>>().join(" ");
    let is_pp = name == "ProPresenter"
        || name.strip_prefix("ProPresenter ").is_some_and(|v| !v.is_empty() && v.chars().all(|c| c.is_ascii_digit()));
    (is_pp && !stat.starts_with('Z')).then_some(pid)
}

#[cfg(test)]
mod ps_tests {
    #[test]
    fn finds_live_propresenter_only() {
        assert_eq!(super::parse_ps_line("  812 S    ProPresenter"), Some(812));
        assert_eq!(super::parse_ps_line("  813 Ss   ProPresenter 7"), Some(813));
        assert_eq!(super::parse_ps_line("  814 Z    ProPresenter"), None, "zombie");
        assert_eq!(super::parse_ps_line("  815 S    ProPresenterHelper"), None);
        assert_eq!(super::parse_ps_line("  816 S    ProPresenter Helper"), None);
    }
}

/// What to do to a process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessAction {
    /// Freeze it where it is (it can't read or write anything meanwhile).
    Suspend,
    Resume,
    /// Close it (it's resumed first so it can exit).
    Terminate,
}

/// Suspends, resumes or ends one of this user's processes. Returns whether
/// it worked.
pub fn control_process(pid: u32, action: ProcessAction) -> bool {
    #[cfg(unix)]
    {
        let pid = pid as libc::pid_t;
        // SAFETY: plain signal calls on a process ID; no memory involved.
        unsafe {
            match action {
                ProcessAction::Suspend => libc::kill(pid, libc::SIGSTOP) == 0,
                ProcessAction::Resume => libc::kill(pid, libc::SIGCONT) == 0,
                ProcessAction::Terminate => {
                    let ok = libc::kill(pid, libc::SIGTERM) == 0;
                    libc::kill(pid, libc::SIGCONT);
                    ok
                }
            }
        }
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
        use windows_sys::Win32::System::Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, Thread32First, Thread32Next, TH32CS_SNAPTHREAD, THREADENTRY32,
        };
        use windows_sys::Win32::System::Threading::{
            OpenProcess, OpenThread, ResumeThread, SuspendThread, TerminateProcess, PROCESS_TERMINATE, THREAD_SUSPEND_RESUME,
        };
        // SAFETY: every handle is checked before use and closed after; the
        // THREADENTRY32 is sized as the API requires.
        unsafe {
            if action == ProcessAction::Terminate {
                let h = OpenProcess(PROCESS_TERMINATE, 0, pid);
                if h.is_null() {
                    return false;
                }
                let ok = TerminateProcess(h, 1) != 0;
                CloseHandle(h);
                return ok;
            }
            let snap = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
            if snap == INVALID_HANDLE_VALUE || snap.is_null() {
                return false;
            }
            let mut entry: THREADENTRY32 = std::mem::zeroed();
            entry.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
            let mut any = false;
            let mut more = Thread32First(snap, &mut entry) != 0;
            while more {
                if entry.th32OwnerProcessID == pid {
                    let t = OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID);
                    if !t.is_null() {
                        let r = if action == ProcessAction::Suspend { SuspendThread(t) } else { ResumeThread(t) };
                        any |= r != u32::MAX;
                        CloseHandle(t);
                    }
                }
                more = Thread32Next(snap, &mut entry) != 0;
            }
            CloseHandle(snap);
            any
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (pid, action);
        false
    }
}

/// Runs a PowerShell snippet (Windows) and returns its stdout.
pub fn powershell(script: &str) -> Option<String> {
    let ps = windows_system32().join("WindowsPowerShell").join("v1.0").join("powershell.exe");
    // Windows PowerShell 5.1 writes redirected output in the console's
    // code page; ask for UTF-8 so names like "Kopfhörer" survive.
    let script = format!("[Console]::OutputEncoding = [System.Text.Encoding]::UTF8; {script}");
    run_tool(&ps.to_string_lossy(), &["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", &script])
        .ok()
        .filter(|o| o.status == 0)
        .map(|o| o.stdout)
}

/// One registry value via reg.exe (read-only). None if missing.
pub fn reg_query(key: &str, value: &str) -> Option<String> {
    let reg = windows_system32().join("reg.exe");
    let out = run_tool(&reg.to_string_lossy(), &["query", key, "/v", value]).ok()?;
    if out.status != 0 {
        return None;
    }
    for line in out.stdout.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix(value) {
            let rest = rest.trim_start();
            if let Some(idx) = rest.find("REG_") {
                let after = &rest[idx..];
                let data = after.split_once(char::is_whitespace).map(|(_, d)| d.trim()).unwrap_or("");
                return Some(parse_reg_data(data));
            }
        }
    }
    None
}

/// "0x1" -> "1"; strings unchanged.
fn parse_reg_data(data: &str) -> String {
    if let Some(hex) = data.strip_prefix("0x") {
        if let Ok(n) = u64::from_str_radix(hex, 16) {
            return n.to_string();
        }
    }
    data.to_string()
}

/// Reads one macOS preference value with `defaults` (read-only).
pub fn defaults_read(domain_or_path: &str, key: &str) -> Option<String> {
    let out = run_tool("/usr/bin/defaults", &["read", domain_or_path, key]).ok()?;
    if out.status != 0 {
        return None;
    }
    Some(out.stdout.trim().to_string())
}

/// Font folders to read installed fonts from.
pub fn font_dirs(home: &Path) -> Vec<PathBuf> {
    match Platform::current() {
        Platform::Macos => vec![
            PathBuf::from("/System/Library/Fonts"),
            PathBuf::from("/System/Library/Fonts/Supplemental"),
            PathBuf::from("/Library/Fonts"),
            home.join("Library/Fonts"),
        ],
        Platform::Windows => {
            let windir = windows_system32().parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
            let mut v = vec![windir.join("Fonts")];
            if let Some(local) = dirs::data_local_dir() {
                v.push(local.join("Microsoft").join("Windows").join("Fonts"));
            }
            v
        }
        Platform::Other => vec![PathBuf::from("/usr/share/fonts"), home.join(".local/share/fonts")],
    }
}

/// Where this user's own installed fonts go (font transfer target).
pub fn user_font_dir(home: &Path) -> PathBuf {
    match Platform::current() {
        Platform::Windows => dirs::data_local_dir()
            .filter(|_| dirs::home_dir().as_deref() == Some(home))
            .unwrap_or_else(|| home.join("AppData").join("Local"))
            .join("Microsoft")
            .join("Windows")
            .join("Fonts"),
        Platform::Macos => home.join("Library/Fonts"),
        Platform::Other => home.join(".local/share/fonts"),
    }
}

/// True when a file's contents live only in the cloud, whichever service it
/// is. Never downloads anything. On Windows, use the details from a folder's
/// listing: one of the flags only shows up there.
pub fn is_online_only(meta: &std::fs::Metadata) -> bool {
    #[cfg(target_os = "macos")]
    {
        use std::os::macos::fs::MetadataExt;
        const SF_DATALESS: u32 = 0x4000_0000;
        meta.st_flags() & SF_DATALESS != 0
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const RECALL_ON_DATA_ACCESS: u32 = 0x0040_0000;
        const RECALL_ON_OPEN: u32 = 0x0004_0000;
        const OFFLINE: u32 = 0x0000_1000;
        meta.file_attributes() & (RECALL_ON_DATA_ACCESS | RECALL_ON_OPEN | OFFLINE) != 0
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = meta;
        false
    }
}

/// Windows: ask the OS not to sleep while a transfer runs (macOS uses
/// caffeinate, see support::KeepAwake).
pub fn keep_awake(on: bool) {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Power::{SetThreadExecutionState, ES_CONTINUOUS, ES_SYSTEM_REQUIRED};
        // SAFETY: plain flag call with no pointers.
        unsafe {
            if on {
                SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED);
            } else {
                SetThreadExecutionState(ES_CONTINUOUS);
            }
        }
    }
    #[cfg(not(windows))]
    {
        let _ = on;
    }
}

/// The drive or volume a path is on, as (name, root folder): macOS
/// "/Volumes/<name>", Windows a non-system drive named by its label (or
/// its letter when it has no label). None for the startup/system drive.
pub fn volume_of(path: &Path) -> Option<(String, PathBuf)> {
    match Platform::current() {
        Platform::Windows => {
            let s = path.to_string_lossy();
            let b = s.as_bytes();
            if b.len() < 3 || !b[0].is_ascii_alphabetic() || b[1] != b':' {
                return None;
            }
            let letter = (b[0] as char).to_ascii_uppercase();
            let system = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into()).to_ascii_uppercase();
            if system.starts_with(letter) {
                return None;
            }
            let root = PathBuf::from(format!("{letter}:\\"));
            let label = volume_label(&root).filter(|l| !l.trim().is_empty()).unwrap_or_else(|| letter.to_string());
            Some((label, root))
        }
        _ => {
            let mut comps = path.components();
            let _root = comps.next();
            let first = comps.next()?.as_os_str().to_string_lossy().into_owned();
            if first != "Volumes" {
                return None;
            }
            let name = comps.next()?.as_os_str().to_string_lossy().into_owned();
            Some((name.clone(), PathBuf::from("/Volumes").join(name)))
        }
    }
}

/// Plain name of the drive a path is on, for grouping: "Startup disk",
/// "System drive (C:)", or a volume/drive label ("Show Media", "D:").
pub fn drive_title(path: &Path) -> String {
    // A network share (\\server\share\...): name it, never "System drive".
    if let Some(share) = unc_share(&path.to_string_lossy()) {
        return format!("Network share ({share})");
    }
    if let Some((name, root)) = volume_of(path) {
        return match Platform::current() {
            Platform::Windows => {
                let letter = root.to_string_lossy().chars().next().unwrap_or('?');
                if name.len() == 1 {
                    format!("Drive {letter}:")
                } else {
                    format!("{name} ({letter}:)")
                }
            }
            _ => name,
        };
    }
    match Platform::current() {
        Platform::Windows => {
            let letter = path.to_string_lossy().chars().next().filter(|c| c.is_ascii_alphabetic()).unwrap_or('C').to_ascii_uppercase();
            format!("System drive ({letter}:)")
        }
        _ => "Startup disk".into(),
    }
}

/// "\\server\share" for a Windows network path (not "\\?\" long paths).
pub fn unc_share(path: &str) -> Option<String> {
    let rest = path.strip_prefix(r"\\")?;
    if rest.starts_with(r"?\") || rest.starts_with(r".\") {
        return None;
    }
    let mut parts = rest.split(['\\', '/']).filter(|p| !p.is_empty());
    let (server, share) = (parts.next()?, parts.next()?);
    Some(format!(r"\\{server}\{share}"))
}

/// Seconds since 1970 for a file time, if the system provides it.
pub fn unix_time(t: std::io::Result<std::time::SystemTime>) -> Option<i64> {
    let t = t.ok()?;
    match t.duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => Some(d.as_secs() as i64),
        Err(e) => Some(-(e.duration().as_secs() as i64)),
    }
}

/// Best-effort owner of a file ("rocky", "DOMAIN\\rocky"). Never fails loudly.
pub fn file_owner(path: &Path) -> Option<String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let uid = std::fs::symlink_metadata(path).ok()?.uid();
        let mut buf = vec![0 as libc::c_char; 4096];
        // SAFETY: passwd and buf outlive the call; result is checked
        // before reading; pw_name points into buf.
        unsafe {
            let mut pwd: libc::passwd = std::mem::zeroed();
            let mut result: *mut libc::passwd = std::ptr::null_mut();
            let rc = libc::getpwuid_r(uid, &mut pwd, buf.as_mut_ptr(), buf.len(), &mut result);
            if rc == 0 && !result.is_null() && !pwd.pw_name.is_null() {
                return Some(std::ffi::CStr::from_ptr(pwd.pw_name).to_string_lossy().into_owned());
            }
        }
        Some(format!("user #{uid}"))
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Foundation::{LocalFree, ERROR_SUCCESS};
        use windows_sys::Win32::Security::Authorization::{GetNamedSecurityInfoW, SE_FILE_OBJECT};
        use windows_sys::Win32::Security::{LookupAccountSidW, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SID_NAME_USE};
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
        let mut owner: PSID = std::ptr::null_mut();
        let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        // SAFETY: wide is NUL-terminated; out-pointers are valid; the
        // security descriptor is freed with LocalFree as documented, and
        // `owner` points into it, so it's only used before the free.
        unsafe {
            let rc = GetNamedSecurityInfoW(
                wide.as_ptr(),
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION,
                &mut owner,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut sd,
            );
            if rc != ERROR_SUCCESS || owner.is_null() {
                if !sd.is_null() {
                    LocalFree(sd);
                }
                return None;
            }
            let mut name = [0u16; 256];
            let mut domain = [0u16; 256];
            let mut name_len = name.len() as u32;
            let mut domain_len = domain.len() as u32;
            let mut kind: SID_NAME_USE = 0;
            let ok = LookupAccountSidW(
                std::ptr::null(),
                owner,
                name.as_mut_ptr(),
                &mut name_len,
                domain.as_mut_ptr(),
                &mut domain_len,
                &mut kind,
            ) != 0;
            LocalFree(sd);
            if !ok {
                return None;
            }
            let n = String::from_utf16_lossy(&name[..name_len as usize]);
            let d = String::from_utf16_lossy(&domain[..domain_len as usize]);
            Some(if d.is_empty() { n } else { format!("{d}\\{n}") })
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = path;
        None
    }
}

/// Windows: the share an archive recorded as "<share> on <server>".
pub fn network_share(name: &str) -> Option<PathBuf> {
    if Platform::current() != Platform::Windows {
        return None;
    }
    let (share, server) = name.rsplit_once(" on ").filter(|(a, b)| !a.is_empty() && !b.is_empty())?;
    Some(PathBuf::from(format!(r"\\{server}\{share}")))
}

/// Finds a mounted volume/drive by the name recorded on another computer.
/// Never contacts a network share (see `network_share`): the name comes
/// from an archive, and Windows signs in to whatever server it names.
pub fn find_volume(name: &str) -> Option<PathBuf> {
    match Platform::current() {
        Platform::Windows => {
            // By name only. A drive without one was recorded by its letter,
            // which says nothing here: E: can be any stick.
            other_drives().into_iter().find(|root| {
                let label = volume_label(root).unwrap_or_default();
                crate::paths::name_key(&label) == crate::paths::name_key(name)
            })
        }
        _ => {
            let p = PathBuf::from("/Volumes").join(name);
            if p.is_dir() {
                Some(p)
            } else {
                None
            }
        }
    }
}

/// Folders with apps' settings that may have been moved elsewhere (Windows).
pub fn settings_folders() -> Vec<PathBuf> {
    if !cfg!(windows) {
        return vec![];
    }
    [dirs::config_dir(), dirs::data_local_dir(), std::env::var("ProgramData").ok().map(PathBuf::from)].into_iter().flatten().collect()
}

/// Folders whose contents the system opens by itself.
pub fn startup_folders(home: &Path) -> Vec<PathBuf> {
    if cfg!(windows) {
        let tail = |base: PathBuf| base.join(r"Microsoft\Windows\Start Menu\Programs\Startup");
        let mut v: Vec<PathBuf> = settings_folders().into_iter().map(tail).collect();
        v.extend(windows_startup_folders());
        return v;
    }
    let mut v = vec![home.join("Library/LaunchAgents")];
    v.extend(["/Library/LaunchAgents", "/Library/LaunchDaemons", "/Library/StartupItems"].map(PathBuf::from));
    v
}

/// Where Windows says they are (they can be moved).
fn windows_startup_folders() -> Vec<PathBuf> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Com::CoTaskMemFree;
        use windows_sys::Win32::UI::Shell::{FOLDERID_CommonStartup, FOLDERID_Startup, SHGetKnownFolderPath};
        [FOLDERID_Startup, FOLDERID_CommonStartup]
            .iter()
            .filter_map(|id| {
                let mut out: *mut u16 = std::ptr::null_mut();
                // SAFETY: on success `out` is a NUL-terminated string that
                // is freed once; the call allows freeing null too.
                unsafe {
                    let ok = SHGetKnownFolderPath(id, 0, std::ptr::null_mut(), &mut out) == 0 && !out.is_null();
                    let text = ok.then(|| {
                        let len = (0..32_768).take_while(|i| *out.add(*i) != 0).count();
                        String::from_utf16_lossy(std::slice::from_raw_parts(out, len))
                    });
                    CoTaskMemFree(out.cast());
                    text.map(PathBuf::from)
                }
            })
            .collect()
    }
    #[cfg(not(windows))]
    vec![]
}

/// Windows: every connected drive except the one Windows runs from, which
/// isn't always C:.
pub fn other_drives() -> Vec<PathBuf> {
    if !cfg!(windows) {
        return vec![];
    }
    let system = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into()).to_ascii_uppercase();
    drive_letters(&system).map(|l| PathBuf::from(format!("{l}:\\"))).filter(|root| root.is_dir()).collect()
}

/// C to Z (A and B are floppy drives) without the system drive ("D:").
fn drive_letters(system: &str) -> impl Iterator<Item = char> + '_ {
    ('C'..='Z').filter(|l| !system.starts_with(*l))
}

/// Windows volume label for a drive root.
pub fn volume_label(root: &Path) -> Option<String> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::GetVolumeInformationW;
        let wide: Vec<u16> = root.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
        let mut name = [0u16; 261];
        // SAFETY: buffers sized as declared; input NUL-terminated.
        let ok = unsafe {
            GetVolumeInformationW(
                wide.as_ptr(),
                name.as_mut_ptr(),
                name.len() as u32,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                0,
            ) != 0
        };
        if !ok {
            return None;
        }
        let len = name.iter().position(|&c| c == 0).unwrap_or(name.len());
        Some(String::from_utf16_lossy(&name[..len]))
    }
    #[cfg(not(windows))]
    {
        let _ = root;
        None
    }
}

/// System locations that are never treated as show files.
pub fn system_prefixes() -> Vec<PathBuf> {
    match Platform::current() {
        Platform::Macos => ["/System", "/Library", "/Applications", "/private", "/var", "/usr", "/bin", "/sbin", "/opt", "/dev", "/cores"]
            .iter()
            .map(PathBuf::from)
            .collect(),
        Platform::Windows => {
            let mut v = vec![windows_system32().parent().map(Path::to_path_buf).unwrap_or_default()];
            for var in ["ProgramFiles", "ProgramFiles(x86)", "ProgramData"] {
                if let Some(p) = std::env::var_os(var) {
                    v.push(PathBuf::from(p));
                }
            }
            v
        }
        Platform::Other => vec![PathBuf::from("/usr"), PathBuf::from("/etc"), PathBuf::from("/proc"), PathBuf::from("/sys")],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn network_shares_are_named() {
        assert_eq!(unc_share(r"\\NAS\Shows\Loops\a.mov").as_deref(), Some(r"\\NAS\Shows"));
        assert_eq!(unc_share(r"\\?\C:\very\long"), None);
        assert_eq!(unc_share(r"C:\Users"), None);
        assert_eq!(unc_share(r"\\NAS"), None);
    }

    #[test]
    fn reg_values() {
        assert_eq!(parse_reg_data("0x1"), "1");
        assert_eq!(parse_reg_data("0x10"), "16");
        assert_eq!(parse_reg_data("Windows 11 Pro"), "Windows 11 Pro");
    }
}
