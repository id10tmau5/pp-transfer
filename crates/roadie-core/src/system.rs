// =============================================================================
// File        : system.rs
// Project     : Roadie for ProPresenter (https://github.com/id10tmau5/roadie-pp)
// Description : Facts about this computer: a system snapshot (recorded in
//               every archive's provenance), ProPresenter's version, any-
//               level version comparison, and destination checks (free
//               space, FAT32 limits, cloud folders).
// Author      : Rocky Cooper (id10tmau5)
// Version     : 1.0.0
// Created     : 2026-12-21
// License     : MIT
// =============================================================================

use crate::model::{Locations, Platform};
use crate::platform::{defaults_read, powershell, reg_query};
use crate::support::run_tool;
use crate::util;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// An installed ProPresenter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppVersionInfo {
    pub version: String,
    pub build: String,
    pub bundle_id: String,
    pub path: String,
}

/// Who and what a computer is (recorded in archives and fleet files).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SystemSnapshot {
    pub platform: Platform,
    pub computer_name: String,
    pub hardware_model: String,
    /// Stable machine identifier (macOS hardware UUID / Windows MachineGuid);
    /// empty when turned off in Settings.
    pub hardware_id: String,
    pub os_name: String,
    pub os_version: String,
    pub os_build: String,
    pub architecture: String,
    pub user_name: String,
    pub pro_presenter: Option<AppVersionInfo>,
    pub data_folder: String,
    pub support_folder: String,
    /// Installed font families (may be empty when turned off).
    pub font_families: Vec<String>,
    pub captured_at: String,
}

impl SystemSnapshot {
    /// Stable ID for remembering this computer.
    pub fn system_id(&self) -> String {
        if self.hardware_id.is_empty() {
            format!("name:{}", self.computer_name)
        } else {
            format!("hw:{}", self.hardware_id)
        }
    }
}

/// "Apple Silicon", "Intel", "x64", "ARM64" (correct under Rosetta).
pub fn architecture() -> String {
    match Platform::current() {
        Platform::Macos => {
            let arm = run_tool("/usr/sbin/sysctl", &["-n", "hw.optional.arm64"]).map(|o| o.stdout.trim() == "1").unwrap_or(false);
            if arm { "Apple Silicon" } else { "Intel" }.to_string()
        }
        Platform::Windows => {
            let arch = std::env::var("PROCESSOR_ARCHITEW6432").or_else(|_| std::env::var("PROCESSOR_ARCHITECTURE")).unwrap_or_default();
            match arch.to_ascii_uppercase().as_str() {
                "ARM64" => "ARM64".to_string(),
                "AMD64" => "x64".to_string(),
                other => other.to_string(),
            }
        }
        Platform::Other => std::env::consts::ARCH.to_string(),
    }
}

/// Finds ProPresenter and reads its version.
pub fn find_propresenter() -> Option<AppVersionInfo> {
    match Platform::current() {
        Platform::Macos => {
            let mut candidates: Vec<PathBuf> = vec!["/Applications/ProPresenter.app".into(), "/Applications/ProPresenter 7.app".into()];
            if let Ok(rd) = std::fs::read_dir("/Applications") {
                for e in rd.flatten() {
                    let n = e.file_name().to_string_lossy().into_owned();
                    if n.starts_with("ProPresenter") && n.ends_with(".app") {
                        candidates.push(e.path());
                    }
                }
            }
            for app in candidates {
                let info = app.join("Contents/Info");
                let info_s = info.to_string_lossy();
                if let Some(version) = defaults_read(&info_s, "CFBundleShortVersionString") {
                    return Some(AppVersionInfo {
                        build: defaults_read(&info_s, "CFBundleVersion").unwrap_or_else(|| "unknown".into()),
                        bundle_id: defaults_read(&info_s, "CFBundleIdentifier").unwrap_or_else(|| "unknown".into()),
                        version,
                        path: app.to_string_lossy().into_owned(),
                    });
                }
            }
            None
        }
        Platform::Windows => {
            let script = "Get-ItemProperty -Path 'HKLM:\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\*','HKLM:\\SOFTWARE\\WOW6432Node\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\*','HKCU:\\Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\*' -ErrorAction SilentlyContinue | Where-Object { $_.PSObject.Properties['DisplayName'] -and $_.DisplayName -like 'ProPresenter*' } | Select-Object -First 1 DisplayName,DisplayVersion,InstallLocation | ConvertTo-Json -Compress";
            let out = powershell(script)?;
            let v: serde_json::Value = serde_json::from_str(out.trim()).ok()?;
            let version = v.get("DisplayVersion")?.as_str()?.to_string();
            Some(AppVersionInfo {
                build: version.clone(),
                version,
                bundle_id: v.get("DisplayName").and_then(|x| x.as_str()).unwrap_or("ProPresenter").to_string(),
                path: v.get("InstallLocation").and_then(|x| x.as_str()).unwrap_or("").to_string(),
            })
        }
        Platform::Other => None,
    }
}

/// Takes a snapshot of this computer.
pub fn snapshot(loc: &Locations, include_hardware_id: bool, include_fonts: bool) -> SystemSnapshot {
    let (computer_name, model, hw_id, os_name, os_version, os_build) = match Platform::current() {
        Platform::Macos => {
            let get = |p: &str, a: &[&str]| run_tool(p, a).map(|o| o.stdout.trim().to_string()).unwrap_or_default();
            let ioreg = get("/usr/sbin/ioreg", &["-rd1", "-c", "IOPlatformExpertDevice"]);
            let uuid = ioreg.lines().find(|l| l.contains("IOPlatformUUID")).and_then(|l| l.split('"').nth(3)).unwrap_or("").to_string();
            (
                get("/usr/sbin/scutil", &["--get", "ComputerName"]),
                get("/usr/sbin/sysctl", &["-n", "hw.model"]),
                uuid,
                "macOS".to_string(),
                get("/usr/bin/sw_vers", &["-productVersion"]),
                get("/usr/bin/sw_vers", &["-buildVersion"]),
            )
        }
        Platform::Windows => {
            let cv = r"HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion";
            let build = reg_query(cv, "CurrentBuildNumber").unwrap_or_default();
            let ubr = reg_query(cv, "UBR").unwrap_or_default();
            let model = powershell("(Get-CimInstance Win32_ComputerSystem).Model").map(|s| s.trim().to_string()).unwrap_or_default();
            (
                std::env::var("COMPUTERNAME").unwrap_or_default(),
                model,
                reg_query(r"HKLM\SOFTWARE\Microsoft\Cryptography", "MachineGuid").unwrap_or_default(),
                windows_name(&reg_query(cv, "ProductName").unwrap_or_else(|| "Windows".into()), &build),
                reg_query(cv, "DisplayVersion").unwrap_or_default(),
                if ubr.is_empty() { build } else { format!("{build}.{ubr}") },
            )
        }
        Platform::Other => (
            std::env::var("HOSTNAME").unwrap_or_else(|_| "this computer".into()),
            String::new(),
            String::new(),
            std::env::consts::OS.to_string(),
            String::new(),
            String::new(),
        ),
    };
    let font_families = if include_fonts {
        let mut f: Vec<String> = crate::fonts::installed(&loc.home).into_values().map(|i| i.family).collect();
        f.sort();
        f.dedup();
        f
    } else {
        vec![]
    };
    SystemSnapshot {
        platform: Platform::current(),
        computer_name,
        hardware_model: model,
        hardware_id: if include_hardware_id { hw_id } else { String::new() },
        os_name,
        os_version,
        os_build,
        architecture: architecture(),
        user_name: std::env::var("USER").or_else(|_| std::env::var("USERNAME")).unwrap_or_default(),
        pro_presenter: find_propresenter(),
        data_folder: loc.docs.to_string_lossy().into_owned(),
        support_folder: loc.support.to_string_lossy().into_owned(),
        font_families,
        captured_at: util::now_rfc3339(),
    }
}

/// Windows 11 still calls itself "Windows 10 Pro" where this name is kept.
/// (Windows Server has high build numbers too, and its own right name.)
fn windows_name(product: &str, build: &str) -> String {
    if build.parse::<u32>().is_ok_and(|b| b >= 22_000) {
        product.replace("Windows 10", "Windows 11")
    } else {
        product.to_string()
    }
}

// MARK: - Versions --------------------------------------------------------------

/// How far apart two versions are.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum VersionDifference {
    Same,
    Build,
    Patch,
    Minor,
    Major,
    Unknown,
}

/// Compares two Windows computers by build ("26200.1234"): versions like
/// "25H2" can't be ordered. Another build number is another release.
pub fn compare_windows(build_a: &str, build_b: &str) -> (VersionDifference, std::cmp::Ordering) {
    let split = |b: &str| {
        let (build, update) = b.trim().split_once('.').unwrap_or((b.trim(), "0"));
        Some((build.parse::<u64>().ok()?, update.parse::<u64>().ok()?))
    };
    match (split(build_a), split(build_b)) {
        (Some(a), Some(b)) if a == b => (VersionDifference::Same, std::cmp::Ordering::Equal),
        (Some(a), Some(b)) if a.0 == b.0 => (VersionDifference::Build, a.cmp(&b)),
        (Some(a), Some(b)) => (VersionDifference::Minor, a.cmp(&b)),
        _ if !build_a.is_empty() && build_a == build_b => (VersionDifference::Same, std::cmp::Ordering::Equal),
        _ => (VersionDifference::Unknown, std::cmp::Ordering::Equal),
    }
}

/// Compares dotted versions ("7.16.2", "21.3.1") and builds.
pub fn compare_versions(a: &str, b: &str, build_a: &str, build_b: &str) -> (VersionDifference, std::cmp::Ordering) {
    fn parts(v: &str) -> Option<Vec<u64>> {
        let p: Vec<u64> = v.trim().split('.').map(|x| x.trim().parse().ok()).collect::<Option<Vec<_>>>()?;
        if p.is_empty() {
            None
        } else {
            Some(p)
        }
    }
    let (Some(pa), Some(pb)) = (parts(a), parts(b)) else {
        return (VersionDifference::Unknown, std::cmp::Ordering::Equal);
    };
    let at = |v: &Vec<u64>, i: usize| v.get(i).copied().unwrap_or(0);
    for (i, level) in [(0, VersionDifference::Major), (1, VersionDifference::Minor), (2, VersionDifference::Patch)] {
        if at(&pa, i) != at(&pb, i) {
            return (level, at(&pa, i).cmp(&at(&pb, i)));
        }
    }
    let extra = pa.len().max(pb.len());
    for i in 3..extra {
        if at(&pa, i) != at(&pb, i) {
            return (VersionDifference::Patch, at(&pa, i).cmp(&at(&pb, i)));
        }
    }
    if build_a != build_b && !build_a.is_empty() && !build_b.is_empty() {
        let order = match (parts(build_a), parts(build_b)) {
            (Some(a), Some(b)) => a.cmp(&b),
            _ => build_a.cmp(build_b),
        };
        return (VersionDifference::Build, order);
    }
    (VersionDifference::Same, std::cmp::Ordering::Equal)
}

// MARK: - Destinations ----------------------------------------------------------

/// Facts about a destination folder.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DestinationInfo {
    pub path: String,
    pub available_bytes: Option<u64>,
    pub file_system: String,
    /// FAT32 can't hold files of 4 GiB or more.
    pub max_file_bytes: Option<u64>,
    /// The cloud service this folder belongs to.
    pub cloud_provider: Option<String>,
    /// That service's own drive: its free space says nothing about the cloud.
    pub virtual_drive: bool,
    /// The path to show (without the e-mail address a cloud folder can have).
    pub shown: String,
    pub writable: bool,
    /// Not writable because macOS asks first, and the answer was no.
    pub blocked_by_privacy: bool,
    /// Same value for folders on the same drive.
    pub drive_id: String,
}

/// Free space and file system type for a folder, without writing anything:
/// for lists of places nobody has chosen yet.
pub fn place_info(dir: &Path) -> DestinationInfo {
    let (available, fs_name) = volume_facts(dir);
    let is_fat = ["msdos", "fat32", "vfat", "fat"].iter().any(|n| fs_name.eq_ignore_ascii_case(n));
    let cloud = crate::cloud::place_of(dir);
    let virtual_drive = cloud.as_ref().is_some_and(|c| c.virtual_drive);
    DestinationInfo {
        path: dir.to_string_lossy().into_owned(),
        available_bytes: available.filter(|_| !virtual_drive),
        file_system: fs_name,
        max_file_bytes: if is_fat && !virtual_drive { Some((4u64 << 30) - 1) } else { None },
        cloud_provider: cloud.map(|c| c.name),
        virtual_drive,
        shown: crate::cloud::shown(dir),
        writable: true,
        blocked_by_privacy: false,
        drive_id: crate::space::drive_id(dir),
    }
}

/// The same for a folder someone chose, and whether Roadie can write there
/// (a tiny test file, removed at once).
pub fn destination_info(dir: &Path) -> DestinationInfo {
    let probe = dir.join(format!(".roadie-write-test-{}", util::new_id()));
    let written = std::fs::write(&probe, b"x");
    let _ = std::fs::remove_file(&probe);
    let mut info = place_info(dir);
    info.writable = written.is_ok();
    // EPERM is macOS' privacy protection; EACCES would be ordinary permissions.
    info.blocked_by_privacy = cfg!(target_os = "macos") && written.is_err_and(|e| e.raw_os_error() == Some(1));
    info
}

/// Where a folder's drive stands, without writing anything: for places
/// nobody has agreed to change yet.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FreeSpace {
    pub available_bytes: Option<u64>,
    pub drive_id: String,
}

pub fn free_space(dir: &Path) -> FreeSpace {
    let here = crate::space::existing_ancestor(dir);
    FreeSpace { available_bytes: volume_facts(&here).0, drive_id: crate::space::drive_id(&here) }
}

/// Free space and file system name (no writing).
pub fn volume_facts(dir: &Path) -> (Option<u64>, String) {
    #[cfg(unix)]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        let Ok(c) = CString::new(dir.as_os_str().as_bytes()) else { return (None, String::new()) };
        // SAFETY: c is a valid NUL-terminated path; the struct is zeroed
        // and only read after a successful call.
        unsafe {
            // statfs on a Mac: its statvfs counts blocks in 32 bits, which is
            // too small for very large drives.
            #[cfg(target_os = "macos")]
            {
                let mut f: libc::statfs = std::mem::zeroed();
                if libc::statfs(c.as_ptr(), &mut f) != 0 {
                    return (None, String::new());
                }
                let name = std::ffi::CStr::from_ptr(f.f_fstypename.as_ptr()).to_string_lossy().into_owned();
                (Some(f.f_bavail.saturating_mul(u64::from(f.f_bsize))), name)
            }
            #[cfg(not(target_os = "macos"))]
            {
                let mut s: libc::statvfs = std::mem::zeroed();
                let ok = libc::statvfs(c.as_ptr(), &mut s) == 0;
                (ok.then(|| s.f_bavail as u64 * s.f_frsize as u64), String::new())
            }
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::{GetDiskFreeSpaceExW, GetVolumeInformationW, GetVolumePathNameW};
        let wide: Vec<u16> = dir.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
        let mut free: u64 = 0;
        let mut root = [0u16; 261];
        let mut fs_name = [0u16; 64];
        // SAFETY: buffers are sized as declared and NUL-terminated input.
        unsafe {
            let ok = GetDiskFreeSpaceExW(wide.as_ptr(), &mut free, std::ptr::null_mut(), std::ptr::null_mut()) != 0;
            let mut name = String::new();
            if GetVolumePathNameW(wide.as_ptr(), root.as_mut_ptr(), root.len() as u32) != 0
                && GetVolumeInformationW(
                    root.as_ptr(),
                    std::ptr::null_mut(),
                    0,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    fs_name.as_mut_ptr(),
                    fs_name.len() as u32,
                ) != 0
            {
                let len = fs_name.iter().position(|&c| c == 0).unwrap_or(fs_name.len());
                name = String::from_utf16_lossy(&fs_name[..len]);
            }
            (if ok { Some(free) } else { None }, name)
        }
    }
}

/// Suggested destinations: cloud folders, removable/other drives, Desktop.
/// Only looks; nothing is written.
pub fn discover_destinations(home: &Path) -> Vec<(String, PathBuf)> {
    let cloud = crate::cloud::places(home);
    let is_cloud = |p: &Path| cloud.iter().any(|c| c.root == p);
    let mut out: Vec<(String, PathBuf)> = cloud.iter().map(|c| (c.name.clone(), c.root.clone())).collect();
    match Platform::current() {
        Platform::Macos => {
            if let Ok(rd) = std::fs::read_dir("/Volumes") {
                for e in rd.flatten() {
                    let p = e.path();
                    if p.read_link().is_err() && p.is_dir() && !is_cloud(&p) {
                        out.push((format!("Drive: {}", e.file_name().to_string_lossy()), p));
                    }
                }
            }
        }
        Platform::Windows => {
            for root in crate::platform::other_drives().into_iter().filter(|r| !is_cloud(r)) {
                let letter = root.to_string_lossy().chars().take(2).collect::<String>();
                let label = crate::platform::volume_label(&root).filter(|l| !l.trim().is_empty());
                out.push((label.map_or(format!("Drive {letter}"), |l| format!("Drive {letter} ({l})")), root));
            }
        }
        Platform::Other => {}
    }
    if let Some(d) = dirs::desktop_dir() {
        out.push(("Desktop".into(), d));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cmp::Ordering::*;

    #[test]
    fn versions() {
        assert_eq!(compare_versions("7.16.2", "7.16.2", "1", "1").0, VersionDifference::Same);
        assert_eq!(compare_versions("7.16.2", "7.16.2", "1", "2").0, VersionDifference::Build);
        assert_eq!(compare_versions("7.16.2", "7.16.3", "", "").0, VersionDifference::Patch);
        assert_eq!(compare_versions("7.17", "7.16.9", "", ""), (VersionDifference::Minor, Greater));
        assert_eq!(compare_versions("21.3.1", "7.16", "", ""), (VersionDifference::Major, Greater));
        assert_eq!(compare_versions("7.16.2.1", "7.16.2", "", "").0, VersionDifference::Patch);
        assert_eq!(compare_versions("beta", "7", "", "").0, VersionDifference::Unknown);
        assert_eq!(compare_versions("7", "7", "1000", "999"), (VersionDifference::Build, Greater), "builds are numbers");
    }

    #[test]
    fn windows_versions_compare_by_build() {
        assert_eq!(compare_windows("26200.1", "26200.1").0, VersionDifference::Same);
        assert_eq!(compare_windows("26200.1000", "26200.999"), (VersionDifference::Build, Greater));
        assert_eq!(compare_windows("26100.1", "26200.1"), (VersionDifference::Minor, Less));
        assert_eq!(compare_windows("", "26200.1").0, VersionDifference::Unknown);
        assert_eq!(windows_name("Windows 10 Pro", "26200"), "Windows 11 Pro");
        assert_eq!(windows_name("Windows 10 Pro", "19045"), "Windows 10 Pro");
        assert_eq!(windows_name("Windows Server 2025 Datacenter", "26100"), "Windows Server 2025 Datacenter");
    }

    #[test]
    fn destination_here() {
        let info = destination_info(&std::env::temp_dir());
        assert!(info.writable);
        assert!(info.available_bytes.unwrap_or(0) > 0);
    }
}
