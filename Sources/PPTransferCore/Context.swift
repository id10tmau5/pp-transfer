// =============================================================================
// File        : Context.swift
// Project     : PP Transfer (https://github.com/id10tmau5/pp-transfer)
// Description : Engine context and persisted per-Mac state: settings
//               (including which warnings are suppressed on this Mac), saved
//               profiles (export, import or paired), and the list of known,
//               favorite and trusted systems.
// Author      : Rocky Cooper (id10tmau5)
// Version     : 3.0.0
// Created     : 2026-12-20
// License     : MIT
// =============================================================================

import Foundation

// MARK: - Settings

public struct EngineSettings: Codable, Equatable, Sendable {
    /// Re-read every written file and compare checksums.
    public var verifyAfterWrite = true
    /// Record this Mac's hardware UUID in archives (helps trace origin).
    public var includeHardwareUUID = true
    /// Record installed font families (lets the other Mac spot missing fonts).
    public var includeFontInventory = true

    public init() {}
}

/// Everything PP Transfer remembers about how it should behave on this Mac.
public struct ToolSettings: Codable, Equatable, Sendable {
    public var schemaVersion = 1
    public var engine = EngineSettings()
    /// IDs of advisories the user chose not to see again on this Mac.
    public var suppressedAdvisories: [String] = []
    public var defaultExportFolder: String?
    /// Overrides for ProPresenter locations (nil = auto-detect).
    public var customDocsFolder: String?
    public var customSupportFolder: String?

    public init() {}

    public func locations(home: URL = FileManager.default.homeDirectoryForCurrentUser) -> Locations {
        var l = Locations.detect(home: home)
        if let d = customDocsFolder { l.docs = URL(fileURLWithPath: d, isDirectory: true) }
        if let s = customSupportFolder { l.support = URL(fileURLWithPath: s, isDirectory: true) }
        return l
    }

    public static func load(_ paths: AppPaths) -> ToolSettings {
        (try? JSONCoding.load(ToolSettings.self, from: paths.settingsFile, limit: 1 << 20)) ?? ToolSettings()
    }

    public func save(_ paths: AppPaths) throws {
        try JSONCoding.save(self, to: paths.settingsFile)
    }
}

// MARK: - Engine context

/// Shared dependencies for every engine operation.
public final class EngineContext: @unchecked Sendable {
    public var locations: Locations
    public let appPaths: AppPaths
    public let monitor: ProPresenterMonitor
    public var settings: EngineSettings
    /// Supplies this Mac's identity (computed once on the main thread by the app).
    public let snapshotProvider: @Sendable () -> SystemSnapshot

    public init(locations: Locations, appPaths: AppPaths, monitor: ProPresenterMonitor,
                settings: EngineSettings, snapshotProvider: @escaping @Sendable () -> SystemSnapshot) {
        self.locations = locations
        self.appPaths = appPaths
        self.monitor = monitor
        self.settings = settings
        self.snapshotProvider = snapshotProvider
    }

    public func makeLog(_ operation: String) -> RunLog {
        RunLog(directory: appPaths.logs, operation: operation)
    }

    /// Guards shared by every operation that writes anything.
    func preconditions() throws {
        guard getuid() != 0 else { throw PPError.runningAsRoot }
        guard !monitor.isRunning() else { throw PPError.proPresenterRunning }
        try appPaths.ensure()
    }
}

// MARK: - Profiles

public enum TransferMode: String, Codable, CaseIterable, Sendable {
    case basic, advanced, everything

    public var title: String {
        switch self {
        case .basic: return "Guided (recommended)"
        case .advanced: return "Advanced"
        case .everything: return "Everything"
        }
    }

    public var summary: String {
        switch self {
        case .basic: return "Answer a few simple questions. Every question has a safe “Not sure” answer."
        case .advanced: return "See everything that exists and tick exactly what you want, down to single files."
        case .everything: return "Select it all in one step, with a warning for each kind of risky item."
        }
    }

    public var symbol: String {
        switch self {
        case .basic: return "questionmark.bubble"
        case .advanced: return "slider.horizontal.3"
        case .everything: return "square.stack.3d.down.right"
        }
    }
}

public enum ConflictPolicy: String, Codable, CaseIterable, Sendable {
    case replace, keepExisting, clearAndReplace, skip

    public var title: String {
        switch self {
        case .replace: return "Replace changed files"
        case .keepExisting: return "Keep this Mac's files, add only new ones"
        case .clearAndReplace: return "Clear out and replace with fresh copies"
        case .skip: return "Skip this item entirely"
        }
    }

    public var explanation: String {
        switch self {
        case .replace:
            return "Files that differ are replaced with the incoming copies. Identical files are left alone. Files that exist only on this Mac stay. Replaced files go into the restore point first."
        case .keepExisting:
            return "Nothing on this Mac is changed. Only files that don't exist here yet are added. This can leave older versions in place."
        case .clearAndReplace:
            return "Everything currently in this item on this Mac is moved into the restore point, then the incoming copies are written fresh. Result matches the source exactly."
        case .skip:
            return "This item is not imported."
        }
    }
}

public struct ExportProfile: Codable, Equatable, Sendable {
    public var mode: TransferMode
    /// Exact selection (advanced) or the resolved selection of a guided run.
    public var selection: [ItemKey]
    /// When set, the selection is rebuilt from categories at run time.
    public var categories: [Category]?
    public var alsoZip: Bool
    public var destinationKind: DestinationOption.Kind?
    public var destinationPath: String?
    public var notes: String?

    public init(mode: TransferMode, selection: [ItemKey], categories: [Category]? = nil, alsoZip: Bool = false,
                destinationKind: DestinationOption.Kind? = nil, destinationPath: String? = nil, notes: String? = nil) {
        self.mode = mode
        self.selection = selection
        self.categories = categories
        self.alsoZip = alsoZip
        self.destinationKind = destinationKind
        self.destinationPath = destinationPath
        self.notes = notes
    }
}

public struct ImportProfile: Codable, Equatable, Sendable {
    public var mode: TransferMode
    public var categories: [Category]
    public var includeSetup: Bool
    public var includePreferences: Bool
    public var defaultPolicy: ConflictPolicy
    public var policiesByCategory: [String: ConflictPolicy]
    public var extraBackup: Bool
    public var extraBackupPath: String?

    public init(mode: TransferMode, categories: [Category], includeSetup: Bool, includePreferences: Bool,
                defaultPolicy: ConflictPolicy, policiesByCategory: [String: ConflictPolicy] = [:],
                extraBackup: Bool, extraBackupPath: String? = nil) {
        self.mode = mode
        self.categories = categories
        self.includeSetup = includeSetup
        self.includePreferences = includePreferences
        self.defaultPolicy = defaultPolicy
        self.policiesByCategory = policiesByCategory
        self.extraBackup = extraBackup
        self.extraBackupPath = extraBackupPath
    }
}

/// A saved configuration: export only, import only, or an export/import pair.
public struct Profile: Codable, Identifiable, Equatable, Sendable {
    public static let currentSchema = 1
    public enum Kind: String, Codable, Sendable { case export, importing = "import", pair }

    public var schemaVersion = Profile.currentSchema
    public var id = UUID()
    public var name: String
    public var kind: Kind
    public var createdAt = Date()
    public var createdOn: String
    public var notes: String?
    public var export: ExportProfile?
    public var importing: ImportProfile?

    public init(name: String, createdOn: String, notes: String? = nil,
                export: ExportProfile? = nil, importing: ImportProfile? = nil) {
        self.name = name
        self.createdOn = createdOn
        self.notes = notes
        self.export = export
        self.importing = importing
        if export != nil && importing != nil { kind = .pair }
        else if importing != nil { kind = .importing }
        else { kind = .export }
    }
}

public struct ProfileStore {
    public static let fileExtension = "pp7profile"
    public let folder: URL

    public init(folder: URL) { self.folder = folder }

    public func list() -> [Profile] {
        let names = (try? FileManager.default.contentsOfDirectory(atPath: folder.path)) ?? []
        return names.filter { $0.hasSuffix(".json") }
            .compactMap { try? load(folder.appendingPathComponent($0)) }
            .sorted { $0.name.localizedStandardCompare($1.name) == .orderedAscending }
    }

    public func save(_ profile: Profile) throws {
        try JSONCoding.save(profile, to: folder.appendingPathComponent("\(profile.id.uuidString).json"))
    }

    public func delete(_ profile: Profile) throws {
        try FileManager.default.removeItem(at: folder.appendingPathComponent("\(profile.id.uuidString).json"))
    }

    /// Writes a portable copy (for reuse on other Macs).
    public func exportCopy(_ profile: Profile, to url: URL) throws {
        try JSONCoding.save(profile, to: url)
    }

    /// Loads and validates a profile file from anywhere.
    public func load(_ url: URL) throws -> Profile {
        let profile = try JSONCoding.load(Profile.self, from: url, limit: 1 << 20)
        guard profile.schemaVersion <= Profile.currentSchema else {
            throw PPError.archiveInvalid("Profile was made by a newer PP Transfer (schema \(profile.schemaVersion)).")
        }
        guard !profile.name.trimmingCharacters(in: .whitespaces).isEmpty else {
            throw PPError.archiveInvalid("Profile has no name.")
        }
        return profile
    }

    /// Imports a profile file under a fresh ID so it can't clobber one here.
    public func importCopy(from url: URL) throws -> Profile {
        var profile = try load(url)
        profile.id = UUID()
        try save(profile)
        return profile
    }
}

// MARK: - Known systems

public struct KnownSystem: Codable, Identifiable, Equatable, Sendable {
    public enum Role: String, Codable, CaseIterable, Sendable {
        case main, secondary, portable, backup, other
        public var title: String { rawValue.capitalized }
    }

    public var id: String
    public var computerName: String
    public var nickname: String
    public var role: Role
    public var favorite = false
    /// Trusted sources skip the "unfamiliar source" notice. Checksums and
    /// every safety check still apply.
    public var trusted = false
    /// "Wired the same as this Mac": guided imports suggest including setup.
    public var sameSetupAsThisMac = false
    public var notes = ""
    public var isThisMac = false
    public var firstSeen = Date()
    public var lastSeen = Date()
    public var lastProPresenterVersion: String?
    public var lastMacOSVersion: String?

    public init(snapshot: SystemSnapshot, isThisMac: Bool) {
        id = snapshot.systemID
        computerName = snapshot.computerName
        nickname = snapshot.computerName
        role = isThisMac ? .main : .other
        self.isThisMac = isThisMac
        lastProPresenterVersion = snapshot.proPresenter?.version
        lastMacOSVersion = snapshot.macOSVersion
    }
}

public struct SystemsStore {
    public let file: URL

    public init(file: URL) { self.file = file }

    public func load() -> [KnownSystem] {
        (try? JSONCoding.load([KnownSystem].self, from: file, limit: 4 << 20)) ?? []
    }

    public func save(_ systems: [KnownSystem]) throws {
        try JSONCoding.save(systems, to: file)
    }

    /// Adds or refreshes a system seen in an archive (or this Mac).
    @discardableResult
    public func recordSeen(_ snapshot: SystemSnapshot, isThisMac: Bool) throws -> KnownSystem {
        var all = load()
        if let index = all.firstIndex(where: { $0.id == snapshot.systemID }) {
            all[index].lastSeen = Date()
            all[index].computerName = snapshot.computerName
            all[index].lastProPresenterVersion = snapshot.proPresenter?.version
            all[index].lastMacOSVersion = snapshot.macOSVersion
            if isThisMac { all[index].isThisMac = true }
            try save(all)
            return all[index]
        }
        let system = KnownSystem(snapshot: snapshot, isThisMac: isThisMac)
        all.append(system)
        try save(all)
        return system
    }
}
