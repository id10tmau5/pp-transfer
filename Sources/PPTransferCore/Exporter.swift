// =============================================================================
// File        : Exporter.swift
// Project     : PP Transfer (https://github.com/id10tmau5/pp-transfer)
// Description : Builds .pp7transfer packages. Read-only on the source Mac:
//               it only reads ProPresenter's folders and writes to the chosen
//               destination. Files are copied and hashed in one pass into a
//               hidden ".partial" folder, verified, then renamed into place so
//               an interrupted export never looks complete.
// Author      : Rocky Cooper (id10tmau5)
// Version     : 3.0.0
// Created     : 2026-12-20
// License     : MIT
// =============================================================================

import Foundation

public struct ExportRequest: Sendable {
    public var selection: [ItemKey]
    public var destinationFolder: URL
    public var packageName: String?
    public var mode: TransferMode
    public var notes: String?
    public var alsoZip: Bool
    public var dryRun: Bool

    public init(selection: [ItemKey], destinationFolder: URL, packageName: String? = nil,
                mode: TransferMode = .advanced, notes: String? = nil, alsoZip: Bool = false, dryRun: Bool = false) {
        self.selection = selection
        self.destinationFolder = destinationFolder
        self.packageName = packageName
        self.mode = mode
        self.notes = notes
        self.alsoZip = alsoZip
        self.dryRun = dryRun
    }
}

/// One file to be written into a package.
public struct PackageFile: Sendable {
    public let source: URL
    /// Path below payload/, e.g. "docs/Themes/Lower Third.pro".
    public let payloadPath: String
    public let size: Int64
}

public struct ExportPreflight: Sendable {
    public var items: [ManifestItem]
    public var files: [PackageFile]
    public var skipped: [String]
    public var destination: DestinationInfo
    public var packageName: String
    public var advisories: [Advisory]
    public var totalBytes: Int64 { files.reduce(0) { $0 + $1.size } }
    public var largestFile: Int64 { files.map(\.size).max() ?? 0 }
    public var isBlocked: Bool { advisories.contains { $0.severity == .blocker } }
}

public struct ExportResult: Sendable {
    public var packageURL: URL?
    public var zipURL: URL?
    public var manifest: Manifest?
    public var preflight: ExportPreflight
    public var logURL: URL
    public var dryRun: Bool
}

public final class Exporter {
    let ctx: EngineContext

    public init(_ ctx: EngineContext) { self.ctx = ctx }

    /// Everything that can be checked without writing anything.
    public func preflight(_ request: ExportRequest, log: RunLog? = nil) throws -> ExportPreflight {
        let selection = ItemKey.normalize(request.selection)
        guard !selection.isEmpty else { throw PPError.nothingSelected }
        let fm = FileManager.default

        var items: [ManifestItem] = []
        var files: [PackageFile] = []
        var skipped: [String] = []
        for key in selection {
            let url = ctx.locations.url(for: key.root).appendingPathComponent(key.path)
            guard let type = PathSafety.fileType(url) else { throw PPError.itemMissing(key.description) }
            if type == .typeSymbolicLink {
                skipped.append("\(key) (symbolic link - not followed)")
                continue
            }
            if key.root == .prefs {
                guard key.depth == 1, ctx.locations.isProPresenterPrefsFile(key.name) else {
                    throw PPError.unsafePath("\(key) is not a ProPresenter preference file")
                }
                // Export through `defaults` so macOS's cached values are included.
                let source = Exporter.exportPreferences(key.name, fallback: url, work: ctx.appPaths.work)
                let size = (try? fm.attributesOfItem(atPath: source.path)[.size] as? NSNumber)?.int64Value ?? 0
                files.append(PackageFile(source: source, payloadPath: key.description, size: size))
                items.append(ManifestItem(key: key, category: .preferences, bytes: size, fileCount: 1))
                continue
            }
            let walk = FileWalker.walk(url)
            skipped += walk.skipped.map { "\(key): \($0)" }
            for file in walk.files {
                let payload = file.relative.isEmpty ? key.description : "\(key.description)/\(file.relative)"
                try PathSafety.validateRelative(payload)
                files.append(PackageFile(source: file.url, payloadPath: payload, size: file.size))
            }
            items.append(ManifestItem(key: key, category: Classifier.category(for: key),
                                      bytes: walk.totalBytes, fileCount: walk.files.count))
        }
        guard !files.isEmpty else { throw PPError.archiveInvalid("The selected items contain no files.") }

        // Destination checks
        let dest = request.destinationFolder
        var isDir: ObjCBool = false
        guard fm.fileExists(atPath: dest.path, isDirectory: &isDir), isDir.boolValue else {
            throw PPError.destinationNotWritable(dest.path)
        }
        guard access(dest.path, W_OK) == 0 else { throw PPError.destinationNotWritable(dest.path) }
        for protected in ctx.locations.protectedFolders where PathSafety.isInside(dest, protected) {
            throw PPError.destinationInsideProPresenter(protected.path)
        }

        let info = Destinations.info(for: dest)
        let total = files.reduce(Int64(0)) { $0 + $1.size }
        let needed = Int64(Double(total) * (request.alsoZip ? 2.05 : 1.05)) + 50_000_000
        var advisories = Advisories.destination(info, largestFile: files.map(\.size).max() ?? 0, needed: needed)
        advisories += Advisories.categories(Set(items.map(\.category)), importing: false)
        if !skipped.isEmpty {
            advisories.append(Advisory(id: "export.skipped", severity: .caution,
                                       title: "\(skipped.count) item(s) will be skipped",
                                       detail: "Symbolic links, special files and names with unsupported characters are never copied: \(PPError.list(skipped))",
                                       suppressible: false))
        }
        if request.dryRun { advisories.append(Advisories.dryRun()) }

        let name = PathSafety.sanitizedFileName(request.packageName ?? Exporter.defaultName(ctx.snapshotProvider().computerName))
        log?.info("Preflight: \(items.count) items, \(files.count) files, \(PPError.bytes(total)) -> \(dest.path)")
        return ExportPreflight(items: items, files: files, skipped: skipped, destination: info,
                               packageName: name, advisories: advisories)
    }

    public static func defaultName(_ computer: String, date: Date = Date()) -> String {
        let f = DateFormatter()
        f.locale = Locale(identifier: "en_US_POSIX")
        f.dateFormat = "yyyy-MM-dd_HHmm"
        return "PP7-Show_\(PathSafety.sanitizedFileName(computer))_\(f.string(from: date))"
    }

    /// Runs the export.
    public func run(_ request: ExportRequest, progress: ProgressReporter = ProgressReporter(),
                    cancel: CancellationToken = CancellationToken()) throws -> ExportResult {
        let log = ctx.makeLog(request.dryRun ? "export-dryrun" : "export")
        do {
            try ctx.preconditions()
            let lock = try RunLock(url: ctx.appPaths.lockFile)
            let activity = ActivityGuard("Exporting ProPresenter content")
            defer { _ = lock; _ = activity }

            progress.begin(.preflight)
            let pf = try preflight(request, log: log)
            if let blocker = pf.advisories.first(where: { $0.severity == .blocker }) {
                throw PPError.io("\(blocker.title). \(blocker.detail)")
            }
            pf.advisories.forEach { log.info("Advisory [\($0.severity.title)] \($0.title)") }
            progress.finishPhase()

            if request.dryRun {
                pf.files.forEach { log.info("[dry run] would export \($0.payloadPath)") }
                log.info("Dry run complete. Nothing was written.")
                return ExportResult(packageURL: nil, zipURL: nil, manifest: nil, preflight: pf, logURL: log.url, dryRun: true)
            }

            let (packageURL, manifest) = try writePackage(
                files: pf.files, items: pf.items, skipped: pf.skipped, kind: .export,
                name: pf.packageName, into: request.destinationFolder, mode: request.mode.rawValue,
                notes: request.notes, log: log, progress: progress, cancel: cancel)

            var zipURL: URL?
            if request.alsoZip {
                progress.begin(.compressing)
                let zip = Exporter.uniqueURL(in: request.destinationFolder, base: pf.packageName, ext: "zip")
                try Shell.require("/usr/bin/ditto", ["-c", "-k", "--sequesterRsrc", "--keepParent", packageURL.path, zip.path])
                let digest = try Hashing.sha256(file: zip, cancel: cancel)
                try "\(digest)  \(zip.lastPathComponent)\n".write(to: zip.appendingPathExtension("sha256"), atomically: true, encoding: .utf8)
                log.info("Zip copy: \(zip.path) sha256 \(digest)")
                zipURL = zip
                progress.finishPhase()
            }
            log.info("Export complete: \(packageURL.path)")
            return ExportResult(packageURL: packageURL, zipURL: zipURL, manifest: manifest, preflight: pf, logURL: log.url, dryRun: false)
        } catch {
            log.error("Export failed: \(error.localizedDescription)")
            throw error
        }
    }

    /// Writes a complete, verified package. Shared by exports and the
    /// "extra backup copy" taken before an import.
    func writePackage(files: [PackageFile], items: [ManifestItem], skipped: [String], kind: ArchiveKind,
                      name: String, into folder: URL, mode: String, notes: String?, log: RunLog,
                      progress: ProgressReporter, cancel: CancellationToken) throws -> (URL, Manifest) {
        let fm = FileManager.default
        let finalURL = Exporter.uniqueURL(in: folder, base: name, ext: ArchiveFormat.packageExtension)
        let partial = folder.appendingPathComponent(".\(finalURL.lastPathComponent).partial-\(UUID().uuidString.prefix(8))", isDirectory: true)
        try fm.createDirectory(at: partial, withIntermediateDirectories: false)
        do {
            let payload = partial.appendingPathComponent(ArchiveFormat.payloadDir, isDirectory: true)
            let total = files.reduce(Int64(0)) { $0 + $1.size }
            progress.begin(.copying, totalBytes: total, totalFiles: files.count)
            var sums: [String: String] = [:]
            for file in files {
                try cancel.check()
                let dest = payload.appendingPathComponent(file.payloadPath)
                try fm.createDirectory(at: dest.deletingLastPathComponent(), withIntermediateDirectories: true)
                let digest = try Hashing.copyHashing(from: file.source, to: dest, cancel: cancel) { progress.advance(bytes: Int64($0)) }
                sums["\(ArchiveFormat.payloadDir)/\(file.payloadPath)"] = digest
                progress.advance(files: 1, item: file.payloadPath)
            }
            progress.finishPhase()

            progress.begin(.finalizing)
            let checksumText = ChecksumList(entries: sums).render()
            let checksumData = Data(checksumText.utf8)
            try checksumData.write(to: partial.appendingPathComponent(ArchiveFormat.checksumsName))
            var snapshot = ctx.snapshotProvider()
            if !ctx.settings.includeHardwareUUID { snapshot.hardwareUUID = nil }
            if !ctx.settings.includeFontInventory { snapshot.fontFamilies = [] }
            let manifest = Manifest(formatVersion: ArchiveFormat.version, kind: kind, id: UUID(), createdAt: Date(),
                                    toolName: ToolInfo.name, toolVersion: ToolInfo.version, mode: mode, notes: notes,
                                    source: snapshot, items: items.sorted { $0.key < $1.key },
                                    totalBytes: total, totalFiles: files.count, skipped: skipped)
            let manifestData = try JSONCoding.encoder().encode(manifest)
            try manifestData.write(to: partial.appendingPathComponent(ArchiveFormat.manifestName))
            let seal = Seal(formatVersion: ArchiveFormat.version, manifestSHA256: Hashing.sha256(data: manifestData),
                            checksumsSHA256: Hashing.sha256(data: checksumData), createdAt: Date())
            try JSONCoding.encoder().encode(seal).write(to: partial.appendingPathComponent(ArchiveFormat.sealName))
            try Provenance.render(manifest).write(to: partial.appendingPathComponent(ArchiveFormat.provenanceName),
                                                  atomically: true, encoding: .utf8)
            progress.finishPhase()

            if ctx.settings.verifyAfterWrite {
                progress.begin(.verifying, totalBytes: total, totalFiles: files.count)
                var bad: [String] = []
                for (path, expected) in sums.sorted(by: { $0.key < $1.key }) {
                    try cancel.check()
                    let actual = try Hashing.sha256(file: partial.appendingPathComponent(path), cancel: cancel) { progress.advance(bytes: Int64($0)) }
                    if actual != expected { bad.append(path) }
                    progress.advance(files: 1, item: path)
                }
                guard bad.isEmpty else { throw PPError.checksumMismatch(bad) }
                progress.finishPhase()
                log.info("Verified \(sums.count) files after writing.")
            }

            log.info("Wrote \(files.count) files (\(PPError.bytes(total))) as \(finalURL.lastPathComponent)")
            log.flush()
            let logs = partial.appendingPathComponent(ArchiveFormat.logsDir, isDirectory: true)
            try fm.createDirectory(at: logs, withIntermediateDirectories: true)
            try? fm.copyItem(at: log.url, to: logs.appendingPathComponent("\(kind.rawValue).log"))
            try fm.moveItem(at: partial, to: finalURL)
            return (finalURL, manifest)
        } catch {
            try? fm.removeItem(at: partial)
            throw error
        }
    }

    /// Writes the current values of a preference domain to a temp file via
    /// `defaults export`; falls back to the plist on disk if that fails.
    static func exportPreferences(_ fileName: String, fallback: URL, work: URL) -> URL {
        let domain = String(fileName.dropLast(".plist".count))
        let dir = work.appendingPathComponent("prefs-\(UUID().uuidString)", isDirectory: true)
        let out = dir.appendingPathComponent(fileName)
        do {
            guard Preferences.domainExists(domain) else { return fallback }
            try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
            try Shell.require("/usr/bin/defaults", ["export", domain, out.path])
            return out
        } catch {
            return fallback
        }
    }

    /// folder/base.ext, or base 2.ext, base 3.ext ... if taken.
    static func uniqueURL(in folder: URL, base: String, ext: String) -> URL {
        var candidate = folder.appendingPathComponent("\(base).\(ext)")
        var n = 2
        while FileManager.default.fileExists(atPath: candidate.path) {
            candidate = folder.appendingPathComponent("\(base) \(n).\(ext)")
            n += 1
        }
        return candidate
    }
}
