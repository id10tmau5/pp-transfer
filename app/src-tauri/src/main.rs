// =============================================================================
// File        : main.rs (Roadie desktop app)
// Project     : Roadie for ProPresenter (https://github.com/id10tmau5/roadie-pp)
// Description : Tauri 2 shell around the shared engine. The web UI can only
//               call the commands listed here (see capabilities/), and every
//               command goes through the same engine checks as the
//               command-line tool. Long tasks run on worker threads and
//               report progress over a channel; Cancel works for all of
//               them. Archives opened by the UI stay verified in memory and
//               are referred to by ID, so the UI never passes raw payload
//               paths back to the engine.
// Author      : Rocky Cooper (id10tmau5)
// Version     : 1.0.0
// Created     : 2026-12-21
// License     : MIT
// =============================================================================

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use roadie_core::advisories::{self, Advisory, VersionComparison};
use roadie_core::archive::Manifest;
use roadie_core::engine::Engine;
use roadie_core::error::RoadieError;
use roadie_core::export::{self, ExportPreflight, ExportRequest, ExportResult, PackageFile};
use roadie_core::external::{ExternalMapper, ExternalOptions, ExternalPlacement, ExternalReference, ExternalScanResult, ReferenceScanner};
use roadie_core::fleet::{self, DriftRow, FleetSnapshot};
use roadie_core::guard::{LaunchDecision, LaunchPrompt, TaskKind};
use roadie_core::import::{self, ImportPlan, ImportRequest, ImportResult, PlanOptions};
use roadie_core::model::{CatalogItem, ItemCategory, ItemKey, Locations, Platform, Root};
use roadie_core::readiness::ReadinessReport;
use roadie_core::restore::{self, RestorePointInfo};
use roadie_core::settings::{
    ConflictPolicy, ExperimentalFeature, KnownSystem, Profile, ProfileStore, SystemsStore, ToolSettings, TransferMode,
};
use roadie_core::space::SpaceReport;
use roadie_core::support::{Cancel, Progress, ProgressUpdate};
use roadie_core::system::{self, DestinationInfo, SystemSnapshot};
use roadie_core::validate::{self, ValidatedArchive};
use roadie_core::{disclaimer, facts, fonts, hardware, layout, recovery, repair, scan, speed, util};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use tauri::ipc::Channel;
use tauri::{Manager, State};

type Res<T> = Result<T, String>;

fn err(e: RoadieError) -> String {
    e.to_string()
}

/// Shows the "ProPresenter just opened" dialog and waits for the answer.
struct AppPrompt {
    app: tauri::AppHandle,
    pending: Mutex<HashMap<String, std::sync::mpsc::Sender<LaunchDecision>>>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct LaunchQuestion {
    id: String,
    task: TaskKind,
    task_word: &'static str,
    risk: &'static str,
    timeout_secs: u64,
}

impl LaunchPrompt for AppPrompt {
    fn ask(&self, task: TaskKind, timeout: std::time::Duration) -> LaunchDecision {
        use tauri::Emitter;
        let id = util::new_id();
        let (tx, rx) = std::sync::mpsc::channel();
        self.pending.lock().unwrap_or_else(|p| p.into_inner()).insert(id.clone(), tx);
        if let Some(w) = self.app.get_webview_window("main") {
            let _ = w.unminimize();
            let _ = w.set_focus();
            let _ = w.request_user_attention(Some(tauri::UserAttentionType::Critical));
            let _ = w.set_progress_bar(tauri::window::ProgressBarState {
                status: Some(tauri::window::ProgressBarStatus::Paused),
                progress: None,
            });
        }
        let q = LaunchQuestion { id: id.clone(), task, task_word: task.word(), risk: task.risk(), timeout_secs: timeout.as_secs() };
        let _ = self.app.emit_to("main", "launch-guard", q);
        let answer = rx.recv_timeout(timeout).unwrap_or(LaunchDecision::CancelLaunch);
        self.pending.lock().unwrap_or_else(|p| p.into_inner()).remove(&id);
        let _ = self.app.emit_to("main", "launch-guard-closed", &id);
        answer
    }
}

/// Shared app state.
struct AppState {
    prompt: Arc<AppPrompt>,
    engine: RwLock<Arc<Engine>>,
    archives: Mutex<HashMap<String, Arc<ValidatedArchive>>>,
    plans: Mutex<HashMap<String, ImportPlan>>,
    /// Finished exports this session: the request and the file list they
    /// used, so a repair can compare dates and sizes instead of re-reading.
    exports: Mutex<HashMap<PathBuf, (ExportRequest, Vec<PackageFile>)>>,
    cancel: Mutex<Cancel>,
}

impl AppState {
    fn engine(&self) -> Arc<Engine> {
        self.engine.read().unwrap_or_else(|p| p.into_inner()).clone()
    }

    /// A fresh cancel flag for a new task.
    fn new_cancel(&self) -> Cancel {
        let c = Cancel::new();
        *self.cancel.lock().unwrap_or_else(|p| p.into_inner()) = c.clone();
        c
    }

    fn archive(&self, id: &str) -> Res<Arc<ValidatedArchive>> {
        self.archives
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(id)
            .cloned()
            .ok_or_else(|| "That archive is no longer open. Open it again.".to_string())
    }

    /// Rebuilds the engine after settings change (keeps this computer's identity).
    fn reload(&self, settings: ToolSettings) -> Res<()> {
        settings.save(&self.engine().paths).map_err(err)?;
        let old = self.engine();
        let mut fresh = Engine::for_this_computer();
        fresh.launch_prompt = Some(self.prompt.clone());
        fresh.set_snapshot(old.snapshot().clone());
        *self.engine.write().unwrap_or_else(|p| p.into_inner()) = Arc::new(fresh);
        Ok(())
    }
}

/// Sends progress to the window, and to the taskbar (Windows) / Dock (macOS).
fn progress(ch: Channel<ProgressUpdate>, window: Option<tauri::Window>) -> Progress {
    Progress::new(move |u: &ProgressUpdate| {
        let _ = ch.send(u.clone());
        if let Some(w) = &window {
            let step = if u.bytes_total > 0 {
                Some(u.bytes_done as f64 / u.bytes_total as f64)
            } else if u.files_total > 0 {
                Some(u.files_done as f64 / u.files_total as f64)
            } else {
                None
            };
            let state = match u.overall.or(step) {
                Some(f) => tauri::window::ProgressBarState {
                    status: Some(tauri::window::ProgressBarStatus::Normal),
                    progress: Some((f * 100.0).clamp(0.0, 100.0) as u64),
                },
                None => tauri::window::ProgressBarState { status: Some(tauri::window::ProgressBarStatus::Indeterminate), progress: None },
            };
            let _ = w.set_progress_bar(state);
        }
    })
}

/// Hides the taskbar/Dock progress when a task ends.
fn clear_bar(window: &tauri::Window) {
    let _ =
        window.set_progress_bar(tauri::window::ProgressBarState { status: Some(tauri::window::ProgressBarStatus::None), progress: None });
}

/// Answer from the "ProPresenter just opened" dialog.
#[tauri::command]
fn launch_guard_answer(state: State<'_, AppState>, id: String, decision: LaunchDecision) {
    if let Some(tx) = state.prompt.pending.lock().unwrap_or_else(|p| p.into_inner()).get(&id) {
        let _ = tx.send(decision);
    }
}

/// Runs blocking engine work off the UI thread.
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Res<T> + Send + 'static) -> Res<T> {
    tauri::async_runtime::spawn_blocking(f).await.map_err(|e| format!("Internal error: {e}"))?
}

// MARK: - App info and settings ----------------------------------------------------------

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AppInfo {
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

#[tauri::command]
async fn app_info(state: State<'_, AppState>) -> Res<AppInfo> {
    let e = state.engine();
    blocking(move || {
        let system = e.snapshot().clone();
        let _ = SystemsStore::new(&e.paths).record_seen(&system, true);
        Ok(AppInfo {
            name: roadie_core::NAME,
            version: roadie_core::VERSION,
            homepage: roadie_core::HOMEPAGE,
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
                        roadie_core::model::Tier::Content => "content",
                        roadie_core::model::Tier::Setup => "setup",
                        roadie_core::model::Tier::Preferences => "preferences",
                    },
                    summary: c.summary(),
                    import_implication: c.import_implication(),
                })
                .collect(),
        })
    })
    .await
}

#[tauri::command]
fn save_settings(state: State<'_, AppState>, mut settings: ToolSettings) -> Res<()> {
    // Acceptance is only ever recorded by accept_disclaimer, never by a settings save.
    let current = state.engine().settings.clone();
    settings.disclaimer_version = current.disclaimer_version;
    settings.disclaimer_accepted_at = current.disclaimer_accepted_at;
    state.reload(settings)
}

/// The disclaimer text, and when it was accepted here (if it was).
#[tauri::command]
fn disclaimer_info(state: State<'_, AppState>) -> disclaimer::DisclaimerText {
    let s = &state.engine().settings;
    disclaimer::text(s.disclaimer_accepted().then(|| s.disclaimer_accepted_at.clone()).flatten())
}

/// Records that the disclaimer was accepted on this computer.
#[tauri::command]
fn accept_disclaimer(state: State<'_, AppState>) -> Res<disclaimer::DisclaimerText> {
    let mut s = state.engine().settings.clone();
    s.accept_disclaimer();
    let at = s.disclaimer_accepted_at.clone();
    state.reload(s)?;
    Ok(disclaimer::text(at))
}

/// Opens the MIT License on GitHub in the default browser (the only link
/// Roadie ever opens; the license is also built in and shown offline).
#[tauri::command]
fn open_license_online() -> Res<()> {
    tauri_plugin_opener::open_url(disclaimer::LICENSE_URL, None::<&str>).map_err(|e| e.to_string())
}

/// "Quit" on the first-launch disclaimer.
#[tauri::command]
fn quit_app(app: tauri::AppHandle) {
    app.exit(0);
}

#[tauri::command]
fn suppress_advisory(state: State<'_, AppState>, id: String) -> Res<()> {
    let mut s = state.engine().settings.clone();
    s.suppressed_advisories.insert(id);
    state.reload(s)
}

#[tauri::command]
fn cancel_task(state: State<'_, AppState>) {
    state.cancel.lock().unwrap_or_else(|p| p.into_inner()).cancel();
}

#[tauri::command]
fn reveal(path: String) -> Res<()> {
    tauri_plugin_opener::reveal_item_in_dir(PathBuf::from(path)).map_err(|e| e.to_string())
}

// MARK: - Scanning -------------------------------------------------------------------------

#[tauri::command]
async fn scan_live(state: State<'_, AppState>) -> Res<Vec<CatalogItem>> {
    let e = state.engine();
    blocking(move || Ok(scan::scan_live(&e.locations))).await
}

/// What Roadie deliberately leaves out on this computer (cloud workspaces,
/// ProPresenter's own program files), as plain sentences.
#[tauri::command]
async fn not_offered(state: State<'_, AppState>) -> Res<Vec<String>> {
    let e = state.engine();
    blocking(move || Ok(scan::not_offered(&e.locations))).await
}

#[tauri::command]
async fn children(state: State<'_, AppState>, key: String, archive_id: Option<String>) -> Res<Vec<CatalogItem>> {
    let e = state.engine();
    let archive = archive_id.map(|id| state.archive(&id)).transpose()?;
    blocking(move || {
        let k = ItemKey::parse(&key).map_err(err)?;
        Ok(match archive {
            Some(a) => a.children(&k),
            None => scan::children(&e.locations, &k),
        })
    })
    .await
}

#[tauri::command]
async fn scan_external(state: State<'_, AppState>, on_progress: Channel<ProgressUpdate>) -> Res<ExternalScanResult> {
    let e = state.engine();
    let cancel = state.new_cancel();
    blocking(move || {
        let mut s = ReferenceScanner::new(&e.locations);
        s.expand_compressed = e.settings.is_on(ExperimentalFeature::ReadCompressed);
        s.scan(&progress(on_progress, None), &cancel).map_err(err)
    })
    .await
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct FontPreview {
    used: Vec<fonts::FontUse>,
    transferable: Vec<ExternalReference>,
}

/// Fonts the show uses (experimental font transfer shows which can travel).
#[tauri::command]
async fn scan_fonts(state: State<'_, AppState>, on_progress: Channel<ProgressUpdate>) -> Res<FontPreview> {
    let e = state.engine();
    let cancel = state.new_cancel();
    blocking(move || {
        let installed = fonts::installed(&e.locations.home);
        let expand = e.settings.is_on(ExperimentalFeature::ReadCompressed);
        let used = fonts::scan_usage(&e.locations, &installed, expand, &progress(on_progress, None), &cancel).map_err(err)?;
        let transferable = fonts::references(&used, true);
        Ok(FontPreview { used, transferable })
    })
    .await
}

#[tauri::command]
async fn readiness(state: State<'_, AppState>, cloud_folders: Vec<String>) -> Res<ReadinessReport> {
    let e = state.engine();
    blocking(move || Ok(facts::readiness(&e, false, cloud_folders.into_iter().map(PathBuf::from).collect()))).await
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Destination {
    title: String,
    info: DestinationInfo,
}

#[tauri::command]
async fn destinations(state: State<'_, AppState>) -> Res<Vec<Destination>> {
    let e = state.engine();
    blocking(move || {
        Ok(system::discover_destinations(&e.locations.home)
            .into_iter()
            .map(|(title, path)| Destination { title, info: system::destination_info(&path) })
            .collect())
    })
    .await
}

#[tauri::command]
async fn destination_info(path: String) -> Res<DestinationInfo> {
    blocking(move || Ok(system::destination_info(Path::new(&path)))).await
}

/// Rough "everything to a typical drive" estimate for the first export screen.
#[tauri::command]
async fn rough_export_estimate(state: State<'_, AppState>, bytes: u64, files: u64) -> Res<speed::Estimate> {
    let e = state.engine();
    blocking(move || {
        let store = speed::ensure_measured(&e.paths, &[e.locations.docs.as_path()], &[]);
        Ok(speed::estimate_export(&store, &[(e.locations.docs.as_path(), bytes)], files, None, false, e.settings.engine.verify_after_write))
    })
    .await
}

// MARK: - Export ---------------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExportArgs {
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

fn export_request(a: ExportArgs) -> Res<ExportRequest> {
    let selection = a.selection.iter().map(|s| ItemKey::parse(s)).collect::<Result<Vec<_>, _>>().map_err(err)?;
    let mut req = ExportRequest::new(selection, PathBuf::from(a.destination));
    req.package_name = a.package_name.filter(|n| !n.trim().is_empty());
    req.notes = a.notes.filter(|n| !n.trim().is_empty());
    req.also_zip = a.also_zip;
    req.dry_run = a.dry_run;
    req.mode = a.mode;
    req.external_references = a.external_references;
    req.external_references.extend(a.font_references.into_iter().map(|mut f| {
        f.included = true;
        f
    }));
    Ok(req)
}

#[tauri::command]
async fn export_preflight(state: State<'_, AppState>, args: ExportArgs) -> Res<ExportPreflight> {
    let e = state.engine();
    blocking(move || {
        let req = export_request(args)?;
        let mut pf = export::preflight(&e, &req, &roadie_core::support::RunLog::null()).map_err(err)?;
        pf.advisories = advisories::visible(&pf.advisories, &e.settings.suppressed_advisories);
        Ok(pf)
    })
    .await
}

#[tauri::command]
async fn export_run(
    window: tauri::Window,
    state: State<'_, AppState>,
    args: ExportArgs,
    on_progress: Channel<ProgressUpdate>,
) -> Res<ExportResult> {
    let e = state.engine();
    let cancel = state.new_cancel();
    let w = window.clone();
    let r = blocking(move || {
        let p = progress(on_progress, Some(w));
        let mut req = export_request(args)?;
        if !req.dry_run {
            req.extras = Some(facts::show_extras(&e, false, false, &p, &cancel));
        }
        cancel.check().map_err(err)?;
        export::run(&e, &req, &p, &cancel).map(|r| (r, req)).map_err(err)
    })
    .await;
    clear_bar(&window);
    let (result, req) = r?;
    if let Some(pkg) = &result.package {
        state.exports.lock().unwrap_or_else(|p| p.into_inner()).insert(pkg.clone(), (req, result.preflight.files.clone()));
    }
    Ok(result)
}

/// The request and file list for an export made this session, or one
/// rebuilt from the archive (then every file is checksummed to compare).
fn export_for_repair(
    made: Option<(ExportRequest, Vec<PackageFile>)>,
    e: &Engine,
    package: &Path,
    p: &Progress,
    cancel: &Cancel,
) -> Res<(ExportRequest, Option<Vec<PackageFile>>)> {
    if let Some((req, files)) = made {
        return Ok((req, Some(files)));
    }
    Ok((repair::request_from_archive(e, package, p, cancel).map_err(err)?, None))
}

/// What changed in ProPresenter's folders since an export. Read-only.
#[tauri::command]
async fn export_repair_check(
    state: State<'_, AppState>,
    package: String,
    on_progress: Channel<ProgressUpdate>,
) -> Res<repair::ExportRepairCheck> {
    let e = state.engine();
    let cancel = state.new_cancel();
    let package = PathBuf::from(package);
    let made = state.exports.lock().unwrap_or_else(|p| p.into_inner()).get(&package).cloned();
    blocking(move || {
        let p = progress(on_progress, None);
        let (req, files) = export_for_repair(made, &e, &package, &p, &cancel)?;
        repair::check_export(&e, &package, &req, files.as_deref(), &p, &cancel).map_err(err)
    })
    .await
}

/// Redoes only the changed files of an export, then verifies all of it.
#[tauri::command]
async fn export_repair(
    window: tauri::Window,
    state: State<'_, AppState>,
    package: String,
    on_progress: Channel<ProgressUpdate>,
) -> Res<repair::ExportRepairResult> {
    let e = state.engine();
    let cancel = state.new_cancel();
    let package = PathBuf::from(package);
    let made = state.exports.lock().unwrap_or_else(|p| p.into_inner()).get(&package).cloned();
    let w = window.clone();
    let r = blocking(move || {
        let p = progress(on_progress, Some(w));
        let (req, files) = export_for_repair(made, &e, &package, &p, &cancel)?;
        repair::repair_export(&e, &package, &req, files.as_deref(), &p, &cancel).map_err(err)
    })
    .await;
    clear_bar(&window);
    // Later checks compare against the repaired archive's files.
    if let Ok(x) = &r {
        state.exports.lock().unwrap_or_else(|p| p.into_inner()).remove(&x.package);
    }
    r
}

/// Removes an archive (and its .zip copy) replaced by a full retry. Only
/// folders that really are Roadie archives can be removed this way.
#[tauri::command]
async fn export_discard(state: State<'_, AppState>, package: String) -> Res<()> {
    let package = PathBuf::from(package);
    let is_archive = package.extension().is_some_and(|x| x == roadie_core::archive::EXTENSION)
        && package.join(roadie_core::archive::MANIFEST).is_file()
        && package.join(roadie_core::archive::SEAL).is_file();
    if !is_archive {
        return Err("That isn't a Roadie archive, so it wasn't removed.".into());
    }
    std::fs::remove_dir_all(&package).map_err(|e| e.to_string())?;
    let zip = package.with_extension("zip");
    if zip.is_file() {
        let _ = std::fs::remove_file(&zip);
        let _ = std::fs::remove_file(format!("{}.sha256", zip.display()));
    }
    state.exports.lock().unwrap_or_else(|p| p.into_inner()).remove(&package);
    Ok(())
}

/// Checks every file an import wrote against what it wrote. Read-only.
#[tauri::command]
async fn import_repair_check(
    state: State<'_, AppState>,
    archive_id: String,
    restore_id: String,
    on_progress: Channel<ProgressUpdate>,
) -> Res<repair::ImportRepairCheck> {
    let e = state.engine();
    let cancel = state.new_cancel();
    let a = state.archive(&archive_id)?;
    blocking(move || repair::check_import(&e, &a, &restore_id, &progress(on_progress, None), &cancel).map_err(err)).await
}

/// Puts back the archive's copy of each changed file, then verifies the whole import.
#[tauri::command]
async fn import_repair(
    window: tauri::Window,
    state: State<'_, AppState>,
    archive_id: String,
    restore_id: String,
    on_progress: Channel<ProgressUpdate>,
) -> Res<repair::ImportRepairResult> {
    let e = state.engine();
    let cancel = state.new_cancel();
    let a = state.archive(&archive_id)?;
    let w = window.clone();
    let r = blocking(move || repair::repair_import(&e, &a, &restore_id, &progress(on_progress, Some(w)), &cancel).map_err(err)).await;
    clear_bar(&window);
    r
}

// MARK: - Import ---------------------------------------------------------------------------

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct OpenedArchive {
    id: String,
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

#[tauri::command]
async fn open_archive(state: State<'_, AppState>, path: String, on_progress: Channel<ProgressUpdate>) -> Res<OpenedArchive> {
    let e = state.engine();
    let cancel = state.new_cancel();
    let opened = blocking(move || {
        let v = validate::open(&e, Path::new(&path), &progress(on_progress, None), &cancel).map_err(err)?;
        let local = e.snapshot();
        let m = &v.manifest;
        let systems = SystemsStore::new(&e.paths);
        let known = systems.find(&m.source.system_id());
        let _ = systems.record_seen(&m.source, false);
        let cats: BTreeSet<ItemCategory> = m.items.iter().map(|i| i.category).collect();
        let mut adv = advisories::versions(&m.source, local);
        adv.extend(advisories::cross_platform(m.source.platform, local.platform, &cats));
        adv.extend(advisories::show_extras(m, &facts::local(&e, v.original.parent().map(Path::to_path_buf))));
        adv.extend(advisories::source(m, local, known.as_ref()));
        adv.extend(advisories::program_files(&v.program_files));
        let options = ExternalOptions::new(e.locations.home.clone());
        let mapper = ExternalMapper { options: &options };
        let external_groups = m
            .items
            .iter()
            .filter(|i| i.key.root == Root::External)
            .map(|i| ExternalGroupInfo {
                key: i.key.to_string(),
                title: group_title(&i.key),
                same_location_allowed: mapper.same_location_allowed(&i.key.to_string()),
                network_share: ExternalMapper::is_network_group(&i.key.to_string()),
                files: i.file_count,
                bytes: i.bytes,
            })
            .collect();
        let parts = OpenedArchiveParts {
            versions: advisories::version_comparisons(&m.source, local),
            advisories: advisories::visible(&adv, &e.settings.suppressed_advisories),
            known,
            external_groups,
            nested_thumbnails: v.nested_thumbnail_items(),
        };
        Ok((v, parts))
    })
    .await?;
    let (v, parts) = opened;
    let id = util::new_id();
    let out = OpenedArchive {
        id: id.clone(),
        path: v.original.clone(),
        manifest: v.manifest.clone(),
        versions: parts.versions,
        advisories: parts.advisories,
        program_files: v.program_files.clone(),
        known_source: parts.known,
        external_groups: parts.external_groups,
        nested_thumbnails: parts.nested_thumbnails,
    };
    state.archives.lock().unwrap_or_else(|p| p.into_inner()).insert(id, Arc::new(v));
    Ok(out)
}

struct OpenedArchiveParts {
    versions: Vec<VersionComparison>,
    advisories: Vec<Advisory>,
    known: Option<KnownSystem>,
    external_groups: Vec<ExternalGroupInfo>,
    nested_thumbnails: Vec<CatalogItem>,
}

fn group_title(key: &ItemKey) -> String {
    let parts: Vec<&str> = key.path.split('/').collect();
    match parts.as_slice() {
        ["volume", name, ..] => format!("Drive “{name}”"),
        [tag, ..] => roadie_core::external::ExternalRootTag::parse(tag).map(|t| t.title().to_string()).unwrap_or_else(|| tag.to_string()),
        _ => key.to_string(),
    }
}

#[tauri::command]
fn close_archive(state: State<'_, AppState>, archive_id: String) {
    state.archives.lock().unwrap_or_else(|p| p.into_inner()).remove(&archive_id);
    state.plans.lock().unwrap_or_else(|p| p.into_inner()).remove(&archive_id);
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PlanArgs {
    archive_id: String,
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
struct PlanView {
    plan: ImportPlan,
    summaries: BTreeMap<String, String>,
    write_count: usize,
    write_bytes: u64,
    displaced_count: usize,
    advisories: Vec<Advisory>,
    space: SpaceReport,
    estimate: speed::Estimate,
}

#[tauri::command]
async fn import_plan(state: State<'_, AppState>, args: PlanArgs, on_progress: Channel<ProgressUpdate>) -> Res<PlanView> {
    let e = state.engine();
    let archive = state.archive(&args.archive_id)?;
    let cancel = state.new_cancel();
    let id = args.archive_id.clone();
    let view = blocking(move || {
        let selection = args.selection.iter().map(|s| ItemKey::parse(s)).collect::<Result<Vec<_>, _>>().map_err(err)?;
        let mut o = PlanOptions::new(args.default_policy, e.locations.home.clone());
        o.policies = args.policies;
        o.include_program_files = args.include_program_files;
        o.include_thumbnails = args.include_thumbnails;
        o.external.placements = args.placements;
        o.external.chosen_folder = args.chosen_folder.map(PathBuf::from);
        let plan = import::plan(&e, &archive, &selection, &o, &progress(on_progress, None), &cancel).map_err(err)?;
        let known = SystemsStore::new(&e.paths).find(&archive.manifest.source.system_id());
        let here = facts::local(&e, archive.original.parent().map(Path::to_path_buf));
        let adv = import::review_advisories(&e, &archive, &plan, &here, known.as_ref());
        let backup = args.extra_backup_folder.map(PathBuf::from);
        let estimate = import::estimate(&e, &archive, &plan, backup.as_deref(), true);
        Ok(PlanView {
            estimate,
            summaries: plan.groups.iter().map(|g| (g.key.to_string(), g.action_summary())).collect(),
            write_count: plan.write_count(),
            write_bytes: plan.write_bytes(),
            displaced_count: plan.displaced_count(),
            advisories: advisories::visible(&adv, &e.settings.suppressed_advisories),
            space: import::check_space(&e, &plan, backup.as_deref()),
            plan,
        })
    })
    .await?;
    state.plans.lock().unwrap_or_else(|p| p.into_inner()).insert(id, view.plan.clone());
    Ok(view)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ImportArgs {
    archive_id: String,
    mode: TransferMode,
    extra_backup_folder: Option<String>,
    dry_run: bool,
    relink_links: bool,
}

#[tauri::command]
async fn import_run(
    window: tauri::Window,
    state: State<'_, AppState>,
    args: ImportArgs,
    on_progress: Channel<ProgressUpdate>,
) -> Res<ImportResult> {
    let e = state.engine();
    let archive = state.archive(&args.archive_id)?;
    let plan = state
        .plans
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(&args.archive_id)
        .cloned()
        .ok_or_else(|| "Compare with this computer first.".to_string())?;
    let cancel = state.new_cancel();
    let w = window.clone();
    let r = blocking(move || {
        let req = ImportRequest {
            archive: &archive,
            plan,
            mode: args.mode,
            extra_backup_folder: args.extra_backup_folder.map(PathBuf::from),
            dry_run: args.dry_run,
            relink_links: args.relink_links && e.settings.is_on(ExperimentalFeature::UpdateLinks),
        };
        import::run(&e, &req, &progress(on_progress, Some(w)), &cancel).map_err(err)
    })
    .await;
    clear_bar(&window);
    r
}

// MARK: - Restore points --------------------------------------------------------------------

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RestoreEntry {
    info: RestorePointInfo,
    bytes: u64,
}

#[tauri::command]
async fn restore_list(state: State<'_, AppState>) -> Res<Vec<RestoreEntry>> {
    let e = state.engine();
    blocking(move || {
        let store = e.paths.restore_points();
        Ok(restore::list(&store).into_iter().map(|info| RestoreEntry { bytes: restore::size(&store, &info.id), info }).collect())
    })
    .await
}

#[tauri::command]
async fn restore_undo(
    window: tauri::Window,
    state: State<'_, AppState>,
    id: String,
    seqs: Option<BTreeSet<u64>>,
    on_progress: Channel<ProgressUpdate>,
) -> Res<RestorePointInfo> {
    let e = state.engine();
    let cancel = state.new_cancel();
    let w = window.clone();
    let r = blocking(move || restore::revert_selected(&e, &id, seqs.as_ref(), &progress(on_progress, Some(w)), &cancel).map_err(err)).await;
    clear_bar(&window);
    r
}

/// Every change in a restore point (for the partial-restore picker).
#[tauri::command]
async fn restore_contents(state: State<'_, AppState>, id: String) -> Res<recovery::RestoreContents> {
    let e = state.engine();
    blocking(move || recovery::contents(&e, &id).map_err(err)).await
}

/// Checks chosen changes before undoing them (edited since the import, etc.).
#[tauri::command]
async fn restore_check(
    state: State<'_, AppState>,
    id: String,
    seqs: Option<BTreeSet<u64>>,
    on_progress: Channel<ProgressUpdate>,
) -> Res<Vec<recovery::Conflict>> {
    let e = state.engine();
    let cancel = state.new_cancel();
    blocking(move || recovery::check(&e, &id, seqs.as_ref(), &progress(on_progress, None), &cancel).map_err(err)).await
}

/// Copies chosen originals (and optionally current versions) out for inspection.
#[tauri::command]
async fn restore_copy(
    state: State<'_, AppState>,
    id: String,
    seqs: Option<BTreeSet<u64>>,
    folder: String,
    include_current: bool,
    on_progress: Channel<ProgressUpdate>,
) -> Res<recovery::ExtractResult> {
    let e = state.engine();
    let cancel = state.new_cancel();
    blocking(move || {
        recovery::extract(&e, &id, seqs.as_ref(), Path::new(&folder), include_current, &progress(on_progress, None), &cancel).map_err(err)
    })
    .await
}

#[tauri::command]
async fn restore_delete(state: State<'_, AppState>, id: String) -> Res<()> {
    let e = state.engine();
    blocking(move || restore::delete(&e.paths.restore_points(), &id).map_err(err)).await
}

// MARK: - Profiles and systems ----------------------------------------------------------------

#[tauri::command]
fn profiles_list(state: State<'_, AppState>) -> Vec<Profile> {
    ProfileStore::new(&state.engine().paths).list()
}

#[tauri::command]
fn profile_save(state: State<'_, AppState>, profile: Profile, backup_folder: Option<String>) -> Res<Option<PathBuf>> {
    let e = state.engine();
    let store = ProfileStore::new(&e.paths);
    let mut p = profile;
    if p.id.is_empty() {
        p = Profile::new(&p.name, p.export.clone(), p.import.clone(), &e.snapshot().computer_name);
    }
    if p.name.trim().is_empty() {
        return Err("Give the profile a name.".into());
    }
    store.save(&p).map_err(err)?;
    match backup_folder {
        Some(f) => store.export_copy(&p, Path::new(&f)).map(Some).map_err(err),
        None => Ok(None),
    }
}

#[tauri::command]
fn profile_delete(state: State<'_, AppState>, profile: Profile) -> Res<()> {
    ProfileStore::new(&state.engine().paths).delete(&profile).map_err(err)
}

#[tauri::command]
fn profile_import(state: State<'_, AppState>, path: String) -> Res<Profile> {
    ProfileStore::new(&state.engine().paths).import_copy(Path::new(&path)).map_err(err)
}

#[tauri::command]
fn systems_list(state: State<'_, AppState>) -> Vec<KnownSystem> {
    SystemsStore::new(&state.engine().paths).list()
}

#[tauri::command]
fn system_update(state: State<'_, AppState>, system: KnownSystem) -> Res<()> {
    SystemsStore::new(&state.engine().paths).update(&system).map_err(err)
}

// MARK: - Fleet, layout, screenshot -----------------------------------------------------------

#[tauri::command]
async fn fleet_snapshot(state: State<'_, AppState>, nickname: Option<String>, folder: Option<String>) -> Res<PathBuf> {
    let e = state.engine();
    blocking(move || {
        let snap = FleetSnapshot::new(nickname, e.snapshot().clone(), hardware::capture(), Some(facts::readiness(&e, false, vec![])));
        let dir = folder.map(PathBuf::from).unwrap_or_else(|| e.paths.fleet());
        std::fs::create_dir_all(&dir).map_err(|x| x.to_string())?;
        snap.save(&dir).map_err(err)
    })
    .await
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct FleetView {
    names: Vec<String>,
    rows: Vec<DriftRow>,
    markdown: String,
}

#[tauri::command]
async fn fleet_compare(paths: Vec<String>) -> Res<FleetView> {
    blocking(move || {
        let snaps = paths.iter().map(|p| FleetSnapshot::load(Path::new(p))).collect::<Result<Vec<_>, _>>().map_err(err)?;
        if snaps.len() < 2 {
            return Err("Choose at least two .roadiesystem files.".into());
        }
        Ok(FleetView {
            names: snaps.iter().map(|s| s.display_name()).collect(),
            rows: fleet::compare(&snaps),
            markdown: fleet::markdown(&snaps),
        })
    })
    .await
}

#[tauri::command]
async fn save_text(state: State<'_, AppState>, path: String, text: String) -> Res<()> {
    let e = state.engine();
    blocking(move || {
        let p = PathBuf::from(&path);
        let ext = p.extension().map(|x| x.to_string_lossy().to_lowercase()).unwrap_or_default();
        if !matches!(ext.as_str(), "md" | "txt") {
            return Err("Reports can only be saved as .md or .txt files.".into());
        }
        if e.locations.protected().iter().any(|x| roadie_core::paths::is_inside(&p, x)) {
            return Err("Choose a folder outside ProPresenter's own folders.".into());
        }
        util::write_atomic(&p, text.as_bytes()).map_err(err)
    })
    .await
}

#[tauri::command]
async fn layout_report(state: State<'_, AppState>, on_progress: Channel<ProgressUpdate>) -> Res<String> {
    let e = state.engine();
    let cancel = state.new_cancel();
    blocking(move || {
        let ext = ReferenceScanner::new(&e.locations).scan(&progress(on_progress, None), &cancel).ok();
        Ok(layout::generate(&e.locations, e.snapshot(), 3, ext.as_ref(), false))
    })
    .await
}

/// Experimental: screenshot of ProPresenter's Screen Configuration window.
/// macOS lets the user click the window; Windows opens the Snipping Tool.
#[tauri::command]
async fn capture_screen_config(state: State<'_, AppState>) -> Res<Option<PathBuf>> {
    let e = state.engine();
    if !e.settings.is_on(ExperimentalFeature::ScreenConfigCapture) {
        return Err("Turn on “Screen Configuration screenshot” in Settings ▸ Experimental first.".into());
    }
    blocking(move || {
        let dir = e.paths.screenshots();
        std::fs::create_dir_all(&dir).map_err(|x| x.to_string())?;
        match Platform::current() {
            Platform::Macos => {
                let out = dir.join(format!("Screen-Configuration_{}.png", util::stamp(util::unix_now())));
                let r =
                    roadie_core::support::run_tool("/usr/sbin/screencapture", &["-i", "-W", "-o", &out.to_string_lossy()]).map_err(err)?;
                Ok((r.status == 0 && out.exists()).then_some(out))
            }
            Platform::Windows => {
                let explorer = roadie_core::platform::windows_system32().parent().map(|p| p.join("explorer.exe")).unwrap_or_default();
                let _ = roadie_core::support::run_tool(&explorer.to_string_lossy(), &["ms-screenclip:"]);
                Ok(None)
            }
            Platform::Other => Err("Not available on this system.".into()),
        }
    })
    .await
}

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            let prompt = Arc::new(AppPrompt { app: app.handle().clone(), pending: Mutex::new(HashMap::new()) });
            let mut engine = Engine::for_this_computer();
            engine.launch_prompt = Some(prompt.clone());
            let _ = engine.paths.ensure();
            app.manage(AppState {
                prompt,
                engine: RwLock::new(Arc::new(engine)),
                archives: Mutex::new(HashMap::new()),
                plans: Mutex::new(HashMap::new()),
                exports: Mutex::new(HashMap::new()),
                cancel: Mutex::new(Cancel::new()),
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            app_info,
            save_settings,
            suppress_advisory,
            cancel_task,
            reveal,
            scan_live,
            not_offered,
            children,
            scan_external,
            scan_fonts,
            readiness,
            destinations,
            destination_info,
            export_preflight,
            export_run,
            open_archive,
            close_archive,
            import_plan,
            import_run,
            restore_list,
            restore_undo,
            restore_contents,
            restore_check,
            restore_copy,
            restore_delete,
            launch_guard_answer,
            disclaimer_info,
            accept_disclaimer,
            quit_app,
            open_license_online,
            export_repair_check,
            export_repair,
            export_discard,
            import_repair_check,
            import_repair,
            rough_export_estimate,
            profiles_list,
            profile_save,
            profile_delete,
            profile_import,
            systems_list,
            system_update,
            fleet_snapshot,
            fleet_compare,
            save_text,
            layout_report,
            capture_screen_config,
        ])
        .run(tauri::generate_context!())
        .expect("error while running Roadie");
}
