// =============================================================================
// File        : import.rs
// Project     : Roadie for ProPresenter (https://github.com/id10tmau5/roadie-pp)
// Description : Imports a verified archive onto this computer.
//                 1. Plan (read-only): compare each chosen item with what is
//                    here: new, changed, identical, or blocked by something
//                    in the way; plus files that exist only here. The
//                    workspace library (databases) is kept or swapped as
//                    one unit, and database side files never mix.
//                 2. Free space is checked on every drive the import touches
//                    (ProPresenter's folders, outside-file folders, the
//                    restore point, an extra backup) before anything is
//                    changed, and again right before writing.
//                 3. Optional extra backup of what will be replaced.
//                 4. Changes go through a journal-first restore point; any
//                    failure or cancel rolls everything back automatically.
//                 5. Experimental: links to moved outside files are updated
//                    and per-user fonts are registered (Windows).
// Author      : Rocky Cooper (id10tmau5)
// Version     : 1.0.0
// Created     : 2026-12-21
// License     : MIT
// =============================================================================

use crate::advisories;
use crate::archive::{ArchiveKind, ManifestItem};
use crate::decoders;
use crate::engine::Engine;
use crate::error::{bytes, Result, RoadieError};
use crate::export::{self, PackageFile, PackageOptions};
use crate::external::{self, ExternalMapper, ExternalOptions, ExternalPlacement, ExternalReference};
use crate::fonts;
use crate::guard::{GuardReport, TaskKind};
use crate::model::{ItemCategory, ItemKey, Platform, Root};
use crate::paths::{self, file_kind, FileKind};
use crate::relink::{self, RelinkSummary};
use crate::restore::{self, ChangeWriter, Op, RestorePoint, RestorePointInfo, RestoreReason, RestoreStatus};
use crate::scan;
use crate::settings::ConflictPolicy;
use crate::space::{self, SpaceNeed, SpaceReport};
use crate::speed;
use crate::support::{self, Cancel, KeepAwake, Phase, Progress, RunLock, RunLog};
use crate::util;
use crate::validate::ValidatedArchive;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum FileState {
    New,
    Changed,
    Identical,
    /// Something that isn't a matching file is in the way.
    Blocked,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlannedFile {
    pub payload_path: String,
    // Only the path and the state go to the window (there can be many).
    #[serde(skip)]
    pub source: PathBuf,
    #[serde(skip)]
    pub destination: PathBuf,
    #[serde(skip)]
    pub size: u64,
    #[serde(skip)]
    pub sha256: String,
    pub state: FileState,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanGroup {
    pub key: ItemKey,
    pub item: ManifestItem,
    pub destination: PathBuf,
    pub destination_exists: bool,
    pub files: Vec<PlannedFile>,
    /// Files here (inside this item) that the archive doesn't have.
    pub existing_only: Vec<String>,
    pub existing_only_bytes: u64,
    pub policy: ConflictPolicy,
    /// Outside files: where they're going.
    pub placement: Option<ExternalPlacement>,
    /// Part of the workspace library: kept or swapped as one unit.
    pub library: bool,
    /// This computer's leftover database side files (-wal, -shm, -journal)
    /// next to a database being replaced. They must go with the old one.
    pub stale: Vec<PathBuf>,
}

/// "x.sqlite3-wal" -> "x.sqlite3" (SQLite's side files).
fn database_of(name: &str) -> Option<&str> {
    restore::DATABASE_SIDES.iter().find_map(|s| name.strip_suffix(s)).filter(|b| !b.is_empty())
}

impl PlanGroup {
    /// What was chosen, which can be one part of the archive's item.
    pub fn category(&self) -> ItemCategory {
        scan::category_for(&self.key)
    }
    fn count(&self, s: FileState) -> usize {
        self.files.iter().filter(|f| f.state == s).count()
    }
    pub fn new_count(&self) -> usize {
        self.count(FileState::New)
    }
    pub fn changed_count(&self) -> usize {
        self.count(FileState::Changed)
    }
    pub fn identical_count(&self) -> usize {
        self.count(FileState::Identical)
    }
    pub fn blocked_count(&self) -> usize {
        self.count(FileState::Blocked)
    }
    /// Anything of this item already here.
    fn anything_here(&self) -> bool {
        !self.existing_only.is_empty() || self.files.iter().any(|f| f.state != FileState::New)
    }

    /// What the chosen option means for this item. The workspace library
    /// is all or nothing: "keep" leaves this computer's library alone, and
    /// "replace" swaps the whole library.
    pub fn effective(&self) -> ConflictPolicy {
        match self.policy {
            ConflictPolicy::KeepExisting if self.library && self.anything_here() => ConflictPolicy::Skip,
            ConflictPolicy::Replace if self.library => ConflictPolicy::ClearAndReplace,
            p => p,
        }
    }

    pub fn files_to_write(&self) -> Vec<&PlannedFile> {
        match self.effective() {
            ConflictPolicy::Skip => vec![],
            ConflictPolicy::KeepExisting => self.files.iter().filter(|f| f.state == FileState::New).collect(),
            ConflictPolicy::Replace => self.files.iter().filter(|f| f.state != FileState::Identical).collect(),
            ConflictPolicy::ClearAndReplace => self.files.iter().collect(),
        }
    }

    pub fn write_bytes(&self) -> u64 {
        self.files_to_write().iter().map(|f| f.size).sum()
    }

    /// Existing files that will move into the restore point.
    pub fn displaced_count(&self) -> usize {
        match self.effective() {
            ConflictPolicy::Skip => 0,
            ConflictPolicy::KeepExisting => self.stale.len(),
            ConflictPolicy::Replace => self.changed_count() + self.blocked_count() + self.stale.len(),
            ConflictPolicy::ClearAndReplace => {
                self.files.iter().filter(|f| f.state != FileState::New).count() + self.existing_only.len() + self.stale.len()
            }
        }
    }

    /// Bytes of existing files that will move into the restore point.
    pub fn displaced_bytes(&self) -> u64 {
        let size = |p: &PathBuf| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
        let size_here = |f: &PlannedFile| size(&f.destination);
        let stale: u64 = self.stale.iter().map(size).sum();
        match self.effective() {
            ConflictPolicy::Skip => 0,
            ConflictPolicy::KeepExisting => stale,
            ConflictPolicy::Replace => {
                self.files.iter().filter(|f| matches!(f.state, FileState::Changed | FileState::Blocked)).map(size_here).sum::<u64>() + stale
            }
            ConflictPolicy::ClearAndReplace => {
                self.files.iter().filter(|f| f.state != FileState::New).map(size_here).sum::<u64>() + self.existing_only_bytes + stale
            }
        }
    }

    /// Plain-language summary of what will happen.
    pub fn action_summary(&self) -> String {
        match self.effective() {
            ConflictPolicy::Skip if self.policy == ConflictPolicy::KeepExisting => {
                "This computer's workspace library stays as it is (it's kept or replaced as a whole).".into()
            }
            ConflictPolicy::Skip => "Not imported.".into(),
            ConflictPolicy::KeepExisting => {
                format!("Add {} new file(s). {} differing file(s) here are kept as they are.", self.new_count(), self.changed_count())
            }
            ConflictPolicy::Replace => format!(
                "Add {}, replace {}, leave {} identical and {} local-only file(s) alone.",
                self.new_count(),
                self.changed_count() + self.blocked_count(),
                self.identical_count(),
                self.existing_only.len()
            ),
            ConflictPolicy::ClearAndReplace => format!(
                "Move {} existing file(s) into the restore point, then write all {} incoming file(s) fresh.",
                self.displaced_count(),
                self.files.len()
            ),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportPlan {
    pub groups: Vec<PlanGroup>,
    pub excluded_program_files: Vec<String>,
    /// Files whose names this OS can't store (skipped, with the reason).
    pub skipped_names: Vec<(String, String)>,
    /// Thumbnail previews left out (PlanOptions::include_thumbnails off).
    pub thumbnails_left_out: u64,
    /// Incoming Windows preference files this computer keeps its own copy of.
    pub kept_private: Vec<String>,
    /// Items set to Clear out and replace that would have written nothing: left
    /// alone, so what's here isn't emptied.
    pub clear_refused: Vec<String>,
    /// Outside files that have nowhere to go: the chosen drive, share or
    /// folder isn't there. Nothing of these is imported.
    pub unplaced: Vec<String>,
    /// Incoming files left out because a folder with that name is here. A
    /// file never takes a folder's place.
    pub in_the_way: Vec<String>,
    /// The workspace library, when part of it would be left out: not
    /// imported at all, because its files only work together.
    pub library_incomplete: Vec<String>,
}

impl ImportPlan {
    pub fn write_bytes(&self) -> u64 {
        self.groups.iter().map(|g| g.write_bytes()).sum()
    }
    pub fn write_count(&self) -> usize {
        self.groups.iter().map(|g| g.files_to_write().len()).sum()
    }
    pub fn displaced_count(&self) -> usize {
        self.groups.iter().map(|g| g.displaced_count()).sum()
    }
    pub fn categories(&self) -> BTreeSet<ItemCategory> {
        self.groups.iter().filter(|g| g.effective() != ConflictPolicy::Skip).map(|g| g.category()).collect()
    }
}

#[derive(Debug, Clone)]
pub struct PlanOptions {
    pub default_policy: ConflictPolicy,
    /// Per item key ("docs/Themes").
    pub policies: HashMap<String, ConflictPolicy>,
    pub include_program_files: bool,
    /// Bring workspace thumbnail previews that travel inside a workspace
    /// item (off: they are only previews).
    pub include_thumbnails: bool,
    pub external: ExternalOptions,
}

impl PlanOptions {
    pub fn new(default_policy: ConflictPolicy, home: PathBuf) -> Self {
        PlanOptions {
            default_policy,
            policies: HashMap::new(),
            include_program_files: false,
            include_thumbnails: false,
            external: ExternalOptions::new(home),
        }
    }
}

/// A file inside a workspace's thumbnail folder
/// ("support/Workspaces/<id>/Thumbnails/..." or the classic equivalent).
pub fn is_thumbnail_payload(path: &str) -> bool {
    let p: Vec<&str> = path.split('/').collect();
    p.len() > 4
        && p[0] == "support"
        && (p[1].eq_ignore_ascii_case(scan::WORKSPACE_DATABASES) || p[1].eq_ignore_ascii_case(scan::CLASSIC_WORKSPACES))
        && p[3].eq_ignore_ascii_case("Thumbnails")
}

/// True when `path` is in a ProPresenter Cloud workspace on this computer
/// (checked from `root` down), which an import must never write into.
fn in_cloud_workspace(path: &Path, root: &Path) -> bool {
    path.ancestors().take_while(|a| a.starts_with(root) && *a != root).any(scan::is_cloud_workspace)
}

const PROTECTED_PLACE: &str = "would land inside ProPresenter's or Roadie's own folders";

/// Checks where files really land (links and short names resolved), once
/// per folder.
struct PlaceCheck {
    own: Vec<PathBuf>,
    support: PathBuf,
    /// Settings folders of this user ("same place" never goes there), and
    /// folders whose contents the system starts by itself (nothing does).
    private: Vec<PathBuf>,
    startup: Vec<PathBuf>,
    /// Exceptions Roadie places files in itself: fonts and ProPresenter's.
    fine: Vec<PathBuf>,
    seen: HashMap<(Root, bool, PathBuf), Option<String>>,
}

impl PlaceCheck {
    fn new(engine: &Engine) -> Self {
        let mut own: Vec<PathBuf> = engine.locations.protected().iter().map(|p| paths::real_path(p)).collect();
        own.push(paths::real_path(&engine.paths.root));
        let home = paths::real_path(&engine.locations.home);
        let real = |p: PathBuf| paths::real_path(&p);
        let mut private = vec![home.join("Library"), home.join("AppData")];
        private.extend(crate::platform::settings_folders().into_iter().map(real));
        let fine = [
            crate::platform::user_font_dir(&engine.locations.home),
            engine.locations.support.parent().unwrap_or(&home).join("RenewedVision"),
        ];
        PlaceCheck {
            own,
            support: paths::real_path(&engine.locations.support),
            private,
            startup: crate::platform::startup_folders(&home).into_iter().map(real).collect(),
            fine: fine.into_iter().map(real).collect(),
            seen: HashMap::new(),
        }
    }

    /// Why nothing may be written at `dest`, if so.
    /// `same_place`: an outside file going back to where it was, rather than
    /// into a folder someone chose.
    fn problem(&mut self, engine: &Engine, root: Root, same_place: bool, dest: &Path) -> Option<String> {
        let parent = dest.parent().unwrap_or(dest).to_path_buf();
        let folder = self.seen.entry((root, same_place, parent.clone())).or_insert_with(|| {
            let real = paths::real_path(&parent);
            if root == Root::External {
                let within = |list: &[PathBuf]| list.iter().any(|p| paths::is_inside(&real, p));
                if within(&self.startup) {
                    return Some("would land where the system starts things by itself".into());
                }
                if same_place && within(&self.private) && !within(&self.fine) {
                    return Some("would land among this computer's settings. Choose a folder instead".into());
                }
                return within(&self.own).then(|| PROTECTED_PLACE.to_string());
            }
            let base = engine.locations.root_dir(root)?;
            if scan::is_cloud_workspace(&parent) || in_cloud_workspace(&parent, base) {
                return Some("is in a ProPresenter Cloud workspace on this computer, which Roadie never changes".into());
            }
            Self::never_offered(&self.support, root, &real)
        });
        if let Some(why) = folder {
            return Some(why.clone());
        }
        // The file or folder itself (an item can be a top-level folder).
        if root == Root::Support && file_kind(dest) != FileKind::Missing {
            return Self::never_offered(&self.support, root, &paths::real_path(dest));
        }
        None
    }

    fn never_offered(support: &Path, root: Root, real: &Path) -> Option<String> {
        if root != Root::Support || !paths::is_inside(real, support) {
            return None;
        }
        let first = real.components().nth(support.components().count())?.as_os_str().to_string_lossy().into_owned();
        scan::is_never_offered(root, &first).then(|| "is ProPresenter's own program or license folder".to_string())
    }
}

fn file_state(dest: &Path, size: u64, hash: &str, stop: &Path, progress: &Progress, cancel: &Cancel) -> Result<FileState> {
    // Bytes count as "compared" whether or not they needed hashing, so the bar ends at 100%.
    let skip = |state| {
        progress.add_bytes(size);
        Ok(state)
    };
    // Something that isn't a folder where a parent folder must go.
    let mut parent = dest.parent();
    while let Some(p) = parent {
        if p == stop || !paths::is_inside(p, stop) {
            break;
        }
        match file_kind(p) {
            FileKind::Dir | FileKind::Missing => {}
            _ => return skip(FileState::Blocked),
        }
        parent = p.parent();
    }
    match file_kind(dest) {
        FileKind::Missing => skip(FileState::New),
        FileKind::File => {
            let here = std::fs::metadata(dest).map(|m| m.len()).unwrap_or(u64::MAX);
            if here != size {
                return skip(FileState::Changed);
            }
            Ok(if support::sha256_remembered(dest, progress, cancel)? != hash { FileState::Changed } else { FileState::Identical })
        }
        _ => skip(FileState::Blocked),
    }
}

/// A database and its side files only work together, so choosing any of them
/// means all of them. Returns the choices with each such file replaced by
/// its database, the archive's side files for each database, and the option
/// that was picked for it.
#[allow(clippy::type_complexity)]
fn whole_databases(
    archive: &ValidatedArchive,
    selection: &[ItemKey],
    policies: &HashMap<String, ConflictPolicy>,
) -> (Vec<ItemKey>, BTreeMap<ItemKey, Vec<ItemKey>>, HashMap<String, ConflictPolicy>) {
    let has = |k: &str| archive.checksums.contains_key(&format!("{}/{k}", crate::archive::PAYLOAD));
    let mut policies = policies.clone();
    let mut sides: BTreeMap<ItemKey, Vec<ItemKey>> = BTreeMap::new();
    let mut keys = Vec::new();
    for key in selection {
        let text = key.to_string();
        let main = database_of(&text).filter(|m| has(m)).map(str::to_string).unwrap_or_else(|| text.clone());
        let beside: Vec<ItemKey> = if has(&main) {
            restore::DATABASE_SIDES
                .iter()
                .map(|s| format!("{main}{s}"))
                .filter(|k| has(k))
                .filter_map(|k| ItemKey::parse(&k).ok())
                .collect()
        } else {
            vec![]
        };
        match ItemKey::parse(&main) {
            Ok(m) if !beside.is_empty() => {
                if let Some(p) = policies.get(&text).copied() {
                    policies.entry(main).or_insert(p);
                }
                sides.insert(m.clone(), beside);
                keys.push(m);
            }
            _ => keys.push(key.clone()),
        }
    }
    (keys, sides, policies)
}

/// Compares the chosen archive items with this computer. Read-only.
pub fn plan(
    engine: &Engine,
    archive: &ValidatedArchive,
    selection: &[ItemKey],
    o: &PlanOptions,
    progress: &Progress,
    cancel: &Cancel,
) -> Result<ImportPlan> {
    let (selection, sides, policies) = whole_databases(archive, selection, &o.policies);
    let selection = &selection[..];
    let keys = ItemKey::normalize(selection);
    if keys.is_empty() {
        return Err(RoadieError::NothingSelected);
    }
    // Thumbnails chosen by their own key stay chosen when their workspace
    // is chosen too.
    let thumbs: Vec<String> =
        selection.iter().filter(|k| scan::category_for(k) == ItemCategory::Thumbnails).map(|k| k.to_string()).collect();
    let thumb_chosen =
        |p: &str| thumbs.iter().any(|t| p.strip_prefix(t.as_str()).is_some_and(|rest| rest.is_empty() || rest.starts_with('/')));
    let windows = Platform::current() == Platform::Windows;
    let programs: BTreeSet<&String> = archive.program_files.iter().collect();
    let mapper = ExternalMapper::new(&o.external);
    let names = paths::NameCache::default();
    let mut excluded = Vec::new();
    let mut skipped_names = Vec::new();
    let mut thumbnails_left_out = 0u64;
    let mut kept_private = Vec::new();
    let mut clear_refused = Vec::new();
    let (mut unplaced, mut in_the_way, mut library_incomplete) = (Vec::new(), Vec::new(), Vec::new());
    let mut place = PlaceCheck::new(engine);
    let mut groups = Vec::new();
    let incoming_files: Vec<Vec<(String, String)>> = keys
        .iter()
        .map(|k| {
            let mut files = archive.files_under(k);
            files.extend(sides.get(k).into_iter().flatten().flat_map(|side| archive.files_under(side)));
            files
        })
        .collect();
    let total: usize = incoming_files.iter().map(Vec::len).sum();
    let total_bytes: u64 =
        incoming_files.iter().flatten().map(|(p, _)| std::fs::metadata(archive.payload_file(p)).map(|m| m.len()).unwrap_or(0)).sum();
    let items: HashMap<&ItemKey, &ManifestItem> = archive.manifest.items.iter().map(|i| (&i.key, i)).collect();
    progress.begin(Phase::Planning, total as u64, total_bytes);

    for (key, incoming_here) in keys.iter().zip(incoming_files) {
        let item = key
            .containing()
            .find_map(|k| items.get(&k).copied())
            .cloned()
            .ok_or_else(|| RoadieError::ArchiveInvalid(format!("{key} isn't in this archive.")))?;
        if item.key != *key && incoming_here.is_empty() {
            return Err(RoadieError::ArchiveInvalid(format!("{key} isn't in this archive.")));
        }
        if windows {
            if let Some(why) = key.components().into_iter().find_map(paths::windows_name_problem) {
                return Err(RoadieError::Unsupported(format!("{key} can't be used on Windows: its name {why}")));
            }
        }
        let library = scan::is_library_key(key);
        scan::check_library_choice(key, &archive.payload_file(&key.to_string()))?;
        let mut policy = policies.get(&key.to_string()).copied().unwrap_or(o.default_policy);
        if key.root == Root::Prefs && Platform::current() != Platform::Macos {
            return Err(RoadieError::Unsupported("Preferences can only be imported on a Mac.".into()));
        }
        // Preferences describe one kind of computer: Mac to Mac, Windows to Windows.
        if scan::category_for(key) == ItemCategory::Preferences && archive.manifest.source.platform != Platform::current() {
            return Err(RoadieError::Unsupported(format!(
                "{key} holds {} preferences, which only work on a computer of the same kind.",
                archive.manifest.source.platform.title()
            )));
        }
        let (base, placement) = if key.root == Root::External {
            let group = external::group_key_for(&key.path);
            let placement = mapper.placement_for(&group);
            // Outside files are never "cleared": only matching files change.
            if policy == ConflictPolicy::ClearAndReplace {
                policy = ConflictPolicy::Replace;
            }
            match mapper.base_folder(&group, placement) {
                Some(b) => (b, Some(placement)),
                None => {
                    progress.advance(incoming_here.len() as u64, "");
                    if placement != ExternalPlacement::Skip {
                        unplaced.push(external::group_title(&group));
                    }
                    groups.push(PlanGroup {
                        key: key.clone(),
                        item,
                        destination: PathBuf::new(),
                        destination_exists: false,
                        files: vec![],
                        existing_only: vec![],
                        existing_only_bytes: 0,
                        policy: ConflictPolicy::Skip,
                        placement: Some(ExternalPlacement::Skip),
                        library: false,
                        stale: vec![],
                    });
                    continue;
                }
            }
        } else {
            (engine.locations.safe_path_for(key, &names)?, None)
        };
        if key.root != Root::External {
            if scan::is_cloud_workspace(&base) {
                return Err(RoadieError::UnsafePath(format!(
                    "{key} is a ProPresenter Cloud workspace on this computer, which Roadie never changes"
                )));
            }
            if let Some(why) = place.problem(engine, key.root, false, &base) {
                return Err(RoadieError::UnsafePath(format!("{key} {why}")));
            }
        }
        // Thumbnails chosen on their own come in; inside a workspace they
        // only come with include_thumbnails.
        let thumbs_wanted = o.include_thumbnails || scan::category_for(key) == ItemCategory::Thumbnails;

        let left_out_before = excluded.len() + skipped_names.len() + in_the_way.len();
        let mut planned = Vec::new();
        let mut incoming = BTreeSet::new();
        for (path, hash) in incoming_here {
            cancel.check()?;
            progress.advance(1, &path);
            if programs.contains(&path) && !o.include_program_files {
                excluded.push(path);
                continue;
            }
            if !thumbs_wanted && is_thumbnail_payload(&path) && !thumb_chosen(&path) {
                thumbnails_left_out += 1;
                continue;
            }
            if key.root == Root::Support && crate::restore::is_private_pref(Path::new(&path)) {
                kept_private.push(path);
                continue;
            }
            if windows {
                if let Some(why) = path.split('/').find_map(paths::windows_name_problem) {
                    skipped_names.push((path, why.to_string()));
                    continue;
                }
            }
            let file_key = ItemKey::parse(&path)?;
            let dest = match placement {
                // One file with nowhere to go doesn't stop the rest.
                Some(p) => match mapper.destination(&file_key, p) {
                    Ok(d) => d,
                    Err(e @ (RoadieError::Unsupported(_) | RoadieError::UnsafePath(_) | RoadieError::InvalidPath(_))) => {
                        skipped_names.push((path, e.to_string()));
                        continue;
                    }
                    Err(e) => return Err(e),
                },
                None => engine.locations.safe_path_for(&file_key, &names)?,
            };
            if file_kind(&dest) == FileKind::Dir {
                in_the_way.push(path);
                continue;
            }
            if let Some(why) = place.problem(engine, key.root, placement == Some(ExternalPlacement::SameLocation), &dest) {
                if key.root == Root::External {
                    skipped_names.push((path, why));
                    continue;
                }
                return Err(RoadieError::UnsafePath(format!("{path} {why}")));
            }
            incoming.insert(paths::name_key(&dest.to_string_lossy()));
            let source = archive.payload_file(&path);
            let size = std::fs::metadata(&source).map(|m| m.len()).unwrap_or(0);
            let stop = base.parent().unwrap_or(&base).to_path_buf();
            let state = file_state(&dest, size, &hash, &stop, progress, cancel)?;
            planned.push(PlannedFile { payload_path: path, source, destination: dest, size, sha256: hash, state });
        }
        // SQLite keeps recent changes in side files next to the database.
        // One computer's side file must never meet the other's database, so
        // a database and its side files are kept or replaced as one. That
        // includes a side file left behind with no database: SQLite would
        // replay it into the new one.
        let mut stale: Vec<PathBuf> = Vec::new();
        let mut sets: BTreeMap<PathBuf, Vec<usize>> = BTreeMap::new();
        for (i, f) in planned.iter().enumerate() {
            sets.entry(restore::database_main(&f.destination)).or_default().push(i);
        }
        let mut orphans = BTreeSet::new();
        for (main, members) in sets {
            let left: Vec<PathBuf> =
                restore::database_sides(&main).into_iter().filter(|p| !incoming.contains(&paths::name_key(&p.to_string_lossy()))).collect();
            let brings_main = members.iter().any(|i| planned[*i].destination == main);
            let main_here = file_kind(&main) == FileKind::File;
            if !brings_main {
                // The archive has a side file without its database.
                if main_here && !library {
                    orphans.extend(members);
                }
                continue;
            }
            if members.len() == 1 && left.is_empty() {
                continue;
            }
            let states: Vec<FileState> = members.iter().map(|i| planned[*i].state).collect();
            if policy == ConflictPolicy::KeepExisting {
                for i in members {
                    if main_here {
                        planned[i].state = FileState::Changed; // stays out with its database
                    } else if planned[i].state == FileState::Changed || planned[i].state == FileState::Identical {
                        stale.push(planned[i].destination.clone());
                        planned[i].state = FileState::New;
                    }
                }
                if !main_here {
                    stale.extend(left);
                }
            } else if !left.is_empty() || states.iter().any(|s| *s != FileState::Identical) {
                for i in members {
                    if planned[i].state == FileState::Identical {
                        planned[i].state = FileState::Changed;
                    }
                }
                stale.extend(left);
            }
        }
        if !orphans.is_empty() {
            let mut i = 0;
            planned.retain(|f| {
                let out = orphans.contains(&i);
                i += 1;
                if out {
                    skipped_names.push((f.payload_path.clone(), "belongs to a database that isn't in the archive".into()));
                }
                !out
            });
        }
        let mut existing_only = Vec::new();
        let mut existing_only_bytes = 0;
        if placement.is_none() && file_kind(&base) == FileKind::Dir {
            for f in scan::walk(&base).files {
                let listed = incoming.contains(&paths::name_key(&f.path.to_string_lossy())) || stale.contains(&f.path);
                if !listed && !crate::restore::is_private_pref(&f.path) {
                    existing_only.push(f.relative);
                    existing_only_bytes += f.size;
                }
            }
        }
        let mut group = PlanGroup {
            key: key.clone(),
            item,
            destination_exists: file_kind(&base) != FileKind::Missing,
            destination: base,
            files: planned,
            existing_only,
            existing_only_bytes,
            policy,
            placement,
            library,
            stale,
        };
        // Clearing with nothing to put in its place would just empty it.
        if group.effective() == ConflictPolicy::ClearAndReplace && group.files.is_empty() && group.anything_here() {
            clear_refused.push(key.to_string());
            group.policy = ConflictPolicy::Skip;
        }
        // Half a library is worse than none.
        if library && excluded.len() + skipped_names.len() + in_the_way.len() > left_out_before && group.effective() != ConflictPolicy::Skip
        {
            library_incomplete.push(key.to_string());
            group.policy = ConflictPolicy::Skip;
        }
        groups.push(group);
    }
    progress.finish_phase();
    Ok(ImportPlan {
        groups,
        excluded_program_files: excluded,
        skipped_names,
        thumbnails_left_out,
        kept_private,
        clear_refused,
        unplaced,
        in_the_way,
        library_incomplete,
    })
}

// MARK: - Space ----------------------------------------------------------------------

/// Every drive an import touches, and how much each needs.
pub fn space_needs(engine: &Engine, plan: &ImportPlan, extra_backup: Option<&Path>) -> Vec<SpaceNeed> {
    let rp_store = engine.paths.restore_points();
    let rp_drive = space::drive_id(&rp_store);
    let mut needs = Vec::new();
    for g in plan.groups.iter().filter(|g| g.effective() != ConflictPolicy::Skip) {
        let purpose = if g.key.root == Root::External { "Outside files" } else { "ProPresenter folders" };
        // New files land beside their destination before replacing it.
        let mut per_folder: BTreeMap<PathBuf, u64> = BTreeMap::new();
        for f in g.files_to_write() {
            *per_folder.entry(f.destination.parent().unwrap_or(&g.destination).to_path_buf()).or_default() += f.size;
        }
        for (folder, b) in per_folder {
            needs.push(SpaceNeed::new(purpose, &folder, b));
        }
        let displaced = g.displaced_bytes();
        if displaced > 0 {
            // Saving originals is a rename on the same drive (no extra
            // space), but a copy when the restore point is elsewhere.
            if space::drive_id(&g.destination) != rp_drive {
                needs.push(SpaceNeed::new("Restore point (originals from another drive)", &rp_store, displaced));
            }
            if let Some(b) = extra_backup {
                needs.push(SpaceNeed::new("Extra backup copy", b, displaced));
            }
        }
    }
    needs
}

/// How long the import should take. With `measure`, drives not seen before
/// get a quick speed test (a 64 MB file written and removed once per drive).
pub fn estimate(
    engine: &Engine,
    archive: &ValidatedArchive,
    plan: &ImportPlan,
    extra_backup: Option<&Path>,
    measure: bool,
) -> speed::Estimate {
    let work = engine.paths.work();
    let work_drive = space::drive_id(&work);
    let rp_store = engine.paths.restore_points();
    let rp_drive = space::drive_id(&rp_store);
    let mut targets: BTreeMap<String, (PathBuf, u64)> = BTreeMap::new();
    let mut files = 0u64;
    let mut cross = 0u64;
    let mut displaced = 0u64;
    for g in plan.groups.iter().filter(|g| g.effective() != ConflictPolicy::Skip) {
        for f in g.files_to_write() {
            let parent = space::existing_ancestor(f.destination.parent().unwrap_or(&g.destination));
            let entry = targets.entry(space::drive_id(&parent)).or_insert((parent, 0));
            entry.1 += f.size;
            files += 1;
        }
        let d = g.displaced_bytes();
        displaced += d;
        if d > 0 && space::drive_id(&g.destination) != rp_drive {
            cross += d;
        }
    }
    let list: Vec<(PathBuf, u64)> = targets.into_values().collect();
    let store = if measure {
        // Test in Roadie's own Work folder when it's on the same drive.
        let spots: Vec<PathBuf> =
            list.iter().map(|(p, _)| if space::drive_id(p) == work_drive { work.clone() } else { p.clone() }).collect();
        let mut writes: Vec<&Path> = spots.iter().map(|p| p.as_path()).collect();
        if let Some(b) = extra_backup {
            writes.push(b);
        }
        speed::ensure_measured(&engine.paths, &[archive.package.as_path()], &writes)
    } else {
        speed::SpeedStore::load(&engine.paths)
    };
    let refs: Vec<(&Path, u64)> = list.iter().map(|(p, b)| (p.as_path(), *b)).collect();
    speed::estimate_import(
        &store,
        &archive.package,
        &refs,
        files,
        speed::Originals { bytes: displaced, other_drive: cross },
        &rp_store,
        extra_backup.filter(|_| displaced > 0).map(|b| (b, displaced)),
        engine.settings.engine.verify_after_write,
    )
}

pub fn check_space(engine: &Engine, plan: &ImportPlan, extra_backup: Option<&Path>) -> SpaceReport {
    space::check(&space_needs(engine, plan, extra_backup))
}

// MARK: - Running ------------------------------------------------------------------

pub struct ImportRequest<'a> {
    pub archive: &'a ValidatedArchive,
    pub plan: ImportPlan,
    pub extra_backup_folder: Option<PathBuf>,
    pub dry_run: bool,
    /// Experimental: update links to outside files that land somewhere new.
    pub relink_links: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportResult {
    pub restore_point: Option<RestorePointInfo>,
    pub backup_package: Option<PathBuf>,
    pub written: usize,
    pub displaced: usize,
    pub skipped_existing: usize,
    pub log: PathBuf,
    pub dry_run: bool,
    pub summary: Vec<String>,
    pub relink: Option<RelinkSummary>,
    pub space: Option<SpaceReport>,
    /// ProPresenter launches during the import.
    pub guard: GuardReport,
}

pub fn run(engine: &Engine, req: &ImportRequest, progress: &Progress, cancel: &Cancel) -> Result<ImportResult> {
    let log = engine.log(if req.dry_run { "import-dryrun" } else { "import" });
    let m = &req.archive.manifest;
    log.info(&format!("Archive {} from {} ({})", req.archive.original.display(), m.source.computer_name, m.id));
    let r = run_inner(engine, req, &log, progress, cancel);
    if let Err(e) = &r {
        log.error(&format!("Import failed: {e}"));
    }
    r
}

fn run_inner(engine: &Engine, req: &ImportRequest, log: &RunLog, progress: &Progress, cancel: &Cancel) -> Result<ImportResult> {
    let plan = &req.plan;
    let mut summary: Vec<String> = plan.groups.iter().map(|g| format!("{}: {}. {}", g.key, g.policy.title(), g.action_summary())).collect();
    for s in &summary {
        log.info(s);
    }
    for (p, why) in &plan.skipped_names {
        log.warn(&format!("Skipped {p}: {why}"));
    }

    for p in &plan.in_the_way {
        log.warn(&format!("Skipped {p}: a folder with that name is already here"));
    }

    if let Some(folder) = &req.extra_backup_folder {
        export::check_destination(engine, folder)?;
    }

    // Free space first, before anything else happens.
    progress.begin(Phase::Preflight, 0, 0);
    let space_report = check_space(engine, plan, req.extra_backup_folder.as_deref());
    progress.finish_phase();

    if req.dry_run {
        for g in &plan.groups {
            for f in g.files_to_write() {
                log.info(&format!("[dry run] would write {} ({:?})", f.destination.display(), f.state));
            }
        }
        if let Some(e) = space_report.error() {
            summary.push(format!("A real import would stop here: {e}"));
        }
        log.info("Dry run complete. Nothing was changed.");
        return Ok(ImportResult {
            restore_point: None,
            backup_package: None,
            written: 0,
            displaced: 0,
            skipped_existing: 0,
            log: log.path().to_path_buf(),
            dry_run: true,
            summary,
            relink: None,
            space: Some(space_report),
            guard: GuardReport::default(),
        });
    }
    if let Some(e) = space_report.error() {
        return Err(e);
    }

    engine.preconditions()?;
    let _lock = RunLock::acquire(&engine.paths.lock_file())?;
    // Other drives and shares may be read-only: find out before changing
    // anything (a plan or dry run never writes a test file).
    for g in plan.groups.iter().filter(|g| g.key.path.starts_with("volume/") && !g.files_to_write().is_empty()) {
        let probe = space::existing_ancestor(&g.destination).join(format!(".roadie-write-test-{}", util::new_id()));
        let written = std::fs::write(&probe, b"x");
        let _ = std::fs::remove_file(&probe);
        if let Err(e) = written {
            return Err(RoadieError::Io(format!(
                "Can't write to {} ({e}), so nothing was changed. Choose another folder for \"{}\", or skip it.",
                g.destination.display(),
                g.key.name()
            )));
        }
    }
    let _awake = KeepAwake::start();
    let guard = engine.guard(TaskKind::Import, cancel, log);

    progress.set_plan(estimate(engine, req.archive, plan, req.extra_backup_folder.as_deref(), false).plan());
    let backup = match &req.extra_backup_folder {
        Some(folder) => {
            let made = make_extra_backup(engine, plan, folder, log, progress, cancel);
            crate::export::clean_preference_copies(&engine.paths.work());
            made?
        }
        None => None,
    };

    // Check again right before writing, in case space shrank meanwhile.
    space::require(&space_needs(engine, plan, None))?;

    let snap = engine.snapshot();
    let mut rp = RestorePoint::create(
        &engine.paths.restore_points(),
        RestoreReason::Import,
        &format!("Import from {}", m_name(req)),
        &snap.computer_name,
        Some(format!(
            "{} - created {}",
            req.archive.original.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
            req.archive.manifest.created_at
        )),
    )?;
    log.info(&format!("Restore point {} created", rp.info.id));

    let mut counts = (0usize, 0usize, 0usize); // written, displaced, skipped existing
    let mut relink_out = None;
    let applied = apply(engine, req, &mut rp, log, progress, cancel, &mut counts, &mut relink_out, &mut summary);
    match applied {
        Ok(()) => {
            if let Some(f) = plan.groups.iter().flat_map(|g| g.files_to_write()).next() {
                let files = plan.write_count() as u64;
                speed::learn_import(&engine.paths, &req.archive.package, &f.destination, &progress.stats(), files, counts.1 == 0);
            }
            progress.begin(Phase::Finalizing, 0, 0);
            log.info(&format!("Imported {} file(s); {} original(s) kept in restore point {}", counts.0, counts.1, rp.info.id));
            rp.set_status(RestoreStatus::Committed, None)?;
            let logs = rp.logs_dir();
            let _ = std::fs::create_dir_all(&logs);
            let _ = std::fs::copy(log.path(), logs.join("import.log"));
            rp.close()?;
            progress.finish_phase();
            summary.push(format!("Restore point: {}", rp.info.id));
            let guard = guard.map(|g| g.report()).unwrap_or_default();
            if guard.opened_anyway {
                summary.push("ProPresenter was open during the import. Quit it and open it again so it loads everything, then check the show before using it.".into());
            }
            Ok(ImportResult {
                restore_point: Some(rp.info.clone()),
                backup_package: backup,
                written: counts.0,
                displaced: counts.1,
                skipped_existing: counts.2,
                log: log.path().to_path_buf(),
                dry_run: false,
                summary,
                relink: relink_out,
                space: Some(space_report),
                guard,
            })
        }
        Err(err) => {
            log.error(&format!("Import failed: {err}. Rolling back."));
            let _ = rp.close();
            let dir = rp.dir.clone();
            let title = rp.info.title.clone();
            drop(rp);
            match restore::revert_locked(engine, &dir, RestoreReason::Rollback, None, log, progress, &Cancel::new()) {
                Ok(_) => log.info("Rollback complete; this computer is back to how it was."),
                Err(rb) => {
                    log.error(&format!("ROLLBACK FAILED: {rb}"));
                    return Err(RoadieError::Io(format!(
                        "The import failed ({err}) and the automatic rollback also failed ({rb}). Open Restore Points and undo “{title}”. Nothing has been deleted."
                    )));
                }
            }
            Err(err.after_rollback())
        }
    }
}

fn m_name(req: &ImportRequest) -> String {
    req.archive.manifest.source.computer_name.clone()
}

#[allow(clippy::too_many_arguments)]
fn apply(
    engine: &Engine,
    req: &ImportRequest,
    rp: &mut RestorePoint,
    log: &RunLog,
    progress: &Progress,
    cancel: &Cancel,
    counts: &mut (usize, usize, usize),
    relink_out: &mut Option<RelinkSummary>,
    summary: &mut Vec<String>,
) -> Result<()> {
    let plan = &req.plan;
    let mut placed: Vec<(PathBuf, String)> = Vec::new();
    // Archive path of each placed file, so progress names it the way the side panel expects.
    let mut labels: std::collections::HashMap<PathBuf, String> = std::collections::HashMap::new();
    let mut new_fonts: Vec<PathBuf> = Vec::new();
    {
        let mut w = ChangeWriter::new(&mut *rp, log, Some(progress));
        // Originals are read once more while they're saved.
        let saved: u64 = plan.groups.iter().map(|g| g.displaced_bytes()).sum();
        progress.begin(Phase::Applying, plan.write_count() as u64, plan.write_bytes() + saved);
        for g in plan.groups.iter().filter(|g| g.effective() != ConflictPolicy::Skip) {
            let policy = g.effective();
            w.unit = g.library.then(|| "library".to_string());
            // The library appeared since planning: "keep" means it stays.
            if g.library && policy == ConflictPolicy::KeepExisting && !scan::walk(&g.destination).files.is_empty() {
                log.warn(&format!("{} appeared on this computer after comparing, so it's kept and the archive's isn't used", g.key));
                summary.push(format!("{}: this computer got its own workspace library in the meantime, so it was kept.", g.key));
                counts.2 += g.files.len();
                continue;
            }
            // Only ProPresenter's own item folders can ever be cleared.
            if policy == ConflictPolicy::ClearAndReplace && matches!(g.key.root, Root::Docs | Root::Support) {
                counts.1 += w.clear_folder(&g.destination, cancel)?;
            }
            // Databases go first, each together with its side files, and with
            // the side files that are here now (not just when planning).
            let mut sets: BTreeMap<PathBuf, Vec<&PlannedFile>> = BTreeMap::new();
            for f in g.files.iter().filter(|_| g.key.root != Root::Prefs) {
                sets.entry(restore::database_main(&f.destination)).or_default().push(f);
            }
            sets.retain(|main, m| m.iter().any(|f| f.destination == *main) && (m.len() > 1 || !restore::database_sides(main).is_empty()));
            for (main, members) in &sets {
                cancel.check()?;
                let acts = policy != ConflictPolicy::Replace
                    || members.iter().any(|f| f.state != FileState::Identical)
                    || !restore::database_sides(main).is_empty() && g.stale.iter().any(|p| restore::database_main(p) == *main);
                if !acts || policy == ConflictPolicy::KeepExisting && file_kind(main) != FileKind::Missing {
                    counts.2 += members.len();
                    continue;
                }
                let incoming: Vec<restore::Incoming> = members
                    .iter()
                    .map(|f| restore::Incoming { source: &f.source, destination: &f.destination, sha: &f.sha256, take: false })
                    .collect();
                let done = w.replace_set(main, &incoming, &BTreeSet::new(), progress, cancel)?;
                counts.0 += done.written;
                counts.1 += done.displaced;
                for f in members.iter().filter(|_| done.written > 0) {
                    labels.insert(f.destination.clone(), f.payload_path.clone());
                    placed.push((f.destination.clone(), f.sha256.clone()));
                    progress.advance(1, &f.payload_path);
                }
            }
            let is_fonts = g.key.path == "fonts" || g.key.path.starts_with("fonts/");
            for f in g.files_to_write() {
                cancel.check()?;
                if sets.contains_key(&restore::database_main(&f.destination)) {
                    continue; // done above
                }
                if g.key.root == Root::Prefs {
                    let domain = g.key.name().trim_end_matches(".plist").to_string();
                    w.apply_preferences(&domain, &f.source)?;
                    counts.0 += 1;
                    progress.add_bytes(f.size);
                    progress.advance(1, &f.payload_path);
                    continue;
                }
                let existing = file_kind(&f.destination);
                if existing != FileKind::Missing {
                    if policy == ConflictPolicy::KeepExisting {
                        counts.2 += 1;
                        continue;
                    }
                    // A file never takes a folder's place, even one that
                    // appeared after planning.
                    if existing != FileKind::File {
                        return Err(RoadieError::UnsafePath(f.destination.display().to_string()));
                    }
                    let same_size = std::fs::metadata(&f.destination).is_ok_and(|m| m.len() == f.size);
                    let sha = if same_size { Some(w.checksum(&f.destination, cancel)?) } else { None };
                    if sha.as_deref() == Some(f.sha256.as_str()) {
                        continue; // became identical since planning
                    }
                    w.displace_known(&f.destination, Op::Replaced, sha, cancel)?;
                    counts.1 += 1;
                }
                w.ensure_parents(&f.destination, policy != ConflictPolicy::KeepExisting, cancel)?;
                if existing == FileKind::Missing {
                    w.record_added(&f.destination, &f.sha256)?;
                }
                progress.set_item(&f.payload_path);
                labels.insert(f.destination.clone(), f.payload_path.clone());
                w.place(&f.source, &f.destination, Some(&f.sha256), progress, cancel)?;
                w.record_wrote(&f.destination, &f.sha256)?;
                placed.push((f.destination.clone(), f.sha256.clone()));
                if is_fonts && g.placement == Some(ExternalPlacement::SameLocation) {
                    new_fonts.push(f.destination.clone());
                }
                counts.0 += 1;
                progress.advance(1, &f.payload_path);
            }
        }
        w.unit = None;
        progress.finish_phase();

        // Windows loads per-user fonts only when they're registered.
        for font in &new_fonts {
            let name = fonts::family_of(font).unwrap_or_else(|| font.file_stem().unwrap_or_default().to_string_lossy().into_owned());
            w.register_font(&format!("{name} (TrueType)"), font)?;
        }

        if req.relink_links {
            let (s, p) = relink_moved_files(engine, req, &mut w, log, progress, cancel)?;
            placed.extend(p);
            summary.push(format!("Links updated in {} ProPresenter file(s) ({} link(s)).", s.updated_files.len(), s.links_changed));
            if !s.not_updated.is_empty() {
                summary.push(format!("{} file(s) mention moved files but were left as they are.", s.not_updated.len()));
            }
            *relink_out = Some(s);
        }
    }

    // A file can be placed and then relinked: the last write is what counts.
    let placed: BTreeMap<PathBuf, String> = placed.into_iter().collect();
    if engine.settings.engine.verify_after_write && !placed.is_empty() {
        let total: u64 = placed.keys().map(|p| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0)).sum();
        progress.begin(Phase::Verifying, placed.len() as u64, total);
        let mut bad = Vec::new();
        for (p, expected) in &placed {
            cancel.check()?;
            let label = labels.get(p).cloned().unwrap_or_else(|| p.file_name().unwrap_or_default().to_string_lossy().into_owned());
            progress.set_item(&label);
            if &support::sha256_file_progress(p, progress, cancel)? != expected {
                bad.push(p.display().to_string());
            }
            progress.advance(1, &label);
        }
        if !bad.is_empty() {
            return Err(RoadieError::ChecksumMismatch(bad));
        }
        progress.finish_phase();
    }
    Ok(())
}

/// Old path on the source computer -> new path here, for each outside file
/// placed (or already identical) somewhere other than where it was.
pub fn moved_paths(plan: &ImportPlan, refs: &[ExternalReference]) -> Vec<(String, PathBuf)> {
    let keyed: Vec<(String, &ExternalReference)> = refs.iter().filter_map(|r| r.key().map(|k| (k.to_string(), r))).collect();
    let mut out = Vec::new();
    for g in plan.groups.iter().filter(|g| g.key.root == Root::External && g.policy != ConflictPolicy::Skip) {
        for f in &g.files {
            for (key, r) in &keyed {
                let old = if &f.payload_path == key {
                    Some(r.original_path.clone())
                } else if r.is_directory && f.payload_path.starts_with(&format!("{key}/")) {
                    let tail = &f.payload_path[key.len()..];
                    let sep = if r.original_path.contains('\\') { tail.replace('/', "\\") } else { tail.to_string() };
                    Some(format!("{}{sep}", r.original_path))
                } else {
                    None
                };
                if let Some(old) = old {
                    // (The user's own folder can be a link to where it went.)
                    if Path::new(&old) != f.destination && paths::real_path(Path::new(&old)) != f.destination {
                        out.push((old, f.destination.clone()));
                    }
                    break;
                }
            }
        }
    }
    out
}

/// Experimental: rewrites links in ProPresenter files here so they point at
/// moved outside files. Every changed file is saved into the restore point
/// first. ProPresenter's workspace database (LevelDB) is never edited.
fn relink_moved_files(
    engine: &Engine,
    req: &ImportRequest,
    w: &mut ChangeWriter,
    log: &RunLog,
    progress: &Progress,
    cancel: &Cancel,
) -> Result<(RelinkSummary, Vec<(PathBuf, String)>)> {
    let mut s = RelinkSummary::default();
    let mut placed = Vec::new();
    let moved = moved_paths(&req.plan, req.archive.manifest.external_references.as_deref().unwrap_or(&[]));
    if moved.is_empty() {
        log.info("Link update: no outside files moved, nothing to update.");
        return Ok((s, placed));
    }
    let map = relink::mapping(&moved, &engine.locations.home);
    let mut targets = Vec::new();
    for (_, f) in scan::show_files(&engine.locations) {
        if crate::external::in_media_folder(&f.relative) || f.size > decoders::MAX_INPUT as u64 || external::skip_extension(&f.path) {
            continue;
        }
        let ext = f.path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
        if ext == "ldb" || ext == "sst" || ext == "log" {
            continue;
        }
        targets.push(f.path);
    }
    progress.begin(Phase::Relinking, targets.len() as u64, 0);
    let work = engine.paths.work().join(format!("relink-{}", util::new_id()));
    let lock = crate::unfinished::hold(&work)?;
    std::fs::create_dir_all(&work).map_err(RoadieError::from)?;
    let result = (|| -> Result<()> {
        for path in &targets {
            cancel.check()?;
            progress.advance(1, &path.file_name().unwrap_or_default().to_string_lossy());
            let Ok(data) = std::fs::read(path) else { continue };
            if !relink::mentions_any(&data, &map) {
                continue;
            }
            match relink::relink(&data, &map) {
                Ok((_, 0)) => {
                    s.not_updated.push(path.display().to_string());
                    log.info(&format!("Link update: {} mentions a moved file outside a link field; left as is.", path.display()));
                }
                Ok((new, n)) => {
                    let temp = work.join(util::new_id());
                    util::write_atomic(&temp, &new)?;
                    let sha = support::sha256_bytes(&new);
                    w.displace(path, Op::Replaced, cancel)?;
                    w.place(&temp, path, Some(&sha), &Progress::silent(), cancel)?;
                    w.record_wrote(path, &sha)?;
                    placed.push((path.clone(), sha));
                    s.updated_files.push(path.display().to_string());
                    s.links_changed += n;
                    log.info(&format!("Link update: {n} link(s) in {}", path.display()));
                }
                Err(e) => {
                    s.not_updated.push(path.display().to_string());
                    log.warn(&format!("Link update skipped for {}: {e}", path.display()));
                }
            }
        }
        Ok(())
    })();
    crate::unfinished::release(&work, Some(lock));
    result?;
    progress.finish_phase();
    Ok((s, placed))
}

/// A normal archive of everything the import will replace or remove,
/// written to a folder the user chooses (in addition to the restore point).
fn make_extra_backup(
    engine: &Engine,
    plan: &ImportPlan,
    folder: &Path,
    log: &RunLog,
    progress: &Progress,
    cancel: &Cancel,
) -> Result<Option<PathBuf>> {
    let mut files = Vec::new();
    let mut items = Vec::new();
    let mut taken = BTreeSet::new();
    for g in &plan.groups {
        let prefs = g.key.root == Root::Prefs && g.policy != ConflictPolicy::Skip && g.destination_exists;
        if g.displaced_count() == 0 && !prefs {
            continue;
        }
        let mut gf: Vec<PackageFile> = Vec::new();
        let mut add = |src: PathBuf, payload: String, size: u64| {
            if paths::validate_relative(&payload).is_ok() && taken.insert(payload.clone()) {
                gf.push(PackageFile { source: src, payload_path: payload, size, modified: None, reuse: None });
            }
        };
        if prefs {
            // Never the raw file: it holds passwords. The same stripped copy
            // an export makes (removed after the backup is written).
            match crate::export::export_preferences(g.key.name(), &engine.paths.work()) {
                Some(copy) => {
                    let size = std::fs::metadata(&copy).map(|m| m.len()).unwrap_or(0);
                    add(copy, g.key.to_string(), size);
                }
                None => log.info(&format!("Extra backup leaves out {} (couldn't remove its passwords safely).", g.key)),
            }
        } else if g.effective() == ConflictPolicy::ClearAndReplace && g.key.root != Root::External {
            let w = scan::walk(&g.destination);
            for f in w.files.into_iter().filter(|f| !crate::restore::is_private_pref(&f.path)) {
                let p = if f.relative.is_empty() { g.key.to_string() } else { format!("{}/{}", g.key, f.relative) };
                add(f.path, p, f.size);
            }
        } else {
            for pf in g.files.iter().filter(|f| matches!(f.state, FileState::Changed | FileState::Blocked)) {
                for f in scan::walk(&pf.destination).files {
                    let p = if f.relative.is_empty() { pf.payload_path.clone() } else { format!("{}/{}", pf.payload_path, f.relative) };
                    add(f.path, p, f.size);
                }
            }
        }
        // Side files of the databases above (already there after a walk).
        for (pf, side) in g.files.iter().flat_map(|f| restore::DATABASE_SIDES.map(|s| (f, s))) {
            let p = restore::with_suffix(&pf.destination, side);
            if g.stale.contains(&p) {
                let size = std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
                add(p, format!("{}{side}", pf.payload_path), size);
            }
        }
        // One item per choice; a side file beside a single chosen file is an
        // item of its own.
        let (inside, beside): (Vec<PackageFile>, Vec<PackageFile>) =
            gf.into_iter().partition(|f| ItemKey::parse(&f.payload_path).is_ok_and(|k| g.key.contains(&k)));
        let mut push = |key: ItemKey, part: Vec<PackageFile>| {
            if !part.is_empty() {
                let bytes = part.iter().map(|f| f.size).sum();
                items.push(ManifestItem { category: scan::category_for(&key), key, bytes, file_count: part.len() as u64 });
                files.extend(part);
            }
        };
        push(g.key.clone(), inside);
        for f in beside {
            push(ItemKey::parse(&f.payload_path)?, vec![f]);
        }
    }
    if files.is_empty() {
        log.info("Extra backup skipped: nothing here will be replaced.");
        return Ok(None);
    }
    let total: u64 = files.iter().map(|f| f.size).sum();
    space::require(&[SpaceNeed::new("Extra backup copy", folder, total)])?;
    progress.begin(Phase::BackingUp, 0, 0);
    let name = format!(
        "Roadie-Backup_{}_before-import_{}",
        util::sanitized_file_name(&engine.snapshot().computer_name),
        util::stamp(util::unix_now())
    );
    let opts = PackageOptions {
        kind: ArchiveKind::Backup,
        name: &name,
        folder,
        mode: "pre-import backup".into(),
        notes: Some("Files on this computer that an import was about to replace.".into()),
        external: None,
        extras: None,
        purpose: None,
        repaired_from: None,
    };
    let (path, _) = export::write_package(engine, &files, &items, &[], &opts, log, progress, cancel)?;
    // A backup nobody can open is worse than none: open it once, before
    // anything is changed.
    if let Err(e) = crate::validate::validate_package(&path, &path, None, log, progress, cancel) {
        let _ = std::fs::remove_dir_all(&path);
        return Err(if e == RoadieError::Cancelled {
            e
        } else {
            RoadieError::Io(format!("The extra backup couldn't be opened again after writing it ({e}), so nothing was changed."))
        });
    }
    log.info(&format!("Extra backup written: {} ({})", path.display(), bytes(total)));
    Ok(Some(path))
}

/// Advisories for an import review screen (versions, categories, names...).
pub fn review_advisories(
    engine: &Engine,
    archive: &ValidatedArchive,
    plan: &ImportPlan,
    here: &advisories::LocalFacts,
    known: Option<&crate::settings::KnownSystem>,
) -> Vec<advisories::Advisory> {
    let m = &archive.manifest;
    let local = engine.snapshot();
    let cats = plan.categories();
    let mut v = advisories::versions(&m.source, local);
    v.extend(advisories::cross_platform(m.source.platform, local.platform, &cats));
    v.extend(advisories::categories(&cats, true));
    let in_archive: BTreeSet<ItemCategory> = m.items.iter().map(|i| i.category).collect();
    v.extend(advisories::macro_targets(&cats, &in_archive, true));
    v.extend(advisories::show_extras(m, here));
    v.extend(advisories::source(m, local, known));
    v.extend(advisories::program_files(&archive.program_files));
    let names: Vec<(String, String)> = plan.skipped_names.iter().map(|(p, why)| (p.clone(), why.clone())).collect();
    v.extend(advisories::names_on_import(&names));
    let mut left_out = |id: &str, title: &str, why: &str, what: &[String]| {
        if !what.is_empty() {
            let detail = format!("{why}: {}", crate::error::short_list(what));
            v.push(advisories::Advisory::new(id, advisories::Severity::Danger, title, detail, false));
        }
    };
    left_out(
        "import.unplaced",
        "Some outside files won't be imported",
        "The drive, share or folder they should go to can't be reached. Connect it and compare again, or go back and choose a folder",
        &plan.unplaced,
    );
    left_out(
        "import.inTheWay",
        "Some files won't be imported",
        "A folder with the same name is already here, and a file never replaces a folder",
        &plan.in_the_way,
    );
    left_out(
        "import.libraryIncomplete",
        "The workspace library won't be imported",
        "Its files only work together, and part of it would be left out. This computer's library stays as it is",
        &plan.library_incomplete,
    );
    if !archive.clutter.is_empty() {
        v.push(advisories::Advisory::new(
            "import.clutter",
            advisories::Severity::Info,
            "Extra system files in the archive are ignored",
            format!(
                "The system added these when the archive was copied or browsed. They aren't imported: {}",
                crate::error::short_list(&archive.clutter)
            ),
            true,
        ));
    }
    if !plan.clear_refused.is_empty() {
        v.push(advisories::Advisory::new(
            "import.clearRefused",
            advisories::Severity::Caution,
            "Some items won't be cleared",
            format!(
                "Nothing from the archive would take their place, so this computer's files stay: {}",
                crate::error::short_list(&plan.clear_refused)
            ),
            false,
        ));
    }
    for g in plan.groups.iter().filter(|g| g.library && g.effective() != g.policy) {
        let (title, detail) = match g.effective() {
            ConflictPolicy::Skip => (
                "This computer's workspace library stays",
                "It's a set of databases that only work together, so \"keep\" leaves it exactly as it is and nothing is added to it. Choose \"replace\" to use the archive's library instead.",
            ),
            _ => (
                "The workspace library is swapped as a whole",
                "It's a set of databases that only work together, so the archive's library takes the place of this computer's local workspaces. ProPresenter Cloud workspaces stay, and Undo brings the old library back.",
            ),
        };
        v.push(advisories::Advisory::new("import.library", advisories::Severity::Info, title, detail, false));
    }
    let incoming: Vec<&ItemKey> = plan.groups.iter().filter(|g| g.effective() != ConflictPolicy::Skip).map(|g| &g.key).collect();
    v.extend(advisories::workspace_styles(&incoming, &engine.locations));
    v.extend(advisories::calendar_note(&incoming));
    if plan.thumbnails_left_out > 0 {
        v.push(advisories::Advisory::new(
            "import.thumbnails",
            advisories::Severity::Info,
            format!("{} thumbnail preview(s) left out", plan.thumbnails_left_out),
            "They're only preview images. To bring them anyway, choose the thumbnail previews too.",
            false,
        ));
    }
    if !plan.kept_private.is_empty() {
        v.push(advisories::Advisory::new(
            "import.keptPrivate",
            advisories::Severity::Info,
            "This computer keeps its own network, sign-in and screen settings",
            format!("Left as they are here: {}", crate::error::short_list(&plan.kept_private)),
            false,
        ));
    }
    if let Some(e) = check_space(engine, plan, None).error() {
        v.push(advisories::Advisory::new("import.space", advisories::Severity::Blocker, "Not enough free space", e.to_string(), false));
    }
    v
}
