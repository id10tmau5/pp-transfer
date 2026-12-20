// =============================================================================
// File        : Model.swift
// Project     : PP Transfer (https://github.com/id10tmau5/pp-transfer)
// Description : Core data model: where ProPresenter keeps things (roots),
//               item keys, categories with plain-English import implications,
//               risk tiers, catalog items and the tool's own folders.
// Author      : Rocky Cooper (id10tmau5)
// Version     : 3.0.0
// Created     : 2026-12-20
// License     : MIT
// =============================================================================

import Foundation

// MARK: - Roots

/// The three places ProPresenter keeps data on a Mac.
public enum Root: String, Codable, CaseIterable, Sendable {
    case docs, support, prefs

    public var title: String {
        switch self {
        case .docs: return "ProPresenter data folder"
        case .support: return "ProPresenter support folder"
        case .prefs: return "ProPresenter preferences"
        }
    }
}

// MARK: - Tiers

/// How risky an item is to import onto a different Mac.
public enum Tier: String, Codable, CaseIterable, Sendable, Comparable {
    case content, setup, preferences

    public var title: String {
        switch self {
        case .content: return "Show content"
        case .setup: return "Screen & output setup"
        case .preferences: return "App preferences"
        }
    }

    public var importRisk: String {
        switch self {
        case .content:
            return "Safe to share between Macs. Same-named files are replaced only if you allow it."
        case .setup:
            return "Tied to the source Mac's screens, projectors, outputs and audio devices. On a Mac wired differently this can send output to the wrong display or nothing at all."
        case .preferences:
            return "Machine-wide ProPresenter settings. Overwrites this Mac's ProPresenter configuration."
        }
    }

    private var order: Int {
        switch self {
        case .content: return 0
        case .setup: return 1
        case .preferences: return 2
        }
    }

    public static func < (lhs: Tier, rhs: Tier) -> Bool { lhs.order < rhs.order }
}

// MARK: - Categories

/// What an item is, with the explanation shown before it is imported.
public enum Category: String, Codable, CaseIterable, Sendable {
    case themes, libraries, playlists, media, props, macros, messages, timers
    case looks, stage, screens, audio, preferences, other

    public var title: String {
        switch self {
        case .themes: return "Themes (slide templates)"
        case .libraries: return "Libraries (presentations)"
        case .playlists: return "Playlists"
        case .media: return "Media"
        case .props: return "Props"
        case .macros: return "Macros"
        case .messages: return "Messages"
        case .timers: return "Timers & clocks"
        case .looks: return "Audience Looks"
        case .stage: return "Stage layouts"
        case .screens: return "Screens & outputs"
        case .audio: return "Audio devices & routing"
        case .preferences: return "ProPresenter preferences"
        case .other: return "Other ProPresenter files"
        }
    }

    public var tier: Tier {
        switch self {
        case .looks, .stage, .screens, .audio: return .setup
        case .preferences: return .preferences
        default: return .content
        }
    }

    /// True for folders whose children are user content (never split up).
    public var isContainer: Bool {
        switch self {
        case .themes, .libraries, .playlists, .media: return true
        default: return false
        }
    }

    public var symbol: String {
        switch self {
        case .themes: return "paintpalette"
        case .libraries: return "books.vertical"
        case .playlists: return "list.bullet.rectangle"
        case .media: return "film"
        case .props: return "square.stack.3d.up"
        case .macros: return "wand.and.stars"
        case .messages: return "text.bubble"
        case .timers: return "timer"
        case .looks: return "eye"
        case .stage: return "rectangle.on.rectangle"
        case .screens: return "display.2"
        case .audio: return "speaker.wave.2"
        case .preferences: return "gearshape"
        case .other: return "doc"
        }
    }

    public var summary: String {
        switch self {
        case .themes: return "Slide templates: fonts, colors, layouts and backgrounds."
        case .libraries: return "Songs, sermons, announcements and other presentations."
        case .playlists: return "Service orders and playlists."
        case .media: return "Videos, images and audio managed by ProPresenter."
        case .props: return "Overlays such as logos and lower thirds."
        case .macros: return "One-click actions that trigger looks, props, media and more."
        case .messages: return "Message templates (for example, nursery calls)."
        case .timers: return "Countdowns and clocks."
        case .looks: return "Which screen shows what (audience Looks)."
        case .stage: return "Confidence-monitor layouts for the stage."
        case .screens: return "Projector, TV, NDI and other output configuration."
        case .audio: return "Audio output devices and routing."
        case .preferences: return "ProPresenter's app settings for this Mac."
        case .other: return "Files PP Transfer does not recognize."
        }
    }

    /// What happens on the receiving Mac if this is imported.
    public var importImplication: String {
        switch self {
        case .themes:
            return "Adds or updates templates. Presentations that use a theme with the same name pick up the incoming look."
        case .libraries:
            return "Adds presentations. Same-named presentations are replaced only if you choose Replace or Clear & replace."
        case .playlists:
            return "Playlists point to presentations and media. Bring those along too, or playlist items can show as missing."
        case .media:
            return "Can be very large. Media stored outside ProPresenter's folders is not included and may show as missing."
        case .props:
            return "Adds or replaces props. Props that reference media need that media on this Mac."
        case .macros:
            return "Macros trigger Looks, Props, media and other actions by name. If those don't exist here, the macro does nothing or the wrong thing."
        case .messages:
            return "Adds or replaces message templates."
        case .timers:
            return "Adds or replaces timers and clocks. Running timers reset."
        case .looks:
            return "Looks map content to specific screens. If this Mac's screens differ, content can go to the wrong output or nowhere."
        case .stage:
            return "Stage layouts are assigned to stage screens. Different screens can show the wrong layout or nothing."
        case .screens:
            return "Replaces how this Mac's outputs are configured. Different hardware can leave outputs black or on the wrong display until reconfigured."
        case .audio:
            return "Points audio at specific devices. Missing devices can mean audio plays on the wrong output or not at all."
        case .preferences:
            return "Overwrites this Mac's ProPresenter settings, which can include folder locations, network, sync and machine-specific options."
        case .other:
            return "Unrecognized files. Usually harmless, but check what they are before replacing anything."
        }
    }
}

// MARK: - Item keys

/// Identifies one capturable thing: a root plus a safe relative path,
/// written as "docs/Themes" or "support/Macros/Lobby.pro".
public struct ItemKey: Hashable, Comparable, Codable, Sendable, CustomStringConvertible {
    public let root: Root
    public let path: String

    public init(root: Root, path: String) throws {
        try PathSafety.validateRelative(path)
        self.root = root
        self.path = path
    }

    public init(string: String) throws {
        guard let slash = string.firstIndex(of: "/"),
              let root = Root(rawValue: String(string[..<slash])) else {
            throw PPError.invalidPath(string)
        }
        try self.init(root: root, path: String(string[string.index(after: slash)...]))
    }

    public init(from decoder: Decoder) throws {
        let value = try decoder.singleValueContainer().decode(String.self)
        try self.init(string: value)
    }

    public func encode(to encoder: Encoder) throws {
        var container = encoder.singleValueContainer()
        try container.encode(description)
    }

    public var description: String { "\(root.rawValue)/\(path)" }
    public var components: [String] { path.split(separator: "/").map(String.init) }
    public var name: String { components.last ?? path }
    public var depth: Int { components.count }

    public func child(_ name: String) throws -> ItemKey {
        try ItemKey(root: root, path: path + "/" + name)
    }

    /// True if `other` is this key or lives inside it.
    public func contains(_ other: ItemKey) -> Bool {
        other.root == root && (other.path == path || other.path.hasPrefix(path + "/"))
    }

    public static func < (lhs: ItemKey, rhs: ItemKey) -> Bool {
        lhs.description.localizedStandardCompare(rhs.description) == .orderedAscending
    }

    /// Removes duplicates and keys already covered by a selected parent.
    public static func normalize(_ keys: [ItemKey]) -> [ItemKey] {
        let unique = Array(Set(keys)).sorted()
        return unique.filter { key in
            !unique.contains { $0 != key && $0.contains(key) }
        }
    }
}

// MARK: - Catalog

/// One selectable item found on disk or in an archive.
public struct CatalogItem: Identifiable, Hashable, Codable, Sendable {
    public var key: ItemKey
    public var category: Category
    public var bytes: Int64
    public var fileCount: Int
    public var isDirectory: Bool

    public var id: String { key.description }
    public var tier: Tier { category.tier }

    public init(key: ItemKey, category: Category, bytes: Int64, fileCount: Int, isDirectory: Bool) {
        self.key = key
        self.category = category
        self.bytes = bytes
        self.fileCount = fileCount
        self.isDirectory = isDirectory
    }
}

// MARK: - Locations

/// Where ProPresenter's data lives on this Mac.
public struct Locations: Codable, Equatable, Sendable {
    public var docs: URL
    public var support: URL
    public var prefs: URL
    /// Only preference files starting with this (case-insensitive) are handled.
    public var prefsPrefix: String

    public init(docs: URL, support: URL, prefs: URL, prefsPrefix: String = "com.renewedvision.propresenter") {
        self.docs = docs
        self.support = support
        self.prefs = prefs
        self.prefsPrefix = prefsPrefix
    }

    /// Default ProPresenter 7 locations, trying known support-folder names.
    public static func detect(home: URL = FileManager.default.homeDirectoryForCurrentUser) -> Locations {
        let fm = FileManager.default
        let base = home.appendingPathComponent("Library/Application Support/RenewedVision", isDirectory: true)
        let candidates = ["ProPresenter", "ProPresenter7", "ProPresenter 7"].map {
            base.appendingPathComponent($0, isDirectory: true)
        }
        let support = candidates.first { fm.fileExists(atPath: $0.path) } ?? candidates[0]
        return Locations(
            docs: home.appendingPathComponent("Documents/ProPresenter", isDirectory: true),
            support: support,
            prefs: home.appendingPathComponent("Library/Preferences", isDirectory: true)
        )
    }

    public func url(for root: Root) -> URL {
        switch root {
        case .docs: return docs
        case .support: return support
        case .prefs: return prefs
        }
    }

    /// Destination for a key, verified to stay inside its root.
    public func safeURL(for key: ItemKey) throws -> URL {
        try PathSafety.safeDestination(base: url(for: key.root), relative: key.path)
    }

    public func isProPresenterPrefsFile(_ name: String) -> Bool {
        let lower = name.lowercased()
        return lower.hasPrefix(prefsPrefix.lowercased()) && lower.hasSuffix(".plist")
            && !lower.contains("/")
    }

    /// Maps an absolute path back to an item key (nil if outside every root).
    public func key(for url: URL) -> ItemKey? {
        let target = url.resolvingSymlinksInPath().standardizedFileURL.path
        for root in Root.allCases {
            let base = self.url(for: root).resolvingSymlinksInPath().standardizedFileURL.path
            if target.hasPrefix(base + "/") {
                return try? ItemKey(root: root, path: String(target.dropFirst(base.count + 1)))
            }
        }
        return nil
    }

    /// The folders a destination must never be inside.
    public var protectedFolders: [URL] { [docs, support] }
}

// MARK: - Tool folders

/// Where PP Transfer keeps its own state on this Mac.
public struct AppPaths: Sendable {
    public let root: URL
    public let logs: URL

    public var restorePoints: URL { root.appendingPathComponent("RestorePoints", isDirectory: true) }
    public var profiles: URL { root.appendingPathComponent("Profiles", isDirectory: true) }
    public var work: URL { root.appendingPathComponent("Work", isDirectory: true) }
    public var lockFile: URL { root.appendingPathComponent("pptransfer.lock") }
    public var settingsFile: URL { root.appendingPathComponent("Settings.json") }
    public var systemsFile: URL { root.appendingPathComponent("Systems.json") }

    public init(root: URL, logs: URL) {
        self.root = root
        self.logs = logs
    }

    public static func standard(home: URL = FileManager.default.homeDirectoryForCurrentUser) -> AppPaths {
        AppPaths(
            root: home.appendingPathComponent("Library/Application Support/PP Transfer", isDirectory: true),
            logs: home.appendingPathComponent("Library/Logs/PP Transfer", isDirectory: true)
        )
    }

    /// Creates the tool's folders, private to the current user.
    public func ensure() throws {
        for dir in [root, logs, restorePoints, profiles, work] {
            try FileManager.default.createDirectory(
                at: dir, withIntermediateDirectories: true,
                attributes: [.posixPermissions: 0o700])
        }
    }
}
