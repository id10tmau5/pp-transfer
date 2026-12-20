// =============================================================================
// File        : SystemInfo.swift
// Project     : PP Transfer (https://github.com/id10tmau5/pp-transfer)
// Description : Identifies this Mac and its ProPresenter install (names,
//               model, hardware UUID, macOS + ProPresenter versions/builds,
//               installed fonts), compares versions between two Macs,
//               detects whether ProPresenter is running, and describes
//               export destinations (Dropbox, USB drives, folders).
// Author      : Rocky Cooper (id10tmau5)
// Version     : 3.0.0
// Created     : 2026-12-20
// License     : MIT
// =============================================================================

import Foundation
import AppKit
import IOKit
import SystemConfiguration

// MARK: - Snapshot

public struct AppVersionInfo: Codable, Equatable, Sendable {
    public var version: String
    public var build: String
    public var bundleID: String
    public var path: String
}

/// Who made an archive (or who is about to receive one).
public struct SystemSnapshot: Codable, Equatable, Sendable {
    public var computerName: String
    public var localHostName: String
    public var hardwareModel: String
    public var hardwareUUID: String?
    public var macOSVersion: String
    public var macOSBuild: String
    public var userName: String
    public var proPresenter: AppVersionInfo?
    public var dataFolder: String
    public var supportFolder: String
    public var fontFamilies: [String]
    public var capturedAt: Date

    /// Stable identifier for the Systems list.
    public var systemID: String { hardwareUUID ?? "name:\(computerName)" }
}

public enum SystemInfo {
    /// Gathers everything about this Mac. Call on the main thread when
    /// `includeFonts` is true (AppKit font APIs).
    public static func snapshot(locations: Locations, includeHardwareUUID: Bool = true,
                                includeFonts: Bool = true) -> SystemSnapshot {
        SystemSnapshot(
            computerName: computerName(),
            localHostName: localHostName(),
            hardwareModel: sysctlString("hw.model") ?? "Unknown Mac",
            hardwareUUID: includeHardwareUUID ? hardwareUUID() : nil,
            macOSVersion: macOSVersion(),
            macOSBuild: sysctlString("kern.osversion") ?? "unknown",
            userName: NSUserName(),
            proPresenter: findProPresenter(),
            dataFolder: locations.docs.path,
            supportFolder: locations.support.path,
            fontFamilies: includeFonts ? NSFontManager.shared.availableFontFamilies.sorted() : [],
            capturedAt: Date()
        )
    }

    public static func macOSVersion() -> String {
        let v = ProcessInfo.processInfo.operatingSystemVersion
        return "\(v.majorVersion).\(v.minorVersion).\(v.patchVersion)"
    }

    static func sysctlString(_ name: String) -> String? {
        var size = 0
        guard sysctlbyname(name, nil, &size, nil, 0) == 0, size > 0 else { return nil }
        var buffer = [CChar](repeating: 0, count: size)
        guard sysctlbyname(name, &buffer, &size, nil, 0) == 0 else { return nil }
        return String(cString: buffer)
    }

    static func hardwareUUID() -> String? {
        let service = IOServiceGetMatchingService(kIOMainPortDefault, IOServiceMatching("IOPlatformExpertDevice"))
        guard service != 0 else { return nil }
        defer { IOObjectRelease(service) }
        let value = IORegistryEntryCreateCFProperty(service, kIOPlatformUUIDKey as CFString, kCFAllocatorDefault, 0)
        return value?.takeRetainedValue() as? String
    }

    static func computerName() -> String {
        if let name = SCDynamicStoreCopyComputerName(nil, nil) as String? { return name }
        return Host.current().localizedName ?? "Mac"
    }

    static func localHostName() -> String {
        if let name = SCDynamicStoreCopyLocalHostName(nil) as String? { return name }
        return ProcessInfo.processInfo.hostName
    }

    /// Finds the installed ProPresenter and reads its version and build.
    public static func findProPresenter() -> AppVersionInfo? {
        var candidates: [URL] = [
            URL(fileURLWithPath: "/Applications/ProPresenter.app"),
            URL(fileURLWithPath: "/Applications/ProPresenter 7.app")
        ]
        for id in ["com.renewedvision.propresenter", "com.renewedvision.ProPresenter7", "com.renewedvision.propresenter7"] {
            if let url = NSWorkspace.shared.urlForApplication(withBundleIdentifier: id) { candidates.append(url) }
        }
        let apps = (try? FileManager.default.contentsOfDirectory(atPath: "/Applications")) ?? []
        for name in apps where name.hasPrefix("ProPresenter") && name.hasSuffix(".app") {
            candidates.append(URL(fileURLWithPath: "/Applications").appendingPathComponent(name))
        }
        for url in candidates {
            guard let bundle = Bundle(url: url), let info = bundle.infoDictionary,
                  let version = info["CFBundleShortVersionString"] as? String else { continue }
            return AppVersionInfo(version: version,
                                  build: info["CFBundleVersion"] as? String ?? "unknown",
                                  bundleID: bundle.bundleIdentifier ?? "unknown",
                                  path: url.path)
        }
        return nil
    }
}

// MARK: - Version comparison

public struct VersionNumber: Comparable, Sendable, CustomStringConvertible {
    public let parts: [Int]

    public init?(_ text: String?) {
        guard let text else { return nil }
        let numbers = text.split(whereSeparator: { !$0.isNumber }).compactMap { Int($0) }
        guard !numbers.isEmpty else { return nil }
        parts = numbers
    }

    public func part(_ index: Int) -> Int { index < parts.count ? parts[index] : 0 }
    public var description: String { parts.map(String.init).joined(separator: ".") }

    public static func < (lhs: VersionNumber, rhs: VersionNumber) -> Bool {
        for i in 0..<max(lhs.parts.count, rhs.parts.count) where lhs.part(i) != rhs.part(i) {
            return lhs.part(i) < rhs.part(i)
        }
        return false
    }
}

/// How far apart two versions are, smallest to largest.
public enum VersionDifference: Int, Sendable, Comparable {
    case same, build, patch, minor, major, unknown

    public var title: String {
        switch self {
        case .same: return "Identical"
        case .build: return "Different build / security update"
        case .patch: return "Different patch version"
        case .minor: return "Different minor version"
        case .major: return "Different major version"
        case .unknown: return "Unknown on one Mac"
        }
    }

    public static func < (lhs: VersionDifference, rhs: VersionDifference) -> Bool { lhs.rawValue < rhs.rawValue }
}

public struct VersionComparison: Sendable, Identifiable {
    public let label: String
    public let sourceText: String
    public let localText: String
    public let difference: VersionDifference
    public let sourceIsNewer: Bool
    public var id: String { label }

    public static func compare(label: String, sourceVersion: String?, sourceBuild: String?,
                               localVersion: String?, localBuild: String?) -> VersionComparison {
        let sourceText = sourceVersion.map { "\($0) (\(sourceBuild ?? "?"))" } ?? "not recorded"
        let localText = localVersion.map { "\($0) (\(localBuild ?? "?"))" } ?? "not installed"
        guard let s = VersionNumber(sourceVersion), let l = VersionNumber(localVersion) else {
            return VersionComparison(label: label, sourceText: sourceText, localText: localText,
                                     difference: .unknown, sourceIsNewer: false)
        }
        let diff: VersionDifference
        if s.part(0) != l.part(0) { diff = .major }
        else if s.part(1) != l.part(1) { diff = .minor }
        else if s.part(2) != l.part(2) || s.parts.count > 3 && s.parts.dropFirst(3) != l.parts.dropFirst(3) { diff = .patch }
        else if (sourceBuild ?? "") != (localBuild ?? "") { diff = .build }
        else { diff = .same }
        let newer: Bool
        if s != l { newer = l < s } else { newer = (sourceBuild ?? "") > (localBuild ?? "") }
        return VersionComparison(label: label, sourceText: sourceText, localText: localText,
                                 difference: diff, sourceIsNewer: newer && diff != .same)
    }
}

// MARK: - ProPresenter process

public protocol ProPresenterMonitor: Sendable {
    func isRunning() -> Bool
    /// Politely asks ProPresenter to quit (it may prompt to save).
    func requestQuit()
}

public struct LiveProPresenterMonitor: ProPresenterMonitor {
    public init() {}

    private func apps() -> [NSRunningApplication] {
        NSWorkspace.shared.runningApplications.filter {
            ($0.bundleIdentifier?.lowercased().hasPrefix("com.renewedvision.propresenter") ?? false)
                || ($0.localizedName?.hasPrefix("ProPresenter") ?? false)
        }
    }

    public func isRunning() -> Bool { !apps().isEmpty }
    public func requestQuit() { apps().forEach { $0.terminate() } }
}

/// Test double.
public final class FixedProPresenterMonitor: ProPresenterMonitor, @unchecked Sendable {
    public var running: Bool
    public init(running: Bool = false) { self.running = running }
    public func isRunning() -> Bool { running }
    public func requestQuit() { running = false }
}

// MARK: - Destinations

public struct DestinationInfo: Sendable, Equatable {
    public var availableBytes: Int64?
    public var volumeName: String?
    public var formatDescription: String?
    public var isFAT: Bool
    public var isRemovable: Bool
    public var isDropbox: Bool
}

public struct DestinationOption: Identifiable, Hashable, Sendable {
    public enum Kind: String, Codable, Sendable { case dropbox, removable, desktop, documents, custom }
    public let kind: Kind
    public let title: String
    public let url: URL
    public var id: String { url.path }

    public init(kind: Kind, title: String, url: URL) {
        self.kind = kind
        self.title = title
        self.url = url
    }
}

public enum Destinations {
    /// Free space and format of the volume holding `url`.
    public static func info(for url: URL) -> DestinationInfo {
        let keys: Set<URLResourceKey> = [.volumeAvailableCapacityForImportantUsageKey, .volumeAvailableCapacityKey,
                                         .volumeNameKey, .volumeLocalizedFormatDescriptionKey,
                                         .volumeTypeNameKey, .volumeIsRemovableKey, .volumeIsEjectableKey,
                                         .volumeIsInternalKey]
        let values = try? url.resourceValues(forKeys: keys)
        var available = values?.volumeAvailableCapacityForImportantUsage
        if available == nil || available == 0, let plain = values?.volumeAvailableCapacity { available = Int64(plain) }
        let typeName = values?.volumeTypeName?.lowercased() ?? ""
        let format = values?.volumeLocalizedFormatDescription
        let isFAT = typeName == "msdos" || (format?.lowercased().contains("ms-dos") ?? false)
        let removable = (values?.volumeIsRemovable ?? false) || (values?.volumeIsEjectable ?? false)
            || (values?.volumeIsInternal == false)
        return DestinationInfo(availableBytes: available, volumeName: values?.volumeName,
                               formatDescription: format, isFAT: isFAT, isRemovable: removable,
                               isDropbox: url.path.contains("/Dropbox"))
    }

    /// Dropbox folders, removable/external drives, Desktop and Documents.
    public static func discover(home: URL = FileManager.default.homeDirectoryForCurrentUser) -> [DestinationOption] {
        var options: [DestinationOption] = []
        let fm = FileManager.default
        let cloud = home.appendingPathComponent("Library/CloudStorage", isDirectory: true)
        for name in ((try? fm.contentsOfDirectory(atPath: cloud.path)) ?? []).sorted() where name.hasPrefix("Dropbox") {
            let label = name == "Dropbox" ? "Dropbox" : "Dropbox (\(name.replacingOccurrences(of: "Dropbox-", with: "")))"
            options.append(DestinationOption(kind: .dropbox, title: label, url: cloud.appendingPathComponent(name, isDirectory: true)))
        }
        let legacy = home.appendingPathComponent("Dropbox", isDirectory: true)
        if fm.fileExists(atPath: legacy.path), !options.contains(where: { $0.url.resolvingSymlinksInPath() == legacy.resolvingSymlinksInPath() }) {
            options.append(DestinationOption(kind: .dropbox, title: "Dropbox", url: legacy))
        }
        let keys: [URLResourceKey] = [.volumeNameKey, .volumeIsRemovableKey, .volumeIsEjectableKey, .volumeIsInternalKey, .volumeIsRootFileSystemKey]
        for volume in fm.mountedVolumeURLs(includingResourceValuesForKeys: keys, options: [.skipHiddenVolumes]) ?? [] {
            guard let v = try? volume.resourceValues(forKeys: Set(keys)), v.volumeIsRootFileSystem != true else { continue }
            let external = (v.volumeIsRemovable ?? false) || (v.volumeIsEjectable ?? false) || v.volumeIsInternal == false
            if external {
                options.append(DestinationOption(kind: .removable, title: "Drive: \(v.volumeName ?? volume.lastPathComponent)", url: volume))
            }
        }
        options.append(DestinationOption(kind: .desktop, title: "Desktop", url: home.appendingPathComponent("Desktop", isDirectory: true)))
        options.append(DestinationOption(kind: .documents, title: "Documents", url: home.appendingPathComponent("Documents", isDirectory: true)))
        return options
    }
}
