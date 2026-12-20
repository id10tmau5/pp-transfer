// =============================================================================
// File        : Errors.swift
// Project     : PP Transfer (https://github.com/id10tmau5/pp-transfer)
// Description : Every failure the engine can report, each with a plain-English
//               explanation that is safe to show directly to a volunteer.
// Author      : Rocky Cooper (id10tmau5)
// Version     : 3.0.0
// Created     : 2026-12-20
// License     : MIT
// =============================================================================

import Foundation

/// Tool identity, written into every archive, restore point and log.
public enum ToolInfo {
    public static let name = "PP Transfer"
    public static let version = "3.0.0"
    public static let bundleID = "io.github.id10tmau5.pptransfer"
    public static let homepage = "https://github.com/id10tmau5/pp-transfer"
}

/// Engine errors. Messages are written for non-technical operators.
public enum PPError: LocalizedError, Equatable {
    case invalidPath(String)
    case unsafePath(String)
    case proPresenterRunning
    case anotherRunInProgress
    case runningAsRoot
    case archiveInvalid(String)
    case archiveTooNew(found: Int, supported: Int)
    case archiveTampered(String)
    case checksumMismatch([String])
    case unexpectedFiles([String])
    case missingFiles([String])
    case forbiddenFileType(String)
    case insufficientSpace(needed: Int64, available: Int64, at: String)
    case destinationNotWritable(String)
    case destinationInsideProPresenter(String)
    case fileTooLargeForVolume(file: String, volume: String)
    case processFailed(command: String, status: Int32, output: String)
    case restorePointInvalid(String)
    case itemMissing(String)
    case nothingSelected
    case cancelled
    case io(String)
    case rolledBack(original: String)

    public var errorDescription: String? {
        switch self {
        case .invalidPath(let p):
            return "“\(p)” is not a valid item path."
        case .unsafePath(let p):
            return "Refused an unsafe path: \(p). Paths may not leave ProPresenter's folders, contain “..”, control characters or pass through symbolic links."
        case .proPresenterRunning:
            return "ProPresenter is open. Quit ProPresenter on this Mac and try again so no files change while they are copied."
        case .anotherRunInProgress:
            return "Another PP Transfer task is already running on this Mac. Wait for it to finish."
        case .runningAsRoot:
            return "PP Transfer must not run as root (sudo). Run it as the normal user who runs ProPresenter."
        case .archiveInvalid(let why):
            return "This is not a usable PP Transfer archive: \(why)"
        case .archiveTooNew(let found, let supported):
            return "This archive uses format \(found), but this copy of PP Transfer understands up to format \(supported). Update PP Transfer on this Mac."
        case .archiveTampered(let why):
            return "The archive was changed after it was created (\(why)). Do not import it; export it again from the original Mac."
        case .checksumMismatch(let files):
            return "Some files are damaged or incomplete (checksum mismatch): \(PPError.list(files)). If the archive came through Dropbox, wait for syncing to finish, then try again."
        case .unexpectedFiles(let files):
            return "The archive contains files that are not in its manifest: \(PPError.list(files)). Do not import it."
        case .missingFiles(let files):
            return "The archive is missing files listed in its manifest: \(PPError.list(files)). It may still be syncing or was copied incompletely."
        case .forbiddenFileType(let what):
            return "The archive contains something that is not allowed: \(what)."
        case .insufficientSpace(let needed, let available, let at):
            return "Not enough free space at \(at): need about \(PPError.bytes(needed)), only \(PPError.bytes(available)) available."
        case .destinationNotWritable(let p):
            return "Cannot write to \(p). Check that the drive is connected and not read-only."
        case .destinationInsideProPresenter(let p):
            return "Choose a destination outside ProPresenter's own folders (\(p))."
        case .fileTooLargeForVolume(let file, let volume):
            return "“\(file)” is larger than 4 GB, which the drive “\(volume)” (FAT32 / MS-DOS format) cannot store. Use an exFAT or APFS drive, or Dropbox."
        case .processFailed(let command, let status, let output):
            return "A system command failed (\(command), exit \(status)): \(output.prefix(400))"
        case .restorePointInvalid(let why):
            return "This restore point cannot be used: \(why)"
        case .itemMissing(let p):
            return "“\(p)” no longer exists on this Mac. Scan again."
        case .nothingSelected:
            return "Nothing is selected. Choose at least one item."
        case .cancelled:
            return "Cancelled."
        case .io(let why):
            return why
        case .rolledBack(let original):
            return "The import failed and every change it made was rolled back. Reason: \(original)"
        }
    }

    /// Shortens long file lists for display.
    static func list(_ items: [String]) -> String {
        let shown = items.prefix(8).joined(separator: ", ")
        return items.count > 8 ? "\(shown) and \(items.count - 8) more" : shown
    }

    /// Human-readable byte count.
    static func bytes(_ b: Int64) -> String {
        ByteCountFormatter.string(fromByteCount: b, countStyle: .file)
    }
}
