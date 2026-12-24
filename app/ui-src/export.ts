// =============================================================================
// File        : export.ts
// Project     : Roadie for ProPresenter (https://github.com/id10tmau5/roadie-pp)
// Description : Export flow: mode -> choose -> outside files -> destination
//               -> review (free space, warnings) -> run. Nothing is selected
//               to start with; every guided question has a safe "Not sure".
// Author      : Rocky Cooper (id10tmau5)
// Version     : 1.0.0
// Created     : 2026-12-21
// License     : MIT
// =============================================================================

import { api, CatalogItem, Destination, DestinationInfo, Estimate, ExportArgs, ExportPreflight, ExportResult, ExternalReference, ExternalScanResult, FontPreview, Mode, pick } from "./api.js";
import { advisoryList, bytes, estimateBox, plural, checkQuestion, clear, dangerIds, errorBox, footer, h, hasBlocker, profileNote, profileSaver, ProgressPanel, radioQuestion, redrawInPlace, spaceTable, startAtTop, steps, toggle } from "./dom.js";
import { repairCard } from "./repairui.js";
import { app } from "./state.js";
import { SelectionTree } from "./tree.js";
import { fits, footNote, learnSizes, Outside, rememberSizes, sizeSummary, startSizes, swapFoot, totals } from "./sizehint.js";

/** Content groups offered in guided mode. */
const GROUPS = [
  { id: "library", cats: ["workspace"], title: "Workspace library (ProPresenter 22)", detail: "Presentations, playlists, media and themes kept in ProPresenter's library database. Cloud workspaces are never included." },
  { id: "presentations", cats: ["libraries"], title: "Presentations (songs, sermons, announcements)", detail: "Everything in your Libraries." },
  { id: "playlists", cats: ["playlists"], title: "Playlists (service orders)", detail: "You can pick specific playlists next." },
  { id: "themes", cats: ["themes"], title: "Themes / slide templates", detail: "The look of your slides: fonts, colors, layouts." },
  { id: "media", cats: ["media"], title: "Media (videos, backgrounds, images, audio)", detail: "Can be large. Needed if presentations or props use these files." },
  { id: "controls", cats: ["props", "macros", "messages", "timers", "presets", "organization"], title: "Show controls (props, macros, messages, timers, presets, groups)", detail: "Lower thirds, one-click actions, nursery messages, countdowns, effect and transition presets, song section groups, labels, keyboard shortcuts and CCLI details." },
  { id: "calendar", cats: ["calendar"], title: "Calendar (scheduled cues)", detail: "Presentations, macros or messages ProPresenter starts by itself at set times. Include it if the other computer should run the same schedule." },
  { id: "other", cats: ["other"], title: "Other ProPresenter files", detail: "Files Roadie doesn't recognize. Usually safe." },
];

const STEP_NAMES = ["How", "Choose", "Outside files", "Destination", "Review", "Export"];

interface Flow {
  step: number;
  mode: Mode | null;
  catalog: CatalogItem[];
  // guided answers
  purpose: string | null;
  groups: Set<string>;
  groupsNotSure: boolean;
  playlistScope: string | null;
  playlists: Set<string>;
  playlistOptions: CatalogItem[] | null;
  setup: string | null;
  prefs: string | null;
  // advanced
  selected: Set<string>;
  /** Saved choices (from a profile) that don't exist here any more. */
  gone: string[];
  everythingAcks: Set<string>;
  // outside files
  scan: ExternalScanResult | null;
  scanError: string | null;
  externalAnswer: string | null;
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
  format: string | null;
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
    step: 0, mode: null, catalog: [], purpose: null, groups: new Set(), groupsNotSure: false, playlistScope: null, playlists: new Set(),
    playlistOptions: null, setup: null, prefs: null, selected: new Set(), gone: [], everythingAcks: new Set(), scan: null, scanError: null,
    externalAnswer: null,
    includeThumbnails: false,
    notOffered: null, externalPicked: new Set(), pickOutside: null, scanning: null, profile: null, fonts: null, includeFonts: false, destinations: [], destination: null, destInfo: null,
    name: "", notes: "", format: null, zip: false, dryRun: false, preflight: null, acks: new Set(),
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
  view.append(h("h1", {}, "Export a show"), steps(STEP_NAMES, f.step));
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
  view.append(h("p", { class: "lead" }, "Nothing is selected until you choose it. Pick how you'd like to choose."));
  view.append(radioQuestion("How do you want to choose what to export?", null, [
    { id: "basic", title: "Guided (recommended)", detail: "Answer a few simple questions. Every question has a safe “Not sure” answer.", safe: true },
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

function guidedKeys(): string[] {
  const keys: string[] = [];
  const groups = f.groupsNotSure ? GROUPS.map((g) => g.id) : [...f.groups];
  const cats = new Set(GROUPS.filter((g) => groups.includes(g.id)).flatMap((g) => g.cats));
  for (const i of f.catalog) {
    if (tierOf(i.category) !== "content" || !cats.has(i.category)) continue;
    if (i.category === "playlists" && f.playlistScope === "some") keys.push(...f.playlists);
    else keys.push(i.key);
  }
  // "Not sure" exports setup too: harmless here, and it stays OFF on import.
  if (f.setup === "identical" || f.setup === "notSure") keys.push(...f.catalog.filter((i) => tierOf(i.category) === "setup").map((i) => i.key));
  if (f.prefs === "include") keys.push(...f.catalog.filter((i) => tierOf(i.category) === "preferences").map((i) => i.key));
  keys.push(...thumbnailKeys());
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
    const playlistsOk = !(f.groupsNotSure || f.groups.has("playlists")) || !present("playlists") || (f.playlistScope !== null && (f.playlistScope !== "some" || f.playlists.size > 0));
    const setupOk = !riskyTiers().includes("setup") || f.setup !== null;
    const prefsOk = !riskyTiers().includes("preferences") || f.prefs !== null;
    return f.purpose !== null && (f.groupsNotSure || f.groups.size > 0) && playlistsOk && setupOk && prefsOk;
  }
  if (f.mode === "everything") return riskyTiers().every((t) => f.everythingAcks.has(t));
  return f.selected.size > 0;
}

function stepChoose(view: HTMLElement): void {
  if (f.mode === "basic") chooseGuided(view);
  else if (f.mode === "advanced") chooseAdvanced(view);
  else chooseEverything(view);
  if (f.mode !== "advanced") thumbnailsChoice(view);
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

function groupBytes(cats: string[]): number {
  return f.catalog.filter((i) => cats.includes(i.category)).reduce((s, i) => s + i.bytes, 0);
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

function chooseGuided(view: HTMLElement): void {
  view.append(radioQuestion("What is this export for?", "This only shapes the advice you see. You still choose everything yourself.", [
    { id: "service", title: `Run the same service on another ${app.osWord()}`, detail: "For example, the portable or secondary location." },
    { id: "backup", title: "A backup of this computer", detail: "Keep a copy somewhere safe." },
    { id: "replace", title: "Setting up a replacement computer", detail: "The other computer will take this one's place." },
    { id: "notSure", title: "Not sure", detail: "Treated as “same service on another computer”, the most cautious setup.", safe: true },
  ], f.purpose, (id) => { f.purpose = id; draw(); }));

  const groups = GROUPS.filter((g) => g.cats.some(present));
  const sel = new Set(f.groupsNotSure ? ["notSure"] : f.groups);
  view.append(checkQuestion("Which parts of the show should be included?",
    "Tick everything the other computer needs. Exporting more is harmless: the receiving computer chooses what to actually import.",
    [...groups.map((g) => ({ id: g.id, title: `${g.title} · ${bytes(groupBytes(g.cats))}`, detail: g.detail })), { id: "notSure", title: "Not sure", detail: "Include all show content, the calendar too (but not screen setup or app preferences). The receiving computer picks what to import.", safe: true }],
    sel, (id, on) => {
      if (id === "notSure") {
        f.groupsNotSure = on;
        if (on) f.groups.clear();
      } else {
        f.groupsNotSure = false;
        if (on) f.groups.add(id);
        else f.groups.delete(id);
      }
      draw();
    }));

  if ((f.groupsNotSure || f.groups.has("playlists")) && present("playlists")) {
    const q = radioQuestion("Which playlists?", null, [
      { id: "all", title: "All playlists" },
      { id: "some", title: "Only some playlists", detail: "Pick them below." },
      { id: "notSure", title: "Not sure", detail: "Include all playlists.", safe: true },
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
  if (riskyTiers().includes("setup")) {
    view.append(radioQuestion(`Is the other computer wired exactly like this one?`, "Same projectors/TVs, same outputs, same audio devices, connected the same way.", [
      { id: "identical", title: "Yes, identical setup", detail: "Include screen, output, Look, stage and audio setup." },
      { id: "different", title: "No, it's different", detail: "Leave screen and output setup out of the archive." },
      { id: "notSure", title: "Not sure", detail: "Include it in the archive, but it stays switched OFF on the other computer unless someone deliberately turns it on.", safe: true },
    ], f.setup, (id) => { f.setup = id; draw(); }));
  }
  if (riskyTiers().includes("preferences")) {
    view.append(radioQuestion("Include ProPresenter's app preferences?", "Machine-wide settings such as folder locations, network and sync options.", [
      { id: "include", title: "Yes", detail: "Only useful when the other computer should match this one exactly." },
      { id: "exclude", title: "No" },
      { id: "notSure", title: "Not sure", detail: "Leave preferences out.", safe: true },
    ], f.prefs, (id) => { f.prefs = id; draw(); }));
  }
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

function externalRefs(): ExternalReference[] {
  if (!f.scan) return [];
  const all = f.mode === "everything" || f.externalAnswer === "all" || f.externalAnswer === "notSure";
  return f.scan.references.map((r) => ({
    ...r,
    included: r.exists && (all && f.mode !== "advanced" ? !r.isProgram : (f.externalAnswer === "pick" || f.mode === "advanced") && f.externalPicked.has(r.originalPath)),
  }));
}

function stepOutside(view: HTMLElement): void {
  view.append(h("p", { class: "lead" }, "ProPresenter files can point at media stored outside its own folders (Dropbox, Desktop, Downloads, other drives). Roadie can bring those along and document where they came from."));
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
  const found = f.scan?.references.filter((r) => r.exists) ?? [];
  const missing = f.scan?.references.filter((r) => !r.exists) ?? [];
  if (f.scan) view.append(h("p", {}, `Scanned ${f.scan.scannedFiles} ProPresenter files: ${found.length} outside file(s) or folder(s) found${missing.length ? `, ${missing.length} already missing on this computer` : ""}.`));
  if (f.scan && !found.length) view.append(h("div", { class: "success" }, "The show doesn't use anything outside ProPresenter's folders, so there's nothing extra to bring."));
  if (found.length) {
    if (f.mode === "basic") {
      view.append(radioQuestion("Bring the files the show uses from outside ProPresenter's folders?", "Each is documented in the archive either way.", [
        { id: "all", title: `Yes, all of them (${bytes(found.reduce((s, r) => s + r.size, 0))})` },
        { id: "pick", title: "Let me pick" },
        { id: "none", title: "No, only document them" },
        { id: "notSure", title: "Not sure", detail: "Bring all of them. The other computer decides where they go.", safe: true },
      ], f.externalAnswer, (id) => { f.externalAnswer = id; draw(); }));
    }
    if (f.mode === "advanced" || f.externalAnswer === "pick") {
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
  const answered = !found.length || f.mode !== "basic" || f.externalAnswer !== null;
  view.append(footer([{ label: "Back", onClick: () => go(1) }, { label: "Next", primary: true, disabled: !ready || !answered, onClick: () => go(3) }]));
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
  const choices = f.destinations.filter((d) => d.info.path).map((d) => ({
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

  if (f.mode === "basic") {
    view.append(radioQuestion("Also make a single-file .zip copy?", "Easier to send or to keep on drives that don't like folders. Uses about twice the space.", [
      { id: "package", title: "Just the archive" },
      { id: "zip", title: "Archive and a .zip copy" },
      { id: "notSure", title: "Not sure", detail: "Just the archive.", safe: true },
    ], f.format, (id) => { f.format = id; f.zip = id === "zip"; draw(); }));
  } else {
    view.append(h("div", { class: "question" }, toggle("Also make a single-file .zip copy", f.zip, (on) => { f.zip = on; draw(); })));
  }
  view.append(h("div", { class: "question" }, toggle("Dry run: check and plan everything, but write nothing", f.dryRun, (on) => { f.dryRun = on; })));
  const ok = !!f.destination && (f.mode !== "basic" || f.format !== null);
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
      view.append(h("h1", {}, "Export a show"), steps(STEP_NAMES, 4), errorBox("Can't export yet", e), footer([{ label: "Back", onClick: () => go(3) }]));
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
    const byHand = f.mode === "advanced" || f.externalAnswer === "pick";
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
