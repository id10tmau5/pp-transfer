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
//               rolled back. Undo replays the journal backwards and gets its
//               own restore point, so an undo can itself be undone. Moves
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
        };
        let mut rp = RestorePoint { dir, info, journal: None, seq: 0, saved_counter: 0 };
        rp.save_info()?;
        let f = OpenOptions::new().create_new(true).append(true).open(rp.journal_path()).map_err(RoadieError::from)?;
        rp.journal = Some(f);
        Ok(rp)
    }

    pub fn open(dir: &Path) -> Result<RestorePoint> {
        let info: RestorePointInfo = util::load_json(&dir.join("Info.json"), 1 << 20)
            .map_err(|e| RoadieError::RestorePointInvalid(format!("{} ({e})", dir.display())))?;
        Ok(RestorePoint { dir: dir.to_path_buf(), info, journal: None, seq: 0, saved_counter: 0 })
    }

    fn save_info(&self) -> Result<()> {
        util::save_json(&self.info, &self.info_path())
    }

    pub fn set_status(&mut self, s: RestoreStatus, reverted_by: Option<String>) -> Result<()> {
        self.info.status = s;
        if reverted_by.is_some() {
            self.info.reverted_by = reverted_by;
        }
        self.save_info()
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
        if e.op != Op::Mkdir {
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
            meta: None,
        }
    }

    /// Entries in order. A torn last line (power loss) is ignored.
    pub fn entries(&self) -> Result<Vec<JournalEntry>> {
        let data = fs::read(self.journal_path()).map_err(RoadieError::from)?;
        Ok(data.split(|b| *b == b'\n').filter_map(|l| serde_json::from_slice(l).ok()).collect())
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
}

impl ChangeWriter<'_> {
    /// Moves an existing file or folder into the restore point.
    pub fn displace(&mut self, path: &Path, op: Op, cancel: &Cancel) -> Result<()> {
        if let Some(p) = self.progress {
            p.set_item(&format!("Saving the original {} in the restore point", path.file_name().unwrap_or_default().to_string_lossy()));
        }
        let (rel, saved) = self.rp.new_saved();
        let sha = if file_kind(path) == FileKind::File { Some(support::sha256_file(path, cancel)?) } else { None };
        let mut e = RestorePoint::entry(op, path);
        e.saved = Some(rel.clone());
        e.sha256 = sha;
        e.meta = Some(FileMeta::capture(path));
        self.rp.record(e)?;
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
                    self.displace(&dir, Op::Removed, cancel)?;
                }
            }
            missing.push(dir.clone());
            current = dir.parent().map(Path::to_path_buf);
        }
        for dir in missing.into_iter().rev() {
            self.rp.record(RestorePoint::entry(Op::Mkdir, &dir))?;
            fs::create_dir(&dir).map_err(|e| RoadieError::Io(format!("Couldn't create \"{}\": {e}", dir.display())))?;
        }
        Ok(())
    }

    /// Notes the checksum of a file Roadie just wrote (see `Op::Wrote`).
    pub fn record_wrote(&mut self, path: &Path, sha: &str) -> Result<()> {
        let mut e = RestorePoint::entry(Op::Wrote, path);
        e.sha256 = Some(sha.to_string());
        self.rp.record(e)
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
            self.displace(dir, Op::Removed, cancel)?;
            return Ok(1);
        }
        let files: Vec<_> = crate::scan::walk(dir).files.into_iter().filter(|f| !is_private_pref(&f.path)).collect();
        for f in &files {
            cancel.check()?;
            self.displace(&f.path, Op::Removed, cancel)?;
        }
        let mut dirs = Vec::new();
        collect_dirs(dir, &mut dirs);
        dirs.sort_by_key(|d| std::cmp::Reverse(d.components().count()));
        for d in dirs {
            if fs::read_dir(&d).is_ok_and(|mut it| it.next().is_none()) {
                self.rp.record(RestorePoint::entry(Op::Rmdir, &d))?;
                fs::remove_dir(&d).map_err(|e| RoadieError::Io(format!("Couldn't remove the empty folder \"{}\": {e}", d.display())))?;
            }
        }
        Ok(files.len())
    }

    pub fn record_added(&mut self, path: &Path, sha: &str) -> Result<()> {
        let mut e = RestorePoint::entry(Op::Added, path);
        e.sha256 = Some(sha.to_string());
        self.rp.record(e)
    }

    /// Copies `source` beside `destination`, checks its hash, then renames
    /// it into place in one step.
    pub fn place(&mut self, source: &Path, destination: &Path, expected: Option<&str>, progress: &Progress, cancel: &Cancel) -> Result<()> {
        let parent = destination.parent().ok_or_else(|| RoadieError::InvalidPath(destination.display().to_string()))?;
        if file_kind(source) == FileKind::Dir {
            let temp = parent.join(format!(".roadie-{}", util::new_id()));
            if let Err(e) = copy_tree(source, &temp, cancel) {
                let _ = remove_any(&temp);
                return Err(e);
            }
            return fs::rename(&temp, destination).map_err(|e| {
                let _ = remove_any(&temp);
                RoadieError::Io(format!("Couldn't move a folder into place at \"{}\": {e}", destination.display()))
            });
        }
        let temp = parent.join(format!(".roadie-{}.tmp", util::new_id()));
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
        fs::rename(&temp, destination).map_err(|e| {
            let _ = fs::remove_file(&temp);
            RoadieError::Io(format!("Couldn't move a file into place at \"{}\": {e}", destination.display()))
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
        self.rp.record(e)?;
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
        self.rp.record(e)?;
        let reg = crate::platform::windows_system32().join("reg.exe");
        support::require_tool(
            &reg.to_string_lossy(),
            &["add", FONTS_KEY, "/v", value_name, "/t", "REG_SZ", "/d", &font_path.to_string_lossy(), "/f"],
        )?;
        self.log.info(&format!("Registered font \"{value_name}\" for this user"));
        Ok(())
    }
}

pub const FONTS_KEY: &str = r"HKCU\Software\Microsoft\Windows NT\CurrentVersion\Fonts";

/// A folder and every folder inside it (links are never followed).
/// A Windows preference file this computer keeps for itself
/// (Preferences/NetworkPreferences.proPref and friends).
pub fn is_private_pref(path: &Path) -> bool {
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
        return Err(RoadieError::RestorePointInvalid("it belongs to an interrupted import; roll it back first".into()));
    }
    fs::remove_dir_all(&dir).map_err(RoadieError::from)
}

// MARK: - Undo -------------------------------------------------------------------

/// Undoes a restore point (user action, or recovery of an interrupted import).
pub fn revert(engine: &Engine, id: &str, progress: &Progress, cancel: &Cancel) -> Result<RestorePointInfo> {
    revert_selected(engine, id, None, progress, cancel)
}

/// Undoes only the chosen journal entries (`seqs`), or everything left
/// when `seqs` is None. The rest can be undone later.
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
        let dir = dir_for(&engine.paths.restore_points(), id)?;
        let reason =
            if RestorePoint::open(&dir)?.info.status == RestoreStatus::InProgress { RestoreReason::Rollback } else { RestoreReason::Undo };
        let _guard = engine.guard(crate::guard::TaskKind::Undo, cancel, &log);
        revert_locked(engine, &dir, reason, seqs, &log, progress, cancel)
    })();
    if let Err(e) = &r {
        log.error(&format!("Undo failed: {e}"));
    }
    r
}

/// Replays the journal backwards (caller holds the run lock).
pub fn revert_locked(
    engine: &Engine,
    dir: &Path,
    reason: RestoreReason,
    seqs: Option<&BTreeSet<u64>>,
    log: &RunLog,
    progress: &Progress,
    cancel: &Cancel,
) -> Result<RestorePointInfo> {
    let mut target = RestorePoint::open(dir)?;
    if !target.info.status.undoable() {
        return Err(RoadieError::RestorePointInvalid(format!("it was already undone ({:?})", target.info.status)));
    }
    let done = target.info.reverted_seqs.clone();
    let wanted = |e: &JournalEntry| match e.op {
        Op::Mkdir => true, // removed only if it ends up empty
        Op::Wrote => false,
        _ => !done.contains(&e.seq) && seqs.is_none_or(|s| s.contains(&e.seq)),
    };
    let mut entries: Vec<JournalEntry> = target.entries()?.into_iter().filter(|e| wanted(e)).collect();
    if seqs.is_some() && !entries.iter().any(|e| e.op.is_change()) {
        return Err(RoadieError::NothingSelected);
    }
    entries.reverse();
    let partial = seqs.is_some();
    let mut undo = RestorePoint::create(
        &engine.paths.restore_points(),
        reason,
        &format!("{}: {}", if partial { "Partial undo of" } else { "Undo of" }, target.info.title),
        &target.info.system_name,
        target.info.source_summary.clone(),
    )?;
    undo.info.reverts = Some(target.info.id.clone());
    undo.save_info()?;
    progress.begin(if reason == RestoreReason::Rollback { Phase::RollingBack } else { Phase::Restoring }, entries.len() as u64, 0);
    let mut problems = Vec::new();
    // Entries that couldn't be put back stay "not undone", so the restore
    // point ends up partly reverted and the undo can be tried again.
    let mut failed: BTreeSet<u64> = BTreeSet::new();
    {
        let mut w = ChangeWriter { rp: &mut undo, log, progress: Some(progress) };
        for e in &entries {
            cancel.check()?;
            let dest = PathBuf::from(&e.path);
            progress.advance(1, &dest.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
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
                    let Some(saved) = &e.saved else { continue };
                    let saved_path = paths::join_rel(&target.dir, saved);
                    if file_kind(&saved_path) == FileKind::Missing {
                        continue; // journal-first: the move may never have happened
                    }
                    if file_kind(&dest) != FileKind::Missing {
                        w.displace(&dest, Op::Replaced, cancel)?;
                    } else {
                        w.ensure_parents(&dest, true, cancel)?;
                        let mut a = RestorePoint::entry(Op::Added, &dest);
                        a.sha256 = e.sha256.clone();
                        w.rp.record(a)?;
                    }
                    match w.place(&saved_path, &dest, e.sha256.as_deref(), &Progress::silent(), cancel) {
                        Ok(()) => {
                            if let Some(sha) = &e.sha256 {
                                w.record_wrote(&dest, sha)?;
                            }
                        }
                        Err(err) => {
                            problems.push(format!("{}: {err}", dest.display()));
                            failed.insert(e.seq);
                        }
                    }
                }
                Op::Rmdir => {
                    if file_kind(&dest) == FileKind::Missing {
                        w.ensure_parents(&dest.join("x"), true, cancel)?;
                    }
                }
                Op::Wrote => {}
                Op::Prefs => {
                    let Some(domain) = &e.domain else { continue };
                    if Platform::current() != Platform::Macos || !Locations::is_propresenter_prefs_file(&format!("{domain}.plist")) {
                        continue;
                    }
                    let (rel, saved) = w.rp.new_saved();
                    let exists_now = support::run_tool("/usr/bin/defaults", &["read", domain]).is_ok_and(|o| o.status == 0);
                    if exists_now
                        && !support::run_tool("/usr/bin/defaults", &["export", domain, &saved.to_string_lossy()])
                            .is_ok_and(|o| o.status == 0)
                    {
                        problems.push(format!("{domain}: couldn't save the current preferences first, so they were left as they are"));
                        failed.insert(e.seq);
                        continue;
                    }
                    let mut p = RestorePoint::entry(Op::Prefs, Path::new(domain));
                    p.saved = exists_now.then_some(rel);
                    p.domain = Some(domain.clone());
                    p.prefs_existed = Some(exists_now);
                    w.rp.record(p)?;
                    match (e.prefs_existed, &e.saved) {
                        (Some(true), Some(old)) => {
                            support::require_tool(
                                "/usr/bin/defaults",
                                &["import", domain, &paths::join_rel(&target.dir, old).to_string_lossy()],
                            )?;
                        }
                        _ => {
                            let _ = support::run_tool("/usr/bin/defaults", &["delete", domain]);
                        }
                    }
                }
                Op::FontRegistration => {
                    if Platform::current() == Platform::Windows {
                        if let Some(name) = &e.value_name {
                            let reg = crate::platform::windows_system32().join("reg.exe");
                            let _ = support::run_tool(&reg.to_string_lossy(), &["delete", FONTS_KEY, "/v", name, "/f"]);
                        }
                    }
                }
            }
        }
    }
    progress.finish_phase();
    undo.set_status(RestoreStatus::Committed, None)?;
    undo.close()?;
    target.info.reverted_seqs.extend(entries.iter().filter(|e| e.op.is_change() && !failed.contains(&e.seq)).map(|e| e.seq));
    let all = target.entries()?;
    let left = all.iter().any(|e| e.op.is_change() && !target.info.reverted_seqs.contains(&e.seq));
    let status = if left {
        RestoreStatus::PartlyReverted
    } else if reason == RestoreReason::Rollback {
        RestoreStatus::RolledBack
    } else {
        RestoreStatus::Reverted
    };
    target.set_status(status, Some(undo.info.id.clone()))?;
    log.info(&format!("Reverted {} via {}", target.info.id, undo.info.id));
    if !problems.is_empty() {
        return Err(RoadieError::Io(format!(
            "Most changes were undone, but some files couldn't be restored: {}. Originals remain in restore point {}.",
            short_list(&problems),
            target.info.id
        )));
    }
    Ok(undo.info.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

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
