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
import fs from "node:fs";
import path from "node:path";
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
  await r.step(mode === "Guided" ? "Your situation" : "Choose");
}

/** Answers Guided's questions, up to the list of parts. */
async function answer(r, page, ...choices) {
  for (const c of choices) await (Array.isArray(c) ? r.reply(...c) : r.choose(c));
  await r.next();
  await r.see(page);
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
  await r.step(mode === "Guided" ? "Your situation" : "Choose");
}

// MARK: - The whole way through -------------------------------------------------------------------

/** What each mode ticks on the Choose step, on both computers. */
const CHOICES = {
  Guided: {
    export: async (r) => {
      for (const c of ["Run our service", "The same screens", "Yes, the other computer", "A USB stick"]) await r.choose(c);
    },
    outside: (r) => r.see("Because of your answers"),
    import: async (r) => { for (const c of ["Running the service", "No, “main” has", "No, something is different", "Yes, at the same times"]) await r.choose(c); },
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
      if (mode !== "Guided") await r.see("outside file(s)");
      await c.outside(r, page);
      await r.next();
      await toReview(r);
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
      await r.step(mode === "Guided" ? "What we'll bring in" : "Outside files");
      if (mode === "Guided") {
        await page.locator("summary", { hasText: "matching place" }).click();
        await r.press("Choose other places");
      }
      await r.choose("A folder I choose");
      r.picks.push(shows.picked);
      await r.press("Choose folder");
      await r.next();
      await r.see("restore point is always made first");
      await r.see("Also save a backup copy");
      if (mode !== "Guided") await r.choose("No, the restore point is enough");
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
  await answer(r, "Because of your answers", "Share just a few things", "A whole service", "Only some", "Sunday.proplaylist", ["How will you", "Not sure"]);
  for (const part of ["The show library", "Songs, sermons", "The look of the slides", "Videos, backgrounds", "Lower thirds", "One-click"]) await r.choose(part);
  await r.next();
  await toReview(r);
  await r.next("Review");
  await page.locator("summary", { hasText: "Save these" }).click();
  await page.getByLabel("Profile name").fill("Weekly");
  await r.press("Save profile");
  await r.see("Saved “Weekly”");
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
  await r.choose("Share just a few");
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
  await r.choose("Keep a safety copy");
  for (let i = 0; i < 10; i++) assert.equal(await gap(), 0);
}));

// MARK: - Third review ----------------------------------------------------------------------------

/** Opens an archive, up to the comparison, with these boxes ticked. */
async function compare(r, ...labels) {
  await startImport(r, archives.Everything, "Advanced");
  for (const l of labels) await r.tick(l);
  await r.next();
}

const lastCall = (r, cmd) => r.calls.filter((c) => c.cmd === cmd).at(-1)?.args;
const WORKSPACE = "Workspace library (ProPresenter 22 and later)";
const LIBRARIES = "Libraries (presentations)";
const OUTSIDE = "Files outside ProPresenter's folders";

function importProfile(changes) {
  return { schemaVersion: 1, id: "x", name: "Full clone", kind: "import", createdAt: "2026-01-01T00:00:00Z", createdOn: "t", export: null,
    import: { mode: "advanced", categories: ["libraries"], includeSetup: true, includePreferences: false, defaultPolicy: "clearAndReplace", policiesByCategory: {},
      extraBackupFolder: null, includeExternal: false, externalPlacements: {}, externalFolder: null, ...changes } };
}

test("a profile counts for one start, says so, and can be dropped", () => roadie("portable", {}, async (r, page) => {
  r.hooks.profiles_list = async () => ({ ok: [importProfile()] });
  await r.section("profiles");
  await r.press("Import with this");
  await r.see("Using the profile “Full clone”");
  await r.section("settings");
  await r.section("import");
  await r.see("Open a .roadie folder");
  assert.equal(await page.getByText("Using the profile").count(), 0, "an abandoned profile is gone");
  await r.section("profiles");
  await r.press("Import with this");
  r.picks.push(archives.Everything);
  await r.press("Open a .roadie folder");
  await r.step("About");
  assert.equal(await page.locator("label.choice.selected").count(), 1);
  await r.press("Don't use it");
  await r.step("About");
  assert.equal(await page.locator("label.choice.selected").count(), 0);
}));

test("Advanced never brings thumbnails that aren't ticked there", () => roadie("portable", {}, async (r, page) => {
  await startImport(r, archives.Everything, "Guided");
  await answer(r, "Because of your answers", ["What is this", "Not sure"], "No, “main” has", "No, something is different", ["Should this", "No"]);
  await r.choose("Preview pictures");
  assert.match(await r.text(), /The show library[^\n]*4\.0 MB/, "sizes don't include the thumbnails inside");
  await r.press("Back");
  await r.press("Back");
  await r.choose("Advanced");
  await r.next();
  await r.tick(WORKSPACE);
  assert.ok(!(await page.getByLabel(THUMBS, { exact: true }).isChecked()));
  await r.next();
  await r.see("restore point is always made first");
  assert.equal(lastCall(r, "import_plan").args.includeThumbnails, false);
}));

test("a single picked thumbnail comes along with its workspace", () => roadie("portable", {}, async (r, page) => {
  await startImport(r, archives.Everything, "Advanced");
  await page.getByLabel(`Expand ${THUMBS}`).click();
  await page.locator(".cat-group", { hasText: "Thumbnail previews" }).locator("button.twisty").nth(1).click();
  await page.getByLabel("Expand a", { exact: true }).click();
  await r.tick("support/Workspaces/1744/Thumbnails/a/t1.jpg");
  await r.tick(WORKSPACE);
  await r.next();
  await r.see("restore point is always made first");
  await r.next("Review");
  await r.see("Will write");
  assert.match(await r.text(), /Will write\s+3 file/);
}));

test("Done waits for a running check, and the repair works", async () => {
  const own = makeShows();
  const r = await openRoadie(own.portable, "portable");
  try {
    await startImport(r, archives.Everything, "Advanced");
    await r.tick(LIBRARIES);
    await r.next();
    await r.see("restore point is always made first");
    await r.choose("No, the restore point");
    await r.next("Review");
    await r.see("Will write");
    await r.understandAll();
    r.hooks.import_run = async (_, real) => { const x = await real(); x.ok.guard.openedAnyway = true; return x; };
    await r.next("Import");
    await r.see("and verified them.");
    fs.writeFileSync(path.join(own.portable, "home/Documents/ProPresenter/Libraries/Kids/Song.pro"), "changed by ProPresenter");
    r.hooks.import_repair_check = async (_, real) => { await pause(600); return real(); };
    await r.press("Check what changed");
    await pause(100);
    await r.page.locator(".footer button.primary").click({ force: true, timeout: 1000 }).catch(() => undefined);
    assert.equal(r.calls.filter((c) => c.cmd === "close_archive").length, 0);
    await r.choose("Repair just 1 file");
    await r.press("Continue");
    await r.see("Repaired and verified.");
    await r.next("Done");
    await r.see("This computer");
    assert.deepEqual(r.errors, []);
  } finally {
    await r.close();
    own.remove();
  }
});

test("a profile keeps the careful choice made for a folder inside an item", () => roadie("portable", {}, async (r, page) => {
  await startImport(r, archives.Everything, "Advanced");
  await page.getByLabel(`Expand ${LIBRARIES}`).click();
  await page.getByLabel("Expand Libraries", { exact: true }).click();
  await r.tick("docs/Libraries/Default");
  await r.tick("docs/Libraries/Kids");
  await r.next();
  await r.see("restore point is always made first");
  await page.locator("select").first().selectOption("keepExisting");
  await r.see("restore point is always made first");
  await r.next("Review");
  await r.see("Will write");
  await page.locator("summary", { hasText: "Save these" }).click();
  await page.getByLabel("Profile name").fill("Careful");
  await r.press("Save profile");
  await r.see("Saved “Careful”");
  assert.deepEqual(lastCall(r, "profile_save").profile.import.policiesByCategory, { libraries: "keepExisting" });
}));

test("a profile that can't be saved says so next to the button", () => roadie("portable", {}, async (r, page) => {
  await compare(r, LIBRARIES);
  await r.see("restore point is always made first");
  await r.choose("No, the restore point");
  await r.next("Review");
  await r.see("Will write");
  r.hooks.profile_save = async () => ({ err: "Couldn't write to the USB drive." });
  await page.locator("summary", { hasText: "Save these" }).click();
  await page.getByLabel("Profile name").fill("K");
  await r.press("Save profile");
  await r.see("Couldn't write to the USB drive.");
  assert.ok(await page.locator(".question .error").evaluate((e) => e.getBoundingClientRect().top >= 0 && e.getBoundingClientRect().bottom <= window.innerHeight));
}));

test("notes aren't disturbed while free space is looked up", () => roadie("main", {}, async (r, page) => {
  await startExport(r, "Advanced");
  await r.tick("Media");
  await r.next();
  await r.see("outside file(s)");
  await r.next();
  r.hooks.destination_info = async (_, real) => { await pause(500); return real(); };
  await toReview(r);
  await page.getByLabel("Notes").click();
  await page.keyboard.type("Easter services ", { delay: 40 });
  await pause(300);
  await page.keyboard.type("bring the backdrop");
  assert.equal(await page.getByLabel("Notes").inputValue(), "Easter services bring the backdrop");
}));

test("the restore picker keeps lists open, the keyboard's place, and the library whole", async () => {
  const own = makeShows();
  for (let i = 0; i < 45; i++) fs.writeFileSync(path.join(own.main, `home/Documents/ProPresenter/Libraries/Default/Song ${i}.pro`), `x${i}`);
  fs.mkdirSync(path.join(own.portable, "home/Library/Application Support/RenewedVision/ProPresenter/Workspaces"), { recursive: true });
  fs.writeFileSync(path.join(own.portable, "home/Library/Application Support/RenewedVision/ProPresenter/Workspaces/list.json"), "mine");
  const main = await openRoadie(own.main, "main");
  await startExport(main, "Everything");
  await main.understandAll();
  await main.next();
  await main.see("outside file(s)");
  await main.next();
  main.picks.push(own.out);
  await main.press("Choose another folder");
  await main.see("Chosen folder");
  await main.next("Review");
  await main.see("What's included");
  await main.understandAll();
  await main.next("Export");
  await main.see("Export complete");
  const archive = (await main.page.textContent(".success .mono")).trim();
  await main.close();
  const r = await openRoadie(own.portable, "portable");
  const page = r.page;
  try {
    await startImport(r, archive, "Advanced");
    await r.tick(LIBRARIES);
    await r.tick(WORKSPACE);
    await r.next();
    await r.see("restore point is always made first");
    await r.choose("No, the restore point");
    await r.next("Review");
    await r.see("Will write");
    await r.understandAll();
    await r.next("Import");
    await r.see("and verified them.");
    await r.section("restore");
    await r.press("Choose items");
    await r.see("Choose what to restore");
    const group = page.locator(".group-head", { hasText: "docs/Libraries" });
    assert.equal(await group.locator("button").innerText(), "Show", "long lists start closed");
    await group.locator("button").click();
    const box = page.locator(".change-row", { hasText: "Song 7.pro" }).locator("input");
    await box.focus();
    await page.keyboard.press("Space");
    assert.equal(await group.locator("button").innerText(), "Hide");
    assert.match(await page.evaluate(() => document.activeElement.closest("label").textContent), /Song 7\.pro/);
    await page.locator(".change-row", { hasText: "Workspaces/list.json" }).locator("input").check();
    assert.ok(await page.locator(".change-row", { hasText: "Workspaces/1744/db.sqlite" }).locator("input").isChecked(), "the library goes as a whole");
    assert.deepEqual(r.errors, []);
  } finally {
    await r.close();
    own.remove();
  }
});

test("an export profile brings back exactly the outside files that were picked", async () => {
  const own = makeShows();
  const extra = path.join(own.main, "home/Movies/private.mov");
  fs.writeFileSync(extra, Buffer.alloc(900_000, "z"));
  fs.appendFileSync(path.join(own.main, "home/Documents/ProPresenter/Libraries/Kids/Song.pro"), `\n\x30file://${extra}\x22\x00`);
  const r = await openRoadie(own.main, "main");
  try {
    await startExport(r, "Advanced");
    await r.tick("Themes (slide templates)");
    await r.next();
    await r.see("outside file(s)");
    await r.page.locator("label.switch", { hasText: "clip.mov" }).click();
    await r.next();
    r.picks.push(own.out);
    await r.press("Choose another folder");
    await r.see("Chosen folder");
    const size = async () => (await r.text()).match(/Your selection is about ([^.]+\.\d \w+)/)[1];
    const before = await size();
    await r.next("Review");
    await r.see("What's included");
    await r.page.locator("summary", { hasText: "Save these" }).click();
    await r.page.getByLabel("Profile name").fill("One");
    await r.press("Save profile");
    await r.see("Saved “One”");
    await r.section("profiles");
    await r.press("Export with this");
    await r.see("outside file(s)");
    await r.next();
    await r.see("Your selection");
    assert.equal(await size(), before);
    await r.choose("Dry run");
    await r.next("Review");
    await r.see("What's included");
    await r.understandAll();
    await r.next("Run dry run");
    await r.see("Dry run complete");
    await r.press("Back to review");
    await r.see("What's included");
    assert.match(await r.text(), /Real export/);
  } finally {
    await r.close();
    own.remove();
  }
});

test("outside files with nowhere to go are pointed out, with a way to fix it", () => roadie("portable", {}, async (r, page) => {
  r.hooks.import_plan = async (args, real) => {
    const x = await real();
    if (Object.values(args.args.placements).includes("sameLocation")) x.ok.plan.unplaced = lastGroups.map((g) => g.title);
    return x;
  };
  let lastGroups = [];
  r.hooks.open_archive = async (_, real) => { const x = await real(); lastGroups = x.ok.externalGroups; return x; };
  await startImport(r, archives.Everything, "Advanced");
  await r.tick(OUTSIDE);
  await r.next();
  await r.step("Outside files");
  await r.choose("The same place");
  await r.next();
  await r.see("Some outside files won't be imported");
  await r.press("Choose a folder instead");
  await r.step("Outside files");
  assert.match(await page.locator("label.choice.selected").innerText(), /A folder I choose/);
}));

test("an archive opens once on a double click, and links can be updated later", () => roadie("portable", {}, async (r, page) => {
  r.hooks.app_info = async (_, real) => { const x = await real(); x.ok.settings.experimental.updateLinks = true; return x; };
  await r.section("home");
  for (const round of [1, 2]) {
    await r.section("import");
    await r.see("Open a .roadie folder");
    r.picks.push(archives.Everything, archives.Everything);
    const opened = r.calls.filter((c) => c.cmd === "open_archive").length;
    r.hooks.open_archive = async (_, real) => { await pause(200); return real(); };
    await page.locator("button", { hasText: "Open a .roadie folder" }).dblclick();
    await r.step("About");
    assert.equal(r.calls.filter((c) => c.cmd === "open_archive").length, opened + 1);
    r.picks.length = 0;
    await r.choose("Advanced");
    await r.next();
    await r.tick(OUTSIDE);
    await r.next();
    await r.choose("A folder I choose");
    r.picks.push(shows.picked);
    await r.press("Choose folder");
    if (round === 2) await r.choose("Update links");
    await r.next();
    await r.see("restore point is always made first");
    await r.next("Review");
    await r.see("Will write");
    const go = page.locator(".footer button.primary");
    if (round === 1 && await go.isEnabled()) {
      await go.click();
      await r.see("and verified them.");
    }
    if (round === 2) assert.ok(await go.isEnabled(), "nothing to copy, but links to update");
  }
}));

test("quick changes don't start a second scan, and the last click in the sidebar wins", () => roadie("main", {}, async (r) => {
  r.hooks.children = async (_, real) => { await pause(700); return real(); };
  r.hooks.scan_external = async (_, real) => { await pause(1200); return real(); };
  await startExport(r, "Guided");
  await answer(r, "Because of your answers", "Share just a few", "A whole service", "Only some", "All of them", "A USB stick");
  assert.equal(r.calls.filter((c) => c.cmd === "scan_external").length, 1);
  let n = 0;
  r.hooks.app_info = async (_, real) => { await pause(n++ ? 20 : 500); return real(); };
  await r.section("restore");
  await r.section("settings");
  await pause(800);
  assert.equal(await r.heading(), "Settings");
}));

test("a tree someone opened stays open", () => roadie("main", {}, async (r, page) => {
  r.hooks.not_offered = async () => { await pause(600); return { ok: ["Cloud workspace"] }; };
  await startExport(r, "Advanced");
  const media = page.getByLabel("Expand Media", { exact: true }).first();
  await media.click();
  await r.see("Not offered on purpose");
  assert.equal(await media.getAttribute("aria-expanded"), "true");
}));

test("another backup choice doesn't compare everything again", () => roadie("portable", {}, async (r) => {
  await compare(r, LIBRARIES);
  await r.see("Also save a backup copy");
  const plans = () => r.calls.filter((c) => c.cmd === "import_plan").length;
  const before = plans();
  r.picks.push(shows.picked);
  await r.choose("Yes, also save a backup copy");
  await r.press("Choose folder");
  await r.next("Review");
  await r.see("Extra backup copy");
  assert.equal(plans(), before);
}));

test("Cancel stops a running task and says what happened", async () => {
  const own = makeShows();
  for (let i = 0; i < 12; i++) fs.writeFileSync(path.join(own.main, `home/Documents/ProPresenter/Media/big${i}.mov`), Buffer.alloc(40_000_000, `${i}`));
  const r = await openRoadie(own.main, "main");
  try {
    await startExport(r, "Advanced");
    await r.tick("Media");
    await r.next();
    await r.see("outside file(s)");
    await r.next();
    r.picks.push(own.out);
    await r.press("Choose another folder");
    await r.see("Chosen folder");
    await r.next("Review");
    await r.see("What's included");
    await r.next("Export");
    await r.page.locator(".progress button.danger").click();
    await r.see("The export stopped");
    await r.see("Cancelled.");
    assert.deepEqual(fs.readdirSync(own.out), [], "nothing half-finished is left");
  } finally {
    await r.close();
    own.remove();
  }
});

test("dialogs keep the keyboard inside, and progress speaks up only at each step", () => roadie("main", {}, async (r, page) => {
  assert.equal(await page.locator(".nav[aria-current=page]").innerText(), "Home");
  await page.locator("#foot-fine button").click();
  const view = page.locator("dialog#disclaimer-view");
  await view.waitFor();
  assert.ok(await view.evaluate((d) => d.matches(":modal")));
  await page.keyboard.press("Escape");
  await view.waitFor({ state: "detached" });
  await page.evaluate(() => window.__events["launch-guard"]({ payload: { id: "q", taskWord: "export", risk: "It could change files.", timeoutSecs: 60 } }));
  const guard = page.locator("dialog#launch-guard");
  await page.keyboard.press("Escape");
  await page.keyboard.press("Escape");
  assert.ok(await guard.isVisible(), "this one needs an answer");
  r.hooks.launch_guard_answer = async () => ({ ok: null });
  await guard.getByText("Cancel the launch (recommended)").click();
  await guard.waitFor({ state: "detached" });
  assert.equal(lastCall(r, "launch_guard_answer").decision, "cancelLaunch");
  await startExport(r, "Everything");
  assert.match(await page.locator("[aria-current=step]").innerText(), /Choose/);
  r.hooks.scan_external = async () => { await pause(300); return { err: "Cancelled." }; };
  await r.understandAll();
  await r.next();
  assert.equal(await page.locator(".progress .sr-only[role=status]").innerText(), "Looking for outside files");
  assert.equal(await page.locator(".progress[aria-live]").count(), 0);
}));

// MARK: - Guided ----------------------------------------------------------------------------------

/** The parts ticked in each of the two lists, by title. */
const parts = (page, title) => page.locator("fieldset, .question", { has: page.getByRole("heading", { name: title, exact: true }) }).locator("label.choice")
  .evaluateAll((rows) => rows.map((x) => ({ title: x.querySelector(".t").textContent.split(" · ")[0], on: x.querySelector("input").checked, why: x.querySelector(".d")?.textContent ?? "" })));

test("Guided picks no answer, but the answers pick the parts and say why", () => roadie("main", {}, async (r, page) => {
  await startExport(r, "Guided");
  assert.equal(await page.locator("#view input:checked").count(), 0);
  assert.ok(await page.locator(".footer button.primary").isDisabled());
  await r.choose("Run our service");
  assert.equal(await page.locator("#view input:checked").count(), 1, "other questions stay open");
  await answer(r, "Because of your answers", "Different screens", "No, or only", "Dropbox");
  const taken = await parts(page, "We'll take");
  const left = await parts(page, "Staying behind");
  assert.ok(taken.every((p) => p.on && p.why.length > 10) && left.every((p) => !p.on && p.why.length > 10));
  assert.ok(taken.some((p) => p.title.startsWith("Files kept outside")));
  assert.deepEqual(left.map((p) => p.title), ["The schedule", "Stage screen layouts", "Preview pictures"]);
  // Changing a part keeps it where it is; a new answer starts over.
  await r.choose("Stage screen layouts");
  assert.ok((await parts(page, "Staying behind")).find((p) => p.title === "Stage screen layouts").on);
  await r.press("Back");
  await r.choose("The same screens");
  await r.next();
  await r.see("Because of your answers");
  assert.match((await parts(page, "We'll take")).find((p) => p.title === "Stage screen layouts").why, /same screens/);
}));

test("Guided: a safety copy asks less and takes more", () => roadie("main", {}, async (r, page) => {
  await startExport(r, "Guided");
  await r.choose("Keep a safety copy");
  await r.see("Where will you keep the copy?");
  assert.equal(await page.locator("fieldset").count(), 2);
  await answer(r, "Because of your answers", "A USB stick");
  assert.deepEqual((await parts(page, "Staying behind")).map((p) => p.title), ["Preview pictures"]);
}));

test("Guided: a few things bring what they need, and nothing else", () => roadie("main", {}, async (r, page) => {
  await startExport(r, "Guided");
  await answer(r, "Because of your answers", "Share just a few", "Lower thirds", "Upload it");
  const taken = await parts(page, "We'll take");
  assert.match(taken.find((p) => p.title.startsWith("Lower thirds")).why, /^You asked for this/);
  assert.match(taken.find((p) => p.title.startsWith("Videos")).why, /“Lower thirds, logos and other overlays” can use these/);
  assert.ok(!taken.some((p) => p.title === "The show library"), "a whole library isn't swapped for a lower third");
  assert.ok((await parts(page, "Staying behind")).some((p) => p.title.startsWith("Songs, sermons")));
  assert.ok(!taken.some((p) => p.title.startsWith("Files kept outside")), "only songs use the outside file here");
  await r.next();
  await r.see("with the .zip copy");
  await r.press("Back");
  await r.press("Back");
  await r.choose("Songs and lyrics");
  await r.next();
  await r.see("Because of your answers");
  assert.match((await parts(page, "We'll take")).find((p) => p.title === "The show library").why, /swaps the other computer's whole/);
}));

test("Guided: the places offered fit how it travels", () => roadie("main", {}, async (r) => {
  const info = (p, cloud) => ({ path: p, availableBytes: 9e12, fileSystem: "x", maxFileBytes: null, cloudProvider: cloud, writable: true, driveId: p });
  let stick = false;
  r.hooks.destinations = async () => ({ ok: [{ title: "Dropbox", info: info("/dbx", "Dropbox") }, { title: "Desktop", info: info("/desk", null) }, ...(stick ? [{ title: "Drive: STICK", info: info("/stick", null) }] : [])] });
  await startExport(r, "Guided");
  await answer(r, "Because of your answers", "Keep a safety copy", "A USB stick");
  await r.next();
  await r.see("No USB stick or external drive is connected");
  assert.doesNotMatch(await r.text(), /\/dbx|\/desk/);
  stick = true;
  await r.press("Look again");
  await r.see("Drive: STICK");
}));

test("Guided: keeping this computer's songs says what doesn't come in", () => roadie("portable", {}, async (r, page) => {
  await startImport(r, archives.Everything, "Guided");
  await answer(r, "Because of your answers", ["What is this", "Not sure"], "Yes, keep this", "Yes, the same", ["Should this", "Not sure"]);
  const out = await parts(page, "Staying out");
  assert.match(out.find((p) => p.title === "The schedule").why, /nothing will start by itself/);
  await r.next();
  await r.see("Some things stay the way they are here");
  const sent = lastCall(r, "import_plan").args;
  assert.equal(sent.defaultPolicy, "keepExisting");
  assert.equal(sent.policies["docs/Configuration/Stage"], "replace", "the screens answer still counts");
  assert.ok(!sent.selection.includes("docs/Configuration/Calendar"));
}));

test("Guided: a few things never offer to clear everything else out", () => roadie("portable", {}, async (r, page) => {
  await startImport(r, archives.Everything, "Guided");
  await r.choose("Running the service");
  await r.choose("No, and this computer should match");
  await r.choose("I only need a few");
  assert.equal(await page.getByText("should match it exactly").count(), 0);
  await r.choose("The look of our slides");
  assert.ok(await page.locator(".footer button.primary").isDisabled(), "the dropped answer has to be given again");
}));

test("Guided: putting a computer back skips what its own copy already answers", () => roadie("portable", {}, async (r) => {
  r.hooks.open_archive = async (_, real) => { const x = await real(); Object.assign(x.ok, { sameComputer: true, screensHere: 2, screensThere: 4 }); return x; };
  await startImport(r, archives.Everything, "Guided");
  await r.see("This archive was made on this very computer.");
  await r.choose("Running the service");
  await r.see("Roadie sees 2 screens connected here now. “main” had 4");
  await answer(r, "Because of your answers", "Putting this computer back", "No, and this computer should match");
  assert.match(await r.text(), /It was made on this computer/);
}));
