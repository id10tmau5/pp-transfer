// =============================================================================
// File        : interface.test.mjs
// Project     : Roadie for ProPresenter (https://github.com/id10tmau5/roadie-pp)
// Description : Interface tests: a full export and import in Guided, Advanced
//               and Everything modes, plus the cases that broke before (lost
//               errors, late answers on the wrong screen, double clicks,
//               size totals, saved profiles, keyboard use).
//               Run: npm run test:ui (after building the ui_bridge example)
// Author      : Rocky Cooper (id10tmau5)
// Version     : 1.0.0
// Created     : 2026-12-23
// License     : MIT
// =============================================================================

import assert from "node:assert/strict";
import { after, before, test } from "node:test";
import { makeShows, openRoadie, pause, snapshot } from "./harness.mjs";

const THUMBS = "Thumbnail previews (optional)";
let shows;
const archives = {};
before(() => { shows = makeShows(); });
after(() => shows.remove());

/** Runs `job` in a fresh Roadie and checks nothing went wrong in the page. */
async function roadie(root, options, job) {
  const r = await openRoadie(shows[root], root, options);
  try {
    await job(r, r.page);
    assert.deepEqual(r.errors, [], "errors in the page");
  } finally {
    await r.close();
  }
}

async function startExport(r, mode) {
  await r.section("export");
  await r.step("How");
  await r.choose(mode);
  await r.next();
  await r.step("Choose");
}

async function toReview(r) {
  await r.step("Destination");
  r.picks.push(shows.out);
  await r.press("Choose another folder");
  await r.see("Chosen folder");
}

async function startImport(r, archive, mode) {
  await r.section("import");
  await r.see("Open a .roadie folder");
  r.picks.push(archive);
  await r.press("Open a .roadie folder");
  await r.step("About");
  await r.choose(mode);
  await r.next();
  await r.step("Choose");
}

// MARK: - The whole way through -------------------------------------------------------------------

/** What each mode ticks on the Choose step, on both computers. */
const CHOICES = {
  Guided: {
    export: async (r) => {
      for (const c of ["A backup", "Workspace library", "Presentations", "Playlists", "Media", "Only some playlists", "Sunday.proplaylist", "Yes, identical"]) await r.choose(c);
    },
    outside: (r) => r.choose("Yes, all of them"),
    import: async (r) => { for (const c of ["Workspace library", "Presentations", "Media", "Files from outside", "No, it's different"]) await r.choose(c); },
  },
  Advanced: {
    export: async (r) => { for (const c of ["Libraries (presentations)", "Workspace library (ProPresenter 22 and later)", "Media", THUMBS]) await r.tick(c); },
    outside: (r, page) => page.locator("label.switch", { hasText: "clip.mov" }).click(),
    import: async (r) => { for (const c of ["Libraries (presentations)", "Workspace library (ProPresenter 22 and later)", "Files outside ProPresenter's folders", THUMBS]) await r.tick(c); },
  },
  Everything: {
    export: async (r) => {
      await r.understandAll();
      await r.choose("Bring thumbnail previews");
    },
    outside: async () => undefined,
    import: async (r) => {
      await r.understandAll();
      await r.choose("Bring thumbnail previews");
    },
  },
};

for (const [mode, c] of Object.entries(CHOICES)) {
  test(`${mode}: export, import and undo`, async () => {
    await roadie("main", {}, async (r, page) => {
      await startExport(r, mode);
      await c.export(r);
      await r.next();
      await r.see("outside file(s)");
      await c.outside(r, page);
      await r.next();
      await toReview(r);
      if (mode === "Guided") await r.choose("Just the archive");
      const promised = (await r.text()).match(/Your selection is about ([\d.]+ \w+)/)[1];
      await r.next("Review");
      await r.see("What's included");
      const counted = (await r.text()).match(/files, ([\d.]+ \w+)/)[1];
      assert.equal(promised, counted, "the running total matches what's exported");
      await r.understandAll();
      await r.next("Export");
      await r.see("Export complete and verified.");
      archives[mode] = (await page.textContent(".success .mono")).trim();
    });

    const original = snapshot(shows.portable);
    await roadie("portable", {}, async (r, page) => {
      await startImport(r, archives[mode], mode);
      await c.import(r);
      await r.next();
      await r.step("Outside files");
      await r.choose("A folder I choose");
      r.picks.push(shows.picked);
      await r.press("Choose folder");
      await r.next();
      await r.see("restore point is always made first");
      if (mode === "Guided") await r.choose("Replace changed files");
      await r.see("Also save a backup copy");
      await r.choose("No, the restore point is enough");
      await r.see("Also save a backup copy");
      await r.next("Review");
      await r.see("Will write");
      await r.understandAll();
      await r.next("Import");
      await r.see("and verified them.");
      const thumbs = Object.keys(snapshot(shows.portable)).filter((f) => f.endsWith("t1.jpg"));
      assert.equal(thumbs.length, mode === "Guided" ? 0 : 1, "thumbnails only come when asked for");
      assert.notDeepEqual(snapshot(shows.portable), original);

      // A failed undo says so, and can be tried again.
      r.hooks.restore_undo = async () => ({ err: "The drive was unplugged." });
      await r.press("Undo this import");
      await r.see("The drive was unplugged.");
      delete r.hooks.restore_undo;
      await r.press("Undo this import");
      await r.see("Undone. That undo is restore point");
      assert.equal(await page.getByText("The drive was unplugged.").count(), 0);
      assert.deepEqual(snapshot(shows.portable), original);
    });
  });
}

// MARK: - Errors that must stay visible -----------------------------------------------------------

test("a failed undo is shown on Restore points and in the picker", () => roadie("portable", {}, async (r, page) => {
  r.hooks.restore_undo = async () => ({ err: "The drive was unplugged." });
  await r.section("restore");
  await r.press("Undo all");
  await r.see("The drive was unplugged.");
  await r.press("Choose items");
  await page.locator(".group-head input").first().click();
  await r.press("Undo selected");
  await page.getByRole("heading", { name: "Restore points" }).waitFor();
  await r.see("The drive was unplugged.");
}));

test("a failed import repeats only what the engine said", () => roadie("portable", {}, async (r) => {
  await startImport(r, archives.Advanced, "Advanced");
  await r.tick("Media");
  await r.next();
  await r.see("restore point is always made first");
  await r.next("Review");
  await r.see("Will write");
  r.hooks.import_run = async () => ({ err: "The import failed and the automatic rollback also failed." });
  await r.next("Import");
  await r.see("the automatic rollback also failed");
  assert.doesNotMatch(await r.text(), /undid everything|as it was/);
}));

test("cancelling the check of an archive isn't an error", () => roadie("portable", {}, async (r, page) => {
  r.hooks.open_archive = async () => ({ err: "Cancelled." });
  await r.section("import");
  r.picks.push(archives.Advanced);
  await r.press("Open a .roadie folder");
  await r.see("Nothing on this computer was changed.");
  assert.equal(await page.locator(".error").count(), 0);
}));

test("the comparison and the outside-file scan can be tried again", async () => {
  await roadie("portable", {}, async (r) => {
    let runs = 0;
    r.hooks.import_plan = async (_, real) => (++runs === 1 ? { err: "Something was busy." } : real());
    await startImport(r, archives.Advanced, "Advanced");
    await r.tick("Media");
    await r.next();
    await r.see("Something was busy.");
    await r.press("Back");
    await r.next();
    await r.see("restore point is always made first");
  });
  await roadie("main", {}, async (r) => {
    let runs = 0;
    r.hooks.scan_external = async (_, real) => (++runs === 1 ? { err: "Cancelled." } : real());
    await startExport(r, "Advanced");
    await r.tick("Media");
    await r.next();
    await r.press("Scan again");
    await r.see("outside file(s)");
  });
});

test("a folder that couldn't be opened opens on the next try", () => roadie("main", {}, async (r, page) => {
  let runs = 0;
  r.hooks.children = async (_, real) => (++runs === 1 ? { err: "Disk busy." } : real());
  await startExport(r, "Advanced");
  await page.getByLabel("Expand Libraries (presentations)").click();
  const row = page.getByLabel("Expand Libraries", { exact: true });
  await row.click();
  await r.see("Disk busy.");
  await row.click();
  await row.click();
  await r.see("Kids");
}));

// MARK: - Timing ----------------------------------------------------------------------------------

test("late answers never draw over another screen", () => roadie("main", {}, async (r) => {
  const late = async (_, real) => { await pause(500); return real(); };
  for (const [command, open] of [
    ["scan_live", () => r.section("export")],
    ["readiness", () => r.section("readiness")],
    ["scan_external", async () => { await startExport(r, "Everything"); await r.understandAll(); await r.next(); }],
  ]) {
    r.hooks = { [command]: late };
    await open();
    await pause(100);
    await r.section("settings");
    await pause(900);
    assert.equal(await r.heading(), "Settings", command);
    assert.doesNotMatch(await r.text(), /Checked \d|Scanned /, command);
  }
}));

test("double-clicking Import imports once", () => roadie("portable", {}, async (r, page) => {
  await startImport(r, archives.Advanced, "Advanced");
  await r.tick("Media");
  await r.next();
  await r.see("restore point is always made first");
  await r.next("Review");
  await r.see("Will write");
  r.askDelay = 300;
  r.hooks.import_run = async () => { await pause(300); return { err: "Stopped by the test." }; };
  await page.locator(".footer button.primary").dblclick();
  await r.see("Stopped by the test.");
  assert.equal(r.asked.length, 1);
  assert.equal(r.calls.filter((c) => c.cmd === "import_run").length, 1);
}));

test("a slow destination never replaces the one picked after it", () => roadie("main", {}, async (r, page) => {
  const info = (p, free) => ({ path: p, availableBytes: free, fileSystem: "x", maxFileBytes: null, cloudProvider: null, writable: true, driveId: p });
  r.hooks.destinations = async () => ({ ok: [{ title: "Big", info: info("/big", 9e12) }, { title: "Small", info: info("/small", 1e6) }] });
  r.hooks.destination_info = async ({ path }) => { await pause(path === "/big" ? 500 : 20); return { ok: info(path, path === "/big" ? 9e12 : 1e6) }; };
  await startExport(r, "Everything");
  await r.understandAll();
  await r.next();
  await r.see("outside file(s)");
  await r.next();
  await r.choose("Big");
  await r.choose("Small");
  await pause(800);
  assert.match(await page.locator(".size-warn").innerText(), /won't fit here/);
}));

// MARK: - Sizes and choices -----------------------------------------------------------------------

test("thumbnails count on their own and never hide under their workspace", () => roadie("main", {}, async (r, page) => {
  await startExport(r, "Advanced");
  await r.tick("Workspace library (ProPresenter 22 and later)");
  assert.match(await r.selected(), /4\.0 MB/);
  await r.tick(THUMBS);
  assert.match(await r.selected(), /6\.5 MB/);
  assert.ok(await page.getByLabel(THUMBS, { exact: true }).isEnabled());
  await page.getByLabel("Workspace library (ProPresenter 22 and later)", { exact: true }).uncheck();
  assert.match(await r.selected(), /2\.5 MB/);
}));

test("a partly picked folder shows it, in both groupings", () => roadie("main", {}, async (r, page) => {
  await startExport(r, "Advanced");
  await page.getByLabel("Expand Media", { exact: true }).first().click();
  await page.getByLabel("Expand Media", { exact: true }).last().click();
  await r.tick("docs/Media/bg.png");
  const half = (label) => page.getByLabel(label, { exact: true }).evaluate((e) => e.indeterminate);
  assert.ok(await half("Media"));
  assert.ok(await half("docs/Media"));
  await page.locator(".chip", { hasText: "Folder" }).click();
  assert.ok(await half("docs/Media"));
  assert.match(await r.selected(), /2\.0 MB/);
}));

test("a saved Guided export opens again with the same choices and size", () => roadie("main", {}, async (r, page) => {
  await startExport(r, "Guided");
  for (const c of ["A backup", "Playlists", "Only some playlists", "Sunday.proplaylist", "No, it's different"]) await r.choose(c);
  await r.next();
  await r.choose("No, only document them");
  await r.next();
  await toReview(r);
  await r.choose("Just the archive");
  await r.next("Review");
  await page.locator("summary", { hasText: "Save these" }).click();
  await page.getByLabel("Profile name").fill("Weekly");
  await r.press("Save profile");
  await r.section("profiles");
  await r.press("Export with this");
  await r.see("outside file(s)");
  await r.next();
  await r.see("Your selection is about 900 bytes.");
}));

test("macros get a neutral reminder about what they can use", () => roadie("main", {}, async (r) => {
  await startExport(r, "Advanced");
  await r.tick("Macros");
  await r.next();
  await r.see("outside file(s)");
  await r.next();
  await toReview(r);
  await r.next("Review");
  await r.see("Do your macros use anything else?");
}));

// MARK: - Keyboard and layout ---------------------------------------------------------------------

test("the keyboard works and keeps its place", () => roadie("main", { motion: true }, async (r, page) => {
  await page.locator(".card.big").first().focus();
  await page.keyboard.press("Enter");
  await r.step("How");
  await r.choose("Guided");
  await r.next();
  const box = page.locator("fieldset").nth(1).locator("input").nth(1);
  await box.focus();
  await page.keyboard.press("Space");
  assert.ok(await page.evaluate(() => document.activeElement.matches("fieldset input:checked")), "focus stays on the ticked box");
  for (const fieldset of await page.getByRole("group").all()) assert.ok(await fieldset.evaluate((e) => e.getAttribute("aria-labelledby") || e.getAttribute("aria-label")));
}));

test("the footer stays at the bottom of the window", () => roadie("main", { motion: true }, async (r, page) => {
  await startExport(r, "Guided");
  const gap = () => page.evaluate(() => window.innerHeight - document.querySelector(".footer").getBoundingClientRect().bottom);
  assert.equal(await gap(), 0);
  await r.choose("A backup");
  for (let i = 0; i < 10; i++) assert.equal(await gap(), 0);
}));
