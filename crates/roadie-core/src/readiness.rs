// =============================================================================
// File        : readiness.rs
// Project     : Roadie for ProPresenter (https://github.com/id10tmau5/roadie-pp)
// Description : Read-only "is this computer ready for Sunday?" checks:
//               automatic updates (OS and ProPresenter), backups (Time
//               Machine / File History), online-only cloud files, NDI,
//               Planning Center, Bibles and (experimental) the license.
//               Nothing here ever changes a setting; each item says what was
//               found and where to change it.
// Author      : Rocky Cooper (id10tmau5)
// Version     : 1.0.0
// Created     : 2026-12-21
// License     : MIT
// =============================================================================

use crate::model::{Locations, Platform};
use crate::platform;
use crate::scan;
use crate::util;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ReadinessStatus {
    Attention,
    Unknown,
    Info,
    Ok,
    Skipped,
}

impl ReadinessStatus {
    pub fn title(self) -> &'static str {
        match self {
            Self::Ok => "Good",
            Self::Info => "FYI",
            Self::Unknown => "Couldn't tell",
            Self::Attention => "Needs a look",
            Self::Skipped => "Check turned off",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ReadinessCheck {
    OsUpdates,
    ProPresenterUpdates,
    Backups,
    CloudFolders,
    Ndi,
    PlanningCenter,
    Bibles,
    License,
}

impl ReadinessCheck {
    pub const ALL: [ReadinessCheck; 8] = [
        Self::OsUpdates,
        Self::ProPresenterUpdates,
        Self::Backups,
        Self::CloudFolders,
        Self::Ndi,
        Self::PlanningCenter,
        Self::Bibles,
        Self::License,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::OsUpdates => "osUpdates",
            Self::ProPresenterUpdates => "proPresenterUpdates",
            Self::Backups => "backups",
            Self::CloudFolders => "cloudFolders",
            Self::Ndi => "ndi",
            Self::PlanningCenter => "planningCenter",
            Self::Bibles => "bibles",
            Self::License => "license",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|c| c.as_str() == s)
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::OsUpdates => {
                if Platform::current() == Platform::Windows {
                    "Windows automatic updates"
                } else {
                    "macOS automatic updates"
                }
            }
            Self::ProPresenterUpdates => "ProPresenter automatic updates",
            Self::Backups => {
                if Platform::current() == Platform::Windows {
                    "Backups (File History)"
                } else {
                    "Backups (Time Machine)"
                }
            }
            Self::CloudFolders => "Cloud folders (Dropbox, OneDrive, iCloud)",
            Self::Ndi => "NDI",
            Self::PlanningCenter => "Planning Center",
            Self::Bibles => "Bibles",
            Self::License => "ProPresenter license",
        }
    }

    /// Experimental checks are off unless turned on in Settings.
    pub fn is_experimental(self) -> bool {
        self == Self::License
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadinessItem {
    pub check: ReadinessCheck,
    pub title: String,
    pub status: ReadinessStatus,
    pub summary: String,
    pub detail: Option<String>,
    /// Where to change it (never done automatically).
    pub how_to_change: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadinessReport {
    pub items: Vec<ReadinessItem>,
    pub captured_at: String,
    pub bibles: Vec<String>,
}

impl ReadinessReport {
    pub fn item(&self, c: ReadinessCheck) -> Option<&ReadinessItem> {
        self.items.iter().find(|i| i.check == c)
    }
    pub fn needs_attention(&self) -> Vec<&ReadinessItem> {
        self.items.iter().filter(|i| i.status == ReadinessStatus::Attention).collect()
    }
}

/// Settings a check reads. Faked in tests.
pub trait SettingsReader {
    /// macOS: `defaults read domain key`; Windows: registry "HKLM\...\Key" + value.
    fn value(&self, domain: &str, key: &str) -> Option<String>;
    /// Output of a read-only status tool (tmutil, File History, ...).
    fn tool(&self, which: &str) -> Option<String>;
}

pub struct SystemSettingsReader;

impl SettingsReader for SystemSettingsReader {
    fn value(&self, domain: &str, key: &str) -> Option<String> {
        match Platform::current() {
            Platform::Macos => platform::defaults_read(domain, key),
            Platform::Windows => platform::reg_query(domain, key),
            Platform::Other => None,
        }
    }

    fn tool(&self, which: &str) -> Option<String> {
        match (Platform::current(), which) {
            (Platform::Macos, "backup") => crate::support::run_tool("/usr/bin/tmutil", &["destinationinfo"])
                .ok()
                .map(|o| format!("status={}\n{}{}", o.status, o.stdout, o.stderr)),
            (Platform::Windows, "backup") => platform::powershell(
                "$s = Get-Service -Name fhsvc -ErrorAction SilentlyContinue; \
                 $cfg = Test-Path (Join-Path ([Environment]::GetFolderPath('LocalApplicationData')) 'Microsoft\\Windows\\FileHistory\\Configuration'); \
                 'service=' + $(if ($s) { $s.Status } else { 'missing' }) + \"`nconfigured=\" + $cfg",
            ),
            _ => None,
        }
    }
}

#[derive(Default)]
pub struct ReadinessOptions {
    pub skipped: BTreeSet<ReadinessCheck>,
    pub experimental: BTreeSet<ReadinessCheck>,
    pub cloud_folders: Vec<PathBuf>,
}

fn truthy(v: &Option<String>) -> Option<bool> {
    v.as_ref().map(|s| matches!(s.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
}

fn item(check: ReadinessCheck, status: ReadinessStatus, summary: &str, detail: Option<String>, how: Option<&str>) -> ReadinessItem {
    ReadinessItem {
        check,
        title: check.title().to_string(),
        status,
        summary: summary.to_string(),
        detail: detail.filter(|d| !d.is_empty()),
        how_to_change: how.map(str::to_string),
    }
}

pub struct ReadinessChecker<'a> {
    pub locations: &'a Locations,
    pub reader: &'a dyn SettingsReader,
    pub platform: Platform,
    pub ndi_paths: Vec<PathBuf>,
}

impl<'a> ReadinessChecker<'a> {
    pub fn new(locations: &'a Locations, reader: &'a dyn SettingsReader) -> Self {
        let ndi_paths = match Platform::current() {
            Platform::Macos => [
                "/Library/NDI SDK for Apple",
                "/Applications/NDI Tools",
                "/Applications/NDI Video Monitor.app",
                "/Library/Application Support/NewTek",
                "/usr/local/lib/libndi.dylib",
            ]
            .iter()
            .map(PathBuf::from)
            .collect(),
            Platform::Windows => {
                let pf = std::env::var_os("ProgramFiles").map(PathBuf::from).unwrap_or_default();
                vec![pf.join("NDI"), pf.join("NDI Tools"), pf.join("NewTek")]
            }
            Platform::Other => vec![],
        };
        ReadinessChecker { locations, reader, platform: Platform::current(), ndi_paths }
    }

    pub fn run(&self, options: &ReadinessOptions) -> ReadinessReport {
        let bibles = installed_bibles(self.locations);
        let mut items = Vec::new();
        for check in ReadinessCheck::ALL {
            if check.is_experimental() && !options.experimental.contains(&check) {
                continue;
            }
            if options.skipped.contains(&check) {
                items.push(item(check, ReadinessStatus::Skipped, "You turned this check off on this computer.", None, None));
                continue;
            }
            items.push(match check {
                ReadinessCheck::OsUpdates => self.os_updates(),
                ReadinessCheck::ProPresenterUpdates => self.propresenter_updates(),
                ReadinessCheck::Backups => self.backups(),
                ReadinessCheck::CloudFolders => cloud(&options.cloud_folders),
                ReadinessCheck::Ndi => self.ndi(),
                ReadinessCheck::PlanningCenter => item(
                    check,
                    ReadinessStatus::Info,
                    "Planning Center sign-ins don't move with files.",
                    Some("If you use Planning Center Services or Live, sign in on this computer and re-check the plan link.".into()),
                    Some("ProPresenter ▸ Settings ▸ Planning Center"),
                ),
                ReadinessCheck::Bibles => item(
                    check,
                    ReadinessStatus::Info,
                    &if bibles.is_empty() {
                        "No Bible modules found.".to_string()
                    } else {
                        format!("{} Bible module(s) installed.", bibles.len())
                    },
                    if bibles.is_empty() { None } else { Some(bibles.join(", ")) },
                    Some("Bibles are licensed per computer: download them inside ProPresenter (Bible panel ▸ Download)."),
                ),
                ReadinessCheck::License => self.license(),
            });
        }
        ReadinessReport { items, captured_at: util::now_rfc3339(), bibles }
    }

    fn os_updates(&self) -> ReadinessItem {
        let c = ReadinessCheck::OsUpdates;
        match self.platform {
            Platform::Windows => {
                let au = r"HKLM\SOFTWARE\Policies\Microsoft\Windows\WindowsUpdate\AU";
                let no_auto = truthy(&self.reader.value(au, "NoAutoUpdate"));
                let options = self.reader.value(au, "AUOptions");
                let start = self.reader.value(r"HKLM\SOFTWARE\Microsoft\WindowsUpdate\UX\Settings", "ActiveHoursStart");
                let end = self.reader.value(r"HKLM\SOFTWARE\Microsoft\WindowsUpdate\UX\Settings", "ActiveHoursEnd");
                let how = Some("Settings ▸ Windows Update ▸ Advanced options (active hours, pause updates)");
                let hours = match (start, end) {
                    (Some(s), Some(e)) => Some(format!("Active hours: {s}:00 to {e}:00 (Windows avoids restarting during these hours).")),
                    _ => None,
                };
                if no_auto == Some(true) {
                    return item(c, ReadinessStatus::Ok, "Automatic Windows updates are turned off by policy.", hours, how);
                }
                if options.as_deref() == Some("4") {
                    return item(
                        c,
                        ReadinessStatus::Attention,
                        "Windows installs updates automatically and may restart on a schedule.",
                        hours,
                        how,
                    );
                }
                item(c, ReadinessStatus::Attention, "Windows may install updates and restart outside active hours. Check active hours and pause updates before service day.", hours, how)
            }
            _ => {
                let d = "/Library/Preferences/com.apple.SoftwareUpdate";
                let install = truthy(&self.reader.value(d, "AutomaticallyInstallMacOSUpdates"));
                let download = truthy(&self.reader.value(d, "AutomaticDownload"));
                let how = Some("System Settings ▸ General ▸ Software Update ▸ Automatic updates (ⓘ)");
                let detail = download.map(|v| format!("Download new updates: {}", if v { "on" } else { "off" }));
                match install {
                    Some(true) => item(c, ReadinessStatus::Attention, "macOS may install updates and restart on its own.", detail, how),
                    Some(false) => item(c, ReadinessStatus::Ok, "macOS won't install updates by itself.", detail, how),
                    None => item(
                        c,
                        ReadinessStatus::Unknown,
                        "macOS's default is in use; check whether it installs updates automatically.",
                        detail,
                        how,
                    ),
                }
            }
        }
    }

    fn propresenter_updates(&self) -> ReadinessItem {
        let c = ReadinessCheck::ProPresenterUpdates;
        let how = Some("ProPresenter ▸ Settings ▸ General (Updates)");
        if self.platform == Platform::Windows {
            return item(
                c,
                ReadinessStatus::Unknown,
                "Roadie can't read ProPresenter's update setting on Windows yet.",
                Some("Check it in ProPresenter, and avoid updating right before a service.".into()),
                how,
            );
        }
        let Some(prefs) = &self.locations.prefs else {
            return item(c, ReadinessStatus::Unknown, "No ProPresenter preferences found.", None, how);
        };
        let domains: Vec<String> = scan::entries(prefs)
            .into_iter()
            .filter(|n| Locations::is_propresenter_prefs_file(n))
            .map(|n| prefs.join(n.trim_end_matches(".plist")).to_string_lossy().into_owned())
            .collect();
        if domains.is_empty() {
            return item(c, ReadinessStatus::Unknown, "No ProPresenter preferences found on this computer.", None, how);
        }
        let mut auto_install = None;
        let mut auto_check = None;
        for d in &domains {
            auto_install = auto_install.or(truthy(&self.reader.value(d, "SUAutomaticallyUpdate")));
            auto_check = auto_check.or(truthy(&self.reader.value(d, "SUEnableAutomaticChecks")));
        }
        match (auto_install, auto_check) {
            (Some(true), _) => item(
                c,
                ReadinessStatus::Attention,
                "ProPresenter downloads and installs updates automatically.",
                Some("A surprise update right before a service can change how a show behaves.".into()),
                how,
            ),
            (_, Some(true)) => item(c, ReadinessStatus::Info, "ProPresenter checks for updates and will ask before installing.", None, how),
            (_, Some(false)) => item(c, ReadinessStatus::Ok, "ProPresenter won't check for updates automatically.", None, how),
            _ => item(c, ReadinessStatus::Unknown, "ProPresenter's update setting isn't stored where Roadie can read it.", None, how),
        }
    }

    fn backups(&self) -> ReadinessItem {
        let c = ReadinessCheck::Backups;
        let tip = Some("Roadie's restore points cover what Roadie changes, not the rest of this computer. If you use another backup tool, skip this check (in the app's Readiness screen).".to_string());
        match self.platform {
            Platform::Windows => {
                let how = Some("Settings ▸ Backup (or Control Panel ▸ File History)");
                let Some(out) = self.reader.tool("backup") else {
                    return item(c, ReadinessStatus::Unknown, "Couldn't read the backup status.", tip, how);
                };
                if out.contains("configured=True") {
                    item(c, ReadinessStatus::Ok, "File History is set up for this user.", None, how)
                } else {
                    item(c, ReadinessStatus::Attention, "File History isn't set up for this user.", tip, how)
                }
            }
            _ => {
                let how = Some("System Settings ▸ General ▸ Time Machine");
                let Some(out) = self.reader.tool("backup") else {
                    return item(c, ReadinessStatus::Unknown, "Couldn't ask Time Machine for its status.", tip, how);
                };
                let disks = out.lines().filter(|l| l.trim_start().starts_with("Kind")).count();
                if disks == 0 && out.to_lowercase().contains("no destinations") {
                    return item(c, ReadinessStatus::Attention, "Time Machine has no backup disk set up.", tip, how);
                }
                if disks == 0 {
                    return item(
                        c,
                        ReadinessStatus::Unknown,
                        "Couldn't read Time Machine settings.",
                        Some("macOS may need to allow Roadie (Full Disk Access) to see them.".into()),
                        how,
                    );
                }
                let auto = truthy(&self.reader.value("/Library/Preferences/com.apple.TimeMachine", "AutoBackup"));
                if auto == Some(false) {
                    return item(
                        c,
                        ReadinessStatus::Attention,
                        &format!("Time Machine is set up ({disks} disk(s)) but automatic backups are off."),
                        None,
                        how,
                    );
                }
                item(c, ReadinessStatus::Ok, &format!("Time Machine is set up with {disks} backup disk(s)."), None, how)
            }
        }
    }

    fn ndi(&self) -> ReadinessItem {
        let found: Vec<String> = self.ndi_paths.iter().filter(|p| p.exists()).map(|p| p.display().to_string()).collect();
        if found.is_empty() {
            item(
                ReadinessCheck::Ndi,
                ReadinessStatus::Info,
                "No NDI software found on this computer.",
                Some(
                    "If the show uses NDI sources or outputs, install NDI Tools here and confirm each source appears in ProPresenter."
                        .into(),
                ),
                None,
            )
        } else {
            item(
                ReadinessCheck::Ndi,
                ReadinessStatus::Info,
                "NDI software is installed.",
                Some(format!(
                    "Found: {}. NDI sources depend on the network at each location: confirm every source appears before service.",
                    found.join(", ")
                )),
                None,
            )
        }
    }

    /// Best guess from the presence of license data; values are never read.
    fn license(&self) -> ReadinessItem {
        let c = ReadinessCheck::License;
        let hints = ["licen", "regist", "serial", "activat"];
        let mut evidence = 0usize;
        let mut roots = vec![self.locations.support.clone()];
        if self.platform == Platform::Windows {
            if let Some(pd) = std::env::var_os("ProgramData") {
                roots.push(PathBuf::from(pd).join("RenewedVision"));
            }
        }
        for r in &roots {
            evidence += scan::walk(r).files.iter().filter(|f| hints.iter().any(|h| f.relative.to_lowercase().contains(h))).count();
        }
        if let Some(prefs) = &self.locations.prefs {
            for n in scan::entries(prefs).into_iter().filter(|n| Locations::is_propresenter_prefs_file(n)) {
                if let Ok(data) = std::fs::read(prefs.join(&n)) {
                    let text = String::from_utf8_lossy(&data).to_lowercase();
                    evidence += hints.iter().filter(|h| text.contains(*h)).count();
                }
            }
        }
        let how = Some("ProPresenter ▸ Settings ▸ License (or the ProPresenter menu ▸ Registration)");
        if evidence > 0 {
            item(
                c,
                ReadinessStatus::Ok,
                "License information appears to be present (best guess).",
                Some("Experimental: Roadie only sees that license data exists, not whether it's valid.".into()),
                how,
            )
        } else {
            item(
                c,
                ReadinessStatus::Attention,
                "No license information found. ProPresenter may be unlicensed here.",
                Some("Experimental: an unlicensed ProPresenter shows a watermark on outputs. Confirm in ProPresenter.".into()),
                how,
            )
        }
    }
}

/// Bible module names installed on this computer.
pub fn installed_bibles(loc: &Locations) -> Vec<String> {
    let program_data = if Platform::current() == Platform::Windows {
        std::env::var_os("ProgramData").map(|pd| PathBuf::from(pd).join("RenewedVision"))
    } else {
        None
    };
    // Where ProPresenter keeps Bibles (fast); everything only if none are there.
    let mut known = vec![loc.support.join("RVBibles"), loc.support.join("Bibles"), loc.docs.join("Bibles")];
    known.extend(program_data.iter().map(|p| p.join("ProPresenter").join("Bibles")));
    let found = bibles_in(&known);
    if !found.is_empty() {
        return found;
    }
    let mut everywhere = vec![loc.support.clone(), loc.docs.clone()];
    everywhere.extend(program_data);
    bibles_in(&everywhere)
}

fn bibles_in(roots: &[PathBuf]) -> Vec<String> {
    let mut out = BTreeSet::new();
    for r in roots {
        for f in scan::walk(r).files {
            if f.path.extension().is_some_and(|e| e.eq_ignore_ascii_case("rvbible")) {
                if let Some(stem) = f.path.file_stem() {
                    out.insert(stem.to_string_lossy().into_owned());
                }
            }
        }
    }
    out.into_iter().collect()
}

/// Provider name when a folder is cloud-synced.
pub fn cloud_provider(path: &Path) -> Option<String> {
    let p = path.to_string_lossy().replace('\\', "/");
    if let Some(idx) = p.find("/Library/CloudStorage/") {
        let rest = &p[idx + "/Library/CloudStorage/".len()..];
        let name = rest.split('/').next().unwrap_or("Cloud");
        return Some(name.split('-').next().unwrap_or(name).to_string());
    }
    if p.contains("/Library/Mobile Documents/") {
        return Some("iCloud Drive".into());
    }
    for (needle, name) in
        [("/Dropbox", "Dropbox"), ("/OneDrive", "OneDrive"), ("/iCloudDrive", "iCloud Drive"), ("/Google Drive", "Google Drive")]
    {
        if let Some(i) = p.find(needle) {
            let after = &p[i + needle.len()..];
            if after.is_empty() || after.starts_with('/') || after.starts_with(" (") || after.starts_with(" - ") {
                return Some(name.into());
            }
        }
    }
    None
}

/// Counts online-only files below a folder (reads attributes only).
pub fn cloud_scan(folder: &Path, limit: usize) -> (usize, usize, bool) {
    let mut checked = 0;
    let mut online = 0;
    let mut stack = vec![folder.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            if checked >= limit {
                return (checked, online, true);
            }
            let Ok(meta) = std::fs::symlink_metadata(e.path()) else { continue };
            if meta.file_type().is_dir() {
                stack.push(e.path());
            } else if meta.file_type().is_file() {
                checked += 1;
                if platform::is_online_only(&meta) {
                    online += 1;
                }
            }
        }
    }
    (checked, online, false)
}

fn cloud(folders: &[PathBuf]) -> ReadinessItem {
    let c = ReadinessCheck::CloudFolders;
    let cloudish: Vec<&PathBuf> = folders.iter().filter(|f| cloud_provider(f).is_some()).collect();
    if cloudish.is_empty() {
        return item(
            c,
            ReadinessStatus::Info,
            if folders.is_empty() {
                "No cloud folder in use for this transfer."
            } else {
                "The folders in use aren't cloud-synced folders."
            },
            None,
            None,
        );
    }
    let mut lines = Vec::new();
    let mut any = false;
    for f in cloudish {
        let (checked, online, cut) = cloud_scan(f, 50_000);
        any |= online > 0;
        lines.push(format!(
            "{}: {} - {checked} file(s) checked, {online} online-only{}",
            cloud_provider(f).unwrap_or_default(),
            f.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
            if cut { " (stopped counting early)" } else { "" }
        ));
    }
    let how = Some("Right-click the folder ▸ Make available offline (Dropbox/OneDrive) or Keep Downloaded (iCloud)");
    if any {
        item(
            c,
            ReadinessStatus::Attention,
            "Some files are online-only. They need internet to open until they're downloaded.",
            Some(lines.join("\n")),
            how,
        )
    } else {
        item(c, ReadinessStatus::Ok, "Everything checked in the cloud folder is downloaded to this computer.", Some(lines.join("\n")), how)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    struct Fake {
        values: HashMap<String, String>,
        backup: Option<String>,
    }

    impl SettingsReader for Fake {
        fn value(&self, d: &str, k: &str) -> Option<String> {
            self.values.get(&format!("{d}|{k}")).cloned()
        }
        fn tool(&self, _w: &str) -> Option<String> {
            self.backup.clone()
        }
    }

    #[test]
    fn mac_checks() {
        let dir = std::env::temp_dir().join(format!("roadie-ready-{}", util::new_id()));
        let prefs = dir.join("Prefs");
        std::fs::create_dir_all(&prefs).unwrap();
        std::fs::write(prefs.join("com.renewedvision.propresenter7.plist"), b"x").unwrap();
        let loc = Locations {
            platform: Platform::Macos,
            home: dir.clone(),
            docs: dir.join("Docs"),
            support: dir.join("Support"),
            prefs: Some(prefs.clone()),
        };
        let pp = prefs.join("com.renewedvision.propresenter7").to_string_lossy().into_owned();
        let fake = Fake {
            values: HashMap::from([
                ("/Library/Preferences/com.apple.SoftwareUpdate|AutomaticallyInstallMacOSUpdates".to_string(), "1".to_string()),
                (format!("{pp}|SUEnableAutomaticChecks"), "1".to_string()),
            ]),
            backup: Some("tmutil: No destinations configured.".into()),
        };
        let mut checker = ReadinessChecker::new(&loc, &fake);
        checker.platform = Platform::Macos;
        let opts = ReadinessOptions { skipped: [ReadinessCheck::Ndi].into(), ..Default::default() };
        let r = checker.run(&opts);
        assert_eq!(r.item(ReadinessCheck::OsUpdates).unwrap().status, ReadinessStatus::Attention);
        assert_eq!(r.item(ReadinessCheck::ProPresenterUpdates).unwrap().status, ReadinessStatus::Info);
        assert_eq!(r.item(ReadinessCheck::Backups).unwrap().status, ReadinessStatus::Attention);
        assert_eq!(r.item(ReadinessCheck::Ndi).unwrap().status, ReadinessStatus::Skipped);
        assert!(r.item(ReadinessCheck::License).is_none(), "experimental is off by default");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn windows_checks_and_cloud() {
        let loc = Locations { platform: Platform::Windows, home: "/h".into(), docs: "/h/d".into(), support: "/h/s".into(), prefs: None };
        let fake = Fake { values: HashMap::new(), backup: Some("service=Running\nconfigured=True".into()) };
        let mut checker = ReadinessChecker::new(&loc, &fake);
        checker.platform = Platform::Windows;
        let r = checker.run(&ReadinessOptions::default());
        assert_eq!(r.item(ReadinessCheck::Backups).unwrap().status, ReadinessStatus::Ok);
        assert_eq!(r.item(ReadinessCheck::OsUpdates).unwrap().status, ReadinessStatus::Attention);
        assert_eq!(cloud_provider(Path::new("/Users/a/Library/CloudStorage/Dropbox-Church/Shows")).as_deref(), Some("Dropbox"));
        assert_eq!(cloud_provider(Path::new("C:\\Users\\a\\Dropbox\\Shows")).as_deref(), Some("Dropbox"));
        assert_eq!(cloud_provider(Path::new("D:\\OneDrive - Church\\x")).as_deref(), Some("OneDrive"));
        assert!(cloud_provider(Path::new("/Users/a/Desktop")).is_none());
    }
}
