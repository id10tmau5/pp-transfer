// =============================================================================
// File        : util.rs
// Project     : Roadie for ProPresenter (https://github.com/id10tmau5/roadie-pp)
// Description : Small shared helpers: UTC timestamps without a date crate,
//               hex, atomic JSON files with size limits, and IDs.
// Author      : Rocky Cooper (id10tmau5)
// Version     : 1.0.0
// Created     : 2026-12-21
// License     : MIT
// =============================================================================

use crate::error::{IoContext, Result, RoadieError};
use serde::{de::DeserializeOwned, Serialize};
use std::fs;
use std::io::Write;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

/// Seconds since 1970 (UTC).
pub fn unix_now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// "2026-12-21T05:30:00Z" for a Unix time.
pub fn rfc3339(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", rem / 3600, (rem % 3600) / 60, rem % 60)
}

/// Current UTC time as RFC 3339.
pub fn now_rfc3339() -> String {
    rfc3339(unix_now())
}

/// "2026-12-21_0530" (UTC) for file names.
pub fn stamp(secs: i64) -> String {
    let s = rfc3339(secs);
    format!("{}_{}{}", &s[0..10], &s[11..13], &s[14..16])
}

/// Lowercase hex of bytes.
pub fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(DIGITS[(b >> 4) as usize] as char);
        out.push(DIGITS[(b & 15) as usize] as char);
    }
    out
}

/// New random ID (UUID v4, uppercase like the Mac's).
pub fn new_id() -> String {
    uuid::Uuid::new_v4().to_string().to_uppercase()
}

/// Reads JSON with a size limit (untrusted files can't exhaust memory).
pub fn load_json<T: DeserializeOwned>(path: &Path, limit: u64) -> Result<T> {
    let meta = fs::metadata(path).ctx("read", path)?;
    if meta.len() > limit {
        return Err(RoadieError::ArchiveInvalid(format!(
            "\"{}\" is unexpectedly large.",
            path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
        )));
    }
    let data = fs::read(path).ctx("read", path)?;
    serde_json::from_slice(&data).map_err(|e| RoadieError::ArchiveInvalid(format!("\"{}\" couldn't be read ({e}).", path.display())))
}

/// Renames a file or folder. On Windows another program (a virus scanner, a
/// cloud app) can hold it open for a moment, so there it's tried again for
/// up to 10 seconds.
pub fn rename(from: &Path, to: &Path) -> std::io::Result<()> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let mut pause = 50;
    loop {
        match fs::rename(from, to) {
            Err(e) if cfg!(windows) && held_open(e.raw_os_error()) && std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(pause));
                pause = (pause * 2).min(1000);
            }
            other => return other,
        }
    }
}

/// Windows: access denied, sharing violation, lock violation.
fn held_open(code: Option<i32>) -> bool {
    matches!(code, Some(5 | 32 | 33))
}

/// Writes JSON atomically: temp file, flush to disk, rename.
pub fn save_json<T: Serialize>(value: &T, path: &Path) -> Result<()> {
    let data = serde_json::to_vec_pretty(value)?;
    write_atomic(path, &data)
}

/// Writes bytes atomically: temp file next to the target, fsync, rename.
pub fn write_atomic(path: &Path, data: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).ctx("create folder", parent)?;
    }
    let tmp = path.with_extension(format!("tmp-{}", new_id()));
    {
        let mut f = fs::File::create(&tmp).ctx("write", &tmp)?;
        f.write_all(data).ctx("write", &tmp)?;
        crate::support::flush_file(&f).ctx("write", &tmp)?;
    }
    rename(&tmp, path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        RoadieError::Io(format!("Couldn't save \"{}\": {e}", path.display()))
    })
}

/// File name safe on macOS and Windows: no path separators, reserved
/// characters or control characters, no names Windows reserves; trimmed;
/// short enough for every drive (they count bytes); never empty.
pub fn sanitized_file_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '-',
            c if c.is_control() => '-',
            c => c,
        })
        .collect();
    let tidy = |n: &str| n.trim().trim_end_matches('.').trim().to_string();
    let mut end = 0;
    for (i, c) in cleaned.trim_start().char_indices().take(120) {
        if i + c.len_utf8() > MAX_NAME_BYTES {
            break;
        }
        end = i + c.len_utf8();
    }
    let short = tidy(&cleaned.trim_start()[..end]);
    if short.is_empty() {
        "Roadie-Export".to_string()
    } else if crate::paths::windows_name_problem(&short).is_some() {
        format!("Roadie-{short}")
    } else {
        short
    }
}

/// Room for an ending and Roadie's temporary names within the usual 255.
const MAX_NAME_BYTES: usize = 180;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates() {
        assert_eq!(rfc3339(0), "1970-01-01T00:00:00Z");
        assert_eq!(rfc3339(1_766_300_000), "2025-12-21T06:53:20Z");
        assert_eq!(rfc3339(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(stamp(1_766_300_000), "2025-12-21_0653");
    }

    #[test]
    fn names() {
        assert_eq!(sanitized_file_name("a/b:c*?"), "a-b-c--");
        assert_eq!(sanitized_file_name("  ..  "), "Roadie-Export");
        assert_eq!(hex(&[0, 255, 16]), "00ff10");
        let korean = sanitized_file_name(&"찬양".repeat(60));
        assert!(korean.len() <= MAX_NAME_BYTES && korean.chars().count() == 60, "{korean}");
        assert_eq!(sanitized_file_name("CON"), "Roadie-CON");
        assert_eq!(sanitized_file_name("Easter 2027"), "Easter 2027");
        assert_eq!(sanitized_file_name(&format!("{}. x", "a".repeat(119))), "a".repeat(119));
    }

    #[test]
    fn only_a_busy_file_is_tried_again() {
        assert!(held_open(Some(32)) && held_open(Some(5)) && !held_open(Some(2)) && !held_open(None));
    }
}
