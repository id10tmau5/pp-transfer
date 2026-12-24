// =============================================================================
// File        : archive.rs
// Project     : Roadie for ProPresenter (https://github.com/id10tmau5/roadie-pp)
// Description : The .roadie archive format (same on macOS and Windows):
//
//                 Name.roadie/
//                   Manifest.json       items, sizes, source snapshot, extras
//                   Checksums.sha256    "hex  payload/<root>/<path>" lines
//                   Seal.json           hashes of manifest + checksum list
//                   PROVENANCE.txt      human-readable origin and contents
//                   EXTERNAL-FILES.txt  outside files: included/skipped/missing
//                   Logs/               log of the run that made it
//                   payload/docs|support|prefs|external/...
//
//               A .roadie folder can also travel as a .zip (one file, easy on
//               Windows and in Dropbox).
// Author      : Rocky Cooper (id10tmau5)
// Version     : 1.0.0
// Created     : 2026-12-21
// License     : MIT
// =============================================================================

use crate::error::{bytes, Result, RoadieError};
use crate::external::ExternalReference;
use crate::fleet::ShowExtras;
use crate::model::{ItemCategory, ItemKey, Tier};
use crate::paths;
use crate::system::SystemSnapshot;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const FORMAT_VERSION: u32 = 1;
pub const EXTENSION: &str = "roadie";
pub const MANIFEST: &str = "Manifest.json";
pub const CHECKSUMS: &str = "Checksums.sha256";
pub const SEAL: &str = "Seal.json";
pub const PROVENANCE: &str = "PROVENANCE.txt";
pub const EXTERNAL_REPORT: &str = "EXTERNAL-FILES.txt";
pub const HARDWARE_REPORT: &str = "SCREENS-AND-AUDIO.txt";
pub const PAYLOAD: &str = "payload";
pub const LOGS: &str = "Logs";
pub const MAX_MANIFEST_BYTES: u64 = 64 << 20;
pub const MAX_CHECKSUM_BYTES: u64 = 512 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ArchiveKind {
    Export,
    /// An extra backup made during an import.
    Backup,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManifestItem {
    pub key: ItemKey,
    pub category: ItemCategory,
    pub bytes: u64,
    pub file_count: u64,
}

impl ManifestItem {
    pub fn tier(&self) -> Tier {
        self.category.tier()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Manifest {
    pub format_version: u32,
    pub kind: ArchiveKind,
    pub id: String,
    pub created_at: String,
    pub tool_name: String,
    pub tool_version: String,
    pub mode: String,
    #[serde(default)]
    pub notes: Option<String>,
    pub source: SystemSnapshot,
    pub items: Vec<ManifestItem>,
    pub total_bytes: u64,
    pub total_files: u64,
    #[serde(default)]
    pub skipped: Vec<String>,
    #[serde(default)]
    pub external_references: Option<Vec<ExternalReference>>,
    #[serde(default)]
    pub extras: Option<ShowExtras>,
    /// What the archive was made for (see `Purpose`), when that's known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purpose: Option<Purpose>,
    /// Repaired archives: the checksum of the seal they had before, so an
    /// outdated .zip copy is recognized.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repaired_from: Option<String>,
}

/// What someone said an archive is for, to show as a hint when it's opened.
/// Unknown values read as `Other`, so newer archives still open.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Purpose {
    Run,
    Update,
    Replace,
    Backup,
    Share,
    #[serde(other)]
    Other,
}

impl Manifest {
    /// The item containing `key`, if any.
    pub fn item_containing(&self, key: &ItemKey) -> Option<&ManifestItem> {
        self.items.iter().find(|i| i.key.contains(key))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Seal {
    pub format_version: u32,
    pub manifest_sha256: String,
    pub checksums_sha256: String,
    pub created_at: String,
}

/// Ordered "payload/..." -> sha256 list.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChecksumList {
    pub entries: BTreeMap<String, String>,
}

impl ChecksumList {
    /// shasum-compatible text: "hex  payload/path" per line.
    pub fn render(&self) -> String {
        let mut s = String::new();
        for (path, sha) in &self.entries {
            s.push_str(sha);
            s.push_str("  ");
            s.push_str(path);
            s.push('\n');
        }
        s
    }

    /// Strict parser for untrusted input.
    pub fn parse(text: &str) -> Result<ChecksumList> {
        let bad = |why: &str| RoadieError::ArchiveInvalid(format!("The checksum list is damaged ({why})."));
        let mut entries = BTreeMap::new();
        for line in text.lines() {
            if line.is_empty() {
                continue;
            }
            if line.len() < 67 || line.as_bytes()[64] != b' ' || line.as_bytes()[65] != b' ' {
                return Err(bad("bad line"));
            }
            let sha = &line[..64];
            if !sha.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()) {
                return Err(bad("bad hash"));
            }
            let path = &line[66..];
            let rel = path.strip_prefix("payload/").ok_or_else(|| bad("path outside payload"))?;
            paths::validate_relative(rel).map_err(|_| bad("unsafe path"))?;
            if entries.insert(path.to_string(), sha.to_string()).is_some() {
                return Err(bad("duplicate path"));
            }
        }
        Ok(ChecksumList { entries })
    }
}

/// PROVENANCE.txt: who/what/when, readable by anyone.
pub fn provenance(m: &Manifest) -> String {
    let s = &m.source;
    let mut l = vec![
        "ROADIE FOR PROPRESENTER - PROVENANCE RECORD".to_string(),
        "=".repeat(48),
        String::new(),
        format!("Archive ID        : {}", m.id),
        format!("Kind              : {}", if m.kind == ArchiveKind::Export { "Export" } else { "Backup made during an import" }),
        format!("Created (UTC)     : {}", m.created_at),
        format!("Made with         : {} {}", m.tool_name, m.tool_version),
        format!("Selection mode    : {}", m.mode),
        String::new(),
        "ORIGINAL SYSTEM".to_string(),
        format!("Computer name     : {}", s.computer_name),
        format!("Model             : {}", s.hardware_model),
        format!("Machine ID        : {}", if s.hardware_id.is_empty() { "(not recorded)" } else { &s.hardware_id }),
        format!("Operating system  : {} {} ({})", s.os_name, s.os_version, s.os_build),
        format!("Processor         : {}", s.architecture),
        format!("User              : {}", s.user_name),
        format!(
            "ProPresenter      : {}",
            s.pro_presenter.as_ref().map(|p| format!("{} (build {})", p.version, p.build)).unwrap_or_else(|| "not found".into())
        ),
        format!("Data folder       : {}", s.data_folder),
    ];
    if let Some(n) = m.notes.as_ref().filter(|n| !n.trim().is_empty()) {
        l.push(format!("Notes             : {n}"));
    }
    if let Some(refs) = &m.external_references {
        let included = refs.iter().filter(|r| r.included).count();
        l.push(format!("Outside files     : {} found, {included} included (see {EXTERNAL_REPORT})", refs.len()));
    }
    if let Some(x) = &m.extras {
        if let Some(f) = &x.used_fonts {
            let fams: BTreeSet<&str> = f.iter().map(|u| u.family.as_str()).collect();
            l.push(format!("Fonts used by show: {} ({})", f.len(), fams.into_iter().collect::<Vec<_>>().join(", ")));
        }
        if let Some(b) = &x.bibles {
            l.push(format!("Bibles installed  : {}", if b.is_empty() { "none".to_string() } else { b.join(", ") }));
        }
        if x.hardware.is_some() {
            l.push(format!("Screens and audio : see {HARDWARE_REPORT}"));
        }
        if let Some(r) = &x.readiness {
            let att = r.needs_attention();
            if !att.is_empty() {
                l.push(String::new());
                l.push("READINESS NOTES AT EXPORT".into());
                for i in att {
                    l.push(format!("- {}: {}", i.title, i.summary));
                }
            }
        }
    }
    l.push(String::new());
    l.push(format!("CONTENTS ({} items, {} files, {})", m.items.len(), m.total_files, bytes(m.total_bytes)));
    for i in &m.items {
        l.push(format!("- [{}] {}  ({} files, {})", i.category.as_str(), i.key, i.file_count, bytes(i.bytes)));
    }
    if !m.skipped.is_empty() {
        l.push(String::new());
        l.push("SKIPPED (links or special files are never copied)".into());
        for s in &m.skipped {
            l.push(format!("- {s}"));
        }
    }
    l.push(String::new());
    l.push(format!("Verify by hand: in this folder run  shasum -a 256 -c {CHECKSUMS}  (macOS)"));
    l.push(String::new());
    l.push(crate::disclaimer::FINE_PRINT.to_string());
    l.join("\n") + "\n"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checksum_parsing() {
        let sha = "a".repeat(64);
        let ok = format!("{sha}  payload/docs/Themes/x.pro\n");
        let list = ChecksumList::parse(&ok).unwrap();
        assert_eq!(list.render(), ok);
        for bad in [
            format!("{sha} payload/docs/x\n"),
            format!("{sha}  docs/x\n"),
            format!("{sha}  payload/docs/../x\n"),
            format!("{}  payload/docs/x\n", "A".repeat(64)),
            format!("{sha}  payload/docs/x\n{sha}  payload/docs/x\n"),
        ] {
            assert!(ChecksumList::parse(&bad).is_err(), "{bad}");
        }
    }
}
