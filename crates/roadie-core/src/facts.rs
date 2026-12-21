// =============================================================================
// File        : facts.rs
// Project     : Roadie for ProPresenter (https://github.com/id10tmau5/roadie-for-propresenter)
// Description : Gathers the facts recorded with an export (fonts the show
//               uses, Bibles, screens and audio, readiness) and the facts
//               about this computer that an import is compared against.
//               Shared by the app and the command-line tool. Read-only.
// Author      : Rocky Cooper (id10tmau5)
// Version     : 1.0.0
// Created     : 2026-12-21
// License     : MIT
// =============================================================================

use crate::advisories::LocalFacts;
use crate::engine::Engine;
use crate::fleet::ShowExtras;
use crate::fonts;
use crate::hardware;
use crate::readiness::{self, ReadinessChecker, ReadinessReport, SystemSettingsReader};
use crate::settings::ExperimentalFeature;
use crate::support::{Cancel, Progress};
use std::path::PathBuf;

/// Readiness for this computer, following its settings.
pub fn readiness(engine: &Engine, check_license: bool, cloud_folders: Vec<PathBuf>) -> ReadinessReport {
    let mut options = engine.settings.readiness_options(cloud_folders);
    if check_license {
        options.experimental.insert(readiness::ReadinessCheck::License);
    }
    let reader = SystemSettingsReader;
    ReadinessChecker::new(&engine.locations, &reader).run(&options)
}

/// Facts recorded with an export.
pub fn show_extras(engine: &Engine, read_compressed: bool, check_license: bool, progress: &Progress, cancel: &Cancel) -> ShowExtras {
    let expand = read_compressed || engine.settings.is_on(ExperimentalFeature::ReadCompressed);
    let installed = fonts::installed(&engine.locations.home);
    let used = fonts::scan_usage(&engine.locations, &installed, expand, progress, cancel).ok();
    let report = readiness(engine, check_license || engine.settings.is_on(ExperimentalFeature::LicenseCheck), vec![]);
    ShowExtras { used_fonts: used, bibles: Some(report.bibles.clone()), hardware: hardware::capture(), readiness: Some(report) }
}

/// This computer's fonts, Bibles and hardware, for comparing with an archive.
pub fn local(engine: &Engine, archive_folder: Option<PathBuf>) -> LocalFacts {
    LocalFacts {
        font_families: fonts::installed(&engine.locations.home).into_values().map(|f| f.family).collect(),
        bibles: readiness::installed_bibles(&engine.locations),
        hardware: hardware::capture(),
        archive_folder,
    }
}
