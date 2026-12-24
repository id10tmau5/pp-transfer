<!--
=============================================================================
 File        : PROPRESENTER_LAYOUT.md
 Project     : Roadie for ProPresenter (https://github.com/id10tmau5/roadie-pp)
 Description : What is publicly known about how ProPresenter (7 and later) stores data
               on macOS and Windows, how Roadie relies on it, open questions, and
               how to contribute verified layout reports. The working
               roadmap for detection accuracy.
 Author      : Rocky Cooper (id10tmau5)
 Version     : 1.0.0
 Created     : 2026-12-21
 License     : MIT
=============================================================================
-->

# ProPresenter on macOS and Windows: storage layout and roadmap

Renewed Vision does not publish ProPresenter's internal file layout. Everything here comes from real layout reports, Renewed Vision's support articles or community reverse-engineering, and each fact is labeled with how sure we are. **Real layout reports from current builds are the source of truth.** See [Contributing a layout report](#contributing-a-layout-report).

## Verified: ProPresenter 22 (layout reports, December 2026)

Two reports, captured with `tools/roadie-layout-capture.*`:

- **macOS** (Apple silicon), ProPresenter **22.0**: a production Mac with years of history, a classic workspace and ProPresenter Cloud workspaces.
- **Windows 10**, ProPresenter **22.1**: a fresh install opened once.

**The big finding:** ProPresenter 22 keeps the show in its app-data folder, not in `Documents/ProPresenter`. On the Mac, `~/Documents/ProPresenter` held nothing but a `.DS_Store`; on Windows it didn't exist.

| Path under the app-data folder¹ | What it is | Seen on | Roadie |
|---|---|---|---|
| `UserWorkspaces/<name>/` (`Libraries`, `Playlists`, `Themes`, `Media`, `Presets`, `Configuration`, `Downloads`) | A **classic workspace**: the same folders as older versions' `Documents/ProPresenter` | Mac | Offered folder by folder, with the usual categories; `Configuration` is split into setup and content, and `Downloads` counts as media |
| `Workspaces/<id>/` with a `*.cloud` marker | A **ProPresenter Cloud workspace** (`DocumentStore` SQLite, `MediaStore` LevelDB, `Media`, `Thumbnails`) | Mac | **Never copied.** They sync through ProPresenter Cloud; copying by hand could clash with that sync |
| `Workspaces/<id>/` without a marker | A **local workspace database** (same structure) | Windows (the default local workspace on a fresh 22.1 install) | Offered together with the workspace list as one item, **Workspace library** |
| `Workspaces/registry-v1.sqlite3` (+ `-wal`, `-shm`, `.bak`, `.migrated`) | The **list of workspaces** | Both | Part of the Workspace library item; only offered when there's a local workspace |
| `Workspaces/<id>/Thumbnails`, `…/Thumbnails` | Preview images (can reach several GB) | Both | Left out unless chosen. ProPresenter should make them again, but Renewed Vision doesn't document it |
| `Helpers/` | ProPresenter's own program files (helper apps, libraries, shaders, NDI) | Mac | **Never offered** |
| `ResiStreamingEngine/Cache` | Streaming cache | Mac | **Never offered** |
| `RVBibles/v2` | Bibles (Mac) | Mac (empty) | **Never offered**: Bibles are licensed per computer (Readiness lists them) |
| `Preferences/*.proPref`, `Settings.db`, `PathSettings.proPaths` | App preferences (Windows) | Windows | **ProPresenter preferences** tier (opt-in, Windows to Windows only). `NetworkPreferences`, `CommunicationsPreferences`, `ServicesPreferences`, `DisplayPreferences` and `PathSettings.proPaths` stay behind |
| `CCLIData.json` | CCLI details | Both | Groups, labels & shortcuts |
| `settings.toml`, `media-manager.toml` | Small settings files | Both | Other ProPresenter files |

¹ macOS: `~/Library/Application Support/RenewedVision/ProPresenter`. Windows: `RenewedVision\ProPresenter` under Roaming AppData.

Elsewhere on Windows: `%ProgramData%\RenewedVision\ProPresenter\Bibles` holds Bibles (listed by Readiness, never copied), next to `Registration` (the license: never offered, opened or written). Roadie doesn't copy anything from ProgramData. `%LOCALAPPDATA%\RenewedVision\ProPresenter` only holds logs, analytics and crash data (never captured).

**Classic workspace `Configuration` (14 files, all extensionless).** Names and how Roadie treats them, from the production Mac (format: first bytes look like protobuf, except `CommunicationDevices`, which is text/JSON):

| File | What it holds | Roadie category | Tier |
|---|---|---|---|
| `Props`, `Macros`, `Messages`, `Timers` | Props, macros, messages, timers & clocks | Their own categories | Show content |
| `Groups`, `ClearGroups`, `Labels`, `KeyMappings`, `CCLI` | Song section groups and colors, clear groups, slide labels, keyboard shortcuts, CCLI license details | Groups, labels & shortcuts | Show content |
| `Calendar` | Scheduled cues (presentations, macros, messages started at set times) | Calendar (scheduled cues) | Show content; its own Guided question, with a heads-up on import |
| `Stage` | Stage display layouts | Stage layouts | Setup |
| `Workspace` | Screens and outputs | Screens & outputs | Setup |
| `TestPatterns` | Test pattern settings for lining up screens | Screens & outputs | Setup |
| `CommunicationDevices` | MIDI, switcher and network devices | Connected devices | Setup |

**Secrets and computer-specific settings in the Mac preferences.** `com.renewedvision.propresenter.plist` (about 140 keys) holds `proRemotePassword` and `stagePassword` (the ProPresenter Remote and Stage passwords), `CRDTPeerIdentifier` (this Mac's identity for cloud collaboration; two Macs sharing one could clash) and Sparkle updater state (`SU…`). It also holds settings that describe that one Mac: `networkName`, `BugsnagUserName` (crash reports), `userHasAcceptedSLA`, `MultiTracksSubscriptionState`, `windowPreviewScreenID`, `hasUnfinishedCapture` and version/first-launch markers. Roadie removes all of these before preferences go into an archive, and on import the receiving Mac keeps its own values. If that can't be done safely, the preferences are left out (export) or left unchanged (import). The separate `com.renewedvision.features.CORE.plist` (feature flags) is never offered.

**Show-folder settings.** On the production Mac, `applicationShowDirectory` is a `~/` path to `~/Library/Application Support/RenewedVision/ProPresenter/UserWorkspaces/ProPresenter`, the classic workspace Roadie offers. `userWorkspaces` and `searchPaths` are JSON stored as data:

- `userWorkspaces`: one entry per classic workspace, `{"isActive", "name", "url", "minimumRequiredProPresenterVersion"}`. There it's one active workspace, `ProPresenter`, whose `url` is a `file://` URL to `UserWorkspaces/ProPresenter/` in the usual place, needing ProPresenter 22.0.0 or later (older versions can't open it; Roadie warns about any ProPresenter version difference).
- `searchPaths`: no paths, only 12 `{"typeID", "isEnabled"}` switches (apparently which kinds of sources ProPresenter's search covers).

The capture script decodes them and records the field names, the number of entries and where each path points (a category, never the path). These settings say where *this* computer keeps its show, so each computer keeps its own: they're removed from exported preferences, and on import the receiving Mac keeps its values (Windows: `PathSettings.proPaths` never leaves the PC). Roadie itself uses the usual folders, or the ones given with `--docs-dir`/`--support-dir`.

**Windows preferences** (`Preferences/`, all small, apparently plain text): `AdvancedPreferences`, `AppPreferences`, `Bible`, `CommunicationsPreferences`, `DisplayPreferences`, `EditorPreferences`, `GeneralPreferences`, `ImportPreferences`, `LayoutPreferences`, `MessagesPreferences`, `NetworkPreferences`, `ServicesPreferences`, `Telestrator` (`.proPref`) and `Settings.db` (SQLite). `NetworkPreferences`, `CommunicationsPreferences`, `ServicesPreferences` (likely sign-ins such as Planning Center) and `DisplayPreferences` (screen setup) stay on the source PC, and so does `PathSettings.proPaths` (where this PC keeps its show). **Clear out and replace** leaves the receiving PC's copies alone.

**Windows workspace media** lives in `Workspaces/<id>/Media/` with `Assets`, `APlay`, `Downloads`, `Import`, `Imported` and `ProContent` subfolders. Even a fresh install has some thumbnails.

**Classic vs database workspaces.** A classic workspace from one computer, imported onto a computer whose show lives in a workspace database (or the other way round), may not appear in ProPresenter. Roadie warns about it on the review screen. Whether ProPresenter converts one into the other is still unknown; test first.

**ProPresenter 22 changes that matter here.** Local Sync is gone (Cloud sync replaces it). Version 22.2, a beta in December 2026, adds Automatic Media Cleanup, which can remove media that nothing uses.

**Links.** A show that has moved between computers over the years can hold many links into another user's home folder that no longer exist, left over from an older computer. Roadie lists them as "already missing on the source", which is worth checking before a service. (The capture script's link count is approximate: it cuts a path at a plain space, which can also undercount the "exist" column. Roadie's own link reader isn't affected.) Even a fresh Windows install has a few links to Mac-style `/Users/...` paths, from Renewed Vision's sample content.

## Older and publicly documented locations

| Location (default) | What lives there | Confidence | Source |
|---|---|---|---|
| `~/Documents/ProPresenter/` | Main data folder ("Support Files" location, changeable in Settings ▸ Advanced) | High | Renewed Vision support articles |
| `…/Libraries/<Library>/*.pro` | Presentations (protobuf) | High | Pro7-Media-Sweeper, ProPresenter7-Proto |
| `…/Playlists/` | Playlist documents (protobuf, extension-less). `Library` holds every service order, `Media` and `Audio` the two bins, so each is one set | High | Pro7-Media-Sweeper |
| `…/Themes/<Theme>/` | Theme protobuf + `Assets/` folder | Medium | propresenter7-php-lib |
| `…/Media/` | Managed media, when "Manage Media Automatically" is on | High | Pro7-Media-Sweeper |
| `…/Configuration/Props` | Props | Medium | Pro7-Media-Sweeper |
| `…/Configuration/Workspace` | Workspace config, including screens and masks; reported as LevelDB in recent builds | Medium | Pro7-Media-Sweeper; community media-cleanup guide |
| `…/Configuration/Stage` | Stage display layouts | Medium | Pro7-Media-Sweeper |
| `~/Library/Application Support/RenewedVision/ProPresenter…` | Additional support data | Low: name varies by build | Observed in uninstall guidance |
| `~/Library/Preferences/com.renewedvision.*.plist` | App preferences | High | Renewed Vision uninstall guidance |
| `~/Library/Caches/com.renewedvision.ProPresenter` | Search/library caches (rebuildable, never captured) | High | Renewed Vision uninstall guidance |

**Containers Roadie never splits:** `Libraries`, `Playlists`, `Themes`, `Media`, `Presets`, the Workspace library and thumbnail folders.
**Category rules** live in `RULES` in `crates/roadie-core/src/scan.rs`; inside a classic workspace the same rules apply below `UserWorkspaces/<name>/`.

**Screen/output tier:** a `Workspace` folder (older versions' screen setup, not ProPresenter 22's `Workspaces`), and any `Screen*`, `Output*`, `Display*`, `Look*`, `Stage*`, `Audio*`, `*Device*` item. A folder holding known parts (for example `Configuration/`) is opened up, so `Configuration/Props` stays show content, `Configuration/Calendar` is its own choice and `Configuration/Workspace` is treated as setup.

## How media is referenced

ProPresenter files (version 7 and later, on both macOS and Windows) are Protocol Buffers. A media reference is a `URL` message with:

- `absolute_string`: for example `file:///Users/me/Downloads/pp-test/Media/background.png`
- `local`: a `LocalRelativePath`, meaning a **root** plus a **path relative to it**
- `platform`: macOS / Windows

Documented roots (from the ProPresenter7-Proto definitions):

| # | Root | macOS folder (Windows: the matching Known Folder) | Roadie tag |
|---|---|---|---|
| 1 | Boot volume | `/` | `boot` (never restored to the same place) |
| 2 | User home | `~/` | `home` |
| 3 | Documents | `~/Documents` | `documents` |
| 4 | Downloads | `~/Downloads` | `downloads` |
| 5 | Music | `~/Music` | `music` |
| 6 | Pictures | `~/Pictures` | `pictures` |
| 7 | Videos | `~/Movies` (Windows: Videos) | `movies` |
| 8 | Application Support | `~/Library/Application Support` | `appSupport` (only `RenewedVision/…` restored in place) |
| 9 | Shared | `/Users/Shared` | `shared` |
| 10 | Show | ProPresenter library folder | inside ProPresenter's folders |
| 11 | Desktop | `~/Desktop` | `desktop` |
| 12 | Current resource | relative to a bundle | n/a |

**Why this matters:** a file put back into the *same root folder* on another computer (`~/Downloads/pp-test/…` for a different user) matches the stored root + relative path. ProPresenter's Search Paths also match on "root + relative path", so the "folder I choose" placement keeps the structure (`<chosen>/downloads/pp-test/…`). If ProPresenter doesn't find a file there, add the chosen folder as a Search Path.

## How Roadie finds outside files

1. Reads every non-media file in the data and support folders (presentations, playlists, props, workspace, stage, themes). It skips `Media/`, thumbnails, cloud workspaces, ProPresenter's program files, large files and media/font file types.
2. Extracts every `file:///…` URL (including `file:///C:/…`), every raw `/Users/…` or `/Volumes/…` path, and every raw `X:\…` path.
3. Keeps paths outside ProPresenter's folders and system locations, whether or not the file still exists (missing ones are listed as missing). Trailing binary noise is trimmed when that leads to a file that exists.
4. Classifies each into a root tag and relative path (standard folders first, so `D:\Users\me\Videos\x.mov` is "Videos", not "drive D"), records which ProPresenter files use it, and writes everything (including references already missing on the source Mac) to `EXTERNAL-FILES.txt` and the manifest.

**Compressed data:** if a workspace database is stored compressed (LevelDB with Snappy blocks), or a playlist/bundle is zipped, links inside it aren't readable as plain text. With the experimental **Look inside compressed files** option, Roadie decodes LevelDB tables (`.ldb`/`.sst`, Snappy or uncompressed blocks), gzip and zip (stored/deflate) in memory and scans the result too. LevelDB `.log` files are uncompressed and are always scanned.

## How link updating works (experimental)

ProPresenter files are protobuf messages, and every field carries its own length, so text search-and-replace would corrupt them. Roadie's relinker:

1. Walks the message tree without a schema (varint, fixed, length-delimited fields; groups are rejected).
2. Finds `URL` messages: field 1 is a string that **exactly** equals a moved file's `file:///` URL. Every spelling is tried: strictly percent-encoded, macOS-style, raw, and either drive-letter case on Windows.
3. Replaces field 1 with the new URL, and replaces field 4 (`LocalRelativePath`) with the matching root and relative path on this Mac, then rewrites the length of every enclosing message.
4. **Proves** the change: putting the original URL messages back must reproduce the original file byte-for-byte. Otherwise nothing is written.
5. Saves the original into the import's restore point, then swaps the new file in atomically.

Plain strings that only *mention* a path (notes, RTF text) are never changed. Files that aren't protobuf, or that are compressed, are listed as "not updated", so you can add a Search Path instead. The LevelDB workspace database is never modified.

Unit tests check the Rust implementation byte-for-byte against a reference implementation that was itself checked with Google's protobuf runtime, and fuzz it with thousands of random inputs.

## Roadmap

| Priority | Item | Status |
|---|---|---|
| 1 | Collect layout reports from current ProPresenter builds (Macs and Windows PCs) | **Two in (22.0 Mac, 22.1 Windows); more welcome**, especially a Mac with a local workspace database and a Windows PC with a real show |
| 2 | Confirm the `Configuration/*` file names and formats per build, and tune `RULES` in `scan.rs` | **Done for 22.0 (Mac)**: all 14 files are mapped; other builds welcome |
| 2a | Learn whether ProPresenter converts a classic workspace into a workspace database (or back) when one is imported | Open: Roadie warns for now |
| 2b | Follow ProPresenter's show-folder settings (`applicationShowDirectory`, `userWorkspaces`, `PathSettings.proPaths`) when they point somewhere unusual | Each computer keeps its own (never transferred); the capture scripts record *where* they point, and `--docs-dir`/`--support-dir` cover unusual folders |
| 3 | Use the protobuf walker for *finding* links too (not only rewriting), reading the root enum directly | Planned |
| 4 | Read LevelDB workspace data (including Snappy blocks) for mask/workspace media | **Done (experimental)** |
| 5 | Optional relinking for "folder I choose" or different-user imports (opt-in, round-trip verified, restore point) | **Done (experimental)** |
| 6 | Hot Folders / Smart Playlists (folder references): offer whole-folder transfer | Detected as folder references today; transfer is opt-in |
| 7 | Fonts: detect fonts the show uses; optional font file transfer (license permitting) | **Done** (transfer is experimental) |
| 8 | Bibles, licenses, Planning Center, NDI: readiness checks and import warnings, nothing copied | **Done** (license check is experimental) |
| 9 | Sparkle update keys in ProPresenter's preferences: confirm with real layout reports | **Confirmed** (`SU…` keys); never transferred |
| 10 | Signed and notarized builds (Apple Developer account, Windows code-signing certificate) to remove the first-launch warnings | Optional |
| 11 | Confirm the Windows layout with layout reports from current builds | **Confirmed for a fresh 22.1 install**; a report from a PC with a real show is welcome |

## Windows

Windows locations Roadie 1.0 uses, confirmed on a fresh ProPresenter 22.1 install (see above).

| What | Where | How Roadie finds it |
|---|---|---|
| Show data (ProPresenter 22: workspaces) | `RenewedVision\ProPresenter` under Roaming AppData | Known Folder `RoamingAppData` |
| Data from older versions (libraries, playlists, themes, media, configuration) | `Documents\ProPresenter`, wherever Windows' Documents known folder points (it may be redirected to another drive or into OneDrive) | Known Folder `Documents` |
| Preferences | `RenewedVision\ProPresenter\Preferences` (`.proPref` files, `Settings.db`) and `PathSettings.proPaths` | Preferences tier: Windows to Windows only; network, communications, services, display and `PathSettings.proPaths` stay behind |
| Bibles | `%ProgramData%\RenewedVision\ProPresenter\Bibles` | Listed by Readiness, never copied (licensed per computer) |
| Logs, crash reports, analytics | `%LOCALAPPDATA%\RenewedVision\ProPresenter` | Never captured |
| Registration | `%ProgramData%\RenewedVision\ProPresenter\Registration` | Never offered, copied, opened or written |

Rules the Windows support follows:

- **Never assume `C:`.** The system drive, user profiles, Documents, AppData (Roaming and Local), ProgramData, Program Files, Downloads and Videos can each live on a different partition or drive letter: Group Policy, OneDrive or a folder's *Location* tab can move them. Every location comes from Windows' Known Folders API (`SHGetKnownFolderPath`, via the `dirs` crate), which follows redirection. Nothing is built from a hard-coded path.
- **Links are matched by known folder, not by drive.** A link into "Videos" on one PC maps to wherever "Videos" lives on the other, even if one PC keeps it on `C:` and the other on `E:`. Known folders are checked before drive letters.
- **Other drives are matched by label.** A link to a non-system drive (`D:\Media\…`) is recorded with the drive's label and matched to a drive with the same label on the receiving computer. A drive without a label is never matched, because its letter can belong to another drive the next day; you can choose a folder instead.
- **Cross-OS links.** With the experimental link update, `file:///C:/Users/…` ↔ `file:///Users/…` links are rewritten using ProPresenter's standard-folder roots (Documents, Downloads, Movies/Videos, Music, Pictures, Desktop), so moved media keeps working on the other system.
- **Windows file-name rules** are checked: no `< > : " | ? *`, no trailing dots or spaces, no reserved names (`CON`, `NUL`, `COM1`…). Exports from a Mac warn about them; imports on Windows skip them and list them in the log. Long paths are handled by Rust's standard library.
- **Online-only files:** placeholders of any cloud service are detected with the recall-on-access, recall-on-open and offline file attributes, without downloading anything.
- **Fonts (experimental):** per-user fonts go to `%LOCALAPPDATA%\Microsoft\Windows\Fonts` and are registered under `HKCU\…\Fonts`. Both steps are journaled, and undo removes them.

## Contributing a layout report

1. Quit ProPresenter.
2. Open Roadie ▸ **Fleet ▸ Create report…**, or run `roadie-pp layout --out layout.md`. On Windows, run `powershell -ExecutionPolicy Bypass -File .\tools\roadie-layout-capture.ps1`. The bypass applies to that one run only. No app installed on a Mac? Run `bash tools/roadie-layout-capture.sh`: it's read-only, replaces user-chosen names the same way (add `--names` to keep them), and also records format fingerprints, update settings and preference key names (never values).
3. Check the report. It contains ProPresenter's own folder names, counts, file types and sizes. Names people chose are replaced with short codes, and there are **no** file contents. Remove anything you'd rather not share.
4. Open an issue titled `Layout report: ProPresenter <version> (build <n>)` and attach it.

## Sources

- Renewed Vision support: ProPresenter file locations, Search Paths, Sync between computers.
- [greyshirtguy/ProPresenter7-Proto](https://github.com/greyshirtguy/ProPresenter7-Proto): reverse-engineered `.proto` definitions (MIT).
- [arlinsandbulte/Pro7-Media-Sweeper](https://github.com/arlinsandbulte/Pro7-Media-Sweeper): where media references live.
- [bussnet/propresenter7-php-lib](https://github.com/bussnet/propresenter7-php-lib) and its format specs: `.pro`, `.proplaylist`, `.probundle`, themes, URL/root mapping.
