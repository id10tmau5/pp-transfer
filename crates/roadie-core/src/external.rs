// =============================================================================
// File        : external.rs
// Project     : Roadie for ProPresenter (https://github.com/id10tmau5/roadie-pp)
// Description : Files a show uses from OUTSIDE ProPresenter's folders
//               (Dropbox, Desktop, Downloads, Videos, other drives). Finds
//               them by scanning ProPresenter's files for links, documents
//               every one (even missing ones), packs the chosen ones, and
//               on import puts them back in the matching standard folder
//               of the receiving computer - which may be the other OS:
//               "Movies" on a Mac becomes "Videos" on Windows, and drives
//               are matched by name/label, never by drive letter.
// Author      : Rocky Cooper (id10tmau5)
// Version     : 1.0.0
// Created     : 2026-12-21
// License     : MIT
// =============================================================================

use crate::decoders;
use crate::error::{Result, RoadieError};
use crate::model::{ItemKey, Locations, Platform, Root};
use crate::paths::{self, file_kind, FileKind};
use crate::platform;
use crate::scan;
use crate::support::{Cancel, Phase, Progress};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

/// Which standard place an outside file lives in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ExternalRootTag {
    Home,
    Documents,
    Downloads,
    Music,
    Pictures,
    /// Movies (macOS) / Videos (Windows).
    Movies,
    Desktop,
    AppSupport,
    Shared,
    /// Another drive or volume, matched by name/label.
    Volume,
    /// Somewhere else on the startup/system disk (never placed back there).
    Boot,
    /// Font files the show uses (experimental transfer).
    Fonts,
}

impl ExternalRootTag {
    pub const ALL: [ExternalRootTag; 12] = [
        Self::Home,
        Self::Documents,
        Self::Downloads,
        Self::Music,
        Self::Pictures,
        Self::Movies,
        Self::Desktop,
        Self::AppSupport,
        Self::Shared,
        Self::Volume,
        Self::Boot,
        Self::Fonts,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Home => "home",
            Self::Documents => "documents",
            Self::Downloads => "downloads",
            Self::Music => "music",
            Self::Pictures => "pictures",
            Self::Movies => "movies",
            Self::Desktop => "desktop",
            Self::AppSupport => "appSupport",
            Self::Shared => "shared",
            Self::Volume => "volume",
            Self::Boot => "boot",
            Self::Fonts => "fonts",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|t| t.as_str() == s)
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Home => "Home folder",
            Self::Documents => "Documents",
            Self::Downloads => "Downloads",
            Self::Music => "Music",
            Self::Pictures => "Pictures",
            Self::Movies => "Movies / Videos",
            Self::Desktop => "Desktop",
            Self::AppSupport => "Application data",
            Self::Shared => "Shared / Public folder",
            Self::Volume => "Another drive",
            Self::Boot => "Elsewhere on the startup disk",
            Self::Fonts => "Fonts used by the show",
        }
    }
}

/// This computer's folder for a tag. Windows uses Known Folders (which may
/// be redirected to any drive); macOS uses the fixed folders under `home`.
pub fn tag_folder(tag: ExternalRootTag, home: &Path) -> Option<PathBuf> {
    // Known Folders describe the signed-in user; a different `home` (tests,
    // another profile) falls back to the standard names below it.
    let known = Platform::current() == Platform::Windows && dirs::home_dir().as_deref() == Some(home);
    let win = Platform::current() == Platform::Windows;
    let pick = |k: Option<PathBuf>, name: &str| if known { k.or_else(|| Some(home.join(name))) } else { Some(home.join(name)) };
    match tag {
        ExternalRootTag::Home => Some(home.to_path_buf()),
        ExternalRootTag::Documents => pick(dirs::document_dir(), "Documents"),
        ExternalRootTag::Downloads => pick(dirs::download_dir(), "Downloads"),
        ExternalRootTag::Music => pick(dirs::audio_dir(), "Music"),
        ExternalRootTag::Pictures => pick(dirs::picture_dir(), "Pictures"),
        ExternalRootTag::Movies => pick(dirs::video_dir(), if win { "Videos" } else { "Movies" }),
        ExternalRootTag::Desktop => pick(dirs::desktop_dir(), "Desktop"),
        ExternalRootTag::AppSupport => {
            if win {
                pick(dirs::config_dir(), "AppData/Roaming")
            } else {
                Some(home.join("Library/Application Support"))
            }
        }
        ExternalRootTag::Shared => {
            if win {
                dirs::public_dir()
            } else {
                Some(PathBuf::from("/Users/Shared"))
            }
        }
        ExternalRootTag::Fonts => Some(platform::user_font_dir(home)),
        ExternalRootTag::Volume | ExternalRootTag::Boot => None,
    }
}

/// One outside file or folder the show refers to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExternalReference {
    pub original_path: String,
    pub exists: bool,
    pub is_directory: bool,
    pub size: u64,
    pub file_count: u64,
    pub root_tag: ExternalRootTag,
    pub volume_name: Option<String>,
    /// Forward-slash path below the tag folder (or volume root).
    pub relative_path: String,
    /// ProPresenter files that use it (first 20).
    pub referenced_by: Vec<String>,
    pub is_program: bool,
    pub included: bool,
    /// How much of it is only in the cloud, and downloads when it's copied.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub online_only_files: u64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub online_only_bytes: u64,
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

impl ExternalReference {
    /// "<tag>/<rel>" or "volume/<name>/<rel>".
    pub fn key_path(&self) -> String {
        match (&self.root_tag, &self.volume_name) {
            (ExternalRootTag::Volume, Some(v)) => format!("volume/{v}/{}", self.relative_path),
            (tag, _) => format!("{}/{}", tag.as_str(), self.relative_path),
        }
    }

    pub fn key(&self) -> Option<ItemKey> {
        ItemKey::new(Root::External, &self.key_path()).ok()
    }

    /// "external/<tag>" or "external/volume/<name>": placement is chosen per group.
    pub fn group_key(&self) -> String {
        group_key_for(&self.key_path())
    }

    pub fn location_title(&self) -> String {
        match (&self.root_tag, &self.volume_name) {
            (ExternalRootTag::Volume, Some(v)) => format!("Drive \"{v}\""),
            (t, _) => t.title().to_string(),
        }
    }
}

/// Group for an external key path ("movies/a/b" -> "external/movies").
pub fn group_key_for(key_path: &str) -> String {
    let parts: Vec<&str> = key_path.split('/').collect();
    if parts.first() == Some(&"volume") && parts.len() > 1 {
        format!("external/volume/{}", parts[1])
    } else {
        format!("external/{}", parts.first().copied().unwrap_or(""))
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExternalScanResult {
    pub references: Vec<ExternalReference>,
    pub scanned_files: u64,
}

impl ExternalScanResult {
    pub fn found(&self) -> Vec<&ExternalReference> {
        self.references.iter().filter(|r| r.exists).collect()
    }
    pub fn missing(&self) -> Vec<&ExternalReference> {
        self.references.iter().filter(|r| !r.exists).collect()
    }
}

/// Extensions never scanned for links (media, fonts, archives).
pub const SKIP_EXTENSIONS: [&str; 36] = [
    "mov", "mp4", "m4v", "avi", "mkv", "mpg", "mpeg", "webm", "mxf", "wmv", "mp3", "m4a", "wav", "aif", "aiff", "aac", "flac", "ogg",
    "jpg", "jpeg", "png", "gif", "tif", "tiff", "heic", "bmp", "psd", "webp", "ttf", "otf", "ttc", "dfont", "woff", "woff2", "zip", "pdf",
];

pub fn skip_extension(path: &Path) -> bool {
    let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    SKIP_EXTENSIONS.contains(&ext.as_str())
}

/// Finds outside files referenced by ProPresenter's files.
pub struct ReferenceScanner<'a> {
    pub locations: &'a Locations,
    pub home: PathBuf,
    /// Experimental: also look inside gzip, zip and LevelDB files.
    pub expand_compressed: bool,
    /// Each link is looked up once per scan (the same link appears in many
    /// files, and on Windows an offline network drive can stall a lookup).
    resolved: std::cell::RefCell<HashMap<String, Option<String>>>,
}

impl<'a> ReferenceScanner<'a> {
    pub fn new(locations: &'a Locations) -> Self {
        ReferenceScanner { locations, home: locations.home.clone(), expand_compressed: false, resolved: Default::default() }
    }

    /// Scans; every reference is documented (missing ones too).
    pub fn scan(&self, progress: &Progress, cancel: &Cancel) -> Result<ExternalScanResult> {
        let mut files: Vec<(PathBuf, String)> = Vec::new();
        for (root, f) in scan::show_files(self.locations) {
            if in_media_folder(&f.relative) || f.size > decoders::MAX_INPUT as u64 {
                continue;
            }
            let ext = f.path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
            if skip_extension(&f.path) && !(self.expand_compressed && ext == "zip") {
                continue;
            }
            files.push((f.path, format!("{}/{}", root.as_str(), f.relative)));
        }
        progress.begin(Phase::Scanning, files.len() as u64, 0);
        let mut referenced_by: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (path, label) in &files {
            cancel.check()?;
            progress.advance(1, label);
            for buf in decoders::buffers(path, self.expand_compressed) {
                for cand in candidates(&buf) {
                    let cached = self.resolved.borrow().get(&cand).cloned();
                    let resolved = cached.unwrap_or_else(|| {
                        let r = self.resolve(&cand);
                        self.resolved.borrow_mut().insert(cand.clone(), r.clone());
                        r
                    });
                    if let Some(resolved) = resolved {
                        let list = referenced_by.entry(resolved).or_default();
                        // Twenty are enough to show, but every kind of item
                        // that uses the file is listed at least once.
                        let kind = |l: &str| ItemKey::parse(l).map(|k| crate::scan::category_for(&k)).ok();
                        if !list.contains(label) && (list.len() < 20 || !list.iter().any(|l| kind(l) == kind(label))) {
                            list.push(label.clone());
                        }
                    }
                }
            }
        }
        progress.finish_phase();
        let mut refs: Vec<ExternalReference> = referenced_by
            .into_iter()
            .map(|(p, by)| {
                cancel.check()?;
                Ok(self.classify(&p, by, cancel))
            })
            .collect::<Result<Vec<_>>>()?
            .into_iter()
            .flatten()
            .collect();
        refs.sort_by_key(|r| r.key_path());
        Ok(ExternalScanResult { references: refs, scanned_files: files.len() as u64 })
    }

    /// Normalizes a candidate to an absolute path on this computer, or
    /// None when it's inside ProPresenter/Roadie or a system location.
    /// Missing files are kept (documented as missing).
    fn resolve(&self, candidate: &str) -> Option<String> {
        let mut c = candidate.to_string();
        let mut tries = 0;
        loop {
            let path = PathBuf::from(&c);
            if path.exists() || tries >= 3 || c.len() < 4 {
                break;
            }
            c.pop();
            tries += 1;
        }
        if !PathBuf::from(&c).exists() {
            c = candidate.to_string();
        }
        let path = PathBuf::from(&c);
        if !path.is_absolute() {
            return None;
        }
        for own in self.locations.protected() {
            if paths::is_inside(&path, &own) {
                return None;
            }
        }
        let under_home = paths::is_inside(&path, &self.home);
        if !under_home && platform::system_prefixes().iter().any(|s| !s.as_os_str().is_empty() && paths::is_inside(&path, s)) {
            return None;
        }
        Some(c)
    }

    /// Tag + relative path for an absolute path on this computer.
    pub fn classify(&self, path_str: &str, referenced_by: Vec<String>, cancel: &Cancel) -> Option<ExternalReference> {
        let path = PathBuf::from(path_str);
        let kind = file_kind(&path);
        let exists = matches!(kind, FileKind::File | FileKind::Dir);
        let is_directory = kind == FileKind::Dir;
        let (tag, volume, rel) = self.tag_for(&path)?;
        if rel.is_empty() || paths::validate_relative(&rel).is_err() {
            return None;
        }
        let w = if exists { scan::walk(&path) } else { scan::Walk::default() };
        // Only the name of a file that's still in the cloud: opening it
        // would download it, before anyone chose anything.
        let is_program = w.files.iter().take_while(|_| !cancel.is_cancelled()).any(|f| {
            if f.online_only {
                crate::validate::named_like_program(&f.path)
            } else {
                crate::validate::looks_like_program(&f.path)
            }
        });
        let online = || w.files.iter().filter(|f| f.online_only);
        let (size, count) = (w.total_bytes(), w.files.len() as u64);
        Some(ExternalReference {
            original_path: path_str.to_string(),
            exists,
            is_directory,
            size,
            file_count: count,
            root_tag: tag,
            volume_name: volume,
            relative_path: rel,
            referenced_by,
            is_program,
            included: false,
            online_only_files: online().count() as u64,
            online_only_bytes: online().map(|f| f.size).sum(),
        })
    }

    fn tag_for(&self, path: &Path) -> Option<(ExternalRootTag, Option<String>, String)> {
        // Known folders first: on Windows they may live on any drive
        // letter (Documents on D:, say), and that must still read as
        // "Documents", not as a separate drive.
        let mut candidates: Vec<(ExternalRootTag, PathBuf)> = [
            ExternalRootTag::Documents,
            ExternalRootTag::Downloads,
            ExternalRootTag::Music,
            ExternalRootTag::Pictures,
            ExternalRootTag::Movies,
            ExternalRootTag::Desktop,
            ExternalRootTag::AppSupport,
            ExternalRootTag::Shared,
            ExternalRootTag::Home,
        ]
        .iter()
        .filter_map(|t| tag_folder(*t, &self.home).map(|p| (*t, p)))
        .collect();
        candidates.sort_by_key(|(_, p)| std::cmp::Reverse(p.components().count()));
        for (tag, base) in candidates {
            if paths::is_inside(path, &base) && path != base {
                let rel = paths::relative_path(path, &base).or_else(|| {
                    // Case differs (macOS/Windows file systems): rebuild by count.
                    let n = base.components().count();
                    let parts: Vec<String> = path.components().skip(n).map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
                    Some(parts.join("/"))
                })?;
                return Some((tag, None, rel));
            }
        }
        // A network share is recorded like another drive, named
        // "<share> on <server>" (archive paths can't hold backslashes).
        if let Some(unc) = platform::unc_share(&path.to_string_lossy()) {
            let mut sp = unc.trim_start_matches('\\').split('\\');
            let (server, share) = (sp.next()?, sp.next()?);
            let name = format!("{share} on {server}");
            let rest = path.to_string_lossy()[unc.len()..].trim_start_matches(['\\', '/']).replace('\\', "/");
            if paths::validate_component(&name).is_err() || rest.is_empty() {
                return None;
            }
            return Some((ExternalRootTag::Volume, Some(name), rest));
        }
        if let Some((name, root)) = platform::volume_of(path) {
            let rel = paths::relative_path(path, &root)?;
            if paths::validate_component(&name).is_err() {
                return None;
            }
            return Some((ExternalRootTag::Volume, Some(name), rel));
        }
        let parts: Vec<String> = path
            .components()
            .filter_map(|c| match c {
                std::path::Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
                _ => None,
            })
            .collect();
        Some((ExternalRootTag::Boot, None, parts.join("/")))
    }
}

/// A file in a media folder (top-level `Media`, or a workspace's own
/// `Media`): media holds no links to other files, so scans skip it.
pub fn in_media_folder(relative: &str) -> bool {
    let p: Vec<&str> = relative.split('/').collect();
    let ws = |c: &str| c.eq_ignore_ascii_case(scan::WORKSPACE_DATABASES) || c.eq_ignore_ascii_case(scan::CLASSIC_WORKSPACES);
    (p.len() > 1 && p[0].eq_ignore_ascii_case("Media")) || (p.len() > 3 && ws(p[0]) && p[2].eq_ignore_ascii_case("Media"))
}

/// Percent-decodes a URL path.
fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        // Bytes, not string slices: a '%' next to damaged text must never
        // split a character (that would panic).
        if b[i] == b'%' && i + 2 < b.len() && b[i + 1].is_ascii_hexdigit() && b[i + 2].is_ascii_hexdigit() {
            let hex = |c: u8| (c as char).to_digit(16).unwrap_or(0) as u8;
            out.push(hex(b[i + 1]) * 16 + hex(b[i + 2]));
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Turns a file URL into a local path for this OS.
pub fn file_url_to_path(url: &str) -> Option<String> {
    let rest = url.strip_prefix("file://")?;
    let rest = rest.strip_prefix("localhost").unwrap_or(rest);
    let decoded = percent_decode(rest);
    // A network share: file://server/share/x or file:////server/share/x.
    if Platform::current() == Platform::Windows {
        let host = if let Some(r) = decoded.strip_prefix("//") {
            Some(r)
        } else if !decoded.starts_with('/') {
            Some(decoded.as_str())
        } else {
            None
        };
        if let Some(h) = host.filter(|h| h.contains('/') && !h.starts_with('/')) {
            return Some(format!(r"\\{}", h.replace('/', "\\")));
        }
    }
    if !decoded.starts_with('/') {
        return None;
    }
    let b = decoded.as_bytes();
    // file:///C:/x -> C:\x
    if b.len() >= 3 && b[1].is_ascii_alphabetic() && b[2] == b':' {
        return Some(decoded[1..].replace('/', "\\"));
    }
    Some(decoded)
}

/// A link for an absolute path of this OS (for tests).
#[cfg(test)]
fn path_to_file_url(path: &str) -> String {
    let mut out = String::from("file://");
    let normalized = path.replace('\\', "/");
    if !normalized.starts_with('/') {
        out.push('/');
    }
    for ch in normalized.chars() {
        match ch {
            'A'..='Z' | 'a'..='z' | '0'..='9' | '/' | '-' | '_' | '.' | '~' | ':' => out.push(ch),
            c => {
                let mut buf = [0u8; 4];
                for byte in c.encode_utf8(&mut buf).bytes() {
                    out.push_str(&format!("%{byte:02X}"));
                }
            }
        }
    }
    out
}

/// Candidate paths in a buffer: file:// URLs plus raw absolute paths.
pub fn candidates(data: &[u8]) -> Vec<String> {
    fn stop(b: u8) -> bool {
        b < 0x20 || b == b'"' || b == b'<' || b == b'>' || b == 0x7F
    }
    let mut out = Vec::new();
    let n = data.len();
    let mut i = 0;
    while i < n {
        let rest = &data[i..];
        let url = rest.starts_with(b"file://");
        let raw_unix = rest.starts_with(b"/Users/") || rest.starts_with(b"/Volumes/");
        let raw_win = rest.len() > 3
            && rest[0].is_ascii_alphabetic()
            && rest[1] == b':'
            && rest[2] == b'\\'
            && (i == 0 || stop(data[i - 1]) || data[i - 1] == b' ');
        // \\server\share\... (network share)
        let raw_unc = rest.len() > 4
            && rest[0] == b'\\'
            && rest[1] == b'\\'
            && rest[2].is_ascii_alphanumeric()
            && (i == 0 || stop(data[i - 1]) || data[i - 1] == b' ');
        if url || raw_unix || raw_win || raw_unc {
            let mut j = i;
            while j < n && !stop(data[j]) && j - i < 2048 {
                j += 1;
            }
            let s = String::from_utf8_lossy(&data[i..j]).into_owned();
            if url {
                if let Some(p) = file_url_to_path(&s) {
                    out.push(p);
                }
            } else {
                out.push(s);
            }
            i = j;
        } else {
            i += 1;
        }
    }
    out.sort();
    out.dedup();
    out
}

// MARK: - Placement on import ------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ExternalPlacement {
    /// The matching standard folder for this computer's user.
    SameLocation,
    /// Under a folder the user picks (structure kept).
    ChosenFolder,
    Skip,
}

#[derive(Debug, Clone)]
pub struct ExternalOptions {
    /// Placement per group key ("external/movies").
    pub placements: HashMap<String, ExternalPlacement>,
    pub chosen_folder: Option<PathBuf>,
    pub home: PathBuf,
}

impl ExternalOptions {
    pub fn new(home: PathBuf) -> Self {
        ExternalOptions { placements: HashMap::new(), chosen_folder: None, home }
    }
}

/// Where outside files land on this computer.
pub struct ExternalMapper<'a> {
    pub options: &'a ExternalOptions,
    pub names: paths::NameCache,
}

/// The network share a "Songs on NAS" group name stands for, unless a
/// connected drive really has that name (checked first; that never contacts
/// a share).
fn share_named(name: &str) -> Option<PathBuf> {
    platform::network_share(name).filter(|_| platform::find_volume(name).is_none())
}

/// A place where the system starts things by itself, keeps programs, or
/// hides files, judged by the folder names on the way (any drive).
pub fn is_autorun_place(folders: &[&str]) -> bool {
    const NAMES: [&str; 9] = [
        "LaunchAgents",
        "LaunchDaemons",
        "StartupItems",
        "Start Menu",
        "Startup",
        "ProgramData",
        "AppData",
        "$Recycle.Bin",
        "System Volume Information",
    ];
    const AT_TOP: [&str; 4] = ["Windows", "Program Files", "Program Files (x86)", "System"];
    let is = |c: &str, list: &[&str]| list.iter().any(|n| c.eq_ignore_ascii_case(n));
    folders.iter().any(|c| c.starts_with('.') || is(c, &NAMES))
        || folders.first().is_some_and(|c| is(c, &AT_TOP))
        // Someone's home folder on that drive. (Other folders called
        // "Library" are fine: media drives have them.)
        || folders.windows(3).any(|w| w[0].eq_ignore_ascii_case("Users") && w[2].eq_ignore_ascii_case("Library"))
}

/// This user's own folder, which may be a link to a bigger drive. The
/// archive has no say in that, so it's followed. (Links below it aren't.)
fn own_folder(base: PathBuf) -> PathBuf {
    if !cfg!(windows) && file_kind(&base) == FileKind::Link && base.is_dir() {
        return paths::real_path(&base);
    }
    base
}

impl<'a> ExternalMapper<'a> {
    pub fn new(options: &'a ExternalOptions) -> Self {
        ExternalMapper { options, names: Default::default() }
    }

    /// True for a group from a network share, which is only contacted once
    /// someone chooses "same place" for it.
    pub fn is_network_group(group_key: &str) -> bool {
        group_key.strip_prefix("external/volume/").is_some_and(|n| share_named(n).is_some())
    }

    /// True when "same place" works for this group here. Reads only; never
    /// contacts a network share that wasn't chosen.
    pub fn same_location_allowed(&self, group_key: &str) -> bool {
        let probe = format!("{}/x", group_key.trim_start_matches("external/"));
        let probe = if probe.starts_with("appSupport/") { "appSupport/RenewedVision/x".to_string() } else { probe };
        self.same_location_base(&probe).is_some()
    }

    /// (base folder, number of key components the base consumes).
    fn same_location_base(&self, key_path: &str) -> Option<(PathBuf, usize)> {
        let comps: Vec<&str> = key_path.split('/').collect();
        let tag = ExternalRootTag::parse(comps.first()?)?;
        match tag {
            ExternalRootTag::Boot => None,
            ExternalRootTag::Volume => {
                let name = *comps.get(1)?;
                let base = match share_named(name) {
                    Some(share) => {
                        let group = format!("external/volume/{name}");
                        let chosen = self.options.placements.get(&group) == Some(&ExternalPlacement::SameLocation);
                        if !chosen || !share.is_dir() {
                            return None;
                        }
                        share
                    }
                    None => platform::find_volume(name)?,
                };
                if is_autorun_place(&comps[2..comps.len().max(3) - 1]) {
                    return None;
                }
                Some((base, 2))
            }
            ExternalRootTag::AppSupport => {
                // Only ProPresenter's own vendor folder, never the rest.
                if comps.get(1) != Some(&"RenewedVision") {
                    return None;
                }
                Some((tag_folder(tag, &self.options.home)?, 1))
            }
            ExternalRootTag::Fonts => {
                if comps.len() != 2 {
                    return None;
                }
                Some((tag_folder(tag, &self.options.home)?, 1))
            }
            _ => {
                let base = own_folder(tag_folder(tag, &self.options.home)?);
                // Never into a hidden folder (at any depth), and never into a
                // home folder's ~/Library or AppData, where startup items,
                // settings and programs live.
                let rest = &comps[1..];
                let folders = &rest[..rest.len().saturating_sub(1)];
                if folders.iter().any(|c| c.starts_with('.')) || is_autorun_place(folders) {
                    return None;
                }
                if tag == ExternalRootTag::Home
                    && rest
                        .first()
                        .is_some_and(|c| c.starts_with('.') || c.eq_ignore_ascii_case("Library") || c.eq_ignore_ascii_case("AppData"))
                {
                    return None;
                }
                Some((base, 1))
            }
        }
    }

    /// Destination for one external payload path.
    pub fn destination(&self, key: &ItemKey, placement: ExternalPlacement) -> Result<PathBuf> {
        if key.root != Root::External {
            return Err(RoadieError::InvalidPath(key.to_string()));
        }
        match placement {
            ExternalPlacement::Skip => Err(RoadieError::Unsupported("This group is set to Skip.".into())),
            ExternalPlacement::SameLocation => {
                let (base, used) = self.same_location_base(&key.path).ok_or_else(|| {
                    RoadieError::Unsupported(format!(
                        "\"{}\" can't go back to the same place on this computer. Choose a folder instead.",
                        key.path
                    ))
                })?;
                let rest: Vec<&str> = key.path.split('/').skip(used).collect();
                paths::safe_destination_with(&base, &rest.join("/"), Some(&self.names))
            }
            ExternalPlacement::ChosenFolder => {
                let base = self.options.chosen_folder.as_ref().ok_or_else(|| RoadieError::Unsupported("Choose a folder first.".into()))?;
                paths::safe_destination_with(&own_folder(base.clone()), &key.path, Some(&self.names))
            }
        }
    }

    /// Folder a whole group lands in for a placement (None = not possible here).
    pub fn base_folder(&self, group_key: &str, placement: ExternalPlacement) -> Option<PathBuf> {
        let tail = group_key.trim_start_matches("external/");
        match placement {
            ExternalPlacement::Skip => None,
            ExternalPlacement::ChosenFolder => self.options.chosen_folder.as_ref().map(|b| paths::join_rel(&own_folder(b.clone()), tail)),
            ExternalPlacement::SameLocation => {
                if !self.same_location_allowed(group_key) {
                    return None;
                }
                let probe = if tail.starts_with("appSupport") { "appSupport/RenewedVision/x".to_string() } else { format!("{tail}/x") };
                let (base, _) = self.same_location_base(&probe)?;
                Some(base)
            }
        }
    }

    /// Placement for a group (default: same place when possible).
    pub fn placement_for(&self, group_key: &str) -> ExternalPlacement {
        match self.options.placements.get(group_key) {
            Some(p) => *p,
            None if self.same_location_allowed(group_key) => ExternalPlacement::SameLocation,
            None if self.options.chosen_folder.is_some() => ExternalPlacement::ChosenFolder,
            None => ExternalPlacement::Skip,
        }
    }
}

/// "external/volume/Drive" as people know it: "Drive “Drive”", "Movies / Videos".
pub fn group_title(group_key: &str) -> String {
    let parts: Vec<&str> = group_key.trim_start_matches("external/").split('/').collect();
    match parts.as_slice() {
        ["volume", name, ..] => format!("Drive “{name}”"),
        [tag, ..] => ExternalRootTag::parse(tag).map(|t| t.title().to_string()).unwrap_or_else(|| tag.to_string()),
        _ => group_key.to_string(),
    }
}

/// EXTERNAL-FILES.txt for an archive.
pub fn report(refs: &[ExternalReference]) -> String {
    let mut lines = vec![
        "ROADIE FOR PROPRESENTER - FILES OUTSIDE PROPRESENTER'S FOLDERS".to_string(),
        "=".repeat(62),
        String::new(),
        "These are files the show links to that live outside ProPresenter's own folders.".to_string(),
        String::new(),
    ];
    for (title, filter) in [("INCLUDED IN THIS ARCHIVE", 0u8), ("FOUND BUT NOT INCLUDED", 1), ("ALREADY MISSING ON THE SOURCE COMPUTER", 2)]
    {
        let group: Vec<&ExternalReference> = refs
            .iter()
            .filter(|r| match filter {
                0 => r.included,
                1 => r.exists && !r.included,
                _ => !r.exists,
            })
            .collect();
        lines.push(format!("{title} ({})", group.len()));
        lines.push("-".repeat(40));
        if group.is_empty() {
            lines.push("(none)".into());
        }
        for r in group {
            lines.push(format!("- {}", crate::cloud::shown(Path::new(&r.original_path))));
            lines.push(format!("    place: {} / {}", r.location_title(), r.relative_path));
            if !r.referenced_by.is_empty() {
                lines.push(format!("    used by: {}", r.referenced_by.join(", ")));
            }
        }
        lines.push(String::new());
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_folders_are_recognized_at_every_workspace_level() {
        assert!(in_media_folder("Media/Assets/a.mov"));
        assert!(in_media_folder("UserWorkspaces/ProPresenter/Media/Assets/a.mts"));
        assert!(in_media_folder("Workspaces/1744/Media/Assets/a.pptx"));
        assert!(!in_media_folder("UserWorkspaces/ProPresenter/Libraries/Media/Song.pro"), "a library folder named Media is still read");
        assert!(!in_media_folder("Libraries/Song.pro"));
    }

    #[test]
    fn network_share_paths_are_found() {
        let data = b"\x00\\\\NAS\\Shows\\Loops\\a.mov\x00 C:\\Users\\x\\b.mov\x00";
        let c = candidates(data);
        assert!(c.iter().any(|p| p == r"\\NAS\Shows\Loops\a.mov"), "{c:?}");
        if Platform::current() == Platform::Windows {
            assert_eq!(file_url_to_path("file://NAS/Shows/a%20b.mov").as_deref(), Some(r"\\NAS\Shows\a b.mov"));
            assert_eq!(file_url_to_path("file:////NAS/Shows/a.mov").as_deref(), Some(r"\\NAS\Shows\a.mov"));
        } else {
            assert_eq!(file_url_to_path("file://NAS/Shows/a.mov"), None);
        }
    }

    #[cfg(windows)]
    #[test]
    fn network_share_links_are_recorded_like_another_drive() {
        let loc = crate::platform::default_locations();
        let r = ReferenceScanner::new(&loc).classify(r"\\NAS\Shows\Loops\a.mov", vec![], &Cancel::new()).expect("classified");
        assert_eq!(r.root_tag, ExternalRootTag::Volume);
        assert_eq!(r.volume_name.as_deref(), Some("Shows on NAS"));
        assert_eq!(r.relative_path, "Loops/a.mov");
    }

    #[test]
    fn damaged_link_text_never_panics() {
        let noisy = String::from_utf8_lossy(b"file:///Users/x/%a\xff.mov").into_owned();
        let _ = percent_decode(&noisy);
        assert_eq!(percent_decode("My%20Loop.mov"), "My Loop.mov");
        assert_eq!(percent_decode("100%"), "100%");
        assert_eq!(percent_decode("%e2%82%ac"), "\u{20ac}");
        let _ = file_url_to_path(&noisy);
    }

    #[test]
    fn urls_and_candidates() {
        assert_eq!(file_url_to_path("file:///Users/a/My%20Movie.mov").unwrap(), "/Users/a/My Movie.mov");
        assert_eq!(file_url_to_path("file:///C:/Users/a/x.mp4").unwrap(), "C:\\Users\\a\\x.mp4");
        assert_eq!(path_to_file_url("/Users/a/My Movie.mov"), "file:///Users/a/My%20Movie.mov");
        assert_eq!(path_to_file_url("C:\\Users\\a\\x.mp4"), "file:///C:/Users/a/x.mp4");
        let data = b"\x0a\x30file:///Users/a/bg%20one.png\x22\x00 junk /Volumes/Show/loop.mov\x01 D:\\Media\\x.mp4\x00";
        let c = candidates(data);
        assert!(c.contains(&"/Users/a/bg one.png".to_string()));
        assert!(c.contains(&"/Volumes/Show/loop.mov".to_string()));
        assert!(c.contains(&"D:\\Media\\x.mp4".to_string()));
        assert_eq!(group_key_for("volume/Show Drive/a/b"), "external/volume/Show Drive");
        assert_eq!(group_key_for("movies/a"), "external/movies");
    }
}
