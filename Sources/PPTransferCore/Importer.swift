// =============================================================================
// File        : Importer.swift
// Project     : PP Transfer (https://github.com/id10tmau5/pp-transfer)
// Description : Compares a verified archive with this Mac (new / changed /
//               identical / existing-only files, grouped per item), applies
//               the chosen conflict policies transactionally with a restore
//               point, verifies what was written, rolls back automatically on
//               any failure, and reverts (undoes) restore points on request.
// Author      : Rocky Cooper (id10tmau5)
// Version     : 3.0.0
// Created     : 2026-12-20
// License     : MIT
// =============================================================================

import Foundation

// MARK: - Plan model

public enum FileState: String, Codable, Sendable {
    /// Nothing exists at the destination.
    case new
    /// A different file exists at the destination.
    case changed
    /// An identical file already exists.
    case identical
    /// A folder (or non-file) is in the way of the incoming file.
    case blocked
}

public struct PlannedFile: Identifiable, Sendable {
    public let payloadPath: String
    public let source: URL
    public let destination: URL
    public let size: Int64
    public let sha256: String
    public let state: FileState
    public var id: String { payloadPath }
}

public struct PlanGroup: Identifiable, Sendable {
    public let key: ItemKey
    public let item: ManifestItem
    public let destination: URL
    public let destinationExists: Bool
    public let files: [PlannedFile]
    /// Files on this Mac (inside this item) that the archive doesn't have.
    public let existingOnly: [String]
    public var policy: ConflictPolicy

    public var id: String { key.description }
    public var category: Category { item.category }
    public var newCount: Int { files.filter { $0.state == .new }.count }
    public var changedCount: Int { files.filter { $0.state == .changed }.count }
    public var identicalCount: Int { files.filter { $0.state == .identical }.count }
    public var blockedCount: Int { files.filter { $0.state == .blocked }.count }
    /// Anything of this item already exists here.
    public var touchesExisting: Bool { changedCount + identicalCount + blockedCount + existingOnly.count > 0 }

    public var filesToWrite: [PlannedFile] {
        switch policy {
        case .skip: return []
        case .keepExisting: return files.filter { $0.state == .new }
        case .replace: return files.filter { $0.state != .identical }
        case .clearAndReplace: return files
        }
    }

    public var writeBytes: Int64 { filesToWrite.reduce(0) { $0 + $1.size } }

    /// How many existing files would be moved into the restore point.
    public var displacedCount: Int {
        switch policy {
        case .skip, .keepExisting: return 0
        case .replace: return changedCount + blockedCount
        case .clearAndReplace: return destinationExists ? changedCount + identicalCount + blockedCount + existingOnly.count : 0
        }
    }

    /// Plain-English summary of what will happen.
    public var actionSummary: String {
        switch policy {
        case .skip: return "Not imported."
        case .keepExisting:
            return "Add \(newCount) new file(s). \(changedCount) differing file(s) on this Mac are kept as-is."
        case .replace:
            return "Add \(newCount), replace \(changedCount + blockedCount), leave \(identicalCount) identical and \(existingOnly.count) Mac-only file(s) alone."
        case .clearAndReplace:
            return "Move \(displacedCount) existing file(s) into the restore point, then write all \(files.count) incoming file(s) fresh."
        }
    }
}

public struct ImportPlan: Sendable {
    public var groups: [PlanGroup]
    public var excludedProgramFiles: [String]

    public var writeBytes: Int64 { groups.reduce(0) { $0 + $1.writeBytes } }
    public var writeCount: Int { groups.reduce(0) { $0 + $1.filesToWrite.count } }
    public var displacedCount: Int { groups.reduce(0) { $0 + $1.displacedCount } }
    public var categories: Set<Category> { Set(groups.filter { $0.policy != .skip }.map(\.category)) }
}

// MARK: - Planner

public struct Planner {
    let ctx: EngineContext

    public init(_ ctx: EngineContext) { self.ctx = ctx }

    /// Compares the selected archive items with this Mac. Read-only.
    public func plan(archive: ValidatedArchive, selection: [ItemKey], defaultPolicy: ConflictPolicy,
                     policies: [String: ConflictPolicy] = [:], includeProgramFiles: Bool = false,
                     progress: ProgressReporter = ProgressReporter(),
                     cancel: CancellationToken = CancellationToken()) throws -> ImportPlan {
        let keys = ItemKey.normalize(selection)
        guard !keys.isEmpty else { throw PPError.nothingSelected }
        let programs = Set(archive.programFiles)
        var excluded: [String] = []
        var groups: [PlanGroup] = []
        let totalFiles = keys.reduce(0) { $0 + archive.files(under: $1).count }
        progress.begin(.planning, totalFiles: totalFiles)

        for key in keys {
            guard let item = archive.manifest.item(containing: key) else {
                throw PPError.archiveInvalid("\(key) is not in this archive.")
            }
            let destination = try ctx.locations.safeURL(for: key)
            var planned: [PlannedFile] = []
            var incomingPaths = Set<String>()
            for (path, hash) in archive.files(under: key) {
                try cancel.check()
                progress.advance(files: 1, item: path)
                if programs.contains(path) && !includeProgramFiles {
                    excluded.append(path)
                    continue
                }
                let fileKey = try ItemKey(string: path)
                let dest = try ctx.locations.safeURL(for: fileKey)
                incomingPaths.insert(dest.path)
                let source = archive.payloadURL.appendingPathComponent(path)
                let size = (try? FileManager.default.attributesOfItem(atPath: source.path)[.size] as? NSNumber)?.int64Value ?? 0
                let state = try Planner.state(of: dest, size: size, hash: hash, root: destination, cancel: cancel)
                planned.append(PlannedFile(payloadPath: path, source: source, destination: dest,
                                           size: size, sha256: hash, state: state))
            }
            var existingOnly: [String] = []
            if PathSafety.fileType(destination) == .typeDirectory {
                for file in FileWalker.walk(destination).files where !incomingPaths.contains(file.url.path) {
                    existingOnly.append(file.relative)
                }
            }
            let policy = policies[key.description] ?? defaultPolicy
            groups.append(PlanGroup(key: key, item: item, destination: destination,
                                    destinationExists: PathSafety.fileType(destination) != nil,
                                    files: planned, existingOnly: existingOnly, policy: policy))
        }
        progress.finishPhase()
        return ImportPlan(groups: groups, excludedProgramFiles: excluded)
    }

    static func state(of dest: URL, size: Int64, hash: String, root: URL, cancel: CancellationToken) throws -> FileState {
        // Something that isn't a folder sitting where a parent folder must go
        var parent = dest.deletingLastPathComponent()
        let stop = root.deletingLastPathComponent().path
        while parent.path.count > stop.count {
            if let t = PathSafety.fileType(parent), t != .typeDirectory { return .blocked }
            parent = parent.deletingLastPathComponent()
        }
        switch PathSafety.fileType(dest) {
        case nil:
            return .new
        case .typeRegular?:
            let existingSize = (try? FileManager.default.attributesOfItem(atPath: dest.path)[.size] as? NSNumber)?.int64Value ?? -1
            if existingSize != size { return .changed }
            return try Hashing.sha256(file: dest, cancel: cancel) == hash ? .identical : .changed
        default:
            return .blocked
        }
    }
}

// MARK: - Change writer (journal-first file operations)

/// Every operation records its journal entry BEFORE touching the disk, and
/// every operation is safe to replay, so a crash at any point is recoverable.
struct ChangeWriter {
    let rp: RestorePoint
    let log: RunLog

    /// Moves an existing file or folder into the restore point.
    func displace(_ url: URL, as op: JournalEntry.Op, cancel: CancellationToken) throws {
        let saved = rp.newSavedPath()
        let sha = PathSafety.fileType(url) == .typeRegular ? try Hashing.sha256(file: url, cancel: cancel) : nil
        try rp.record(op, path: url.path, saved: saved.relative, sha256: sha)
        try FileManager.default.moveItem(at: url, to: saved.url)
        log.info("Saved original \(url.path) -> \(saved.relative)")
    }

    /// Creates missing parent folders (journaled). Non-folders in the way are
    /// displaced when allowed.
    func ensureParents(of url: URL, allowDisplacing: Bool, cancel: CancellationToken) throws {
        var missing: [URL] = []
        var current = url.deletingLastPathComponent()
        while current.path != "/" {
            let type = PathSafety.fileType(current)
            if type == .typeDirectory { break }
            if type != nil {
                guard allowDisplacing else {
                    throw PPError.io("“\(current.path)” is in the way and the chosen option keeps existing files.")
                }
                try displace(current, as: .removed, cancel: cancel)
            }
            missing.insert(current, at: 0)
            current = current.deletingLastPathComponent()
        }
        for dir in missing {
            try rp.record(.mkdir, path: dir.path)
            try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: false,
                                                    attributes: [.posixPermissions: 0o755])
        }
    }

    /// Copies `source` beside `destination`, checks its hash, then renames it
    /// into place atomically.
    func place(_ source: URL, at destination: URL, expectedSHA: String?, cancel: CancellationToken,
               onBytes: ((Int) -> Void)? = nil) throws {
        let fm = FileManager.default
        if PathSafety.fileType(source) == .typeDirectory {
            let temp = destination.deletingLastPathComponent().appendingPathComponent(".pptransfer-\(UUID().uuidString)", isDirectory: true)
            try fm.copyItem(at: source, to: temp)
            guard Darwin.rename(temp.path, destination.path) == 0 else {
                try? fm.removeItem(at: temp)
                throw PPError.io("Could not move a folder into place at \(destination.path) (errno \(errno)).")
            }
            return
        }
        let temp = destination.deletingLastPathComponent().appendingPathComponent(".pptransfer-\(UUID().uuidString).tmp")
        let digest = try Hashing.copyHashing(from: source, to: temp, cancel: cancel, onBytes: onBytes)
        if let expectedSHA, digest != expectedSHA {
            try? fm.removeItem(at: temp)
            throw PPError.checksumMismatch([source.lastPathComponent])
        }
        guard Darwin.rename(temp.path, destination.path) == 0 else {
            try? fm.removeItem(at: temp)
            throw PPError.io("Could not move a file into place at \(destination.path) (errno \(errno)).")
        }
    }
}

// MARK: - Importer

public struct ImportRequest: Sendable {
    public var archive: ValidatedArchive
    public var plan: ImportPlan
    public var mode: TransferMode
    /// Optional extra backup package (in addition to the restore point).
    public var extraBackupFolder: URL?
    public var dryRun: Bool

    public init(archive: ValidatedArchive, plan: ImportPlan, mode: TransferMode,
                extraBackupFolder: URL? = nil, dryRun: Bool = false) {
        self.archive = archive
        self.plan = plan
        self.mode = mode
        self.extraBackupFolder = extraBackupFolder
        self.dryRun = dryRun
    }
}

public struct ImportResult: Sendable {
    public var restorePoint: RestorePointInfo?
    public var backupPackage: URL?
    public var written: Int
    public var displaced: Int
    public var skippedExisting: Int
    public var logURL: URL
    public var dryRun: Bool
    public var summary: [String]
}

public final class Importer {
    let ctx: EngineContext

    public init(_ ctx: EngineContext) { self.ctx = ctx }

    public func run(_ request: ImportRequest, progress: ProgressReporter = ProgressReporter(),
                    cancel: CancellationToken = CancellationToken()) throws -> ImportResult {
        let log = ctx.makeLog(request.dryRun ? "import-dryrun" : "import")
        let plan = request.plan
        let source = request.archive.manifest.source
        log.info("Archive \(request.archive.originalURL.path) from \(source.computerName) (\(request.archive.manifest.id))")
        var summary = plan.groups.map { "\($0.key): \($0.policy.title). \($0.actionSummary)" }
        summary.forEach { log.info($0) }

        if request.dryRun {
            for group in plan.groups {
                group.filesToWrite.forEach { log.info("[dry run] would write \($0.destination.path) (\($0.state.rawValue))") }
            }
            log.info("Dry run complete. Nothing was changed.")
            return ImportResult(restorePoint: nil, backupPackage: nil, written: 0, displaced: 0, skippedExisting: 0,
                                logURL: log.url, dryRun: true, summary: summary)
        }

        try ctx.preconditions()
        let lock = try RunLock(url: ctx.appPaths.lockFile)
        let activity = ActivityGuard("Importing ProPresenter content")
        defer { _ = lock; _ = activity }

        // Preflight: space on the receiving volume
        progress.begin(.preflight)
        let info = Destinations.info(for: ctx.locations.docs.deletingLastPathComponent())
        let needed = plan.writeBytes + 100_000_000
        if let available = info.availableBytes, available < needed {
            throw PPError.insufficientSpace(needed: needed, available: available, at: info.volumeName ?? "this Mac")
        }
        progress.finishPhase()

        // Optional extra backup (read-only on this Mac)
        var backupURL: URL?
        if let folder = request.extraBackupFolder {
            backupURL = try makeExtraBackup(plan, into: folder, log: log, progress: progress, cancel: cancel)
        }

        let snapshot = ctx.snapshotProvider()
        let rp = try RestorePoint.create(
            in: ctx.appPaths.restorePoints, reason: .importRun,
            title: "Import from \(source.computerName)", systemName: snapshot.computerName,
            sourceSummary: "\(request.archive.originalURL.lastPathComponent) - created \(request.archive.manifest.createdAt.formatted(date: .abbreviated, time: .shortened))")
        let writer = ChangeWriter(rp: rp, log: log)
        log.info("Restore point \(rp.info.id) created")

        var written = 0, displaced = 0, skippedExisting = 0
        var placed: [(URL, String)] = []
        do {
            progress.begin(.applying, totalBytes: plan.writeBytes, totalFiles: plan.writeCount)
            for group in plan.groups where group.policy != .skip {
                // Preferences always go through `defaults`, never a raw move.
                if group.policy == .clearAndReplace, group.key.root != .prefs,
                   PathSafety.fileType(group.destination) != nil {
                    try writer.displace(group.destination, as: .removed, cancel: cancel)
                    displaced += 1
                }
                for file in group.filesToWrite {
                    try cancel.check()
                    progress.advance(item: file.payloadPath)
                    if group.key.root == .prefs {
                        try applyPreferences(file, rp: rp, log: log)
                        written += 1
                        progress.advance(bytes: file.size, files: 1)
                        continue
                    }
                    let existing = PathSafety.fileType(file.destination)
                    if existing != nil {
                        if group.policy == .keepExisting { skippedExisting += 1; continue }
                        if existing == .typeRegular,
                           (try? Hashing.sha256(file: file.destination, cancel: cancel)) == file.sha256 {
                            continue  // became identical since planning
                        }
                        try writer.displace(file.destination, as: .replaced, cancel: cancel)
                        displaced += 1
                    }
                    try writer.ensureParents(of: file.destination, allowDisplacing: group.policy != .keepExisting, cancel: cancel)
                    if existing == nil { try rp.record(.added, path: file.destination.path, sha256: file.sha256) }
                    try writer.place(file.source, at: file.destination, expectedSHA: file.sha256, cancel: cancel) {
                        progress.advance(bytes: Int64($0))
                    }
                    placed.append((file.destination, file.sha256))
                    written += 1
                    progress.advance(files: 1)
                }
            }
            progress.finishPhase()

            if ctx.settings.verifyAfterWrite && !placed.isEmpty {
                var verifyBytes: Int64 = 0
                for (url, _) in placed {
                    let size = (try? FileManager.default.attributesOfItem(atPath: url.path)[.size] as? NSNumber)?.int64Value ?? 0
                    verifyBytes += size
                }
                progress.begin(.verifying, totalBytes: verifyBytes, totalFiles: placed.count)
                var bad: [String] = []
                for (url, expected) in placed {
                    try cancel.check()
                    let digest = try Hashing.sha256(file: url, cancel: cancel) { progress.advance(bytes: Int64($0)) }
                    if digest != expected { bad.append(url.path) }
                    progress.advance(files: 1, item: url.lastPathComponent)
                }
                guard bad.isEmpty else { throw PPError.checksumMismatch(bad) }
                progress.finishPhase()
            }

            progress.begin(.finalizing)
            log.info("Imported \(written) file(s); \(displaced) original(s) kept in restore point \(rp.info.id)")
            try rp.setStatus(.committed)
            log.flush()
            let logs = rp.url.appendingPathComponent("Logs", isDirectory: true)
            try? FileManager.default.createDirectory(at: logs, withIntermediateDirectories: true)
            try? FileManager.default.copyItem(at: log.url, to: logs.appendingPathComponent("import.log"))
            try rp.close()
            progress.finishPhase()
        } catch {
            log.error("Import failed: \(error.localizedDescription). Rolling back.")
            try? rp.close()
            do {
                _ = try RestoreEngine(ctx).revertLocked(rp.url, reason: .rollback, log: log,
                                                        progress: progress, cancel: CancellationToken())
                log.info("Rollback complete; this Mac is back to how it was.")
            } catch let rollbackError {
                log.error("ROLLBACK FAILED: \(rollbackError.localizedDescription)")
                throw PPError.io("The import failed (\(error.localizedDescription)) and the automatic rollback also failed (\(rollbackError.localizedDescription)). Open Restore Points and undo “\(rp.info.title)”. Nothing has been deleted.")
            }
            if let ppError = error as? PPError, ppError == .cancelled {
                throw PPError.rolledBack(original: "cancelled by user")
            }
            throw PPError.rolledBack(original: error.localizedDescription)
        }
        summary.append("Restore point: \(rp.info.id)")
        return ImportResult(restorePoint: rp.info, backupPackage: backupURL, written: written, displaced: displaced,
                            skippedExisting: skippedExisting, logURL: log.url, dryRun: false, summary: summary)
    }

    /// Imports a preference domain with `defaults`, saving the old values.
    func applyPreferences(_ file: PlannedFile, rp: RestorePoint, log: RunLog) throws {
        let name = file.destination.lastPathComponent
        guard ctx.locations.isProPresenterPrefsFile(name) else {
            throw PPError.forbiddenFileType("\(name) is not a ProPresenter preference file")
        }
        let domain = String(name.dropLast(".plist".count))
        let saved = rp.newSavedPath()
        let existed = Preferences.domainExists(domain)
            && (try? Shell.run("/usr/bin/defaults", ["export", domain, saved.url.path]))?.status == 0
        try rp.record(.prefs, path: domain, saved: existed ? saved.relative : nil, domain: domain, prefsExisted: existed)
        try Shell.require("/usr/bin/defaults", ["import", domain, file.source.path])
        log.info("Imported preferences \(domain) (previous values \(existed ? "saved" : "did not exist"))")
    }

    /// Writes a normal package containing everything the import will replace
    /// or remove, to a folder of the user's choice.
    func makeExtraBackup(_ plan: ImportPlan, into folder: URL, log: RunLog, progress: ProgressReporter,
                         cancel: CancellationToken) throws -> URL? {
        var files: [PackageFile] = []
        var items: [ManifestItem] = []
        for group in plan.groups where group.displacedCount > 0 || (group.key.root == .prefs && group.policy != .skip && group.destinationExists) {
            var groupFiles: [PackageFile] = []
            if group.key.root == .prefs {
                let src = Exporter.exportPreferences(group.key.name, fallback: group.destination, work: ctx.appPaths.work)
                let size = (try? FileManager.default.attributesOfItem(atPath: src.path)[.size] as? NSNumber)?.int64Value ?? 0
                groupFiles.append(PackageFile(source: src, payloadPath: group.key.description, size: size))
            } else if group.policy == .clearAndReplace {
                for f in FileWalker.walk(group.destination).files {
                    let path = f.relative.isEmpty ? group.key.description : "\(group.key.description)/\(f.relative)"
                    groupFiles.append(PackageFile(source: f.url, payloadPath: path, size: f.size))
                }
            } else {
                for file in group.files where file.state == .changed || file.state == .blocked {
                    for f in FileWalker.walk(file.destination).files {
                        let path = f.relative.isEmpty ? file.payloadPath : "\(file.payloadPath)/\(f.relative)"
                        groupFiles.append(PackageFile(source: f.url, payloadPath: path, size: f.size))
                    }
                }
            }
            guard !groupFiles.isEmpty else { continue }
            files += groupFiles
            items.append(ManifestItem(key: group.key, category: group.category,
                                      bytes: groupFiles.reduce(0) { $0 + $1.size }, fileCount: groupFiles.count))
        }
        guard !files.isEmpty else {
            log.info("Extra backup skipped: nothing on this Mac will be replaced.")
            return nil
        }
        progress.begin(.backingUp)
        let stamp = String(Exporter.defaultName("x").suffix(15))
        let name = "PP7-Backup_\(PathSafety.sanitizedFileName(ctx.snapshotProvider().computerName))_before-import_\(stamp)"
        let (url, _) = try Exporter(ctx).writePackage(files: files, items: items, skipped: [], kind: .backup,
                                                      name: name, into: folder, mode: "pre-import backup",
                                                      notes: "Files on this Mac that an import was about to replace.",
                                                      log: log, progress: progress, cancel: cancel)
        log.info("Extra backup written: \(url.path)")
        return url
    }
}

// MARK: - Undo / rollback

public final class RestoreEngine {
    let ctx: EngineContext

    public init(_ ctx: EngineContext) { self.ctx = ctx }

    /// Undoes a restore point (user action or interrupted-import recovery).
    @discardableResult
    public func revert(id: String, progress: ProgressReporter = ProgressReporter(),
                       cancel: CancellationToken = CancellationToken()) throws -> RestorePointInfo {
        let log = ctx.makeLog("undo")
        do {
            try ctx.preconditions()
            let lock = try RunLock(url: ctx.appPaths.lockFile)
            defer { _ = lock }
            let url = try RestorePointStore.url(ctx.appPaths.restorePoints, id: id)
            let target = try RestorePoint.open(url)
            let reason: RestorePointReason = target.info.status == .inProgress ? .rollback : .undo
            return try revertLocked(url, reason: reason, log: log, progress: progress, cancel: cancel)
        } catch {
            log.error("Undo failed: \(error.localizedDescription)")
            throw error
        }
    }

    /// Replays the journal backwards. The undo itself gets a restore point.
    func revertLocked(_ url: URL, reason: RestorePointReason, log: RunLog, progress: ProgressReporter,
                      cancel: CancellationToken) throws -> RestorePointInfo {
        let target = try RestorePoint.open(url)
        guard target.info.status == .committed || target.info.status == .inProgress else {
            throw PPError.restorePointInvalid("it was already undone (\(target.info.status.rawValue))")
        }
        let entries = Array(try target.entries().reversed())
        let undo = try RestorePoint.create(in: ctx.appPaths.restorePoints, reason: reason,
                                           title: "Undo of: \(target.info.title)", systemName: target.info.systemName,
                                           sourceSummary: target.info.sourceSummary)
        try undo.setReverts(target.info.id)
        let writer = ChangeWriter(rp: undo, log: log)
        progress.begin(reason == .rollback ? .rollingBack : .restoring, totalFiles: entries.count)
        var problems: [String] = []

        for entry in entries {
            try cancel.check()
            let dest = URL(fileURLWithPath: entry.path)
            progress.advance(files: 1, item: dest.lastPathComponent)
            switch entry.op {
            case .mkdir:
                if PathSafety.fileType(dest) == .typeDirectory,
                   (try? FileManager.default.contentsOfDirectory(atPath: dest.path))?.isEmpty == true {
                    try? FileManager.default.removeItem(at: dest)
                }
            case .added:
                if PathSafety.fileType(dest) != nil {
                    try writer.displace(dest, as: .removed, cancel: cancel)
                }
            case .replaced, .removed:
                guard let saved = entry.saved else { continue }
                let savedURL = target.url.appendingPathComponent(saved)
                guard PathSafety.fileType(savedURL) != nil else {
                    // Journal-first means the move may not have happened yet.
                    continue
                }
                if PathSafety.fileType(dest) != nil {
                    try writer.displace(dest, as: .replaced, cancel: cancel)
                } else {
                    try writer.ensureParents(of: dest, allowDisplacing: true, cancel: cancel)
                    try undo.record(.added, path: dest.path, sha256: entry.sha256)
                }
                do {
                    try writer.place(savedURL, at: dest, expectedSHA: entry.sha256, cancel: cancel)
                } catch {
                    problems.append("\(dest.path): \(error.localizedDescription)")
                }
            case .prefs:
                guard let domain = entry.domain,
                      ctx.locations.isProPresenterPrefsFile(domain + ".plist") else { continue }
                let saved = undo.newSavedPath()
                let existsNow = Preferences.domainExists(domain)
                    && (try? Shell.run("/usr/bin/defaults", ["export", domain, saved.url.path]))?.status == 0
                try undo.record(.prefs, path: domain, saved: existsNow ? saved.relative : nil,
                                domain: domain, prefsExisted: existsNow)
                if entry.prefsExisted == true, let old = entry.saved {
                    try Shell.require("/usr/bin/defaults", ["import", domain, target.url.appendingPathComponent(old).path])
                } else {
                    _ = try? Shell.run("/usr/bin/defaults", ["delete", domain])
                }
            }
        }
        progress.finishPhase()
        try undo.setStatus(.committed)
        try undo.close()
        try target.setStatus(reason == .rollback ? .rolledBack : .reverted, revertedBy: undo.info.id)
        log.info("Reverted \(target.info.id) via \(undo.info.id)")
        guard problems.isEmpty else {
            throw PPError.io("Most changes were undone, but some files could not be restored: \(PPError.list(problems)). Originals remain in restore point \(target.info.id).")
        }
        return undo.info
    }
}

// MARK: - Preferences helper

enum Preferences {
    /// `defaults read` fails for domains that don't exist; `export` may not.
    static func domainExists(_ domain: String) -> Bool {
        (try? Shell.run("/usr/bin/defaults", ["read", domain]))?.status == 0
    }
}
