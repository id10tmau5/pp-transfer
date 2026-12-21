// =============================================================================
// File        : engine.rs
// Project     : Roadie for ProPresenter (https://github.com/id10tmau5/roadie-for-propresenter)
// Description : Shared context for every engine operation: where
//               ProPresenter keeps its files, where Roadie keeps its own
//               state, this computer's settings, and the safety checks that
//               run before anything is written.
// Author      : Rocky Cooper (id10tmau5)
// Version     : 1.0.0
// Created     : 2026-12-21
// License     : MIT
// =============================================================================

use crate::error::{Result, RoadieError};
use crate::guard::{AlwaysCancel, LaunchGuard, LaunchPrompt, TaskKind};
use crate::model::{AppPaths, Locations};
use crate::platform;
use crate::settings::ToolSettings;
use crate::support::{Cancel, RunLog};
use crate::system::{self, SystemSnapshot};
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

/// Tells whether ProPresenter is open (swappable in tests).
pub type RunningCheck = Arc<dyn Fn() -> bool + Send + Sync>;

pub struct Engine {
    pub locations: Locations,
    pub paths: AppPaths,
    pub settings: ToolSettings,
    pub propresenter_running: RunningCheck,
    /// Allow running with admin/root rights (tests only).
    pub allow_root: bool,
    /// Asks what to do if ProPresenter starts during a task (None: don't watch).
    pub launch_prompt: Option<Arc<dyn LaunchPrompt>>,
    snapshot: OnceLock<SystemSnapshot>,
}

impl Engine {
    /// The real engine for this computer, honoring custom folders in Settings.
    pub fn for_this_computer() -> Engine {
        let paths = platform::default_app_paths();
        let settings = ToolSettings::load(&paths);
        let mut locations = platform::default_locations();
        if let Some(d) = settings.custom_docs_folder.as_ref().filter(|d| !d.is_empty()) {
            locations.docs = PathBuf::from(d);
        }
        if let Some(s) = settings.custom_support_folder.as_ref().filter(|s| !s.is_empty()) {
            locations.support = PathBuf::from(s);
        }
        let mut e = Engine::new(locations, paths, settings, Arc::new(platform::propresenter_running));
        e.launch_prompt = Some(Arc::new(AlwaysCancel));
        e
    }

    /// Starts watching for ProPresenter launches during a task.
    pub fn guard(&self, task: TaskKind, cancel: &Cancel, log: &RunLog) -> Option<LaunchGuard> {
        self.launch_prompt.clone().map(|p| LaunchGuard::start(task, cancel.clone(), log.clone(), p))
    }

    pub fn new(locations: Locations, paths: AppPaths, settings: ToolSettings, running: RunningCheck) -> Engine {
        Engine {
            locations,
            paths,
            settings,
            propresenter_running: running,
            allow_root: false,
            launch_prompt: None,
            snapshot: OnceLock::new(),
        }
    }

    /// This computer's identity (gathered once; it shells out to OS tools).
    pub fn snapshot(&self) -> &SystemSnapshot {
        self.snapshot.get_or_init(|| {
            system::snapshot(&self.locations, self.settings.engine.include_hardware_id, self.settings.engine.include_font_inventory)
        })
    }

    /// Use a fixed snapshot (tests, or when the app already has one).
    pub fn set_snapshot(&self, s: SystemSnapshot) {
        let _ = self.snapshot.set(s);
    }

    pub fn log(&self, task: &str) -> RunLog {
        RunLog::start(&self.paths.logs, task)
    }

    /// Checks shared by every task that writes into ProPresenter's folders.
    pub fn preconditions(&self) -> Result<()> {
        if platform::is_root() && !self.allow_root {
            return Err(RoadieError::RunningAsAdmin);
        }
        if (self.propresenter_running)() {
            return Err(RoadieError::ProPresenterRunning);
        }
        self.paths.ensure()
    }
}
