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

/** Every item whose size is known, by key (filled from catalogs and from
 * folders opened in the Advanced tree). */
const known = new Map<string, CatalogItem>();

export function rememberSizes(list: CatalogItem[]): void {
  for (const i of list) known.set(i.key, i);
}

export interface Totals { items: number; files: number; bytes: number; byCategory: Map<string, number>; byRoot: Map<string, number> }

/** Adds up a selection. A key inside another selected key is counted once. */
export function totals(keys: string[]): Totals {
  const sorted = [...new Set(keys)].sort();
  const top = sorted.filter((k) => !sorted.some((p) => p !== k && k.startsWith(`${p}/`)));
  const t: Totals = { items: top.length, files: 0, bytes: 0, byCategory: new Map(), byRoot: new Map() };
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

/** Parts a show still works without, and what leaving each out means. Media
 * and outside files are only optional when the other computer already has
 * the same files, so they say so. */
const OPTIONAL: Record<string, string> = {
  thumbnails: "ProPresenter makes them again by itself",
  media: "only if the other computer already has the same media files (otherwise slides show missing media)",
  external: "only if those files are already on the other computer",
  calendar: "only needed if the other computer should run the same schedule",
  preferences: "only needed to make ProPresenter's settings identical",
};
const SETUP_REASON = "the other computer keeps its own setup unless someone chooses this on import";

/** Free space to compare with: one figure per root ("docs", "support") or a
 * single destination for everything. */
export interface Room { label: string; free: number | null; roots?: string[] }

export function sizeSummary(keys: string[], categories: CategoryInfo[], rooms: Room[] = []): HTMLElement {
  const t = totals(keys);
  const box = h("div", { class: "size-summary" });
  if (!t.items) return box;
  box.append(h("div", { class: "size-total" }, h("strong", {}, `Selected: ${plural(t.items, "item")} · ${plural(t.files, "file")} · about ${bytes(t.bytes)}`)));

  for (const room of rooms) {
    if (room.free === null) continue;
    const need = room.roots ? room.roots.reduce((s, r) => s + (t.byRoot.get(r) ?? 0), 0) : t.bytes;
    // The same margin as the engine's free-space check: 5% of what's
    // written plus 200 MB (space.rs, with_margin).
    if (need > 0 && need + need / 20 + 200_000_000 > room.free) {
      box.append(h("div", { class: "size-warn", role: "status" },
        `That's more than fits on ${room.label} (${bytes(room.free)} free, with a safety margin). Roadie checks again before writing and won't start if it's short, so you could leave something out below or free up space first.`));
    }
  }

  const savings = [...t.byCategory.entries()]
    .map(([id, size]) => {
      const cat = categories.find((c) => c.id === id);
      const reason = OPTIONAL[id] ?? (cat && cat.tier === "setup" ? SETUP_REASON : null);
      // Only parts big enough to matter for space or time (1 MB and up).
      return reason && size >= 1_000_000 ? { title: (cat?.title ?? id).replace(/ \(.*\)$/, ""), size, reason } : null;
    })
    .filter((x): x is { title: string; size: number; reason: string } => x !== null)
    .sort((a, b) => b.size - a.size);
  if (savings.length) {
    box.append(h("p", { class: "fine-print size-tip" },
      h("strong", {}, "To save space or time: "),
      "these parts of your selection aren't needed for the show to run, so they could be left out:",
      h("ul", {}, savings.map((s) => h("li", {}, h("strong", {}, `${s.title} (${bytes(s.size)})`), `: ${s.reason}.`)))));
  }
  return box;
}

/** Short footer note: "7 items · about 9.4 GB selected". */
export function footNote(keys: string[]): string {
  const t = totals(keys);
  return t.items ? `${plural(t.items, "item")} · about ${bytes(t.bytes)} selected` : "Nothing selected yet";
}

/** Wraps a summary and a footer so both can be swapped together when the
 * selection changes. */
export function chooseFoot(summary: HTMLElement, foot: HTMLElement): HTMLElement {
  return h("div", { class: "choose-foot" }, summary, foot);
}
