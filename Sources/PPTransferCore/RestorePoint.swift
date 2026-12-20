// =============================================================================
// File        : RestorePoint.swift
// Project     : PP Transfer (https://github.com/id10tmau5/pp-transfer)
// Description : Restore points make every import reversible. Each change is
//               written to an append-only, fsync'd journal BEFORE it happens,
//               and every overwritten or removed file is moved into the
//               restore point first. Reverting replays the journal backwards
//               and itself creates a new restore point, so an undo can be
//               undone. Interrupted imports are detected on next launch.
// Author      : Rocky Cooper (id10tmau5)
// Version     : 3.0.0
// Created     : 2026-12-20
// License     : MIT
// =============================================================================

import Foundation

public enum RestorePointReason: String, Codable, Sendable {
    case importRun = "import", undo, rollback
}

public enum RestorePointStatus: String, Codable, Sendable {
    /// Changes may be half-applied (crash or power loss): offer rollback.
    case inProgress
    case committed
    /// Undone by the user.
    case reverted
    /// Undone automatically after a failure.
    case rolledBack
}

public struct RestorePointInfo: Codable, Identifiable, Sendable, Equatable {
    public var id: String
    public var createdAt: Date
    public var reason: RestorePointReason
    public var status: RestorePointStatus
    public var title: String
    public var systemName: String
    public var sourceSummary: String?
    public var revertedBy: String?
    public var reverts: String?
    public var changeCount = 0
}

public struct JournalEntry: Codable, Sendable {
    public enum Op: String, Codable, Sendable {
        /// A folder was created (removed again on undo if empty).
        case mkdir
        /// A file appeared where nothing existed.
        case added
        /// An existing file/folder was moved into `saved`, then replaced.
        case replaced
        /// An existing file/folder was moved into `saved` (clear & replace).
        case removed
        /// A preference domain was imported; previous values in `saved`.
        case prefs
    }

    public var seq: Int
    public var op: Op
    public var path: String
    public var saved: String?
    public var sha256: String?
    public var domain: String?
    public var prefsExisted: Bool?
}

/// One restore point folder:
///
///     RestorePoints/<id>/Info.json, journal.jsonl, originals/<n>, Logs/
public final class RestorePoint {
    public let url: URL
    public private(set) var info: RestorePointInfo
    private var journal: FileHandle?
    private var seq = 0
    private var savedCounter = 0

    var infoURL: URL { url.appendingPathComponent("Info.json") }
    var journalURL: URL { url.appendingPathComponent("journal.jsonl") }
    var originalsURL: URL { url.appendingPathComponent("originals", isDirectory: true) }

    private init(url: URL, info: RestorePointInfo) {
        self.url = url
        self.info = info
    }

    /// Creates a new, in-progress restore point.
    public static func create(in store: URL, reason: RestorePointReason, title: String,
                              systemName: String, sourceSummary: String? = nil) throws -> RestorePoint {
        let f = DateFormatter()
        f.locale = Locale(identifier: "en_US_POSIX")
        f.dateFormat = "yyyyMMdd-HHmmss"
        let id = "\(f.string(from: Date()))-\(reason.rawValue)-\(UUID().uuidString.prefix(6))"
        let url = store.appendingPathComponent(id, isDirectory: true)
        try FileManager.default.createDirectory(at: url.appendingPathComponent("originals"), withIntermediateDirectories: true,
                                                attributes: [.posixPermissions: 0o700])
        let info = RestorePointInfo(id: id, createdAt: Date(), reason: reason, status: .inProgress,
                                    title: title, systemName: systemName, sourceSummary: sourceSummary)
        let rp = RestorePoint(url: url, info: info)
        try rp.saveInfo()
        FileManager.default.createFile(atPath: rp.journalURL.path, contents: nil, attributes: [.posixPermissions: 0o600])
        rp.journal = try FileHandle(forWritingTo: rp.journalURL)
        return rp
    }

    /// Opens an existing restore point for reading or reverting.
    public static func open(_ url: URL) throws -> RestorePoint {
        let info = try JSONCoding.load(RestorePointInfo.self, from: url.appendingPathComponent("Info.json"), limit: 1 << 20)
        return RestorePoint(url: url, info: info)
    }

    deinit { try? journal?.close() }

    func saveInfo() throws {
        try JSONCoding.save(info, to: infoURL)
    }

    public func setStatus(_ status: RestorePointStatus, revertedBy: String? = nil) throws {
        info.status = status
        if let revertedBy { info.revertedBy = revertedBy }
        try saveInfo()
    }

    func setReverts(_ id: String) throws {
        info.reverts = id
        try saveInfo()
    }

    /// A fresh place to keep one original file or folder.
    func newSavedPath() -> (relative: String, url: URL) {
        savedCounter += 1
        let rel = "originals/\(String(format: "%06d", savedCounter))"
        return (rel, url.appendingPathComponent(rel))
    }

    /// Appends one journal entry and forces it to disk before returning.
    @discardableResult
    func record(_ op: JournalEntry.Op, path: String, saved: String? = nil, sha256: String? = nil,
                domain: String? = nil, prefsExisted: Bool? = nil) throws -> JournalEntry {
        guard let journal else { throw PPError.restorePointInvalid("journal is not open for writing") }
        seq += 1
        let entry = JournalEntry(seq: seq, op: op, path: path, saved: saved, sha256: sha256,
                                 domain: domain, prefsExisted: prefsExisted)
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.sortedKeys]
        var data = try encoder.encode(entry)
        data.append(0x0A)
        try journal.write(contentsOf: data)
        try journal.synchronize()
        if op != .mkdir {
            info.changeCount += 1
        }
        return entry
    }

    /// Journal entries in order. A torn final line (power loss) is ignored.
    public func entries() throws -> [JournalEntry] {
        let data = try Data(contentsOf: journalURL)
        let decoder = JSONDecoder()
        return data.split(separator: 0x0A).compactMap { try? decoder.decode(JournalEntry.self, from: Data($0)) }
    }

    func close() throws {
        try journal?.close()
        journal = nil
        try saveInfo()
    }
}

public enum RestorePointStore {
    public static func list(_ store: URL) -> [RestorePointInfo] {
        let names = (try? FileManager.default.contentsOfDirectory(atPath: store.path)) ?? []
        return names.compactMap { try? RestorePoint.open(store.appendingPathComponent($0, isDirectory: true)).info }
            .sorted { $0.createdAt > $1.createdAt }
    }

    /// Imports that never finished (crash, power loss, force quit).
    public static func interrupted(_ store: URL) -> [RestorePointInfo] {
        list(store).filter { $0.status == .inProgress }
    }

    public static func url(_ store: URL, id: String) throws -> URL {
        try PathSafety.validateComponent(id)
        return store.appendingPathComponent(id, isDirectory: true)
    }

    public static func size(_ store: URL, id: String) -> Int64 {
        guard let url = try? url(store, id: id) else { return 0 }
        return FileWalker.walk(url).totalBytes
    }

    /// Permanently deletes a restore point (user action only, never automatic).
    public static func delete(_ store: URL, id: String) throws {
        let target = try url(store, id: id)
        let rp = try RestorePoint.open(target)
        guard rp.info.status != .inProgress else {
            throw PPError.restorePointInvalid("it belongs to an interrupted import; roll it back first")
        }
        try FileManager.default.removeItem(at: target)
    }
}
