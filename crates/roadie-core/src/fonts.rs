// =============================================================================
// File        : fonts.rs
// Project     : Roadie for ProPresenter (https://github.com/id10tmau5/roadie-for-propresenter)
// Description : Finds the fonts a show actually uses by matching names in
//               ProPresenter's files against the fonts installed on this
//               computer (read straight from the font files with skrifa, so it
//               works the same on macOS and Windows). Records them in the archive so
//               the receiving computer can warn about missing ones, and
//               (experimental) turns user-installed font files into
//               outside-file entries that install for the receiving user
//               only. Operating-system fonts are never copied.
// Author      : Rocky Cooper (id10tmau5)
// Version     : 1.0.0
// Created     : 2026-12-21
// License     : MIT
// =============================================================================

use crate::decoders;
use crate::error::Result;
use crate::external::{self, ExternalReference, ExternalRootTag};
use crate::model::{Locations, Platform, Root};
use crate::paths::{self, file_kind, FileKind};
use crate::platform;
use crate::scan;
use crate::support::{Cancel, Phase, Progress};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledFont {
    pub postscript_name: String,
    pub family: String,
    pub path: PathBuf,
    /// Made by the OS vendor (never copied).
    pub vendor_system: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FontLocation {
    System,
    AllUsers,
    User,
    Other,
    Unknown,
}

impl FontLocation {
    pub fn title(self) -> &'static str {
        match self {
            Self::System => "Built into the operating system",
            Self::AllUsers => "Installed for all users",
            Self::User => "Installed for this user",
            Self::Other => "Provided by an app",
            Self::Unknown => "Unknown",
        }
    }

    /// Only fonts someone installed themselves can be carried over.
    pub fn transferable(self) -> bool {
        matches!(self, Self::AllUsers | Self::User)
    }
}

/// A font the show uses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FontUse {
    /// PostScript name, or the family when only the family was found.
    pub name: String,
    pub family: String,
    pub location: FontLocation,
    pub file_path: Option<String>,
    pub used_by: Vec<String>,
}

const FONT_EXT: [&str; 4] = ["ttf", "otf", "ttc", "otc"];

/// Names in one font file: (postscript, family, vendor-is-OS). Font
/// collections (.ttc/.otc) give one entry per face.
fn read_font_names(data: &[u8]) -> Vec<(String, String, bool)> {
    use skrifa::raw::types::NameId;
    use skrifa::raw::FileRef;
    use skrifa::MetadataProvider;
    let Ok(file) = FileRef::new(data) else { return vec![] };
    let mut out = Vec::new();
    for font in file.fonts().take(64).flatten() {
        let name = |id: NameId| font.localized_strings(id).english_or_first().map(|s| s.to_string()).filter(|s| !s.trim().is_empty());
        let family = name(NameId::TYPOGRAPHIC_FAMILY_NAME).or_else(|| name(NameId::FAMILY_NAME));
        let vendor = format!("{} {}", name(NameId::COPYRIGHT_NOTICE).unwrap_or_default(), name(NameId::MANUFACTURER).unwrap_or_default());
        if let (Some(ps), Some(family)) = (name(NameId::POSTSCRIPT_NAME), family) {
            let os_vendor = vendor.contains("Microsoft") || vendor.contains("Apple Inc");
            out.push((ps, family, os_vendor));
        }
    }
    out
}

fn cache() -> &'static Mutex<HashMap<PathBuf, HashMap<String, InstalledFont>>> {
    static C: OnceLock<Mutex<HashMap<PathBuf, HashMap<String, InstalledFont>>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Every installed font, keyed by PostScript name (cached per run).
pub fn installed(home: &Path) -> HashMap<String, InstalledFont> {
    if let Some(hit) = cache().lock().unwrap_or_else(|p| p.into_inner()).get(home) {
        return hit.clone();
    }
    let mut out = HashMap::new();
    for dir in platform::font_dirs(home) {
        out.extend(fonts_in(&dir));
    }
    cache().lock().unwrap_or_else(|p| p.into_inner()).insert(home.to_path_buf(), out.clone());
    out
}

/// Fonts in one folder tree.
pub fn fonts_in(dir: &Path) -> HashMap<String, InstalledFont> {
    let mut out = HashMap::new();
    for f in scan::walk(dir).files {
        let ext = f.path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
        if !FONT_EXT.contains(&ext.as_str()) || f.size > 128 << 20 {
            continue;
        }
        let Ok(data) = std::fs::read(&f.path) else { continue };
        for (ps, family, vendor) in read_font_names(&data) {
            out.entry(ps.clone()).or_insert(InstalledFont { postscript_name: ps, family, path: f.path.clone(), vendor_system: vendor });
        }
    }
    out
}

/// Family name of the first font in a file.
pub fn family_of(path: &Path) -> Option<String> {
    let data = std::fs::read(path).ok()?;
    read_font_names(&data).into_iter().next().map(|(_, family, _)| family)
}

/// Where a font file lives.
pub fn location_of(font: &InstalledFont, home: &Path) -> FontLocation {
    let p = &font.path;
    if paths::is_inside(p, &platform::user_font_dir(home)) || paths::is_inside(p, &home.join("Library/Fonts")) {
        return FontLocation::User;
    }
    match Platform::current() {
        Platform::Macos => {
            if p.starts_with("/System") {
                FontLocation::System
            } else if p.starts_with("/Library/Fonts") {
                if font.vendor_system {
                    FontLocation::System
                } else {
                    FontLocation::AllUsers
                }
            } else {
                FontLocation::Other
            }
        }
        Platform::Windows => {
            // Windows keeps OS fonts and all-users installs in one folder;
            // the font's own vendor tells them apart.
            if font.vendor_system {
                FontLocation::System
            } else {
                FontLocation::AllUsers
            }
        }
        Platform::Other => FontLocation::Other,
    }
}

/// Candidate font names in bytes: runs of [A-Za-z0-9 ._-], whole (families
/// with spaces) and split into words (PostScript names inside RTF).
pub fn tokens(bytes: &[u8]) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let ok = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b' ' | b'-' | b'.' | b'_');
    let mut start: Option<usize> = None;
    let flush = |s: usize, e: usize, out: &mut BTreeSet<String>| {
        let len = e - s;
        if !(3..=120).contains(&len) {
            return;
        }
        let run = String::from_utf8_lossy(&bytes[s..e]).trim().to_string();
        if run.len() < 3 {
            return;
        }
        if run.len() <= 64 {
            out.insert(run.clone());
        }
        if run.contains(' ') {
            for w in run.split(' ').filter(|w| (3..=64).contains(&w.len())) {
                out.insert(w.to_string());
            }
        }
    };
    for (i, &b) in bytes.iter().enumerate() {
        if ok(b) {
            if start.is_none() {
                start = Some(i);
            }
        } else if let Some(s) = start.take() {
            flush(s, i, &mut out);
        }
    }
    if let Some(s) = start {
        flush(s, bytes.len(), &mut out);
    }
    out
}

/// Fonts the show's files use, matched against `installed`.
pub fn scan_usage(
    loc: &Locations,
    installed: &HashMap<String, InstalledFont>,
    expand_compressed: bool,
    progress: &Progress,
    cancel: &Cancel,
) -> Result<Vec<FontUse>> {
    let mut by_family: HashMap<&str, Vec<&InstalledFont>> = HashMap::new();
    for f in installed.values() {
        by_family.entry(f.family.as_str()).or_default().push(f);
    }
    let mut files = Vec::new();
    for (root, base) in [(Root::Docs, &loc.docs), (Root::Support, &loc.support)] {
        for f in scan::walk(base).files {
            if f.relative.starts_with("Media/") || f.size > decoders::MAX_INPUT as u64 || external::skip_extension(&f.path) {
                continue;
            }
            files.push((f.path, format!("{}/{}", root.as_str(), f.relative)));
        }
    }
    progress.begin(Phase::Scanning, files.len() as u64, 0);
    struct Hit<'a> {
        font: Option<&'a InstalledFont>,
        family: String,
        used_by: Vec<String>,
    }
    let mut hits: BTreeMap<String, Hit> = BTreeMap::new();
    for (path, label) in &files {
        cancel.check()?;
        progress.advance(1, label);
        for buf in decoders::buffers(path, expand_compressed) {
            for t in tokens(&buf) {
                let (key, font, family) = if let Some(f) = installed.get(&t) {
                    (f.postscript_name.clone(), Some(f), f.family.clone())
                } else if by_family.contains_key(t.as_str()) && t.len() >= 4 {
                    (format!("family:{t}"), None, t.clone())
                } else {
                    continue;
                };
                let hit = hits.entry(key).or_insert(Hit { font, family, used_by: vec![] });
                if hit.used_by.len() < 10 && !hit.used_by.contains(label) {
                    hit.used_by.push(label.clone());
                }
            }
        }
    }
    progress.finish_phase();
    let specific: BTreeSet<String> = hits.values().filter_map(|h| h.font.map(|f| f.family.clone())).collect();
    let mut out: Vec<FontUse> = hits
        .into_values()
        .filter(|h| h.font.is_some() || !specific.contains(&h.family))
        .map(|h| {
            let file = h.font.or_else(|| by_family.get(h.family.as_str()).and_then(|v| v.first().copied()));
            FontUse {
                name: h.font.map(|f| f.postscript_name.clone()).unwrap_or_else(|| h.family.clone()),
                family: h.family.clone(),
                location: file.map(|f| location_of(f, &loc.home)).unwrap_or(FontLocation::Unknown),
                file_path: file.map(|f| f.path.to_string_lossy().into_owned()),
                used_by: h.used_by,
            }
        })
        .collect();
    out.sort_by(|a, b| (&a.family, &a.name).cmp(&(&b.family, &b.name)));
    Ok(out)
}

/// Outside-file entries for fonts that can be carried over.
pub fn references(fonts: &[FontUse], include: bool) -> Vec<ExternalReference> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for f in fonts.iter().filter(|f| f.location.transferable()) {
        let Some(path) = &f.file_path else { continue };
        if !seen.insert(path.clone()) {
            continue;
        }
        let p = PathBuf::from(path);
        let Some(name) = p.file_name().map(|n| n.to_string_lossy().into_owned()) else { continue };
        if file_kind(&p) != FileKind::File || paths::validate_component(&name).is_err() {
            continue;
        }
        let size = std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
        let mut by = vec![format!("font: {}", f.family)];
        by.extend(f.used_by.iter().take(5).cloned());
        out.push(ExternalReference {
            original_path: path.clone(),
            exists: true,
            is_directory: false,
            size,
            file_count: 1,
            root_tag: ExternalRootTag::Fonts,
            volume_name: None,
            relative_path: name,
            referenced_by: by,
            is_program: false,
            included: include,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_extraction() {
        let mut data = b"{\\rtf1{\\fonttbl\\f0\\fnil\\fcharset0 Montserrat-Bold;}}".to_vec();
        data.push(0);
        data.extend([0x0A, 0x0E]);
        data.extend(b"Helvetica Neue");
        let t = tokens(&data);
        assert!(t.contains("Montserrat-Bold"));
        assert!(t.contains("Helvetica Neue"));
    }
}

#[cfg(test)]
mod system_font_tests {
    use super::*;

    /// Reads whatever real fonts this machine has (skips if none).
    #[test]
    fn reads_real_font_names() {
        let mut found = HashMap::new();
        for dir in ["/usr/share/fonts", "/System/Library/Fonts", "C:\\Windows\\Fonts"] {
            found.extend(fonts_in(Path::new(dir)));
        }
        if found.is_empty() {
            return;
        }
        assert!(found.values().all(|f| !f.family.is_empty() && !f.postscript_name.is_empty()));
    }
}
