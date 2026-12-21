<!--
=============================================================================
 File        : PROPRESENTER_LAYOUT.md
 Project     : Roadie for ProPresenter (https://github.com/id10tmau5/roadie-for-propresenter)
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

Renewed Vision does not publish ProPresenter's internal file layout. Everything here comes either from Renewed Vision's support articles or from community reverse-engineering, and each fact is labeled with how sure we are. **Real layout reports from current builds are the source of truth.** See [Contributing a layout report](#contributing-a-layout-report).

## Known locations

| Location (default) | What lives there | Confidence | Source |
|---|---|---|---|
| `~/Documents/ProPresenter/` | Main data folder ("Support Files" location, changeable in Settings ▸ Advanced) | High | Renewed Vision support articles |
| `…/Libraries/<Library>/*.pro` | Presentations (protobuf) | High | Pro7-Media-Sweeper, ProPresenter7-Proto |
| `…/Playlists/` | Playlist documents (protobuf, extension-less) | High | Pro7-Media-Sweeper |
| `…/Themes/<Theme>/` | Theme protobuf + `Assets/` folder | Medium | propresenter7-php-lib |
| `…/Media/` | Managed media, when "Manage Media Automatically" is on | High | Pro7-Media-Sweeper |
| `…/Configuration/Props` | Props | Medium | Pro7-Media-Sweeper |
| `…/Configuration/Workspace` | Workspace config, including screens and masks; reported as LevelDB in recent builds | Medium | Pro7-Media-Sweeper; community media-cleanup guide |
| `…/Configuration/Stage` | Stage display layouts | Medium | Pro7-Media-Sweeper |
| `~/Library/Application Support/RenewedVision/ProPresenter…` | Additional support data | Low: name varies by build | Observed in uninstall guidance |
| `~/Library/Preferences/com.renewedvision.*.plist` | App preferences | High | Renewed Vision uninstall guidance |
| `~/Library/Caches/com.renewedvision.ProPresenter` | Search/library caches (rebuildable, never captured) | High | Renewed Vision uninstall guidance |

**Containers Roadie never splits:** `Libraries`, `Playlists`, `Themes`, `Media`.
**Category rules** live in `RULES` in `crates/roadie-core/src/scan.rs`.

**Screen/output tier:** any `Workspace*`, `Screen*`, `Output*`, `Display*`, `Look*`, `Stage*`, `Audio*`, `*Device*` item. A folder holding a mix (for example `Configuration/`) is split, so `Configuration/Props` stays show content and `Configuration/Workspace` is treated as setup.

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

**Why this matters:** a file put back into the *same root folder* on another computer (`~/Downloads/pp-test/…` for a different user) matches the stored root + relative path. ProPresenter's Search Paths also match on "root + relative path", so the "folder I choose" placement keeps the structure (`<chosen>/downloads/pp-test/…`) and tells you exactly which folders to add as Search Paths.

## How Roadie finds outside files

1. Reads every non-media file in the data and support folders (presentations, playlists, props, workspace, stage, themes). It skips `Media/`, large files and media/font file types.
2. Extracts every `file:///…` URL (including `file:///C:/…`), every raw `/Users/…` or `/Volumes/…` path, and every raw `X:\…` path.
3. Keeps paths that exist outside ProPresenter's folders and aren't system locations. Trailing binary noise is trimmed when needed.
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
| 1 | Collect layout reports from current ProPresenter builds (Macs and Windows PCs) | **Needed: please contribute** |
| 2 | Confirm the `Configuration/*` file names and formats per build, and tune `RULES` in `scan.rs` | Waiting on reports |
| 3 | Use the protobuf walker for *finding* links too (not only rewriting), reading the root enum directly | Planned |
| 4 | Read LevelDB workspace data (including Snappy blocks) for mask/workspace media | **Done (experimental)** |
| 5 | Optional relinking for "folder I choose" or different-user imports (opt-in, round-trip verified, restore point) | **Done (experimental)** |
| 6 | Hot Folders / Smart Playlists (folder references): offer whole-folder transfer | Detected as folder references today; transfer is opt-in |
| 7 | Fonts: detect fonts the show uses; optional font file transfer (license permitting) | **Done** (transfer is experimental) |
| 8 | Bibles, licenses, Planning Center, NDI: readiness checks and import warnings, nothing copied | **Done** (license check is experimental) |
| 9 | Sparkle update keys in ProPresenter's preferences: confirm with real layout reports | Waiting on reports |
| 10 | Signed and notarized builds (Apple Developer account, Windows code-signing certificate) to remove the first-launch warnings | Optional |
| 11 | Confirm the Windows layout with layout reports from current builds | **Needed: please contribute** |

## Windows

Publicly documented Windows locations, which Roadie 1.0 uses. Layout reports from current builds are welcome to confirm them.

| What | Where | How Roadie finds it |
|---|---|---|
| Data (libraries, playlists, themes, media, configuration) | `Documents\ProPresenter`, wherever Windows' Documents known folder points (it may be redirected to another drive or into OneDrive) | Known Folder `Documents` |
| Support data, including Workspaces (ProPresenter 20 and later) | `RenewedVision\ProPresenter` under Roaming AppData | Known Folder `RoamingAppData` |
| Logs, crash reports | `%LOCALAPPDATA%\RenewedVision\ProPresenter` (7.13.1 and later) | Never captured |
| Registration | `%ProgramData%\RenewedVision\ProPresenter\Registration` | Never copied or opened |
| Preferences | Not a plist: not moved on Windows | n/a |

Rules the Windows support follows:

- **Never assume `C:`.** The system drive, user profiles, Documents, AppData (Roaming and Local), ProgramData, Program Files, Downloads and Videos can each live on a different partition or drive letter: Group Policy, OneDrive or a folder's *Location* tab can move them. Every location comes from Windows' Known Folders API (`SHGetKnownFolderPath`, via the `dirs` crate), which follows redirection. Environment variables are only a fallback. Nothing is built from a hard-coded path.
- **Links are matched by known folder, not by drive.** A link into "Videos" on one PC maps to wherever "Videos" lives on the other, even if one PC keeps it on `C:` and the other on `E:`. Known folders are checked before drive letters.
- **Other drives are matched by label.** A link to a non-system drive (`D:\Media\…`) is recorded with the drive's label and matched to a drive with the same label on the receiving computer; you can also choose a folder instead.
- **Cross-OS links.** With the experimental link update, `file:///C:/Users/…` ↔ `file:///Users/…` links are rewritten using ProPresenter's standard-folder roots (Documents, Downloads, Movies/Videos, Music, Pictures, Desktop), so moved media keeps working on the other system.
- **Windows file-name rules** are checked: no `< > : " | ? *`, no trailing dots or spaces, no reserved names (`CON`, `NUL`, `COM1`…). Exports from a Mac warn about them; imports on Windows skip them and list them in the log. Long paths are handled by Rust's standard library.
- **Online-only files:** OneDrive and Dropbox placeholders are detected with the recall-on-access and offline file attributes, without downloading anything.
- **Fonts (experimental):** per-user fonts go to `%LOCALAPPDATA%\Microsoft\Windows\Fonts` and are registered under `HKCU\…\Fonts`. Both steps are journaled, and undo removes them.

## Contributing a layout report

1. Quit ProPresenter.
2. Open Roadie ▸ **Fleet ▸ Create report…**, or run `roadie-pp layout --out layout.md`. On Windows, run `powershell -ExecutionPolicy Bypass -File .\tools\roadie-layout-capture.ps1`. The bypass applies to that one run only. No app installed on a Mac? Run `bash tools/roadie-layout-capture.sh`: it's read-only, anonymizes user-named folders (add `--names` to keep them), and also records format fingerprints, update settings and preference key names (never values).
3. Check the report. It contains folder names, counts, file types and sizes. It contains **no** file contents and no individual file names. Remove anything you'd rather not share.
4. Open an issue titled `Layout report: ProPresenter <version> (build <n>)` and attach it.

## Sources

- Renewed Vision support: ProPresenter file locations, Search Paths, Sync between computers.
- [greyshirtguy/ProPresenter7-Proto](https://github.com/greyshirtguy/ProPresenter7-Proto): reverse-engineered `.proto` definitions (MIT).
- [arlinsandbulte/Pro7-Media-Sweeper](https://github.com/arlinsandbulte/Pro7-Media-Sweeper): where media references live.
- [bussnet/propresenter7-php-lib](https://github.com/bussnet/propresenter7-php-lib) and its format specs: `.pro`, `.proplaylist`, `.probundle`, themes, URL/root mapping.
