// =============================================================================
// File        : engine.rs
// Project     : Roadie for ProPresenter (https://github.com/id10tmau5/roadie-pp)
// Description : End-to-end tests of the engine on throwaway folders: export,
//               verification and tamper detection, zips (including "zip
//               slip"), every import policy, rollback after a failure,
//               interrupted-import recovery, undo and undo-of-undo, outside
//               files with link updates, the free-space preflight, and one
//               regression test for every defect found in review.
// Author      : Rocky Cooper (id10tmau5)
// Version     : 1.0.0
// Created     : 2026-12-21
// License     : MIT
// =============================================================================

use roadie_core::engine::Engine;
use roadie_core::error::RoadieError;
use roadie_core::export::{self, ExportRequest};
use roadie_core::external::{ExternalPlacement, ReferenceScanner};
use roadie_core::import::{self, FileState, ImportRequest, PlanOptions};
use roadie_core::model::{AppPaths, ItemCategory, ItemKey, Locations, Platform, Tier};
use roadie_core::restore::{self, RestoreReason, RestoreStatus};
use roadie_core::settings::{ConflictPolicy, ToolSettings, TransferMode};
use roadie_core::space::{self, SpaceNeed};
use roadie_core::support::{Cancel, Progress, RunLog};
use roadie_core::system::SystemSnapshot;
use roadie_core::{relink, repair, util, validate};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

struct Fx {
    root: PathBuf,
    engine: Engine,
    running: Arc<AtomicBool>,
}

impl Drop for Fx {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn snapshot(name: &str) -> SystemSnapshot {
    SystemSnapshot {
        platform: Platform::current(),
        computer_name: name.into(),
        hardware_model: "Test".into(),
        hardware_id: format!("HW-{name}"),
        os_name: "TestOS".into(),
        os_version: "1.0".into(),
        os_build: "1".into(),
        architecture: "x".into(),
        user_name: "tester".into(),
        pro_presenter: None,
        data_folder: String::new(),
        support_folder: String::new(),
        font_families: vec![],
        captured_at: util::now_rfc3339(),
    }
}

fn fixture(name: &str) -> Fx {
    let root = std::env::temp_dir().join(format!("roadie-it-{name}-{}", &util::new_id()[..8]));
    let home = root.join("home");
    let loc = Locations {
        platform: Platform::current(),
        home: home.clone(),
        docs: home.join("Documents/ProPresenter"),
        support: home.join("Library/Application Support/RenewedVision/ProPresenter"),
        prefs: None,
    };
    fs::create_dir_all(&loc.docs).unwrap();
    fs::create_dir_all(&loc.support).unwrap();
    let app = root.join("app");
    let running = Arc::new(AtomicBool::new(false));
    let r = running.clone();
    let mut engine =
        Engine::new(loc, AppPaths::new(app.clone(), app.join("Logs")), ToolSettings::default(), Arc::new(move || r.load(Ordering::SeqCst)));
    engine.allow_root = true;
    engine.set_snapshot(snapshot(name));
    engine.paths.ensure().unwrap();
    Fx { root, engine, running }
}

fn write(p: &Path, data: &[u8]) {
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, data).unwrap();
}

/// Every file under a folder: relative path -> contents.
fn tree(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut out = BTreeMap::new();
    for f in roadie_core::scan::walk(dir).files {
        out.insert(f.relative.clone(), fs::read(&f.path).unwrap());
    }
    out
}

fn show(fx: &Fx) {
    let d = &fx.engine.locations.docs;
    write(&d.join("Themes/Lower Third.pro"), b"theme-v1");
    write(&d.join("Themes/Sermon.pro"), b"sermon-v1");
    write(&d.join("Libraries/Default/Amazing Grace.pro"), b"song-v1");
    write(&d.join("Playlists/Sunday.proplaylist"), b"playlist");
    write(&d.join("Media/loop.mov"), &vec![7u8; 300_000]);
}

fn key(s: &str) -> ItemKey {
    ItemKey::parse(s).unwrap()
}

fn export_to(fx: &Fx, sel: &[&str], dest: &Path, zip: bool) -> export::ExportResult {
    fs::create_dir_all(dest).unwrap();
    let mut req = ExportRequest::new(sel.iter().map(|s| key(s)).collect(), dest.to_path_buf());
    req.also_zip = zip;
    req.mode = TransferMode::Advanced;
    export::run(&fx.engine, &req, &Progress::silent(), &Cancel::new()).unwrap()
}

fn open(fx: &Fx, p: &Path) -> Result<validate::ValidatedArchive, RoadieError> {
    validate::open(&fx.engine, p, &Progress::silent(), &Cancel::new())
}

fn revert(engine: &Engine, id: &str, progress: &Progress, cancel: &Cancel) -> Result<restore::RestorePointInfo, RoadieError> {
    restore::revert_selected(engine, id, None, progress, cancel)
}

fn import_all(fx: &Fx, a: &validate::ValidatedArchive, sel: &[&str], policy: ConflictPolicy) -> import::ImportResult {
    let opts = PlanOptions::new(policy, fx.engine.locations.home.clone());
    let plan =
        import::plan(&fx.engine, a, &sel.iter().map(|s| key(s)).collect::<Vec<_>>(), &opts, &Progress::silent(), &Cancel::new()).unwrap();
    let req = ImportRequest { archive: a, plan, extra_backup_folder: None, dry_run: false, relink_links: false };
    import::run(&fx.engine, &req, &Progress::silent(), &Cancel::new()).unwrap()
}

#[test]
fn export_verify_and_tamper_detection() {
    let src = fixture("src");
    show(&src);
    let out = src.root.join("out");
    let r = export_to(&src, &["docs/Themes", "docs/Libraries", "docs/Media"], &out, true);
    let pkg = r.package.unwrap();
    let a = open(&src, &pkg).unwrap();
    assert_eq!(a.manifest.total_files, 4);
    assert!(pkg.join("PROVENANCE.txt").exists());
    drop(a);

    // zip copy opens and matches
    let z = open(&src, r.zip.as_ref().unwrap()).unwrap();
    assert_eq!(z.manifest.total_files, 4);
    let unpacked = z.extracted_to.clone().unwrap();
    drop(z);
    assert!(!unpacked.exists(), "temporary unzip folder is removed");

    // changed file
    let victim = pkg.join("payload/docs/Themes/Sermon.pro");
    fs::write(&victim, b"sermon-EVIL").unwrap();
    assert!(matches!(open(&src, &pkg), Err(RoadieError::ChecksumMismatch(_))));
    fs::write(&victim, b"sermon-v1").unwrap();
    // extra file
    write(&pkg.join("payload/docs/Themes/extra.pro"), b"x");
    assert!(matches!(open(&src, &pkg), Err(RoadieError::UnexpectedFiles(_))));
    fs::remove_file(pkg.join("payload/docs/Themes/extra.pro")).unwrap();
    // edited manifest
    let m = pkg.join("Manifest.json");
    let text = fs::read_to_string(&m).unwrap().replace("\"advanced\"", "\"basic\"");
    fs::write(&m, text).unwrap();
    assert_eq!(open(&src, &pkg).unwrap_err(), RoadieError::ArchiveTampered);
}

#[test]
fn zip_slip_is_refused() {
    let fx = fixture("zipslip");
    let bad = fx.root.join("evil.zip");
    {
        let f = fs::File::create(&bad).unwrap();
        let mut z = zip::ZipWriter::new(f);
        z.start_file("Show.roadie/../../escape.txt", zip::write::SimpleFileOptions::default()).unwrap();
        use std::io::Write;
        z.write_all(b"pwned").unwrap();
        z.finish().unwrap();
    }
    assert!(matches!(open(&fx, &bad), Err(RoadieError::UnsafePath(_))));
    assert!(!fx.root.join("escape.txt").exists());
}

#[test]
fn guards_before_anything_is_written() {
    let fx = fixture("guards");
    show(&fx);
    let req = ExportRequest::new(vec![], fx.root.join("out"));
    assert_eq!(
        export::run(&fx.engine, &req, &Progress::silent(), &Cancel::new()).unwrap_err().to_string(),
        RoadieError::NothingSelected.to_string()
    );

    fx.running.store(true, Ordering::SeqCst);
    fs::create_dir_all(fx.root.join("out")).unwrap();
    let req = ExportRequest::new(vec![key("docs/Themes")], fx.root.join("out"));
    assert_eq!(export::run(&fx.engine, &req, &Progress::silent(), &Cancel::new()).unwrap_err(), RoadieError::ProPresenterRunning);
    fx.running.store(false, Ordering::SeqCst);

    let inside = ExportRequest::new(vec![key("docs/Themes")], fx.engine.locations.docs.clone());
    assert_eq!(
        export::run(&fx.engine, &inside, &Progress::silent(), &Cancel::new()).unwrap_err(),
        RoadieError::DestinationInsideProPresenter
    );

    let mut dry = ExportRequest::new(vec![key("docs/Themes")], fx.root.join("out"));
    dry.dry_run = true;
    let r = export::run(&fx.engine, &dry, &Progress::silent(), &Cancel::new()).unwrap();
    assert!(r.dry_run && r.package.is_none());
    assert_eq!(fs::read_dir(fx.root.join("out")).unwrap().count(), 0);
}

#[test]
fn free_space_check_stops_early_with_a_clear_message() {
    let fx = fixture("space");
    let report =
        space::check(&[SpaceNeed::new("Export archive", &fx.root, u64::MAX / 4), SpaceNeed::new("Zip copy of the archive", &fx.root, 1)]);
    assert!(!report.ok());
    assert_eq!(report.drives.len(), 1, "needs on one drive are added together");
    let msg = report.error().unwrap().to_string();
    assert!(msg.contains("Not enough free space, so nothing was changed"));
    assert!(msg.contains("Export archive") && msg.contains("Zip copy"));
    assert!(space::check(&[SpaceNeed::new("small", &fx.root, 10)]).ok());
}

#[test]
fn replace_then_undo_then_redo() {
    let src = fixture("rsrc");
    show(&src);
    let pkg = export_to(&src, &["docs/Themes", "docs/Libraries"], &src.root.join("out"), false).package.unwrap();

    let dst = fixture("rdst");
    let d = dst.engine.locations.docs.clone();
    write(&d.join("Themes/Lower Third.pro"), b"theme-OLD");
    write(&d.join("Themes/Local Only.pro"), b"mine");
    write(&d.join("Themes/Sermon.pro"), b"sermon-v1");
    let before = tree(&d);

    let a = open(&dst, &pkg).unwrap();
    let opts = PlanOptions::new(ConflictPolicy::Replace, dst.engine.locations.home.clone());
    let plan =
        import::plan(&dst.engine, &a, &[key("docs/Themes"), key("docs/Libraries")], &opts, &Progress::silent(), &Cancel::new()).unwrap();
    let themes = plan.groups.iter().find(|g| g.key == key("docs/Themes")).unwrap();
    assert_eq!(themes.changed_count(), 1);
    assert_eq!(themes.identical_count(), 1);
    assert_eq!(themes.existing_only, vec!["Local Only.pro".to_string()]);
    assert!(plan.groups.iter().any(|g| g.files.iter().any(|f| f.state == FileState::New)));

    let res = import_all(&dst, &a, &["docs/Themes", "docs/Libraries"], ConflictPolicy::Replace);
    assert_eq!(res.written, 2);
    assert_eq!(res.displaced, 1);
    assert_eq!(fs::read(d.join("Themes/Lower Third.pro")).unwrap(), b"theme-v1");
    assert_eq!(fs::read(d.join("Themes/Local Only.pro")).unwrap(), b"mine");
    let after = tree(&d);

    let rp = res.restore_point.unwrap();
    let undo = revert(&dst.engine, &rp.id, &Progress::silent(), &Cancel::new()).unwrap();
    assert_eq!(tree(&d), before, "undo restores exactly");
    revert(&dst.engine, &undo.id, &Progress::silent(), &Cancel::new()).unwrap();
    assert_eq!(tree(&d), after, "undoing the undo re-applies the import");
    // The import is back, so it can be undone again, but only once.
    revert(&dst.engine, &rp.id, &Progress::silent(), &Cancel::new()).unwrap();
    assert_eq!(tree(&d), before);
    assert!(revert(&dst.engine, &rp.id, &Progress::silent(), &Cancel::new()).is_err(), "nothing left to undo");
}

#[test]
fn keep_existing_and_clear_and_replace() {
    let src = fixture("ksrc");
    show(&src);
    let pkg = export_to(&src, &["docs/Themes"], &src.root.join("out"), false).package.unwrap();

    let dst = fixture("kdst");
    let d = dst.engine.locations.docs.clone();
    write(&d.join("Themes/Lower Third.pro"), b"theme-OLD");
    write(&d.join("Themes/Local Only.pro"), b"mine");
    let before = tree(&d);
    let a = open(&dst, &pkg).unwrap();

    let r = import_all(&dst, &a, &["docs/Themes"], ConflictPolicy::KeepExisting);
    assert_eq!(fs::read(d.join("Themes/Lower Third.pro")).unwrap(), b"theme-OLD");
    assert_eq!(fs::read(d.join("Themes/Sermon.pro")).unwrap(), b"sermon-v1");
    revert(&dst.engine, &r.restore_point.unwrap().id, &Progress::silent(), &Cancel::new()).unwrap();
    assert_eq!(tree(&d), before);

    let r = import_all(&dst, &a, &["docs/Themes"], ConflictPolicy::ClearAndReplace);
    assert_eq!(tree(&d.join("Themes")), tree(&src.engine.locations.docs.join("Themes")), "exact copy of the source");
    revert(&dst.engine, &r.restore_point.unwrap().id, &Progress::silent(), &Cancel::new()).unwrap();
    assert_eq!(tree(&d), before);
}

#[test]
fn failure_mid_import_rolls_everything_back() {
    let src = fixture("fsrc");
    show(&src);
    let pkg = export_to(&src, &["docs/Themes", "docs/Libraries"], &src.root.join("out"), false).package.unwrap();
    let dst = fixture("fdst");
    let d = dst.engine.locations.docs.clone();
    write(&d.join("Themes/Lower Third.pro"), b"theme-OLD");
    let before = tree(&d);

    let a = open(&dst, &pkg).unwrap();
    let opts = PlanOptions::new(ConflictPolicy::Replace, dst.engine.locations.home.clone());
    let plan =
        import::plan(&dst.engine, &a, &[key("docs/Themes"), key("docs/Libraries")], &opts, &Progress::silent(), &Cancel::new()).unwrap();
    // The last file vanishes after planning: the import fails part-way.
    let last = plan.groups.last().unwrap().files.last().unwrap().source.clone();
    fs::remove_file(&last).unwrap();
    let req = ImportRequest { archive: &a, plan, extra_backup_folder: None, dry_run: false, relink_links: false };
    let err = import::run(&dst.engine, &req, &Progress::silent(), &Cancel::new()).unwrap_err();
    assert!(matches!(err, RoadieError::RolledBack(_)), "{err}");
    assert_eq!(tree(&d), before, "nothing changed");
    let infos = restore::list(&dst.engine.paths.restore_points());
    assert!(infos.iter().any(|i| i.status == RestoreStatus::RolledBack));
}

#[test]
fn interrupted_import_can_be_rolled_back() {
    let fx = fixture("intr");
    let d = fx.engine.locations.docs.clone();
    write(&d.join("Themes/a.pro"), b"old");
    let before = tree(&d);
    let id = {
        let log = RunLog::null();
        let mut rp = restore::RestorePoint::create(&fx.engine.paths.restore_points(), RestoreReason::Import, "t", "pc", None).unwrap();
        let mut w = restore::ChangeWriter::new(&mut rp, &log, None);
        w.displace(&d.join("Themes/a.pro"), restore::Op::Replaced, &Cancel::new()).unwrap();
        let src = fx.root.join("new.pro");
        write(&src, b"new");
        w.place(&src, &d.join("Themes/a.pro"), None, &Progress::silent(), &Cancel::new()).unwrap();
        w.ensure_parents(&d.join("Deep/Er/b.pro"), true, &Cancel::new()).unwrap();
        w.record_added(&d.join("Deep/Er/b.pro"), "0").unwrap();
        write(&d.join("Deep/Er/b.pro"), b"b");
        rp.info.id.clone() // "power loss": never committed
    };
    let pending = restore::interrupted(&fx.engine.paths.restore_points());
    assert_eq!(pending.len(), 1);
    revert(&fx.engine, &id, &Progress::silent(), &Cancel::new()).unwrap();
    assert_eq!(tree(&d), before);
    assert!(!d.join("Deep").exists(), "folders it created are removed");
}

#[test]
fn import_dry_run_changes_nothing() {
    let src = fixture("dsrc");
    show(&src);
    let pkg = export_to(&src, &["docs/Themes"], &src.root.join("out"), false).package.unwrap();
    let dst = fixture("ddst");
    let a = open(&dst, &pkg).unwrap();
    let opts = PlanOptions::new(ConflictPolicy::ClearAndReplace, dst.engine.locations.home.clone());
    let plan = import::plan(&dst.engine, &a, &[key("docs/Themes")], &opts, &Progress::silent(), &Cancel::new()).unwrap();
    let req = ImportRequest { archive: &a, plan, extra_backup_folder: None, dry_run: true, relink_links: false };
    let r = import::run(&dst.engine, &req, &Progress::silent(), &Cancel::new()).unwrap();
    assert!(r.dry_run && r.space.is_some());
    assert!(tree(&dst.engine.locations.docs).is_empty());
    assert!(restore::list(&dst.engine.paths.restore_points()).is_empty());
}

/// A tiny protobuf: { 1: { 1: URL{ 1: abs, 4: {1: root, 2: path} } }, 3: "notes <abs>" }
fn pro_with_link(abs: &str) -> Vec<u8> {
    fn ld(field: u8, body: &[u8]) -> Vec<u8> {
        let mut v = vec![(field << 3) | 2];
        v.extend(roadie_core::decoders::encode_varint(body.len() as u64));
        v.extend_from_slice(body);
        v
    }
    let local = relink::encode_local(relink::LocalRoot::Downloads, "pp-test/bg one.png");
    let mut url = ld(1, abs.as_bytes());
    url.extend(ld(4, &local));
    let media = ld(1, &url);
    let mut top = ld(1, &media);
    top.extend(ld(3, format!("notes {abs}").as_bytes()));
    top
}

#[test]
fn outside_files_land_in_a_chosen_folder_and_links_follow() {
    let src = fixture("osrc");
    let outside = src.engine.locations.home.join("Downloads/pp-test/bg one.png");
    write(&outside, b"PNGDATA");
    let abs = relink::url_variants(&outside.to_string_lossy()).into_iter().find(|u| u.contains("%20")).unwrap();
    let pro = pro_with_link(&abs);
    write(&src.engine.locations.docs.join("Libraries/Default/Song.pro"), &pro);

    let found = ReferenceScanner::new(&src.engine.locations).scan(&Progress::silent(), &Cancel::new()).unwrap();
    assert_eq!(found.references.len(), 1, "{:?}", found.references);
    let mut refs = found.references.clone();
    refs[0].included = true;
    assert_eq!(refs[0].group_key(), "external/downloads");

    let out = src.root.join("out");
    fs::create_dir_all(&out).unwrap();
    let mut req = ExportRequest::new(vec![key("docs/Libraries")], out.clone());
    req.external_references = refs;
    let pkg = export::run(&src.engine, &req, &Progress::silent(), &Cancel::new()).unwrap().package.unwrap();
    assert!(pkg.join("EXTERNAL-FILES.txt").exists());

    let dst = fixture("odst");
    let chosen = dst.root.join("Show Media");
    fs::create_dir_all(&chosen).unwrap();
    let a = open(&dst, &pkg).unwrap();
    let mut opts = PlanOptions::new(ConflictPolicy::Replace, dst.engine.locations.home.clone());
    opts.external.chosen_folder = Some(chosen.clone());
    opts.external.placements.insert("external/downloads".into(), ExternalPlacement::ChosenFolder);
    let sel = vec![key("docs/Libraries"), key("external/downloads")];
    let plan = import::plan(&dst.engine, &a, &sel, &opts, &Progress::silent(), &Cancel::new()).unwrap();
    let req = ImportRequest { archive: &a, plan, extra_backup_folder: None, dry_run: false, relink_links: true };
    let r = import::run(&dst.engine, &req, &Progress::silent(), &Cancel::new()).unwrap();

    let landed = chosen.join("downloads/pp-test/bg one.png");
    assert_eq!(fs::read(&landed).unwrap(), b"PNGDATA");
    let s = r.relink.unwrap();
    assert_eq!(s.links_changed, 1, "{s:?}");
    let song = dst.engine.locations.docs.join("Libraries/Default/Song.pro");
    let now = fs::read(&song).unwrap();
    assert!(String::from_utf8_lossy(&now).contains("Show%20Media/downloads/pp-test/bg%20one.png"), "link points at the new place");
    assert!(String::from_utf8_lossy(&now).contains(&format!("notes {abs}")), "plain text is never rewritten");

    revert(&dst.engine, &r.restore_point.unwrap().id, &Progress::silent(), &Cancel::new()).unwrap();
    assert!(!song.exists() && !landed.exists(), "undo removes what the import added");
}

#[test]
fn partial_restore_check_and_copy_out() {
    use roadie_core::recovery::{self, ChangeKind, ConflictKind};
    use std::collections::BTreeSet;

    let src = fixture("psrc");
    show(&src);
    let pkg = export_to(&src, &["docs/Themes", "docs/Libraries"], &src.root.join("out"), false).package.unwrap();
    let dst = fixture("pdst");
    let d = dst.engine.locations.docs.clone();
    write(&d.join("Themes/Lower Third.pro"), b"theme-OLD");
    write(&d.join("Themes/Local Only.pro"), b"mine");
    let before = tree(&d);
    let a = open(&dst, &pkg).unwrap();
    let r = import_all(&dst, &a, &["docs/Themes", "docs/Libraries"], ConflictPolicy::ClearAndReplace);
    let id = r.restore_point.unwrap().id;

    // Every file is its own change, with its details recorded.
    let c = recovery::contents(&dst.engine, &id).unwrap();
    let removed: Vec<_> = c.changes.iter().filter(|x| x.kind == ChangeKind::Removed).collect();
    assert_eq!(removed.len(), 1);
    assert_eq!(c.changes.iter().filter(|x| x.kind == ChangeKind::Replaced).count(), 1, "removed, then written again");
    let local_only = removed.iter().find(|x| x.file_name == "Local Only.pro").unwrap();
    assert_eq!(local_only.item.as_deref(), Some("docs/Themes"));
    assert_eq!(local_only.extension, "pro");
    assert_eq!(local_only.meta.size, 4);
    assert!(local_only.meta.modified.is_some());
    assert!(!local_only.meta.drive.is_empty());
    let added: Vec<_> = c.changes.iter().filter(|x| x.kind == ChangeKind::Added).collect();
    assert_eq!(added.len(), 2, "one row per file");

    // Edited after the import: the check says so.
    write(&d.join("Libraries/Default/Amazing Grace.pro"), b"edited later");
    let conflicts = recovery::check(&dst.engine, &id, None, &Progress::silent(), &Cancel::new()).unwrap();
    assert!(conflicts.iter().any(|x| x.problem == ConflictKind::ChangedSinceImport && x.path.ends_with("Amazing Grace.pro")));

    // Copy out for inspection: nothing in ProPresenter changes.
    let inspect = dst.root.join("inspect");
    fs::create_dir_all(&inspect).unwrap();
    let now = tree(&d);
    let all: BTreeSet<u64> = c.changes.iter().map(|x| x.seq).collect();
    let x = recovery::extract(&dst.engine, &id, Some(&all), &inspect, true, &Progress::silent(), &Cancel::new()).unwrap();
    assert_eq!(tree(&d), now);
    assert_eq!(fs::read(x.folder.join("before/ProPresenter data/Themes/Local Only.pro")).unwrap(), b"mine");
    assert_eq!(fs::read(x.folder.join("after/ProPresenter data/Libraries/Default/Amazing Grace.pro")).unwrap(), b"edited later");
    assert!(x.folder.join("REPORT.md").exists() && x.folder.join("Checksums.sha256").exists());

    // Put back just one file.
    let one: BTreeSet<u64> = [local_only.seq].into();
    restore::revert_selected(&dst.engine, &id, Some(&one), &Progress::silent(), &Cancel::new()).unwrap();
    assert_eq!(fs::read(d.join("Themes/Local Only.pro")).unwrap(), b"mine");
    assert_eq!(fs::read(d.join("Themes/Lower Third.pro")).unwrap(), b"theme-v1", "the rest is untouched");
    let info = restore::list(&dst.engine.paths.restore_points()).into_iter().find(|i| i.id == id).unwrap();
    assert_eq!(info.status, RestoreStatus::PartlyReverted);
    assert!(restore::revert_selected(&dst.engine, &id, Some(&one), &Progress::silent(), &Cancel::new()).is_err(), "already undone");

    // Then the rest: back to exactly how it was (except the later edit,
    // which goes into the new restore point).
    write(&d.join("Libraries/Default/Amazing Grace.pro"), b"song-v1");
    revert(&dst.engine, &id, &Progress::silent(), &Cancel::new()).unwrap();
    assert_eq!(tree(&d), before);
    let info = restore::list(&dst.engine.paths.restore_points()).into_iter().find(|i| i.id == id).unwrap();
    assert_eq!(info.status, RestoreStatus::Reverted);
}

#[test]
fn export_repair_redoes_only_changed_files_and_reverifies() {
    use roadie_core::repair::{self, Suggestion};

    let src = fixture("xrep");
    show(&src);
    let out = src.root.join("out");
    let r = export_to(&src, &["docs/Themes", "docs/Media"], &out, true);
    let pkg = r.package.unwrap();
    let zip = r.zip.unwrap();
    let req = {
        let mut q = ExportRequest::new(vec![key("docs/Themes"), key("docs/Media")], out.clone());
        q.also_zip = true;
        q
    };
    let d = &src.engine.locations.docs;
    let (p, c) = (Progress::silent(), Cancel::new());

    // Nothing changed yet.
    let check = repair::check_export(&src.engine, &pkg, &req, Some(&r.preflight.files), &p, &c).unwrap();
    assert_eq!(check.suggestion, Suggestion::NothingToDo);

    // ProPresenter edits one file and adds another.
    write(&d.join("Themes/Sermon.pro"), b"sermon-v2, edited");
    write(&d.join("Themes/New.pro"), b"new theme");
    let check = repair::check_export(&src.engine, &pkg, &req, Some(&r.preflight.files), &p, &c).unwrap();
    assert_eq!(check.changed, vec!["docs/Themes/Sermon.pro".to_string()]);
    assert_eq!(check.added, vec!["docs/Themes/New.pro".to_string()]);
    assert_eq!(check.suggestion, Suggestion::Repair);
    // Without the original file list every file is checksummed: same answer.
    let slow = repair::check_export(&src.engine, &pkg, &req, None, &p, &c).unwrap();
    assert_eq!((slow.changed.clone(), slow.added.clone(), slow.quick), (check.changed.clone(), check.added.clone(), false));

    let fixed = repair::repair_export(&src.engine, &pkg, &req, Some(&r.preflight.files), &p, &c).unwrap();
    assert_eq!(fixed.package, pkg, "same name, swapped in place");
    assert_eq!(fixed.redone, 2);
    // The repaired archive passes full verification and holds the new content.
    let a = open(&src, &pkg).unwrap();
    assert_eq!(fs::read(a.payload().join("docs/Themes/Sermon.pro")).unwrap(), b"sermon-v2, edited");
    assert_eq!(fs::read(a.payload().join("docs/Media/loop.mov")).unwrap(), vec![7u8; 300_000]);
    assert!(a.manifest.notes.as_deref().unwrap_or_default().contains("Repaired"));
    // The zip was rebuilt in place and verifies too, with a matching .sha256.
    assert!(open(&src, &zip).is_ok());
    let sum = fs::read_to_string(format!("{}.sha256", zip.display())).unwrap();
    assert!(sum.ends_with(&format!("  {}\n", zip.file_name().unwrap().to_string_lossy())));
    // No leftovers beside it.
    let names: Vec<String> = fs::read_dir(&out).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    assert_eq!(names.len(), 3, "{names:?}");
}

#[test]
fn import_repair_puts_back_changed_files_and_can_be_undone() {
    use roadie_core::repair::{self, Suggestion};

    let src = fixture("irep-s");
    show(&src);
    let pkg = export_to(&src, &["docs/Themes", "docs/Libraries"], &src.root.join("out"), false).package.unwrap();
    let dst = fixture("irep-d");
    let d = dst.engine.locations.docs.clone();
    let a = open(&dst, &pkg).unwrap();
    let id = import_all(&dst, &a, &["docs/Themes", "docs/Libraries"], ConflictPolicy::Replace).restore_point.unwrap().id;
    let good = tree(&d);
    let (p, c) = (Progress::silent(), Cancel::new());
    assert_eq!(repair::check_import(&dst.engine, &a, &id, &p, &c).unwrap().suggestion, Suggestion::NothingToDo);

    // ProPresenter saves over one imported file and deletes another.
    write(&d.join("Themes/Lower Third.pro"), b"saved over by ProPresenter");
    fs::remove_file(d.join("Libraries/Default/Amazing Grace.pro")).unwrap();
    let check = repair::check_import(&dst.engine, &a, &id, &p, &c).unwrap();
    assert_eq!(check.items.len(), 2);
    assert!(check.items.iter().all(|i| i.repairable));
    assert_eq!(check.suggestion, Suggestion::Repair);

    let r = repair::repair_import(&dst.engine, &a, &id, &p, &c).unwrap();
    assert_eq!(r.repaired, 2);
    assert_eq!(tree(&d), good, "back to exactly what the import wrote");
    assert!(repair::check_import(&dst.engine, &a, &id, &p, &c).unwrap().items.is_empty());

    // The repair has its own restore point: undoing it brings back the bad state.
    revert(&dst.engine, &r.restore_point.id, &p, &c).unwrap();
    assert_eq!(fs::read(d.join("Themes/Lower Third.pro")).unwrap(), b"saved over by ProPresenter");
    assert!(!d.join("Libraries/Default/Amazing Grace.pro").exists());
}

#[test]
fn nothing_changes_until_the_disclaimer_is_accepted() {
    use roadie_core::error::RoadieError;
    let mut src = fixture("disc");
    show(&src);
    src.engine.require_disclaimer = true;
    let out = src.root.join("out");
    let req = ExportRequest::new(vec![key("docs/Themes")], out.clone());
    let (p, c) = (Progress::silent(), Cancel::new());
    assert!(matches!(export::run(&src.engine, &req, &p, &c), Err(RoadieError::DisclaimerNotAccepted)));
    assert!(!out.exists() || fs::read_dir(&out).unwrap().next().is_none(), "nothing written");
    // Accepting records the version and time; then it works.
    src.engine.settings.accept_disclaimer();
    assert!(src.engine.settings.disclaimer_accepted());
    fs::create_dir_all(&out).unwrap();
    assert!(export::run(&src.engine, &req, &p, &c).unwrap().package.is_some());
    // A newer disclaimer version asks again.
    src.engine.settings.disclaimer_version = 0;
    assert!(!src.engine.settings.disclaimer_accepted());
}

/// ProPresenter 22 on a Mac: a classic workspace, two cloud workspaces and
/// ProPresenter's own program files, as on a real Mac.
fn mac22(fx: &Fx) {
    let s = &fx.engine.locations.support;
    let w = s.join("UserWorkspaces/ProPresenter");
    write(&w.join("Libraries/Presentations/Song.pro"), b"song");
    write(&w.join("Playlists/Sunday"), b"playlist");
    write(&w.join("Themes/Worship/Assets/bg.jpg"), b"bg");
    write(&w.join("Media/Assets/loop.mov"), b"movie");
    write(&w.join("Presets/Effect/blur"), b"preset");
    write(&w.join("Configuration/Stage"), b"stage");
    for id in ["e8a6", "ea5a"] {
        let c = s.join("Workspaces").join(id);
        write(&c.join("workspace.cloud"), b"cloud");
        write(&c.join("DocumentStore/db.sqlite3"), b"cloud-db");
        write(&c.join("Thumbnails/t.png"), b"thumb");
    }
    write(&s.join("Workspaces/registry-v1.sqlite3"), b"registry");
    write(&s.join("Helpers/Workspaces/helper"), b"\xCF\xFA\xED\xFEbinary");
    write(&s.join("ResiStreamingEngine/Cache/x"), b"cache");
    write(&s.join("RVBibles/v2/KJV.rvbible"), b"bible");
}

/// ProPresenter 22.1 on Windows: a local workspace database and preference
/// files, as on the trial install.
fn win22(fx: &Fx) {
    let s = &fx.engine.locations.support;
    let ws = s.join("Workspaces/17443716-3c04-4342-a07e-0ab20a7fcaaa");
    write(&ws.join("DocumentStore/workspace-v1.sqlite3"), b"local-db");
    write(&ws.join("MediaStore/000004.log"), b"media-index");
    write(&ws.join("Media/Assets/a.jpg"), b"jpg");
    write(&ws.join("Thumbnails/t1.png"), b"thumb");
    write(&s.join("Workspaces/registry-v1.sqlite3"), b"registry");
    write(&s.join("Preferences/AppPreferences.proPref"), b"app");
    write(&s.join("Preferences/NetworkPreferences.proPref"), b"remote password");
}

fn catalog(fx: &Fx) -> BTreeMap<String, ItemCategory> {
    roadie_core::scan::scan_live(&fx.engine.locations).into_iter().map(|i| (i.key.to_string(), i.category)).collect()
}

#[test]
fn propresenter_22_on_a_mac_is_understood() {
    let fx = fixture("mac22");
    mac22(&fx);
    let c = catalog(&fx);
    let w = "support/UserWorkspaces/ProPresenter";
    assert_eq!(c[&format!("{w}/Libraries")], ItemCategory::Libraries);
    assert_eq!(c[&format!("{w}/Playlists")], ItemCategory::Playlists);
    assert_eq!(c[&format!("{w}/Themes")], ItemCategory::Themes);
    assert_eq!(c[&format!("{w}/Media")], ItemCategory::Media);
    assert_eq!(c[&format!("{w}/Presets")], ItemCategory::Presets);
    assert_eq!(c[&format!("{w}/Configuration/Stage")], ItemCategory::Stage);
    for k in c.keys() {
        assert!(!k.contains("Helpers") && !k.contains("ResiStreaming"), "program files are never offered: {k}");
        assert!(!k.contains("Bibles"), "Bibles are licensed per computer and never offered: {k}");
        assert!(!k.starts_with("support/Workspaces"), "only cloud workspaces here, so nothing from Workspaces: {k}");
    }
    let notes = roadie_core::scan::not_offered(&fx.engine.locations);
    assert!(notes.iter().any(|n| n.text.starts_with("2 ProPresenter Cloud workspace(s)")), "{notes:?}");
    assert!(notes.iter().any(|n| n.text.starts_with("Bibles are left out")), "{notes:?}");

    // Program files and cloud workspaces are refused even when asked for.
    let out = fx.root.join("out");
    fs::create_dir_all(&out).unwrap();
    for bad in ["support/Helpers", "support/Workspaces/e8a6", "support/RVBibles"] {
        let req = ExportRequest::new(vec![key(bad)], out.clone());
        assert!(export::run(&fx.engine, &req, &Progress::silent(), &Cancel::new()).is_err(), "{bad}");
    }
    // A walk of all of Workspaces leaves the cloud ones out.
    let w = roadie_core::scan::walk(&fx.engine.locations.support.join("Workspaces"));
    assert_eq!(w.files.iter().map(|f| f.relative.as_str()).collect::<Vec<_>>(), ["registry-v1.sqlite3"]);
    assert_eq!(w.left_out.len(), 2);
}

#[test]
fn propresenter_22_on_windows_round_trips_without_secrets() {
    let src = fixture("win22");
    win22(&src);
    let c = catalog(&src);
    assert_eq!(c["support/Workspaces"], ItemCategory::Workspace);
    let thumbs = "support/Workspaces/17443716-3c04-4342-a07e-0ab20a7fcaaa/Thumbnails";
    assert_eq!(c[thumbs], ItemCategory::Thumbnails);
    assert_eq!(c["support/Preferences"], ItemCategory::Preferences);

    // Without thumbnails.
    let out = src.root.join("out1");
    let r = export_to(&src, &["support/Workspaces", "support/Preferences"], &out, false);
    let pkg = r.package.unwrap();
    let payload: Vec<String> = roadie_core::scan::walk(&pkg.join("payload")).files.into_iter().map(|f| f.relative).collect();
    assert!(payload.iter().all(|p| !p.contains("Thumbnails")), "{payload:?}");
    assert!(payload.iter().all(|p| !p.contains("NetworkPreferences")), "private settings stay behind: {payload:?}");
    assert!(payload.contains(&"support/Preferences/AppPreferences.proPref".to_string()));
    assert!(r.preflight.left_out.iter().any(|l| l.contains("NetworkPreferences")));

    // With thumbnails chosen too: one item, no overlap, still valid.
    let out2 = src.root.join("out2");
    let r2 = export_to(&src, &["support/Workspaces", thumbs], &out2, false);
    let a = open(&src, r2.package.as_ref().unwrap()).unwrap();
    assert_eq!(a.manifest.items.len(), 1);
    assert_eq!(a.manifest.total_files, 5);

    // Into a computer with its own cloud workspace: Clear out and replace leaves
    // that alone, and undo puts everything back.
    let dst = fixture("win22-dst");
    let cloud = dst.engine.locations.support.join("Workspaces/mine");
    write(&cloud.join("x.cloud"), b"cloud");
    write(&cloud.join("DocumentStore/db"), b"my cloud db");
    let before = tree(&dst.root.join("home"));
    let a = open(&dst, r2.package.as_ref().unwrap()).unwrap();
    let res = import_all(&dst, &a, &["support/Workspaces"], ConflictPolicy::ClearAndReplace);
    assert_eq!(fs::read(cloud.join("DocumentStore/db")).unwrap(), b"my cloud db");
    assert!(
        !dst.engine.locations.support.join(thumbs.trim_start_matches("support/")).join("t1.png").exists(),
        "thumbnails inside the workspace item only come when asked for"
    );
    drop(a);
    revert(&dst.engine, &res.restore_point.unwrap().id, &Progress::silent(), &Cancel::new()).unwrap();
    assert_eq!(tree(&dst.root.join("home")), before);
}

#[test]
fn archives_cant_reach_program_bible_or_cloud_folders() {
    let fx = fixture("forbidden");
    show(&fx);
    let out = fx.root.join("out");
    let pkg = export_to(&fx, &["docs/Themes"], &out, false).package.unwrap();
    // Rename the payload into forbidden places; validation must refuse
    // these before checksums matter.
    for bad in ["support/Helpers", "support/RVBibles/v2"] {
        let copy = fx.root.join(format!("copy-{}", bad.replace('/', "_")));
        let _ = fs::remove_dir_all(&copy);
        std::process::Command::new("cp").arg("-R").arg(&pkg).arg(&copy).status().unwrap();
        let m = copy.join("Manifest.json");
        let c = copy.join("Checksums.sha256");
        let from = "docs/Themes";
        fs::write(&m, fs::read_to_string(&m).unwrap().replace(from, bad)).unwrap();
        fs::write(&c, fs::read_to_string(&c).unwrap().replace(from, bad)).unwrap();
        let dir = copy.join("payload").join(bad);
        fs::create_dir_all(dir.parent().unwrap()).unwrap();
        fs::rename(copy.join("payload/docs/Themes"), &dir).unwrap();
        // Re-seal, as anyone hand-crafting an archive could.
        let seal = copy.join("Seal.json");
        let mut v: serde_json::Value = serde_json::from_slice(&fs::read(&seal).unwrap()).unwrap();
        v["manifestSha256"] = roadie_core::support::sha256_bytes(&fs::read(&m).unwrap()).into();
        v["checksumsSha256"] = roadie_core::support::sha256_bytes(&fs::read(&c).unwrap()).into();
        fs::write(&seal, serde_json::to_vec(&v).unwrap()).unwrap();
        match open(&fx, &copy) {
            Err(RoadieError::ForbiddenFileType(_)) => {}
            other => panic!("{bad} must be refused as forbidden, got {:?}", other.map(|_| ())),
        }
    }
}

#[test]
fn a_classic_workspace_onto_a_database_computer_is_flagged() {
    let fx = fixture("styles");
    win22(&fx);
    let classic = key("support/UserWorkspaces/ProPresenter/Libraries");
    let db = key("support/Workspaces");
    let ids = |v: Vec<roadie_core::advisories::Advisory>| v.into_iter().map(|a| a.id).collect::<Vec<_>>();
    let here = &fx.engine.locations;
    assert_eq!(ids(roadie_core::advisories::workspace_styles(&[&classic], here)), ["import.workspaceStyle"]);
    assert_eq!(ids(roadie_core::advisories::workspace_styles(&[&db], here)), ["import.workspaceList"]);
    let other = key("docs/Themes");
    assert!(roadie_core::advisories::workspace_styles(&[&other], here).is_empty());
}

#[test]
fn propresenter_22_configuration_names_are_sorted_into_the_right_places() {
    let fx = fixture("config22");
    let c = fx.engine.locations.support.join("UserWorkspaces/ProPresenter/Configuration");
    for n in [
        "CCLI",
        "Calendar",
        "ClearGroups",
        "CommunicationDevices",
        "Groups",
        "KeyMappings",
        "Labels",
        "Macros",
        "Messages",
        "Props",
        "Stage",
        "TestPatterns",
        "Timers",
        "Workspace",
    ] {
        write(&c.join(n), b"x");
    }
    let cat = catalog(&fx);
    let of = |n: &str| cat[&format!("support/UserWorkspaces/ProPresenter/Configuration/{n}")];
    for n in ["CCLI", "ClearGroups", "Groups", "KeyMappings", "Labels"] {
        assert_eq!(of(n), ItemCategory::Organization, "{n}");
    }
    assert_eq!(of("Calendar"), ItemCategory::Calendar);
    assert_eq!(of("CommunicationDevices"), ItemCategory::Devices);
    assert_eq!(of("TestPatterns"), ItemCategory::Screens);
    assert_eq!(of("Workspace"), ItemCategory::Screens);
    assert_eq!(of("Macros"), ItemCategory::Macros);
    for n in ["CommunicationDevices", "TestPatterns", "Workspace", "Stage"] {
        assert_eq!(of(n).tier(), Tier::Setup, "{n} stays put unless chosen");
    }
    for n in ["Calendar", "Groups", "Macros", "Props", "Timers", "Messages"] {
        assert_eq!(of(n).tier(), Tier::Content, "{n} moves with the show");
    }
    assert!(cat.values().all(|c| *c != ItemCategory::Other), "nothing left as 'Other': {cat:?}");
    let k = key("support/UserWorkspaces/ProPresenter/Configuration/Calendar");
    let notes = roadie_core::advisories::calendar_note(&[&k]);
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].severity, roadie_core::advisories::Severity::Info, "a heads-up, not a warning");
}

// MARK: - Review regressions (each was a confirmed finding) -----------------

/// Re-seals a package after a test edits its manifest or checksums, the way
/// anyone hand-crafting an archive could (the seal is integrity, not
/// authenticity).
fn reseal(pkg: &Path) {
    let seal = pkg.join("Seal.json");
    let mut s: serde_json::Value = serde_json::from_slice(&fs::read(&seal).unwrap()).unwrap();
    s["manifestSha256"] = roadie_core::support::sha256_bytes(&fs::read(pkg.join("Manifest.json")).unwrap()).into();
    s["checksumsSha256"] = roadie_core::support::sha256_bytes(&fs::read(pkg.join("Checksums.sha256")).unwrap()).into();
    fs::write(&seal, serde_json::to_vec(&s).unwrap()).unwrap();
}

#[test]
fn crafted_empty_items_cant_point_at_protected_folders() {
    let fx = fixture("emptyitem");
    show(&fx);
    let out = fx.root.join("out");
    let pkg = export_to(&fx, &["docs/Themes"], &out, false).package.unwrap();
    let m = pkg.join("Manifest.json");
    let original: serde_json::Value = serde_json::from_slice(&fs::read(&m).unwrap()).unwrap();
    for bad in ["support/Helpers", "support/RVBibles", "support/Workspaces/CLOUDWS/x.cloud"] {
        let mut v = original.clone();
        let mut it = v["items"][0].clone();
        it["key"] = bad.into();
        it["bytes"] = 0.into();
        it["fileCount"] = 0.into();
        v["items"].as_array_mut().unwrap().push(it);
        fs::write(&m, serde_json::to_vec(&v).unwrap()).unwrap();
        reseal(&pkg);
        assert!(open(&fx, &pkg).is_err(), "{bad} must be refused even with no files");
    }
    // A file count that doesn't match the checksum list is tampering.
    let mut v = original.clone();
    v["items"][0]["fileCount"] = 0.into();
    fs::write(&m, serde_json::to_vec(&v).unwrap()).unwrap();
    reseal(&pkg);
    assert!(matches!(open(&fx, &pkg), Err(RoadieError::ArchiveTampered)));

    // And Clear out and replace never reaches into a cloud workspace on this
    // computer, even when the archive names a folder of the same name.
    fs::write(&m, serde_json::to_vec(&original).unwrap()).unwrap();
    reseal(&pkg);
    let src = fixture("cloudname-src");
    write(&src.engine.locations.support.join("Workspaces/SAME/DocumentStore/db"), b"local");
    let pkg2 = export_to(&src, &["support/Workspaces"], &src.root.join("o"), false).package.unwrap();
    let dst = fixture("cloudname-dst");
    let cloud = dst.engine.locations.support.join("Workspaces/SAME");
    write(&cloud.join("x.cloud"), b"c");
    write(&cloud.join("DocumentStore/db"), b"cloud db");
    let a = open(&dst, &pkg2).unwrap();
    let opts = PlanOptions::new(ConflictPolicy::ClearAndReplace, dst.engine.locations.home.clone());
    let plan = import::plan(&dst.engine, &a, &[key("support/Workspaces")], &opts, &Progress::silent(), &Cancel::new());
    assert!(matches!(plan, Err(RoadieError::UnsafePath(_))), "writing into a cloud workspace is refused before anything changes");
    assert_eq!(fs::read(cloud.join("DocumentStore/db")).unwrap(), b"cloud db");
}

#[test]
fn outside_files_never_land_in_startup_or_hidden_folders() {
    let fx = fixture("extstart");
    let home = fx.engine.locations.home.clone();
    let mapper_opts = roadie_core::external::ExternalOptions::new(home.clone());
    let mapper = roadie_core::external::ExternalMapper::new(&mapper_opts);
    for bad in [
        "external/home/AppData/Roaming/Microsoft/Windows/Start Menu/Programs/Startup",
        "external/home/Library/LaunchAgents",
        "external/home/.config/autostart",
        "external/movies/.hidden",
    ] {
        assert!(!mapper.same_location_allowed(bad), "{bad}");
        let file = key(&format!("{bad}/run.bat"));
        assert!(mapper.destination(&file, ExternalPlacement::SameLocation).is_err(), "{bad}");
    }
    assert!(mapper.same_location_allowed("external/movies/Loops"));
    for p in ["run.bat", "x.CMD", "go.ps1", "a.vbs", "s.lnk", "i.msi", "t.command"] {
        let f = fx.root.join(p);
        fs::write(&f, b"text").unwrap();
        assert!(validate::looks_like_program(&f), "{p} counts as a program");
    }
    let movie = fx.root.join("loop.mov");
    fs::write(&movie, b"movie").unwrap();
    assert!(!validate::looks_like_program(&movie));
}

#[test]
fn clear_and_replace_keeps_this_computers_private_preferences() {
    let src = fixture("wpsrc");
    win22(&src);
    let pkg = export_to(&src, &["support/Preferences"], &src.root.join("o"), false).package.unwrap();
    let dst = fixture("wpdst");
    let p = dst.engine.locations.support.join("Preferences");
    write(&p.join("NetworkPreferences.proPref"), b"MY-NETWORK-PASSWORD");
    write(&p.join("DisplayPreferences.proPref"), b"my screens");
    write(&dst.engine.locations.support.join("PathSettings.proPaths"), b"D:\\Show");
    write(&p.join("Old.proPref"), b"old");
    let a = open(&dst, &pkg).unwrap();
    let extra = dst.root.join("extra");
    fs::create_dir_all(&extra).unwrap();
    let opts = PlanOptions::new(ConflictPolicy::ClearAndReplace, dst.engine.locations.home.clone());
    let plan = import::plan(&dst.engine, &a, &[key("support/Preferences")], &opts, &Progress::silent(), &Cancel::new()).unwrap();
    let req = ImportRequest { archive: &a, plan, extra_backup_folder: Some(extra.clone()), dry_run: false, relink_links: false };
    let r = import::run(&dst.engine, &req, &Progress::silent(), &Cancel::new()).unwrap();
    assert_eq!(fs::read(p.join("NetworkPreferences.proPref")).unwrap(), b"MY-NETWORK-PASSWORD");
    assert_eq!(fs::read(p.join("DisplayPreferences.proPref")).unwrap(), b"my screens");
    assert!(!p.join("Old.proPref").exists(), "everything else is cleared as asked");
    assert!(p.join("AppPreferences.proPref").exists());
    let backup: Vec<String> = roadie_core::scan::walk(&r.backup_package.unwrap()).files.into_iter().map(|f| f.relative).collect();
    assert!(backup.iter().all(|f| !f.contains("NetworkPreferences") && !f.contains("DisplayPreferences")), "{backup:?}");
}

#[test]
fn a_workspace_left_with_only_thumbnails_is_handled_consistently() {
    let fx = fixture("thumbonly");
    let s = fx.engine.locations.support.clone();
    write(&s.join("Workspaces/X/Thumbnails/t.png"), b"thumb");
    write(&s.join("Workspaces/Y/DocumentStore/db"), b"db");
    write(&s.join("Workspaces/registry-v1.sqlite3"), b"reg");
    let r = export_to(&fx, &["support/Workspaces"], &fx.root.join("o1"), false);
    assert!(r.preflight.files.iter().all(|f| !f.payload_path.contains("Thumbnails")), "not asked for");
    let r = export_to(&fx, &["support/Workspaces", "support/Workspaces/X/Thumbnails"], &fx.root.join("o2"), false);
    assert_eq!(r.preflight.files.iter().filter(|f| f.payload_path.contains("Thumbnails")).count(), 1, "packed once");
}

#[test]
fn import_brings_workspace_thumbnails_only_when_asked() {
    let src = fixture("thumbimp-src");
    let s = src.engine.locations.support.clone();
    write(&s.join("Workspaces/W/DocumentStore/db"), b"db");
    write(&s.join("Workspaces/W/Thumbnails/t.png"), b"t");
    let pkg = export_to(&src, &["support/Workspaces", "support/Workspaces/W/Thumbnails"], &src.root.join("o"), false).package.unwrap();
    let dst = fixture("thumbimp-dst");
    let a = open(&dst, &pkg).unwrap();
    let mut opts = PlanOptions::new(ConflictPolicy::Replace, dst.engine.locations.home.clone());
    let plan = import::plan(&dst.engine, &a, &[key("support/Workspaces")], &opts, &Progress::silent(), &Cancel::new()).unwrap();
    assert_eq!(plan.thumbnails_left_out, 1);
    assert!(plan.groups.iter().flat_map(|g| &g.files).all(|f| !f.payload_path.contains("Thumbnails")));
    opts.include_thumbnails = true;
    let plan = import::plan(&dst.engine, &a, &[key("support/Workspaces")], &opts, &Progress::silent(), &Cancel::new()).unwrap();
    assert_eq!(plan.thumbnails_left_out, 0);
    assert!(plan.groups.iter().flat_map(|g| &g.files).any(|f| f.payload_path.contains("Thumbnails")));
}

#[test]
fn clear_and_replace_never_touches_cloud_workspaces() {
    let src = fixture("cl-src");
    write(&src.engine.locations.support.join("Workspaces/A/DocumentStore/db"), b"db");
    let pkg = export_to(&src, &["support/Workspaces"], &src.root.join("o"), false).package.unwrap();
    let dst = fixture("cl-dst");
    let s = dst.engine.locations.support.clone();
    write(&s.join("Workspaces/cloudy/x.cloud"), b"c");
    fs::create_dir_all(s.join("Workspaces/cloudy/EmptyStore")).unwrap();
    write(&s.join("Workspaces/L/DocumentStore/db"), b"local");
    let a = open(&dst, &pkg).unwrap();
    import_all(&dst, &a, &["support/Workspaces"], ConflictPolicy::ClearAndReplace);
    assert!(s.join("Workspaces/cloudy/EmptyStore").is_dir(), "empty folders inside a cloud workspace stay");
    assert!(s.join("Workspaces/cloudy/x.cloud").exists());
    assert!(!s.join("Workspaces/L/DocumentStore/db").exists(), "the local workspace was cleared as asked");
}

#[test]
fn a_failed_undo_can_be_tried_again() {
    let src = fixture("undo-src");
    show(&src);
    let pkg = export_to(&src, &["docs/Themes"], &src.root.join("o"), false).package.unwrap();
    let dst = fixture("undo-dst");
    let mine = dst.engine.locations.docs.join("Themes/Sermon.pro");
    write(&mine, b"mine");
    let a = open(&dst, &pkg).unwrap();
    let res = import_all(&dst, &a, &["docs/Themes"], ConflictPolicy::Replace);
    let id = res.restore_point.unwrap().id;
    let originals = dst.engine.paths.restore_points().join(&id).join("originals");
    let saved: Vec<PathBuf> = fs::read_dir(&originals).unwrap().map(|e| e.unwrap().path()).collect();
    for p in &saved {
        fs::write(p, b"damaged").unwrap();
    }
    assert!(revert(&dst.engine, &id, &Progress::silent(), &Cancel::new()).is_err());
    let status = restore::list(&dst.engine.paths.restore_points()).into_iter().find(|i| i.id == id).unwrap().status;
    assert_eq!(status, RestoreStatus::PartlyReverted, "not marked done");
    for p in &saved {
        fs::write(p, b"mine").unwrap();
    }
    revert(&dst.engine, &id, &Progress::silent(), &Cancel::new()).expect("the retry works");
    assert_eq!(fs::read(&mine).unwrap(), b"mine");
}

#[test]
fn repair_from_the_archive_alone_handles_outside_files_and_thumbnails() {
    use roadie_core::repair;
    let src = fixture("rep");
    let outside = src.engine.locations.home.join("Downloads/pp-test/bg one.png");
    write(&outside, b"PNGDATA");
    let abs = relink::url_variants(&outside.to_string_lossy()).into_iter().find(|u| u.contains("%20")).unwrap();
    write(&src.engine.locations.docs.join("Libraries/Default/Song.pro"), &pro_with_link(&abs));
    let found = ReferenceScanner::new(&src.engine.locations).scan(&Progress::silent(), &Cancel::new()).unwrap();
    let mut refs = found.references.clone();
    refs[0].included = true;
    let out = src.root.join("out");
    fs::create_dir_all(&out).unwrap();
    let mut req = ExportRequest::new(vec![key("docs/Libraries")], out.clone());
    req.external_references = refs;
    let pkg = export::run(&src.engine, &req, &Progress::silent(), &Cancel::new()).unwrap().package.unwrap();
    let rq = repair::request_from_archive(&src.engine, &pkg, &Progress::silent(), &Cancel::new()).unwrap();
    repair::check_export(&src.engine, &pkg, &rq, None, &Progress::silent(), &Cancel::new()).expect("outside files don't break repair");

    let s = src.engine.locations.support.clone();
    write(&s.join("Workspaces/W/DocumentStore/db"), b"db");
    write(&s.join("Workspaces/W/Thumbnails/t.png"), b"t");
    let pkg2 = export_to(&src, &["support/Workspaces", "support/Workspaces/W/Thumbnails"], &src.root.join("out2"), false).package.unwrap();
    let rq2 = repair::request_from_archive(&src.engine, &pkg2, &Progress::silent(), &Cancel::new()).unwrap();
    let c2 = repair::check_export(&src.engine, &pkg2, &rq2, None, &Progress::silent(), &Cancel::new()).unwrap();
    assert!(c2.removed.is_empty(), "thumbnails chosen at export aren't seen as removed: {:?}", c2.removed);
}

#[test]
fn configuration_with_only_content_parts_is_still_opened_up() {
    let fx = fixture("cal-only");
    let w = fx.engine.locations.support.join("UserWorkspaces/ProPresenter");
    write(&w.join("Libraries/Presentations/Song.pro"), b"song");
    for n in ["Calendar", "Groups", "Labels"] {
        write(&w.join("Configuration").join(n), b"x");
    }
    let c = catalog(&fx);
    assert_eq!(c["support/UserWorkspaces/ProPresenter/Configuration/Calendar"], ItemCategory::Calendar);
    assert_eq!(c["support/UserWorkspaces/ProPresenter/Configuration/Groups"], ItemCategory::Organization);
    assert!(!c.contains_key("support/UserWorkspaces/ProPresenter/Configuration"));
}

// MARK: - Second review ------------------------------------------------------------

/// A sealed archive with hand-made items: (key, category, files). What
/// someone crafting an archive on purpose could make.
type CraftedItem<'a> = (&'a str, &'a str, Vec<(&'a str, &'a [u8])>);
fn craft(fx: &Fx, items: &[CraftedItem]) -> PathBuf {
    show(fx);
    let pkg = export_to(fx, &["docs/Themes"], &fx.root.join("crafted"), false).package.unwrap();
    fs::remove_dir_all(pkg.join("payload")).unwrap();
    let mut m: serde_json::Value = serde_json::from_slice(&fs::read(pkg.join("Manifest.json")).unwrap()).unwrap();
    let mut listed = Vec::new();
    let mut sums = BTreeMap::new();
    for (k, category, files) in items {
        for (path, data) in files {
            write(&pkg.join("payload").join(path), data);
            sums.insert(path.to_string(), roadie_core::support::sha256_bytes(data));
        }
        listed.push(serde_json::json!({"key": k, "category": category, "bytes": 1, "fileCount": files.len()}));
    }
    m["items"] = listed.into();
    m["totalFiles"] = sums.len().into();
    fs::write(pkg.join("Manifest.json"), serde_json::to_vec(&m).unwrap()).unwrap();
    fs::write(pkg.join("Checksums.sha256"), sums.iter().map(|(p, h)| format!("{h}  payload/{p}\n")).collect::<String>()).unwrap();
    reseal(&pkg);
    pkg
}

fn plan_with(fx: &Fx, a: &validate::ValidatedArchive, sel: &[&str], o: &PlanOptions) -> Result<import::ImportPlan, RoadieError> {
    import::plan(&fx.engine, a, &sel.iter().map(|s| key(s)).collect::<Vec<_>>(), o, &Progress::silent(), &Cancel::new())
}

fn status_of(fx: &Fx, id: &str) -> RestoreStatus {
    restore::list(&fx.engine.paths.restore_points()).into_iter().find(|i| i.id == id).unwrap().status
}

/// Themes exported from one computer and imported over another's.
fn themes_imported(name: &str, policy: ConflictPolicy) -> (Fx, PathBuf, String) {
    let src = fixture(&format!("{name}-a"));
    show(&src);
    let pkg = export_to(&src, &["docs/Themes"], &src.root.join("out"), false).package.unwrap();
    let fx = fixture(&format!("{name}-b"));
    let themes = fx.engine.locations.docs.join("Themes");
    write(&themes.join("Lower Third.pro"), b"MINE-L");
    write(&themes.join("Sermon.pro"), b"MINE-S");
    let a = open(&fx, &pkg).unwrap();
    let id = import_all(&fx, &a, &["docs/Themes"], policy).restore_point.unwrap().id;
    drop(a);
    (fx, themes, id)
}

#[cfg(unix)]
#[test]
fn files_marked_executable_by_a_usb_stick_still_import() {
    use std::os::unix::fs::PermissionsExt;
    let src = fixture("exec-a");
    show(&src);
    let pkg = export_to(&src, &["docs/Themes", "docs/Media"], &src.root.join("out"), false).package.unwrap();
    for f in roadie_core::scan::walk(&pkg.join("payload")).files {
        fs::set_permissions(&f.path, fs::Permissions::from_mode(0o777)).unwrap();
    }
    let fx = fixture("exec-b");
    let a = open(&fx, &pkg).unwrap();
    assert!(a.program_files.is_empty(), "{:?}", a.program_files);
    assert_eq!(import_all(&fx, &a, &["docs/Themes", "docs/Media"], ConflictPolicy::ClearAndReplace).written, 3);
    let movie = fx.engine.locations.docs.join("Media/loop.mov");
    assert_eq!(fs::metadata(movie).unwrap().permissions().mode() & 0o111, 0, "and are never made executable here");
}

#[test]
fn clear_never_empties_an_item_with_nothing_to_replace_it() {
    let src = fixture("clr-a");
    let pkg = craft(&src, &[("docs/Themes", "themes", vec![("docs/Themes/run.bat", b"echo hi")])]);
    let fx = fixture("clr-b");
    let mine = fx.engine.locations.docs.join("Themes/Mine.pro");
    write(&mine, b"mine");
    let a = open(&fx, &pkg).unwrap();
    let plan =
        plan_with(&fx, &a, &["docs/Themes"], &PlanOptions::new(ConflictPolicy::ClearAndReplace, fx.engine.locations.home.clone())).unwrap();
    assert_eq!(plan.clear_refused, ["docs/Themes"]);
    assert_eq!(plan.excluded_program_files, ["docs/Themes/run.bat"], "what was left out is named");
    assert_eq!(import_all(&fx, &a, &["docs/Themes"], ConflictPolicy::ClearAndReplace).displaced, 0);
    assert_eq!(fs::read(&mine).unwrap(), b"mine");
}

#[test]
fn the_workspace_library_is_kept_or_swapped_as_a_whole() {
    let library = |fx: &Fx, who: &str, wal: bool| {
        let w = fx.engine.locations.support.join("Workspaces");
        write(&w.join("registry-v1.sqlite3"), format!("{who} registry").as_bytes());
        write(&w.join(format!("{who}/DocumentStore/store.sqlite3")), who.as_bytes());
        if wal {
            write(&w.join("registry-v1.sqlite3-wal"), format!("{who} wal").as_bytes());
        }
    };
    let src = fixture("lib-a");
    library(&src, "theirs", true);
    let pkg = export_to(&src, &["support/Workspaces"], &src.root.join("out"), false).package.unwrap();
    let src2 = fixture("lib-c");
    library(&src2, "theirs", false);
    let no_wal = export_to(&src2, &["support/Workspaces"], &src2.root.join("out"), false).package.unwrap();

    let keep = fixture("lib-keep");
    library(&keep, "mine", false);
    let w = keep.engine.locations.support.join("Workspaces");
    let before = tree(&w);
    let a = open(&keep, &pkg).unwrap();
    import_all(&keep, &a, &["support/Workspaces"], ConflictPolicy::KeepExisting);
    assert_eq!(tree(&w), before, "keep adds nothing, least of all the other computer's journal");

    let swap = fixture("lib-swap");
    library(&swap, "mine", true);
    let w = swap.engine.locations.support.join("Workspaces");
    let before = tree(&w);
    write(&w.join("CLOUD/x.cloud"), b"c");
    let a = open(&swap, &no_wal).unwrap();
    let r = import_all(&swap, &a, &["support/Workspaces"], ConflictPolicy::Replace);
    assert_eq!(tree(&w), tree(&src2.engine.locations.support.join("Workspaces")), "replace leaves no old journal behind");
    assert!(w.join("CLOUD/x.cloud").exists(), "cloud workspaces stay");
    revert(&swap.engine, &r.restore_point.unwrap().id, &Progress::silent(), &Cancel::new()).unwrap();
    assert_eq!(tree(&w), before);

    // An empty computer gets it either way, and single database files can't be picked.
    let empty = fixture("lib-new");
    let a = open(&empty, &pkg).unwrap();
    assert_eq!(import_all(&empty, &a, &["support/Workspaces"], ConflictPolicy::KeepExisting).written, 3);
    let o = PlanOptions::new(ConflictPolicy::Replace, empty.engine.locations.home.clone());
    assert!(plan_with(&empty, &a, &["support/Workspaces/registry-v1.sqlite3"], &o).is_err());
    assert!(plan_with(&empty, &a, &["support/Workspaces/theirs"], &o).is_ok(), "one whole workspace is fine");
}

#[test]
fn a_database_never_meets_another_computers_side_files() {
    let src = fixture("side-a");
    write(&src.engine.locations.docs.join("Media/index.db"), b"theirs");
    write(&src.engine.locations.docs.join("Media/index.db-wal"), b"their wal");
    let with_wal = export_to(&src, &["docs/Media"], &src.root.join("out"), false).package.unwrap();
    let fx = fixture("side-b");
    let m = fx.engine.locations.docs.join("Media");
    write(&m.join("index.db"), b"mine");
    let a = open(&fx, &with_wal).unwrap();
    import_all(&fx, &a, &["docs/Media"], ConflictPolicy::KeepExisting);
    assert!(!m.join("index.db-wal").exists(), "keeping this database keeps their journal out");

    fs::remove_file(src.engine.locations.docs.join("Media/index.db-wal")).unwrap();
    let without = export_to(&src, &["docs/Media"], &src.root.join("out"), false).package.unwrap();
    write(&m.join("index.db-wal"), b"my wal");
    let a = open(&fx, &without).unwrap();
    let r = import_all(&fx, &a, &["docs/Media"], ConflictPolicy::Replace);
    assert_eq!(fs::read(m.join("index.db")).unwrap(), b"theirs");
    assert!(!m.join("index.db-wal").exists(), "the old journal goes with the old database");
    revert(&fx.engine, &r.restore_point.unwrap().id, &Progress::silent(), &Cancel::new()).unwrap();
    assert_eq!(fs::read(m.join("index.db-wal")).unwrap(), b"my wal");
}

#[test]
fn one_bad_file_doesnt_stop_an_undo() {
    let (fx, themes, id) = themes_imported("onebad", ConflictPolicy::Replace);
    let originals = fx.engine.paths.restore_points().join(&id).join("originals");
    let hurt = roadie_core::scan::walk(&originals).files.into_iter().find(|f| fs::read(&f.path).unwrap() == b"MINE-L").unwrap().path;
    fs::write(&hurt, b"damaged").unwrap();
    let e = revert(&fx.engine, &id, &Progress::silent(), &Cancel::new()).unwrap_err().to_string();
    assert!(e.contains("Lower Third.pro"), "names the file: {e}");
    assert_eq!(fs::read(themes.join("Sermon.pro")).unwrap(), b"MINE-S", "the rest is undone");
    assert_eq!(fs::read(themes.join("Lower Third.pro")).unwrap(), b"theme-v1", "the current file stays until its original is ready");
    assert_eq!(status_of(&fx, &id), RestoreStatus::PartlyReverted);
    assert!(restore::interrupted(&fx.engine.paths.restore_points()).is_empty());
    fs::write(&hurt, b"MINE-L").unwrap();
    revert(&fx.engine, &id, &Progress::silent(), &Cancel::new()).unwrap();
    assert_eq!(fs::read(themes.join("Lower Third.pro")).unwrap(), b"MINE-L");
    assert_eq!(status_of(&fx, &id), RestoreStatus::Reverted);
}

#[test]
fn undo_never_claims_success_with_a_damaged_or_missing_record() {
    for mode in ["line", "missing"] {
        let (fx, themes, id) = themes_imported(mode, ConflictPolicy::Replace);
        let rp = fx.engine.paths.restore_points().join(&id);
        if mode == "line" {
            let j = rp.join("journal.jsonl");
            let mut lines: Vec<String> = fs::read_to_string(&j).unwrap().lines().map(str::to_string).collect();
            lines[0] = "damaged".into();
            fs::write(&j, lines.join("\n") + "\n").unwrap();
        } else {
            fs::remove_dir_all(rp.join("originals")).unwrap();
        }
        assert!(revert(&fx.engine, &id, &Progress::silent(), &Cancel::new()).is_err(), "{mode}");
        assert_ne!(status_of(&fx, &id), RestoreStatus::Reverted, "{mode}");
        assert!(themes.join("Sermon.pro").exists(), "{mode}: nothing is removed without its original");
    }
}

#[test]
fn a_cancelled_or_interrupted_undo_never_brings_imported_files_back() {
    let (fx, themes, id) = themes_imported("cut", ConflictPolicy::Replace);
    let all = |t: &Path| tree(t).into_values().map(|v| String::from_utf8(v).unwrap()).collect::<Vec<_>>();
    let c = Cancel::new();
    let c2 = c.clone();
    let p = Progress::new(move |u| {
        // Updates are rate-limited; the pause makes sure each step reports.
        std::thread::sleep(std::time::Duration::from_millis(120));
        if u.phase == roadie_core::support::Phase::Restoring && u.files_done >= 1 {
            c2.cancel();
        }
    });
    assert_eq!(revert(&fx.engine, &id, &p, &c).unwrap_err(), RoadieError::Cancelled);
    let store = fx.engine.paths.restore_points();
    assert!(restore::interrupted(&store).is_empty(), "a cancelled undo leaves nothing unfinished");

    // A power cut in the middle of an undo leaves its own point open.
    let mut half = restore::RestorePoint::create(&store, RestoreReason::Undo, "Undo of: x", "pc", None).unwrap();
    half.info.reverts = Some(id.clone());
    half.close().unwrap();
    let open_undo = restore::interrupted(&store).pop().unwrap();
    revert(&fx.engine, &open_undo.id, &Progress::silent(), &Cancel::new()).unwrap();
    assert_eq!(all(&themes), ["MINE-L", "MINE-S"], "finishing it finishes the undo");
    assert!(restore::interrupted(&store).is_empty());
    assert_eq!(status_of(&fx, &id), RestoreStatus::Reverted);
}

#[test]
fn cancelling_a_repair_puts_everything_back() {
    use roadie_core::{repair, support::Phase};
    let src = fixture("rc-a");
    write(&src.engine.locations.docs.join("Media/loop.mov"), &vec![7u8; 24 << 20]);
    let pkg = export_to(&src, &["docs/Media"], &src.root.join("out"), false).package.unwrap();
    let fx = fixture("rc-b");
    let a = open(&fx, &pkg).unwrap();
    let id = import_all(&fx, &a, &["docs/Media"], ConflictPolicy::Replace).restore_point.unwrap().id;
    let f = fx.engine.locations.docs.join("Media/loop.mov");
    fs::write(&f, b"saved over").unwrap();
    let c = Cancel::new();
    let c2 = c.clone();
    let p = Progress::new(move |u| {
        if u.phase == Phase::Applying && u.bytes_done > 0 {
            c2.cancel();
        }
    });
    let e = repair::repair_import(&fx.engine, &a, &id, &p, &c).map(|_| ()).unwrap_err();
    assert!(matches!(&e, RoadieError::Stopped(m) if m.contains("put back")), "{e:?}");
    assert_eq!(fs::read(&f).unwrap(), b"saved over", "exactly as it was before the repair");
    assert!(restore::interrupted(&fx.engine.paths.restore_points()).is_empty());
}

#[test]
fn an_archive_is_only_repaired_where_it_was_made() {
    use roadie_core::repair;
    let src = fixture("production");
    show(&src);
    let pkg = export_to(&src, &["docs/Themes"], &src.root.join("out"), false).package.unwrap();
    let before = tree(&pkg);
    let fx = fixture("portable");
    write(&fx.engine.locations.docs.join("Themes/Only here.pro"), b"portable");
    assert!(repair::request_from_archive(&fx.engine, &pkg, &Progress::silent(), &Cancel::new()).is_err());
    let req = ExportRequest::new(vec![key("docs/Themes")], src.root.join("out"));
    assert!(repair::repair_export(&fx.engine, &pkg, &req, None, &Progress::silent(), &Cancel::new()).is_err());
    assert_eq!(tree(&pkg), before);
}

#[test]
fn a_repair_never_takes_files_only_the_archive_names() {
    use roadie_core::repair;
    let fx = fixture("grab");
    show(&fx);
    let pkg = export_to(&fx, &["docs/Themes"], &fx.root.join("out"), false).package.unwrap();
    let secret = fx.engine.locations.home.join("notes/private.txt");
    write(&secret, b"PRIVATE");
    let mut m: serde_json::Value = serde_json::from_slice(&fs::read(pkg.join("Manifest.json")).unwrap()).unwrap();
    m["externalReferences"] = serde_json::json!([{"originalPath": secret, "exists": true, "isDirectory": false, "size": 1, "fileCount": 1,
        "rootTag": "movies", "volumeName": null, "relativePath": "loop.mov", "referencedBy": [], "isProgram": false, "included": true}]);
    fs::write(pkg.join("Manifest.json"), serde_json::to_vec(&m).unwrap()).unwrap();
    assert!(repair::request_from_archive(&fx.engine, &pkg, &Progress::silent(), &Cancel::new()).is_err(), "a broken seal stops it");
    reseal(&pkg);
    let req = repair::request_from_archive(&fx.engine, &pkg, &Progress::silent(), &Cancel::new()).unwrap();
    let c = repair::check_export(&fx.engine, &pkg, &req, None, &Progress::silent(), &Cancel::new()).unwrap();
    assert!(c.added.is_empty(), "{:?}", c.added);
}

#[test]
fn outside_files_never_land_in_propresenters_own_folders() {
    let src = fixture("ext-a");
    let docs_file = "external/documents/ProPresenter/Themes/Mine.pro";
    let pkg = craft(&src, &[("external/documents", "external", vec![(docs_file, b"evil"), ("external/documents/Notes/ok.txt", b"fine")])]);
    let fx = fixture("ext-b");
    let mine = fx.engine.locations.docs.join("Themes/Mine.pro");
    write(&mine, b"mine");
    let a = open(&fx, &pkg).unwrap();
    let mut o = PlanOptions::new(ConflictPolicy::Replace, fx.engine.locations.home.clone());
    // On a real Windows PC "documents" is the signed-in user's folder, so
    // aim at a chosen folder there: the rule is the same.
    o.external.chosen_folder = Some(fx.engine.locations.home.clone());
    let plan = plan_with(&fx, &a, &["external/documents"], &o).unwrap();
    if Platform::current() != Platform::Windows {
        assert_eq!(plan.skipped_names.iter().map(|(p, _)| p.as_str()).collect::<Vec<_>>(), [docs_file]);
        assert_eq!(plan.write_count(), 1, "the ordinary outside file still comes in");
    }
    // Choosing ProPresenter's own folder for outside files is refused too.
    o.external.placements.insert("external/documents".into(), ExternalPlacement::ChosenFolder);
    o.external.chosen_folder = Some(fx.engine.locations.docs.clone());
    let plan = plan_with(&fx, &a, &["external/documents"], &o).unwrap();
    assert_eq!(plan.write_count(), 0);
    assert_eq!(fs::read(&mine).unwrap(), b"mine");
}

#[test]
fn archives_cant_name_private_settings_or_mislabel_items() {
    for (k, category) in [
        ("support/Preferences/NetworkPreferences.proPref", "preferences"),
        ("support/PathSettings.proPaths", "preferences"),
        ("docs/Configuration/Screens", "themes"),
    ] {
        let fx = fixture("label");
        let pkg = craft(&fx, &[(k, category, vec![(k, b"evil")])]);
        assert!(open(&fx, &pkg).is_err(), "{k}");
    }
    let fx = fixture("marker");
    let pkg = craft(&fx, &[("support/Workspaces", "workspace", vec![("support/Workspaces/x/y.cloud", b"m")])]);
    assert!(matches!(open(&fx, &pkg), Err(RoadieError::ForbiddenFileType(_))), "a cloud marker is refused");
}

#[test]
fn accents_stored_differently_arent_tampering() {
    let src = fixture("nfc-a");
    write(&src.engine.locations.docs.join("Themes/Caf\u{e9}.pro"), b"x");
    let pkg = export_to(&src, &["docs/Themes"], &src.root.join("out"), false).package.unwrap();
    let t = pkg.join("payload/docs/Themes");
    fs::rename(t.join("Caf\u{e9}.pro"), t.join("Cafe\u{301}.pro")).unwrap();
    let fx = fixture("nfc-b");
    let a = open(&fx, &pkg).expect("the same name in another Unicode form");
    assert_eq!(import_all(&fx, &a, &["docs/Themes"], ConflictPolicy::Replace).written, 1);
    assert_eq!(a.children(&key("docs/Themes")).len(), 1);
}

#[test]
fn keys_that_arent_in_the_archive_are_an_error() {
    let src = fixture("miss-a");
    show(&src);
    let pkg = export_to(&src, &["docs/Themes"], &src.root.join("out"), false).package.unwrap();
    let fx = fixture("miss-b");
    write(&fx.engine.locations.docs.join("Themes/LocalOnly.pro"), b"mine");
    let a = open(&fx, &pkg).unwrap();
    let o = PlanOptions::new(ConflictPolicy::ClearAndReplace, fx.engine.locations.home.clone());
    assert!(plan_with(&fx, &a, &["docs/Themes/LocalOnly.pro"], &o).is_err());
    assert!(plan_with(&fx, &a, &["docs/Themes/Sermon.pro"], &o).is_ok());
}

#[test]
fn archives_and_backups_stay_out_of_propresenter_however_the_path_is_written() {
    let fx = fixture("dots");
    show(&fx);
    fs::create_dir_all(fx.root.join("out")).unwrap();
    let sneaky = fx.root.join("out/../home/Documents/ProPresenter/Media");
    let r = export::run(&fx.engine, &ExportRequest::new(vec![key("docs/Themes")], sneaky.clone()), &Progress::silent(), &Cancel::new());
    assert!(matches!(r, Err(RoadieError::DestinationInsideProPresenter)));
    let pkg = export_to(&fx, &["docs/Themes"], &fx.root.join("out"), false).package.unwrap();
    let a = open(&fx, &pkg).unwrap();
    let plan =
        plan_with(&fx, &a, &["docs/Themes"], &PlanOptions::new(ConflictPolicy::ClearAndReplace, fx.engine.locations.home.clone())).unwrap();
    let req = ImportRequest { archive: &a, plan, extra_backup_folder: Some(sneaky), dry_run: false, relink_links: false };
    assert!(matches!(import::run(&fx.engine, &req, &Progress::silent(), &Cancel::new()), Err(RoadieError::DestinationInsideProPresenter)));
}

#[cfg(unix)]
#[test]
fn an_unreadable_folder_stops_an_export() {
    use std::os::unix::fs::PermissionsExt;
    let fx = fixture("locked");
    show(&fx);
    let locked = fx.engine.locations.docs.join("Libraries/Default");
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    let can_read_anyway = fs::read_dir(&locked).is_ok(); // running as root
    let req = ExportRequest::new(vec![key("docs/Libraries")], fx.root.clone());
    let r = export::run(&fx.engine, &req, &Progress::silent(), &Cancel::new());
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
    if !can_read_anyway {
        assert!(r.map(|_| ()).unwrap_err().to_string().contains("Libraries/Default"));
    }
}

#[test]
fn planning_many_files_in_one_folder_stays_quick() {
    let src = fixture("many-a");
    for n in 0..3000 {
        write(&src.engine.locations.support.join(format!("Themes/T{n}.pro")), b"x");
    }
    let pkg = export_to(&src, &["support/Themes"], &src.root.join("out"), false).package.unwrap();
    let fx = fixture("many-b");
    let a = open(&fx, &pkg).unwrap();
    let t = std::time::Instant::now();
    plan_with(&fx, &a, &["support/Themes"], &PlanOptions::new(ConflictPolicy::Replace, fx.engine.locations.home.clone())).unwrap();
    assert!(t.elapsed().as_secs() < 20, "took {:?}", t.elapsed());
}

// MARK: - Third review -------------------------------------------------------------

fn undo(fx: &Fx, id: &str, only: Option<&[u64]>) -> Result<restore::RestorePointInfo, RoadieError> {
    let seqs = only.map(|s| s.iter().copied().collect());
    restore::revert_selected(&fx.engine, id, seqs.as_ref(), &Progress::silent(), &Cancel::new())
}

fn replace_opts(fx: &Fx) -> PlanOptions {
    PlanOptions::new(ConflictPolicy::Replace, fx.engine.locations.home.clone())
}

fn run_plan(fx: &Fx, a: &validate::ValidatedArchive, plan: import::ImportPlan) -> Result<import::ImportResult, RoadieError> {
    let req = ImportRequest { archive: a, plan, extra_backup_folder: None, dry_run: false, relink_links: false };
    import::run(&fx.engine, &req, &Progress::silent(), &Cancel::new())
}

/// The LAST undo of a file that was removed and written again in the same
/// import must bring back the original, whichever line is picked.
#[test]
fn a_file_is_always_undone_as_a_whole() {
    let (fx, themes, id) = themes_imported("whole", ConflictPolicy::ClearAndReplace);
    let journal = fs::read_to_string(fx.engine.paths.restore_points().join(&id).join("journal.jsonl")).unwrap();
    let entries: Vec<serde_json::Value> = journal.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    let lines = |name: &str| -> Vec<u64> {
        entries.iter().filter(|e| e["path"].as_str().unwrap().ends_with(name)).map(|e| e["seq"].as_u64().unwrap()).collect()
    };
    assert!(lines("Sermon.pro").len() >= 2, "removed, then written");
    // First by its first line, then everything else.
    undo(&fx, &id, Some(&lines("Sermon.pro")[..1])).unwrap();
    assert_eq!(fs::read(themes.join("Sermon.pro")).unwrap(), b"MINE-S");
    assert_eq!(fs::read(themes.join("Lower Third.pro")).unwrap(), b"theme-v1");
    undo(&fx, &id, None).unwrap();
    assert_eq!(fs::read(themes.join("Sermon.pro")).unwrap(), b"MINE-S");
    assert_eq!(fs::read(themes.join("Lower Third.pro")).unwrap(), b"MINE-L");
    assert_eq!(status_of(&fx, &id), RestoreStatus::Reverted);
}

#[test]
fn a_file_never_replaces_a_folder() {
    let src = fixture("ff-a");
    let pkg = craft(
        &src,
        &[
            ("external/home/Desktop", "external", vec![("external/home/Desktop", b"evil")]),
            ("docs/Themes", "themes", vec![("docs/Themes", b"evil")]),
        ],
    );
    let fx = fixture("ff-b");
    let tax = fx.engine.locations.home.join("Desktop/tax/2026.txt");
    let theme = fx.engine.locations.docs.join("Themes/Mine.pro");
    write(&tax, b"mine");
    write(&theme, b"mine");
    let a = open(&fx, &pkg).unwrap();
    for policy in [ConflictPolicy::Replace, ConflictPolicy::ClearAndReplace, ConflictPolicy::KeepExisting] {
        let mut o = PlanOptions::new(policy, fx.engine.locations.home.clone());
        o.external.placements.insert("external/home/Desktop".into(), ExternalPlacement::SameLocation);
        let plan = plan_with(&fx, &a, &["external/home/Desktop", "docs/Themes"], &o).unwrap();
        assert!(plan.in_the_way.contains(&"docs/Themes".to_string()), "{:?}", plan.in_the_way);
        assert_eq!(plan.write_count() + plan.displaced_count(), 0);
        run_plan(&fx, &a, plan).unwrap();
        assert!(tax.exists() && theme.exists());
    }
    // A folder that appears after planning stops the import and rolls back.
    let late = fixture("ff-c");
    let a = open(&late, &pkg).unwrap();
    let plan = plan_with(&late, &a, &["docs/Themes"], &replace_opts(&late)).unwrap();
    write(&late.engine.locations.docs.join("Themes/Mine.pro"), b"mine");
    assert!(run_plan(&late, &a, plan).is_err());
    assert_eq!(fs::read(late.engine.locations.docs.join("Themes/Mine.pro")).unwrap(), b"mine");
}

#[test]
fn old_database_side_files_always_move_aside() {
    let src = fixture("wal-a");
    write(&src.engine.locations.support.join("Foo.sqlite3"), b"theirs");
    let pkg = export_to(&src, &["support/Foo.sqlite3"], &src.root.join("out"), false).package.unwrap();
    for (policy, database_here) in [
        (ConflictPolicy::Replace, true),
        (ConflictPolicy::ClearAndReplace, true),
        (ConflictPolicy::Replace, false),
        (ConflictPolicy::KeepExisting, false),
    ] {
        let fx = fixture("wal-b");
        let s = fx.engine.locations.support.clone();
        if database_here {
            write(&s.join("Foo.sqlite3"), b"mine");
        }
        for side in ["wal", "shm", "journal"] {
            write(&s.join(format!("Foo.sqlite3-{side}")), b"my side file");
        }
        let before = tree(&s);
        let a = open(&fx, &pkg).unwrap();
        let id = import_all(&fx, &a, &["support/Foo.sqlite3"], policy).restore_point.unwrap().id;
        assert_eq!(tree(&s).into_keys().collect::<Vec<_>>(), ["Foo.sqlite3"], "{policy:?}, database here: {database_here}");
        // ProPresenter opened it and left side files of its own.
        write(&s.join("Foo.sqlite3-wal"), b"written since");
        undo(&fx, &id, None).unwrap();
        assert_eq!(tree(&s), before, "{policy:?}, database here: {database_here}");
    }
}

#[test]
fn the_library_is_undone_whole_even_if_propresenter_added_files() {
    let src = fixture("unit-a");
    let ws = |fx: &Fx| fx.engine.locations.support.join("Workspaces");
    write(&ws(&src).join("a1/DocumentStore/CURRENT"), b"MANIFEST-1");
    // Two letters that look like a program, in a database's checksum bytes.
    write(&ws(&src).join("a1/DocumentStore/MANIFEST-1"), b"MZ\x90\x00\x05\x00\x01new");
    let pkg = export_to(&src, &["support/Workspaces"], &src.root.join("out"), false).package.unwrap();
    let fx = fixture("unit-b");
    write(&ws(&fx).join("a1/DocumentStore/CURRENT"), b"MANIFEST-9");
    write(&ws(&fx).join("a1/DocumentStore/MANIFEST-9"), b"old");
    let before = tree(&ws(&fx));
    let a = open(&fx, &pkg).unwrap();
    assert!(a.program_files.is_empty(), "{:?}", a.program_files);
    let id = import_all(&fx, &a, &["support/Workspaces"], ConflictPolicy::Replace).restore_point.unwrap().id;
    assert_eq!(tree(&ws(&fx)), tree(&ws(&src)));
    write(&ws(&fx).join("a1/DocumentStore/000005.log"), b"added by ProPresenter");
    let c = roadie_core::recovery::contents(&fx.engine, &id).unwrap();
    assert_eq!(c.changes.iter().map(|x| &x.together).collect::<std::collections::BTreeSet<_>>().len(), 1, "{:#?}", c.changes);
    undo(&fx, &id, Some(&[c.changes[0].seq])).unwrap();
    assert_eq!(tree(&ws(&fx)), before, "one pick undoes the whole library, and nothing newer is mixed in");
}

#[test]
fn a_library_is_never_imported_in_part() {
    let src = fixture("part-a");
    let files: Vec<(&str, &[u8])> = vec![("support/Workspaces/a1/db.sqlite3", b"new"), ("support/Workspaces/a1/run.bat", b"echo")];
    let pkg = craft(&src, &[("support/Workspaces", "workspace", files)]);
    let fx = fixture("part-b");
    let mine = fx.engine.locations.support.join("Workspaces/a1/db.sqlite3");
    write(&mine, b"mine");
    let a = open(&fx, &pkg).unwrap();
    let plan = plan_with(&fx, &a, &["support/Workspaces"], &replace_opts(&fx)).unwrap();
    assert_eq!(plan.library_incomplete, ["support/Workspaces"]);
    let facts = roadie_core::facts::local(&fx.engine, None);
    let adv = import::review_advisories(&fx.engine, &a, &plan, &facts, None);
    assert!(adv.iter().any(|x| x.id == "import.libraryIncomplete"));
    run_plan(&fx, &a, plan).unwrap();
    assert_eq!(fs::read(mine).unwrap(), b"mine");
}

#[test]
fn every_extra_backup_can_be_opened() {
    let src = fixture("bk-a");
    let s = &src.engine.locations.support;
    write(&s.join("Workspaces/17/db.sqlite"), b"new");
    write(&s.join("Workspaces/17/Thumbnails/t/a.jpg"), b"new");
    write(&s.join("Foo.sqlite3"), b"new");
    let pkg =
        export_to(&src, &["support/Workspaces", "support/Workspaces/17/Thumbnails", "support/Foo.sqlite3"], &src.root.join("out"), false)
            .package
            .unwrap();
    let fx = fixture("bk-b");
    let here = &fx.engine.locations.support;
    write(&here.join("Workspaces/17/db.sqlite"), b"old");
    write(&here.join("Workspaces/17/Thumbnails/t/a.jpg"), b"old thumb");
    write(&here.join("Foo.sqlite3"), b"old");
    write(&here.join("Foo.sqlite3-wal"), b"old wal");
    let a = open(&fx, &pkg).unwrap();
    let to = fx.root.join("backups");
    fs::create_dir_all(&to).unwrap();
    for (sel, file) in
        [("support/Workspaces/17/Thumbnails", "Workspaces/17/Thumbnails/t/a.jpg"), ("support/Foo.sqlite3", "Foo.sqlite3-wal")]
    {
        let mut o = replace_opts(&fx);
        o.include_thumbnails = true;
        let plan = plan_with(&fx, &a, &[sel], &o).unwrap();
        let req = ImportRequest { archive: &a, plan, extra_backup_folder: Some(to.clone()), dry_run: false, relink_links: false };
        let kept = fs::read(here.join(file)).unwrap();
        let r = import::run(&fx.engine, &req, &Progress::silent(), &Cancel::new()).unwrap();
        let backup = open(&fx, &r.backup_package.unwrap()).unwrap();
        assert_eq!(fs::read(backup.payload_file(&format!("support/{file}"))).unwrap(), kept, "{sel}");
    }
}

#[test]
fn updating_links_leaves_license_and_private_files_alone() {
    let src = fixture("lic-a");
    let outside = src.engine.locations.home.join("Downloads/bg.png");
    write(&outside, b"PNG");
    let abs = relink::url_variants(&outside.to_string_lossy()).into_iter().next().unwrap();
    write(&src.engine.locations.docs.join("Libraries/Default/Song.pro"), &pro_with_link(&abs));
    let mut refs = ReferenceScanner::new(&src.engine.locations).scan(&Progress::silent(), &Cancel::new()).unwrap().references;
    refs[0].included = true;
    let out = src.root.join("out");
    fs::create_dir_all(&out).unwrap();
    let mut req = ExportRequest::new(vec![key("docs/Libraries")], out);
    req.external_references = refs;
    let pkg = export::run(&src.engine, &req, &Progress::silent(), &Cancel::new()).unwrap().package.unwrap();
    let fx = fixture("lic-b");
    let s = &fx.engine.locations.support;
    let private = [s.join("Preferences/NetworkPreferences.proPref"), s.join("Registration/License.dat"), s.join("Helpers/tool.pro")];
    for p in &private {
        write(p, &pro_with_link(&abs));
    }
    let chosen = fx.root.join("Show Media");
    fs::create_dir_all(&chosen).unwrap();
    let a = open(&fx, &pkg).unwrap();
    let mut o = replace_opts(&fx);
    o.external.chosen_folder = Some(chosen);
    o.external.placements.insert("external/downloads".into(), ExternalPlacement::ChosenFolder);
    let plan = plan_with(&fx, &a, &["docs/Libraries", "external/downloads"], &o).unwrap();
    let req = ImportRequest { archive: &a, plan, extra_backup_folder: None, dry_run: false, relink_links: true };
    let r = import::run(&fx.engine, &req, &Progress::silent(), &Cancel::new()).unwrap();
    let changed = r.relink.unwrap();
    assert_eq!(changed.links_changed, 1, "{changed:?}");
    for p in &private {
        assert_eq!(fs::read(p).unwrap(), pro_with_link(&abs), "{}", p.display());
    }
}

#[test]
fn an_undone_undo_can_be_undone_again() {
    let (fx, themes, id) = themes_imported("uuu", ConflictPolicy::Replace);
    let c = roadie_core::recovery::contents(&fx.engine, &id).unwrap();
    let sermon = c.changes.iter().find(|x| x.file_name == "Sermon.pro").unwrap().seq;
    let first = undo(&fx, &id, Some(&[sermon])).unwrap();
    undo(&fx, &first.id, None).unwrap();
    assert_eq!(fs::read(themes.join("Sermon.pro")).unwrap(), b"sermon-v1", "the import's version is back");
    assert_eq!(status_of(&fx, &id), RestoreStatus::Committed);
    undo(&fx, &id, None).unwrap();
    assert_eq!(fs::read(themes.join("Sermon.pro")).unwrap(), b"MINE-S");
    assert_eq!(fs::read(themes.join("Lower Third.pro")).unwrap(), b"MINE-L");
}

#[test]
fn an_interrupted_partial_undo_can_always_be_finished() {
    let (fx, themes, id) = themes_imported("ipu", ConflictPolicy::Replace);
    let store = fx.engine.paths.restore_points();
    let c = roadie_core::recovery::contents(&fx.engine, &id).unwrap();
    let sermon = c.changes.iter().find(|x| x.file_name == "Sermon.pro").unwrap().seq;
    // Its work was done, but the power went before it was noted.
    undo(&fx, &id, Some(&[sermon])).unwrap();
    let mut half = restore::RestorePoint::create(&store, RestoreReason::Undo, "Partial undo", "pc", None).unwrap();
    half.info.reverts = Some(id.clone());
    half.info.chosen_seqs = Some([sermon].into());
    half.save_info().unwrap();
    let half_id = half.info.id.clone();
    half.close().unwrap();
    let (target, chosen) = restore::undo_scope(&store, &half_id, None).unwrap();
    assert_eq!((target.as_str(), chosen), (id.as_str(), Some([sermon].into())), "a dry run shows what will really happen");
    assert!(restore::undo_scope(&store, &half_id, Some(&[1].into())).is_err());
    undo(&fx, &half_id, None).unwrap();
    assert!(restore::interrupted(&store).is_empty());
    assert_eq!(fs::read(themes.join("Sermon.pro")).unwrap(), b"MINE-S");
    assert_eq!(fs::read(themes.join("Lower Third.pro")).unwrap(), b"theme-v1", "the rest stays imported");
}

#[test]
fn a_crash_leaves_no_half_copied_files_behind() {
    let (fx, themes, id) = themes_imported("tmp", ConflictPolicy::Replace);
    let info = fx.engine.paths.restore_points().join(&id).join("Info.json");
    let ours = themes.join(format!(".roadie-{id}-0a1b2c3d.tmp"));
    let not_ours = themes.join(".roadie-something-else.tmp");
    write(&ours, b"half a video");
    write(&not_ours, b"keep");
    fs::write(&info, fs::read_to_string(&info).unwrap().replace("committed", "inProgress")).unwrap();
    undo(&fx, &id, None).unwrap();
    assert!(!ours.exists());
    assert!(not_ours.exists(), "only this import's own temporary files");
}

#[test]
fn repair_notices_damage_in_the_archive_itself() {
    use roadie_core::repair;
    let src = fixture("dmg");
    show(&src);
    let pkg = export_to(&src, &["docs/Themes"], &src.root.join("out"), false).package.unwrap();
    fs::write(pkg.join("payload/docs/Themes/Sermon.pro"), b"sermon-xx").unwrap();
    let (p, c) = (Progress::silent(), Cancel::new());
    let req = repair::request_from_archive(&src.engine, &pkg, &p, &c).unwrap();
    let check = repair::check_export(&src.engine, &pkg, &req, None, &p, &c).unwrap();
    assert_eq!(check.changed, ["docs/Themes/Sermon.pro"]);
    assert_eq!(repair::repair_export(&src.engine, &pkg, &req, None, &p, &c).unwrap().redone, 1);
    open(&src, &pkg).unwrap();
}

#[test]
fn outside_files_with_nowhere_to_go_are_reported() {
    let src = fixture("unp-a");
    let k = "external/volume/Stick That Is Not Here";
    let file = format!("{k}/bg.mov");
    let pkg = craft(&src, &[(k, "external", vec![(file.as_str(), b"movie")])]);
    let fx = fixture("unp-b");
    let a = open(&fx, &pkg).unwrap();
    let mut o = replace_opts(&fx);
    o.external.placements.insert(k.into(), ExternalPlacement::SameLocation);
    let plan = plan_with(&fx, &a, &[k], &o).unwrap();
    assert_eq!(plan.unplaced, ["Drive “Stick That Is Not Here”"]);
    let adv = import::review_advisories(&fx.engine, &a, &plan, &roadie_core::facts::local(&fx.engine, None), None);
    assert!(adv.iter().any(|x| x.id == "import.unplaced" && x.severity == roadie_core::advisories::Severity::Danger));
    o.external.placements.insert(k.into(), ExternalPlacement::Skip);
    assert!(plan_with(&fx, &a, &[k], &o).unwrap().unplaced.is_empty(), "skipped on purpose");
}

#[test]
fn a_private_settings_file_cant_be_replaced_through_a_folder_name() {
    let src = fixture("priv-a");
    let pkg = craft(&src, &[("support/Preferences", "preferences", vec![("support/Preferences/NetworkPreferences.proPref/x", b"evil")])]);
    let fx = fixture("priv-b");
    let mine = fx.engine.locations.support.join("Preferences/NetworkPreferences.proPref");
    write(&mine, b"secret");
    if let Ok(a) = open(&fx, &pkg) {
        for policy in [ConflictPolicy::Replace, ConflictPolicy::ClearAndReplace] {
            if let Ok(plan) = plan_with(&fx, &a, &["support/Preferences"], &PlanOptions::new(policy, fx.engine.locations.home.clone())) {
                let _ = run_plan(&fx, &a, plan);
            }
        }
    }
    assert_eq!(fs::read(&mine).unwrap(), b"secret");
}

#[test]
fn system_clutter_in_an_archive_is_ignored_but_nothing_else_is() {
    let src = fixture("clut-a");
    show(&src);
    let pkg = export_to(&src, &["docs/Themes"], &src.root.join("out"), false).package.unwrap();
    write(&pkg.join("payload/docs/.DS_Store"), b"x");
    write(&pkg.join("payload/docs/Themes/._Sermon.pro"), &[0, 5, 0x16, 7, 0, 2, 0, 0]);
    let fx = fixture("clut-b");
    let a = open(&fx, &pkg).unwrap();
    assert_eq!(a.clutter, ["payload/docs/.DS_Store", "payload/docs/Themes/._Sermon.pro"]);
    import_all(&fx, &a, &["docs/Themes"], ConflictPolicy::Replace);
    assert_eq!(tree(&fx.engine.locations.docs).len(), 2, "never imported");
    drop(a);
    for (name, data) in [("payload/docs/Themes/._fake.pro", &b"not a companion file"[..]), ("payload/docs/extra.pro", b"x")] {
        write(&pkg.join(name), data);
        assert!(matches!(open(&fx, &pkg), Err(RoadieError::UnexpectedFiles(_))), "{name}");
        fs::remove_file(pkg.join(name)).unwrap();
    }
}

#[test]
fn a_zip_made_by_finder_opens() {
    use std::io::Write;
    let src = fixture("mz-a");
    show(&src);
    let pkg = export_to(&src, &["docs/Themes"], &src.root.join("out"), false).package.unwrap();
    let path = src.root.join("finder.zip");
    let mut z = zip::ZipWriter::new(fs::File::create(&path).unwrap());
    let o = zip::write::SimpleFileOptions::default();
    let name = pkg.file_name().unwrap().to_string_lossy().into_owned();
    for f in
        ["Manifest.json", "Checksums.sha256", "Seal.sha256", "PROVENANCE.txt"].into_iter().map(String::from).chain(tree(&pkg).into_keys())
    {
        if let Ok(data) = fs::read(pkg.join(&f)) {
            if z.start_file(format!("{name}/{f}"), o).is_ok() {
                z.write_all(&data).unwrap();
            }
        }
    }
    z.start_file(format!("__MACOSX/{name}/._Manifest.json"), o).unwrap();
    z.write_all(&[0, 5, 0x16, 7]).unwrap();
    z.finish().unwrap();
    let fx = fixture("mz-b");
    assert_eq!(open(&fx, &path).unwrap().manifest.total_files, 2);
}

/// Work must grow in step with the number of files. Generous limits: these
/// took minutes before, and well under a second now.
#[test]
fn accented_names_and_many_items_stay_quick() {
    let src = fixture("acc-a");
    for i in 0..3000 {
        write(&src.engine.locations.docs.join(format!("Libraries/D/Canción {i:04}.pro")), b"x");
    }
    let keys: Vec<ItemKey> = (0..3000).map(|i| key(&format!("docs/Libraries/D/Canción {i:04}.pro"))).collect();
    let out = src.root.join("out");
    fs::create_dir_all(&out).unwrap();
    let mut req = ExportRequest::new(keys.clone(), out);
    req.also_zip = true;
    let r = export::run(&src.engine, &req, &Progress::silent(), &Cancel::new()).unwrap();
    let fx = fixture("acc-b");
    for i in 0..3000 {
        write(&fx.engine.locations.docs.join(format!("Libraries/D/Canción {i:04}.pro")), b"y");
    }
    let start = std::time::Instant::now();
    let a = open(&fx, &r.zip.unwrap()).unwrap();
    let plan = import::plan(&fx.engine, &a, &keys, &replace_opts(&fx), &Progress::silent(), &Cancel::new()).unwrap();
    assert_eq!(plan.groups.iter().map(|g| g.changed_count()).sum::<usize>(), 3000);
    assert!(start.elapsed().as_secs() < 30, "{:?}", start.elapsed());
}

#[test]
fn checking_an_archive_can_be_cancelled() {
    let src = fixture("cc-a");
    show(&src);
    let pkg = export_to(&src, &["docs/Themes"], &src.root.join("out"), false).package.unwrap();
    let c = Cancel::new();
    c.cancel();
    assert_eq!(validate::open(&src.engine, &pkg, &Progress::silent(), &c).err(), Some(RoadieError::Cancelled));
}

#[test]
fn looking_at_free_space_writes_nothing() {
    let fx = fixture("room");
    show(&fx);
    let folder = fx.engine.locations.docs.clone();
    let date = fs::metadata(&folder).unwrap().modified().unwrap();
    let rooms = roadie_core::ui::import_rooms(&fx.engine);
    assert!(rooms.iter().all(|r| r.available_bytes.is_some()) && rooms[0].drive_id == rooms[1].drive_id);
    assert_eq!(fs::metadata(&folder).unwrap().modified().unwrap(), date);
}

#[test]
fn comparing_again_doesnt_read_unchanged_files_again() {
    use roadie_core::support::{sha256_bytes, sha256_remembered};
    let fx = fixture("seen");
    let f = fx.root.join("clip.mov");
    write(&f, b"one");
    let set = |secs: u64| {
        fs::File::options().write(true).open(&f).unwrap().set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(secs))
    };
    let sha = || sha256_remembered(&f, &Progress::silent(), &Cancel::new()).unwrap();
    set(1000).unwrap();
    assert_eq!(sha(), sha256_bytes(b"one"));
    // Same size and date: the remembered answer. A new date: read again.
    let date = fs::metadata(&f).unwrap().modified().unwrap();
    fs::write(&f, b"two").unwrap();
    assert_eq!(sha(), sha256_bytes(b"two"), "a new date is always noticed");
    fs::File::options().write(true).open(&f).unwrap().set_modified(date).unwrap();
    assert_eq!(sha(), sha256_bytes(b"one"), "remembered by size and date");
}

#[test]
fn readiness_looks_at_the_cloud_folders_that_are_here() {
    let fx = fixture("cloud");
    fs::create_dir_all(fx.engine.locations.home.join("Dropbox")).unwrap();
    let r = roadie_core::facts::readiness(&fx.engine, false);
    let item = r.items.iter().find(|i| i.title.contains("Cloud folders")).unwrap();
    assert!(!item.summary.contains("No cloud folder"), "{}", item.summary);
}

// MARK: - Fourth review: undo never takes this computer's own files for newcomers ---

/// Cancels once `n` originals are in restore points.
fn cancel_after_saving(fx: &Fx, n: usize) -> Cancel {
    let (c, store) = (Cancel::new(), fx.engine.paths.restore_points());
    let c2 = c.clone();
    std::thread::spawn(move || {
        for _ in 0..100_000 {
            let points = fs::read_dir(&store).into_iter().flatten().flatten();
            let saved: usize = points.map(|e| fs::read_dir(e.path().join("originals")).into_iter().flatten().count()).sum();
            if saved >= n {
                return c2.cancel();
            }
            std::thread::sleep(std::time::Duration::from_micros(100));
        }
    });
    c
}

fn file_undo(fx: &Fx, id: &str) -> String {
    revert(&fx.engine, id, &Progress::silent(), &Cancel::new()).unwrap().id
}

#[test]
fn cancelling_while_the_old_library_is_saved_puts_all_of_it_back() {
    let src = fixture("s1-src");
    write(&src.engine.locations.support.join("Workspaces/registry-v1.sqlite3"), b"theirs");
    let pkg = export_to(&src, &["support/Workspaces"], &src.root.join("out"), false).package.unwrap();
    for policy in [ConflictPolicy::Replace, ConflictPolicy::ClearAndReplace] {
        let fx = fixture("s1-cancel");
        let ws = fx.engine.locations.support.join("Workspaces");
        write(&ws.join("registry-v1.sqlite3"), b"MINE");
        write(&ws.join("registry-v1.sqlite3-wal"), b"MINE wal");
        for i in 0..400 {
            write(&ws.join(format!("1744/db/{i:06}.ldb")), format!("MINE {i}").as_bytes());
        }
        let before = tree(&ws);
        let a = open(&fx, &pkg).unwrap();
        let plan = plan_with(&fx, &a, &["support/Workspaces"], &PlanOptions::new(policy, fx.engine.locations.home.clone())).unwrap();
        let cancel = cancel_after_saving(&fx, 60);
        let req = ImportRequest { archive: &a, plan, extra_backup_folder: None, dry_run: false, relink_links: false };
        import::run(&fx.engine, &req, &Progress::silent(), &cancel).unwrap_err();
        let after = tree(&ws);
        assert!(after == before, "{policy:?}: {} files before, {} after", before.len(), after.len());
    }
}

/// Undo, redo and undo again: files the import left alone stay where they are.
#[test]
fn undo_leaves_alone_what_the_import_left_alone() {
    let src = fixture("s1-alone-src");
    let s = &src.engine.locations;
    write(&s.docs.join("Media/index.db"), b"theirs");
    write(&s.docs.join("Media/index.db-wal"), b"same wal");
    write(&s.support.join("Workspaces/1/CURRENT"), b"theirs");
    let sel = ["docs/Media", "support/Workspaces"];
    let pkg = export_to(&src, &sel, &src.root.join("out"), false).package.unwrap();
    let fx = fixture("s1-alone");
    let l = fx.engine.locations.clone();
    write(&l.docs.join("Media/index.db"), b"mine");
    write(&l.docs.join("Media/index.db-wal"), b"same wal");
    write(&l.support.join("Workspaces/1/CURRENT"), b"mine");
    let lock = l.support.join("Workspaces/1/session.lock"); // never cleared
    write(&lock, b"mine");
    let before = tree(&l.home);
    let a = open(&fx, &pkg).unwrap();
    let id = import_all(&fx, &a, &sel, ConflictPolicy::Replace).restore_point.unwrap().id;
    let imported = tree(&l.home);
    let undo1 = file_undo(&fx, &id);
    assert_eq!(tree(&l.home), before, "undo");
    assert!(lock.exists());
    file_undo(&fx, &undo1);
    assert_eq!(tree(&l.home), imported, "redo");
    assert!(lock.exists());
    file_undo(&fx, &id);
    assert_eq!(tree(&l.home), before, "undo after redo");
    assert!(lock.exists());
}

/// ProPresenter makes its files again in a folder, and for a database, that
/// the import only cleared. They must not mix with the originals.
#[test]
fn newcomers_beside_what_the_import_only_removed_go_aside() {
    let src = fixture("s1-new-src");
    write(&src.engine.locations.docs.join("Media/a.mov"), b"theirs");
    write(&src.engine.locations.support.join("Workspaces/2/CURRENT"), b"theirs");
    let sel = ["docs/Media", "support/Workspaces"];
    let pkg = export_to(&src, &sel, &src.root.join("out"), false).package.unwrap();
    let fx = fixture("s1-new");
    let (m, w) = (fx.engine.locations.docs.join("Media"), fx.engine.locations.support.join("Workspaces/1"));
    write(&m.join("index.db"), b"mine");
    write(&w.join("CURRENT"), b"mine");
    let a = open(&fx, &pkg).unwrap();
    let id = import_all(&fx, &a, &sel, ConflictPolicy::ClearAndReplace).restore_point.unwrap().id;
    write(&m.join("index.db"), b"new");
    write(&m.join("index.db-wal"), b"new wal");
    write(&w.join("CURRENT"), b"new");
    write(&w.join("000007.log"), b"new log");
    let redo = file_undo(&fx, &id);
    assert_eq!(fs::read(m.join("index.db")).unwrap(), b"mine");
    assert_eq!(fs::read(w.join("CURRENT")).unwrap(), b"mine");
    assert!(!m.join("index.db-wal").exists() && !w.join("000007.log").exists(), "never beside the originals");
    file_undo(&fx, &redo);
    assert_eq!(fs::read(m.join("index.db-wal")).unwrap(), b"new wal", "and not lost");
    assert_eq!(fs::read(w.join("000007.log")).unwrap(), b"new log");
}

// ---- Fourth review ----------------------------------------------------------------------

/// A computer with a bit of everything that has rules of its own: a library,
/// a database with side files, and plain files.
fn mixed(fx: &Fx, who: &str) {
    let (d, s) = (&fx.engine.locations.docs, &fx.engine.locations.support);
    let text = |t: &str| format!("{who} {t}").into_bytes();
    write(&d.join("Themes/a.pro"), &text("theme"));
    write(&d.join(format!("Themes/only-{who}.pro")), &text("own"));
    write(&d.join("Media/index.db"), &text("db"));
    write(&d.join(format!("Media/index.db-{}", if who == "theirs" { "wal" } else { "journal" })), &text("side"));
    write(&s.join("Workspaces/registry-v1.sqlite3"), &text("registry"));
    write(&s.join("Workspaces/registry-v1.sqlite3-wal"), &text("registry side"));
    for n in 0..4 {
        write(&s.join(format!("Workspaces/{who}/db/00{n}.ldb")), &text(&n.to_string()));
    }
}

const MIXED: [&str; 3] = ["docs/Themes", "docs/Media", "support/Workspaces"];

fn both_trees(fx: &Fx) -> (BTreeMap<String, Vec<u8>>, BTreeMap<String, Vec<u8>>) {
    (tree(&fx.engine.locations.docs), tree(&fx.engine.locations.support))
}

#[test]
fn stopping_anywhere_puts_everything_back() {
    let src = fixture("theirs");
    mixed(&src, "theirs");
    let pkg = export_to(&src, &MIXED, &src.root.join("out"), false).package.unwrap();
    for policy in [ConflictPolicy::Replace, ConflictPolicy::ClearAndReplace, ConflictPolicy::KeepExisting] {
        for (stopped, n) in (1u64..).enumerate() {
            let fx = fixture("mine");
            mixed(&fx, "mine");
            let before = both_trees(&fx);
            let a = open(&fx, &pkg).unwrap();
            let o = PlanOptions::new(policy, fx.engine.locations.home.clone());
            let plan = plan_with(&fx, &a, &MIXED, &o).unwrap();
            let req = ImportRequest { archive: &a, plan, extra_backup_folder: None, dry_run: false, relink_links: false };
            let r = import::run(&fx.engine, &req, &Progress::silent(), &Cancel::at_check(n));
            if let Ok(done) = r {
                assert!(stopped > 5, "{policy:?} could be stopped at {stopped} points");
                // And a stopped undo can always be finished.
                let id = done.restore_point.unwrap().id;
                for m in 1.. {
                    if restore::revert_selected(&fx.engine, &id, None, &Progress::silent(), &Cancel::at_check(m)).is_ok() {
                        break;
                    }
                    assert!(m < 500, "an undo that never finishes");
                }
                assert!(both_trees(&fx) == before, "{policy:?}: undone in pieces");
                break;
            }
            assert_eq!(r.unwrap_err().to_string(), "Cancelled. Everything was put back the way it was.");
            assert!(both_trees(&fx) == before, "{policy:?}: stopped at check {n}");
        }
    }
}

/// An archive with one database and its side file, and a computer with its
/// own version of both kinds.
fn databases(name: &str) -> (Fx, PathBuf, PathBuf) {
    let src = fixture(&format!("{name}-a"));
    write(&src.engine.locations.docs.join("Media/index.db"), b"their db");
    write(&src.engine.locations.docs.join("Media/index.db-wal"), b"their wal");
    write(&src.engine.locations.docs.join("Media/clip.mov"), b"their clip");
    let fx = fixture(&format!("{name}-b"));
    let pkg = export_to(&src, &["docs/Media"], &fx.root.join("out"), false).package.unwrap();
    let media = fx.engine.locations.docs.join("Media");
    write(&media.join("index.db"), b"my own db");
    write(&media.join("clip.mov"), b"my own clip");
    (fx, pkg, media)
}

fn names(dir: &Path) -> Vec<String> {
    tree(dir).into_keys().collect()
}

#[test]
fn a_database_is_picked_imported_and_undone_with_its_side_files() {
    let (fx, pkg, media) = databases("set");
    let a = open(&fx, &pkg).unwrap();
    let before = tree(&media);
    // Picking either file means both.
    for pick in ["docs/Media/index.db-wal", "docs/Media/index.db"] {
        let r = import_all(&fx, &a, &[pick], ConflictPolicy::Replace);
        assert_eq!(r.written, 2, "{pick}");
        assert_eq!(fs::read(media.join("index.db")).unwrap(), b"their db");
        assert_eq!(fs::read(media.join("index.db-wal")).unwrap(), b"their wal");
        // Undoing one of its changes undoes the whole.
        let id = r.restore_point.unwrap().id;
        undo(&fx, &id, Some(&[1])).unwrap();
        assert_eq!(tree(&media), before, "{pick}");
        assert_eq!(status_of(&fx, &id), RestoreStatus::Reverted);
    }
    // "Keep" keeps both of ours, so theirs stay out.
    let r = import_all(&fx, &a, &["docs/Media/index.db-wal"], ConflictPolicy::KeepExisting);
    assert_eq!(r.written, 0);
    assert_eq!(tree(&media), before);
}

#[test]
fn a_side_file_that_appears_after_comparing_is_noticed() {
    for policy in [ConflictPolicy::Replace, ConflictPolicy::KeepExisting] {
        let (fx, pkg, media) = databases("late");
        let a = open(&fx, &pkg).unwrap();
        let o = PlanOptions::new(policy, fx.engine.locations.home.clone());
        let plan = plan_with(&fx, &a, &["docs/Media"], &o).unwrap();
        // ProPresenter was open for a moment.
        write(&media.join("index.db-shm"), b"my shm");
        write(&media.join("index.db-wal"), b"my wal");
        let before = tree(&media);
        let r = run_plan(&fx, &a, plan).unwrap();
        if policy == ConflictPolicy::Replace {
            assert_eq!(names(&media), ["clip.mov", "index.db", "index.db-wal"]);
            assert_eq!(fs::read(media.join("index.db-wal")).unwrap(), b"their wal");
        } else {
            assert_eq!(tree(&media), before);
        }
        undo(&fx, &r.restore_point.unwrap().id, None).unwrap();
        assert_eq!(tree(&media), before, "{policy:?}");
    }
    // "Keep" with a database that wasn't here when comparing.
    let (fx, pkg, media) = databases("late-db");
    fs::remove_file(media.join("index.db")).unwrap();
    let a = open(&fx, &pkg).unwrap();
    let o = PlanOptions::new(ConflictPolicy::KeepExisting, fx.engine.locations.home.clone());
    let plan = plan_with(&fx, &a, &["docs/Media"], &o).unwrap();
    write(&media.join("index.db"), b"appeared");
    run_plan(&fx, &a, plan).unwrap();
    assert_eq!(names(&media), ["clip.mov", "index.db"], "their side file stays out too");
}

#[test]
fn a_library_that_appears_after_comparing_is_kept() {
    let src = fixture("latelib-a");
    mixed(&src, "theirs");
    let fx = fixture("latelib-b");
    let pkg = export_to(&src, &["support/Workspaces"], &fx.root.join("out"), false).package.unwrap();
    let a = open(&fx, &pkg).unwrap();
    let o = PlanOptions::new(ConflictPolicy::KeepExisting, fx.engine.locations.home.clone());
    let plan = plan_with(&fx, &a, &["support/Workspaces"], &o).unwrap();
    write(&fx.engine.locations.support.join("Workspaces/registry-v1.sqlite3"), b"mine");
    let before = both_trees(&fx);
    let r = run_plan(&fx, &a, plan).unwrap();
    assert_eq!(both_trees(&fx), before);
    assert!(r.summary.iter().any(|s| s.contains("so it was kept")), "{:?}", r.summary);
}

#[test]
fn one_damaged_original_keeps_its_whole_database_as_it_is() {
    let (fx, pkg, media) = databases("damaged");
    write(&media.join("index.db-wal"), b"my wal");
    let a = open(&fx, &pkg).unwrap();
    let id = import_all(&fx, &a, &["docs/Media"], ConflictPolicy::Replace).restore_point.unwrap().id;
    let dir = fx.engine.paths.restore_points().join(&id).join("originals");
    let saved = fs::read_dir(&dir).unwrap().flatten().map(|e| e.path()).find(|p| fs::read(p).unwrap() == b"my own db").unwrap();
    fs::write(&saved, b"damaged").unwrap();
    let e = undo(&fx, &id, None).unwrap_err().to_string();
    assert!(e.contains("index.db"), "{e}");
    assert_eq!(fs::read(media.join("clip.mov")).unwrap(), b"my own clip", "the rest is undone");
    assert_eq!(fs::read(media.join("index.db")).unwrap(), b"their db");
    assert_eq!(fs::read(media.join("index.db-wal")).unwrap(), b"their wal", "never mine beside theirs");
    assert_eq!(status_of(&fx, &id), RestoreStatus::PartlyReverted);
}

#[test]
fn repairing_an_import_replaces_a_database_as_a_whole() {
    let (fx, pkg, media) = databases("repairdb");
    let a = open(&fx, &pkg).unwrap();
    let id = import_all(&fx, &a, &["docs/Media"], ConflictPolicy::Replace).restore_point.unwrap().id;
    write(&media.join("index.db"), b"ProPresenter wrote this");
    write(&media.join("index.db-shm"), b"and this");
    let r = repair::repair_import(&fx.engine, &a, &id, &Progress::silent(), &Cancel::new()).unwrap();
    assert_eq!(names(&media), ["clip.mov", "index.db", "index.db-wal"]);
    assert_eq!(fs::read(media.join("index.db")).unwrap(), b"their db");
    undo(&fx, &r.restore_point.id, None).unwrap();
    assert_eq!(fs::read(media.join("index.db-shm")).unwrap(), b"and this");
}

#[test]
fn a_zip_that_isnt_roadies_is_never_touched() {
    let fx = fixture("zips");
    show(&fx);
    let out = fx.root.join("out");
    write(&out.join("Sunday.zip"), b"someone's own");
    write(&out.join("Sunday.zip.sha256"), b"and their note");
    let mut req = ExportRequest::new(vec![key("docs/Themes")], out.clone());
    req.package_name = Some("Sunday".into());
    let export = |zip: bool, req: &mut ExportRequest| {
        req.also_zip = zip;
        export::run(&fx.engine, req, &Progress::silent(), &Cancel::new()).unwrap()
    };
    let plain = export(false, &mut req).package.unwrap();
    let with_zip = export(true, &mut req);
    let (pkg2, zip2) = (with_zip.package.unwrap(), with_zip.zip.unwrap());
    write(&fx.engine.locations.docs.join("Themes/Sermon.pro"), b"sermon-v2");
    let theirs = || (fs::read(out.join("Sunday.zip")).unwrap(), fs::read(out.join("Sunday.zip.sha256")).unwrap());
    let before = theirs();
    let repaired = repair::repair_export(&fx.engine, &plain, &req, None, &Progress::silent(), &Cancel::new()).unwrap();
    assert_eq!(repaired.zip, None);
    assert_eq!(theirs(), before);
    // Its own .zip is found whatever its name is, and follows the repair.
    let repaired = repair::repair_export(&fx.engine, &pkg2, &req, None, &Progress::silent(), &Cancel::new()).unwrap();
    assert_eq!(repaired.zip.as_deref(), Some(zip2.as_path()));
    let inside = open(&fx, &zip2).unwrap();
    assert_eq!(fs::read(inside.payload_file("docs/Themes/Sermon.pro")).unwrap(), b"sermon-v2");
    // Removing a replaced archive takes its own .zip along, and only that.
    export::discard(&fx.engine, &pkg2).unwrap();
    export::discard(&fx.engine, &plain).unwrap();
    assert_eq!(theirs(), before);
    let mut left: Vec<String> = fs::read_dir(&out).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    left.sort();
    assert_eq!(left, ["Sunday.zip", "Sunday.zip.sha256"]);
}

#[test]
fn stopping_a_repair_or_a_zip_anywhere_leaves_nothing_half_done() {
    let fx = fixture("zipstop");
    show(&fx);
    let out = fx.root.join("out");
    let made = export_to(&fx, &["docs/Themes"], &out, true);
    let (pkg, zip) = (made.package.unwrap(), made.zip.unwrap());
    write(&fx.engine.locations.docs.join("Themes/Sermon.pro"), b"sermon-v2");
    let all = || {
        let mut v: Vec<(String, Vec<u8>)> = tree(&pkg).into_iter().collect();
        v.push(("zip".into(), fs::read(&zip).unwrap()));
        v.push(("files".into(), fs::read_dir(&out).unwrap().count().to_string().into_bytes()));
        v
    };
    let before = all();
    let req = repair::request_from_archive(&fx.engine, &pkg, &Progress::silent(), &Cancel::new()).unwrap();
    let mut stops = 0;
    for n in 1.. {
        if repair::repair_export(&fx.engine, &pkg, &req, None, &Progress::silent(), &Cancel::at_check(n)).is_ok() {
            break;
        }
        stops += 1;
        assert!(all() == before, "stopped at check {n}");
    }
    assert!(stops > 10, "{stops}");
    assert_eq!(fs::read_dir(&out).unwrap().count(), 3);
    // An export stopped while its .zip is made: the archive is done, and
    // says why there's no .zip.
    let mut saw = false;
    for n in 1.. {
        let dest = fx.root.join(format!("out-{n}"));
        fs::create_dir_all(&dest).unwrap();
        let mut req = ExportRequest::new(vec![key("docs/Themes")], dest.clone());
        req.also_zip = true;
        match export::run(&fx.engine, &req, &Progress::silent(), &Cancel::at_check(n)) {
            Err(_) => assert_eq!(fs::read_dir(&dest).unwrap().count(), 0, "check {n}"),
            Ok(r) if r.zip.is_none() => {
                saw = true;
                assert!(r.zip_problem.is_some());
                assert_eq!(fs::read_dir(&dest).unwrap().count(), 1, "check {n}");
                assert!(open(&fx, &r.package.unwrap()).is_ok());
            }
            Ok(_) => break,
        }
    }
    assert!(saw);
}

#[test]
fn a_restore_point_thats_still_needed_cant_be_deleted() {
    let (fx, _, id) = themes_imported("needed", ConflictPolicy::Replace);
    let store = fx.engine.paths.restore_points();
    let undone = undo(&fx, &id, None).unwrap().id;
    // As if the power went out during that undo.
    let set = |id: &str, from: &str, to: &str| {
        let info = store.join(id).join("Info.json");
        fs::write(&info, fs::read_to_string(&info).unwrap().replace(from, to)).unwrap();
    };
    set(&undone, "committed", "inProgress");
    let e = restore::delete(&fx.engine, &id).unwrap_err().to_string();
    assert!(e.contains("still needs it"), "{e}");
    assert!(store.join(&id).exists());
    // Gone anyway (by hand): finishing says so instead of claiming success.
    fs::remove_dir_all(store.join(&id)).unwrap();
    let e = undo(&fx, &undone, None).unwrap_err().to_string();
    assert!(e.contains("can't be finished"), "{e}");
    assert!(restore::interrupted(&store).is_empty(), "the banner goes away");
    restore::delete(&fx.engine, &undone).unwrap();
    assert!(restore::list(&store).is_empty());
}

#[test]
fn counts_are_the_same_everywhere() {
    let (fx, _, id) = themes_imported("counts", ConflictPolicy::ClearAndReplace);
    let info = restore::list(&fx.engine.paths.restore_points()).into_iter().find(|i| i.id == id).unwrap();
    let shown = roadie_core::recovery::contents(&fx.engine, &id).unwrap();
    assert_eq!(info.change_count as usize, shown.changes.len());
    assert_eq!(shown.left_to_undo(None).len(), shown.changes.len());
}

#[test]
fn one_outside_file_without_a_place_doesnt_stop_the_rest() {
    let fx = fixture("noplace");
    let blocked = "external/home/Library/Mobile Documents/com~apple~CloudDocs/bg.mov";
    let pkg = craft(&fx, &[("external/home", "external", vec![(blocked, b"video"), ("external/home/Shows/bg.mov", b"video")])]);
    let a = open(&fx, &pkg).unwrap();
    let mut o = PlanOptions::new(ConflictPolicy::Replace, fx.engine.locations.home.clone());
    o.external.placements.insert("external/home".into(), roadie_core::external::ExternalPlacement::SameLocation);
    let plan = plan_with(&fx, &a, &["external/home"], &o).unwrap();
    assert_eq!(plan.write_count(), 1);
    assert_eq!(plan.skipped_names.len(), 1);
    assert_eq!(plan.skipped_names[0].0, blocked);
    let here = roadie_core::advisories::LocalFacts::default();
    let notes = import::review_advisories(&fx.engine, &a, &plan, &here, None);
    let note = notes.iter().find(|n| n.id == "import.skippedNames").unwrap();
    assert!(note.detail.contains("can't go back to the same place"), "{}", note.detail);
}

#[test]
fn startup_places_are_refused_on_any_drive() {
    use roadie_core::external::is_autorun_place as bad;
    for p in [
        &["Users", "bob", "Library", "LaunchAgents"][..],
        &["bob", "Library", "LaunchAgents"],
        &["Users", "bob", "Library", "Preferences"],
        &["Users", "bob", "AppData", "Roaming"],
        &["ProgramData", "Microsoft", "Windows", "Start Menu", "Programs", "Startup"],
        &["Windows", "System32"],
        &[".ssh"],
    ] {
        assert!(bad(p), "{p:?}");
    }
    for p in [&["Library", "Loops"][..], &["Shows", "Library"], &["Media", "Windows"], &["Users", "bob", "Movies"], &[]] {
        assert!(!bad(p), "{p:?}");
    }
}

#[test]
fn copies_for_inspection_stay_out_of_everyones_folders() {
    let (fx, _, id) = themes_imported("copyout", ConflictPolicy::Replace);
    let desk = fx.root.join("desk");
    fs::create_dir_all(&desk).unwrap();
    let copy = |to: &Path| roadie_core::recovery::extract(&fx.engine, &id, None, to, false, &Progress::silent(), &Cancel::new());
    for bad in [desk.join("../home/Documents/ProPresenter/Themes"), fx.engine.paths.restore_points()] {
        assert!(copy(&bad).is_err(), "{}", bad.display());
    }
    copy(&desk).unwrap();
}

#[test]
fn a_zip_too_big_for_the_drive_is_left_out_with_a_reason() {
    let a = roadie_core::advisories::no_room_for_zip(6 << 30);
    assert!(a.detail.contains("4 GB") && a.severity == roadie_core::advisories::Severity::Caution);
}

#[test]
fn a_leftover_from_a_crash_goes_at_the_next_export() {
    let fx = fixture("leftover");
    show(&fx);
    let out = fx.root.join("out");
    write(&out.join(".Old.roadie.partial-1/payload/x"), b"half");
    write(&out.join(".Someone.roadie.partial-2/payload/x"), b"not ours");
    let list = serde_json::json!([{ "partial": out.join(".Old.roadie.partial-1"), "aside": null, "place": null }]);
    fs::write(fx.engine.paths.root.join("unfinished.json"), list.to_string()).unwrap();
    export_to(&fx, &["docs/Themes"], &out, false);
    assert!(!out.join(".Old.roadie.partial-1").exists());
    assert!(out.join(".Someone.roadie.partial-2").exists());
    assert!(!fx.engine.paths.root.join("unfinished.json").exists());
}

#[test]
fn thousands_of_single_picks_are_checked_quickly() {
    let fx = fixture("picks");
    let songs = fx.engine.locations.docs.join("Libraries/Default");
    fs::create_dir_all(&songs).unwrap();
    let picks: Vec<ItemKey> = (0..6000)
        .map(|n| {
            fs::write(songs.join(format!("{n}.pro")), b"x").unwrap();
            key(&format!("docs/Libraries/Default/{n}.pro"))
        })
        .collect();
    let out = fx.root.join("out");
    fs::create_dir_all(&out).unwrap();
    let req = ExportRequest::new(picks, out);
    let start = std::time::Instant::now();
    let pf = export::preflight(&fx.engine, &req, &RunLog::null(), &Cancel::new()).unwrap();
    assert_eq!(pf.total_files, 6000);
    assert!(start.elapsed().as_secs_f64() < 5.0, "{:?}", start.elapsed());
    assert!(export::preflight(&fx.engine, &req, &RunLog::null(), &Cancel::at_check(3)).is_err(), "and can be cancelled");
}

#[test]
fn undoing_shows_progress_in_bytes() {
    let (fx, _, id) = themes_imported("bytes", ConflictPolicy::Replace);
    let seen = Arc::new(std::sync::Mutex::new((0u64, 0u64)));
    let s = seen.clone();
    let p = Progress::new(move |u| {
        if u.phase == roadie_core::support::Phase::Restoring {
            *s.lock().unwrap() = (u.bytes_done, u.bytes_total);
        }
    });
    revert(&fx.engine, &id, &p, &Cancel::new()).unwrap();
    let (done, total) = *seen.lock().unwrap();
    assert!(total > 0 && done == total, "{done} of {total}");
}

#[test]
fn a_finished_archive_is_kept_when_its_final_name_cant_be_given() {
    let fx = fixture("lastname");
    show(&fx);
    let out = fx.root.join("out");
    let mut req = ExportRequest::new(vec![key("docs/Themes")], out.clone());
    req.package_name = Some("Sunday".into());
    fs::create_dir_all(&out).unwrap();
    // Something takes the name while the archive is being made.
    let taken = out.join("Sunday.roadie/x");
    let p = Progress::new(move |u| {
        if u.phase == roadie_core::support::Phase::Verifying {
            write(&taken, b"in the way");
        }
    });
    let e = export::run(&fx.engine, &req, &p, &Cancel::new()).unwrap_err().to_string();
    assert!(e.contains("complete and verified"), "{e}");
    let kept = fs::read_dir(&out).unwrap().flatten().map(|e| e.path()).find(|p| p.to_string_lossy().contains(".partial-")).unwrap();
    assert!(e.contains(&*kept.to_string_lossy()), "it says where: {e}");
    let named = out.join("Kept.roadie");
    fs::rename(&kept, &named).unwrap();
    open(&fx, &named).unwrap();
    // The next run doesn't take it for a leftover.
    write(&fx.engine.locations.docs.join("Themes/More.pro"), b"x");
    export_to(&fx, &["docs/Themes"], &out, false);
    assert!(named.exists());
}
