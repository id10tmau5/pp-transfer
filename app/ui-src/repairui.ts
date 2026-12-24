// =============================================================================
// File        : repairui.ts
// Project     : Roadie for ProPresenter (https://github.com/id10tmau5/roadie-pp)
// Description : "Check and repair" after ProPresenter was opened during an
//               export or import: find what changed, then choose to redo just
//               those files (and re-verify everything) or redo it all.
// Author      : Rocky Cooper (id10tmau5)
// Version     : 1.0.0
// Created     : 2026-12-21
// License     : MIT
// =============================================================================

import { Estimate, ProgressUpdate, Suggestion } from "./api.js";
import { bytes, errorBox, h, plural, ProgressPanel, radioQuestion, rangeText, timeTip } from "./dom.js";
import { beforeChanges } from "./disclaimer.js";
import { app } from "./state.js";

/** What the card needs to know about the finished task. */
export interface RepairTarget {
  kind: "export" | "import";
  /** Runs the read-only check. */
  check: (p: (u: ProgressUpdate) => void) => Promise<CheckView>;
  /** Redoes just the affected files and re-verifies; returns a summary line. */
  repair: (p: (u: ProgressUpdate) => void) => Promise<string>;
  /** Starts the full retry (the flow takes over from here). */
  fullRetry: () => Promise<void> | void;
}

export interface CheckView {
  affected: { label: string; note: string }[];
  /** Files only Undo or a full retry can fix (imports with updated links). */
  cannotRepair: string[];
  checkedFiles: number;
  redoBytes: number;
  suggestion: Suggestion;
  repairEstimate: Estimate;
  fullEstimate: Estimate | null;
  fullNote: string;
}

/** The "Check and repair" card shown on the result screen. */
export function repairCard(t: RepairTarget): HTMLElement {
  const noun = t.kind;
  const body = h("div", {});
  const card = h("div", { class: "card repair" },
    h("h3", { style: "margin-top:0" }, "Check and repair"),
    h("p", {}, `ProPresenter may have changed some files during the ${noun}. Usually only a few are affected, so there's no need to start over until you know.`),
    h("p", { class: "muted small" }, "Quit ProPresenter first: it can save files as it quits. Then check. Checking only reads; nothing changes until you choose."),
    body);
  const start = h("button", { class: "btn primary", onclick: () => void runCheck() }, "Check what changed");
  body.append(h("div", { class: "row" }, start));

  const progressed = async <T>(title: string, note: string, job: (p: ProgressPanel) => Promise<T>): Promise<T | null> => {
    const panel = new ProgressPanel(title, note, true);
    body.replaceChildren(panel.el);
    app.busy = true;
    try {
      return await job(panel);
    } catch (e) {
      body.replaceChildren(errorBox(`${title} didn't finish`, e));
      return null;
    } finally {
      app.busy = false;
    }
  };

  async function runCheck(): Promise<void> {
    const c = await progressed("Checking", `Comparing the ${noun} with what's there now. Nothing is changed.`, (p) => t.check((u) => p.update(u)));
    if (c) showChoices(c);
  }

  function showChoices(c: CheckView): void {
    body.replaceChildren();
    if (c.suggestion === "nothingToDo" && !c.cannotRepair.length) {
      body.append(h("div", { class: "success" }, h("strong", {}, "Everything still matches."),
        h("p", {}, `All ${plural(c.checkedFiles, "file")} checked: nothing to repair.`)));
      return;
    }
    const list = h("details", { open: c.affected.length <= 12 }, h("summary", {}, `${plural(c.affected.length, "file")} to redo (${bytes(c.redoBytes)})`),
      h("ul", {}, c.affected.slice(0, 300).map((a) => h("li", { class: "small" }, h("span", { class: "mono" }, a.label), h("span", { class: "muted" }, ` · ${a.note}`)))));
    body.append(list);
    if (c.cannotRepair.length) {
      body.append(h("div", { class: "adv caution" }, h("strong", {}, `${plural(c.cannotRepair.length, "file")} can't be repaired from the archive`),
        h("p", { class: "detail" }, "Their links were updated during the import, so the archive has no exact copy. Redo the whole import, or undo it, to fix these."),
        h("ul", {}, c.cannotRepair.map((x) => h("li", { class: "mono small" }, x)))));
    }
    const recommended = c.suggestion === "fullRetry" || (c.cannotRepair.length && !c.affected.length) ? "full" : "repair";
    let pick: string | null = null;
    const go = h("button", { class: "btn primary", disabled: true, onclick: () => void act(pick === "notSure" ? recommended : pick) }, "Continue");
    const choices = [
      {
        id: "repair",
        title: `Repair just ${plural(c.affected.length, "file")}${recommended === "repair" ? " (recommended)" : ""}`,
        detail: `${rangeText(c.repairEstimate.lowSecs, c.repairEstimate.highSecs)}. Only these are redone, then every file in the ${noun} is verified again. ` +
          (noun === "export"
            ? "The archive is rebuilt beside the old one and swapped in only after it verifies. If anything fails, the old archive stays exactly as it was."
            : "The repair gets its own restore point. If it doesn't verify, it undoes itself and nothing is lost."),
      },
      {
        id: "full",
        title: `Redo the whole ${noun}${recommended === "full" ? " (recommended)" : ""}`,
        detail: `${c.fullEstimate ? `${rangeText(c.fullEstimate.lowSecs, c.fullEstimate.highSecs)}. ` : ""}${c.fullNote}`,
      },
      { id: "notSure", title: "Not sure", safe: true, detail: recommended === "repair" ? "Repair just the changed files." : `Redo the whole ${noun}.` },
    ];
    const q = radioQuestion("What should Roadie do?", "Either way, the result is checked file by file before it's finished.", choices, pick, (id) => {
      pick = id;
      (go as HTMLButtonElement).disabled = false;
    });
    q.querySelector("h3")?.append(timeTip());
    body.append(q, beforeChanges(), h("div", { class: "row" }, go, h("button", { class: "btn", onclick: () => void runCheck() }, "Check again")));
  }

  async function act(choice: string | null): Promise<void> {
    if (choice === "full") {
      await t.fullRetry();
      return;
    }
    const msg = await progressed("Repairing", `Redoing the changed files, then verifying the whole ${noun}.`, (p) => t.repair((u) => p.update(u)));
    if (msg === null) {
      body.append(h("p", {}, noun === "export" ? "The old archive wasn't changed." : "The message above says what was put back. You can check again to see where things stand."),
        h("div", { class: "row" }, h("button", { class: "btn primary", onclick: () => void t.fullRetry() }, `Redo the whole ${noun}`),
          h("button", { class: "btn", onclick: () => void runCheck() }, "Check again")));
      return;
    }
    body.replaceChildren(h("div", { class: "success" }, h("strong", {}, "Repaired and verified."), h("p", {}, msg)),
      h("div", { class: "row" }, h("button", { class: "btn", onclick: () => void runCheck() }, "Check again")));
  }

  return card;
}
