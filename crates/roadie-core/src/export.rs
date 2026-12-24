// =============================================================================
// File        : export.rs
// Project     : Roadie for ProPresenter (https://github.com/id10tmau5/roadie-pp)
// Description : Creates a .roadie archive from the chosen items (and any
//               outside files the user included). Order of work:
//                 1. Preflight: resolve every file, check the destination,
//                    and check free space on every drive involved, before
//                    anything is written.
//                 2. Free space is checked again right before writing.
//                 3. Files are copied into a hidden ".partial" folder while
//                    being hashed, the manifest/checksums/seal/provenance
//                    are written, everything is re-read and verified, and
//                    only then is the folder renamed into place.
//                 4. Optionally a single-file .zip copy (+ .sha256) is made.
//               A failed or cancelled export leaves nothing behind. The same
//               writer rebuilds an archive during a repair (see repair.rs):
//               unchanged files are linked from the old archive, and the
//               result is swapped in only after it verifies.
// Author      : Rocky Cooper (id10tmau5)
// Version     : 1.0.0
// Created     : 2026-12-21
// License     : MIT
// =============================================================================

use crate::advisories::{self, Advisory, Severity};
use crate::archive::{self, ArchiveKind, ChecksumList, Manifest, ManifestItem, Seal};
use crate::engine::Engine;
use crate::error::{bytes, Result, RoadieError};
use crate::external::{self, ExternalReference};
use crate::fleet::ShowExtras;
use crate::guard::{GuardReport, TaskKind};
use crate::model::{AppPaths, ItemCategory, ItemKey, Locations, Platform, Root};
use crate::paths::{self, file_kind, FileKind};
use crate::scan;
use crate::settings::TransferMode;
use crate::space::{self, SpaceNeed, SpaceReport};
use crate::speed;
use crate::support::{self, Cancel, KeepAwake, Phase, Progress, RunLock, RunLog};
use crate::system::{self, DestinationInfo};
use crate::unfinished::Unfinished;
use crate::util;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct ExportRequest {
    pub selection: Vec<ItemKey>,
    pub destination: PathBuf,
    pub package_name: Option<String>,
    pub mode: TransferMode,
    pub notes: Option<String>,
    pub also_zip: bool,
    pub dry_run: bool,
    /// Every outside reference found; those with `included` are copied.
    pub external_references: Vec<ExternalReference>,
    pub extras: Option<ShowExtras>,
    /// What the archive is for (a hint for the other computer).
    pub purpose: Option<archive::Purpose>,
}

impl ExportRequest {
    pub fn new(selection: Vec<ItemKey>, destination: PathBuf) -> Self {
        ExportRequest {
            selection,
            destination,
            package_name: None,
            mode: TransferMode::Advanced,
            notes: None,
            also_zip: false,
            dry_run: false,
            external_references: vec![],
            extras: None,
            purpose: None,
        }
    }
}

/// One file to write into a package.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PackageFile {
    pub source: PathBuf,
    /// Path below payload/ ("docs/Themes/Lower Third.pro").
    pub payload_path: String,
    pub size: u64,
    /// When it was last changed, to notice edits made while copying.
    pub modified: Option<i64>,
    /// Repairs only: this file is unchanged, so take it from the existing
    /// archive (path there, and its checksum) instead of the source.
    #[serde(skip)]
    pub reuse: Option<(PathBuf, String)>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportPreflight {
    pub items: Vec<ManifestItem>,
    /// Not sent to the window: with a big show it's a very long list.
    #[serde(skip)]
    pub files: Vec<PackageFile>,
    pub total_files: usize,
    pub skipped: Vec<String>,
    /// Left out on purpose (cloud workspaces, thumbnails, private settings).
    #[serde(skip)]
    pub left_out: Vec<String>,
    pub destination: DestinationInfo,
    pub package_name: String,
    pub advisories: Vec<Advisory>,
    pub space: SpaceReport,
    #[serde(skip)]
    pub needs: Vec<SpaceNeed>,
    /// Whether a .zip copy will be made: asked for, and it fits the drive.
    pub also_zip: bool,
    pub total_bytes: u64,
    pub largest_file: u64,
    /// How long the export should take (writing only; scans are done).
    pub estimate: speed::Estimate,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportResult {
    pub package: Option<PathBuf>,
    pub zip: Option<PathBuf>,
    /// Why there's no .zip copy, when one was asked for. The archive itself
    /// is complete.
    pub zip_problem: Option<String>,
    pub manifest: Option<Manifest>,
    pub preflight: ExportPreflight,
    pub log: PathBuf,
    pub dry_run: bool,
    /// ProPresenter launches during the export.
    pub guard: GuardReport,
    /// Source files that changed while they were being copied.
    pub changed_during: Vec<String>,
}

/// Last-modified time in nanoseconds (finest the file system offers), so an
/// edit within the same second as the copy is still noticed.
pub(crate) fn mtime(p: &Path) -> Option<i64> {
    let t = std::fs::symlink_metadata(p).and_then(|m| m.modified()).ok()?;
    t.duration_since(std::time::UNIX_EPOCH).ok().map(|d| d.as_nanos().min(i64::MAX as u128) as i64)
}

/// "Roadie_<computer>_<date>" (UTC).
pub fn default_name(computer: &str) -> String {
    format!("Roadie_{}_{}", util::sanitized_file_name(computer), util::stamp(util::unix_now()))
}

/// folder/base.ext, or "base 2.ext", "base 3.ext" ... if taken (also by a
/// checksum file someone has there).
pub fn unique_path(folder: &Path, base: &str, ext: &str) -> PathBuf {
    let mut candidate = folder.join(format!("{base}.{ext}"));
    let mut n = 2;
    while file_kind(&candidate) != FileKind::Missing || file_kind(&sum_file(&candidate)) != FileKind::Missing {
        candidate = folder.join(format!("{base} {n}.{ext}"));
        n += 1;
    }
    candidate
}

/// Space a write of `total` bytes needs at `dest` (archive + optional zip).
/// On a cloud app's own drive, the files wait on the system drive until
/// they're uploaded, and the drive's own figure means nothing.
pub fn space_needs(dest: &Path, total: u64, also_zip: bool) -> Vec<SpaceNeed> {
    let local = crate::cloud::place_of(dest).filter(|c| c.virtual_drive).and_then(|_| dirs::home_dir());
    let dest = local.as_deref().unwrap_or(dest);
    let mut v = vec![SpaceNeed::new("Export archive", dest, total)];
    if also_zip {
        v.push(SpaceNeed::new("Zip copy of the archive", dest, total));
    }
    v
}

/// A copy of a macOS preferences domain (current values, via `defaults
/// export`) with passwords, this computer's identity and its own settings
/// removed, in Roadie's Work folder. None means it couldn't be made safely:
/// the preferences are left out rather than copied as they are, and
/// nothing is left behind.
pub(crate) fn export_preferences(file_name: &str, work: &Path) -> Option<PathBuf> {
    if Platform::current() != Platform::Macos {
        return None;
    }
    let domain = file_name.trim_end_matches(".plist");
    let dir = work.join(format!("{PREFS_COPY_PREFIX}{}", util::new_id()));
    let out = dir.join(file_name);
    let ok = std::fs::create_dir_all(&dir).is_ok()
        && support::run_tool("/usr/bin/defaults", &["export", domain, &out.to_string_lossy()]).is_ok_and(|o| o.status == 0)
        && file_kind(&out) == FileKind::File
        && crate::prefs::strip_file(&out).is_ok();
    if !ok {
        let _ = std::fs::remove_dir_all(&dir);
    }
    ok.then_some(out)
}

const PREFS_COPY_PREFIX: &str = "prefs-";

/// Removes temporary preference copies from the Work folder. Runs before
/// and after every export, and when Roadie starts.
pub fn clean_preference_copies(work: &Path) {
    for e in std::fs::read_dir(work).into_iter().flatten().flatten() {
        if e.file_name().to_string_lossy().starts_with(PREFS_COPY_PREFIX) && e.file_type().is_ok_and(|t| t.is_dir()) {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

/// Archives and backups never go inside ProPresenter's or Roadie's own
/// folders, however the path is written ("..", links, short names).
pub fn check_destination(engine: &Engine, dest: &Path) -> Result<()> {
    let own = engine.locations.protected();
    if own.iter().chain(std::iter::once(&engine.paths.root)).any(|p| paths::is_really_inside(dest, p)) {
        return Err(RoadieError::DestinationInsideProPresenter);
    }
    Ok(())
}

/// The checksum file next to a .zip.
pub(crate) fn sum_file(zip: &Path) -> PathBuf {
    PathBuf::from(format!("{}.sha256", zip.display()))
}

/// Everything that can be checked without writing anything.
pub fn preflight(engine: &Engine, req: &ExportRequest, log: &RunLog, cancel: &Cancel) -> Result<ExportPreflight> {
    let loc: &Locations = &engine.locations;
    let selection = ItemKey::normalize(&req.selection);
    let externals: Vec<&ExternalReference> = req.external_references.iter().filter(|r| r.included && r.exists).collect();
    if selection.is_empty() && externals.is_empty() {
        return Err(RoadieError::NothingSelected);
    }
    if let Some(bad) = selection.iter().find(|k| k.root == Root::External) {
        return Err(RoadieError::UnsafePath(format!("{bad} must be chosen through the outside-files list")));
    }

    // Thumbnails chosen on their own stay chosen even when their workspace
    // is chosen too (a walk of the workspace leaves them out).
    let mut selection = selection;
    for k in &req.selection {
        if scan::category_for(k) == ItemCategory::Thumbnails && !selection.contains(k) {
            selection.push(k.clone());
        }
    }
    let mut items: Vec<ManifestItem> = Vec::new();
    // Still in the cloud: they download when they're copied.
    let mut online: BTreeMap<PathBuf, (usize, u64)> = BTreeMap::new();
    let mut online_files: BTreeSet<PathBuf> = BTreeSet::new();
    let mut note_online = |f: &scan::WalkedFile| {
        if f.online_only {
            let o = online.entry(f.path.parent().unwrap_or(&f.path).to_path_buf()).or_default();
            o.0 += 1;
            o.1 += f.size;
            online_files.insert(f.path.clone());
        }
    };
    let mut item_at: std::collections::HashMap<ItemKey, usize> = Default::default();
    let mut files: Vec<PackageFile> = Vec::new();
    let mut skipped = Vec::new();
    let mut left_out: Vec<String> = Vec::new();
    let mut packed: BTreeSet<String> = BTreeSet::new();
    let mut unreadable: Vec<String> = Vec::new();
    for key in &selection {
        cancel.check()?;
        scan::check_library_choice(key, &loc.path_for(key)?)?;
        if scan::is_never_offered(key.root, key.components()[0]) {
            return Err(RoadieError::UnsafePath(format!("{key} is ProPresenter's own program or license data, which Roadie never copies")));
        }
        let path = loc.path_for(key)?;
        if scan::is_cloud_workspace(&path) {
            return Err(RoadieError::Unsupported(format!(
                "{key} is a ProPresenter Cloud workspace. Those sync through ProPresenter Cloud."
            )));
        }
        match file_kind(&path) {
            FileKind::Missing => return Err(RoadieError::ItemMissing(key.to_string())),
            FileKind::Link | FileKind::Other => {
                skipped.push(format!("{key} (link or special file, not followed)"));
                continue;
            }
            _ => {}
        }
        if key.root == Root::Prefs {
            if key.components().len() != 1 || !Locations::is_propresenter_prefs_file(key.name()) {
                return Err(RoadieError::UnsafePath(format!("{key} isn't a ProPresenter preferences file")));
            }
            let Some(source) = export_preferences(key.name(), &engine.paths.work()) else {
                left_out.push(format!("{key} (couldn't remove passwords and this computer's identity safely)"));
                continue;
            };
            let size = std::fs::metadata(&source).map(|m| m.len()).unwrap_or(0);
            // No date: this is Roadie's own fresh copy, which nobody edits.
            files.push(PackageFile { source, payload_path: key.to_string(), size, modified: None, reuse: None });
            items.push(ManifestItem { key: key.clone(), category: ItemCategory::Preferences, bytes: size, file_count: 1 });
            continue;
        }
        if scan::is_cloud_marker(key.name()) && file_kind(&path) == FileKind::File {
            left_out.push(format!("{key} (ProPresenter Cloud marker)"));
            continue;
        }
        let w = scan::walk(&path);
        unreadable.extend(w.unreadable);
        skipped.extend(w.skipped.iter().map(|s| format!("{key}: {s}")));
        // Thumbnails chosen on their own aren't left out.
        let chosen_too = |s: &str| selection.iter().any(|k| *k != *key && s.starts_with(&format!("{k} (")));
        left_out.extend(w.left_out.iter().map(|s| format!("{key}/{s}")).filter(|s| !chosen_too(s)));
        let category = scan::category_for(key);
        let (mut b, mut n) = (0u64, 0u64);
        for f in &w.files {
            let payload = if f.relative.is_empty() { key.to_string() } else { format!("{key}/{}", f.relative) };
            paths::validate_relative(&payload)?;
            let file_name = payload.rsplit('/').next().unwrap_or_default();
            if key.root == Root::Support && crate::prefs::is_windows_private_file(file_name) {
                left_out.push(format!("{payload} (may hold sign-ins, network passwords or this computer's screen setup)"));
                continue;
            }
            // Never pack a file twice, however the choices overlap.
            if !packed.insert(payload.clone()) {
                continue;
            }
            b += f.size;
            n += 1;
            note_online(f);
            files.push(PackageFile { source: f.path.clone(), payload_path: payload, size: f.size, modified: mtime(&f.path), reuse: None });
        }
        if n == 0 && category == ItemCategory::Preferences {
            continue;
        }
        // Thumbnails chosen along with their workspace travel inside the
        // workspace's item (archive items never overlap).
        if let Some(at) = key.containing().filter(|k| k != key).find_map(|k| item_at.get(&k).copied()) {
            items[at].bytes += b;
            items[at].file_count += n;
            continue;
        }
        item_at.insert(key.clone(), items.len());
        items.push(ManifestItem { key: key.clone(), category, bytes: b, file_count: n });
    }

    // Outside files, grouped by location ("external/movies").
    let mut groups: BTreeMap<String, (u64, u64)> = BTreeMap::new();
    let mut taken: BTreeSet<String> = files.iter().map(|f| f.payload_path.clone()).collect();
    for r in externals {
        cancel.check()?;
        let Some(key) = r.key() else {
            skipped.push(format!("{} (unsupported path)", r.original_path));
            continue;
        };
        let w = scan::walk(Path::new(&r.original_path));
        unreadable.extend(w.unreadable);
        skipped.extend(w.skipped.iter().map(|s| format!("{}: {s}", r.original_path)));
        for f in &w.files {
            let payload = if f.relative.is_empty() { key.to_string() } else { format!("{key}/{}", f.relative) };
            if paths::validate_relative(&payload).is_err() || !taken.insert(payload.clone()) {
                continue;
            }
            note_online(f);
            files.push(PackageFile { source: f.path.clone(), payload_path: payload, size: f.size, modified: mtime(&f.path), reuse: None });
            let g = groups.entry(r.group_key()).or_default();
            g.0 += f.size;
            g.1 += 1;
        }
    }
    for (group, (b, n)) in groups {
        items.push(ManifestItem { key: ItemKey::parse(&group)?, category: ItemCategory::External, bytes: b, file_count: n });
    }
    if !unreadable.is_empty() {
        return Err(RoadieError::Io(format!(
            "Couldn't open {}. Exporting now would leave them out without anyone noticing, so nothing was exported. Check their permissions (or leave them out of the selection), then try again.",
            crate::error::short_list(&unreadable)
        )));
    }
    if files.is_empty() {
        return Err(RoadieError::ArchiveInvalid("The selected items contain no files.".into()));
    }
    // Two names that differ only in how an accent is stored would collide
    // on a Mac, and on many USB sticks.
    let mut forms: BTreeMap<String, &str> = BTreeMap::new();
    for f in &files {
        if let Some(twin) = forms.insert(paths::nfc(&f.payload_path), &f.payload_path) {
            return Err(RoadieError::Unsupported(format!(
                "Two files have names that look the same (their accents are stored differently): {twin} and {}. Rename one, then try again.",
                f.payload_path
            )));
        }
    }

    // Destination
    let dest = &req.destination;
    if file_kind(dest) != FileKind::Dir {
        return Err(RoadieError::DestinationNotWritable(dest.display().to_string()));
    }
    check_destination(engine, dest)?;
    let info = system::destination_info(dest);
    let total: u64 = files.iter().map(|f| f.size).sum();
    let largest = files.iter().map(|f| f.size).max().unwrap_or(0);

    // Free space on every drive involved, before anything is written.
    // A .zip that could pass the drive's limit for one file isn't started.
    let zip_fits = info.max_file_bytes.is_none_or(|limit| zip_size_limit(total, files.len()) <= limit);
    let also_zip = req.also_zip && zip_fits;
    let mut needs = space_needs(dest, total, also_zip);
    needs.extend(online.iter().map(|(folder, (_, b))| SpaceNeed::new("Downloading files from the cloud", folder, *b)));
    let space = space::check(&needs);

    let mut adv = advisories::destination(&info, largest);
    if req.also_zip && !zip_fits {
        adv.push(advisories::no_room_for_zip(total));
    }
    if let Some(e) = space.error() {
        adv.push(Advisory::new("destination.space", Severity::Blocker, "Not enough free space", e.to_string(), false));
    }
    adv.extend(advisories::downloads_first(online.values().map(|o| o.0).sum(), online.values().map(|o| o.1).sum()));
    let cats: BTreeSet<ItemCategory> = items.iter().map(|i| i.category).collect();
    adv.extend(advisories::categories(&cats, false));
    adv.extend(advisories::macro_targets(&cats, &scan::present_categories(loc), false));
    if Platform::current() != Platform::Windows {
        let problems = advisories::windows_name_problems(files.iter().map(|f| f.payload_path.as_str()));
        adv.extend(advisories::windows_names_on_export(&problems));
    }
    let programs: Vec<String> = files
        .iter()
        .filter(|f| f.payload_path.starts_with("external/"))
        .filter(|f| {
            if online_files.contains(&f.source) {
                crate::validate::named_like_program(&f.source)
            } else {
                crate::validate::looks_like_program(&f.source)
            }
        })
        .map(|f| f.payload_path.clone())
        .collect();
    adv.extend(advisories::program_files(&programs));
    if !left_out.is_empty() {
        adv.push(Advisory::new(
            "export.leftOut",
            Severity::Info,
            format!("{} left out on purpose", left_out.len()),
            format!(
                "Cloud workspaces sync through ProPresenter Cloud, thumbnail previews are only copied when chosen on their own, and passwords and this computer's own settings stay here: {}",
                crate::error::short_list(&left_out)
            ),
            false,
        ));
    }
    if !skipped.is_empty() {
        adv.push(Advisory::new(
            "export.skipped",
            Severity::Caution,
            format!("{} will be skipped", skipped.len()),
            format!("Links, special files and unsupported names are never copied: {}", crate::error::short_list(&skipped)),
            false,
        ));
    }
    if req.dry_run {
        adv.push(advisories::dry_run());
    }
    // Time estimate: a quick speed test for drives not seen before (skipped
    // on a dry run, which writes nothing), then history.
    let mut by_drive: BTreeMap<PathBuf, u64> = BTreeMap::new();
    let mut probe: BTreeMap<String, PathBuf> = BTreeMap::new();
    for f in &files {
        let parent = f.source.parent().unwrap_or(Path::new("/")).to_path_buf();
        let title = crate::platform::drive_title(&parent);
        let rep = probe.entry(title).or_insert(parent).clone();
        *by_drive.entry(rep).or_default() += f.size;
    }
    let reads: Vec<&Path> = by_drive.keys().map(|p| p.as_path()).collect();
    let store =
        if req.dry_run { speed::SpeedStore::load(&engine.paths) } else { speed::ensure_measured(&engine.paths, &reads, &[dest.as_path()]) };
    let sources: Vec<(&Path, u64)> = by_drive.iter().map(|(p, b)| (p.as_path(), *b)).collect();
    let estimate =
        speed::estimate_export(&store, &sources, files.len() as u64, Some(dest), also_zip, engine.settings.engine.verify_after_write);
    let package_name =
        util::sanitized_file_name(&req.package_name.clone().unwrap_or_else(|| default_name(&engine.snapshot().computer_name)));
    log.info(&format!("Preflight: {} items, {} files, {} -> {}", items.len(), files.len(), bytes(total), dest.display()));
    Ok(ExportPreflight {
        items,
        total_files: files.len(),
        files,
        skipped,
        left_out,
        destination: info,
        package_name,
        advisories: adv,
        space,
        needs,
        also_zip,
        total_bytes: total,
        largest_file: largest,
        estimate,
    })
}

/// The most a .zip of `files` files with `bytes` bytes can take.
fn zip_size_limit(bytes: u64, files: usize) -> u64 {
    // Names and records; compressing never adds more than a few per mille.
    bytes + bytes / 1000 + files as u64 * 1024 + (1 << 20)
}

/// Runs the export.
pub fn run(engine: &Engine, req: &ExportRequest, progress: &Progress, cancel: &Cancel) -> Result<ExportResult> {
    let log = engine.log(if req.dry_run { "export-dryrun" } else { "export" });
    clean_preference_copies(&engine.paths.work());
    let result = run_inner(engine, req, &log, progress, cancel);
    clean_preference_copies(&engine.paths.work());
    match &result {
        Ok(r) if r.dry_run => log.info("Dry run complete. Nothing was written."),
        Ok(r) => log.info(&format!("Export complete: {}", r.package.as_deref().unwrap_or(Path::new("")).display())),
        Err(e) => log.error(&format!("Export failed: {e}")),
    }
    result
}

fn run_inner(engine: &Engine, req: &ExportRequest, log: &RunLog, progress: &Progress, cancel: &Cancel) -> Result<ExportResult> {
    engine.preconditions()?;
    let _lock = RunLock::acquire(&engine.paths.lock_file())?;
    let _awake = KeepAwake::start();
    if !req.dry_run {
        crate::unfinished::clean(&engine.paths);
    }

    progress.begin(Phase::Preflight, 0, 0);
    let pf = preflight(engine, req, log, cancel)?;
    if let Some(b) = advisories::blocker(&pf.advisories) {
        return Err(match pf.space.error() {
            Some(e) => e,
            None => RoadieError::Unsupported(format!("{}. {}", b.title, b.detail)),
        });
    }
    for a in &pf.advisories {
        log.info(&format!("Advisory [{}] {}", a.severity.title(), a.title));
    }
    progress.finish_phase();

    if req.dry_run {
        for f in &pf.files {
            log.info(&format!("[dry run] would export {}", f.payload_path));
        }
        return Ok(ExportResult {
            package: None,
            zip: None,
            zip_problem: None,
            manifest: None,
            preflight: pf,
            log: log.path().to_path_buf(),
            dry_run: true,
            guard: GuardReport::default(),
            changed_during: vec![],
        });
    }

    // Check again right before writing, in case space shrank meanwhile.
    space::require(&pf.needs)?;
    progress.set_plan(pf.estimate.plan());
    let guard = engine.guard(TaskKind::Export, cancel, log);

    let external = if req.external_references.is_empty() { None } else { Some(req.external_references.clone()) };
    let opts = PackageOptions {
        kind: ArchiveKind::Export,
        name: &pf.package_name,
        folder: &req.destination,
        mode: mode_name(req.mode),
        notes: req.notes.clone(),
        external,
        extras: req.extras.clone(),
        purpose: req.purpose,
        repaired_from: None,
    };
    let (package, manifest) = write_package(engine, &pf.files, &pf.items, &pf.skipped, &opts, log, progress, cancel)?;

    if let Some(first) = pf.files.first() {
        speed::learn_export(&engine.paths, &first.source, &req.destination, &progress.stats(), pf.files.len() as u64);
    }
    // From here on the archive is done: a problem with the .zip copy is
    // reported, not treated as a failed export.
    let mut zip_problem = (req.also_zip && !pf.also_zip).then(|| "it could be larger than 4 GB, which this drive can't hold".to_string());
    let mut zip = None;
    if pf.also_zip {
        match zip_package(&engine.paths, &package, &req.destination, &pf.package_name, progress, cancel) {
            Ok(z) => {
                log.info(&format!("Zip copy: {}", z.display()));
                zip = Some(z);
            }
            Err(e) => {
                log.warn(&format!("No .zip copy: {e}"));
                zip_problem = Some(if e == RoadieError::Cancelled { "you cancelled it".into() } else { e.to_string() });
            }
        }
        progress.finish_phase();
    }
    // Anything edited while it was being copied may be half old, half new.
    let changed_during: Vec<String> = pf
        .files
        .iter()
        .filter(|f| f.modified.is_some())
        .filter(|f| std::fs::metadata(&f.source).map(|m| m.len()).ok() != Some(f.size) || mtime(&f.source) != f.modified)
        .map(|f| f.payload_path.clone())
        .collect();
    if !changed_during.is_empty() {
        log.warn(&format!("Changed while being copied (check and repair recommended): {}", changed_during.join(", ")));
    }
    let guard = guard.map(|g| g.report()).unwrap_or_default();
    Ok(ExportResult {
        package: Some(package),
        zip,
        zip_problem,
        manifest: Some(manifest),
        preflight: pf,
        log: log.path().to_path_buf(),
        dry_run: false,
        guard,
        changed_during,
    })
}

pub fn mode_name(m: TransferMode) -> String {
    match m {
        TransferMode::Basic => "basic",
        TransferMode::Advanced => "advanced",
        TransferMode::Everything => "everything",
    }
    .into()
}

pub struct PackageOptions<'a> {
    pub kind: ArchiveKind,
    pub name: &'a str,
    pub folder: &'a Path,
    pub mode: String,
    pub notes: Option<String>,
    pub external: Option<Vec<ExternalReference>>,
    pub extras: Option<ShowExtras>,
    pub purpose: Option<archive::Purpose>,
    /// Repairs only: the checksum of the old archive's seal.
    pub repaired_from: Option<String>,
}

/// Writes a complete, verified package (exports and pre-import backups).
#[allow(clippy::too_many_arguments)]
pub fn write_package(
    engine: &Engine,
    files: &[PackageFile],
    items: &[ManifestItem],
    skipped: &[String],
    o: &PackageOptions,
    log: &RunLog,
    progress: &Progress,
    cancel: &Cancel,
) -> Result<(PathBuf, Manifest)> {
    let final_path = unique_path(o.folder, o.name, archive::EXTENSION);
    let (built, manifest) = build_package(engine, files, items, skipped, o, &final_path, log, progress, cancel)?;
    match built.finish(&final_path) {
        Ok(()) => Ok((final_path, manifest)),
        Err(failed) => {
            let (built, e) = *failed;
            // It's complete and verified; only its name isn't final.
            let there = built.path().display().to_string();
            built.keep();
            Err(RoadieError::Io(format!(
                "The archive is complete and verified, but it couldn't be given its final name ({e}). It's here: \"{there}\". Rename it to \"{}\" to use it.",
                final_path.file_name().unwrap_or_default().to_string_lossy()
            )))
        }
    }
}

/// The first half: everything written and verified beside `final_path`,
/// under a temporary name.
#[allow(clippy::too_many_arguments)]
pub(crate) fn build_package(
    engine: &Engine,
    files: &[PackageFile],
    items: &[ManifestItem],
    skipped: &[String],
    o: &PackageOptions,
    final_path: &Path,
    log: &RunLog,
    progress: &Progress,
    cancel: &Cancel,
) -> Result<(Unfinished, Manifest)> {
    let final_name = final_path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let unfinished = Unfinished::begin(&engine.paths, o.folder.join(format!(".{final_name}.partial-{}", &util::new_id()[..8])))?;
    let partial = unfinished.path().to_path_buf();
    std::fs::create_dir(&partial).map_err(|e| RoadieError::DestinationNotWritable(format!("{} ({e})", o.folder.display())))?;
    let result = (|| -> Result<Manifest> {
        let payload = partial.join(archive::PAYLOAD);
        let total: u64 = files.iter().map(|f| f.size).sum();
        progress.begin(Phase::Copying, files.len() as u64, total);
        let mut sums = BTreeMap::new();
        for f in files {
            cancel.check()?;
            // A new folder, and preflight refused names that clash.
            let dest = paths::safe_destination_with(&payload, &f.payload_path, None)?;
            if let Some(parent) = dest.parent() {
                std::fs::create_dir_all(parent).map_err(RoadieError::from)?;
            }
            progress.set_item(&f.payload_path);
            let digest = match &f.reuse {
                // Unchanged: a hard link to the old archive's copy (instant), or a
                // plain copy where the drive can't link. Both are re-verified below.
                Some((old, sha)) => {
                    if std::fs::hard_link(old, &dest).is_ok() {
                        progress.add_bytes(f.size);
                        sha.clone()
                    } else {
                        support::copy_hashing(old, &dest, progress, cancel)?.0
                    }
                }
                None => support::copy_hashing(&f.source, &dest, progress, cancel)?.0,
            };
            sums.insert(format!("{}/{}", archive::PAYLOAD, f.payload_path), digest);
            progress.advance(1, &f.payload_path);
        }
        progress.finish_phase();

        progress.begin(Phase::Finalizing, 0, 0);
        let checksum_text = ChecksumList { entries: sums.clone() }.render();
        util::write_atomic(&partial.join(archive::CHECKSUMS), checksum_text.as_bytes())?;
        let mut source = engine.snapshot().clone();
        if !engine.settings.engine.include_hardware_id {
            source.hardware_id.clear();
        }
        if !engine.settings.engine.include_font_inventory {
            source.font_families.clear();
        }
        let mut sorted_items = items.to_vec();
        sorted_items.sort_by(|a, b| a.key.cmp(&b.key));
        let manifest = Manifest {
            format_version: archive::FORMAT_VERSION,
            kind: o.kind,
            id: util::new_id(),
            created_at: util::now_rfc3339(),
            tool_name: crate::NAME.into(),
            tool_version: crate::VERSION.into(),
            mode: o.mode.clone(),
            notes: o.notes.clone(),
            source,
            items: sorted_items,
            total_bytes: total,
            total_files: files.len() as u64,
            skipped: skipped.to_vec(),
            external_references: o.external.clone(),
            extras: o.extras.clone(),
            purpose: o.purpose,
            repaired_from: o.repaired_from.clone(),
        };
        let manifest_data = serde_json::to_vec_pretty(&manifest)?;
        util::write_atomic(&partial.join(archive::MANIFEST), &manifest_data)?;
        let seal = Seal {
            format_version: archive::FORMAT_VERSION,
            manifest_sha256: support::sha256_bytes(&manifest_data),
            checksums_sha256: support::sha256_bytes(checksum_text.as_bytes()),
            created_at: manifest.created_at.clone(),
        };
        util::write_atomic(&partial.join(archive::SEAL), &serde_json::to_vec_pretty(&seal)?)?;
        util::write_atomic(&partial.join(archive::PROVENANCE), archive::provenance(&manifest).as_bytes())?;
        if let Some(ext) = o.external.as_ref().filter(|e| !e.is_empty()) {
            util::write_atomic(&partial.join(archive::EXTERNAL_REPORT), external::report(ext).as_bytes())?;
        }
        if let Some(hw) = o.extras.as_ref().and_then(|x| x.hardware.as_ref()) {
            util::write_atomic(&partial.join(archive::HARDWARE_REPORT), hw.render().as_bytes())?;
        }
        progress.finish_phase();

        if engine.settings.engine.verify_after_write {
            progress.begin(Phase::Verifying, sums.len() as u64, total);
            let mut bad = Vec::new();
            for (path, expected) in &sums {
                cancel.check()?;
                let full = paths::join_rel(&partial, path);
                progress.set_item(path);
                if &support::sha256_file_progress(&full, progress, cancel)? != expected {
                    bad.push(path.clone());
                }
                progress.advance(1, path);
            }
            if !bad.is_empty() {
                return Err(RoadieError::ChecksumMismatch(bad));
            }
            progress.finish_phase();
            log.info(&format!("Verified {} files after writing.", sums.len()));
        }
        log.info(&format!("Wrote {} files ({}) as {final_name}", files.len(), bytes(total)));
        let logs = partial.join(archive::LOGS);
        std::fs::create_dir_all(&logs).map_err(RoadieError::from)?;
        let kind = if o.kind == ArchiveKind::Export { "export" } else { "backup" };
        let _ = std::fs::copy(log.path(), logs.join(format!("{kind}.log")));
        Ok(manifest)
    })();
    result.map(|m| (unfinished, m))
}

/// Single-file .zip copy of a package plus a .sha256 next to it. Media is
/// stored (already compressed); everything else is deflated.
pub fn zip_package(paths: &AppPaths, package: &Path, folder: &Path, base: &str, progress: &Progress, cancel: &Cancel) -> Result<PathBuf> {
    let target = unique_path(folder, base, "zip");
    let top = package.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let (zip, sum) = build_zip(paths, package, &top, &target, progress, cancel)?;
    // The checksum file first: a .zip is never there without it.
    sum.finish(&sum_file(&target)).map_err(|failed| RoadieError::from(failed.1))?;
    if let Err(failed) = zip.finish(&target) {
        let _ = std::fs::remove_file(sum_file(&target));
        return Err(RoadieError::Io(format!("Couldn't finish \"{}\": {}", target.display(), failed.1)));
    }
    Ok(target)
}

/// The first half: the .zip of `package` (as folder `top` inside it) and its
/// checksum file, both complete under temporary names beside `target`.
pub(crate) fn build_zip(
    paths: &AppPaths,
    package: &Path,
    top: &str,
    target: &Path,
    progress: &Progress,
    cancel: &Cancel,
) -> Result<(Unfinished, Unfinished)> {
    let name = target.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let temp = target.with_file_name(format!(".{name}.partial-{}", &util::new_id()[..8]));
    let unfinished = Unfinished::begin(paths, temp.clone())?;
    {
        let file = std::fs::OpenOptions::new().write(true).create_new(true).open(&temp).map_err(RoadieError::from)?;
        let mut zip = zip::ZipWriter::new(std::io::BufWriter::new(file));
        let all = package_files(package)?;
        progress.begin(Phase::Compressing, all.len() as u64, all.iter().map(|f| f.size).sum());
        // In chunks, so big media files move the bar (and can be cancelled) as they go.
        let mut buf = vec![0u8; 1 << 20];
        for f in all {
            cancel.check()?;
            let name = format!("{top}/{}", f.relative);
            let stored = external::skip_extension(&f.path);
            let opts = zip::write::SimpleFileOptions::default()
                .compression_method(if stored { zip::CompressionMethod::Stored } else { zip::CompressionMethod::Deflated })
                .unix_permissions(0o644)
                .large_file(f.size >= u32::MAX as u64);
            zip.start_file(name.as_str(), opts).map_err(|e| RoadieError::Io(format!("zip: {e}")))?;
            let mut src = std::fs::File::open(&f.path).map_err(RoadieError::from)?;
            progress.set_item(&f.relative);
            loop {
                cancel.check()?;
                let n = std::io::Read::read(&mut src, &mut buf).map_err(RoadieError::from)?;
                if n == 0 {
                    break;
                }
                std::io::Write::write_all(&mut zip, &buf[..n]).map_err(RoadieError::from)?;
                progress.add_bytes(n as u64);
            }
            progress.advance(1, &f.relative);
        }
        let mut inner = zip.finish().map_err(|e| RoadieError::Io(format!("zip: {e}")))?;
        inner.flush().map_err(RoadieError::from)?;
        support::flush_file(inner.get_ref()).map_err(RoadieError::from)?;
    }
    let size = std::fs::metadata(&temp).map(|m| m.len()).unwrap_or(0);
    progress.begin(Phase::Finalizing, 1, size);
    progress.set_item("Checksumming the .zip copy");
    let digest = support::sha256_file_progress(&temp, progress, cancel)?;
    progress.advance(1, "Checksumming the .zip copy");
    let sum = Unfinished::begin(paths, sum_file(&temp))?;
    util::write_atomic(sum.path(), format!("{digest}  {name}\n").as_bytes())?;
    Ok((unfinished, sum))
}

/// The .zip copies of `package` in its folder, and whether each is up to
/// date. Told by the seal inside, never by name: other people's .zip files
/// can have the same name.
pub(crate) fn own_zips(package: &Path) -> Vec<(PathBuf, bool)> {
    let limit = 1 << 20;
    let Ok(seal) = std::fs::read(package.join(archive::SEAL)) else { return vec![] };
    let before = util::load_json::<serde_json::Value>(&package.join(archive::MANIFEST), archive::MAX_MANIFEST_BYTES)
        .ok()
        .and_then(|m| m.get("repairedFrom")?.as_str().map(str::to_string));
    let folder = package.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let mut out = Vec::new();
    for e in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let path = e.path();
        let is_zip = path.extension().is_some_and(|x| x.eq_ignore_ascii_case("zip")) && !e.file_name().to_string_lossy().starts_with('.');
        if !is_zip || file_kind(&path) != FileKind::File {
            continue;
        }
        let Some(inside) = std::fs::File::open(&path).ok().and_then(|f| seal_inside(f, limit)) else { continue };
        if inside == seal {
            out.push((path, true));
        } else if before.as_deref() == Some(support::sha256_bytes(&inside).as_str()) {
            out.push((path, false));
        }
    }
    out.sort();
    out
}

/// "<name>.roadie/Seal.json" in a .zip.
fn seal_inside(f: std::fs::File, limit: u64) -> Option<Vec<u8>> {
    let mut zip = zip::ZipArchive::new(f).ok()?;
    let at = (0..zip.len()).find(|i| {
        let name = zip.name_for_index(*i).and_then(|n| n.ok()).map(|n| n.to_string()).unwrap_or_default();
        name.split_once('/').is_some_and(|(top, rest)| rest == archive::SEAL && top.ends_with(&format!(".{}", archive::EXTENSION)))
    })?;
    let mut data = Vec::new();
    std::io::Read::read_to_end(&mut std::io::Read::take(zip.by_index(at).ok()?, limit), &mut data).ok()?;
    Some(data)
}

/// Removes an archive that a newer one replaces, with its .zip copies.
pub fn discard(engine: &Engine, package: &Path) -> Result<()> {
    let _lock = RunLock::acquire(&engine.paths.lock_file())?;
    if package.extension().is_none_or(|x| x != archive::EXTENSION) || crate::validate::read_sealed(package).is_err() {
        return Err(RoadieError::ArchiveInvalid("It isn't an undamaged Roadie archive, so it wasn't removed.".into()));
    }
    let zips = own_zips(package);
    std::fs::remove_dir_all(package).map_err(RoadieError::from)?;
    for (zip, _) in zips {
        remove_zip(&zip);
    }
    Ok(())
}

/// Removes a .zip and its checksum file, if that one is about this .zip.
fn remove_zip(zip: &Path) {
    let name = zip.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let sum = sum_file(zip);
    if is_sum_of(&sum, &name) {
        let _ = std::fs::remove_file(&sum);
    }
    let _ = std::fs::remove_file(zip);
}

/// A checksum file with one line, naming `name`.
pub(crate) fn is_sum_of(sum: &Path, name: &str) -> bool {
    std::fs::metadata(sum).is_ok_and(|m| m.len() < 4096)
        && std::fs::read_to_string(sum).is_ok_and(|t| t.trim_end().split_once("  ").is_some_and(|(h, n)| h.len() == 64 && n == name))
}

/// Every file in a package, including names `scan::walk` ignores, but
/// without files the system added since (.DS_Store and such). Links are
/// refused.
fn package_files(root: &Path) -> Result<Vec<scan::WalkedFile>> {
    fn visit(p: &Path, rel: &str, listed: &BTreeMap<String, String>, out: &mut Vec<scan::WalkedFile>) -> Result<()> {
        match file_kind(p) {
            FileKind::File if !listed.contains_key(rel) && scan::is_system_clutter(p) => {}
            FileKind::File => out.push(scan::WalkedFile {
                path: p.to_path_buf(),
                relative: rel.into(),
                size: std::fs::metadata(p).map(|m| m.len()).unwrap_or(0),
                online_only: false,
            }),
            FileKind::Dir => {
                let mut names: Vec<String> =
                    std::fs::read_dir(p).into_iter().flatten().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
                names.sort();
                for n in names {
                    let r = if rel.is_empty() { n.clone() } else { format!("{rel}/{n}") };
                    visit(&p.join(&n), &r, listed, out)?;
                }
            }
            FileKind::Missing => {}
            _ => return Err(RoadieError::ForbiddenFileType(format!("link in the archive: {rel}"))),
        }
        Ok(())
    }
    let listed = ChecksumList::parse(&std::fs::read_to_string(root.join(archive::CHECKSUMS)).map_err(RoadieError::from)?)?.entries;
    let mut out = Vec::new();
    visit(root, "", &listed, &mut out)?;
    Ok(out)
}
