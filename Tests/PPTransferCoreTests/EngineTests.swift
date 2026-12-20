// =============================================================================
// File        : EngineTests.swift
// Project     : PP Transfer (https://github.com/id10tmau5/pp-transfer)
// Description : End-to-end tests of the engine on real macOS: hashing, path
//               safety, scanning, export/verify, tamper and zip-slip
//               detection, planning, import policies, automatic rollback,
//               undo (and undo of undo), interrupted-import recovery,
//               profiles and version comparison.
// Author      : Rocky Cooper (id10tmau5)
// Version     : 3.0.0
// Created     : 2026-12-20
// License     : MIT
// =============================================================================

import Foundation
import XCTest
@testable import PPTransferCore

final class HashingAndSafetyTests: XCTestCase {
    func testSHA256KnownVectors() throws {
        XCTAssertEqual(Hashing.sha256(data: Data()), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855")
        XCTAssertEqual(Hashing.sha256(data: Data("abc".utf8)), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad")
    }

    func testStreamingCopyMatchesSource() throws {
        let fx = try Fixture("hash")
        let big = String(repeating: "0123456789", count: 900_000)   // > 2 chunks
        let src = try fx.put(.docs, "big.bin", big)
        let dst = fx.root.appendingPathComponent("copy.bin")
        let digest = try Hashing.copyHashing(from: src, to: dst)
        XCTAssertEqual(digest, Hashing.sha256(data: Data(big.utf8)))
        XCTAssertEqual(try Hashing.sha256(file: dst), digest)
        let perms = try FileManager.default.attributesOfItem(atPath: dst.path)[.posixPermissions] as? NSNumber
        XCTAssertEqual((perms?.intValue ?? 0) & 0o111, 0, "copies must never be executable")
        XCTAssertThrowsError(try Hashing.copyHashing(from: src, to: dst), "must refuse to overwrite")
    }

    func testPathValidation() {
        for bad in ["", "/abs", "../x", "a/../b", "a//b", "a/./b", "a/", "a\u{0}b", "a\nb", "a\u{7F}"] {
            XCTAssertThrowsError(try PathSafety.validateRelative(bad), "should reject \(bad.debugDescription)")
        }
        XCTAssertNoThrow(try PathSafety.validateRelative("Themes/Lower Third (v2).pro"))
        XCTAssertNoThrow(try PathSafety.validateRelative("Libraries/Café/Ñandú: “quotes”.pro"))
        XCTAssertThrowsError(try ItemKey(string: "evil/Themes"))
    }

    func testSymlinkInDestinationPathIsRefused() throws {
        let fx = try Fixture("symlink")
        let outside = fx.root.appendingPathComponent("outside", isDirectory: true)
        try FileManager.default.createDirectory(at: outside, withIntermediateDirectories: true)
        try FileManager.default.createSymbolicLink(at: fx.locations.docs.appendingPathComponent("Themes"), withDestinationURL: outside)
        XCTAssertThrowsError(try fx.locations.safeURL(for: fx.key("docs/Themes/x.pro")))
    }

    func testChecksumListParsing() throws {
        let h = String(repeating: "a", count: 64)
        XCTAssertNoThrow(try ChecksumList.parse("\(h)  payload/docs/Themes/a.pro\n"))
        XCTAssertThrowsError(try ChecksumList.parse("\(h)  docs/outside.pro\n"))
        XCTAssertThrowsError(try ChecksumList.parse("\(h)  payload/../etc/passwd\n"))
        XCTAssertThrowsError(try ChecksumList.parse("\(h)  payload/a\n\(h)  payload/a\n"))
        XCTAssertThrowsError(try ChecksumList.parse("XYZ  payload/a\n"))
    }

    func testVersionComparison() {
        func diff(_ a: String, _ ab: String, _ b: String, _ bb: String) -> VersionComparison {
            VersionComparison.compare(label: "PP", sourceVersion: a, sourceBuild: ab, localVersion: b, localBuild: bb)
        }
        XCTAssertEqual(diff("7.16.1", "1", "7.16.1", "1").difference, .same)
        XCTAssertEqual(diff("7.16.1", "2", "7.16.1", "1").difference, .build)
        XCTAssertEqual(diff("7.16.2", "1", "7.16.1", "1").difference, .patch)
        XCTAssertEqual(diff("7.17", "1", "7.16.1", "1").difference, .minor)
        XCTAssertEqual(diff("8.0", "1", "7.16.1", "1").difference, .major)
        XCTAssertTrue(diff("7.17", "1", "7.16.1", "1").sourceIsNewer)
        XCTAssertFalse(diff("7.15", "1", "7.16.1", "1").sourceIsNewer)
        let src = try! Fixture("v1", ppVersion: "7.17.0").ctx.snapshotProvider()
        let dst = try! Fixture("v2", ppVersion: "7.16.1").ctx.snapshotProvider()
        let notes = Advisories.versions(source: src, local: dst)
        XCTAssertTrue(notes.contains { $0.id == "version.pp.minor" && $0.severity == .danger && !$0.suppressible })
    }

    func testFAT32BlocksLargeFiles() {
        let info = DestinationInfo(availableBytes: 1 << 40, volumeName: "USB", formatDescription: "MS-DOS (FAT32)",
                                   isFAT: true, isRemovable: true, isDropbox: false)
        XCTAssertTrue(Advisories.destination(info, largestFile: 5_000_000_000, needed: 1).contains { $0.severity == .blocker })
        XCTAssertFalse(Advisories.destination(info, largestFile: 1_000, needed: 1).contains { $0.severity == .blocker })
    }

    func testSuppressionNeverHidesDangers() {
        let list = [Advisory(id: "a", severity: .info, title: "", detail: "", suppressible: true),
                    Advisory(id: "b", severity: .danger, title: "", detail: "", suppressible: true)]
        XCTAssertEqual(Advisories.visible(list, suppressed: ["a", "b"]).map(\.id), ["b"])
    }
}

final class ScanAndExportTests: XCTestCase {
    func testScanClassifiesAndSplitsMixedFolders() throws {
        let fx = try Fixture("scan")
        try fx.populateStandard()
        let items = Scanner(locations: fx.locations).scanLive()
        let byKey = Dictionary(uniqueKeysWithValues: items.map { ($0.key.description, $0) })
        XCTAssertEqual(byKey["docs/Themes"]?.category, .themes)
        XCTAssertEqual(byKey["docs/Configuration/Screens"]?.tier, .setup, "mixed folder must be split")
        XCTAssertEqual(byKey["docs/Configuration/Messages"]?.category, .messages)
        XCTAssertNil(byKey["docs/Configuration"])
        XCTAssertEqual(byKey["support/Looks"]?.tier, .setup)
        XCTAssertEqual(byKey["support/Workspaces"]?.category, .screens)
        XCTAssertEqual(byKey["prefs/com.renewedvision.ProPresenter7Test.plist"]?.tier, .preferences)
        XCTAssertNil(byKey["docs/.DS_Store"])
        XCTAssertEqual(byKey["docs/Libraries"]?.fileCount, 2)
    }

    func testExportProducesVerifiablePackage() throws {
        let fx = try Fixture("export")
        try fx.populateStandard()
        let result = try fx.export(["docs/Themes", "docs/Libraries", "support/Macros", "prefs/com.renewedvision.ProPresenter7Test.plist"])
        let pkg = try XCTUnwrap(result.packageURL)
        XCTAssertEqual(pkg.pathExtension, "pp7transfer")
        for name in ["Manifest.json", "Checksums.sha256", "Seal.json", "PROVENANCE.txt", "Logs"] {
            XCTAssertTrue(FileManager.default.fileExists(atPath: pkg.appendingPathComponent(name).path), name)
        }
        let provenance = try String(contentsOf: pkg.appendingPathComponent("PROVENANCE.txt"), encoding: .utf8)
        XCTAssertTrue(provenance.contains("Test export"))
        XCTAssertTrue(provenance.contains("7.16.1"))
        let archive = try Validator(fx.ctx).open(pkg)
        XCTAssertEqual(archive.manifest.totalFiles, 6)
        XCTAssertEqual(archive.manifest.items.count, 4)
        // No ".partial" leftovers
        let leftovers = try FileManager.default.contentsOfDirectory(atPath: pkg.deletingLastPathComponent().path)
            .filter { $0.contains(".partial") }
        XCTAssertTrue(leftovers.isEmpty)
    }

    func testNothingSelectedIsRefused() throws {
        let fx = try Fixture("empty")
        try fx.populateStandard()
        XCTAssertThrowsError(try fx.export([]))
    }

    func testExportRefusedWhileProPresenterRuns() throws {
        let fx = try Fixture("running")
        try fx.populateStandard()
        fx.monitor.running = true
        XCTAssertThrowsError(try fx.export(["docs/Themes"])) { error in
            XCTAssertEqual(error as? PPError, .proPresenterRunning)
        }
    }

    func testExportDestinationInsideProPresenterRefused() throws {
        let fx = try Fixture("inside")
        try fx.populateStandard()
        let request = ExportRequest(selection: [fx.key("docs/Themes")], destinationFolder: fx.locations.docs)
        XCTAssertThrowsError(try Exporter(fx.ctx).run(request))
    }

    func testDryRunWritesNothing() throws {
        let fx = try Fixture("dry")
        try fx.populateStandard()
        let out = fx.root.appendingPathComponent("dry-out", isDirectory: true)
        try FileManager.default.createDirectory(at: out, withIntermediateDirectories: true)
        let result = try Exporter(fx.ctx).run(ExportRequest(selection: [fx.key("docs/Themes")], destinationFolder: out, dryRun: true))
        XCTAssertTrue(result.dryRun)
        XCTAssertEqual(try FileManager.default.contentsOfDirectory(atPath: out.path), [])
    }

    func testSymlinkInsideSelectionIsSkippedNotFollowed() throws {
        let fx = try Fixture("skiplink")
        try fx.populateStandard()
        let secret = try fx.put(.support, "../../../../secret.txt", "do-not-copy")
        try FileManager.default.createSymbolicLink(at: fx.locations.docs.appendingPathComponent("Themes/link.pro"), withDestinationURL: secret)
        let result = try fx.export(["docs/Themes"])
        let archive = try Validator(fx.ctx).open(try XCTUnwrap(result.packageURL))
        XCTAssertFalse(archive.checksums.keys.contains { $0.hasSuffix("link.pro") })
        XCTAssertTrue(archive.manifest.skipped.contains { $0.contains("link.pro") })
    }
}

final class TamperTests: XCTestCase {
    private func freshCopy(_ fx: Fixture, _ pkg: URL) throws -> URL {
        let copy = fx.root.appendingPathComponent("tamper-\(UUID().uuidString).pp7transfer", isDirectory: true)
        try FileManager.default.copyItem(at: pkg, to: copy)
        return copy
    }

    func testTamperingIsDetected() throws {
        let fx = try Fixture("tamper")
        try fx.populateStandard()
        let pkg = try XCTUnwrap(try fx.export(["docs/Themes", "docs/Libraries"]).packageURL)
        let validator = Validator(fx.ctx)

        var p = try freshCopy(fx, pkg)
        try Data("evil".utf8).write(to: p.appendingPathComponent("payload/docs/Themes/Christmas.pro"))
        XCTAssertThrowsError(try validator.open(p)) { XCTAssertEqual($0 as? PPError, .checksumMismatch(["payload/docs/Themes/Christmas.pro"])) }

        p = try freshCopy(fx, pkg)
        try Data("smuggled".utf8).write(to: p.appendingPathComponent("payload/docs/Themes/extra.pro"))
        XCTAssertThrowsError(try validator.open(p)) { XCTAssertEqual($0 as? PPError, .unexpectedFiles(["payload/docs/Themes/extra.pro"])) }

        p = try freshCopy(fx, pkg)
        try FileManager.default.removeItem(at: p.appendingPathComponent("payload/docs/Themes/Christmas.pro"))
        XCTAssertThrowsError(try validator.open(p)) { XCTAssertEqual($0 as? PPError, .missingFiles(["payload/docs/Themes/Christmas.pro"])) }

        p = try freshCopy(fx, pkg)
        let manifestURL = p.appendingPathComponent("Manifest.json")
        var text = try String(contentsOf: manifestURL, encoding: .utf8)
        text = text.replacingOccurrences(of: "Test tamper", with: "Somebody Else")
        try text.write(to: manifestURL, atomically: true, encoding: .utf8)
        XCTAssertThrowsError(try validator.open(p)) {
            guard case PPError.archiveTampered = ($0 as? PPError) ?? .cancelled else { return XCTFail("expected tamper, got \($0)") }
        }

        p = try freshCopy(fx, pkg)
        try FileManager.default.createSymbolicLink(at: p.appendingPathComponent("payload/docs/Themes/sneaky.pro"),
                                                   withDestinationURL: URL(fileURLWithPath: "/etc/hosts"))
        XCTAssertThrowsError(try validator.open(p)) {
            guard case PPError.forbiddenFileType = ($0 as? PPError) ?? .cancelled else { return XCTFail("expected forbidden, got \($0)") }
        }
    }

    func testZipRoundTripAndZipSlipRefused() throws {
        let fx = try Fixture("zip")
        try fx.populateStandard()
        let result = try fx.export(["docs/Themes"], zip: true)
        let zip = try XCTUnwrap(result.zipURL)
        let archive = try Validator(fx.ctx).open(zip)
        XCTAssertEqual(archive.manifest.totalFiles, 2)
        archive.cleanup()

        let evil = fx.root.appendingPathComponent("evil.zip")
        try MiniZip.write(entries: [("../escaped.txt", Data("pwned".utf8))], to: evil)
        XCTAssertThrowsError(try Validator(fx.ctx).open(evil)) {
            guard case PPError.unsafePath = ($0 as? PPError) ?? .cancelled else { return XCTFail("expected unsafePath, got \($0)") }
        }
        XCTAssertFalse(FileManager.default.fileExists(atPath: fx.root.appendingPathComponent("escaped.txt").path))
    }

    func testProgramFilesAreFlaggedAndExcluded() throws {
        let src = try Fixture("progsrc")
        try src.populateStandard()
        try src.put(.docs, "Themes/payload.sh", "#!/bin/sh\necho hi\n")
        let pkg = try XCTUnwrap(try src.export(["docs/Themes"]).packageURL)
        let dst = try Fixture("progdst")
        let archive = try Validator(dst.ctx).open(pkg)
        XCTAssertEqual(archive.programFiles, ["docs/Themes/payload.sh"])
        let plan = try Planner(dst.ctx).plan(archive: archive, selection: [dst.key("docs/Themes")], defaultPolicy: .replace)
        XCTAssertEqual(plan.excludedProgramFiles, ["docs/Themes/payload.sh"])
        XCTAssertFalse(plan.groups[0].files.contains { $0.payloadPath.hasSuffix("payload.sh") })
    }
}

final class ImportTests: XCTestCase {
    /// Source "main campus" and a receiving "portable" Mac with overlap.
    private func makePair() throws -> (Fixture, Fixture, ValidatedArchive) {
        let src = try Fixture("main")
        try src.populateStandard()
        let pkg = try XCTUnwrap(try src.export(["docs/Themes", "docs/Libraries", "support/Looks"]).packageURL)
        let dst = try Fixture("portable")
        try dst.put(.docs, "Themes/Easter Lower.pro", "theme-easter-v1-OLD")      // changed
        try dst.put(.docs, "Themes/Christmas.pro", "theme-christmas")             // identical
        try dst.put(.docs, "Themes/Portable Only.pro", "portable-only")           // existing-only
        try dst.put(.support, "Looks/Looks.pro", "looks-portable")                // setup on portable
        let archive = try Validator(dst.ctx).open(pkg)
        return (src, dst, archive)
    }

    func testPlanDetectsStates() throws {
        let (_, dst, archive) = try makePair()
        let plan = try Planner(dst.ctx).plan(archive: archive, selection: [dst.key("docs/Themes"), dst.key("docs/Libraries")], defaultPolicy: .replace)
        let themes = try XCTUnwrap(plan.groups.first { $0.key.description == "docs/Themes" })
        XCTAssertEqual(themes.newCount, 0)
        XCTAssertEqual(themes.changedCount, 1)
        XCTAssertEqual(themes.identicalCount, 1)
        XCTAssertEqual(themes.existingOnly, ["Portable Only.pro"])
        let libs = try XCTUnwrap(plan.groups.first { $0.key.description == "docs/Libraries" })
        XCTAssertEqual(libs.newCount, 2)
    }

    func testReplaceThenUndoRestoresExactly() throws {
        let (_, dst, archive) = try makePair()
        let before = dst.state(.docs)
        let plan = try Planner(dst.ctx).plan(archive: archive, selection: [dst.key("docs/Themes"), dst.key("docs/Libraries")], defaultPolicy: .replace)
        let result = try Importer(dst.ctx).run(ImportRequest(archive: archive, plan: plan, mode: .advanced))
        XCTAssertEqual(dst.read(.docs, "Themes/Easter Lower.pro"), "theme-easter-v2")
        XCTAssertEqual(dst.read(.docs, "Themes/Portable Only.pro"), "portable-only", "replace keeps Mac-only files")
        XCTAssertEqual(dst.read(.docs, "Libraries/Default/Silent Night.pro"), "song-silent-night")
        XCTAssertEqual(dst.read(.support, "Looks/Looks.pro"), "looks-portable", "setup untouched when not selected")

        let rp = try XCTUnwrap(result.restorePoint)
        let undo = try RestoreEngine(dst.ctx).revert(id: rp.id)
        XCTAssertEqual(dst.state(.docs), before, "undo must restore the exact previous state")
        XCTAssertFalse(dst.exists(.docs, "Libraries"), "folders created by the import are removed again")
        XCTAssertEqual(RestorePointStore.list(dst.paths.restorePoints).first { $0.id == rp.id }?.status, .reverted)

        // Undo of the undo = redo
        try RestoreEngine(dst.ctx).revert(id: undo.id)
        XCTAssertEqual(dst.read(.docs, "Themes/Easter Lower.pro"), "theme-easter-v2")
        XCTAssertEqual(dst.read(.docs, "Libraries/Default/O Holy Night.pro"), "song-holy-night")
    }

    func testKeepExistingChangesNothingExisting() throws {
        let (_, dst, archive) = try makePair()
        let plan = try Planner(dst.ctx).plan(archive: archive, selection: [dst.key("docs/Themes"), dst.key("docs/Libraries")], defaultPolicy: .keepExisting)
        _ = try Importer(dst.ctx).run(ImportRequest(archive: archive, plan: plan, mode: .basic))
        XCTAssertEqual(dst.read(.docs, "Themes/Easter Lower.pro"), "theme-easter-v1-OLD")
        XCTAssertEqual(dst.read(.docs, "Libraries/Default/Silent Night.pro"), "song-silent-night")
    }

    func testClearAndReplaceMakesExactCopyAndUndoes() throws {
        let (src, dst, archive) = try makePair()
        let before = dst.state(.docs)
        let plan = try Planner(dst.ctx).plan(archive: archive, selection: [dst.key("docs/Themes")], defaultPolicy: .clearAndReplace)
        let backupFolder = dst.root.appendingPathComponent("extra-backup", isDirectory: true)
        try FileManager.default.createDirectory(at: backupFolder, withIntermediateDirectories: true)
        let result = try Importer(dst.ctx).run(ImportRequest(archive: archive, plan: plan, mode: .advanced, extraBackupFolder: backupFolder))
        XCTAssertFalse(dst.exists(.docs, "Themes/Portable Only.pro"))
        XCTAssertEqual(dst.state(.docs).filter { $0.key.hasPrefix("Themes/") }, src.state(.docs).filter { $0.key.hasPrefix("Themes/") })
        // The extra backup is itself a valid, verifiable package
        let backup = try XCTUnwrap(result.backupPackage)
        let verified = try Validator(dst.ctx).open(backup)
        XCTAssertEqual(verified.manifest.kind, .backup)
        XCTAssertTrue(verified.checksums.keys.contains("payload/docs/Themes/Portable Only.pro"))

        try RestoreEngine(dst.ctx).revert(id: try XCTUnwrap(result.restorePoint).id)
        XCTAssertEqual(dst.state(.docs), before)
    }

    func testFailureMidImportRollsBackEverything() throws {
        let src = try Fixture("failsrc")
        try src.put(.docs, "Themes/a.pro", "new-a")
        try src.put(.docs, "Themes/locked/z.pro", "new-z")
        let pkg = try XCTUnwrap(try src.export(["docs/Themes"]).packageURL)
        let dst = try Fixture("faildst")
        try dst.put(.docs, "Themes/a.pro", "old-a")
        try dst.put(.docs, "Themes/locked/keep.pro", "keep")
        let lockedDir = dst.locations.docs.appendingPathComponent("Themes/locked")
        let before = dst.state(.docs)
        let archive = try Validator(dst.ctx).open(pkg)
        let plan = try Planner(dst.ctx).plan(archive: archive, selection: [dst.key("docs/Themes")], defaultPolicy: .replace)
        XCTAssertEqual(chmod(lockedDir.path, 0o555), 0)
        defer { _ = chmod(lockedDir.path, 0o755) }
        XCTAssertThrowsError(try Importer(dst.ctx).run(ImportRequest(archive: archive, plan: plan, mode: .advanced))) {
            guard case PPError.rolledBack = ($0 as? PPError) ?? .cancelled else { return XCTFail("expected rolledBack, got \($0)") }
        }
        _ = chmod(lockedDir.path, 0o755)
        XCTAssertEqual(dst.state(.docs), before, "a failed import must leave the Mac exactly as it was")
        XCTAssertTrue(RestorePointStore.list(dst.paths.restorePoints).contains { $0.status == .rolledBack })
    }

    func testCancelRollsBack() throws {
        let (_, dst, archive) = try makePair()
        let before = dst.state(.docs)
        let plan = try Planner(dst.ctx).plan(archive: archive, selection: [dst.key("docs/Themes"), dst.key("docs/Libraries")], defaultPolicy: .replace)
        let token = CancellationToken()
        token.cancel()
        XCTAssertThrowsError(try Importer(dst.ctx).run(ImportRequest(archive: archive, plan: plan, mode: .advanced), cancel: token))
        XCTAssertEqual(dst.state(.docs), before)
    }

    func testInterruptedImportCanBeRolledBack() throws {
        let (_, dst, archive) = try makePair()
        let before = dst.state(.docs)
        let plan = try Planner(dst.ctx).plan(archive: archive, selection: [dst.key("docs/Themes"), dst.key("docs/Libraries")], defaultPolicy: .replace)
        let result = try Importer(dst.ctx).run(ImportRequest(archive: archive, plan: plan, mode: .advanced))
        // Simulate a crash: the restore point never got marked committed.
        let rpURL = try RestorePointStore.url(dst.paths.restorePoints, id: try XCTUnwrap(result.restorePoint).id)
        try RestorePoint.open(rpURL).setStatus(.inProgress)
        XCTAssertEqual(RestorePointStore.interrupted(dst.paths.restorePoints).count, 1)
        try RestoreEngine(dst.ctx).revert(id: try XCTUnwrap(result.restorePoint).id)
        XCTAssertEqual(dst.state(.docs), before)
        XCTAssertTrue(RestorePointStore.interrupted(dst.paths.restorePoints).isEmpty)
    }

    func testImportDryRunChangesNothing() throws {
        let (_, dst, archive) = try makePair()
        let before = dst.state(.docs)
        let plan = try Planner(dst.ctx).plan(archive: archive, selection: [dst.key("docs/Themes")], defaultPolicy: .clearAndReplace)
        let result = try Importer(dst.ctx).run(ImportRequest(archive: archive, plan: plan, mode: .advanced, dryRun: true))
        XCTAssertTrue(result.dryRun)
        XCTAssertEqual(dst.state(.docs), before)
        XCTAssertTrue(RestorePointStore.list(dst.paths.restorePoints).isEmpty)
    }

    func testFontAdvisory() throws {
        let src = try Fixture("fontsrc", fonts: ["Helvetica", "Proxima Nova"]).ctx.snapshotProvider()
        let dst = try Fixture("fontdst", fonts: ["Helvetica"]).ctx.snapshotProvider()
        let notes = Advisories.fonts(source: src, local: dst)
        XCTAssertEqual(notes.count, 1)
        XCTAssertTrue(notes[0].detail.contains("Proxima Nova"))
    }
}

final class ProfileAndSystemTests: XCTestCase {
    func testProfileRoundTripAndSchemaGuard() throws {
        let fx = try Fixture("profile")
        let store = ProfileStore(folder: fx.paths.profiles)
        let profile = Profile(name: "Main to Portable", createdOn: "Test",
                              export: ExportProfile(mode: .advanced, selection: [fx.key("docs/Themes")]),
                              importing: ImportProfile(mode: .basic, categories: [.themes], includeSetup: false,
                                                       includePreferences: false, defaultPolicy: .replace, extraBackup: true))
        XCTAssertEqual(profile.kind, .pair)
        try store.save(profile)
        XCTAssertEqual(store.list().map(\.id), [profile.id])
        XCTAssertEqual(store.list().first?.importing, profile.importing)
        let file = fx.root.appendingPathComponent("copy.pp7profile")
        try store.exportCopy(profile, to: file)
        let imported = try store.importCopy(from: file)
        XCTAssertNotEqual(imported.id, profile.id)
        XCTAssertEqual(imported.export, profile.export)

        var future = profile
        future.schemaVersion = 99
        try JSONCoding.save(future, to: file)
        XCTAssertThrowsError(try store.load(file))
    }

    func testSystemsRegistry() throws {
        let fx = try Fixture("systems")
        let store = SystemsStore(file: fx.paths.systemsFile)
        let snap = fx.ctx.snapshotProvider()
        try store.recordSeen(snap, isThisMac: true)
        try store.recordSeen(snap, isThisMac: true)
        XCTAssertEqual(store.load().count, 1)
        XCTAssertTrue(store.load()[0].isThisMac)
    }
}

/// Minimal "stored" zip writer used to build a malicious test archive.
enum MiniZip {
    static func crc32(_ data: Data) -> UInt32 {
        var table = [UInt32](repeating: 0, count: 256)
        for i in 0..<256 {
            var c = UInt32(i)
            for _ in 0..<8 { c = (c & 1) != 0 ? 0xEDB88320 ^ (c >> 1) : c >> 1 }
            table[i] = c
        }
        var crc: UInt32 = 0xFFFFFFFF
        for b in data { crc = table[Int((crc ^ UInt32(b)) & 0xFF)] ^ (crc >> 8) }
        return crc ^ 0xFFFFFFFF
    }

    static func write(entries: [(String, Data)], to url: URL) throws {
        var out = Data(), central = Data()
        func le16(_ v: Int, _ d: inout Data) { var x = UInt16(v).littleEndian; d.append(Data(bytes: &x, count: 2)) }
        func le32(_ v: UInt32, _ d: inout Data) { var x = v.littleEndian; d.append(Data(bytes: &x, count: 4)) }
        for (name, body) in entries {
            let nameData = Data(name.utf8)
            let offset = UInt32(out.count)
            let crc = crc32(body)
            le32(0x04034b50, &out); le16(20, &out); le16(0, &out); le16(0, &out); le16(0, &out); le16(0, &out)
            le32(crc, &out); le32(UInt32(body.count), &out); le32(UInt32(body.count), &out)
            le16(nameData.count, &out); le16(0, &out); out.append(nameData); out.append(body)
            le32(0x02014b50, &central); le16(20, &central); le16(20, &central); le16(0, &central); le16(0, &central)
            le16(0, &central); le16(0, &central); le32(crc, &central); le32(UInt32(body.count), &central)
            le32(UInt32(body.count), &central); le16(nameData.count, &central); le16(0, &central); le16(0, &central)
            le16(0, &central); le16(0, &central); le32(0, &central); le32(offset, &central); central.append(nameData)
        }
        let cdOffset = UInt32(out.count)
        out.append(central)
        le32(0x06054b50, &out); le16(0, &out); le16(0, &out); le16(entries.count, &out); le16(entries.count, &out)
        le32(UInt32(central.count), &out); le32(cdOffset, &out); le16(0, &out)
        try out.write(to: url)
    }
}
