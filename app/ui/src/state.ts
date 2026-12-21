// =============================================================================
// File        : state.ts
// Project     : Roadie for ProPresenter (https://github.com/id10tmau5/roadie-for-propresenter)
// Description : Shared app state and navigation.
// Author      : Rocky Cooper (id10tmau5)
// Version     : 1.0.0
// Created     : 2026-12-21
// License     : MIT
// =============================================================================

import { api, AppInfo, ExportProfile, ImportProfile } from "./api.js";

export type Route = "home" | "export" | "import" | "restore" | "readiness" | "fleet" | "systems" | "profiles" | "settings";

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

  async go(route: Route): Promise<void> {
    if (this.busy) return;
    document.querySelectorAll<HTMLButtonElement>(".nav").forEach((b) => b.classList.toggle("active", b.dataset.route === route));
    const view = this.view();
    view.textContent = "";
    view.scrollTop = 0;
    const r = renderers.get(route);
    if (r) await r(view);
    // Restart the "rise in" animation for the new screen.
    view.classList.remove("enter");
    void view.offsetWidth;
    view.classList.add("enter");
    view.focus();
  },
};
