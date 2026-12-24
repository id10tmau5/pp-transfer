// =============================================================================
// File        : import.ts
// Project     : Roadie for ProPresenter (https://github.com/id10tmau5/roadie-pp)
// Description : Import flow: open & verify -> about the archive -> choose ->
//               outside files -> existing files -> review (free space,
//               warnings) -> import. Every change goes through a restore
//               point and can be undone from the last screen.
//               Guided asks about the situation instead (guide.ts).
// Author      : Rocky Cooper (id10tmau5)
// Version     : 1.0.0
// Created     : 2026-12-21
// License     : MIT
// =============================================================================

import { api, ImportProfile, ImportResult, Mode, OpenedArchive, Placement, PlanArgs, PlanGroup, PlanView, Policy, pick, CatalogItem, ManifestItem } from "./api.js";
import { advisoryList, bytes, clear, dangerIds, errorBox, errorText, estimateBox, footer, plural, h, hasBlocker, profileNote, profileSaver, ProgressPanel, radioQuestion, redrawInPlace, spaceTable, startAtTop, stepHead, toggle, when } from "./dom.js";
import { beforeChanges, beforeChangesSentence } from "./disclaimer.js";
import { Answers, ask, asksSchedule, asksScreens, importVerdict, isOn, isWhole, noAnswers, Part, partsPage, partTitle, rank, settle, shareQuestion, Verdict } from "./guide.js";
import { repairCard } from "./repairui.js";
import { app, Named, namesTier, tierOf } from "./state.js";
import { SelectionTree } from "./tree.js";
import { coveredBy, footNote, rememberSizes, Room, sizeSummary, startSizes, swapFoot, totals } from "./sizehint.js";

/** Free space where ProPresenter keeps its files on this computer, looked up
 * once for each opened archive. */
let ppRooms: Room[] | null = null;
async function loadRooms(): Promise<void> {
  const rooms = await api.importRooms().catch(() => null);
  if (!rooms) { ppRooms = []; return; }
  const [docs, support] = rooms;
  // On the same drive, both count together.
  ppRooms = docs.driveId === support.driveId
    ? [{ label: "this computer's ProPresenter drive", free: docs.availableBytes, roots: ["docs", "support"] }]
    : [{ label: "the drive with ProPresenter's data folder", free: docs.availableBytes, roots: ["docs"] }, { label: "the drive with ProPresenter's app-support folder", free: support.availableBytes, roots: ["support"] }];
}

const POLICIES: { id: Policy; title: string; detail: string }[] = [
  { id: "replace", title: "Replace changed files", detail: "Files that differ are replaced with the incoming ones. Identical files and files that only exist here stay. Replaced files are kept in the restore point." },
  { id: "keepExisting", title: "Keep this computer's files", detail: "Only files this computer doesn't have are added. Nothing here is changed." },
  { id: "clearAndReplace", title: "Clear out and replace", detail: "The folder ends up exactly like the source's. Files that only exist here are moved into the restore point (not deleted)." },
  { id: "skip", title: "Skip", detail: "Nothing from this item is imported." },
];

/** The library is one database: files from two libraries can't be mixed. */
const LIBRARY_POLICIES: Partial<Record<Policy, string>> = {
  replace: "If this computer already has a library, the whole library is swapped for the incoming one (a library can't be merged). The old one is kept in the restore point.",
  keepExisting: "If this computer already has a library, it stays exactly as it is and the incoming one isn't used (a library can't be merged).",
};

const STEP_NAMES = ["Open", "About", "Choose", "Outside files", "Existing files", "Review", "Import"];
const GUIDED_STEPS = ["Open", "About", "Your situation", "What we'll bring in", "Compare", "Review", "Import"];

function stepNames(): string[] {
  return f.mode === "basic" ? GUIDED_STEPS : STEP_NAMES;
}

interface Flow {
  step: number;
  archive: OpenedArchive | null;
  openError: unknown;
  openCancelled: boolean;
  mode: Mode | null;
  /** Guided. */
  answers: Answers;
  selected: Set<string>;
  everythingAcks: Set<string>;
  placements: Record<string, string>;
  chosenFolder: string | null;
  relink: boolean;
  includeThumbnails: boolean;
  basicPolicy: string | null;
  policies: Record<string, Policy>;
  backup: string | null;
  backupFolder: string | null;
  plan: PlanView | null;
  planError: unknown;
  /** The comparison's progress, while it runs. */
  planning: ProgressPanel | null;
  /** A profile to start from, and its name once it's in use. */
  profile: Named<ImportProfile> | null;
  acks: Set<string>;
  dryRun: boolean;
  screenshot: string | null;
  result: ImportResult | null;
  runError: unknown;
  undone: string | null;
  undoError: unknown;
  /** A profile that was put aside by picking another mode. */
  putAside: string | null;
}

function newFlow(): Flow {
  return {
    step: 0, archive: null, openError: null, openCancelled: false, mode: null, answers: noAnswers(), selected: new Set(),
    everythingAcks: new Set(), placements: {}, chosenFolder: null, relink: false, includeThumbnails: false, basicPolicy: null, policies: {}, backup: null, backupFolder: null,
    plan: null, planError: null, planning: null, profile: null, acks: new Set(), dryRun: false, screenshot: null, result: null, runError: null, undone: null, undoError: null, putAside: null,
  };
}

let f = newFlow();
let showing: () => boolean = () => false;

/** For work that finishes later: true while this same import is on screen. */
function current(): () => boolean {
  const flow = f;
  return () => f === flow && showing();
}

export function renderImport(): void {
  if (f.archive) void api.closeArchive(f.archive.id);
  f = newFlow();
  f.profile = app.importProfile;
  app.importProfile = null; // for this one start only
  showing = app.screen();
  render();
}

function render(): void {
  const view = app.view();
  clear(view);
  view.append(...stepHead("Import a show", stepNames(), f.step));
  if (f.profile && f.step < 6) view.append(profileNote(f.profile.name, dropProfile));
  [stepOpen, stepAbout, stepChoose, stepOutside, stepExisting, stepReview, stepRun][f.step](view);
}

/** Redraws this step in place (does nothing once another screen is open). */
function draw(): void {
  if (showing()) redrawInPlace(app.view(), render);
}

function go(step: number): void {
  if (!showing()) return;
  if (f.step === 3) f.answers.startedOver = false; // said once
  f.step = step;
  render();
  startAtTop(app.view());
  app.enter();
}

function items(): ManifestItem[] {
  return f.archive?.manifest.items ?? [];
}

/** Thumbnail folders inside another item in the archive. */
function nestedThumbs(): CatalogItem[] {
  return f.archive?.nestedThumbnails ?? [];
}

/** The category of an item, or of something inside it. */
function categoryOf(key: string): string {
  if (nestedThumbs().some((t) => key === t.key || coveredBy(key, t.key))) return "thumbnails";
  return items().find((i) => key === i.key || key.startsWith(`${i.key}/`))?.category ?? "other";
}

function sourceName(): string {
  return f.archive?.manifest.source.computerName ?? "the source computer";
}

// MARK: - Open -------------------------------------------------------------------------------------

function stepOpen(view: HTMLElement): void {
  view.append(h("p", { class: "lead" }, "Choose an archive made by Roadie: a .roadie folder, or its .zip copy. It's fully verified before anything else happens."));
  const open = async (path: string | null) => {
    if (!path || app.busy) return; // a double click opens it once
    clear(view);
    view.append(...stepHead("Import a show", STEP_NAMES, 0));
    const panel = new ProgressPanel("Verifying the archive", "Every file's checksum is checked. Nothing on this computer is changed.");
    view.append(panel.el);
    app.busy = true;
    f.openError = null;
    f.openCancelled = false;
    try {
      f.archive = await api.openArchive(path, (u) => panel.update(u));
      startSizes(f.archive.nestedThumbnails);
      ppRooms = null; // fresh free-space figures for each archive
      applyProfile();
      f.step = 1;
    } catch (e) {
      if (errorText(e) === "Cancelled.") f.openCancelled = true;
      else f.openError = e;
    } finally {
      app.busy = false;
      draw();
    }
  };
  if (f.openCancelled) view.append(h("div", { class: "adv info", role: "status" }, "Cancelled. Nothing on this computer was changed."));
  if (f.openError) view.append(errorBox("This archive can't be used", f.openError), h("p", { class: "muted" }, "Damaged, incomplete or changed archives are refused. If it came through a cloud folder, wait until that app says it's up to date and try again."));
  view.append(h("div", { class: "row" },
    h("button", { class: "btn primary", onclick: async () => open(await pick.folder("Choose a .roadie archive folder")) }, "Open a .roadie folder…"),
    h("button", { class: "btn", onclick: async () => open(await pick.file("Choose a Roadie .zip archive", ["zip"], "Roadie archive")) }, "Open a .zip…")));
}

/** Starts over without the profile, keeping the opened archive. */
function dropProfile(): void {
  const { archive } = f;
  f = newFlow();
  f.archive = archive;
  go(archive ? 1 : 0);
}

function applyProfile(): void {
  const p = f.profile?.choices;
  if (!p || !f.archive) return;
  f.mode = "advanced";
  // Setup parts and settings by name; a profile that names none means all.
  const wants = (cat: string) => p.categories.includes(cat)
    || (tierOf(cat) === "setup" && p.includeSetup && !namesTier(p.categories, "setup"))
    || (tierOf(cat) === "preferences" && p.includePreferences && !namesTier(p.categories, "preferences"))
    || (cat === "external" && p.includeExternal);
  for (const i of items()) if (wants(i.category)) f.selected.add(i.key);
  if (p.categories.includes("thumbnails")) for (const t of nestedThumbs()) f.selected.add(t.key);
  if (p.defaultPolicy) f.basicPolicy = p.defaultPolicy;
  for (const i of items()) {
    const pol = p.policiesByCategory[i.category];
    if (pol) f.policies[i.key] = pol;
  }
  const thumbs = p.policiesByCategory["thumbnails"];
  if (thumbs) for (const t of nestedThumbs()) f.policies[t.key] = thumbs;
  for (const g of f.archive.externalGroups) {
    const v = p.externalPlacements[g.key];
    // "The same place" only counts where it's offered here too.
    if (v === "sameLocation" && (g.sameLocationAllowed || g.networkShare)) f.placements[g.key] = "same";
    else if (v === "chosenFolder") f.placements[g.key] = "folder";
    else if (v === "skip") f.placements[g.key] = "skip";
  }
  f.chosenFolder = p.externalFolder;
  if (p.extraBackupFolder) {
    f.backup = "yes";
    f.backupFolder = p.extraBackupFolder;
  }
}

// MARK: - About ------------------------------------------------------------------------------------

function stepAbout(view: HTMLElement): void {
  const a = f.archive!;
  const m = a.manifest;
  view.append(h("div", { class: "card" }, h("div", { class: "kv" },
    h("div", {}, "From"), h("div", {}, `${m.source.computerName} (${m.source.osName} ${m.source.osVersion})`),
    h("div", {}, "Created"), h("div", {}, when(m.createdAt)),
    h("div", {}, "Contents"), h("div", {}, `${plural(m.items.length, "item")}, ${plural(m.totalFiles, "file")}, ${bytes(m.totalBytes)}`),
    m.notes ? h("div", {}, "Notes") : null, m.notes ? h("div", {}, m.notes) : null,
    h("div", {}, "Checksums"), h("div", {}, h("span", { class: "tag ok" }, "all verified")))));
  view.append(h("h2", {}, "Versions"), h("table", {}, h("thead", {}, h("tr", {}, h("th", {}, ""), h("th", {}, "Source"), h("th", {}, "This computer"), h("th", {}, "Difference"))),
    h("tbody", {}, a.versions.map((v) => h("tr", {}, h("td", {}, v.label), h("td", {}, v.sourceText), h("td", {}, v.localText),
      h("td", {}, h("span", { class: `tag ${v.difference === "same" ? "ok" : v.difference === "build" ? "" : "warn"}` }, v.difference)))))));
  if (a.advisories.length) view.append(h("h2", {}, "Good to know"), advisoryList(a.advisories));
  view.append(radioQuestion("How do you want to choose what to import?", null, [
    { id: "basic", title: "Guided (recommended)", detail: "Tell Roadie what this computer is for, and it works out what to bring in. Every question has a safe “Not sure” answer.", safe: true },
    { id: "advanced", title: "Advanced", detail: "Tick exactly what you want, down to single files." },
    { id: "everything", title: "Everything", detail: "All of it in one step, with a warning for each risky kind of item." },
  ], f.mode, (id) => {
    if (f.profile && id !== "advanced") {
      // These don't use a profile's choices, so none of them stay behind.
      const { archive, profile, step } = f;
      f = Object.assign(newFlow(), { archive, step, putAside: profile.name });
    }
    f.mode = id as Mode;
    draw();
  }));
  if (f.putAside) view.append(h("p", { class: "muted small", role: "status" }, `The profile “${f.putAside}” isn't used now, because this mode asks its own questions.`));
  view.append(footer([{ label: "Open another", onClick: () => renderImport() }, { label: "Next", primary: true, disabled: !f.mode, onClick: () => go(2) }]));
}

// MARK: - Choose -----------------------------------------------------------------------------------

function presentCats(): Set<string> {
  return new Set(items().map((i) => i.category));
}

function riskyTiers(): string[] {
  return [...new Set(items().map((i) => tierOf(i.category)).filter((t) => t !== "content"))];
}

/** Preferences only move between computers of the same kind. */
function prefsAllowed(): boolean {
  const from = f.archive?.manifest.source.platform;
  return (app.i.platform === "macos" || app.i.platform === "windows") && from === app.i.platform;
}

/** Is this part ticked in Guided? */
function brings(cat: string): boolean {
  if (cat === "preferences" && !prefsAllowed()) return false;
  return isOn(f.answers, cat, verdictOf(cat));
}

function verdictOf(cat: string): Verdict {
  return importVerdict(cat, tierOf(cat), f.answers, { sameComputer: f.archive!.sameComputer, settingsAllowed: prefsAllowed() });
}

/** Thumbnail previews: a switch in Everything, a part of the list in Guided
 * (Advanced has its own boxes for these). */
function wantsThumbs(): boolean {
  return f.mode === "basic" ? brings("thumbnails") : f.mode === "everything" && f.includeThumbnails;
}

function selection(): string[] {
  if (f.mode === "advanced") return [...f.selected];
  const wanted = (cat: string) => f.mode === "basic" ? brings(cat) : (tierOf(cat) !== "preferences" || prefsAllowed()) && (cat !== "thumbnails" || f.includeThumbnails);
  const keys = items().filter((i) => wanted(i.category)).map((i) => i.key);
  // Thumbnails inside a chosen item come along only when asked for.
  return wantsThumbs() ? [...keys, ...nestedThumbs().map((t) => t.key).filter((t) => keys.some((k) => t.startsWith(`${k}/`)))] : keys;
}

function chosenExternalGroups(): string[] {
  const sel = selection();
  return (f.archive?.externalGroups ?? []).filter((g) => sel.some((k) => k === g.key || k.startsWith(`${g.key}/`))).map((g) => g.key);
}

function canLeaveChooser(): boolean {
  if (f.mode === "basic") {
    const a = f.answers;
    const same = f.archive!.sameComputer;
    if (a.purpose === null || (asksChanges() && a.changes === null) || (a.purpose === "share" && !a.share.size)) return false;
    return (!asksScreens(a, same) || !riskyTiers().includes("setup") || a.screens !== null) && (!asksSchedule(a, same) || !presentCats().has("calendar") || a.schedule !== null);
  }
  if (f.mode === "everything") return riskyTiers().every((t) => f.everythingAcks.has(t));
  return f.selected.size > 0;
}

function nextFromChoose(): void {
  f.plan = null;
  f.planError = null;
  go(f.mode === "basic" || chosenExternalGroups().length ? 3 : 4);
}

function stepChoose(view: HTMLElement): void {
  const src = sourceName();
  rememberSizes([...nestedThumbs(), ...items().map((i) => ({ key: i.key, category: i.category, bytes: i.bytes, fileCount: i.fileCount, isDirectory: true }))]);
  if (!ppRooms) {
    const mine = current();
    void loadRooms().then(() => { if (mine() && f.step === 2 && f.mode !== "basic") swapFoot(app.view(), chooseFooter()); else if (mine() && f.step === 3 && f.mode === "basic") draw(); });
  }
  if (f.mode === "basic") {
    askSituation(view);
    view.append(footer([{ label: "Back", onClick: () => go(1) }, { label: "Next", primary: true, disabled: !canLeaveChooser(), onClick: nextFromChoose }],
      canLeaveChooser() ? "Next: what Roadie suggests bringing in, and why." : "Answer each question to continue. “Not sure” is always fine."));
    return;
  } else if (f.mode === "advanced") {
    view.append(h("p", { class: "lead" }, "Tick what to import. Expand folders to pick individual items. Nothing is ticked to start with."));
    const roots = [...items().map((i) => ({ key: i.key, category: i.category, bytes: i.bytes, fileCount: i.fileCount, isDirectory: i.fileCount > 1 || i.category !== "preferences" })), ...nestedThumbs()];
    const tree = new SelectionTree(roots, f.selected, app.i.categories, (k) => api.children(k, f.archive!.id), () => {
      swapFoot(app.view(), chooseFooter());
    });
    view.append(h("div", { class: "card" }, tree.el));
  } else {
    view.append(h("p", { class: "lead" }, `Everything in the archive: ${items().length} items, ${bytes(totals(selection()).bytes)}.`));
    for (const t of riskyTiers()) {
      const text = t === "setup"
        ? `This replaces this computer's screens, outputs, Looks, stage layouts and audio routing with “${src}”'s. Only right when the hardware matches. A restore point lets you undo it.`
        : prefsAllowed() ? "This replaces this computer's ProPresenter preferences. It keeps its own passwords and identity, and a restore point lets you undo it." : "App preferences only move between computers of the same kind, so they'll be left out.";
      const box = h("div", { class: "adv danger" }, h("div", {}, h("span", { class: "sev" }, "Warning"), h("strong", {}, t === "setup" ? "Screen & output setup is included" : "App preferences are included")), h("p", { class: "detail" }, text));
      box.append(toggle("I understand", f.everythingAcks.has(t), (on) => { if (on) f.everythingAcks.add(t); else f.everythingAcks.delete(t); draw(); }));
      view.append(box);
    }
  }
  if (f.mode === "everything") thumbnailsChoice(view);
  view.append(...chooseFooter());
}

/** Is there anything of the show here that could be kept or replaced? */
function asksChanges(): boolean {
  return f.answers.purpose !== null && f.archive!.showHere;
}

/** Both computers have a ProPresenter 22 library, and the archive's would
 * come in: only one of them can be here. */
function twoLibraries(): boolean {
  return !!f.archive!.libraryHere && !!f.archive!.libraryThere && verdictOf("workspace").take;
}

/** What the archive was made for, as someone said when it was made. */
function madeFor(): string | null {
  const src = sourceName();
  const for_: Record<string, string> = { run: "run the service on another computer", update: "send the latest changes", replace: "move to a new computer", share: "share a few things" };
  const purpose = f.archive!.manifest.purpose ?? "";
  if (purpose === "backup") return `This is a safety copy of “${src}”, not of this computer. To make this computer like “${src}”, choose “Taking over”.`;
  return for_[purpose] ? `On “${src}”, this copy was made to ${for_[purpose]}.` : null;
}

function answered(which: "purpose" | "share" | "screens" | "schedule" | "travel" | "changes"): void {
  settle(f.answers, which, tierOf);
  draw();
}

function askSituation(view: HTMLElement): void {
  const a = f.answers;
  const src = sourceName();
  const { sameComputer, screensHere, screensThere, knownSource } = f.archive!;
  const has = presentCats();
  view.append(h("p", { class: "lead" }, "Describe your situation, and Roadie works out what to bring in. You'll see the list next, and can change it."));
  view.append(ask(a, "purpose", "What are you doing on this computer?", sameComputer ? "This archive was made on this very computer." : madeFor(), [
    ...(sameComputer ? [
      { id: "restore", title: "Putting this computer back the way it was", detail: "Everything in this copy comes back, screens and settings included." },
    ] : [
      { id: "update", title: `Getting the latest changes from “${src}”`, detail: "This computer already runs the show. Its screens, equipment and schedule stay as they are." },
      { id: "run", title: `Running the service from “${src}” here`, detail: "For example a portable rig, a second campus or an event." },
      { id: "replace", title: `Taking over from “${src}”`, detail: "This computer replaces that one." },
      { id: "return", title: `Bringing changes back from “${src}”`, detail: "Songs or slides were changed there, and this is where they belong. This computer's screens, equipment and schedule stay as they are." },
    ]),
    { id: "share", title: "I only need a few things from it" },
    { id: "notSure", title: "Not sure", detail: "Nothing that's already here is replaced.", safe: true },
  ], answered));
  if (a.purpose === "share") view.append(shareQuestion(a, "What do you need?", has, answered));
  if (asksChanges()) view.append(changesQuestion());
  if (asksScreens(a, sameComputer) && riskyTiers().includes("setup")) {
    const seen = screensHere && screensThere ? `Roadie sees ${plural(screensHere, "screen")} connected here now. “${src}” had ${screensThere} when the archive was made.` : "Think of projectors, TVs, stage screens, sound and other equipment.";
    view.append(ask(a, "screens", `Are the screens and equipment here the same as at “${src}”?`, `${seen}${knownSource?.sameSetupAsThis ? " You've marked these computers as wired the same." : ""}`, [
      { id: "same", title: "Yes, the same, connected the same way", detail: "Its screen, stage and sound setup comes in too." },
      { id: "different", title: "No, something is different", detail: "This computer keeps its own setup." },
      { id: "notSure", title: "Not sure", detail: "This computer keeps its own setup. Nothing about its screens changes.", safe: true },
    ], answered));
  }
  if (asksSchedule(a, sameComputer) && has.has("calendar")) {
    view.append(ask(a, "schedule", "Should this computer start things by itself at the same times?", `“${src}” has a schedule, for example for a countdown before the service.`, [
      { id: "yes", title: "Yes, at the same times" },
      { id: "no", title: "No" },
      { id: "notSure", title: "Not sure", detail: "The schedule stays out.", safe: true },
    ], answered));
  }
}

/** "“main”", or "the copy" when it was made on this very computer. */
function theirs(): string {
  return f.archive!.sameComputer ? "the copy" : `“${sourceName()}”`;
}

/** Keep what's here, or not? Says what comes as a set, since a set (and a
 * ProPresenter 22 library) can't be merged. */
function changesQuestion(): HTMLElement {
  const a = f.answers;
  const src = theirs();
  const { libraryHere, libraryThere } = f.archive!;
  const clear = a.purpose === "share" ? [] : [{ id: "match", title: "No, and this computer should match it exactly", detail: "Things that only exist here are moved out of the way too." }];
  const title = "Has anyone made or changed songs, slides or services on this computer that you want to keep?";
  if (twoLibraries()) {
    const facts = (l: typeof libraryHere) => `${bytes(l!.bytes)}${l!.date ? `, last changed ${new Date(l!.date).toLocaleDateString()}` : ""}`;
    const made = `${bytes(libraryThere!.bytes)}${libraryThere!.date ? `, copied ${new Date(libraryThere!.date).toLocaleDateString()}` : ""}`;
    return ask(a, "changes", title, `This computer and ${src} each have a ProPresenter show library. They can't be mixed, so only one can be here. This computer's: ${facts(libraryHere)}. ${cap(src)}'s: ${made}.`, [
      { id: "keep", title: "Yes, keep what's here", detail: `${cap(src)}'s library doesn't come in, so its songs and services won't be here.` },
      { id: "theirs", title: `No, use ${src}'s library`, detail: "It takes the place of this one. Songs and services made only here leave ProPresenter. Undo brings them back." },
      ...clear,
      { id: "notSure", title: "Not sure", detail: `This computer's library stays for now, so ${src}'s songs and services don't come in yet. You can still change that on the Compare step.`, safe: true },
    ], answered);
  }
  return ask(a, "changes", title, "Songs, themes and media are compared one by one. Service orders, lower thirds, messages, timers and one-click actions each come as one set, which is kept or swapped as a whole. Undo brings back whatever was here.", [
    { id: "keep", title: "Yes, keep what's here", detail: "Only what's missing here is added." },
    { id: "theirs", title: `No, ${src} has the right versions`, detail: "Songs, themes and media that only exist here stay. Sets that differ are swapped." },
    ...clear,
    { id: "notSure", title: "Not sure", detail: "Nothing already here is replaced. You'll see what that leaves out before anything changes.", safe: true },
  ], answered);
}

/** With a capital, for the start of a sentence. */
function cap(text: string): string {
  return text.charAt(0).toUpperCase() + text.slice(1);
}

/** "Here's what we'll bring in, and why", and where outside files go. */
function stepBring(view: HTMLElement): void {
  view.append(h("p", { class: "lead" }, "Here's what Roadie suggests, and why. Change anything you like. Nothing on this computer has changed yet."));
  const thumbs = nestedThumbs();
  const cats = new Set([...presentCats(), ...(thumbs.length ? ["thumbnails"] : [])]);
  const parts: Part[] = [...cats].map((cat) => {
    const t = totals([...items().filter((i) => i.category === cat).map((i) => i.key), ...(cat === "thumbnails" ? thumbs.map((x) => x.key) : [])]);
    return { cat, bytes: t.bytes, files: t.files, verdict: verdictOf(cat) };
  });
  // Preview pictures inside a library only come with it.
  const keys = selection();
  const inside = !items().some((i) => i.category === "thumbnails") && !thumbs.some((t) => keys.some((k) => t.key.startsWith(`${k}/`)));
  const locked = (cat: string) => cat === "preferences" && !prefsAllowed() ? verdictOf(cat).why
    : cat === "thumbnails" && inside ? "They're inside the show library, so they only come with it." : null;
  view.append(...partsPage(f.answers, parts, ["We'll bring in", "Staying out"], (p) => brings(p.cat), (cat, on) => { f.answers.byHand.set(cat, on); f.plan = null; draw(); }, locked));
  const groups = chosenExternalGroups();
  // Files with a matching place here go there. Only the rest needs an answer.
  const settled = groups.filter((k) => !f.placements[k] && f.archive!.externalGroups.find((g) => g.key === k)?.sameLocationAllowed);
  if (settled.length) {
    view.append(h("details", {}, h("summary", {}, `Outside files go to the matching place on this computer: ${settled.map(groupTitle).join(", ")}`),
      h("p", { class: "muted small" }, "For example, Downloads goes to this user's Downloads."),
      h("button", { class: "btn", onclick: () => { for (const k of settled) f.placements[k] = "same"; draw(); } }, "Choose other places…")));
  }
  const open = groups.filter((k) => !settled.includes(k));
  if (open.length) view.append(h("h2", {}, "Where should these outside files go?"));
  placementQuestions(view, open);
  const answered = open.every((k) => f.placements[k]) && (!needsFolder() || !!f.chosenFolder);
  const t = totals(selection());
  view.append(sizeSummary(t, app.i.categories, { direction: "import", rooms: ppRooms ?? [], guided: true }), footer([
    { label: "Back", onClick: () => go(2) },
    { label: "Next", primary: true, disabled: !answered || !t.files, onClick: () => { f.plan = null; f.planError = null; go(4); } },
  ], !answered ? "Choose where the outside files go." : t.items && !t.files ? NO_FILES : footNote(t)));
}

/** Thumbnail previews can travel inside the workspace library or on their
 * own; either way they only come in when asked for. */
function thumbnailsChoice(view: HTMLElement): void {
  const thumbs = [...items().filter((i) => i.category === "thumbnails"), ...nestedThumbs()];
  if (!thumbs.length) return;
  view.append(h("div", { class: "question" },
    h("h3", {}, "Thumbnail previews"),
    h("p", { class: "help" }, `The archive has ${bytes(thumbs.reduce((s, t) => s + t.bytes, 0))} of preview images. They're left out unless you want them. ProPresenter can normally make them again; it just takes a little while the first time.`),
    toggle("Bring thumbnail previews too", f.includeThumbnails, (on) => { f.includeThumbnails = on; f.plan = null; draw(); })));
}

const NO_FILES = "There are no files in what you picked.";

function chooseFooter(): [HTMLElement, HTMLElement] {
  const t = totals(selection());
  return [sizeSummary(t, app.i.categories, { direction: "import", rooms: ppRooms ?? [] }), footer([{ label: "Back", onClick: () => go(1) }, { label: "Next", primary: true, disabled: !canLeaveChooser() || !t.files, onClick: nextFromChoose }], canLeaveChooser() && !t.files ? NO_FILES : footNote(t))];
}

// MARK: - Outside files ----------------------------------------------------------------------------

function placementFor(key: string): Placement {
  const g = f.archive!.externalGroups.find((x) => x.key === key);
  const a = f.placements[key];
  if (a === "same") return "sameLocation";
  if (a === "folder") return "chosenFolder";
  if (a === "skip") return "skip";
  return g?.sameLocationAllowed ? "sameLocation" : "chosenFolder"; // "Not sure"
}

function stepOutside(view: HTMLElement): void {
  if (f.mode === "basic") return stepBring(view);
  view.append(h("p", { class: "lead" }, `These files lived outside ProPresenter's folders on “${sourceName()}”. Choose where each group goes on this computer. Folder structure is kept either way.`));
  placementQuestions(view, chosenExternalGroups());
  const answered = chosenExternalGroups().every((k) => f.placements[k]);
  view.append(footer([{ label: "Back", onClick: () => go(2) }, { label: "Next", primary: true, disabled: !answered || (needsFolder() && !f.chosenFolder), onClick: () => { f.plan = null; f.planError = null; go(4); } }]));
}

function needsFolder(): boolean {
  return chosenExternalGroups().some((k) => placementFor(k) === "chosenFolder");
}

function placementQuestions(view: HTMLElement, groups: string[]): void {
  for (const key of groups) {
    const g = f.archive!.externalGroups.find((x) => x.key === key)!;
    view.append(radioQuestion(`${g.title} (${g.files} files, ${bytes(g.bytes)})`, null, [
      ...(g.sameLocationAllowed ? [{ id: "same", title: "The same place", detail: "The matching folder for this computer's user (or the same-named drive)." }] : []),
      ...(!g.sameLocationAllowed && g.networkShare ? [{ id: "same", title: "The same network share", detail: "Roadie contacts the share only if you choose this. It has to be reachable from this computer." }] : []),
      { id: "folder", title: "A folder I choose", detail: "Kept together under the folder below." },
      { id: "skip", title: "Don't bring these" },
      { id: "notSure", title: "Not sure", detail: g.sameLocationAllowed ? "The same place, adjusted for this computer's user." : "Into the folder you choose below.", safe: true },
    ], f.placements[key] ?? null, (id) => { f.placements[key] = id; draw(); }));
  }
  if (needsFolder()) {
    view.append(h("div", { class: "question" }, h("h3", {}, "Folder for outside files"), h("p", { class: "mono" }, f.chosenFolder ?? "None chosen yet"),
      h("button", { class: "btn", onclick: async () => { const p = await pick.folder("Choose where outside files go"); if (p) { f.chosenFolder = p; draw(); } } }, "Choose folder…")));
  }
  if (app.isOn("updateLinks") && chosenExternalGroups().length) {
    view.append(h("div", { class: "question" }, toggle("Update links in ProPresenter files to point at the new places", f.relink, (on) => { f.relink = on; }, true),
      h("p", { class: "help" }, "Each changed file is saved in the restore point first, so Undo puts it back. ProPresenter's workspace database is never edited.")));
  }
}

// MARK: - Existing files ---------------------------------------------------------------------------

function defaultPolicy(): Policy {
  if (f.mode === "basic") {
    // "Not sure" never replaces anything that's here.
    const answers: Record<string, Policy> = { theirs: "replace", match: "clearAndReplace" };
    return (asksChanges() && answers[f.answers.changes ?? ""]) || "keepExisting";
  }
  return f.basicPolicy === "notSure" || !f.basicPolicy ? "replace" : (f.basicPolicy as Policy);
}

/** Guided: "keep our songs and slides" isn't about setup, settings or the
 * schedule. Those only come in when someone said so, and then they count.
 * The library can be decided on its own, on Compare. */
function guidedPolicies(): Record<string, Policy> {
  const out: Record<string, Policy> = {};
  for (const i of items()) {
    if (tierOf(i.category) !== "content" || i.category === "calendar") out[i.key] = "replace";
    if (i.category === "workspace" && f.answers.library) out[i.key] = f.answers.library === "keep" ? "keepExisting" : "replace";
  }
  return out;
}

function planArgs(): PlanArgs {
  const placements: Record<string, Placement> = {};
  for (const k of chosenExternalGroups()) placements[k] = placementFor(k);
  return {
    archiveId: f.archive!.id,
    selection: selection(),
    defaultPolicy: defaultPolicy(),
    policies: f.mode === "basic" ? guidedPolicies() : f.policies,
    includeProgramFiles: false,
    includeThumbnails: wantsThumbs(),
    placements,
    chosenFolder: f.chosenFolder,
    extraBackupFolder: wantsBackup() ? f.backupFolder : null,
  };
}

/** Was an extra backup copy asked for? One rule for the switch, the footer
 * and the import ("Not sure" means yes). */
function backupOn(): boolean {
  return f.backup === "yes" || f.backup === "notSure";
}

function wantsBackup(): boolean {
  return backupOn() && !!f.backupFolder;
}

/** Another backup choice only changes the space and time needed. */
function backupChanged(): void {
  const flow = f;
  const plan = f.plan;
  const mine = current();
  draw();
  if (!plan) return;
  const folder = wantsBackup() ? f.backupFolder : null;
  api.importCost(f.archive!.id, folder).then((c) => {
    if (flow.plan !== plan || folder !== (wantsBackup() ? flow.backupFolder : null)) return;
    Object.assign(plan, c);
    if (mine() && f.step === 5) draw();
  }).catch((e) => { flow.planError = e; if (mine()) draw(); });
}

function linksToUpdate(): boolean {
  return f.relink && app.isOn("updateLinks") && chosenExternalGroups().length > 0;
}

/** What was chosen but can't come in, and why. */
function leftOut(plan: PlanView): HTMLElement[] {
  const note = (title: string, text: string, list: string[], ...extra: HTMLElement[]) => list.length
    ? [h("div", { class: "adv danger" }, h("div", {}, h("span", { class: "sev" }, "Warning"), h("strong", {}, title)), h("p", { class: "detail" }, `${text}: ${list.slice(0, 5).join(", ")}${list.length > 5 ? ` and ${list.length - 5} more` : ""}`), ...extra)] : [];
  return [
    ...note("Some outside files won't be imported", "Roadie can't reach the drive, share or folder they should go to", plan.plan.unplaced,
      h("div", { class: "row" }, h("button", { class: "btn", onclick: () => { for (const k of chosenExternalGroups()) if (plan.plan.unplaced.includes(groupTitle(k))) f.placements[k] = "folder"; go(3); } }, "Choose a folder instead"),
        h("button", { class: "btn", onclick: replan }, "I've connected it, compare again"))),
    ...note("Some files won't be imported", "A folder with the same name is already here, and a file never replaces a folder", plan.plan.inTheWay),
    ...note("The workspace library won't be imported", "Its files only work together, and part of it would be left out", plan.plan.libraryIncomplete),
  ];
}

function groupTitle(key: string): string {
  return f.archive?.externalGroups.find((g) => g.key === key)?.title ?? key;
}

function replan(): void {
  f.plan = null;
  f.planError = null;
  draw();
}

function stepExisting(view: HTMLElement): void {
  if (!f.plan && !f.planError) {
    // Already comparing: another redraw shows the same panel.
    if (f.planning) return view.append(f.planning.el);
    const panel = new ProgressPanel("Comparing with this computer", "Reading only. Nothing is changed.");
    f.planning = panel;
    view.append(panel.el);
    const flow = f;
    api.importPlan(planArgs(), (u) => panel.update(u))
      .then((p) => { flow.plan = p; })
      .catch((e) => { flow.planError = e; })
      .finally(() => { flow.planning = null; if (f === flow) draw(); });
    return;
  }
  if (f.planError) {
    view.append(errorBox("Couldn't compare with this computer", f.planError), footer([{ label: "Back", onClick: () => go(2) }, { label: "Try again", onClick: replan }]));
    return;
  }
  const plan = f.plan!;
  const groups = plan.plan.groups;
  const touching = groups.filter((g) => g.files.some((x) => x.state !== "new") || g.existingOnly.length > 0);
  view.append(h("p", { class: "lead" }, "A restore point is always made first, so every change here can be undone."));
  const missing = leftOut(plan);
  view.append(...missing);
  if (!touching.length) {
    view.append(h("div", { class: "success" }, missing.length ? "The rest doesn't exist on this computer yet, so it will simply be added." : "None of this exists on this computer yet. Everything will simply be added."));
  } else if (f.mode === "basic") {
    view.append(...libraryChoice(groups), h("div", { class: "card" }, h("h3", {}, "What happens here"), outcomeList(groups, plan)));
    const kept = touching.filter((g) => !g.library && g.policy === "keepExisting" && g.files.some((x) => x.state === "changed" || x.state === "blocked"));
    if (kept.length) {
      view.append(h("div", { class: "adv caution" }, h("strong", {}, "Some things stay the way they are here"),
        h("p", { class: "detail" }, `${f.answers.changes === "notSure" ? "You weren't sure, so nothing here is replaced" : "You're keeping this computer's versions"}. ${cap(theirs())}'s versions of these aren't used: ${[...new Set(kept.map((g) => partTitle(categoryOf(g.key))))].join("; ")}. To use them instead, go Back and change that answer.`)));
    }
  } else {
    for (const g of groups) view.append(groupEditor(g, plan.summaries[g.key] ?? "", plan.plan.clearRefused.includes(g.key)));
  }
  if (plan.displacedCount > 0) {
    const what = `the ${plural(plan.displacedCount, "file")} that will be replaced or cleared`;
    const folder = () => [h("p", { class: "mono" }, f.backupFolder ?? "No folder chosen yet"),
      h("button", { class: "btn", onclick: async () => { const p = await pick.folder("Where should the backup copy go?"); if (p) { f.backupFolder = p; backupChanged(); } } }, "Choose folder…")];
    let q: HTMLElement;
    if (f.mode === "basic") {
      // The restore point covers this already, so it's a switch, not a question.
      q = h("div", { class: "question" }, toggle(`Also save a backup copy of ${what}`, backupOn(), (on) => { f.backup = on ? "yes" : null; backupChanged(); }),
        h("p", { class: "help" }, "Optional: the restore point already keeps them on this computer. A second copy can go to a cloud folder or a drive."));
    } else {
      q = radioQuestion(`Also save a backup copy of ${what}?`, "The restore point already keeps them on this computer. An extra copy can go to a cloud folder or a drive as well.", [
        { id: "yes", title: "Yes, also save a backup copy" },
        { id: "no", title: "No, the restore point is enough" },
        { id: "notSure", title: "Not sure", detail: "Save a backup copy.", safe: true },
      ], f.backup, (id) => { f.backup = id; backupChanged(); });
    }
    if (backupOn()) q.append(...folder());
    view.append(q);
  }
  const asked = plan.displacedCount === 0 || f.mode === "basic" || f.backup !== null;
  const backupOk = asked && (plan.displacedCount === 0 || !backupOn() || !!f.backupFolder);
  view.append(footer([
    { label: "Back", onClick: () => go(f.mode === "basic" || chosenExternalGroups().length ? 3 : 2) },
    { label: "Review", primary: true, disabled: !backupOk, onClick: () => { f.acks.clear(); go(5); } },
  ], backupOk ? undefined : !asked ? "Answer the question about a backup copy." : f.mode === "basic" ? "Choose a folder for the backup, or switch it off." : "Choose a folder for the backup, or pick “No”."));
}

/** Guided, when both computers have a library: which one it'll be, with one
 * button to change it. */
function libraryChoice(groups: PlanGroup[]): HTMLElement[] {
  const library = groups.filter((g) => g.library);
  const differs = library.some((g) => g.existingOnly.length || g.files.some((x) => x.state === "changed" || x.state === "blocked"));
  if (!differs || !f.archive!.libraryHere) return [];
  const src = theirs();
  const button = (label: string, to: "theirs" | "keep") => h("div", { class: "row" }, h("button", { class: "btn", onclick: () => { f.answers.library = to; replan(); } }, label));
  if (library.some((g) => g.policy === "keepExisting")) {
    const why = f.answers.changes === "notSure" && !f.answers.library ? "You weren't sure, so this computer's library stays." : "You're keeping this computer's library.";
    return [h("div", { class: "adv caution library-choice" }, h("strong", {}, `${cap(src)}'s songs and services won't come in`),
      h("p", { class: "detail" }, `${why} Only one library can be here.`), button(`Use ${src}'s library instead`, "theirs"))];
  }
  return [h("div", { class: "adv info library-choice" }, h("strong", {}, `${cap(src)}'s library takes the place of this one`),
    h("p", { class: "detail" }, "Songs and services made only here leave ProPresenter. Undo brings them back."), button("Keep this computer's library instead", "keep"))];
}

/** What happens to each part, in plain words: one line per part. */
function outcomeList(groups: PlanGroup[], plan: PlanView): HTMLElement {
  const src = theirs();
  const byPart = new Map<string, PlanGroup[]>();
  for (const g of groups) byPart.set(categoryOf(g.key), [...(byPart.get(categoryOf(g.key)) ?? []), g]);
  const lines = [...byPart].sort(([a], [b]) => rank(a) - rank(b)).flatMap(([cat, list]) => {
    const n = { added: 0, replaced: 0, kept: 0, cleared: 0, onlyHere: 0, same: 0 };
    for (const g of list.filter((x) => x.policy !== "skip")) {
      const keep = g.policy === "keepExisting";
      const clears = g.policy === "clearAndReplace" && !plan.plan.clearRefused.includes(g.key);
      const some = (state: string) => g.files.filter((x) => x.state === state).length;
      // Two libraries are never mixed: a kept one takes in nothing.
      const whole = g.library && g.destinationExists && keep;
      n.added += whole ? 0 : some("new");
      n[keep ? "kept" : "replaced"] += some("changed");
      n[clears || (g.library && !keep) ? "cleared" : "onlyHere"] += g.existingOnly.length;
      n.same += some("identical");
    }
    if (list.some((g) => g.library && g.destinationExists) && (n.replaced || n.kept || n.cleared || n.onlyHere)) {
      const keeps = list.some((g) => g.policy === "keepExisting");
      return [[cat, keeps ? `this computer's library stays, so ${src}'s doesn't come in.` : `${src}'s library takes the place of this computer's. Undo brings it back.`]];
    }
    if (isWhole(cat) && n.replaced) return [[cat, `${src}'s set takes the place of this computer's. Any made only here leave ProPresenter. Undo brings them back.`]];
    if (isWhole(cat) && n.kept) return [[cat, `this computer's set stays, so ${src}'s don't come in.`]];
    const say = [
      n.added && `${n.added} added`, n.replaced && `${n.replaced} replaced`, n.kept && `${n.kept} different here (kept)`,
      n.cleared && `${n.cleared} only here (moved out of the way)`, n.onlyHere && `${n.onlyHere} only here (kept)`, n.same && `${n.same} already the same`,
    ].filter(Boolean);
    return say.length ? [[cat, `${say.join(", ")}.`]] : [];
  });
  return h("ul", {}, lines.map(([cat, text]) => h("li", {}, h("strong", {}, partTitle(cat)), `: ${text}`)));
}

/** The engine's own line for each item, with its folder names. */
function exactPlan(plan: PlanView): HTMLElement {
  return h("ul", {}, plan.plan.groups.map((g) => h("li", {}, h("span", { class: "mono" }, g.key), ` · ${plan.summaries[g.key] ?? ""}`)));
}

/** Guided says it in plain words, with the folder names a click away. */
function planLines(plan: PlanView): HTMLElement[] {
  return f.mode === "basic" ? [outcomeList(plan.plan.groups, plan), h("details", {}, h("summary", {}, "Show folder names"), exactPlan(plan))] : [exactPlan(plan)];
}

function groupEditor(g: PlanGroup, summary: string, refused: boolean): HTMLElement {
  const box = h("div", { class: "question" }, h("h3", {}, g.key));
  const sel = h("select", { "aria-label": `Existing files in ${g.key}` }, POLICIES.filter((p) => p.id !== "clearAndReplace" || g.key.split("/")[0] !== "external").map((p) => h("option", { value: p.id }, p.title)));
  sel.value = g.policy;
  sel.addEventListener("change", () => { f.policies[g.key] = sel.value as Policy; replan(); });
  box.append(h("div", { class: "row" }, h("span", {}, "Existing files: "), sel),
    h("p", { class: "help" }, (g.library ? LIBRARY_POLICIES[g.policy] : null) ?? POLICIES.find((p) => p.id === g.policy)?.detail ?? ""), h("p", {}, summary),
    refused ? h("p", { class: "size-warn" }, "This can't be cleared: nothing from the archive would take its place, so this computer's files stay.") : "");
  const list = (title: string, names: string[]) => names.length ? h("details", {}, h("summary", {}, `${title} (${names.length})`), h("ul", {}, names.slice(0, 300).map((n) => h("li", { class: "mono small" }, n)), names.length > 300 ? h("li", { class: "muted" }, `…and ${names.length - 300} more`) : null)) : null;
  box.append(h("div", {},
    list("Different here (would be replaced)", g.files.filter((x) => x.state === "changed" || x.state === "blocked").map((x) => x.payloadPath)),
    list("Identical (left alone)", g.files.filter((x) => x.state === "identical").map((x) => x.payloadPath)),
    list("Only on this computer", g.existingOnly),
    list("New", g.files.filter((x) => x.state === "new").map((x) => x.payloadPath))));
  return box;
}

// MARK: - Review -----------------------------------------------------------------------------------

function stepReview(view: HTMLElement): void {
  const plan = f.plan!;
  view.append(h("div", { class: "card" }, h("div", { class: "kv" },
    h("div", {}, "From"), h("div", {}, sourceName()),
    h("div", {}, "Will write"), h("div", {}, `${plural(plan.writeCount, "file")}, ${bytes(plan.writeBytes)}`),
    h("div", {}, "Kept in restore point"), h("div", {}, `${plural(plan.displacedCount, "existing file or folder", "existing files or folders")}`),
    h("div", {}, "Extra backup"), h("div", {}, wantsBackup() ? f.backupFolder! : "No"),
    h("div", {}, "Update links"), h("div", {}, linksToUpdate() ? "Yes (experimental)" : "No"))));
  view.append(h("h2", {}, "Plan"), ...planLines(plan));
  view.append(estimateBox(plan.estimate));
  view.append(h("h2", {}, "Free space"), spaceTable(plan.space));
  if (plan.advisories.length) view.append(h("h2", {}, "Before you continue"), advisoryList(plan.advisories, f.acks, () => draw()));

  const setupChosen = selection().some((k) => tierOf(items().find((i) => i.key === k || k.startsWith(`${i.key}/`))?.category ?? "") === "setup");
  if (setupChosen && app.isOn("screenConfigCapture")) {
    view.append(h("div", { class: "question" }, h("h3", {}, "Screenshot Screen Configuration first", h("span", { class: "exp" }, "experimental")),
      h("p", { class: "help" }, "Open ProPresenter's Screen Configuration window, then take a screenshot so you have a record of this computer's current setup."),
      f.screenshot ? h("p", { class: "mono" }, f.screenshot) : null,
      h("button", { class: "btn", onclick: async () => { try { f.screenshot = await api.captureScreenConfig(); draw(); } catch (e) { view.append(errorBox("Screenshot", e)); } } }, "Take screenshot…")));
  }
  view.append(h("div", { class: "question" }, toggle("Dry run: check and plan everything, but change nothing", f.dryRun, (on) => { f.dryRun = on; draw(); })));
  saveProfileBox(view);
  const blocked = hasBlocker(plan.advisories) && !f.dryRun;
  const unacked = dangerIds(plan.advisories).some((id) => !f.acks.has(id)) && !f.dryRun;
  const nothing = !plan.writeCount && !plan.displacedCount && !f.dryRun && !linksToUpdate();
  if (!f.dryRun) view.append(beforeChanges());
  view.append(footer([
    { label: "Back", onClick: () => go(4) },
    { label: f.dryRun ? "Run dry run" : "Import", primary: true, disabled: blocked || unacked || nothing, onClick: async () => {
      if (!f.dryRun) {
        const mine = current();
        const ok = await app.confirm(`Import ${plural(plan.writeCount, "file")} from “${sourceName()}”? A restore point is made first, so you can undo it.${beforeChangesSentence()}`, "Import", "Import");
        if (!ok || !mine() || f.step !== 5) return;
      }
      go(6);
    } },
  ], blocked ? "Fix the items marked “Can't continue” first." : unacked ? "Tick “I understand” on each warning." : nothing ? "There's nothing to import: with these choices, everything stays as it is." : "ProPresenter must be closed while importing."));
}

/** Most careful first. */
const CAREFUL: Policy[] = ["keepExisting", "replace", "clearAndReplace", "skip"];

function saveProfileBox(view: HTMLElement): void {
  view.append(profileSaver("Saved by category, so it works with future archives too.", async (name) => {
    const sel = selection();
    const cats = new Set(items().filter((i) => sel.some((k) => k === i.key || k.startsWith(`${i.key}/`))).map((i) => i.category));
    const isThumbs = (k: string) => nestedThumbs().some((t) => k === t.key || coveredBy(k, t.key));
    if (nestedThumbs().some((t) => sel.some((k) => k === t.key || coveredBy(t.key, k)))) cats.add("thumbnails");
    // One answer per category. If its parts have different ones, the most
    // careful counts ("skip" only when all of it is skipped).
    const sent = planArgs();
    const byCat: Record<string, Policy> = {};
    for (const { key } of f.plan?.plan.groups ?? []) {
      const cat = isThumbs(key) ? "thumbnails" : items().find((i) => key === i.key || key.startsWith(`${i.key}/`))?.category;
      if (!cat) continue;
      const now = sent.policies[key] ?? sent.defaultPolicy;
      const before = byCat[cat];
      byCat[cat] = before && CAREFUL.indexOf(before) < CAREFUL.indexOf(now) ? before : now;
    }
    const backup = await pick.folder("Optionally also save a copy (Cancel to skip)");
    await api.profileSave({ schemaVersion: 1, id: "", name, kind: "import", createdAt: "", createdOn: "", export: null,
      import: { mode: f.mode, categories: [...cats], includeSetup: [...cats].some((c) => tierOf(c) === "setup"), includePreferences: [...cats].some((c) => tierOf(c) === "preferences"),
        defaultPolicy: defaultPolicy(), policiesByCategory: byCat, extraBackupFolder: wantsBackup() ? f.backupFolder : null, includeExternal: cats.has("external"), externalPlacements: sent.placements, externalFolder: f.chosenFolder } }, backup);
  }));
}

// MARK: - Run --------------------------------------------------------------------------------------

function stepRun(view: HTMLElement): void {
  if (f.result) return done(view, f.result);
  if (f.runError) {
    view.append(errorBox("The import didn't finish", f.runError), h("p", {}, "The log has the details. If the message says anything still needs undoing, open Restore points."));
    view.append(footer([{ label: "Restore points", onClick: () => { void app.refresh().then(() => app.go("restore")); } }, { label: "Back to review", onClick: () => { f.runError = null; go(5); } }]));
    return;
  }
  const panel = new ProgressPanel(f.dryRun ? "Dry run" : "Importing", "A restore point is saved first. If anything goes wrong, every change is rolled back automatically.")
    .withOutline(f.plan?.plan.groups.map((g) => ({ ...g.item, note: f.plan?.summaries[g.key] })) ?? [], f.plan?.estimate.steps ?? []);
  view.append(panel.el);
  app.busy = true;
  api.importRun({ archiveId: f.archive!.id, extraBackupFolder: wantsBackup() ? f.backupFolder : null, dryRun: f.dryRun, relinkLinks: linksToUpdate() }, (u) => panel.update(u))
    .then((r) => { f.result = r; })
    .catch((e) => { f.runError = e; })
    .finally(() => { app.busy = false; draw(); });
}

function done(view: HTMLElement, r: ImportResult): void {
  if (r.dryRun) {
    view.append(h("div", { class: "success" }, h("strong", {}, "Dry run complete. Nothing was changed."), h("ul", {}, r.summary.map((s) => h("li", {}, s)))));
    view.append(footer([{ label: "Back to review", onClick: () => { f.result = null; f.dryRun = false; go(5); } }, { label: "Done", primary: true, onClick: () => app.go("home") }]));
    return;
  }
  const rp = r.restorePoint;
  view.append(h("div", { class: "success" }, h("strong", {}, `Imported ${plural(r.written, "file")} and verified ${r.written === 1 ? "it" : "them"}.`),
    h("p", {}, `${plural(r.displaced, "original")} kept in restore point ${rp?.id ?? ""}.`), f.mode === "basic" && f.plan ? outcomeList(f.plan.plan.groups, f.plan) : null,
    f.mode === "basic" ? h("details", {}, h("summary", {}, "Show folder names"), h("ul", {}, r.summary.map((s) => h("li", {}, s)))) : h("ul", {}, r.summary.map((s) => h("li", {}, s)))));
  if (r.guard.openedAnyway) {
    view.append(h("div", { class: "adv danger" }, h("div", {}, h("span", { class: "sev" }, "Warning"), h("strong", {}, "ProPresenter was open during the import")),
      h("p", { class: "detail" }, "Everything Roadie wrote was checked afterwards, but quit ProPresenter without saving anything, reopen it, and check the shows you imported. If something looks wrong, use Undo or Choose items on the restore point.")));
  } else if (r.guard.launchesCancelled) {
    view.append(h("p", { class: "muted small" }, `ProPresenter was opened ${plural(r.guard.launchesCancelled, "time")} during the import and closed again before it could change anything.`));
  }
  if (r.relink) {
    view.append(h("div", { class: "card" }, h("h3", {}, "Link updates ", h("span", { class: "exp" }, "experimental")),
      h("p", {}, `${plural(r.relink.linksChanged, "link")} updated in ${plural(r.relink.updatedFiles.length, "file")}.`),
      r.relink.notUpdated.length ? h("details", {}, h("summary", {}, `${r.relink.notUpdated.length} file(s) left as they are`), h("ul", {}, r.relink.notUpdated.map((n) => h("li", { class: "mono small" }, n)))) : null));
  }
  if (app.i.settings.rehearsalReminder) {
    view.append(h("div", { class: "adv info" }, h("div", {}, h("span", { class: "sev" }, "Reminder"), h("strong", {}, "Rehearse before it counts")),
      h("p", { class: "detail" }, "Open ProPresenter, click through the service, and check screens, audio, fonts and media before the service.")));
  }
  if (r.guard.openedAnyway && rp && f.archive && !f.undone) {
    const archiveId = f.archive.id;
    view.append(repairCard({
      kind: "import",
      check: async (p) => {
        const c = await api.importRepairCheck(archiveId, rp.id, p);
        const ok = c.items.filter((i) => i.repairable);
        return {
          affected: ok.map((i) => ({ label: i.displayPath, note: i.problem === "removedSinceImport" ? "deleted" : "changed" })),
          cannotRepair: c.items.filter((i) => !i.repairable).map((i) => i.displayPath),
          checkedFiles: c.checked, redoBytes: ok.reduce((s, i) => s + i.size, 0), suggestion: c.suggestion,
          repairEstimate: c.repairEstimate, fullEstimate: f.plan?.estimate ?? null,
          fullNote: "The import is undone first from its restore point. Then you go back to the comparison and review with all the same choices. The archive is already verified, so that step is skipped.",
        };
      },
      repair: async (p) => {
        const x = await api.importRepair(archiveId, rp.id, p);
        return `Put back ${plural(x.repaired, "file")} from the archive; all ${plural(x.verified, "imported file")} verified. The repair has its own restore point (${x.restorePoint.id}), so it can be undone too.`;
      },
      fullRetry: async () => {
        if (!(await app.confirm(`Undo this import, then go back to compare and review it again with the same choices?${beforeChangesSentence()}`, "Redo the whole import", "Undo and redo"))) return;
        const panel = new ProgressPanel("Undoing", "Putting the originals back before redoing the import.", false);
        app.view().append(panel.el);
        app.busy = true;
        f.undoError = null;
        try {
          await api.restoreUndo(rp.id, (u) => panel.update(u));
          f.result = null; f.plan = null; f.acks = new Set();
          app.busy = false;
          go(4);
        } catch (e) {
          f.undoError = e;
          app.busy = false;
          draw();
        }
      },
    }));
  }
  if (f.undoError) view.append(errorBox("Undo didn't finish", f.undoError));
  if (f.undone) view.append(h("div", { class: "success" }, `Undone. That undo is restore point ${f.undone} (undo it to redo).`));
  view.append(h("div", { class: "row" },
    rp && !f.undone ? h("button", { class: "btn danger", onclick: async () => {
      if (!(await app.confirm(`Undo this import and put everything back as it was?${beforeChangesSentence()}`, "Undo import", "Undo"))) return;
      const panel = new ProgressPanel("Undoing", "Putting the originals back.", false);
      view.append(panel.el);
      app.busy = true;
      f.undoError = null;
      try { f.undone = (await api.restoreUndo(rp.id, (u) => panel.update(u))).id; } catch (e) { f.undoError = e; } finally { app.busy = false; draw(); }
    } }, "Undo this import") : null,
    h("button", { class: "btn", onclick: () => api.reveal(r.log) }, "Show the log"),
    r.backupPackage ? h("button", { class: "btn", onclick: () => api.reveal(r.backupPackage!) }, "Show the backup copy") : null));
  view.append(footer([{ label: "Done", primary: true, onClick: () => {
    if (app.busy) return; // a check still needs the archive
    if (f.archive) void api.closeArchive(f.archive.id);
    void app.go("home");
  } }]));
}
