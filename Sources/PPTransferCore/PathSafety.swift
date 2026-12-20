// =============================================================================
// File        : PathSafety.swift
// Project     : PP Transfer (https://github.com/id10tmau5/pp-transfer)
// Description : Path validation that stops archives from writing outside
//               ProPresenter's folders ("zip slip"), through symbolic links,
//               or with names containing control characters.
// Author      : Rocky Cooper (id10tmau5)
// Version     : 3.0.0
// Created     : 2026-12-20
// License     : MIT
// =============================================================================

import Foundation

public enum PathSafety {
    public static let maxComponentBytes = 255
    public static let maxDepth = 64

    /// One file or folder name: not empty, not "." or "..", no "/",
    /// no control characters, at most 255 UTF-8 bytes.
    public static func validateComponent(_ name: String) throws {
        guard !name.isEmpty, name != ".", name != "..",
              name.utf8.count <= maxComponentBytes else {
            throw PPError.unsafePath(name)
        }
        for scalar in name.unicodeScalars where scalar.value < 0x20 || scalar.value == 0x7F || scalar == "/" {
            throw PPError.unsafePath(name.debugDescription)
        }
    }

    /// A relative path of valid components separated by single slashes.
    public static func validateRelative(_ path: String) throws {
        guard !path.isEmpty, !path.hasPrefix("/"), !path.hasSuffix("/") else {
            throw PPError.unsafePath(path)
        }
        let parts = path.split(separator: "/", omittingEmptySubsequences: false)
        guard parts.count <= maxDepth else { throw PPError.unsafePath(path) }
        for part in parts { try validateComponent(String(part)) }
    }

    /// File type without following a final symbolic link (lstat).
    public static func fileType(_ url: URL) -> FileAttributeType? {
        (try? FileManager.default.attributesOfItem(atPath: url.path))?[.type] as? FileAttributeType
    }

    /// Builds base + relative, refusing any existing component below base
    /// that is a symbolic link, and confirming the result stays inside base.
    public static func safeDestination(base: URL, relative: String) throws -> URL {
        try validateRelative(relative)
        let resolvedBase = base.resolvingSymlinksInPath().standardizedFileURL
        var current = resolvedBase
        let parts = relative.split(separator: "/").map(String.init)
        for (index, part) in parts.enumerated() {
            current = current.appendingPathComponent(part, isDirectory: index < parts.count - 1)
            if fileType(current) == .typeSymbolicLink {
                throw PPError.unsafePath("\(relative) (passes through a symbolic link)")
            }
        }
        guard current.standardizedFileURL.path.hasPrefix(resolvedBase.path + "/") else {
            throw PPError.unsafePath(relative)
        }
        return current
    }

    /// True if `child` is `parent` or inside it (symlinks resolved).
    public static func isInside(_ child: URL, _ parent: URL) -> Bool {
        let c = child.resolvingSymlinksInPath().standardizedFileURL.path
        let p = parent.resolvingSymlinksInPath().standardizedFileURL.path
        return c == p || c.hasPrefix(p + "/")
    }

    /// Relative path of `url` under `base`, tolerant of /var vs /private/var.
    public static func relativePath(of url: URL, under base: URL) -> String? {
        let direct = url.path
        let basePath = base.path
        if direct.hasPrefix(basePath + "/") { return String(direct.dropFirst(basePath.count + 1)) }
        let r = url.resolvingSymlinksInPath().path
        let b = base.resolvingSymlinksInPath().path
        if r.hasPrefix(b + "/") { return String(r.dropFirst(b.count + 1)) }
        return nil
    }

    /// Makes a string safe to use as a file name.
    public static func sanitizedFileName(_ name: String) -> String {
        let allowed = CharacterSet.alphanumerics.union(CharacterSet(charactersIn: " ._-"))
        let mapped = name.unicodeScalars.map { allowed.contains($0) ? Character($0) : "-" }
        let trimmed = String(mapped).trimmingCharacters(in: CharacterSet(charactersIn: " .-"))
        return trimmed.isEmpty ? "PP7-Export" : String(trimmed.prefix(120))
    }
}
