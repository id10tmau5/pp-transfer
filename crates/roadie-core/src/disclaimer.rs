// =============================================================================
// File        : disclaimer.rs
// Project     : Roadie for ProPresenter (https://github.com/id10tmau5/roadie-pp)
// Description : The "use at your own risk" disclaimer, in one place so the
//               app, the command line, archives and the docs all say the
//               same thing. It must be accepted once per computer before
//               Roadie changes or writes anything; a new VERSION asks again.
// Author      : Rocky Cooper (id10tmau5)
// Version     : 1.0.0
// Created     : 2026-12-22
// License     : MIT
// =============================================================================

use serde::Serialize;

/// Bump when the wording changes in substance: everyone is asked again.
pub const VERSION: u32 = 1;

pub const TITLE: &str = "Use at your own risk";

/// The full text, one paragraph per entry.
pub const PARAGRAPHS: [&str; 4] = [
    "Roadie for ProPresenter is free, open-source software, provided \"as is\" with no warranty.",
    "It copies, replaces and removes files on the computers you run it on. Roadie checks its work and keeps restore points, but no software is perfect: keep your own, separate backup of every computer before using it.",
    "You're responsible for the computers you use it on and the data on them. The authors and contributors aren't liable for lost data, damaged files or any other problem that results. Full terms: the MIT License.",
    "Roadie isn't made by, affiliated with or endorsed by Renewed Vision. ProPresenter is a registered trademark of Renewed Vision, LLC.",
];

/// The words in the text that link to the license.
pub const LICENSE_LINK_TEXT: &str = "the MIT License";

/// The license itself, built into Roadie so it can be read offline.
pub const LICENSE_TEXT: &str = include_str!("../../../LICENSE");

/// The license online, in the project's repository.
pub const LICENSE_URL: &str = concat!("https://github.com/id10tmau5/roadie-pp", "/blob/main/LICENSE");

/// The checkbox next to Accept.
pub const ACCEPT_LABEL: &str = "I've read this and accept the risk.";

/// The short line along the bottom of screens.
pub const FINE_PRINT: &str = "Provided as is, without warranty. Keep your own backups. Not affiliated with Renewed Vision.";

/// The line beside the final Import, Undo and Repair buttons.
pub const BEFORE_CHANGES: &str =
    "Roadie checks every file and keeps a restore point, but it's provided as is: make sure you have your own backup of this computer.";

/// The whole text as plain lines (command line, PROVENANCE.txt).
pub fn plain_text() -> String {
    let mut s = format!("{}\n\n", TITLE.to_uppercase());
    for p in PARAGRAPHS {
        s.push_str(p);
        s.push_str("\n\n");
    }
    s.push_str(&format!("Read the MIT License: `roadie-pp license`, or {LICENSE_URL}\n\n"));
    s
}

/// Everything the app shows, in one value.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DisclaimerText {
    pub version: u32,
    pub title: &'static str,
    pub paragraphs: [&'static str; 4],
    pub accept_label: &'static str,
    pub fine_print: &'static str,
    pub before_changes: &'static str,
    pub license_link_text: &'static str,
    pub license_text: &'static str,
    pub license_url: &'static str,
    /// When it was accepted on this computer (RFC 3339), if the current version was.
    pub accepted_at: Option<String>,
}

pub fn text(accepted_at: Option<String>) -> DisclaimerText {
    DisclaimerText {
        version: VERSION,
        title: TITLE,
        paragraphs: PARAGRAPHS,
        accept_label: ACCEPT_LABEL,
        fine_print: FINE_PRINT,
        before_changes: BEFORE_CHANGES,
        license_link_text: LICENSE_LINK_TEXT,
        license_text: LICENSE_TEXT,
        license_url: LICENSE_URL,
        accepted_at,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_license_link_points_at_real_text() {
        assert!(PARAGRAPHS.iter().any(|p| p.contains(LICENSE_LINK_TEXT)), "the link words must appear in the text");
        assert!(LICENSE_TEXT.starts_with("MIT License"));
        assert!(LICENSE_URL.starts_with(crate::HOMEPAGE));
    }
}
