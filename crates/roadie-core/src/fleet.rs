// =============================================================================
// File        : fleet.rs
// Project     : Roadie for ProPresenter (https://github.com/id10tmau5/roadie-for-propresenter)
// Description : "Fleet" view of every computer that runs the show, Mac or
//               Windows. Each saves a small system snapshot (.roadiesystem);
//               loading several side by side shows where they drift apart.
//               Also defines ShowExtras: the fonts used, Bibles, hardware
//               and readiness recorded inside each archive.
// Author      : Rocky Cooper (id10tmau5)
// Version     : 1.0.0
// Created     : 2026-12-21
// License     : MIT
// =============================================================================

use crate::error::{Result, RoadieError};
use crate::fonts::FontUse;
use crate::hardware::HardwareSummary;
use crate::readiness::{ReadinessCheck, ReadinessReport};
use crate::system::SystemSnapshot;
use crate::util;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// Extra facts recorded inside an archive's manifest.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShowExtras {
    pub used_fonts: Option<Vec<FontUse>>,
    pub bibles: Option<Vec<String>>,
    pub hardware: Option<HardwareSummary>,
    pub readiness: Option<ReadinessReport>,
}

/// One computer's state, saved as a .roadiesystem file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FleetSnapshot {
    pub schema_version: u32,
    pub nickname: Option<String>,
    pub system: SystemSnapshot,
    pub hardware: Option<HardwareSummary>,
    pub readiness: Option<ReadinessReport>,
}

impl FleetSnapshot {
    pub const EXTENSION: &'static str = "roadiesystem";
    pub const SCHEMA: u32 = 1;

    pub fn new(
        nickname: Option<String>,
        system: SystemSnapshot,
        hardware: Option<HardwareSummary>,
        readiness: Option<ReadinessReport>,
    ) -> Self {
        FleetSnapshot { schema_version: Self::SCHEMA, nickname, system, hardware, readiness }
    }

    pub fn id(&self) -> String {
        format!("{}@{}", self.system.system_id(), self.system.captured_at)
    }

    pub fn display_name(&self) -> String {
        self.nickname.clone().filter(|n| !n.trim().is_empty()).unwrap_or_else(|| self.system.computer_name.clone())
    }

    pub fn save(&self, folder: &Path) -> Result<PathBuf> {
        let stamp = self.system.captured_at.replace(':', "-");
        let name = util::sanitized_file_name(&format!("{} {stamp}", self.display_name()));
        let path = folder.join(format!("{name}.{}", Self::EXTENSION));
        util::save_json(self, &path)?;
        Ok(path)
    }

    pub fn load(path: &Path) -> Result<FleetSnapshot> {
        let s: FleetSnapshot = util::load_json(path, 8 << 20)?;
        if s.schema_version > Self::SCHEMA {
            return Err(RoadieError::ArchiveInvalid("This system snapshot was made by a newer Roadie.".into()));
        }
        Ok(s)
    }

    pub fn list(folder: &Path) -> Vec<FleetSnapshot> {
        let mut v: Vec<FleetSnapshot> = std::fs::read_dir(folder)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == Self::EXTENSION))
            .filter_map(|e| Self::load(&e.path()).ok())
            .collect();
        v.sort_by_key(|s| s.display_name().to_lowercase());
        v
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DriftRow {
    pub title: String,
    pub values: Vec<String>,
    pub differs: bool,
    /// A difference here can change how the show looks or runs.
    pub important: bool,
}

/// Side-by-side rows, differences first.
pub fn compare(snaps: &[FleetSnapshot]) -> Vec<DriftRow> {
    if snaps.is_empty() {
        return vec![];
    }
    let row = |title: &str, important: bool, f: &dyn Fn(&FleetSnapshot) -> String| {
        let values: Vec<String> = snaps.iter().map(f).collect();
        let distinct: BTreeSet<&String> = values.iter().collect();
        DriftRow { title: title.into(), differs: distinct.len() > 1, important, values }
    };
    let status = |s: &FleetSnapshot, c: ReadinessCheck| match s.readiness.as_ref().and_then(|r| r.item(c)) {
        Some(i) => format!("{}: {}", i.status.title(), i.summary),
        None => "not checked".into(),
    };
    let all_fonts: BTreeSet<String> = snaps.iter().flat_map(|s| s.system.font_families.iter().cloned()).collect();
    let all_bibles: BTreeSet<String> = snaps.iter().flat_map(|s| s.readiness.iter().flat_map(|r| r.bibles.iter().cloned())).collect();
    let mut rows = vec![
        row("ProPresenter", true, &|s| {
            s.system.pro_presenter.as_ref().map(|p| format!("{} (build {})", p.version, p.build)).unwrap_or_else(|| "not installed".into())
        }),
        row("Operating system", true, &|s| format!("{} {} ({})", s.system.os_name, s.system.os_version, s.system.os_build)),
        row("Processor", false, &|s| s.system.architecture.clone()),
        row("Model", false, &|s| s.system.hardware_model.clone()),
        row("Fonts missing vs. the others", true, &|s| {
            if s.system.font_families.is_empty() {
                return "not recorded".into();
            }
            let mine: BTreeSet<String> = s.system.font_families.iter().cloned().collect();
            let missing: Vec<&String> = all_fonts.difference(&mine).collect();
            if missing.is_empty() {
                "none".into()
            } else {
                let shown: Vec<&str> = missing.iter().take(8).map(|s| s.as_str()).collect();
                format!("{}: {}{}", missing.len(), shown.join(", "), if missing.len() > 8 { ", …" } else { "" })
            }
        }),
        row("Bibles missing vs. the others", true, &|s| match &s.readiness {
            None => "not recorded".into(),
            Some(r) => {
                let mine: BTreeSet<String> = r.bibles.iter().cloned().collect();
                let missing: Vec<&String> = all_bibles.difference(&mine).collect();
                if missing.is_empty() {
                    "none".into()
                } else {
                    missing.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ")
                }
            }
        }),
        row("OS auto-updates", true, &|s| status(s, ReadinessCheck::OsUpdates)),
        row("ProPresenter auto-updates", true, &|s| status(s, ReadinessCheck::ProPresenterUpdates)),
        row("Backups", false, &|s| status(s, ReadinessCheck::Backups)),
        row("NDI", false, &|s| status(s, ReadinessCheck::Ndi)),
        row("Displays", true, &|s| match &s.hardware {
            None => "not recorded".into(),
            Some(h) if h.displays.is_empty() => "none".into(),
            Some(h) => h
                .displays
                .iter()
                .map(|d| match &d.resolution {
                    Some(r) => format!("{} {r}", d.name),
                    None => d.name.clone(),
                })
                .collect::<Vec<_>>()
                .join("; "),
        }),
        row("Default audio output", true, &|s| {
            s.hardware
                .as_ref()
                .and_then(|h| h.audio.iter().find(|a| a.is_default_output))
                .map(|a| a.name.clone())
                .unwrap_or_else(|| "not recorded".into())
        }),
    ];
    rows.sort_by_key(|r| (!r.differs, !r.important));
    rows
}

/// Markdown table for notes or tickets.
pub fn markdown(snaps: &[FleetSnapshot]) -> String {
    let rows = compare(snaps);
    let mut lines = vec![
        format!("| | {} |", snaps.iter().map(|s| s.display_name()).collect::<Vec<_>>().join(" | ")),
        format!("|---|{}", "---|".repeat(snaps.len())),
    ];
    for r in rows {
        let cells: Vec<String> = r.values.iter().map(|v| v.replace('|', "/")).collect();
        lines.push(format!("| {}{} | {} |", if r.differs { "⚠︎ " } else { "" }, r.title, cells.join(" | ")));
    }
    lines.join("\n") + "\n"
}
