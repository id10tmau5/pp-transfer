// =============================================================================
// File        : main.swift (pptransfer command-line tool)
// Project     : PP Transfer (https://github.com/id10tmau5/pp-transfer)
// Description : Terminal front-end to the same engine the app uses. Nothing
//               is ever selected by default: every export/import names what
//               it includes. Imports need --yes or typing IMPORT.
// Author      : Rocky Cooper (id10tmau5)
// Version     : 3.0.0
// Created     : 2026-12-20
// License     : MIT
// =============================================================================

import Foundation
import PPTransferCore

setvbuf(stdout, nil, _IOLBF, 0)

// MARK: - Argument parsing

struct Arguments {
    static let valueFlags: Set<String> = ["--select", "--category", "--to", "--name", "--notes", "--policy",
                                          "--backup-to", "--docs-dir", "--support-dir"]
    var positional: [String] = []
    var flags: Set<String> = []
    var values: [String: [String]] = [:]

    init(_ argv: [String]) throws {
        var i = 0
        while i < argv.count {
            let arg = argv[i]
            if Arguments.valueFlags.contains(arg) {
                guard i + 1 < argv.count else { throw CLIError("\(arg) needs a value") }
                values[arg, default: []].append(argv[i + 1])
                i += 2
            } else if arg.hasPrefix("--") || arg == "-y" || arg == "-h" {
                flags.insert(arg == "-y" ? "--yes" : arg == "-h" ? "--help" : arg)
                i += 1
            } else {
                positional.append(arg)
                i += 1
            }
        }
    }

    func has(_ flag: String) -> Bool { flags.contains(flag) }
    func all(_ key: String) -> [String] { values[key] ?? [] }
    func one(_ key: String) -> String? { values[key]?.last }
}

struct CLIError: Error, CustomStringConvertible {
    let description: String
    init(_ d: String) { description = d }
}

// MARK: - Output helpers

func err(_ s: String) { FileHandle.standardError.write(Data((s + "\n").utf8)) }

func bytes(_ b: Int64) -> String { ByteCountFormatter.string(fromByteCount: b, countStyle: .file) }

func reporter() -> ProgressReporter {
    let tty = isatty(fileno(stderr)) != 0
    return ProgressReporter { u in
        let pct = u.fraction.map { String(format: "%5.1f%%", $0 * 100) } ?? "  ... "
        let line = "\(u.phase.title): \(pct)  \(u.completedFiles)/\(u.totalFiles) files"
        FileHandle.standardError.write(Data((tty ? "\r\u{1B}[2K" + line : line + "\n").utf8))
    }
}

func printAdvisories(_ list: [Advisory]) {
    for a in list.sorted(by: { $0.severity > $1.severity }) {
        print("[\(a.severity.title.uppercased())] \(a.title)\n    \(a.detail)")
    }
}

func confirm(_ word: String, _ yes: Bool) -> Bool {
    if yes { return true }
    guard isatty(fileno(stdin)) != 0 else {
        err("Refusing to continue without --yes (not an interactive terminal).")
        return false
    }
    print("Type \(word) to continue: ", terminator: "")
    return readLine()?.trimmingCharacters(in: .whitespaces) == word
}

let usage = """
\(ToolInfo.name) \(ToolInfo.version) - move ProPresenter show content between Macs safely.

USAGE
  pptransfer scan
  pptransfer export --to <folder> (--select <key>... | --category <cat>... | --everything)
                    [--include-setup] [--include-preferences] [--zip] [--name <n>] [--notes <t>] [--dry-run]
  pptransfer verify  <archive.pp7transfer|.zip>
  pptransfer inspect <archive>
  pptransfer import  <archive> (--select <key>... | --category <cat>... | --everything)
                    [--include-setup] [--include-preferences] --policy <replace|keep|clear|skip>
                    [--backup-to <folder>] [--include-program-files] [--dry-run] [--yes]
  pptransfer restore list
  pptransfer restore undo <id> [--yes]
  pptransfer profiles | systems | version

NOTES
  Nothing is selected unless you say so. Screen/output setup and app preferences
  are only included with --include-setup / --include-preferences (or --everything).
  Keys look like docs/Themes, support/Macros, prefs/<file>.plist (see `scan`).
  Categories: \(Category.allCases.map(\.rawValue).joined(separator: ", "))
  Global: --docs-dir <path> --support-dir <path> override ProPresenter folders.
"""

// MARK: - Context

func makeContext(_ args: Arguments) -> EngineContext {
    let paths = AppPaths.standard()
    let settings = ToolSettings.load(paths)
    var locations = settings.locations()
    if let d = args.one("--docs-dir") { locations.docs = URL(fileURLWithPath: d, isDirectory: true) }
    if let s = args.one("--support-dir") { locations.support = URL(fileURLWithPath: s, isDirectory: true) }
    let snapshot = SystemInfo.snapshot(locations: locations,
                                       includeHardwareUUID: settings.engine.includeHardwareUUID,
                                       includeFonts: settings.engine.includeFontInventory)
    return EngineContext(locations: locations, appPaths: paths, monitor: LiveProPresenterMonitor(),
                         settings: settings.engine, snapshotProvider: { snapshot })
}

/// Builds an explicit selection; never defaults to anything.
func selection(from args: Arguments, available: [(key: ItemKey, category: Category)]) throws -> [ItemKey] {
    var keys: [ItemKey] = []
    if args.has("--everything") {
        keys = available.map { $0.key }
    }
    for s in args.all("--select") { keys.append(try ItemKey(string: s)) }
    for c in args.all("--category") {
        guard let cat = Category(rawValue: c) else { throw CLIError("Unknown category \(c)") }
        keys += available.filter { $0.category == cat }.map { $0.key }
    }
    if args.has("--include-setup") { keys += available.filter { $0.category.tier == .setup }.map { $0.key } }
    if args.has("--include-preferences") { keys += available.filter { $0.category.tier == .preferences }.map { $0.key } }
    let normalized = ItemKey.normalize(keys)
    guard !normalized.isEmpty else { throw CLIError("Nothing selected. Use --select, --category or --everything (see `pptransfer scan`).") }
    return normalized
}

// MARK: - Commands

func cmdScan(_ ctx: EngineContext) {
    print("Data folder   : \(ctx.locations.docs.path)")
    print("Support folder: \(ctx.locations.support.path)")
    print("")
    for item in Scanner(locations: ctx.locations).scanLive() {
        let flag = item.tier == .content ? " " : "!"
        print("\(flag) \(item.key.description.padding(toLength: 52, withPad: " ", startingAt: 0)) \(bytes(item.bytes).padding(toLength: 10, withPad: " ", startingAt: 0)) \(item.category.title)")
    }
    print("\n! = screen/output setup or app preferences (only with --include-setup / --include-preferences)")
}

func cmdExport(_ ctx: EngineContext, _ args: Arguments) throws {
    guard let to = args.one("--to") else { throw CLIError("export needs --to <folder>") }
    let catalog = Scanner(locations: ctx.locations).scanLive()
    let keys = try selection(from: args, available: catalog.map { (key: $0.key, category: $0.category) })
    let request = ExportRequest(selection: keys, destinationFolder: URL(fileURLWithPath: to, isDirectory: true),
                                packageName: args.one("--name"), mode: .advanced, notes: args.one("--notes"),
                                alsoZip: args.has("--zip"), dryRun: args.has("--dry-run"))
    let exporter = Exporter(ctx)
    let pf = try exporter.preflight(request)
    print("Exporting \(pf.items.count) item(s), \(pf.files.count) files, \(bytes(pf.totalBytes)):")
    pf.items.forEach { print("  \($0.tier == .content ? " " : "!") \($0.key)") }
    printAdvisories(pf.advisories)
    let result = try exporter.run(request, progress: reporter())
    err("")
    if result.dryRun {
        print("Dry run complete. Nothing was written. Log: \(result.logURL.path)")
    } else {
        print("Created: \(result.packageURL?.path ?? "?")")
        if let zip = result.zipURL { print("Zip copy: \(zip.path)") }
        print("Log: \(result.logURL.path)")
    }
}

func openArchive(_ ctx: EngineContext, _ path: String?) throws -> ValidatedArchive {
    guard let path else { throw CLIError("Give the archive path.") }
    let archive = try Validator(ctx).open(URL(fileURLWithPath: path), progress: reporter())
    err("")
    return archive
}

func cmdInspect(_ ctx: EngineContext, _ args: Arguments) throws {
    let archive = try openArchive(ctx, args.positional.dropFirst().first)
    defer { archive.cleanup() }
    print(Provenance.render(archive.manifest))
    let local = ctx.snapshotProvider()
    for c in Advisories.versionComparisons(source: archive.manifest.source, local: local) {
        print("\(c.label): source \(c.sourceText) | this Mac \(c.localText) -> \(c.difference.title)")
    }
    printAdvisories(Advisories.versions(source: archive.manifest.source, local: local)
                    + Advisories.fonts(source: archive.manifest.source, local: local)
                    + Advisories.programFiles(archive.programFiles))
    print("\nChecksums verified for all \(archive.manifest.totalFiles) files.")
}

func cmdImport(_ ctx: EngineContext, _ args: Arguments) throws {
    let archive = try openArchive(ctx, args.positional.dropFirst().first)
    defer { archive.cleanup() }
    let local = ctx.snapshotProvider()
    let keys = try selection(from: args, available: archive.manifest.items.map { (key: $0.key, category: $0.category) })
    let risky = keys.filter { Classifier.category(for: $0).tier != .content }
    let policyName = args.one("--policy")
    let policies: [String: ConflictPolicy] = ["replace": .replace, "keep": .keepExisting, "clear": .clearAndReplace, "skip": .skip]
    guard let policyName, let policy = policies[policyName] else {
        throw CLIError("import needs --policy replace|keep|clear|skip (what to do with files that already exist).")
    }
    let plan = try Planner(ctx).plan(archive: archive, selection: keys, defaultPolicy: policy,
                                     includeProgramFiles: args.has("--include-program-files"), progress: reporter())
    err("")
    print("From \(archive.manifest.source.computerName), created \(archive.manifest.createdAt.formatted()).")
    for c in Advisories.versionComparisons(source: archive.manifest.source, local: local) {
        print("\(c.label): source \(c.sourceText) | this Mac \(c.localText) -> \(c.difference.title)")
    }
    printAdvisories(Advisories.versions(source: archive.manifest.source, local: local)
                    + Advisories.fonts(source: archive.manifest.source, local: local)
                    + Advisories.categories(plan.categories, importing: true)
                    + Advisories.programFiles(plan.excludedProgramFiles))
    print("\nPLAN")
    for g in plan.groups { print("  \(g.key) [\(g.policy.title)]: \(g.actionSummary)") }
    print("  Total: write \(plan.writeCount) file(s), \(bytes(plan.writeBytes)); \(plan.displacedCount) original(s) kept in a restore point.")
    if !risky.isEmpty { print("\n!! Includes screen/output setup or preferences: \(risky.map(\.description).joined(separator: ", "))") }
    let dry = args.has("--dry-run")
    if !dry, !confirm("IMPORT", args.has("--yes")) { throw CLIError("Cancelled. Nothing changed.") }
    let backup = args.one("--backup-to").map { URL(fileURLWithPath: $0, isDirectory: true) }
    let result = try Importer(ctx).run(ImportRequest(archive: archive, plan: plan, mode: .advanced,
                                                     extraBackupFolder: backup, dryRun: dry), progress: reporter())
    err("")
    if result.dryRun {
        print("Dry run complete. Nothing was changed. Log: \(result.logURL.path)")
    } else {
        print("Imported \(result.written) file(s). Restore point: \(result.restorePoint?.id ?? "-")")
        print("Undo any time: pptransfer restore undo \(result.restorePoint?.id ?? "<id>")")
        if let b = result.backupPackage { print("Extra backup: \(b.path)") }
        print("Log: \(result.logURL.path)")
    }
}

func cmdRestore(_ ctx: EngineContext, _ args: Arguments) throws {
    let sub = args.positional.dropFirst().first ?? "list"
    switch sub {
    case "list":
        let list = RestorePointStore.list(ctx.appPaths.restorePoints)
        if list.isEmpty { print("No restore points yet.") }
        for rp in list {
            print("\(rp.id)  [\(rp.status.rawValue)]  \(rp.title)  \(rp.changeCount) change(s)")
        }
    case "undo":
        guard let id = args.positional.dropFirst(2).first else { throw CLIError("restore undo needs an id (see `restore list`)") }
        guard confirm("UNDO", args.has("--yes")) else { throw CLIError("Cancelled.") }
        let info = try RestoreEngine(ctx).revert(id: id, progress: reporter())
        err("")
        print("Undone. The undo itself is restore point \(info.id) (undo that to redo).")
    default:
        throw CLIError("Unknown restore command \(sub)")
    }
}

// MARK: - Main

do {
    let args = try Arguments(Array(CommandLine.arguments.dropFirst()))
    let command = args.positional.first ?? "help"
    if args.has("--help") || command == "help" { print(usage); exit(0) }
    if command == "version" { print("\(ToolInfo.name) \(ToolInfo.version)"); exit(0) }
    let ctx = makeContext(args)
    switch command {
    case "scan": cmdScan(ctx)
    case "export": try cmdExport(ctx, args)
    case "verify", "inspect": try cmdInspect(ctx, args)
    case "import": try cmdImport(ctx, args)
    case "restore": try cmdRestore(ctx, args)
    case "profiles":
        ProfileStore(folder: ctx.appPaths.profiles).list().forEach { print("\($0.id)  \($0.kind.rawValue)  \($0.name)") }
    case "systems":
        SystemsStore(file: ctx.appPaths.systemsFile).load().forEach {
            print("\($0.nickname)  role=\($0.role.rawValue) trusted=\($0.trusted) favorite=\($0.favorite)\($0.isThisMac ? " (this Mac)" : "")")
        }
    default:
        throw CLIError("Unknown command \(command). Run `pptransfer help`.")
    }
} catch let e as CLIError {
    err("Error: \(e.description)")
    exit(2)
} catch {
    err("Error: \(error.localizedDescription)")
    exit(1)
}
