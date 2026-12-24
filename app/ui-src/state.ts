// =============================================================================
// File        : state.ts
// Project     : Roadie for ProPresenter (https://github.com/id10tmau5/roadie-pp)
// Description : Shared app state and navigation.
// Author      : Rocky Cooper (id10tmau5)
// Version     : 1.0.0
// Created     : 2026-12-21
// License     : MIT
// =============================================================================

import { api, AppInfo, ExportProfile, ImportProfile, pick } from "./api.js";

export type Route = "home" | "export" | "import" | "restore" | "readiness" | "fleet" | "systems" | "profiles" | "settings";

/** Counts screens shown, so slow work can tell its screen is gone. */
let shown = 0;
let entering = 0;

type Renderer = (view: HTMLElement) => void | Promise<void>;

const renderers = new Map<Route, Renderer>();

export const app = {
  info: null as AppInfo | null,
  /** A profile the next export/import should start from. */
  exportProfile: null as ExportProfile | null,
  importProfile: null as ImportProfile | null,
  /** True while a task runs: navigation asks first. */
  busy: false,

  get i(): AppInfo {
    if (!this.info) throw new Error("Roadie isn't ready yet.");
    return this.info;
  },

  view(): HTMLElement {
    return document.getElementById("view") as HTMLElement;
  },

  register(route: Route, r: Renderer): void {
    renderers.set(route, r);
  },

  async refresh(): Promise<void> {
    this.info = await api.appInfo();
  },

  isOn(feature: string): boolean {
    return !!this.info?.settings.experimental[feature];
  },

  osWord(): string {
    return this.info?.platform === "windows" ? "PC" : "Mac";
  },

  /** Call when a screen starts; the result says whether it's still showing.
   *  Anything that finishes later checks it before drawing. */
  screen(): () => boolean {
    const mine = shown;
    return () => mine === shown;
  },

  /** A yes/no question before a task. A second click while it's open does nothing. */
  async confirm(message: string, title: string, okLabel: string): Promise<boolean> {
    if (this.busy) return false;
    this.busy = true;
    try {
      return await pick.ask(message, title, okLabel);
    } finally {
      this.busy = false;
    }
  },

  /** Plays the "rise in" animation once, then leaves the screen still. */
  enter(): void {
    const view = this.view();
    window.clearTimeout(entering);
    view.classList.remove("enter");
    void view.offsetWidth;
    view.classList.add("enter");
    entering = window.setTimeout(() => view.classList.remove("enter"), 800);
  },

  /** Opens a screen, with an optional message (such as an error) at the top. */
  async go(route: Route, message?: HTMLElement): Promise<void> {
    if (this.busy) return;
    shown += 1;
    const here = this.screen();
    document.querySelectorAll<HTMLButtonElement>(".nav").forEach((b) => b.classList.toggle("active", b.dataset.route === route));
    const view = this.view();
    view.textContent = "";
    view.scrollTop = 0;
    const r = renderers.get(route);
    if (r) await r(view);
    if (!here()) return;
    if (message) view.prepend(message);
    this.enter();
    view.focus();
  },
};
