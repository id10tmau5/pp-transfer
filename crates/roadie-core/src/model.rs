// =============================================================================
// File        : model.rs
// Project     : Roadie for ProPresenter (https://github.com/id10tmau5/roadie-pp)
// Description : Core vocabulary: where ProPresenter keeps things (roots),
//               what kind of thing each item is (categories and tiers),
//               validated item keys, and Roadie's own folders. Works the
//               same on macOS and Windows; only the folder locations differ.
// Author      : Rocky Cooper (id10tmau5)
// Version     : 1.0.0
// Created     : 2026-12-21
// License     : MIT
// =============================================================================

use crate::error::{Result, RoadieError};
use crate::paths::{self, validate_relative};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;
use std::path::{Path, PathBuf};

/// Where an item lives on a computer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Root {
    /// ProPresenter's data folder (Documents/ProPresenter).
    Docs,
    /// ProPresenter's application-support / app-data folder.
    Support,
    /// ProPresenter's macOS preference files (Windows keeps its preferences
    /// in the support folder, under `support/Preferences`).
    Prefs,
    /// Files outside ProPresenter's folders that the show uses.
    External,
}

impl Root {
    pub fn as_str(self) -> &'static str {
        match self {
            Root::Docs => "docs",
            Root::Support => "support",
            Root::Prefs => "prefs",
            Root::External => "external",
        }
    }

    pub fn parse(s: &str) -> Option<Root> {
        match s {
            "docs" => Some(Root::Docs),
            "support" => Some(Root::Support),
            "prefs" => Some(Root::Prefs),
            "external" => Some(Root::External),
            _ => None,
        }
    }
}

/// How risky an item is to bring to another computer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Tier {
    /// Show content: safe to share.
    Content,
    /// Screens, looks, stage, audio: tied to this computer's hardware.
    Setup,
    /// App preferences: tied to this computer.
    Preferences,
}

impl Tier {
    pub fn title(self) -> &'static str {
        match self {
            Tier::Content => "Show content",
            Tier::Setup => "Screen & output setup",
            Tier::Preferences => "App preferences",
        }
    }
}

/// What an item is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ItemCategory {
    Themes,
    Libraries,
    Playlists,
    Media,
    Props,
    Macros,
    Messages,
    Timers,
    Organization,
    Calendar,
    Looks,
    Stage,
    Screens,
    Audio,
    Devices,
    Preferences,
    Workspace,
    Presets,
    Thumbnails,
    External,
    Other,
}

impl ItemCategory {
    pub const ALL: [ItemCategory; 21] = [
        ItemCategory::Themes,
        ItemCategory::Libraries,
        ItemCategory::Playlists,
        ItemCategory::Media,
        ItemCategory::Props,
        ItemCategory::Macros,
        ItemCategory::Messages,
        ItemCategory::Timers,
        ItemCategory::Organization,
        ItemCategory::Calendar,
        ItemCategory::Looks,
        ItemCategory::Stage,
        ItemCategory::Screens,
        ItemCategory::Audio,
        ItemCategory::Devices,
        ItemCategory::Preferences,
        ItemCategory::Workspace,
        ItemCategory::Presets,
        ItemCategory::Thumbnails,
        ItemCategory::External,
        ItemCategory::Other,
    ];

    pub fn as_str(self) -> &'static str {
        use ItemCategory::*;
        match self {
            Themes => "themes",
            Libraries => "libraries",
            Playlists => "playlists",
            Media => "media",
            Props => "props",
            Macros => "macros",
            Messages => "messages",
            Timers => "timers",
            Looks => "looks",
            Stage => "stage",
            Screens => "screens",
            Audio => "audio",
            Organization => "organization",
            Calendar => "calendar",
            Devices => "devices",
            Preferences => "preferences",
            Workspace => "workspace",
            Presets => "presets",
            Thumbnails => "thumbnails",
            External => "external",
            Other => "other",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|c| c.as_str() == s)
    }

    pub fn title(self) -> &'static str {
        use ItemCategory::*;
        match self {
            Themes => "Themes (slide templates)",
            Libraries => "Libraries (presentations)",
            Playlists => "Playlists",
            Media => "Media",
            Props => "Props",
            Macros => "Macros",
            Messages => "Messages",
            Timers => "Timers & clocks",
            Looks => "Audience Looks",
            Stage => "Stage layouts",
            Screens => "Screens & outputs",
            Audio => "Audio devices & routing",
            Organization => "Groups, labels & shortcuts",
            Calendar => "Calendar (scheduled cues)",
            Devices => "Connected devices (MIDI, switchers, network)",
            Preferences => "ProPresenter preferences",
            Workspace => "Workspace library (ProPresenter 22 and later)",
            Presets => "Effect & transition presets",
            Thumbnails => "Thumbnail previews (optional)",
            External => "Files outside ProPresenter's folders",
            Other => "Other ProPresenter files",
        }
    }

    pub fn tier(self) -> Tier {
        use ItemCategory::*;
        match self {
            Looks | Stage | Screens | Audio | Devices => Tier::Setup,
            Preferences => Tier::Preferences,
            _ => Tier::Content,
        }
    }

    /// Folders whose children are user content (never split up).
    pub fn is_container(self) -> bool {
        matches!(
            self,
            ItemCategory::Themes
                | ItemCategory::Libraries
                | ItemCategory::Playlists
                | ItemCategory::Media
                | ItemCategory::Workspace
                | ItemCategory::Presets
                | ItemCategory::Thumbnails
        )
    }

    /// Left out unless asked for (Guided and Everything skip it).
    pub fn is_optional(self) -> bool {
        matches!(self, ItemCategory::Thumbnails)
    }

    pub fn summary(self) -> &'static str {
        use ItemCategory::*;
        match self {
            Themes => "Slide templates: fonts, colors, layouts and backgrounds.",
            Libraries => "Songs, sermons, announcements and other presentations.",
            Playlists => "Service orders and playlists.",
            Media => "Videos, images and audio managed by ProPresenter.",
            Props => "Overlays such as logos and lower thirds.",
            Macros => "One-click actions that trigger looks, props, media and more.",
            Messages => "Message templates (for example, nursery calls).",
            Timers => "Countdowns and clocks.",
            Looks => "Which screen shows what (audience Looks).",
            Stage => "Confidence-monitor layouts for the stage.",
            Screens => "Projector, TV, NDI and other output configuration.",
            Audio => "Audio output devices and routing.",
            Organization => "Song section groups (Verse, Chorus...), slide labels, keyboard shortcuts and CCLI license details.",
            Calendar => "Scheduled cues: presentations, macros or messages ProPresenter starts by itself at set times.",
            Devices => "MIDI, video switcher and network devices ProPresenter talks to.",
            Preferences => "ProPresenter's app settings for this computer. Passwords and this computer's identity are never included.",
            Workspace => "ProPresenter 22's library database: presentations, playlists, media and themes, plus the list of workspaces. Cloud workspaces are never included.",
            Presets => "Saved effect and transition presets.",
            Thumbnails => "Preview images ProPresenter makes from your slides and media. Usually fine to leave out: ProPresenter can normally make them again.",
            External => {
                "Media and other files your show uses that live outside ProPresenter's folders (Dropbox, Desktop, Downloads, other drives)."
            }
            Other => "Files Roadie does not recognize.",
        }
    }

    /// What happens on the receiving computer if this is imported.
    pub fn import_implication(self) -> &'static str {
        use ItemCategory::*;
        match self {
            Themes => "Adds or updates templates. Presentations that use a theme with the same name pick up the incoming look.",
            Libraries => "Adds presentations. Same-named presentations are replaced only if you choose Replace or Clear out and replace.",
            Playlists => "Playlists point to presentations and media. Bring those along too, or playlist items can show as missing.",
            Media => "Can be very large. Media stored outside ProPresenter's folders is not included unless you bring outside files too.",
            Props => "Adds or replaces props. Props that reference media need that media on this computer.",
            Macros => "Macros trigger Looks, Props, media and other actions by name. If those don't exist here, the macro does nothing or the wrong thing.",
            Messages => "Adds or replaces message templates.",
            Timers => "Adds or replaces timers and clocks. Running timers reset.",
            Looks => "Looks map content to specific screens. If this computer's screens differ, content can go to the wrong output or nowhere.",
            Stage => "Stage layouts are assigned to stage screens. Different screens can show the wrong layout or nothing.",
            Screens => "Replaces how this computer's outputs are configured. Different hardware can leave outputs black or on the wrong display until reconfigured.",
            Audio => "Points audio at specific devices. Missing devices can mean audio plays on the wrong output or not at all.",
            Organization => "Adds or replaces group names and colors, labels, keyboard shortcuts and CCLI details.",
            Calendar => "Adds the scheduled cues. They run on their own at their times, so check the times suit this location.",
            Devices => "Points ProPresenter at specific MIDI, switcher and network devices. Devices that aren't here show as disconnected until set up.",
            Preferences => "Overwrites this computer's ProPresenter settings, which can include folder locations, network, sync and machine-specific options. This computer keeps its own passwords and identity.",
            Workspace => "Replaces this computer's local workspaces and its list of workspaces with the incoming ones. ProPresenter must be closed. Cloud workspaces here are left alone; sign in to ProPresenter Cloud to get those.",
            Presets => "Adds or replaces effect and transition presets.",
            Thumbnails => "Adds preview images. ProPresenter makes any missing ones by itself, so these only save it some work.",
            External => "Files are placed back in the matching folder for this computer's user (Downloads, Desktop, Videos, a drive with the same name) so ProPresenter can find them, or into a folder you choose that you then add as a ProPresenter Search Path.",
            Other => "Unrecognized files. Usually harmless, but check what they are before replacing anything.",
        }
    }
}

/// A validated "root/relative/path" key. Serializes as that string.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ItemKey {
    pub root: Root,
    /// Forward-slash relative path; empty only for a whole root.
    pub path: String,
}

impl ItemKey {
    pub fn new(root: Root, path: &str) -> Result<Self> {
        validate_relative(path)?;
        Ok(ItemKey { root, path: path.to_string() })
    }

    /// Parses "docs/Libraries/x".
    pub fn parse(s: &str) -> Result<Self> {
        let (root, rest) = s.split_once('/').ok_or_else(|| RoadieError::InvalidPath(s.to_string()))?;
        let root = Root::parse(root).ok_or_else(|| RoadieError::InvalidPath(s.to_string()))?;
        ItemKey::new(root, rest)
    }

    pub fn components(&self) -> Vec<&str> {
        self.path.split('/').collect()
    }

    pub fn name(&self) -> &str {
        self.path.rsplit('/').next().unwrap_or(&self.path)
    }

    pub fn child(&self, name: &str) -> Result<Self> {
        ItemKey::new(self.root, &format!("{}/{}", self.path, name))
    }

    /// True when `other` is this key or below it.
    pub fn contains(&self, other: &ItemKey) -> bool {
        self.root == other.root && (other.path == self.path || other.path.starts_with(&format!("{}/", self.path)))
    }

    /// This key and every key that contains it, innermost first.
    pub fn containing(&self) -> impl Iterator<Item = ItemKey> + '_ {
        let ends = std::iter::once(self.path.len()).chain(self.path.rmatch_indices('/').map(|(i, _)| i));
        ends.map(|end| ItemKey { root: self.root, path: self.path[..end].to_string() })
    }

    /// Removes keys covered by another key in the list; sorts.
    pub fn normalize(keys: &[ItemKey]) -> Vec<ItemKey> {
        let mut sorted: Vec<ItemKey> = keys.to_vec();
        sorted.sort();
        sorted.dedup();
        let mut out: Vec<ItemKey> = Vec::new();
        // A containing key sorts first, so it's already in `kept`.
        let mut kept: std::collections::HashSet<ItemKey> = std::collections::HashSet::new();
        for k in sorted {
            if !k.containing().any(|o| kept.contains(&o)) {
                kept.insert(k.clone());
                out.push(k);
            }
        }
        out
    }
}

impl fmt::Display for ItemKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.root.as_str(), self.path)
    }
}

impl Serialize for ItemKey {
    fn serialize<S: Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_string())
    }
}

impl<'de> Deserialize<'de> for ItemKey {
    fn deserialize<D: Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        ItemKey::parse(&s).map_err(serde::de::Error::custom)
    }
}

/// One choosable thing on a computer or in an archive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogItem {
    pub key: ItemKey,
    pub category: ItemCategory,
    pub bytes: u64,
    pub file_count: u64,
    pub is_directory: bool,
}

/// The operating system a snapshot or archive came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Platform {
    Macos,
    Windows,
    Other,
}

impl Platform {
    pub fn current() -> Platform {
        if cfg!(target_os = "macos") {
            Platform::Macos
        } else if cfg!(windows) {
            Platform::Windows
        } else {
            Platform::Other
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Platform::Macos => "macOS",
            Platform::Windows => "Windows",
            Platform::Other => "another system",
        }
    }
}

/// Where ProPresenter keeps things on this computer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Locations {
    pub platform: Platform,
    pub home: PathBuf,
    pub docs: PathBuf,
    pub support: PathBuf,
    /// Preference files folder; None where prefs aren't supported yet.
    pub prefs: Option<PathBuf>,
}

impl Locations {
    pub const PREFS_PREFIX: &'static str = "com.renewedvision.propresenter";

    /// The folder for a root (External has no single folder).
    pub fn root_dir(&self, root: Root) -> Option<&Path> {
        match root {
            Root::Docs => Some(&self.docs),
            Root::Support => Some(&self.support),
            Root::Prefs => self.prefs.as_deref(),
            Root::External => None,
        }
    }

    /// Path on this computer for a key (not for External keys).
    pub fn path_for(&self, key: &ItemKey) -> Result<PathBuf> {
        let base = self
            .root_dir(key.root)
            .ok_or_else(|| RoadieError::Unsupported(format!("{} items can't be placed directly.", key.root.as_str())))?;
        Ok(paths::join_rel(base, &key.path))
    }

    /// Safe destination for a key (refuses links on the way).
    pub fn safe_path_for(&self, key: &ItemKey, names: &paths::NameCache) -> Result<PathBuf> {
        let base = self
            .root_dir(key.root)
            .ok_or_else(|| RoadieError::Unsupported(format!("{} items can't be placed directly.", key.root.as_str())))?;
        paths::safe_destination_with(base, &key.path, Some(names))
    }

    pub fn is_propresenter_prefs_file(name: &str) -> bool {
        let lower = name.to_ascii_lowercase();
        lower.starts_with(Self::PREFS_PREFIX) && lower.ends_with(".plist")
    }

    /// Folders that must never be used as an export destination.
    pub fn protected(&self) -> Vec<PathBuf> {
        let mut out = vec![self.docs.clone(), self.support.clone()];
        if let Some(p) = &self.prefs {
            out.push(p.clone());
        }
        out
    }
}

/// Roadie's own folders on this computer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppPaths {
    pub root: PathBuf,
    pub logs: PathBuf,
}

impl AppPaths {
    pub fn new(root: PathBuf, logs: PathBuf) -> Self {
        AppPaths { root, logs }
    }
    pub fn restore_points(&self) -> PathBuf {
        self.root.join("RestorePoints")
    }
    pub fn profiles(&self) -> PathBuf {
        self.root.join("Profiles")
    }
    pub fn work(&self) -> PathBuf {
        self.root.join("Work")
    }
    pub fn fleet(&self) -> PathBuf {
        self.root.join("Fleet")
    }
    pub fn screenshots(&self) -> PathBuf {
        self.root.join("Screenshots")
    }
    pub fn lock_file(&self) -> PathBuf {
        self.root.join("roadie.lock")
    }
    pub fn settings_file(&self) -> PathBuf {
        self.root.join("Settings.json")
    }
    pub fn systems_file(&self) -> PathBuf {
        self.root.join("Systems.json")
    }

    /// Creates Roadie's folders if needed.
    pub fn ensure(&self) -> Result<()> {
        for dir in [self.root.clone(), self.logs.clone(), self.restore_points(), self.profiles(), self.work()] {
            std::fs::create_dir_all(&dir).map_err(|e| RoadieError::Io(format!("Couldn't create \"{}\": {e}", dir.display())))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys() {
        let k = ItemKey::parse("docs/Libraries/Default").unwrap();
        assert_eq!(k.root, Root::Docs);
        assert_eq!(k.to_string(), "docs/Libraries/Default");
        assert!(ItemKey::parse("docs/../x").is_err());
        assert!(ItemKey::parse("nope/x").is_err());
        let parent = ItemKey::parse("docs/Libraries").unwrap();
        assert!(parent.contains(&k));
        assert!(!ItemKey::parse("docs/LibrariesX").unwrap().contains(&k));
        let n = ItemKey::normalize(&[k.clone(), parent.clone(), parent.clone()]);
        assert_eq!(n, vec![parent]);
        let json = serde_json::to_string(&k).unwrap();
        assert_eq!(json, "\"docs/Libraries/Default\"");
        let back: ItemKey = serde_json::from_str(&json).unwrap();
        assert_eq!(back, k);
    }

    #[test]
    fn categories() {
        assert_eq!(ItemCategory::Looks.tier(), Tier::Setup);
        assert_eq!(ItemCategory::parse("macros"), Some(ItemCategory::Macros));
        assert!(Locations::is_propresenter_prefs_file("com.renewedvision.ProPresenter7.plist"));
    }
}
