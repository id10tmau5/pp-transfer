// =============================================================================
// File        : error.rs
// Project     : Roadie for ProPresenter (https://github.com/id10tmau5/roadie-pp)
// Description : Every error the engine can return, each with a plain-English
//               message that can be shown to a volunteer as-is.
// Author      : Rocky Cooper (id10tmau5)
// Version     : 1.0.0
// Created     : 2026-12-21
// License     : MIT
// =============================================================================

use std::fmt;

/// Engine errors. Messages are written for people, not programmers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RoadieError {
    InvalidPath(String),
    UnsafePath(String),
    ProPresenterRunning,
    DisclaimerNotAccepted,
    AnotherRunInProgress,
    RunningAsAdmin,
    ArchiveInvalid(String),
    ArchiveTooNew(u32),
    ArchiveTampered,
    ChecksumMismatch(Vec<String>),
    UnexpectedFiles(Vec<String>),
    MissingFiles(Vec<String>),
    ForbiddenFileType(String),
    InsufficientSpace {
        needed: u64,
        available: u64,
    },
    DestinationNotWritable(String),
    DestinationInsideProPresenter,
    FileTooLargeForVolume {
        file: String,
        limit: u64,
    },
    ProcessFailed {
        tool: String,
        status: i32,
        output: String,
    },
    RestorePointInvalid(String),
    ItemMissing(String),
    NothingSelected,
    Cancelled,
    /// Cancelled partway, saying what was already done.
    Stopped(String),
    Io(String),
    RolledBack(String),
    Unsupported(String),
}

pub type Result<T> = std::result::Result<T, RoadieError>;

/// "a, b, c and 3 more" for long lists.
pub fn short_list(items: &[String]) -> String {
    let shown: Vec<&str> = items.iter().take(5).map(|s| s.as_str()).collect();
    let mut out = shown.join(", ");
    if items.len() > 5 {
        out.push_str(&format!(" and {} more", items.len() - 5));
    }
    out
}

/// Human-friendly byte counts (decimal units, like Finder and Explorer).
pub fn bytes(n: u64) -> String {
    const UNITS: [&str; 5] = ["bytes", "KB", "MB", "GB", "TB"];
    if n < 1000 {
        return format!("{n} bytes");
    }
    let mut value = n as f64;
    let mut unit = 0;
    while value >= 1000.0 && unit < UNITS.len() - 1 {
        value /= 1000.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

impl RoadieError {
    /// The same error, saying that everything was put back.
    pub fn after_rollback(self) -> RoadieError {
        match self {
            RoadieError::Cancelled => RoadieError::Stopped("Cancelled. Everything was put back the way it was.".into()),
            e => RoadieError::RolledBack(e.to_string()),
        }
    }
}

impl fmt::Display for RoadieError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        use RoadieError::*;
        match self {
            InvalidPath(p) => write!(f, "The name \"{p}\" can't be used safely."),
            UnsafePath(p) => write!(f, "Refused to touch \"{p}\": it goes through a link or leaves the allowed folder."),
            DisclaimerNotAccepted => {
                write!(f, "Please read and accept the disclaimer first: the app asks the first time it opens, or run `roadie-pp disclaimer --accept`.")
            }
            ProPresenterRunning => write!(f, "Please quit ProPresenter first. Its files can't be copied safely while it's open."),
            AnotherRunInProgress => write!(f, "Another Roadie task is already running on this computer. Wait for it to finish."),
            RunningAsAdmin => write!(f, "Please run Roadie as your normal user, not as root/administrator."),
            ArchiveInvalid(why) => write!(f, "This archive can't be used: {why}"),
            ArchiveTooNew(v) => write!(f, "This archive was made by a newer Roadie (format {v}). Update Roadie to open it."),
            ArchiveTampered => write!(f, "This archive was changed after it was made (its seal doesn't match). It won't be used."),
            ChecksumMismatch(files) => write!(f, "Some files don't match their checksums (damaged or changed): {}", short_list(files)),
            UnexpectedFiles(files) => write!(f, "The archive contains files that aren't in its list: {}", short_list(files)),
            MissingFiles(files) => write!(f, "The archive is missing files: {}", short_list(files)),
            ForbiddenFileType(p) => write!(f, "\"{p}\" is a link or special file, which archives may not contain."),
            InsufficientSpace { needed, available } => {
                write!(f, "Not enough free space: about {} needed, {} available.", bytes(*needed), bytes(*available))
            }
            DestinationNotWritable(p) => write!(f, "Roadie can't write to \"{p}\". Check the drive and its permissions."),
            DestinationInsideProPresenter => write!(f, "Choose a destination outside ProPresenter's own folders."),
            FileTooLargeForVolume { file, limit } => {
                write!(f, "\"{file}\" is larger than this drive's format allows ({}). Use an exFAT, APFS or NTFS drive.", bytes(*limit))
            }
            ProcessFailed { tool, status, output } => {
                write!(f, "{tool} failed (status {status}). {}", output.trim())
            }
            RestorePointInvalid(why) => write!(f, "This restore point can't be used: {why}"),
            ItemMissing(p) => write!(f, "\"{p}\" no longer exists."),
            NothingSelected => write!(f, "Nothing is selected. Choose at least one item."),
            Cancelled => write!(f, "Cancelled."),
            Stopped(why) | Io(why) => write!(f, "{why}"),
            RolledBack(why) => write!(f, "{why} Everything was put back the way it was."),
            Unsupported(why) => write!(f, "{why}"),
        }
    }
}

impl std::error::Error for RoadieError {}

impl From<std::io::Error> for RoadieError {
    fn from(e: std::io::Error) -> Self {
        RoadieError::Io(e.to_string())
    }
}

impl From<serde_json::Error> for RoadieError {
    fn from(e: serde_json::Error) -> Self {
        RoadieError::Io(format!("Couldn't read data: {e}"))
    }
}

/// Adds the path to an I/O error.
pub trait IoContext<T> {
    fn ctx(self, what: &str, path: &std::path::Path) -> Result<T>;
}

impl<T> IoContext<T> for std::io::Result<T> {
    fn ctx(self, what: &str, path: &std::path::Path) -> Result<T> {
        self.map_err(|e| RoadieError::Io(format!("Couldn't {what} \"{}\": {e}", path.display())))
    }
}
