// =============================================================================
// File        : repair.rs
// Project     : Roadie for ProPresenter (https://github.com/id10tmau5/roadie-pp)
// Description : Repairs a finished export or import when ProPresenter changed
//               a few files during it (usually after it was opened anyway).
//               Only the affected files are redone, then the WHOLE export or
//               import is verified again. Repairs never weaken any check: a
//               repaired export is rebuilt beside the old one and swapped in
//               only after full verification; a repaired import gets its own
//               restore point and rolls itself back if verification fails or
//               it's cancelled. An archive is only ever repaired on the
//               computer it was made on: its files are redone from there.
// Author      : Rocky Cooper (id10tmau5)
// Version     : 1.0.0
// Created     : 2026-12-21
// License     : MIT
// =============================================================================

use crate::archive::{self, ChecksumList, Manifest};
use crate::engine::Engine;
use crate::error::{Result, RoadieError};
use crate::export::{self, ExportRequest, PackageFile, PackageOptions};
use crate::external::{ExternalReference, ExternalRootTag, ReferenceScanner};
use crate::fonts;
use crate::guard::{GuardReport, TaskKind};
use crate::paths::{self, file_kind, FileKind};
use crate::recovery::{self, ConflictKind};
use crate::restore::{self, ChangeWriter, Op, RestorePoint, RestorePointInfo, RestoreReason, RestoreStatus};
use crate::settings::TransferMode;
use crate::speed::{self, Estimate};
use crate::support::{self, Cancel, KeepAwake, Phase, Progress, RunLock};
use crate::unfinished;
use crate::util;
use crate::validate::ValidatedArchive;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// What Roadie suggests after a check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Suggestion {
    /// Everything still matches: nothing to do.
    NothingToDo,
    /// A few files changed: redo just those.
    Repair,
    /// So much changed that redoing it all is simpler and about as quick.
    FullRetry,
}

/// Repair is suggested when no more than this many files are affected, and
/// they're either small or less than this share of the bytes.
const REPAIR_MAX_FILES: usize = 50;
const REPAIR_MAX_SHARE: f64 = 0.5;
/// Below this, redoing the files is quick whatever their share.
const REPAIR_SMALL_BYTES: u64 = 64 << 20;

fn suggest(files: usize, bytes: u64, total_bytes: u64) -> Suggestion {
    if files == 0 {
        Suggestion::NothingToDo
    } else if files <= REPAIR_MAX_FILES && (bytes < REPAIR_SMALL_BYTES || (bytes as f64) < total_bytes.max(1) as f64 * REPAIR_MAX_SHARE) {
        Suggestion::Repair
    } else {
        Suggestion::FullRetry
    }
}

/// An estimate made of steps in the order a repair runs them, with the
/// same uncertainty range as `like` (which used the same speed data).
fn ordered(like: &Estimate, steps: Vec<(Phase, f64)>) -> Estimate {
    let secs: f64 = steps.iter().map(|(_, s)| s).sum();
    let (lo, hi) = if like.secs > 0.0 { (like.low_secs / like.secs, like.high_secs / like.secs) } else { (0.8, 1.6) };
    Estimate {
        secs,
        low_secs: secs * lo,
        high_secs: secs * hi,
        basis: like.basis,
        steps: steps.into_iter().map(|(phase, secs)| speed::StepEstimate { phase, title: phase.title(), secs }).collect(),
        notes: like.notes.clone(),
    }
}

fn step_secs(e: &Estimate, phase: Phase) -> f64 {
    e.steps.iter().filter(|s| s.phase == phase).map(|s| s.secs).sum()
}

// MARK: - Export -------------------------------------------------------------------------------------

/// What changed between a finished export and ProPresenter's folders now.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportRepairCheck {
    pub package: PathBuf,
    /// Files whose content differs from the archive (payload paths).
    pub changed: Vec<String>,
    /// Files that exist now but aren't in the archive.
    pub added: Vec<String>,
    /// Files in the archive that no longer exist.
    pub removed: Vec<String>,
    pub unchanged: usize,
    /// Bytes that must be copied again.
    pub redo_bytes: u64,
    pub total_bytes: u64,
    pub total_files: usize,
    /// True when dates and sizes from the original export were compared;
    /// false when every file had to be read and checksummed.
    pub quick: bool,
    pub zip: Option<PathBuf>,
    /// The .zip copy is from before the last repair.
    pub zip_outdated: bool,
    pub suggestion: Suggestion,
    pub repair_estimate: Estimate,
    pub full_estimate: Estimate,
}

/// Refuses an archive from another computer: a repair copies files from
/// THIS computer, so it would swap that show for this one.
fn require_same_computer(engine: &Engine, manifest: &Manifest) -> Result<()> {
    let (there, here) = (&manifest.source, engine.snapshot());
    let same = if there.hardware_id.is_empty() || here.hardware_id.is_empty() {
        there.computer_name == here.computer_name && there.platform == here.platform
    } else {
        there.hardware_id == here.hardware_id
    };
    if same && manifest.kind == archive::ArchiveKind::Export {
        return Ok(());
    }
    Err(RoadieError::Unsupported(if same {
        "This archive is a backup made before an import, so there's nothing to redo it from.".into()
    } else {
        format!(
            "This archive was made on \"{}\", so it can only be repaired there. Repairing it here would replace that show with this computer's files.",
            there.computer_name
        )
    }))
}

/// Rebuilds an export request from an archive's manifest (when the app
/// doesn't still have the original request, e.g. from the command line).
/// Outside files are only taken again if this computer's show still links
/// to them: the archive's own list isn't trusted to name files here.
pub fn request_from_archive(engine: &Engine, package: &Path, progress: &Progress, cancel: &Cancel) -> Result<ExportRequest> {
    let manifest = &read_manifest(package)?;
    require_same_computer(engine, manifest)?;
    let folder = folder_of(package);
    let mut selection = Vec::new();
    for i in &manifest.items {
        // Outside files come back through external_references, never as
        // selected keys.
        if i.key.root != crate::model::Root::External {
            selection.push(i.key.clone());
        }
    }
    // Thumbnails that travelled inside a workspace item were chosen on
    // their own: choose them again, or a repair would drop them.
    for base in [crate::scan::WORKSPACE_DATABASES, crate::scan::CLASSIC_WORKSPACES] {
        let dir = package.join(archive::PAYLOAD).join("support").join(base);
        for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            if file_kind(&e.path().join("Thumbnails")) != FileKind::Dir {
                continue;
            }
            let Ok(k) = crate::model::ItemKey::parse(&format!("support/{base}/{}/Thumbnails", e.file_name().to_string_lossy())) else {
                continue;
            };
            if manifest.items.iter().any(|i| i.key.contains(&k)) && !selection.contains(&k) {
                selection.push(k);
            }
        }
    }
    let stem = package.file_stem().map(|s| s.to_string_lossy().into_owned());
    let mut req = ExportRequest::new(selection, folder);
    req.package_name = stem;
    req.mode = TransferMode::Advanced;
    req.notes = manifest.notes.clone();
    let listed = manifest.external_references.clone().unwrap_or_default();
    if listed.iter().any(|r| r.included) {
        let mut scanner = ReferenceScanner::new(&engine.locations);
        scanner.expand_compressed = true;
        let found = scanner.scan(progress, cancel)?.references;
        let linked = |r: &ExternalReference| found.iter().any(|f| f.original_path == r.original_path && f.key_path() == r.key_path());
        let font = |r: &ExternalReference| r.root_tag == ExternalRootTag::Fonts && fonts::family_of(Path::new(&r.original_path)).is_some();
        req.external_references = listed
            .into_iter()
            .map(|mut r| {
                r.included = r.included && (linked(&r) || font(&r));
                r
            })
            .collect();
    } else {
        req.external_references = listed;
    }
    req.extras = manifest.extras.clone();
    req.also_zip = zip_copy(package).is_some();
    Ok(req)
}

/// The archive's own .zip copy, and whether it's up to date.
fn zip_copy(package: &Path) -> Option<(PathBuf, bool)> {
    export::own_zips(package).into_iter().next()
}

fn read_manifest(package: &Path) -> Result<Manifest> {
    let (manifest, _) = crate::validate::read_sealed(package)?;
    serde_json::from_slice(&manifest).map_err(|e| RoadieError::ArchiveInvalid(format!("{} ({e})", package.display())))
}

/// The folder an archive is in ("." for a bare file name).
fn folder_of(package: &Path) -> PathBuf {
    match package.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => PathBuf::from("."),
    }
}

fn read_sums(package: &Path) -> Result<BTreeMap<String, String>> {
    let text = std::fs::read_to_string(package.join(archive::CHECKSUMS)).map_err(RoadieError::from)?;
    Ok(ChecksumList::parse(&text)?.entries)
}

/// The files to write for a repair, each marked reuse-or-redo, plus the check.
fn export_diff(
    engine: &Engine,
    package: &Path,
    req: &ExportRequest,
    previous: Option<&[PackageFile]>,
    progress: &Progress,
    cancel: &Cancel,
) -> Result<(ExportRepairCheck, export::ExportPreflight)> {
    if file_kind(package) != FileKind::Dir {
        return Err(RoadieError::ArchiveInvalid(format!("{} isn't a .roadie folder.", package.display())));
    }
    require_same_computer(engine, &read_manifest(package)?)?;
    let sums = read_sums(package)?;
    let mut req = req.clone();
    req.destination = folder_of(package);
    req.dry_run = true; // preflight only reads
    let log = engine.log("repair-check");
    let mut pf = export::preflight(engine, &req, &log, cancel)?;
    let before: BTreeMap<&str, &PackageFile> = previous.unwrap_or(&[]).iter().map(|f| (f.payload_path.as_str(), f)).collect();
    let quick = previous.is_some();

    let total_bytes: u64 = pf.files.iter().map(|f| f.size).sum();
    progress.begin(Phase::Planning, pf.files.len() as u64, if quick { 0 } else { total_bytes * 2 });
    let (mut changed, mut added) = (Vec::new(), Vec::new());
    let mut redo_bytes = 0;
    let mut seen = BTreeSet::new();
    for f in pf.files.iter_mut() {
        cancel.check()?;
        let key = format!("{}/{}", archive::PAYLOAD, f.payload_path);
        seen.insert(key.clone());
        progress.set_item(&f.payload_path);
        let old_file = paths::join_rel(package, &key);
        let same = match sums.get(&key) {
            None => {
                added.push(f.payload_path.clone());
                false
            }
            Some(old_sha) => {
                let old_size = std::fs::metadata(&old_file).map(|m| m.len()).ok();
                // Preferences are a fresh copy each time (no date): their content counts.
                let same = if quick && f.modified.is_some() {
                    // Same size and date as when the export read it, and the
                    // archive's copy is that size too.
                    before
                        .get(f.payload_path.as_str())
                        .is_some_and(|p| p.size == f.size && p.modified.is_some() && p.modified == f.modified && old_size == Some(f.size))
                } else {
                    // The archive's own copy may be damaged too.
                    old_size == Some(f.size)
                        && &support::sha256_remembered(&f.source, progress, cancel)? == old_sha
                        && &support::sha256_remembered(&old_file, progress, cancel)? == old_sha
                };
                if same {
                    f.reuse = Some((old_file, old_sha.clone()));
                } else {
                    changed.push(f.payload_path.clone());
                }
                same
            }
        };
        if !same {
            redo_bytes += f.size;
        }
        progress.advance(1, &f.payload_path);
    }
    progress.finish_phase();
    let removed: Vec<String> = sums.keys().filter(|k| !seen.contains(*k)).map(|k| k[archive::PAYLOAD.len() + 1..].to_string()).collect();
    let own_zip = zip_copy(package);
    let zip_outdated = own_zip.as_ref().is_some_and(|(_, current)| !current);
    let affected = changed.len() + added.len() + removed.len() + usize::from(zip_outdated);
    let zip = own_zip.map(|(p, _)| p);

    let store = speed::SpeedStore::load(&engine.paths);
    let src = pf.files.first().map(|f| f.source.clone()).unwrap_or_else(|| engine.locations.docs.clone());
    let dest = req.destination.clone();
    let redo_files = (changed.len() + added.len()) as u64;
    let full_estimate = speed::estimate_export(
        &store,
        &[(src.as_path(), total_bytes)],
        pf.files.len() as u64,
        Some(&dest),
        zip.is_some(),
        engine.settings.engine.verify_after_write,
    );
    // Repair: compare again, copy only what changed, then verify (and zip) everything.
    let redo = speed::estimate_export(&store, &[(src.as_path(), redo_bytes)], redo_files, Some(&dest), false, false);
    let all = speed::estimate_export(&store, &[(src.as_path(), total_bytes)], pf.files.len() as u64, Some(&dest), zip.is_some(), true);
    let compare = if quick {
        1.0
    } else {
        // This computer's files and the archive's copies.
        speed::estimate_verify(&store, &src, total_bytes, pf.files.len() as u64).secs
            + speed::estimate_verify(&store, &dest, total_bytes, pf.files.len() as u64).secs
    };
    let mut steps = vec![
        (Phase::Planning, compare),
        (Phase::Copying, step_secs(&redo, Phase::Copying)),
        (Phase::Finalizing, 1.0),
        (Phase::Verifying, step_secs(&all, Phase::Verifying)),
    ];
    if zip.is_some() {
        steps.push((Phase::Compressing, step_secs(&all, Phase::Compressing)));
        steps.push((Phase::Finalizing, step_secs(&all, Phase::Verifying)));
    }
    let repair_estimate = ordered(&full_estimate, steps);
    let check = ExportRepairCheck {
        package: package.to_path_buf(),
        unchanged: pf.files.len() - changed.len() - added.len(),
        total_files: pf.files.len(),
        changed,
        added,
        removed,
        redo_bytes,
        total_bytes,
        quick,
        zip,
        zip_outdated,
        suggestion: suggest(affected, redo_bytes, total_bytes),
        repair_estimate,
        full_estimate,
    };
    Ok((check, pf))
}

/// Compares a finished export with ProPresenter's folders now. Read-only.
/// With `previous` (the file list the export used) only sizes and dates are
/// compared; without it every file is checksummed.
pub fn check_export(
    engine: &Engine,
    package: &Path,
    req: &ExportRequest,
    previous: Option<&[PackageFile]>,
    progress: &Progress,
    cancel: &Cancel,
) -> Result<ExportRepairCheck> {
    Ok(export_diff(engine, package, req, previous, progress, cancel)?.0)
}

/// Result of a repair.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportRepairResult {
    pub package: PathBuf,
    pub zip: Option<PathBuf>,
    pub redone: usize,
    pub removed: usize,
    pub verified: usize,
    pub log: PathBuf,
    pub guard: GuardReport,
}

/// Redoes only the changed files of an export: the archive is rebuilt beside
/// the old one (unchanged files are hard-linked, or copied where the drive
/// can't link), every file is verified again, and only then is it swapped in.
/// The .zip copy, if there was one, is rebuilt the same way.
pub fn repair_export(
    engine: &Engine,
    package: &Path,
    req: &ExportRequest,
    previous: Option<&[PackageFile]>,
    progress: &Progress,
    cancel: &Cancel,
) -> Result<ExportRepairResult> {
    let log = engine.log("export-repair");
    let r = (|| {
        engine.preconditions()?;
        let _lock = RunLock::acquire(&engine.paths.lock_file())?;
        let _awake = KeepAwake::start();
        let guard = engine.guard(TaskKind::Export, cancel, &log);
        unfinished::clean(&engine.paths);
        progress.begin(Phase::Preflight, 0, 0);
        let (check, pf) = export_diff(engine, package, req, previous, progress, cancel)?;
        if check.suggestion == Suggestion::NothingToDo {
            log.info("Nothing changed since the export; the archive is left as it is.");
        }
        progress.set_plan(check.repair_estimate.plan());
        log.info(&format!(
            "Repairing {}: {} changed, {} new, {} removed; {} unchanged file(s) reused.",
            package.display(),
            check.changed.len(),
            check.added.len(),
            check.removed.len(),
            check.unchanged
        ));
        let old = read_manifest(package)?;
        let stamp = util::now_rfc3339();
        let note =
            format!("Repaired {stamp}: {} file(s) copied again after ProPresenter changed them.", check.changed.len() + check.added.len());
        let notes = Some(match &old.notes {
            Some(n) if !n.is_empty() => format!("{n}\n{note}"),
            _ => note,
        });
        let name = package.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let folder = folder_of(package);
        let opts = PackageOptions {
            kind: old.kind,
            name: &name,
            folder: &folder,
            mode: old.mode.clone(),
            notes,
            external: Some(req.external_references.clone()).filter(|r| !r.is_empty()),
            extras: old.extras.clone(),
            purpose: old.purpose,
            repaired_from: Some(support::sha256_file(&package.join(archive::SEAL), cancel)?),
        };
        // Same space rule as an export. Linked files take no space; a drive
        // that can't link needs room for all of them.
        let copied = if can_link(package, &folder) { check.redo_bytes } else { check.total_bytes };
        let mut needs = export::space_needs(&folder, copied, false);
        if check.zip.is_some() {
            needs.push(crate::space::SpaceNeed::new("Zip copy of the archive", &folder, check.total_bytes));
        }
        crate::space::require(&needs)?;
        // The archive and its .zip are both built first, then swapped in
        // together: an error or Cancel leaves both as they were.
        let (built, _) = export::build_package(engine, &pf.files, &pf.items, &pf.skipped, &opts, package, &log, progress, cancel)?;
        let mut swaps = Vec::new();
        if let Some(old_zip) = &check.zip {
            let top = package.file_name().unwrap_or_default().to_string_lossy().into_owned();
            let (zip, sum) = export::build_zip(&engine.paths, built.path(), &top, old_zip, progress, cancel)?;
            let old_sum = export::sum_file(old_zip);
            let zip_name = old_zip.file_name().unwrap_or_default().to_string_lossy().into_owned();
            // Someone else's file with that name stays as it is.
            if file_kind(&old_sum) == FileKind::Missing || export::is_sum_of(&old_sum, &zip_name) {
                swaps.push((sum, old_sum));
            }
            swaps.push((zip, old_zip.clone()));
        }
        // The archive first: after a crash in between, the .zip is known to
        // be the outdated copy.
        swaps.insert(0, (built, package.to_path_buf()));
        cancel.check()?;
        unfinished::swap_all(&engine.paths, swaps)?;
        progress.finish_phase();
        let guard = guard.map(|g| g.report()).unwrap_or_default();
        Ok(ExportRepairResult {
            package: package.to_path_buf(),
            zip: check.zip.clone(),
            redone: check.changed.len() + check.added.len(),
            removed: check.removed.len(),
            verified: check.total_files,
            log: log.path().to_path_buf(),
            guard,
        })
    })();
    match &r {
        Ok(x) => log.info(&format!("Repair complete; all {} file(s) verified.", x.verified)),
        Err(e) => log.error(&format!("Repair failed: {e} The original archive is unchanged.")),
    }
    r
}

/// Whether this drive can link files (exFAT can't).
fn can_link(package: &Path, folder: &Path) -> bool {
    let probe = folder.join(format!(".roadie-link-test-{}", util::new_id()));
    let ok = std::fs::hard_link(package.join(archive::MANIFEST), &probe).is_ok();
    let _ = std::fs::remove_file(&probe);
    ok
}

// MARK: - Import -------------------------------------------------------------------------------------

/// One imported file that no longer matches what the import wrote.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportRepairItem {
    pub path: String,
    pub display_path: String,
    pub problem: ConflictKind,
    /// False when the archive has no copy with the expected content (for
    /// example a file whose links were updated): only Undo can fix those.
    pub repairable: bool,
    pub size: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportRepairCheck {
    pub restore_point: String,
    pub items: Vec<ImportRepairItem>,
    /// How many imported files were checked.
    pub checked: usize,
    pub total_bytes: u64,
    pub suggestion: Suggestion,
    pub repair_estimate: Estimate,
}

/// Expected content of each file the import wrote (latest write wins).
fn written(rp: &RestorePoint) -> Result<BTreeMap<String, String>> {
    let mut m = BTreeMap::new();
    for e in rp.entries()? {
        if matches!(e.op, Op::Wrote | Op::Added) && !rp.info.reverted_seqs.contains(&e.seq) {
            if let Some(sha) = e.sha256 {
                m.insert(e.path, sha);
            }
        }
    }
    Ok(m)
}

/// The archive's file with this content.
fn archive_copy(archive: &ValidatedArchive, sha: &str) -> Option<PathBuf> {
    archive.checksums.iter().find(|(_, s)| s.as_str() == sha).map(|(p, _)| archive.file_path(p))
}

/// Imported path -> (the archive's copy, its checksum).
type RepairSources = BTreeMap<String, (PathBuf, String)>;

fn import_diff(
    engine: &Engine,
    archive: &ValidatedArchive,
    id: &str,
    progress: &Progress,
    cancel: &Cancel,
) -> Result<(ImportRepairCheck, RepairSources)> {
    let dir = restore::dir_for(&engine.paths.restore_points(), id)?;
    let rp = RestorePoint::open(&dir)?;
    if !rp.info.status.undoable() || rp.info.reason != RestoreReason::Import {
        return Err(RoadieError::RestorePointInvalid("only an import that hasn't been undone can be repaired".into()));
    }
    let expected = written(&rp)?;
    let by_sha: BTreeMap<&str, &str> = archive.checksums.iter().map(|(p, s)| (s.as_str(), p.as_str())).collect();
    let display: BTreeMap<String, String> = recovery::contents(engine, id)?.changes.into_iter().map(|c| (c.path, c.display_path)).collect();
    let conflicts = recovery::check(engine, id, None, progress, cancel)?;
    let mut items = Vec::new();
    let mut sources = BTreeMap::new();
    let mut seen = BTreeSet::new();
    for c in conflicts {
        if !matches!(c.problem, ConflictKind::ChangedSinceImport | ConflictKind::RemovedSinceImport) || !seen.insert(c.path.clone()) {
            continue;
        }
        let source = expected.get(&c.path).and_then(|sha| by_sha.get(sha.as_str()).map(|p| (archive.file_path(p), sha.clone())));
        let size = source.as_ref().and_then(|(p, _)| std::fs::metadata(p).ok()).map(|m| m.len()).unwrap_or(0);
        if let Some(s) = &source {
            sources.insert(c.path.clone(), s.clone());
        }
        items.push(ImportRepairItem {
            display_path: display.get(&c.path).cloned().unwrap_or_else(|| c.path.clone()),
            path: c.path,
            problem: c.problem,
            repairable: source.is_some(),
            size,
        });
    }
    let total_bytes: u64 = expected.keys().filter_map(|p| std::fs::metadata(p).ok()).map(|m| m.len()).sum();
    let redo_bytes: u64 = items.iter().map(|i| i.size).sum();
    let store = speed::SpeedStore::load(&engine.paths);
    let target = expected.keys().next().map(PathBuf::from).unwrap_or_else(|| engine.locations.docs.clone());
    let redo = speed::estimate_import(
        &store,
        &archive.package,
        &[(target.as_path(), redo_bytes)],
        items.len() as u64,
        speed::Originals { bytes: redo_bytes, other_drive: 0 },
        &engine.paths.restore_points(),
        None,
        true,
    );
    let verify = speed::estimate_verify(&store, &target, total_bytes, expected.len() as u64).secs;
    let bad = items.iter().filter(|i| i.repairable).count();
    let check = ImportRepairCheck {
        restore_point: id.to_string(),
        checked: expected.len(),
        total_bytes,
        suggestion: if items.iter().any(|i| !i.repairable) && bad == 0 {
            Suggestion::FullRetry
        } else {
            suggest(items.len(), redo_bytes, total_bytes)
        },
        items,
        // Check everything, put back the changed files, check everything again.
        repair_estimate: ordered(
            &redo,
            vec![(Phase::Verifying, verify), (Phase::Applying, step_secs(&redo, Phase::Applying)), (Phase::Verifying, verify)],
        ),
    };
    Ok((check, sources))
}

/// Checks every file an import wrote against what it wrote. Read-only. Run it
/// after quitting ProPresenter (it may save over files when it quits).
pub fn check_import(
    engine: &Engine,
    archive: &ValidatedArchive,
    id: &str,
    progress: &Progress,
    cancel: &Cancel,
) -> Result<ImportRepairCheck> {
    Ok(import_diff(engine, archive, id, progress, cancel)?.0)
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportRepairResult {
    /// The repair's own restore point (undo it to undo just the repair).
    pub restore_point: RestorePointInfo,
    pub repaired: usize,
    /// Files that couldn't be repaired from the archive (use Undo for these).
    pub not_repairable: Vec<String>,
    /// Imported files verified afterwards.
    pub verified: usize,
    pub log: PathBuf,
    pub guard: GuardReport,
}

/// Puts the archive's copy back for each imported file that changed, inside
/// a new restore point, then checks every file the import wrote. If anything
/// still doesn't match, the repair undoes itself.
pub fn repair_import(
    engine: &Engine,
    archive: &ValidatedArchive,
    id: &str,
    progress: &Progress,
    cancel: &Cancel,
) -> Result<ImportRepairResult> {
    let log = engine.log("import-repair");
    let r = (|| {
        engine.preconditions()?;
        let _lock = RunLock::acquire(&engine.paths.lock_file())?;
        let _awake = KeepAwake::start();
        let guard = engine.guard(TaskKind::Import, cancel, &log);
        let (check, sources) = import_diff(engine, archive, id, progress, cancel)?;
        progress.set_plan(check.repair_estimate.plan());
        let target_dir = restore::dir_for(&engine.paths.restore_points(), id)?;
        let target = RestorePoint::open(&target_dir)?;
        let mut rp = RestorePoint::create(
            &engine.paths.restore_points(),
            RestoreReason::Import,
            &format!("Repair of: {}", target.info.title),
            &target.info.system_name,
            target.info.source_summary.clone(),
        )?;
        log.info(&format!("Repairing import {id}; restore point {} created", rp.info.id));
        let todo: Vec<(&String, &(PathBuf, String))> = sources.iter().collect();
        // The archive's copies, and what's there now (saved first).
        let size = |p: &Path| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
        let bytes: u64 = todo.iter().map(|(dest, (from, _))| size(from) + size(Path::new(dest.as_str()))).sum();
        progress.begin(Phase::Applying, todo.len() as u64, bytes);
        let applied = (|| -> Result<()> {
            let mut w = ChangeWriter::new(&mut rp, &log, Some(progress));
            // A database goes back with its side files, as one: whichever of
            // them changed, all of what the import wrote is put in again.
            let wrote = written(&target)?;
            let mut done: BTreeSet<PathBuf> = BTreeSet::new();
            for (dest, (source, sha)) in &todo {
                cancel.check()?;
                let dest = PathBuf::from(dest);
                progress.set_item(&dest.to_string_lossy());
                let main = restore::database_main(&dest);
                let members: Vec<(PathBuf, PathBuf, String)> = std::iter::once(main.clone())
                    .chain(restore::DATABASE_SIDES.iter().map(|s| restore::with_suffix(&main, s)))
                    .filter_map(|p| {
                        let sha = wrote.get(p.to_string_lossy().as_ref())?;
                        Some((archive_copy(archive, sha)?, p, sha.clone()))
                    })
                    .collect();
                let has_main = members.iter().any(|(_, p, _)| *p == main);
                if has_main && (members.len() > 1 || !restore::database_sides(&main).is_empty()) {
                    if done.insert(main.clone()) {
                        let incoming: Vec<restore::Incoming> = members
                            .iter()
                            .map(|(from, to, sha)| restore::Incoming { source: from, destination: to, sha, take: false })
                            .collect();
                        w.replace_set(&main, &incoming, &BTreeSet::new(), progress, cancel)?;
                        log.info(&format!("Put back {} and its side files from the archive", main.display()));
                    }
                    progress.advance(1, &dest.to_string_lossy());
                    continue;
                }
                if file_kind(&dest) != FileKind::Missing {
                    w.displace(&dest, Op::Replaced, cancel)?;
                } else {
                    w.ensure_parents(&dest, true, cancel)?;
                    w.record_added(&dest, sha)?;
                }
                w.place(source, &dest, Some(sha), progress, cancel)?;
                w.record_wrote(&dest, sha)?;
                log.info(&format!("Put back {} from the archive", dest.display()));
                progress.advance(1, &dest.to_string_lossy());
            }
            Ok(())
        })();
        progress.finish_phase();
        // Full integrity: every file the import wrote, not just the repaired ones.
        let verified = applied.and_then(|_| recovery::check(engine, id, None, progress, cancel)).and_then(|after| {
            let still_bad: Vec<String> = after
                .iter()
                .filter(|c| matches!(c.problem, ConflictKind::ChangedSinceImport | ConflictKind::RemovedSinceImport))
                .filter(|c| sources.contains_key(&c.path))
                .map(|c| c.path.clone())
                .collect();
            if still_bad.is_empty() {
                Ok(())
            } else {
                Err(RoadieError::ChecksumMismatch(still_bad))
            }
        });
        if let Err(e) = verified {
            log.error(&format!("Repair didn't verify ({e}); undoing the repair."));
            let dir = rp.dir.clone();
            let rp_title = rp.info.title.clone();
            rp.close()?;
            drop(rp);
            let title = rp_title;
            // Always finish putting things back, even after Cancel.
            return Err(match restore::revert_locked(engine, &dir, RestoreReason::Rollback, None, &log, progress, &Cancel::new()) {
                Ok(_) => e.after_rollback(),
                Err(rb) => RoadieError::Io(format!(
                    "The repair failed ({e}) and couldn't be fully undone ({rb}). Open Restore Points and undo “{title}”. Nothing has been deleted."
                )),
            });
        }
        rp.set_status(RestoreStatus::Committed, None)?;
        let logs = rp.logs_dir();
        let _ = std::fs::create_dir_all(&logs);
        let _ = std::fs::copy(log.path(), logs.join("repair.log"));
        rp.close()?;
        let not_repairable: Vec<String> = check.items.iter().filter(|i| !i.repairable).map(|i| i.display_path.clone()).collect();
        Ok(ImportRepairResult {
            restore_point: rp.info.clone(),
            repaired: todo.len(),
            not_repairable,
            verified: check.checked,
            log: log.path().to_path_buf(),
            guard: guard.map(|g| g.report()).unwrap_or_default(),
        })
    })();
    if let Err(e) = &r {
        log.error(&format!("Repair failed: {e}"));
    }
    r
}
