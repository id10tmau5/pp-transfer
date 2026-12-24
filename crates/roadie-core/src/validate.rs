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
use crate::model::{CatalogItem, ItemKey, Locations, Root};
use crate::paths::{self, file_kind, FileKind};
use crate::space::{self, SpaceNeed};
use crate::support::{self, Cancel, Phase, Progress, RunLog};
use crate::util;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// Hard limits for untrusted zips.
pub const MAX_ZIP_ENTRIES: usize = 500_000;
pub const MAX_ZIP_TOTAL: u64 = 2 << 40;
/// Most items one archive may list (a real one has a few dozen, or one per
/// file picked by hand).
pub const MAX_ITEMS: usize = 100_000;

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
    /// Shows other Roadies that this folder is in use.
    held: std::sync::Mutex<Option<support::RunLock>>,
    /// Listed name -> name on disk, where they're spelled with different
    /// Unicode forms (a USB stick or share can change that on the way).
    pub respelled: BTreeMap<String, String>,
    /// Files the system added to the archive's folders by itself
    /// (.DS_Store and such). Ignored, never imported.
    pub clutter: Vec<String>,
}

impl ValidatedArchive {
    /// Where a listed file ("payload/docs/x") really is.
    pub fn file_path(&self, listed: &str) -> PathBuf {
        paths::join_rel(&self.package, self.respelled.get(listed).map_or(listed, |s| s.as_str()))
    }

    /// The same, for a path below payload/ ("docs/x").
    pub fn payload_file(&self, below: &str) -> PathBuf {
        self.file_path(&format!("{}/{below}", archive::PAYLOAD))
    }

    /// Workspace thumbnail folders that travel inside another item, as
    /// items of their own (so they can be chosen, and their size shown).
    pub fn nested_thumbnail_items(&self) -> Vec<CatalogItem> {
        let size = |k: &ItemKey| {
            let files = self.files_under(k);
            (files.iter().map(|(p, _)| std::fs::metadata(self.payload_file(p)).map(|m| m.len()).unwrap_or(0)).sum(), files.len() as u64)
        };
        let item = |key: ItemKey| {
            let (bytes, file_count) = size(&key);
            CatalogItem { category: crate::model::ItemCategory::Thumbnails, key, bytes, file_count, is_directory: true }
        };
        self.nested_thumbnails().into_iter().map(item).collect()
    }

    /// Workspace thumbnail folders that travel inside another item.
    pub fn nested_thumbnails(&self) -> Vec<ItemKey> {
        let mut found = BTreeSet::new();
        for p in self.checksums.keys().map(|p| &p[archive::PAYLOAD.len() + 1..]).filter(|p| crate::import::is_thumbnail_payload(p)) {
            let folder: Vec<&str> = p.split('/').take(4).collect();
            if let Ok(k) = ItemKey::parse(&folder.join("/")) {
                found.insert(k);
            }
        }
        found.into_iter().filter(|k| !self.manifest.items.iter().any(|i| i.key == *k)).collect()
    }

    /// Items one level inside `key`, from the archive's own list.
    pub fn children(&self, key: &ItemKey) -> Vec<CatalogItem> {
        let prefix = format!("{}/{key}/", archive::PAYLOAD);
        let mut found: BTreeMap<&str, (u64, u64, bool)> = BTreeMap::new();
        for (path, _) in self.checksums.range(prefix.clone()..).take_while(|(p, _)| p.starts_with(&prefix)) {
            let (name, dir) = path[prefix.len()..].split_once('/').map_or((&path[prefix.len()..], false), |(n, _)| (n, true));
            let e = found.entry(name).or_insert((0, 0, dir));
            e.0 += std::fs::metadata(self.file_path(path)).map(|m| m.len()).unwrap_or(0);
            e.1 += 1;
        }
        let item = |(name, (bytes, file_count, is_directory)): (&str, (u64, u64, bool))| {
            let key = key.child(name).ok()?;
            Some(CatalogItem { category: crate::scan::category_for(&key), key, bytes, file_count, is_directory })
        };
        let mut out: Vec<CatalogItem> = found.into_iter().filter_map(item).collect();
        out.sort_by_key(|i| i.key.path.to_lowercase());
        out
    }

    pub fn payload(&self) -> PathBuf {
        self.package.join(archive::PAYLOAD)
    }

    /// Files at or under `key`: (path below payload/, hash).
    pub fn files_under(&self, key: &ItemKey) -> Vec<(String, String)> {
        let own = format!("{}/{key}", archive::PAYLOAD);
        let below = format!("{own}/");
        let inside = self.checksums.range(below.clone()..).take_while(|(p, _)| p.starts_with(&below));
        let all = self.checksums.get_key_value(&own).into_iter().chain(inside);
        all.map(|(p, h)| (p[archive::PAYLOAD.len() + 1..].to_string(), h.clone())).collect()
    }

    pub fn cleanup(&self) {
        if let Some(dir) = &self.extracted_to {
            let lock = self.held.lock().unwrap_or_else(|p| p.into_inner()).take();
            crate::unfinished::release(dir, lock);
        }
    }
}

impl Drop for ValidatedArchive {
    fn drop(&mut self) {
        self.cleanup();
    }
}

/// Extensions that run when opened (scripts, shortcuts, installers, apps).
pub const PROGRAM_EXTENSIONS: [&str; 41] = [
    "exe",
    "com",
    "bat",
    "cmd",
    "ps1",
    "psm1",
    "vbs",
    "vbe",
    "js",
    "jse",
    "wsf",
    "wsh",
    "msi",
    "msp",
    "scr",
    "lnk",
    "url",
    "hta",
    "cpl",
    "pif",
    "reg",
    "jar",
    "msc",
    "xll",
    "settingcontent-ms",
    "appref-ms",
    "gadget",
    "chm", // Windows
    "app",
    "command",
    "sh",
    "pkg",
    "dmg",
    "scpt",
    "scptd",
    "applescript",
    "terminal",
    "inetloc",
    "fileloc",
    "workflow",
    "py",
];

/// A script, shortcut, installer or program, judged by its extension and
/// its header. The executable permission isn't used: Macs can report it for
/// every file on a FAT or exFAT USB stick and on some network shares.
pub fn looks_like_program(path: &Path) -> bool {
    named_like_program(path) || std::fs::File::open(path).is_ok_and(|mut f| has_program_header(&mut f))
}

/// By its extension alone, without opening it.
pub fn named_like_program(path: &Path) -> bool {
    let ext = path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    PROGRAM_EXTENSIONS.contains(&ext.as_str())
}

/// Checks the whole header, not just its first two letters: ProPresenter's
/// databases start with checksum bytes, which can be anything.
fn has_program_header(f: &mut (impl Read + Seek)) -> bool {
    let mut head = Vec::new();
    if f.by_ref().take(256).read_to_end(&mut head).is_err() || head.len() < 4 {
        return false;
    }
    let big = |at: usize| head.get(at..at + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]));
    let little = |at: usize| big(at).map(u32::swap_bytes);
    match (head[0], head[1], big(0).unwrap_or(0)) {
        // Script: "#!" and an interpreter, in plain text up to the line's end.
        (b'#', b'!', _) => {
            let line = head[2..].split(|b| *b == b'\n').next().unwrap_or_default();
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            line.iter().any(|b| !b.is_ascii_whitespace()) && !line.iter().any(|b| *b < 0x20 && *b != b'\t')
        }
        // Windows: "MZ", then "PE" where the header says it is.
        (b'M', b'Z', _) => {
            let mut sig = [0u8; 4];
            little(0x3C)
                .is_some_and(|at| f.seek(SeekFrom::Start(u64::from(at))).is_ok() && f.read_exact(&mut sig).is_ok() && &sig == b"PE\0\0")
        }
        // Mac: one processor type (either byte order), with a known file type.
        (_, _, 0xFEED_FACE | 0xFEED_FACF) => big(12).is_some_and(|t| (1..=12).contains(&t)),
        (_, _, 0xCEFA_EDFE | 0xCFFA_EDFE) => little(12).is_some_and(|t| (1..=12).contains(&t)),
        // Mac: several processor types. (Java classes start the same way,
        // with a version above 30 here; ".jar" is caught by its extension.)
        (_, _, 0xCAFE_BABE | 0xCAFE_BABF) => big(4).is_some_and(|n| (1..=30).contains(&n)),
        // Linux
        (_, _, 0x7F45_4C46) => head.len() > 6 && (1..=2).contains(&head[4]) && (1..=2).contains(&head[5]) && head[6] == 1,
        _ => false,
    }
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
    if is_file && key.root != Root::External && crate::scan::is_cloud_marker(key.name()) {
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

/// Checks one zip entry name; returns the cleaned name.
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
        // Finder's "Compress" adds a __MACOSX folder, and other tools a "._"
        // file, with extra details Roadie doesn't use.
        let top = name.split('/').next().unwrap_or_default();
        if top == "__MACOSX" || (!name.contains('/') && top.starts_with("._")) || name.ends_with("/.DS_Store") || name == ".DS_Store" {
            continue;
        }
        tops.insert(name.split('/').next().unwrap_or_default().to_string());
        plan.push((i, name, entry.is_dir()));
    }
    let packages: Vec<&String> = tops.iter().filter(|t| t.to_lowercase().ends_with(&format!(".{}", archive::EXTENSION))).collect();
    if packages.len() != 1 || tops.len() != 1 {
        return Err(RoadieError::ArchiveInvalid(format!(
            "Expected one .{} folder and nothing else inside the .zip, found {} and {} other item(s).",
            archive::EXTENSION,
            packages.len(),
            tops.len() - packages.len()
        )));
    }
    // 2. Room to unpack, before writing anything.
    std::fs::create_dir_all(work).map_err(|e| RoadieError::Io(format!("Couldn't create the Work folder: {e}")))?;
    space::require(&[SpaceNeed::new("Unpacking the .zip (Roadie's Work folder)", work, total)])?;

    // 3. Extract, counting real bytes (sizes in the zip can lie).
    progress.begin(Phase::Unpacking, plan.len() as u64, total);
    let mut written: u64 = 0;
    let mut buf = vec![0u8; 1 << 20];
    for (i, name, is_dir) in plan {
        cancel.check()?;
        // A new folder: other spellings of a name are matched up later.
        let target = paths::safe_destination_with(work, &name, None)?;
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
        // In chunks, so a big video moves the bar and can be cancelled.
        progress.set_item(&name);
        let mut n = 0u64;
        loop {
            cancel.check()?;
            let got = limited.read(&mut buf).map_err(|e| RoadieError::ArchiveInvalid(format!("zip entry {name}: {e}")))?;
            if got == 0 {
                break;
            }
            out.write_all(&buf[..got]).map_err(RoadieError::from)?;
            n += got as u64;
            progress.add_bytes(got as u64);
        }
        if n != declared {
            return Err(RoadieError::ArchiveInvalid(format!("zip entry {name} isn't the size it claims")));
        }
        written += n;
        if written > total {
            return Err(RoadieError::ArchiveInvalid("The .zip file unpacks larger than it claims.".into()));
        }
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

/// Reads a package's manifest and checksum list after checking the seal
/// over both. (The files themselves are checked by `validate_package`.)
pub fn read_sealed(package: &Path) -> Result<(Vec<u8>, Vec<u8>)> {
    let manifest = read_limited(&package.join(archive::MANIFEST), archive::MAX_MANIFEST_BYTES)?;
    let checksums = read_limited(&package.join(archive::CHECKSUMS), archive::MAX_CHECKSUM_BYTES)?;
    let seal_data = read_limited(&package.join(archive::SEAL), 1 << 20)?;
    let seal: Seal =
        serde_json::from_slice(&seal_data).map_err(|e| RoadieError::ArchiveInvalid(format!("Seal.json can't be read ({e}).")))?;
    if support::sha256_bytes(&manifest) != seal.manifest_sha256 || support::sha256_bytes(&checksums) != seal.checksums_sha256 {
        return Err(RoadieError::ArchiveTampered);
    }
    Ok((manifest, checksums))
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
    let (manifest_data, checksum_data) = read_sealed(package)?;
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
    if manifest.items.len() > MAX_ITEMS {
        return Err(RoadieError::ArchiveInvalid("The manifest lists too many items.".into()));
    }
    let keys: Vec<ItemKey> = manifest.items.iter().map(|i| i.key.clone()).collect();
    let unique: BTreeSet<&ItemKey> = keys.iter().collect();
    if unique.len() != keys.len() || ItemKey::normalize(&keys).len() != keys.len() {
        return Err(RoadieError::ArchiveInvalid("The manifest lists duplicate or overlapping items.".into()));
    }
    let mut counts: std::collections::HashMap<ItemKey, u64> = keys.into_iter().map(|k| (k, 0)).collect();
    for path in checksums.keys() {
        cancel.check()?;
        let below = &path[archive::PAYLOAD.len() + 1..];
        let key = ItemKey::parse(below).map_err(|_| RoadieError::ArchiveInvalid(format!("Bad file entry {path}")))?;
        match key.containing().find(|k| counts.contains_key(k)) {
            Some(item) => *counts.entry(item).or_default() += 1,
            None => return Err(RoadieError::ArchiveInvalid(format!("File {path} isn't part of any listed item."))),
        }
        check_place(&key, true)?;
    }
    // Item names get the same checks as files: an item with no files must
    // not be able to point an import (or Clear out and replace) at a forbidden
    // place. And each item's file count must match the checksum list.
    for item in &manifest.items {
        check_place(&item.key, false)?;
        if item.key.root == Root::Support && crate::restore::is_private_pref(Path::new(&item.key.path)) {
            return Err(RoadieError::ForbiddenFileType(format!("{} is one computer's own private settings", item.key)));
        }
        if item.category != crate::scan::category_for(&item.key) {
            return Err(RoadieError::ArchiveInvalid(format!("{} is labelled as something it isn't.", item.key)));
        }
        if counts.get(&item.key) != Some(&item.file_count) {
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
    // Compared in one Unicode form: the same accented name can come back
    // from a USB stick or a share spelled the other way.
    let mut by_form: BTreeMap<String, &String> = BTreeMap::new();
    for p in on_disk.keys() {
        if let Some(twin) = by_form.insert(paths::nfc(p), p) {
            return Err(RoadieError::ArchiveInvalid(format!("Two files have the same name once accents are compared: {twin} and {p}.")));
        }
    }
    let mut respelled = BTreeMap::new();
    let mut missing = Vec::new();
    for listed in checksums.keys() {
        match by_form.remove(&paths::nfc(listed)) {
            Some(disk) if disk == listed => {}
            Some(disk) => {
                respelled.insert(listed.clone(), disk.clone());
            }
            None => missing.push(listed.clone()),
        }
    }
    // Clutter that the system adds when someone browses the folder is
    // ignored: only listed files are ever read or imported.
    let (clutter, extra): (Vec<String>, Vec<String>) =
        by_form.into_values().cloned().partition(|p| crate::scan::is_system_clutter(&paths::join_rel(package, p)));
    if !clutter.is_empty() {
        log.info(&format!("Ignored files the system added to the archive: {}", clutter.join(", ")));
    }
    if !extra.is_empty() {
        return Err(RoadieError::UnexpectedFiles(extra));
    }
    if !missing.is_empty() {
        return Err(RoadieError::MissingFiles(missing));
    }

    // 4. Re-hash everything.
    let ignored: BTreeSet<&String> = clutter.iter().collect();
    let total: u64 = on_disk.iter().filter(|(p, _)| !ignored.contains(p)).map(|(_, size)| size).sum();
    progress.begin(Phase::Validating, checksums.len() as u64, total);
    let mut bad = Vec::new();
    let mut programs = Vec::new();
    for (path, expected) in &checksums {
        cancel.check()?;
        let full = paths::join_rel(package, respelled.get(path).unwrap_or(path));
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
        let data = read_limited(&paths::join_rel(package, respelled.get(path).unwrap_or(path)), 64 << 20)?;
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
        held: Default::default(),
        respelled,
        clutter,
    })
}

/// An archive's list of contents, read without checking anything: only good
/// for asking the right questions early. `open` decides what's trusted.
pub fn peek(path: &Path) -> Option<Manifest> {
    let data = if file_kind(path) == FileKind::Dir {
        read_limited(&path.join(archive::MANIFEST), archive::MAX_MANIFEST_BYTES).ok()?
    } else {
        let mut zip = zip::ZipArchive::new(std::fs::File::open(path).ok()?).ok()?;
        let wanted = |n: &str| n.split_once('/').is_some_and(|(_, rest)| rest == archive::MANIFEST);
        let at = (0..zip.len()).find(|i| zip.name_for_index(*i).and_then(|n| n.ok()).is_some_and(|n| wanted(&n)))?;
        let mut data = Vec::new();
        zip.by_index(at).ok()?.take(archive::MAX_MANIFEST_BYTES).read_to_end(&mut data).ok()?;
        data
    };
    serde_json::from_slice(&data).ok()
}

/// Opens a .roadie folder or .zip and verifies everything.
pub fn open(engine: &Engine, path: &Path, progress: &Progress, cancel: &Cancel) -> Result<ValidatedArchive> {
    let log = engine.log("verify");
    let result = (|| {
        engine.paths.ensure()?;
        let is_zip = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("zip"));
        if is_zip {
            let work = engine.paths.work().join(format!("unzip-{}", util::new_id()));
            let lock = crate::unfinished::hold(&work)?;
            let unpacked = safe_unzip(path, &work, &log, progress, cancel)
                .and_then(|pkg| validate_package(&pkg, path, Some(work.clone()), &log, progress, cancel));
            match &unpacked {
                Ok(a) => *a.held.lock().unwrap_or_else(|p| p.into_inner()) = Some(lock),
                Err(_) => crate::unfinished::release(&work, Some(lock)),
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
    fn programs_are_told_from_databases_by_their_whole_header() {
        let is = |b: &[u8]| has_program_header(&mut std::io::Cursor::new(b.to_vec()));
        let mut pe = b"MZ".to_vec();
        pe.resize(0x40, 0);
        pe[0x3C] = 0x80;
        pe.resize(0x80, 0);
        pe.extend(b"PE\0\0rest");
        assert!(is(&pe));
        assert!(is(b"#!/bin/sh\necho hi") && is(b"#! /usr/bin/env python3\r\n"));
        assert!(is(&[0xCF, 0xFA, 0xED, 0xFE, 7, 0, 0, 1, 3, 0, 0, 0, 2, 0, 0, 0]), "Mac program");
        assert!(is(&[0xCA, 0xFE, 0xBA, 0xBE, 0, 0, 0, 2]), "Mac program for two processors");
        assert!(is(b"\x7fELF\x02\x01\x01"));
        // LevelDB records: 4 checksum bytes, length, type, data.
        assert!(!is(b"MZ\x90\x00\x05\x00\x01hello") && !is(b"#!\x41\x42\x05\x00\x01hello\n"));
        assert!(!is(&[0xCA, 0xFE, 0xBA, 0xBE, 0, 0, 0, 65]), "a Java class");
        assert!(!is(b"MZ") && !is(b""));
    }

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
