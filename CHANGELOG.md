<!--
=============================================================================
 File        : CHANGELOG.md
 Project     : Roadie for ProPresenter (https://github.com/id10tmau5/roadie-pp)
 Description : Release history.
 Author      : Rocky Cooper (id10tmau5)
 Version     : 1.0.0
 Created     : 2026-12-21
 License     : MIT
=============================================================================
-->

# Changelog

## 1.0.0

First release.

### Moving a show
- Desktop app for macOS and Windows (Rust + Tauri) and the `roadie-pp` command-line tool, sharing one Rust engine.
- Guided, Advanced and Everything modes, plus a dry-run switch. Guided asks about your situation instead of ProPresenter's parts, works out what to take, and shows every part with the reason. No answer is picked for you, and every question has a safe "Not sure" that never replaces anything. It says what comes as a whole set, what stays behind in ProPresenter Cloud, and what to do next after an export.
- Advanced mode is an expandable tree, grouped by category (the default) or by folder, with a tickable total for each category and folder.
- Sizes everywhere you choose: per part, a running total of the selection, a heads-up when it won't fit the destination or ProPresenter's drive, and fine print naming the big parts you could leave out, and when.
- Show content, screen and output setup, and app preferences are separate tiers. Machine-specific items are never imported unless chosen.
- Verified `.roadie` archives, with an optional single-file `.zip` copy. Each archive has a SHA-256 checksum for every file, a tamper-evident seal, a provenance record and logs.
- Free-space check at the start of every export and import, covering every drive involved, and repeated right before writing.
- Imports compare the archive with this computer (new, changed, identical or local-only files). Per-item choices: replace, keep, clear and replace, or skip. The workspace library is always kept, swapped or undone as a whole, databases move with their side files, and a file never replaces a folder. Outside files with nowhere to go are pointed out before you import. Optional extra backup copy.
- Restore point on every import, automatic rollback on error or cancel, recovery of interrupted imports, and an undo that can itself be undone.
- Partial restore: pick single files, folders or groups (grouped by item, category, folder, change type, drive, dates, file type, size or owner), check them for edits made since the import, undo only those, or copy the originals out for inspection, with optional side-by-side current versions.
- Time estimates before every export and import. A quick drive speed test is used at first, then learned speeds from real runs.
- Live progress: an overall bar with elapsed time, speed, time left and finish time, taskbar/Dock progress, and a "Where it's at" panel showing each step, each chosen item and the current file. The command line shows the same.
- If ProPresenter is opened mid-task, it is frozen and the task paused until you choose: cancel the launch (recommended), or open it anyway after confirming the risks.
- Check and repair afterwards. Find exactly which files ProPresenter changed, then redo only those, followed by full verification, or redo everything with the same choices. Export repairs are rebuilt beside the old archive and swapped in once verified. Import repairs get their own restore point and undo themselves if verification fails. Also in the CLI as `roadie-pp repair`.
- A plain-language disclaimer (provided as is, no warranty, keep your own backups, not affiliated with Renewed Vision). It must be accepted once per computer before anything runs, in the app or by typing `ACCEPT` on the command line (`--accept-disclaimer` for scripts). It can be reread in Settings and with `roadie-pp disclaimer`. Fine print appears along the bottom of the sidebar and progress screens, a backup reminder sits next to the final Import, Undo and Repair buttons, and every archive's `PROVENANCE.txt` ends with the same notice. Wherever it mentions the MIT License, that's a link to the full license, built in for offline reading (`roadie-pp license` on the command line).
- Splash screen with a heart-monitor sweep across the logo's pulse line. It runs at least six passes and keeps going until Roadie is ready.
- Gentle fade-ins between screens. Progress bars pulse while working, turn amber while paused, and go still when finished. All motion is off when the system asks for reduced motion.
- Text can be made larger (Command or Ctrl and +), the layout fits narrow windows, and everything works with the keyboard and screen readers.
- An **i** next to time estimates explains why safe transfers take longer and how estimates improve.
- Warnings for any ProPresenter or OS version difference: major, minor, patch or build.
- Files outside ProPresenter's folders are found and documented, optionally packed, and put back in the matching standard folder or a folder you choose. Links to other drives and network shares (`\\server\share`) are recognized. Outside files never land in hidden, `Library` or `AppData` folders.
- Understands ProPresenter 22's layout, checked against real reports from Mac and Windows computers: classic workspaces (`UserWorkspaces`) are offered folder by folder, and the newer workspace library (`Workspaces`) as one item. ProPresenter Cloud workspaces, ProPresenter's own program files and caches, and Bibles are never copied, and the export screen says what was left out and why. Thumbnail previews are left out unless chosen, on export and again on import. Imports warn when the archive stores the show differently from the receiving computer. Every ProPresenter 22 `Configuration` file has a clear category: groups, labels and shortcuts, the calendar's scheduled cues (its own choice, with a friendly heads-up on import), and connected devices and test patterns as setup.
- Passwords (ProPresenter Remote and Stage), the computer's cloud identity, updater state and settings that belong to one computer (network name, crash-report ID, license acceptance, version markers) never travel with app preferences, and the receiving computer keeps its own. On Windows, the network, communications, services (sign-ins) and display preference files stay behind. Each computer also keeps its own show-folder location. Preferences move Mac to Mac or Windows to Windows, and **Clear out and replace** never removes the receiving computer's private settings or a cloud workspace.
- Archives are checked strictly (only clutter the system adds, such as `.DS_Store`, is ignored): item names, file counts and destinations must all match, script and installer files count as programs, and command-line options that are unknown, or that a command doesn't use, are refused instead of ignored. Ctrl-C stops a command safely.
- Show content moves between macOS and Windows in either direction. Windows locations come from Known Folders (never assuming `C:`). Names Windows can't store are flagged on export and skipped on import. Accented names match however each system spells them.
- Profiles (export, import or pairs) and remembered systems (favorite, trusted, role, wired the same).
- Saves to USB and external drives, any folder, and any cloud folder. Dropbox, Google Drive, OneDrive, iCloud Drive, Box and other services are found automatically and treated alike. FAT32 file-size limits are checked, for the `.zip` too, and online-only files are only downloaded if you bring them.

### Readiness and fleet
- Read-only readiness checks:
  - OS and ProPresenter automatic updates
  - backups (Time Machine or File History; can be skipped per computer)
  - online-only cloud files
  - NDI
  - Planning Center reminder
  - installed Bibles
- Screens, graphics and audio are recorded on both computers and compared on import.
- The fonts the show actually uses are recorded, with precise missing-font warnings. Missing Bibles are flagged.
- Fleet: `.roadiesystem` snapshots for each computer, with a side-by-side drift comparison and Markdown export. Includes a folder layout report that replaces names people chose with short codes.
- Rehearsal reminder after imports.

### Experimental (off by default)
- Update links in ProPresenter files when outside files land somewhere new. The rewrite understands the file format, is round-trip verified, and can be undone.
- Look inside compressed files: Snappy and LevelDB tables, gzip and zip.
- Bring user-installed font files along. They're installed for the receiving user only, and the install can be undone.
- ProPresenter license check (a best guess).
- Guided Screen Configuration screenshot.

### Platform and tools
- macOS 14 or later (Apple Silicon and Intel) and Windows 10 (1903 or later) or 11. CI tests on Apple Silicon and Intel Macs, Windows and Linux, and runs a full export and import through the interface in all three modes, plus cancelling, repairs and restores.
- Releases include SHA-256 checksums, a build attestation and the licenses of the libraries used.
- `tools/roadie-layout-capture.sh` (macOS) and `tools/roadie-layout-capture.ps1` (Windows): read-only, anonymized folder layout reports, including ProPresenter 22 workspaces and where the show-folder setting points. Presentation, playlist and library names, audio device names and home paths stay out unless `--names`/`-Names` is given. CI runs both against a sample ProPresenter 22 layout (Windows under PowerShell 5.1 and 7).
- "Signal" brand: app icon, logo and theme.
