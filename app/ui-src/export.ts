// =============================================================================
// File        : export.ts
// Project     : Roadie for ProPresenter (https://github.com/id10tmau5/roadie-pp)
// Description : Export flow: mode -> choose -> outside files -> destination
//               -> review (free space, warnings) -> run. Guided asks about
//               the situation instead (guide.ts) and shows what it'll take.
//               No answer is picked for anyone.
// Author      : Rocky Cooper (id10tmau5)
// Version     : 1.0.0
// Created     : 2026-12-21
// License     : MIT
// =============================================================================

import { api, CatalogItem, Destination, DestinationInfo, Estimate, ExportArgs, ExportPreflight, ExportResult, ExternalReference, ExternalScanResult, FontPreview, Mode, pick } from "./api.js";
import { advisoryList, bytes, estimateBox, plural, clear, dangerIds, errorBox, footer, h, hasBlocker, profileNote, profileSaver, ProgressPanel, radioQuestion, redrawInPlace, spaceTable, startAtTop, steps, toggle } from "./dom.js";
import { Answers, ask, asksSchedule, asksScreens, exportVerdict, isOn, noAnswers, Part, partsPage, shareQuestion } from "./guide.js";
import { repairCard } from "./repairui.js";
import { app } from "./state.js";
import { SelectionTree } from "./tree.js";
import { above, fits, footNote, learnSizes, Outside, rememberSizes, sizeSummary, startSizes, swapFoot, totals } from "./sizehint.js";

const STEP_NAMES = ["How", "Choose", "Outside files", "Destination", "Review", "Export"];
const GUIDED_STEPS = ["How", "Your situation", "What we'll take", "Destination", "Review", "Export"];

function stepNames(): string[] {
  return f.mode === "basic" ? GUIDED_STEPS : STEP_NAMES;
}

interface Flow {
  step: number;
  mode: Mode | null;
  catalog: CatalogItem[];
  // guided
  answers: Answers;
  /** Outside files unticked on the "What we'll take" page. */
  outsideOff: Set<string>;
  playlistScope: string | null;
  playlists: Set<string>;
  playlistOptions: CatalogItem[] | null;
  // advanced
  selected: Set<string>;
  /** Saved choices (from a profile) that don't exist here any more. */
  gone: string[];
  everythingAcks: Set<string>;
  // outside files
  scan: ExternalScanResult | null;
  scanError: string | null;
  includeThumbnails: boolean;
  notOffered: string[] | null;
  externalPicked: Set<string>;
  /** Outside files to tick once they're found (from a profile): all, or these. */
  pickOutside: "all" | string[] | null;
  /** The scan's progress, while it runs. */
  scanning: ProgressPanel | null;
  profile: string | null;
  fonts: FontPreview | null;
  includeFonts: boolean;
  // destination
  destinations: Destination[];
  destination: string | null;
  destInfo: DestinationInfo | null;
  name: string;
  notes: string;
  zip: boolean;
  dryRun: boolean;
  // review
  preflight: ExportPreflight | null;
  acks: Set<string>;
  // result
  result: ExportResult | null;
  error: unknown;
  rough: Estimate | null;
  /** A full retry replaces this archive once the new one is verified. */
  replacePackage: string | null;
  replaced: string | null;
}

function newFlow(): Flow {
  return {
    step: 0, mode: null, catalog: [], answers: noAnswers(), outsideOff: new Set(), playlistScope: null, playlists: new Set(),
    playlistOptions: null, selected: new Set(), gone: [], everythingAcks: new Set(), scan: null, scanError: null,
    includeThumbnails: false,
    notOffered: null, externalPicked: new Set(), pickOutside: null, scanning: null, profile: null, fonts: null, includeFonts: false, destinations: [], destination: null, destInfo: null,
    name: "", notes: "", zip: false, dryRun: false, preflight: null, acks: new Set(),
    result: null, error: null, rough: null, replacePackage: null, replaced: null,
  };
}

let f = newFlow();
let started = Date.now();
let showing: () => boolean = () => false;

/** For work that finishes later: true while this same export is on screen. */
function current(): () => boolean {
  const flow = f;
  return () => f === flow && showing();
}

export async function renderExport(view: HTMLElement): Promise<void> {
  f = newFlow();
  const profile = app.exportProfile;
  app.exportProfile = null; // for this one start only
  showing = app.screen();
  startSizes();
  const mine = current();
  view.append(h("p", { class: "muted" }, "Looking at this computer's ProPresenter folders…"));
  try {
    const found = await api.scanLive();
    if (!mine()) return;
    f.catalog = rememberSizes(found);
  } catch (e) {
    if (!mine()) return;
    view.append(errorBox("Couldn't read ProPresenter's folders", e));
    return;
  }
  if (profile) {
    const p = profile.choices;
    f.profile = profile.name;
    // Guided answers aren't saved, only what they chose: that opens as
    // Advanced, with those items ticked.
    f.mode = p.mode === "everything" ? "everything" : "advanced";
    if (p.categories) f.catalog.filter((i) => p.categories!.includes(i.category)).forEach((i) => f.selected.add(i.key));
    else p.selection.forEach((k) => f.selected.add(k));
    f.zip = p.alsoZip;
    f.notes = p.notes ?? "";
    f.destination = p.destination;
    f.pickOutside = p.includeExternal ? p.outsideFiles ?? "all" : null;
    f.includeThumbnails = f.catalog.some((i) => i.category === "thumbnails" && f.selected.has(i.key));
    try {
      f.gone = await learnSizes([...f.selected], (k) => api.children(k));
    } catch { /* the size stays unknown; Review counts exactly */ }
    if (!mine()) return;
    for (const k of f.gone) f.selected.delete(k);
    f.step = f.mode === "advanced" && !f.selected.size ? 1 : 2;
  }
  draw();
}

function render(): void {
  const view = app.view();
  clear(view);
  view.append(h("h1", {}, "Export a show"), steps(stepNames(), f.step));
  if (f.profile && f.step < 5) view.append(profileNote(f.profile, () => void app.go("export")));
  if (f.gone.length && (f.step === 1 || f.step === 2)) {
    view.append(h("div", { class: "adv caution" }, h("strong", {}, `${plural(f.gone.length, "saved choice")} no longer here or no longer used`),
      h("p", { class: "detail" }, `Left out: ${f.gone.slice(0, 5).join(", ")}${f.gone.length > 5 ? ` and ${f.gone.length - 5} more` : ""}. Everything else in the profile is chosen.`)));
  }
  [stepMode, stepChoose, stepOutside, stepDestination, stepReview, stepRun][f.step](view);
}

/** Redraws this step in place (does nothing once another screen is open). */
function draw(): void {
  if (showing()) redrawInPlace(app.view(), render);
}

function go(step: number): void {
  if (!showing()) return;
  f.step = step;
  render();
  startAtTop(app.view());
  app.enter();
}

// MARK: - Step 1: mode --------------------------------------------------------------------------

/** Minutes people usually spend making choices in each mode. */
function choiceTime(): [number, number] {
  return f.mode === "advanced" ? [5, 15] : f.mode === "everything" ? [1, 2] : [2, 4];
}

function stepMode(view: HTMLElement): void {
  view.append(h("p", { class: "lead" }, "Pick how you'd like to choose what goes along."));
  view.append(radioQuestion("How do you want to choose what to export?", null, [
    { id: "basic", title: "Guided (recommended)", detail: "Tell Roadie what you're trying to do, and it works out what to take. Every question has a safe “Not sure” answer.", safe: true },
    { id: "advanced", title: "Advanced", detail: "See everything that exists and tick exactly what you want, down to single files." },
    { id: "everything", title: "Everything", detail: "Select it all in one step, with a warning for each kind of risky item." },
  ], f.mode, (id) => {
    f.mode = id as Mode;
    draw();
  }));
  if (!f.catalog.length) view.append(h("div", { class: "error" }, "No ProPresenter content was found in the expected folders. Check the folders in Settings."));
  if (f.catalog.length) {
    const counted = f.catalog.filter((i) => i.category !== "thumbnails");
    const total = counted.reduce((s, i) => s + i.bytes, 0);
    const files = counted.reduce((s, i) => s + i.fileCount, 0);
    const support = counted.filter((i) => i.key.startsWith("support/")).reduce((s, i) => s + i.bytes, 0);
    if (!f.rough) {
      const mine = current();
      api.roughExportEstimate(total - support, support, files).then((e) => { if (mine()) { f.rough = e; if (f.step === 0) draw(); } }).catch(() => undefined);
    } else {
      view.append(estimateBox(f.rough, choiceTime(), `Rough guide: everything (${bytes(total)}) to a typical USB drive`),
        h("p", { class: "muted small" }, "You'll get a precise estimate for your choices and destination on the Review step."));
    }
  }
  view.append(footer([{ label: "Next", primary: true, disabled: !f.mode || !f.catalog.length, onClick: () => go(1) }]));
}

// MARK: - Step 2: choose ------------------------------------------------------------------------

function tierOf(cat: string): string {
  return app.i.categories.find((c) => c.id === cat)?.tier ?? "content";
}

function present(cat: string): boolean {
  return f.catalog.some((i) => i.category === cat);
}

/** Is this part ticked in Guided? */
function takes(cat: string): boolean {
  return isOn(f.answers, cat, exportVerdict(cat, tierOf(cat), f.answers));
}

/** Playlists can be picked one by one when someone shares a service. */
function picksPlaylists(): boolean {
  return f.answers.purpose === "share" && f.answers.share.has("service") && present("playlists");
}

function guidedKeys(): string[] {
  const keys = f.catalog.filter((i) => takes(i.category)).flatMap((i) =>
    i.category === "playlists" && picksPlaylists() && f.playlistScope === "some" ? [...f.playlists] : [i.key]);
  return [...new Set(keys)];
}

/** Thumbnail previews: only when asked for. */
function thumbnailKeys(): string[] {
  return f.includeThumbnails ? f.catalog.filter((i) => i.category === "thumbnails").map((i) => i.key) : [];
}

/** A switch for thumbnail previews, shown when there are any. */
function thumbnailsChoice(view: HTMLElement): void {
  const thumbs = f.catalog.filter((i) => i.category === "thumbnails");
  if (!thumbs.length) return;
  const size = thumbs.reduce((s, i) => s + i.bytes, 0);
  view.append(h("div", { class: "question" },
    h("h3", {}, "Thumbnail previews"),
    h("p", { class: "help" }, `${bytes(size)} of preview images ProPresenter made from your slides and media. They're left out unless you want them. ProPresenter can normally make them again on the other computer; it just takes a little while the first time.`),
    toggle("Bring thumbnail previews too", f.includeThumbnails, (on) => { f.includeThumbnails = on; draw(); })));
}

/** What Roadie deliberately leaves out on this computer, and why. Fills in
 * on its own, so a tree someone already opened stays open. */
function notOfferedNote(view: HTMLElement): void {
  const box = h("div", {});
  view.append(box);
  const fill = (notes: string[]) => {
    if (notes.length) box.replaceChildren(h("details", { class: "card muted" }, h("summary", {}, "Not offered on purpose"), h("ul", {}, notes.map((n) => h("li", { class: "small" }, n)))));
  };
  if (f.notOffered) return fill(f.notOffered);
  const flow = f;
  api.notOffered().then((n) => { flow.notOffered = n; fill(n); }).catch(() => undefined);
}

function selection(): string[] {
  if (f.mode === "basic") return guidedKeys();
  if (f.mode === "everything") return [...f.catalog.filter((i) => i.category !== "thumbnails").map((i) => i.key), ...thumbnailKeys()];
  return [...f.selected];
}

function riskyTiers(): string[] {
  return [...new Set(f.catalog.map((i) => tierOf(i.category)).filter((t) => t !== "content"))];
}

function canLeaveChooser(): boolean {
  if (f.mode === "basic") {
    const a = f.answers;
    if (a.purpose === null || a.travel === null) return false;
    if (a.purpose === "share" && !a.share.size) return false;
    if (picksPlaylists() && (f.playlistScope === null || (f.playlistScope === "some" && !f.playlists.size))) return false;
    return (!asksScreens(a) || !riskyTiers().includes("setup") || a.screens !== null) && (!asksSchedule(a) || !present("calendar") || a.schedule !== null);
  }
  if (f.mode === "everything") return riskyTiers().every((t) => f.everythingAcks.has(t));
  return f.selected.size > 0;
}

function stepChoose(view: HTMLElement): void {
  if (f.mode === "basic") {
    askSituation(view);
    view.append(footer([
      { label: "Back", onClick: () => go(0) },
      { label: "Next", primary: true, disabled: !canLeaveChooser(), onClick: () => go(2) },
    ], canLeaveChooser() ? "Next: what Roadie suggests taking, and why." : "Answer each question to continue. “Not sure” is always fine."));
    return;
  }
  if (f.mode === "advanced") chooseAdvanced(view);
  else {
    chooseEverything(view);
    thumbnailsChoice(view);
  }
  notOfferedNote(view);
  view.append(...chooseFooter());
}

/** Running total, space heads-up and save-space tips above the buttons. */
function chooseFooter(): [HTMLElement, HTMLElement] {
  const rooms = f.destInfo?.availableBytes != null ? [{ label: "the chosen destination", free: f.destInfo.availableBytes }] : [];
  const t = totals(selection(), outsideTotals());
  return [sizeSummary(t, app.i.categories, { direction: "export", rooms, zip: f.zip }), footer([
    { label: "Back", onClick: () => go(0) },
    { label: "Next", primary: true, disabled: !canLeaveChooser(), onClick: () => go(2) },
  ], footNote(t))];
}

/** Which folder f.destInfo describes (the engine may tidy the path it returns). */
let destInfoFor: string | null = null;

/** The outside files that will come along. */
function outsideTotals(): Outside {
  const refs = externalRefs().filter((r) => r.included);
  return { files: refs.reduce((s, r) => s + Math.max(1, r.fileCount), 0), bytes: refs.reduce((s, r) => s + r.size, 0) };
}

/** Everything the archive will hold: the chosen items plus outside files. */
function exportBytes(): number {
  return totals(selection(), outsideTotals()).bytes;
}

function askSituation(view: HTMLElement): void {
  const a = f.answers;
  const other = `another ${app.osWord()}`;
  const safe = a.purpose === "backup";
  view.append(h("p", { class: "lead" }, "You don't need to know how ProPresenter stores things. Describe your situation, and Roadie works out what to take. You'll see the list next, and can change it."));
  view.append(ask(a, "purpose", "What are you trying to do?", null, [
    { id: "run", title: "Run our service on another computer", detail: "For example a portable rig, a second campus or an event." },
    { id: "update", title: "Send the latest changes to a computer that already runs our show", detail: "It skips whatever it already has." },
    { id: "replace", title: "Move to a new computer that replaces this one", detail: "The new one should end up just like this one." },
    { id: "backup", title: "Keep a safety copy of this computer", detail: "In case something goes wrong here." },
    { id: "share", title: "Share just a few things", detail: "Such as some songs, videos or the look of your slides." },
    { id: "notSure", title: "Not sure", detail: `Treated as running your service on ${other}.`, safe: true },
  ], draw));
  if (a.purpose === "share") view.append(shareQuestion(a, "What do you want to share?", new Set(f.catalog.map((i) => i.category)), draw));
  if (picksPlaylists()) {
    const q = radioQuestion("Which services?", "ProPresenter calls these playlists.", [
      { id: "all", title: "All of them" },
      { id: "some", title: "Only some", detail: "Pick them below." },
      { id: "notSure", title: "Not sure", detail: "All of them.", safe: true },
    ], f.playlistScope, async (id) => {
      f.playlistScope = id;
      draw();
      if (id !== "some" || f.playlistOptions) return;
      const mine = current();
      const roots = f.catalog.filter((i) => i.category === "playlists");
      const list = (await Promise.all(roots.map((r) => (r.isDirectory ? api.children(r.key) : Promise.resolve([r]))))).flat();
      if (!mine()) return;
      f.playlistOptions = rememberSizes(list);
      draw();
    });
    if (f.playlistScope === "some") {
      for (const p of f.playlistOptions ?? []) {
        q.append(toggle(p.key.split("/").pop() ?? p.key, f.playlists.has(p.key), (on) => {
          if (on) f.playlists.add(p.key);
          else f.playlists.delete(p.key);
          draw();
        }), h("br", {}));
      }
    }
    view.append(q);
  }
  if (asksScreens(a) && riskyTiers().includes("setup")) {
    view.append(ask(a, "screens", "What will the other computer be plugged into?", "Think of projectors, TVs, stage screens, sound and other equipment.", [
      { id: "same", title: "The same screens and equipment as this one", detail: "Or an identical set, connected the same way." },
      { id: "different", title: "Different screens or equipment" },
      { id: "notSure", title: "Not sure", detail: "Roadie packs this computer's screen setup, but it stays off over there.", safe: true },
    ], draw));
  }
  if (asksSchedule(a) && present("calendar")) {
    view.append(ask(a, "schedule", "Does ProPresenter start anything by itself here, such as a countdown before the service?", "If so, should the other computer do that too, at the same times?", [
      { id: "yes", title: "Yes, the other computer should too" },
      { id: "no", title: "No, or only this computer should" },
      { id: "notSure", title: "Not sure", detail: "Roadie packs the schedule, and the other computer asks before using it.", safe: true },
    ], draw));
  }
  if (a.purpose !== null) {
    view.append(ask(a, "travel", safe ? "Where will you keep the copy?" : "How will you get it to the other computer?", null, [
      { id: "cloud", title: "Dropbox or another cloud folder" },
      { id: "drive", title: "A USB stick or external drive" },
      ...(safe ? [] : [{ id: "file", title: "Upload it, or send it as one file", detail: "Roadie also makes a .zip, which takes about the same space again." }]),
      { id: "notSure", title: "Not sure", detail: "Roadie shows every place it finds.", safe: true },
    ], () => { f.zip = a.travel === "file"; draw(); }));
  }
}

/** "Here's what we'll take, and why": the parts, with outside files. */
function stepTake(view: HTMLElement): void {
  view.append(h("p", { class: "lead" }, "Here's what Roadie suggests, and why. Change anything you like."));
  const outside = outsideCandidates();
  const parts: Part[] = [...new Set(f.catalog.map((i) => i.category))].map((cat) => {
    const of = f.catalog.filter((i) => i.category === cat);
    const some = cat === "playlists" && picksPlaylists() && f.playlistScope === "some";
    const t = some ? totals([...f.playlists]) : { bytes: of.reduce((s, i) => s + i.bytes, 0), files: of.reduce((s, i) => s + i.fileCount, 0) };
    return { cat, bytes: t.bytes, files: t.files, verdict: exportVerdict(cat, tierOf(cat), f.answers) };
  });
  parts.push({ cat: "external", bytes: outside.reduce((s, r) => s + r.size, 0), files: outside.reduce((s, r) => s + Math.max(1, r.fileCount), 0), verdict: exportVerdict("external", "content", f.answers) });
  view.append(...partsPage(f.answers, parts, ["We'll take", "Staying behind"], draw));
  if (outside.length && takes("external")) {
    view.append(h("details", {}, h("summary", {}, `See the outside files (${outside.length})`), h("div", { class: "card" }, outside.map((r) =>
      h("div", { style: "margin:6px 0" }, toggle(`${r.originalPath}  (${bytes(r.size)})`, !f.outsideOff.has(r.originalPath), (on) => {
        if (on) f.outsideOff.delete(r.originalPath);
        else f.outsideOff.add(r.originalPath);
        swapFoot(app.view(), takeFooter());
      }), h("div", { class: "muted small" }, `Used by ${r.referencedBy.slice(0, 3).join(", ")}`))))));
  }
  const programs = f.scan?.references.filter((r) => r.exists && r.isProgram) ?? [];
  if (programs.length) view.append(h("p", { class: "muted small" }, `Left out because ${programs.length === 1 ? "it looks" : "they look"} like a program: ${programs.map((r) => r.originalPath).join(", ")}`));
}

function takeFooter(): [HTMLElement, HTMLElement] {
  const t = totals(selection(), outsideTotals());
  return [sizeSummary(t, app.i.categories, { direction: "export", zip: f.zip }), footer([
    { label: "Back", onClick: () => go(1) },
    { label: "Next", primary: true, disabled: !selection().length && !t.files, onClick: () => go(3) },
  ], footNote(t))];
}

function chooseAdvanced(view: HTMLElement): void {
  view.append(h("p", { class: "lead" }, "Tick what to export. Expand folders to pick individual items. Nothing is ticked to start with. Orange labels are screen/output setup or app preferences."));
  const tree = new SelectionTree(f.catalog, f.selected, app.i.categories, (k) => api.children(k), () => {
    swapFoot(app.view(), chooseFooter());
  });
  view.append(h("div", { class: "card" }, tree.el));
}

function chooseEverything(view: HTMLElement): void {
  const counted = f.catalog.filter((i) => i.category !== "thumbnails");
  const total = counted.reduce((s, i) => s + i.bytes, 0);
  view.append(h("p", { class: "lead" }, `Everything ProPresenter keeps on this computer: ${counted.length} items, ${bytes(total)}.`));
  const tiers = riskyTiers();
  if (!tiers.length) view.append(h("div", { class: "success" }, "Only show content was found. Nothing risky is included."));
  for (const t of tiers) {
    const items = f.catalog.filter((i) => tierOf(i.category) === t).map((i) => i.key);
    const box = h("div", { class: "adv danger" }, h("div", {}, h("span", { class: "sev" }, "Warning"), h("strong", {}, t === "setup" ? "Screen & output setup is included" : "App preferences are included")),
      h("p", { class: "detail" }, t === "setup"
        ? "Screens, outputs, Looks, stage layouts and audio routing are tied to this computer's hardware. They're stored in the archive but stay switched OFF on import unless someone deliberately turns them on."
        : "Preferences describe this computer (folders, network, sync). Passwords and this computer's identity are never included. They only move to a computer of the same kind (Mac to Mac, Windows to Windows), and only when someone deliberately chooses them on import."),
      h("p", { class: "detail mono small" }, items.join(", ")));
    box.append(toggle("I understand", f.everythingAcks.has(t), (on) => {
      if (on) f.everythingAcks.add(t);
      else f.everythingAcks.delete(t);
      draw();
    }));
    view.append(box);
  }
}

// MARK: - Step 3: outside files ---------------------------------------------------------------

/** Outside files the chosen parts use (or all, when videos were asked for). */
function outsideCandidates(): ExternalReference[] {
  const a = f.answers;
  const all = a.purpose !== "share" || a.share.has("videos") || a.share.has("notSure");
  const chosen = new Set(selection());
  const used = (r: ExternalReference) => r.referencedBy.some((k) => chosen.has(k) || above(k).some((p) => chosen.has(p)));
  return f.scan?.references.filter((r) => r.exists && !r.isProgram && (all || used(r))) ?? [];
}

function externalRefs(): ExternalReference[] {
  if (!f.scan) return [];
  const guided = new Set(f.mode === "basic" && takes("external") ? outsideCandidates().map((r) => r.originalPath).filter((p) => !f.outsideOff.has(p)) : []);
  return f.scan.references.map((r) => ({
    ...r,
    included: r.exists && (f.mode === "basic" ? guided.has(r.originalPath) : f.mode === "everything" ? !r.isProgram : f.externalPicked.has(r.originalPath)),
  }));
}

function stepOutside(view: HTMLElement): void {
  if (f.mode !== "basic") view.append(h("p", { class: "lead" }, "ProPresenter files can point at media stored outside its own folders (Dropbox, Desktop, Downloads, other drives). Roadie can bring those along and document where they came from."));
  if (!f.scan && !f.scanError) {
    // Already looking: another redraw shows the same panel, not a second scan.
    if (f.scanning) return view.append(f.scanning.el);
    const panel = new ProgressPanel("Looking for outside files", "Reading only. Nothing is changed.");
    f.scanning = panel;
    view.append(panel.el);
    const mine = current();
    const flow = f;
    api.scanExternal((u) => panel.update(u))
      .then(async (r) => {
        const fonts = app.isOn("fontTransfer") ? await api.scanFonts((u) => panel.update(u)).catch(() => null) : null;
        flow.scan = r;
        flow.fonts = fonts;
        const usable = r.references.filter((x) => x.exists && !x.isProgram).map((x) => x.originalPath);
        const want = flow.pickOutside === "all" ? usable : flow.pickOutside ?? [];
        for (const p of want) usable.includes(p) ? flow.externalPicked.add(p) : flow.gone.push(p);
      })
      .catch((e) => { flow.scanError = String(e); })
      .finally(() => { flow.scanning = null; if (mine()) draw(); });
    return;
  }
  if (f.scanError) {
    view.append(errorBox("The outside-file scan didn't finish", f.scanError),
      h("div", { class: "row" }, h("button", { class: "btn", onclick: () => { f.scanError = null; draw(); } }, "Scan again"),
        h("span", { class: "muted small" }, "You can also continue without outside files.")));
  }
  if (f.mode === "basic") stepTake(view);
  const found = f.scan?.references.filter((r) => r.exists) ?? [];
  const missing = f.scan?.references.filter((r) => !r.exists) ?? [];
  if (f.scan && f.mode !== "basic") view.append(h("p", {}, `Scanned ${f.scan.scannedFiles} ProPresenter files: ${found.length} outside file(s) or folder(s) found${missing.length ? `, ${missing.length} already missing on this computer` : ""}.`));
  if (f.scan && !found.length && f.mode !== "basic") view.append(h("div", { class: "success" }, "The show doesn't use anything outside ProPresenter's folders, so there's nothing extra to bring."));
  if (found.length && f.mode !== "basic") {
    if (f.mode === "advanced") {
      const list = h("div", { class: "card" });
      for (const r of found) {
        list.append(h("div", { style: "margin:6px 0" }, toggle(`${r.originalPath}  (${bytes(r.size)})`, f.externalPicked.has(r.originalPath), (on) => {
          if (on) f.externalPicked.add(r.originalPath);
          else f.externalPicked.delete(r.originalPath);
        }), r.isProgram ? h("span", { class: "tag bad" }, "looks like a program") : null,
        h("div", { class: "muted small" }, `Used by ${r.referencedBy.slice(0, 3).join(", ")}`)));
      }
      view.append(list);
    }
    if (f.mode === "everything") view.append(h("div", { class: "success" }, "Everything mode includes all of them (except anything that looks like a program)."));
  }
  if (missing.length) {
    view.append(h("details", {}, h("summary", {}, `${missing.length} referenced file(s) are already missing here`), h("ul", {}, missing.slice(0, 200).map((r) => h("li", { class: "mono small" }, r.originalPath)))));
  }
  if (f.fonts) {
    const box = h("div", { class: "question" }, h("h3", {}, "Fonts the show uses", h("span", { class: "exp" }, "experimental")),
      h("p", { class: "help" }, `${new Set(f.fonts.used.map((u) => u.family)).size} font families found. ${f.fonts.transferable.length} were installed by someone (not part of the operating system) and can travel with the archive. Check that their licenses allow it.`));
    if (f.fonts.transferable.length) box.append(toggle("Bring these font files along", f.includeFonts, (on) => { f.includeFonts = on; }, true));
    view.append(box);
  }
  const ready = !!f.scan || !!f.scanError;
  if (f.mode === "basic") return view.append(...takeFooter());
  view.append(footer([{ label: "Back", onClick: () => go(1) }, { label: "Next", primary: true, disabled: !ready, onClick: () => go(3) }]));
}

// MARK: - Step 4: destination -----------------------------------------------------------------

/** Reads a folder's free space, and uses it only if that folder is still the chosen one. */
async function lookUp(path: string): Promise<void> {
  const mine = current();
  const info = await api.destinationInfo(path).catch(() => null);
  if (!mine() || f.destination !== path) return;
  f.destInfo = info;
  // Only this card: someone may be typing a name or notes below it.
  const box = app.view().querySelector<HTMLElement>(":scope > .destinations");
  if (f.step !== 3 || !box) return;
  if (box.contains(document.activeElement)) redrawInPlace(box, () => fillDestinations(box));
  else fillDestinations(box);
}

function choose(path: string): void {
  f.destination = destInfoFor = path;
  f.destInfo = null;
  draw();
  void lookUp(path);
}

function stepDestination(view: HTMLElement): void {
  if (!f.destinations.length) {
    const mine = current();
    api.destinations().catch(() => []).then((d) => {
      if (!mine()) return;
      f.destinations = d.length ? d : [];
      if (!f.destination && app.i.settings.defaultExportFolder) f.destination = app.i.settings.defaultExportFolder;
      if (!f.destinations.length) f.destinations = [{ title: "none", info: { path: "", availableBytes: null, fileSystem: "", maxFileBytes: null, cloudProvider: null, writable: false, driveId: "" } }];
      draw();
    });
    view.append(h("p", { class: "muted" }, "Finding places to save…"));
    return;
  }
  const box = h("div", { class: "destinations" });
  fillDestinations(box);
  view.append(box);
  nameAndOptions(view);
}

/** The size of the selection, and where it could go. */
function fillDestinations(view: HTMLElement): void {
  clear(view);
  // A .zip copy sits next to the archive, so it needs the same room again.
  const need = exportBytes() * (f.zip ? 2 : 1);
  const tooSmall = (free: number | null) => !fits(need, free);
  view.append(h("p", { class: "muted" }, `Your selection is about ${bytes(exportBytes())}${f.zip ? `, or ${bytes(need)} with the .zip copy` : ""}.`));
  // Guided shows the kind of place the person has in mind first.
  const travel = f.mode === "basic" ? f.answers.travel : null;
  const fitting = (d: Destination) => travel === "cloud" ? !!d.info.cloudProvider : travel === "drive" ? !d.info.cloudProvider && d.title !== "Desktop" : true;
  const places = f.destinations.filter((d) => d.info.path);
  const choices = places.filter((d) => fitting(d) || d.info.path === f.destination).map((d) => ({
    id: d.info.path,
    title: d.title,
    detail: `${d.info.path} · ${bytes(d.info.availableBytes)} free${d.info.cloudProvider ? ` · ${d.info.cloudProvider}` : ""}${d.info.maxFileBytes ? " · FAT32 (4 GB file limit)" : ""}${tooSmall(d.info.availableBytes) ? " · not enough room for this selection" : ""}`,
  }));
  if (f.destination && !choices.some((c) => c.id === f.destination)) {
    // A folder from the picker or from Settings: look up its free space too.
    if (destInfoFor !== f.destination) {
      const asked = (destInfoFor = f.destination);
      void lookUp(asked);
    }
    const info = destInfoFor === f.destination ? f.destInfo : null;
    choices.push({ id: f.destination, title: "Chosen folder", detail: info
      ? `${f.destination} · ${bytes(info.availableBytes)} free${info.maxFileBytes ? " · FAT32 (4 GB file limit)" : ""}${tooSmall(info.availableBytes) ? " · not enough room for this selection" : ""}`
      : f.destination });
  }
  const q = radioQuestion("Where should the archive go?", "Dropbox, a USB drive, or any folder. Free space is checked before anything is written.", choices, f.destination, (id) => choose(id));
  if (f.destInfo && destInfoFor === f.destination && tooSmall(f.destInfo.availableBytes)) {
    q.append(h("div", { class: "size-warn", role: "status" },
      `Your selection (about ${bytes(need)}) won't fit here with the safety margin (${bytes(f.destInfo.availableBytes)} free). Pick a bigger destination, or go Back and leave something out; the Choose step lists parts you may not need.`));
  }
  if (!places.some(fitting)) {
    q.append(h("p", { class: "help" }, travel === "cloud" ? "Roadie didn't find a cloud folder on this computer. If you have one, choose it below."
      : travel === "drive" ? "No USB stick or external drive is connected. Plug one in, then look again." : "Choose a folder below."));
  }
  q.append(h("button", { class: "btn", onclick: () => { f.destinations = []; draw(); } }, "Look again"), " ");
  q.append(h("button", { class: "btn", onclick: async () => {
    const p = await pick.folder("Choose where to save the archive");
    if (p) choose(p);
  } }, "Choose another folder…"));
  view.append(q);
}

function nameAndOptions(view: HTMLElement): void {
  const nameIn = h("input", { value: f.name, "aria-label": "Archive name", placeholder: "Automatic (computer name and date)" });
  nameIn.addEventListener("input", () => { f.name = nameIn.value; });
  const notesIn = h("textarea", { "aria-label": "Notes", placeholder: "Optional notes, e.g. “Easter services”" }, f.notes);
  notesIn.addEventListener("input", () => { f.notes = notesIn.value; });
  view.append(h("div", { class: "question" }, h("h3", {}, "Name and notes"), h("div", { class: "row" }, h("span", {}, "Archive name "), nameIn), h("br", {}), notesIn));

  view.append(h("div", { class: "question" }, toggle("Also make a single-file .zip copy", f.zip, (on) => { f.zip = on; draw(); }),
    h("p", { class: "help" }, "Easier to upload or send. It takes about the same space again.")));
  view.append(h("div", { class: "question" }, toggle("Dry run: check and plan everything, but write nothing", f.dryRun, (on) => { f.dryRun = on; })));
  const ok = !!f.destination;
  view.append(footer([{ label: "Back", onClick: () => go(2) }, { label: "Review", primary: true, disabled: !ok, onClick: () => { f.preflight = null; go(4); } }]));
}

// MARK: - Step 5: review ----------------------------------------------------------------------

function args(): ExportArgs {
  return {
    selection: selection(),
    destination: f.destination ?? "",
    packageName: f.name.trim() || null,
    notes: f.notes.trim() || null,
    alsoZip: f.zip,
    dryRun: f.dryRun,
    mode: f.mode ?? "advanced",
    externalReferences: externalRefs(),
    fontReferences: f.includeFonts && f.fonts ? f.fonts.transferable : [],
  };
}

function stepReview(view: HTMLElement): void {
  if (!f.preflight) {
    view.append(h("p", { class: "muted" }, "Checking everything, including free space…"));
    const mine = current();
    api.exportPreflight(args()).then((p) => { if (mine() && f.step === 4) { f.preflight = p; f.acks.clear(); draw(); } }).catch((e) => {
      if (!mine() || f.step !== 4) return;
      clear(view);
      view.append(h("h1", {}, "Export a show"), steps(stepNames(), 4), errorBox("Can't export yet", e), footer([{ label: "Back", onClick: () => go(3) }]));
    });
    return;
  }
  const p = f.preflight;
  view.append(h("div", { class: "card" }, h("div", { class: "kv" },
    h("div", {}, "Archive"), h("div", {}, `${p.packageName}.roadie${f.zip ? " (+ .zip copy)" : ""}`),
    h("div", {}, "Saving to"), h("div", { class: "mono" }, p.destination.path),
    h("div", {}, "Contents"), h("div", {}, `${p.items.length} items, ${p.files.length} files, ${bytes(p.totalBytes)}`),
    h("div", {}, "Mode"), h("div", {}, f.dryRun ? "Dry run (nothing is written)" : "Real export"))));
  view.append(estimateBox(p.estimate));
  view.append(h("h2", {}, "Free space"), spaceTable(p.space));
  view.append(h("h2", {}, "What's included"), h("ul", {}, p.items.map((i) => h("li", {}, h("span", { class: "mono" }, i.key), ` · ${plural(i.fileCount, "file")} · ${bytes(i.bytes)}`))));
  if (p.advisories.length) view.append(h("h2", {}, "Before you continue"), advisoryList(p.advisories, f.acks, () => draw()));

  view.append(profileSaver("Re-use the same choices next time, here or on another computer.", async (name) => {
    const backup = await pick.folder("Optionally also save a copy (Cancel to skip)");
    const outside = externalRefs().filter((r) => r.included).map((r) => r.originalPath);
    const usable = f.scan?.references.filter((r) => r.exists && !r.isProgram).length ?? 0;
    const byHand = f.mode === "advanced" || outside.length !== usable;
    await api.profileSave({
      schemaVersion: 1, id: "", name, kind: "export", createdAt: "", createdOn: "",
      export: { mode: f.mode, selection: selection(), categories: null, destination: f.destination, alsoZip: f.zip, notes: f.notes || null,
        includeExternal: outside.length > 0, outsideFiles: byHand ? outside : null },
      import: null,
    }, backup);
  }));

  const blocked = hasBlocker(p.advisories) || p.space.drives.some((d) => !d.ok);
  const unacked = dangerIds(p.advisories).some((id) => !f.acks.has(id));
  view.append(footer([
    { label: "Back", onClick: () => go(3) },
    { label: f.dryRun ? "Run dry run" : "Export", primary: true, disabled: blocked || unacked, onClick: () => go(5) },
  ], blocked ? "Fix the items marked “Can't continue” first." : unacked ? "Tick “I understand” on each warning." : undefined));
}

// MARK: - Step 6: run -------------------------------------------------------------------------

function stepRun(view: HTMLElement): void {
  if (f.result) {
    const r = f.result;
    if (r.dryRun) {
      view.append(h("div", { class: "success" }, h("strong", {}, "Dry run complete. Nothing was written."), h("p", {}, "Everything checked out. Run it for real when you're ready.")));
      view.append(footer([{ label: "Back to review", onClick: () => { f.result = null; f.dryRun = false; f.preflight = null; go(4); } }, { label: "Done", primary: true, onClick: () => app.go("home") }]));
      return;
    } else {
      view.append(h("div", { class: "success" }, h("strong", {}, "Export complete and verified."),
        h("p", { class: "mono" }, r.package ?? ""), r.zip ? h("p", { class: "mono" }, r.zip) : null,
        h("p", { class: "muted small" }, `Took ${Math.max(1, Math.round((Date.now() - started) / 1000))} seconds.`),
        f.destInfo?.cloudProvider || /dropbox|onedrive|google|icloud/i.test(r.package ?? "") ? h("p", {}, "Let it finish syncing before importing on the other computer.") : null));
      if (r.guard.launchesCancelled && !r.guard.openedAnyway) {
        view.append(h("p", { class: "muted small" }, `ProPresenter was opened ${plural(r.guard.launchesCancelled, "time")} during the export and closed again before it could change anything.`));
      }
      if (r.guard.openedAnyway || r.changedDuring.length) {
        view.append(h("div", { class: "adv danger" }, h("div", {}, h("span", { class: "sev" }, "Warning"), h("strong", {}, "Files may have changed during the export")),
          h("p", { class: "detail" }, r.guard.openedAnyway ? "ProPresenter was open during part of the export. " : "", "Quit ProPresenter, then use Check and repair below. Usually only a few files need redoing."),
          r.changedDuring.length ? h("details", {}, h("summary", {}, `${r.changedDuring.length} file(s) changed while being copied`), h("ul", {}, r.changedDuring.map((c) => h("li", { class: "mono small" }, c)))) : null));
        const pkg = r.package ?? "";
        view.append(repairCard({
          kind: "export",
          check: async (p) => {
            const c = await api.exportRepairCheck(pkg, p);
            return {
              affected: [...c.changed.map((x) => ({ label: x, note: "changed" })), ...c.added.map((x) => ({ label: x, note: "new" })),
                ...c.removed.map((x) => ({ label: x, note: "no longer exists, will be removed" }))],
              cannotRepair: [], checkedFiles: c.totalFiles, redoBytes: c.redoBytes, suggestion: c.suggestion,
              repairEstimate: c.repairEstimate, fullEstimate: c.fullEstimate,
              fullNote: "Your choices are kept and you go straight to Review. The old archive is removed only after the new one is verified.",
            };
          },
          repair: async (p) => {
            const x = await api.exportRepair(pkg, p);
            return `Redid ${plural(x.redone, "file")}${x.removed ? `, removed ${x.removed}` : ""}; all ${plural(x.verified, "file")} verified.${x.zip ? " The .zip copy was rebuilt too." : ""} Let it sync before importing.`;
          },
          fullRetry: () => { f.replacePackage = pkg; f.result = null; f.preflight = null; go(4); },
        }));
      }
      if (f.replaced) view.append(h("p", { class: "muted small" }, `The earlier archive was removed: ${f.replaced}`));
      view.append(h("div", { class: "row" },
        h("button", { class: "btn primary", onclick: () => api.reveal(r.package ?? "") }, "Show the archive"),
        h("button", { class: "btn", onclick: () => api.reveal(r.log) }, "Show the log")));
    }
    view.append(footer([{ label: "Done", primary: true, onClick: () => app.go("home") }]));
    return;
  }
  if (f.error) {
    view.append(errorBox("The export stopped", f.error), h("p", { class: "muted" }, "Nothing half-finished was left behind."));
    view.append(footer([{ label: "Back to review", onClick: () => { f.error = null; f.preflight = null; go(4); } }]));
    return;
  }
  const panel = new ProgressPanel(f.dryRun ? "Dry run" : "Exporting", "Files are copied, checksummed and verified. You can keep working in other apps.")
    .withOutline(f.preflight?.items ?? [], f.preflight?.estimate.steps ?? []);
  view.append(panel.el);
  app.busy = true;
  started = Date.now();
  api.exportRun(args(), (u) => panel.update(u))
    .then(async (r) => {
      f.result = r;
      // A full retry replaces the suspect archive only now that the new one verified.
      if (f.replacePackage && r.package && !r.dryRun && r.package !== f.replacePackage) {
        try { await api.exportDiscard(f.replacePackage); f.replaced = f.replacePackage; } catch { /* left in place; harmless */ }
        f.replacePackage = null;
      }
    })
    .catch((e) => { f.error = e; })
    .finally(() => { app.busy = false; draw(); });
}
