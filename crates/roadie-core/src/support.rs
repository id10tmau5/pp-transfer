// =============================================================================
// File        : support.rs
// Project     : Roadie for ProPresenter (https://github.com/id10tmau5/roadie-pp)
// Description : Plumbing shared by every task: streaming SHA-256 (hash while
//               copying, read once), progress reporting (throttled, with a
//               once-a-second heartbeat, overall progress and time left),
//               cancellation and pausing, per-run logs, the one-task-at-a-time lock,
//               running system tools safely (absolute path, no shell) and
//               keeping the computer awake during transfers.
// Author      : Rocky Cooper (id10tmau5)
// Version     : 1.0.0
// Created     : 2026-12-21
// License     : MIT
// =============================================================================

use crate::error::{IoContext, Result, RoadieError};
use crate::util;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

const CHUNK: usize = 4 << 20;

// MARK: - Hashing ---------------------------------------------------------------

/// SHA-256 of bytes, as lowercase hex.
pub fn sha256_bytes(data: &[u8]) -> String {
    util::hex(&Sha256::digest(data))
}

/// SHA-256 of a file (streamed).
pub fn sha256_file(path: &Path, cancel: &Cancel) -> Result<String> {
    let mut f = File::open(path).ctx("read", path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; CHUNK];
    loop {
        cancel.check()?;
        let n = f.read(&mut buf).ctx("read", path)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(util::hex(&hasher.finalize()))
}

/// Like [`sha256_file`], reporting bytes to `progress` as it reads.
pub fn sha256_file_progress(path: &Path, progress: &Progress, cancel: &Cancel) -> Result<String> {
    let mut f = File::open(path).ctx("read", path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; CHUNK];
    loop {
        cancel.check()?;
        let n = f.read(&mut buf).ctx("read", path)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        progress.add_bytes(n as u64);
    }
    Ok(util::hex(&hasher.finalize()))
}

/// Like [`sha256_file_progress`], but a file whose size and date haven't
/// changed since this Roadie last read it isn't read again. For comparing
/// only: files Roadie writes are always verified by reading them. A file
/// changed in the last few seconds isn't remembered (its date could stay
/// the same through another change).
pub fn sha256_remembered(path: &Path, progress: &Progress, cancel: &Cancel) -> Result<String> {
    type Seen = std::collections::HashMap<PathBuf, (u64, std::time::SystemTime, String)>;
    static SEEN: std::sync::Mutex<Option<Seen>> = std::sync::Mutex::new(None);
    let facts = || std::fs::metadata(path).ok().and_then(|m| Some((m.len(), m.modified().ok()?)));
    let before = facts();
    if let (Some((size, date)), Some(seen)) = (before, SEEN.lock().unwrap_or_else(|p| p.into_inner()).as_ref()) {
        if let Some((_, _, sha)) = seen.get(path).filter(|(s, d, _)| (*s, *d) == (size, date)) {
            progress.add_bytes(size);
            return Ok(sha.clone());
        }
    }
    let sha = sha256_file_progress(path, progress, cancel)?;
    if let Some((size, date)) = before.filter(|b| facts() == Some(*b)) {
        if date.elapsed().is_ok_and(|age| age.as_secs() >= 5) {
            let mut seen = SEEN.lock().unwrap_or_else(|p| p.into_inner());
            seen.get_or_insert_with(Seen::new).insert(path.to_path_buf(), (size, date, sha.clone()));
        }
    }
    Ok(sha)
}

/// Copies `from` to a new file `to` while hashing (each byte read once).
/// The copy is flushed to disk. Returns (sha256, bytes).
pub fn copy_hashing(from: &Path, to: &Path, progress: &Progress, cancel: &Cancel) -> Result<(String, u64)> {
    let mut src = File::open(from).ctx("read", from)?;
    let mut dst = OpenOptions::new().write(true).create_new(true).open(to).ctx("create", to)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; CHUNK];
    let mut total = 0u64;
    loop {
        cancel.check()?;
        let n = src.read(&mut buf).ctx("read", from)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        dst.write_all(&buf[..n]).ctx("write", to)?;
        total += n as u64;
        progress.add_bytes(n as u64);
    }
    flush_file(&dst).ctx("write", to)?;
    Ok((util::hex(&hasher.finalize()), total))
}

/// Forces a file's contents to the drive. On a Mac the strongest request
/// (F_FULLFSYNC) isn't supported by network shares and some other drives:
/// there the ordinary flush is used, and the server decides when it writes.
pub fn flush_file(f: &File) -> std::io::Result<()> {
    match f.sync_all() {
        #[cfg(target_os = "macos")]
        Err(e) if [libc::ENOTSUP, libc::ENOTTY, libc::EINVAL].contains(&e.raw_os_error().unwrap_or(0)) => {
            use std::os::fd::AsRawFd;
            // SAFETY: the descriptor belongs to `f`, which outlives the call.
            if unsafe { libc::fsync(f.as_raw_fd()) } == 0 {
                Ok(())
            } else {
                Err(std::io::Error::last_os_error())
            }
        }
        other => other,
    }
}

// MARK: - Cancellation ----------------------------------------------------------

/// Shared cancel and pause control for a task. Cheap to clone. While
/// paused, `check()` waits (so copying stops mid-file) until resumed or
/// cancelled.
#[derive(Clone, Default)]
pub struct Cancel(Arc<CancelInner>);

#[derive(Default)]
struct CancelInner {
    cancelled: AtomicBool,
    /// Tests: cancel by itself at this many checks from now (0: never).
    countdown: AtomicU64,
    paused: Mutex<bool>,
    wake: std::sync::Condvar,
}

impl Cancel {
    pub fn new() -> Self {
        Self::default()
    }
    /// For tests: cancels itself at the `n`th check (counted from 1), to stop
    /// a task at every point it can be stopped.
    #[doc(hidden)]
    pub fn at_check(n: u64) -> Self {
        let c = Cancel::default();
        c.0.countdown.store(n, Ordering::SeqCst);
        c
    }
    pub fn cancel(&self) {
        self.0.cancelled.store(true, Ordering::SeqCst);
        self.0.wake.notify_all();
    }
    pub fn is_cancelled(&self) -> bool {
        self.0.cancelled.load(Ordering::SeqCst)
    }
    pub fn pause(&self) {
        *self.0.paused.lock().unwrap_or_else(|p| p.into_inner()) = true;
    }
    pub fn resume(&self) {
        *self.0.paused.lock().unwrap_or_else(|p| p.into_inner()) = false;
        self.0.wake.notify_all();
    }
    pub fn is_paused(&self) -> bool {
        *self.0.paused.lock().unwrap_or_else(|p| p.into_inner())
    }
    pub fn check(&self) -> Result<()> {
        if self.0.countdown.load(Ordering::Relaxed) > 0 && self.0.countdown.fetch_sub(1, Ordering::SeqCst) == 1 {
            self.cancel();
        }
        let mut paused = self.0.paused.lock().unwrap_or_else(|p| p.into_inner());
        while *paused && !self.is_cancelled() {
            paused = self
                .0
                .wake
                .wait_timeout(paused, std::time::Duration::from_millis(250))
                .map(|(g, _)| g)
                .unwrap_or_else(|p| p.into_inner().0);
        }
        drop(paused);
        if self.is_cancelled() {
            Err(RoadieError::Cancelled)
        } else {
            Ok(())
        }
    }
}

#[cfg(test)]
mod cancel_tests {
    use super::*;

    #[test]
    fn pause_blocks_until_resumed() {
        let c = Cancel::new();
        c.pause();
        let c2 = c.clone();
        let t = std::thread::spawn(move || {
            c2.check().unwrap();
            Instant::now()
        });
        std::thread::sleep(std::time::Duration::from_millis(300));
        let resumed_at = Instant::now();
        c.resume();
        // However late the thread got going, it can't get past check() before the resume.
        assert!(t.join().unwrap() >= resumed_at);
        c.pause();
        let c3 = c.clone();
        let t = std::thread::spawn(move || c3.check());
        std::thread::sleep(std::time::Duration::from_millis(100));
        c.cancel();
        assert_eq!(t.join().unwrap(), Err(RoadieError::Cancelled));
    }
}

// MARK: - Progress --------------------------------------------------------------

/// Steps of a task, shown as separate progress bars.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Phase {
    Preflight,
    Scanning,
    Unpacking,
    Validating,
    Planning,
    BackingUp,
    Copying,
    Applying,
    Relinking,
    Verifying,
    Finalizing,
    Compressing,
    RollingBack,
    Restoring,
}

impl Phase {
    pub fn title(self) -> &'static str {
        use Phase::*;
        match self {
            Preflight => "Checking",
            Scanning => "Scanning",
            Unpacking => "Unpacking",
            Validating => "Verifying archive",
            Planning => "Comparing with this computer",
            BackingUp => "Saving a restore point",
            Copying => "Copying files",
            Applying => "Importing files",
            Relinking => "Updating links (experimental)",
            Verifying => "Verifying",
            Finalizing => "Finishing",
            Compressing => "Compressing",
            RollingBack => "Rolling back",
            Restoring => "Restoring",
        }
    }
}

/// A progress snapshot.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProgressUpdate {
    pub phase: Phase,
    pub phase_title: &'static str,
    pub files_done: u64,
    pub files_total: u64,
    pub bytes_done: u64,
    pub bytes_total: u64,
    pub item: String,
    /// Seconds since the task started.
    pub elapsed_secs: f64,
    /// The whole task, 0..1, when a time plan was given.
    pub overall: Option<f64>,
    /// Recent speed (smoothed over a few seconds).
    pub bytes_per_sec: Option<f64>,
    /// Estimated seconds left for the whole task (or this step without a plan).
    pub eta_secs: Option<f64>,
}

/// How long a finished step took (used to learn drive speeds).
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PhaseStat {
    pub phase: Phase,
    pub bytes: u64,
    pub files: u64,
    pub secs: f64,
}

type Sink = Box<dyn Fn(&ProgressUpdate) + Send + Sync>;

/// Thread-safe progress reporter; delivery is throttled to ~12 per second.
/// With a time plan (`set_plan`) it also reports overall progress and the
/// time left for the whole task.
#[derive(Clone)]
pub struct Progress {
    inner: Arc<Mutex<ProgressState>>,
    sink: Option<Arc<Sink>>,
}

struct ProgressState {
    update: ProgressUpdate,
    last: Option<Instant>,
    started: Instant,
    phase_started: Instant,
    /// (phase, estimated seconds) in the order they'll run.
    plan: Vec<(Phase, f64)>,
    /// Index of the current phase in `plan`, if it's in it.
    plan_pos: Option<usize>,
    /// Plan entries finished so far (by index).
    done_upto: usize,
    /// Estimated seconds of the finished plan entries, and their real seconds.
    done_est: f64,
    done_real: f64,
    /// (time, bytes done in this phase) samples for the speed.
    samples: std::collections::VecDeque<(Instant, u64)>,
    stats: Vec<PhaseStat>,
}

impl Default for Progress {
    fn default() -> Self {
        Progress::silent()
    }
}

impl Progress {
    /// Reports nowhere (tests, dry runs).
    pub fn silent() -> Self {
        Progress { inner: Arc::new(Mutex::new(ProgressState::new())), sink: None }
    }

    /// Reports to a callback.
    pub fn new<F: Fn(&ProgressUpdate) + Send + Sync + 'static>(f: F) -> Self {
        let p = Progress { inner: Arc::new(Mutex::new(ProgressState::new())), sink: Some(Arc::new(Box::new(f))) };
        p.heartbeat();
        p
    }

    /// Re-sends the latest state about once a second when nothing else has,
    /// so elapsed time, time left and the current file keep moving during a
    /// long single step (hashing a big video, say). Stops when the reporter goes away.
    fn heartbeat(&self) {
        let inner = Arc::downgrade(&self.inner);
        let sink = self.sink.as_ref().map(Arc::downgrade);
        let _ = std::thread::Builder::new().name("roadie-progress".into()).spawn(move || loop {
            std::thread::sleep(std::time::Duration::from_millis(1000));
            let (Some(inner), Some(sink)) = (inner.upgrade(), sink.as_ref().and_then(|s| s.upgrade())) else { return };
            // Only while the task still holds its reporter (never after it finished).
            if Arc::strong_count(&inner) < 2 {
                return;
            }
            let p = Progress { inner, sink: Some(sink) };
            let stale = p.lock().last.is_none_or(|t| t.elapsed().as_millis() >= 900);
            if stale {
                p.emit(true);
            }
        });
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, ProgressState> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// The steps still to come and their estimated seconds (see `estimate`).
    pub fn set_plan(&self, plan: Vec<(Phase, f64)>) {
        let mut st = self.lock();
        st.plan = plan.into_iter().filter(|(_, s)| s.is_finite() && *s >= 0.0).collect();
        st.plan_pos = None;
        st.done_upto = 0;
        st.done_est = 0.0;
        st.done_real = 0.0;
    }

    /// How long each finished step took.
    pub fn stats(&self) -> Vec<PhaseStat> {
        self.lock().stats.clone()
    }

    fn emit(&self, force: bool) {
        let Some(sink) = &self.sink else { return };
        let snapshot = {
            let mut st = self.lock();
            let now = Instant::now();
            if !force && st.last.is_some_and(|t| now.duration_since(t).as_millis() < 80) {
                return;
            }
            st.last = Some(now);
            st.refresh(now);
            st.update.clone()
        };
        sink(&snapshot);
    }

    pub fn begin(&self, phase: Phase, files_total: u64, bytes_total: u64) {
        {
            let mut st = self.lock();
            st.close_phase();
            let now = Instant::now();
            st.phase_started = now;
            st.samples.clear();
            st.samples.push_back((now, 0));
            // Move along the plan; steps it skipped count as done.
            let from = st.plan_pos.map(|p| p + 1).unwrap_or(st.done_upto);
            st.plan_pos = (from..st.plan.len()).find(|&i| st.plan[i].0 == phase);
            if let Some(pos) = st.plan_pos {
                for i in st.done_upto..pos {
                    st.done_est += st.plan[i].1;
                }
                st.done_upto = pos;
            }
            st.update.phase = phase;
            st.update.phase_title = phase.title();
            st.update.files_done = 0;
            st.update.files_total = files_total;
            st.update.bytes_done = 0;
            st.update.bytes_total = bytes_total;
            st.update.item.clear();
        }
        self.emit(true);
    }

    pub fn advance(&self, files: u64, item: &str) {
        {
            let mut st = self.lock();
            st.update.files_done += files;
            st.update.item = item.to_string();
        }
        self.emit(false);
    }

    /// Names the file being worked on without counting it as done.
    pub fn set_item(&self, item: &str) {
        self.lock().update.item = item.to_string();
        self.emit(false);
    }

    pub fn add_bytes(&self, n: u64) {
        {
            let mut st = self.lock();
            st.update.bytes_done += n;
            let now = Instant::now();
            let done = st.update.bytes_done;
            if st.samples.back().is_none_or(|(t, _)| now.duration_since(*t).as_millis() >= 200) {
                st.samples.push_back((now, done));
                while st.samples.len() > 2 && now.duration_since(st.samples[0].0).as_secs_f64() > 5.0 {
                    st.samples.pop_front();
                }
            }
        }
        self.emit(false);
    }

    pub fn finish_phase(&self) {
        {
            let mut st = self.lock();
            st.update.files_done = st.update.files_total.max(st.update.files_done);
            st.update.bytes_done = st.update.bytes_total.max(st.update.bytes_done);
        }
        self.emit(true);
        self.lock().close_phase();
    }
}

impl ProgressState {
    fn new() -> Self {
        let now = Instant::now();
        ProgressState {
            update: ProgressUpdate {
                phase: Phase::Preflight,
                phase_title: Phase::Preflight.title(),
                files_done: 0,
                files_total: 0,
                bytes_done: 0,
                bytes_total: 0,
                item: String::new(),
                elapsed_secs: 0.0,
                overall: None,
                bytes_per_sec: None,
                eta_secs: None,
            },
            last: None,
            started: now,
            phase_started: now,
            plan: vec![],
            plan_pos: None,
            done_upto: 0,
            done_est: 0.0,
            done_real: 0.0,
            samples: std::collections::VecDeque::new(),
            stats: vec![],
        }
    }

    /// Records the current step's timing once (when it ends).
    fn close_phase(&mut self) {
        let secs = self.phase_started.elapsed().as_secs_f64();
        let u = &self.update;
        let open = u.files_total > 0 || u.bytes_total > 0 || u.files_done > 0;
        if open && !self.stats.last().is_some_and(|s| s.phase == u.phase && s.secs == secs) {
            self.stats.push(PhaseStat { phase: u.phase, bytes: u.bytes_done, files: u.files_done, secs });
        }
        if let Some(pos) = self.plan_pos.take() {
            self.done_est += self.plan[pos].1;
            self.done_real += secs;
            self.done_upto = pos + 1;
        }
        self.phase_started = Instant::now();
        self.update.files_total = 0;
        self.update.bytes_total = 0;
        self.update.files_done = 0;
        self.update.bytes_done = 0;
    }

    fn phase_fraction(&self) -> Option<f64> {
        let u = &self.update;
        if u.bytes_total > 0 {
            Some((u.bytes_done as f64 / u.bytes_total as f64).min(1.0))
        } else if u.files_total > 0 {
            Some((u.files_done as f64 / u.files_total as f64).min(1.0))
        } else {
            None
        }
    }

    fn refresh(&mut self, now: Instant) {
        self.update.elapsed_secs = now.duration_since(self.started).as_secs_f64();
        let speed = match (self.samples.front(), self.samples.back()) {
            (Some((t0, b0)), Some((t1, b1))) if t1 > t0 && b1 > b0 => {
                let dt = t1.duration_since(*t0).as_secs_f64();
                (dt >= 0.4).then(|| (b1 - b0) as f64 / dt)
            }
            _ => None,
        };
        self.update.bytes_per_sec = speed;
        let frac = self.phase_fraction();
        let in_phase = now.duration_since(self.phase_started).as_secs_f64();
        // Time left in this step: from the measured speed when there is one,
        // otherwise from how fast the step has gone so far.
        let phase_left = match (speed, frac) {
            (Some(bps), _) if self.update.bytes_total > 0 => {
                Some((self.update.bytes_total - self.update.bytes_done.min(self.update.bytes_total)) as f64 / bps)
            }
            (_, Some(f)) if f > 0.02 && in_phase > 1.0 => Some(in_phase * (1.0 - f) / f),
            _ => None,
        };
        if self.plan.is_empty() {
            self.update.overall = None;
            self.update.eta_secs = phase_left;
            return;
        }
        let total_est: f64 = self.plan.iter().map(|(_, s)| s).sum::<f64>().max(0.001);
        let cur_est = self.plan_pos.map(|p| self.plan[p].1).unwrap_or(0.0);
        let after_from = self.plan_pos.map(|p| p + 1).unwrap_or(self.done_upto);
        let later_est: f64 = self.plan[after_from.min(self.plan.len())..].iter().map(|(_, s)| s).sum();
        let done = self.done_est + cur_est * frac.unwrap_or(0.0);
        self.update.overall = Some((done / total_est).clamp(0.0, 1.0));
        // Scale what's left by how the finished steps compared with their
        // estimates (between 0.3x and 5x).
        let scale = if self.done_est > 1.0 { (self.done_real / self.done_est).clamp(0.3, 5.0) } else { 1.0 };
        let cur_left = phase_left.unwrap_or(cur_est * (1.0 - frac.unwrap_or(0.0)) * scale);
        self.update.eta_secs = Some(cur_left + later_est * scale);
    }
}

// MARK: - Logging ---------------------------------------------------------------

/// One log file per run (both computers keep their own).
#[derive(Clone)]
pub struct RunLog {
    path: PathBuf,
    file: Arc<Mutex<Option<File>>>,
}

impl RunLog {
    /// Starts "<logs>/<stamp>_<task>.log".
    pub fn start(logs: &Path, task: &str) -> Self {
        let _ = fs::create_dir_all(logs);
        let name = format!("{}_{}_{}.log", util::stamp(util::unix_now()), task, &util::new_id()[..8]);
        let path = logs.join(name);
        let file = File::create(&path).ok();
        let log = RunLog { path, file: Arc::new(Mutex::new(file)) };
        log.info(&format!("Roadie for ProPresenter {} - {task}", crate::VERSION));
        log
    }

    /// Discards everything (tests).
    pub fn null() -> Self {
        RunLog { path: PathBuf::new(), file: Arc::new(Mutex::new(None)) }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn write(&self, level: &str, message: &str) {
        let mut guard = self.file.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(f) = guard.as_mut() {
            let _ = writeln!(f, "{} [{level}] {message}", util::now_rfc3339());
        }
    }

    pub fn info(&self, m: &str) {
        self.write("INFO", m)
    }
    pub fn warn(&self, m: &str) {
        self.write("WARN", m)
    }
    pub fn error(&self, m: &str) {
        self.write("ERROR", m)
    }
}

// MARK: - One task at a time ----------------------------------------------------

/// Held for the whole task; released on drop.
#[derive(Debug)]
pub struct RunLock {
    _file: File,
}

impl RunLock {
    /// The lock if nobody holds it now (no waiting).
    pub fn try_now(path: &Path) -> Option<RunLock> {
        let file = OpenOptions::new().create(true).truncate(false).write(true).open(path).ok()?;
        file.try_lock().ok()?;
        Some(RunLock { _file: file })
    }

    pub fn acquire(path: &Path) -> Result<RunLock> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).ctx("create folder", parent)?;
        }
        let file = OpenOptions::new().create(true).truncate(false).write(true).open(path).ctx("open", path)?;
        // A lock that was released a moment ago can still look held for a
        // few milliseconds (for example while a helper process another
        // thread just started is still being set up), so a task that starts
        // right after another finishes gets a short grace period.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(RunLock { _file: file }),
                Err(fs::TryLockError::WouldBlock) if std::time::Instant::now() < deadline => {
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
                Err(fs::TryLockError::WouldBlock) => return Err(RoadieError::AnotherRunInProgress),
                Err(fs::TryLockError::Error(e)) => return Err(RoadieError::Io(format!("Couldn't lock \"{}\": {e}", path.display()))),
            }
        }
    }
}

// MARK: - Running system tools --------------------------------------------------

/// Output of a finished tool.
#[derive(Debug, Clone)]
pub struct ToolOutput {
    pub status: i32,
    pub stdout: String,
    pub stderr: String,
}

/// Runs a system tool by absolute path with an argument list. Never
/// through a shell, so names with spaces or quotes can't inject commands.
pub fn run_tool(path: &str, args: &[&str]) -> Result<ToolOutput> {
    let mut command = Command::new(path);
    command.args(args).stdin(Stdio::null());
    #[cfg(windows)]
    {
        // Without this, each helper would flash a black console window.
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let out = command.output().map_err(|e| RoadieError::Io(format!("Couldn't run {path}: {e}")))?;
    Ok(ToolOutput {
        status: out.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    })
}

/// Like `run_tool`, but a non-zero status is an error.
pub fn require_tool(path: &str, args: &[&str]) -> Result<ToolOutput> {
    let out = run_tool(path, args)?;
    if out.status != 0 {
        return Err(RoadieError::ProcessFailed {
            tool: Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
            status: out.status,
            output: format!("{}{}", out.stderr, out.stdout).chars().take(500).collect(),
        });
    }
    Ok(out)
}

// MARK: - Keep awake ------------------------------------------------------------

/// Keeps the computer from sleeping while held.
pub struct KeepAwake {
    child: Option<Child>,
}

impl KeepAwake {
    pub fn start() -> KeepAwake {
        if cfg!(target_os = "macos") {
            let pid = std::process::id().to_string();
            let child = Command::new("/usr/bin/caffeinate")
                .args(["-i", "-w", &pid])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .ok();
            return KeepAwake { child };
        }
        crate::platform::keep_awake(true);
        KeepAwake { child: None }
    }
}

impl Drop for KeepAwake {
    fn drop(&mut self) {
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
        crate::platform::keep_awake(false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashing_vectors() {
        assert_eq!(sha256_bytes(b""), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
        assert_eq!(sha256_bytes(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }

    #[test]
    fn copy_and_lock() {
        let dir = std::env::temp_dir().join(format!("roadie-sup-{}", util::new_id()));
        fs::create_dir_all(&dir).unwrap();
        let a = dir.join("a");
        fs::write(&a, vec![7u8; 9_000_000]).unwrap();
        let (sha, n) = copy_hashing(&a, &dir.join("b"), &Progress::silent(), &Cancel::new()).unwrap();
        assert_eq!(n, 9_000_000);
        assert_eq!(sha, sha256_file(&dir.join("b"), &Cancel::new()).unwrap());
        assert!(copy_hashing(&a, &dir.join("b"), &Progress::silent(), &Cancel::new()).is_err(), "never overwrites");
        let lock = RunLock::acquire(&dir.join("x.lock")).unwrap();
        assert!(matches!(RunLock::acquire(&dir.join("x.lock")), Err(RoadieError::AnotherRunInProgress)));
        drop(lock);
        assert!(RunLock::acquire(&dir.join("x.lock")).is_ok());
        let c = Cancel::new();
        c.cancel();
        assert!(sha256_file(&a, &c).is_err());
        fs::remove_dir_all(&dir).unwrap();
    }
}

#[cfg(test)]
mod progress_tests {
    use super::*;

    #[test]
    fn overall_progress_follows_the_plan() {
        let last = Arc::new(Mutex::new(None::<ProgressUpdate>));
        let l = last.clone();
        let p = Progress::new(move |u| *l.lock().unwrap() = Some(u.clone()));
        p.set_plan(vec![(Phase::Copying, 10.0), (Phase::Verifying, 10.0)]);
        p.begin(Phase::Copying, 2, 100);
        p.add_bytes(50);
        p.finish_phase();
        let u = last.lock().unwrap().clone().unwrap();
        assert!((u.overall.unwrap() - 0.5).abs() < 0.01, "{:?}", u.overall);
        p.begin(Phase::Verifying, 2, 100);
        let u = last.lock().unwrap().clone().unwrap();
        assert!((u.overall.unwrap() - 0.5).abs() < 0.01);
        assert!(u.eta_secs.unwrap() > 0.0);
        p.finish_phase();
        let u = last.lock().unwrap().clone().unwrap();
        assert!((u.overall.unwrap() - 1.0).abs() < 0.01);
        assert_eq!(p.stats().len(), 2);
    }
}
