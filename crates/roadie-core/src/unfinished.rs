// =============================================================================
// File        : unfinished.rs
// Project     : Roadie for ProPresenter (https://github.com/id10tmau5/roadie-pp)
// Description : Keeps track of archives and .zip copies while they're being
//               written, so nothing half-finished stays behind. An error or
//               Cancel removes them right away. After a crash or an unplugged
//               drive, Roadie finds them in its own list and tidies up at the
//               next start or export. Only listed paths are ever touched:
//               another computer may be writing to the same shared folder.
// Author      : Rocky Cooper (id10tmau5)
// Version     : 1.0.0
// Created     : 2026-12-24
// License     : MIT
// =============================================================================

use crate::error::{Result, RoadieError};
use crate::model::AppPaths;
use crate::paths::{file_kind, FileKind};
use crate::support::RunLock;
use crate::util;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Entry {
    /// The unfinished file or folder.
    partial: PathBuf,
    /// Swaps only: where the old one waits, and where it belongs.
    #[serde(default)]
    aside: Option<PathBuf>,
    #[serde(default)]
    place: Option<PathBuf>,
}

fn list_file(paths: &AppPaths) -> PathBuf {
    paths.root.join("unfinished.json")
}

fn load(paths: &AppPaths) -> Vec<Entry> {
    util::load_json(&list_file(paths), 1 << 20).unwrap_or_default()
}

fn save(paths: &AppPaths, list: &[Entry]) -> Result<()> {
    if list.is_empty() {
        let _ = std::fs::remove_file(list_file(paths));
        return Ok(());
    }
    util::save_json(&list, &list_file(paths))
}

fn remove(p: &Path) -> std::io::Result<()> {
    match file_kind(p) {
        FileKind::Missing => Ok(()),
        FileKind::Dir => std::fs::remove_dir_all(p),
        _ => std::fs::remove_file(p),
    }
}

/// Something being written. Removed when dropped, unless it was finished.
pub struct Unfinished {
    paths: AppPaths,
    entry: Entry,
    armed: bool,
}

impl Unfinished {
    /// Lists `partial` before it's created.
    pub fn begin(paths: &AppPaths, partial: PathBuf) -> Result<Unfinished> {
        let entry = Entry { partial, aside: None, place: None };
        let mut list = load(paths);
        list.push(entry.clone());
        save(paths, &list)?;
        Ok(Unfinished { paths: paths.clone(), entry, armed: true })
    }

    pub fn path(&self) -> &Path {
        &self.entry.partial
    }

    /// Takes it off the list and leaves the file or folder where it is.
    pub fn keep(mut self) {
        self.forget();
    }

    fn forget(&mut self) {
        self.armed = false;
        let list: Vec<Entry> = load(&self.paths).into_iter().filter(|e| e.partial != self.entry.partial).collect();
        let _ = save(&self.paths, &list);
    }

    /// Gives it its final name.
    pub fn finish(mut self, place: &Path) -> std::result::Result<(), Box<(Unfinished, std::io::Error)>> {
        match util::rename(&self.entry.partial, place) {
            Ok(()) => {
                self.forget();
                Ok(())
            }
            Err(e) => Err(Box::new((self, e))),
        }
    }
}

impl Drop for Unfinished {
    fn drop(&mut self) {
        if self.armed && remove(&self.entry.partial).is_ok() {
            self.forget();
        }
    }
}

/// Swaps new files or folders in for old ones, all or none. The old ones
/// are removed at the end. If anything fails, everything is as it was.
pub fn swap_all(paths: &AppPaths, mut swaps: Vec<(Unfinished, PathBuf)>) -> Result<()> {
    for (new, place) in &mut swaps {
        let name = place.file_name().unwrap_or_default().to_string_lossy().into_owned();
        new.entry.place = Some(place.clone());
        new.entry.aside = Some(place.with_file_name(format!(".{name}.old-{}", &util::new_id()[..8])));
    }
    let mut list = load(paths);
    for (new, _) in &swaps {
        list.retain(|e| e.partial != new.entry.partial);
        list.push(new.entry.clone());
    }
    save(paths, &list)?;
    let mut done: Vec<(PathBuf, PathBuf)> = Vec::new();
    let mut failed = None;
    'all: for (new, place) in &swaps {
        let aside = new.entry.aside.clone().unwrap_or_default();
        let mut steps = vec![(new.entry.partial.clone(), place.clone())];
        if file_kind(place) != FileKind::Missing {
            steps.insert(0, (place.clone(), aside));
        }
        for (from, to) in steps {
            match util::rename(&from, &to) {
                Ok(()) => done.push((from, to)),
                Err(e) => {
                    failed = Some(RoadieError::Io(format!("Couldn't replace \"{}\": {e}", place.display())));
                    break 'all;
                }
            }
        }
    }
    if let Some(e) = failed {
        for (from, to) in done.into_iter().rev() {
            let _ = util::rename(&to, &from);
        }
        return Err(e); // the new ones are removed as they're dropped
    }
    for (new, _) in &mut swaps {
        // What can't be removed now stays listed, for the next clean-up.
        if new.entry.aside.as_ref().is_none_or(|a| remove(a).is_ok()) {
            new.forget();
        }
        new.armed = false;
    }
    Ok(())
}

/// Tidies up what a crash or an unplugged drive left behind (the caller
/// holds the run lock). An old archive that was waiting goes back if the new
/// one never arrived. Drives that aren't connected are looked at next time.
pub fn clean(paths: &AppPaths) {
    let list = load(paths);
    if list.is_empty() {
        return;
    }
    let left: Vec<Entry> = list
        .into_iter()
        .filter(|e| {
            if !e.partial.parent().is_some_and(Path::is_dir) {
                return true;
            }
            if let (Some(aside), Some(place)) = (&e.aside, &e.place) {
                if file_kind(aside) != FileKind::Missing {
                    let settled = if file_kind(place) == FileKind::Missing { util::rename(aside, place) } else { remove(aside) };
                    if settled.is_err() {
                        return true;
                    }
                }
            }
            remove(&e.partial).is_err()
        })
        .collect();
    let _ = save(paths, &left);
}

/// Holds an unpacked .zip's folder: as long as this Roadie runs, no other
/// one takes it for a leftover.
pub fn hold(folder: &Path) -> Result<RunLock> {
    RunLock::acquire(&lock_file(folder))
}

fn lock_file(folder: &Path) -> PathBuf {
    folder.with_extension("lock")
}

/// Removes an unpacked folder and its lock.
pub fn release(folder: &Path, lock: Option<RunLock>) {
    let _ = std::fs::remove_dir_all(folder);
    drop(lock);
    let _ = std::fs::remove_file(lock_file(folder));
}

/// Removes temporary folders in Roadie's Work folder that no running Roadie
/// holds.
pub fn clean_work(work: &Path) {
    for e in std::fs::read_dir(work).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if !["unzip-", "relink-"].iter().any(|p| name.starts_with(p)) || !e.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        if let Some(lock) = RunLock::try_now(&lock_file(&e.path())) {
            release(&e.path(), Some(lock));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> (AppPaths, PathBuf) {
        let root = std::env::temp_dir().join(format!("roadie-unfinished-{}", util::new_id()));
        std::fs::create_dir_all(root.join("out")).unwrap();
        (AppPaths::new(root.join("app"), root.join("logs")), root.join("out"))
    }

    fn write(p: &Path, s: &str) {
        std::fs::write(p, s).unwrap();
    }

    #[test]
    fn dropped_ones_go_and_finished_ones_stay() {
        let (paths, out) = setup();
        let a = Unfinished::begin(&paths, out.join(".a.partial")).unwrap();
        write(a.path(), "half");
        drop(a);
        assert!(!out.join(".a.partial").exists() && load(&paths).is_empty());
        let b = Unfinished::begin(&paths, out.join(".b.partial")).unwrap();
        write(b.path(), "whole");
        assert!(b.finish(&out.join("b")).is_ok());
        assert!(out.join("b").exists() && load(&paths).is_empty());
    }

    #[test]
    fn a_crash_is_tidied_up_and_only_listed_files_are_touched() {
        let (paths, out) = setup();
        for n in [".mine.partial-1", ".theirs.partial-2", ".old", ".old2", "present"] {
            write(&out.join(n), n);
        }
        let at = |n: &str| Some(out.join(n));
        let list = [
            Entry { partial: out.join(".mine.partial-1"), aside: at(".old"), place: at("gone") },
            Entry { partial: out.join(".none"), aside: at(".old2"), place: at("present") },
            Entry { partial: out.join("not-connected/.x"), aside: None, place: None },
        ];
        save(&paths, &list).unwrap();
        clean(&paths);
        assert!(!out.join(".mine.partial-1").exists());
        assert!(out.join(".theirs.partial-2").exists(), "someone else's");
        assert_eq!(std::fs::read_to_string(out.join("gone")).unwrap(), ".old", "the only copy goes back");
        assert!(!out.join(".old2").exists() && out.join("present").exists());
        assert_eq!(load(&paths), list[2..]);
    }

    #[test]
    fn a_failed_swap_puts_everything_back() {
        let (paths, out) = setup();
        write(&out.join("one"), "old one");
        write(&out.join("two"), "old two");
        let new = |n: &str| Unfinished::begin(&paths, out.join(n)).unwrap();
        write(&out.join(".n1"), "new one");
        let r = swap_all(&paths, vec![(new(".n1"), out.join("one")), (new(".never-written"), out.join("two"))]);
        assert!(r.is_err());
        assert_eq!(std::fs::read_to_string(out.join("one")).unwrap(), "old one");
        assert_eq!(std::fs::read_to_string(out.join("two")).unwrap(), "old two");
        assert_eq!(std::fs::read_dir(&out).unwrap().count(), 2, "nothing else is left");
        write(&out.join(".n1"), "new one");
        swap_all(&paths, vec![(new(".n1"), out.join("one"))]).unwrap();
        assert_eq!(std::fs::read_to_string(out.join("one")).unwrap(), "new one");
        assert_eq!(std::fs::read_dir(&out).unwrap().count(), 2);
    }

    #[test]
    fn a_held_folder_is_left_alone() {
        let (paths, _) = setup();
        let work = paths.work();
        let (held, left) = (work.join("unzip-A"), work.join("unzip-B"));
        std::fs::create_dir_all(&held).unwrap();
        std::fs::create_dir_all(&left).unwrap();
        let lock = hold(&held).unwrap();
        clean_work(&work);
        assert!(held.exists() && !left.exists());
        release(&held, Some(lock));
        assert_eq!(std::fs::read_dir(&work).unwrap().count(), 0);
    }
}
