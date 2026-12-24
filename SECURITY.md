<!--
=============================================================================
 File        : SECURITY.md
 Project     : Roadie for ProPresenter (https://github.com/id10tmau5/roadie-pp)
 Description : Threat model, what Roadie does and doesn't protect against,
               and how to report problems.
 Author      : Rocky Cooper (id10tmau5)
 Version     : 1.0.0
 Created     : 2026-12-21
 License     : MIT
=============================================================================
-->

# Security

## Threat model

Archives move between computers through cloud folders, USB drives and network shares, so the importer treats every archive as **untrusted input**. That includes archives from a "trusted" system.

| Risk | Mitigation |
|---|---|
| Path traversal or zip slip (writing outside the allowed folders) | Every path is validated: no `..`, no absolute paths, drive letters or control characters, at most 255 bytes per name and 64 levels deep. Zip entry names, types and sizes are checked before anything is extracted, and the number of bytes actually extracted is counted. Each name must be a single plain path component, so on Windows a name like `D:x` can't jump to another drive, and each destination must stay inside its root folder. Reserved Windows names (`CON`, `NUL`, `COM1`–`COM9`, `LPT1`–`LPT9`, `CONIN$` and the rest) are never written on Windows: those files are skipped and listed. |
| A file taking the place of a whole folder | Refused when planning and checked again right before writing. The file is left out and listed. |
| Writing through links | Archives containing symbolic links are rejected. A destination path that passes through a symbolic link or junction is refused. Exports never follow links. |
| Smuggled or altered files | Strict checksum list: an extra, missing or changed file rejects the whole archive. The only extras tolerated are ordinary files the system adds by itself (`.DS_Store`, `Thumbs.db`, `._` companion files with the real marker and a few others); they're ignored, listed and never imported. Each manifest item must list exactly as many files as the checksum list holds for it, and item names are checked against the same never-touched rules as file paths, so an empty item can't be used to clear a protected folder. |
| Manifest edited after export | The hashes in `Seal.json` must match. |
| Executables hidden in content | Detected by what's in the file, never by its permissions: a `#!` line, or a complete Mac (Mach-O), Windows (`MZ` with its `PE` part) or Linux (ELF) program header, or a script or installer extension (`.bat`, `.cmd`, `.ps1`, `.vbs`, `.js`, `.lnk`, `.msi`, `.command`, `.sh`, `.pkg`, `.dmg` and others). They're left out unless you explicitly include them on the command line, and imported files are never made executable. |
| Outside files landing in startup or system folders | With *Same place*, an outside file can't be placed in a hidden folder at any depth, or in `Library`/`AppData` under the home folder. Places where programs start by themselves are refused on every drive, also when someone's home folder is on an external one. Such files need a folder you choose. |
| Contacting a network share named in an archive | On Windows, just looking at `\\server\share` can send your sign-in to that server. Roadie never contacts a share from an archive unless you choose *The same network share* for it. |
| Malicious preference files | Only `com.renewedvision.propresenter*` domains are accepted, and each file must be a property list. Preferences are applied with `defaults import`, and only on macOS. Preferences from another kind of computer are refused. |
| Passwords and identity leaking through preferences | ProPresenter's Mac preferences hold the Remote and Stage passwords, a cloud-collaboration identity (`CRDTPeerIdentifier`), updater state and settings that belong to one computer (`networkName`, `BugsnagUserName`, license acceptance, version markers). They're removed before preferences go into an archive (an XML property-list edit that keeps every other entry byte for byte, checked with `plutil -lint`), and on import the receiving Mac keeps its own. If either step fails, the preferences are left out of the export, or the import stops and rolls back. Secret-looking keys (password, token, secret, credential, private key) are removed inside nested dictionaries too. The show-folder settings (`applicationShowDirectory`, `userWorkspaces`) also stay with each Mac. Temporary stripped copies are deleted after every run and at the next launch. On Windows, `NetworkPreferences.proPref`, `CommunicationsPreferences.proPref`, `ServicesPreferences.proPref` (sign-ins), `DisplayPreferences.proPref` and `PathSettings.proPaths` never leave the computer, and **Clear out and replace** never removes the receiving PC's copies. |
| Copying what must stay put | ProPresenter's program files (`Helpers`), streaming cache, crash logs, Bibles, its license (`Registration`) and ProPresenter Cloud workspaces (folders with a `*.cloud` marker) are never offered, never walked into, and never cleared by "Clear out and replace". An archive that tries to place files in any of them is rejected, even with a valid seal. |
| Command injection | A shell is never used. Tools run by absolute path with argument lists. On Windows, tools are found under the System folder that Windows reports, never on `PATH`. |
| Oversized metadata (memory exhaustion, endless checks) | Size limits on the manifest, checksum list, seal, profiles and snapshots, at most 100,000 items, and every check can be cancelled. |
| Running out of disk space part-way | Every drive a task writes to is checked before anything starts, and again right before writing. A short drive stops the task before any change. |
| Partial or interrupted operations | Journal-first restore points and automatic rollback. Interrupted imports are detected at launch. Moves between drives are copied, verified, and only then removed. An undo that can't put everything back is marked *partly undone* and can be tried again; it's never reported as complete. |
| Running as root, or two runs at once | Running as root is refused. Concurrent runs are blocked by an exclusive file lock. |
| Hostile compressed data (decompression bombs, malformed blocks) | The experimental decoders (Snappy, LevelDB tables, gzip, zip) are read-only and work in memory, with limits of 64 MB input, 256 MB output and 200,000 entries. Every length and offset is bounds-checked, and the test suite feeds them thousands of damaged inputs. Malformed data just means "scan the raw bytes". |
| Link rewriting corrupting ProPresenter files | Experimental and off by default. Only URL fields that exactly match a moved file change. A reverse pass must reproduce the original file byte-for-byte, or nothing is written. The original goes into the restore point first. |
| Font files | Experimental and off by default. Only user-installed fonts are copied, never system fonts. They're installed for the receiving user only (on Windows, one per-user registry value per font), and every step is journaled and undoable. |
| ProPresenter opened mid-task | Only processes named exactly `ProPresenter` (macOS) or `ProPresenter*.exe` (Windows) are watched. They're frozen and either resumed or closed, by the person's choice only; no answer within 2 minutes closes them. A resumed process is never touched again. Nothing is installed to block launches, and no system setting changes. |
| Repairs after ProPresenter changed files | Read-only check first, and nothing changes until the person chooses. Export repairs never edit the existing archive: a new one is built beside it, fully verified, then swapped in, and the old one is restored if the swap fails. Unchanged files are hard-linked and still re-verified. Import repairs use only the archive's own verified files, matched by checksum, in a new restore point; every imported file is re-checked, and a mismatch undoes the repair. An archive is only repaired on the computer that made it, from its sealed manifest, and an outside file it lists is only copied if the show here still uses it. Only real Roadie archives (with a manifest and seal) can be removed by a full retry. |
| Partial restores and copy-out | Each selected change goes back through the same journal-first undo, and whatever is there now is saved before it's replaced. Copy-out writes only to a new folder of your choosing (never inside ProPresenter's folders), checks free space first, and verifies every copy with SHA-256. |
| Being run without knowing the risks | Nothing that changes or writes files runs until the disclaimer has been accepted on that computer. The engine itself refuses, not just the interface. The app can't record acceptance through a settings save, only through the disclaimer window. |
| Changing system settings | Never. The update, backup, cloud and license checks only read. |
| The app's window being abused | The window can only call Roadie's own commands and the native file pickers (Tauri capabilities). The Content-Security-Policy allows only bundled scripts and styles, so no remote code is loaded. All text is inserted as text, never as HTML. Archives opened in the app stay in memory under an ID, so the window never passes payload paths to the engine. |
| Supply chain | A small set of well-known Rust crates (serde, sha2, uuid, zip, flate2, skrifa, dirs, libc/windows-sys, Tauri and its official plugins). CI checks every dependency's license and the RustSec advisory database with `cargo-deny`, and every GitHub Action is pinned to an exact commit. The UI has no runtime npm dependencies: TypeScript and the Tauri CLI build it, and Playwright tests it. |

## What the seal is not

`Seal.json` is **tamper evidence, not a signature**. Anyone who modifies an archive *and* regenerates every hash can produce an archive that validates. The seal reliably catches accidental damage (incomplete cloud syncs, failing drives) and casual edits. Only import archives you expected to receive. The source details shown before every import (computer name, machine ID, date) help you confirm where an archive came from.

## Unsigned builds

Release builds aren't signed with a developer certificate or notarized yet. The Mac builds carry an ad-hoc signature, which lets macOS notice damage but doesn't say who made them. macOS and Windows will warn the first time you open the app (see the README). The builds are produced by the public CI workflow in this repository. Every release lists SHA-256 checksums and carries a GitHub build attestation, so `gh attestation verify <file> -R id10tmau5/roadie-pp` proves a file came from that workflow.

## Privacy

Archives record details about the source computer:

- computer name, model, machine ID (macOS hardware UUID or Windows MachineGuid) and user name
- OS and ProPresenter versions
- installed font families and the fonts the show uses
- Bible module names
- display and audio device names (no serial numbers)
- a readiness summary
- the full paths of files the show uses from outside ProPresenter's folders, and which ProPresenter files use them
- a log of the run, which includes folder and file names
- your notes, if you add any

You can turn off the machine ID and the font list in Settings. Fleet snapshots hold the same kind of information. Folder layout reports don't name the computer, and names people chose are replaced with short codes unless you ask to keep them.

Some things stay on the computer and are never put in archives:

- **Restore points.** These record each saved file's size, dates, drive and owner (best effort), so the partial-restore list can group them.
- **`speeds.json`.** This holds measured drive speeds, keyed by drive name and file system.
- **The speed test file.** It's a 64 MB temporary file that's deleted straight away.
- **Disclaimer acceptance.** `Settings.json` records which version of the disclaimer was accepted and when.

The license check never reads license values, and nothing is ever sent over the network. The only web page Roadie opens is its own MIT License on GitHub, in your browser, when you click **View on GitHub**.

## Reporting

Please open a GitHub issue. For anything sensitive, use the repository's private vulnerability reporting (Security tab).
