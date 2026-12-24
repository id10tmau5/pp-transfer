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

use roadie_core::engine::Engine;
use roadie_core::error::RoadieError;
use roadie_core::external::ReferenceScanner;
use roadie_core::import::ImportPlan;
use roadie_core::model::{AppPaths, ItemKey, Locations, Platform};
use roadie_core::settings::{Profile, ProfileStore, SystemsStore, ToolSettings};
use roadie_core::support::{Cancel, Progress};
use roadie_core::validate::ValidatedArchive;
use roadie_core::{disclaimer, export, facts, recovery, repair, restore, scan, system, ui, util};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashMap};
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

type Res<T> = Result<T, String>;

fn err(e: RoadieError) -> String {
    e.to_string()
}

/// An answer as JSON.
fn j<T: Serialize>(t: T) -> Res<Value> {
    serde_json::to_value(t).map_err(|e| e.to_string())
}
/// One argument of a command.
fn a<T: serde::de::DeserializeOwned>(v: &Value, k: &str) -> Res<T> {
    serde_json::from_value(v[k].clone()).map_err(|e| format!("invalid args `{k}`: {e}"))
}

struct S {
    e: Engine,
    archives: HashMap<String, Arc<ValidatedArchive>>,
    plans: HashMap<String, ImportPlan>,
    exports: HashMap<PathBuf, ui::MadeExport>,
}

impl S {
    fn plan(&self, id: &str) -> Res<ImportPlan> {
        self.plans.get(id).cloned().ok_or_else(|| "Compare with this computer first.".to_string())
    }

    fn archive(&self, id: &str) -> Res<Arc<ValidatedArchive>> {
        self.archives.get(id).cloned().ok_or_else(|| "That archive is no longer open. Open it again.".to_string())
    }
}

/// An engine whose folders are all inside `root`.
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
/// Runs one command, the way app/src-tauri/src/main.rs does.
fn call(s: &mut S, cmd: &str, v: &Value, p: &Progress, c: &Cancel) -> Res<Value> {
    let paths = AppPaths::new(s.e.paths.root.clone(), s.e.paths.logs.clone());
    match cmd {
        "app_info" => j(ui::app_info(&s.e)),
        "save_settings" => {
            let mut n: ToolSettings = a(v, "settings")?;
            n.disclaimer_version = s.e.settings.disclaimer_version;
            n.disclaimer_accepted_at = s.e.settings.disclaimer_accepted_at.clone();
            n.suppressed_advisories = s.e.settings.suppressed_advisories.clone();
            reload(s, n)?;
            Ok(Value::Null)
        }
        "show_all_notes" => {
            let mut n = s.e.settings.clone();
            n.suppressed_advisories.clear();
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
                Some(i) => s.archive(&i)?.children(&k),
                None => scan::children(&s.e.locations, &k),
            })
        }
        "scan_external" => j(ReferenceScanner::new(&s.e.locations).scan(p, c).map_err(err)?),
        "readiness" => j(facts::readiness(&s.e, false)),
        "destinations" => j(ui::destinations(&s.e)),
        "import_rooms" => j(ui::import_rooms(&s.e)),
        "destination_info" => j(system::destination_info(Path::new(&a::<String>(v, "path")?))),
        "rough_export_estimate" => j(ui::rough_export_estimate(&s.e, a(v, "docsBytes")?, a(v, "supportBytes")?, a(v, "files")?)),
        "export_preflight" => j(ui::export_preflight(&s.e, a(v, "args")?, c).map_err(err)?),
        "export_run" => {
            let (result, made) = ui::export_run(&s.e, a(v, "args")?, p, c).map_err(err)?;
            if let Some(package) = &result.package {
                s.exports.insert(package.clone(), made);
            }
            j(result)
        }
        "export_repair_check" => {
            let package: PathBuf = a(v, "package")?;
            j(ui::export_repair_check(&s.e, &package, s.exports.get(&package).cloned(), p, c).map_err(err)?)
        }
        "export_repair" => {
            let package: PathBuf = a(v, "package")?;
            let made = s.exports.remove(&package);
            j(ui::export_repair(&s.e, &package, made, p, c).map_err(err)?)
        }
        "import_repair_check" => {
            let ar = s.archive(&a::<String>(v, "archiveId")?)?;
            j(repair::check_import(&s.e, &ar, &a::<String>(v, "restoreId")?, p, c).map_err(err)?)
        }
        "import_repair" => {
            let ar = s.archive(&a::<String>(v, "archiveId")?)?;
            j(repair::repair_import(&s.e, &ar, &a::<String>(v, "restoreId")?, p, c).map_err(err)?)
        }
        "open_archive" => {
            let (view, archive) = ui::open_archive(&s.e, &a::<PathBuf>(v, "path")?, p, c).map_err(err)?;
            s.archives.insert(view.id.clone(), Arc::new(archive));
            j(view)
        }
        "close_archive" => {
            let id: String = a(v, "archiveId")?;
            s.archives.remove(&id);
            s.plans.remove(&id);
            Ok(Value::Null)
        }
        "import_plan" => {
            let args: ui::PlanArgs = a(v, "args")?;
            let id = args.archive_id.clone();
            let view = ui::import_plan(&s.e, &*s.archive(&id)?, args, p, c).map_err(err)?;
            s.plans.insert(id, view.plan.clone());
            j(view)
        }
        "import_cost" => {
            let (id, backup): (String, Option<PathBuf>) = (a(v, "archiveId")?, a(v, "extraBackupFolder")?);
            let (archive, plan) = (s.archive(&id)?, s.plan(&id)?);
            j(ui::import_cost(&s.e, &archive, &plan, backup.as_deref()))
        }
        "import_run" => {
            let args: ui::ImportArgs = a(v, "args")?;
            let plan = s.plan(&args.archive_id)?;
            j(ui::import_run(&s.e, &*s.archive(&args.archive_id)?, plan, args, p, c).map_err(err)?)
        }
        "restore_list" => j(ui::restore_list(&s.e)),
        "restore_undo" => {
            let q: Option<BTreeSet<u64>> = a(v, "seqs")?;
            j(restore::revert_selected(&s.e, &a::<String>(v, "id")?, q.as_ref(), p, c).map_err(err)?)
        }
        "restore_contents" => j(recovery::contents(&s.e, &a::<String>(v, "id")?).map_err(err)?),
        "restore_check" => {
            let q: Option<BTreeSet<u64>> = a(v, "seqs")?;
            j(recovery::check(&s.e, &a::<String>(v, "id")?, q.as_ref(), p, c).map_err(err)?)
        }
        "profiles_list" => j(ProfileStore::new(&paths).list()),
        "profile_save" => {
            let to: Option<PathBuf> = a(v, "backupFolder")?;
            j(ui::profile_save(&s.e, a(v, "profile")?, to.as_deref()).map_err(err)?)
        }
        "profile_delete" => j(ProfileStore::new(&paths).delete(&a::<Profile>(v, "profile")?).map_err(err)?),
        "profile_import" => j(ProfileStore::new(&paths).import_copy(&a::<PathBuf>(v, "path")?).map_err(err)?),
        "export_discard" => {
            let package: PathBuf = a(v, "package")?;
            s.exports.remove(&package);
            j(export::discard(&s.e, &package).map_err(err)?)
        }
        "restore_copy" => {
            let q: Option<BTreeSet<u64>> = a(v, "seqs")?;
            let (id, folder): (String, PathBuf) = (a(v, "id")?, a(v, "folder")?);
            j(recovery::extract(&s.e, &id, q.as_ref(), &folder, a(v, "includeCurrent")?, p, c).map_err(err)?)
        }
        "restore_delete" => j(restore::delete(&s.e, &a::<String>(v, "id")?).map_err(err)?),
        "scan_fonts" => j(ui::scan_fonts(&s.e, p, c).map_err(err)?),
        "system_update" => j(SystemsStore::new(&paths).update(&a(v, "system")?).map_err(err)?),
        "fleet_snapshot" => j(ui::fleet_snapshot(&s.e, a(v, "nickname")?, a(v, "folder")?).map_err(err)?),
        "fleet_compare" => j(ui::fleet_compare(&a::<Vec<PathBuf>>(v, "paths")?).map_err(err)?),
        "save_text" => j(ui::save_text(&s.e, &a::<PathBuf>(v, "path")?, &a::<String>(v, "text")?).map_err(err)?),
        "layout_report" => j(ui::layout_report(&s.e, p, c)),
        "systems_list" => j(SystemsStore::new(&paths).list()),
        "reveal" => Ok(Value::Null),
        _ => Err(format!("Command {cmd} not found")),
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mut s = S { e: mk(Path::new(&args[1]), &args[2]), archives: HashMap::new(), plans: HashMap::new(), exports: HashMap::new() };
    // Reading happens on its own thread, so "cancel_task" reaches a task
    // that's still running.
    let current = Arc::new(Mutex::new(Cancel::new()));
    let (tx, rx) = std::sync::mpsc::channel::<Value>();
    let running = current.clone();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            let q: Value = serde_json::from_str(&line).unwrap();
            if q["cmd"] == "cancel_task" {
                running.lock().unwrap().cancel();
                println!("{}", json!({"id": q["id"], "ok": null}));
            } else if tx.send(q).is_err() {
                break;
            }
        }
    });
    for q in rx {
        let id = q["id"].clone();
        let shown = id.clone();
        let progress = Progress::new(move |u| println!("{}", json!({"id": shown, "progress": u})));
        let cancel = Cancel::new();
        *current.lock().unwrap() = cancel.clone();
        let answer = match call(&mut s, q["cmd"].as_str().unwrap(), &q["args"], &progress, &cancel) {
            Ok(x) => json!({"id": id, "ok": x}),
            Err(x) => json!({"id": id, "err": x}),
        };
        println!("{answer}");
        std::io::stdout().flush().unwrap();
    }
}
