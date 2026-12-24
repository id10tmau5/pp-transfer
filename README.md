<!--
=============================================================================
 File        : README.md
 Project     : Roadie for ProPresenter (https://github.com/id10tmau5/roadie-pp)
 Description : Project overview, install, usage, safety model and limits.
 Author      : Rocky Cooper (id10tmau5)
 Version     : 1.0.0
 Created     : 2026-12-21
 License     : MIT
=============================================================================
-->

# Roadie for ProPresenter

![Roadie for ProPresenter](design/brand/wordmark-dark.png)

Roadie moves a **ProPresenter** show (version 7 and later, including the newer year-numbered releases) from one computer to another. A typical use is copying your main location's show to a portable rig. Roadie runs on **macOS and Windows**, and can move show content between them in either direction. You decide exactly what moves, and every change on the receiving computer can be undone.

Roadie is a desktop app (Rust + Tauri) with a command-line twin (`roadie-pp`). Both run on one shared engine, written in Rust. Roadie has no accounts and no network services, and it never sends anything anywhere.

> **Use at your own risk.** Roadie is free, open-source software, provided "as is" with no warranty. It copies, replaces and removes files on the computers you run it on. It checks its work and keeps restore points, but no software is perfect: **keep your own, separate backup of every computer before using it.** You're responsible for the computers you use it on and the data on them, and the authors and contributors aren't liable for lost data, damaged files or any other problem that results. See the [Disclaimer](#disclaimer) and the [MIT License](LICENSE).
>
> Roadie isn't made by, affiliated with or endorsed by Renewed Vision. ProPresenter is a registered trademark of Renewed Vision, LLC.

---

## Why not just use ProPresenter's Sync?

ProPresenter's built-in **Sync** is the supported way to share content: through a shared folder in older versions, and through ProPresenter Cloud in ProPresenter 22, which no longer has Local Sync. If it works for you, use it. Roadie exists for teams that need more control or more safety:

| | ProPresenter Sync | Roadie |
|---|---|---|
| Granularity | One checkbox per category ("Support Files" bundles screens, looks, props, macros…) | Any category, any single item or file (the workspace library is one unit). Screen/output setup is kept separate from show content. |
| Before overwriting | "Replace My Files" on or off | Lists new / changed / identical / local-only files, and lets you choose per item |
| Undo | None | Every import creates a restore point. One click undoes it, and the undo can be undone too. You can also undo single files. |
| Changed mid-transfer | — | Notices ProPresenter starting, and files changing while they're copied. Then redoes just those files, with full re-verification. |
| Integrity | Copy | SHA-256 for every file, verified after writing and again before importing |
| Free space | Not checked | Checked on every drive involved **before anything starts**, and again right before writing |
| Version awareness | None | Warns about **any** ProPresenter or OS difference: major, minor, patch or build |
| Fonts | Not handled | Finds the fonts the show actually uses and warns about missing ones. Can optionally bring user-installed font files (experimental). |
| Readiness | None | Read-only checks: auto-updates (OS and ProPresenter), backups, online-only cloud files, NDI, Bibles, screens and audio |
| Several computers | None | Fleet view lines up every computer's versions, fonts, Bibles, update settings and screens |
| Paper trail | None | `PROVENANCE.txt`, manifest, and per-run logs on both computers |
| Files outside ProPresenter's folders | Not moved | Found by scanning ProPresenter's files for links, then documented, optionally packed, and put back in the matching folder for the other computer's user (or in a folder you choose) |
| macOS ↔ Windows | — | Show content moves both ways. Links are matched by standard folder (Documents, Videos…), never by drive letter or user name. |
| Vendor support | Yes | No. Roadie is a community tool and relies on ProPresenter's undocumented folder layout. |

Neither tool moves Bibles, licenses or sign-ins such as Planning Center. See [Known limits](#known-limits).

### Where ProPresenter 22 keeps the show

ProPresenter 22 keeps the show in its app-data folder (`~/Library/Application Support/RenewedVision/ProPresenter` on a Mac, `AppData\Roaming\RenewedVision\ProPresenter` on Windows), not in `Documents/ProPresenter` like older versions. Roadie checks both and shows what it finds in plain categories:

- A **classic workspace** (`UserWorkspaces/<name>`) is offered folder by folder: presentations, playlists, themes, media, presets and setup.
- ProPresenter's newer **workspace library** (`Workspaces`: a database plus the list of workspaces) is offered as one item, because its parts only work together.
- **ProPresenter Cloud workspaces are never copied.** They sync through ProPresenter Cloud, so sign in on the other computer instead; copying them by hand could clash with that sync.
- **Thumbnail previews** are left out unless you ask for them. They're only preview images, and ProPresenter can normally make them again.
- ProPresenter's **own program files**, caches and Bibles are never offered. The export screen lists what was left out on purpose, and why.
- **Calendar (scheduled cues)** is its own choice: presentations, macros or messages ProPresenter starts by itself at set times. Pick it if the other computer should run the same schedule; the import screen reminds you to glance at the times. Macros themselves move with the show as usual.
- **Groups, labels & shortcuts** (song section names and colors, slide labels, keyboard shortcuts, CCLI details) move with the show. Screens, stage layouts, test patterns, audio and **connected devices** (MIDI, switchers) are setup that stays put unless you choose it.

These layouts come from real reports from a production Mac running ProPresenter 22 and a Windows PC with a fresh install; see [docs/PROPRESENTER_LAYOUT.md](docs/PROPRESENTER_LAYOUT.md).

---

## Install

Download the file for your system from [Releases](../../releases). Every release also includes `SHA256SUMS.txt` so you can check your download.

**macOS 14 Sonoma or later (Apple Silicon or Intel)**, the same as current ProPresenter releases

1. Open the `.dmg` and drag **Roadie for ProPresenter** to Applications.
2. The first time you open it, macOS blocks it, because the app is open source and isn't notarized by Apple (it only carries a free, "ad-hoc" signature). Click **Done**, not *Move to Trash*, then go to **System Settings ▸ Privacy & Security**, scroll down, and click **Open Anyway** next to "Roadie". The button appears for about an hour after you tried to open Roadie; if it's gone, open Roadie again. macOS asks again for each new version you install.
3. If macOS asks, allow access to **Documents** (where older ProPresenter versions keep their files). If you use USB drives, network folders or a cloud folder, allow those too. macOS can ask again after an update.

**Windows 10 (1903 or later) or Windows 11, 64-bit**

1. Run the `-setup.exe` installer. It installs for your user only and doesn't need administrator rights. An `.msi` is also provided for managed installs (not for beta releases).
2. Windows SmartScreen may warn about an unrecognized app, because the build isn't code-signed. Click **More info ▸ Run anyway**.
3. Roadie uses Microsoft Edge WebView2, which is built into Windows 11. On Windows 10, the installer downloads it if it's missing.

**The command-line tool** `roadie-pp` is a separate `.zip` for each platform:

- *macOS:* unzip it and run `./roadie-pp help` in Terminal. macOS blocks it the first time; allow it under **System Settings ▸ Privacy & Security ▸ Open Anyway**, then run it again.
- *Windows:* unzip it and run `.\roadie-pp.exe help` in a terminal. If SmartScreen steps in, click **More info ▸ Run anyway**.

**Check that a download is genuine** (optional). Compare it with `SHA256SUMS.txt`, or, with the GitHub CLI, confirm it was built by this repository: `gh attestation verify <file> -R id10tmau5/roadie-pp`.

**The first time Roadie runs on a computer**, it shows the [disclaimer](#disclaimer). Nothing else can be used until you tick *I've read this and accept the risk* and press **Accept and continue** (or **Quit**). The command line asks you to type `ACCEPT` instead. Accepting in either one counts for both, on that computer.

---

## Using it

### Export (on the computer where the show was built)

Exporting only **reads** ProPresenter's folders; nothing on that computer changes. Close ProPresenter while it runs (see [If ProPresenter is opened mid-task](#if-propresenter-is-opened-mid-task)).

The first screen shows a rough time guide for exporting everything, plus a few minutes for your choices.

1. **How.** Choose how you'll pick what goes in.
   - **Guided:** describe your situation, and Roadie works out what to take. You don't need to know how ProPresenter stores things. It asks what you're trying to do (run the service elsewhere, send the latest changes, replace this computer, keep a safety copy, or share a few things) and, where it matters, whether the other computer has the same screens, whether it should start the same things by itself, and how you'll get the archive there. No answer is picked for you, only questions that apply are shown, and every one has a safe **"Not sure"**. Then **What we'll take** lists every part in plain words with its size and the reason it's in or out, outside files included. Tick or untick anything. Parts that ProPresenter keeps as one set (service orders, lower thirds, messages, timers, macros) say so, because the whole set is swapped on the other computer. Songs in ProPresenter Cloud and Bibles stay behind, and that's said at the top of the list. If you go back and change an answer, choices that still fit are kept.
   - **Advanced:** everything that exists, shown as an expandable tree, grouped **by category** (Media, Libraries, Calendar…) or **by folder** (nested the way it sits on disk). Each category and folder shows its file count and total size, and ticking it covers everything inside. Tick exactly what you want, down to single files.
   - **Everything:** all of it in one step. You confirm a warning for each machine-specific item.

   **Thumbnail previews** are left out unless you ask for them: a switch in Everything, "Preview pictures" in Guided's list, and their own row in the tree in Advanced. A **Not offered on purpose** note lists anything Roadie deliberately leaves out on this computer, such as ProPresenter Cloud workspaces.

   Below your choices, a running total shows how many items, files and how much space you've selected. In case you're short on space or time, fine print names the big parts you could leave out, with their sizes: parts the show runs without (thumbnails, app preferences), and parts that are only optional in certain cases, such as media the other computer already has. If the destination is already known and the selection won't fit, it says so.
2. **Outside files** (part of What we'll take in Guided). Roadie looks for media and other files the show uses from *outside* ProPresenter's folders (a cloud folder, Desktop, Downloads, other drives), and you choose whether to bring them. Files that are only in the cloud aren't downloaded while looking; Roadie says how much would be downloaded if you bring them. Files that are already missing on this computer are listed too.
3. **Destination.** The size of your selection is shown, and any destination without enough room for it is marked. [Cloud folders](#cloud-folders) and connected drives are found automatically, and Guided only lists the kind of place you said you'd use. You can also pick any other folder. Nothing is picked for you; the export folder from Settings comes first in the list. Roadie only looks at the places it lists. It writes a small test file, removed at once, to the one you choose. The drive's format is checked: FAT32 drives can't hold files over 4 GB, and a `.zip` that would be bigger is left out with a note. You can also add a single-file `.zip` copy, and switch on a **dry run** that checks and plans everything but writes nothing.
4. **Review.** You see every item and its size, and **how long it should take** for your exact choices and destination (a range, plus the time of day it should finish). A **free-space table** shows each drive that will be written to, what it's for, how much is needed (with a safety margin) and how much is free. Warnings are listed, and serious ones need a tick to confirm. If you chose macros without other parts they can trigger (props, messages, timers…), a note reminds you. You can also save your choices as a **profile**.
5. **Export.** See [Progress while it runs](#progress-while-it-runs). Files are copied and hashed, then everything is re-read and verified. Only then is the archive renamed into place, so an interrupted export never looks complete. Guided ends with the next steps for a USB stick, a cloud folder, a single file or a safety copy.

### Import (on the receiving computer)

1. **Open** a `.roadie` folder or its `.zip`. It is **fully verified** before you decide anything. A damaged, incomplete or altered archive is refused. Files the system adds when someone browses the folder (such as `.DS_Store`, or `._` files on a USB drive) are ignored, listed and never imported.
2. **About.** See where the archive came from, a version table (source vs this computer), missing fonts and Bibles, differences in screens and audio, and any notes about moving between macOS and Windows.
3. **Choose** what this computer should get (Guided, Advanced or Everything). Guided asks what you're doing (getting the latest changes, running the service here, taking over, bringing changes back, putting this computer back from its own copy, or taking a few things), whether anyone changed something here that you want to keep and, where it matters, whether the screens and equipment are the same (Roadie shows how many screens each computer had). **"Not sure" never replaces anything that's already here.** If both computers have a ProPresenter 22 library, only one can be here: Roadie shows the size and date of each, and the comparison has one button to use the other one. Then **What we'll bring in** lists every part with the reason. Outside files go to the matching place by themselves, and you're only asked when there isn't one. The same sizes, running total and space-saving tips as on export are shown, and a heads-up appears if the selection won't fit on ProPresenter's drive here. Screen/output setup and app preferences are **never** imported unless you explicitly ask for them. If the archive stores the show differently from this computer (a classic workspace vs ProPresenter 22's workspace library), the review screen warns that ProPresenter may not show it: try it first, and use Undo if needed. If the archive holds thumbnail previews, they're left out unless you ask for them. App preferences are only offered when both computers are Macs or both are Windows, and this computer keeps its own passwords, show-folder location and identity.
4. **Outside files** (if you chose any). Choose where each group goes:
   - **The same place, adjusted for this computer's user.** For example, `~/Downloads/x` goes to this user's Downloads, Windows' Videos maps to macOS' Movies, and a drive goes to the drive with the same name. ProPresenter stores links as "standard folder + relative path", so it usually finds the files with no extra setup.
   - **A folder I choose.** The folder structure is kept.
   - **Don't bring them.**

   Outside files never go into system folders, `~/Library`, `AppData` or hidden folders, and can never be "cleared". For files from a network share, *The same network share* is offered too. Roadie doesn't contact a share unless you choose that.

   If the drive, share or folder can't be reached, Roadie says which files won't come in, and you can connect it and compare again, or choose a folder instead.
5. **Existing files.** Roadie compares the archive with this computer and shows what already exists. Guided has asked about this already and uses your answer. In the other modes, choose one of these for each item:
   - **Replace changed files:** identical files and files that only exist here stay untouched.
   - **Keep this computer's files:** only add what's missing.
   - **Clear out and replace:** the result is an exact copy of the source, and this computer's previous files go into the restore point. ProPresenter Cloud workspaces and this computer's private settings are never cleared.
   - **Skip:** nothing from this item is imported.

   The **workspace library** can't be merged, because it's one database. *Keep* leaves this computer's library exactly as it is, and *Replace* swaps the whole library.

   If nothing in the archive would take the place of what's here (for example, because every file was left out as a program), *Clear out and replace* leaves this computer's files alone and says so. A file never takes the place of a folder with the same name: it's left out and listed.

   Databases move together with their side files (`-wal`, `-shm`, `-journal`), so one computer's database never meets another's leftovers. If any part of the workspace library would have to be left out, none of it is imported.

   You can also save an **extra backup copy** of everything that's about to change, to a cloud folder or a drive.
6. **Review.** See exactly what will happen, how long it should take, the free-space table, and every warning.
7. **Import.** Before anything changes, free space is checked again on every drive the import touches: ProPresenter's folders, outside-file folders, the restore point and the backup folder. If one is short, the import stops and nothing changes. Every file written is verified (see [Progress while it runs](#progress-while-it-runs)). If anything fails, or you press Cancel, **everything is rolled back automatically**.
8. **Done.** The **Undo this import** button is right there. Past imports are listed under **Restore points**.

### Progress while it runs

- **Overall bar** for the whole task, with elapsed time, current speed, time left and the time it should finish. The same progress shows on the Windows taskbar button or the Mac Dock icon.
- **A bar for each step** (checking, copying, verifying, compressing…) with files and bytes. Bars that are still working pulse with a soft glow and a moving highlight, so you can tell it isn't frozen during a long single file. They turn amber while paused and go still when done.
- **"Where it's at" side panel:** every step (done ✓, now ▶, still to come ○), every item you chose with the one being worked on highlighted and its own small bar, the exact file being worked on, and the last few files finished. Familiar names going by make it easy to judge how far along it really is.
- **Why it can look long.** The **i** next to every time estimate explains it. Roadie deliberately goes over your show two to four times: it checksums each file while copying, reads it back to verify, and does it again for a `.zip`. Imports also compare first, save a restore point, and verify after writing.
- **How estimates work.** Before a task, Roadie times a quick test on each drive involved (it reads and writes a 64 MB temporary file, which is deleted straight away, and skips the write test on a drive with less than 1 GB free). After every real run it learns each drive's actual speed, so estimates improve over time. Speeds are kept in `speeds.json` in Roadie's own folder. Uploading to a cloud service afterwards isn't included.

### If ProPresenter is opened mid-task

Roadie watches for ProPresenter starting while an export, import or undo runs. If it does:

1. ProPresenter is **frozen** within about a second, before it gets far enough to read or write show files, and the task **pauses**.
2. Roadie comes to the front and asks: **Cancel the launch (recommended)** closes ProPresenter and the task carries on. **Open it anyway (not advised)…** shows the risks, and you must tick *I understand* and then press **I'm sure, open ProPresenter anyway**.
3. No answer within 2 minutes cancels the launch.

Opening it anyway is logged and noted on the result screen, along with what to check. On export, ProPresenter writes its own files as it opens and runs, so a half-old, half-new copy can end up in the archive. Files that changed while being copied are listed, and **Check and repair** (below) fixes them. On import it's riskier: ProPresenter can load a half-placed show and save it back over the imported files. Final verification catches overwritten files and rolls back the import.

**Repair instead of starting over.** When ProPresenter was open during a task (or, for exports, when files changed while being copied), the result screen offers **Check and repair**. Quit ProPresenter first (it can save files as it quits), then check. Checking only reads. It lists exactly which files changed, which are new and which are gone, with a time estimate for each option:

- **Repair just those files.**
  - *Export:* only the changed files are copied again. Unchanged files are hard-linked from the existing archive, which is instant, or copied where the drive can't link. Then every file is verified, and the `.zip` is rebuilt. The repaired archive is built next to the old one and swapped in only after it verifies, so a failed repair leaves the old archive exactly as it was.
  - *Import:* the archive's copy of each changed file is put back inside a new restore point. Then **every** imported file is checked. If anything still doesn't match, the repair undoes itself. A successful repair can also be undone later.
- **Redo the whole thing.**
  - *Export:* your choices are kept and you go straight to Review. If you leave them as they are, the old archive is removed once the new one verifies. If you change something, the old one stays. Review says which it'll be.
  - *Import:* the import is undone first, then you're taken back to compare and review with the same choices. The archive doesn't need verifying again.
- **Not sure** follows Roadie's suggestion. Roadie suggests a repair when no more than 50 files changed and together they're either under 64 MB or less than half of the show; otherwise it suggests redoing it all.

Files whose links were updated (experimental) have no exact copy in the archive. The check names them; Undo or a full redo fixes them. If ProPresenter is opened *during* an import and verification then fails, the import still rolls back automatically, because patching files while ProPresenter has a half-placed show open isn't safe. **Back to review** then runs it again with the same choices; the archive doesn't need verifying again.

The command line can check and repair at any time, not only straight after a task, on the computer that made the archive (or did the import): `roadie-pp repair export` and `roadie-pp repair import` (see [Command line](#command-line)).

Roadie can't stop ProPresenter from launching at all (that would need system-level changes, which Roadie never makes), so "freeze within a second" is the guarantee. The command line works the same way when run in a terminal: press Enter to cancel the launch, or type `OPEN` and then `I UNDERSTAND`.

### Partial restore

**Restore points ▸ Choose items…** lists every change in a restore point. For one that's already fully undone, the button reads **Browse / copy out…**.

The list works like this:

- **Group them** by show/item, category, folder, type of change, original drive, created date, modified date, file type, size or owner (owner is best effort). You can also filter by name.
- Tick single files, folders or whole groups.
- **Check selected** warns about anything edited or deleted since the import. Those edits aren't lost: the current versions are saved in the new restore point first.
- **Undo selected…** puts back only those. A file always goes back to exactly how it was before the import, and the workspace library goes back as a whole. The rest stays as it is. The restore point shows *Partly undone*, and **Undo the rest** finishes the job later. If an undo can't put something back (a file is locked, say), the restore point also stays *Partly undone* and the undo can simply be tried again.
- **Copy out for inspection…** copies the originals to a folder you choose, without touching ProPresenter. If you want to compare, it can also copy the current versions into side-by-side `before/` and `after/` folders, with a checksum list and a short report.

Clear-and-replace imports save files one by one, so any single file can come back.

### Look and feel

Roadie opens with a short splash: the logo's pulse line runs like a heart monitor at least six times, and keeps going until Roadie has finished checking the computer. Screens fade in gently, and progress bars pulse while they work. If the computer is set to reduce motion (macOS **Accessibility ▸ Display ▸ Reduce motion**, Windows 11 **Accessibility ▸ Visual effects ▸ Animation effects**, Windows 10 **Ease of Access ▸ Display ▸ Show animations in Windows**), all of this is switched off and the splash closes as soon as Roadie is ready.

### Moving between macOS and Windows

Presentations, libraries, playlists, themes, media and show controls move in either direction. A few things don't move between systems:

- **App preferences** never move between systems: they only move Mac to Mac or Windows to Windows. Roadie blocks them for cross-system imports. Passwords (ProPresenter Remote and Stage) and the computer's own identity are never included, and the receiving computer keeps its own.
- **Screen, output and device setup** is tied to each system's hardware and drivers. It can be included, but it's marked as a warning and you should expect to rebuild it.
- **Fonts** must be installed for the receiving system. Roadie lists the ones that are missing.
- **File names** Windows can't store (`< > : " | ? *`, a trailing dot or space, reserved names like `CON`) are flagged on export. When importing on Windows, they're skipped and listed.

On Windows, Roadie never assumes `C:`. Documents, Videos, AppData and the other standard folders can live on any drive, and Roadie finds them through Windows' Known Folders.

### Readiness

**Readiness** checks the things that tend to surprise people on a service day. It only reads settings, and each item tells you where to change it yourself:

- **Automatic updates:** whether macOS or Windows may install updates (and restart) by itself, and whether ProPresenter updates itself.
- **Backups:** Time Machine on macOS, File History on Windows. If you use another backup tool, you can skip this check on that computer.
- **Cloud folders:** counts **online-only** files in every [cloud folder](#cloud-folders), so you can make the folder available offline before the service. It names the menu option that service uses. Cloud services that show up as a drive of their own can't be checked this way, and Roadie says so.
- **NDI and Planning Center:** whether NDI software is installed, and a reminder that sign-ins don't travel with files.
- **Bibles:** lists installed Bible modules. Imports warn when the source computer had Bibles this one doesn't. Bibles are licensed per computer and are never copied.
- **Screens and audio:** displays, resolutions, graphics and audio devices, with no serial numbers. This record is saved in every export, so the receiving computer can tell you what's different.

After each import, a **rehearsal reminder** suggests a run-through. You can turn it off in Settings.

### Cloud folders

Roadie treats every cloud service the same: Dropbox, Google Drive, OneDrive, iCloud Drive, Box, Proton Drive, Nextcloud, Synology Drive, pCloud and others. It asks the operating system and the services' own records where their folders are, so a folder that's only *named* "Dropbox" doesn't count. If yours isn't listed, pick its folder yourself; everything else works the same.

- **After an export,** keep the computer on until the service's own app says it's up to date. Roadie can't see an upload finish.
- **Before an import,** wait until the app on that computer is up to date too. Roadie checks every file first, so an archive that's only half there is refused, not imported.
- **Services with a drive of their own** (such as Google Drive on Windows) don't tell how much cloud space is left, so Roadie doesn't show a number for them. It does count the room their temporary copy needs on this computer.
- A cloud folder's name can hold an e-mail address. Roadie shows a short name instead, such as "Google Drive ▸ Shows". The full path of an outside file is kept in the archive's manifest, because updating links needs it.

### Fleet

Save a **system snapshot** (`.roadiesystem`) on each computer that runs the show and put the files somewhere shared, such as a cloud folder. Then compare them under **Fleet**. Roadie shows the computers side by side, with differences first:

- ProPresenter and OS versions, and processor
- fonts missing on each computer, and Bibles
- update settings, backups and NDI
- displays and default audio output

You can save the comparison as a Markdown table. Fleet also creates a **folder layout report** for support requests: counts, file types and sizes, with the names people chose replaced by short codes.

### Experimental features

These are **off by default**, marked **EXPERIMENTAL** in the app, and turned on per computer in **Settings**. Everything they change still goes through restore points, so it can be undone.

| Feature | What it does |
|---|---|
| Update links to moved files | When outside files land somewhere new (a folder you chose, a different user name, another drive letter), Roadie rewrites the links inside ProPresenter's files to match. It understands the file format: only link fields change, every enclosing length is fixed, and a reverse pass must reproduce the original byte-for-byte or the file is left alone. Files it can't change safely are listed. ProPresenter's workspace database is never edited. |
| Look inside compressed files | Scans also read inside gzip, zip and LevelDB (ProPresenter's workspace database) files, so links and fonts stored there aren't missed. Read-only, in memory, with size limits. |
| Bring font files along | Exports can include the font files the show uses: only fonts someone installed, never the operating system's own. Imports install them for the receiving user only (`~/Library/Fonts` on macOS; the per-user Fonts folder plus its registry entry on Windows). Undo removes them. **Check the font licenses first.** |
| ProPresenter license check | Readiness guesses whether ProPresenter is licensed on this computer from whether license data is present. It never reads license values. |
| Screen Configuration screenshot | Adds a button to the import review for recording ProPresenter's Screen Configuration window before changes. On macOS you click the window, and macOS asks for Screen Recording permission the first time. On Windows it opens the Snipping Tool. |

### Profiles and systems

- **Profiles** save an export, an import, or an export + import pair. A profile counts for the one start you press; the screen shows its name, with **Don't use it** to drop it. If parts of a category were handled differently, the most careful answer is saved. Import profiles are saved by category, so they work with future archives. They're kept in Roadie's own folder (**Settings ▸ Folders ▸ Show Roadie's folder**, in `Profiles`). You can save a copy of the `.roadieprofile` file to a cloud folder and add it on another computer. Guided answers aren't stored, only what they chose, so a Guided export opens again as Advanced with the same items ticked.
- **Systems** remembers every computer you've exchanged archives with: nickname, role (main / secondary / portable…), favorite, trusted, and "wired the same as this computer". Trusted only hides the "unfamiliar source" note. It never skips a safety check.
- **Hiding notes.** Informational notes have a "Don't show this note again on this computer" option, which you can undo in Settings. Serious warnings (version risks, screen setup, program files, failed checks) can't be hidden.

---

## Safety model

**Nothing can stay broken:**

- **Restore point on every import.** Each change is written to an append-only, `fsync`'d journal *before* it happens, and every file that gets overwritten or removed is saved into the restore point first. Moves across drives are verified copy-then-delete.
- **Automatic rollback** on any error or cancel. If the computer loses power or the app is killed mid-import, Roadie notices at the next launch and offers to roll back. An interrupted *undo* is finished instead.
- **Undo can itself be undone.** Reverting creates its own restore point. If there isn't room to copy the originals back, they're moved back instead, which needs no extra space on the same drive.
- **Repairs are safe too.** An export repair builds a new archive beside the old one and swaps it in only once it verifies. An import repair has its own restore point and undoes itself if anything fails to verify.
- **No automatic deletion.** Restore points are never deleted automatically. Only you can delete one, and you have to confirm.
- **Still keep your own backups.** None of this replaces a real backup of each computer. See the [Disclaimer](#disclaimer).

**Checks before anything changes:**

- **Free space** on every drive a task will write to, grouped by drive with a safety margin (5% + 200 MB). It's checked at the start and again right before writing.
- ProPresenter must be closed, and if it's opened during a task it's frozen until you choose what happens. Roadie runs one task at a time and refuses to run as root.
- The destination and the backup folder can't be inside ProPresenter's own folders, even through a shortcut or link.
- If a folder can't be read, the export stops and names it, rather than leaving something out quietly.

**Verification:**

- SHA-256 for every file, computed while streaming, so each file is read once. Exports are re-read after writing. On import, each file is checked before it's moved into place and again after. The re-read after writing can be switched off in **Settings ▸ Safety**, which is faster but not recommended.
- `Seal.json` makes edits to the manifest or checksum list detectable. This is tamper *evidence*, not a cryptographic signature; see [SECURITY.md](SECURITY.md).

**Hardening:**

- **Paths.** Archive paths can't contain `..`, absolute paths, drive letters or control characters. They can't pass through symbolic links or junctions, and they can't leave the allowed folders. Zip entries are checked *before* extraction ("zip slip"), as are their sizes.
- **No surprise files.** Archives with extra, missing or changed files, links or special files are rejected, and so are items whose names point at a folder Roadie never touches. Files that look like programs (`#!` scripts, Mac, Windows or Linux programs, and script or installer types such as `.bat`, `.ps1`, `.command` or `.pkg`) are flagged and left out, and only the command line can include them (`--include-program-files`). Imported files are never made executable. System clutter such as `.DS_Store` is the one exception to "no extra files": it's ignored, never imported.
- **Outside files stay out of system folders.** With *Same place*, an outside file can't land in a hidden folder, `Library` or `AppData` (where startup items live); choose a folder instead.
- **Preferences.** On a Mac, only ProPresenter's own domains are accepted, the file must be a real property list, and it's applied through macOS `defaults`. Passwords, the cloud-collaboration identity (`CRDTPeerIdentifier`) and updater state are removed before export, and on import the receiving Mac keeps its own values; if that can't be done safely, nothing is changed. Settings that belong to one computer (its network name, crash-report ID, license acceptance) stay with that computer too. The receiving computer also keeps its own show-folder settings (`applicationShowDirectory`, `userWorkspaces`), so each computer keeps ProPresenter pointed at its own folders. On Windows, the network, communications, services (sign-ins) and display preference files and `PathSettings.proPaths` stay behind, and **Clear out and replace** never removes them. Preferences only move between computers of the same kind.
- **Never touched.** ProPresenter's program files (`Helpers`), caches, crash logs, Bibles, its license (`Registration`) and ProPresenter Cloud workspaces are never offered, and archives that try to write there are rejected. **Clear out and replace** never clears a cloud workspace on the receiving computer.
- **Commands.** System tools run by absolute path with argument lists, never through a shell.
- **The app.** The window can only call Roadie's own commands and open native file pickers. A strict Content-Security-Policy allows only Roadie's bundled scripts and styles, and no remote content is ever loaded. The only web page Roadie ever opens is the license on GitHub, in your own browser, and only when you click **View on GitHub**.

---

## Archive format (`.roadie`)

A `.roadie` archive is a folder, and works the same on macOS and Windows:

```
Name.roadie/
  Manifest.json          items, categories, sizes, source system snapshot, outside-file references
  Checksums.sha256       SHA-256 of every payload file (shasum-compatible)
  Seal.json              hashes of Manifest.json and Checksums.sha256
  PROVENANCE.txt         human-readable origin: computer, model, machine ID, OS and ProPresenter
                         version/build, date and contents, plus the disclaimer line
  EXTERNAL-FILES.txt     every link to a file outside ProPresenter's folders: included, skipped or missing
  SCREENS-AND-AUDIO.txt  the source computer's displays and audio devices
  Logs/                  log of the run that created it (or last repaired it)
  payload/docs|support|prefs|external/...
```

The optional `.zip` copy holds the same folder, with a `.sha256` file next to it.

To verify by hand on macOS: `cd Name.roadie && shasum -a 256 -c Checksums.sha256`

---

## Command line

```bash
roadie-pp disclaimer                                   # read (and with --accept, accept) the disclaimer
roadie-pp license                                      # the MIT License
roadie-pp scan                                         # list everything (! = machine-specific)
roadie-pp scan --external                              # files the show uses from outside ProPresenter's folders
roadie-pp layout --out layout.md                       # folder layout report (no file contents, names replaced)
roadie-pp export --to ~/Desktop/PP --category themes --category libraries --category playlists
roadie-pp export --to /Volumes/USB --everything --zip --dry-run
roadie-pp export --to /Volumes/USB --everything --include-thumbnails   # thumbnails are opt-in
roadie-pp verify  ~/Desktop/PP/Roadie_Main_2026-12-21_1730.roadie   # checksums and seal, changes nothing
roadie-pp inspect ~/Desktop/PP/Roadie_Main_2026-12-21_1730.roadie
roadie-pp import <archive> --everything --policy keep --external-placement same --dry-run   # preview a whole-show import
roadie-pp import <archive> --category themes --policy replace --backup-to ~/Desktop
roadie-pp import <archive> --category external --external-placement same --policy replace
roadie-pp restore list
roadie-pp restore undo <id>                            # add --dry-run to only see what it would do
roadie-pp restore show <id>                            # every change, numbered
roadie-pp restore check <id> --only type:removed       # edited or deleted since the import?
roadie-pp restore undo <id> --only "ProPresenter data/Themes/Mine.pro"
roadie-pp restore copy <id> --to ~/Desktop/look --only ext:mov --with-current
roadie-pp repair export ~/Desktop/PP/Roadie_Main_2026-12-21_1730.roadie --check   # what changed since the export?
roadie-pp repair import <restore-id> --archive <the archive that was imported>     # put back changed files
roadie-pp readiness                                    # read-only service-day checks
roadie-pp fleet snapshot --to ~/Desktop/PP/Fleet --nickname "Portable rig"
roadie-pp fleet compare main.roadiesystem portable.roadiesystem --out drift.md
```

On Windows, use the same commands with Windows paths, for example `roadie-pp export --to "D:\Shows\PP" --category themes`.

`roadie-pp help` lists every command and option. The ones you'll use most:

- **Choosing what moves:** `--select <key>` (keys come from `scan`), `--category <cat>` or `--everything`. On export, `--everything` includes screen setup, preferences and outside files; otherwise add `--include-setup`, `--include-preferences` or `--include-external`. On import, `--everything` takes everything in the archive that suits this computer (preferences only from the same kind of computer). `--include-thumbnails` brings thumbnail previews along, on export and again on import.
- **Import choices:** `--policy keep|replace|skip|clear` (`keep` only adds files that aren't here yet, `replace` also swaps files that differ, `clear` makes each chosen item an exact copy of the archive's, and `skip` imports nothing), `--external-placement same|skip|<folder>` for outside files, `--backup-to <folder>` for an extra copy of everything that will change, and `--include-program-files` to allow files that look like programs (on export too).
- **Labels:** `--name` and `--notes` on export end up in the archive and its `PROVENANCE.txt`.
- **Other folders:** `--docs-dir` and `--support-dir` point Roadie at ProPresenter folders somewhere other than the usual place. In the app, that's **Settings ▸ Folders**. `layout --depth <n>` sets how deep the layout report goes.
- **Typos are refused.** An option that a command doesn't know, a missing value or an extra word stops the command instead of being ignored.
- **Ctrl-C stops safely**, also while Roadie asks about ProPresenter being opened. A partial archive is removed, and a half-done import is rolled back; a stopped undo says how far it got and can be finished later. Pressing it again quits at once.
- **Exit codes.** 0 means it worked, 1 means it didn't (or you didn't confirm), and 130 means it was stopped with Ctrl-C.
- **Experimental flags** (all off unless given): `--read-compressed` (scan inside compressed files), `--include-fonts` (export), `--update-links` (import), `--check-license` (readiness and export).
- **`--json`** prints machine-readable output for `scan` (and `scan --external`), `verify`, `inspect`, `readiness`, `restore list`, `restore show`, `profiles` and `systems`.
- **The disclaimer comes first.** The first command on a computer prints it and asks you to type `ACCEPT`. Scripts can pass `--accept-disclaimer`, and `roadie-pp disclaimer` shows it any time (`--accept` accepts it).
- **Nothing is selected by default**, just like in the app. Imports need `--policy`, plus `--yes` or typing `IMPORT`. Repairs need `--yes` or typing `REPAIR`; `--check` only reports.
- **`repair export`** on its own computer checks every file by checksum, because the original run's file list is gone. That takes longer than the app's repair straight after an export, which only compares sizes and dates.
- **Free space.** Every export and import prints how much space each drive needs and has. Both stop before changing anything if a drive is short.
- **Time.** Exports and imports print an estimate first, then live progress: overall percent, the step, speed, elapsed time and time left.
- **`--only`** picks changes for `restore check`, `undo` and `copy`. It accepts a change number, a path or name prefix, `category:`, `type:` (replaced, removed, added, folder…), `ext:` or `drive:`. Repeat it to pick more.

---

## Known limits

- **Outside-file detection is best effort.** It reads links from ProPresenter's undocumented binary files. Links inside compressed workspace data are only found with the experimental *Look inside compressed files* option. Check `EXTERNAL-FILES.txt`, and see [docs/PROPRESENTER_LAYOUT.md](docs/PROPRESENTER_LAYOUT.md).
- **Bibles, licenses and sign-ins aren't moved.** Bibles and ProPresenter licenses are tied to each computer. Planning Center and NDI depend on accounts and the local network. Readiness lists what to check. Font files only move with the experimental option, and only if their licenses allow it.
- **ProPresenter may tidy up imported media.** ProPresenter 22.2 (a beta when this was written) adds Automatic Media Cleanup, which can remove media that nothing uses. If you import media on its own, before the presentations that use it, check that setting first.
- **Roadie never changes system settings.** The update, backup and cloud checks only report.
- **ProPresenter must be closed during transfers.** If it's opened anyway, Roadie freezes it and asks (above). Because of this, Roadie can't screenshot Screen Configuration automatically. It records screens and audio itself, and offers a guided screenshot instead (experimental).
- **ProPresenter's folder layout isn't publicly documented.** Category detection uses name patterns (`RULES` in `crates/roadie-core/src/scan.rs`). [docs/PROPRESENTER_LAYOUT.md](docs/PROPRESENTER_LAYOUT.md) describes the known layout and the roadmap. **Fleet ▸ Create report…** (or `roadie-pp layout`) captures a computer's real layout, without the names people chose (`--names` keeps them), so the detection can be checked. Without the app, run [`tools/roadie-layout-capture.sh`](tools/roadie-layout-capture.sh) on a Mac or [`tools/roadie-layout-capture.ps1`](tools/roadie-layout-capture.ps1) on Windows. Both are read-only and anonymize user-named folders.
- **Windows layout reports are especially welcome.** The Windows locations come from Renewed Vision's support articles, and real reports from current builds will confirm them.

---

## Building from source

You need [rustup](https://rustup.rs) and Node.js 20 or newer. The Rust version is pinned in `rust-toolchain.toml`, and rustup installs it by itself; it's the version CI tests with. On Linux, building the app also needs the WebKitGTK development packages (see Tauri's prerequisites).

```bash
cargo test --workspace                 # engine tests (real file operations in temp folders)
cargo build --release -p roadie-cli    # target/release/roadie-pp
(cd app && npm ci && npx tauri build)  # the desktop app for this system (.app/.dmg or .exe/.msi)

# Interface tests (headless Chromium on top of the real engine)
cargo build -p roadie-core --example ui_bridge
(cd app && npx playwright install chromium && npm run build:ui && npm run test:ui)

python3 design/make_brand.py           # rebuild the icon and logo (see design/README.md)
```

Layout of the repository:

| Folder | What it is |
|---|---|
| `crates/roadie-core` | The engine: scanning, archives, verification, import planning, restore points and repairs, estimates, the launch guard, readiness, fleet |
| `crates/roadie-cli` | `roadie-pp` |
| `app/src-tauri` | The desktop app's backend: the commands the window can call |
| `app/ui-src` | The desktop app's interface (TypeScript, no framework) |
| `app/ui` | What the app ships: the page, its styles and the compiled scripts |
| `app/ui-tests` | Interface tests |
| `tools` | Read-only layout capture scripts for macOS and Windows |
| `design` | Brand assets and the script that generates them |

CI runs the tests, the linters and the license and advisory checks on Apple Silicon and Intel Macs, Windows and Linux, and the interface tests on Linux. It also builds the apps on every push, starts them, and checks that they stay open.

## Disclaimer

Roadie for ProPresenter is free, open-source software, provided "as is" with no warranty.

It copies, replaces and removes files on the computers you run it on. Roadie checks its work and keeps restore points, but no software is perfect: keep your own, separate backup of every computer before using it.

You're responsible for the computers you use it on and the data on them. The authors and contributors aren't liable for lost data, damaged files or any other problem that results. The full legal terms are in the [MIT License](LICENSE).

Roadie isn't made by, affiliated with or endorsed by Renewed Vision. ProPresenter is a registered trademark of Renewed Vision, LLC. Other names are trademarks of their owners.

Where it appears:

- **First launch** on each computer: it must be accepted before anything else can be used. If the wording ever changes in substance, Roadie asks again.
- **Settings ▸ About and disclaimer**, with the date it was accepted on this computer.
- **The MIT License is one click away** wherever the disclaimer mentions it: the words *the MIT License* open the full license, which is built into Roadie so it works offline, with a **View on GitHub** button. On the command line, `roadie-pp license` prints it.
- **Fine print** along the bottom of the sidebar and of every progress screen, with a **Details** link to the full text.
- **Next to the final Import, Undo and Repair buttons**, and in their confirmation dialogs: a reminder to have your own backup.
- **The command line**: the first command on a computer, and `roadie-pp disclaimer`.
- **`PROVENANCE.txt`** in every archive ends with the same one-line notice.

The text lives in one place, `crates/roadie-core/src/disclaimer.rs`, so the app, the command line and archives always say the same thing.

## License

MIT, © Rocky Cooper (id10tmau5). See [LICENSE](LICENSE). The licenses of the open-source libraries Roadie is built from are in `THIRD-PARTY-LICENSES.html`, attached to each release.
