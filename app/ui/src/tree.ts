// =============================================================================
// File        : tree.ts
// Project     : Roadie for ProPresenter (https://github.com/id10tmau5/roadie-for-propresenter)
// Description : Advanced-mode chooser: every item, expandable down to single
//               files, with nothing ticked to start with. Ticking a folder
//               covers everything inside it.
// Author      : Rocky Cooper (id10tmau5)
// Version     : 1.0.0
// Created     : 2026-12-21
// License     : MIT
// =============================================================================

import { CatalogItem, CategoryInfo } from "./api.js";
import { bytes, h } from "./dom.js";

export class SelectionTree {
  readonly el: HTMLElement;
  private rows = new Map<string, { cb: HTMLInputElement }>();

  constructor(
    private roots: CatalogItem[],
    private selected: Set<string>,
    private categories: CategoryInfo[],
    private load: (key: string) => Promise<CatalogItem[]>,
    private onChange: () => void,
  ) {
    this.el = h("ul", { class: "tree", role: "tree" });
    for (const r of roots) this.el.append(this.node(r));
    this.refresh();
  }

  private covered(key: string): boolean {
    for (const s of this.selected) if (key !== s && key.startsWith(`${s}/`)) return true;
    return false;
  }

  private node(item: CatalogItem): HTMLElement {
    const cat = this.categories.find((c) => c.id === item.category);
    const risky = cat && cat.tier !== "content";
    const cb = h("input", { type: "checkbox", "aria-label": item.key });
    const kids = h("ul", { class: "tree", role: "group", hidden: true });
    let loaded = false;
    const twisty = h("button", { class: "twisty", "aria-label": "Expand", "aria-expanded": "false" }, item.isDirectory ? "▸" : "");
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
            const list = await this.load(item.key);
            kids.textContent = "";
            if (!list.length) kids.append(h("li", { class: "muted small" }, "Nothing inside."));
            for (const c of list) kids.append(this.node(c));
            this.refresh();
          } catch (e) {
            kids.textContent = String(e);
          }
        }
      });
    }
    cb.addEventListener("change", () => {
      if (cb.checked) {
        for (const s of [...this.selected]) if (s.startsWith(`${item.key}/`)) this.selected.delete(s);
        this.selected.add(item.key);
      } else {
        this.selected.delete(item.key);
      }
      this.refresh();
      this.onChange();
    });
    this.rows.set(item.key, { cb });
    const name = item.key.split("/").slice(1).join("/") || item.key;
    const label = item.key.split("/").length <= 2 ? item.key : name.split("/").pop() ?? name;
    return h("li", { role: "treeitem" },
      h("div", { class: "node" }, twisty, h("label", { class: "row", style: "gap:8px" }, cb, h("span", {}, label)),
        cat ? h("span", { class: `cat${risky ? " risky" : ""}` }, cat.title) : null,
        h("span", { class: "size" }, `${item.fileCount} file${item.fileCount === 1 ? "" : "s"} · ${bytes(item.bytes)}`)),
      kids);
  }

  refresh(): void {
    for (const [key, r] of this.rows) {
      const covered = this.covered(key);
      r.cb.checked = covered || this.selected.has(key);
      r.cb.disabled = covered;
    }
  }

  get rootItems(): CatalogItem[] {
    return this.roots;
  }
}
