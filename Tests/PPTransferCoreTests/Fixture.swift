// =============================================================================
// File        : Fixture.swift
// Project     : PP Transfer (https://github.com/id10tmau5/pp-transfer)
// Description : Test helper that builds a throwaway "Mac" (home folder with
//               ProPresenter folders) in a temp directory, so tests never
//               touch real ProPresenter data.
// Author      : Rocky Cooper (id10tmau5)
// Version     : 3.0.0
// Created     : 2026-12-20
// License     : MIT
// =============================================================================

import Foundation
import XCTest
@testable import PPTransferCore

final class Fixture {
    let root: URL
    let home: URL
    let locations: Locations
    let paths: AppPaths
    let monitor = FixedProPresenterMonitor()
    let ctx: EngineContext
    let name: String

    init(_ name: String, ppVersion: String = "7.16.1", ppBuild: String = "118489110", fonts: [String] = ["Helvetica", "Avenir"]) throws {
        self.name = name
        root = FileManager.default.temporaryDirectory
            .appendingPathComponent("pptest-\(name)-\(UUID().uuidString)", isDirectory: true)
            .resolvingSymlinksInPath()
        home = root.appendingPathComponent("home", isDirectory: true)
        locations = Locations(
            docs: home.appendingPathComponent("Documents/ProPresenter", isDirectory: true),
            support: home.appendingPathComponent("Library/Application Support/RenewedVision/ProPresenter", isDirectory: true),
            prefs: home.appendingPathComponent("Library/Preferences", isDirectory: true))
        paths = AppPaths(root: home.appendingPathComponent("Library/Application Support/PP Transfer", isDirectory: true),
                         logs: home.appendingPathComponent("Library/Logs/PP Transfer", isDirectory: true))
        for dir in [locations.docs, locations.support, locations.prefs] {
            try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        }
        let snapshot = SystemSnapshot(
            computerName: "Test \(name)", localHostName: "test-\(name)", hardwareModel: "Mac15,3",
            hardwareUUID: UUID().uuidString, macOSVersion: "27.0.1", macOSBuild: "27A100",
            userName: "tester", proPresenter: AppVersionInfo(version: ppVersion, build: ppBuild,
                                                             bundleID: "com.renewedvision.propresenter",
                                                             path: "/Applications/ProPresenter.app"),
            dataFolder: locations.docs.path, supportFolder: locations.support.path,
            fontFamilies: fonts, capturedAt: Date())
        var settings = EngineSettings()
        settings.verifyAfterWrite = true
        ctx = EngineContext(locations: locations, appPaths: paths, monitor: monitor,
                            settings: settings, snapshotProvider: { snapshot })
    }

    deinit {
        // Restore permissions any test may have removed, then clean up.
        if let e = FileManager.default.enumerator(atPath: root.path) {
            for case let p as String in e {
                _ = chmod(root.appendingPathComponent(p).path, 0o755)
            }
        }
        try? FileManager.default.removeItem(at: root)
    }

    @discardableResult
    func put(_ root: Root, _ rel: String, _ text: String) throws -> URL {
        let url = locations.url(for: root).appendingPathComponent(rel)
        try FileManager.default.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
        try Data(text.utf8).write(to: url)
        return url
    }

    func read(_ root: Root, _ rel: String) -> String? {
        try? String(contentsOf: locations.url(for: root).appendingPathComponent(rel), encoding: .utf8)
    }

    func exists(_ root: Root, _ rel: String) -> Bool {
        PathSafety.fileType(locations.url(for: root).appendingPathComponent(rel)) != nil
    }

    /// A realistic ProPresenter layout.
    func populateStandard() throws {
        try put(.docs, "Themes/Easter Lower.pro", "theme-easter-v2")
        try put(.docs, "Themes/Christmas.pro", "theme-christmas")
        try put(.docs, "Libraries/Default/Silent Night.pro", "song-silent-night")
        try put(.docs, "Libraries/Default/O Holy Night.pro", "song-holy-night")
        try put(.docs, "Playlists/Christmas Eve", "playlist-eve")
        try put(.docs, "Media/Assets/loop.mp4", String(repeating: "video", count: 5000))
        try put(.docs, "Configuration/Messages", "messages")
        try put(.docs, "Configuration/Screens", "screens-main-campus")
        try put(.docs, ".DS_Store", "junk")
        try put(.support, "Macros/Walk-in.pro", "macro")
        try put(.support, "Looks/Looks.pro", "looks-main")
        try put(.support, "Workspaces/Main.pro", "workspace-main")
        let plist = try PropertyListSerialization.data(fromPropertyList: ["TestKey": "main"], format: .xml, options: 0)
        try plist.write(to: locations.prefs.appendingPathComponent("com.renewedvision.ProPresenter7Test.plist"))
    }

    /// rel path -> sha256 for every file under a folder.
    func state(_ root: Root) -> [String: String] {
        var out: [String: String] = [:]
        for f in FileWalker.walk(locations.url(for: root)).files {
            out[f.relative] = (try? Hashing.sha256(file: f.url)) ?? "?"
        }
        return out
    }

    func key(_ s: String) -> ItemKey { try! ItemKey(string: s) }

    /// Exports the given keys into a folder of this fixture and returns the package.
    func export(_ keys: [String], zip: Bool = false) throws -> ExportResult {
        let out = root.appendingPathComponent("exports", isDirectory: true)
        try FileManager.default.createDirectory(at: out, withIntermediateDirectories: true)
        return try Exporter(ctx).run(ExportRequest(selection: keys.map(key), destinationFolder: out, alsoZip: zip))
    }
}
