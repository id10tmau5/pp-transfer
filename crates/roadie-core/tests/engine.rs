// =============================================================================
// File        : engine.rs
// Project     : Roadie for ProPresenter (https://github.com/id10tmau5/roadie-pp)
// Description : End-to-end tests of the engine on throwaway folders: export,
//               verification and tamper detection, zips (including "zip
//               slip"), every import policy, rollback after a failure,
//               interrupted-import recovery, undo and undo-of-undo, outside
//               files with link updates, and the free-space preflight.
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
use roadie_core::{relink, util, validate};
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

fn import_all(fx: &Fx, a: &validate::ValidatedArchive, sel: &[&str], policy: ConflictPolicy) -> import::ImportResult {
    let opts = PlanOptions::new(policy, fx.engine.locations.home.clone());
    let plan =
        import::plan(&fx.engine, a, &sel.iter().map(|s| key(s)).collect::<Vec<_>>(), &opts, &Progress::silent(), &Cancel::new()).unwrap();
    let req =
        ImportRequest { archive: a, plan, mode: TransferMode::Advanced, extra_backup_folder: None, dry_run: false, relink_links: false };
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
    let undo = restore::revert(&dst.engine, &rp.id, &Progress::silent(), &Cancel::new()).unwrap();
    assert_eq!(tree(&d), before, "undo restores exactly");
    restore::revert(&dst.engine, &undo.id, &Progress::silent(), &Cancel::new()).unwrap();
    assert_eq!(tree(&d), after, "undoing the undo re-applies the import");
    assert!(restore::revert(&dst.engine, &rp.id, &Progress::silent(), &Cancel::new()).is_err(), "can't undo twice");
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
    restore::revert(&dst.engine, &r.restore_point.unwrap().id, &Progress::silent(), &Cancel::new()).unwrap();
    assert_eq!(tree(&d), before);

    let r = import_all(&dst, &a, &["docs/Themes"], ConflictPolicy::ClearAndReplace);
    assert_eq!(tree(&d.join("Themes")), tree(&src.engine.locations.docs.join("Themes")), "exact copy of the source");
    restore::revert(&dst.engine, &r.restore_point.unwrap().id, &Progress::silent(), &Cancel::new()).unwrap();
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
    let req =
        ImportRequest { archive: &a, plan, mode: TransferMode::Advanced, extra_backup_folder: None, dry_run: false, relink_links: false };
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
        let mut w = restore::ChangeWriter { rp: &mut rp, log: &log, progress: None };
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
    restore::revert(&fx.engine, &id, &Progress::silent(), &Cancel::new()).unwrap();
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
    let req = ImportRequest { archive: &a, plan, mode: TransferMode::Basic, extra_backup_folder: None, dry_run: true, relink_links: false };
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
    let req =
        ImportRequest { archive: &a, plan, mode: TransferMode::Advanced, extra_backup_folder: None, dry_run: false, relink_links: true };
    let r = import::run(&dst.engine, &req, &Progress::silent(), &Cancel::new()).unwrap();

    let landed = chosen.join("downloads/pp-test/bg one.png");
    assert_eq!(fs::read(&landed).unwrap(), b"PNGDATA");
    let s = r.relink.unwrap();
    assert_eq!(s.links_changed, 1, "{s:?}");
    let song = dst.engine.locations.docs.join("Libraries/Default/Song.pro");
    let now = fs::read(&song).unwrap();
    assert!(String::from_utf8_lossy(&now).contains("Show%20Media/downloads/pp-test/bg%20one.png"), "link points at the new place");
    assert!(String::from_utf8_lossy(&now).contains(&format!("notes {abs}")), "plain text is never rewritten");

    restore::revert(&dst.engine, &r.restore_point.unwrap().id, &Progress::silent(), &Cancel::new()).unwrap();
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
    assert_eq!(removed.len(), 2, "clear & replace saves each file separately");
    let local_only = removed.iter().find(|x| x.file_name == "Local Only.pro").unwrap();
    assert_eq!(local_only.item.as_deref(), Some("docs/Themes"));
    assert_eq!(local_only.extension, "pro");
    assert_eq!(local_only.meta.size, 4);
    assert!(local_only.meta.modified.is_some());
    assert!(!local_only.meta.drive.is_empty());
    let added: Vec<_> = c.changes.iter().filter(|x| x.kind == ChangeKind::Added).collect();
    assert_eq!(added.len(), 3);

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
    restore::revert(&dst.engine, &id, &Progress::silent(), &Cancel::new()).unwrap();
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
    restore::revert(&dst.engine, &r.restore_point.id, &p, &c).unwrap();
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
/// ProPresenter's own program files, as on the church Mac.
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
    assert!(notes.iter().any(|n| n.starts_with("2 ProPresenter Cloud workspace(s)")), "{notes:?}");
    assert!(notes.iter().any(|n| n.starts_with("Bibles are left out")), "{notes:?}");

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

    // Into a computer with its own cloud workspace: Clear & replace leaves
    // that alone, and undo puts everything back.
    let dst = fixture("win22-dst");
    let cloud = dst.engine.locations.support.join("Workspaces/mine");
    write(&cloud.join("x.cloud"), b"cloud");
    write(&cloud.join("DocumentStore/db"), b"my cloud db");
    let before = tree(&dst.root.join("home"));
    let a = open(&dst, r2.package.as_ref().unwrap()).unwrap();
    let res = import_all(&dst, &a, &["support/Workspaces"], ConflictPolicy::ClearAndReplace);
    assert_eq!(fs::read(cloud.join("DocumentStore/db")).unwrap(), b"my cloud db");
    assert!(dst.engine.locations.support.join(thumbs.trim_start_matches("support/")).join("t1.png").exists());
    drop(a);
    restore::revert(&dst.engine, &res.restore_point.unwrap().id, &Progress::silent(), &Cancel::new()).unwrap();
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
    for bad in ["support/Helpers", "support/RVBibles/v2", "support/Workspaces/x/y.cloud"] {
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
