// =============================================================================
// File        : recovery.rs
// Project     : Roadie for ProPresenter (https://github.com/id10tmau5/roadie-pp)
// Description : Partial restores. Lists every change a restore point holds
//               (with what's needed to group them: item, category, folder,
//               type of change, drive, dates, file type, size, owner),
//               checks chosen changes before undoing them (edited since the
//               import? original missing?), and copies chosen originals,
//               optionally beside the current versions, to a folder for
//               inspection without changing anything in ProPresenter.
// Author      : Rocky Cooper (id10tmau5)
// Version     : 1.0.0
// Created     : 2026-12-21
// License     : MIT
// =============================================================================

use crate::engine::Engine;
use crate::error::{bytes, Result, RoadieError};
use crate::model::{ItemKey, Platform, Root};
use crate::paths::{self, file_kind, FileKind};
use crate::restore::{dir_for, undo_key, undo_steps, FileMeta, JournalEntry, Op, RestorePoint, RestorePointInfo};
use crate::scan;
use crate::space::{self, SpaceNeed};
use crate::support::{self, Cancel, Phase, Progress};
use crate::util;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// What undoing one change does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ChangeKind {
    /// The import replaced it: undo puts the original back.
    Replaced,
    /// The import removed it (clear out and replace): undo puts it back.
    Removed,
    /// The import added it: undo removes it (into a new restore point).
    Added,
    /// A folder the import removed because it was empty.
    FolderRemoved,
    /// ProPresenter's preferences (macOS).
    Preferences,
    /// A per-user font registration (Windows).
    FontRegistration,
}

impl ChangeKind {
    pub fn title(self) -> &'static str {
        match self {
            Self::Replaced => "Replaced by the import",
            Self::Removed => "Removed by the import",
            Self::Added => "Added by the import",
            Self::FolderRemoved => "Empty folder removed",
            Self::Preferences => "Preferences",
            Self::FontRegistration => "Font registration",
        }
    }
}

/// One change, with everything the picker groups by.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChangeItem {
    pub seq: u64,
    pub kind: ChangeKind,
    /// "Links updated" for files changed by the experimental link update.
    pub relinked: bool,
    pub path: String,
    /// "docs/Themes/Lower Third.pro" when inside ProPresenter's folders.
    pub key: Option<String>,
    /// Top-level item ("docs/Themes") and its category.
    pub item: Option<String>,
    pub category: Option<String>,
    /// Folder path to show in the tree ("ProPresenter data/Themes/...").
    pub display_path: String,
    pub file_name: String,
    pub extension: String,
    /// Details of the original (Replaced/Removed) or of the current file (Added).
    pub meta: FileMeta,
    /// Changes with the same value are undone together (the same file, or
    /// the workspace library).
    pub together: String,
    /// Already undone by an earlier partial restore.
    pub reverted: bool,
    /// The saved original is still in the restore point.
    pub original_available: bool,
}

/// A reason to look twice before undoing a change.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Conflict {
    pub seq: u64,
    pub path: String,
    pub problem: ConflictKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ConflictKind {
    /// Someone edited the file after the import; undo would replace that
    /// edit (the edit is still saved in the new restore point).
    ChangedSinceImport,
    /// The file the import wrote is gone; undo puts the original back anyway.
    RemovedSinceImport,
    /// The original is missing from the restore point and can't come back.
    OriginalMissing,
}

impl ConflictKind {
    pub fn explanation(self) -> &'static str {
        match self {
            Self::ChangedSinceImport => {
                "Changed after the import. Undoing replaces those later edits; they're saved in the new restore point, so they aren't lost."
            }
            Self::RemovedSinceImport => "Deleted or moved after the import. Undoing puts the original back.",
            Self::OriginalMissing => "The saved original is missing from the restore point, so this one can't be put back.",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RestoreContents {
    pub info: RestorePointInfo,
    pub changes: Vec<ChangeItem>,
}

impl RestoreContents {
    /// What an undo of `chosen` (None: everything left) puts back.
    pub fn left_to_undo(&self, chosen: Option<&BTreeSet<u64>>) -> Vec<&ChangeItem> {
        let picked: Option<BTreeSet<&str>> =
            chosen.map(|s| self.changes.iter().filter(|c| s.contains(&c.seq)).map(|c| c.together.as_str()).collect());
        self.changes.iter().filter(|c| !c.reverted && picked.as_ref().is_none_or(|p| p.contains(c.together.as_str()))).collect()
    }
}

/// The checksum Roadie wrote at each path (latest wins).
fn written(entries: &[JournalEntry]) -> BTreeMap<String, String> {
    let mut m = BTreeMap::new();
    for e in entries {
        match e.op {
            Op::Wrote | Op::Added => {
                if let Some(sha) = &e.sha256 {
                    m.insert(e.path.clone(), sha.clone());
                }
            }
            _ => {}
        }
    }
    m
}

/// Where a path sits for display and for folder grouping.
fn locate(engine: &Engine, path: &Path) -> (Option<ItemKey>, String) {
    let loc = &engine.locations;
    for (root, base, label) in [(Root::Docs, &loc.docs, "ProPresenter data"), (Root::Support, &loc.support, "ProPresenter support")] {
        if let Some(rel) = paths::relative_path(path, base) {
            return (ItemKey::new(root, &rel).ok(), format!("{label}/{rel}"));
        }
    }
    let parts: Vec<String> = path
        .components()
        .filter_map(|c| match c {
            std::path::Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
            std::path::Component::Prefix(p) => Some(p.as_os_str().to_string_lossy().trim_end_matches(':').to_string()),
            _ => None,
        })
        .collect();
    (None, format!("Other locations/{}", parts.join("/")))
}

/// Every change in a restore point, ready to pick from.
pub fn contents(engine: &Engine, id: &str) -> Result<RestoreContents> {
    let dir = dir_for(&engine.paths.restore_points(), id)?;
    let rp = RestorePoint::open(&dir)?;
    let entries = rp.entries()?;
    // One row per file: its first entry, which holds how it was before. It
    // may have been written after that, and written again by the
    // (experimental) link update.
    let mut wrote_at: BTreeSet<&str> = BTreeSet::new();
    let mut relinked: BTreeSet<&str> = BTreeSet::new();
    let mut left: BTreeSet<&str> = BTreeSet::new();
    for e in &entries {
        if matches!(e.op, Op::Wrote | Op::Added) {
            wrote_at.insert(&e.path);
        } else if e.op == Op::Replaced && wrote_at.contains(e.path.as_str()) {
            relinked.insert(&e.path);
        }
        if e.op.is_change() && !rp.info.reverted_seqs.contains(&e.seq) {
            left.insert(&e.path);
        }
    }
    let mut seen: BTreeSet<(bool, &str)> = BTreeSet::new();
    let mut changes = Vec::new();
    for e in entries.iter().filter(|e| e.op.is_change() && seen.insert((e.op == Op::Rmdir, &e.path))) {
        let path = PathBuf::from(&e.path);
        let kind = match e.op {
            Op::Replaced => ChangeKind::Replaced,
            Op::Removed if wrote_at.contains(e.path.as_str()) => ChangeKind::Replaced,
            Op::Removed => ChangeKind::Removed,
            Op::Added => ChangeKind::Added,
            Op::Rmdir => ChangeKind::FolderRemoved,
            Op::Prefs => ChangeKind::Preferences,
            Op::FontRegistration => ChangeKind::FontRegistration,
            Op::Mkdir | Op::Wrote => continue,
        };
        let (key, display_path) = match e.op {
            Op::Prefs => (None, format!("Preferences/{}.plist", e.domain.clone().unwrap_or_default())),
            _ => locate(engine, &path),
        };
        let item = key.as_ref().map(|k| {
            let c = k.components();
            // Mixed folders (e.g. Configuration/) are split one level down.
            if c.len() > 2 && scan::category_for_name(c[0]).is_none() {
                format!("{}/{}/{}", k.root.as_str(), c[0], c[1])
            } else {
                format!("{}/{}", k.root.as_str(), c[0])
            }
        });
        let category = key.as_ref().map(|k| scan::category_for(k).as_str().to_string());
        let meta = match (&e.meta, e.op) {
            (Some(m), _) => m.clone(),
            (None, Op::Added) => FileMeta::capture(&path),
            (None, _) => {
                let saved = e.saved.as_ref().map(|s| paths::join_rel(&rp.dir, s));
                let mut m = saved.as_deref().map(FileMeta::capture).unwrap_or_default();
                m.drive = crate::platform::drive_title(&path);
                m
            }
        };
        let file_name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| e.path.clone());
        let extension =
            if meta.is_dir { "(folder)".into() } else { path.extension().map(|x| x.to_string_lossy().to_lowercase()).unwrap_or_default() };
        let original_available = match e.op {
            Op::Replaced | Op::Removed => e.saved.as_ref().is_some_and(|s| file_kind(&paths::join_rel(&rp.dir, s)) != FileKind::Missing),
            Op::Prefs => e.prefs_existed != Some(true) || e.saved.as_ref().is_some_and(|s| paths::join_rel(&rp.dir, s).exists()),
            _ => true,
        };
        changes.push(ChangeItem {
            seq: e.seq,
            kind,
            relinked: relinked.contains(e.path.as_str()),
            path: e.path.clone(),
            key: key.as_ref().map(|k| k.to_string()),
            item,
            category,
            display_path,
            file_name,
            extension,
            meta,
            together: undo_key(e),
            reverted: !left.contains(e.path.as_str()),
            original_available,
        });
    }
    Ok(RestoreContents { info: rp.info.clone(), changes })
}

/// Checks the chosen changes (or every remaining one) before undoing them.
/// Reads each affected file once to compare checksums.
pub fn check(engine: &Engine, id: &str, seqs: Option<&BTreeSet<u64>>, progress: &Progress, cancel: &Cancel) -> Result<Vec<Conflict>> {
    let dir = dir_for(&engine.paths.restore_points(), id)?;
    let rp = RestorePoint::open(&dir)?;
    let entries = rp.entries()?;
    let wrote = written(&entries);
    let (steps, _) = undo_steps(&entries, &rp.info.reverted_seqs, seqs);
    let chosen: Vec<&JournalEntry> = steps.into_iter().rev().filter(|e| e.op.is_change()).collect();
    let size = |e: &&JournalEntry| std::fs::metadata(&e.path).map(|m| if m.is_file() { m.len() } else { 0 }).unwrap_or(0);
    let total: u64 = chosen.iter().filter(|e| wrote.contains_key(&e.path)).map(size).sum();
    progress.begin(Phase::Verifying, chosen.len() as u64, total);
    let mut out = Vec::new();
    for e in chosen {
        cancel.check()?;
        progress.advance(1, &e.path);
        let path = PathBuf::from(&e.path);
        if matches!(e.op, Op::Replaced | Op::Removed)
            && !e.saved.as_ref().is_some_and(|s| file_kind(&paths::join_rel(&rp.dir, s)) != FileKind::Missing)
        {
            out.push(Conflict { seq: e.seq, path: e.path.clone(), problem: ConflictKind::OriginalMissing });
            continue;
        }
        let Some(expected) = (match e.op {
            Op::Added | Op::Replaced | Op::Removed => wrote.get(&e.path),
            _ => None,
        }) else {
            continue;
        };
        match file_kind(&path) {
            FileKind::Missing => out.push(Conflict { seq: e.seq, path: e.path.clone(), problem: ConflictKind::RemovedSinceImport }),
            FileKind::File => {
                if &support::sha256_file_progress(&path, progress, cancel)? != expected {
                    out.push(Conflict { seq: e.seq, path: e.path.clone(), problem: ConflictKind::ChangedSinceImport });
                }
            }
            _ => out.push(Conflict { seq: e.seq, path: e.path.clone(), problem: ConflictKind::ChangedSinceImport }),
        }
    }
    progress.finish_phase();
    Ok(out)
}

/// Result of copying changes out for inspection.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtractResult {
    pub folder: PathBuf,
    pub originals: usize,
    pub current: usize,
    pub bytes: u64,
}

/// A temporary folder, removed when it's no longer needed.
struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Copies the chosen changes' saved originals ("before") and, optionally,
/// the current versions ("after") into a new folder inside `dest`, keeping
/// their folder structure, with checksums and a report. Read-only for
/// ProPresenter: nothing outside the new folder is changed.
pub fn extract(
    engine: &Engine,
    id: &str,
    seqs: Option<&BTreeSet<u64>>,
    dest: &Path,
    include_current: bool,
    progress: &Progress,
    cancel: &Cancel,
) -> Result<ExtractResult> {
    engine.require_accepted()?;
    let contents = contents(engine, id)?;
    let dir = dir_for(&engine.paths.restore_points(), id)?;
    let rp = RestorePoint::open(&dir)?;
    let entries: BTreeMap<u64, JournalEntry> = rp.entries()?.into_iter().map(|e| (e.seq, e)).collect();
    if file_kind(dest) != FileKind::Dir {
        return Err(RoadieError::DestinationNotWritable(dest.display().to_string()));
    }
    crate::export::check_destination(engine, dest)?;
    let chosen: Vec<&ChangeItem> = contents.changes.iter().filter(|c| seqs.is_none_or(|s| s.contains(&c.seq))).collect();
    if chosen.is_empty() {
        return Err(RoadieError::NothingSelected);
    }
    // (source, relative destination, side)
    let mut jobs: Vec<(PathBuf, String, &'static str)> = Vec::new();
    let mut notes = Vec::new();
    let scratch = Scratch(engine.paths.work().join(format!("prefs-{}", util::new_id())));
    for c in &chosen {
        let e = &entries[&c.seq];
        match e.op {
            Op::Replaced | Op::Removed => match &e.saved {
                Some(s) if file_kind(&paths::join_rel(&rp.dir, s)) != FileKind::Missing => {
                    jobs.push((paths::join_rel(&rp.dir, s), c.display_path.clone(), "before"));
                }
                _ => notes.push(format!("- {}: the saved original is missing.", c.display_path)),
            },
            Op::Prefs => match (&e.saved, e.prefs_existed) {
                (Some(s), Some(true)) => {
                    // Undo needs the passwords in there; a copy for looking at doesn't.
                    let copy = scratch.0.join(format!("{}.plist", c.seq));
                    let made = std::fs::create_dir_all(&scratch.0).is_ok()
                        && std::fs::copy(paths::join_rel(&rp.dir, s), &copy).is_ok()
                        && crate::prefs::strip_file(&copy).is_ok();
                    if made {
                        jobs.push((copy, c.display_path.clone(), "before"));
                        notes.push(format!("- {}: passwords and this computer's identity were left out.", c.display_path));
                    } else {
                        notes.push(format!("- {}: not copied, because its passwords couldn't be taken out safely.", c.display_path));
                    }
                }
                _ => notes.push(format!("- {}: there were no preferences before the import.", c.display_path)),
            },
            Op::Added => notes.push(format!("- {}: didn't exist before the import.", c.display_path)),
            Op::Rmdir => notes.push(format!("- {}: an empty folder (nothing to copy).", c.display_path)),
            Op::FontRegistration => notes.push(format!("- {}: a font registration (nothing to copy).", c.display_path)),
            Op::Mkdir | Op::Wrote => {}
        }
        if include_current && matches!(c.kind, ChangeKind::Replaced | ChangeKind::Added) {
            let p = PathBuf::from(&e.path);
            if matches!(file_kind(&p), FileKind::File | FileKind::Dir) {
                jobs.push((p, c.display_path.clone(), "after"));
            } else {
                notes.push(format!("- {}: no current version (it's been removed since).", c.display_path));
            }
        }
    }
    let total: u64 = jobs.iter().map(|(p, _, _)| scan::walk(p).total_bytes()).sum();
    space::require(&[SpaceNeed::new("Copy for inspection", dest, total)])?;

    let base = format!("Roadie-Restore-Copy_{}", util::sanitized_file_name(&contents.info.id));
    let mut out = dest.join(&base);
    let mut n = 2;
    while file_kind(&out) != FileKind::Missing {
        out = dest.join(format!("{base} {n}"));
        n += 1;
    }
    std::fs::create_dir(&out).map_err(|e| RoadieError::DestinationNotWritable(format!("{} ({e})", dest.display())))?;
    let files: Vec<(PathBuf, String, &'static str)> = jobs
        .iter()
        .flat_map(|(src, rel, side)| {
            let w = scan::walk(src);
            w.files
                .into_iter()
                .map(|f| (f.path, if f.relative.is_empty() { rel.clone() } else { format!("{rel}/{}", f.relative) }, *side))
                .collect::<Vec<_>>()
        })
        .collect();
    progress.begin(Phase::Copying, files.len() as u64, total);
    let mut sums: BTreeMap<&'static str, Vec<String>> = BTreeMap::new();
    let mut counts = (0usize, 0usize);
    for (src, rel, side) in &files {
        cancel.check()?;
        let safe_rel: Vec<String> = rel
            .split('/')
            .map(|c| {
                let mut c = c.to_string();
                if Platform::current() == Platform::Windows && paths::windows_name_problem(&c).is_some() {
                    c = util::sanitized_file_name(&c);
                }
                c
            })
            .collect();
        let target = paths::safe_destination_with(&out.join(side), &safe_rel.join("/"), None)?;
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(RoadieError::from)?;
        }
        progress.set_item(rel);
        let (sha, _) = support::copy_hashing(src, &target, progress, cancel)?;
        sums.entry(side).or_default().push(format!("{sha}  {side}/{}", safe_rel.join("/")));
        if *side == "before" {
            counts.0 += 1;
        } else {
            counts.1 += 1;
        }
        progress.advance(1, rel);
    }
    progress.finish_phase();
    let mut lines: Vec<String> = sums.into_values().flatten().collect();
    lines.sort();
    util::write_atomic(&out.join("Checksums.sha256"), (lines.join("\n") + "\n").as_bytes())?;
    let mut report = vec![
        format!("# Copy of restore point {}", contents.info.id),
        String::new(),
        format!("- Restore point: {} ({})", contents.info.title, contents.info.created_at),
        format!("- Copied: {}", util::now_rfc3339()),
        format!("- `before/`: {} original file(s), as they were before the import.", counts.0),
        format!(
            "- `after/`: {}",
            if include_current { format!("{} current file(s), as they are now.", counts.1) } else { "not requested.".into() }
        ),
        format!("- Total: {}", bytes(total)),
        String::new(),
        "Nothing in ProPresenter was changed. Folder names follow where each file lives on this computer.".into(),
    ];
    if !notes.is_empty() {
        report.push(String::new());
        report.push("## Notes".into());
        report.extend(notes);
    }
    util::write_atomic(&out.join("REPORT.md"), (report.join("\n") + "\n").as_bytes())?;
    Ok(ExtractResult { folder: out, originals: counts.0, current: counts.1, bytes: total })
}
