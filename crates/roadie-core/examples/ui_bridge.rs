// =============================================================================
// File        : ui_bridge.rs
// Project     : Roadie for ProPresenter (https://github.com/id10tmau5/roadie-pp)
// Description : Test helper, not part of the app. Answers the interface's
//               commands (the ones in app/src-tauri/src/main.rs) with the
//               real engine, as JSON lines over stdin and stdout, so the
//               interface tests in app/ui-tests can run in a plain browser.
//               Usage: ui_bridge <test folder> <computer name>
// Author      : Rocky Cooper (id10tmau5)
// Version     : 1.0.0
// Created     : 2026-12-23
// License     : MIT
// =============================================================================

use roadie_core::advisories::{self, Advisory, VersionComparison};
use roadie_core::archive::Manifest;
use roadie_core::engine::Engine;
use roadie_core::error::RoadieError;
use roadie_core::export::{self, ExportRequest, PackageFile};
use roadie_core::external::{ExternalMapper, ExternalOptions, ExternalPlacement, ExternalReference, ReferenceScanner};
use roadie_core::import::{self, ImportPlan, ImportRequest, PlanOptions};
use roadie_core::model::*;
use roadie_core::restore::{self, RestorePointInfo};
use roadie_core::settings::*;
use roadie_core::space::SpaceReport;
use roadie_core::support::{Cancel, Progress};
use roadie_core::system::{self, DestinationInfo, SystemSnapshot};
use roadie_core::validate::{self, ValidatedArchive};
use roadie_core::{disclaimer, facts, recovery, repair, scan, speed, util};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::*;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
type Res<T> = Result<T, String>;
fn err(e: RoadieError) -> String {
    e.to_string()
}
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
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Destination {
    title: String,
    info: DestinationInfo,
}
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
    nested_thumbnails: Vec<CatalogItem>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ExternalGroupInfo {
    key: String,
    title: String,
    same_location_allowed: bool,
    network_share: bool,
    files: u64,
    bytes: u64,
}
fn group_title(key: &ItemKey) -> String {
    let parts: Vec<&str> = key.path.split('/').collect();
    match parts.as_slice() {
        ["volume", name, ..] => format!("Drive “{name}”"),
        [tag, ..] => roadie_core::external::ExternalRootTag::parse(tag).map(|t| t.title().to_string()).unwrap_or_else(|| tag.to_string()),
        _ => key.to_string(),
    }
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
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ImportArgs {
    archive_id: String,
    mode: TransferMode,
    extra_backup_folder: Option<String>,
    dry_run: bool,
    relink_links: bool,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RestoreEntry {
    info: RestorePointInfo,
    bytes: u64,
}
fn j<T: Serialize>(t: T) -> Res<Value> {
    serde_json::to_value(t).map_err(|e| e.to_string())
}
fn a<T: serde::de::DeserializeOwned>(v: &Value, k: &str) -> Res<T> {
    serde_json::from_value(v[k].clone()).map_err(|e| format!("invalid args `{k}`: {e}"))
}
struct S {
    e: Engine,
    archives: HashMap<String, Arc<ValidatedArchive>>,
    plans: HashMap<String, ImportPlan>,
    exports: HashMap<PathBuf, (ExportRequest, Vec<PackageFile>)>,
}
fn mk(root: &Path, name: &str) -> Engine {
    let home = root.join("home");
    let loc = Locations {
        platform: Platform::current(),
        home: home.clone(),
        docs: home.join("Documents/ProPresenter"),
        support: home.join("Library/Application Support/RenewedVision/ProPresenter"),
        prefs: None,
    };
    let paths = AppPaths::new(root.join("app"), root.join("app/Logs"));
    paths.ensure().unwrap();
    let st = ToolSettings::load(&paths);
    let mut e = Engine::new(loc, paths, st, Arc::new(|| false));
    e.allow_root = true;
    e.require_disclaimer = true;
    e.set_snapshot(serde_json::from_value(json!({"platform":"other","computerName":name,"hardwareModel":"T","hardwareId":format!("HW-{name}"),"osName":"TestOS","osVersion":"1.0","osBuild":"1","architecture":"x","userName":"t","proPresenter":null,"dataFolder":"","supportFolder":"","fontFamilies":[],"capturedAt":util::now_rfc3339()})).unwrap());
    e
}
fn reload(s: &mut S, st: ToolSettings) -> Res<()> {
    st.save(&s.e.paths).map_err(err)?;
    s.e.settings = st;
    Ok(())
}
fn call(s: &mut S, cmd: &str, v: &Value, p: &Progress) -> Res<Value> {
    let c = Cancel::new();
    let paths = AppPaths::new(s.e.paths.root.clone(), s.e.paths.logs.clone());
    match cmd {
        "app_info" => {
            let e = &s.e;
            let system = e.snapshot().clone();
            let _ = SystemsStore::new(&e.paths).record_seen(&system, true);
            j(AppInfo {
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
                            Tier::Content => "content",
                            Tier::Setup => "setup",
                            Tier::Preferences => "preferences",
                        },
                        summary: c.summary(),
                        import_implication: c.import_implication(),
                    })
                    .collect(),
            })
        }
        "save_settings" => {
            let mut n: ToolSettings = a(v, "settings")?;
            n.disclaimer_version = s.e.settings.disclaimer_version;
            n.disclaimer_accepted_at = s.e.settings.disclaimer_accepted_at.clone();
            reload(s, n)?;
            Ok(Value::Null)
        }
        "suppress_advisory" => {
            let mut n = s.e.settings.clone();
            n.suppressed_advisories.insert(a(v, "id")?);
            reload(s, n)?;
            Ok(Value::Null)
        }
        "disclaimer_info" => {
            let st = &s.e.settings;
            j(disclaimer::text(st.disclaimer_accepted().then(|| st.disclaimer_accepted_at.clone()).flatten()))
        }
        "accept_disclaimer" => {
            let mut n = s.e.settings.clone();
            n.accept_disclaimer();
            let at = n.disclaimer_accepted_at.clone();
            reload(s, n)?;
            j(disclaimer::text(at))
        }
        "scan_live" => j(scan::scan_live(&s.e.locations)),
        "not_offered" => j(scan::not_offered(&s.e.locations)),
        "children" => {
            let id: Option<String> = a(v, "archiveId")?;
            let k = ItemKey::parse(&a::<String>(v, "key")?).map_err(err)?;
            j(match id {
                Some(i) => s.archives.get(&i).ok_or("That archive is no longer open. Open it again.")?.children(&k),
                None => scan::children(&s.e.locations, &k),
            })
        }
        "scan_external" => j(ReferenceScanner::new(&s.e.locations).scan(p, &c).map_err(err)?),
        "readiness" => j(facts::readiness(&s.e, false, vec![])),
        "destinations" => j(system::discover_destinations(&s.e.locations.home)
            .into_iter()
            .map(|(title, path)| Destination { title, info: system::destination_info(&path) })
            .collect::<Vec<_>>()),
        "destination_info" => j(system::destination_info(Path::new(&a::<String>(v, "path")?))),
        "rough_export_estimate" => {
            let st = speed::SpeedStore::load(&s.e.paths);
            j(speed::estimate_export(&st, &[(s.e.locations.docs.as_path(), a(v, "bytes")?)], a(v, "files")?, None, false, true))
        }
        "export_preflight" => {
            let req = export_request(a(v, "args")?)?;
            let mut pf = export::preflight(&s.e, &req, &roadie_core::support::RunLog::null()).map_err(err)?;
            pf.advisories = advisories::visible(&pf.advisories, &s.e.settings.suppressed_advisories);
            j(pf)
        }
        "export_run" => {
            let mut req = export_request(a(v, "args")?)?;
            if !req.dry_run {
                req.extras = Some(facts::show_extras(&s.e, false, false, p, &c));
            }
            let r = export::run(&s.e, &req, p, &c).map_err(err)?;
            if let Some(k) = &r.package {
                s.exports.insert(k.clone(), (req, r.preflight.files.clone()));
            }
            j(r)
        }
        "export_repair_check" => {
            let k: PathBuf = a(v, "package")?;
            let (r, f) = s.exports.get(&k).cloned().ok_or("x")?;
            j(repair::check_export(&s.e, &k, &r, Some(&f), p, &c).map_err(err)?)
        }
        "open_archive" => {
            let e = &s.e;
            let path: String = a(v, "path")?;
            let v = validate::open(e, Path::new(&path), p, &c).map_err(err)?;
            let local = e.snapshot();
            let m = &v.manifest;
            let systems = SystemsStore::new(&e.paths);
            let known = systems.find(&m.source.system_id());
            let _ = systems.record_seen(&m.source, false);
            let cats: BTreeSet<ItemCategory> = m.items.iter().map(|i| i.category).collect();
            let mut adv = advisories::versions(&m.source, local);
            adv.extend(advisories::cross_platform(m.source.platform, local.platform, &cats));
            adv.extend(advisories::show_extras(m, &facts::local(e, None)));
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
            let id = util::new_id();
            let out = OpenedArchive {
                id: id.clone(),
                path: v.original.clone(),
                manifest: v.manifest.clone(),
                versions: advisories::version_comparisons(&m.source, local),
                advisories: advisories::visible(&adv, &e.settings.suppressed_advisories),
                program_files: v.program_files.clone(),
                known_source: known,
                external_groups,
                nested_thumbnails: v.nested_thumbnail_items(),
            };
            let r = j(out);
            s.archives.insert(id, Arc::new(v));
            r
        }
        "close_archive" => {
            let id: String = a(v, "archiveId")?;
            s.archives.remove(&id);
            s.plans.remove(&id);
            Ok(Value::Null)
        }
        "import_plan" => {
            let g: PlanArgs = a(v, "args")?;
            let e = &s.e;
            let ar = s.archives.get(&g.archive_id).cloned().ok_or("That archive is no longer open. Open it again.")?;
            let sel = g.selection.iter().map(|x| ItemKey::parse(x)).collect::<Result<Vec<_>, _>>().map_err(err)?;
            let mut o = PlanOptions::new(g.default_policy, e.locations.home.clone());
            o.policies = g.policies;
            o.include_program_files = g.include_program_files;
            o.include_thumbnails = g.include_thumbnails;
            o.external.placements = g.placements;
            o.external.chosen_folder = g.chosen_folder.map(PathBuf::from);
            let plan = import::plan(e, &ar, &sel, &o, p, &c).map_err(err)?;
            let here = facts::local(e, None);
            let adv = import::review_advisories(e, &ar, &plan, &here, None);
            let b = g.extra_backup_folder.map(PathBuf::from);
            let estimate = import::estimate(e, &ar, &plan, b.as_deref(), false);
            let view = PlanView {
                estimate,
                summaries: plan.groups.iter().map(|g| (g.key.to_string(), g.action_summary())).collect(),
                write_count: plan.write_count(),
                write_bytes: plan.write_bytes(),
                displaced_count: plan.displaced_count(),
                advisories: advisories::visible(&adv, &e.settings.suppressed_advisories),
                space: import::check_space(e, &plan, b.as_deref()),
                plan: plan.clone(),
            };
            s.plans.insert(g.archive_id, plan);
            j(view)
        }
        "import_run" => {
            let g: ImportArgs = a(v, "args")?;
            let ar = s.archives.get(&g.archive_id).cloned().ok_or("closed")?;
            let plan = s.plans.get(&g.archive_id).cloned().ok_or("Compare with this computer first.")?;
            let req = ImportRequest {
                archive: &ar,
                plan,
                mode: g.mode,
                extra_backup_folder: g.extra_backup_folder.map(PathBuf::from),
                dry_run: g.dry_run,
                relink_links: g.relink_links,
            };
            j(import::run(&s.e, &req, p, &c).map_err(err)?)
        }
        "restore_list" => {
            let st = paths.restore_points();
            j(restore::list(&st).into_iter().map(|info| RestoreEntry { bytes: restore::size(&st, &info.id), info }).collect::<Vec<_>>())
        }
        "restore_undo" => {
            let q: Option<BTreeSet<u64>> = a(v, "seqs")?;
            j(restore::revert_selected(&s.e, &a::<String>(v, "id")?, q.as_ref(), p, &c).map_err(err)?)
        }
        "restore_contents" => j(recovery::contents(&s.e, &a::<String>(v, "id")?).map_err(err)?),
        "restore_check" => {
            let q: Option<BTreeSet<u64>> = a(v, "seqs")?;
            j(recovery::check(&s.e, &a::<String>(v, "id")?, q.as_ref(), p, &c).map_err(err)?)
        }
        "profiles_list" => j(ProfileStore::new(&paths).list()),
        "profile_save" => {
            let mut x: Profile = a(v, "profile")?;
            if x.id.is_empty() {
                x = Profile::new(&x.name, x.export.clone(), x.import.clone(), "t");
            }
            ProfileStore::new(&paths).save(&x).map_err(err)?;
            Ok(Value::Null)
        }
        "systems_list" => j(SystemsStore::new(&paths).list()),
        "cancel_task" | "reveal" => Ok(Value::Null),
        _ => Err(format!("Command {cmd} not found")),
    }
}
fn main() {
    let g: Vec<String> = std::env::args().collect();
    let mut s = S { e: mk(Path::new(&g[1]), &g[2]), archives: HashMap::new(), plans: HashMap::new(), exports: HashMap::new() };
    for l in std::io::stdin().lock().lines() {
        let q: Value = serde_json::from_str(&l.unwrap()).unwrap();
        let id = q["id"].clone();
        let i2 = id.clone();
        let p = Progress::new(move |u| {
            println!("{}", json!({"id":i2,"progress":u}));
        });
        let r = call(&mut s, q["cmd"].as_str().unwrap(), &q["args"], &p);
        println!(
            "{}",
            match r {
                Ok(x) => json!({"id":id,"ok":x}),
                Err(x) => json!({"id":id,"err":x}),
            }
        );
        std::io::stdout().flush().unwrap();
    }
}
