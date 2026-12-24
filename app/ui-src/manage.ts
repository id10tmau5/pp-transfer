// =============================================================================
// File        : manage.ts
// Project     : Roadie for ProPresenter (https://github.com/id10tmau5/roadie-pp)
// Description : Home, restore points, readiness, fleet, systems, profiles
//               and settings screens.
// Author      : Rocky Cooper (id10tmau5)
// Version     : 1.0.0
// Created     : 2026-12-21
// License     : MIT
// =============================================================================

import { api, KnownSystem, pick, Profile, Settings } from "./api.js";
import { bytes, clear, errorBox, h, ProgressPanel, toggle, when } from "./dom.js";
import { aboutSection, beforeChanges, beforeChangesSentence } from "./disclaimer.js";
import { renderPicker } from "./restorepick.js";
import { app, namesTier, Route } from "./state.js";

// MARK: - Home -----------------------------------------------------------------------------------

function homeCard(route: Route, title: string, text: string): HTMLElement {
  return h("button", { class: "card big", onclick: () => app.go(route) }, h("strong", {}, title), h("span", { class: "muted" }, text));
}

export function renderHome(view: HTMLElement): void {
  const i = app.i;
  if (i.interrupted.length) {
    const undo = i.interrupted.every((r) => r.reason !== "import");
    view.append(h("div", { class: "banner", role: "alert" }, h("strong", {}, undo ? "An undo was interrupted" : "An import was interrupted"),
      h("p", {}, undo ? "The computer may have restarted or lost power during an undo. Finish it to put the rest of the originals back."
        : "The computer may have restarted or lost power during an import. Undo it to put everything back exactly as it was."),
      h("button", { class: "btn primary", onclick: () => app.go("restore") }, "Open restore points")));
  }
  view.append(h("p", { class: "muted small", style: "margin:0" }, "This computer"), h("h1", {}, i.system.computerName),
    h("p", { class: "lead" }, `Move ProPresenter shows between computers with verified archives, restore points and one-click undo. ProPresenter ${i.system.proPresenter ? i.system.proPresenter.version : "wasn't found"} on ${i.system.osName} ${i.system.osVersion}.`));
  view.append(h("div", { class: "grid2" },
    homeCard("export", "Export a show", "Package what this computer has into a verified archive for a cloud folder, a USB drive or any folder."),
    homeCard("import", "Import a show", "Bring an archive in, see exactly what changes, and undo it any time."),
    homeCard("readiness", "Is this computer ready?", "Updates, backups, cloud folders, Bibles and NDI. Read-only checks."),
    homeCard("restore", "Restore points", "Every import makes one. Undo an import, or undo an undo.")));
  view.append(h("h2", {}, "ProPresenter folders on this computer"), h("div", { class: "kv card" },
    h("div", {}, "Data folder"), h("div", { class: "mono" }, i.locations.docs),
    h("div", {}, "Support folder"), h("div", { class: "mono" }, i.locations.support),
    h("div", {}, "Preferences"), h("div", { class: "mono" }, i.locations.prefs ?? (i.locations.platform === "windows" ? `${i.locations.support}\\Preferences` : "Not used on this system"))));
}

// MARK: - Restore points ---------------------------------------------------------------------------

export async function renderRestore(view: HTMLElement): Promise<void> {
  view.append(h("h1", {}, "Restore points"), h("p", { class: "lead" }, "Each import saves what it replaced before changing anything. Undo puts it all back, and the undo gets its own restore point so it can be undone too. Restore points are never deleted automatically."), beforeChanges());
  const here = app.screen();
  const list = await api.restoreList();
  if (!here()) return;
  if (!list.length) {
    view.append(h("p", { class: "muted" }, "No restore points yet."));
    return;
  }
  const status = (s: string) => ({ inProgress: ["Interrupted", "bad"], committed: ["Active", "ok"], reverted: ["Undone", ""], rolledBack: ["Rolled back", ""], partlyReverted: ["Partly undone", "ok"] } as Record<string, string[]>)[s] ?? [s, ""];
  const table = h("table", {}, h("thead", {}, h("tr", {}, h("th", {}, "When"), h("th", {}, "What"), h("th", {}, "Changes"), h("th", {}, "Size"), h("th", {}, "Status"), h("th", {}, ""))));
  const body = h("tbody", {});
  for (const { info, bytes: size } of list) {
    const [label, cls] = status(info.status);
    const finish = info.status === "inProgress" && info.reason !== "import";
    const undoable = info.status === "committed" || info.status === "inProgress" || info.status === "partlyReverted";
    body.append(h("tr", {},
      h("td", {}, when(info.createdAt)),
      h("td", {}, info.title, info.sourceSummary ? h("div", { class: "muted small" }, info.sourceSummary) : null, h("div", { class: "muted small mono" }, info.id)),
      h("td", {}, String(info.changeCount)), h("td", {}, bytes(size)),
      h("td", {}, h("span", { class: `tag ${cls}` }, label)),
      h("td", {}, h("div", { class: "row" },
        undoable ? h("button", { class: "btn primary", onclick: async () => {
          const question = finish ? `Finish “${info.title}”? It was interrupted, so some originals aren't back yet.` : `Undo “${info.title}”? Everything it changed goes back to how it was.`;
          if (!(await app.confirm(`${question}${beforeChangesSentence()}`, finish ? "Finish the undo" : "Undo", finish ? "Finish" : "Undo"))) return;
          const panel = new ProgressPanel("Undoing", "Putting the originals back.", false);
          view.prepend(panel.el);
          app.busy = true;
          let failed: HTMLElement | undefined;
          try { await api.restoreUndo(info.id, (u) => panel.update(u)); } catch (e) { failed = errorBox("Undo didn't finish", e); } finally { app.busy = false; }
          await app.refresh();
          void app.go("restore", failed);
        } }, finish ? "Finish the undo" : info.status === "inProgress" ? "Roll back" : info.status === "partlyReverted" ? "Undo the rest" : "Undo all") : null,
        info.status !== "inProgress" ? h("button", { class: "btn", onclick: () => { clear(view); void renderPicker(view, info.id); } }, undoable ? "Choose items…" : "Browse / copy out…") : null,
        info.status !== "inProgress" ? h("button", { class: "btn danger", onclick: async () => {
          if (!(await app.confirm(`Permanently delete restore point ${info.id}? You won't be able to undo “${info.title}” afterwards.`, "Delete restore point", "Delete"))) return;
          try { await api.restoreDelete(info.id); } catch (e) { view.prepend(errorBox("Couldn't delete", e)); return; }
          app.go("restore");
        } }, "Delete") : null))));
  }
  table.append(body);
  view.append(table);
}

// MARK: - Readiness --------------------------------------------------------------------------------

const SKIPPABLE = new Set(["osUpdates", "proPresenterUpdates", "backups", "cloudFolders", "ndi", "planningCenter", "bibles"]);

export async function renderReadiness(view: HTMLElement): Promise<void> {
  view.append(h("h1", {}, "Readiness"), h("p", { class: "lead" }, "Roadie only reads these settings. It never changes them; each item says where you can change it yourself."));
  const busy = h("p", { class: "muted" }, "Checking…");
  view.append(busy);
  const here = app.screen();
  const r = await api.readiness();
  if (!here()) return;
  busy.remove();
  const tag = (s: string) => ({ attention: "bad", unknown: "warn", info: "", ok: "ok", skipped: "" } as Record<string, string>)[s] ?? "";
  const word = (s: string) => ({ attention: "Needs attention", unknown: "Couldn't tell", info: "FYI", ok: "OK", skipped: "Skipped" } as Record<string, string>)[s] ?? s;
  for (const item of r.items) {
    const card = h("div", { class: "card" }, h("div", { class: "row" }, h("h3", { style: "margin:0" }, item.title), item.check === "license" ? h("span", { class: "exp" }, "experimental") : null, h("span", { class: "spacer" }), h("span", { class: `tag ${tag(item.status)}` }, word(item.status))),
      h("p", {}, item.summary), item.detail ? h("p", { class: "muted small", style: "white-space:pre-wrap" }, item.detail) : null,
      item.howToChange ? h("p", { class: "small" }, "Change it in: ", item.howToChange) : null);
    if (SKIPPABLE.has(item.check)) {
      card.append(toggle("Skip this check on this computer", app.i.settings.skippedChecks.includes(item.check), async (on) => {
        const s: Settings = structuredClone(app.i.settings);
        s.skippedChecks = on ? [...new Set([...s.skippedChecks, item.check])] : s.skippedChecks.filter((c) => c !== item.check);
        await api.saveSettings(s);
        await app.refresh();
        app.go("readiness");
      }));
    }
    view.append(card);
  }
  view.append(h("p", { class: "muted small" }, `Checked ${when(r.capturedAt)}.`));
}

// MARK: - Fleet ------------------------------------------------------------------------------------

export function renderFleet(view: HTMLElement): void {
  view.append(h("h1", {}, "Fleet"), h("p", { class: "lead" }, "Save a snapshot on each computer that runs the show (Mac or Windows), then line them up to spot differences in versions, fonts, Bibles, screens, audio and update settings."));
  const nick = h("input", { "aria-label": "Nickname", placeholder: "Nickname, e.g. “Portable rig”" });
  const out = h("div", {});
  view.append(h("div", { class: "question" }, h("h3", {}, "Snapshot this computer"), h("div", { class: "row" }, nick,
    h("button", { class: "btn primary", onclick: async () => {
      const folder = await pick.folder("Save the snapshot where? (Cancel uses Roadie's own folder)");
      try {
        const p = await api.fleetSnapshot(nick.value.trim() || null, folder);
        out.replaceChildren(h("div", { class: "success" }, "Saved ", h("span", { class: "mono" }, p), " ", h("button", { class: "btn", onclick: () => api.reveal(p) }, "Show")));
      } catch (e) { out.replaceChildren(errorBox("Couldn't save the snapshot", e)); }
    } }, "Save snapshot")), out));
  const table = h("div", {});
  view.append(h("div", { class: "question" }, h("h3", {}, "Compare computers"),
    h("button", { class: "btn", onclick: async () => {
      const files = await pick.files("Choose two or more snapshots", ["roadiesystem"], "Roadie system snapshot");
      if (files.length < 2) return;
      try {
        const v = await api.fleetCompare(files);
        table.replaceChildren(
          h("table", {}, h("thead", {}, h("tr", {}, h("th", {}, ""), v.names.map((n) => h("th", {}, n)))),
            h("tbody", {}, v.rows.map((r) => h("tr", { class: r.differs ? "differs" : "" }, h("td", {}, r.differs ? "⚠ " : "", r.title), r.values.map((x) => h("td", { class: "small" }, x)))))),
          h("p", {}, h("button", { class: "btn", onclick: async () => { const p = await pick.save("Save comparison", "fleet-drift.md", ["md"]); if (p) await api.saveText(p, v.markdown); } }, "Save as Markdown…")));
      } catch (e) { table.replaceChildren(errorBox("Couldn't compare", e)); }
    } }, "Choose snapshots…"), table));
  view.append(h("div", { class: "question" }, h("h3", {}, "Folder layout report"), h("p", { class: "help" }, "Counts, file types and sizes only. Names you or your team chose are replaced with short codes, and file contents are never included, so it's fine to share for support."),
    h("button", { class: "btn", onclick: async () => {
      const panel = new ProgressPanel("Building report", "Reading only.");
      view.append(panel.el);
      try {
        const text = await api.layoutReport((u) => panel.update(u));
        panel.el.remove();
        const p = await pick.save("Save layout report", "propresenter-layout.md", ["md"]);
        if (p) await api.saveText(p, text);
      } catch (e) { panel.el.replaceWith(errorBox("Couldn't build the report", e)); }
    } }, "Create report…")));
}

// MARK: - Systems ----------------------------------------------------------------------------------

export async function renderSystems(view: HTMLElement): Promise<void> {
  view.append(h("h1", {}, "Systems"), h("p", { class: "lead" }, "Computers Roadie has seen: this one, and the sources of archives you've opened. “Trusted” only hides the unfamiliar-source note; every safety check still runs."));
  const here = app.screen();
  const list = await api.systems();
  if (!here()) return;
  if (!list.length) view.append(h("p", { class: "muted" }, "None yet."));
  for (const s of list) view.append(systemCard(s));
}

function systemCard(s: KnownSystem): HTMLElement {
  const edit: KnownSystem = structuredClone(s);
  const nick = h("input", { value: edit.nickname, "aria-label": "Nickname" });
  nick.addEventListener("input", () => { edit.nickname = nick.value; });
  const role = h("select", { "aria-label": "Role" }, ["main", "secondary", "portable", "backup", "other"].map((r) => h("option", { value: r }, r[0].toUpperCase() + r.slice(1))));
  role.value = edit.role;
  role.addEventListener("change", () => { edit.role = role.value as KnownSystem["role"]; });
  const notes = h("textarea", { "aria-label": "Notes", placeholder: "Notes" }, edit.notes);
  notes.addEventListener("input", () => { edit.notes = notes.value; });
  const saved = h("span", { class: "muted small" });
  const snap = edit.snapshot;
  return h("div", { class: "card" },
    h("div", { class: "row" }, h("h3", { style: "margin:0" }, edit.nickname || "Unnamed"), edit.isThisComputer ? h("span", { class: "tag ok" }, "this computer") : null, edit.favorite ? h("span", { class: "tag" }, "★ favorite") : null),
    snap ? h("p", { class: "muted small" }, `${snap.osName} ${snap.osVersion} · ProPresenter ${snap.proPresenter?.version ?? "not found"} · ${snap.hardwareModel} · last seen ${when(edit.lastSeen)}`) : null,
    h("div", { class: "row" }, h("span", {}, "Nickname "), nick, h("span", {}, "Role "), role),
    h("div", { class: "row", style: "margin:8px 0" },
      toggle("Favorite", edit.favorite, (on) => { edit.favorite = on; }),
      toggle("Trusted", edit.trusted, (on) => { edit.trusted = on; }),
      toggle("Wired the same as this computer", edit.sameSetupAsThis, (on) => { edit.sameSetupAsThis = on; })),
    notes,
    h("div", { class: "row" }, h("button", { class: "btn primary", onclick: async () => { await api.systemUpdate(edit); saved.textContent = "Saved."; } }, "Save"), saved));
}

// MARK: - Profiles ---------------------------------------------------------------------------------

export async function renderProfiles(view: HTMLElement): Promise<void> {
  view.append(h("h1", {}, "Profiles"), h("p", { class: "lead" }, "Saved choices for exports, imports, or an export/import pair. Save them on the Review step of an export or import, and keep a copy in a cloud folder to use on another computer."));
  view.append(h("div", { class: "row" },
    h("button", { class: "btn", onclick: async () => {
      const p = await pick.file("Choose a profile", ["roadieprofile"], "Roadie profile");
      if (!p) return;
      try { await api.profileImport(p); app.go("profiles"); } catch (e) { view.append(errorBox("Couldn't use that profile", e)); }
    } }, "Add a profile file…")));
  const here = app.screen();
  const list = await api.profiles();
  if (!here()) return;
  if (!list.length) {
    view.append(h("p", { class: "muted" }, "No profiles yet."));
    return;
  }
  const exports = list.filter((p) => p.export);
  const imports = list.filter((p) => p.import);
  for (const p of list) view.append(profileCard(p));
  if (exports.length && imports.length) {
    const ex = h("select", { "aria-label": "Export profile" }, exports.map((p) => h("option", { value: p.id }, p.name)));
    const im = h("select", { "aria-label": "Import profile" }, imports.map((p) => h("option", { value: p.id }, p.name)));
    const name = h("input", { "aria-label": "Pair name", placeholder: "Pair name" });
    view.append(h("div", { class: "question" }, h("h3", {}, "Make an export/import pair"), h("div", { class: "row" }, ex, im, name,
      h("button", { class: "btn primary", onclick: async () => {
        const e = exports.find((p) => p.id === ex.value)!;
        const i = imports.find((p) => p.id === im.value)!;
        if (!name.value.trim()) return;
        await api.profileSave({ schemaVersion: 1, id: "", name: name.value.trim(), kind: "pair", createdAt: "", createdOn: "", export: e.export, import: i.import }, null);
        app.go("profiles");
      } }, "Save pair"))));
  }
}

function profileCard(p: Profile): HTMLElement {
  return h("div", { class: "card" }, h("div", { class: "row" }, h("h3", { style: "margin:0" }, p.name), h("span", { class: "tag" }, p.kind), h("span", { class: "spacer" }),
    p.export ? h("button", { class: "btn primary", onclick: () => { app.exportProfile = { name: p.name, choices: p.export! }; app.go("export"); } }, "Export with this") : null,
    p.import ? h("button", { class: "btn primary", onclick: () => { app.importProfile = { name: p.name, choices: p.import! }; app.go("import"); } }, "Import with this") : null,
    h("button", { class: "btn", onclick: async () => { const f = await pick.folder("Save a copy where?"); if (f) { const out = await api.profileSave(p, f); if (out) api.reveal(out); } } }, "Save a copy…"),
    h("button", { class: "btn danger", onclick: async () => { if (await app.confirm(`Delete the profile “${p.name}”?`, "Delete profile", "Delete")) { await api.profileDelete(p); app.go("profiles"); } } }, "Delete")),
    h("p", { class: "muted small" }, `Created ${when(p.createdAt)} on ${p.createdOn}`),
    p.export ? h("p", { class: "small" }, `Export: ${p.export.categories?.join(", ") ?? `${p.export.selection.length} item(s)`}${p.export.alsoZip ? " + zip" : ""}`) : null,
    p.import ? h("p", { class: "small" }, `Import: ${p.import.categories.join(", ")}${p.import.includeSetup && !namesTier(p.import.categories, "setup") ? " + setup" : ""}${p.import.includePreferences && !namesTier(p.import.categories, "preferences") ? " + preferences" : ""}; existing files: ${p.import.defaultPolicy ?? "ask"}`) : null);
}

// MARK: - Settings ---------------------------------------------------------------------------------

export function renderSettings(view: HTMLElement): void {
  const s: Settings = structuredClone(app.i.settings);
  const save = async () => {
    try { await api.saveSettings(s); await app.refresh(); status.textContent = "Saved."; } catch (e) { status.textContent = String(e); }
  };
  const status = h("span", { class: "muted small", role: "status" });
  view.append(h("h1", {}, "Settings"), h("p", { class: "lead" }, "These apply to this computer only."));

  view.append(h("div", { class: "question" }, h("h3", {}, "Safety"),
    toggle("Re-read and verify every file after writing (recommended)", s.engine.verifyAfterWrite, (on) => { s.engine.verifyAfterWrite = on; void save(); }), h("br", {}),
    toggle("Record this computer's hardware ID in archives (helps trace origin)", s.engine.includeHardwareId, (on) => { s.engine.includeHardwareId = on; void save(); }), h("br", {}),
    toggle("Record installed font families in archives (spots missing fonts)", s.engine.includeFontInventory, (on) => { s.engine.includeFontInventory = on; void save(); }), h("br", {}),
    toggle("Show the rehearsal reminder after imports", s.rehearsalReminder, (on) => { s.rehearsalReminder = on; void save(); })));

  const exp = h("div", { class: "question" }, h("h3", {}, "Experimental features"), h("p", { class: "help" }, "Off unless you turn them on. They work in testing but haven't been proven on many real-world shows yet."));
  for (const e of app.i.experimental) {
    exp.append(h("div", { style: "margin:10px 0" }, toggle(e.title, !!s.experimental[e.id], (on) => { s.experimental[e.id] = on; void save(); }, true), h("div", { class: "muted small" }, e.summary)));
  }
  view.append(exp);

  const folderRow = (label: string, value: string | null, set: (v: string | null) => void) => h("div", { class: "row", style: "margin:6px 0" }, h("span", { style: "min-width:190px" }, label), h("span", { class: "mono small" }, value ?? "Automatic"),
    h("button", { class: "btn", onclick: async () => { const p = await pick.folder(label); if (p) { set(p); await save(); app.go("settings"); } } }, "Choose…"),
    value ? h("button", { class: "btn", onclick: async () => { set(null); await save(); app.go("settings"); } }, "Reset") : null);
  view.append(h("div", { class: "question" }, h("h3", {}, "Folders"),
    folderRow("ProPresenter data folder", s.customDocsFolder, (v) => { s.customDocsFolder = v; }),
    folderRow("ProPresenter support folder", s.customSupportFolder, (v) => { s.customSupportFolder = v; }),
    folderRow("Default export folder", s.defaultExportFolder, (v) => { s.defaultExportFolder = v; }),
    h("div", { class: "row", style: "margin-top:10px" }, h("button", { class: "btn", onclick: () => api.reveal(app.i.dataFolder) }, "Show Roadie's folder"), h("button", { class: "btn", onclick: () => api.reveal(app.i.logsFolder) }, "Show logs"))));

  view.append(h("div", { class: "question" }, h("h3", {}, "Hidden notes"), h("p", { class: "help" }, `${s.suppressedAdvisories.length} note(s) hidden on this computer. Warnings are never hidden.`),
    h("button", { class: "btn", disabled: !s.suppressedAdvisories.length, onclick: async () => { await api.showAllNotes(); await app.refresh(); app.go("settings"); } }, "Show all notes again")));
  view.append(h("div", { class: "question" }, h("h3", {}, "Text size"),
    h("p", { class: "help" }, app.i.platform === "macos" ? "Too small? Press Command and +. Command and 0 goes back." : "Too small? Press Ctrl and +. Ctrl and 0 goes back.")));
  view.append(aboutSection());
  view.append(h("p", {}, status), h("p", { class: "muted small" }, `${app.i.name} ${app.i.version} · `, h("span", { class: "mono" }, app.i.homepage)));
}
