// =============================================================================
// File        : harness.mjs
// Project     : Roadie for ProPresenter (https://github.com/id10tmau5/roadie-pp)
// Description : Runs Roadie's real interface in headless Chromium, with the
//               app's own Content-Security-Policy, on top of the real engine
//               (the ui_bridge example). Everything happens in a temporary
//               folder with a small made-up show.
// Author      : Rocky Cooper (id10tmau5)
// Version     : 1.0.0
// Created     : 2026-12-23
// License     : MIT
// =============================================================================

import { spawn } from "node:child_process";
import fs from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";
import readline from "node:readline";
import { fileURLToPath } from "node:url";
import { chromium } from "playwright";

const APP = path.join(path.dirname(fileURLToPath(import.meta.url)), "..");
const UI = path.join(APP, "ui");
const BRIDGE = process.env.UI_BRIDGE ?? path.join(APP, "..", "target", "debug", "examples", "ui_bridge");
const CSP = JSON.parse(fs.readFileSync(path.join(APP, "src-tauri", "tauri.conf.json"), "utf8")).app.security.csp;
const DOCS = "home/Documents/ProPresenter";
const SUPPORT = "home/Library/Application Support/RenewedVision/ProPresenter";
const TYPES = { ".html": "text/html", ".js": "text/javascript", ".css": "text/css", ".svg": "image/svg+xml" };

/** Writes a file of `size` bytes whose content depends on its name. */
function put(root, name, size) {
  const file = path.join(root, name);
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, Buffer.alloc(size, `${name} `));
}

/** Two made-up computers: "main" with a full show, "portable" with a little. */
export function makeShows() {
  const base = fs.mkdtempSync(path.join(os.tmpdir(), "roadie-ui-"));
  const main = path.join(base, "main");
  const portable = path.join(base, "portable");
  const files = {
    [`${DOCS}/Libraries/Default/Amazing Grace.pro`]: 20_000,
    [`${DOCS}/Libraries/Default/Sermon.pro`]: 30_000,
    [`${DOCS}/Libraries/Kids/Song.pro`]: 5_000,
    [`${DOCS}/Playlists/Library`]: 900,
    [`${DOCS}/Playlists/Media`]: 500,
    [`${DOCS}/Playlists/Audio`]: 300,
    [`${DOCS}/Themes/Lower.pro`]: 4_000,
    [`${DOCS}/Media/loop.mov`]: 3_000_000,
    [`${DOCS}/Media/bg.png`]: 2_000_000,
    [`${DOCS}/Configuration/Props`]: 700,
    [`${DOCS}/Configuration/Macros`]: 600,
    [`${DOCS}/Configuration/Stage`]: 1_500_000,
    [`${DOCS}/Configuration/Calendar`]: 300,
    [`${SUPPORT}/Workspaces/1744/db.sqlite`]: 4_000_000,
    [`${SUPPORT}/Workspaces/list.json`]: 100,
    [`${SUPPORT}/Workspaces/1744/Thumbnails/a/t1.jpg`]: 2_500_000,
    "home/Movies/clip.mov": 1_800_000,
  };
  for (const [name, size] of Object.entries(files)) put(main, name, size);
  const clip = path.join(main, "home/Movies/clip.mov");
  fs.appendFileSync(path.join(main, `${DOCS}/Libraries/Default/Sermon.pro`), `\n\x30file://${clip}\x22\x00`);
  put(portable, `${DOCS}/Libraries/Default/Amazing Grace.pro`, 10);
  put(portable, `${DOCS}/Libraries/Default/Only Here.pro`, 10);
  fs.mkdirSync(path.join(portable, SUPPORT), { recursive: true });
  for (const d of ["out", "picked"]) fs.mkdirSync(path.join(base, d));
  return { base, main, portable, out: path.join(base, "out"), picked: path.join(base, "picked"), remove: () => fs.rmSync(base, { recursive: true, force: true }) };
}

/** Every file below `home`, with its size and content: to compare before and after. */
export function snapshot(root) {
  const seen = {};
  for (const f of fs.readdirSync(path.join(root, "home"), { recursive: true })) {
    const full = path.join(root, "home", f);
    if (fs.statSync(full).isFile()) seen[f] = fs.readFileSync(full).toString("latin1");
  }
  return seen;
}

/** The engine, answering one command at a time over stdin and stdout. */
function startEngine(root, name) {
  const child = spawn(BRIDGE, [root, name], { stdio: ["pipe", "pipe", "inherit"] });
  const waiting = new Map();
  let last = 0;
  readline.createInterface({ input: child.stdout }).on("line", (line) => {
    const m = JSON.parse(line);
    const w = waiting.get(m.id);
    if (!w) return;
    if (m.progress) w.progress(m.progress);
    else {
      waiting.delete(m.id);
      w.done("ok" in m ? { ok: m.ok } : { err: m.err });
    }
  });
  return {
    call: (cmd, args = {}, progress = () => undefined) => new Promise((done) => {
      waiting.set(++last, { done, progress });
      child.stdin.write(`${JSON.stringify({ id: last, cmd, args })}\n`);
    }),
    stop: () => child.kill(),
  };
}

function startServer() {
  return http.createServer((req, res) => {
    const file = path.join(UI, req.url === "/" ? "index.html" : req.url.split("?")[0]);
    if (!fs.existsSync(file)) return res.writeHead(404).end();
    res.writeHead(200, { "content-type": TYPES[path.extname(file)] ?? "text/plain", "content-security-policy": CSP }).end(fs.readFileSync(file));
  }).listen(0);
}

/** Stands in for Tauri inside the page (runs in the browser). */
function fakeTauri() {
  window.__channels = {};
  window.__events = {};
  let n = 0;
  class Channel {
    constructor() {
      this.id = `c${++n}`;
      window.__channels[this.id] = this;
    }
  }
  window.__TAURI__ = {
    core: {
      Channel,
      invoke: async (cmd, args = {}) => {
        let channel = null;
        const plain = {};
        for (const [k, v] of Object.entries(args ?? {})) {
          if (v instanceof Channel) channel = v.id;
          else plain[k] = v;
        }
        const r = await window.__invoke(cmd, plain, channel);
        if ("err" in r) throw r.err;
        return r.ok;
      },
    },
    event: { listen: async (name, cb) => { window.__events[name] = cb; return () => undefined; } },
    dialog: { open: () => window.__pick(), save: () => window.__pick(), ask: (m) => window.__ask(m) },
  };
}

/** Opens Roadie as one of the computers. `hooks` can replace single commands,
 *  `picks` answers the next folder and file pickers. */
export async function openRoadie(root, name, { motion = false } = {}) {
  const engine = startEngine(root, name);
  await engine.call("accept_disclaimer");
  const server = startServer();
  const browser = await chromium.launch();
  const context = await browser.newContext({ viewport: { width: 1120, height: 780 }, reducedMotion: motion ? "no-preference" : "reduce" });
  const page = await context.newPage();
  page.setDefaultTimeout(15_000);
  const roadie = { page, hooks: {}, picks: [], calls: [], asked: [], askDelay: 0, errors: [] };
  page.on("pageerror", (e) => roadie.errors.push(e.message));
  page.on("console", (m) => { if (m.type() === "error") roadie.errors.push(m.text()); });
  await page.exposeFunction("__invoke", async (cmd, args, channel) => {
    roadie.calls.push({ cmd, args });
    const report = (u) => { if (channel) page.evaluate(([c, x]) => window.__channels[c]?.onmessage?.(x), [channel, u]).catch(() => undefined); };
    const real = () => engine.call(cmd, args, report);
    return roadie.hooks[cmd] ? roadie.hooks[cmd](args, real) : real();
  });
  await page.exposeFunction("__pick", () => roadie.picks.shift() ?? null);
  await page.exposeFunction("__ask", async (message) => {
    roadie.asked.push(message);
    await new Promise((r) => setTimeout(r, roadie.askDelay));
    return true;
  });
  await page.addInitScript(fakeTauri);
  await page.goto(`http://127.0.0.1:${server.address().port}/`);
  await page.waitForFunction(() => !document.getElementById("splash"), null, { timeout: 30_000 });
  return Object.assign(roadie, actions(page), {
    close: async () => {
      await browser.close();
      server.close();
      engine.stop();
    },
  });
}

/** What a person does: open a section, pick a choice, press a button. */
function actions(page) {
  const view = page.locator("#view");
  const starts = (t) => new RegExp(`^\\s*${t.replace(/[.*+?()[\]\\]/g, "\\$&")}`);
  return {
    section: (route) => page.click(`.nav[data-route=${route}]`),
    choose: (text) => view.locator("label.choice, label.switch").filter({ hasText: starts(text) }).first().click(),
    /** One answer to the question that starts with this text. */
    reply: (question, text) => view.locator("fieldset, .question").filter({ has: page.getByRole("heading", { name: starts(question) }) })
      .locator("label.choice").filter({ hasText: starts(text) }).first().click(),
    press: (text) => view.locator("button", { hasText: text }).first().click(),
    next: (label = "Next") => view.locator(".footer button.primary", { hasText: label }).click(),
    tick: (label) => page.getByLabel(label, { exact: true }).check(),
    step: (name) => page.locator(".steps .now", { hasText: name }).waitFor(),
    see: (text) => view.getByText(text).first().waitFor(),
    text: () => view.innerText(),
    selected: () => page.locator(".size-total").innerText(),
    heading: () => page.locator("#view h1").first().innerText(),
    understandAll: async () => {
      const open = view.locator("label", { hasText: "I understand" }).locator("input:not(:checked)");
      while (await open.count()) await open.first().click();
    },
  };
}

export const pause = (ms) => new Promise((r) => setTimeout(r, ms));
