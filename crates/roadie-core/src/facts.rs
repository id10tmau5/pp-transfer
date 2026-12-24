// =============================================================================
// File        : facts.rs
// Project     : Roadie for ProPresenter (https://github.com/id10tmau5/roadie-pp)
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
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Readiness for this computer, following its settings.
pub fn readiness(engine: &Engine, check_license: bool) -> ReadinessReport {
    let own = engine.settings.default_export_folder.iter().map(PathBuf::from);
    let own = own.filter_map(|p| Some(crate::cloud::CloudPlace { root: p.clone(), ..crate::cloud::place_of(&p)? }));
    let cloud_folders = crate::cloud::places(&engine.locations.home).into_iter().chain(own).collect();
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
    let report = readiness(engine, check_license || engine.settings.is_on(ExperimentalFeature::LicenseCheck));
    ShowExtras { used_fonts: used, bibles: Some(report.bibles.clone()), hardware: hardware::capture(), readiness: Some(report) }
}

/// This computer's fonts, Bibles and hardware, for comparing with an archive.
/// Fonts and hardware are slow to ask for, so the answer is kept for a
/// minute (opening an archive and planning its import both need it).
pub fn local(engine: &Engine, archive_folder: Option<PathBuf>) -> LocalFacts {
    static KEPT: Mutex<Option<(Instant, PathBuf, LocalFacts)>> = Mutex::new(None);
    let mut kept = KEPT.lock().unwrap_or_else(|p| p.into_inner());
    if let Some((at, home, facts)) = kept.as_ref() {
        if at.elapsed() < Duration::from_secs(60) && *home == engine.locations.home {
            return LocalFacts { bibles: readiness::installed_bibles(&engine.locations), archive_folder, ..facts.clone() };
        }
    }
    let facts = LocalFacts {
        font_families: fonts::installed(&engine.locations.home).into_values().map(|f| f.family).collect(),
        bibles: readiness::installed_bibles(&engine.locations),
        hardware: hardware::capture(),
        archive_folder,
    };
    *kept = Some((Instant::now(), engine.locations.home.clone(), facts.clone()));
    facts
}
