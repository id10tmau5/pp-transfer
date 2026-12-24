// =============================================================================
// File        : guard.rs
// Project     : Roadie for ProPresenter (https://github.com/id10tmau5/roadie-pp)
// Description : Watches for ProPresenter starting while an export, import
//               or undo is running. The moment it appears, it's frozen
//               (suspended) before it can read or write much, the task is
//               paused, and the person is asked what to do:
//                 - cancel the launch (recommended): ProPresenter is closed
//                   and the task carries on;
//                 - open it anyway: only after a second, explicit
//                   confirmation. ProPresenter is unfrozen and the task
//                   carries on, and the result notes that it was open.
//               No answer within the time limit counts as "cancel the
//               launch", so an unattended task never stays stuck.
// Author      : Rocky Cooper (id10tmau5)
// Version     : 1.0.0
// Created     : 2026-12-21
// License     : MIT
// =============================================================================

use crate::platform::{self, ProcessAction};
use crate::support::{Cancel, RunLog};
use serde::Serialize;
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

/// What the person chose.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LaunchDecision {
    CancelLaunch,
    OpenAnyway,
}

/// What's running when ProPresenter starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum TaskKind {
    Export,
    Import,
    Undo,
}

impl TaskKind {
    pub fn word(self) -> &'static str {
        match self {
            Self::Export => "export",
            Self::Import => "import",
            Self::Undo => "undo",
        }
    }

    /// The honest risk of opening ProPresenter during this task.
    pub fn risk(self) -> &'static str {
        match self {
            Self::Export => {
                "ProPresenter writes to its own files as it opens and while it runs (workspace data, playlists, preferences). If it changes a file while Roadie is copying it, the archive can hold a half-old, half-new copy that only shows up as a problem on the other computer, and the export may need to be repeated."
            }
            Self::Import | Self::Undo => {
                "ProPresenter would load a show that's only partly in place. It keeps what it loaded in memory and can save that back over the files Roadie just wrote, now or when it quits. Files it has open can also make the import fail and roll back. Either way you may need to repeat the import, or undo it from the restore point."
            }
        }
    }
}

/// Asks the person (app dialog or terminal). Called on the guard's thread
/// and may block; the guard applies the time limit.
pub trait LaunchPrompt: Send + Sync {
    fn ask(&self, task: TaskKind, timeout: Duration) -> LaunchDecision;
}

/// Answers "cancel the launch" without asking (unattended runs, tests).
pub struct AlwaysCancel;

impl LaunchPrompt for AlwaysCancel {
    fn ask(&self, _: TaskKind, _: Duration) -> LaunchDecision {
        LaunchDecision::CancelLaunch
    }
}

/// What happened while the task ran.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GuardReport {
    /// Launches that were cancelled.
    pub launches_cancelled: u32,
    /// ProPresenter was allowed to open during the task.
    pub opened_anyway: bool,
}

/// Watches until dropped.
pub struct LaunchGuard {
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
    report: Arc<Mutex<GuardReport>>,
}

/// How often to look, and how long to wait for an answer.
pub const POLL: Duration = Duration::from_millis(700);
pub const ANSWER_TIMEOUT: Duration = Duration::from_secs(120);

/// Hooks so tests can stand in for real processes.
pub trait ProcessOps: Send + Sync {
    fn pids(&self) -> Vec<u32>;
    fn act(&self, pid: u32, action: ProcessAction) -> bool;
}

pub struct RealProcesses;

impl ProcessOps for RealProcesses {
    fn pids(&self) -> Vec<u32> {
        platform::propresenter_pids()
    }
    fn act(&self, pid: u32, action: ProcessAction) -> bool {
        platform::control_process(pid, action)
    }
}

impl LaunchGuard {
    pub fn start(task: TaskKind, cancel: Cancel, log: RunLog, prompt: Arc<dyn LaunchPrompt>) -> LaunchGuard {
        Self::start_with(task, cancel, log, prompt, Arc::new(RealProcesses), POLL, ANSWER_TIMEOUT)
    }

    pub fn start_with(
        task: TaskKind,
        cancel: Cancel,
        log: RunLog,
        prompt: Arc<dyn LaunchPrompt>,
        ops: Arc<dyn ProcessOps>,
        poll: Duration,
        timeout: Duration,
    ) -> LaunchGuard {
        let stop = Arc::new(AtomicBool::new(false));
        let report = Arc::new(Mutex::new(GuardReport::default()));
        let (s, r) = (stop.clone(), report.clone());
        let handle = std::thread::Builder::new()
            .name("roadie-launch-guard".into())
            .spawn(move || {
                // Allowed processes (after "open anyway") aren't asked about again.
                let mut allowed: BTreeSet<u32> = BTreeSet::new();
                while !s.load(Ordering::SeqCst) {
                    let fresh: Vec<u32> = ops.pids().into_iter().filter(|p| !allowed.contains(p)).collect();
                    if !fresh.is_empty() {
                        for p in &fresh {
                            ops.act(*p, ProcessAction::Suspend);
                        }
                        cancel.pause();
                        log.warn(&format!("ProPresenter started during the {} (process {:?}); it was frozen and the task paused.", task.word(), fresh));
                        let decision = ask_with_timeout(prompt.clone(), task, timeout, &cancel);
                        // Helpers may have started meanwhile.
                        let all: Vec<u32> = ops.pids().into_iter().filter(|p| !allowed.contains(p)).chain(fresh.iter().copied()).collect();
                        match decision {
                            LaunchDecision::CancelLaunch => {
                                for p in &all {
                                    ops.act(*p, ProcessAction::Terminate);
                                }
                                r.lock().unwrap_or_else(|p| p.into_inner()).launches_cancelled += 1;
                                log.info("Launch cancelled; ProPresenter was closed and the task resumed.");
                            }
                            LaunchDecision::OpenAnyway => {
                                for p in &all {
                                    ops.act(*p, ProcessAction::Resume);
                                    allowed.insert(*p);
                                }
                                r.lock().unwrap_or_else(|p| p.into_inner()).opened_anyway = true;
                                log.warn("The person chose to open ProPresenter anyway, after confirming the risks. The task resumed with ProPresenter running.");
                            }
                        }
                        cancel.resume();
                    }
                    std::thread::sleep(poll);
                }
            })
            .ok();
        LaunchGuard { stop, handle, report }
    }

    pub fn report(&self) -> GuardReport {
        self.report.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }
}

impl Drop for LaunchGuard {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

/// No answer in time counts as "cancel the launch", and so does cancelling
/// the task itself.
fn ask_with_timeout(prompt: Arc<dyn LaunchPrompt>, task: TaskKind, timeout: Duration, cancel: &Cancel) -> LaunchDecision {
    let (tx, rx) = std::sync::mpsc::channel();
    let _ = std::thread::Builder::new().name("roadie-launch-prompt".into()).spawn(move || {
        let _ = tx.send(prompt.ask(task, timeout));
    });
    let end = std::time::Instant::now() + timeout;
    while std::time::Instant::now() < end && !cancel.is_cancelled() {
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(decision) => return decision,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(_) => break,
        }
    }
    LaunchDecision::CancelLaunch
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake {
        running: Mutex<Vec<u32>>,
        log: Mutex<Vec<(u32, ProcessAction)>>,
    }
    impl ProcessOps for Fake {
        fn pids(&self) -> Vec<u32> {
            self.running.lock().unwrap().clone()
        }
        fn act(&self, pid: u32, action: ProcessAction) -> bool {
            self.log.lock().unwrap().push((pid, action));
            if action == ProcessAction::Terminate {
                self.running.lock().unwrap().retain(|p| *p != pid);
            }
            true
        }
    }
    /// Answers after a delay, noting whether the task was paused while asking.
    struct Answer {
        decision: LaunchDecision,
        delay: Duration,
        cancel: Cancel,
        saw_paused: Arc<std::sync::atomic::AtomicBool>,
    }
    impl LaunchPrompt for Answer {
        fn ask(&self, _: TaskKind, _: Duration) -> LaunchDecision {
            self.saw_paused.store(self.cancel.is_paused(), Ordering::SeqCst);
            std::thread::sleep(self.delay);
            self.decision
        }
    }

    /// True once `f` holds, checking every 10 ms for up to 10 seconds.
    fn wait_until(f: impl Fn() -> bool) -> bool {
        let end = std::time::Instant::now() + Duration::from_secs(10);
        while std::time::Instant::now() < end {
            if f() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        f()
    }

    fn run(answer: LaunchDecision, delay: Duration, timeout: Duration) -> (GuardReport, Vec<(u32, ProcessAction)>, bool) {
        let fake = Arc::new(Fake { running: Mutex::new(vec![]), log: Mutex::new(vec![]) });
        let cancel = Cancel::new();
        let saw_paused = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let prompt = Answer { decision: answer, delay, cancel: cancel.clone(), saw_paused: saw_paused.clone() };
        let g = LaunchGuard::start_with(
            TaskKind::Import,
            cancel.clone(),
            RunLog::null(),
            Arc::new(prompt),
            fake.clone(),
            Duration::from_millis(20),
            timeout,
        );
        fake.running.lock().unwrap().push(42);
        // Wait for what should happen instead of fixed sleeps: busy CI
        // machines can be slow to schedule the watcher thread.
        assert!(wait_until(|| fake.log.lock().unwrap().len() >= 2), "frozen, then closed or resumed");
        assert!(wait_until(|| !cancel.is_paused()), "the task resumes after the answer");
        // A few more polls, so "isn't asked about again" is really tested.
        std::thread::sleep(Duration::from_millis(100));
        let report = g.report();
        drop(g);
        let log = fake.log.lock().unwrap().clone();
        (report, log, saw_paused.load(Ordering::SeqCst))
    }

    #[test]
    fn cancel_freezes_then_closes() {
        let (rep, log, paused) = run(LaunchDecision::CancelLaunch, Duration::from_millis(100), Duration::from_secs(5));
        assert!(paused);
        assert_eq!(log.first(), Some(&(42, ProcessAction::Suspend)));
        assert!(log.contains(&(42, ProcessAction::Terminate)));
        assert_eq!(rep.launches_cancelled, 1);
        assert!(!rep.opened_anyway);
    }

    #[test]
    fn open_anyway_unfreezes_once() {
        let (rep, log, _) = run(LaunchDecision::OpenAnyway, Duration::from_millis(50), Duration::from_secs(5));
        assert!(log.contains(&(42, ProcessAction::Resume)));
        assert_eq!(log.iter().filter(|(_, a)| *a == ProcessAction::Suspend).count(), 1, "not asked again");
        assert!(rep.opened_anyway);
    }

    #[test]
    fn no_answer_cancels_the_launch() {
        let (rep, log, _) = run(LaunchDecision::OpenAnyway, Duration::from_secs(3), Duration::from_millis(150));
        assert!(log.contains(&(42, ProcessAction::Terminate)));
        assert_eq!(rep.launches_cancelled, 1);
    }

    #[test]
    fn cancelling_the_task_answers_the_question() {
        let cancel = Cancel::new();
        cancel.cancel();
        let prompt = Answer {
            decision: LaunchDecision::OpenAnyway,
            delay: Duration::from_secs(5),
            cancel: cancel.clone(),
            saw_paused: Default::default(),
        };
        let start = std::time::Instant::now();
        assert_eq!(ask_with_timeout(Arc::new(prompt), TaskKind::Import, Duration::from_secs(60), &cancel), LaunchDecision::CancelLaunch);
        assert!(start.elapsed() < Duration::from_secs(3));
    }

    #[cfg(unix)]
    #[test]
    fn real_process_can_be_frozen_and_closed() {
        let mut child = std::process::Command::new("sleep").arg("30").spawn().unwrap();
        let pid = child.id();
        assert!(platform::control_process(pid, ProcessAction::Suspend));
        assert!(platform::control_process(pid, ProcessAction::Resume));
        assert!(platform::control_process(pid, ProcessAction::Terminate));
        let status = child.wait().unwrap();
        assert!(!status.success());
    }
}
