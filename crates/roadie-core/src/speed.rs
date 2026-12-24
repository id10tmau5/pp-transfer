// =============================================================================
// File        : speed.rs
// Project     : Roadie for ProPresenter (https://github.com/id10tmau5/roadie-pp)
// Description : Time estimates. A task's length depends almost entirely on
//               how many bytes move and how fast the drives involved are.
//               The first time a drive is used, a quick test (about 64 MB,
//               a few seconds) measures it; after every real run, the
//               speeds actually achieved are remembered per drive, so later
//               estimates come from history. Estimates are given as a range
//               and as a per-step plan that drives live "time left".
// Author      : Rocky Cooper (id10tmau5)
// Version     : 1.0.0
// Created     : 2026-12-21
// License     : MIT
// =============================================================================

use crate::model::AppPaths;
use crate::paths::{file_kind, FileKind};
use crate::scan;
use crate::support::{self, Phase, PhaseStat};
use crate::util;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::Path;
use std::time::Instant;

const TEST_BYTES: usize = 64 << 20;
const MB: f64 = 1_000_000.0;

/// Remembered speeds for one drive (bytes per second).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DriveSpeed {
    pub read: Option<f64>,
    pub write: Option<f64>,
    /// Real runs that contributed (0 = quick test only).
    pub runs: u32,
    pub updated: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SpeedStore {
    pub drives: BTreeMap<String, DriveSpeed>,
    /// This computer's SHA-256 speed.
    pub hash: Option<f64>,
    /// Extra seconds per file (opening, closing, fsync, antivirus).
    pub per_file: Option<f64>,
}

/// Name a drive is remembered by: its title plus file system. Reads only.
pub fn drive_key(path: &Path) -> String {
    let existing = crate::space::existing_ancestor(path);
    let (_, fs) = crate::system::volume_facts(&existing);
    format!("{} [{}]", crate::platform::drive_title(&existing), if fs.is_empty() { "?" } else { &fs })
}

impl SpeedStore {
    fn file(paths: &AppPaths) -> std::path::PathBuf {
        paths.root.join("speeds.json")
    }

    pub fn load(paths: &AppPaths) -> SpeedStore {
        util::load_json(&Self::file(paths), 1 << 20).unwrap_or_default()
    }

    pub fn save(&self, paths: &AppPaths) {
        let _ = util::save_json(self, &Self::file(paths));
    }

    pub fn get(&self, path: &Path) -> Option<&DriveSpeed> {
        self.drives.get(&drive_key(path))
    }

    /// Blends a new observation in (half old, half new).
    fn learn(slot: &mut Option<f64>, value: f64) {
        if !value.is_finite() || value <= 0.0 {
            return;
        }
        *slot = Some(match *slot {
            Some(old) => old * 0.5 + value * 0.5,
            None => value,
        });
    }
}

// MARK: - Quick test -------------------------------------------------------------

/// SHA-256 speed of this computer (32 MB in memory).
pub fn measure_hash() -> f64 {
    let buf = vec![0x5Au8; 32 << 20];
    let t = Instant::now();
    let _ = Sha256::digest(&buf);
    buf.len() as f64 / t.elapsed().as_secs_f64().max(1e-6)
}

/// Read speed from real files under `dir` (up to 64 MB, largest files
/// first). The OS may have some of it cached, so this leans optimistic.
pub fn measure_read(dir: &Path) -> Option<f64> {
    let mut files = scan::walk(dir).files;
    files.sort_by_key(|f| std::cmp::Reverse(f.size));
    let mut buf = vec![0u8; 1 << 20];
    let mut total = 0usize;
    let t = Instant::now();
    for f in files.iter().take(64) {
        let Ok(mut file) = std::fs::File::open(&f.path) else { continue };
        while total < TEST_BYTES {
            match file.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => total += n,
            }
        }
        if total >= TEST_BYTES {
            break;
        }
    }
    let secs = t.elapsed().as_secs_f64();
    (total >= 4 << 20 && secs > 0.0).then_some(total as f64 / secs)
}

/// Write speed of the drive holding `dir`: writes and flushes a 64 MB test
/// file (removed afterwards). Skipped when the drive has under 1 GB free.
pub fn measure_write(dir: &Path) -> Option<f64> {
    let dir = crate::space::existing_ancestor(dir);
    if crate::system::volume_facts(&dir).0.is_some_and(|a| a < 1 << 30) {
        return None;
    }
    let path = dir.join(format!(".roadie-speed-test-{}", util::new_id()));
    let chunk = vec![0xA5u8; 4 << 20];
    let t = Instant::now();
    let result = (|| -> std::io::Result<()> {
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(&path)?;
        for _ in 0..(TEST_BYTES / chunk.len()) {
            f.write_all(&chunk)?;
        }
        support::flush_file(&f)
    })();
    let secs = t.elapsed().as_secs_f64();
    let _ = std::fs::remove_file(&path);
    result.ok().map(|_| TEST_BYTES as f64 / secs.max(1e-6))
}

/// Tests any drive (and the hash speed) the store doesn't know yet.
/// `reads` are folders to read from, `writes` folders to be written to.
pub fn ensure_measured(paths: &AppPaths, reads: &[&Path], writes: &[&Path]) -> SpeedStore {
    let mut store = SpeedStore::load(paths);
    let mut changed = false;
    if store.hash.is_none() {
        store.hash = Some(measure_hash());
        changed = true;
    }
    for dir in reads {
        if file_kind(dir) == FileKind::Missing {
            continue;
        }
        let key = drive_key(dir);
        if store.drives.get(&key).is_none_or(|d| d.read.is_none()) {
            if let Some(r) = measure_read(dir) {
                let e = store.drives.entry(key).or_default();
                e.read = Some(r);
                e.updated = util::now_rfc3339();
                changed = true;
            }
        }
    }
    for dir in writes {
        let key = drive_key(dir);
        if store.drives.get(&key).is_none_or(|d| d.write.is_none()) {
            if let Some(w) = measure_write(dir) {
                let e = store.drives.entry(key).or_default();
                e.write = Some(w);
                // A freshly written file reads back about this fast too.
                e.read = e.read.or(Some(w * 1.5));
                e.updated = util::now_rfc3339();
                changed = true;
            }
        }
    }
    if changed {
        store.save(paths);
    }
    store
}

// MARK: - Estimates --------------------------------------------------------------

/// How sure the estimate is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Basis {
    /// Speeds from earlier runs on these drives.
    History,
    /// Speeds from a quick test.
    QuickTest,
    /// Typical speeds (nothing known about a drive yet).
    Assumed,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StepEstimate {
    pub phase: Phase,
    pub title: &'static str,
    pub secs: f64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Estimate {
    pub secs: f64,
    pub low_secs: f64,
    pub high_secs: f64,
    pub basis: Basis,
    pub steps: Vec<StepEstimate>,
    /// Things the estimate can't include (cloud syncing, online-only files).
    pub notes: Vec<String>,
}

impl Estimate {
    /// The plan for `Progress::set_plan`.
    pub fn plan(&self) -> Vec<(Phase, f64)> {
        self.steps.iter().map(|s| (s.phase, s.secs)).collect()
    }
}

/// Typical guesses when nothing is known about a drive.
const ASSUMED_READ: f64 = 150.0 * MB;
const ASSUMED_WRITE: f64 = 100.0 * MB;
const ASSUMED_FILE: f64 = 0.004;

struct Speeds<'a> {
    store: &'a SpeedStore,
    basis: Basis,
}

impl Speeds<'_> {
    fn note(&mut self, d: Option<&DriveSpeed>, field: Option<f64>) -> f64 {
        match (d, field) {
            (Some(d), Some(v)) => {
                if d.runs == 0 && self.basis == Basis::History {
                    self.basis = Basis::QuickTest;
                }
                v
            }
            _ => {
                self.basis = Basis::Assumed;
                f64::NAN
            }
        }
    }
    fn read(&mut self, p: &Path) -> f64 {
        let d = self.store.get(p);
        let v = self.note(d, d.and_then(|d| d.read));
        if v.is_nan() {
            ASSUMED_READ
        } else {
            v
        }
    }
    fn write(&mut self, p: &Path) -> f64 {
        let d = self.store.get(p);
        let v = self.note(d, d.and_then(|d| d.write));
        if v.is_nan() {
            ASSUMED_WRITE
        } else {
            v
        }
    }
    fn hash(&self) -> f64 {
        self.store.hash.unwrap_or(400.0 * MB)
    }
    fn per_file(&self) -> f64 {
        self.store.per_file.unwrap_or(ASSUMED_FILE)
    }
}

fn finish(steps: Vec<StepEstimate>, basis: Basis, notes: Vec<String>) -> Estimate {
    let secs: f64 = steps.iter().map(|s| s.secs).sum();
    let (lo, hi) = match basis {
        Basis::History => (0.85, 1.3),
        Basis::QuickTest => (0.8, 1.6),
        Basis::Assumed => (0.5, 3.0),
    };
    Estimate { secs, low_secs: secs * lo, high_secs: secs * hi + 2.0, basis, steps, notes }
}

fn step(phase: Phase, secs: f64) -> StepEstimate {
    StepEstimate { phase, title: phase.title(), secs: secs.max(0.0) }
}

/// Export: copy (read + write + checksum), verify, optional zip.
pub fn estimate_export(
    store: &SpeedStore,
    sources: &[(&Path, u64)],
    files: u64,
    dest: Option<&Path>,
    also_zip: bool,
    verify: bool,
) -> Estimate {
    let mut s = Speeds { store, basis: Basis::History };
    let hash = s.hash();
    let (dw, dr) = match dest {
        Some(d) => (s.write(d), s.read(d)),
        None => {
            s.basis = Basis::Assumed;
            (ASSUMED_WRITE, ASSUMED_READ)
        }
    };
    let total: u64 = sources.iter().map(|(_, b)| b).sum();
    let mut copy = files as f64 * s.per_file();
    for (p, b) in sources {
        let r = s.read(p);
        copy += *b as f64 / r.min(dw).min(hash);
    }
    let mut steps = vec![step(Phase::Copying, copy), step(Phase::Finalizing, 1.0)];
    if verify {
        steps.push(step(Phase::Verifying, total as f64 / dr.min(hash) + files as f64 * s.per_file() * 0.5));
    }
    if also_zip {
        steps.push(step(Phase::Compressing, total as f64 / dr.min(dw) + total as f64 / dr.min(hash)));
    }
    let mut notes = vec![];
    if let Some(p) = dest.and_then(crate::cloud::place_of).map(|c| c.service) {
        notes.push(format!("{p} uploads the archive afterwards at your internet speed; that isn't included."));
    }
    finish(steps, s.basis, notes)
}

/// This computer's files that an import replaces.
#[derive(Debug, Clone, Copy, Default)]
pub struct Originals {
    /// All of them: each is read once while it's saved.
    pub bytes: u64,
    /// Those that are copied, because the restore point is on another drive.
    pub other_drive: u64,
}

/// Import (after the comparison): copy in, keep originals, verify.
#[allow(clippy::too_many_arguments)]
pub fn estimate_import(
    store: &SpeedStore,
    archive: &Path,
    targets: &[(&Path, u64)],
    files: u64,
    originals: Originals,
    restore_points: &Path,
    backup: Option<(&Path, u64)>,
    verify: bool,
) -> Estimate {
    let mut s = Speeds { store, basis: Basis::History };
    let hash = s.hash();
    let ar = s.read(archive);
    let mut steps = vec![];
    if let Some((dir, b)) = backup {
        let w = s.write(dir);
        let r = targets.first().map(|(p, _)| s.read(p)).unwrap_or(ASSUMED_READ);
        steps.push(step(Phase::Copying, b as f64 / r.min(w).min(hash)));
        steps.push(step(Phase::Verifying, b as f64 / s.read(dir).min(hash)));
    }
    let mut apply = files as f64 * s.per_file() * 2.0; // journal entries are flushed to disk
    for (p, b) in targets {
        let w = s.write(p);
        apply += *b as f64 / ar.min(w).min(hash);
    }
    if let (Some((p, _)), true) = (targets.first(), originals.bytes > 0) {
        apply += originals.bytes as f64 / s.read(p).min(hash);
    }
    if originals.other_drive > 0 {
        let w = s.write(restore_points);
        apply += originals.other_drive as f64 / ASSUMED_READ.min(w) * 2.0;
    }
    steps.push(step(Phase::Applying, apply));
    if verify {
        let mut v = 0.0;
        for (p, b) in targets {
            v += *b as f64 / s.read(p).min(hash);
        }
        steps.push(step(Phase::Verifying, v));
    }
    steps.push(step(Phase::Finalizing, 1.0));
    let mut notes = vec![];
    if crate::cloud::place_of(archive).is_some() {
        notes.push("Online-only files in the cloud folder download first, at your internet speed; that isn't included.".into());
    }
    finish(steps, s.basis, notes)
}

/// Verifying an archive before import (shown before it's opened).
pub fn estimate_verify(store: &SpeedStore, archive: &Path, bytes: u64, files: u64) -> Estimate {
    let mut s = Speeds { store, basis: Basis::History };
    let secs = bytes as f64 / s.read(archive).min(s.hash()) + files as f64 * s.per_file();
    finish(vec![step(Phase::Validating, secs)], s.basis, vec![])
}

// MARK: - Learning ---------------------------------------------------------------

/// Only big files say something about a drive's own speed.
fn big_files(bytes: u64, files: u64) -> bool {
    bytes / files.max(1) >= 4 << 20
}

/// After an export: copy speed is limited by the slower of source and
/// destination; verify speed is the destination's read speed.
pub fn learn_export(paths: &AppPaths, source: &Path, dest: &Path, stats: &[PhaseStat], files: u64) {
    let mut store = SpeedStore::load(paths);
    let hash = store.hash.unwrap_or(f64::INFINITY);
    let src = drive_key(source);
    let dst = drive_key(dest);
    for st in stats.iter().filter(|s| s.bytes >= 16 << 20 && s.secs > 0.2) {
        let rate = st.bytes as f64 / st.secs;
        if !big_files(st.bytes, files) {
            // Many small files: opening them takes the time, not the drives.
            // What's left after the known speeds is what each file costs.
            if st.phase == Phase::Copying {
                let known = |k: &str, f: fn(&DriveSpeed) -> Option<f64>| store.drives.get(k).and_then(f).unwrap_or(f64::INFINITY);
                let speed = known(&src, |d| d.read).min(known(&dst, |d| d.write)).min(hash);
                if speed.is_finite() {
                    let extra = (st.secs - st.bytes as f64 / speed) / files as f64;
                    SpeedStore::learn(&mut store.per_file, extra.max(0.0005));
                }
            }
            continue;
        }
        if rate >= hash * 0.9 {
            continue; // checksumming was the limit, not a drive
        }
        match st.phase {
            Phase::Copying => {
                let src_read = store.drives.get(&src).and_then(|d| d.read).unwrap_or(f64::INFINITY);
                let key = if src_read <= rate * 1.1 { src.clone() } else { dst.clone() };
                let e = store.drives.entry(key.clone()).or_default();
                if key == src {
                    SpeedStore::learn(&mut e.read, rate);
                } else {
                    SpeedStore::learn(&mut e.write, rate);
                }
                e.runs += 1;
                e.updated = util::now_rfc3339();
            }
            Phase::Verifying => {
                let e = store.drives.entry(dst.clone()).or_default();
                SpeedStore::learn(&mut e.read, rate);
                e.runs += 1;
                e.updated = util::now_rfc3339();
            }
            _ => {}
        }
    }
    store.save(paths);
}

/// After an import: verify speed teaches the archive drive's read speed;
/// applying teaches the target drive's write speed (unless this computer's
/// originals were read in between: `only_new`).
pub fn learn_import(paths: &AppPaths, archive: &Path, target: &Path, stats: &[PhaseStat], files: u64, only_new: bool) {
    let mut store = SpeedStore::load(paths);
    let hash = store.hash.unwrap_or(f64::INFINITY);
    for st in stats.iter().filter(|s| s.bytes >= 16 << 20 && s.secs > 0.2) {
        let rate = st.bytes as f64 / st.secs;
        if rate >= hash * 0.9 {
            continue;
        }
        let (key, write) = match st.phase {
            _ if !big_files(st.bytes, files) => continue,
            Phase::Validating => (drive_key(archive), false),
            Phase::Applying if only_new => (drive_key(target), true),
            _ => continue,
        };
        let e = store.drives.entry(key).or_default();
        if write {
            SpeedStore::learn(&mut e.write, rate);
        } else {
            SpeedStore::learn(&mut e.read, rate);
        }
        e.runs += 1;
        e.updated = util::now_rfc3339();
    }
    store.save(paths);
}

/// "about 8–14 min" style text.
pub fn range_text(low: f64, high: f64) -> String {
    fn one(s: f64) -> (f64, &'static str) {
        if s < 90.0 {
            ((s / 5.0).ceil().max(1.0) * 5.0, "sec")
        } else if s < 5400.0 {
            ((s / 60.0).round().max(1.0), "min")
        } else {
            ((s / 360.0).round() / 10.0, "h")
        }
    }
    let (a, ua) = one(low);
    let (b, ub) = one(high);
    if ua == ub {
        if (a - b).abs() < f64::EPSILON {
            format!("about {a} {ua}")
        } else {
            format!("about {a}–{b} {ua}")
        }
    } else {
        format!("about {a} {ua} – {b} {ub}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn estimates_scale_with_size_and_basis() {
        let mut store = SpeedStore { hash: Some(1000.0 * MB), per_file: Some(0.001), ..Default::default() };
        let here = std::env::temp_dir();
        let small = estimate_export(&store, &[(&here, 1_000_000_000)], 100, Some(&here), false, true);
        let big = estimate_export(&store, &[(&here, 20_000_000_000)], 100, Some(&here), true, true);
        assert!(big.secs > small.secs * 10.0);
        assert_eq!(small.basis, Basis::Assumed);
        assert!(small.high_secs > small.low_secs);
        store
            .drives
            .insert(drive_key(&here), DriveSpeed { read: Some(500.0 * MB), write: Some(400.0 * MB), runs: 3, updated: String::new() });
        let known = estimate_export(&store, &[(&here, 1_000_000_000)], 100, Some(&here), false, true);
        assert_eq!(known.basis, Basis::History);
        assert!(known.secs < small.secs);
        assert_eq!(range_text(30.0, 50.0), "about 30–50 sec");
        assert_eq!(range_text(480.0, 840.0), "about 8–14 min");
        assert_eq!(range_text(120.0, 120.0), "about 2 min");
    }

    #[test]
    fn small_files_dont_make_the_drives_look_slow() {
        let root = std::env::temp_dir().join(format!("roadie-learn-{}", util::new_id()));
        let paths = AppPaths::new(root.clone(), root.join("logs"));
        std::fs::create_dir_all(&root).unwrap();
        let here = drive_key(&root);
        let mut store = SpeedStore { hash: Some(1500.0 * MB), ..Default::default() };
        store.drives.insert(here.clone(), DriveSpeed { read: Some(1000.0 * MB), write: Some(1000.0 * MB), ..Default::default() });
        store.save(&paths);
        let stat = |phase, bytes, secs| PhaseStat { phase, bytes, secs, files: 0 };
        let small = [stat(Phase::Copying, 24 << 20, 15.0), stat(Phase::Verifying, 24 << 20, 6.0)];
        for _ in 0..4 {
            learn_export(&paths, &root, &root, &small, 15_000);
        }
        let after = SpeedStore::load(&paths);
        assert_eq!(after.drives[&here].read, Some(1000.0 * MB), "the drive is as fast as before");
        let per_file = after.per_file.unwrap();
        assert!((0.0009..0.0011).contains(&per_file), "about 1 ms for each file, got {per_file}");
        learn_export(&paths, &root, &root, &[stat(Phase::Copying, 4 << 30, 40.0)], 10);
        let d = SpeedStore::load(&paths).drives[&here].clone();
        assert!([d.read, d.write].iter().flatten().any(|s| *s < 700.0 * MB), "big files do teach it");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn quick_test_measures_something() {
        let dir = std::env::temp_dir().join(format!("roadie-speed-{}", util::new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.bin"), vec![1u8; 8 << 20]).unwrap();
        assert!(measure_read(&dir).is_some_and(|r| r > 0.0));
        assert!(measure_hash() > 0.0);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
