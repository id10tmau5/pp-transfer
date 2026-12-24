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
  const body = h("div", {});

  const visible = () => changes.filter((c) => !filter || c.displayPath.toLowerCase().includes(filter.toLowerCase()));
  const selectable = (c: ChangeItem) => !c.reverted;

  /** Rows that are undone together (the workspace library) are picked together. */
  const together = new Map<string, number[]>();
  for (const c of changes.filter(selectable)) together.set(c.together, [...(together.get(c.together) ?? []), c.seq]);
  const choose = (list: ChangeItem[], on: boolean) => {
    for (const c of list) for (const s of together.get(c.together) ?? []) on ? chosen.add(s) : chosen.delete(s);
    conflicts = null;
    draw();
  };
  /** Lists opened or closed by hand stay that way. */
  const shown = new Map<string, boolean>();

  const draw = () => {
    if (body.contains(document.activeElement)) redrawInPlace(body, fill);
    else fill();
  };
  const fill = () => {
    body.replaceChildren();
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
      all.checked = open.length > 0 && open.every((c) => chosen.has(c.seq));
      all.indeterminate = !all.checked && open.some((c) => chosen.has(c.seq));
      all.disabled = !open.length;
      all.addEventListener("change", () => { choose(open, all.checked); });
      const total = items.reduce((s, c) => s + c.meta.size, 0);
      const id = `${grouping}|${label}`;
      const list = h("div", { hidden: !(shown.get(id) ?? items.length <= 40) });
      for (const c of items) {
        const cb = h("input", { type: "checkbox" });
        cb.checked = chosen.has(c.seq);
        cb.disabled = !selectable(c);
        cb.addEventListener("change", () => { choose([c], cb.checked); });
        const problem = problems.get(c.seq);
        list.append(h("label", { class: `change-row${c.reverted ? " done" : ""}` }, cb,
          h("div", {}, h("div", { class: "mono small" }, c.displayPath),
            h("div", { class: "small muted" }, KIND[c.kind], c.relinked ? " · links were updated" : "", c.reverted ? " · already undone" : "", !c.originalAvailable && c.kind !== "added" ? " · original missing" : ""),
            problem ? h("div", { class: "small", style: "color:var(--caution)" }, PROBLEM[problem]) : null),
          h("span", { class: "meta" }, c.meta.isDir ? `${c.meta.fileCount} files · ` : "", bytes(c.meta.size), c.meta.modified ? ` · ${when(new Date(c.meta.modified * 1000).toISOString())}` : "")));
      }
      const toggleBtn = h("button", { class: "btn small", "aria-label": `Show or hide ${label}`, onclick: () => { list.hidden = !list.hidden; shown.set(id, !list.hidden); toggleBtn.textContent = list.hidden ? "Show" : "Hide"; } }, list.hidden ? "Show" : "Hide");
      body.append(h("div", { class: "group-head" }, all, h("strong", {}, label), h("span", { class: "muted small" }, `${plural(items.length, "change")} · ${bytes(total)}`), h("span", { style: "margin-left:auto" }, toggleBtn)), list);
    }
    status.textContent = chosen.size ? `${plural(chosen.size, "change")} selected (${bytes(changes.filter((c) => chosen.has(c.seq)).reduce((s, c) => s + c.meta.size, 0))})` : "Nothing selected";
    for (const b of [checkBtn, undoBtn, copyBtn]) (b as HTMLButtonElement).disabled = !chosen.size;
    note.replaceChildren();
    if (conflicts && conflicts.length) note.append(h("div", { class: "adv caution" }, h("strong", {}, `${plural(conflicts.length, "selected change")} need a look`), h("p", { class: "detail" }, "They're marked in the list. You can still undo them; whatever is there now is saved in a new restore point first.")));
    else if (conflicts) note.append(h("div", { class: "success" }, "Checked: nothing selected has changed since the import."));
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
  const check = () => run("Checking", "Comparing the selected files with how the import left them.", async (p) => { conflicts = await api.restoreCheck(id, seqs(), (u) => p.update(u)); draw(); });
  const checkBtn = h("button", { class: "btn", onclick: check }, "Check selected");
  const undoBtn = h("button", { class: "btn primary", onclick: async () => {
    if (app.busy) return;
    if (!conflicts) await check();
    if (!conflicts || !here()) return;
    draw();
    const warn = conflicts.length ? ` ${plural(conflicts.length, "of them has", "of them have")} changed since the import; the current versions are saved first.` : "";
    if (!(await app.confirm(`Undo ${plural(chosen.size, "selected change")} from “${info.title}”? Only these go back; everything else stays as it is. This undo gets its own restore point.${warn}${beforeChangesSentence()}`, "Partial undo", "Undo selected"))) return;
    const failed = await run("Undoing selected changes", "Putting the chosen originals back.", async (p) => { await api.restoreUndo(id, (u) => p.update(u), seqs()); });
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
  const selAll = h("button", { class: "btn small", onclick: () => { choose(visible().filter(selectable), true); } }, "Select all shown");
  const selNone = h("button", { class: "btn small", onclick: () => { chosen.clear(); conflicts = null; draw(); } }, "Clear");

  view.append(
    h("p", {}, h("button", { class: "btn small", onclick: () => app.go("restore") }, "← All restore points")),
    h("h1", {}, "Choose what to restore"),
    h("p", { class: "lead" }, `${info.title} · ${when(info.createdAt)}. Pick individual files, folders or whole groups. Undo puts only those back; Copy out puts copies in a folder of your choice so you can look first, without changing anything.`),
    h("div", { class: "row", style: "gap:10px;flex-wrap:wrap" }, h("span", {}, "Group by "), groupSel, search, selAll, selNone),
    h("div", { class: "row", style: "position:sticky;top:0;background:var(--bg);padding:10px 0;z-index:2;gap:10px" }, status, h("span", { style: "margin-left:auto" }), checkBtn, copyBtn, undoBtn),
    note, beforeChanges(), body);
  draw();
}
