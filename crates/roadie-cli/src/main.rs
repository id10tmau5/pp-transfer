// =============================================================================
// File        : main.rs (roadie-pp command-line tool)
// Project     : Roadie for ProPresenter (https://github.com/id10tmau5/roadie-pp)
// Description : Terminal front-end to the same engine the app uses, on
//               macOS and Windows. Nothing is ever selected by default:
//               every export/import names what it includes. Imports and
//               undos need --yes or typing the confirmation word. --json
//               prints machine-readable results for scripting.
// Author      : Rocky Cooper (id10tmau5)
// Version     : 1.0.0
// Created     : 2026-12-21
// License     : MIT
// =============================================================================

use roadie_core::advisories::{self, Advisory};
use roadie_core::engine::Engine;
use roadie_core::error::{bytes, short_list, RoadieError};
use roadie_core::export::{self, ExportRequest};
use roadie_core::external::{ExternalPlacement, ExternalReference, ReferenceScanner};
use roadie_core::fleet::{self, FleetSnapshot};
use roadie_core::guard::{LaunchDecision, LaunchPrompt, TaskKind};
use roadie_core::import::{self, ImportRequest, PlanOptions};
use roadie_core::model::{ItemCategory, ItemKey, Tier};
use roadie_core::settings::{ConflictPolicy, ExperimentalFeature, ProfileStore, SystemsStore, TransferMode};
use roadie_core::support::{Cancel, Progress, ProgressUpdate};
use roadie_core::{archive, facts, fonts, hardware, layout, scan, validate};
use roadie_core::{disclaimer, recovery, repair, restore};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

const VALUE_FLAGS: [&str; 15] = [
    "--archive",
    "--select",
    "--category",
    "--to",
    "--name",
    "--notes",
    "--policy",
    "--backup-to",
    "--docs-dir",
    "--support-dir",
    "--external-placement",
    "--out",
    "--nickname",
    "--depth",
    "--only",
];

/// What each command takes: (command, most words after `roadie-pp`, its
/// options). Anything else is refused, so a typo, or an option that belongs
/// to another command, never silently changes what a run does.
const COMMANDS: [(&str, usize, &[&str]); 22] = [
    ("scan", 1, &["--external", "--json", "--read-compressed"]),
    ("layout", 1, &["--out", "--depth", "--names", "--read-compressed"]),
    (
        "export",
        1,
        &[
            "--to",
            "--select",
            "--category",
            "--everything",
            "--include-setup",
            "--include-preferences",
            "--include-external",
            "--include-thumbnails",
            "--include-fonts",
            "--include-program-files",
            "--zip",
            "--name",
            "--notes",
            "--dry-run",
            "--read-compressed",
            "--check-license",
            "--yes",
        ],
    ),
    ("verify", 2, &["--json"]),
    ("inspect", 2, &["--json"]),
    (
        "import",
        2,
        &[
            "--select",
            "--category",
            "--everything",
            "--include-setup",
            "--include-preferences",
            "--include-thumbnails",
            "--include-program-files",
            "--policy",
            "--external-placement",
            "--update-links",
            "--backup-to",
            "--dry-run",
            "--yes",
        ],
    ),
    ("readiness", 1, &["--json", "--check-license"]),
    ("fleet snapshot", 2, &["--to", "--nickname"]),
    ("fleet compare", usize::MAX, &["--out"]),
    ("restore list", 2, &["--json"]),
    ("restore show", 3, &["--only", "--json"]),
    ("restore check", 3, &["--only"]),
    ("restore undo", 3, &["--only", "--dry-run", "--yes"]),
    ("restore copy", 3, &["--to", "--with-current", "--only"]),
    ("repair export", 3, &["--check", "--dry-run", "--yes"]),
    ("repair import", 3, &["--archive", "--check", "--dry-run", "--yes"]),
    ("disclaimer", 1, &["--accept"]),
    ("license", 1, &[]),
    ("profiles", 1, &["--json"]),
    ("systems", 1, &["--json"]),
    ("version", 1, &[]),
    ("help", usize::MAX, &[]),
];

/// Options every command takes.
const GLOBAL_OPTIONS: [&str; 5] = ["--docs-dir", "--support-dir", "--accept-disclaimer", "--help", "--version"];

fn is_option(name: &str) -> bool {
    GLOBAL_OPTIONS.contains(&name) || COMMANDS.iter().any(|(_, _, o)| o.contains(&name))
}

/// Parsed command line.
#[derive(Default)]
struct Args {
    positional: Vec<String>,
    flags: BTreeSet<String>,
    values: BTreeMap<String, Vec<String>>,
}

impl Args {
    fn parse(argv: &[String]) -> Result<Args, String> {
        let mut a = Args::default();
        let mut i = 0;
        while i < argv.len() {
            let arg = argv[i].as_str();
            if let Some((flag, value)) = arg.split_once('=').filter(|(f, _)| VALUE_FLAGS.contains(f)) {
                a.values.entry(flag.into()).or_default().push(value.into());
                i += 1;
            } else if VALUE_FLAGS.contains(&arg) {
                // "--name --dry-run" is a forgotten value, not a name.
                let v = argv
                    .get(i + 1)
                    .filter(|v| !(v.len() > 1 && v.starts_with('-')))
                    .ok_or_else(|| format!("{arg} needs a value after it (if the value really starts with a dash, write {arg}=-value)."))?;
                a.values.entry(arg.into()).or_default().push(v.clone());
                i += 2;
            } else if arg.len() > 1 && arg.starts_with('-') {
                let flag = match arg {
                    "-y" => "--yes",
                    "-h" => "--help",
                    "-V" => "--version",
                    _ => arg,
                };
                if !is_option(flag) {
                    return Err(format!("Unknown option {arg} (see `roadie-pp help` for the full list)."));
                }
                a.flags.insert(flag.into());
                i += 1;
            } else {
                a.positional.push(arg.into());
                i += 1;
            }
        }
        Ok(a)
    }
    /// Refuses options and extra words the command doesn't take.
    fn check(&self) -> Result<(), String> {
        let first = self.pos(0).unwrap_or("help");
        let two = match (first, self.pos(1)) {
            ("restore", None) => "restore list".to_string(),
            ("restore" | "repair" | "fleet", Some(second)) => format!("{first} {second}"),
            _ => first.to_string(),
        };
        // Unknown commands get their own message when they're run.
        let Some((name, words, options)) = COMMANDS.iter().find(|(n, _, _)| *n == two) else { return Ok(()) };
        if let Some(extra) = self.positional.get(*words) {
            return Err(format!("\"{extra}\" isn't something `{name}` takes. Paths with spaces need quotes. Nothing was done."));
        }
        let used = self.flags.iter().chain(self.values.keys());
        if let Some(bad) = used.filter(|o| !GLOBAL_OPTIONS.contains(&o.as_str())).find(|o| !options.contains(&o.as_str())) {
            return Err(format!("`{name}` doesn't take {bad}, so nothing was done. See `roadie-pp help`."));
        }
        Ok(())
    }
    fn has(&self, f: &str) -> bool {
        self.flags.contains(f)
    }
    fn all(&self, k: &str) -> Vec<String> {
        self.values.get(k).cloned().unwrap_or_default()
    }
    fn one(&self, k: &str) -> Option<String> {
        self.values.get(k).and_then(|v| v.last().cloned())
    }
    fn pos(&self, i: usize) -> Option<&str> {
        self.positional.get(i).map(String::as_str)
    }
}

/// Exit codes: 1 = it didn't work, 130 = stopped with Ctrl-C.
const FAILED: u8 = 1;
const STOPPED: u8 = 130;

/// An error that should print and exit non-zero.
struct CliError(String, u8);

fn failure(text: impl Into<String>) -> CliError {
    CliError(text.into(), FAILED)
}

impl From<RoadieError> for CliError {
    fn from(e: RoadieError) -> Self {
        let code = if matches!(e, RoadieError::Cancelled | RoadieError::Stopped(_)) { STOPPED } else { FAILED };
        CliError(e.to_string(), code)
    }
}
impl From<std::io::Error> for CliError {
    fn from(e: std::io::Error) -> Self {
        failure(e.to_string())
    }
}
impl From<serde_json::Error> for CliError {
    fn from(e: serde_json::Error) -> Self {
        failure(e.to_string())
    }
}

type R<T> = Result<T, CliError>;

/// True while Roadie waits for an answer with no task running: Ctrl-C then
/// simply quits.
static ASKING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The stop signal shared by everything this run does.
fn stop() -> Cancel {
    static STOP: std::sync::OnceLock<Cancel> = std::sync::OnceLock::new();
    STOP.get_or_init(Cancel::new).clone()
}

/// Ctrl-C stops a task the safe way (partial archives are removed, a
/// half-done import is rolled back). A second Ctrl-C quits at once.
fn stop_on_ctrl_c() {
    let _ = ctrlc::set_handler(|| {
        if ASKING.load(std::sync::atomic::Ordering::SeqCst) || stop().is_cancelled() {
            std::process::exit(i32::from(STOPPED));
        }
        eprintln!("\nStopping safely and cleaning up… (press Ctrl-C again to quit right now)");
        stop().cancel();
    });
}

/// The next line typed by the person, or None after `wait` or once `quit`
/// says so. One thread does all the reading, because a read can't be
/// interrupted: an unanswered question never swallows the next one's answer.
fn read_line(wait: Option<Duration>, quit: impl Fn() -> bool) -> Option<String> {
    use std::sync::mpsc::{Receiver, RecvTimeoutError};
    static LINES: std::sync::OnceLock<std::sync::Mutex<Receiver<String>>> = std::sync::OnceLock::new();
    let lines = LINES.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for line in std::io::stdin().lock().lines().map_while(Result::ok) {
                if tx.send(line.trim().to_string()).is_err() {
                    break;
                }
            }
        });
        std::sync::Mutex::new(rx)
    });
    let lines = lines.lock().unwrap_or_else(|p| p.into_inner());
    // Typed before the question was asked: not an answer to it.
    while lines.try_recv().is_ok() {}
    let start = std::time::Instant::now();
    while !quit() && wait.is_none_or(|w| start.elapsed() < w) {
        match lines.recv_timeout(Duration::from_millis(100)) {
            Ok(line) => return Some(line),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return None,
        }
    }
    None
}

/// An answer to a question asked while no task is running.
fn read_answer() -> String {
    ASKING.store(true, std::sync::atomic::Ordering::SeqCst);
    let line = read_line(None, || false);
    ASKING.store(false, std::sync::atomic::Ordering::SeqCst);
    line.unwrap_or_default()
}

fn usage() -> String {
    let cats: Vec<&str> = ItemCategory::ALL.iter().map(|c| c.as_str()).collect();
    format!(
        "{name} {ver} - move ProPresenter show content between computers (macOS and Windows) safely.

USAGE
  roadie-pp scan [--external] [--json]
  roadie-pp layout [--out report.md] [--depth 3] [--names]
  roadie-pp export --to <folder> (--select <key>... | --category <cat>... | --everything)
                   [--include-setup] [--include-preferences] [--include-external]
                   [--include-thumbnails] [--include-fonts] [--include-program-files]
                   [--zip] [--name <n>] [--notes <t>] [--dry-run]
  roadie-pp verify  <archive.roadie|.zip> [--json]
  roadie-pp inspect <archive> [--json]
  roadie-pp import  <archive> (--select <key>... | --category <cat>... | --everything)
                    --policy <replace|keep|clear|skip>
                    [--include-setup] [--include-preferences] [--include-thumbnails]
                    [--external-placement same|skip|<folder>] [--update-links]
                    [--backup-to <folder>] [--include-program-files] [--dry-run] [--yes]
  roadie-pp readiness [--json]
  roadie-pp fleet snapshot [--to <folder>] [--nickname <name>]
  roadie-pp fleet compare <a.roadiesystem> <b.roadiesystem>... [--out drift.md]
  roadie-pp restore list [--json]
  roadie-pp restore show <id> [--only <filter>]... [--json]
  roadie-pp restore check <id> [--only <filter>]...
  roadie-pp restore undo <id> [--only <filter>]... [--dry-run] [--yes]
  roadie-pp restore copy <id> --to <folder> [--with-current] [--only <filter>]...
  roadie-pp disclaimer [--accept]
  roadie-pp license
  roadie-pp repair export <archive.roadie> [--dry-run] [--yes]
  roadie-pp repair import <restore-id> --archive <archive> [--dry-run] [--yes]
  roadie-pp profiles | systems | version

NOTES
  Nothing is selected unless you say so. Screen/output setup and app preferences
  are only included with --include-setup / --include-preferences (or --everything).
  Keys look like docs/Themes, support/Macros, prefs/<file>.plist (see `scan`).
  ProPresenter 22 keeps the show in support/UserWorkspaces/<name>/... (offered
  folder by folder) or in support/Workspaces (one item: the workspace list and
  local workspace databases). Thumbnail previews are only included with
  --include-thumbnails or when selected, on export and again on import.
  ProPresenter Cloud workspaces, its own program files, Bibles and passwords
  are never copied. Preferences only move Mac to Mac or Windows to Windows, and
  the receiving computer keeps its own show-folder location, identity and
  passwords. Clear out and replace never removes a cloud workspace or this computer's
  own private settings.
  --policy: `keep` adds files that aren't here yet and leaves everything here as
  it is. `replace` also swaps files that differ. `clear` makes each chosen item
  an exact copy of the archive's. `skip` imports nothing from the chosen items.
  The workspace library (support/Workspaces) is kept or swapped as a whole.
  `layout` replaces names people chose with dir-001 unless you pass --names.
  Files ProPresenter uses from outside its folders: `scan --external` lists them,
  `export --include-external` packs them (--everything also does), and on import
  select them with --category external plus --external-placement.
  Every export and import first checks free space on every drive involved and
  stops before changing anything if one is short.
  Categories: {cats}
  `readiness` reports update settings, backups, cloud folders, NDI and more.
  It only reads settings and never changes them.
  `fleet snapshot` saves this computer's state; `fleet compare` lines up several.
  Partial restores: `restore show` numbers every change; pick some with --only
  (a number, a path or key prefix, category:media, type:added, ext:mov,
  drive:<name>). `restore copy` copies originals (and with --with-current the
  current versions) to a folder for inspection and changes nothing.
  Repairs (after ProPresenter was opened during a task; quit it first):
  `repair export` re-copies only the files that changed since the export and
  verifies the whole archive again before swapping it in. `repair import` puts
  back the archive's copy of imported files that changed, in a new restore
  point, then verifies every imported file. --dry-run (or --check) only reports;
  otherwise type REPAIR (or pass --yes). An archive can only be repaired on the
  computer it was made on.
  Ctrl-C stops safely: a partial archive is removed, a half-done import is rolled
  back, and a stopped undo can be finished later. Exit codes: 0 worked, 1 didn't,
  130 stopped with Ctrl-C.
  If ProPresenter starts during an export, import or undo, it's frozen and the
  task pauses. In a terminal: Enter cancels the launch, or type OPEN and then
  I UNDERSTAND to let it open. Without a terminal the launch is cancelled.
  Exports and imports print a time estimate first, then live progress.

EXPERIMENTAL (off unless you pass the flag or turn it on in the app)
  --read-compressed  scans also look inside gzip, zip and LevelDB files
  --include-fonts    pack the font files the show uses (user-installed only)
  --update-links     on import, update links to outside files that land in a new place
  --check-license    readiness (and the notes an export writes) also guess whether
                     ProPresenter is licensed

GLOBAL
  --docs-dir <path> --support-dir <path>  override ProPresenter's folders
  --accept-disclaimer  accept the disclaimer without being asked (for scripts)

DISCLAIMER
  {fine} The first command on a computer shows the full
  disclaimer and asks you to type ACCEPT. Accepting here or in the app counts
  for both. Read it any time with `roadie-pp disclaimer`, and the MIT License
  with `roadie-pp license` ({license_url}).
",
        name = roadie_core::NAME,
        ver = roadie_core::VERSION,
        cats = cats.join(", "),
        fine = disclaimer::FINE_PRINT,
        license_url = disclaimer::LICENSE_URL
    )
}

// MARK: - Output helpers -------------------------------------------------------------

/// "1:05" / "1:02:05" for seconds.
fn clock(secs: f64) -> String {
    let s = secs.max(0.0).round() as u64;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

/// Progress on stderr: one updating line in a terminal, plain lines
/// otherwise. Shows the whole task's progress when there's a time plan,
/// plus speed, elapsed time and time left.
fn reporter() -> Progress {
    let tty = std::io::stderr().is_terminal();
    let last_plain = std::sync::Mutex::new(std::time::Instant::now() - std::time::Duration::from_secs(10));
    Progress::new(move |u: &ProgressUpdate| {
        let step = if u.bytes_total > 0 {
            Some(u.bytes_done as f64 / u.bytes_total as f64)
        } else if u.files_total > 0 {
            Some(u.files_done as f64 / u.files_total as f64)
        } else {
            None
        };
        let pct = |f: Option<f64>| f.map(|f| format!("{:5.1}%", (f * 100.0).min(100.0))).unwrap_or_else(|| "  ... ".into());
        let mut line = match u.overall {
            Some(o) => format!("{} overall | {}: {}  {}/{} files", pct(Some(o)), u.phase_title, pct(step), u.files_done, u.files_total),
            None => format!("{}: {}  {}/{} files", u.phase_title, pct(step), u.files_done, u.files_total),
        };
        if let Some(bps) = u.bytes_per_sec {
            line.push_str(&format!("  {}/s", bytes(bps as u64)));
        }
        line.push_str(&format!("  elapsed {}", clock(u.elapsed_secs)));
        if let Some(eta) = u.eta_secs {
            line.push_str(&format!("  about {} left", clock(eta)));
        }
        let mut e = std::io::stderr();
        if tty {
            let _ = write!(e, "\r\x1b[2K{line}");
        } else {
            // Plain output (logs, pipes): at most one line every 2 seconds.
            let mut t = last_plain.lock().unwrap_or_else(|p| p.into_inner());
            if t.elapsed().as_secs_f64() >= 2.0 || step.is_some_and(|f| f >= 1.0) {
                *t = std::time::Instant::now();
                let _ = writeln!(e, "{line}");
            }
        }
        let _ = e.flush();
    })
}

fn print_estimate(label: &str, est: &roadie_core::speed::Estimate) {
    let basis = match est.basis {
        roadie_core::speed::Basis::History => "from earlier runs on these drives",
        roadie_core::speed::Basis::QuickTest => "from a quick speed test",
        roadie_core::speed::Basis::Assumed => "typical speeds; it gets more accurate after the first run",
    };
    println!("{label}: {} ({basis})", roadie_core::speed::range_text(est.low_secs, est.high_secs));
    for n in &est.notes {
        println!("  Note: {n}");
    }
}

fn end_progress() {
    if std::io::stderr().is_terminal() {
        eprintln!();
    }
}

fn print_advisories(list: &[Advisory]) {
    for a in advisories::visible(list, &BTreeSet::new()) {
        println!("[{}] {}\n    {}", a.severity.title().to_uppercase(), a.title, a.detail);
    }
}

fn json<T: serde::Serialize>(v: &T) -> R<()> {
    println!("{}", serde_json::to_string_pretty(v)?);
    Ok(())
}

fn confirm(word: &str, yes: bool) -> bool {
    if yes {
        return true;
    }
    if !std::io::stdin().is_terminal() {
        eprintln!("Refusing to continue without --yes (not an interactive terminal).");
        return false;
    }
    print!("Type {word} to continue: ");
    let _ = std::io::stdout().flush();
    read_answer() == word
}

// MARK: - ProPresenter launched mid-task ---------------------------------------------------

/// Asks in the terminal; without a terminal the engine's default (cancel the
/// launch) applies.
struct TerminalPrompt;

impl LaunchPrompt for TerminalPrompt {
    fn ask(&self, task: TaskKind, timeout: Duration) -> LaunchDecision {
        let w = task.word();
        eprintln!("\n\n!! ProPresenter was just opened while Roadie is running an {w}.");
        eprintln!("   Roadie froze it before it finished opening and paused the {w}. Opening it now isn't advised.");
        eprintln!("   Press Enter to CANCEL THE LAUNCH (recommended): ProPresenter closes and the {w} carries on.");
        eprintln!("   Type OPEN to open it anyway. (No answer in {} min cancels the launch.)", timeout.as_secs() / 60);
        // Ctrl-C here stops the task (and closes ProPresenter), as always.
        let start = std::time::Instant::now();
        let answer = || read_line(Some(timeout.saturating_sub(start.elapsed())), || stop().is_cancelled()).unwrap_or_default();
        if answer() != "OPEN" {
            eprintln!("   Launch cancelled. Carrying on.");
            return LaunchDecision::CancelLaunch;
        }
        eprintln!("\n   At your own risk: {}", task.risk());
        eprintln!("   Any change made in ProPresenter now (presentations, playlists, settings, preferences) can corrupt the {w}, so it may have to be repeated from scratch, or the working setup may need a partial or full restore.");
        eprintln!("   Type I UNDERSTAND to open ProPresenter anyway, or press Enter to cancel the launch.");
        if answer() == "I UNDERSTAND" {
            eprintln!("   Opening ProPresenter. The {w} carries on. Look, but don't change anything until it finishes.");
            LaunchDecision::OpenAnyway
        } else {
            eprintln!("   Launch cancelled. Carrying on.");
            LaunchDecision::CancelLaunch
        }
    }
}

// MARK: - Engine and selection ---------------------------------------------------------

/// Shows the disclaimer, and records acceptance when asked to.
fn cmd_disclaimer(a: &Args) -> R<()> {
    let mut e = Engine::for_this_computer();
    print!("{}", disclaimer::plain_text());
    match &e.settings.disclaimer_accepted_at {
        Some(at) if e.settings.disclaimer_accepted() => println!("Accepted on this computer: {at}"),
        _ if a.has("--accept-disclaimer") || a.has("--accept") => {
            e.settings.accept_disclaimer();
            e.settings.save(&e.paths)?;
            println!("Accepted.");
        }
        _ => println!("Not accepted yet on this computer. Run `roadie-pp disclaimer --accept` to accept it."),
    }
    Ok(())
}

/// Before the first real command on a computer: show the disclaimer and ask
/// for ACCEPT (or take --accept-disclaimer, for scripts). Accepting here or
/// in the app counts for both.
fn ensure_disclaimer(e: &mut Engine, a: &Args) -> R<()> {
    if e.settings.disclaimer_accepted() {
        return Ok(());
    }
    // On stderr, so --json output stays clean.
    eprint!("{}", disclaimer::plain_text());
    let ok = if a.has("--accept-disclaimer") {
        true
    } else if !std::io::stdin().is_terminal() {
        return Err(failure(
            "The disclaimer above hasn't been accepted on this computer yet. Run `roadie-pp disclaimer --accept`, or pass --accept-disclaimer.",
        ));
    } else {
        eprint!("Type ACCEPT to accept and continue: ");
        let _ = std::io::stderr().flush();
        read_answer() == "ACCEPT"
    };
    if !ok {
        return Err(failure("Not accepted, so nothing was done."));
    }
    e.settings.accept_disclaimer();
    e.settings.save(&e.paths)?;
    eprintln!("Accepted. You won't be asked again on this computer.\n");
    Ok(())
}

fn make_engine(a: &Args) -> Engine {
    let mut e = Engine::for_this_computer();
    if std::io::stdin().is_terminal() {
        e.launch_prompt = Some(std::sync::Arc::new(TerminalPrompt));
    }
    if let Some(d) = a.one("--docs-dir") {
        e.locations.docs = PathBuf::from(d);
    }
    if let Some(s) = a.one("--support-dir") {
        e.locations.support = PathBuf::from(s);
    }
    e
}

/// An explicit selection; never defaults to anything. Thumbnail previews
/// are only included when named (--include-thumbnails, --select or
/// --category thumbnails), and stay chosen even inside a chosen workspace.
fn selection(a: &Args, available: &[(ItemKey, ItemCategory)]) -> R<Vec<ItemKey>> {
    let mut keys = Vec::new();
    if a.has("--everything") {
        keys.extend(available.iter().filter(|(_, c)| !c.is_optional()).map(|(k, _)| k.clone()));
    }
    if a.has("--include-thumbnails") {
        keys.extend(available.iter().filter(|(_, c)| *c == ItemCategory::Thumbnails).map(|(k, _)| k.clone()));
    }
    for s in a.all("--select") {
        keys.push(ItemKey::parse(&s)?);
    }
    for c in a.all("--category") {
        let cat = ItemCategory::parse(&c).ok_or_else(|| failure(format!("Unknown category {c}")))?;
        keys.extend(available.iter().filter(|(_, k)| *k == cat).map(|(k, _)| k.clone()));
    }
    if a.has("--include-setup") {
        keys.extend(available.iter().filter(|(_, c)| c.tier() == Tier::Setup).map(|(k, _)| k.clone()));
    }
    if a.has("--include-preferences") {
        keys.extend(available.iter().filter(|(_, c)| c.tier() == Tier::Preferences).map(|(k, _)| k.clone()));
    }
    let (thumbs, rest): (Vec<ItemKey>, Vec<ItemKey>) =
        keys.into_iter().partition(|k| roadie_core::scan::category_for(k) == ItemCategory::Thumbnails);
    let mut out = ItemKey::normalize(&rest);
    for t in ItemKey::normalize(&thumbs) {
        if !out.contains(&t) {
            out.push(t);
        }
    }
    Ok(out)
}

fn nothing_selected() -> CliError {
    failure("Nothing selected. Use --select, --category or --everything (see `roadie-pp scan`).")
}

// MARK: - Commands ------------------------------------------------------------------------

fn cmd_scan(e: &Engine, a: &Args) -> R<()> {
    let items = scan::scan_live(&e.locations);
    if a.has("--json") {
        return json(&items);
    }
    println!("Data folder   : {}", e.locations.docs.display());
    println!("Support folder: {}", e.locations.support.display());
    println!();
    // Widest key decides the column, so long workspace keys stay lined up.
    let width = items.iter().map(|i| i.key.to_string().chars().count()).max().unwrap_or(0).max(20);
    for i in &items {
        let flag = if i.category.tier() != Tier::Content {
            '!'
        } else if i.category.is_optional() {
            '~'
        } else {
            ' '
        };
        println!("{flag} {:<width$} {:>10}  {}", i.key.to_string(), bytes(i.bytes), i.category.title());
    }
    println!("\n! = screen/output setup or app preferences (only with --include-setup / --include-preferences)");
    println!("~ = left out unless asked for (--include-thumbnails): preview images only");
    for note in scan::not_offered(&e.locations) {
        println!("Note: {}", note.text);
    }
    Ok(())
}

fn scan_external(e: &Engine, a: &Args) -> R<roadie_core::external::ExternalScanResult> {
    let mut s = ReferenceScanner::new(&e.locations);
    s.expand_compressed = a.has("--read-compressed") || e.settings.is_on(ExperimentalFeature::ReadCompressed);
    let r = s.scan(&reporter(), &stop())?;
    end_progress();
    Ok(r)
}

fn cmd_scan_external(e: &Engine, a: &Args) -> R<()> {
    let r = scan_external(e, a)?;
    if a.has("--json") {
        return json(&r);
    }
    println!("Scanned {} ProPresenter files; {} outside path(s) referenced.\n", r.scanned_files, r.references.len());
    for x in &r.references {
        let state = if x.exists { bytes(x.size) } else { "MISSING".into() };
        let by: Vec<&str> = x.referenced_by.iter().take(3).map(String::as_str).collect();
        println!(
            "{} {}\n    {} / {}  [{state}]  used by {}",
            if x.exists { ' ' } else { '!' },
            x.original_path,
            x.location_title(),
            x.relative_path,
            by.join(", ")
        );
    }
    Ok(())
}

fn cmd_layout(e: &Engine, a: &Args) -> R<()> {
    let ext = scan_external(e, a).ok();
    let depth = match a.one("--depth") {
        None => 3,
        Some(d) => d.parse().map_err(|_| failure(format!("--depth needs a whole number, not \"{d}\".")))?,
    };
    let report = layout::generate(&e.locations, e.snapshot(), depth, ext.as_ref(), a.has("--names"));
    match a.one("--out") {
        Some(out) => {
            std::fs::write(&out, report)?;
            println!("Wrote {out}");
        }
        None => print!("{report}"),
    }
    Ok(())
}

fn cmd_export(e: &Engine, a: &Args) -> R<()> {
    let to = a.one("--to").ok_or_else(|| failure("export needs --to <folder>"))?;
    let catalog: Vec<(ItemKey, ItemCategory)> = scan::scan_live(&e.locations).into_iter().map(|i| (i.key, i.category)).collect();
    let keys = selection(a, &catalog)?;
    let with_external = a.has("--include-external") || a.has("--everything");
    let with_fonts = a.has("--include-fonts");
    if keys.is_empty() && !with_external && !with_fonts {
        return Err(nothing_selected());
    }
    let mut refs: Vec<ExternalReference> = Vec::new();
    if with_external {
        refs = scan_external(e, a)?
            .references
            .into_iter()
            .map(|mut r| {
                r.included = r.exists && (!r.is_program || a.has("--include-program-files"));
                r
            })
            .collect();
        println!(
            "Including {} file(s)/folder(s) from outside ProPresenter's folders ({} already missing).",
            refs.iter().filter(|r| r.included).count(),
            refs.iter().filter(|r| !r.exists).count()
        );
        for r in refs.iter().filter(|r| r.exists && !r.included) {
            println!("  Left out (it is, or holds, a program or script): {}", r.original_path);
        }
        if refs.iter().any(|r| r.exists && !r.included) {
            println!("  Add --include-program-files to bring those too.");
        }
    }
    let extras = facts::show_extras(e, a.has("--read-compressed"), a.has("--check-license"), &reporter(), &stop());
    end_progress();
    if with_fonts {
        let f = fonts::references(extras.used_fonts.as_deref().unwrap_or(&[]), true);
        println!("Including {} font file(s) the show uses. Check that their licenses allow copying.", f.len());
        refs.extend(f);
    }
    let mut req = ExportRequest::new(keys, output_folder(&to, a.has("--dry-run"))?);
    req.package_name = a.one("--name");
    req.notes = a.one("--notes");
    req.also_zip = a.has("--zip");
    req.dry_run = a.has("--dry-run");
    req.mode = if a.has("--everything") { TransferMode::Everything } else { TransferMode::Advanced };
    req.external_references = refs;
    req.extras = Some(extras);

    let pf = export::preflight(e, &req, &roadie_core::support::RunLog::null(), &stop())?;
    println!("Exporting {} item(s), {} files, {}:", pf.items.len(), pf.total_files, bytes(pf.total_bytes));
    for i in &pf.items {
        println!("  {} {}", if i.category.tier() == Tier::Content { ' ' } else { '!' }, i.key);
    }
    for d in &pf.space.drives {
        println!(
            "Space: {} needs about {} ({}), {} free",
            d.example_path,
            bytes(d.needed_with_margin),
            d.purposes.join(", "),
            d.available.map(bytes).unwrap_or_else(|| "unknown".into())
        );
    }
    print_advisories(&pf.advisories);
    print_estimate("Estimated time", &pf.estimate);
    let r = export::run(e, &req, &reporter(), &stop())?;
    end_progress();
    if r.dry_run {
        println!("Dry run complete. Nothing was written. Log: {}", r.log.display());
    } else {
        println!("Created: {}", r.package.as_deref().unwrap_or(Path::new("?")).display());
        if r.guard.opened_anyway || !r.changed_during.is_empty() {
            println!("!! ProPresenter was open during the export, or files changed while being copied.");
            for c in &r.changed_during {
                println!("   changed while copying: {c}");
            }
            println!(
                "   Quit ProPresenter, then run: roadie-pp repair export \"{}\"",
                r.package.as_deref().unwrap_or(Path::new("?")).display()
            );
        }
        if let Some(z) = &r.zip {
            println!("Zip copy: {}", z.display());
        }
        if let Some(why) = &r.zip_problem {
            println!("!! No .zip copy: {why}. The archive itself is complete and verified.");
        }
        println!("Log: {}", r.log.display());
        if stop().is_cancelled() {
            return Err(CliError("Stopped after the archive was finished.".into(), STOPPED));
        }
    }
    Ok(())
}

/// A folder given with --to: its last part is created if it's missing (not
/// on a dry run, which writes nothing).
fn output_folder(path: &str, dry_run: bool) -> R<PathBuf> {
    let p = PathBuf::from(path);
    if p.exists() {
        return Ok(p);
    }
    let parent = p.parent().filter(|x| !x.as_os_str().is_empty()).unwrap_or(Path::new("."));
    if !parent.is_dir() {
        return Err(failure(format!("The folder \"{}\" doesn't exist. Check the path, or that the drive is connected.", parent.display())));
    }
    if dry_run {
        return Err(failure(format!(
            "The folder \"{path}\" doesn't exist yet. A real run creates it; for a dry run, give one that exists."
        )));
    }
    std::fs::create_dir(&p).map_err(|e| failure(format!("Couldn't create \"{path}\": {e}")))?;
    Ok(p)
}

fn open_archive(e: &Engine, path: Option<&str>) -> R<validate::ValidatedArchive> {
    let p = path.ok_or_else(|| failure("Give the archive path."))?;
    let v = validate::open(e, Path::new(p), &reporter(), &stop())?;
    end_progress();
    Ok(v)
}

fn archive_folder(v: &validate::ValidatedArchive) -> Option<PathBuf> {
    v.original.parent().map(Path::to_path_buf)
}

fn cmd_inspect(e: &Engine, a: &Args) -> R<()> {
    let v = open_archive(e, a.pos(1))?;
    let local = e.snapshot();
    let comps = advisories::version_comparisons(&v.manifest.source, local);
    let mut adv = advisories::versions(&v.manifest.source, local);
    let cats: BTreeSet<ItemCategory> = v.manifest.items.iter().map(|i| i.category).collect();
    adv.extend(advisories::cross_platform(v.manifest.source.platform, local.platform, &cats));
    adv.extend(advisories::show_extras(&v.manifest, &facts::local(e, archive_folder(&v))));
    adv.extend(advisories::program_files(&v.program_files));
    if a.has("--json") {
        return json(
            &serde_json::json!({ "manifest": v.manifest, "versions": comps, "advisories": adv, "ignoredSystemFiles": v.clutter, "verified": true }),
        );
    }
    print!("{}", archive::provenance(&v.manifest));
    for c in &comps {
        println!("{}: source {} | this computer {} -> {:?}", c.label, c.source_text, c.local_text, c.difference);
    }
    print_advisories(&adv);
    println!("\nChecksums verified for all {} files.", v.manifest.total_files);
    if !v.clutter.is_empty() {
        println!("Ignored {} file(s) the system added to the archive: {}", v.clutter.len(), short_list(&v.clutter));
    }
    Ok(())
}

/// What an import can choose from, by the archive's own list.
fn listed(m: &archive::Manifest) -> Vec<(ItemKey, ItemCategory)> {
    m.items.iter().map(|i| (i.key.clone(), i.category)).collect()
}

const NEEDS_PLACEMENT: &str =
    "This selection includes files from outside ProPresenter's folders. Add --external-placement same|skip|<folder>.";

fn cmd_import(e: &Engine, a: &Args) -> R<()> {
    let policy = match a.one("--policy").as_deref() {
        Some("replace") => ConflictPolicy::Replace,
        Some("keep") => ConflictPolicy::KeepExisting,
        Some("clear") => ConflictPolicy::ClearAndReplace,
        Some("skip") => ConflictPolicy::Skip,
        _ => return Err(failure("import needs --policy replace|keep|clear|skip (what to do with files that already exist).")),
    };
    // Checking a big archive takes minutes: say what's missing before that.
    if let Some(m) = a.pos(1).and_then(|p| validate::peek(Path::new(p))).filter(|_| a.one("--external-placement").is_none()) {
        if selection(a, &listed(&m)).is_ok_and(|k| k.iter().any(|k| k.root == roadie_core::model::Root::External)) {
            return Err(failure(NEEDS_PLACEMENT));
        }
    }
    let v = open_archive(e, a.pos(1))?;
    let mut available = listed(&v.manifest);
    available.extend(v.nested_thumbnails().into_iter().map(|k| (k, ItemCategory::Thumbnails)));
    let mut keys = selection(a, &available)?;
    // --everything from another kind of computer: preferences can't come
    // along (they only work Mac to Mac or Windows to Windows), so they're
    // left out with a note, the way the app does. Asked for by name, the
    // plan still refuses them with the reason.
    if a.has("--everything") && v.manifest.source.platform != roadie_core::model::Platform::current() {
        let before = keys.len();
        keys.retain(|k| v.manifest.item_containing(k).is_none_or(|i| i.category != ItemCategory::Preferences));
        if keys.len() != before {
            eprintln!("Note: app preferences are left out: they only move between computers of the same kind.");
        }
    }
    if keys.is_empty() {
        return Err(nothing_selected());
    }
    let mut opts = PlanOptions::new(policy, e.locations.home.clone());
    opts.include_program_files = a.has("--include-program-files");
    opts.include_thumbnails = a.has("--include-thumbnails");
    let groups: Vec<String> = keys
        .iter()
        .filter_map(|k| v.manifest.item_containing(k))
        .filter(|i| i.key.root == roadie_core::model::Root::External)
        .map(|i| i.key.to_string())
        .collect();
    if !groups.is_empty() {
        let choice = a.one("--external-placement").ok_or_else(|| failure(NEEDS_PLACEMENT))?;
        let placement = match choice.as_str() {
            "same" => ExternalPlacement::SameLocation,
            "skip" => ExternalPlacement::Skip,
            folder => {
                opts.external.chosen_folder = Some(PathBuf::from(folder));
                ExternalPlacement::ChosenFolder
            }
        };
        for g in groups {
            opts.external.placements.insert(g, placement);
        }
    }
    if policy == ConflictPolicy::Skip && !a.has("--dry-run") {
        return Err(failure(
            "--policy skip leaves every chosen item out, so there's nothing to import. To add only what's missing here, use --policy keep.",
        ));
    }
    let plan = import::plan(e, &v, &keys, &opts, &reporter(), &stop())?;
    end_progress();
    let known = SystemsStore::new(&e.paths).find(&v.manifest.source.system_id());
    let adv = import::review_advisories(e, &v, &plan, &facts::local(e, archive_folder(&v)), known.as_ref());
    println!("From {}, created {} (UTC).", v.manifest.source.computer_name, v.manifest.created_at);
    for c in advisories::version_comparisons(&v.manifest.source, e.snapshot()) {
        println!("{}: source {} | this computer {} -> {:?}", c.label, c.source_text, c.local_text, c.difference);
    }
    print_advisories(&adv);
    let left_out: Vec<String> = [&plan.unplaced, &plan.in_the_way, &plan.library_incomplete].into_iter().flatten().cloned().collect();
    println!("\nPLAN");
    for g in &plan.groups {
        println!("  {} [{}]: {}", g.key, g.policy.title(), g.action_summary());
    }
    println!(
        "  Total: write {} file(s), {}; {} original(s) kept in a restore point.",
        plan.write_count(),
        bytes(plan.write_bytes()),
        plan.displaced_count()
    );
    let backup = a.one("--backup-to").map(PathBuf::from);
    let report = import::check_space(e, &plan, backup.as_deref());
    for d in &report.drives {
        println!(
            "  Space: {} needs about {} ({}), {} free{}",
            d.example_path,
            bytes(d.needed_with_margin),
            d.purposes.join(", "),
            d.available.map(bytes).unwrap_or_else(|| "unknown".into()),
            if d.ok { "" } else { "  <-- NOT ENOUGH" }
        );
    }
    print_estimate("  Estimated time", &import::estimate(e, &v, &plan, backup.as_deref(), !a.has("--dry-run")));
    let risky: Vec<String> = keys.iter().filter(|k| scan::category_for(k).tier() != Tier::Content).map(|k| k.to_string()).collect();
    if !risky.is_empty() {
        println!("\n!! Includes screen/output setup or preferences: {}", risky.join(", "));
    }
    let dry = a.has("--dry-run");
    if let Some(b) = advisories::blocker(&adv).filter(|_| !dry) {
        return Err(failure(format!("{}. {}", b.title, b.detail)));
    }
    if !dry && !left_out.is_empty() && plan.write_count() == 0 {
        return Err(failure(format!("Nothing you chose can be imported (see the warnings above): {}", short_list(&left_out))));
    }
    if !dry && !confirm("IMPORT", a.has("--yes")) {
        return Err(failure("Cancelled. Nothing changed."));
    }
    let req = ImportRequest { archive: &v, plan, extra_backup_folder: backup, dry_run: dry, relink_links: a.has("--update-links") };
    let r = import::run(e, &req, &reporter(), &stop())?;
    end_progress();
    if r.dry_run {
        for s in &r.summary {
            println!("{s}");
        }
        println!("Dry run complete. Nothing was changed. Log: {}", r.log.display());
        return Ok(());
    }
    let id = r.restore_point.as_ref().map(|i| i.id.clone()).unwrap_or_else(|| "-".into());
    println!("Imported {} file(s). Restore point: {id}", r.written);
    println!("Undo any time: roadie-pp restore undo {id}");
    if !left_out.is_empty() {
        println!("!! Not imported (see the warnings above): {}", short_list(&left_out));
    }
    if let Some(b) = &r.backup_package {
        println!("Extra backup: {}", b.display());
    }
    if let Some(s) = &r.relink {
        println!(
            "Links updated in {} file(s) ({} link(s)); {} left as they are.",
            s.updated_files.len(),
            s.links_changed,
            s.not_updated.len()
        );
        for n in s.not_updated.iter().take(20) {
            println!("  not updated: {n}");
        }
    }
    if e.settings.rehearsal_reminder {
        println!("\nReminder: open ProPresenter and run through the service once before it counts.");
    }
    println!("Log: {}", r.log.display());
    Ok(())
}

fn cmd_readiness(e: &Engine, a: &Args) -> R<()> {
    let r = facts::readiness(e, a.has("--check-license"));
    if a.has("--json") {
        return json(&r);
    }
    let mut items = r.items.clone();
    items.sort_by_key(|i| i.status);
    for i in &items {
        println!("[{}] {}: {}", i.status.title(), i.title, i.summary);
        if let Some(d) = &i.detail {
            for l in d.lines() {
                println!("    {l}");
            }
        }
        if let Some(h) = &i.how_to_change {
            println!("    Change it in: {h}");
        }
    }
    println!("\nRoadie only reads these settings; it never changes them.");
    Ok(())
}

fn cmd_fleet(e: &Engine, a: &Args) -> R<()> {
    match a.pos(1).unwrap_or("") {
        "snapshot" => {
            let snap = FleetSnapshot::new(a.one("--nickname"), e.snapshot().clone(), hardware::capture(), Some(facts::readiness(e, false)));
            let folder = a.one("--to").map(PathBuf::from).unwrap_or_else(|| e.paths.fleet());
            std::fs::create_dir_all(&folder)?;
            println!("Saved {}", snap.save(&folder)?.display());
            Ok(())
        }
        "compare" => {
            let files: Vec<&String> = a.positional.iter().skip(2).collect();
            if files.len() < 2 {
                return Err(failure("fleet compare needs at least two .roadiesystem files"));
            }
            let snaps = files.iter().map(|f| FleetSnapshot::load(Path::new(f))).collect::<Result<Vec<_>, _>>()?;
            let table = fleet::markdown(&snaps);
            match a.one("--out") {
                Some(out) => {
                    std::fs::write(&out, table)?;
                    println!("Wrote {out}");
                }
                None => print!("{table}"),
            }
            Ok(())
        }
        _ => Err(failure("Use `fleet snapshot` or `fleet compare <files...>`.")),
    }
}

fn suggestion_text(s: repair::Suggestion) -> &'static str {
    match s {
        repair::Suggestion::NothingToDo => "Nothing to repair.",
        repair::Suggestion::Repair => "Suggested: repair just these files.",
        repair::Suggestion::FullRetry => "Suggested: redo the whole task (most of it changed).",
    }
}

fn cmd_repair(e: &Engine, a: &Args) -> R<()> {
    let cancel = stop();
    match a.pos(1) {
        Some("export") => {
            let pkg = PathBuf::from(a.pos(2).ok_or_else(|| failure("repair export needs a .roadie folder"))?);
            let req = repair::request_from_archive(e, &pkg, &reporter(), &cancel)?;
            println!("Checking every file against the archive (reads only)…");
            let c = repair::check_export(e, &pkg, &req, None, &reporter(), &cancel)?;
            for (list, what) in [(&c.changed, "changed"), (&c.added, "new"), (&c.removed, "removed")] {
                for x in list.iter() {
                    println!("  {what:<8} {x}");
                }
            }
            println!(
                "{} of {} file(s) to redo ({}). {}",
                c.changed.len() + c.added.len(),
                c.total_files,
                bytes(c.redo_bytes),
                suggestion_text(c.suggestion)
            );
            print_estimate("Repair", &c.repair_estimate);
            print_estimate("Whole export", &c.full_estimate);
            if a.has("--check") || a.has("--dry-run") || c.suggestion == repair::Suggestion::NothingToDo {
                return Ok(());
            }
            if !confirm("REPAIR", a.has("--yes")) {
                return Err(failure("Cancelled. Nothing changed."));
            }
            let r = repair::repair_export(e, &pkg, &req, None, &reporter(), &cancel)?;
            println!("Repaired: {} file(s) redone, {} removed; all {} verified. {}", r.redone, r.removed, r.verified, r.package.display());
            Ok(())
        }
        Some("import") => {
            let id = a.pos(2).ok_or_else(|| failure("repair import needs a restore point id (see `restore list`)"))?;
            let path = a.one("--archive").ok_or_else(|| failure("repair import needs --archive <the archive that was imported>"))?;
            let archive = validate::open(e, Path::new(&path), &reporter(), &cancel)?;
            let c = repair::check_import(e, &archive, id, &reporter(), &cancel)?;
            for i in &c.items {
                println!(
                    "  {:<10} {}{}",
                    format!("{:?}", i.problem),
                    i.display_path,
                    if i.repairable { "" } else { "  (can't repair: use undo)" }
                );
            }
            println!("{} of {} imported file(s) differ. {}", c.items.len(), c.checked, suggestion_text(c.suggestion));
            print_estimate("Repair", &c.repair_estimate);
            if a.has("--check") || a.has("--dry-run") || c.items.is_empty() {
                return Ok(());
            }
            if c.items.iter().all(|i| !i.repairable) {
                return Err(failure("None of these can be repaired. Undo the import instead."));
            }
            if !confirm("REPAIR", a.has("--yes")) {
                return Err(failure("Cancelled. Nothing changed."));
            }
            let r = repair::repair_import(e, &archive, id, &reporter(), &cancel)?;
            println!(
                "Repaired {} file(s); all {} imported files verified. Undo the repair with: roadie-pp restore undo {}",
                r.repaired, r.verified, r.restore_point.id
            );
            Ok(())
        }
        _ => Err(failure("repair export <archive.roadie> | repair import <restore-id> --archive <archive>")),
    }
}

fn cmd_restore(e: &Engine, a: &Args) -> R<()> {
    let store = e.paths.restore_points();
    match a.pos(1).unwrap_or("list") {
        "list" => {
            let list = restore::list(&store);
            if a.has("--json") {
                return json(&list);
            }
            if list.is_empty() {
                println!("No restore points yet.");
            }
            for i in &list {
                println!("{}  [{:?}]  {}  {} change(s)", i.id, i.status, i.title, i.change_count);
            }
            if !restore::interrupted(&store).is_empty() {
                println!("\n!! Something was interrupted. Undo the \"InProgress\" restore point: an import is put back as it was, and a half-done undo is finished.");
            }
            Ok(())
        }
        "show" => {
            let id = a.pos(2).ok_or_else(|| failure("restore show needs an id (see `restore list`)"))?;
            let c = recovery::contents(e, id)?;
            let picked = pick_changes(&c, &a.all("--only"))?;
            let list: Vec<&recovery::ChangeItem> =
                c.changes.iter().filter(|x| picked.as_ref().is_none_or(|p| p.contains(&x.seq))).collect();
            if a.has("--json") {
                return json(&list);
            }
            println!("{}  [{:?}]  {}", c.info.id, c.info.status, c.info.title);
            for x in list {
                println!(
                    "{:>6}  {:<24} {:<52} {:>10}  {}{}",
                    x.seq,
                    x.kind.title(),
                    x.display_path,
                    if x.meta.is_dir { format!("{} files", x.meta.file_count) } else { bytes(x.meta.size) },
                    x.meta.drive,
                    if x.reverted { "  (already undone)" } else { "" }
                );
            }
            println!("\nPick with --only: a number, a path or key prefix, or category:<name>, type:<replaced|removed|added|folder|preferences|font>, ext:<extension>, drive:<name>.");
            Ok(())
        }
        "check" | "undo" | "copy" => {
            let sub = a.pos(1).unwrap_or_default().to_string();
            let id = a.pos(2).ok_or_else(|| failure(format!("restore {sub} needs an id (see `restore list`)")))?;
            let c = recovery::contents(e, id)?;
            let picked = pick_changes(&c, &a.all("--only"))?;
            if picked.as_ref().is_some_and(|p| p.is_empty()) {
                return Err(failure("Nothing matches --only."));
            }
            if sub == "copy" {
                let to = a.one("--to").ok_or_else(|| failure("restore copy needs --to <folder>"))?;
                let to = output_folder(&to, false)?;
                let r = recovery::extract(e, id, picked.as_ref(), Path::new(&to), a.has("--with-current"), &reporter(), &stop())?;
                end_progress();
                println!(
                    "Copied {} original(s) and {} current file(s) ({}) to {}",
                    r.originals,
                    r.current,
                    bytes(r.bytes),
                    r.folder.display()
                );
                println!("Nothing in ProPresenter was changed.");
                return Ok(());
            }
            let conflicts = recovery::check(e, id, picked.as_ref(), &reporter(), &stop())?;
            end_progress();
            for x in &conflicts {
                println!("!! {}\n   {}", x.path, x.problem.explanation());
            }
            if sub == "check" {
                if conflicts.is_empty() {
                    println!("No problems: everything chosen can be undone cleanly.");
                }
                return Ok(());
            }
            // Undoing an interrupted undo finishes it, so show what's left there.
            let (target, chosen) = restore::undo_scope(&store, id, picked.as_ref())?;
            let c = if target == id { c } else { recovery::contents(e, &target)? };
            let left: Vec<&recovery::ChangeItem> = c.left_to_undo(chosen.as_ref());
            println!("Undo {} change(s){}.", left.len(), if picked.is_some() { " (partial)" } else { "" });
            if target != id {
                println!("This finishes the interrupted undo of {target}.");
            }
            if a.has("--dry-run") {
                restore::check_undo_space(e, &target, chosen.as_ref())?;
                for x in left {
                    println!("  would undo {:>5}  {:<24} {}", x.seq, x.kind.title(), x.display_path);
                }
                println!("Dry run complete. Nothing was changed.");
                return Ok(());
            }
            if !confirm("UNDO", a.has("--yes")) {
                return Err(failure("Cancelled."));
            }
            let info = restore::revert_selected(e, id, picked.as_ref(), &reporter(), &stop())?;
            end_progress();
            println!("Undone. The undo itself is restore point {} (undo that to redo).", info.id);
            Ok(())
        }
        other => Err(failure(format!("Unknown restore command {other}"))),
    }
}

/// Turns --only filters into journal numbers (None = everything).
fn pick_changes(c: &recovery::RestoreContents, only: &[String]) -> R<Option<BTreeSet<u64>>> {
    if only.is_empty() {
        return Ok(None);
    }
    let mut out = BTreeSet::new();
    for f in only {
        let (field, value) = f.split_once(':').filter(|(k, _)| ["category", "type", "ext", "drive"].contains(k)).unwrap_or(("", f));
        let value_l = value.to_lowercase();
        for x in &c.changes {
            let kind = format!("{:?}", x.kind).to_lowercase();
            let hit = match field {
                "category" => x.category.as_deref() == Some(value_l.as_str()),
                "type" => {
                    kind.starts_with(&value_l)
                        || (value_l == "folder" && kind == "folderremoved")
                        || (value_l == "font" && kind == "fontregistration")
                }
                "ext" => x.extension == value_l.trim_start_matches('.'),
                "drive" => x.meta.drive.to_lowercase() == value_l,
                _ => {
                    value.parse::<u64>().ok() == Some(x.seq)
                        || x.key.as_deref().is_some_and(|k| k == value || k.starts_with(&format!("{value}/")))
                        || x.display_path == value
                        || x.display_path.starts_with(&format!("{value}/"))
                        || x.path == value
                        || Path::new(&x.path).starts_with(value)
                }
            };
            if hit {
                out.insert(x.seq);
            }
        }
    }
    Ok(Some(out))
}

fn run(argv: &[String]) -> R<()> {
    let a = Args::parse(argv).map_err(failure)?;
    if a.has("--version") {
        println!("{} {}", roadie_core::NAME, roadie_core::VERSION);
        return Ok(());
    }
    let cmd = a.pos(0).unwrap_or("help").to_string();
    if a.has("--help") || cmd == "help" {
        print!("{}", usage());
        return Ok(());
    }
    a.check().map_err(failure)?;
    if cmd == "version" {
        println!("{} {}", roadie_core::NAME, roadie_core::VERSION);
        return Ok(());
    }
    if cmd == "disclaimer" {
        return cmd_disclaimer(&a);
    }
    if cmd == "license" {
        print!("{}", disclaimer::LICENSE_TEXT);
        println!("\nOnline: {}", disclaimer::LICENSE_URL);
        return Ok(());
    }
    let mut e = make_engine(&a);
    ensure_disclaimer(&mut e, &a)?;
    match cmd.as_str() {
        "scan" if a.has("--external") => cmd_scan_external(&e, &a),
        "scan" => cmd_scan(&e, &a),
        "layout" => cmd_layout(&e, &a),
        "export" => cmd_export(&e, &a),
        "verify" | "inspect" => cmd_inspect(&e, &a),
        "import" => cmd_import(&e, &a),
        "readiness" => cmd_readiness(&e, &a),
        "fleet" => cmd_fleet(&e, &a),
        "restore" => cmd_restore(&e, &a),
        "repair" => cmd_repair(&e, &a),
        "profiles" => {
            let list = ProfileStore::new(&e.paths).list();
            if a.has("--json") {
                return json(&list);
            }
            for p in list {
                println!("{}  {:?}  {}", p.id, p.kind, p.name);
            }
            Ok(())
        }
        "systems" => {
            let list = SystemsStore::new(&e.paths).list();
            if a.has("--json") {
                return json(&list);
            }
            for s in list {
                println!(
                    "{}  role={:?} trusted={} favorite={}{}",
                    s.nickname,
                    s.role,
                    s.trusted,
                    s.favorite,
                    if s.is_this_computer { " (this computer)" } else { "" }
                );
            }
            Ok(())
        }
        other => Err(failure(format!("Unknown command {other}. Run `roadie-pp help`."))),
    }
}

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    stop_on_ctrl_c();
    match run(&argv) {
        Ok(()) => ExitCode::SUCCESS,
        Err(CliError(m, code)) => {
            end_progress();
            eprintln!("Error: {m}");
            ExitCode::from(code)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(v: &[&str]) -> Result<Args, String> {
        let a = Args::parse(&v.iter().map(|s| s.to_string()).collect::<Vec<_>>())?;
        a.check()?;
        Ok(a)
    }

    /// Scripts can tell "stopped on purpose" from "didn't work".
    #[test]
    fn exit_codes() {
        assert_eq!(CliError::from(RoadieError::Cancelled).1, 130);
        assert_eq!(CliError::from(RoadieError::Stopped("3 of 9".into())).1, 130);
        assert_eq!(CliError::from(RoadieError::NothingSelected).1, 1);
    }

    /// Every option the code reads is one some command takes, so it can
    /// be used, and every option a command takes is in the help text.
    #[test]
    fn every_option_is_known_and_in_the_help() {
        let src = include_str!("main.rs");
        for needle in ["a.has(\"", "a.one(\"", "a.all(\""] {
            for part in src.split(needle).skip(1) {
                let name = part.split('"').next().unwrap();
                assert!(is_option(name), "{name} is read but no command takes it");
            }
        }
        let help = usage();
        for o in COMMANDS.iter().flat_map(|(_, _, o)| o.iter()) {
            assert!(help.contains(o), "{o} isn't in the help");
        }
        for v in VALUE_FLAGS {
            assert!(is_option(v), "{v} belongs to no command");
        }
    }

    #[test]
    fn mistakes_stop_the_command() {
        for bad in [
            &["export", "--include-prefs"][..],
            &["export", "--everything", "-dry-run", "--to", "/x"],
            &["export", "--to", "/x", "--name", "--dry-run", "--everything"],
            &["export", "--json"],
            &["import", "/x", "--include-external"],
            &["import", "/x", "stray"],
            &["restore", "undo", "id", "--everything"],
            &["repair", "export", "/x", "--select", "docs/Themes"],
            &["scan", "--to", "/x"],
        ] {
            assert!(parse(bad).is_err(), "{bad:?}");
        }
        for good in [
            &["export", "--everything", "-y", "--to", "/x"][..],
            &["restore", "undo", "id", "--dry-run"],
            &["repair", "export", "/x", "--dry-run"],
            &["fleet", "compare", "a", "b", "c"],
            &["export", "--to", "/x", "--name=--odd", "--everything"],
            &["restore"],
            &["-V"],
        ] {
            assert!(parse(good).is_ok(), "{good:?}: {:?}", parse(good).err());
        }
    }
}
