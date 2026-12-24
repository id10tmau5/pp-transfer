// =============================================================================
// File        : restore.rs
// Project     : Roadie for ProPresenter (https://github.com/id10tmau5/roadie-pp)
// Description : Restore points, the journal-first change writer, and undo.
//
//                 RestorePoints/<id>/Info.json
//                                    journal.jsonl   (one fsync'd line per change,
//                                                     written BEFORE the change)
//                                    originals/<n>   (what was replaced/removed)
//                                    Logs/
//
//               Every change is recorded before it happens and every step is
//               safe to replay, so a crash or power loss at any moment can be
//               rolled back. Undo works per file: each chosen file goes back
//               to how it was before the import, however many journal lines
//               it has. An undo gets its own restore point, so it can itself
//               be undone, and the points it affects are corrected too. Undo
//               checks free space first (on the same drive it can move the
//               originals back, which needs none), puts each original beside its place
//               and verifies it before the current file moves aside, and
//               carries on past a file it can't change (listed at the end,
//               and the undo can be tried again). Moves
//               across drives (Windows AppData on another drive, an external
//               media drive) are done as verified copy-then-delete.
// Author      : Rocky Cooper (id10tmau5)
// Version     : 1.0.0
// Created     : 2026-12-21
// License     : MIT
// =============================================================================

use crate::engine::Engine;
use crate::error::{short_list, Result, RoadieError};
use crate::model::{Locations, Platform};
use crate::paths::{self, file_kind, FileKind};
use crate::space::{self, SpaceNeed};
use crate::support::{self, Cancel, Phase, Progress, RunLock, RunLog};
use crate::util;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RestoreReason {
    Import,
    Undo,
    Rollback,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RestoreStatus {
    /// Changes may be half-applied (crash or power loss): offer rollback.
    InProgress,
    Committed,
    /// Undone by the user.
    Reverted,
    /// Undone automatically after a failure.
    RolledBack,
    /// Some of its changes were undone; the rest can still be undone.
    PartlyReverted,
}

impl RestoreStatus {
    /// Changes that can still be undone remain.
    pub fn undoable(self) -> bool {
        matches!(self, Self::InProgress | Self::Committed | Self::PartlyReverted)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RestorePointInfo {
    pub id: String,
    pub created_at: String,
    pub reason: RestoreReason,
    pub status: RestoreStatus,
    pub title: String,
    pub system_name: String,
    #[serde(default)]
    pub source_summary: Option<String>,
    #[serde(default)]
    pub reverted_by: Option<String>,
    #[serde(default)]
    pub reverts: Option<String>,
    #[serde(default)]
    pub change_count: u64,
    /// Journal entries already undone by a partial restore.
    #[serde(default)]
    pub reverted_seqs: BTreeSet<u64>,
    /// Undo points only: the entries being undone (None: everything), so an
    /// interrupted partial undo can be finished as chosen.
    #[serde(default)]
    pub chosen_seqs: Option<BTreeSet<u64>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Op {
    /// A folder was created (removed again on undo if empty).
    Mkdir,
    /// A file appeared where nothing existed.
    Added,
    /// An existing file/folder was saved, then replaced.
    Replaced,
    /// An existing file/folder was saved (clear & replace).
    Removed,
    /// A macOS preference domain was imported; previous values saved.
    Prefs,
    /// A per-user font was registered with Windows (HKCU Fonts value).
    FontRegistration,
    /// Informational: the file Roadie wrote at `path` (its checksum), so a
    /// later undo can tell whether someone changed it since.
    Wrote,
    /// An empty folder was removed (clear & replace).
    Rmdir,
}

impl Op {
    /// Entries a person can pick in a partial restore.
    pub fn is_change(self) -> bool {
        !matches!(self, Op::Mkdir | Op::Wrote)
    }
}

/// What a change is about: all changes with the same key are undone together.
/// Names that the file system treats as the same file count as one.
pub(crate) fn undo_key(e: &JournalEntry) -> String {
    if let (Some(unit), true) = (&e.unit, !matches!(e.op, Op::Mkdir | Op::Prefs | Op::FontRegistration)) {
        return format!("unit:{unit}");
    }
    match e.op {
        Op::Prefs => format!("prefs:{}", e.domain.as_deref().unwrap_or(&e.path)),
        Op::FontRegistration => format!("font:{}", e.value_name.as_deref().unwrap_or(&e.path)),
        Op::Rmdir | Op::Mkdir => format!("dir:{}", e.path),
        _ => format!("file:{}", paths::name_key(&e.path)),
    }
}

/// The chosen changes plus every other change to the same files: a file is
/// always undone as a whole.
pub fn whole_files(entries: &[JournalEntry], seqs: &BTreeSet<u64>) -> BTreeSet<u64> {
    let keys: BTreeSet<String> = entries.iter().filter(|e| seqs.contains(&e.seq)).map(undo_key).collect();
    entries.iter().filter(|e| e.op.is_change() && keys.contains(&undo_key(e))).map(|e| e.seq).collect()
}

/// What a file or folder looked like when it was saved (for grouping and
/// review in partial restores).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileMeta {
    pub size: u64,
    pub file_count: u64,
    pub is_dir: bool,
    pub modified: Option<i64>,
    pub created: Option<i64>,
    pub owner: Option<String>,
    pub drive: String,
}

impl FileMeta {
    /// Reads a file's or folder's details (never follows links).
    pub fn capture(path: &Path) -> FileMeta {
        let md = fs::symlink_metadata(path).ok();
        let is_dir = md.as_ref().is_some_and(|m| m.is_dir());
        let (size, count) = if is_dir {
            let w = crate::scan::walk(path);
            (w.total_bytes(), w.files.len() as u64)
        } else {
            (md.as_ref().map(|m| m.len()).unwrap_or(0), 1)
        };
        FileMeta {
            size,
            file_count: count,
            is_dir,
            modified: md.as_ref().and_then(|m| crate::platform::unix_time(m.modified())),
            created: md.as_ref().and_then(|m| crate::platform::unix_time(m.created())),
            owner: crate::platform::file_owner(path),
            drive: crate::platform::drive_title(path),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JournalEntry {
    pub seq: u64,
    pub op: Op,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saved: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefs_existed: Option<bool>,
    /// FontRegistration: registry value name (data is `path`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value_name: Option<String>,
    /// FontRegistration: what the value held before, if it existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous: Option<String>,
    /// Files that only work together share a value here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    /// Replaced/Removed: details of the original when it was saved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meta: Option<FileMeta>,
}

pub struct RestorePoint {
    pub dir: PathBuf,
    pub info: RestorePointInfo,
    journal: Option<File>,
    seq: u64,
    saved_counter: u64,
}

impl RestorePoint {
    fn info_path(&self) -> PathBuf {
        self.dir.join("Info.json")
    }
    fn journal_path(&self) -> PathBuf {
        self.dir.join("journal.jsonl")
    }

    pub fn create(
        store: &Path,
        reason: RestoreReason,
        title: &str,
        system_name: &str,
        source_summary: Option<String>,
    ) -> Result<RestorePoint> {
        let now = util::rfc3339(util::unix_now());
        let compact: String = now.chars().filter(|c| c.is_ascii_digit()).collect();
        let reason_s = match reason {
            RestoreReason::Import => "import",
            RestoreReason::Undo => "undo",
            RestoreReason::Rollback => "rollback",
        };
        let id = format!("{}-{}-{reason_s}-{}", &compact[..8], &compact[8..14], &util::new_id()[..6]);
        let dir = store.join(&id);
        fs::create_dir_all(dir.join("originals")).map_err(RoadieError::from)?;
        restrict(&dir);
        let info = RestorePointInfo {
            id,
            created_at: now,
            reason,
            status: RestoreStatus::InProgress,
            title: title.into(),
            system_name: system_name.into(),
            source_summary,
            reverted_by: None,
            reverts: None,
            change_count: 0,
            reverted_seqs: BTreeSet::new(),
            chosen_seqs: None,
        };
        let mut rp = RestorePoint { dir, info, journal: None, seq: 0, saved_counter: 0 };
        // The empty journal first: a folder without Info.json isn't listed,
        // so a crash between the two leaves nothing that needs undoing.
        let f = OpenOptions::new().create_new(true).append(true).open(rp.journal_path()).map_err(RoadieError::from)?;
        f.sync_all().map_err(RoadieError::from)?;
        rp.journal = Some(f);
        rp.save_info()?;
        Ok(rp)
    }

    pub fn open(dir: &Path) -> Result<RestorePoint> {
        let info: RestorePointInfo = util::load_json(&dir.join("Info.json"), 64 << 20)
            .map_err(|e| RoadieError::RestorePointInvalid(format!("{} ({e})", dir.display())))?;
        Ok(RestorePoint { dir: dir.to_path_buf(), info, journal: None, seq: 0, saved_counter: 0 })
    }

    pub fn save_info(&self) -> Result<()> {
        util::save_json(&self.info, &self.info_path())
    }

    pub fn set_status(&mut self, s: RestoreStatus, reverted_by: Option<String>) -> Result<()> {
        self.info.status = s;
        if reverted_by.is_some() {
            self.info.reverted_by = reverted_by;
        }
        self.save_info()
    }

    /// Start of the name of every temporary file made next to its
    /// destination, so exactly these can be cleaned up after a crash.
    fn temp_prefix(&self) -> String {
        format!(".roadie-{}-", self.info.id)
    }

    fn new_saved(&mut self) -> (String, PathBuf) {
        self.saved_counter += 1;
        let rel = format!("originals/{:06}", self.saved_counter);
        let p = paths::join_rel(&self.dir, &rel);
        (rel, p)
    }

    /// Appends one entry and forces it to disk before returning.
    fn record(&mut self, mut e: JournalEntry) -> Result<()> {
        let f = self.journal.as_mut().ok_or_else(|| RoadieError::RestorePointInvalid("journal isn't open for writing".into()))?;
        self.seq += 1;
        e.seq = self.seq;
        let mut line = serde_json::to_vec(&e)?;
        line.push(b'\n');
        f.write_all(&line).map_err(RoadieError::from)?;
        f.sync_all().map_err(RoadieError::from)?;
        if e.op.is_change() {
            self.info.change_count += 1;
        }
        Ok(())
    }

    fn entry(op: Op, path: &Path) -> JournalEntry {
        JournalEntry {
            seq: 0,
            op,
            path: path.to_string_lossy().into_owned(),
            saved: None,
            sha256: None,
            domain: None,
            prefs_existed: None,
            value_name: None,
            previous: None,
            unit: None,
            meta: None,
        }
    }

    /// Entries in order (see `read_journal`).
    pub fn entries(&self) -> Result<Vec<JournalEntry>> {
        Ok(self.read_journal()?.0)
    }

    /// Entries in order, and whether part of the record is damaged. Only a
    /// torn last line (power loss while writing it) is normal: that change
    /// never started.
    pub fn read_journal(&self) -> Result<(Vec<JournalEntry>, bool)> {
        let data = fs::read(self.journal_path()).map_err(RoadieError::from)?;
        let lines: Vec<&[u8]> = data.split(|b| *b == b'\n').filter(|l| !l.is_empty()).collect();
        let mut out: Vec<JournalEntry> = Vec::with_capacity(lines.len());
        let mut damaged = false;
        for (i, line) in lines.iter().enumerate() {
            match serde_json::from_slice::<JournalEntry>(line) {
                Ok(mut e) => {
                    damaged |= e.seq != out.last().map_or(0, |p| p.seq) + 1;
                    // Saved originals only ever live in this restore point.
                    if e.saved.as_ref().is_some_and(|s| !s.starts_with("originals/") || paths::validate_relative(s).is_err()) {
                        e.saved = None;
                        damaged = true;
                    }
                    out.push(e);
                }
                Err(_) => damaged |= i + 1 < lines.len() || data.ends_with(b"\n"),
            }
        }
        Ok((out, damaged))
    }

    pub fn close(&mut self) -> Result<()> {
        self.journal = None;
        self.save_info()
    }

    pub fn logs_dir(&self) -> PathBuf {
        self.dir.join("Logs")
    }
}

#[cfg(unix)]
fn restrict(dir: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
}
#[cfg(not(unix))]
fn restrict(_dir: &Path) {}

// MARK: - Moving and copying safely ---------------------------------------------

/// Copies a file or folder tree to a new location (never following links).
fn copy_tree(from: &Path, to: &Path, cancel: &Cancel) -> Result<()> {
    match file_kind(from) {
        FileKind::File => {
            let (digest, _) = support::copy_hashing(from, to, &Progress::silent(), cancel)?;
            // Re-read the copy: moves between drives must arrive intact
            // before the original is removed.
            if support::sha256_file(to, cancel)? != digest {
                return Err(RoadieError::ChecksumMismatch(vec![to.display().to_string()]));
            }
            Ok(())
        }
        FileKind::Dir => {
            fs::create_dir(to).map_err(RoadieError::from)?;
            for e in fs::read_dir(from).map_err(RoadieError::from)? {
                let e = e.map_err(RoadieError::from)?;
                copy_tree(&e.path(), &to.join(e.file_name()), cancel)?;
            }
            Ok(())
        }
        _ => Err(RoadieError::ForbiddenFileType(format!("link or special file {}", from.display()))),
    }
}

/// Removes temporary files that a crash left behind: only names `owner`
/// made, only in the folders `entries` touched, and in its own folder.
fn clean_temps(owner: &RestorePoint, entries: &[JournalEntry], log: &RunLog) {
    let mut folders: BTreeSet<PathBuf> = entries
        .iter()
        .filter(|e| !matches!(e.op, Op::Prefs | Op::FontRegistration))
        .filter_map(|e| Path::new(&e.path).parent().map(Path::to_path_buf))
        .collect();
    let own = owner.dir.join("originals");
    folders.insert(own.clone());
    let prefix = owner.temp_prefix();
    for folder in folders {
        for e in fs::read_dir(&folder).into_iter().flatten().flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with(&prefix) || (folder == own && name.starts_with(".roadie-move-")) {
                match remove_any(&e.path()) {
                    Ok(()) => log.info(&format!("Removed the unfinished copy {}", e.path().display())),
                    Err(err) => log.warn(&format!("Couldn't remove the unfinished copy {}: {err}", e.path().display())),
                }
            }
        }
    }
}

fn remove_any(p: &Path) -> std::io::Result<()> {
    match file_kind(p) {
        FileKind::Dir => fs::remove_dir_all(p),
        FileKind::Missing => Ok(()),
        _ => fs::remove_file(p),
    }
}

/// Moves a file or folder; across drives it copies to a temporary name,
/// renames that into place, and only then deletes the original.
pub fn move_item(from: &Path, to: &Path, cancel: &Cancel) -> Result<()> {
    if fs::rename(from, to).is_ok() {
        return Ok(());
    }
    let parent = to.parent().ok_or_else(|| RoadieError::InvalidPath(to.display().to_string()))?;
    let temp = parent.join(format!(".roadie-move-{}", util::new_id()));
    if let Err(e) = copy_tree(from, &temp, cancel) {
        let _ = remove_any(&temp);
        return Err(e);
    }
    fs::rename(&temp, to).map_err(|e| {
        let _ = remove_any(&temp);
        RoadieError::Io(format!("Couldn't move \"{}\": {e}", from.display()))
    })?;
    remove_any(from).map_err(|e| RoadieError::Io(format!("Copied \"{}\" but couldn't remove the original: {e}", from.display())))
}

// MARK: - Change writer ----------------------------------------------------------

/// Journal-first file operations for one restore point.
pub struct ChangeWriter<'a> {
    pub rp: &'a mut RestorePoint,
    pub log: &'a RunLog,
    /// Where to say what's happening while originals are saved (can take a while for big files).
    pub progress: Option<&'a Progress>,
    /// Set while writing files that only work together (the workspace
    /// library): they're undone together too.
    pub unit: Option<String>,
}

impl<'a> ChangeWriter<'a> {
    pub fn new(rp: &'a mut RestorePoint, log: &'a RunLog, progress: Option<&'a Progress>) -> Self {
        ChangeWriter { rp, log, progress, unit: None }
    }

    fn record(&mut self, mut e: JournalEntry) -> Result<()> {
        e.unit = self.unit.clone();
        self.rp.record(e)
    }

    /// Moves an existing file or folder into the restore point.
    pub fn displace(&mut self, path: &Path, op: Op, cancel: &Cancel) -> Result<()> {
        self.displace_known(path, op, None, cancel)
    }

    /// The same, when the file's checksum was just read (`sha`).
    pub fn displace_known(&mut self, path: &Path, op: Op, sha: Option<String>, cancel: &Cancel) -> Result<()> {
        if let Some(p) = self.progress {
            p.set_item(&format!("Saving the original {} in the restore point", path.file_name().unwrap_or_default().to_string_lossy()));
        }
        let (rel, saved) = self.rp.new_saved();
        let sha = if file_kind(path) == FileKind::File && sha.is_none() { Some(support::sha256_file(path, cancel)?) } else { sha };
        let mut e = RestorePoint::entry(op, path);
        e.saved = Some(rel.clone());
        e.sha256 = sha;
        e.meta = Some(FileMeta::capture(path));
        self.record(e)?;
        move_item(path, &saved, cancel)?;
        self.log.info(&format!("Saved original {} -> {rel}", path.display()));
        Ok(())
    }

    /// Creates missing parent folders (journaled). Something in the way is
    /// saved into the restore point when allowed.
    pub fn ensure_parents(&mut self, path: &Path, allow_displacing: bool, cancel: &Cancel) -> Result<()> {
        let mut missing = Vec::new();
        let mut current = path.parent().map(Path::to_path_buf);
        while let Some(dir) = current {
            match file_kind(&dir) {
                FileKind::Dir => break,
                FileKind::Missing => {}
                FileKind::Link | FileKind::Other => return Err(RoadieError::UnsafePath(dir.display().to_string())),
                FileKind::File => {
                    if !allow_displacing {
                        return Err(RoadieError::Io(format!(
                            "\"{}\" is in the way and the chosen option keeps existing files.",
                            dir.display()
                        )));
                    }
                    if is_private_pref(&dir) {
                        return Err(RoadieError::UnsafePath(dir.display().to_string()));
                    }
                    self.displace(&dir, Op::Removed, cancel)?;
                }
            }
            missing.push(dir.clone());
            current = dir.parent().map(Path::to_path_buf);
        }
        for dir in missing.into_iter().rev() {
            self.record(RestorePoint::entry(Op::Mkdir, &dir))?;
            fs::create_dir(&dir).map_err(|e| RoadieError::Io(format!("Couldn't create \"{}\": {e}", dir.display())))?;
        }
        Ok(())
    }

    /// Notes the checksum of a file Roadie just wrote (see `Op::Wrote`).
    pub fn record_wrote(&mut self, path: &Path, sha: &str) -> Result<()> {
        let mut e = RestorePoint::entry(Op::Wrote, path);
        e.sha256 = Some(sha.to_string());
        self.record(e)
    }

    /// Empties a folder file by file (each saved into the restore point, so
    /// any single file can be put back later), then removes the folders
    /// left empty. Returns how many files were saved. Never touches a
    /// ProPresenter Cloud workspace, a workspace's thumbnails, or this
    /// computer's own private Windows preference files.
    pub fn clear_folder(&mut self, dir: &Path, cancel: &Cancel) -> Result<usize> {
        if crate::scan::is_cloud_workspace(dir) {
            return Err(RoadieError::UnsafePath(format!("{} is a ProPresenter Cloud workspace, which Roadie never clears", dir.display())));
        }
        if file_kind(dir) != FileKind::Dir {
            if file_kind(dir) == FileKind::Missing {
                return Ok(0);
            }
            if is_private_pref(dir) {
                return Ok(0);
            }
            self.displace(dir, Op::Removed, cancel)?;
            return Ok(1);
        }
        let walked = crate::scan::walk(dir);
        if !walked.unreadable.is_empty() {
            return Err(RoadieError::Io(format!("Couldn't open {}, so nothing in it was cleared", short_list(&walked.unreadable))));
        }
        let files: Vec<_> = walked.files.into_iter().filter(|f| !is_private_pref(&f.path)).collect();
        for f in &files {
            cancel.check()?;
            self.displace(&f.path, Op::Removed, cancel)?;
        }
        let mut dirs = Vec::new();
        collect_dirs(dir, &mut dirs);
        dirs.sort_by_key(|d| std::cmp::Reverse(d.components().count()));
        for d in dirs {
            if fs::read_dir(&d).is_ok_and(|mut it| it.next().is_none()) {
                self.record(RestorePoint::entry(Op::Rmdir, &d))?;
                fs::remove_dir(&d).map_err(|e| RoadieError::Io(format!("Couldn't remove the empty folder \"{}\": {e}", d.display())))?;
            }
        }
        Ok(files.len())
    }

    pub fn record_added(&mut self, path: &Path, sha: &str) -> Result<()> {
        let mut e = RestorePoint::entry(Op::Added, path);
        e.sha256 = Some(sha.to_string());
        self.record(e)
    }

    /// Copies `source` beside `destination`, checks its hash, then renames
    /// it into place in one step.
    pub fn place(&mut self, source: &Path, destination: &Path, expected: Option<&str>, progress: &Progress, cancel: &Cancel) -> Result<()> {
        let staged = self.stage(source, destination, expected, progress, cancel)?;
        self.swap_in(&staged, destination)
    }

    /// First half of `place`: a verified copy under a temporary name beside
    /// `destination`, which isn't touched yet.
    fn stage(
        &mut self,
        source: &Path,
        destination: &Path,
        expected: Option<&str>,
        progress: &Progress,
        cancel: &Cancel,
    ) -> Result<PathBuf> {
        let parent = destination.parent().ok_or_else(|| RoadieError::InvalidPath(destination.display().to_string()))?;
        if file_kind(source) == FileKind::Dir {
            let temp = parent.join(format!("{}{}", self.rp.temp_prefix(), &util::new_id()[..8]));
            if let Err(e) = copy_tree(source, &temp, cancel) {
                let _ = remove_any(&temp);
                return Err(e);
            }
            return Ok(temp);
        }
        let temp = parent.join(format!("{}{}.tmp", self.rp.temp_prefix(), &util::new_id()[..8]));
        let (digest, _) = match support::copy_hashing(source, &temp, progress, cancel) {
            Ok(v) => v,
            Err(e) => {
                let _ = fs::remove_file(&temp);
                return Err(e);
            }
        };
        if expected.is_some_and(|x| x != digest) {
            let _ = fs::remove_file(&temp);
            return Err(RoadieError::ChecksumMismatch(vec![source.display().to_string()]));
        }
        Ok(temp)
    }

    /// Second half of `place`: the staged copy takes its final name.
    fn swap_in(&mut self, staged: &Path, destination: &Path) -> Result<()> {
        fs::rename(staged, destination).map_err(|e| {
            let _ = remove_any(staged);
            RoadieError::Io(format!("Couldn't move \"{}\" into place: {e}", destination.display()))
        })
    }

    /// Imports a macOS preference domain with `defaults`, saving old values.
    pub fn apply_preferences(&mut self, domain: &str, plist: &Path) -> Result<()> {
        if !Locations::is_propresenter_prefs_file(&format!("{domain}.plist")) || Platform::current() != Platform::Macos {
            return Err(RoadieError::ForbiddenFileType(format!("{domain} isn't a ProPresenter preferences domain on this computer")));
        }
        let (rel, saved) = self.rp.new_saved();
        let existed = support::run_tool("/usr/bin/defaults", &["read", domain]).is_ok_and(|o| o.status == 0);
        // Preferences that exist but can't be saved first: stop, rather than
        // replace them without a way back (or without this Mac's own secrets).
        if existed && !support::run_tool("/usr/bin/defaults", &["export", domain, &saved.to_string_lossy()]).is_ok_and(|o| o.status == 0) {
            return Err(RoadieError::Io(format!(
                "Couldn't save this Mac's current {domain} preferences before replacing them, so they were left unchanged."
            )));
        }
        let mut e = RestorePoint::entry(Op::Prefs, Path::new(domain));
        e.saved = existed.then_some(rel);
        e.domain = Some(domain.into());
        e.prefs_existed = Some(existed);
        self.record(e)?;
        // This computer keeps its own passwords, identity and updater state
        // (defaults import replaces the whole domain). Merged next to the
        // saved copy so a failure leaves nothing behind but the restore point.
        let merged = saved.with_file_name(format!("incoming-{}.plist", crate::util::new_id()));
        let scratch = saved.parent().map(Path::to_path_buf).unwrap_or_else(std::env::temp_dir);
        std::fs::create_dir_all(&scratch)?;
        let kept = crate::prefs::merge_for_import(plist, existed.then_some(saved.as_path()), &merged, &scratch);
        let kept = match kept {
            Ok(k) => k,
            Err(e) => {
                let _ = std::fs::remove_file(&merged);
                return Err(RoadieError::Unsupported(format!(
                    "Couldn't keep this computer's ProPresenter passwords while importing {domain}, so its preferences were not changed ({e})."
                )));
            }
        };
        let result = support::require_tool("/usr/bin/defaults", &["import", domain, &merged.to_string_lossy()]);
        let _ = std::fs::remove_file(&merged);
        result?;
        self.log.info(&format!(
            "Imported preferences {domain} (previous values {}; kept this computer's own {})",
            if existed { "saved" } else { "didn't exist" },
            if kept.is_empty() { "nothing (none set)".to_string() } else { kept.join(", ") }
        ));
        Ok(())
    }

    /// Windows only: registers a per-user font file so apps can use it.
    pub fn register_font(&mut self, value_name: &str, font_path: &Path) -> Result<()> {
        if Platform::current() != Platform::Windows {
            return Ok(());
        }
        let mut e = RestorePoint::entry(Op::FontRegistration, font_path);
        e.value_name = Some(value_name.into());
        e.previous = registered_font(value_name);
        self.record(e)?;
        set_registered_font(value_name, Some(&font_path.to_string_lossy()))?;
        self.log.info(&format!("Registered font \"{value_name}\" for this user"));
        Ok(())
    }
}

/// SQLite keeps recent changes in side files next to a database. A side file
/// that meets another computer's database corrupts it, so they always move
/// together.
pub const DATABASE_SIDES: [&str; 3] = ["-wal", "-shm", "-journal"];

/// "folder/x.db" + "-wal" -> "folder/x.db-wal".
pub fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(suffix);
    path.with_file_name(name)
}

/// The side files `path` has now, if it's (or was) a database.
pub fn database_sides(path: &Path) -> Vec<PathBuf> {
    DATABASE_SIDES.iter().map(|s| with_suffix(path, s)).filter(|p| file_kind(p) == FileKind::File).collect()
}

pub const FONTS_KEY: &str = r"HKCU\Software\Microsoft\Windows NT\CurrentVersion\Fonts";

/// The file a per-user font value points to now (Windows).
fn registered_font(value_name: &str) -> Option<String> {
    let reg = crate::platform::windows_system32().join("reg.exe");
    let out = support::run_tool(&reg.to_string_lossy(), &["query", FONTS_KEY, "/v", value_name]).ok().filter(|o| o.status == 0)?;
    out.stdout.lines().find_map(|l| l.split_once("REG_SZ").map(|(_, v)| v.trim().to_string())).filter(|v| !v.is_empty())
}

/// Points a per-user font value at a file, or removes the value (Windows).
fn set_registered_font(value_name: &str, file: Option<&str>) -> Result<()> {
    let reg = crate::platform::windows_system32().join("reg.exe");
    let args: Vec<&str> = match file {
        Some(f) => vec!["add", FONTS_KEY, "/v", value_name, "/t", "REG_SZ", "/d", f, "/f"],
        None if registered_font(value_name).is_none() => return Ok(()),
        None => vec!["delete", FONTS_KEY, "/v", value_name, "/f"],
    };
    support::require_tool(&reg.to_string_lossy(), &args).map(|_| ())
}

/// A Windows preference file this computer keeps for itself
/// (Preferences/NetworkPreferences.proPref and friends), or anything that
/// would need such a file to be a folder.
pub fn is_private_pref(path: &Path) -> bool {
    path.ancestors().any(is_private_pref_name)
}

fn is_private_pref_name(path: &Path) -> bool {
    let Some(name) = path.file_name().map(|n| n.to_string_lossy().to_string()) else { return false };
    if name.eq_ignore_ascii_case("PathSettings.proPaths") {
        return true;
    }
    let in_prefs = path.parent().and_then(|p| p.file_name()).is_some_and(|n| n.eq_ignore_ascii_case("Preferences"));
    in_prefs && crate::prefs::is_windows_private_file(&name)
}

/// Every folder under `dir` (itself included), never going into a
/// ProPresenter Cloud workspace.
fn collect_dirs(dir: &Path, out: &mut Vec<PathBuf>) {
    if file_kind(dir) != FileKind::Dir || crate::scan::is_cloud_workspace(dir) {
        return;
    }
    out.push(dir.to_path_buf());
    for e in fs::read_dir(dir).into_iter().flatten().flatten() {
        collect_dirs(&e.path(), out);
    }
}

// MARK: - Store ------------------------------------------------------------------

pub fn list(store: &Path) -> Vec<RestorePointInfo> {
    let mut v: Vec<RestorePointInfo> =
        fs::read_dir(store).into_iter().flatten().flatten().filter_map(|e| RestorePoint::open(&e.path()).ok().map(|r| r.info)).collect();
    v.sort_by(|a, b| b.created_at.cmp(&a.created_at).then(b.id.cmp(&a.id)));
    v
}

/// Imports that never finished (crash, power loss, force quit).
pub fn interrupted(store: &Path) -> Vec<RestorePointInfo> {
    list(store).into_iter().filter(|i| i.status == RestoreStatus::InProgress).collect()
}

pub fn dir_for(store: &Path, id: &str) -> Result<PathBuf> {
    paths::validate_component(id)?;
    Ok(store.join(id))
}

pub fn size(store: &Path, id: &str) -> u64 {
    dir_for(store, id).map(|d| crate::scan::walk(&d).total_bytes()).unwrap_or(0)
}

/// Permanently deletes a restore point (user action only, never automatic).
pub fn delete(store: &Path, id: &str) -> Result<()> {
    let dir = dir_for(store, id)?;
    let rp = RestorePoint::open(&dir)?;
    if rp.info.status == RestoreStatus::InProgress {
        return Err(RoadieError::RestorePointInvalid("it belongs to something that was interrupted; finish that first".into()));
    }
    fs::remove_dir_all(&dir).map_err(RoadieError::from)
}

// MARK: - Undo -------------------------------------------------------------------

/// The undo to run for `id`: an undo that was cut off is finished (its own
/// target and choice), anything else is undone as asked. Returns the restore
/// point to work on and the chosen changes (None: everything left).
pub fn undo_scope(store: &Path, id: &str, seqs: Option<&BTreeSet<u64>>) -> Result<(String, Option<BTreeSet<u64>>)> {
    let point = RestorePoint::open(&dir_for(store, id)?)?;
    let unfinished = point.info.status == RestoreStatus::InProgress && point.info.reason != RestoreReason::Import;
    match point.info.reverts {
        Some(target) if unfinished => {
            if seqs.is_some() {
                return Err(RoadieError::Unsupported("This undo was interrupted, so it can only be finished as a whole.".into()));
            }
            Ok((target, point.info.chosen_seqs))
        }
        _ => Ok((id.to_string(), seqs.cloned())),
    }
}

/// Undoes only the chosen journal entries (`seqs`), or everything left
/// when `seqs` is None. A file is always undone as a whole. The rest can be
/// undone later.
pub fn revert_selected(
    engine: &Engine,
    id: &str,
    seqs: Option<&BTreeSet<u64>>,
    progress: &Progress,
    cancel: &Cancel,
) -> Result<RestorePointInfo> {
    let log = engine.log(if seqs.is_some() { "partial-undo" } else { "undo" });
    let r = (|| {
        engine.preconditions()?;
        let _lock = RunLock::acquire(&engine.paths.lock_file())?;
        let store = engine.paths.restore_points();
        let mut point = RestorePoint::open(&dir_for(&store, id)?)?;
        let (target, chosen) = undo_scope(&store, id, seqs)?;
        let _guard = engine.guard(crate::guard::TaskKind::Undo, cancel, &log);
        if target == id {
            let reason = if point.info.status == RestoreStatus::InProgress { RestoreReason::Rollback } else { RestoreReason::Undo };
            return revert_locked(engine, &point.dir, reason, chosen.as_ref(), &log, progress, cancel);
        }
        // An undo that was cut off (power loss): undoing IT would put the
        // imported files back, so finish what it started instead.
        log.info(&format!("{id} is an undo that was interrupted; finishing it."));
        let dir = dir_for(&store, &target)?;
        let mut finished = point.info.clone();
        if let Ok(t) = RestorePoint::open(&dir) {
            let entries = t.entries()?;
            clean_temps(&point, &entries, &log);
            let wanted = chosen.as_ref().map(|c| whole_files(&entries, c));
            let left = entries
                .iter()
                .any(|e| e.op.is_change() && !t.info.reverted_seqs.contains(&e.seq) && wanted.as_ref().is_none_or(|w| w.contains(&e.seq)));
            if left && t.info.status.undoable() {
                finished = revert_locked(engine, &dir, point.info.reason, chosen.as_ref(), &log, progress, cancel)?;
            }
        }
        point.info.change_count = point.entries()?.iter().filter(|e| e.op.is_change()).count() as u64;
        point.set_status(RestoreStatus::Committed, None)?;
        Ok(finished)
    })();
    if let Err(e) = &r {
        log.error(&format!("Undo failed: {e}"));
    }
    r
}

/// What an undo writes, per drive: originals going back, and current files
/// moving to a restore point on another drive. With `moving`, originals on
/// the destination's own drive are moved back, which needs no space.
fn undo_space(engine: &Engine, dir: &Path, entries: &[&JournalEntry], moving: bool) -> Vec<SpaceNeed> {
    let store = engine.paths.restore_points();
    let store_drive = space::drive_id(&store);
    let size = |p: &Path| crate::scan::walk(p).total_bytes();
    let mut per_folder: std::collections::BTreeMap<PathBuf, (u64, u64)> = Default::default();
    for e in entries {
        let dest = PathBuf::from(&e.path);
        let back = match (e.op, &e.saved) {
            (Op::Replaced | Op::Removed, Some(s)) => {
                // Already back from an earlier try: nothing to write.
                let there = moving && e.sha256.as_deref().is_some_and(|h| is_file_with(&dest, h, &Cancel::new()));
                if there {
                    continue;
                }
                size(&paths::join_rel(dir, s))
            }
            (Op::Added, _) => 0,
            _ => continue,
        };
        let sums = per_folder.entry(dest.parent().unwrap_or(&dest).to_path_buf()).or_default();
        sums.0 += back;
        sums.1 += size(&dest);
    }
    let mut needs = Vec::new();
    for (folder, (back, aside)) in per_folder {
        let same_drive = space::drive_id(&folder) == store_drive;
        if !(moving && same_drive) {
            needs.push(SpaceNeed::new("Putting the originals back", &folder, back));
        }
        if !same_drive {
            needs.push(SpaceNeed::new("Restore point (current files from another drive)", &store, aside));
        }
    }
    needs
}

/// Whether the originals must be moved back rather than copied, because
/// there's no room for copies. An error if there's no room either way.
fn must_move(engine: &Engine, dir: &Path, steps: &[&JournalEntry]) -> Result<bool> {
    if space::check(&undo_space(engine, dir, steps, false)).ok() {
        return Ok(false);
    }
    space::require(&undo_space(engine, dir, steps, true))?;
    Ok(true)
}

/// For a dry run: fails if an undo would be refused for lack of space.
pub fn check_undo_space(engine: &Engine, id: &str, seqs: Option<&BTreeSet<u64>>) -> Result<()> {
    let target = RestorePoint::open(&dir_for(&engine.paths.restore_points(), id)?)?;
    let entries = target.entries()?;
    let (steps, _) = undo_steps(&entries, &target.info.reverted_seqs, seqs);
    must_move(engine, &target.dir, &steps).map(|_| ())
}

fn is_file_with(p: &Path, sha: &str, cancel: &Cancel) -> bool {
    file_kind(p) == FileKind::File && support::sha256_file(p, cancel).is_ok_and(|d| d == sha)
}

/// What to do, last change first: for each chosen file only its FIRST entry,
/// because that one holds how the file was before. Also returns the changes
/// each file accounts for (by `undo_key`).
pub(crate) fn undo_steps<'a>(
    all: &'a [JournalEntry],
    done: &BTreeSet<u64>,
    seqs: Option<&BTreeSet<u64>>,
) -> (Vec<&'a JournalEntry>, std::collections::BTreeMap<String, BTreeSet<u64>>) {
    let chosen = seqs.map(|s| whole_files(all, s));
    let mut files: std::collections::BTreeMap<String, BTreeSet<u64>> = Default::default();
    for e in all.iter().filter(|e| e.op.is_change()) {
        files.entry(undo_key(e)).or_default().insert(e.seq);
    }
    files.retain(|_, s| !s.is_subset(done) && chosen.as_ref().is_none_or(|c| s.is_subset(c)));
    let existed: BTreeSet<&str> = all.iter().filter(|e| e.op == Op::Rmdir).map(|e| e.path.as_str()).collect();
    let mut seen: BTreeSet<(String, &str)> = BTreeSet::new();
    let mut steps: Vec<&JournalEntry> = all
        .iter()
        .filter(|e| match e.op {
            // Removed only if it ends up empty and wasn't there before.
            Op::Mkdir => !existed.contains(e.path.as_str()),
            Op::Wrote => false,
            _ => {
                let key = undo_key(e);
                files.contains_key(&key) && seen.insert((key, e.path.as_str()))
            }
        })
        .collect();
    steps.reverse();
    (steps, files)
}

/// Notes on a restore point which files are back as they were before it
/// (`undone`), or changed again (an undo was itself undone). An undo's own
/// target gets the opposite note, all the way down.
fn mark(store: &Path, id: &str, keys: &BTreeSet<String>, undone: bool, full: RestoreStatus, by: Option<&str>) -> Result<()> {
    let mut p = RestorePoint::open(&dir_for(store, id)?)?;
    let (entries, damaged) = p.read_journal()?;
    for e in entries.iter().filter(|e| e.op.is_change() && keys.contains(&undo_key(e))) {
        if undone {
            p.info.reverted_seqs.insert(e.seq);
        } else {
            p.info.reverted_seqs.remove(&e.seq);
        }
    }
    let left = damaged || entries.iter().any(|e| e.op.is_change() && !p.info.reverted_seqs.contains(&e.seq));
    let status = if !left {
        full
    } else if keys.is_empty() {
        p.info.status // nothing was undone
    } else if p.info.reverted_seqs.is_empty() {
        RestoreStatus::Committed
    } else {
        RestoreStatus::PartlyReverted
    };
    if p.info.reverted_seqs.is_empty() {
        p.info.reverted_by = None;
    }
    p.set_status(status, by.filter(|_| undone && !keys.is_empty()).map(String::from))?;
    if let (Some(target), false) = (&p.info.reverts, keys.is_empty()) {
        // Folders this undo had put back are gone again too.
        let mut keys = keys.clone();
        keys.extend(entries.iter().filter(|e| e.op == Op::Mkdir && file_kind(Path::new(&e.path)) == FileKind::Missing).map(undo_key));
        // Its target may have been deleted since: then there's nothing to note.
        if dir_for(store, target)?.exists() {
            mark(store, target, &keys, !undone, RestoreStatus::Reverted, None)?;
        }
    }
    Ok(())
}

/// Puts each chosen file back to how it was before (caller holds the run
/// lock). A file that can't be changed doesn't stop the rest: it's listed in
/// the error, the restore point becomes "partly undone", and the undo can be
/// tried again.
pub fn revert_locked(
    engine: &Engine,
    dir: &Path,
    reason: RestoreReason,
    seqs: Option<&BTreeSet<u64>>,
    log: &RunLog,
    progress: &Progress,
    cancel: &Cancel,
) -> Result<RestorePointInfo> {
    let store = engine.paths.restore_points();
    let target = RestorePoint::open(dir)?;
    if !target.info.status.undoable() {
        return Err(RoadieError::RestorePointInvalid(format!("it was already undone ({:?})", target.info.status)));
    }
    let was_interrupted = target.info.status == RestoreStatus::InProgress;
    let (all, damaged) = target.read_journal()?;
    if was_interrupted {
        clean_temps(&target, &all, log);
    }
    let (steps, files) = undo_steps(&all, &target.info.reverted_seqs, seqs);
    if seqs.is_some() && files.is_empty() {
        return Err(RoadieError::NothingSelected);
    }
    // Room for everything before anything moves. A rollback always goes
    // ahead: it can move originals back without needing more space.
    let moving = match must_move(engine, &target.dir, &steps) {
        Ok(m) => m,
        Err(_) if reason == RestoreReason::Rollback => true,
        Err(e) => return Err(e),
    };
    let partial = seqs.is_some();
    let mut undo = RestorePoint::create(
        &store,
        reason,
        &format!("{}: {}", if partial { "Partial undo of" } else { "Undo of" }, target.info.title),
        &target.info.system_name,
        target.info.source_summary.clone(),
    )?;
    undo.info.reverts = Some(target.info.id.clone());
    undo.info.chosen_seqs = seqs.cloned();
    undo.save_info()?;
    progress.begin(if reason == RestoreReason::Rollback { Phase::RollingBack } else { Phase::Restoring }, steps.len() as u64, 0);
    let mut problems = Vec::new();
    let mut cancelled = false;
    // Files with a step that hasn't run or failed.
    let mut open: BTreeSet<String> = files.keys().cloned().collect();
    let mut failed: BTreeSet<String> = BTreeSet::new();
    let mut todo: std::collections::BTreeMap<String, usize> = Default::default();
    for e in steps.iter().filter(|e| e.op.is_change()) {
        *todo.entry(undo_key(e)).or_default() += 1;
    }
    {
        let how = HowToUndo { store: &store, dir: &target.dir, was_interrupted, moving };
        let mut w = ChangeWriter::new(&mut undo, log, Some(progress));
        // Files ProPresenter added since, next to files being put back.
        if let Err(e) = set_aside_newcomers(&mut w, &all, &steps, cancel) {
            if e != RoadieError::Cancelled {
                problems.push(e.to_string());
            }
            cancelled = true;
        }
        for e in steps.iter().filter(|_| !cancelled) {
            let name = Path::new(&e.path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            progress.advance(1, &name);
            let key = undo_key(e);
            w.unit = e.unit.clone();
            match cancel.check().and_then(|_| undo_entry(&mut w, &how, e, cancel)) {
                Ok(()) if e.op.is_change() => {
                    let n = todo.get_mut(&key).map(|n| {
                        *n -= 1;
                        *n
                    });
                    if n == Some(0) && !failed.contains(&key) {
                        open.remove(&key);
                    }
                }
                Ok(()) => {}
                Err(RoadieError::Cancelled) => {
                    cancelled = true;
                    break;
                }
                Err(err) => {
                    log.error(&format!("Couldn't undo {}: {err}", e.path));
                    problems.push(format!("{}: {err}", e.path));
                    failed.insert(key);
                }
            }
        }
    }
    progress.finish_phase();
    if damaged {
        problems.push("part of this restore point's record is damaged, so some changes may be missing from it".into());
    }
    undo.set_status(RestoreStatus::Committed, None)?;
    undo.close()?;
    if undo.info.change_count == 0 && (cancelled || !problems.is_empty()) {
        // Stopped before changing anything: no empty restore point.
        let _ = fs::remove_dir_all(&undo.dir);
    }
    let finished: BTreeSet<String> = files.keys().filter(|k| !open.contains(*k)).cloned().collect();
    let full = if reason == RestoreReason::Rollback { RestoreStatus::RolledBack } else { RestoreStatus::Reverted };
    mark(&store, &target.info.id, &finished, true, full, Some(&undo.info.id))?;
    log.info(&format!("{} of {} change(s) in {} are undone via {}", finished.len(), files.len(), target.info.id, undo.info.id));
    if cancelled {
        return Err(if finished.is_empty() {
            RoadieError::Cancelled
        } else {
            RoadieError::Stopped(format!(
                "Cancelled after undoing {} of {} change(s). Those stay undone. Undo it again to finish the rest.",
                finished.len(),
                files.len()
            ))
        });
    }
    if !problems.is_empty() {
        return Err(RoadieError::Io(format!(
            "{} change(s) were undone, but {} couldn't be: {}. Originals remain in restore point {}, and you can try the undo again.",
            finished.len(),
            problems.len(),
            short_list(&problems),
            target.info.id
        )));
    }
    Ok(undo.info.clone())
}

/// Moves aside (into the undo's restore point) what ProPresenter wrote after
/// the import and what must not mix with the originals: a database's new
/// side files, and new files in the folders of the workspace library.
fn set_aside_newcomers(w: &mut ChangeWriter, all: &[JournalEntry], steps: &[&JournalEntry], cancel: &Cancel) -> Result<()> {
    let known: BTreeSet<String> = all.iter().filter(|e| !matches!(e.op, Op::Mkdir | Op::Rmdir)).map(|e| paths::name_key(&e.path)).collect();
    let is_new = |p: &Path| !known.contains(&paths::name_key(&p.to_string_lossy()));
    let files = steps.iter().filter(|e| matches!(e.op, Op::Added | Op::Replaced | Op::Removed));
    let mut found: std::collections::BTreeMap<PathBuf, Option<String>> = Default::default();
    let mut folders: BTreeSet<(PathBuf, String)> = BTreeSet::new();
    for e in files {
        let path = Path::new(&e.path);
        for side in database_sides(path) {
            found.insert(side, e.unit.clone());
        }
        if let (Some(unit), Some(folder)) = (&e.unit, path.parent()) {
            folders.insert((folder.to_path_buf(), unit.clone()));
        }
    }
    for (folder, unit) in folders {
        for f in fs::read_dir(&folder).into_iter().flatten().flatten().map(|f| f.path()) {
            let name = f.file_name().unwrap_or_default().to_string_lossy().into_owned();
            if file_kind(&f) == FileKind::File && !crate::scan::is_ignored(&name) {
                found.insert(f, Some(unit.clone()));
            }
        }
    }
    for (path, unit) in found.into_iter().filter(|(p, _)| is_new(p)) {
        cancel.check()?;
        w.unit = unit;
        w.displace(&path, Op::Removed, cancel)?;
    }
    w.unit = None;
    Ok(())
}

/// What `undo_entry` needs to know about the undo it's part of.
struct HowToUndo<'a> {
    store: &'a Path,
    /// The restore point being undone.
    dir: &'a Path,
    was_interrupted: bool,
    /// No room for copies: originals on the same drive are moved back.
    moving: bool,
}

impl HowToUndo<'_> {
    /// The saved original. If an earlier undo had to move it back (see
    /// `moving`) and was undone itself, that undo's restore point has it.
    fn original(&self, e: &JournalEntry) -> Option<PathBuf> {
        let there = |p: &PathBuf| file_kind(p) != FileKind::Missing;
        let own = paths::join_rel(self.dir, e.saved.as_ref()?);
        if there(&own) || e.sha256.is_none() || self.was_interrupted {
            return Some(own).filter(there);
        }
        list(self.store).iter().find_map(|i| {
            let p = RestorePoint::open(&self.store.join(&i.id)).ok()?;
            let same = |x: &JournalEntry| x.path == e.path && x.sha256 == e.sha256;
            p.entries().ok()?.iter().filter(|x| same(x)).find_map(|x| Some(paths::join_rel(&p.dir, x.saved.as_ref()?)).filter(there))
        })
    }
}

/// Undoes one journal entry. An error leaves the current file in place.
fn undo_entry(w: &mut ChangeWriter, how: &HowToUndo, e: &JournalEntry, cancel: &Cancel) -> Result<()> {
    let dest = PathBuf::from(&e.path);
    match e.op {
        Op::Mkdir => {
            if file_kind(&dest) == FileKind::Dir && fs::read_dir(&dest).is_ok_and(|mut d| d.next().is_none()) {
                let _ = fs::remove_dir(&dest);
            }
        }
        Op::Added => {
            if file_kind(&dest) != FileKind::Missing {
                w.displace(&dest, Op::Removed, cancel)?;
            }
        }
        Op::Replaced | Op::Removed => {
            let sha = e.sha256.as_deref();
            // Already the original (an earlier try, or never moved).
            if sha.is_some_and(|sha| is_file_with(&dest, sha, cancel)) {
                return Ok(());
            }
            let Some(saved) = how.original(e) else {
                if how.was_interrupted {
                    return Ok(()); // journal-first: the move never happened
                }
                return Err(RoadieError::Io("its saved original is missing from the restore point".into()));
            };
            w.ensure_parents(&dest, true, cancel)?;
            // The original is ready and verified beside its place before the
            // current file moves aside.
            let same_drive = space::drive_id(&saved) == space::drive_id(&dest);
            let staged =
                if how.moving && same_drive { Err(None) } else { w.stage(&saved, &dest, sha, &Progress::silent(), cancel).map_err(Some) };
            let staged = match staged {
                Ok(t) => t,
                Err(Some(RoadieError::Cancelled)) => return Err(RoadieError::Cancelled),
                Err(Some(err)) if !same_drive => return Err(err),
                // No room for a copy, or something that can't be copied (a
                // folder with links): move the original itself.
                Err(why) => {
                    if sha.is_some_and(|s| !is_file_with(&saved, s, cancel)) {
                        cancel.check()?;
                        return Err(why.unwrap_or_else(|| RoadieError::ChecksumMismatch(vec![saved.display().to_string()])));
                    }
                    saved.clone()
                }
            };
            let aside = if file_kind(&dest) != FileKind::Missing {
                w.displace(&dest, Op::Replaced, cancel)
            } else {
                let mut a = RestorePoint::entry(Op::Added, &dest);
                a.sha256 = e.sha256.clone();
                w.record(a)
            };
            if let Err(err) = aside {
                if staged != saved {
                    let _ = remove_any(&staged);
                }
                return Err(err);
            }
            if staged == saved {
                fs::rename(&saved, &dest).map_err(|x| RoadieError::Io(format!("couldn't move the original back: {x}")))?;
            } else {
                w.swap_in(&staged, &dest)?;
            }
            if let Some(sha) = sha {
                w.record_wrote(&dest, sha)?;
            }
        }
        Op::Rmdir => {
            if file_kind(&dest) == FileKind::Missing {
                w.ensure_parents(&dest.join("x"), true, cancel)?;
            }
        }
        Op::Wrote => {}
        Op::Prefs => {
            let Some(domain) = &e.domain else { return Ok(()) };
            if Platform::current() != Platform::Macos || !Locations::is_propresenter_prefs_file(&format!("{domain}.plist")) {
                return Ok(());
            }
            let (rel, saved) = w.rp.new_saved();
            let exists_now = support::run_tool("/usr/bin/defaults", &["read", domain]).is_ok_and(|o| o.status == 0);
            if exists_now
                && !support::run_tool("/usr/bin/defaults", &["export", domain, &saved.to_string_lossy()]).is_ok_and(|o| o.status == 0)
            {
                return Err(RoadieError::Io("couldn't save the current preferences first, so they were left as they are".into()));
            }
            let mut p = RestorePoint::entry(Op::Prefs, Path::new(domain));
            p.saved = exists_now.then_some(rel);
            p.domain = Some(domain.clone());
            p.prefs_existed = Some(exists_now);
            w.record(p)?;
            match (e.prefs_existed, &e.saved) {
                (Some(true), Some(old)) => {
                    support::require_tool("/usr/bin/defaults", &["import", domain, &paths::join_rel(how.dir, old).to_string_lossy()])?;
                }
                (Some(true), None) => return Err(RoadieError::Io("the saved preferences are missing from the restore point".into())),
                // There were none before: remove them, if there are any now.
                _ if exists_now => {
                    support::require_tool("/usr/bin/defaults", &["delete", domain])?;
                }
                _ => {}
            }
        }
        Op::FontRegistration => {
            if let (Platform::Windows, Some(name)) = (Platform::current(), &e.value_name) {
                // Recorded like any change, so undoing this undo registers it again.
                let mut a = RestorePoint::entry(Op::FontRegistration, &dest);
                a.value_name = Some(name.clone());
                a.previous = registered_font(name);
                w.record(a)?;
                set_registered_font(name, e.previous.as_deref())?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Undo without room for copies: originals move back, links and all.
    #[cfg(unix)]
    #[test]
    fn originals_move_back_when_there_is_no_room_for_copies() {
        let tmp = std::env::temp_dir().join(format!("roadie-mv-{}", util::new_id()));
        let (store, live) = (tmp.join("store"), tmp.join("live"));
        fs::create_dir_all(live.join("Folder")).unwrap();
        fs::create_dir_all(&store).unwrap();
        fs::write(live.join("clip.mov"), b"mine").unwrap();
        fs::write(live.join("Folder/a.txt"), b"a").unwrap();
        std::os::unix::fs::symlink("/etc/hosts", live.join("Folder/link")).unwrap();
        let (log, cancel) = (RunLog::null(), Cancel::new());
        let mut rp = RestorePoint::create(&store, RestoreReason::Import, "t", "pc", None).unwrap();
        let mut w = ChangeWriter::new(&mut rp, &log, None);
        w.displace(&live.join("clip.mov"), Op::Replaced, &cancel).unwrap();
        w.displace(&live.join("Folder"), Op::Removed, &cancel).unwrap();
        fs::write(live.join("clip.mov"), b"theirs").unwrap();
        let mut undo = RestorePoint::create(&store, RestoreReason::Undo, "u", "pc", None).unwrap();
        let how = HowToUndo { store: &store, dir: &rp.dir, was_interrupted: false, moving: true };
        let mut w = ChangeWriter::new(&mut undo, &log, None);
        for e in rp.entries().unwrap() {
            undo_entry(&mut w, &how, &e, &cancel).unwrap();
        }
        assert_eq!(fs::read(live.join("clip.mov")).unwrap(), b"mine");
        assert_eq!(fs::read_link(live.join("Folder/link")).unwrap(), Path::new("/etc/hosts"));
        assert!(!crate::scan::walk(&rp.dir.join("originals")).files.iter().any(|f| f.size == 4), "moved, not copied");
        fs::remove_dir_all(&tmp).unwrap();
    }

    #[test]
    fn torn_journal_and_cross_move() {
        let tmp = std::env::temp_dir().join(format!("roadie-rp-{}", util::new_id()));
        fs::create_dir_all(&tmp).unwrap();
        let mut rp = RestorePoint::create(&tmp, RestoreReason::Import, "t", "pc", None).unwrap();
        rp.record(RestorePoint::entry(Op::Mkdir, Path::new("/x"))).unwrap();
        rp.record(RestorePoint::entry(Op::Added, Path::new("/x/y"))).unwrap();
        let mut f = OpenOptions::new().append(true).open(rp.journal_path()).unwrap();
        f.write_all(b"{\"seq\":3,\"op\":\"add").unwrap();
        assert_eq!(rp.entries().unwrap().len(), 2);
        assert_eq!(rp.info.change_count, 1);

        let a = tmp.join("a");
        fs::create_dir_all(a.join("sub")).unwrap();
        fs::write(a.join("sub/f.txt"), b"hi").unwrap();
        let b = tmp.join("b");
        move_item(&a, &b, &Cancel::new()).unwrap();
        assert_eq!(fs::read(b.join("sub/f.txt")).unwrap(), b"hi");
        assert_eq!(file_kind(&a), FileKind::Missing);
        fs::remove_dir_all(&tmp).unwrap();
    }
}
