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
use std::collections::BTreeMap;
use std::path::Path;

/// Builds the report. `max_depth` limits how deep folder names are listed.
pub fn generate(loc: &Locations, snap: &SystemSnapshot, max_depth: usize, external: Option<&ExternalScanResult>) -> String {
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
        "> Folder names, counts, file types and sizes only. No file contents and no individual file names are included.".into(),
        String::new(),
    ];
    for (title, root, dir) in [("Data folder", Root::Docs, &loc.docs), ("Support folder", Root::Support, &loc.support)] {
        out.push(format!("## {title}"));
        out.push(String::new());
        let kind = file_kind(dir);
        out.push(format!("`{}`{}", dir.display(), if kind == FileKind::Missing { " - **not found**" } else { "" }));
        out.push(String::new());
        if kind == FileKind::Dir {
            out.push("```".into());
            tree(dir, 0, max_depth, &mut out);
            out.push("```".into());
            out.push(String::new());
            out.push("How Roadie classifies the top level:".into());
            out.push(String::new());
            out.push("| Item | Category | Tier | Files | Size |".into());
            out.push("|---|---|---|---|---|".into());
            for item in scan::scan_root(root, dir) {
                out.push(format!(
                    "| `{}` | {} | {} | {} | {} |",
                    item.key,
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
            out.push(format!("| {loc_title} | {n} | {missing} | {} |", bytes(size)));
        }
        out.push(String::new());
        let mut sources: BTreeMap<String, usize> = BTreeMap::new();
        for by in ext.references.iter().flat_map(|r| r.referenced_by.iter()) {
            let parts: Vec<&str> = by.split('/').collect();
            let folder = if parts.len() > 2 { format!("{}/{}", parts[0], parts[1]) } else { by.clone() };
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
fn tree(dir: &Path, depth: usize, max_depth: usize, out: &mut Vec<String>) {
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
                let ext = child
                    .extension()
                    .map(|e| format!(".{}", e.to_string_lossy().to_lowercase()))
                    .unwrap_or_else(|| "(no extension)".into());
                *ext_counts.entry(ext).or_default() += 1;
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
        if depth < max_depth {
            out.push(format!("{indent}{d}/  ({} files, {})", w.files.len(), bytes(w.total_bytes())));
            tree(&child, depth + 1, max_depth, out);
        } else {
            out.push(format!("{indent}{d}/  ({} files, {} - not expanded)", w.files.len(), bytes(w.total_bytes())));
        }
    }
}
