// =============================================================================
// File        : lib.rs
// Project     : Roadie for ProPresenter (https://github.com/id10tmau5/roadie-pp)
// Description : The shared engine behind the Roadie app and the roadie-pp
//               command-line tool. Moves ProPresenter shows between
//               computers (macOS and Windows) with verified archives,
//               restore points and one-click undo.
// Author      : Rocky Cooper (id10tmau5)
// Version     : 1.0.0
// Created     : 2026-12-21
// License     : MIT
// =============================================================================

#![forbid(unsafe_op_in_unsafe_fn)]

pub mod advisories;
pub mod archive;
pub mod cloud;
pub mod decoders;
pub mod disclaimer;
pub mod engine;
pub mod error;
pub mod export;
pub mod external;
pub mod facts;
pub mod fleet;
pub mod fonts;
pub mod guard;
pub mod hardware;
pub mod import;
pub mod layout;
pub mod model;
pub mod paths;
pub mod platform;
pub mod prefs;
pub mod readiness;
pub mod recovery;
pub mod relink;
pub mod repair;
pub mod restore;
pub mod scan;
pub mod settings;
pub mod space;
pub mod speed;
pub mod support;
pub mod system;
pub mod ui;
pub mod unfinished;
pub mod util;
pub mod validate;

pub use error::{Result, RoadieError};

/// Product name and version.
pub const NAME: &str = "Roadie for ProPresenter";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const HOMEPAGE: &str = "https://github.com/id10tmau5/roadie-pp";
