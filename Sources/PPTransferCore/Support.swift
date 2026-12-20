// =============================================================================
// File        : Support.swift
// Project     : PP Transfer (https://github.com/id10tmau5/pp-transfer)
// Description : Shared plumbing: streaming SHA-256 hashing and copying,
//               cancellation, throttled progress reporting, per-run log
//               files, safe process execution, a single-run lock, sleep
//               prevention and JSON coders.
// Author      : Rocky Cooper (id10tmau5)
// Version     : 3.0.0
// Created     : 2026-12-20
// License     : MIT
// =============================================================================

import Foundation
import CryptoKit
import os

// MARK: - Hashing

public enum Hashing {
    static let chunkSize = 4 * 1024 * 1024
    private static let hexDigits = Array("0123456789abcdef".utf8)

    /// Lowercase hex of any byte sequence.
    public static func hex<S: Sequence>(_ bytes: S) -> String where S.Element == UInt8 {
        var out: [UInt8] = []
        out.reserveCapacity(64)
        for byte in bytes {
            out.append(hexDigits[Int(byte >> 4)])
            out.append(hexDigits[Int(byte & 0x0F)])
        }
        return String(decoding: out, as: UTF8.self)
    }

    public static func sha256(data: Data) -> String {
        hex(SHA256.hash(data: data))
    }

    /// Streams a file through SHA-256 in 4 MB chunks.
    public static func sha256(file url: URL, cancel: CancellationToken? = nil,
                              onBytes: ((Int) -> Void)? = nil) throws -> String {
        let handle = try FileHandle(forReadingFrom: url)
        defer { try? handle.close() }
        var hasher = SHA256()
        while true {
            try cancel?.check()
            let chunk = try autoreleasepool { try handle.read(upToCount: chunkSize) } ?? Data()
            if chunk.isEmpty { break }
            hasher.update(data: chunk)
            onBytes?(chunk.count)
        }
        return hex(hasher.finalize())
    }

    /// Copies `source` to `destination` (which must not exist), hashing the
    /// bytes as they stream so the file is read only once. The new file is
    /// never executable. Returns the SHA-256 hex digest.
    public static func copyHashing(from source: URL, to destination: URL,
                                   cancel: CancellationToken? = nil,
                                   onBytes: ((Int) -> Void)? = nil) throws -> String {
        let fm = FileManager.default
        guard !fm.fileExists(atPath: destination.path) else {
            throw PPError.io("Refusing to overwrite \(destination.path) during copy.")
        }
        guard fm.createFile(atPath: destination.path, contents: nil, attributes: [.posixPermissions: 0o644]) else {
            throw PPError.destinationNotWritable(destination.deletingLastPathComponent().path)
        }
        let reader = try FileHandle(forReadingFrom: source)
        defer { try? reader.close() }
        let writer: FileHandle
        do { writer = try FileHandle(forWritingTo: destination) } catch {
            try? fm.removeItem(at: destination)
            throw error
        }
        var hasher = SHA256()
        do {
            while true {
                try cancel?.check()
                let chunk = try autoreleasepool { try reader.read(upToCount: chunkSize) } ?? Data()
                if chunk.isEmpty { break }
                hasher.update(data: chunk)
                try writer.write(contentsOf: chunk)
                onBytes?(chunk.count)
            }
            try writer.synchronize()
            try writer.close()
        } catch {
            try? writer.close()
            try? fm.removeItem(at: destination)
            throw error
        }
        if let date = try? source.resourceValues(forKeys: [.contentModificationDateKey]).contentModificationDate {
            try? fm.setAttributes([.modificationDate: date], ofItemAtPath: destination.path)
        }
        return hex(hasher.finalize())
    }
}

// MARK: - Cancellation

/// Thread-safe cancel flag checked inside every long loop.
public final class CancellationToken: @unchecked Sendable {
    private let lock = NSLock()
    private var flag = false

    public init() {}

    public func cancel() {
        lock.lock(); flag = true; lock.unlock()
    }

    public var isCancelled: Bool {
        lock.lock(); defer { lock.unlock() }
        return flag
    }

    public func check() throws {
        if isCancelled { throw PPError.cancelled }
    }
}

// MARK: - Progress

public enum Phase: String, Codable, Sendable, CaseIterable {
    case preflight, scanning, unpacking, validating, planning, backingUp
    case copying, applying, verifying, finalizing, compressing, rollingBack, restoring

    public var title: String {
        switch self {
        case .preflight: return "Safety checks"
        case .scanning: return "Scanning"
        case .unpacking: return "Unpacking"
        case .validating: return "Verifying checksums"
        case .planning: return "Comparing with this Mac"
        case .backingUp: return "Making backup copy"
        case .copying: return "Copying files"
        case .applying: return "Importing files"
        case .verifying: return "Verifying written files"
        case .finalizing: return "Finishing up"
        case .compressing: return "Creating .zip copy"
        case .rollingBack: return "Rolling back"
        case .restoring: return "Restoring"
        }
    }
}

public struct ProgressUpdate: Sendable, Equatable {
    public var phase: Phase
    public var completedBytes: Int64 = 0
    public var totalBytes: Int64 = 0
    public var completedFiles = 0
    public var totalFiles = 0
    public var currentItem = ""
    public var startedAt: Date

    public init(phase: Phase, totalBytes: Int64 = 0, totalFiles: Int = 0, startedAt: Date = Date()) {
        self.phase = phase
        self.totalBytes = totalBytes
        self.totalFiles = totalFiles
        self.startedAt = startedAt
    }

    /// 0...1, or nil when the total is unknown (shows an indeterminate bar).
    public var fraction: Double? {
        if totalBytes > 0 { return min(1, Double(completedBytes) / Double(totalBytes)) }
        if totalFiles > 0 { return min(1, Double(completedFiles) / Double(totalFiles)) }
        return nil
    }

    public var secondsRemaining: Double? {
        guard let f = fraction, f > 0.02, f < 1 else { return nil }
        let elapsed = Date().timeIntervalSince(startedAt)
        return elapsed / f - elapsed
    }
}

/// Collects progress from engine threads and forwards it at most ~12x/sec.
public final class ProgressReporter: @unchecked Sendable {
    private let handler: @Sendable (ProgressUpdate) -> Void
    private let lock = NSLock()
    private var state = ProgressUpdate(phase: .preflight)
    private var lastSent = Date.distantPast

    public init(_ handler: @escaping @Sendable (ProgressUpdate) -> Void = { _ in }) {
        self.handler = handler
    }

    public func begin(_ phase: Phase, totalBytes: Int64 = 0, totalFiles: Int = 0) {
        lock.lock()
        state = ProgressUpdate(phase: phase, totalBytes: totalBytes, totalFiles: totalFiles)
        lock.unlock()
        send(force: true)
    }

    public func advance(bytes: Int64 = 0, files: Int = 0, item: String? = nil) {
        lock.lock()
        state.completedBytes += bytes
        state.completedFiles += files
        if let item { state.currentItem = item }
        lock.unlock()
        send(force: false)
    }

    public func finishPhase() {
        lock.lock()
        state.completedBytes = max(state.completedBytes, state.totalBytes)
        state.completedFiles = max(state.completedFiles, state.totalFiles)
        lock.unlock()
        send(force: true)
    }

    private func send(force: Bool) {
        lock.lock()
        let now = Date()
        guard force || now.timeIntervalSince(lastSent) >= 0.08 else { lock.unlock(); return }
        lastSent = now
        let snapshot = state
        lock.unlock()
        handler(snapshot)
    }
}

// MARK: - Logging

/// One log file per run in ~/Library/Logs/PP Transfer, mirrored to the
/// unified system log (Console.app, subsystem io.github.id10tmau5.pptransfer).
public final class RunLog: @unchecked Sendable {
    public let url: URL
    private let handle: FileHandle?
    private let lock = NSLock()
    private static let system = Logger(subsystem: ToolInfo.bundleID, category: "engine")

    public init(directory: URL, operation: String) {
        try? FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        url = directory.appendingPathComponent("\(RunLog.stamp())_\(operation)_\(UUID().uuidString.prefix(6)).log")
        FileManager.default.createFile(atPath: url.path, contents: nil, attributes: [.posixPermissions: 0o600])
        handle = try? FileHandle(forWritingTo: url)
        info("\(ToolInfo.name) \(ToolInfo.version) - \(operation) started")
    }

    deinit { try? handle?.close() }

    public func info(_ message: String) { write("INFO ", message) }
    public func warn(_ message: String) { write("WARN ", message) }
    public func error(_ message: String) { write("ERROR", message) }

    public func flush() {
        lock.lock(); try? handle?.synchronize(); lock.unlock()
    }

    private func write(_ level: String, _ message: String) {
        let line = "[\(RunLog.isoNow())] \(level) \(message)\n"
        lock.lock()
        if let data = line.data(using: .utf8) { try? handle?.write(contentsOf: data) }
        lock.unlock()
        RunLog.system.log("\(level, privacy: .public) \(message, privacy: .public)")
    }

    static func stamp() -> String {
        let f = DateFormatter()
        f.locale = Locale(identifier: "en_US_POSIX")
        f.dateFormat = "yyyy-MM-dd_HH-mm-ss"
        return f.string(from: Date())
    }

    static func isoNow() -> String {
        ISO8601DateFormatter().string(from: Date())
    }
}

// MARK: - Processes

public enum Shell {
    public struct Output: Sendable {
        public let status: Int32
        public let stdout: String
        public let stderr: String
    }

    /// Runs a system tool by absolute path (never through a shell, so no
    /// command injection), capturing its output.
    @discardableResult
    public static func run(_ path: String, _ arguments: [String]) throws -> Output {
        let process = Process()
        process.executableURL = URL(fileURLWithPath: path)
        process.arguments = arguments
        let out = Pipe(), err = Pipe()
        process.standardOutput = out
        process.standardError = err
        process.standardInput = FileHandle.nullDevice
        try process.run()
        // Read both pipes concurrently so a chatty tool can't deadlock us.
        let box = DataBox()
        let group = DispatchGroup()
        let outHandle = out.fileHandleForReading
        group.enter()
        DispatchQueue.global().async {
            box.set(outHandle.readDataToEndOfFile())
            group.leave()
        }
        let errData = err.fileHandleForReading.readDataToEndOfFile()
        group.wait()
        process.waitUntilExit()
        return Output(status: process.terminationStatus,
                      stdout: String(decoding: box.get(), as: UTF8.self),
                      stderr: String(decoding: errData, as: UTF8.self))
    }

    /// Thread-safe holder for pipe output.
    final class DataBox: @unchecked Sendable {
        private let lock = NSLock()
        private var data = Data()
        func set(_ value: Data) { lock.lock(); data = value; lock.unlock() }
        func get() -> Data { lock.lock(); defer { lock.unlock() }; return data }
    }

    /// Runs a tool and throws if it fails.
    @discardableResult
    public static func require(_ path: String, _ arguments: [String]) throws -> Output {
        let result = try run(path, arguments)
        guard result.status == 0 else {
            throw PPError.processFailed(command: ([URL(fileURLWithPath: path).lastPathComponent] + arguments).joined(separator: " "),
                                        status: result.status, output: result.stderr + result.stdout)
        }
        return result
    }
}

// MARK: - Run lock and sleep prevention

/// Ensures only one PP Transfer task runs at a time on this Mac.
public final class RunLock {
    private var fd: Int32 = -1

    public init(url: URL) throws {
        try FileManager.default.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
        fd = Darwin.open(url.path, O_CREAT | O_RDWR, 0o600)
        guard fd >= 0 else { throw PPError.io("Cannot open lock file \(url.path).") }
        if flock(fd, LOCK_EX | LOCK_NB) != 0 {
            Darwin.close(fd)
            fd = -1
            throw PPError.anotherRunInProgress
        }
    }

    deinit {
        if fd >= 0 {
            flock(fd, LOCK_UN)
            Darwin.close(fd)
        }
    }
}

/// Keeps the Mac awake while a task runs.
public final class ActivityGuard {
    private let token: NSObjectProtocol

    public init(_ reason: String) {
        token = ProcessInfo.processInfo.beginActivity(
            options: [.userInitiated, .idleSystemSleepDisabled], reason: reason)
    }

    deinit { ProcessInfo.processInfo.endActivity(token) }
}

// MARK: - JSON

public enum JSONCoding {
    public static func encoder() -> JSONEncoder {
        let e = JSONEncoder()
        e.outputFormatting = [.prettyPrinted, .sortedKeys]
        e.dateEncodingStrategy = .iso8601
        return e
    }

    public static func decoder() -> JSONDecoder {
        let d = JSONDecoder()
        d.dateDecodingStrategy = .iso8601
        return d
    }

    /// Reads a JSON file, refusing anything larger than `limit` bytes.
    public static func load<T: Decodable>(_ type: T.Type, from url: URL, limit: Int = 16 << 20) throws -> T {
        let size = (try? FileManager.default.attributesOfItem(atPath: url.path)[.size] as? NSNumber)?.intValue ?? 0
        guard size <= limit else { throw PPError.archiveInvalid("\(url.lastPathComponent) is unexpectedly large.") }
        return try decoder().decode(type, from: Data(contentsOf: url))
    }

    /// Writes JSON atomically.
    public static func save<T: Encodable>(_ value: T, to url: URL) throws {
        try FileManager.default.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
        try encoder().encode(value).write(to: url, options: .atomic)
    }
}
