// =============================================================================
// File        : ui.rs
// Project     : Roadie for ProPresenter (https://github.com/id10tmau5/roadie-pp)
// Description : What the app's window asks for and gets back: the shapes that
//               app/ui-src/api.ts mirrors, and the steps behind them. Shared
//               by the app and by the interface tests, so the tests exercise
//               the code people run.
// Author      : Rocky Cooper (id10tmau5)
// Version     : 1.0.0
// Created     : 2026-12-24
// License     : MIT
// =============================================================================

use crate::advisories::{self, Advisory, VersionComparison};
use crate::archive::{Manifest, Purpose};
use crate::engine::Engine;
use crate::error::{Result, RoadieError};
use crate::export::{self, ExportPreflight, ExportRequest, ExportResult, PackageFile};
use crate::external::{self, ExternalMapper, ExternalOptions, ExternalPlacement, ExternalReference};
use crate::import::{self, ImportPlan, ImportRequest, ImportResult, PlanOptions};
use crate::model::{CatalogItem, ItemCategory, ItemKey, Locations, Platform, Root, Tier};
use crate::restore::{self, RestorePointInfo};
use crate::settings::{ConflictPolicy, ExperimentalFeature, KnownSystem, SystemsStore, ToolSettings, TransferMode};
use crate::settings::{Profile, ProfileStore};
use crate::space::SpaceReport;
use crate::support::{Cancel, Progress, RunLog};
use crate::system::{self, DestinationInfo, SystemSnapshot};
use crate::validate::{self, ValidatedArchive};
use crate::{facts, fleet, fonts, hardware, layout, repair, scan, speed, util};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

// MARK: - App info -----------------------------------------------------------------------

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppInfo {
    name: &'static str,
    version: &'static str,
    homepage: &'static str,
    platform: Platform,
    locations: Locations,
    /// The drive the home folder is on (compare with a place's `drive_id`).
    home_drive: String,
    data_folder: PathBuf,
    logs_folder: PathBuf,
    settings: ToolSettings,
    system: SystemSnapshot,
    interrupted: Vec<RestorePointInfo>,
    experimental: Vec<ExperimentalInfo>,
    categories: Vec<CategoryInfo>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ExperimentalInfo {
    id: &'static str,
    title: &'static str,
    summary: &'static str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CategoryInfo {
    id: &'static str,
    title: &'static str,
    tier: &'static str,
    summary: &'static str,
    import_implication: &'static str,
}

/// Everything the window needs when it opens.
pub fn app_info(e: &Engine) -> AppInfo {
    let system = e.snapshot().clone();
    let _ = SystemsStore::new(&e.paths).record_seen(&system, true);
    AppInfo {
        name: crate::NAME,
        version: crate::VERSION,
        homepage: crate::HOMEPAGE,
        platform: Platform::current(),
        locations: e.locations.clone(),
        home_drive: crate::space::drive_id(&e.locations.home),
        data_folder: e.paths.root.clone(),
        logs_folder: e.paths.logs.clone(),
        settings: e.settings.clone(),
        system,
        interrupted: restore::interrupted(&e.paths.restore_points()),
        experimental: ExperimentalFeature::ALL
            .iter()
            .map(|f| ExperimentalInfo { id: f.as_str(), title: f.title(), summary: f.summary() })
            .collect(),
        categories: ItemCategory::ALL
            .iter()
            .map(|c| CategoryInfo {
                id: c.as_str(),
                title: c.title(),
                tier: match c.tier() {
                    Tier::Content => "content",
                    Tier::Setup => "setup",
                    Tier::Preferences => "preferences",
                },
                summary: c.summary(),
                import_implication: c.import_implication(),
            })
            .collect(),
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Destination {
    title: String,
    /// The export folder chosen in Settings.
    usual: bool,
    info: DestinationInfo,
}

/// Places an archive could go (only looked at, never written to).
pub fn destinations(e: &Engine) -> Vec<Destination> {
    let usual = e.settings.default_export_folder.as_ref().map(PathBuf::from).filter(|p| p.is_dir());
    let found = system::discover_destinations(&e.locations.home).into_iter().filter(|(_, p)| Some(p) != usual.as_ref());
    let listed = usual.clone().map(|p| ("Your usual folder".to_string(), p)).into_iter().chain(found);
    listed.map(|(title, path)| Destination { title, usual: Some(&path) == usual.as_ref(), info: system::place_info(&path) }).collect()
}

/// Free space where imports are written: the drives with ProPresenter's data
/// folder and support folder. Reads only.
pub fn import_rooms(e: &Engine) -> [system::FreeSpace; 2] {
    [&e.locations.docs, &e.locations.support].map(|d| system::free_space(d))
}

/// "About how long would everything take?" for the first export screen.
/// `docs` and `support` are the bytes chosen in each folder.
pub fn rough_export_estimate(e: &Engine, docs: u64, support: u64, files: u64) -> speed::Estimate {
    let sources: Vec<(&Path, u64)> =
        [(e.locations.docs.as_path(), docs), (e.locations.support.as_path(), support)].into_iter().filter(|(_, b)| *b > 0).collect();
    let folders: Vec<&Path> = sources.iter().map(|(p, _)| *p).collect();
    let store = speed::ensure_measured(&e.paths, &folders, &[]);
    speed::estimate_export(&store, &sources, files, None, false, e.settings.engine.verify_after_write)
}

// MARK: - Export --------------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportArgs {
    selection: Vec<String>,
    destination: String,
    package_name: Option<String>,
    notes: Option<String>,
    also_zip: bool,
    dry_run: bool,
    mode: TransferMode,
    external_references: Vec<ExternalReference>,
    /// Experimental font transfer: include these font files.
    font_references: Vec<ExternalReference>,
    /// Guided: what the person said they're trying to do.
    #[serde(default)]
    purpose: Option<Purpose>,
}

fn keys(selection: &[String]) -> Result<Vec<ItemKey>> {
    selection.iter().map(|s| ItemKey::parse(s)).collect()
}

fn export_request(a: ExportArgs) -> Result<ExportRequest> {
    let given = |s: Option<String>| s.filter(|n| !n.trim().is_empty());
    let mut req = ExportRequest::new(keys(&a.selection)?, PathBuf::from(a.destination));
    req.package_name = given(a.package_name);
    req.notes = given(a.notes);
    req.also_zip = a.also_zip;
    req.dry_run = a.dry_run;
    req.mode = a.mode;
    req.purpose = a.purpose;
    req.external_references = a.external_references;
    req.external_references.extend(a.font_references.into_iter().map(|f| ExternalReference { included: true, ..f }));
    Ok(req)
}

pub fn export_preflight(e: &Engine, args: ExportArgs, cancel: &Cancel) -> Result<ExportPreflight> {
    let mut pf = export::preflight(e, &export_request(args)?, &RunLog::null(), cancel)?;
    pf.advisories = advisories::visible(&pf.advisories, &e.settings.suppressed_advisories);
    Ok(pf)
}

/// The request and file list of an export made since the app opened, so a
/// repair can compare dates and sizes instead of reading every file.
pub type MadeExport = (ExportRequest, Vec<PackageFile>);

pub fn export_run(e: &Engine, args: ExportArgs, p: &Progress, cancel: &Cancel) -> Result<(ExportResult, MadeExport)> {
    let mut req = export_request(args)?;
    if !req.dry_run {
        req.extras = Some(facts::show_extras(e, false, false, p, cancel));
    }
    cancel.check()?;
    let result = export::run(e, &req, p, cancel)?;
    let files = result.preflight.files.clone();
    Ok((result, (req, files)))
}

/// An export's request and files: remembered, or rebuilt from the archive
/// (then every file is checksummed to compare).
fn for_repair(
    made: Option<MadeExport>,
    e: &Engine,
    package: &Path,
    p: &Progress,
    cancel: &Cancel,
) -> Result<(ExportRequest, Option<Vec<PackageFile>>)> {
    match made {
        Some((req, files)) => Ok((req, Some(files))),
        None => Ok((repair::request_from_archive(e, package, p, cancel)?, None)),
    }
}

pub fn export_repair_check(
    e: &Engine,
    package: &Path,
    made: Option<MadeExport>,
    p: &Progress,
    cancel: &Cancel,
) -> Result<repair::ExportRepairCheck> {
    let (req, files) = for_repair(made, e, package, p, cancel)?;
    repair::check_export(e, package, &req, files.as_deref(), p, cancel)
}

pub fn export_repair(
    e: &Engine,
    package: &Path,
    made: Option<MadeExport>,
    p: &Progress,
    cancel: &Cancel,
) -> Result<repair::ExportRepairResult> {
    let (req, files) = for_repair(made, e, package, p, cancel)?;
    repair::repair_export(e, package, &req, files.as_deref(), p, cancel)
}

// MARK: - Import --------------------------------------------------------------------------

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenedArchive {
    pub id: String,
    path: PathBuf,
    manifest: Manifest,
    versions: Vec<VersionComparison>,
    advisories: Vec<Advisory>,
    program_files: Vec<String>,
    known_source: Option<KnownSystem>,
    /// Outside-file groups: can they go back to "the same place" here?
    external_groups: Vec<ExternalGroupInfo>,
    /// Thumbnail folders that travel inside another item.
    nested_thumbnails: Vec<CatalogItem>,
    /// Made on this very computer (by its hardware ID).
    same_computer: bool,
    /// How many screens each computer had connected, when that's known.
    screens_there: Option<usize>,
    screens_here: Option<usize>,
    /// Is any of the show here already?
    show_here: bool,
    /// The ProPresenter 22 library each computer has. They can't be mixed.
    library_here: Option<LibraryFacts>,
    library_there: Option<LibraryFacts>,
}

/// Enough about a library to choose between two of them.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct LibraryFacts {
    bytes: u64,
    /// Last change here (or when the archive was made).
    date: Option<String>,
}

/// The library in an archive.
fn library_in(m: &Manifest) -> Option<LibraryFacts> {
    let bytes: u64 = m.items.iter().filter(|i| i.category == ItemCategory::Workspace).map(|i| i.bytes).sum();
    (bytes > 0).then(|| LibraryFacts { bytes, date: Some(m.created_at.clone()) })
}

/// This computer's own workspace library, if there's one.
fn library_here(e: &Engine) -> Option<LibraryFacts> {
    let mut found = (0u64, 0i64);
    let mut any = false;
    for i in scan::scan_live(&e.locations).iter().filter(|i| i.category == ItemCategory::Workspace) {
        let Ok(path) = e.locations.path_for(&i.key) else { continue };
        for f in scan::walk(&path).files {
            any = true;
            found.0 += f.size;
            let changed = std::fs::metadata(&f.path).and_then(|m| m.modified());
            found.1 = found.1.max(crate::platform::unix_time(changed).unwrap_or(0));
        }
    }
    any.then(|| LibraryFacts { bytes: found.0, date: (found.1 > 0).then(|| util::rfc3339(found.1)) })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ExternalGroupInfo {
    key: String,
    title: String,
    same_location_allowed: bool,
    /// From a network share: only contacted if someone chooses it.
    network_share: bool,
    files: u64,
    bytes: u64,
}

pub fn open_archive(e: &Engine, path: &Path, p: &Progress, cancel: &Cancel) -> Result<(OpenedArchive, ValidatedArchive)> {
    let v = validate::open(e, path, p, cancel)?;
    let local = e.snapshot();
    let m = &v.manifest;
    let systems = SystemsStore::new(&e.paths);
    let known = systems.find(&m.source.system_id());
    let _ = systems.record_seen(&m.source, false);
    let cats: BTreeSet<ItemCategory> = m.items.iter().map(|i| i.category).collect();
    let mut adv = advisories::versions(&m.source, local);
    adv.extend(advisories::cross_platform(m.source.platform, local.platform, &cats));
    let here = facts::local(e, v.original.parent().map(Path::to_path_buf));
    adv.extend(advisories::show_extras(m, &here));
    let screens = |h: &crate::hardware::HardwareSummary| Some(h.displays.len()).filter(|n| *n > 0);
    adv.extend(advisories::source(m, local, known.as_ref()));
    adv.extend(advisories::program_files(&v.program_files));
    let options = ExternalOptions::new(e.locations.home.clone());
    let mapper = ExternalMapper::new(&options);
    let external_groups = m
        .items
        .iter()
        .filter(|i| i.key.root == Root::External)
        .map(|i| {
            let key = i.key.to_string();
            ExternalGroupInfo {
                title: external::group_title(&key),
                same_location_allowed: mapper.same_location_allowed(&key),
                network_share: ExternalMapper::is_network_group(&key),
                files: i.file_count,
                bytes: i.bytes,
                key,
            }
        })
        .collect();
    let out = OpenedArchive {
        id: util::new_id(),
        path: v.original.clone(),
        manifest: m.clone(),
        versions: advisories::version_comparisons(&m.source, local),
        advisories: advisories::visible(&adv, &e.settings.suppressed_advisories),
        program_files: v.program_files.clone(),
        known_source: known,
        external_groups,
        nested_thumbnails: v.nested_thumbnail_items(),
        same_computer: !local.hardware_id.is_empty() && m.source.hardware_id == local.hardware_id,
        screens_there: m.extras.as_ref().and_then(|x| x.hardware.as_ref()).and_then(screens),
        screens_here: here.hardware.as_ref().and_then(screens),
        show_here: scan::scan_live(&e.locations).iter().any(|i| i.category.tier() == Tier::Content && i.file_count > 0),
        library_here: library_here(e),
        library_there: library_in(m),
    };
    Ok((out, v))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanArgs {
    pub archive_id: String,
    selection: Vec<String>,
    default_policy: ConflictPolicy,
    #[serde(default)]
    policies: HashMap<String, ConflictPolicy>,
    #[serde(default)]
    include_program_files: bool,
    #[serde(default)]
    include_thumbnails: bool,
    #[serde(default)]
    placements: HashMap<String, ExternalPlacement>,
    chosen_folder: Option<String>,
    extra_backup_folder: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanView {
    pub plan: ImportPlan,
    summaries: BTreeMap<String, String>,
    write_count: usize,
    write_bytes: u64,
    displaced_count: usize,
    advisories: Vec<Advisory>,
    space: SpaceReport,
    estimate: speed::Estimate,
}

pub fn import_plan(e: &Engine, archive: &ValidatedArchive, args: PlanArgs, p: &Progress, cancel: &Cancel) -> Result<PlanView> {
    let mut o = PlanOptions::new(args.default_policy, e.locations.home.clone());
    o.policies = args.policies;
    o.include_program_files = args.include_program_files;
    o.include_thumbnails = args.include_thumbnails;
    o.external.placements = args.placements;
    o.external.chosen_folder = args.chosen_folder.map(PathBuf::from);
    let plan = import::plan(e, archive, &keys(&args.selection)?, &o, p, cancel)?;
    let known = SystemsStore::new(&e.paths).find(&archive.manifest.source.system_id());
    let here = facts::local(e, archive.original.parent().map(Path::to_path_buf));
    let adv = import::review_advisories(e, archive, &plan, &here, known.as_ref());
    let backup = args.extra_backup_folder.map(PathBuf::from);
    Ok(PlanView {
        summaries: plan.groups.iter().map(|g| (g.key.to_string(), g.action_summary())).collect(),
        write_count: plan.write_count(),
        write_bytes: plan.write_bytes(),
        displaced_count: plan.displaced_count(),
        advisories: advisories::visible(&adv, &e.settings.suppressed_advisories),
        space: import::check_space(e, &plan, backup.as_deref()),
        estimate: import::estimate(e, archive, &plan, backup.as_deref(), true),
        plan,
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanCost {
    space: SpaceReport,
    estimate: speed::Estimate,
}

/// Space and time for a plan with another choice of backup folder. Nothing
/// is compared again.
pub fn import_cost(e: &Engine, archive: &ValidatedArchive, plan: &ImportPlan, backup: Option<&Path>) -> PlanCost {
    PlanCost { space: import::check_space(e, plan, backup), estimate: import::estimate(e, archive, plan, backup, true) }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportArgs {
    pub archive_id: String,
    extra_backup_folder: Option<String>,
    dry_run: bool,
    relink_links: bool,
}

pub fn import_run(
    e: &Engine,
    archive: &ValidatedArchive,
    plan: ImportPlan,
    args: ImportArgs,
    p: &Progress,
    cancel: &Cancel,
) -> Result<ImportResult> {
    let req = ImportRequest {
        archive,
        plan,
        extra_backup_folder: args.extra_backup_folder.map(PathBuf::from),
        dry_run: args.dry_run,
        relink_links: args.relink_links && e.settings.is_on(ExperimentalFeature::UpdateLinks),
    };
    import::run(e, &req, p, cancel)
}

// MARK: - Restore points -------------------------------------------------------------------

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RestoreEntry {
    info: RestorePointInfo,
    bytes: u64,
}

pub fn restore_list(e: &Engine) -> Vec<RestoreEntry> {
    let store = e.paths.restore_points();
    restore::list(&store).into_iter().map(|info| RestoreEntry { bytes: restore::size(&store, &info.id), info }).collect()
}

// MARK: - The rest -------------------------------------------------------------------------

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FontPreview {
    used: Vec<fonts::FontUse>,
    transferable: Vec<ExternalReference>,
}

/// Fonts the show uses (experimental font transfer shows which can travel).
pub fn scan_fonts(e: &Engine, p: &Progress, cancel: &Cancel) -> Result<FontPreview> {
    let installed = fonts::installed(&e.locations.home);
    let expand = e.settings.is_on(ExperimentalFeature::ReadCompressed);
    let used = fonts::scan_usage(&e.locations, &installed, expand, p, cancel)?;
    let transferable = fonts::references(&used, true);
    Ok(FontPreview { used, transferable })
}

/// Saves a profile, and a copy of it in `backup_folder` if one is given.
pub fn profile_save(e: &Engine, profile: Profile, backup_folder: Option<&Path>) -> Result<Option<PathBuf>> {
    let store = ProfileStore::new(&e.paths);
    let mut p = profile;
    if p.id.is_empty() {
        p = Profile::new(&p.name, p.export.clone(), p.import.clone(), &e.snapshot().computer_name);
    }
    if p.name.trim().is_empty() {
        return Err(RoadieError::Unsupported("Give the profile a name.".into()));
    }
    store.save(&p)?;
    backup_folder.map(|f| store.export_copy(&p, f)).transpose()
}

pub fn fleet_snapshot(e: &Engine, nickname: Option<String>, folder: Option<PathBuf>) -> Result<PathBuf> {
    let snap = fleet::FleetSnapshot::new(nickname, e.snapshot().clone(), hardware::capture(), Some(facts::readiness(e, false)));
    let dir = folder.unwrap_or_else(|| e.paths.fleet());
    std::fs::create_dir_all(&dir).map_err(RoadieError::from)?;
    snap.save(&dir)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FleetView {
    names: Vec<String>,
    rows: Vec<fleet::DriftRow>,
    markdown: String,
}

pub fn fleet_compare(paths: &[PathBuf]) -> Result<FleetView> {
    let snaps = paths.iter().map(|p| fleet::FleetSnapshot::load(p)).collect::<Result<Vec<_>>>()?;
    if snaps.len() < 2 {
        return Err(RoadieError::Unsupported("Choose at least two .roadiesystem files.".into()));
    }
    Ok(FleetView {
        names: snaps.iter().map(|s| s.display_name()).collect(),
        rows: fleet::compare(&snaps),
        markdown: fleet::markdown(&snaps),
    })
}

/// Saves a report where the person chose, as text and nowhere near
/// ProPresenter's or Roadie's own folders.
pub fn save_text(e: &Engine, path: &Path, text: &str) -> Result<()> {
    let ext = path.extension().map(|x| x.to_string_lossy().to_lowercase()).unwrap_or_default();
    if !matches!(ext.as_str(), "md" | "txt") {
        return Err(RoadieError::Unsupported("Reports can only be saved as .md or .txt files.".into()));
    }
    export::check_destination(e, path.parent().unwrap_or(path))?;
    util::write_atomic(path, text.as_bytes())
}

pub fn layout_report(e: &Engine, p: &Progress, cancel: &Cancel) -> String {
    let ext = external::ReferenceScanner::new(&e.locations).scan(p, cancel).ok();
    layout::generate(&e.locations, e.snapshot(), 3, ext.as_ref(), false)
}
