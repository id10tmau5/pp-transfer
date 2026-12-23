// =============================================================================
// File        : validate.rs
// Project     : Roadie for ProPresenter (https://github.com/id10tmau5/roadie-pp)
// Description : Opens a .roadie archive (folder or .zip) and proves it is
//               intact before anything else looks at it: the seal matches
//               the manifest and checksum list, every file is listed and
//               every listed file is present, every hash matches, there are
//               no links or special files, and preference files are real
//               property lists. Zips are unpacked into Roadie's Work folder
//               only after every entry name is checked ("zip slip") and the
//               drive has room. Archives are untrusted input throughout.
// Author      : Rocky Cooper (id10tmau5)
// Version     : 1.0.0
// Created     : 2026-12-21
// License     : MIT
// =============================================================================

use crate::archive::{self, ChecksumList, Manifest, Seal};
use crate::engine::Engine;
use crate::error::{Result, RoadieError};
use crate::external::ExternalRootTag;
use crate::model::{ItemKey, Locations, Root};
use crate::paths::{self, file_kind, FileKind};
use crate::space::{self, SpaceNeed};
use crate::support::{self, Cancel, Phase, Progress, RunLog};
use crate::util;
use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::{Path, PathBuf};

/// Hard limits for untrusted zips.
pub const MAX_ZIP_ENTRIES: usize = 500_000;
pub const MAX_ZIP_TOTAL: u64 = 2 << 40;

/// An archive that passed every check.
#[derive(Debug)]
pub struct ValidatedArchive {
    pub package: PathBuf,
    pub original: PathBuf,
    pub manifest: Manifest,
    /// "payload/..." -> sha256
    pub checksums: BTreeMap<String, String>,
    /// Payload-relative paths that look like programs or scripts.
    pub program_files: Vec<String>,
    /// Temporary folder to delete when done (zips only).
    pub extracted_to: Option<PathBuf>,
}

impl ValidatedArchive {
    pub fn payload(&self) -> PathBuf {
        self.package.join(archive::PAYLOAD)
    }

    /// Files at or under `key`: (path below payload/, hash).
    pub fn files_under(&self, key: &ItemKey) -> Vec<(String, String)> {
        let prefix = format!("{}/{}", archive::PAYLOAD, key);
        self.checksums
            .iter()
            .filter(|(p, _)| **p == prefix || p.starts_with(&format!("{prefix}/")))
            .map(|(p, h)| (p[archive::PAYLOAD.len() + 1..].to_string(), h.clone()))
            .collect()
    }

    pub fn cleanup(&self) {
        if let Some(dir) = &self.extracted_to {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

impl Drop for ValidatedArchive {
    fn drop(&mut self) {
        self.cleanup();
    }
}

/// Executable bit, "#!", Mach-O or Windows "MZ" header.
/// Extensions that run when opened (scripts, shortcuts, installers, apps).
pub const PROGRAM_EXTENSIONS: [&str; 24] = [
    "exe", "com", "bat", "cmd", "ps1", "psm1", "vbs", "vbe", "js", "jse", "wsf", "wsh", "msi", "msp", "scr", "lnk", "url", "hta", "cpl",
    "app", "command", "sh", "pkg", "dmg",
];

pub fn looks_like_program(path: &Path) -> bool {
    let ext = path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    if PROGRAM_EXTENSIONS.contains(&ext.as_str()) {
        return true;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(m) = std::fs::symlink_metadata(path) {
            if m.is_file() && m.permissions().mode() & 0o111 != 0 {
                return true;
            }
        }
    }
    let mut head = [0u8; 4];
    let n = std::fs::File::open(path).and_then(|mut f| f.read(&mut head)).unwrap_or(0);
    let h = &head[..n];
    const MACHO: [[u8; 4]; 5] =
        [[0xFE, 0xED, 0xFA, 0xCE], [0xFE, 0xED, 0xFA, 0xCF], [0xCE, 0xFA, 0xED, 0xFE], [0xCF, 0xFA, 0xED, 0xFE], [0xCA, 0xFE, 0xBA, 0xBE]];
    h.starts_with(b"#!") || h.starts_with(b"MZ") || MACHO.iter().any(|m| h == m)
}

/// A real property list: binary ("bplist0") or XML with a <plist> root.
pub fn looks_like_plist(data: &[u8]) -> bool {
    if data.starts_with(b"bplist0") {
        return data.len() >= 40;
    }
    let head = String::from_utf8_lossy(&data[..data.len().min(512)]).to_string();
    let trimmed = head.trim_start_matches('\u{feff}').trim_start();
    (trimmed.starts_with("<?xml") || trimmed.starts_with("<!DOCTYPE plist") || trimmed.starts_with("<plist")) && head.contains("<plist")
}

/// Checks one zip entry name; returns the cleaned name.
/// A place an archive may name: never ProPresenter's own program, license
/// or Bible folders, never a ProPresenter Cloud workspace, only ProPresenter's
/// own preference files, and well-formed outside-file groups.
/// `is_file`: a file entry (needs a name below its outside-file group).
fn check_place(key: &ItemKey, is_file: bool) -> Result<()> {
    let comps = key.components();
    if crate::scan::is_never_offered(key.root, comps[0]) {
        return Err(RoadieError::ForbiddenFileType(format!(
            "{key} is in a place Roadie never writes to (ProPresenter's own program or license files)"
        )));
    }
    if comps.iter().any(|c| c.to_ascii_lowercase().ends_with(".cloud")) {
        return Err(RoadieError::ForbiddenFileType(format!("{key} belongs to a ProPresenter Cloud workspace, which Roadie never copies")));
    }
    match key.root {
        Root::Prefs => {
            if comps.len() != 1 || !Locations::is_propresenter_prefs_file(key.name()) {
                return Err(RoadieError::ForbiddenFileType(format!("{} isn't a ProPresenter preferences file", key.name())));
            }
        }
        Root::External => {
            let ok = ExternalRootTag::parse(comps[0])
                .is_some_and(|tag| comps.len() >= (if tag == ExternalRootTag::Volume { 2 } else { 1 }) + usize::from(is_file));
            if !ok {
                return Err(RoadieError::ArchiveInvalid(format!("Malformed outside-file entry {key}")));
            }
        }
        _ => {}
    }
    Ok(())
}

fn check_zip_name(name: &str) -> Result<String> {
    let bad = || RoadieError::UnsafePath(format!("zip entry {name:?}"));
    if name.is_empty() || name.starts_with('/') || name.contains('\\') || name.chars().any(|c| (c as u32) < 0x20) {
        return Err(bad());
    }
    let b = name.as_bytes();
    if b.len() >= 2 && b[1] == b':' {
        return Err(bad());
    }
    let trimmed = name.trim_end_matches('/');
    for part in trimmed.split('/') {
        // A ':' anywhere would be a drive prefix or a stream name on Windows.
        if part.is_empty() || part == "." || part == ".." || (cfg!(windows) && part.contains(':')) {
            return Err(bad());
        }
    }
    Ok(trimmed.to_string())
}

/// Lists and checks every entry, checks space, then extracts into `work`.
/// Returns the single .roadie package inside.
pub fn safe_unzip(zip_path: &Path, work: &Path, log: &RunLog, progress: &Progress, cancel: &Cancel) -> Result<PathBuf> {
    let file = std::fs::File::open(zip_path).map_err(|e| RoadieError::Io(format!("Couldn't open {}: {e}", zip_path.display())))?;
    let mut zip = zip::ZipArchive::new(file).map_err(|e| RoadieError::ArchiveInvalid(format!("The .zip file can't be read ({e}).")))?;
    if zip.is_empty() {
        return Err(RoadieError::ArchiveInvalid("The .zip file is empty.".into()));
    }
    if zip.len() > MAX_ZIP_ENTRIES {
        return Err(RoadieError::ArchiveInvalid("The .zip file has too many entries.".into()));
    }
    // 1. Every name and type first; nothing is written yet.
    let mut total: u64 = 0;
    let mut tops = BTreeSet::new();
    let mut plan = Vec::with_capacity(zip.len());
    for i in 0..zip.len() {
        let entry = zip.by_index_raw(i).map_err(|e| RoadieError::ArchiveInvalid(format!("zip entry {i}: {e}")))?;
        let raw_name = entry.name().map_err(|_| RoadieError::UnsafePath(format!("zip entry {i} (name isn't valid text)")))?;
        let name = check_zip_name(&raw_name)?;
        if entry.encrypted() {
            return Err(RoadieError::ForbiddenFileType(format!("encrypted zip entry {name}")));
        }
        if let Some(mode) = entry.unix_mode() {
            let kind = mode & 0o170000;
            if kind != 0 && kind != 0o100000 && kind != 0o040000 {
                return Err(RoadieError::ForbiddenFileType(format!("link or special file {name}")));
            }
        }
        total = total.saturating_add(entry.size());
        if total > MAX_ZIP_TOTAL {
            return Err(RoadieError::ArchiveInvalid("The .zip file is unreasonably large.".into()));
        }
        tops.insert(name.split('/').next().unwrap_or_default().to_string());
        plan.push((i, name, entry.is_dir()));
    }
    let packages: Vec<&String> = tops.iter().filter(|t| t.to_lowercase().ends_with(&format!(".{}", archive::EXTENSION))).collect();
    if packages.len() != 1 || tops.len() != 1 {
        return Err(RoadieError::ArchiveInvalid(format!(
            "Expected exactly one .{} package inside the zip, found {}.",
            archive::EXTENSION,
            packages.len()
        )));
    }
    // 2. Room to unpack, before writing anything.
    std::fs::create_dir_all(work).map_err(|e| RoadieError::Io(format!("Couldn't create the Work folder: {e}")))?;
    space::require(&[SpaceNeed::new("Unpacking the .zip (Roadie's Work folder)", work, total)])?;

    // 3. Extract, counting real bytes (sizes in the zip can lie).
    progress.begin(Phase::Unpacking, plan.len() as u64, total);
    let mut written: u64 = 0;
    for (i, name, is_dir) in plan {
        cancel.check()?;
        let target = paths::safe_destination(work, &name)?;
        if is_dir {
            std::fs::create_dir_all(&target).map_err(RoadieError::from)?;
            continue;
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(RoadieError::from)?;
        }
        let entry = zip.by_index(i).map_err(|e| RoadieError::ArchiveInvalid(format!("zip entry {name}: {e}")))?;
        let declared = entry.size();
        let mut out = std::fs::OpenOptions::new().write(true).create_new(true).open(&target).map_err(RoadieError::from)?;
        let mut limited = entry.take(declared + 1);
        let n = std::io::copy(&mut limited, &mut out).map_err(|e| RoadieError::ArchiveInvalid(format!("zip entry {name}: {e}")))?;
        if n != declared {
            return Err(RoadieError::ArchiveInvalid(format!("zip entry {name} isn't the size it claims")));
        }
        written += n;
        if written > total {
            return Err(RoadieError::ArchiveInvalid("The .zip file unpacks larger than it claims.".into()));
        }
        progress.add_bytes(n);
        progress.advance(1, &name);
    }
    progress.finish_phase();
    log.info(&format!("Unzipped {} from {}", crate::error::bytes(written), zip_path.display()));
    Ok(work.join(packages[0]))
}

/// Records regular files under `dir`; refuses links and special files.
fn collect(dir: &Path, rel: &str, out: &mut BTreeMap<String, u64>) -> Result<()> {
    let rd = std::fs::read_dir(dir).map_err(RoadieError::from)?;
    for entry in rd {
        let entry = entry.map_err(RoadieError::from)?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let child = entry.path();
        let child_rel = format!("{rel}/{name}");
        match file_kind(&child) {
            FileKind::File => {
                out.insert(child_rel, std::fs::symlink_metadata(&child).map(|m| m.len()).unwrap_or(0));
            }
            FileKind::Dir => collect(&child, &child_rel, out)?,
            FileKind::Link => return Err(RoadieError::ForbiddenFileType(format!("link {child_rel}"))),
            _ => return Err(RoadieError::ForbiddenFileType(format!("special file {child_rel}"))),
        }
    }
    Ok(())
}

fn read_limited(path: &Path, limit: u64) -> Result<Vec<u8>> {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    if file_kind(path) != FileKind::File {
        return Err(RoadieError::ArchiveInvalid(format!("{name} is missing.")));
    }
    let size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(u64::MAX);
    if size > limit {
        return Err(RoadieError::ArchiveInvalid(format!("{name} is unexpectedly large.")));
    }
    std::fs::read(path).map_err(RoadieError::from)
}

/// Every check except the per-file hashes' meaning for the receiving side.
pub fn validate_package(
    package: &Path,
    original: &Path,
    extracted_to: Option<PathBuf>,
    log: &RunLog,
    progress: &Progress,
    cancel: &Cancel,
) -> Result<ValidatedArchive> {
    if file_kind(package) != FileKind::Dir {
        return Err(RoadieError::ArchiveInvalid(format!("Expected a .{} package.", archive::EXTENSION)));
    }
    progress.begin(Phase::Validating, 0, 0);

    // 1. Seal over manifest and checksum list.
    let manifest_data = read_limited(&package.join(archive::MANIFEST), archive::MAX_MANIFEST_BYTES)?;
    let checksum_data = read_limited(&package.join(archive::CHECKSUMS), archive::MAX_CHECKSUM_BYTES)?;
    let seal_data = read_limited(&package.join(archive::SEAL), 1 << 20)?;
    let seal: Seal =
        serde_json::from_slice(&seal_data).map_err(|e| RoadieError::ArchiveInvalid(format!("Seal.json can't be read ({e}).")))?;
    if support::sha256_bytes(&manifest_data) != seal.manifest_sha256 || support::sha256_bytes(&checksum_data) != seal.checksums_sha256 {
        return Err(RoadieError::ArchiveTampered);
    }
    let probe: serde_json::Value =
        serde_json::from_slice(&manifest_data).map_err(|e| RoadieError::ArchiveInvalid(format!("Manifest.json can't be read ({e}).")))?;
    let version = probe.get("formatVersion").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
    if version > archive::FORMAT_VERSION {
        return Err(RoadieError::ArchiveTooNew(version));
    }
    if version != archive::FORMAT_VERSION {
        return Err(RoadieError::ArchiveInvalid(format!("Unsupported archive format {version}.")));
    }
    let manifest: Manifest =
        serde_json::from_value(probe).map_err(|e| RoadieError::ArchiveInvalid(format!("Manifest.json can't be read ({e}).")))?;
    let text = String::from_utf8(checksum_data).map_err(|_| RoadieError::ArchiveInvalid("Checksums.sha256 isn't valid text.".into()))?;
    let checksums = ChecksumList::parse(&text)?.entries;

    // 2. Items are unique and don't overlap; every file belongs to one.
    let keys: Vec<ItemKey> = manifest.items.iter().map(|i| i.key.clone()).collect();
    let unique: BTreeSet<&ItemKey> = keys.iter().collect();
    if unique.len() != keys.len() || ItemKey::normalize(&keys).len() != keys.len() {
        return Err(RoadieError::ArchiveInvalid("The manifest lists duplicate or overlapping items.".into()));
    }
    for path in checksums.keys() {
        let below = &path[archive::PAYLOAD.len() + 1..];
        let key = ItemKey::parse(below).map_err(|_| RoadieError::ArchiveInvalid(format!("Bad file entry {path}")))?;
        if manifest.item_containing(&key).is_none() {
            return Err(RoadieError::ArchiveInvalid(format!("File {path} isn't part of any listed item.")));
        }
        check_place(&key, true)?;
    }
    // Item names get the same checks as files: an item with no files must
    // not be able to point an import (or Clear & replace) at a forbidden
    // place. And each item's file count must match the checksum list.
    for item in &manifest.items {
        check_place(&item.key, false)?;
        let count =
            checksums.keys().filter(|p| ItemKey::parse(&p[archive::PAYLOAD.len() + 1..]).is_ok_and(|k| item.key.contains(&k))).count()
                as u64;
        if count != item.file_count {
            return Err(RoadieError::ArchiveTampered);
        }
    }
    if checksums.len() as u64 != manifest.total_files {
        return Err(RoadieError::ArchiveTampered);
    }

    // 3. What is actually on disk (never following links).
    let payload = package.join(archive::PAYLOAD);
    let mut on_disk = BTreeMap::new();
    match file_kind(&payload) {
        FileKind::Dir => collect(&payload, archive::PAYLOAD, &mut on_disk)?,
        FileKind::Missing if checksums.is_empty() => {}
        _ => return Err(RoadieError::ArchiveInvalid("The payload folder is missing.".into())),
    }
    let listed: BTreeSet<&String> = checksums.keys().collect();
    let present: BTreeSet<&String> = on_disk.keys().collect();
    let extra: Vec<String> = present.difference(&listed).map(|s| s.to_string()).collect();
    let missing: Vec<String> = listed.difference(&present).map(|s| s.to_string()).collect();
    if !extra.is_empty() {
        return Err(RoadieError::UnexpectedFiles(extra));
    }
    if !missing.is_empty() {
        return Err(RoadieError::MissingFiles(missing));
    }

    // 4. Re-hash everything.
    let total: u64 = on_disk.values().sum();
    progress.begin(Phase::Validating, on_disk.len() as u64, total);
    let mut bad = Vec::new();
    let mut programs = Vec::new();
    for (path, expected) in &checksums {
        cancel.check()?;
        let full = paths::join_rel(package, path);
        progress.set_item(path);
        let digest = support::sha256_file_progress(&full, progress, cancel)?;
        if &digest != expected {
            bad.push(path.clone());
        }
        if looks_like_program(&full) {
            programs.push(path[archive::PAYLOAD.len() + 1..].to_string());
        }
        progress.advance(1, path);
    }
    if !bad.is_empty() {
        return Err(RoadieError::ChecksumMismatch(bad));
    }

    // 5. Preference files must really be property lists.
    for path in checksums.keys().filter(|p| p.starts_with("payload/prefs/")) {
        let data = read_limited(&paths::join_rel(package, path), 64 << 20)?;
        if !looks_like_plist(&data) {
            return Err(RoadieError::ForbiddenFileType(format!("{path} isn't a valid preferences file")));
        }
    }
    progress.finish_phase();
    if !programs.is_empty() {
        log.warn(&format!("Program-like files flagged: {}", programs.join(", ")));
    }
    Ok(ValidatedArchive {
        package: package.to_path_buf(),
        original: original.to_path_buf(),
        manifest,
        checksums,
        program_files: programs,
        extracted_to,
    })
}

/// Opens a .roadie folder or .zip and verifies everything.
pub fn open(engine: &Engine, path: &Path, progress: &Progress, cancel: &Cancel) -> Result<ValidatedArchive> {
    let log = engine.log("verify");
    let result = (|| {
        engine.paths.ensure()?;
        let is_zip = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("zip"));
        if is_zip {
            let work = engine.paths.work().join(format!("unzip-{}", util::new_id()));
            let unpacked = safe_unzip(path, &work, &log, progress, cancel)
                .and_then(|pkg| validate_package(&pkg, path, Some(work.clone()), &log, progress, cancel));
            if unpacked.is_err() {
                let _ = std::fs::remove_dir_all(&work);
            }
            unpacked
        } else {
            validate_package(path, path, None, &log, progress, cancel)
        }
    })();
    match &result {
        Ok(a) => log.info(&format!("Archive verified: {} files from {}", a.manifest.total_files, a.manifest.source.computer_name)),
        Err(e) => log.error(&format!("Verification failed: {e}")),
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zip_names_and_plists() {
        for bad in ["/etc/x", "a/../b", "a\\b", "C:/x", "a//b", "./a", "a\u{1}b"] {
            assert!(check_zip_name(bad).is_err(), "{bad}");
        }
        assert_eq!(check_zip_name("Show.roadie/payload/").unwrap(), "Show.roadie/payload");
        assert!(looks_like_plist(b"<?xml version=\"1.0\"?>\n<!DOCTYPE plist PUBLIC><plist version=\"1.0\"><dict/></plist>"));
        assert!(!looks_like_plist(b"#!/bin/sh\necho hi"));
    }
}
