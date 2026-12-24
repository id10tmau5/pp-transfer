// =============================================================================
// File        : dom.ts
// Project     : Roadie for ProPresenter (https://github.com/id10tmau5/roadie-pp)
// Description : Small DOM helpers and shared building blocks: question cards
//               with a safe "Not sure" choice, advisory lists with "don't
//               show again on this computer", progress panels with Cancel
//               (overall bar, speed, time left and the "Where it's at" side
//               panel), time estimates with an explaining tip, a wizard step
//               strip and a sticky footer. All text goes in
//               through textContent, never as HTML.
// Author      : Rocky Cooper (id10tmau5)
// Version     : 1.0.0
// Created     : 2026-12-21
// License     : MIT
// =============================================================================

import { api, Advisory, Estimate, ProgressUpdate, SpaceReport } from "./api.js";
import { finePrint } from "./disclaimer.js";
import { app, scroller } from "./state.js";

type Child = Node | string | null | undefined | false;
type Attrs = Record<string, string | number | boolean | EventListener | null | undefined>;

/** Creates an element. `on*` attributes become event listeners. */
export function h<K extends keyof HTMLElementTagNameMap>(tag: K, attrs: Attrs = {}, ...children: (Child | Child[])[]): HTMLElementTagNameMap[K] {
  const el = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs)) {
    if (v === null || v === undefined || v === false) continue;
    if (k.startsWith("on") && typeof v === "function") el.addEventListener(k.slice(2), v as EventListener);
    else if (k === "class") el.className = String(v);
    // Through the style object, not the attribute: the Content-Security-Policy
    // (style-src 'self') blocks style attributes but allows this.
    else if (k === "style") el.style.cssText = String(v);
    else if (k === "value" && "value" in el) (el as HTMLInputElement).value = String(v);
    else if (k === "checked" && "checked" in el) (el as HTMLInputElement).checked = Boolean(v);
    else if (v === true) el.setAttribute(k, "");
    else el.setAttribute(k, String(v));
  }
  for (const c of children.flat()) {
    if (c === null || c === undefined || c === false) continue;
    el.append(typeof c === "string" ? document.createTextNode(c) : c);
  }
  return el;
}

export function clear(el: Element): void {
  while (el.firstChild) el.removeChild(el.firstChild);
}

/** Decimal units, like Finder and Explorer. */
export function bytes(n: number | null | undefined): string {
  if (n === null || n === undefined) return "unknown";
  if (n < 1000) return plural(n, "byte");
  const units = ["KB", "MB", "GB", "TB"];
  let v = n / 1000;
  let i = 0;
  while (v >= 1000 && i < units.length - 1) {
    v /= 1000;
    i++;
  }
  return `${v.toFixed(1)} ${units[i]}`;
}

/** What an element is called on screen, to find it again after a redraw. */
function nameOf(el: Element): string {
  const label = el.getAttribute("aria-label") ?? el.closest("label")?.textContent ?? el.getAttribute("placeholder") ?? el.textContent ?? "";
  return `${el.tagName}|${el.getAttribute("type") ?? ""}|${label}`;
}

const FOCUSABLE = "button, input, select, textarea, summary";
let wanted: { name: string; nth: number } | null = null;

/** Redraws a screen without losing the keyboard's place or the scroll
 * position. If the element is briefly gone (a progress panel), the next
 * redraw tries again. */
export function redrawInPlace(view: HTMLElement, render: () => void): void {
  const at = document.activeElement;
  if (at && at !== view && view.contains(at)) {
    const name = nameOf(at);
    wanted = { name, nth: [...view.querySelectorAll(FOCUSABLE)].filter((e) => nameOf(e) === name).indexOf(at) };
  }
  const page = scroller(app.view());
  const scroll = page.scrollTop;
  render();
  page.scrollTop = scroll;
  const w = wanted;
  const again = w && ([...view.querySelectorAll<HTMLElement>(FOCUSABLE)].filter((e) => nameOf(e) === w.name)[w.nth] ?? null);
  if (again) {
    wanted = null;
    again.focus({ preventScroll: true });
  } else if (w) {
    view.focus({ preventScroll: true });
  }
}

/** A new step: start at the top, with the keyboard (and screen readers) at
 * its heading. */
export function startAtTop(view: HTMLElement): void {
  wanted = null;
  scroller(view).scrollTop = 0;
  (view.querySelector<HTMLElement>(".step-title") ?? view).focus({ preventScroll: true });
}

export function plural(n: number, one: string, many = `${one}s`): string {
  return `${n} ${n === 1 ? one : many}`;
}

export function when(iso: string): string {
  const d = new Date(iso);
  return isNaN(d.getTime()) ? iso : d.toLocaleString();
}

export function errorText(e: unknown): string {
  return typeof e === "string" ? e : e instanceof Error ? e.message : JSON.stringify(e);
}

// MARK: - Dialogs -------------------------------------------------------------------------------

/** A dialog over the app. While it's open the browser keeps the keyboard and
 * screen readers inside it. `mustAnswer`: only its own buttons close it. */
export function modal(o: { id: string; title: string; cls?: string; mustAnswer?: boolean }, ...children: Child[]): HTMLDialogElement {
  const box = h("dialog", { id: o.id, class: `modal${o.cls ? ` ${o.cls}` : ""}`, role: o.mustAnswer ? "alertdialog" : null, "aria-labelledby": o.title }, ...children);
  if (o.mustAnswer) {
    box.addEventListener("cancel", (e) => e.preventDefault());
    box.addEventListener("keydown", (e) => { if (e.key === "Escape") e.preventDefault(); });
    // Some browsers close on a second Escape anyway.
    box.addEventListener("close", () => { if (box.isConnected) openModal(box); });
  } else {
    box.addEventListener("close", () => box.remove());
    box.addEventListener("click", (e) => {
      const r = box.getBoundingClientRect();
      if (e.target === box && (e.clientX < r.left || e.clientX > r.right || e.clientY < r.top || e.clientY > r.bottom)) box.close();
    });
  }
  return box;
}

/** Shows a dialog (replacing one with the same id) and focuses its main button. */
export function openModal(box: HTMLDialogElement): void {
  const old = document.getElementById(box.id);
  if (old !== box) {
    old?.remove();
    document.body.append(box);
  }
  box.showModal();
  focusMain(box);
}

export function focusMain(box: HTMLElement): void {
  box.querySelector<HTMLElement>("input, button.primary")?.focus();
}

// MARK: - Questions -----------------------------------------------------------------------------

export interface Choice {
  id: string;
  title: string;
  detail?: string;
  safe?: boolean;
  experimental?: boolean;
}

/** The card around one question, named after it for screen readers. */
function questionBox(title: string, help: string | null): HTMLElement {
  const id = `q-${Math.random().toString(36).slice(2)}`;
  const box = h("fieldset", { class: "question", "aria-labelledby": id, "aria-describedby": help ? `${id}-help` : null }, h("h3", { id }, title));
  if (help) box.append(h("p", { class: "help", id: `${id}-help` }, help));
  return box;
}

/** Labels after a choice. The space keeps them apart when they're read out. */
function badges(c: { safe?: boolean; experimental?: boolean }): Child[] {
  return [...(c.safe ? [" ", h("span", { class: "safe" }, "safe choice")] : []), ...(c.experimental ? [" ", h("span", { class: "exp" }, "experimental")] : [])];
}

/** One question with radio choices. The "safe" choice is labeled. */
export function radioQuestion(title: string, help: string | null, choices: Choice[], selected: string | null, onPick: (id: string) => void): HTMLElement {
  const name = `r-${Math.random().toString(36).slice(2)}`;
  const box = questionBox(title, help);
  for (const c of choices) {
    const input = h("input", { type: "radio", name, checked: c.id === selected });
    const row = h("label", { class: `choice${c.id === selected ? " selected" : ""}` }, input,
      h("div", {}, h("div", { class: "t" }, c.title, ...badges(c)),
        c.detail ? h("div", { class: "d" }, c.detail) : null));
    input.addEventListener("change", () => onPick(c.id));
    box.append(row);
  }
  return box;
}

/** One question with checkboxes. */
export function checkQuestion(title: string, help: string | null, choices: Choice[], selected: Set<string>, onToggle: (id: string, on: boolean) => void): HTMLElement {
  const box = questionBox(title, help);
  for (const c of choices) {
    const on = selected.has(c.id);
    const input = h("input", { type: "checkbox", checked: on });
    const row = h("label", { class: `choice${on ? " selected" : ""}` }, input,
      h("div", {}, h("div", { class: "t" }, c.title, ...badges(c)),
        c.detail ? h("div", { class: "d" }, c.detail) : null));
    input.addEventListener("change", () => onToggle(c.id, input.checked));
    box.append(row);
  }
  return box;
}

export function toggle(label: string, on: boolean, onChange: (on: boolean) => void, experimental = false): HTMLElement {
  const input = h("input", { type: "checkbox", checked: on });
  input.addEventListener("change", () => onChange(input.checked));
  return h("label", { class: "switch" }, input, h("span", {}, label, ...badges({ experimental })));
}

// MARK: - Advisories ----------------------------------------------------------------------------

/** Advisories, most serious first. Danger items need an explicit tick when
 *  `acks` is given; info/caution items offer "don't show again". */
export function advisoryList(list: Advisory[], acks?: Set<string>, onAck?: () => void): HTMLElement {
  const box = h("div", {});
  const order = { blocker: 0, danger: 1, caution: 2, info: 3 } as const;
  for (const a of [...list].sort((x, y) => order[x.severity] - order[y.severity])) {
    const el = h("div", { class: `adv ${a.severity}` }, h("div", {}, h("span", { class: "sev" }, sevTitle(a.severity)), h("strong", {}, a.title)), h("p", { class: "detail" }, a.detail));
    if (a.severity === "danger" && acks) {
      const cb = h("input", { type: "checkbox", checked: acks.has(a.id) });
      cb.addEventListener("change", () => {
        if (cb.checked) acks.add(a.id);
        else acks.delete(a.id);
        onAck?.();
      });
      el.append(h("label", { class: "hide" }, cb, "I understand"));
    } else if (a.suppressible) {
      const cb = h("input", { type: "checkbox" });
      cb.addEventListener("change", async () => {
        if (cb.checked) {
          await api.suppress(a.id);
          // Gone from the list too, so a redraw doesn't bring it back.
          const at = list.indexOf(a);
          if (at >= 0) list.splice(at, 1);
          el.remove();
          await app.refresh();
        }
      });
      el.append(h("label", { class: "hide" }, cb, "Don't show this note again on this computer"));
    }
    box.append(el);
  }
  return box;
}

function sevTitle(s: string): string {
  return s === "info" ? "Note" : s === "caution" ? "Caution" : s === "danger" ? "Warning" : "Can't continue";
}

export function dangerIds(list: Advisory[]): string[] {
  return list.filter((a) => a.severity === "danger").map((a) => a.id);
}

export function hasBlocker(list: Advisory[]): boolean {
  return list.some((a) => a.severity === "blocker");
}

/** "Save these choices as a profile", with the outcome right next to the button. */
export function profileSaver(help: string, save: (name: string) => Promise<void>): HTMLElement {
  const name = h("input", { "aria-label": "Profile name", placeholder: "Profile name" });
  const outcome = h("div", { role: "status" });
  const button = h("button", { class: "btn", onclick: async () => {
    if (!name.value.trim()) {
      outcome.replaceChildren(h("p", { class: "small" }, "Give the profile a name first."));
      name.focus();
      return;
    }
    button.disabled = true;
    try {
      await save(name.value.trim());
      outcome.replaceChildren(h("p", { class: "small" }, `Saved “${name.value.trim()}”. You'll find it under Profiles.`));
      name.value = "";
    } catch (e) {
      outcome.replaceChildren(errorBox("Couldn't save the profile", e));
    } finally {
      button.disabled = false;
      outcome.scrollIntoView({ block: "center" });
    }
  } }, "Save profile");
  return h("details", {}, h("summary", {}, "Save these choices as a profile"),
    h("div", { class: "question" }, h("p", { class: "help" }, help), name, " ", button, outcome));
}

/** "Using profile X", with a way to start without it. */
export function profileNote(name: string, drop: () => void): HTMLElement {
  return h("div", { class: "adv info" }, h("div", { class: "row" }, h("strong", {}, `Using the profile “${name}”`), h("span", { class: "spacer" }),
    h("button", { class: "btn small", onclick: drop }, "Don't use it")));
}

/** Free space per drive (from the preflight). */
export function spaceTable(report: SpaceReport): HTMLElement {
  if (!report.drives.length) return h("p", { class: "muted" }, "Nothing needs to be written.");
  return h("div", {}, h("table", {},
    h("thead", {}, h("tr", {}, h("th", {}, "Drive (folder)"), h("th", {}, "Used for"), h("th", {}, "Needs"), h("th", {}, "Free"), h("th", {}, ""))),
    h("tbody", {}, report.drives.map((d) => h("tr", {},
      h("td", { class: "mono" }, d.examplePath),
      h("td", {}, d.purposes.join(", ")),
      h("td", {}, bytes(d.neededWithMargin)),
      h("td", {}, d.available === null ? "unknown" : bytes(d.available)),
      h("td", {}, h("span", { class: `tag ${d.ok ? "ok" : "bad"}` }, d.ok ? "enough" : "not enough")))))),
    h("p", { class: "muted small" }, "“Needs” includes a safety margin (5% plus 200 MB) so a drive is never filled to the brim."));
}

// MARK: - Progress ------------------------------------------------------------------------------

/** A small "i" that explains something on hover, focus or click (tap).
 * Escape puts it away, also while the pointer or the keyboard is on it. */
export function tip(label: string, paragraphs: string[]): HTMLElement {
  const id = `tip-${Math.random().toString(36).slice(2)}`;
  const pop = h("div", { class: "tip-pop", role: "tooltip", id }, paragraphs.map((t) => h("p", {}, t)));
  const wrap = h("span", { class: "tip" });
  const btn = h("button", { type: "button", class: "tip-btn", "aria-label": label, "aria-describedby": id, onclick: (e: Event) => {
    e.stopPropagation();
    const open = !wrap.classList.contains("open");
    closeTips();
    wrap.classList.remove("shut");
    wrap.classList.toggle("open", open);
    raise();
  } }, "i");
  /** Its section goes above the next one while the tip shows. */
  const section = () => wrap.closest("#view > *, .progress-wrap > *");
  const raise = () => { document.querySelectorAll(".tip-above").forEach((e) => e.classList.remove("tip-above")); section()?.classList.add("tip-above"); };
  const lower = () => { wrap.classList.remove("shut"); if (!wrap.classList.contains("open")) section()?.classList.remove("tip-above"); };
  wrap.addEventListener("mouseenter", raise);
  wrap.addEventListener("focusin", raise);
  wrap.addEventListener("mouseleave", lower);
  wrap.addEventListener("focusout", lower);
  wrap.append(btn, pop);
  return wrap;
}

function closeTips(): void {
  document.querySelectorAll(".tip.open").forEach((t) => t.classList.remove("open"));
}

document.addEventListener("click", closeTips);
document.addEventListener("keydown", (e) => {
  if (e.key !== "Escape") return;
  closeTips();
  document.querySelectorAll(".tip:hover, .tip:focus-within").forEach((t) => t.classList.add("shut"));
});

/** Why the time can look long, and how it improves. */
export function timeTip(): HTMLElement {
  return tip("Why does it take this long?", [
    "Roadie goes over your show more than once on purpose. Each file is checksummed as it's copied, then read back and checked again. A .zip copy is read and checked once more. Imports also compare against this computer first, save a restore point, and check every file after writing. That's two to four passes, so nothing damaged or half-copied ever reaches ProPresenter.",
    "The first estimate comes from a quick speed test of your drives. After every run, Roadie learns their real speed, so later estimates get closer. Time left also corrects itself as the job runs.",
    "Not included: uploading to the cloud afterwards, and files that first have to download from the cloud.",
  ]);
}

/** "1:05" or "1:02:05". */
export function clock(secs: number): string {
  const t = Math.max(0, Math.round(secs));
  const h = Math.floor(t / 3600);
  const m = Math.floor((t % 3600) / 60);
  const ss = String(t % 60).padStart(2, "0");
  return h ? `${h}:${String(m).padStart(2, "0")}:${ss}` : `${m}:${ss}`;
}

/** "about 8–14 min". */
export function rangeText(low: number, high: number): string {
  const one = (s: number): [number, string] => (s < 90 ? [Math.max(1, Math.ceil(s / 5)) * 5, "sec"] : s < 5400 ? [Math.max(1, Math.round(s / 60)), "min"] : [Math.round(s / 360) / 10, "h"]);
  const [a, ua] = one(low);
  const [b, ub] = one(high);
  if (ua === ub) return a === b ? `about ${a} ${ua}` : `about ${a}–${b} ${ua}`;
  return `about ${a} ${ua} – ${b} ${ub}`;
}

function finishAt(secsFromNow: number): string {
  return new Date(Date.now() + secsFromNow * 1000).toLocaleTimeString([], { hour: "numeric", minute: "2-digit" });
}

/** The time estimate shown before a task, plus time for making choices. */
export function estimateBox(est: Estimate, choices?: [number, number], title = "How long this should take"): HTMLElement {
  const basis = est.basis === "history" ? "Based on earlier runs on these drives." : est.basis === "quickTest" ? "Based on a quick speed test of these drives." : "Based on typical drive speeds; it gets more accurate after the first run.";
  const box = h("div", { class: "card" }, h("h3", { style: "margin-top:0" }, title, timeTip()),
    h("p", { style: "font-size:1.15rem;margin:.2rem 0" }, `${rangeText(est.lowSecs, est.highSecs)}`, h("span", { class: "muted small" }, `  ·  done around ${finishAt(est.lowSecs)}–${finishAt(est.highSecs)} if started now`)),
    h("p", { class: "muted small" }, basis));
  if (choices) box.append(h("p", { class: "small" }, `Plus roughly ${choices[0]}–${choices[1]} min for your choices, so about ${Math.round(choices[0] + est.lowSecs / 60)}–${Math.round(choices[1] + est.highSecs / 60)} min overall.`));
  if (est.steps.length > 1) box.append(h("details", {}, h("summary", {}, "By step"), h("ul", {}, est.steps.filter((s) => s.secs >= 0.5).map((s) => h("li", { class: "small" }, `${s.title}: ${rangeText(s.secs * 0.85, s.secs * 1.3)}`)))));
  for (const n of est.notes) box.append(h("p", { class: "small muted" }, n));
  return box;
}

function progressBar(cls: string, label: string, fill: HTMLElement): HTMLElement {
  return h("div", { class: cls, role: "progressbar", "aria-label": label, "aria-valuemin": 0, "aria-valuemax": 100 }, fill);
}

function setBar(fill: HTMLElement, part: number): void {
  const pct = Math.min(100, Math.round(part * 100));
  fill.style.width = `${pct}%`;
  fill.parentElement?.setAttribute("aria-valuenow", String(pct));
}

/** A panel with an overall bar, one bar per step, live speed, elapsed
 *  time, time left and finish time, and a Cancel button. */
export class ProgressPanel {
  readonly el: HTMLElement;
  private phases = new Map<string, { bar: HTMLElement; fill: HTMLElement; pct: HTMLElement; item: HTMLElement }>();
  private list: HTMLElement;
  private overallFill: HTMLElement;
  private overallText: HTMLElement;
  private overallBox: HTMLElement;
  private stats: HTMLElement;
  private paused: HTMLElement;
  private outline: Outline | null = null;
  private main: HTMLElement;
  /** Read out by screen readers: each new step, not every percent. */
  private spoken: HTMLElement;

  constructor(title: string, note: string, cancellable = true) {
    this.spoken = h("div", { class: "sr-only", role: "status" }, title);
    this.list = h("div", {});
    this.overallFill = h("i", {});
    this.overallText = h("span", { class: "muted" });
    this.overallBox = h("div", { class: "phase", hidden: true }, h("div", { class: "label" }, h("span", {}, h("strong", {}, "Overall"), timeTip()), this.overallText), progressBar("bar big", "Overall", this.overallFill));
    this.stats = h("div", { class: "row small muted", style: "gap:18px" });
    this.paused = h("div", { class: "adv caution", hidden: true }, h("strong", {}, "Paused"), h("p", { class: "detail" }, "ProPresenter was opened. Waiting for your answer…"));
    const cancel = h("button", { class: "btn danger", onclick: async () => {
      cancel.setAttribute("disabled", "");
      cancel.textContent = "Cancelling…";
      await api.cancel();
    } }, "Cancel");
    this.main = h("div", { class: "progress" }, this.spoken, h("h2", { style: "margin-top:0" }, title), h("p", { class: "muted" }, note),
      this.paused, this.overallBox, this.stats, this.list, cancellable ? h("div", { class: "row" }, cancel) : null, finePrint());
    this.el = h("div", { class: "progress-wrap" }, this.main);
    ProgressPanel.current = this;
  }

  /** Adds the "where we are" side panel: the steps of the task, and the
   *  chosen items with the one being worked on highlighted. */
  withOutline(items: { key: string; label?: string; note?: string; bytes: number; fileCount: number }[], steps: { phase: string; title: string }[]): this {
    this.outline = new Outline(items, steps);
    this.el.append(this.outline.el);
    this.el.classList.add("two");
    return this;
  }

  /** The panel on screen (for the "ProPresenter opened" pause banner). */
  static current: ProgressPanel | null = null;

  setPaused(on: boolean): void {
    this.paused.hidden = !on;
    this.main.classList.toggle("paused", on);
  }

  update(u: ProgressUpdate): void {
    this.outline?.update(u);
    if (u.overall !== null && u.overall !== undefined) {
      this.overallBox.hidden = false;
      setBar(this.overallFill, u.overall);
      this.overallFill.parentElement?.classList.toggle("done", u.overall >= 1);
      this.overallText.textContent = `${Math.round(u.overall * 100)}%`;
    }
    const parts = [`Elapsed ${clock(u.elapsedSecs)}`];
    if (u.bytesPerSec) parts.push(`${bytes(Math.round(u.bytesPerSec))}/s`);
    if (u.etaSecs !== null && u.etaSecs !== undefined) parts.push(`About ${clock(u.etaSecs)} left`, `Done around ${finishAt(u.etaSecs)}`);
    this.stats.replaceChildren(...parts.map((t) => h("span", {}, t)));
    let p = this.phases.get(u.phase);
    if (!p) {
      // Earlier steps are finished: stop their "working" animation.
      for (const old of this.phases.values()) {
        if (old.bar.classList.contains("indeterminate")) { old.bar.classList.remove("indeterminate"); setBar(old.fill, 1); old.pct.textContent = "Done"; }
        // Earlier steps are over: their bars stop pulsing.
        old.bar.classList.add("done");
      }
      const fill = h("i", {});
      const bar = progressBar("bar", u.phaseTitle, fill);
      this.spoken.textContent = u.phaseTitle;
      const pct = h("span", { class: "muted" });
      const item = h("div", { class: "item" });
      this.list.append(h("div", { class: "phase" }, h("div", { class: "label" }, h("span", {}, u.phaseTitle), pct), bar, item));
      p = { bar, fill, pct, item };
      this.phases.set(u.phase, p);
    }
    const frac = u.bytesTotal > 0 ? u.bytesDone / u.bytesTotal : u.filesTotal > 0 ? u.filesDone / u.filesTotal : null;
    if (frac === null) {
      p.bar.classList.add("indeterminate");
      p.pct.textContent = u.filesDone ? `${u.filesDone} files` : "";
    } else {
      p.bar.classList.remove("indeterminate");
      setBar(p.fill, frac);
      p.bar.classList.toggle("done", frac >= 1);
      p.pct.textContent = `${Math.round(Math.min(1, frac) * 100)}%  ·  ${u.filesDone}/${u.filesTotal} files${u.bytesTotal ? `  ·  ${bytes(u.bytesDone)} of ${bytes(u.bytesTotal)}` : ""}`;
    }
    p.item.textContent = u.item;
  }
}

/** Side panel: steps, then items (done / now / next), then the current file. */
class Outline {
  readonly el: HTMLElement;
  private stepRows = new Map<string, HTMLElement>();
  private seenPhases: string[] = [];
  private itemRows: { key: string; row: HTMLElement; state: HTMLElement; fill: HTMLElement; bytes: number }[] = [];
  private itemPhase: string | null = null;
  private current = -1;
  private finished = new Set<number>();
  private stepList: HTMLElement;
  private fileLine: HTMLElement;
  private trail: HTMLElement;
  private recent: string[] = [];

  constructor(items: { key: string; label?: string; note?: string; bytes: number; fileCount: number }[], steps: { phase: string; title: string }[]) {
    this.stepList = h("ol", { class: "ol-steps" });
    for (const st of steps) this.addStep(st.phase, st.title);
    const itemList = h("ol", { class: "ol-items" });
    // Longest keys first when matching, but shown in the order given.
    for (const it of items) {
      const state = h("span", { class: "ol-state" }, "○");
      const fill = h("i", {});
      const row = h("li", { class: "ol-item" }, state, h("div", { class: "ol-body" }, h("div", { class: "ol-name" }, it.label ?? it.key),
        h("div", { class: "ol-meta" }, it.note ?? `${it.fileCount} file${it.fileCount === 1 ? "" : "s"} · ${bytes(it.bytes)}`), h("div", { class: "bar thin" }, fill)));
      this.itemRows.push({ key: it.key.replace(/\/+$/, ""), row, state, fill, bytes: it.bytes });
      itemList.append(row);
    }
    this.fileLine = h("div", { class: "mono small ol-file" }, "Starting…");
    this.trail = h("ul", { class: "ol-trail" });
    this.el = h("aside", { class: "outline", "aria-label": "Where the task is" },
      h("h3", {}, "Where it's at"), this.stepList,
      items.length ? h("h4", {}, `Items (${items.length})`) : null, itemList,
      h("h4", {}, "Now working on"), this.fileLine, h("h4", {}, "Recently"), this.trail);
  }

  /** Adds a step. One that turns up unplanned goes before the steps still to come. */
  private addStep(phase: string, title: string, live = false): void {
    if (this.stepRows.has(phase)) return;
    const row = h("li", { class: "ol-step" }, h("span", { class: "ol-state" }, "○"), h("span", {}, title));
    this.stepRows.set(phase, row);
    const next = live ? [...this.stepRows].find(([p, r]) => p !== phase && !this.seenPhases.includes(p) && r.isConnected)?.[1] : undefined;
    if (next) next.before(row);
    else this.stepList.append(row);
  }

  /** Which chosen item a file path belongs to (longest matching key). */
  private match(path: string): number {
    const p = path.replace(/\\/g, "/").replace(/^payload\//, "");
    let best = -1;
    let len = -1;
    this.itemRows.forEach((r, i) => {
      if ((p === r.key || p.startsWith(`${r.key}/`)) && r.key.length > len) { best = i; len = r.key.length; }
    });
    return best;
  }

  private mark(row: HTMLElement, state: "done" | "now" | "todo"): void {
    row.classList.remove("done", "now", "todo");
    row.classList.add(state);
    const s = row.querySelector(".ol-state");
    if (s) s.textContent = state === "done" ? "✓" : state === "now" ? "▶" : "○";
  }

  update(u: ProgressUpdate): void {
    this.addStep(u.phase, u.phaseTitle, true);
    if (!this.seenPhases.includes(u.phase)) this.seenPhases.push(u.phase);
    for (const [phase, row] of this.stepRows) this.mark(row, phase === u.phase ? "now" : this.seenPhases.includes(phase) ? "done" : "todo");
    if (!u.item) return;
    if (u.item.replace(/^payload\//, "") !== this.fileLine.textContent) {
      const prev = this.fileLine.textContent;
      if (prev && prev !== "Starting…") { this.recent.unshift(prev); this.recent = this.recent.slice(0, 5); this.trail.replaceChildren(...this.recent.map((r) => h("li", { class: "mono small" }, r))); }
      this.fileLine.textContent = u.item.replace(/^payload\//, "");
    }
    const i = this.match(u.item);
    if (i < 0) return;
    if (this.itemPhase !== u.phase) {
      // A new step goes through the items again (copy, then verify, then zip…).
      if (this.itemPhase !== null) { this.finished.clear(); this.current = -1; for (const r of this.itemRows) { this.mark(r.row, "todo"); r.fill.style.width = "0"; } }
      this.itemPhase = u.phase;
    }
    if (i !== this.current) {
      if (this.current >= 0) { this.finished.add(this.current); this.mark(this.itemRows[this.current].row, "done"); this.itemRows[this.current].fill.style.width = "100%"; }
      this.current = i;
      this.mark(this.itemRows[i].row, "now");
      this.itemRows[i].row.scrollIntoView({ block: "nearest" });
    }
    // Rough share of the current item: bytes so far in this step that aren't in finished items.
    const r = this.itemRows[i];
    const before = [...this.finished].reduce((s, k) => s + this.itemRows[k].bytes, 0);
    if (r.bytes > 0 && u.bytesTotal > 0) r.fill.style.width = `${Math.max(2, Math.min(100, Math.round(((u.bytesDone - before) / r.bytes) * 100)))}%`;
  }
}

// MARK: - Layout --------------------------------------------------------------------------------

/** The top of a step: the screen's title, the step strip, and a heading that
 * says where we are for people who can't see the strip. */
export function stepHead(title: string, names: string[], now: number): HTMLElement[] {
  document.title = `${names[now]} · ${title} · Roadie`;
  return [h("h1", {}, title), h("h2", { class: "sr-only step-title", tabindex: -1 }, `Step ${now + 1} of ${names.length}: ${names[now]}`),
    h("ol", { class: "steps", "aria-label": "Steps" },
      names.map((n, i) => h("li", { class: i < now ? "done" : i === now ? "now" : "", "aria-current": i === now ? "step" : null }, `${i + 1}. ${n}`)))];
}

export interface FooterButton {
  label: string;
  primary?: boolean;
  danger?: boolean;
  disabled?: boolean;
  onClick: () => void;
}

/** How tall the bar is right now: it wraps in narrow windows, and the page
 * keeps that much room free below what has the keyboard's focus. */
const barHeight = new ResizeObserver(([e]) => document.documentElement.style.setProperty("--foot", `${Math.ceil(e.borderBoxSize[0].blockSize)}px`));

export function footer(buttons: FooterButton[], note?: string): HTMLElement {
  const bar = h("div", { class: "footer" }, note ? h("span", { class: "muted small", role: "status" }, note) : null, h("span", { class: "spacer" }),
    buttons.map((b) => h("button", { class: `btn${b.primary ? " primary" : ""}${b.danger ? " danger" : ""}`, disabled: !!b.disabled, onclick: (e: Event) => {
      // The second click of a double click would land on the next step.
      if ((e as MouseEvent).detail < 2) b.onClick();
    } }, b.label)));
  barHeight.disconnect();
  barHeight.observe(bar);
  return bar;
}

export function errorBox(title: string, e: unknown): HTMLElement {
  return h("div", { class: "error", role: "alert" }, h("strong", {}, title), h("div", {}, errorText(e)));
}
