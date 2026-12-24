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
    /// An existing file/folder was saved (clear out and replace).
    Removed,
    /// A macOS preference domain was imported; previous values saved.
    Prefs,
    /// A per-user font was registered with Windows (HKCU Fonts value).
    FontRegistration,
    /// Informational: the file Roadie wrote at `path` (its checksum), so a
    /// later undo can tell whether someone changed it since.
    Wrote,
    /// An empty folder was removed (clear out and replace).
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
        // A database and its side files are undone together.
        _ => {
            let main = DATABASE_SIDES.iter().find_map(|s| e.path.strip_suffix(s)).unwrap_or(&e.path);
            format!("file:{}", paths::name_key(main))
        }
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
    /// Files already here when this change began that it could be confused
    /// with later: a database's side files or, for the first change in each
    /// folder of a unit, every file in that folder. In the same line as the
    /// change, so a crash can't separate them. Anything else is a newcomer.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub here: Vec<String>,
}

pub struct RestorePoint {
    pub dir: PathBuf,
    pub info: RestorePointInfo,
    journal: Option<File>,
    seq: u64,
    saved_counter: u64,
    /// What `info.change_count` counted so far (`undo_key` and path).
    counted: BTreeSet<String>,
}

/// One change as people count them: a file is one change, however many
/// journal lines it has.
pub fn count_key(e: &JournalEntry) -> String {
    match e.op {
        Op::Added | Op::Replaced | Op::Removed => paths::name_key(&e.path),
        _ => undo_key(e),
    }
}

impl RestorePoint {
    fn info_path(&self) -> PathBuf {
        self.dir.join("Info.json")
    }
    fn journal_path(&self) -> PathBuf {
        self.dir.join("journal.jsonl")
    }

    /// The folders where copies were prepared, one JSON string per line.
    fn staging_list(&self) -> PathBuf {
        self.dir.join("staging.jsonl")
    }

    pub fn create(
        store: &Path,
        reason: RestoreReason,
        title: &str,
        system_name: &str,
        source_summary: Option<String>,
    ) -> Result<RestorePoint> {
        Self::create_undo(store, reason, title, system_name, source_summary, None, None)
    }

    /// The same, for an undo: what it undoes is in the very first Info.json,
    /// so an undo cut off at any moment can be finished as chosen.
    fn create_undo(
        store: &Path,
        reason: RestoreReason,
        title: &str,
        system_name: &str,
        source_summary: Option<String>,
        reverts: Option<String>,
        chosen_seqs: Option<BTreeSet<u64>>,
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
            reverts,
            change_count: 0,
            reverted_seqs: BTreeSet::new(),
            chosen_seqs,
        };
        let mut rp = RestorePoint { dir, info, journal: None, seq: 0, saved_counter: 0, counted: BTreeSet::new() };
        // The empty journal first: a folder without Info.json isn't listed,
        // so a crash between the two leaves nothing that needs undoing.
        let f = OpenOptions::new().create_new(true).append(true).open(rp.journal_path()).map_err(RoadieError::from)?;
        support::flush_file(&f).map_err(RoadieError::from)?;
        rp.journal = Some(f);
        rp.save_info()?;
        Ok(rp)
    }

    pub fn open(dir: &Path) -> Result<RestorePoint> {
        let info: RestorePointInfo = util::load_json(&dir.join("Info.json"), 64 << 20)
            .map_err(|e| RoadieError::RestorePointInvalid(format!("{} ({e})", dir.display())))?;
        Ok(RestorePoint { dir: dir.to_path_buf(), info, journal: None, seq: 0, saved_counter: 0, counted: BTreeSet::new() })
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

    fn last_saved(&self) -> PathBuf {
        self.dir.join("originals").join(format!("{:06}", self.saved_counter))
    }

    /// Appends one entry and forces it to disk before returning (see `Wrote`).
    fn record(&mut self, mut e: JournalEntry) -> Result<()> {
        let f = self.journal.as_mut().ok_or_else(|| RoadieError::RestorePointInvalid("journal isn't open for writing".into()))?;
        self.seq += 1;
        e.seq = self.seq;
        let mut line = serde_json::to_vec(&e)?;
        line.push(b'\n');
        f.write_all(&line).map_err(RoadieError::from)?;
        // `Wrote` only helps to notice later edits: the next change's flush
        // (or the one when the restore point is finished) covers it.
        if e.op != Op::Wrote {
            support::flush_file(f).map_err(RoadieError::from)?;
        }
        if e.op.is_change() && self.counted.insert(count_key(&e)) {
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
            here: Vec::new(),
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
        if let Some(f) = self.journal.take() {
            support::flush_file(&f).map_err(RoadieError::from)?;
        }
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
/// made, only in the folders `entries` touched or copies were prepared in, and
/// in its own folder.
fn clean_temps(owner: &RestorePoint, entries: &[JournalEntry], log: &RunLog) {
    let mut folders: BTreeSet<PathBuf> = entries
        .iter()
        .filter(|e| !matches!(e.op, Op::Prefs | Op::FontRegistration))
        .filter_map(|e| Path::new(&e.path).parent().map(Path::to_path_buf))
        .collect();
    let staged = fs::read_to_string(owner.staging_list()).unwrap_or_default();
    folders.extend(staged.lines().filter_map(|l| serde_json::from_str::<String>(l).ok()).map(PathBuf::from));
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
    /// Folders of a unit whose files are already listed (`JournalEntry::here`).
    listed: BTreeSet<PathBuf>,
    /// Folders written down in `RestorePoint::staging_list`.
    staging: BTreeSet<PathBuf>,
}

impl<'a> ChangeWriter<'a> {
    pub fn new(rp: &'a mut RestorePoint, log: &'a RunLog, progress: Option<&'a Progress>) -> Self {
        ChangeWriter { rp, log, progress, unit: None, listed: BTreeSet::new(), staging: BTreeSet::new() }
    }

    fn record(&mut self, mut e: JournalEntry) -> Result<()> {
        e.unit = self.unit.clone();
        if !matches!(e.op, Op::Added | Op::Replaced | Op::Removed) {
            return self.rp.record(e);
        }
        let path = PathBuf::from(&e.path);
        let name = |p: PathBuf| p.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let folder = path.parent().filter(|f| self.unit.is_some() && !self.listed.contains(*f)).map(Path::to_path_buf);
        match &folder {
            Some(f) => e.here = file_names(f)?,
            None if self.unit.is_none() => e.here = database_sides(&path).into_iter().map(name).collect(),
            None => {}
        }
        self.rp.record(e)?;
        self.listed.extend(folder);
        Ok(())
    }

    /// Moves an existing file or folder into the restore point.
    pub fn displace(&mut self, path: &Path, op: Op, cancel: &Cancel) -> Result<()> {
        self.displace_known(path, op, None, cancel)
    }

    /// The same, when the file's checksum was just read (`sha`).
    pub fn displace_known(&mut self, path: &Path, op: Op, sha: Option<String>, cancel: &Cancel) -> Result<()> {
        let saved = self.record_displaced(path, op, sha, cancel)?;
        move_item(path, &saved, cancel)?;
        self.log.info(&format!("Saved original {} -> {}", path.display(), saved.file_name().unwrap_or_default().to_string_lossy()));
        Ok(())
    }

    /// Records that `path` is about to move into the restore point, and
    /// returns where to.
    fn record_displaced(&mut self, path: &Path, op: Op, sha: Option<String>, cancel: &Cancel) -> Result<PathBuf> {
        if let Some(p) = self.progress {
            p.set_item(&format!("Saving the original {} in the restore point", path.file_name().unwrap_or_default().to_string_lossy()));
        }
        let (rel, saved) = self.rp.new_saved();
        let sha = if file_kind(path) == FileKind::File && sha.is_none() { Some(self.checksum(path, cancel)?) } else { sha };
        let mut e = RestorePoint::entry(op, path);
        e.saved = Some(rel);
        e.sha256 = sha;
        e.meta = Some(FileMeta::capture(path));
        self.record(e)?;
        Ok(saved)
    }

    /// A file's checksum, counting its bytes in the progress shown.
    pub fn checksum(&self, path: &Path, cancel: &Cancel) -> Result<String> {
        match self.progress {
            Some(p) => support::sha256_file_progress(path, p, cancel),
            None => support::sha256_file(path, cancel),
        }
    }

    /// Puts in a database together with its side files. They only work
    /// together, so whatever is there now goes out as a whole (looked at
    /// again here, not when planning) and the incoming ones come in as a
    /// whole. Everything is staged and verified, then recorded, before the
    /// first file moves; from there on it can't be cancelled, and a file
    /// that can't be moved puts the others back. `stay` names files that
    /// belong there and aren't part of this change.
    pub fn replace_set(
        &mut self,
        main: &Path,
        incoming: &[Incoming],
        stay: &BTreeSet<String>,
        progress: &Progress,
        cancel: &Cancel,
    ) -> Result<SetResult> {
        let key = |p: &Path| paths::name_key(&p.to_string_lossy());
        if matches!(file_kind(main), FileKind::Dir | FileKind::Link | FileKind::Other) {
            return Err(RoadieError::UnsafePath(main.display().to_string()));
        }
        let coming: std::collections::BTreeMap<String, &Incoming> = incoming.iter().map(|i| (key(i.destination), i)).collect();
        // Side files first, the database last.
        let mut leaving = Vec::new();
        for p in database_sides(main).into_iter().chain(Some(main.to_path_buf()).filter(|p| file_kind(p) == FileKind::File)) {
            if coming.contains_key(&key(&p)) || !stay.contains(&key(&p)) {
                let sha = self.checksum(&p, cancel)?;
                leaving.push((p, sha));
            }
        }
        if leaving.len() == coming.len() && leaving.iter().all(|(p, sha)| coming.get(&key(p)).is_some_and(|i| i.sha == sha)) {
            return Ok(SetResult::default());
        }
        self.ensure_parents(main, true, cancel)?;
        let mut arriving: Vec<(&Incoming, PathBuf)> = Vec::new();
        let never = Cancel::new();
        let tidy = |staged: &[(&Incoming, PathBuf)]| {
            for (i, p) in staged.iter().filter(|(i, p)| p != i.source) {
                let _ = (i, remove_any(p));
            }
        };
        let mut result = (|| -> Result<Vec<(PathBuf, PathBuf)>> {
            let mut order: Vec<&Incoming> = coming.values().copied().collect();
            order.sort_by_key(|i| key(i.destination) != key(main));
            for i in order {
                let staged = if i.take {
                    if self.checksum(i.source, cancel)? != i.sha {
                        return Err(RoadieError::ChecksumMismatch(vec![i.source.display().to_string()]));
                    }
                    i.source.to_path_buf()
                } else {
                    self.stage(i.source, i.destination, Some(i.sha), progress, cancel)?
                };
                arriving.push((i, staged));
            }
            cancel.check()?;
            let mut moves = Vec::new();
            for (p, sha) in &leaving {
                let op = if coming.contains_key(&key(p)) { Op::Replaced } else { Op::Removed };
                moves.push((p.clone(), self.record_displaced(p, op, Some(sha.clone()), &never)?));
            }
            for i in incoming.iter().filter(|i| !leaving.iter().any(|(p, _)| key(p) == key(i.destination))) {
                self.record_added(i.destination, i.sha)?;
            }
            Ok(moves)
        })();
        if let Ok(moves) = &result {
            let mut done: Vec<(&Path, &Path)> = Vec::new();
            let steps = moves.iter().map(|(p, saved)| (p.as_path(), saved.as_path()));
            let steps = steps.chain(arriving.iter().map(|(i, staged)| (staged.as_path(), i.destination)));
            let mut failed = None;
            for (from, to) in steps {
                match move_item(from, to, &never) {
                    Ok(()) => done.push((from, to)),
                    Err(e) => {
                        failed = Some(e);
                        break;
                    }
                }
            }
            if let Some(e) = failed {
                for (from, to) in done.into_iter().rev() {
                    if let Err(back) = move_item(to, from, &never) {
                        self.log.error(&format!("Couldn't move {} back to {}: {back}", to.display(), from.display()));
                    }
                }
                result = Err(e);
            }
        }
        if let Err(e) = result {
            tidy(&arriving);
            return Err(e);
        }
        for (i, _) in &arriving {
            self.record_wrote(i.destination, i.sha)?;
        }
        self.log.info(&format!("Swapped {} with its {} file(s) as one", main.display(), incoming.len()));
        Ok(SetResult { written: incoming.len(), displaced: leaving.len() })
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
        if !self.staging.contains(parent) {
            // Written down first, so a copy that a crash leaves behind is found.
            let mut list = fs::OpenOptions::new().create(true).append(true).open(self.rp.staging_list())?;
            writeln!(list, "{}", serde_json::to_string(&parent.to_string_lossy()).unwrap_or_default())?;
            self.staging.insert(parent.to_path_buf());
        }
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

/// One file for `ChangeWriter::replace_set`.
pub struct Incoming<'a> {
    pub source: &'a Path,
    pub destination: &'a Path,
    pub sha: &'a str,
    /// Move the source itself (no room for a copy; same drive).
    pub take: bool,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct SetResult {
    pub written: usize,
    pub displaced: usize,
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

/// The names of the files directly in `folder` (none if it isn't there). A
/// folder that can't be read is an error: a name missing from this list
/// would later be taken for something ProPresenter added.
fn file_names(folder: &Path) -> Result<Vec<String>> {
    let failed = |e: std::io::Error| RoadieError::Io(format!("Couldn't list \"{}\": {e}", folder.display()));
    let entries = match fs::read_dir(folder) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        other => other.map_err(failed)?,
    };
    let mut names = Vec::new();
    for e in entries {
        let e = e.map_err(failed)?;
        if !e.file_type().map_err(failed)?.is_dir() {
            names.push(e.file_name().to_string_lossy().into_owned());
        }
    }
    Ok(names)
}

/// The database a file belongs to: "x.db-wal" -> "x.db" (itself, if it's no
/// side file).
pub fn database_main(path: &Path) -> PathBuf {
    let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let main = DATABASE_SIDES.iter().find_map(|s| name.strip_suffix(s)).filter(|n| !n.is_empty());
    main.map_or_else(|| path.to_path_buf(), |n| path.with_file_name(n))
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
    let mut v: Vec<RestorePointInfo> = fs::read_dir(store)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| !e.file_name().to_string_lossy().starts_with('.'))
        .filter_map(|e| RestorePoint::open(&e.path()).ok().map(|r| r.info))
        .collect();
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

const DELETING: &str = ".deleting-";

/// Permanently deletes a restore point (user action only, never automatic).
/// Refused while something still needs it: an undo that was cut off, or
/// another restore point whose original an earlier undo moved into this one.
pub fn delete(engine: &Engine, id: &str) -> Result<()> {
    let _lock = RunLock::acquire(&engine.paths.lock_file())?;
    let store = engine.paths.restore_points();
    let dir = dir_for(&store, id)?;
    let rp = RestorePoint::open(&dir)?;
    let refuse = |why: String| Err(RoadieError::RestorePointInvalid(why));
    if rp.info.status == RestoreStatus::InProgress {
        return refuse("it belongs to something that was interrupted; finish that first".into());
    }
    let others: Vec<RestorePointInfo> = list(&store).into_iter().filter(|i| i.id != id).collect();
    for unfinished in others.iter().filter(|i| i.status == RestoreStatus::InProgress) {
        let mut next = unfinished.reverts.clone();
        let mut steps = 0;
        while let Some(target) = next.filter(|_| steps < 1000) {
            if target == id {
                return refuse(format!("“{}” was interrupted and still needs it; finish that first", unfinished.title));
            }
            next = others.iter().find(|i| i.id == target).and_then(|i| i.reverts.clone());
            steps += 1;
        }
    }
    let holds: BTreeSet<(String, String)> = rp
        .entries()?
        .into_iter()
        .filter(|e| e.saved.as_ref().is_some_and(|s| file_kind(&paths::join_rel(&dir, s)) != FileKind::Missing))
        .filter_map(|e| Some((e.path, e.sha256?)))
        .collect();
    for other in others.iter().filter(|i| i.status.undoable() && !holds.is_empty()) {
        let Ok(p) = RestorePoint::open(&store.join(&other.id)) else { continue };
        let gone = |e: &JournalEntry| e.saved.as_ref().is_some_and(|s| file_kind(&paths::join_rel(&p.dir, s)) == FileKind::Missing);
        let needs = |e: &JournalEntry| e.sha256.as_ref().is_some_and(|h| holds.contains(&(e.path.clone(), h.clone())));
        if p.entries()?.iter().any(|e| !p.info.reverted_seqs.contains(&e.seq) && gone(e) && needs(e)) {
            return refuse(format!("it holds originals that “{}” ({}) needs to be undone", other.title, other.id));
        }
    }
    // Out of the list in one step, so a crash can't leave half of it there.
    let leaving = store.join(format!("{DELETING}{id}"));
    fs::rename(&dir, &leaving).map_err(RoadieError::from)?;
    fs::remove_dir_all(&leaving).map_err(RoadieError::from)
}

/// Finishes deletions that were cut off (when Roadie starts).
pub fn finish_deleting(store: &Path) {
    for e in fs::read_dir(store).into_iter().flatten().flatten() {
        if e.file_name().to_string_lossy().starts_with(DELETING) {
            let _ = fs::remove_dir_all(e.path());
        }
    }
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
        let count = |p: &RestorePoint| -> Result<u64> {
            Ok(p.entries()?.iter().filter(|e| e.op.is_change()).map(count_key).collect::<BTreeSet<_>>().len() as u64)
        };
        {
            let t = match RestorePoint::open(&dir) {
                Ok(t) => t,
                Err(e) => {
                    // What it already put aside stays usable.
                    point.info.change_count = count(&point)?;
                    point.set_status(RestoreStatus::Committed, None)?;
                    return Err(RoadieError::RestorePointInvalid(format!(
                        "the undo “{}” can't be finished, because the restore point it was undoing is gone ({e}). Files it hadn't reached stay as they are",
                        point.info.title
                    )));
                }
            };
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
        point.info.change_count = count(&point)?;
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
    let mut undo = RestorePoint::create_undo(
        &store,
        reason,
        &format!("{}: {}", if partial { "Partial undo of" } else { "Undo of" }, target.info.title),
        &target.info.system_name,
        target.info.source_summary.clone(),
        Some(target.info.id.clone()),
        seqs.cloned(),
    )?;
    let how = HowToUndo { store: &store, dir: &target.dir, was_interrupted, moving };
    // Databases with side files go back as one, in one go.
    let mut per_key: std::collections::BTreeMap<String, Vec<&JournalEntry>> = Default::default();
    for e in steps.iter().copied().filter(|e| is_file_change(e) && e.unit.is_none()) {
        per_key.entry(undo_key(e)).or_default().push(e);
    }
    per_key.retain(|_, v| v.len() > 1 || !database_sides(&database_main(Path::new(&v[0].path))).is_empty());
    let sets = per_key;
    // Every byte that will be read: the current files (saved first) and the
    // originals (copied and verified).
    let size = |p: &Path| crate::scan::walk(p).total_bytes();
    let bytes: u64 = steps
        .iter()
        .filter(|e| is_file_change(e))
        .map(|e| {
            let back = if e.op == Op::Added { 0 } else { how.original(e).map_or(0, |p| size(&p)) };
            size(Path::new(&e.path)) + if e.unit.is_some() && !was_interrupted { back * 2 } else { back }
        })
        .sum();
    progress.begin(if reason == RestoreReason::Rollback { Phase::RollingBack } else { Phase::Restoring }, steps.len() as u64, bytes);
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
        let mut w = ChangeWriter::new(&mut undo, log, Some(progress));
        let mut blocked: std::collections::BTreeMap<String, String> = Default::default();
        // The library goes back as a whole or not at all: check all of its
        // originals first. (After a crash there's no whole one to protect.)
        for e in steps.iter().filter(|e| e.unit.is_some() && !was_interrupted) {
            let key = undo_key(e);
            if cancel.check().is_err() {
                cancelled = true;
                break;
            }
            if let std::collections::btree_map::Entry::Vacant(slot) = blocked.entry(key) {
                if let Err(why) = how.usable(&w, e, cancel) {
                    slot.insert(format!("{}: {why}", e.path));
                }
            }
        }
        cancelled |= cancel.check().is_err();
        // Files ProPresenter added to the library since. Where one can't
        // move, the library stays as it is.
        if !cancelled {
            let left: Vec<&JournalEntry> = steps.iter().copied().filter(|e| !blocked.contains_key(&undo_key(e))).collect();
            match set_aside_newcomers(&mut w, &all, &left, was_interrupted, cancel) {
                Ok(more) => blocked.extend(more),
                Err(_) => cancelled = true,
            }
        }
        for (key, why) in &blocked {
            log.error(&format!("Left as it is: {why}"));
            problems.push(why.clone());
            failed.insert(key.clone());
        }
        let never = Cancel::new();
        let mut whole: BTreeSet<String> = BTreeSet::new(); // sets that were dealt with
        let mut library_started = false;
        for e in steps.iter().filter(|e| !blocked.contains_key(&undo_key(e))) {
            if cancelled && !(library_started && e.unit.is_some()) {
                continue;
            }
            let name = Path::new(&e.path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            progress.advance(1, &name);
            let key = undo_key(e);
            if whole.contains(&key) {
                continue;
            }
            // Once the library has begun, it's finished: half of it is worse.
            let stop = if library_started && e.unit.is_some() { &never } else { cancel };
            w.unit = e.unit.clone();
            let done = stop.check().and_then(|_| match sets.get(&key) {
                Some(set) => {
                    whole.insert(key.clone());
                    undo_set(&mut w, &how, set, &all, progress, stop)
                }
                None => {
                    library_started |= e.unit.is_some();
                    undo_entry(&mut w, &how, e, if e.unit.is_some() { &never } else { stop })
                }
            });
            match done {
                Ok(()) if e.op.is_change() => {
                    let left = todo.get_mut(&key).map(|n| {
                        *n = if whole.contains(&key) { 0 } else { *n - 1 };
                        *n
                    });
                    if left == Some(0) && !failed.contains(&key) {
                        open.remove(&key);
                    }
                }
                Ok(()) => {}
                Err(RoadieError::Cancelled) => cancelled = true,
                Err(err) => {
                    log.error(&format!("Couldn't undo {}: {err}", e.path));
                    problems.push(format!("{}: {err}", e.path));
                    failed.insert(key);
                }
            }
        }
        w.unit = None;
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

/// A change to a file (not a folder, preferences or a font registration).
fn is_file_change(e: &JournalEntry) -> bool {
    matches!(e.op, Op::Added | Op::Replaced | Op::Removed)
}

/// Files that were here when the import first changed something near them,
/// as `(changed by it, only there)`. Anything else is a newcomer.
fn already_here(all: &[JournalEntry]) -> (BTreeSet<String>, BTreeSet<String>) {
    let (mut changed, mut beside, mut seen) = (BTreeSet::new(), BTreeSet::new(), BTreeSet::new());
    for e in all.iter().filter(|e| is_file_change(e)) {
        changed.insert(paths::name_key(&e.path));
        // Only a file's first entry: later ones can list newcomers.
        if seen.insert(&e.path) {
            beside.extend(e.here.iter().map(|n| paths::name_key(&Path::new(&e.path).with_file_name(n).to_string_lossy())));
        }
    }
    beside.retain(|k| !changed.contains(k));
    (changed, beside)
}

/// Moves aside (into the undo's restore point) new files in the folders of
/// the workspace library: what ProPresenter wrote after the import must not
/// mix with the originals. New means neither changed by the import nor here
/// when it began (`JournalEntry::here`): after a crash or cancel, most
/// originals are in their place and not in the journal yet.
fn set_aside_newcomers(
    w: &mut ChangeWriter,
    all: &[JournalEntry],
    steps: &[&JournalEntry],
    was_interrupted: bool,
    cancel: &Cancel,
) -> Result<std::collections::BTreeMap<String, String>> {
    let key = |p: &Path| paths::name_key(&p.to_string_lossy());
    let (changed, beside) = already_here(all);
    // Newcomers by what they'd mix with (its `undo_key`), and what's blocked.
    let mut found: std::collections::BTreeMap<String, (Option<String>, BTreeSet<PathBuf>)> = Default::default();
    let mut blocked: std::collections::BTreeMap<String, String> = Default::default();
    // Nothing of the archive's library was written yet: whatever is there
    // belongs to this computer's own.
    if was_interrupted && !all.iter().any(|e| e.unit.is_some() && matches!(e.op, Op::Added | Op::Wrote)) {
        return Ok(blocked);
    }
    let mut folders: BTreeSet<(PathBuf, String, String)> = BTreeSet::new();
    for e in steps.iter().copied().filter(|e| is_file_change(e)) {
        if let (Some(unit), Some(folder)) = (&e.unit, Path::new(&e.path).parent()) {
            folders.insert((folder.to_path_buf(), unit.clone(), undo_key(e)));
        }
    }
    for (folder, unit, set) in folders {
        let names = match file_names(&folder) {
            Ok(n) => n,
            Err(e) => {
                blocked.insert(set, e.to_string());
                continue;
            }
        };
        for f in names.into_iter().filter(|n| !crate::scan::is_ignored(n)).map(|n| folder.join(n)) {
            if file_kind(&f) == FileKind::File && !changed.contains(&key(&f)) && !beside.contains(&key(&f)) {
                let entry = found.entry(set.clone()).or_default();
                entry.0 = Some(unit.clone());
                entry.1.insert(f);
            }
        }
    }
    found.retain(|set, _| !blocked.contains_key(set));
    for (set, (unit, files)) in found {
        w.unit = unit;
        let mut moved: Vec<(PathBuf, PathBuf)> = Vec::new();
        for path in files {
            cancel.check()?;
            match w.displace(&path, Op::Removed, cancel) {
                Ok(()) => moved.push((w.rp.last_saved(), path)),
                Err(RoadieError::Cancelled) => return Err(RoadieError::Cancelled),
                Err(e) => {
                    // All or none: the ones already moved go back.
                    for (saved, home) in moved.drain(..) {
                        move_item(&saved, &home, &Cancel::new())?;
                    }
                    blocked.insert(set, format!("{}: {e}", path.display()));
                    break;
                }
            }
        }
    }
    w.unit = None;
    Ok(blocked)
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

impl HowToUndo<'_> {
    /// Whether `e` can be undone: its original is there and undamaged (or
    /// already back in its place).
    fn usable(&self, w: &ChangeWriter, e: &JournalEntry, cancel: &Cancel) -> Result<()> {
        let (true, Some(sha)) = (matches!(e.op, Op::Replaced | Op::Removed), e.sha256.as_deref()) else { return Ok(()) };
        match self.original(e) {
            Some(saved) if w.checksum(&saved, cancel)? == sha => Ok(()),
            Some(saved) => Err(RoadieError::ChecksumMismatch(vec![saved.display().to_string()])),
            None if is_file_with(Path::new(&e.path), sha, cancel) => Ok(()),
            None => Err(RoadieError::Io("its saved original is missing from the restore point".into())),
        }
    }
}

/// Undoes every change to one database and its side files in one step.
fn undo_set(
    w: &mut ChangeWriter,
    how: &HowToUndo,
    set: &[&JournalEntry],
    all: &[JournalEntry],
    progress: &Progress,
    cancel: &Cancel,
) -> Result<()> {
    let main = database_main(Path::new(&set[0].path));
    let mut originals: Vec<(PathBuf, &JournalEntry, &str)> = Vec::new();
    for e in set.iter().filter(|e| e.op != Op::Added) {
        let sha = e.sha256.as_deref().ok_or_else(|| RoadieError::UnsafePath(e.path.clone()))?;
        let source = match how.original(e) {
            Some(saved) => saved,
            None if is_file_with(Path::new(&e.path), sha, cancel) => PathBuf::from(&e.path),
            None => {
                cancel.check()?;
                return Err(RoadieError::Io(if how.was_interrupted {
                    "it changed after the import was interrupted, so it and its side files stay as they are".into()
                } else {
                    "its saved original is missing from the restore point".into()
                }));
            }
        };
        originals.push((source, *e, sha));
    }
    // Never got as far as moving anything: leave it, and whatever
    // ProPresenter has added to it since.
    let in_place = |(p, e, _): &(PathBuf, &JournalEntry, &str)| p.as_path() == Path::new(&e.path);
    let placed = |e: &&&JournalEntry| e.op == Op::Added && e.sha256.as_deref().is_some_and(|h| is_file_with(Path::new(&e.path), h, cancel));
    if !originals.is_empty() && originals.iter().all(in_place) && !set.iter().any(|e| placed(&e)) {
        return cancel.check();
    }
    let incoming: Vec<Incoming> = originals
        .iter()
        .map(|(source, e, sha)| {
            let destination = Path::new(&e.path);
            let take = how.moving && source != destination && space::drive_id(source) == space::drive_id(destination);
            Incoming { source, destination, sha, take }
        })
        .collect();
    let (_, stay) = already_here(all);
    w.replace_set(&main, &incoming, &stay, progress, cancel).map(|_| ())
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
            let here = if file_kind(&dest) == FileKind::File { Some(w.checksum(&dest, cancel)?) } else { None };
            // Already the original (an earlier try, or never moved).
            if sha.is_some() && here.as_deref() == sha {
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
            let silent = Progress::silent();
            let shown = w.progress.unwrap_or(&silent);
            let staged = if how.moving && same_drive { Err(None) } else { w.stage(&saved, &dest, sha, shown, cancel).map_err(Some) };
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
                w.displace_known(&dest, Op::Replaced, here, cancel)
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
                util::rename(&saved, &dest).map_err(|x| RoadieError::Io(format!("couldn't move the original back: {x}")))?;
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
