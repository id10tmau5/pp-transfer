// =============================================================================
// File        : restorepick.ts
// Project     : Roadie for ProPresenter (https://github.com/id10tmau5/roadie-pp)
// Description : Partial restore: pick changes (grouped many ways), check them,
//               undo just those, or copy originals out for inspection.
// Author      : Rocky Cooper (id10tmau5)
// Version     : 1.0.0
// Created     : 2026-12-21
// License     : MIT
// =============================================================================

import { api, ChangeItem, Conflict, pick, RestorePointInfo } from "./api.js";
import { bytes, errorBox, h, plural, ProgressPanel, redrawInPlace, when } from "./dom.js";
import { beforeChanges, beforeChangesSentence } from "./disclaimer.js";
import { app } from "./state.js";

/** Ways to group the list. Each returns a group label for a change. */
const GROUPINGS: { id: string; label: string; key: (c: ChangeItem) => string }[] = [
  { id: "item", label: "Show / item", key: (c) => c.item ?? c.fileName },
  { id: "category", label: "Category", key: (c) => c.category ?? "Other" },
  { id: "folder", label: "Folder", key: (c) => c.displayPath.split("/").slice(0, -1).join("/") || "(top level)" },
  { id: "kind", label: "Type of change", key: (c) => KIND[c.kind] },
  { id: "drive", label: "Original drive", key: (c) => c.meta.drive || "Unknown drive" },
  { id: "created", label: "Created (date)", key: (c) => day(c.meta.created) },
  { id: "modified", label: "Last modified (date)", key: (c) => day(c.meta.modified) },
  { id: "ext", label: "File type", key: (c) => (c.meta.isDir ? "Folders" : c.extension ? `.${c.extension}` : "No extension") },
  { id: "size", label: "Size", key: (c) => sizeBucket(c.meta.size) },
  { id: "owner", label: "Owner (best effort)", key: (c) => c.meta.owner ?? "Unknown owner" },
];

const KIND: Record<string, string> = {
  replaced: "Replaced by the import",
  removed: "Removed (clear and replace)",
  added: "Added by the import",
  folderRemoved: "Folder removed",
  preferences: "Preferences",
  fontRegistration: "Font registration",
};

function day(unix: number | null): string {
  return unix ? new Date(unix * 1000).toLocaleDateString() : "Unknown date";
}

function sizeBucket(n: number): string {
  if (n < 1 << 20) return "Under 1 MB";
  if (n < 100 << 20) return "1–100 MB";
  if (n < 1 << 30) return "100 MB – 1 GB";
  return "Over 1 GB";
}

const PROBLEM: Record<Conflict["problem"], string> = {
  changedSinceImport: "Edited since the import. Undoing it loses those edits (the current version is kept in the new restore point).",
  removedSinceImport: "Deleted since the import.",
  originalMissing: "The saved original is missing from the restore point.",
};

/** Rows added to a long list at a time. */
const PAGE = 500;

/** Opens the picker for one restore point. */
export async function renderPicker(view: HTMLElement, id: string): Promise<void> {
  const here = app.screen();
  let data: { info: RestorePointInfo; changes: ChangeItem[] };
  try {
    data = await api.restoreContents(id);
    if (!here()) return;
  } catch (e) {
    if (!here()) return;
    view.append(errorBox("Couldn't read this restore point", e));
    return;
  }
  const { info, changes } = data;
  const chosen = new Set<number>();
  let grouping = "item";
  let filter = "";
  let conflicts: Conflict[] | null = null;
  const body = h("div", { class: "pick-list" });

  const visible = () => changes.filter((c) => !filter || c.displayPath.toLowerCase().includes(filter.toLowerCase()));
  const selectable = (c: ChangeItem) => !c.reverted;

  /** Rows that are undone together (the workspace library) are picked together. */
  const together = new Map<string, number[]>();
  for (const c of changes.filter(selectable)) together.set(c.together, [...(together.get(c.together) ?? []), c.seq]);
  const choose = (list: ChangeItem[], on: boolean) => {
    for (const c of list) for (const s of together.get(c.together) ?? []) on ? chosen.add(s) : chosen.delete(s);
    // Marks and notes from an earlier check no longer fit.
    if (conflicts) return recheck(null);
    mark();
  };
  const recheck = (found: Conflict[] | null) => {
    conflicts = found;
    draw();
  };
  /** Lists opened or closed by hand stay that way. */
  const shown = new Map<string, boolean>();
  /** The boxes on screen: ticking one only updates these. */
  let boxes: { box: HTMLInputElement; seq: number }[] = [];
  let heads: { box: HTMLInputElement; items: ChangeItem[] }[] = [];

  const draw = () => {
    if (body.contains(document.activeElement)) redrawInPlace(body, fill);
    else fill();
  };

  /** Brings every box and the total up to date with what's chosen. */
  const mark = () => {
    for (const b of boxes) b.box.checked = chosen.has(b.seq);
    for (const { box, items } of heads) {
      const on = items.filter((c) => chosen.has(c.seq)).length;
      box.checked = on > 0 && on === items.length;
      box.indeterminate = on > 0 && on < items.length;
      box.disabled = !items.length;
    }
    status.textContent = chosen.size ? `${plural(chosen.size, "change")} selected (${bytes(changes.filter((c) => chosen.has(c.seq)).reduce((s, c) => s + c.meta.size, 0))})` : "Nothing selected";
    for (const b of [checkBtn, undoBtn, copyBtn]) (b as HTMLButtonElement).disabled = !chosen.size;
    note.replaceChildren();
    if (conflicts && conflicts.length) note.append(h("div", { class: "adv caution" }, h("strong", {}, `${plural(conflicts.length, "selected change")} ${conflicts.length === 1 ? "needs" : "need"} a look`), h("p", { class: "detail" }, "They're marked in the list. You can still undo them; whatever is there now is saved in a new restore point first.")));
    else if (conflicts) note.append(h("div", { class: "success" }, "Checked: nothing selected has changed since the import."));
  };

  const row = (c: ChangeItem, problems: Map<number, Conflict["problem"]>) => {
    const cb = h("input", { type: "checkbox" });
    cb.disabled = !selectable(c);
    cb.addEventListener("change", () => { choose([c], cb.checked); });
    boxes.push({ box: cb, seq: c.seq });
    const problem = problems.get(c.seq);
    return h("label", { class: `change-row${c.reverted ? " done" : ""}` }, cb,
      h("div", {}, h("div", { class: "mono small" }, c.displayPath),
        h("div", { class: "small muted" }, KIND[c.kind], c.relinked ? " · links were updated" : "", c.reverted ? " · already undone" : "", !c.originalAvailable && c.kind !== "added" ? " · original missing" : ""),
        problem ? h("div", { class: "small", style: "color:var(--caution)" }, PROBLEM[problem]) : null),
      h("span", { class: "meta" }, c.meta.isDir ? `${plural(c.meta.fileCount, "file")} · ` : "", bytes(c.meta.size), c.meta.modified ? ` · ${when(new Date(c.meta.modified * 1000).toISOString())}` : ""));
  };

  const fill = () => {
    body.replaceChildren();
    boxes = [];
    heads = [];
    const problems = new Map(conflicts?.map((x) => [x.seq, x.problem]));
    const g = GROUPINGS.find((x) => x.id === grouping)!;
    const groups = new Map<string, ChangeItem[]>();
    for (const c of visible()) {
      const k = g.key(c);
      if (!groups.has(k)) groups.set(k, []);
      groups.get(k)!.push(c);
    }
    for (const [label, items] of [...groups.entries()].sort((a, b) => a[0].localeCompare(b[0]))) {
      const open = items.filter(selectable);
      const all = h("input", { type: "checkbox", "aria-label": `Select all in ${label}` });
      all.addEventListener("change", () => { choose(open, all.checked); });
      heads.push({ box: all, items: open });
      const total = items.reduce((s, c) => s + c.meta.size, 0);
      const id = `${grouping}|${label}`;
      const list = h("div", { hidden: !(shown.get(id) ?? items.length <= 40) });
      // Rows are only made for open lists, a page at a time.
      let made = 0;
      const more = h("button", { class: "btn small more", onclick: () => { page(); mark(); } });
      const page = () => {
        list.append(...items.slice(made, made + PAGE).map((c) => row(c, problems)));
        made = Math.min(items.length, made + PAGE);
        if (made < items.length) {
          more.textContent = `Show more (${items.length - made} left)`;
          list.append(more);
        } else more.remove();
      };
      if (!list.hidden) page();
      const toggleBtn = h("button", { class: "btn small", "aria-label": `Show or hide ${label}`, "aria-expanded": String(!list.hidden), onclick: () => {
        list.hidden = !list.hidden;
        shown.set(id, !list.hidden);
        toggleBtn.textContent = list.hidden ? "Show" : "Hide";
        toggleBtn.setAttribute("aria-expanded", String(!list.hidden));
        if (!made) { page(); mark(); }
      } }, list.hidden ? "Show" : "Hide");
      body.append(h("div", { class: "group-head" }, all, h("strong", {}, label), h("span", { class: "muted small" }, `${plural(items.length, "change")} · ${bytes(total)}`), h("span", { style: "margin-left:auto" }, toggleBtn)), list);
    }
    mark();
  };

  const seqs = () => [...chosen].sort((a, b) => a - b);
  const status = h("strong", {});
  const note = h("div", {});
  /** Runs a job with a progress panel. A failure is shown, and returned so
   *  the next screen can show it too. */
  const run = async (title: string, text: string, job: (p: ProgressPanel) => Promise<void>): Promise<HTMLElement | null> => {
    if (app.busy) return null;
    view.querySelectorAll(":scope > .error").forEach((e) => e.remove());
    const panel = new ProgressPanel(title, text, true);
    view.prepend(panel.el);
    app.busy = true;
    try {
      await job(panel);
      return null;
    } catch (e) {
      const box = errorBox(`${title} didn't finish`, e);
      view.prepend(box);
      return box;
    } finally {
      app.busy = false;
      panel.el.remove();
    }
  };
  const check = async (picked = seqs()) => {
    // What's being checked can't change meanwhile.
    controls().forEach((e) => e.toggleAttribute("inert", true));
    let found: Conflict[] | null = null;
    try {
      await run("Checking", "Comparing the selected files with how the import left them.", async (p) => { found = await api.restoreCheck(id, picked, (u) => p.update(u)); });
    } finally {
      controls().forEach((e) => e.toggleAttribute("inert", false));
    }
    if (found && here()) recheck(found);
  };
  const checkBtn = h("button", { class: "btn", onclick: () => check() }, "Check selected");
  const undoBtn = h("button", { class: "btn primary", onclick: async () => {
    if (app.busy) return;
    // These, and only these, are checked, asked about and undone.
    const picked = seqs();
    if (!conflicts) await check(picked);
    const found = conflicts as Conflict[] | null;
    if (!found || !here()) return;
    controls().forEach((e) => e.toggleAttribute("inert", true));
    const warn = found.length ? ` ${plural(found.length, "of them has", "of them have")} changed since the import; the current versions are saved first.` : "";
    const sure = await app.confirm(`Undo ${plural(picked.length, "selected change")} from “${info.title}”? Only these go back; everything else stays as it is. This undo gets its own restore point.${warn}${beforeChangesSentence()}`, "Partial undo", "Undo selected");
    if (!sure) return controls().forEach((e) => e.toggleAttribute("inert", false));
    const failed = await run("Undoing selected changes", "Putting the chosen originals back.", async (p) => { await api.restoreUndo(id, (u) => p.update(u), picked); });
    await app.refresh();
    void app.go("restore", failed ?? undefined);
  } }, "Undo selected…");
  const copyBtn = h("button", { class: "btn", onclick: async () => {
    const folder = await pick.folder("Copy the selected originals to…");
    if (!folder) return;
    const withCurrent = await pick.ask("Also copy the current versions next to the originals (a “before” and “after” folder) so you can compare them side by side?", "Include current versions?", "Yes, include them");
    await run("Copying", "Copying originals out for inspection. Nothing in ProPresenter is touched.", async (p) => {
      const r = await api.restoreCopy(id, seqs(), folder, withCurrent, (u) => p.update(u));
      view.prepend(h("div", { class: "success" }, h("strong", {}, `Copied ${plural(r.originals, "original")}${r.current ? ` and ${plural(r.current, "current version")}` : ""} (${bytes(r.bytes)}).`),
        h("p", { class: "mono small" }, r.folder), h("button", { class: "btn", onclick: () => api.reveal(r.folder) }, "Show folder")));
    });
  } }, "Copy out for inspection…");

  const groupSel = h("select", { "aria-label": "Group by" }, GROUPINGS.map((g) => h("option", { value: g.id }, g.label)));
  groupSel.addEventListener("change", () => { grouping = groupSel.value; draw(); });
  const search = h("input", { type: "search", "aria-label": "Filter by name or path", placeholder: "Filter by name or path", style: "flex:1;min-width:200px" });
  search.addEventListener("input", () => { filter = search.value; draw(); });
  /** Everything that changes what's chosen. */
  const controls = () => view.querySelectorAll<HTMLElement>(".pick-tools, .pick-list");
  const selAll = h("button", { class: "btn small", onclick: () => { choose(visible().filter(selectable), true); } }, "Select all shown");
  const selNone = h("button", { class: "btn small", onclick: () => { chosen.clear(); recheck(null); } }, "Clear");

  view.append(
    h("p", {}, h("button", { class: "btn small", onclick: () => app.go("restore") }, "← All restore points")),
    h("h1", {}, "Choose what to restore"),
    h("p", { class: "lead" }, `${info.title} · ${when(info.createdAt)}. Pick individual files, folders or whole groups. Undo puts only those back; Copy out puts copies in a folder of your choice so you can look first, without changing anything.`),
    h("div", { class: "row pick-tools" }, h("span", {}, "Group by "), groupSel, search, selAll, selNone),
    h("div", { class: "row", style: "position:sticky;top:0;background:var(--bg);padding:10px 0;z-index:2;gap:10px" }, status, h("span", { style: "margin-left:auto" }), checkBtn, copyBtn, undoBtn),
    note, beforeChanges(), body);
  draw();
}
