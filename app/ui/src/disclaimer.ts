// =============================================================================
// File        : disclaimer.ts
// Project     : Roadie for ProPresenter (https://github.com/id10tmau5/roadie-pp)
// Description : The "use at your own risk" disclaimer: the first-launch
//               window that must be accepted before anything else, the
//               read-only copy (Settings ▸ About, and the "Details" links),
//               the fine print along the bottom of screens, and the line
//               beside the final Import, Undo and Repair buttons. The text
//               itself comes from the engine, so every place says the same.
// Author      : Rocky Cooper (id10tmau5)
// Version     : 1.0.0
// Created     : 2026-12-22
// License     : MIT
// =============================================================================

import { api, DisclaimerText } from "./api.js";
import { h } from "./dom.js";

let text: DisclaimerText | null = null;

/** Loads the text (once at start, and again after accepting). */
export async function loadDisclaimer(): Promise<DisclaimerText> {
  text = await api.disclaimerInfo();
  return text;
}

export function disclaimerText(): DisclaimerText | null {
  return text;
}

/** The paragraphs, with "the MIT License" as a link to the license itself. */
function body(t: DisclaimerText): HTMLElement[] {
  return t.paragraphs.map((p) => {
    const at = p.indexOf(t.licenseLinkText);
    if (at < 0) return h("p", {}, p);
    return h("p", {}, p.slice(0, at),
      h("button", { type: "button", class: "link", onclick: showLicense }, t.licenseLinkText),
      p.slice(at + t.licenseLinkText.length));
  });
}

/** The MIT License, built in (works offline), with a link to it online. */
export function showLicense(): void {
  const t = text;
  if (!t) return;
  document.getElementById("license-view")?.remove();
  const close = () => back.remove();
  const box = h("div", { class: "modal disclaimer", role: "dialog", "aria-modal": "true", "aria-labelledby": "lv-title" },
    h("h2", { id: "lv-title" }, "MIT License"),
    // Re-flow the file's hard-wrapped lines so it reads well at any width.
    h("pre", { class: "license-text" }, t.licenseText.replace(/([^\n])\n(?!\n)/g, "$1 ")),
    h("div", { class: "row", style: "margin-top:12px;justify-content:space-between" },
      h("button", { class: "btn", onclick: () => void api.openLicenseOnline() }, "View on GitHub"),
      h("button", { class: "btn primary", onclick: close }, "Close")));
  const back = h("div", { class: "modal-back", id: "license-view", onclick: (e: Event) => { if (e.target === back) close(); } }, box);
  back.addEventListener("keydown", (e) => { if (e.key === "Escape") { e.stopPropagation(); close(); } });
  document.body.append(back);
  (box.querySelector("button.primary") as HTMLButtonElement | null)?.focus();
}

/** First launch: nothing else can be used until this is accepted. Quit closes Roadie. */
export function requireAcceptance(): Promise<void> {
  return new Promise((resolve) => {
    const t = text;
    if (!t || t.acceptedAt) return resolve();
    const tick = h("input", { type: "checkbox" });
    const accept = h("button", { class: "btn primary", disabled: true, onclick: async () => {
      (accept as HTMLButtonElement).disabled = true;
      accept.textContent = "Saving…";
      try {
        text = await api.acceptDisclaimer();
        back.remove();
        shell?.removeAttribute("inert");
        renderFinePrint();
        resolve();
      } catch (e) {
        err.textContent = String(e);
        accept.textContent = "Accept and continue";
        (accept as HTMLButtonElement).disabled = !tick.checked;
      }
    } }, "Accept and continue");
    tick.addEventListener("change", () => { (accept as HTMLButtonElement).disabled = !tick.checked; });
    const err = h("p", { class: "small", style: "color:var(--danger)" });
    const box = h("div", { class: "modal disclaimer", role: "alertdialog", "aria-modal": "true", "aria-labelledby": "dc-title" },
      h("h2", { id: "dc-title" }, t.title), ...body(t),
      h("label", { class: "switch", style: "margin:10px 0" }, tick, t.acceptLabel), err,
      h("div", { class: "row", style: "margin-top:12px;justify-content:space-between" }, h("button", { class: "btn", onclick: () => void api.quitApp() }, "Quit"), accept));
    const back = h("div", { class: "modal-back", id: "disclaimer-gate" }, box);
    // This one can't be dismissed with Escape or a click outside it.
    back.addEventListener("keydown", (e) => { if (e.key === "Escape") e.stopPropagation(); });
    // Keyboard and screen-reader users can't reach the app behind it either.
    const shell = document.querySelector(".shell");
    shell?.setAttribute("inert", "");
    document.body.append(back);
    (tick as HTMLInputElement).focus();
  });
}

/** The full text, to reread any time. */
export function showDisclaimer(): void {
  const t = text;
  if (!t) return;
  document.getElementById("disclaimer-view")?.remove();
  const close = () => back.remove();
  const box = h("div", { class: "modal disclaimer", role: "dialog", "aria-modal": "true", "aria-labelledby": "dv-title" },
    h("h2", { id: "dv-title" }, t.title), ...body(t), accepted(t),
    h("div", { class: "row", style: "margin-top:12px;justify-content:flex-end" }, h("button", { class: "btn primary", onclick: close }, "Close")));
  const back = h("div", { class: "modal-back", id: "disclaimer-view", onclick: (e: Event) => { if (e.target === back) close(); } }, box);
  back.addEventListener("keydown", (e) => { if (e.key === "Escape") close(); });
  document.body.append(back);
  (box.querySelector("button.primary") as HTMLButtonElement | null)?.focus();
}

function accepted(t: DisclaimerText): HTMLElement {
  return h("p", { class: "muted small" }, t.acceptedAt ? `Accepted on this computer ${new Date(t.acceptedAt).toLocaleString()}.` : "Not accepted on this computer yet.");
}

/** The one-line fine print, with a Details link to the full text. */
export function finePrint(): HTMLElement {
  return h("p", { class: "fine-print" }, text?.finePrint ?? "", " ",
    h("button", { type: "button", class: "link", onclick: showDisclaimer }, "Details"));
}

/** The reminder beside the final Import, Undo and Repair buttons. */
export function beforeChanges(): HTMLElement {
  return h("p", { class: "before-changes small" }, text?.beforeChanges ?? "");
}

/** The same reminder as a sentence, for confirmation dialogs. */
export function beforeChangesSentence(): string {
  return text ? ` ${text.beforeChanges}` : "";
}

/** The disclaimer section of Settings. */
export function aboutSection(): HTMLElement {
  const t = text;
  if (!t) return h("div", {});
  return h("div", { class: "question" }, h("h3", {}, `About and disclaimer: ${t.title.toLowerCase()}`), ...body(t), accepted(t));
}

/** Keeps the sidebar's fine print in place. */
export function renderFinePrint(): void {
  const foot = document.getElementById("foot-fine");
  foot?.replaceChildren(finePrint());
}
