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
//               own restore point, so an undo can itself be undone. Undo
//               checks free space first, puts each original beside its place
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
            previous: None,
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
            let temp = parent.join(format!(".roadie-{}", util::new_id()));
            if let Err(e) = copy_tree(source, &temp, cancel) {
                let _ = remove_any(&temp);
                return Err(e);
            }
            return Ok(temp);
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
        e.previous = registered_font(value_name);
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

/// The file a per-user font value points to now (Windows).
fn registered_font(value_name: &str) -> Option<String> {
    let reg = crate::platform::windows_system32().join("reg.exe");
    let out = support::run_tool(&reg.to_string_lossy(), &["query", FONTS_KEY, "/v", value_name]).ok().filter(|o| o.status == 0)?;
    out.stdout.lines().find_map(|l| l.split_once("REG_SZ").map(|(_, v)| v.trim().to_string())).filter(|v| !v.is_empty())
}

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
        return Err(RoadieError::RestorePointInvalid("it belongs to something that was interrupted; finish that first".into()));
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
        let mut point = RestorePoint::open(&dir)?;
        let reason = if point.info.status == RestoreStatus::InProgress { RestoreReason::Rollback } else { RestoreReason::Undo };
        let _guard = engine.guard(crate::guard::TaskKind::Undo, cancel, &log);
        // An undo that was cut off (power loss): undoing IT would put the
        // imported files back, so finish what it started instead.
        if point.info.status == RestoreStatus::InProgress && point.info.reason != RestoreReason::Import {
            log.info(&format!("{id} is an undo that was interrupted; finishing it."));
            let original = point.info.reverts.clone().map(|t| dir_for(&engine.paths.restore_points(), &t)).transpose()?;
            let unfinished = original.filter(|d| RestorePoint::open(d).is_ok_and(|t| t.info.status.undoable()));
            let finished = match unfinished {
                Some(d) => revert_locked(engine, &d, point.info.reason, point.info.chosen_seqs.as_ref(), &log, progress, cancel)?,
                None => point.info.clone(),
            };
            point.set_status(RestoreStatus::Committed, None)?;
            return Ok(finished);
        }
        revert_locked(engine, &dir, reason, seqs, &log, progress, cancel)
    })();
    if let Err(e) = &r {
        log.error(&format!("Undo failed: {e}"));
    }
    r
}

/// What an undo writes, per drive: originals going back, and current files
/// moving to a restore point on another drive.
fn undo_space(engine: &Engine, dir: &Path, entries: &[JournalEntry]) -> Vec<SpaceNeed> {
    let store = engine.paths.restore_points();
    let store_drive = space::drive_id(&store);
    let size = |p: &Path| crate::scan::walk(p).total_bytes();
    let mut per_folder: std::collections::BTreeMap<PathBuf, (u64, u64)> = Default::default();
    for e in entries {
        let dest = PathBuf::from(&e.path);
        let back = match (e.op, &e.saved) {
            (Op::Replaced | Op::Removed, Some(s)) => size(&paths::join_rel(dir, s)),
            (Op::Added, _) => 0,
            _ => continue,
        };
        let sums = per_folder.entry(dest.parent().unwrap_or(&dest).to_path_buf()).or_default();
        sums.0 += back;
        sums.1 += size(&dest);
    }
    let mut needs = Vec::new();
    for (folder, (back, aside)) in per_folder {
        needs.push(SpaceNeed::new("Putting the originals back", &folder, back));
        if space::drive_id(&folder) != store_drive {
            needs.push(SpaceNeed::new("Restore point (current files from another drive)", &store, aside));
        }
    }
    needs
}

/// Replays the journal backwards (caller holds the run lock). A file that
/// can't be changed doesn't stop the rest: it's listed in the error, the
/// restore point becomes "partly undone", and the undo can be tried again.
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
    let was_interrupted = target.info.status == RestoreStatus::InProgress;
    let done = target.info.reverted_seqs.clone();
    let wanted = |e: &JournalEntry| match e.op {
        Op::Mkdir => true, // removed only if it ends up empty
        Op::Wrote => false,
        _ => !done.contains(&e.seq) && seqs.is_none_or(|s| s.contains(&e.seq)),
    };
    let (all, damaged) = target.read_journal()?;
    let mut entries: Vec<JournalEntry> = all.iter().filter(|e| wanted(e)).cloned().collect();
    if seqs.is_some() && !entries.iter().any(|e| e.op.is_change()) {
        return Err(RoadieError::NothingSelected);
    }
    entries.reverse();
    // Room for everything before anything moves. A rollback always goes
    // ahead: it can move originals back without needing more space.
    if reason != RestoreReason::Rollback {
        space::require(&undo_space(engine, &target.dir, &entries))?;
    }
    let partial = seqs.is_some();
    let mut undo = RestorePoint::create(
        &engine.paths.restore_points(),
        reason,
        &format!("{}: {}", if partial { "Partial undo of" } else { "Undo of" }, target.info.title),
        &target.info.system_name,
        target.info.source_summary.clone(),
    )?;
    undo.info.reverts = Some(target.info.id.clone());
    undo.info.chosen_seqs = seqs.cloned();
    undo.save_info()?;
    progress.begin(if reason == RestoreReason::Rollback { Phase::RollingBack } else { Phase::Restoring }, entries.len() as u64, 0);
    let mut problems = Vec::new();
    let mut cancelled = false;
    let mut done_now: BTreeSet<u64> = BTreeSet::new();
    {
        let mut w = ChangeWriter { rp: &mut undo, log, progress: Some(progress) };
        for e in &entries {
            let name = Path::new(&e.path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            progress.advance(1, &name);
            let step = cancel.check().and_then(|_| undo_entry(&mut w, &target.dir, e, reason, was_interrupted, cancel));
            match step {
                Ok(()) if e.op.is_change() => {
                    done_now.insert(e.seq);
                }
                Ok(()) => {}
                Err(RoadieError::Cancelled) => {
                    cancelled = true;
                    break;
                }
                Err(err) => {
                    log.error(&format!("Couldn't undo {}: {err}", e.path));
                    problems.push(format!("{}: {err}", e.path));
                }
            }
        }
    }
    progress.finish_phase();
    if damaged {
        problems.push("part of this restore point's record is damaged, so some changes may be missing from it".into());
    }
    let undo_info = undo.info.clone();
    undo.set_status(RestoreStatus::Committed, None)?;
    undo.close()?;
    if undo.info.change_count == 0 && (cancelled || !problems.is_empty()) {
        // Stopped before changing anything: no empty restore point.
        let _ = fs::remove_dir_all(&undo.dir);
    }
    target.info.reverted_seqs.extend(&done_now);
    let left = damaged || all.iter().any(|e| e.op.is_change() && !target.info.reverted_seqs.contains(&e.seq));
    let status = if left && done_now.is_empty() {
        target.info.status // nothing was undone
    } else if left {
        RestoreStatus::PartlyReverted
    } else if reason == RestoreReason::Rollback {
        RestoreStatus::RolledBack
    } else {
        RestoreStatus::Reverted
    };
    target.set_status(status, (!done_now.is_empty()).then(|| undo_info.id.clone()))?;
    log.info(&format!("Reverted {} change(s) of {} via {}", done_now.len(), target.info.id, undo_info.id));
    if cancelled {
        return Err(RoadieError::Cancelled);
    }
    if !problems.is_empty() {
        return Err(RoadieError::Io(format!(
            "{} change(s) were undone, but {} couldn't be: {}. Originals remain in restore point {}, and you can try the undo again.",
            done_now.len(),
            problems.len(),
            short_list(&problems),
            target.info.id
        )));
    }
    Ok(undo.info.clone())
}

/// Undoes one journal entry. An error leaves the current file in place.
fn undo_entry(
    w: &mut ChangeWriter,
    dir: &Path,
    e: &JournalEntry,
    reason: RestoreReason,
    was_interrupted: bool,
    cancel: &Cancel,
) -> Result<()> {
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
            if let Some(sha) = sha {
                if file_kind(&dest) == FileKind::File && support::sha256_file(&dest, cancel).is_ok_and(|d| d == sha) {
                    return Ok(());
                }
            }
            let saved = e.saved.as_ref().map(|s| paths::join_rel(dir, s)).filter(|p| file_kind(p) != FileKind::Missing);
            let Some(saved) = saved else {
                if was_interrupted {
                    return Ok(()); // journal-first: the move never happened
                }
                return Err(RoadieError::Io("its saved original is missing from the restore point".into()));
            };
            w.ensure_parents(&dest, true, cancel)?;
            // The original is ready and verified beside its place before the
            // current file moves aside.
            let staged = match w.stage(&saved, &dest, sha, &Progress::silent(), cancel) {
                Ok(t) => t,
                Err(RoadieError::Cancelled) => return Err(RoadieError::Cancelled),
                // No room for a copy: a rollback moves the original itself.
                Err(err) if reason == RestoreReason::Rollback && space::drive_id(&saved) == space::drive_id(&dest) => {
                    if sha.is_some_and(|s| support::sha256_file(&saved, cancel).is_ok_and(|d| d != s)) {
                        return Err(err);
                    }
                    saved.clone()
                }
                Err(err) => return Err(err),
            };
            let aside = if file_kind(&dest) != FileKind::Missing {
                w.displace(&dest, Op::Replaced, cancel)
            } else {
                let mut a = RestorePoint::entry(Op::Added, &dest);
                a.sha256 = e.sha256.clone();
                w.rp.record(a)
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
            w.rp.record(p)?;
            match (e.prefs_existed, &e.saved) {
                (Some(true), Some(old)) => {
                    support::require_tool("/usr/bin/defaults", &["import", domain, &paths::join_rel(dir, old).to_string_lossy()])?;
                }
                (Some(true), None) => return Err(RoadieError::Io("the saved preferences are missing from the restore point".into())),
                _ => {
                    let _ = support::run_tool("/usr/bin/defaults", &["delete", domain]);
                }
            }
        }
        Op::FontRegistration => {
            if let (Platform::Windows, Some(name)) = (Platform::current(), &e.value_name) {
                let reg = crate::platform::windows_system32().join("reg.exe");
                let args: Vec<&str> = match &e.previous {
                    Some(old) => vec!["add", FONTS_KEY, "/v", name, "/t", "REG_SZ", "/d", old, "/f"],
                    None => vec!["delete", FONTS_KEY, "/v", name, "/f"],
                };
                let _ = support::run_tool(&reg.to_string_lossy(), &args);
            }
        }
    }
    Ok(())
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
