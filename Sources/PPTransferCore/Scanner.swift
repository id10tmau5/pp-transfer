// =============================================================================
// File        : Scanner.swift
// Project     : PP Transfer (https://github.com/id10tmau5/pp-transfer)
// Description : Finds everything ProPresenter stores on this Mac (or inside an
//               archive), classifies it into categories and risk tiers, and
//               walks folders without ever following symbolic links.
// Author      : Rocky Cooper (id10tmau5)
// Version     : 3.0.0
// Created     : 2026-12-20
// License     : MIT
// =============================================================================

import Foundation

// MARK: - Classifier

/// Maps file and folder names to categories using case-insensitive globs.
/// Edit `rules` if a ProPresenter build names things differently.
public enum Classifier {
    public static let rules: [(pattern: String, category: Category)] = [
        ("Themes", .themes), ("Libraries", .libraries), ("Library", .libraries),
        ("Playlists", .playlists), ("Media", .media), ("Assets", .media),
        ("Props*", .props), ("Macros*", .macros), ("Messages*", .messages),
        ("Timers*", .timers), ("Clocks*", .timers),
        ("Look*", .looks), ("Stage*", .stage),
        ("Screen*", .screens), ("Output*", .screens), ("Workspace*", .screens), ("Display*", .screens),
        ("Audio*", .audio), ("*Device*", .audio),
        ("Preferences*", .preferences)
    ]

    public static func glob(_ pattern: String, _ name: String) -> Bool {
        fnmatch(pattern, name, FNM_CASEFOLD) == 0
    }

    public static func category(forName name: String) -> Category? {
        rules.first { glob($0.pattern, name) }?.category
    }

    /// Category of a key: the top folder wins, else its second level.
    public static func category(for key: ItemKey) -> Category {
        if key.root == .prefs { return .preferences }
        let parts = key.components
        if let top = category(forName: parts[0]) { return top }
        if parts.count > 1, let second = category(forName: parts[1]) { return second }
        return .other
    }
}

// MARK: - File walking

public struct WalkedFile: Sendable, Equatable {
    public let url: URL
    /// Path relative to the walked item ("" when the item is a single file).
    public let relative: String
    public let size: Int64
}

public struct WalkResult: Sendable {
    public var files: [WalkedFile] = []
    public var skipped: [String] = []
    public var totalBytes: Int64 { files.reduce(0) { $0 + $1.size } }
}

public enum FileWalker {
    /// Lists regular files under `root`. Symbolic links and special files are
    /// skipped (never followed) and reported in `skipped`.
    public static func walk(_ root: URL) -> WalkResult {
        var result = WalkResult()
        visit(root, "", &result)
        return result
    }

    private static func visit(_ url: URL, _ rel: String, _ result: inout WalkResult) {
        let fm = FileManager.default
        let attrs = try? fm.attributesOfItem(atPath: url.path)
        let type = attrs?[.type] as? FileAttributeType
        let label = rel.isEmpty ? url.lastPathComponent : rel
        if type == .typeRegular {
            let size = (attrs?[.size] as? NSNumber)?.int64Value ?? 0
            result.files.append(WalkedFile(url: url, relative: rel, size: size))
        } else if type == .typeDirectory {
            let names = ((try? fm.contentsOfDirectory(atPath: url.path)) ?? []).sorted()
            for name in names where !Scanner.isIgnored(name) {
                if (try? PathSafety.validateComponent(name)) == nil {
                    result.skipped.append("\(label)/\(name.debugDescription) (unsupported characters in name)")
                    continue
                }
                visit(url.appendingPathComponent(name), rel.isEmpty ? name : rel + "/" + name, &result)
            }
        } else if type == .typeSymbolicLink {
            result.skipped.append("\(label) (symbolic link - not followed)")
        } else if type != nil {
            result.skipped.append("\(label) (special file - skipped)")
        }
    }
}

// MARK: - Scanner

public struct Scanner {
    public let locations: Locations

    /// Rebuildable or system junk that is never captured.
    public static let ignoredPatterns = [".DS_Store", ".localized", "._*", "Icon\r",
                                         "Cache", "Caches", "Logs", "*.lock", ".pptransfer-*"]

    public init(locations: Locations) { self.locations = locations }

    public static func isIgnored(_ name: String) -> Bool {
        ignoredPatterns.contains { Classifier.glob($0, name) }
    }

    /// Everything capturable on this Mac.
    public func scanLive() -> [CatalogItem] {
        var items = scanRoot(.docs, locations.docs)
        let docsPath = locations.docs.resolvingSymlinksInPath().standardizedFileURL.path
        let supportPath = locations.support.resolvingSymlinksInPath().standardizedFileURL.path
        if supportPath != docsPath { items += scanRoot(.support, locations.support) }
        items += scanPrefs()
        return items.sorted { $0.key < $1.key }
    }

    /// Top-level items of one root. Folders that mix setup items with other
    /// things are split so each part can be chosen on its own.
    func scanRoot(_ root: Root, _ dir: URL) -> [CatalogItem] {
        var items: [CatalogItem] = []
        for name in Scanner.entries(dir) {
            let url = dir.appendingPathComponent(name)
            guard let key = try? ItemKey(root: root, path: name) else { continue }
            let category = Classifier.category(forName: name)
            let isDir = PathSafety.fileType(url) == .typeDirectory
            let isContainer = category?.isContainer ?? false
            if isDir && !isContainer && category == nil
                && Scanner.entries(url).contains(where: { (Classifier.category(forName: $0)?.tier ?? .content) != .content }) {
                for child in Scanner.entries(url) {
                    if let childKey = try? key.child(child) {
                        items.append(Scanner.item(childKey, url.appendingPathComponent(child)))
                    }
                }
            } else {
                items.append(Scanner.item(key, url))
            }
        }
        return items
    }

    func scanPrefs() -> [CatalogItem] {
        Scanner.entries(locations.prefs)
            .filter { locations.isProPresenterPrefsFile($0) }
            .compactMap { name in
                guard let key = try? ItemKey(root: .prefs, path: name) else { return nil }
                return Scanner.item(key, locations.prefs.appendingPathComponent(name))
            }
    }

    /// Items one level inside `key`. `base` is an archive payload folder,
    /// or nil to look at this Mac.
    public func children(of key: ItemKey, base: URL? = nil) -> [CatalogItem] {
        let url = base.map { $0.appendingPathComponent(key.description) } ?? locations.url(for: key.root).appendingPathComponent(key.path)
        guard PathSafety.fileType(url) == .typeDirectory else { return [] }
        return Scanner.entries(url).compactMap { name in
            guard let child = try? key.child(name) else { return nil }
            return Scanner.item(child, url.appendingPathComponent(name))
        }
    }

    /// Builds a catalog item with size and file count.
    public static func item(_ key: ItemKey, _ url: URL) -> CatalogItem {
        let walk = FileWalker.walk(url)
        return CatalogItem(key: key, category: Classifier.category(for: key),
                           bytes: walk.totalBytes, fileCount: walk.files.count,
                           isDirectory: PathSafety.fileType(url) == .typeDirectory)
    }

    /// Visible, non-ignored, validly named entries of a folder, sorted.
    static func entries(_ dir: URL) -> [String] {
        let names = (try? FileManager.default.contentsOfDirectory(atPath: dir.path)) ?? []
        return names.filter { !isIgnored($0) && (try? PathSafety.validateComponent($0)) != nil }
            .sorted { $0.localizedStandardCompare($1) == .orderedAscending }
    }
}
