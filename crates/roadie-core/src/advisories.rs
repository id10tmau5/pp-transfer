// =============================================================================
// File        : advisories.rs
// Project     : Roadie for ProPresenter (https://github.com/id10tmau5/roadie-pp)
// Description : Plain-language notes, cautions, warnings and blockers shown
//               before anything happens: version differences (any at all),
//               risky categories, missing fonts and Bibles, screen and audio
//               differences, online-only cloud files, unfamiliar sources,
//               program-like files, destination limits, and the special
//               cases of moving between macOS and Windows. Info and caution
//               items can be hidden per computer; warnings and blockers
//               never can.
// Author      : Rocky Cooper (id10tmau5)
// Version     : 1.0.0
// Created     : 2026-12-21
// License     : MIT
// =============================================================================

use crate::archive::Manifest;
use crate::error::{bytes, short_list};
use crate::external::ExternalRootTag;
use crate::fonts::FontUse;
use crate::hardware::{self, HardwareSummary};
use crate::model::{ItemCategory, ItemKey, Platform, Tier};
use crate::paths;
use crate::readiness;
use crate::settings::KnownSystem;
use crate::system::{compare_versions, compare_windows, DestinationInfo, SystemSnapshot, VersionDifference};
use serde::Serialize;
use std::cmp::Ordering;
use std::collections::BTreeSet;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Severity {
    Info,
    Caution,
    Danger,
    Blocker,
}

impl Severity {
    pub fn title(self) -> &'static str {
        match self {
            Self::Info => "Note",
            Self::Caution => "Caution",
            Self::Danger => "Warning",
            Self::Blocker => "Can't continue",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Advisory {
    /// Stable ID for "don't show again on this computer".
    pub id: String,
    pub severity: Severity,
    pub title: String,
    pub detail: String,
    /// Warnings and blockers can never be hidden.
    pub suppressible: bool,
}

impl Advisory {
    pub fn new(id: &str, severity: Severity, title: impl Into<String>, detail: impl Into<String>, suppressible: bool) -> Self {
        Advisory {
            id: id.into(),
            severity,
            title: title.into(),
            detail: detail.into(),
            suppressible: suppressible && severity < Severity::Danger,
        }
    }
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// Hides suppressed notes (never warnings or blockers); most serious first.
pub fn visible(list: &[Advisory], suppressed: &BTreeSet<String>) -> Vec<Advisory> {
    let mut v: Vec<Advisory> = list.iter().filter(|a| !a.suppressible || !suppressed.contains(&a.id)).cloned().collect();
    v.sort_by_key(|a| std::cmp::Reverse(a.severity));
    v
}

pub fn blocker(list: &[Advisory]) -> Option<&Advisory> {
    list.iter().find(|a| a.severity == Severity::Blocker)
}

// MARK: - Versions ---------------------------------------------------------------

/// One side-by-side version line for the review screen.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VersionComparison {
    pub label: String,
    pub source_text: String,
    pub local_text: String,
    pub difference: VersionDifference,
    pub source_is_newer: bool,
}

pub fn version_comparisons(source: &SystemSnapshot, local: &SystemSnapshot) -> Vec<VersionComparison> {
    let mut out = Vec::new();
    let text = |v: &str, b: &str| {
        if v.is_empty() {
            "unknown".to_string()
        } else if b.is_empty() {
            v.to_string()
        } else {
            format!("{v} ({b})")
        }
    };
    let (sv, sb) = source.pro_presenter.as_ref().map(|p| (p.version.as_str(), p.build.as_str())).unwrap_or(("", ""));
    let (lv, lb) = local.pro_presenter.as_ref().map(|p| (p.version.as_str(), p.build.as_str())).unwrap_or(("", ""));
    let (mut d, o) = compare_versions(sv, lv, sb, lb);
    if sv.is_empty() && lv.is_empty() {
        d = VersionDifference::Same; // not installed on either: nothing to compare
    }
    let pp_text = |v: &str, b: &str| if v.is_empty() { "not installed".to_string() } else { text(v, b) };
    out.push(VersionComparison {
        label: "ProPresenter".into(),
        source_text: pp_text(sv, sb),
        local_text: pp_text(lv, lb),
        difference: d,
        source_is_newer: o == Ordering::Greater,
    });
    if source.platform == local.platform {
        let (d, o) = if local.platform == Platform::Windows {
            compare_windows(&source.os_build, &local.os_build)
        } else {
            compare_versions(&source.os_version, &local.os_version, &source.os_build, &local.os_build)
        };
        out.push(VersionComparison {
            label: local.os_name.clone(),
            source_text: text(&source.os_version, &source.os_build),
            local_text: text(&local.os_version, &local.os_build),
            difference: d,
            source_is_newer: o == Ordering::Greater,
        });
    }
    out
}

/// Every version difference is reported, scaled by how far apart.
pub fn versions(source: &SystemSnapshot, local: &SystemSnapshot) -> Vec<Advisory> {
    let mut out = Vec::new();
    for c in version_comparisons(source, local) {
        let pp = c.label == "ProPresenter";
        let base = format!("{}: source computer {}, this computer {}.", c.label, c.source_text, c.local_text);
        let id = format!("version.{}.{:?}", if pp { "pp" } else { "os" }, c.difference).to_lowercase();
        let a = match c.difference {
            VersionDifference::Same => continue,
            VersionDifference::Major => Advisory::new(
                &id,
                if pp { Severity::Danger } else { Severity::Caution },
                format!("{} major versions differ", c.label),
                base + if pp {
                    " Files from a different major version may not open, or may convert one way only. Match versions before the service."
                } else {
                    " Behavior can differ between major operating-system releases."
                },
                !pp,
            ),
            VersionDifference::Minor => {
                let serious = pp && c.source_is_newer;
                Advisory::new(
                    &id,
                    if serious { Severity::Danger } else { Severity::Caution },
                    format!("{} minor versions differ", c.label),
                    base + if serious {
                        " The source is newer: content made there may use features this computer doesn't have. Update this computer first."
                    } else {
                        " Update both computers to the same version when you can."
                    },
                    !serious,
                )
            }
            VersionDifference::Patch => Advisory::new(
                &id,
                Severity::Caution,
                format!("{} patch versions differ", c.label),
                base + " Usually compatible; matching versions removes surprises.",
                true,
            ),
            VersionDifference::Build => Advisory::new(
                &id,
                Severity::Info,
                format!("{} builds or security updates differ", c.label),
                base + " Same version, different build or patch level.",
                true,
            ),
            VersionDifference::Unknown => Advisory::new(
                &id,
                Severity::Caution,
                format!("{} version unknown on one computer", c.label),
                base + " Compatibility can't be confirmed.",
                true,
            ),
        };
        out.push(a);
    }
    out
}

// MARK: - macOS <-> Windows ------------------------------------------------------

/// Notes for moving between operating systems.
pub fn cross_platform(source: Platform, local: Platform, cats: &BTreeSet<ItemCategory>) -> Vec<Advisory> {
    if source == local || source == Platform::Other || local == Platform::Other {
        return vec![];
    }
    let mut out = vec![Advisory::new(
        "crossos.content",
        Severity::Info,
        format!("Moving from {} to {}", source.title(), local.title()),
        "Presentations, libraries, playlists, themes and media generally move between operating systems. Fonts must be installed for this system, and links to outside files are matched by folder (Documents, Movies/Videos, a named drive) rather than by drive letter or user name.",
        true,
    )];
    if cats.contains(&ItemCategory::Preferences) {
        out.push(Advisory::new(
            "crossos.prefs",
            Severity::Blocker,
            "Preferences can't move between macOS and Windows",
            "ProPresenter stores preferences differently on each system. Unselect “Preferences” to continue.",
            false,
        ));
    }
    let setup: Vec<&str> = cats.iter().filter(|c| c.tier() == Tier::Setup).map(|c| c.title()).collect();
    if !setup.is_empty() {
        out.push(Advisory::new(
            "crossos.setup",
            Severity::Danger,
            "Screen, output and device setup is experimental across systems",
            format!(
                "{} were made for {} hardware and drivers. Expect to rebuild them in ProPresenter on this computer; a restore point lets you undo.",
                setup.join(", "),
                source.title()
            ),
            false,
        ));
    }
    out
}

/// Payload names that Windows can't store (reserved names, characters, trailing dots).
pub fn windows_name_problems<'a>(payload_paths: impl IntoIterator<Item = &'a str>) -> Vec<(String, &'static str)> {
    let mut out = Vec::new();
    for p in payload_paths {
        if let Some(why) = p.split('/').find_map(paths::windows_name_problem) {
            out.push((p.to_string(), why));
        }
    }
    out
}

/// Export-side note: files a Windows computer couldn't receive.
pub fn windows_names_on_export(problems: &[(String, &'static str)]) -> Vec<Advisory> {
    if problems.is_empty() {
        return vec![];
    }
    let list: Vec<String> = problems.iter().map(|(p, why)| format!("{p} ({why})")).collect();
    vec![Advisory::new(
        "export.windowsNames",
        Severity::Caution,
        format!("{} can't be stored on Windows", plural(problems.len(), "file name", "file names")),
        format!("Fine for another Mac. If this archive goes to a Windows computer, these are skipped there: {}. Renaming them in ProPresenter avoids that.", short_list(&list)),
        true,
    )]
}

/// Import-side warning: these files have no place here, each with its reason.
pub fn names_on_import(problems: &[(String, String)]) -> Vec<Advisory> {
    if problems.is_empty() {
        return vec![];
    }
    let list: Vec<String> = problems.iter().map(|(p, why)| format!("{p} ({why})")).collect();
    vec![Advisory::new(
        "import.skippedNames",
        Severity::Danger,
        format!("{} will be skipped", plural(problems.len(), "file", "files")),
        format!("They can't be put in place on this computer, so they're left out and listed in the log: {}.", short_list(&list)),
        false,
    )]
}

// MARK: - Categories -------------------------------------------------------------

/// One explanation per risky category present.
pub fn categories(cats: &BTreeSet<ItemCategory>, importing: bool) -> Vec<Advisory> {
    cats.iter()
        .filter(|c| c.tier() != Tier::Content)
        .map(|c| {
            Advisory::new(
                &format!("category.{}.{}", c.as_str(), if importing { "import" } else { "export" }),
                if importing { Severity::Danger } else { Severity::Info },
                format!("{}: {}", c.title(), c.tier().title().to_lowercase()),
                if importing {
                    c.import_implication().to_string()
                } else {
                    format!(
                        "Included in the archive. On the receiving computer it stays OFF unless someone opts in. {}",
                        c.import_implication()
                    )
                },
                !importing,
            )
        })
        .collect()
}

// MARK: - Fonts, Bibles, hardware, cloud -----------------------------------------

/// Whole-inventory comparison (archives without a "fonts used" list).
pub fn fonts(source: &SystemSnapshot, local_families: &BTreeSet<String>) -> Vec<Advisory> {
    if source.font_families.is_empty() || local_families.is_empty() {
        return vec![];
    }
    let missing: Vec<String> = source.font_families.iter().filter(|f| !local_families.contains(*f)).cloned().collect();
    if missing.is_empty() {
        return vec![];
    }
    vec![Advisory::new(
        "fonts.missing",
        Severity::Caution,
        format!(
            "{} on the source computer {} not installed here",
            plural(missing.len(), "font family", "font families"),
            if missing.len() == 1 { "is" } else { "are" }
        ),
        format!(
            "Themes using them fall back to other fonts. Missing: {}. Install them (with a valid license) before the service.",
            short_list(&missing)
        ),
        true,
    )]
}

/// Precise check against the fonts the show uses.
pub fn used_fonts(used: &[FontUse], installed: &BTreeSet<String>, included: &BTreeSet<String>) -> Vec<Advisory> {
    let missing: BTreeSet<&String> = used.iter().map(|u| &u.family).filter(|f| !installed.contains(*f)).collect();
    let coming: Vec<String> = missing.iter().filter(|f| included.contains(**f)).map(|s| s.to_string()).collect();
    let still: Vec<String> = missing.iter().filter(|f| !included.contains(**f)).map(|s| s.to_string()).collect();
    let mut out = Vec::new();
    if !still.is_empty() {
        out.push(Advisory::new(
            "fonts.usedMissing",
            Severity::Caution,
            format!("The show uses {} this computer doesn't have", plural(still.len(), "font family", "font families")),
            format!(
                "Slides using them fall back to another font and may look wrong. Install before the service (with a valid license): {}.",
                still.join(", ")
            ),
            true,
        ));
    }
    if !coming.is_empty() {
        out.push(Advisory::new(
            "fonts.coming",
            Severity::Info,
            format!("{} included in this archive", plural(coming.len(), "missing font family is", "missing font families are")),
            format!(
                "Choose “Fonts used by the show” to install them for this user (undoable). Check the font licenses allow it: {}.",
                coming.join(", ")
            ),
            true,
        ));
    }
    out
}

pub fn bibles(source: Option<&Vec<String>>, local: &[String]) -> Vec<Advisory> {
    let Some(source) = source else { return vec![] };
    let missing: Vec<String> = source.iter().filter(|b| !local.contains(b)).cloned().collect();
    if missing.is_empty() {
        return vec![];
    }
    vec![Advisory::new(
        "bibles.missing",
        Severity::Caution,
        format!(
            "{} from the source computer {} installed here",
            plural(missing.len(), "Bible", "Bibles"),
            if missing.len() == 1 { "isn't" } else { "aren't" }
        ),
        format!(
            "Bibles are licensed per computer and can't be copied. Download {} inside ProPresenter before the service.",
            missing.join(", ")
        ),
        true,
    )]
}

pub fn hardware_differs(source: Option<&HardwareSummary>, local: Option<&HardwareSummary>) -> Vec<Advisory> {
    let (Some(s), Some(l)) = (source, local) else { return vec![] };
    let diffs = hardware::differences(s, l);
    if diffs.is_empty() {
        return vec![];
    }
    vec![Advisory::new(
        "hardware.differs",
        Severity::Info,
        "Screens or audio outputs differ from the source computer",
        format!("{} Check ProPresenter's Screen Configuration and audio routing after importing.", diffs.join(" ")),
        true,
    )]
}

pub fn cloud(folder: &Path) -> Vec<Advisory> {
    let Some(place) = crate::cloud::place_of(folder).filter(|p| !p.virtual_drive) else { return vec![] };
    let provider = &place.name;
    let online_only = readiness::cloud_scan(folder, 20_000).online_only;
    if online_only == 0 {
        return vec![];
    }
    vec![Advisory::new(
        "cloud.onlineOnly",
        Severity::Info,
        format!("{} here {} online-only in {provider}", plural(online_only, "file", "files"), if online_only == 1 { "is" } else { "are" }),
        format!(
            "They download while Roadie reads them, which needs internet and takes longer. Do this before service day: {}",
            crate::cloud::offline_advice(&place.service)
        ),
        true,
    )]
}

/// Facts about this computer gathered once for comparisons.
#[derive(Debug, Clone, Default)]
pub struct LocalFacts {
    pub font_families: BTreeSet<String>,
    pub bibles: Vec<String>,
    pub hardware: Option<HardwareSummary>,
    pub archive_folder: Option<std::path::PathBuf>,
}

/// Everything learned from an archive's extras, compared with this computer.
pub fn show_extras(m: &Manifest, here: &LocalFacts) -> Vec<Advisory> {
    let mut out = Vec::new();
    let extras = m.extras.as_ref();
    match extras.and_then(|x| x.used_fonts.as_ref()) {
        Some(used) => {
            let included: BTreeSet<String> = m
                .external_references
                .iter()
                .flatten()
                .filter(|r| r.root_tag == ExternalRootTag::Fonts && r.included)
                .filter_map(|r| used.iter().find(|u| u.file_path.as_deref() == Some(r.original_path.as_str())).map(|u| u.family.clone()))
                .collect();
            out.extend(used_fonts(used, &here.font_families, &included));
        }
        None => out.extend(fonts(&m.source, &here.font_families)),
    }
    out.extend(bibles(extras.and_then(|x| x.bibles.as_ref()), &here.bibles));
    out.extend(hardware_differs(extras.and_then(|x| x.hardware.as_ref()), here.hardware.as_ref()));
    if let Some(f) = &here.archive_folder {
        out.extend(cloud(f));
    }
    out
}

// MARK: - Source, programs, destination ------------------------------------------

pub fn source(m: &Manifest, local: &SystemSnapshot, known: Option<&KnownSystem>) -> Vec<Advisory> {
    if m.source.system_id() == local.system_id() {
        return vec![Advisory::new(
            "source.sameComputer",
            Severity::Info,
            "This archive came from this computer",
            format!("Importing it restores content captured here on {} (UTC).", m.created_at.replace('T', " ").trim_end_matches('Z')),
            true,
        )];
    }
    if known.is_some_and(|k| k.trusted) {
        return vec![];
    }
    vec![Advisory::new(
        "source.unfamiliar",
        Severity::Info,
        if known.is_none() {
            format!("First archive from “{}”", m.source.computer_name)
        } else {
            format!("“{}” isn't marked as trusted", m.source.computer_name)
        },
        "Check that you expected content from this computer. Mark it trusted under Systems to hide this note.",
        true,
    )]
}

pub fn program_files(paths: &[String]) -> Vec<Advisory> {
    if paths.is_empty() {
        return vec![];
    }
    vec![Advisory::new(
        "files.programs",
        Severity::Danger,
        format!("{} look like programs or scripts", plural(paths.len(), "file", "files")),
        format!(
            "ProPresenter content shouldn't contain programs. They're left out. Only the command-line version can include them (--include-program-files), and they never get permission to run: {}",
            short_list(paths)
        ),
        false,
    )]
}

/// Files that have to come out of the cloud before they can be copied.
pub fn downloads_first(files: usize, total: u64) -> Vec<Advisory> {
    if files == 0 {
        return vec![];
    }
    vec![Advisory::new(
        "export.downloadsFirst",
        Severity::Info,
        format!("{} will be downloaded from the cloud first", plural(files, "file", "files")),
        format!(
            "About {} isn't on this computer yet. That needs internet and room on this computer, and isn't in the time estimate.",
            bytes(total)
        ),
        false,
    )]
}

/// The .zip copy is left out: FAT32 can't hold a file that big.
pub fn no_room_for_zip(total: u64) -> Advisory {
    Advisory::new(
        "destination.zipTooBig",
        Severity::Caution,
        "The .zip copy will be left out",
        format!(
            "This drive is formatted FAT32, which can't hold a file over 4 GB, and the .zip could be about {}. The archive itself fits.",
            bytes(total)
        ),
        false,
    )
}

/// Limits of the place an export is written to. Free space itself is
/// checked by the space preflight, which covers every drive involved.
pub fn destination(info: &DestinationInfo, largest_file: u64) -> Vec<Advisory> {
    let mut out = Vec::new();
    match info.max_file_bytes {
        Some(limit) if largest_file > limit => out.push(Advisory::new(
            "destination.fat32",
            Severity::Blocker,
            "This drive can't hold files over 4 GB",
            format!(
                "The drive is formatted FAT32 and the largest file is {}. Use an exFAT, APFS or NTFS drive, or a cloud folder.",
                bytes(largest_file)
            ),
            false,
        )),
        Some(_) => out.push(Advisory::new(
            "destination.fatNote",
            Severity::Info,
            "FAT32 drive",
            "Works for this export, but can't store files over 4 GB. exFAT is a better choice for ProPresenter media.",
            true,
        )),
        None => {}
    }
    if !info.writable {
        out.push(Advisory::new(
            "destination.readOnly",
            Severity::Blocker,
            "Can't write here",
            if info.blocked_by_privacy {
                format!(
                    "macOS didn't let Roadie into “{}”. Allow it in System Settings ▸ Privacy & Security ▸ Files & Folders, then choose the folder again.",
                    info.shown
                )
            } else {
                format!("“{}” is read-only or not allowed.", info.shown)
            },
            false,
        ));
    }
    if let Some(p) = &info.cloud_provider {
        out.push(Advisory::new(
            "destination.cloud",
            Severity::Info,
            format!("Saving to {p}"),
            "Before importing, wait until its app says everything is up to date, here and on the other computer. Roadie can't see that, or how much room is left in the cloud account. Half-synced files are caught by the checksum check, so nothing incomplete is imported.",
            true,
        ));
    }
    out
}

pub fn dry_run() -> Advisory {
    Advisory::new(
        "mode.dryRun",
        Severity::Info,
        "Dry run",
        "Everything is checked and planned, but nothing is written, moved or changed.",
        false,
    )
}

/// A heads-up (not a warning) when scheduled cues come in: they run by
/// themselves at their times on this computer too.
pub fn calendar_note(incoming: &[&ItemKey]) -> Vec<Advisory> {
    if !incoming.iter().any(|k| crate::scan::category_for(k) == ItemCategory::Calendar) {
        return vec![];
    }
    vec![Advisory::new(
        "import.calendar",
        Severity::Info,
        "Scheduled cues are coming along",
        "The calendar's scheduled presentations, macros and messages will run here at their set times, just like on the main computer. Glance at the times in ProPresenter's calendar to make sure they suit this location.",
        false,
    )]
}

/// Macros can trigger props, messages, timers, Looks and stage layouts.
/// Names the kinds that exist but weren't chosen along with the macros.
pub fn macro_targets(chosen: &BTreeSet<ItemCategory>, available: &BTreeSet<ItemCategory>, importing: bool) -> Vec<Advisory> {
    const TARGETS: [ItemCategory; 6] = [
        ItemCategory::Props,
        ItemCategory::Messages,
        ItemCategory::Timers,
        ItemCategory::Looks,
        ItemCategory::Stage,
        ItemCategory::Organization,
    ];
    let missing: Vec<&str> = TARGETS.iter().filter(|c| available.contains(c) && !chosen.contains(c)).map(|c| c.title()).collect();
    if !chosen.contains(&ItemCategory::Macros) || missing.is_empty() {
        return vec![];
    }
    vec![Advisory::new(
        "macros.targets",
        Severity::Info,
        "Do your macros use anything else?",
        format!(
            "Macros can trigger other parts of the show. {}: {}. If your macros use them, {}.",
            if importing { "In the archive but not chosen" } else { "Not chosen" },
            missing.join(", "),
            if importing {
                "bring them too, unless this computer already has the same ones"
            } else {
                "include them so the macros work the same on the other computer"
            }
        ),
        true,
    )]
}

/// The two ways ProPresenter 22 stores a show locally: classic workspaces
/// (support/UserWorkspaces/<name>/Libraries...) and workspace databases
/// (support/Workspaces/<id>/DocumentStore...). Coming in one way onto a
/// computer that uses the other means ProPresenter may not show it.
pub fn workspace_styles(incoming: &[&ItemKey], here: &crate::model::Locations) -> Vec<Advisory> {
    use crate::scan::{is_cloud_workspace, CLASSIC_WORKSPACES, WORKSPACE_DATABASES};
    let first = |k: &ItemKey, name: &str| k.root == crate::model::Root::Support && k.components()[0].eq_ignore_ascii_case(name);
    let brings_classic = incoming.iter().any(|k| first(k, CLASSIC_WORKSPACES));
    let brings_db = incoming.iter().any(|k| first(k, WORKSPACE_DATABASES));
    let has = |name: &str| {
        let dir = here.support.join(name);
        crate::scan::entries(&dir).iter().any(|n| {
            let p = dir.join(n);
            crate::paths::file_kind(&p) == crate::paths::FileKind::Dir && !is_cloud_workspace(&p)
        })
    };
    let (here_classic, here_db) = (has(CLASSIC_WORKSPACES), has(WORKSPACE_DATABASES));
    let mut v = Vec::new();
    if brings_classic && here_db && !here_classic {
        v.push(Advisory::new(
            "import.workspaceStyle",
            Severity::Danger,
            "This computer stores its show differently",
            "The archive holds a classic ProPresenter workspace (UserWorkspaces), but this computer keeps its show in ProPresenter's newer workspace database. ProPresenter may not show what you import. Try it with a test first, and use Undo if it doesn't appear.",
            false,
        ));
    }
    if brings_db && here_classic && !here_db {
        v.push(Advisory::new(
            "import.workspaceStyle",
            Severity::Danger,
            "This computer stores its show differently",
            "The archive holds ProPresenter's newer workspace database, but this computer keeps its show in a classic workspace (UserWorkspaces). ProPresenter may not show what you import, or may switch to it. Try it with a test first, and use Undo if anything looks wrong.",
            false,
        ));
    }
    if brings_db {
        v.push(Advisory::new(
            "import.workspaceList",
            Severity::Caution,
            "The workspace list is replaced",
            "Importing the workspace library replaces this computer's list of local workspaces with the incoming one. This computer's own local workspaces move into the restore point, and Undo brings them back. Cloud workspaces here are left alone.",
            false,
        ));
    }
    v
}

#[cfg(test)]
mod tests {
    #[test]
    fn macros_get_a_reminder_only_when_something_is_missing() {
        use super::macro_targets;
        use crate::model::ItemCategory::{Libraries, Macros, Props, Timers};
        let set = |c: &[crate::model::ItemCategory]| c.iter().copied().collect::<std::collections::BTreeSet<_>>();
        let have = set(&[Macros, Props, Timers, Libraries]);
        let a = macro_targets(&set(&[Macros, Props]), &have, false);
        assert!(a.len() == 1 && a[0].detail.contains(Timers.title()) && !a[0].detail.contains(Libraries.title()));
        assert!(macro_targets(&set(&[Macros, Props, Timers]), &have, false).is_empty());
        assert!(macro_targets(&set(&[Libraries]), &have, true).is_empty());
    }

    use super::*;

    #[test]
    fn suppression_and_cross_os() {
        let list = vec![Advisory::new("a", Severity::Info, "a", "", true), Advisory::new("b", Severity::Danger, "b", "", true)];
        assert!(!list[1].suppressible);
        let v = visible(&list, &["a".into(), "b".into()].into());
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].id, "b");
        let cats: BTreeSet<ItemCategory> = [ItemCategory::Preferences, ItemCategory::Themes].into();
        let x = cross_platform(Platform::Macos, Platform::Windows, &cats);
        assert!(blocker(&x).is_some());
        assert!(cross_platform(Platform::Macos, Platform::Macos, &cats).is_empty());
        let w = windows_name_problems(["docs/Themes/ok.pro", "docs/Themes/aux.pro", "docs/Media/a:b.mov"]);
        assert_eq!(w.len(), 2);
    }
}
