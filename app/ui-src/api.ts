// =============================================================================
// File        : api.ts
// Project     : Roadie for ProPresenter (https://github.com/id10tmau5/roadie-pp)
// Description : Typed bindings to Roadie's commands (the only things the UI
//               can ask the engine to do) and to the native file pickers.
// Author      : Rocky Cooper (id10tmau5)
// Version     : 1.0.0
// Created     : 2026-12-21
// License     : MIT
// =============================================================================

const T = (window as any).__TAURI__;

export type Platform = "macos" | "windows" | "other";
export type Tier = "content" | "setup" | "preferences";
export type Policy = "replace" | "keepExisting" | "clearAndReplace" | "skip";
export type Mode = "basic" | "advanced" | "everything";
export type Placement = "sameLocation" | "chosenFolder" | "skip";
export type Severity = "info" | "caution" | "danger" | "blocker";

export interface ProgressUpdate {
  phase: string;
  phaseTitle: string;
  filesDone: number;
  filesTotal: number;
  bytesDone: number;
  bytesTotal: number;
  item: string;
  elapsedSecs: number;
  overall: number | null;
  bytesPerSec: number | null;
  etaSecs: number | null;
}

export interface Estimate {
  secs: number;
  lowSecs: number;
  highSecs: number;
  basis: "history" | "quickTest" | "assumed";
  steps: { phase: string; title: string; secs: number }[];
  notes: string[];
}

export interface FileMeta { size: number; fileCount: number; isDir: boolean; modified: number | null; created: number | null; owner: string | null; drive: string }
export type ChangeKind = "replaced" | "removed" | "added" | "folderRemoved" | "preferences" | "fontRegistration";
export interface ChangeItem {
  seq: number;
  kind: ChangeKind;
  relinked: boolean;
  path: string;
  key: string | null;
  item: string | null;
  category: string | null;
  displayPath: string;
  fileName: string;
  extension: string;
  meta: FileMeta;
  /** Changes with the same value are undone together. */
  together: string;
  reverted: boolean;
  originalAvailable: boolean;
}
export interface Conflict { seq: number; path: string; problem: "changedSinceImport" | "removedSinceImport" | "originalMissing" }
export interface ExtractResult { folder: string; originals: number; current: number; bytes: number }
export type Suggestion = "nothingToDo" | "repair" | "fullRetry";
export interface ExportRepairCheck {
  package: string; changed: string[]; added: string[]; removed: string[]; unchanged: number;
  redoBytes: number; totalBytes: number; totalFiles: number; quick: boolean; zip: string | null; zipOutdated: boolean;
  suggestion: Suggestion; repairEstimate: Estimate; fullEstimate: Estimate;
}
export interface ExportRepairResult { package: string; zip: string | null; redone: number; removed: number; verified: number; log: string; guard: GuardReport }
export interface ImportRepairItem { path: string; displayPath: string; problem: Conflict["problem"]; repairable: boolean; size: number }
export interface ImportRepairCheck { restorePoint: string; items: ImportRepairItem[]; checked: number; totalBytes: number; suggestion: Suggestion; repairEstimate: Estimate }
export interface ImportRepairResult { restorePoint: RestorePointInfo; repaired: number; notRepairable: string[]; verified: number; log: string; guard: GuardReport }
export interface DisclaimerText {
  version: number; title: string; paragraphs: string[]; acceptLabel: string;
  finePrint: string; beforeChanges: string; acceptedAt: string | null;
  licenseLinkText: string; licenseText: string; licenseUrl: string;
}
export interface LaunchQuestion { id: string; task: string; taskWord: string; risk: string; timeoutSecs: number }

export interface CategoryInfo { id: string; title: string; tier: Tier; summary: string; importImplication: string }
export interface ExperimentalInfo { id: string; title: string; summary: string }

export interface Settings {
  schemaVersion: number;
  engine: { verifyAfterWrite: boolean; includeHardwareId: boolean; includeFontInventory: boolean };
  suppressedAdvisories: string[];
  defaultExportFolder: string | null;
  customDocsFolder: string | null;
  customSupportFolder: string | null;
  experimental: Record<string, boolean>;
  skippedChecks: string[];
  rehearsalReminder: boolean;
}

export interface Snapshot {
  platform: Platform;
  computerName: string;
  hardwareModel: string;
  hardwareId: string;
  osName: string;
  osVersion: string;
  osBuild: string;
  architecture: string;
  userName: string;
  proPresenter: { version: string; build: string } | null;
  fontFamilies: string[];
  capturedAt: string;
}

export interface RestorePointInfo {
  id: string;
  createdAt: string;
  reason: "import" | "undo" | "rollback";
  status: "inProgress" | "committed" | "reverted" | "rolledBack" | "partlyReverted";
  title: string;
  systemName: string;
  sourceSummary: string | null;
  revertedBy: string | null;
  reverts: string | null;
  changeCount: number;
}

export interface AppInfo {
  name: string;
  version: string;
  homepage: string;
  platform: Platform;
  locations: { platform: Platform; home: string; docs: string; support: string; prefs: string | null };
  /** The drive this computer's home folder is on (compare with `driveId`). */
  homeDrive: string;
  dataFolder: string;
  logsFolder: string;
  settings: Settings;
  system: Snapshot;
  interrupted: RestorePointInfo[];
  experimental: ExperimentalInfo[];
  categories: CategoryInfo[];
}

export interface CatalogItem { key: string; category: string; bytes: number; fileCount: number; isDirectory: boolean }

export interface Advisory { id: string; severity: Severity; title: string; detail: string; suppressible: boolean }

export interface ExternalReference {
  originalPath: string;
  exists: boolean;
  isDirectory: boolean;
  size: number;
  fileCount: number;
  rootTag: string;
  volumeName: string | null;
  relativePath: string;
  referencedBy: string[];
  isProgram: boolean;
  included: boolean;
  /** How much of it is only in the cloud, and downloads when it's copied. */
  onlineOnlyFiles?: number;
  onlineOnlyBytes?: number;
}

export interface ExternalScanResult { references: ExternalReference[]; scannedFiles: number }
export interface FontUse { name: string; family: string; location: string; filePath: string | null; usedBy: string[] }
export interface FontPreview { used: FontUse[]; transferable: ExternalReference[] }

export interface DestinationInfo {
  path: string;
  availableBytes: number | null;
  fileSystem: string;
  maxFileBytes: number | null;
  cloudProvider: string | null;
  /** The cloud service's own drive: its free space isn't known. */
  virtualDrive: boolean;
  /** The path to show. */
  shown: string;
  writable: boolean;
  /** macOS asked whether Roadie may use this folder, and the answer was no. */
  blockedByPrivacy: boolean;
  /** Same value for folders on the same drive. */
  driveId: string;
}
/** Free space where an import writes: [data folder, support folder]. */
export interface FreeSpace { availableBytes: number | null; driveId: string }
export interface Destination { title: string; usual: boolean; info: DestinationInfo }

/** Something Roadie leaves out on purpose. */
export interface NotOffered { kind: "cloudWorkspace" | "unreadable" | "program" | "bibles"; count: number; text: string }

export interface DriveSpace { examplePath: string; purposes: string[]; needed: number; neededWithMargin: number; available: number | null; ok: boolean }
export interface SpaceReport { drives: DriveSpace[] }

export interface ManifestItem { key: string; category: string; bytes: number; fileCount: number }

export interface ExportPreflight {
  items: ManifestItem[];
  totalFiles: number;
  skipped: string[];
  destination: DestinationInfo;
  packageName: string;
  /** Whether a .zip copy will be made: asked for, and it fits the drive. */
  alsoZip: boolean;
  advisories: Advisory[];
  space: SpaceReport;
  totalBytes: number;
  largestFile: number;
  estimate: Estimate;
}

export interface GuardReport { launchesCancelled: number; openedAnyway: boolean }
export interface ExportResult { package: string | null; zip: string | null; zipProblem: string | null; preflight: ExportPreflight; log: string; dryRun: boolean; guard: GuardReport; changedDuring: string[] }

export interface Manifest {
  formatVersion: number;
  kind: string;
  id: string;
  createdAt: string;
  toolVersion: string;
  mode: string;
  notes: string | null;
  source: Snapshot;
  items: ManifestItem[];
  totalBytes: number;
  totalFiles: number;
  externalReferences: ExternalReference[] | null;
  purpose?: Purpose | "other" | null;
}

/** What someone said an archive is for. */
export type Purpose = "run" | "update" | "replace" | "backup" | "share";

export interface VersionComparison { label: string; sourceText: string; localText: string; difference: string; sourceIsNewer: boolean }

export interface KnownSystem {
  id: string;
  nickname: string;
  role: "main" | "secondary" | "portable" | "backup" | "other";
  favorite: boolean;
  trusted: boolean;
  sameSetupAsThis: boolean;
  notes: string;
  lastSeen: string;
  snapshot: Snapshot | null;
  isThisComputer: boolean;
}

export interface ExternalGroupInfo { key: string; title: string; sameLocationAllowed: boolean; networkShare: boolean; files: number; bytes: number }

/** Enough about a ProPresenter 22 library to choose between two. */
export interface LibraryFacts { bytes: number; date: string | null }

export interface OpenedArchive {
  id: string;
  path: string;
  manifest: Manifest;
  versions: VersionComparison[];
  advisories: Advisory[];
  programFiles: string[];
  knownSource: KnownSystem | null;
  externalGroups: ExternalGroupInfo[];
  /** Thumbnail folders that travel inside another item. */
  nestedThumbnails: CatalogItem[];
  /** Made on this very computer. */
  sameComputer: boolean;
  /** Connected screens on each computer, when known. */
  screensThere: number | null;
  screensHere: number | null;
  /** Is any of the show on this computer already? */
  showHere: boolean;
  libraryHere: LibraryFacts | null;
  libraryThere: LibraryFacts | null;
}

export interface PlannedFile { payloadPath: string; destination: string; size: number; state: "new" | "changed" | "identical" | "blocked" }
export interface PlanGroup {
  key: string;
  item: ManifestItem;
  destination: string;
  destinationExists: boolean;
  files: PlannedFile[];
  existingOnly: string[];
  policy: Policy;
  placement: Placement | null;
  /** Part of the workspace library: kept or swapped as one unit. */
  library: boolean;
}
export interface PlanView {
  plan: { groups: PlanGroup[]; excludedProgramFiles: string[]; skippedNames: [string, string][]; thumbnailsLeftOut: number; keptPrivate: string[]; clearRefused: string[];
    /** Outside files whose drive, share or folder can't be reached. */
    unplaced: string[];
    /** Left out because a folder with that name is here. */
    inTheWay: string[];
    libraryIncomplete: string[] };
  summaries: Record<string, string>;
  writeCount: number;
  writeBytes: number;
  displacedCount: number;
  advisories: Advisory[];
  space: SpaceReport;
  estimate: Estimate;
}

export interface ImportResult {
  restorePoint: RestorePointInfo | null;
  backupPackage: string | null;
  written: number;
  displaced: number;
  skippedExisting: number;
  log: string;
  dryRun: boolean;
  summary: string[];
  relink: { updatedFiles: string[]; linksChanged: number; notUpdated: string[] } | null;
  space: SpaceReport | null;
  guard: GuardReport;
}

export interface ReadinessItem { check: string; title: string; status: "attention" | "unknown" | "info" | "ok" | "skipped"; summary: string; detail: string | null; howToChange: string | null }
export interface ReadinessReport { items: ReadinessItem[]; capturedAt: string; bibles: string[] }

export interface ExportProfile { mode: Mode | null; selection: string[]; categories: string[] | null; destination: string | null; alsoZip: boolean; notes: string | null; includeExternal: boolean;
  /** The outside files picked by hand (null: all of them). */
  outsideFiles?: string[] | null;
  includeFonts: boolean }
export interface ImportProfile {
  mode: Mode | null;
  categories: string[];
  includeSetup: boolean;
  includePreferences: boolean;
  defaultPolicy: Policy | null;
  policiesByCategory: Record<string, Policy>;
  extraBackupFolder: string | null;
  includeExternal: boolean;
  externalPlacements: Record<string, Placement>;
  externalFolder: string | null;
}
export interface Profile {
  schemaVersion: number;
  id: string;
  name: string;
  kind: "export" | "import" | "pair";
  createdAt: string;
  createdOn: string;
  export: ExportProfile | null;
  import: ImportProfile | null;
}

export interface DriftRow { title: string; values: string[]; differs: boolean; important: boolean }
export interface FleetView { names: string[]; rows: DriftRow[]; markdown: string }

function invoke<R>(cmd: string, args?: Record<string, unknown>): Promise<R> {
  return T.core.invoke(cmd, args);
}

/** A progress channel that calls `onUpdate` for each report. */
export function channel(onUpdate: (u: ProgressUpdate) => void): unknown {
  const ch = new T.core.Channel();
  ch.onmessage = onUpdate;
  return ch;
}

export const api = {
  appInfo: () => invoke<AppInfo>("app_info"),
  saveSettings: (settings: Settings) => invoke<void>("save_settings", { settings }),
  showAllNotes: () => invoke<void>("show_all_notes"),
  suppress: (id: string) => invoke<void>("suppress_advisory", { id }),
  cancel: () => invoke<void>("cancel_task"),
  reveal: (path: string) => invoke<void>("reveal", { path }),
  scanLive: () => invoke<CatalogItem[]>("scan_live"),
  notOffered: () => invoke<NotOffered[]>("not_offered"),
  children: (key: string, archiveId?: string) => invoke<CatalogItem[]>("children", { key, archiveId: archiveId ?? null }),
  scanExternal: (p: (u: ProgressUpdate) => void) => invoke<ExternalScanResult>("scan_external", { onProgress: channel(p) }),
  scanFonts: (p: (u: ProgressUpdate) => void) => invoke<FontPreview>("scan_fonts", { onProgress: channel(p) }),
  readiness: () => invoke<ReadinessReport>("readiness"),
  destinations: () => invoke<Destination[]>("destinations"),
  destinationInfo: (path: string) => invoke<DestinationInfo>("destination_info", { path }),
  importRooms: () => invoke<[FreeSpace, FreeSpace]>("import_rooms"),
  exportPreflight: (args: ExportArgs) => invoke<ExportPreflight>("export_preflight", { args }),
  exportRun: (args: ExportArgs, p: (u: ProgressUpdate) => void) => invoke<ExportResult>("export_run", { args, onProgress: channel(p) }),
  openArchive: (path: string, p: (u: ProgressUpdate) => void) => invoke<OpenedArchive>("open_archive", { path, onProgress: channel(p) }),
  closeArchive: (archiveId: string) => invoke<void>("close_archive", { archiveId }),
  importPlan: (args: PlanArgs, p: (u: ProgressUpdate) => void) => invoke<PlanView>("import_plan", { args, onProgress: channel(p) }),
  importCost: (archiveId: string, extraBackupFolder: string | null) => invoke<{ space: SpaceReport; estimate: Estimate }>("import_cost", { archiveId, extraBackupFolder }),
  importRun: (args: ImportArgs, p: (u: ProgressUpdate) => void) => invoke<ImportResult>("import_run", { args, onProgress: channel(p) }),
  restoreList: () => invoke<{ info: RestorePointInfo; bytes: number }[]>("restore_list"),
  restoreUndo: (id: string, p: (u: ProgressUpdate) => void, seqs: number[] | null = null) => invoke<RestorePointInfo>("restore_undo", { id, seqs, onProgress: channel(p) }),
  restoreContents: (id: string) => invoke<{ info: RestorePointInfo; changes: ChangeItem[] }>("restore_contents", { id }),
  restoreCheck: (id: string, seqs: number[] | null, p: (u: ProgressUpdate) => void) => invoke<Conflict[]>("restore_check", { id, seqs, onProgress: channel(p) }),
  restoreCopy: (id: string, seqs: number[] | null, folder: string, includeCurrent: boolean, p: (u: ProgressUpdate) => void) =>
    invoke<ExtractResult>("restore_copy", { id, seqs, folder, includeCurrent, onProgress: channel(p) }),
  exportRepairCheck: (pkg: string, p: (u: ProgressUpdate) => void) => invoke<ExportRepairCheck>("export_repair_check", { package: pkg, onProgress: channel(p) }),
  exportRepair: (pkg: string, p: (u: ProgressUpdate) => void) => invoke<ExportRepairResult>("export_repair", { package: pkg, onProgress: channel(p) }),
  exportDiscard: (pkg: string) => invoke<void>("export_discard", { package: pkg }),
  importRepairCheck: (archiveId: string, restoreId: string, p: (u: ProgressUpdate) => void) =>
    invoke<ImportRepairCheck>("import_repair_check", { archiveId, restoreId, onProgress: channel(p) }),
  importRepair: (archiveId: string, restoreId: string, p: (u: ProgressUpdate) => void) =>
    invoke<ImportRepairResult>("import_repair", { archiveId, restoreId, onProgress: channel(p) }),
  disclaimerInfo: () => invoke<DisclaimerText>("disclaimer_info"),
  acceptDisclaimer: () => invoke<DisclaimerText>("accept_disclaimer"),
  quitApp: () => invoke<void>("quit_app"),
  openLicenseOnline: () => invoke<void>("open_license_online"),
  launchAnswer: (id: string, decision: "cancelLaunch" | "openAnyway") => invoke<void>("launch_guard_answer", { id, decision }),
  roughExportEstimate: (docsBytes: number, supportBytes: number, files: number) => invoke<Estimate>("rough_export_estimate", { docsBytes, supportBytes, files }),
  restoreDelete: (id: string) => invoke<void>("restore_delete", { id }),
  profiles: () => invoke<Profile[]>("profiles_list"),
  profileSave: (profile: Profile, backupFolder: string | null) => invoke<string | null>("profile_save", { profile, backupFolder }),
  profileDelete: (profile: Profile) => invoke<void>("profile_delete", { profile }),
  profileImport: (path: string) => invoke<Profile>("profile_import", { path }),
  systems: () => invoke<KnownSystem[]>("systems_list"),
  systemUpdate: (system: KnownSystem) => invoke<void>("system_update", { system }),
  fleetSnapshot: (nickname: string | null, folder: string | null) => invoke<string>("fleet_snapshot", { nickname, folder }),
  fleetCompare: (paths: string[]) => invoke<FleetView>("fleet_compare", { paths }),
  saveText: (path: string, text: string) => invoke<void>("save_text", { path, text }),
  layoutReport: (p: (u: ProgressUpdate) => void) => invoke<string>("layout_report", { onProgress: channel(p) }),
  captureScreenConfig: () => invoke<string | null>("capture_screen_config"),
};

export interface ExportArgs {
  selection: string[];
  destination: string;
  packageName: string | null;
  notes: string | null;
  alsoZip: boolean;
  dryRun: boolean;
  mode: Mode;
  externalReferences: ExternalReference[];
  fontReferences: ExternalReference[];
  purpose: Purpose | null;
}

export interface PlanArgs {
  archiveId: string;
  selection: string[];
  defaultPolicy: Policy;
  policies: Record<string, Policy>;
  includeProgramFiles: boolean;
  includeThumbnails: boolean;
  placements: Record<string, Placement>;
  chosenFolder: string | null;
  extraBackupFolder: string | null;
}

export interface ImportArgs { archiveId: string; extraBackupFolder: string | null; dryRun: boolean; relinkLinks: boolean }

/** App-wide events from the engine. */
export function onEvent<P>(name: string, cb: (payload: P) => void): void {
  void T.event.listen(name, (e: { payload: P }) => cb(e.payload));
}

/** Native pickers (no paths are typed by hand). */
export const pick = {
  folder: async (title: string): Promise<string | null> => (await T.dialog.open({ directory: true, multiple: false, title })) ?? null,
  file: async (title: string, extensions: string[], name = "Files"): Promise<string | null> =>
    (await T.dialog.open({ directory: false, multiple: false, title, filters: [{ name, extensions }] })) ?? null,
  files: async (title: string, extensions: string[], name = "Files"): Promise<string[]> =>
    (await T.dialog.open({ directory: false, multiple: true, title, filters: [{ name, extensions }] })) ?? [],
  save: async (title: string, defaultPath: string, extensions: string[]): Promise<string | null> =>
    (await T.dialog.save({ title, defaultPath, filters: [{ name: "Report", extensions }] })) ?? null,
  ask: async (message: string, title: string, okLabel = "Continue"): Promise<boolean> =>
    T.dialog.ask(message, { title, kind: "warning", okLabel, cancelLabel: "Cancel" }),
};
