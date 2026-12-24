// =============================================================================
// File        : sizehint.ts
// Project     : Roadie for ProPresenter (https://github.com/id10tmau5/roadie-pp)
// Description : Size helpers for the choose screens: a running total of what's
//               selected, a heads-up when it won't fit in the free space, and
//               fine print naming selected parts that could be left out to
//               save space without breaking the show.
// Author      : Rocky Cooper (id10tmau5)
// Version     : 1.0.0
// Created     : 2026-12-22
// License     : MIT
// =============================================================================

import { CatalogItem, CategoryInfo } from "./api.js";
import { bytes, h, plural } from "./dom.js";
import { partTitle } from "./guide.js";

/** Every item whose size is known, by key (filled from catalogs and from
 * folders opened in the Advanced tree). */
const known = new Map<string, CatalogItem>();
/** Thumbnail folders that travel inside other items (archives only). */
let nested: CatalogItem[] = [];

/** Starts over for a new export or import, so nothing from an earlier one counts. */
export function startSizes(nestedThumbnails: CatalogItem[] = []): void {
  known.clear();
  nested = nestedThumbnails;
}

/** Remembers sizes and returns the items as they count: thumbnails inside an
 * item are always counted on their own, never as part of the item. */
export function rememberSizes(list: CatalogItem[]): CatalogItem[] {
  const own = list.map((i) => {
    if (i.category === "thumbnails") return i;
    const inside = nested.filter((t) => t.key.startsWith(`${i.key}/`));
    return inside.length ? { ...i, bytes: i.bytes - sum(inside, (t) => t.bytes), fileCount: i.fileCount - sum(inside, (t) => t.fileCount) } : i;
  });
  for (const i of own) known.set(i.key, i);
  return own;
}

function sum<T>(list: T[], of: (x: T) => number): number {
  return list.reduce((s, x) => s + of(x), 0);
}

/** Looks up the sizes of saved choices that sit inside folders nobody has
 * opened yet. Returns the ones that don't exist any more. */
export async function learnSizes(keys: string[], load: (key: string) => Promise<CatalogItem[]>): Promise<string[]> {
  const opened = new Set<string>();
  const gone: string[] = [];
  for (const key of keys) {
    while (!known.has(key)) {
      const parent = [...known.keys()].filter((k) => key.startsWith(`${k}/`)).sort((a, b) => b.length - a.length)[0];
      if (!parent || opened.has(parent)) {
        gone.push(key);
        break;
      }
      opened.add(parent);
      rememberSizes(await load(parent));
    }
  }
  return gone;
}

/** Every folder above a key: "docs/A/b" -> "docs/A", "docs". */
export function above(key: string): string[] {
  const out: string[] = [];
  for (let at = key.lastIndexOf("/"); at > 0; at = key.lastIndexOf("/", at - 1)) out.push(key.slice(0, at));
  return out;
}

/** True when something in `chosen` above `key` already brings it. */
export function isCovered(key: string, chosen: Set<string>): boolean {
  return above(key).some((p) => chosen.has(p) && coveredBy(key, p));
}

/** True when choosing `parent` also brings `key`. Thumbnails only come
 * along when they're chosen themselves. */
export function coveredBy(key: string, parent: string): boolean {
  return key !== parent && key.startsWith(`${parent}/`) && (!isThumbnails(key) || isThumbnails(parent));
}

function isThumbnails(key: string): boolean {
  const own = known.get(key);
  if (own) return own.category === "thumbnails";
  return above(key).some((p) => known.get(p)?.category === "thumbnails");
}

/** Outside files that aren't part of the selection keys (exports). */
export interface Outside { files: number; bytes: number }
export interface Totals { items: number; files: number; bytes: number; byCategory: Map<string, number>; byRoot: Map<string, number> }

/** Adds up a selection. A key inside another selected key is counted once. */
export function totals(keys: string[], outside: Outside = { files: 0, bytes: 0 }): Totals {
  const all = new Set(keys);
  const top = [...all].filter((k) => !isCovered(k, all));
  const t: Totals = { items: top.length, files: outside.files, bytes: outside.bytes, byCategory: new Map(), byRoot: new Map() };
  if (outside.files) {
    t.items += 1;
    t.byCategory.set("external", outside.bytes);
  }
  for (const k of top) {
    const i = known.get(k);
    if (!i) continue;
    t.files += i.fileCount;
    t.bytes += i.bytes;
    t.byCategory.set(i.category, (t.byCategory.get(i.category) ?? 0) + i.bytes);
    const root = k.split("/")[0];
    t.byRoot.set(root, (t.byRoot.get(root) ?? 0) + i.bytes);
  }
  return t;
}

/** Free space needed to write this much: the same margin as the engine's
 * check (space.rs, with_margin). */
export function spaceNeeded(size: number): number {
  return size + size / 20 + 200_000_000;
}

export function fits(size: number, free: number | null): boolean {
  return free === null || size <= 0 || spaceNeeded(size) <= free;
}

type Direction = "export" | "import";

/** What leaving a part out means. "fine" parts are never needed for the show
 * to run; "depends" parts are, unless the other computer is covered. */
const OPTIONAL: Record<string, { kind: "fine" | "depends"; export: string; import: string }> = {
  thumbnails: { kind: "fine", export: "only preview images, which ProPresenter can normally make again", import: "only preview images, which ProPresenter can normally make again" },
  preferences: { kind: "fine", export: "only needed to make ProPresenter's settings identical", import: "only needed to make ProPresenter's settings identical" },
  media: { kind: "depends", export: "if the other computer already has the same media files (otherwise slides show missing media)", import: "if this computer already has the same media files (otherwise slides show missing media)" },
  external: { kind: "depends", export: "if those files are already on the other computer", import: "if those files are already on this computer" },
  calendar: { kind: "depends", export: "if the other computer shouldn't run the same schedule", import: "if this computer shouldn't run the same schedule" },
};
const SETUP = { kind: "depends" as const, export: "if the other computer keeps its own screens, outputs and audio", import: "if this computer keeps its own screens, outputs and audio" };

/** Free space to compare with: one figure per root ("docs", "support") or a
 * single destination for everything. */
export interface Room { label: string; free: number | null; roots?: string[] }

export interface SizeOptions {
  direction: Direction;
  rooms?: Room[];
  /** A .zip copy is written next to the archive, so everything counts twice. */
  zip?: boolean;
  /** Guided: plain names for the parts, and the page to change them on. */
  guided?: boolean;
  /** A safety copy needs everything, so nothing is suggested to leave out. */
  backup?: boolean;
}

export function sizeSummary(t: Totals, categories: CategoryInfo[], o: SizeOptions): HTMLElement {
  const box = h("div", { class: "size-summary" });
  if (!t.items) return box;
  box.append(h("div", { class: "size-total" }, h("strong", {}, `Selected: ${plural(t.items, "item")} · ${plural(t.files, "file")} · about ${bytes(t.bytes)}`),
    o.zip ? ` (about ${bytes(t.bytes * 2)} with the .zip copy)` : null));

  for (const room of o.rooms ?? []) {
    const size = room.roots ? sum(room.roots, (r) => t.byRoot.get(r) ?? 0) : t.bytes * (o.zip ? 2 : 1);
    if (fits(size, room.free)) continue;
    const start = o.direction === "import" ? "If none of it is here yet, that's" : "That's";
    box.append(h("div", { class: "size-warn", role: "status" },
      `${start} more than fits on ${room.label} (${bytes(room.free)} free, with a safety margin). Roadie checks again before writing and won't start if it's short. ${o.backup ? "A safety copy needs all of this, so pick a bigger drive." : "You could leave something out, or free up space first."}`));
  }

  const savings = o.backup ? [] : [...t.byCategory.entries()].flatMap(([id, size]) => {
    const cat = categories.find((c) => c.id === id);
    const why = OPTIONAL[id] ?? (cat?.tier === "setup" ? SETUP : null);
    // Only parts big enough to matter for space or time (1 MB and up).
    return why && size >= 1_000_000 ? [{ title: (o.guided ? partTitle(id) : cat?.title ?? id).replace(/ \(.*\)$/, ""), size, kind: why.kind, reason: why[o.direction] }] : [];
  }).sort((a, b) => b.size - a.size);
  const list = (kind: "fine" | "depends", lead: string) => {
    const rows = savings.filter((s) => s.kind === kind);
    return rows.length ? [lead, h("ul", {}, rows.map((s) => h("li", {}, h("strong", {}, `${s.title} (${bytes(s.size)})`), `: ${s.reason}.`)))] : [];
  };
  if (savings.length) {
    box.append(h("div", { class: "fine-print size-tip" }, h("p", {}, h("strong", {}, "To save space or time")),
      ...list("fine", "The show runs without these:"), ...list("depends", "You could also leave these out, but only:")));
  }
  return box;
}

/** Short footer note: "7 items · about 9.4 GB selected". */
export function footNote(t: Totals): string {
  return t.items ? `${plural(t.items, "item")} · about ${bytes(t.bytes)} selected` : "Nothing selected yet";
}

/** Swaps the summary and the footer when the selection changes. Both sit
 * directly in the view, so the footer stays fixed to the window. */
export function swapFoot(view: HTMLElement, [summary, foot]: [HTMLElement, HTMLElement]): void {
  view.querySelector(":scope > .size-summary")?.replaceWith(summary);
  view.querySelector(":scope > .footer")?.replaceWith(foot);
}
