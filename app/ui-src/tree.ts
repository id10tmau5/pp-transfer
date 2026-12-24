// =============================================================================
// File        : tree.ts
// Project     : Roadie for ProPresenter (https://github.com/id10tmau5/roadie-pp)
// Description : Advanced-mode chooser: every item, expandable down to single
//               files, with nothing ticked to start with. Ticking a folder
//               covers everything inside it. Grouped by category by default
//               (each with its total size, tickable as a whole); a switch
//               shows ProPresenter's own folder items instead.
// Author      : Rocky Cooper (id10tmau5)
// Version     : 1.0.0
// Created     : 2026-12-21
// License     : MIT
// =============================================================================

import { CatalogItem, CategoryInfo } from "./api.js";
import { bytes, errorText, h } from "./dom.js";
import { coveredBy, rememberSizes } from "./sizehint.js";

export type Grouping = "category" | "folder";

/** Remembered while the app runs, so the choice sticks between screens. */
let lastGrouping: Grouping = "category";

export class SelectionTree {
  readonly el: HTMLElement;
  private list: HTMLElement;
  private rows = new Map<string, { cb: HTMLInputElement }>();
  private groups = new Map<string, { cb: HTMLInputElement; keys: string[] }>();
  private grouping: Grouping = lastGrouping;

  constructor(
    private roots: CatalogItem[],
    private selected: Set<string>,
    private categories: CategoryInfo[],
    private load: (key: string) => Promise<CatalogItem[]>,
    private onChange: () => void,
  ) {
    this.roots = rememberSizes(roots);
    this.list = h("ul", { class: "tree" });
    const switcher = h("div", { class: "tree-switch", role: "group", "aria-label": "Group by" },
      h("span", { class: "muted small" }, "Group by"),
      ...(["category", "folder"] as Grouping[]).map((g) => {
        const b = h("button", { class: "chip", "aria-pressed": String(g === this.grouping) }, g === "category" ? "Category" : "Folder");
        b.addEventListener("click", () => {
          if (this.grouping === g) return;
          this.grouping = lastGrouping = g;
          switcher.querySelectorAll("button").forEach((x) => x.setAttribute("aria-pressed", String(x === b)));
          this.build();
        });
        return b;
      }));
    this.el = h("div", { class: "tree-wrap" }, switcher, this.list);
    this.build();
  }

  private build(): void {
    this.rows.clear();
    this.groups.clear();
    this.list.textContent = "";
    if (this.grouping === "folder") {
      for (const el of this.folderLevel("", this.roots)) this.list.append(el);
    } else {
      // Categories in the engine's order; anything unknown goes last.
      const order = (id: string) => {
        const n = this.categories.findIndex((c) => c.id === id);
        return n < 0 ? this.categories.length : n;
      };
      const ids = [...new Set(this.roots.map((r) => r.category))].sort((a, b) => order(a) - order(b));
      for (const id of ids) this.list.append(this.categoryNode(id, this.roots.filter((r) => r.category === id)));
    }
    this.refresh();
  }

  /** Folder view: items nested the way they sit on disk. Folders that only
   * hold items (support, UserWorkspaces, ProPresenter...) become parent rows
   * with their own total; the items keep their own folder contents below. */
  private folderLevel(prefix: string, items: CatalogItem[]): HTMLElement[] {
    const leaves = new Map<string, CatalogItem>();
    const sub = new Map<string, CatalogItem[]>();
    for (const i of items) {
      const rest = i.key.slice(prefix.length);
      const cut = rest.indexOf("/");
      if (cut < 0) leaves.set(rest, i);
      else {
        const name = rest.slice(0, cut);
        if (!sub.has(name)) sub.set(name, []);
        sub.get(name)!.push(i);
      }
    }
    const top: Record<string, string> = { docs: "ProPresenter data (docs)", support: "ProPresenter app support (support)", prefs: "Preferences (prefs)", external: "Outside files (external)" };
    const folders = [...sub.entries()].sort(([a], [b]) => a.localeCompare(b)).map(([name, list]) => {
      // An item that is also the parent of other items (support/Workspaces
      // and its Thumbnails) goes first inside its own folder row.
      const self = leaves.get(name);
      leaves.delete(name);
      const all = self ? [self, ...list] : list;
      const label = (!prefix && top[name]) || name;
      return this.groupNode(`${prefix}${name}/`, h("span", {}, label), all,
        () => [...(self ? [this.node(self, `${name} (whole item)`)] : []), ...this.folderLevel(`${prefix}${name}/`, list)], !prefix);
    });
    return [...folders, ...[...leaves.entries()].map(([name, i]) => this.node(i, name))];
  }

  /** One row per category: its total, a box that ticks every item in it, and
   * the items themselves underneath. */
  private categoryNode(id: string, items: CatalogItem[]): HTMLElement {
    const cat = this.categories.find((c) => c.id === id);
    const risky = cat && cat.tier !== "content";
    // Shown without "docs/" or "support/": the category heading says enough.
    const short = (k: string) => k.split("/").slice(1).join("/") || k;
    return this.groupNode(`cat:${id}`, h("strong", { class: risky ? "risky-text" : "" }, cat?.title ?? id), items,
      () => items.map((i) => this.node(i, short(i.key))), false, "cat-group");
  }

  /** A parent row (a category or a folder that only holds items): its total,
   * a box that ticks or clears every item under it, and the rows beneath. */
  private groupNode(id: string, title: HTMLElement, items: CatalogItem[], children: () => HTMLElement[], open: boolean, cls = ""): HTMLElement {
    const cb = h("input", { type: "checkbox", "aria-label": title.textContent ?? id });
    const kids = h("ul", { class: "tree", hidden: !open });
    for (const el of children()) kids.append(el);
    const twisty = h("button", { class: "twisty", "aria-label": `Expand ${title.textContent ?? id}`, "aria-expanded": String(open) }, open ? "▾" : "▸");
    twisty.addEventListener("click", () => {
      const open = kids.hidden;
      kids.hidden = !open;
      twisty.textContent = open ? "▾" : "▸";
      twisty.setAttribute("aria-expanded", String(open));
    });
    const keys = items.map((i) => i.key);
    cb.addEventListener("change", () => {
      for (const k of keys) {
        this.dropInside(k);
        this.selected.delete(k);
        if (cb.checked) this.selected.add(k);
      }
      this.refresh();
      this.onChange();
    });
    this.groups.set(id, { cb, keys });
    const files = items.reduce((s, i) => s + i.fileCount, 0);
    const size = items.reduce((s, i) => s + i.bytes, 0);
    return h("li", { class: cls },
      h("div", { class: "node" }, twisty, h("label", { class: "row", style: "gap:8px" }, cb, title),
        h("span", { class: "muted small" }, `${items.length} item${items.length === 1 ? "" : "s"}`),
        h("span", { class: "size" }, `${files} file${files === 1 ? "" : "s"} · ${bytes(size)}`)),
      kids);
  }

  private covered(key: string): boolean {
    for (const s of this.selected) if (coveredBy(key, s)) return true;
    return false;
  }

  /** Clears single picks that `key` already brings. */
  private dropInside(key: string): void {
    for (const s of [...this.selected]) if (coveredBy(s, key)) this.selected.delete(s);
  }

  private node(item: CatalogItem, shown?: string): HTMLElement {
    const cat = this.categories.find((c) => c.id === item.category);
    const risky = cat && cat.tier !== "content";
    const cb = h("input", { type: "checkbox", "aria-label": item.key });
    const kids = h("ul", { class: "tree", hidden: true });
    let loaded = false;
    // Folder contents opened below an item show just their own name.
    const label = shown ?? item.key.split("/").pop() ?? item.key;
    const twisty = item.isDirectory
      ? h("button", { class: "twisty", "aria-label": `Expand ${label}`, "aria-expanded": "false" }, "▸")
      : h("span", { class: "twisty" });
    if (item.isDirectory) {
      twisty.addEventListener("click", async () => {
        const open = kids.hidden;
        kids.hidden = !open;
        twisty.textContent = open ? "▾" : "▸";
        twisty.setAttribute("aria-expanded", String(open));
        if (open && !loaded) {
          loaded = true;
          kids.append(h("li", { class: "muted small" }, "Loading…"));
          try {
            // Thumbnails have rows of their own, so they aren't repeated here.
            const own = new Set(this.roots.filter((r) => r.category === "thumbnails").map((r) => r.key));
            const list = rememberSizes((await this.load(item.key)).filter((c) => !own.has(c.key)));
            kids.textContent = "";
            if (!list.length) kids.append(h("li", { class: "muted small" }, "Nothing inside."));
            for (const c of list) kids.append(this.node(c));
            this.refresh();
          } catch (e) {
            loaded = false; // opening it again tries again
            kids.replaceChildren(h("li", { class: "small", role: "alert" }, `Couldn't open this folder: ${errorText(e)}. Close and open it to try again.`));
          }
        }
      });
    }
    cb.addEventListener("change", () => {
      if (cb.checked) {
        this.dropInside(item.key);
        this.selected.add(item.key);
      } else {
        this.selected.delete(item.key);
      }
      this.refresh();
      this.onChange();
    });
    this.rows.set(item.key, { cb });
    // In the category view the category is already the heading above.
    const showCat = cat && this.grouping === "folder";
    return h("li", {},
      h("div", { class: "node" }, twisty, h("label", { class: "row", style: "gap:8px" }, cb, h("span", {}, label)),
        showCat ? h("span", { class: `cat${risky ? " risky" : ""}` }, cat.title) : null,
        h("span", { class: "size" }, `${item.fileCount} file${item.fileCount === 1 ? "" : "s"} · ${bytes(item.bytes)}`)),
      kids);
  }

  refresh(): void {
    for (const [key, r] of this.rows) {
      const covered = this.covered(key);
      r.cb.checked = covered || this.selected.has(key);
      r.cb.disabled = covered;
      r.cb.indeterminate = !r.cb.checked && this.partly(key);
    }
    for (const g of this.groups.values()) {
      const on = g.keys.filter((k) => this.selected.has(k) || this.covered(k)).length;
      const partly = g.keys.some((k) => this.partly(k));
      g.cb.checked = on === g.keys.length;
      g.cb.indeterminate = !g.cb.checked && (on > 0 || partly);
    }
  }

  /** Something inside `key` is picked, but not all of it. */
  private partly(key: string): boolean {
    return [...this.selected].some((s) => coveredBy(s, key));
  }
}
