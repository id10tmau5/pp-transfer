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
use crate::archive::Manifest;
use crate::engine::Engine;
use crate::error::Result;
use crate::export::{self, ExportPreflight, ExportRequest, ExportResult, PackageFile};
use crate::external::{self, ExternalMapper, ExternalOptions, ExternalPlacement, ExternalReference};
use crate::import::{self, ImportPlan, ImportRequest, ImportResult, PlanOptions};
use crate::model::{CatalogItem, ItemCategory, ItemKey, Locations, Platform, Root, Tier};
use crate::restore::{self, RestorePointInfo};
use crate::settings::{ConflictPolicy, ExperimentalFeature, KnownSystem, SystemsStore, ToolSettings, TransferMode};
use crate::space::SpaceReport;
use crate::support::{Cancel, Progress, RunLog};
use crate::system::{self, DestinationInfo, SystemSnapshot};
use crate::validate::{self, ValidatedArchive};
use crate::{facts, repair, speed, util};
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
    info: DestinationInfo,
}

/// Places an archive could go.
pub fn destinations(e: &Engine) -> Vec<Destination> {
    let found = system::discover_destinations(&e.locations.home);
    found.into_iter().map(|(title, path)| Destination { title, info: system::destination_info(&path) }).collect()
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
    req.external_references = a.external_references;
    req.external_references.extend(a.font_references.into_iter().map(|f| ExternalReference { included: true, ..f }));
    Ok(req)
}

pub fn export_preflight(e: &Engine, args: ExportArgs) -> Result<ExportPreflight> {
    let mut pf = export::preflight(e, &export_request(args)?, &RunLog::null())?;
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
