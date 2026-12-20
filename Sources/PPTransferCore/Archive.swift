// =============================================================================
// File        : Archive.swift
// Project     : PP Transfer (https://github.com/id10tmau5/pp-transfer)
// Description : The .pp7transfer package format: manifest, per-file SHA-256
//               checksum list (shasum-compatible), tamper-evidence seal and
//               the human-readable PROVENANCE.txt record of where content
//               came from.
// Author      : Rocky Cooper (id10tmau5)
// Version     : 3.0.0
// Created     : 2026-12-20
// License     : MIT
// =============================================================================

import Foundation

/// Package layout (a folder that Finder shows as one file):
///
///     Name.pp7transfer/
///       Manifest.json      what is inside, where it came from
///       Checksums.sha256   SHA-256 of every payload file (`shasum -a 256 -c` works)
///       Seal.json          hashes of the two files above (tamper evidence)
///       PROVENANCE.txt     plain-English origin record
///       Logs/              the log of the run that created it
///       payload/docs|support|prefs/...
public enum ArchiveFormat {
    /// 1 and 2 were the bash script's zip formats.
    public static let version = 3
    public static let packageExtension = "pp7transfer"
    public static let manifestName = "Manifest.json"
    public static let checksumsName = "Checksums.sha256"
    public static let sealName = "Seal.json"
    public static let provenanceName = "PROVENANCE.txt"
    public static let payloadDir = "payload"
    public static let logsDir = "Logs"
    public static let maxManifestBytes = 64 << 20
    public static let maxChecksumBytes = 512 << 20
}

public enum ArchiveKind: String, Codable, Sendable {
    case export, backup
}

public struct ManifestItem: Codable, Hashable, Sendable, Identifiable {
    public var key: ItemKey
    public var category: Category
    public var bytes: Int64
    public var fileCount: Int
    public var id: String { key.description }
    public var tier: Tier { category.tier }

    public init(key: ItemKey, category: Category, bytes: Int64, fileCount: Int) {
        self.key = key
        self.category = category
        self.bytes = bytes
        self.fileCount = fileCount
    }
}

public struct Manifest: Codable, Sendable {
    public var formatVersion: Int
    public var kind: ArchiveKind
    public var id: UUID
    public var createdAt: Date
    public var toolName: String
    public var toolVersion: String
    public var mode: String
    public var notes: String?
    public var source: SystemSnapshot
    public var items: [ManifestItem]
    public var totalBytes: Int64
    public var totalFiles: Int
    public var skipped: [String]

    /// The manifest item that contains `key`, if any.
    public func item(containing key: ItemKey) -> ManifestItem? {
        items.first { $0.key.contains(key) }
    }
}

public struct Seal: Codable, Sendable {
    public var formatVersion: Int
    public var manifestSHA256: String
    public var checksumsSHA256: String
    public var createdAt: Date
}

// MARK: - Checksums

/// "hex␠␠payload/path" lines, identical to `shasum -a 256` output.
public struct ChecksumList: Sendable {
    public var entries: [String: String]

    public init(entries: [String: String] = [:]) { self.entries = entries }

    public func render() -> String {
        entries.keys.sorted().map { "\(entries[$0]!)  \($0)" }.joined(separator: "\n") + (entries.isEmpty ? "" : "\n")
    }

    /// Strict parser: 64 lowercase hex chars, two spaces, a safe
    /// "payload/..." path; duplicates rejected.
    public static func parse(_ text: String) throws -> ChecksumList {
        var entries: [String: String] = [:]
        let hexSet = CharacterSet(charactersIn: "0123456789abcdef")
        for (index, raw) in text.split(separator: "\n", omittingEmptySubsequences: true).enumerated() {
            let line = String(raw)
            guard line.count > 66 else { throw PPError.archiveInvalid("Malformed checksum line \(index + 1).") }
            let hash = String(line.prefix(64))
            let rest = line.dropFirst(64)
            guard hash.unicodeScalars.allSatisfy({ hexSet.contains($0) }), rest.hasPrefix("  ") else {
                throw PPError.archiveInvalid("Malformed checksum line \(index + 1).")
            }
            let path = String(rest.dropFirst(2))
            guard path.hasPrefix(ArchiveFormat.payloadDir + "/") else {
                throw PPError.archiveInvalid("Checksum entry outside payload: \(path)")
            }
            try PathSafety.validateRelative(path)
            guard entries[path] == nil else { throw PPError.archiveInvalid("Duplicate checksum entry: \(path)") }
            entries[path] = hash
        }
        return ChecksumList(entries: entries)
    }
}

// MARK: - Provenance

public enum Provenance {
    /// Plain-English record of where an archive came from and what it holds.
    public static func render(_ m: Manifest) -> String {
        let s = m.source
        var lines: [String] = []
        lines.append("PP TRANSFER - PROVENANCE RECORD")
        lines.append(String(repeating: "=", count: 60))
        lines.append("Archive ID        : \(m.id.uuidString)")
        lines.append("Archive kind      : \(m.kind.rawValue)")
        lines.append("Created           : \(ISO8601DateFormatter().string(from: m.createdAt))")
        lines.append("Created with      : \(m.toolName) \(m.toolVersion) (\(ToolInfo.homepage))")
        lines.append("Selection mode    : \(m.mode)")
        if let notes = m.notes, !notes.isEmpty { lines.append("Notes             : \(notes)") }
        lines.append("")
        lines.append("ORIGINAL SYSTEM")
        lines.append("Computer name     : \(s.computerName)")
        lines.append("Local host name   : \(s.localHostName).local")
        lines.append("Model identifier  : \(s.hardwareModel)")
        lines.append("Hardware UUID     : \(s.hardwareUUID ?? "not recorded")")
        lines.append("macOS             : \(s.macOSVersion) (build \(s.macOSBuild))")
        if let pp = s.proPresenter {
            lines.append("ProPresenter      : \(pp.version) (build \(pp.build), \(pp.bundleID))")
            lines.append("ProPresenter app  : \(pp.path)")
        } else {
            lines.append("ProPresenter      : not found in /Applications")
        }
        lines.append("User account      : \(s.userName)")
        lines.append("Data folder       : \(s.dataFolder)")
        lines.append("Support folder    : \(s.supportFolder)")
        lines.append("Fonts installed   : \(s.fontFamilies.count) families (list in Manifest.json)")
        lines.append("")
        lines.append("CONTENTS (\(m.items.count) items, \(m.totalFiles) files, \(PPError.bytes(m.totalBytes)))")
        for item in m.items.sorted(by: { $0.key < $1.key }) {
            let flag = item.tier == .content ? " " : "!"
            lines.append("\(flag) \(item.key.description)  [\(item.category.title)]  \(item.fileCount) files, \(PPError.bytes(item.bytes))")
        }
        lines.append("  (! = screen/output setup or app preferences: optional on import)")
        if !m.skipped.isEmpty {
            lines.append("")
            lines.append("SKIPPED DURING EXPORT")
            m.skipped.prefix(200).forEach { lines.append("- \($0)") }
        }
        lines.append("")
        lines.append("Verify by hand: cd into this package and run  shasum -a 256 -c Checksums.sha256")
        return lines.joined(separator: "\n") + "\n"
    }
}
