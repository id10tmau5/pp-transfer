// =============================================================================
// File        : app.ts
// Project     : Roadie for ProPresenter (https://github.com/id10tmau5/roadie-pp)
// Description : Entry point: the splash (heartbeat runs at least six times
//               and until Roadie is ready), loads this computer's details,
//               wires the sidebar, registers every screen, and shows the
//               "ProPresenter was just opened" dialog.
// Author      : Rocky Cooper (id10tmau5)
// Version     : 1.0.0
// Created     : 2026-12-21
// License     : MIT
// =============================================================================

import { api, LaunchQuestion, onEvent } from "./api.js";
import { loadDisclaimer, renderFinePrint, requireAcceptance } from "./disclaimer.js";
import { clock, errorBox, h, ProgressPanel } from "./dom.js";
import { renderExport } from "./export.js";
import { renderImport } from "./import.js";
import { renderFleet, renderHome, renderProfiles, renderReadiness, renderRestore, renderSettings, renderSystems } from "./manage.js";
import { app, Route } from "./state.js";

app.register("home", renderHome);
app.register("export", renderExport);
app.register("import", () => renderImport());
app.register("restore", renderRestore);
app.register("readiness", renderReadiness);
app.register("fleet", renderFleet);
app.register("systems", renderSystems);
app.register("profiles", renderProfiles);
app.register("settings", renderSettings);

/** ProPresenter was opened while a task runs: it's frozen and the task is
 *  paused until this is answered (no answer = cancel the launch). */
function launchDialog(q: LaunchQuestion): void {
  document.getElementById("launch-guard")?.remove();
  ProgressPanel.current?.setPaused(true);
  let left = q.timeoutSecs;
  const timer = h("div", { class: "muted small", style: "margin-top:6px" });
  const tick = () => { timer.textContent = `No answer in ${clock(left)} cancels the launch.`; left = Math.max(0, left - 1); };
  tick();
  const interval = window.setInterval(tick, 1000);
  const box = h("div", { class: "modal", role: "alertdialog", "aria-modal": "true", "aria-labelledby": "lg-title" });
  const back = h("div", { class: "modal-back", id: "launch-guard" }, box);
  const close = () => { window.clearInterval(interval); back.remove(); ProgressPanel.current?.setPaused(false); };
  const answer = async (d: "cancelLaunch" | "openAnyway") => { close(); await api.launchAnswer(q.id, d); };
  const cancelBtn = () => h("button", { class: "btn primary", onclick: () => answer("cancelLaunch") }, "Cancel the launch (recommended)");
  const first = () => {
    box.replaceChildren(
      h("h2", { id: "lg-title" }, "ProPresenter was just opened"),
      h("p", {}, `Roadie is in the middle of an ${q.taskWord}. It froze ProPresenter before it finished opening and paused the ${q.taskWord}.`),
      h("p", {}, "Opening ProPresenter now isn't advised. Cancel the launch to close it and let the " + q.taskWord + " carry on, then open ProPresenter when Roadie is done."),
      timer,
      h("div", { class: "row", style: "margin-top:14px" }, cancelBtn(), h("button", { class: "btn", onclick: second }, "Open it anyway (not advised)…")));
    (box.querySelector("button.primary") as HTMLButtonElement | null)?.focus();
  };
  const second = () => {
    const ack = h("input", { type: "checkbox" });
    const go = h("button", { class: "btn danger", disabled: true, onclick: () => answer("openAnyway") }, "I'm sure, open ProPresenter anyway");
    ack.addEventListener("change", () => { (go as HTMLButtonElement).disabled = !ack.checked; });
    box.replaceChildren(
      h("h2", { id: "lg-title" }, "Open ProPresenter at your own risk?"),
      h("p", {}, q.risk),
      h("p", {}, `Any change made in ProPresenter while this runs (presentations, playlists, shows, settings, preferences), accidental or deliberate, can corrupt the ${q.taskWord}. It may then have to be repeated from scratch, and the working setup could need a partial or full restore.`),
      h("p", { class: "muted small" }, "If you only want to look at something, don't edit, save or rearrange anything until Roadie finishes."),
      h("label", { class: "switch", style: "margin:8px 0" }, ack, "I understand the risks and want to open ProPresenter anyway."),
      timer,
      h("div", { class: "row", style: "margin-top:14px" }, cancelBtn(), go));
  };
  first();
  document.body.append(back);
}

async function start(): Promise<void> {
  onEvent<LaunchQuestion>("launch-guard", launchDialog);
  onEvent<string>("launch-guard-closed", () => {
    document.getElementById("launch-guard")?.remove();
    ProgressPanel.current?.setPaused(false);
  });
  const view = app.view();
  const shown = Date.now();
  const status = document.getElementById("splash-status");
  if (status) status.textContent = "Checking this computer…";
  try {
    await loadDisclaimer();
    await app.refresh();
  } catch (e) {
    view.replaceChildren(errorBox("Roadie couldn't start", e));
    hideSplash(shown);
    return;
  }
  const foot = document.getElementById("foot");
  if (foot) foot.textContent = `${app.i.name} ${app.i.version}`;
  document.querySelectorAll<HTMLButtonElement>(".nav").forEach((b) =>
    b.addEventListener("click", () => {
      if (app.busy) return;
      void app.refresh().then(() => app.go(b.dataset.route as Route));
    }),
  );
  window.addEventListener("unhandledrejection", (ev) => {
    app.view().prepend(errorBox("Something went wrong", ev.reason));
  });
  if (status) status.textContent = "Ready";
  await app.go("home");
  renderFinePrint();
  hideSplash(shown);
  // First launch on this computer: the disclaimer must be accepted before anything else.
  await splashGone;
  await requireAcceptance();
}

/** Heartbeat passes always shown (each about 0.9 s). */
const MIN_BEATS = 6;
let beats = 0;
let appReady = false;
let splashDone = false;
let splashLeft: () => void = () => undefined;
const splashGone = new Promise<void>((resolve) => { splashLeft = resolve; });

/** Counts heartbeat passes from the moment the page loads. */
document.getElementById("ecg-head")?.addEventListener("animationiteration", () => {
  beats += 1;
  maybeFinishSplash();
});

/** Ends the splash at the end of a pass, once Roadie is ready and the minimum
 *  passes have run. If loading takes longer, the heartbeat just keeps going. */
function maybeFinishSplash(): void {
  if (splashDone || !appReady || beats < MIN_BEATS) return;
  splashDone = true;
  const splash = document.getElementById("splash");
  splash?.classList.add("ready"); // the trace lights up
  window.setTimeout(() => {
    splash?.classList.add("gone");
    document.body.classList.remove("booting");
    window.setTimeout(() => { splash?.remove(); splashLeft(); }, 700);
  }, 450);
}

/** Called once Roadie has loaded (or failed to): the splash leaves after the
 *  current pass, or straight away when the system asks for reduced motion. */
function hideSplash(_shown: number): void {
  appReady = true;
  const reduced = window.matchMedia("(prefers-reduced-motion: reduce)").matches;
  if (reduced || !document.getElementById("ecg-head")) beats = MIN_BEATS;
  maybeFinishSplash();
  // Safety net in case the animation never reports a pass (it always should).
  window.setTimeout(() => { beats = MIN_BEATS; maybeFinishSplash(); }, 15000);
}

void start();
