// =============================================================================
// File        : space.rs
// Project     : Roadie for ProPresenter (https://github.com/id10tmau5/roadie-for-propresenter)
// Description : Free-space check at the very start of every export and
//               import, before anything is written. Each place the task
//               will write to (destination, ProPresenter's folders, outside-
//               file folders, restore points, extra backups, Roadie's work
//               folder) is mapped to its drive; needs on the same drive are
//               added together; a safety margin is added. If any drive is
//               short, the task stops with a per-drive explanation. The
//               same check runs again just before writing begins.
// Author      : Rocky Cooper (id10tmau5)
// Version     : 1.0.0
// Created     : 2026-12-21
// License     : MIT
// =============================================================================

use crate::error::{bytes, Result, RoadieError};
use crate::system;
use serde::Serialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Extra room kept free: 5% of what's written plus 200 MB.
pub fn with_margin(n: u64) -> u64 {
    n + n / 20 + 200 * 1000 * 1000
}

/// One place that will receive data.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpaceNeed {
    /// What it's for ("Export destination", "Restore point", ...).
    pub purpose: String,
    pub path: PathBuf,
    pub bytes: u64,
}

impl SpaceNeed {
    pub fn new(purpose: &str, path: &Path, bytes: u64) -> Self {
        SpaceNeed { purpose: purpose.to_string(), path: path.to_path_buf(), bytes }
    }
}

/// The check result for one drive.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DriveSpace {
    /// A folder on the drive (for display).
    pub example_path: String,
    pub purposes: Vec<String>,
    pub needed: u64,
    pub needed_with_margin: u64,
    pub available: Option<u64>,
    pub ok: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpaceReport {
    pub drives: Vec<DriveSpace>,
}

impl SpaceReport {
    pub fn ok(&self) -> bool {
        self.drives.iter().all(|d| d.ok)
    }

    /// Error describing every short drive (None when all fit).
    pub fn error(&self) -> Option<RoadieError> {
        let short: Vec<&DriveSpace> = self.drives.iter().filter(|d| !d.ok).collect();
        if short.is_empty() {
            return None;
        }
        let parts: Vec<String> = short
            .iter()
            .map(|d| {
                format!(
                    "the drive with \"{}\" ({}) needs about {} free but has {}",
                    d.example_path,
                    d.purposes.join(", "),
                    bytes(d.needed_with_margin),
                    d.available.map(bytes).unwrap_or_else(|| "an unknown amount".into())
                )
            })
            .collect();
        Some(RoadieError::Io(format!(
            "Not enough free space, so nothing was changed: {}. Free up space or choose another location, then try again.",
            parts.join("; ")
        )))
    }
}

/// Nearest existing folder at or above `path` (destinations may not exist yet).
pub fn existing_ancestor(path: &Path) -> PathBuf {
    let mut p = path.to_path_buf();
    loop {
        if p.exists() {
            return p;
        }
        if !p.pop() {
            return PathBuf::from(".");
        }
    }
}

/// Identity of the drive holding a path.
pub fn drive_id(path: &Path) -> String {
    let p = existing_ancestor(path);
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if let Ok(m) = std::fs::metadata(&p) {
            return format!("dev:{}", m.dev());
        }
    }
    #[cfg(windows)]
    {
        if let Some(std::path::Component::Prefix(prefix)) = p.components().next() {
            return prefix.as_os_str().to_string_lossy().to_ascii_uppercase();
        }
    }
    p.to_string_lossy().into_owned()
}

/// Groups needs by drive and compares with free space.
pub fn check(needs: &[SpaceNeed]) -> SpaceReport {
    let mut by_drive: BTreeMap<String, (PathBuf, Vec<String>, u64)> = BTreeMap::new();
    for n in needs.iter().filter(|n| n.bytes > 0) {
        let entry = by_drive.entry(drive_id(&n.path)).or_insert_with(|| (existing_ancestor(&n.path), vec![], 0));
        if !entry.1.contains(&n.purpose) {
            entry.1.push(n.purpose.clone());
        }
        entry.2 += n.bytes;
    }
    let drives = by_drive
        .into_values()
        .map(|(path, purposes, needed)| {
            let available = system::destination_info(&path).available_bytes;
            let with = with_margin(needed);
            DriveSpace {
                example_path: path.to_string_lossy().into_owned(),
                purposes,
                needed,
                needed_with_margin: with,
                available,
                // Unknown free space is not treated as a failure.
                ok: available.is_none_or(|a| a >= with),
            }
        })
        .collect();
    SpaceReport { drives }
}

/// Fails with a clear message when any drive is short.
pub fn require(needs: &[SpaceNeed]) -> Result<SpaceReport> {
    let report = check(needs);
    match report.error() {
        Some(e) => Err(e),
        None => Ok(report),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_and_fails_clearly() {
        let tmp = std::env::temp_dir();
        let ok = check(&[
            SpaceNeed { purpose: "A".into(), path: tmp.join("nope/deeper"), bytes: 10 },
            SpaceNeed { purpose: "B".into(), path: tmp.clone(), bytes: 20 },
        ]);
        assert_eq!(ok.drives.len(), 1, "same drive is summed");
        assert_eq!(ok.drives[0].needed, 30);
        assert!(ok.ok());
        let huge = check(&[SpaceNeed { purpose: "Export destination".into(), path: tmp, bytes: u64::MAX / 4 }]);
        assert!(!huge.ok());
        let msg = huge.error().unwrap().to_string();
        assert!(msg.contains("nothing was changed") && msg.contains("Export destination"));
    }
}
