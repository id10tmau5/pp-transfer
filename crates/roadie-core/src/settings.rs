// =============================================================================
// File        : settings.rs
// Project     : Roadie for ProPresenter (https://github.com/id10tmau5/roadie-pp)
// Description : Per-computer settings (hidden notes, experimental toggles,
//               skipped readiness checks), transfer modes and conflict
//               policies, saved profiles (.roadieprofile) and remembered
//               systems (favorite / trusted / role). Every field has a
//               default, so newer or older settings files always load.
// Author      : Rocky Cooper (id10tmau5)
// Version     : 1.0.0
// Created     : 2026-12-21
// License     : MIT
// =============================================================================

use crate::error::{Result, RoadieError};
use crate::external::ExternalPlacement;
use crate::model::{AppPaths, ItemCategory, ItemKey};
use crate::readiness::{ReadinessCheck, ReadinessOptions};
use crate::system::SystemSnapshot;
use crate::util;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

fn yes() -> bool {
    true
}

/// Engine behavior.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct EngineSettings {
    /// Re-read every written file and compare checksums.
    pub verify_after_write: bool,
    /// Record the machine ID in provenance.
    pub include_hardware_id: bool,
    /// Record installed font families (for missing-font warnings).
    pub include_font_inventory: bool,
}

impl Default for EngineSettings {
    fn default() -> Self {
        EngineSettings { verify_after_write: true, include_hardware_id: true, include_font_inventory: true }
    }
}

/// Opt-in features that work in testing but haven't been proven on many
/// real-world shows yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ExperimentalFeature {
    UpdateLinks,
    ReadCompressed,
    FontTransfer,
    LicenseCheck,
    ScreenConfigCapture,
}

impl ExperimentalFeature {
    pub const ALL: [ExperimentalFeature; 5] =
        [Self::UpdateLinks, Self::ReadCompressed, Self::FontTransfer, Self::LicenseCheck, Self::ScreenConfigCapture];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::UpdateLinks => "updateLinks",
            Self::ReadCompressed => "readCompressed",
            Self::FontTransfer => "fontTransfer",
            Self::LicenseCheck => "licenseCheck",
            Self::ScreenConfigCapture => "screenConfigCapture",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::UpdateLinks => "Update links to moved files",
            Self::ReadCompressed => "Look inside compressed files",
            Self::FontTransfer => "Bring font files along",
            Self::LicenseCheck => "ProPresenter license check",
            Self::ScreenConfigCapture => "Screen Configuration screenshot",
        }
    }

    pub fn summary(self) -> &'static str {
        match self {
            Self::UpdateLinks => "When outside files land in a new place on this computer, update the links inside ProPresenter files to match. Each changed file is saved first, so Undo restores it. ProPresenter's workspace database is never edited.",
            Self::ReadCompressed => "Scans also read inside gzip, zip and LevelDB (workspace database) files, so links and fonts stored there aren't missed. Read-only.",
            Self::FontTransfer => "Exports can include the font files the show uses (fonts someone installed, never the operating system's own). Imports install them for this user only, and Undo removes them. Check your font licenses first.",
            Self::LicenseCheck => "Readiness looks for signs that ProPresenter is licensed on this computer. A best guess only.",
            Self::ScreenConfigCapture => "Adds a button to take a screenshot of ProPresenter's Screen Configuration window before changes. The OS may ask for screen-recording permission the first time.",
        }
    }
}

/// Settings for this computer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ToolSettings {
    pub schema_version: u32,
    pub engine: EngineSettings,
    pub suppressed_advisories: BTreeSet<String>,
    pub default_export_folder: Option<String>,
    pub custom_docs_folder: Option<String>,
    pub custom_support_folder: Option<String>,
    pub experimental: BTreeMap<String, bool>,
    pub skipped_checks: BTreeSet<String>,
    #[serde(default = "yes")]
    pub rehearsal_reminder: bool,
    /// Which disclaimer version was accepted on this computer, and when.
    pub disclaimer_version: u32,
    pub disclaimer_accepted_at: Option<String>,
}

impl Default for ToolSettings {
    fn default() -> Self {
        ToolSettings {
            schema_version: 1,
            engine: EngineSettings::default(),
            suppressed_advisories: BTreeSet::new(),
            default_export_folder: None,
            custom_docs_folder: None,
            custom_support_folder: None,
            experimental: BTreeMap::new(),
            skipped_checks: BTreeSet::new(),
            rehearsal_reminder: true,
            disclaimer_version: 0,
            disclaimer_accepted_at: None,
        }
    }
}

impl ToolSettings {
    pub fn load(paths: &AppPaths) -> ToolSettings {
        util::load_json(&paths.settings_file(), 4 << 20).unwrap_or_default()
    }

    pub fn save(&self, paths: &AppPaths) -> Result<()> {
        util::save_json(self, &paths.settings_file())
    }

    /// True once the current disclaimer has been accepted on this computer.
    pub fn disclaimer_accepted(&self) -> bool {
        self.disclaimer_version >= crate::disclaimer::VERSION && self.disclaimer_accepted_at.is_some()
    }

    /// Records acceptance of the current disclaimer.
    pub fn accept_disclaimer(&mut self) {
        self.disclaimer_version = crate::disclaimer::VERSION;
        self.disclaimer_accepted_at = Some(util::now_rfc3339());
    }

    pub fn is_on(&self, f: ExperimentalFeature) -> bool {
        self.experimental.get(f.as_str()).copied().unwrap_or(false)
    }

    pub fn set(&mut self, f: ExperimentalFeature, on: bool) {
        self.experimental.insert(f.as_str().to_string(), on);
    }

    pub fn is_skipped(&self, c: ReadinessCheck) -> bool {
        self.skipped_checks.contains(c.as_str())
    }

    #[cfg(test)]
    fn set_skipped(&mut self, c: ReadinessCheck, skipped: bool) {
        if skipped {
            self.skipped_checks.insert(c.as_str().to_string());
        } else {
            self.skipped_checks.remove(c.as_str());
        }
    }

    pub fn readiness_options(&self, cloud_folders: Vec<crate::cloud::CloudPlace>) -> ReadinessOptions {
        ReadinessOptions {
            skipped: ReadinessCheck::ALL.iter().copied().filter(|c| self.is_skipped(*c)).collect(),
            experimental: if self.is_on(ExperimentalFeature::LicenseCheck) { [ReadinessCheck::License].into() } else { BTreeSet::new() },
            cloud_folders,
        }
    }
}

/// How the user chooses what moves.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TransferMode {
    Basic,
    Advanced,
    Everything,
}

impl TransferMode {
    pub fn title(self) -> &'static str {
        match self {
            Self::Basic => "Guided (recommended)",
            Self::Advanced => "Advanced",
            Self::Everything => "Everything",
        }
    }
}

/// What to do with files that already exist on the receiving computer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ConflictPolicy {
    /// Replace changed files; identical and local-only files stay.
    Replace,
    /// Only add what's missing.
    KeepExisting,
    /// Result is an exact copy of the source (old files go to the restore point).
    ClearAndReplace,
    Skip,
}

impl ConflictPolicy {
    pub fn title(self) -> &'static str {
        match self {
            Self::Replace => "Replace changed files",
            Self::KeepExisting => "Keep this computer's files",
            Self::ClearAndReplace => "Clear out and replace",
            Self::Skip => "Skip",
        }
    }

    pub fn explanation(self) -> &'static str {
        match self {
            Self::Replace => "Files that differ are replaced with the incoming ones. Identical files and files that only exist here stay. Replaced files are saved in the restore point.",
            Self::KeepExisting => "Only files this computer doesn't have are added. Nothing here is changed.",
            Self::ClearAndReplace => "The folder ends up exactly like the source's. Files that only exist here are moved into the restore point (not deleted).",
            Self::Skip => "Nothing from this item is imported.",
        }
    }
}

// MARK: - Profiles ---------------------------------------------------------------

/// A saved export setup. When `categories` is set, the selection is rebuilt
/// from them at run time (works across shows); otherwise `selection` is used.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ExportProfile {
    pub mode: Option<TransferMode>,
    pub selection: Vec<ItemKey>,
    pub categories: Option<Vec<ItemCategory>>,
    pub destination: Option<String>,
    pub also_zip: bool,
    pub notes: Option<String>,
    pub include_external: bool,
    /// The outside files picked by hand (None: all of them).
    pub outside_files: Option<Vec<String>>,
    /// Experimental: the show's fonts too.
    pub include_fonts: bool,
}

/// A saved import setup, by category so it works with any archive.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ImportProfile {
    pub mode: Option<TransferMode>,
    pub categories: Vec<ItemCategory>,
    pub include_setup: bool,
    pub include_preferences: bool,
    pub default_policy: Option<ConflictPolicy>,
    pub policies_by_category: BTreeMap<String, ConflictPolicy>,
    pub extra_backup_folder: Option<String>,
    pub include_external: bool,
    pub external_placements: BTreeMap<String, ExternalPlacement>,
    pub external_folder: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ProfileKind {
    Export,
    Import,
    Pair,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Profile {
    pub schema_version: u32,
    pub id: String,
    pub name: String,
    pub kind: ProfileKind,
    pub created_at: String,
    pub created_on: String,
    #[serde(default)]
    pub export: Option<ExportProfile>,
    #[serde(default)]
    pub import: Option<ImportProfile>,
}

impl Profile {
    pub const EXTENSION: &'static str = "roadieprofile";

    pub fn new(name: &str, export: Option<ExportProfile>, import: Option<ImportProfile>, created_on: &str) -> Self {
        let kind = match (&export, &import) {
            (Some(_), Some(_)) => ProfileKind::Pair,
            (Some(_), None) => ProfileKind::Export,
            _ => ProfileKind::Import,
        };
        Profile {
            schema_version: 1,
            id: util::new_id(),
            name: name.trim().to_string(),
            kind,
            created_at: util::now_rfc3339(),
            created_on: created_on.to_string(),
            export,
            import,
        }
    }
}

pub struct ProfileStore {
    pub folder: PathBuf,
}

impl ProfileStore {
    pub fn new(paths: &AppPaths) -> Self {
        ProfileStore { folder: paths.profiles() }
    }

    pub fn path_for(&self, p: &Profile) -> PathBuf {
        // The id comes from a file or the app: never trust its length or
        // characters when building a file name from it.
        let short: String = p.id.chars().filter(char::is_ascii_alphanumeric).take(8).collect();
        let short = if short.is_empty() { "profile".to_string() } else { short };
        self.folder.join(format!("{}-{}.{}", util::sanitized_file_name(&p.name), short, Profile::EXTENSION))
    }

    pub fn list(&self) -> Vec<Profile> {
        let mut v: Vec<Profile> = std::fs::read_dir(&self.folder)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == Profile::EXTENSION))
            .filter_map(|e| Self::load(&e.path()).ok())
            .collect();
        v.sort_by_key(|p| p.name.to_lowercase());
        v
    }

    pub fn save(&self, p: &Profile) -> Result<PathBuf> {
        let path = self.path_for(p);
        util::save_json(p, &path)?;
        Ok(path)
    }

    /// Saves a copy elsewhere (Dropbox, USB) for use on other computers.
    pub fn export_copy(&self, p: &Profile, folder: &Path) -> Result<PathBuf> {
        let path = folder.join(format!("{}.{}", util::sanitized_file_name(&p.name), Profile::EXTENSION));
        util::save_json(p, &path)?;
        Ok(path)
    }

    pub fn delete(&self, p: &Profile) -> Result<()> {
        std::fs::remove_file(self.path_for(p)).map_err(RoadieError::from)
    }

    /// Loads and validates (untrusted file: every key is re-validated by serde).
    pub fn load(path: &Path) -> Result<Profile> {
        let p: Profile = util::load_json(path, 2 << 20)?;
        if p.schema_version > 1 {
            return Err(RoadieError::ArchiveInvalid("This profile was made by a newer Roadie.".into()));
        }
        Ok(p)
    }

    /// Imports a profile file from another computer under a new ID.
    pub fn import_copy(&self, path: &Path) -> Result<Profile> {
        let mut p = Self::load(path)?;
        p.id = util::new_id();
        self.save(&p)?;
        Ok(p)
    }
}

// MARK: - Remembered systems -----------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SystemRole {
    Main,
    Secondary,
    Portable,
    Backup,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct KnownSystem {
    pub id: String,
    pub nickname: String,
    pub role: SystemRole,
    pub favorite: bool,
    /// Only hides the "unfamiliar source" note; never skips a safety check.
    pub trusted: bool,
    pub same_setup_as_this: bool,
    pub notes: String,
    pub last_seen: String,
    pub snapshot: Option<SystemSnapshot>,
    pub is_this_computer: bool,
}

impl Default for KnownSystem {
    fn default() -> Self {
        KnownSystem {
            id: String::new(),
            nickname: String::new(),
            role: SystemRole::Other,
            favorite: false,
            trusted: false,
            same_setup_as_this: false,
            notes: String::new(),
            last_seen: String::new(),
            snapshot: None,
            is_this_computer: false,
        }
    }
}

pub struct SystemsStore {
    pub file: PathBuf,
}

impl SystemsStore {
    pub fn new(paths: &AppPaths) -> Self {
        SystemsStore { file: paths.systems_file() }
    }

    pub fn list(&self) -> Vec<KnownSystem> {
        util::load_json(&self.file, 8 << 20).unwrap_or_default()
    }

    pub fn save_all(&self, systems: &[KnownSystem]) -> Result<()> {
        util::save_json(&systems, &self.file)
    }

    pub fn find(&self, id: &str) -> Option<KnownSystem> {
        self.list().into_iter().find(|s| s.id == id)
    }

    /// Records that a computer was seen (as source or as this computer).
    pub fn record_seen(&self, snapshot: &SystemSnapshot, is_this: bool) -> Result<KnownSystem> {
        let mut all = self.list();
        let id = snapshot.system_id();
        let entry = match all.iter_mut().find(|s| s.id == id) {
            Some(e) => e,
            None => {
                all.push(KnownSystem { id: id.clone(), nickname: snapshot.computer_name.clone(), ..Default::default() });
                all.last_mut().expect("just pushed")
            }
        };
        entry.last_seen = util::now_rfc3339();
        entry.snapshot = Some(snapshot.clone());
        entry.is_this_computer |= is_this;
        let out = entry.clone();
        self.save_all(&all)?;
        Ok(out)
    }

    pub fn update(&self, system: &KnownSystem) -> Result<()> {
        let mut all = self.list();
        match all.iter_mut().find(|s| s.id == system.id) {
            Some(e) => *e = system.clone(),
            None => all.push(system.clone()),
        }
        self.save_all(&all)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_and_new_settings_load() {
        let s: ToolSettings = serde_json::from_str(r#"{"suppressedAdvisories":["x"]}"#).unwrap();
        assert!(s.rehearsal_reminder);
        assert!(s.engine.verify_after_write);
        assert!(!s.is_on(ExperimentalFeature::UpdateLinks));
        let future: ToolSettings = serde_json::from_str(r#"{"someFutureField":1,"rehearsalReminder":false}"#).unwrap();
        assert!(!future.rehearsal_reminder);
        let mut t = ToolSettings::default();
        t.set(ExperimentalFeature::LicenseCheck, true);
        t.set_skipped(ReadinessCheck::Backups, true);
        let o = t.readiness_options(vec![]);
        assert!(o.skipped.contains(&ReadinessCheck::Backups));
        assert!(o.experimental.contains(&ReadinessCheck::License));
    }
}
