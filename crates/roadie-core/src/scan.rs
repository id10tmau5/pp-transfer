// =============================================================================
// File        : scan.rs
// Project     : Roadie for ProPresenter (https://github.com/id10tmau5/roadie-pp)
// Description : Finds what exists: classifies ProPresenter folders into
//               categories, walks folders without ever following links,
//               and opens up folders like Configuration so each known part
//               (setup, calendar, groups...) can be chosen on its own. Knows the
//               ProPresenter 22 layout: classic workspaces (UserWorkspaces),
//               workspace databases (Workspaces), cloud workspaces (never
//               offered), thumbnail caches (only when chosen) and
//               ProPresenter's own program files (never offered).
// Author      : Rocky Cooper (id10tmau5)
// Version     : 1.0.0
// Created     : 2026-12-21
// License     : MIT
// =============================================================================

use crate::model::{CatalogItem, ItemCategory, ItemKey, Locations, Root};
use crate::paths::{self, file_kind, FileKind};
use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};

/// Case-insensitive glob with `*` and `?` (enough for folder names).
pub fn glob(pattern: &str, name: &str) -> bool {
    fn go(p: &[char], n: &[char]) -> bool {
        match (p.first(), n.first()) {
            (None, None) => true,
            (Some('*'), _) => go(&p[1..], n) || (!n.is_empty() && go(p, &n[1..])),
            (Some('?'), Some(_)) => go(&p[1..], &n[1..]),
            (Some(a), Some(b)) => a == b && go(&p[1..], &n[1..]),
            _ => false,
        }
    }
    let p: Vec<char> = pattern.to_lowercase().chars().collect();
    let n: Vec<char> = name.to_lowercase().chars().collect();
    go(&p, &n)
}

/// Name patterns -> categories. First match wins.
pub const RULES: [(&str, ItemCategory); 32] = [
    ("Thumbnails", ItemCategory::Thumbnails),
    // ProPresenter 22 Configuration names.
    ("Groups", ItemCategory::Organization),
    ("ClearGroups", ItemCategory::Organization),
    ("Labels", ItemCategory::Organization),
    ("KeyMappings", ItemCategory::Organization),
    ("CCLI*", ItemCategory::Organization),
    ("Calendar", ItemCategory::Calendar),
    ("TestPatterns", ItemCategory::Screens),
    ("CommunicationDevices", ItemCategory::Devices),
    ("Presets", ItemCategory::Presets),
    ("Themes", ItemCategory::Themes),
    ("Libraries", ItemCategory::Libraries),
    ("Library", ItemCategory::Libraries),
    ("Playlists", ItemCategory::Playlists),
    ("Media", ItemCategory::Media),
    ("Assets", ItemCategory::Media),
    ("Props*", ItemCategory::Props),
    ("Macros*", ItemCategory::Macros),
    ("Messages*", ItemCategory::Messages),
    ("Timers*", ItemCategory::Timers),
    ("Clocks*", ItemCategory::Timers),
    ("Look*", ItemCategory::Looks),
    ("Stage*", ItemCategory::Stage),
    ("Screen*", ItemCategory::Screens),
    ("Output*", ItemCategory::Screens),
    // Older ProPresenter kept screen setups in Configuration/Workspace.
    // (ProPresenter 22's Workspaces folder is handled in category_for.)
    ("Workspace", ItemCategory::Screens),
    ("Display*", ItemCategory::Screens),
    ("Audio*", ItemCategory::Audio),
    ("*Device*", ItemCategory::Audio),
    ("Preferences*", ItemCategory::Preferences),
    ("*.proPref", ItemCategory::Preferences),
    ("*.proPaths", ItemCategory::Preferences),
];

/// ProPresenter 22 classic workspaces: UserWorkspaces/<name>/<Libraries...>.
pub const CLASSIC_WORKSPACES: &str = "UserWorkspaces";
/// ProPresenter 22 workspace databases: Workspaces/<id>/ plus the list of
/// workspaces in Workspaces itself.
pub const WORKSPACE_DATABASES: &str = "Workspaces";

/// Names in ProPresenter's app-support folder that are never offered:
/// its own program files, streaming cache, crash reports and analytics,
/// and Bibles (licensed per computer: downloaded inside ProPresenter).
pub const NEVER_OFFERED: [&str; 9] =
    ["Helpers", "ResiStreamingEngine", "Analytics*", "Crash*", "WERDumps", "Registration", "Logs", "RVBibles", "Bibles"];

/// True for a top-level name that must never be offered or written.
pub fn is_never_offered(root: Root, first_component: &str) -> bool {
    root == Root::Support && NEVER_OFFERED.iter().any(|p| glob(p, first_component))
}

/// A ProPresenter Cloud workspace: a folder with a `*.cloud` marker file
/// at its top. These sync through ProPresenter Cloud, so Roadie never
/// copies them.
pub fn is_cloud_workspace(dir: &Path) -> bool {
    if file_kind(dir) != FileKind::Dir {
        return false;
    }
    let Ok(rd) = fs::read_dir(dir) else { return false };
    rd.filter_map(|e| e.ok()).any(|e| is_cloud_marker(&e.file_name().to_string_lossy()) && e.file_type().is_ok_and(|t| t.is_file()))
}

/// A workspace's thumbnail cache: `Thumbnails` directly inside
/// `Workspaces/<id>` or `UserWorkspaces/<name>`. Left out of a walk of its
/// parent; chosen on its own only. (One rule for scan, walk and import.)
pub fn is_workspace_thumbnails(parent: &Path, name: &str) -> bool {
    name.eq_ignore_ascii_case("Thumbnails")
        && parent
            .parent()
            .and_then(|g| g.file_name())
            .is_some_and(|g| g.eq_ignore_ascii_case(WORKSPACE_DATABASES) || g.eq_ignore_ascii_case(CLASSIC_WORKSPACES))
}

/// The workspace library is a set of databases that only work together, so
/// it's chosen whole, or one whole workspace at a time, never by single
/// file. (`at` is where the key is on this computer or in an archive.)
pub fn check_library_choice(key: &ItemKey, at: &Path) -> crate::error::Result<()> {
    let c = key.components();
    let part = is_library_key(key) && (c.len() > 2 || (c.len() == 2 && file_kind(at) == FileKind::File));
    if part {
        return Err(crate::error::RoadieError::Unsupported(format!(
            "{key} is one part of ProPresenter's workspace library, and its database files only work together. Choose the whole Workspace library, or one whole workspace in it."
        )));
    }
    Ok(())
}

/// Part of ProPresenter 22's workspace library (thumbnails aside).
pub fn is_library_key(key: &ItemKey) -> bool {
    key.root == Root::Support
        && key.components()[0].eq_ignore_ascii_case(WORKSPACE_DATABASES)
        && category_for(key) != ItemCategory::Thumbnails
}

/// Names never offered at any depth (system clutter, Roadie's temp files).
pub const IGNORED: [&str; 7] = [".DS_Store", ".localized", "._*", "Icon\r", "Thumbs.db", "desktop.ini", ".roadie-*"];

/// Caches, logs and lock files, left out only at the top of ProPresenter's
/// own folders or of a workspace. Deeper down, "Logs" can be somebody's
/// media folder.
pub const IGNORED_AT_TOP: [&str; 4] = ["Cache", "Caches", "Logs", "*.lock"];

pub fn is_ignored_at_top(name: &str) -> bool {
    is_ignored(name) || IGNORED_AT_TOP.iter().any(|p| glob(p, name))
}

/// True for `Workspaces/<id>` and `UserWorkspaces/<name>`.
fn is_workspace_folder(dir: &Path) -> bool {
    dir.parent()
        .and_then(|p| p.file_name())
        .is_some_and(|g| g.eq_ignore_ascii_case(WORKSPACE_DATABASES) || g.eq_ignore_ascii_case(CLASSIC_WORKSPACES))
}

/// A `*.cloud` marker file (it makes its folder a ProPresenter Cloud
/// workspace). One rule for scanning, exporting and checking archives.
pub fn is_cloud_marker(name: &str) -> bool {
    name.to_ascii_lowercase().ends_with(".cloud")
}

pub fn category_for_name(name: &str) -> Option<ItemCategory> {
    RULES.iter().find(|(p, _)| glob(p, name)).map(|(_, c)| *c)
}

/// Category of a key: the top folder wins, else its second level.
/// Inside a classic workspace (UserWorkspaces/<name>/...) the same rules
/// start below the workspace's name.
pub fn category_for(key: &ItemKey) -> ItemCategory {
    match key.root {
        Root::Prefs => return ItemCategory::Preferences,
        Root::External => return ItemCategory::External,
        _ => {}
    }
    let all = key.components();
    if key.root == Root::Support && all[0].eq_ignore_ascii_case(WORKSPACE_DATABASES) {
        return if all.len() >= 3 && all[2].eq_ignore_ascii_case("Thumbnails") {
            ItemCategory::Thumbnails
        } else {
            ItemCategory::Workspace
        };
    }
    let parts: &[&str] = if key.root == Root::Support && all[0].eq_ignore_ascii_case(CLASSIC_WORKSPACES) {
        if all.len() < 3 {
            return ItemCategory::Workspace;
        }
        // Media ProPresenter downloaded for this workspace.
        if all[2].eq_ignore_ascii_case("Downloads") {
            return ItemCategory::Media;
        }
        &all[2..]
    } else {
        &all
    };
    if let Some(c) = category_for_name(parts[0]) {
        return c;
    }
    if parts.len() > 1 {
        if let Some(c) = category_for_name(parts[1]) {
            return c;
        }
    }
    ItemCategory::Other
}

pub fn is_ignored(name: &str) -> bool {
    IGNORED.iter().any(|p| glob(p, name))
}

/// A regular file found by a walk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WalkedFile {
    pub path: PathBuf,
    /// Forward-slash path relative to the walked item ("" for a single file).
    pub relative: String,
    pub size: u64,
    /// Its contents are only in the cloud: reading it downloads it.
    pub online_only: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Walk {
    pub files: Vec<WalkedFile>,
    /// Links and special files that were skipped (never followed).
    pub skipped: Vec<String>,
    /// Folders left out on purpose (cloud workspaces, thumbnail caches),
    /// with why.
    pub left_out: Vec<String>,
    /// Files and folders that couldn't be opened. An export must not treat
    /// them as empty.
    pub unreadable: Vec<String>,
}

impl Walk {
    pub fn total_bytes(&self) -> u64 {
        self.files.iter().map(|f| f.size).sum()
    }
}

/// Regular files under `root` (or `root` itself if it's a file).
pub fn walk(root: &Path) -> Walk {
    let mut w = Walk::default();
    visit(root, "", None, &mut w);
    w
}

/// `listed`: the details from the parent folder's listing (on Windows, one
/// of the "only in the cloud" flags is only there).
fn visit(path: &Path, rel: &str, listed: Option<&fs::Metadata>, w: &mut Walk) {
    let label =
        if rel.is_empty() { path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default() } else { rel.to_string() };
    match file_kind(path) {
        FileKind::File => {
            let own = fs::symlink_metadata(path).ok();
            let size = own.as_ref().map(|m| m.len()).unwrap_or(0);
            let online_only = own.iter().chain(listed).any(crate::platform::is_online_only);
            w.files.push(WalkedFile { path: path.to_path_buf(), relative: rel.to_string(), size, online_only });
        }
        FileKind::Dir => {
            let details = |e: &fs::DirEntry| if cfg!(windows) { e.metadata().ok() } else { None };
            let mut names: Vec<(String, Option<fs::Metadata>)> = match fs::read_dir(path) {
                Ok(rd) => rd.filter_map(|e| e.ok()).map(|e| (e.file_name().to_string_lossy().into_owned(), details(&e))).collect(),
                Err(e) => {
                    w.unreadable.push(format!("{} ({e})", path.display()));
                    return;
                }
            };
            // A cloud workspace below the walk's own folder is left out,
            // found from this same listing (no second read per folder).
            if !rel.is_empty() && names.iter().any(|(n, _)| is_cloud_marker(n) && file_kind(&path.join(n)) == FileKind::File) {
                w.left_out.push(format!("{rel} (ProPresenter Cloud workspace)"));
                return;
            }
            names.sort_by(|a, b| a.0.cmp(&b.0));
            let workspace = is_workspace_folder(path);
            for (name, listed) in names {
                if is_ignored(&name) {
                    continue;
                }
                let child_rel = if rel.is_empty() { name.clone() } else { format!("{rel}/{name}") };
                if paths::validate_component(&name).is_err() {
                    w.skipped.push(format!("{} (a name Roadie can't move safely)", child_rel.escape_debug()));
                    continue;
                }
                if workspace && is_ignored_at_top(&name) {
                    w.left_out.push(format!("{child_rel} (cache, log or lock file)"));
                    continue;
                }
                let child = path.join(&name);
                if is_workspace_thumbnails(path, &name) && file_kind(&child) == FileKind::Dir {
                    w.left_out.push(format!("{child_rel} (thumbnail previews; chosen separately)"));
                    continue;
                }
                visit(&child, &child_rel, listed.as_ref(), w);
            }
        }
        FileKind::Link | FileKind::Other => w.skipped.push(label),
        // Listed by its folder but can't be looked at (no permission).
        FileKind::Missing if !rel.is_empty() => w.unreadable.push(path.display().to_string()),
        FileKind::Missing => {}
    }
}

/// The show's own files, for reading or updating the links in them: never
/// ProPresenter's program, license or Bible folders, its caches, or this
/// computer's private settings. Returns (root, file).
pub fn show_files(loc: &Locations) -> Vec<(Root, WalkedFile)> {
    let mut out = Vec::new();
    for (root, base) in [(Root::Docs, &loc.docs), (Root::Support, &loc.support)] {
        for name in entries(base).into_iter().filter(|n| !is_never_offered(root, n) && !is_ignored_at_top(n)) {
            let path = base.join(&name);
            if is_cloud_workspace(&path) {
                continue;
            }
            for mut f in walk(&path).files {
                f.relative = if f.relative.is_empty() { name.clone() } else { format!("{name}/{}", f.relative) };
                if !crate::restore::is_private_pref(Path::new(&f.relative)) {
                    out.push((root, f));
                }
            }
        }
    }
    out
}

/// Files that Macs, Windows and Dropbox add to folders by themselves. An
/// archive may hold them without being refused; they're never imported.
pub fn is_system_clutter(path: &Path) -> bool {
    const NAMES: [&str; 8] = [".DS_Store", ".localized", "Icon\r", "Thumbs.db", "desktop.ini", ".dropbox", ".dropbox.attr", ".apdisk"];
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    if NAMES.iter().any(|n| n.eq_ignore_ascii_case(&name)) {
        return true;
    }
    // "._Song.pro": extra details a Mac keeps beside a file on exFAT and
    // network drives. They start with a fixed marker (AppleDouble).
    let mut head = [0u8; 4];
    let read = |head: &mut [u8]| fs::File::open(path).and_then(|mut f| std::io::Read::read_exact(&mut f, head)).is_ok();
    name.starts_with("._") && read(&mut head) && head == [0x00, 0x05, 0x16, 0x07]
}

/// Visible, non-ignored, validly named entries of a folder, sorted.
pub fn entries(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = match fs::read_dir(dir) {
        Ok(rd) => rd.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).collect(),
        Err(_) => return vec![],
    };
    names.retain(|n| !is_ignored(n) && paths::validate_component(n).is_ok());
    names.sort_by_key(|a| a.to_lowercase());
    names
}

/// Builds a catalog item with size and file count.
pub fn item(key: ItemKey, path: &Path) -> CatalogItem {
    let w = walk(path);
    CatalogItem {
        category: category_for(&key),
        bytes: w.total_bytes(),
        file_count: w.files.len() as u64,
        is_directory: file_kind(path) == FileKind::Dir,
        key,
    }
}

/// Everything that can be exported from this computer.
pub fn scan_live(loc: &Locations) -> Vec<CatalogItem> {
    let mut items = scan_root(Root::Docs, &loc.docs);
    if !paths::is_inside(&loc.support, &loc.docs) && !paths::is_inside(&loc.docs, &loc.support) {
        items.extend(scan_root(Root::Support, &loc.support));
    }
    if let Some(prefs) = &loc.prefs {
        for name in entries(prefs) {
            if Locations::is_propresenter_prefs_file(&name) {
                if let Ok(key) = ItemKey::new(Root::Prefs, &name) {
                    items.push(item(key, &prefs.join(&name)));
                }
            }
        }
    }
    items.sort_by(|a, b| a.key.cmp(&b.key));
    items
}

/// Top-level items of one root. Folders holding known parts (like
/// Configuration) are opened up so each part can be chosen on its own. ProPresenter 22
/// workspaces are opened up: a classic workspace's folders are offered one
/// by one, and the workspace databases as one item (they only make sense
/// together), with each workspace's thumbnails as their own item.
pub fn scan_root(root: Root, dir: &Path) -> Vec<CatalogItem> {
    let mut out = Vec::new();
    for name in entries(dir) {
        if is_never_offered(root, &name) || is_ignored_at_top(&name) || (is_cloud_marker(&name) && dir.join(&name).is_file()) {
            continue;
        }
        let path = dir.join(&name);
        let Ok(key) = ItemKey::new(root, &name) else { continue };
        let is_dir = file_kind(&path) == FileKind::Dir;
        if is_dir && is_cloud_workspace(&path) {
            continue;
        }
        if root == Root::Support && is_dir && name.eq_ignore_ascii_case(CLASSIC_WORKSPACES) {
            for ws in entries(&path) {
                let ws_path = path.join(&ws);
                let Ok(ws_key) = key.child(&ws) else { continue };
                if file_kind(&ws_path) != FileKind::Dir {
                    out.push(item(ws_key, &ws_path));
                    continue;
                }
                if is_cloud_workspace(&ws_path) {
                    continue;
                }
                for child in entries(&ws_path).into_iter().filter(|c| !is_ignored_at_top(c)) {
                    if let Ok(ck) = ws_key.child(&child) {
                        push_classified(&mut out, ck, &ws_path.join(&child));
                    }
                }
            }
            continue;
        }
        if root == Root::Support && is_dir && name.eq_ignore_ascii_case(WORKSPACE_DATABASES) {
            let local: Vec<String> = entries(&path)
                .into_iter()
                .filter(|n| {
                    let p = path.join(n);
                    file_kind(&p) == FileKind::Dir && !is_cloud_workspace(&p)
                })
                .collect();
            // The list of workspaces alone (only cloud ones on this
            // computer) would hide the other computer's own workspaces.
            if local.is_empty() {
                continue;
            }
            out.push(item(key.clone(), &path));
            for ws in local {
                let thumbs = path.join(&ws).join("Thumbnails");
                if file_kind(&thumbs) == FileKind::Dir {
                    if let Ok(tk) = key.child(&ws).and_then(|k| k.child("Thumbnails")) {
                        out.push(item(tk, &thumbs));
                    }
                }
            }
            continue;
        }
        push_classified(&mut out, key, &path);
    }
    out
}

/// Adds one folder or file, split into its children when any of them has
/// a known category.
fn push_classified(out: &mut Vec<CatalogItem>, key: ItemKey, path: &Path) {
    let category = category_for_name(key.name());
    let is_dir = file_kind(path) == FileKind::Dir;
    let is_container = category.is_some_and(|c| c.is_container());
    // Opened up when anything inside has a known category (Calendar,
    // Groups, Stage...), so each can be chosen, and none hides under
    // "Other ProPresenter files".
    let mixed = is_dir && !is_container && category.is_none() && entries(path).iter().any(|c| category_for_name(c).is_some());
    if mixed {
        for child in entries(path) {
            if let Ok(ck) = key.child(&child) {
                out.push(item(ck, &path.join(&child)));
            }
        }
    } else {
        out.push(item(key, path));
    }
}

/// Which categories exist on this computer, from names alone (no sizes, so
/// it's quick).
pub fn present_categories(loc: &Locations) -> std::collections::BTreeSet<ItemCategory> {
    let mut found = std::collections::BTreeSet::new();
    let mut look = |dir: &Path| {
        for n in entries(dir) {
            match category_for_name(&n) {
                Some(c) => {
                    found.insert(c);
                }
                None => found.extend(entries(&dir.join(&n)).iter().filter_map(|c| category_for_name(c))),
            }
        }
    };
    look(&loc.docs);
    look(&loc.support);
    let classic = loc.support.join(CLASSIC_WORKSPACES);
    for ws in entries(&classic) {
        look(&classic.join(ws));
    }
    found
}

/// Something on this computer that Roadie deliberately leaves out.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NotOffered {
    pub kind: NotOfferedKind,
    pub count: u64,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum NotOfferedKind {
    CloudWorkspace,
    Unreadable,
    Program,
    Bibles,
}

/// Things on this computer Roadie deliberately doesn't offer, with why,
/// so people aren't left wondering where they went.
pub fn not_offered(loc: &Locations) -> Vec<NotOffered> {
    let mut notes = Vec::new();
    let mut note = |kind, count, text| notes.push(NotOffered { kind, count, text });
    let mut cloud = (0u64, 0u64);
    let mut unreadable: Vec<PathBuf> = [&loc.docs, &loc.support].into_iter().cloned().collect();
    for base in [loc.support.join(WORKSPACE_DATABASES), loc.support.join(CLASSIC_WORKSPACES)] {
        for name in entries(&base) {
            let p = base.join(&name);
            unreadable.push(p.clone());
            if is_cloud_workspace(&p) {
                cloud.0 += 1;
                cloud.1 += walk_all(&p);
            }
        }
    }
    if cloud.0 > 0 {
        let text = format!(
            "{} ProPresenter Cloud workspace(s) ({}) are left out. They sync through ProPresenter Cloud: sign in to ProPresenter on the other computer to get them. Copying them by hand could clash with that sync.",
            cloud.0,
            crate::error::bytes(cloud.1)
        );
        note(NotOfferedKind::CloudWorkspace, cloud.0, text);
    }
    unreadable.retain(|p| file_kind(p) == FileKind::Dir && fs::read_dir(p).is_err());
    if !unreadable.is_empty() {
        let list: Vec<String> = unreadable.iter().map(|p| p.display().to_string()).collect();
        let text = format!(
            "Couldn't open {}. Anything inside isn't listed here: check the folder's permissions, then scan again.",
            crate::error::short_list(&list)
        );
        note(NotOfferedKind::Unreadable, unreadable.len() as u64, text);
    }
    let program: u64 = ["Helpers", "ResiStreamingEngine"].iter().map(|n| loc.support.join(n)).filter(|p| p.exists()).count() as u64;
    if program > 0 {
        note(NotOfferedKind::Program, program, "ProPresenter's own program files and caches (Helpers, streaming cache) are left out. Install ProPresenter on the other computer instead.".into());
    }
    let bibles: u64 = ["RVBibles", "Bibles"].iter().map(|n| walk_all(&loc.support.join(n))).sum();
    if bibles > 0 {
        note(NotOfferedKind::Bibles, 1, "Bibles are left out: they're licensed per computer. Download them inside ProPresenter on the other computer (Bible panel ▸ Download).".into());
    }
    notes
}

/// Total bytes under a folder, cloud markers and all (for notes only).
fn walk_all(dir: &Path) -> u64 {
    let mut total = 0;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = fs::read_dir(&d) else { continue };
        for e in rd.filter_map(|e| e.ok()) {
            match e.file_type() {
                Ok(t) if t.is_dir() => stack.push(e.path()),
                Ok(t) if t.is_file() => total += e.metadata().map(|m| m.len()).unwrap_or(0),
                _ => {}
            }
        }
    }
    total
}

/// Items one level inside `key` on this computer. (For an archive, see
/// `ValidatedArchive::children`.)
pub fn children(loc: &Locations, key: &ItemKey) -> Vec<CatalogItem> {
    let Ok(path) = loc.path_for(key) else { return vec![] };
    if file_kind(&path) != FileKind::Dir {
        return vec![];
    }
    if is_never_offered(key.root, key.components()[0]) {
        return vec![];
    }
    let workspace = is_workspace_folder(&path);
    entries(&path)
        .into_iter()
        .filter(|name| !(workspace && is_ignored_at_top(name)))
        .filter(|name| !is_cloud_workspace(&path.join(name)))
        .filter_map(|name| key.child(&name).ok().map(|k| item(k, &path.join(&name))))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn globbing() {
        assert!(glob("Props*", "props"));
        assert!(glob("*Device*", "AudioDevices"));
        assert!(glob("._*", "._x"));
        assert!(!glob("Media", "Media2"));
        assert_eq!(category_for_name("Workspace"), Some(ItemCategory::Screens));
        assert_eq!(category_for(&ItemKey::parse("docs/Configuration/Stage").unwrap()), ItemCategory::Stage);
        assert_eq!(category_for(&ItemKey::parse("docs/Configuration/Unknown").unwrap()), ItemCategory::Other);
        assert_eq!(category_for(&ItemKey::parse("support/UserWorkspaces/Main/Downloads").unwrap()), ItemCategory::Media);
    }

    #[test]
    fn only_top_level_caches_and_logs_are_left_out() {
        let dir = std::env::temp_dir().join(format!("roadie-top-{}", crate::util::new_id()));
        for d in ["Media/Logs", "Logs", "Media/Youth.cloud"] {
            fs::create_dir_all(dir.join(d)).unwrap();
        }
        for f in ["Media/Logs/u.txt", "Media/Pad.lock", "Logs/x.log", "Media/Youth.cloud/a.mov"] {
            fs::write(dir.join(f), b"x").unwrap();
        }
        let items = scan_root(Root::Docs, &dir);
        assert_eq!(items.iter().map(|i| i.key.to_string()).collect::<Vec<_>>(), ["docs/Media"]);
        let w = walk(&dir.join("Media"));
        let names: Vec<&str> = w.files.iter().map(|f| f.relative.as_str()).collect();
        assert_eq!(names, ["Logs/u.txt", "Pad.lock", "Youth.cloud/a.mov"], "a folder named *.cloud is an ordinary folder");
        fs::remove_dir_all(&dir).unwrap();
    }
}
