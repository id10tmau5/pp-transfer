// =============================================================================
// File        : Advisories.swift
// Project     : PP Transfer (https://github.com/id10tmau5/pp-transfer)
// Description : Warnings and explanations shown before exports and imports:
//               version differences (major/minor/patch/build), risky item
//               categories, missing fonts, unfamiliar sources, program files,
//               Dropbox and drive-format notes. Informational ones can be
//               suppressed per Mac; safety-critical ones never can.
// Author      : Rocky Cooper (id10tmau5)
// Version     : 3.0.0
// Created     : 2026-12-20
// License     : MIT
// =============================================================================

import Foundation

public enum Severity: Int, Codable, Comparable, Sendable {
    case info, caution, danger, blocker

    public var title: String {
        switch self {
        case .info: return "Note"
        case .caution: return "Caution"
        case .danger: return "Warning"
        case .blocker: return "Cannot continue"
        }
    }

    public static func < (lhs: Severity, rhs: Severity) -> Bool { lhs.rawValue < rhs.rawValue }
}

public struct Advisory: Identifiable, Hashable, Sendable {
    /// Stable ID used to remember "don't show again on this Mac".
    public let id: String
    public let severity: Severity
    public let title: String
    public let detail: String
    /// Danger and blocker items can never be hidden.
    public let suppressible: Bool

    public init(id: String, severity: Severity, title: String, detail: String, suppressible: Bool) {
        self.id = id
        self.severity = severity
        self.title = title
        self.detail = detail
        self.suppressible = suppressible && severity < .danger
    }
}

public enum Advisories {
    /// Removes advisories the user suppressed (never removes danger/blocker).
    public static func visible(_ list: [Advisory], suppressed: [String]) -> [Advisory] {
        let set = Set(suppressed)
        return list.filter { !$0.suppressible || !set.contains($0.id) }
            .sorted { $0.severity > $1.severity }
    }

    // MARK: Versions

    public static func versionComparisons(source: SystemSnapshot, local: SystemSnapshot) -> [VersionComparison] {
        [
            VersionComparison.compare(label: "ProPresenter",
                                      sourceVersion: source.proPresenter?.version, sourceBuild: source.proPresenter?.build,
                                      localVersion: local.proPresenter?.version, localBuild: local.proPresenter?.build),
            VersionComparison.compare(label: "macOS",
                                      sourceVersion: source.macOSVersion, sourceBuild: source.macOSBuild,
                                      localVersion: local.macOSVersion, localBuild: local.macOSBuild)
        ]
    }

    /// Any version difference at all is reported, scaled by how far apart.
    public static func versions(source: SystemSnapshot, local: SystemSnapshot) -> [Advisory] {
        var out: [Advisory] = []
        for c in versionComparisons(source: source, local: local) where c.difference != .same {
            let isPP = c.label == "ProPresenter"
            let base = "\(c.label): source Mac \(c.sourceText), this Mac \(c.localText)."
            let id = "version.\(isPP ? "pp" : "macos").\(c.difference)"
            switch c.difference {
            case .major:
                out.append(Advisory(id: id, severity: isPP ? .danger : .caution,
                                    title: "\(c.label) major versions differ",
                                    detail: base + (isPP ? " Files from a different major version may not open or may convert one-way. Match versions before the service." : " Behaviour can differ between major macOS releases."),
                                    suppressible: !isPP))
            case .minor:
                out.append(Advisory(id: id, severity: isPP && c.sourceIsNewer ? .danger : .caution,
                                    title: "\(c.label) minor versions differ",
                                    detail: base + (isPP && c.sourceIsNewer ? " The source is newer: content made there may use features this Mac doesn't have. Update this Mac first." : " Update both Macs to the same version when you can."),
                                    suppressible: !(isPP && c.sourceIsNewer)))
            case .patch:
                out.append(Advisory(id: id, severity: .caution, title: "\(c.label) patch versions differ",
                                    detail: base + " Usually compatible; matching versions removes surprises.", suppressible: true))
            case .build:
                out.append(Advisory(id: id, severity: .info, title: "\(c.label) builds / security updates differ",
                                    detail: base + " Same version, different build or security patch level.", suppressible: true))
            case .unknown:
                out.append(Advisory(id: id, severity: .caution, title: "\(c.label) version unknown on one Mac",
                                    detail: base + " Can't confirm compatibility.", suppressible: true))
            case .same:
                break
            }
        }
        return out
    }

    // MARK: Categories

    /// One explanation per risky category present.
    public static func categories(_ categories: Set<Category>, importing: Bool) -> [Advisory] {
        categories.filter { $0.tier != .content }.sorted { $0.rawValue < $1.rawValue }.map { cat in
            Advisory(id: "category.\(cat.rawValue).\(importing ? "import" : "export")",
                     severity: importing ? .danger : .info,
                     title: "\(cat.title): \(cat.tier.title.lowercased())",
                     detail: importing ? cat.importImplication
                                       : "Included in the archive. On the receiving Mac it stays OFF unless someone opts in. \(cat.importImplication)",
                     suppressible: !importing)
        }
    }

    /// Content-category explanations for the review screen (suppressible).
    public static func contentNotes(_ categories: Set<Category>) -> [Advisory] {
        categories.filter { $0.tier == .content }.sorted { $0.rawValue < $1.rawValue }.map { cat in
            Advisory(id: "content.\(cat.rawValue)", severity: .info, title: cat.title,
                     detail: cat.importImplication, suppressible: true)
        }
    }

    // MARK: Fonts, source, files, destinations

    public static func fonts(source: SystemSnapshot, local: SystemSnapshot) -> [Advisory] {
        guard !source.fontFamilies.isEmpty, !local.fontFamilies.isEmpty else { return [] }
        let missing = Set(source.fontFamilies).subtracting(local.fontFamilies).sorted()
        guard !missing.isEmpty else { return [] }
        let shown = missing.prefix(25).joined(separator: ", ")
        return [Advisory(id: "fonts.missing", severity: .caution,
                         title: "\(missing.count) font famil\(missing.count == 1 ? "y" : "ies") on the source Mac \(missing.count == 1 ? "is" : "are") not installed here",
                         detail: "Themes using them will fall back to other fonts. Missing: \(shown)\(missing.count > 25 ? " and more" : ""). Install them (with a valid license) before the service.",
                         suppressible: true)]
    }

    public static func source(_ manifest: Manifest, local: SystemSnapshot, known: KnownSystem?) -> [Advisory] {
        if manifest.source.systemID == local.systemID {
            return [Advisory(id: "source.sameMac", severity: .info, title: "This archive came from this Mac",
                             detail: "Importing it restores content captured here on \(manifest.createdAt.formatted(date: .abbreviated, time: .shortened)).",
                             suppressible: true)]
        }
        if let known, known.trusted { return [] }
        return [Advisory(id: "source.unfamiliar", severity: .info,
                         title: known == nil ? "First archive from “\(manifest.source.computerName)”" : "“\(manifest.source.computerName)” is not marked as trusted",
                         detail: "Check that you expected content from this Mac. You can mark it trusted under Systems to hide this note.",
                         suppressible: true)]
    }

    public static func programFiles(_ paths: [String]) -> [Advisory] {
        guard !paths.isEmpty else { return [] }
        return [Advisory(id: "files.programs", severity: .danger,
                         title: "\(paths.count) file(s) look like programs or scripts",
                         detail: "ProPresenter content shouldn't contain executables. They are excluded unless you explicitly include them, and are never given permission to run: \(PPError.list(paths))",
                         suppressible: false)]
    }

    public static func destination(_ info: DestinationInfo, largestFile: Int64, needed: Int64) -> [Advisory] {
        var out: [Advisory] = []
        if info.isFAT && largestFile >= 4_294_967_295 {
            out.append(Advisory(id: "destination.fat32", severity: .blocker, title: "This drive can't hold files over 4 GB",
                                detail: "“\(info.volumeName ?? "The drive")” is formatted FAT32 (MS-DOS). Use an exFAT/APFS drive or Dropbox.",
                                suppressible: false))
        } else if info.isFAT {
            out.append(Advisory(id: "destination.fatNote", severity: .info, title: "FAT32 drive",
                                detail: "Works for this export, but can't store files over 4 GB. exFAT is a better choice for ProPresenter media.",
                                suppressible: true))
        }
        if let available = info.availableBytes, available < needed {
            out.append(Advisory(id: "destination.space", severity: .blocker, title: "Not enough free space",
                                detail: "Need about \(PPError.bytes(needed)), only \(PPError.bytes(available)) free.",
                                suppressible: false))
        }
        if info.isDropbox {
            out.append(Advisory(id: "destination.dropbox", severity: .info, title: "Saving to Dropbox",
                                detail: "Wait for Dropbox to finish uploading (and on the other Mac, downloading) before importing. Incomplete files are caught by the checksum check, so nothing half-synced gets imported.",
                                suppressible: true))
        }
        return out
    }

    public static func dryRun() -> Advisory {
        Advisory(id: "mode.dryRun", severity: .info, title: "Dry run",
                 detail: "Everything is checked and planned, but nothing is written, moved or changed.",
                 suppressible: false)
    }
}
