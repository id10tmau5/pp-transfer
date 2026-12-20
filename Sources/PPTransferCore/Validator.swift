// =============================================================================
// File        : Validator.swift
// Project     : PP Transfer (https://github.com/id10tmau5/pp-transfer)
// Description : Opens and fully verifies an archive before anything is
//               imported: safe .zip extraction (entries checked first),
//               format version, tamper seal, strict checksum list, no extra
//               or missing files, no symbolic links or special files, every
//               file re-hashed, preference files parsed, and program files
//               flagged.
// Author      : Rocky Cooper (id10tmau5)
// Version     : 3.0.0
// Created     : 2026-12-20
// License     : MIT
// =============================================================================

import Foundation

public struct ValidatedArchive: Sendable {
    /// The .pp7transfer package actually read (extracted copy for zips).
    public let packageURL: URL
    /// What the user picked (package or .zip).
    public let originalURL: URL
    public let manifest: Manifest
    /// "payload/..." -> SHA-256 hex
    public let checksums: [String: String]
    /// payload-relative paths that look like programs or scripts.
    public let programFiles: [String]
    /// Temporary extraction folder to delete when done (zips only).
    public let extractedTo: URL?

    public var payloadURL: URL { packageURL.appendingPathComponent(ArchiveFormat.payloadDir, isDirectory: true) }

    /// All files at or under `key`: (path below payload/, hash).
    public func files(under key: ItemKey) -> [(path: String, hash: String)] {
        let prefix = "\(ArchiveFormat.payloadDir)/\(key.description)"
        return checksums.filter { $0.key == prefix || $0.key.hasPrefix(prefix + "/") }
            .map { (String($0.key.dropFirst(ArchiveFormat.payloadDir.count + 1)), $0.value) }
            .sorted { $0.0 < $1.0 }
    }

    public func cleanup() {
        if let extractedTo { try? FileManager.default.removeItem(at: extractedTo) }
    }
}

public final class Validator {
    let ctx: EngineContext

    public init(_ ctx: EngineContext) { self.ctx = ctx }

    /// Opens a package or .zip and verifies everything.
    public func open(_ url: URL, progress: ProgressReporter = ProgressReporter(),
                     cancel: CancellationToken = CancellationToken()) throws -> ValidatedArchive {
        let log = ctx.makeLog("verify")
        do {
            try ctx.appPaths.ensure()
            var package = url
            var extracted: URL?
            if url.pathExtension.lowercased() == "zip" {
                progress.begin(.unpacking)
                let work = ctx.appPaths.work.appendingPathComponent("unzip-\(UUID().uuidString)", isDirectory: true)
                extracted = work
                package = try safeUnzip(url, into: work, log: log)
                progress.finishPhase()
            }
            do {
                let result = try validate(package: package, original: url, extractedTo: extracted,
                                          log: log, progress: progress, cancel: cancel)
                log.info("Archive verified: \(result.manifest.totalFiles) files from \(result.manifest.source.computerName)")
                return result
            } catch {
                if let extracted { try? FileManager.default.removeItem(at: extracted) }
                throw error
            }
        } catch {
            log.error("Verification failed: \(error.localizedDescription)")
            throw error
        }
    }

    /// Lists every zip entry first and refuses absolute or ".." paths
    /// ("zip slip"), then extracts with ditto and finds the single package.
    func safeUnzip(_ zip: URL, into work: URL, log: RunLog) throws -> URL {
        let listing = try Shell.require("/usr/bin/zipinfo", ["-1", zip.path])
        let entries = listing.stdout.split(separator: "\n").map(String.init)
        guard !entries.isEmpty else { throw PPError.archiveInvalid("The .zip file is empty.") }
        for entry in entries {
            let parts = entry.split(separator: "/", omittingEmptySubsequences: false)
            if entry.hasPrefix("/") || entry.contains("\\") || parts.contains("..")
                || entry.unicodeScalars.contains(where: { $0.value < 0x20 }) {
                throw PPError.unsafePath("zip entry \(entry.debugDescription)")
            }
        }
        try FileManager.default.createDirectory(at: work, withIntermediateDirectories: true)
        try Shell.require("/usr/bin/ditto", ["-x", "-k", zip.path, work.path])
        let candidates = ((try? FileManager.default.contentsOfDirectory(atPath: work.path)) ?? [])
            .filter { $0.lowercased().hasSuffix("." + ArchiveFormat.packageExtension) }
        guard candidates.count == 1 else {
            throw PPError.archiveInvalid("Expected exactly one .\(ArchiveFormat.packageExtension) package inside the zip, found \(candidates.count).")
        }
        log.info("Unzipped \(entries.count) entries from \(zip.lastPathComponent)")
        return work.appendingPathComponent(candidates[0], isDirectory: true)
    }

    func validate(package: URL, original: URL, extractedTo: URL?, log: RunLog,
                  progress: ProgressReporter, cancel: CancellationToken) throws -> ValidatedArchive {
        let fm = FileManager.default
        guard PathSafety.fileType(package) == .typeDirectory else {
            throw PPError.archiveInvalid("Expected a .\(ArchiveFormat.packageExtension) package.")
        }
        progress.begin(.validating)

        // 1. Manifest, checksum list and seal (size-limited reads)
        let manifestURL = package.appendingPathComponent(ArchiveFormat.manifestName)
        let checksumURL = package.appendingPathComponent(ArchiveFormat.checksumsName)
        let sealURL = package.appendingPathComponent(ArchiveFormat.sealName)
        for (url, limit) in [(manifestURL, ArchiveFormat.maxManifestBytes), (checksumURL, ArchiveFormat.maxChecksumBytes), (sealURL, 1 << 20)] {
            guard PathSafety.fileType(url) == .typeRegular else {
                throw PPError.archiveInvalid("\(url.lastPathComponent) is missing.")
            }
            let size = (try fm.attributesOfItem(atPath: url.path)[.size] as? NSNumber)?.intValue ?? 0
            guard size <= limit else { throw PPError.archiveInvalid("\(url.lastPathComponent) is unexpectedly large.") }
        }
        let manifestData = try Data(contentsOf: manifestURL)
        let checksumData = try Data(contentsOf: checksumURL)
        let seal = try JSONCoding.decoder().decode(Seal.self, from: Data(contentsOf: sealURL))
        guard Hashing.sha256(data: manifestData) == seal.manifestSHA256 else {
            throw PPError.archiveTampered("Manifest.json does not match its seal")
        }
        guard Hashing.sha256(data: checksumData) == seal.checksumsSHA256 else {
            throw PPError.archiveTampered("Checksums.sha256 does not match its seal")
        }
        let manifest: Manifest
        do { manifest = try JSONCoding.decoder().decode(Manifest.self, from: manifestData) } catch {
            throw PPError.archiveInvalid("Manifest.json could not be read (\(error.localizedDescription)).")
        }
        guard manifest.formatVersion <= ArchiveFormat.version else {
            throw PPError.archiveTooNew(found: manifest.formatVersion, supported: ArchiveFormat.version)
        }
        guard manifest.formatVersion == ArchiveFormat.version else {
            throw PPError.archiveInvalid("Format \(manifest.formatVersion) archives come from the old bash script; import them with legacy/pp-template-transfer.sh.")
        }
        guard let checksumText = String(data: checksumData, encoding: .utf8) else {
            throw PPError.archiveInvalid("Checksums.sha256 is not valid text.")
        }
        let checksums = try ChecksumList.parse(checksumText).entries

        // 2. Manifest items: unique, non-overlapping; every file belongs to one
        let keys = manifest.items.map(\.key)
        guard Set(keys).count == keys.count, ItemKey.normalize(keys).count == keys.count else {
            throw PPError.archiveInvalid("Manifest lists duplicate or overlapping items.")
        }
        for path in checksums.keys {
            let below = String(path.dropFirst(ArchiveFormat.payloadDir.count + 1))
            guard let key = try? ItemKey(string: below), manifest.item(containing: key) != nil else {
                throw PPError.archiveInvalid("File \(path) is not part of any listed item.")
            }
            if key.root == .prefs {
                guard key.depth == 1, ctx.locations.isProPresenterPrefsFile(key.name) else {
                    throw PPError.forbiddenFileType("preference file \(key.name) is not a ProPresenter preference file")
                }
            }
        }
        guard checksums.count == manifest.totalFiles else {
            throw PPError.archiveTampered("manifest says \(manifest.totalFiles) files, checksum list has \(checksums.count)")
        }

        // 3. What is actually on disk (lstat; never follow links)
        let payload = package.appendingPathComponent(ArchiveFormat.payloadDir, isDirectory: true)
        var onDisk: [String: Int64] = [:]
        if PathSafety.fileType(payload) == .typeDirectory {
            try collect(payload, rel: ArchiveFormat.payloadDir, into: &onDisk)
        } else if !checksums.isEmpty {
            throw PPError.archiveInvalid("payload folder is missing.")
        }
        let listed = Set(checksums.keys)
        let present = Set(onDisk.keys)
        let extra = present.subtracting(listed).sorted()
        let missing = listed.subtracting(present).sorted()
        guard extra.isEmpty else { throw PPError.unexpectedFiles(extra) }
        guard missing.isEmpty else { throw PPError.missingFiles(missing) }

        // 4. Re-hash every file
        let total = onDisk.values.reduce(0, +)
        progress.begin(.validating, totalBytes: total, totalFiles: onDisk.count)
        var bad: [String] = []
        var programs: [String] = []
        for path in listed.sorted() {
            try cancel.check()
            let url = package.appendingPathComponent(path)
            let digest = try Hashing.sha256(file: url, cancel: cancel) { progress.advance(bytes: Int64($0)) }
            if digest != checksums[path] { bad.append(path) }
            if Validator.looksLikeProgram(url) { programs.append(String(path.dropFirst(ArchiveFormat.payloadDir.count + 1))) }
            progress.advance(files: 1, item: path)
        }
        guard bad.isEmpty else { throw PPError.checksumMismatch(bad) }

        // 5. Preference files must be real property lists
        for path in listed where path.hasPrefix("\(ArchiveFormat.payloadDir)/prefs/") {
            let data = try Data(contentsOf: package.appendingPathComponent(path))
            guard (try? PropertyListSerialization.propertyList(from: data, format: nil)) != nil else {
                throw PPError.forbiddenFileType("\(path) is not a valid preferences file")
            }
        }
        progress.finishPhase()
        if !programs.isEmpty { log.warn("Program-like files flagged: \(programs.joined(separator: ", "))") }
        return ValidatedArchive(packageURL: package, originalURL: original, manifest: manifest,
                                checksums: checksums, programFiles: programs, extractedTo: extractedTo)
    }

    /// Recursively records regular files; refuses links and special files.
    private func collect(_ url: URL, rel: String, into out: inout [String: Int64]) throws {
        let fm = FileManager.default
        for name in try fm.contentsOfDirectory(atPath: url.path) {
            let child = url.appendingPathComponent(name)
            let childRel = "\(rel)/\(name)"
            let attrs = try fm.attributesOfItem(atPath: child.path)
            switch attrs[.type] as? FileAttributeType {
            case .typeRegular?:
                out[childRel] = (attrs[.size] as? NSNumber)?.int64Value ?? 0
            case .typeDirectory?:
                try collect(child, rel: childRel, into: &out)
            case .typeSymbolicLink?:
                throw PPError.forbiddenFileType("symbolic link \(childRel)")
            default:
                throw PPError.forbiddenFileType("special file \(childRel)")
            }
        }
    }

    /// Executable bit, Mach-O magic or a "#!" script header.
    static func looksLikeProgram(_ url: URL) -> Bool {
        if let perms = (try? FileManager.default.attributesOfItem(atPath: url.path)[.posixPermissions] as? NSNumber)?.intValue,
           perms & 0o111 != 0 {
            return true
        }
        guard let handle = try? FileHandle(forReadingFrom: url) else { return false }
        defer { try? handle.close() }
        let head = (try? handle.read(upToCount: 4)) ?? Data()
        let bytes = [UInt8](head)
        if bytes.count >= 2, bytes[0] == 0x23, bytes[1] == 0x21 { return true }   // "#!"
        if bytes.count == 4 {
            let magics: [[UInt8]] = [[0xFE, 0xED, 0xFA, 0xCE], [0xFE, 0xED, 0xFA, 0xCF],
                                     [0xCE, 0xFA, 0xED, 0xFE], [0xCF, 0xFA, 0xED, 0xFE],
                                     [0xCA, 0xFE, 0xBA, 0xBE]]
            if magics.contains(bytes) { return true }
        }
        return false
    }
}
