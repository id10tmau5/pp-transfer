// =============================================================================
// File        : layout.rs
// Project     : Roadie for ProPresenter (https://github.com/id10tmau5/roadie-pp)
// Description : Read-only Markdown report of how ProPresenter's folders are
//               laid out on this computer (folder names, counts, file types
//               and sizes; never file contents or individual file names),
//               plus where outside files live. Used to confirm the layout on
//               real Macs and Windows PCs, and safe to share.
// Author      : Rocky Cooper (id10tmau5)
// Version     : 1.0.0
// Created     : 2026-12-21
// License     : MIT
// =============================================================================

use crate::error::bytes;
use crate::external::ExternalScanResult;
use crate::model::{Locations, Root};
use crate::paths::{file_kind, FileKind};
use crate::scan;
use crate::system::SystemSnapshot;
use std::collections::{BTreeMap, HashMap};
use std::path::Path;

/// ProPresenter's own folder and file names (nothing a person typed).
/// Everything else in a report becomes "dir-001" or "file-001".
const KNOWN: [&str; 58] = [
    "Libraries",
    "Library",
    "Default",
    "Playlists",
    "Themes",
    "Media",
    "Assets",
    "Renders",
    "Imported",
    "Exports",
    "Presets",
    "Configuration",
    "Downloads",
    "Thumbnails",
    "UserWorkspaces",
    "Workspaces",
    "ProPresenter",
    "DocumentStore",
    "MediaStore",
    "Preferences",
    "Helpers",
    "ResiStreamingEngine",
    "RVBibles",
    "Bibles",
    "Registration",
    "Analytics",
    "CrashReports",
    "WERDumps",
    "Backups",
    "Calendar",
    "CCLI",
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
    "Looks",
    "Screens",
    "Audio",
    "Settings.db",
    "settings.toml",
    "media-manager.toml",
    "CCLIData.json",
    "PathSettings.proPaths",
    "registry-v1.sqlite3",
    "registry-v1.sqlite3-wal",
    "registry-v1.sqlite3-shm",
    "registry-v1.sqlite3.bak",
    "registry-v1.sqlite3.migrated",
    "v1",
    "v2",
];

/// Swaps names people chose for tokens, the same token for the same name.
struct Names {
    show: bool,
    seen: HashMap<String, String>,
}

impl Names {
    fn name(&mut self, name: &str, is_dir: bool) -> String {
        if self.show || KNOWN.iter().any(|k| k.eq_ignore_ascii_case(name)) {
            return name.to_string();
        }
        let next = self.seen.len() + 1;
        let prefix = if is_dir { "dir" } else { "file" };
        self.seen.entry(name.to_string()).or_insert_with(|| format!("{prefix}-{next:03}")).clone()
    }

    /// "support/UserWorkspaces/My show/Media" with each part checked.
    fn key(&mut self, key: &str, is_dir: bool) -> String {
        let parts: Vec<&str> = key.split('/').collect();
        let last = parts.len() - 1;
        let shown: Vec<String> =
            parts.iter().enumerate().map(|(i, p)| if i == 0 { p.to_string() } else { self.name(p, i < last || is_dir) }).collect();
        shown.join("/")
    }

    /// A folder path without the account name.
    fn folder(&self, dir: &Path, loc: &Locations) -> String {
        match crate::paths::relative_path(dir, &loc.home) {
            _ if self.show => dir.display().to_string(),
            Some(rel) if rel.ends_with("ProPresenter") => format!("~/{rel}"),
            _ => "(a custom folder)".into(),
        }
    }
}

/// Builds the report. `max_depth` limits how deep folder names are listed.
/// `names`: show real folder and file names (off: safe to share).
pub fn generate(loc: &Locations, snap: &SystemSnapshot, max_depth: usize, external: Option<&ExternalScanResult>, names: bool) -> String {
    let mut names = Names { show: names, seen: HashMap::new() };
    let mut out = vec![
        "# ProPresenter folder layout report".to_string(),
        String::new(),
        "| | |".into(),
        "|---|---|".into(),
        format!("| Generated | {} |", crate::util::now_rfc3339()),
        format!("| Tool | {} {} |", crate::NAME, crate::VERSION),
        format!(
            "| ProPresenter | {} |",
            snap.pro_presenter.as_ref().map(|p| format!("{} (build {})", p.version, p.build)).unwrap_or_else(|| "not found".into())
        ),
        format!("| Operating system | {} {} ({}) |", snap.os_name, snap.os_version, snap.os_build),
        format!("| Model | {} |", snap.hardware_model),
        String::new(),
        if names.show {
            "> Shows real folder and file names: check it before sharing. No file contents are included.".into()
        } else {
            "> Counts, file types and sizes. Names people chose are replaced (dir-001, file-002), and no file contents are included.".into()
        },
        String::new(),
    ];
    for (title, root, dir) in [("Data folder", Root::Docs, &loc.docs), ("Support folder", Root::Support, &loc.support)] {
        out.push(format!("## {title}"));
        out.push(String::new());
        let kind = file_kind(dir);
        out.push(format!("`{}`{}", names.folder(dir, loc), if kind == FileKind::Missing { " - **not found**" } else { "" }));
        out.push(String::new());
        if kind == FileKind::Dir {
            out.push("```".into());
            tree(dir, 0, max_depth, &mut names, &mut out);
            out.push("```".into());
            out.push(String::new());
            out.push("How Roadie classifies the top level:".into());
            out.push(String::new());
            out.push("| Item | Category | Tier | Files | Size |".into());
            out.push("|---|---|---|---|---|".into());
            for item in scan::scan_root(root, dir) {
                out.push(format!(
                    "| `{}` | {} | {} | {} | {} |",
                    names.key(&item.key.to_string(), item.is_directory),
                    item.category.title(),
                    item.category.tier().title(),
                    item.file_count,
                    bytes(item.bytes)
                ));
            }
            out.push(String::new());
        }
    }
    let notes = scan::not_offered(loc);
    if !notes.is_empty() {
        out.push("## Left out on purpose".into());
        out.push(String::new());
        out.extend(notes.iter().map(|n| format!("- {n}")));
        out.push(String::new());
    }
    out.push("## Preference files".into());
    out.push(String::new());
    let prefs: Vec<String> = loc
        .prefs
        .as_ref()
        .map(|p| scan::entries(p).into_iter().filter(|n| Locations::is_propresenter_prefs_file(n)).collect())
        .unwrap_or_default();
    out.push(if prefs.is_empty() { "None found.".into() } else { prefs.iter().map(|p| format!("- `{p}`")).collect::<Vec<_>>().join("\n") });
    out.push(String::new());

    if let Some(ext) = external {
        out.push("## References to files outside ProPresenter's folders".into());
        out.push(String::new());
        out.push(format!(
            "Scanned {} ProPresenter files; found {} distinct paths ({} missing).",
            ext.scanned_files,
            ext.references.len(),
            ext.missing().len()
        ));
        out.push(String::new());
        out.push("| Location | Paths | Missing | Size |".into());
        out.push("|---|---|---|---|".into());
        let mut groups: BTreeMap<String, (usize, usize, u64)> = BTreeMap::new();
        for r in &ext.references {
            let g = groups.entry(r.location_title()).or_default();
            g.0 += 1;
            g.1 += usize::from(!r.exists);
            g.2 += r.size;
        }
        for (loc_title, (n, missing, size)) in groups {
            let loc_title = match loc_title.strip_prefix("Drive \"") {
                Some(d) => format!("Drive {}", names.name(d.trim_end_matches('"'), true)),
                None => loc_title,
            };
            out.push(format!("| {loc_title} | {n} | {missing} | {} |", bytes(size)));
        }
        out.push(String::new());
        let mut sources: BTreeMap<String, usize> = BTreeMap::new();
        for by in ext.references.iter().flat_map(|r| r.referenced_by.iter()) {
            let parts: Vec<&str> = by.split('/').collect();
            let folder = if parts.len() > 2 { names.key(&format!("{}/{}", parts[0], parts[1]), true) } else { names.key(by, false) };
            *sources.entry(folder).or_default() += 1;
        }
        out.push("Which ProPresenter folders contain the links:".into());
        out.push(String::new());
        for (folder, n) in sources {
            out.push(format!("- `{folder}`: {n} reference(s)"));
        }
        out.push(String::new());
    }
    out.join("\n") + "\n"
}

/// Folder tree with per-folder file counts by extension and size.
/// A file type for the summary. Odd "extensions" are often the end of a
/// sentence-like name ("Dr. Jones"), so they aren't shown.
fn type_of(path: &Path) -> String {
    match path.extension().map(|e| e.to_string_lossy().to_lowercase()) {
        None => "(no extension)".into(),
        Some(e) if e.len() <= 12 && e.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') => format!(".{e}"),
        Some(_) => "(odd)".into(),
    }
}

fn tree(dir: &Path, depth: usize, max_depth: usize, shown: &mut Names, out: &mut Vec<String>) {
    let indent = "  ".repeat(depth);
    let mut names: Vec<String> =
        std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    let mut ext_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut loose = 0u64;
    let mut dirs = Vec::new();
    for name in names.iter().filter(|n| !scan::is_ignored(n)) {
        let child = dir.join(name);
        match file_kind(&child) {
            FileKind::Dir => dirs.push(name.clone()),
            FileKind::File => {
                *ext_counts.entry(type_of(&child)).or_default() += 1;
                loose += std::fs::metadata(&child).map(|m| m.len()).unwrap_or(0);
            }
            FileKind::Link => *ext_counts.entry("(link)".into()).or_default() += 1,
            _ => {}
        }
    }
    if !ext_counts.is_empty() {
        let mut v: Vec<(String, usize)> = ext_counts.into_iter().collect();
        v.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        let summary: Vec<String> = v.iter().map(|(e, n)| format!("{e} x{n}")).collect();
        out.push(format!("{indent}· files: {}  [{}]", summary.join(", "), bytes(loose)));
    }
    for d in dirs {
        let child = dir.join(&d);
        let w = scan::walk(&child);
        let d = shown.name(&d, true);
        if depth < max_depth {
            out.push(format!("{indent}{d}/  ({} files, {})", w.files.len(), bytes(w.total_bytes())));
            tree(&child, depth + 1, max_depth, shown, out);
        } else {
            out.push(format!("{indent}{d}/  ({} files, {} - not expanded)", w.files.len(), bytes(w.total_bytes())));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Platform;

    #[test]
    fn reports_dont_show_names_people_chose() {
        let home = std::env::temp_dir().join(format!("roadie-layout-{}", crate::util::new_id())).join("Jane Doe");
        let support = home.join("Library/RenewedVision/ProPresenter");
        let loc = Locations {
            platform: Platform::current(),
            home: home.clone(),
            docs: home.join("Grace Chapel"),
            support: support.clone(),
            prefs: None,
        };
        for f in [
            "UserWorkspaces/Grace Chapel/Libraries/Smith Funeral/Dr. Eulogy Jones",
            "UserWorkspaces/Grace Chapel/Configuration/Stage",
            "Secret-note.txt",
        ] {
            let p = support.join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, b"x").unwrap();
        }
        std::fs::create_dir_all(loc.docs.join("Smith Wedding")).unwrap();
        let snap = crate::system::snapshot(&loc, false, false);
        let safe = generate(&loc, &snap, 5, None, false);
        for name in ["Jane", "Grace", "Smith", "Eulogy", "eulogy", "jones", "Secret"] {
            assert!(!safe.contains(name), "{name} is in the report:\n{safe}");
        }
        assert!(safe.contains("Configuration/") && safe.contains("Libraries/") && safe.contains("dir-001"));
        assert!(generate(&loc, &snap, 5, None, true).contains("Smith Funeral"));
        std::fs::remove_dir_all(home.parent().unwrap()).unwrap();
    }
}
