// =============================================================================
// File        : paths.rs
// Project     : Roadie for ProPresenter (https://github.com/id10tmau5/roadie-pp)
// Description : Path safety. Every name that comes from an archive is
//               checked here before it touches the disk: no "..", absolute
//               paths, separators or control characters, no links anywhere
//               on the way to a destination, and Windows' extra rules
//               (reserved names, forbidden characters) are reported.
//               Folders are compared by where they really are (links, "..",
//               Windows short names resolved), and accented names match
//               however they were typed (composed or decomposed Unicode).
// Author      : Rocky Cooper (id10tmau5)
// Version     : 1.0.0
// Created     : 2026-12-21
// License     : MIT
// =============================================================================

use crate::error::{Result, RoadieError};
use std::cell::RefCell;
use std::collections::HashMap;
use std::fs;
use std::path::{Component, Path, PathBuf};
use unicode_normalization::UnicodeNormalization;

/// Longest name (bytes) and deepest path accepted from an archive.
pub const MAX_COMPONENT_BYTES: usize = 255;
pub const MAX_DEPTH: usize = 64;

/// What is at a path, without following links.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileKind {
    Missing,
    File,
    Dir,
    Link,
    Other,
}

/// Looks at a path without following a final link.
pub fn file_kind(path: &Path) -> FileKind {
    match fs::symlink_metadata(path) {
        Err(_) => FileKind::Missing,
        Ok(m) => {
            let t = m.file_type();
            if t.is_symlink() {
                FileKind::Link
            } else if t.is_dir() {
                FileKind::Dir
            } else if t.is_file() {
                FileKind::File
            } else {
                FileKind::Other
            }
        }
    }
}

/// One path component from an archive or a user: must be a plain name.
pub fn validate_component(name: &str) -> Result<()> {
    let bad = name.is_empty()
        || name == "."
        || name == ".."
        || name.len() > MAX_COMPONENT_BYTES
        || name.contains('/')
        || name.contains('\\')
        || name.chars().any(|c| c.is_control());
    if bad {
        Err(RoadieError::InvalidPath(name.chars().take(80).collect()))
    } else {
        Ok(())
    }
}

/// A relative "a/b/c" path (forward slashes) with valid components.
pub fn validate_relative(path: &str) -> Result<Vec<String>> {
    if path.is_empty() || path.starts_with('/') || path.contains('\\') {
        return Err(RoadieError::InvalidPath(path.chars().take(80).collect()));
    }
    let parts: Vec<String> = path.split('/').map(str::to_string).collect();
    if parts.len() > MAX_DEPTH {
        return Err(RoadieError::InvalidPath(path.chars().take(80).collect()));
    }
    for p in &parts {
        validate_component(p)?;
    }
    Ok(parts)
}

/// Why a name can't exist on Windows (used to warn before cross-OS
/// transfers and to refuse such names on a Windows import).
pub fn windows_name_problem(name: &str) -> Option<&'static str> {
    const RESERVED: [&str; 32] = [
        "CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$", "COM0", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9",
        "COM¹", "COM²", "COM³", "LPT0", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9", "LPT¹", "LPT²", "LPT³",
    ];
    if name.chars().any(|c| matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*')) {
        return Some("contains a character Windows doesn't allow (< > : \" | ? *)");
    }
    if name.ends_with('.') || name.ends_with(' ') {
        return Some("ends with a dot or a space");
    }
    let stem = name.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
    if RESERVED.contains(&stem.as_str()) {
        return Some("is a name Windows reserves for devices");
    }
    None
}

/// One standard spelling for a name. "é" can be stored as one character or
/// as "e" plus an accent; Macs, Windows PCs and USB sticks differ, so names
/// are compared in this form.
pub fn nfc(s: &str) -> String {
    if s.is_ascii() {
        s.to_string()
    } else {
        s.nfc().collect()
    }
}

/// A spelling that's equal for names this computer's drives usually treat
/// as the same: accents in one form, and capitals ignored on macOS and
/// Windows.
pub fn name_key(s: &str) -> String {
    let n = nfc(s);
    if cfg!(any(windows, target_os = "macos")) {
        n.to_lowercase()
    } else {
        n
    }
}

/// The accented names in each folder, so a folder is listed once however
/// many files go into it. Only valid while those folders don't change.
#[derive(Default)]
pub struct NameCache(RefCell<HashMap<PathBuf, HashMap<String, String>>>);

impl NameCache {
    /// The name in `dir` that is `name` spelled with the other Unicode form.
    fn equivalent(&self, dir: &Path, name: &str) -> Option<String> {
        let mut folders = self.0.borrow_mut();
        let names = folders.entry(dir.to_path_buf()).or_insert_with(|| {
            let all = fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.file_name().to_string_lossy().into_owned());
            all.filter(|n| !n.is_ascii()).map(|n| (nfc(&n), n)).collect()
        });
        names.get(&nfc(name)).cloned()
    }
}

/// `safe_destination_with` for a single path.
#[cfg(test)]
pub fn safe_destination(base: &Path, relative: &str) -> Result<PathBuf> {
    safe_destination_with(base, relative, Some(&NameCache::default()))
}

/// `base` joined with `relative`, refusing any link (symlink, junction)
/// on the way. Parts that don't exist yet are fine; they'll be created.
/// `names`: None when `base` is a new folder that only gets checked names,
/// so there can't be another spelling to look for.
pub fn safe_destination_with(base: &Path, relative: &str, names: Option<&NameCache>) -> Result<PathBuf> {
    let parts = validate_relative(relative)?;
    if file_kind(base) == FileKind::Link {
        return Err(RoadieError::UnsafePath(base.display().to_string()));
    }
    let mut current = base.to_path_buf();
    for part in parts {
        // Each part must be one plain name to this operating system. On
        // Windows "D:x" reads as a drive prefix, and pushing it would
        // replace the whole path.
        let mut comps = Path::new(&part).components();
        let plain = matches!((comps.next(), comps.next()), (Some(Component::Normal(n)), None) if n == std::ffi::OsStr::new(&part));
        if !plain {
            return Err(RoadieError::UnsafePath(format!("{} ({part:?} isn't a plain name here)", base.display())));
        }
        let parent = current.clone();
        current.push(&part);
        // Already here under the other Unicode spelling: use that file or
        // folder rather than adding a lookalike beside it.
        if !part.is_ascii() && file_kind(&current) == FileKind::Missing {
            if let Some(n) = names.and_then(|c| c.equivalent(&parent, &part)) {
                current = parent.join(n);
            }
        }
        match file_kind(&current) {
            FileKind::Link | FileKind::Other => return Err(RoadieError::UnsafePath(current.display().to_string())),
            _ => {}
        }
    }
    if !current.starts_with(base) {
        return Err(RoadieError::UnsafePath(current.display().to_string()));
    }
    Ok(current)
}

/// Normal-form components (lexical), with accents in one form and capitals
/// ignored: for refusing places, where a false match is the safe mistake.
fn norm(path: &Path) -> Vec<String> {
    path.components()
        .filter_map(|c| match c {
            Component::Normal(s) => Some(nfc(&s.to_string_lossy()).to_lowercase()),
            Component::Prefix(p) => Some(p.as_os_str().to_string_lossy().to_lowercase()),
            _ => None,
        })
        .collect()
}

/// True when `child` is `parent` or inside it (lexically).
pub fn is_inside(child: &Path, parent: &Path) -> bool {
    let c = norm(child);
    let p = norm(parent);
    c.len() >= p.len() && c[..p.len()] == p[..]
}

/// Where a path really is: its nearest existing folder with links, "..",
/// and Windows short names resolved, plus whatever doesn't exist yet.
pub fn real_path(path: &Path) -> PathBuf {
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    let mut skip = 0;
    let mut p = path.to_path_buf();
    loop {
        let here = if p.as_os_str().is_empty() { Path::new(".") } else { p.as_path() };
        if let Ok(mut real) = here.canonicalize() {
            for t in tail.iter().rev() {
                real.push(t);
            }
            return real;
        }
        match p.components().next_back() {
            Some(Component::ParentDir) => skip += 1,
            Some(Component::Normal(n)) if skip == 0 => tail.push(n.to_os_string()),
            Some(Component::Normal(_)) => skip -= 1,
            _ => {}
        }
        if !p.pop() {
            return path.to_path_buf();
        }
    }
}

/// Like `is_inside`, but also compares where both really are, so ".",
/// "..", links and short names can't hide it.
pub fn is_really_inside(child: &Path, parent: &Path) -> bool {
    is_inside(child, parent) || is_inside(&real_path(child), &real_path(parent))
}

/// "a/b" (forward slashes) for `path` under `base`, if it is inside.
pub fn relative_path(path: &Path, base: &Path) -> Option<String> {
    let rel = path.strip_prefix(base).ok()?;
    let parts: Vec<String> = rel.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
    Some(parts.join("/"))
}

/// Joins a forward-slash relative path onto a base using the OS separator.
pub fn join_rel(base: &Path, rel: &str) -> PathBuf {
    let mut p = base.to_path_buf();
    for part in rel.split('/').filter(|s| !s.is_empty()) {
        p.push(part);
    }
    p
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn destinations_stay_inside_their_folder() {
        let base = std::env::temp_dir().join("roadie-dest-test");
        assert!(safe_destination(&base, "../x").is_err());
        #[cfg(not(windows))]
        assert!(safe_destination(&base, "Themes/Song:Live.pro").is_ok(), "':' is an ordinary character outside Windows");
        #[cfg(windows)]
        {
            assert!(safe_destination(&base, "docs/D:Users/evil.txt").is_err(), "a drive prefix can't escape");
            assert!(safe_destination(&base, "C:").is_err());
        }
    }

    #[test]
    fn real_locations_see_through_dots() {
        let dir = std::env::temp_dir().join(format!("roadie-real-{}", crate::util::new_id()));
        fs::create_dir_all(dir.join("show/Media")).unwrap();
        fs::create_dir_all(dir.join("out")).unwrap();
        assert!(!is_inside(&dir.join("out/../show/Media"), &dir.join("show")), "the plain comparison can't tell");
        assert!(is_really_inside(&dir.join("out/../show/Media"), &dir.join("show")));
        assert!(is_really_inside(&dir.join("show/new/deeper"), &dir.join("show")), "folders that don't exist yet count too");
        assert!(!is_really_inside(&dir.join("out"), &dir.join("show")));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn accented_names_match_either_spelling() {
        let dir = std::env::temp_dir().join(format!("roadie-nfc-{}", crate::util::new_id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("Cafe\u{301}.pro"), b"x").unwrap();
        let found = safe_destination(&dir, "Caf\u{e9}.pro").unwrap();
        assert_eq!(file_kind(&found), FileKind::File, "the existing file is used, not a lookalike");
        assert_eq!(nfc("Cafe\u{301}"), "Caf\u{e9}");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn every_reserved_windows_name_is_flagged() {
        for n in ["CON", "com0.txt", "LPT9", "CONIN$", "conout$.log", "COM\u{b9}"] {
            assert!(windows_name_problem(n).is_some(), "{n}");
        }
        assert!(windows_name_problem("Console.pro").is_none());
    }

    #[test]
    fn components() {
        assert!(validate_component("Song.pro").is_ok());
        for bad in ["", ".", "..", "a/b", "a\\b", "x\u{0}", "tab\t"] {
            assert!(validate_component(bad).is_err(), "{bad:?}");
        }
        assert!(validate_relative("a/b/c").is_ok());
        assert!(validate_relative("/abs").is_err());
        assert!(validate_relative("a/../b").is_err());
        assert!(validate_relative(&"a/".repeat(70)).is_err());
    }

    #[test]
    fn windows_names() {
        assert!(windows_name_problem("Song.pro").is_none());
        assert!(windows_name_problem("CON.txt").is_some());
        assert!(windows_name_problem("a:b").is_some());
        assert!(windows_name_problem("trailing.").is_some());
        assert!(windows_name_problem("Console").is_none());
    }

    #[test]
    fn inside() {
        assert!(is_inside(Path::new("/a/b/c"), Path::new("/a/b")));
        assert!(is_inside(Path::new("/A/B"), Path::new("/a/b")));
        assert!(!is_inside(Path::new("/a/bc"), Path::new("/a/b")));
        assert_eq!(relative_path(Path::new("/a/b/c/d"), Path::new("/a/b")).unwrap(), "c/d");
    }

    #[cfg(unix)]
    #[test]
    fn refuses_links() {
        let dir = std::env::temp_dir().join(format!("roadie-paths-{}", crate::util::new_id()));
        fs::create_dir_all(dir.join("real")).unwrap();
        std::os::unix::fs::symlink(dir.join("real"), dir.join("link")).unwrap();
        assert!(safe_destination(&dir, "real/x").is_ok());
        assert!(safe_destination(&dir, "link/x").is_err());
        fs::remove_dir_all(&dir).unwrap();
    }
}
