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
                reg_query(cv, "ProductName").unwrap_or_else(|| "Windows".into()),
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
        return (VersionDifference::Build, build_a.cmp(build_b));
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
    pub cloud_provider: Option<String>,
    pub writable: bool,
    /// Same value for folders on the same drive.
    pub drive_id: String,
}

/// Free space and file system type for a folder.
pub fn destination_info(dir: &Path) -> DestinationInfo {
    let (available, fs_name) = volume_facts(dir);
    let is_fat = fs_name.eq_ignore_ascii_case("msdos")
        || fs_name.eq_ignore_ascii_case("fat32")
        || fs_name.eq_ignore_ascii_case("vfat")
        || fs_name.eq_ignore_ascii_case("fat");
    let probe = dir.join(format!(".roadie-write-test-{}", util::new_id()));
    let writable = std::fs::write(&probe, b"x").is_ok();
    let _ = std::fs::remove_file(&probe);
    DestinationInfo {
        path: dir.to_string_lossy().into_owned(),
        available_bytes: available,
        file_system: fs_name,
        max_file_bytes: if is_fat { Some((4u64 << 30) - 1) } else { None },
        cloud_provider: crate::readiness::cloud_provider(dir),
        writable,
        drive_id: crate::space::drive_id(dir),
    }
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

/// Folders of cloud storage apps on this computer.
pub fn cloud_folders(home: &Path) -> Vec<(String, PathBuf)> {
    let mut out = Vec::new();
    let cloud_root = home.join("Library/CloudStorage");
    if let Ok(rd) = std::fs::read_dir(&cloud_root) {
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            if n.starts_with("Dropbox") || n.starts_with("OneDrive") || n.starts_with("GoogleDrive") {
                out.push((n.split('-').next().unwrap_or(&n).to_string(), e.path()));
            }
        }
    }
    for name in ["Dropbox", "OneDrive"] {
        let p = home.join(name);
        if p.is_dir() {
            out.push((name.to_string(), p));
        }
    }
    if let Ok(od) = std::env::var("OneDrive") {
        let p = PathBuf::from(od);
        if p.is_dir() && !out.iter().any(|(_, q)| q == &p) {
            out.push(("OneDrive".into(), p));
        }
    }
    out
}

/// Suggested destinations: cloud folders, removable/other drives, Desktop.
pub fn discover_destinations(home: &Path) -> Vec<(String, PathBuf)> {
    let mut out = cloud_folders(home);
    match Platform::current() {
        Platform::Macos => {
            if let Ok(rd) = std::fs::read_dir("/Volumes") {
                for e in rd.flatten() {
                    let p = e.path();
                    if p.read_link().is_err() && p.is_dir() {
                        out.push((format!("Drive: {}", e.file_name().to_string_lossy()), p));
                    }
                }
            }
        }
        Platform::Windows => {
            let system_drive = std::env::var("SystemDrive").unwrap_or_default().to_ascii_uppercase();
            for letter in b'D'..=b'Z' {
                let root = format!("{}:\\", letter as char);
                if Path::new(&root).is_dir() && !root.to_ascii_uppercase().starts_with(&system_drive) {
                    out.push((format!("Drive {}:", letter as char), PathBuf::from(root)));
                }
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
    }

    #[test]
    fn destination_here() {
        let info = destination_info(&std::env::temp_dir());
        assert!(info.writable);
        assert!(info.available_bytes.unwrap_or(0) > 0);
    }
}
