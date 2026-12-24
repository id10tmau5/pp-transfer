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
    import: async (r) => { for (const c of ["Running the service", "No, “main” has the right", "No, something is different", "Yes, at the same times"]) await r.choose(c); },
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
  const info = (p, free) => ({ path: p, availableBytes: free, fileSystem: "x", maxFileBytes: null, cloudProvider: null, virtualDrive: false, shown: p, writable: true, blockedByPrivacy: false, driveId: p });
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
  await answer(r, "Because of your answers", "Share just a few things", "A whole service", ["How will you", "Not sure"]);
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
  await r.see("Your selection is about 1.7 KB.");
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
  await answer(r, "Because of your answers", ["What are you doing", "Not sure"], "No, “main” has the right", "No, something is different", ["Should this", "No"]);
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

test("an archive opens once on a double click, and links can be updated later", async () => {
  // A computer of its own, so there's really something to import.
  const own = makeShows();
  const r = await openRoadie(own.portable, "portable");
  const page = r.page;
  try {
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
    r.picks.push(own.picked);
    await r.press("Choose folder");
    if (round === 2) await r.choose("Update links");
    await r.next();
    await r.see("restore point is always made first");
    await r.next("Review");
    await r.see("Will write");
    const go = page.locator(".footer button.primary");
    if (round === 1) {
      await go.click();
      await r.see(/and verified (it|them)\./);
    }
    if (round === 2) assert.ok(await go.isEnabled(), "nothing to copy, but links to update");
  }
    assert.deepEqual(r.errors, []);
  } finally {
    await r.close();
    own.remove();
  }
});

test("quick changes don't start a second scan, and the last click in the sidebar wins", () => roadie("main", {}, async (r) => {
  r.hooks.children = async (_, real) => { await pause(700); return real(); };
  r.hooks.scan_external = async (_, real) => { await pause(1200); return real(); };
  await startExport(r, "Guided");
  await answer(r, "Because of your answers", "Share just a few", "A whole service", "Lower thirds", "A USB stick");
  assert.equal(r.calls.filter((c) => c.cmd === "scan_external").length, 1);
  let n = 0;
  r.hooks.app_info = async (_, real) => { await pause(n++ ? 20 : 500); return real(); };
  await r.section("restore");
  await r.section("settings");
  await pause(800);
  assert.equal(await r.heading(), "Settings");
}));

test("a tree someone opened stays open", () => roadie("main", {}, async (r, page) => {
  r.hooks.not_offered = async () => { await pause(600); return { ok: [{ kind: "cloudWorkspace", count: 1, text: "1 Cloud workspace" }] }; };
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
  await answer(r, "Because of your answers", "Different screens", "No, or only", "A cloud folder");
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
  assert.equal(await page.getByText("this list starts fresh").count(), 1, "and says so");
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
  const info = (p, cloud) => ({ path: p, availableBytes: 9e12, fileSystem: "x", maxFileBytes: null, cloudProvider: cloud, virtualDrive: false, shown: p, writable: true, blockedByPrivacy: false, driveId: p });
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
  await answer(r, "Because of your answers", ["What are you doing", "Running the service"], "Yes, keep what", "Yes, the same", ["Should this", "Not sure"]);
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

/** Opens an archive as if it was made on this very computer. */
const madeHere = (r, more = {}) => { r.hooks.open_archive = async (_, real) => { const x = await real(); Object.assign(x.ok, { sameComputer: true }, more); return x; }; };

test("Guided: putting a computer back asks only what matters", () => roadie("portable", {}, async (r, page) => {
  madeHere(r);
  await startImport(r, archives.Everything, "Guided");
  await r.see("This archive was made on this very computer.");
  assert.equal(await page.locator("fieldset").first().locator("label.choice").count(), 3);
  await answer(r, "Because of your answers", "Putting this computer back", "No, and this computer should match");
  assert.match(await r.text(), /It was made on this computer/);
}));

// MARK: - Fourth review ---------------------------------------------------------------------------

test("Guided import: every situation is offered where it fits, and touches only what it says", async () => {
  await roadie("portable", {}, async (r, page) => {
    r.hooks.open_archive = async (_, real) => { const x = await real(); Object.assign(x.ok, { screensHere: 2, screensThere: 4 }); x.ok.manifest.purpose = "backup"; return x; };
    await startImport(r, archives.Everything, "Guided");
    assert.equal(await page.locator("#view input:checked").count(), 0);
    assert.doesNotMatch(await r.text(), /Putting this computer back/, "it isn't this computer's copy");
    await r.see("This is a safety copy of “main”, not of this computer.");
    await r.choose("Running the service");
    await r.see("Roadie sees 2 screens connected here now. “main” had 4");
    for (const purpose of ["Getting the latest", "Bringing changes back"]) {
      await r.choose(purpose);
      assert.equal(await page.locator("fieldset").count(), 2, "nothing about screens or the schedule");
      await answer(r, "Because of your answers", "No, “main” has the right");
      const out = (await parts(page, "Staying out")).filter((p) => !p.on).map((p) => p.title);
      assert.deepEqual(out, ["The schedule", "Stage screen layouts", "Preview pictures"], purpose);
      await r.press("Back");
    }
  });
  await roadie("portable", {}, async (r) => {
    madeHere(r, { showHere: false });
    await startImport(r, archives.Everything, "Guided");
    await answer(r, "Because of your answers", "Putting this computer back");
    assert.match((await r.text()), /We'll bring in/, "nothing here to keep, so it isn't asked");
  });
});

/** Two computers that each have a show library, and an archive of one. */
async function twoLibraries(job) {
  const own = makeShows();
  const support = "home/Library/Application Support/RenewedVision/ProPresenter/Workspaces";
  for (const [name, text] of [["list.json", "mine"], ["88/db.sqlite", "my songs"]]) {
    fs.mkdirSync(path.dirname(path.join(own.portable, support, name)), { recursive: true });
    fs.writeFileSync(path.join(own.portable, support, name), text);
  }
  const props = path.join(own.portable, "home/Documents/ProPresenter/Configuration/Props");
  fs.mkdirSync(path.dirname(props), { recursive: true });
  fs.writeFileSync(props, "my lower thirds");
  const r = await openRoadie(own.portable, "portable");
  try {
    await job(r, r.page, own);
    assert.deepEqual(r.errors, []);
  } finally {
    await r.close();
    own.remove();
  }
}

test("Guided import: “Not sure” keeps this computer's library, and Compare can swap it", () => twoLibraries(async (r, page, own) => {
  const before = snapshot(own.portable);
  await startImport(r, archives.Everything, "Guided");
  await r.choose("Getting the latest");
  await r.see("They can't be mixed, so only one can be here.");
  await answer(r, "Because of your answers", ["Has anyone", "Not sure"]);
  await r.next();
  await r.see("“main”'s songs and services won't come in");
  assert.equal(lastCall(r, "import_plan").args.defaultPolicy, "keepExisting");
  assert.match(await r.text(), /Lower thirds[^\n]*: this computer's set stays/);
  await r.press("Use “main”'s library instead");
  await r.see("“main”'s library takes the place of this one");
  const sent = lastCall(r, "import_plan").args;
  assert.equal(sent.policies["support/Workspaces"], "replace");
  assert.equal(sent.defaultPolicy, "keepExisting", "only the library changes");
  await r.press("Keep this computer's library instead");
  await r.see("“main”'s songs and services won't come in");
  await r.next("Review");
  await r.see("Will write");
  await r.understandAll();
  await r.next("Import");
  await r.see("and verified them.");
  const after = snapshot(own.portable);
  for (const f of Object.keys(before)) assert.equal(after[f], before[f], `${f} is untouched`);
  assert.ok(!Object.keys(after).some((f) => f.includes("Workspaces/1744")), "the other library stays out whole");
}));

test("Guided import: sets are said to be swapped as sets, in plain words", () => twoLibraries(async (r, page, own) => {
  const before = snapshot(own.portable);
  await startImport(r, archives.Everything, "Guided");
  await answer(r, "Because of your answers", "Bringing changes back", "No, use “main”'s library");
  assert.match((await parts(page, "We'll bring in")).find((p) => p.title.startsWith("Lower thirds")).why, /Comes as one set\.$/);
  await r.next();
  await r.see("restore point is always made first");
  assert.match(await r.text(), /Lower thirds[^\n]*: “main”'s set takes the place of this computer's/);
  await r.next("Review");
  await r.see("Will write");
  assert.doesNotMatch(await r.text(), /docs\/|support\/|local-only|\b0 (added|replaced)/);
  await r.understandAll();
  await r.next("Import");
  await r.see("and verified them.");
  assert.doesNotMatch(await r.text(), /docs\/|support\/|local-only|\b0 (added|replaced)/);
  assert.notDeepEqual(snapshot(own.portable), before);
  await r.press("Undo this import");
  await r.see("Undone. That undo is restore point");
  assert.deepEqual(snapshot(own.portable), before);
}));

test("Guided export: what's asked for decides what's offered, and never says a usable part isn't needed", () => roadie("main", {}, async (r, page) => {
  await startExport(r, "Guided");
  await answer(r, "Because of your answers", "Share just a few", "Songs and lyrics", "A USB stick");
  const left = await parts(page, "Staying behind");
  assert.match(left.find((p) => p.title.startsWith("Lower thirds")).why, /may use these.*takes the place of the other computer's set/);
  assert.match(left.find((p) => p.title.startsWith("One-click")).why, /may use these/);
  assert.match(left.find((p) => p.title.startsWith("Service orders")).why, /Not needed/);
  await r.press("Back");
  assert.equal(await page.getByText("Only some").count(), 0);
  await r.choose("Songs and lyrics");
  await r.choose("A whole service");
  await r.next();
  await r.see("Because of your answers");
  assert.ok((await parts(page, "We'll take")).find((p) => p.title.startsWith("Service orders")).on);
  await r.press("Back");
  await r.press("Back");
  await r.next();
  await r.choose("Send the latest");
  assert.equal(await page.locator("fieldset").count(), 2, "the other computer keeps its screens and schedule");
}));

test("Guided export: Cloud songs and Bibles that stay behind are said out loud", () => roadie("main", {}, async (r, page) => {
  r.hooks.not_offered = async () => ({ ok: [{ kind: "cloudWorkspace", count: 2, text: "x" }, { kind: "bibles", count: 1, text: "y" }] });
  await startExport(r, "Guided");
  await answer(r, "Because of your answers", "Send the latest", "A USB stick");
  assert.ok(await page.getByText("Songs in ProPresenter Cloud aren't in this copy").isVisible());
  await r.see("This computer has 2 Cloud workspaces.");
  assert.ok(await page.getByText("Bibles stay behind").isVisible());
  r.hooks.scan_live = async () => ({ ok: [] });
  await r.section("export");
  await r.see("Everything here is in ProPresenter Cloud");
}));

test("Guided export: a changed answer keeps what still fits and drops the rest", () => roadie("main", {}, async (r, page) => {
  await startExport(r, "Guided");
  await answer(r, "Because of your answers", "Run our service", "The same screens", "No, or only", "Upload it");
  await r.choose("One-click");
  await page.locator("summary", { hasText: "See the outside files" }).click();
  await r.choose("/");
  assert.ok(!(await parts(page, "We'll take")).find((p) => p.title.startsWith("Files kept outside")).on, "nothing of it is left");
  await r.press("Back");
  await r.choose("A USB stick");
  await r.next();
  await r.see("Because of your answers");
  assert.ok(!(await parts(page, "We'll take")).find((p) => p.title.startsWith("One-click")).on, "how it travels changes no ticks");
  await r.press("Back");
  await r.choose("Upload it");
  await r.choose("Keep a safety copy");
  assert.ok(await page.locator(".footer button.primary").isDisabled(), "“one file” isn't an answer here");
  await r.choose("A USB stick");
  await r.next();
  await r.see("this list starts fresh");
  assert.ok((await parts(page, "We'll take")).every((p) => p.on));
  assert.doesNotMatch(await r.text(), /other computer already has|To save space/);
  await r.next();
  await r.step("Destination");
  assert.doesNotMatch(await r.text(), /\.zip copy\./);
}));

test("no place to save is picked for anyone, and one that no longer fits is let go", () => roadie("main", {}, async (r, page) => {
  const place = (p, title, cloud, usual = false) => ({ title, usual, info: { path: p, availableBytes: 9e12, fileSystem: "x", maxFileBytes: null, cloudProvider: cloud, virtualDrive: false, shown: p, writable: true, blockedByPrivacy: false, driveId: p } });
  const places = [place("/usual", "Your usual folder", null, true), place("/box", "Box", "Box"), place("/stick", "Drive: STICK", null)];
  r.hooks.destinations = async () => ({ ok: places });
  r.hooks.destination_info = async ({ path: p }) => ({ ok: places.find((x) => x.info.path === p).info });
  await startExport(r, "Guided");
  await answer(r, "Because of your answers", "Send the latest", "A USB stick");
  await r.next();
  await r.see("Your usual folder");
  assert.equal(await page.locator(".destinations input:checked").count(), 0);
  assert.ok(await page.locator(".footer button.primary").isDisabled());
  assert.match(await page.locator(".footer").innerText(), /Choose where the archive should go/);
  assert.doesNotMatch(await r.text(), /\/box/);
  await r.choose("Drive: STICK");
  await r.press("Back");
  await r.press("Back");
  await r.choose("A cloud folder");
  await r.next();
  await r.see("Because of your answers");
  await r.next();
  await r.see("/box");
  assert.equal(await page.locator(".destinations input:checked").count(), 0);
}));

test("a full retry replaces the old archive only when the choices are the same", async () => {
  const own = makeShows();
  const r = await openRoadie(own.main, "main");
  const folders = () => fs.readdirSync(own.out).filter((f) => f.endsWith(".roadie")).length;
  try {
    r.hooks.export_run = async (_, real) => { const x = await real(); x.ok.guard.openedAnyway = true; return x; };
    const finish = async () => {
      await r.see("What's included");
      await r.understandAll();
      await r.next("Export");
      await r.see("Export complete and verified.");
    };
    await startExport(r, "Guided");
    await answer(r, "Because of your answers", "Keep a safety copy", ["Where will", "Not sure"]);
    await r.next();
    r.picks.push(own.out);
    await r.press("Choose another folder");
    await r.see("Chosen folder");
    await r.next("Review");
    await finish();
    await r.see("Keep this copy somewhere safe.");
    const retry = async () => {
      fs.writeFileSync(path.join(own.main, "home/Documents/ProPresenter/Themes/Lower.pro"), `changed ${folders()} ${Math.random()}`);
      await r.press("Check what changed");
      await r.choose("Redo the whole export");
      await r.press("Continue");
      await r.see("What's included");
    };
    await retry();
    assert.match(await r.page.locator(".earlier").innerText(), /removed once the new one is checked/);
    await finish();
    assert.equal(folders(), 1, "the same choices: one archive");
    await retry();
    await r.press("Back");
    await r.press("Back");
    await r.choose("Videos, backgrounds");
    await r.next();
    await r.next("Review");
    await r.see("What's included");
    assert.match(await r.page.locator(".earlier").innerText(), /stays. Your choices changed/);
    await finish();
    assert.equal(folders(), 2, "other choices: the safety copy stays");
    assert.equal(r.calls.filter((c) => c.cmd === "export_discard").length, 1);
    assert.deepEqual(r.errors, []);
  } finally {
    await r.close();
    own.remove();
  }
});

test("after an export, the steps fit how it travels", () => roadie("main", {}, async (r) => {
  await startExport(r, "Guided");
  await answer(r, "Because of your answers", "Send the latest", "Upload it");
  await r.next();
  await toReview(r);
  await r.next("Review");
  await r.see("What's included");
  await r.understandAll();
  await r.next("Export");
  await r.see("Send or upload the .zip file.");
  assert.match(await r.text(), /then Open a \.zip/);
  r.hooks.reveal = async () => ({ ok: null });
  await r.press("Show the .zip file");
  assert.match(lastCall(r, "reveal").path, /\.zip$/);
}));

test("a saved import profile does exactly the same next time", () => twoLibraries(async (r, page) => {
  const plan = () => {
    const a = lastCall(r, "import_plan").args;
    const policy = Object.fromEntries(a.selection.map((k) => [k, a.policies[k] ?? a.defaultPolicy]));
    return { policy, placements: a.placements, thumbs: a.includeThumbnails };
  };
  let n = 0;
  for (const answers of [
    ["Running the service", ["Has anyone", "Not sure"], "Yes, the same", "Yes, at the same times"],
    ["Taking over", "No, and this computer should match", "No, something is different", ["Should this", "No"]],
    ["Bringing changes back", "Yes, keep what's here"],
    ["I only need a few", "Lower thirds", "No, “main” has the right"],
  ]) {
    await startImport(r, archives.Everything, "Guided");
    await answer(r, "Because of your answers", ...answers);
    await r.next();
    await r.see("restore point is always made first");
    if (n === 0) {
      await r.press("Use “main”'s library instead");
      await r.see("takes the place of this one");
    }
    const before = plan();
    await r.next("Review");
    await r.see("Will write");
    await page.locator("summary", { hasText: "Save these" }).click();
    await page.getByLabel("Profile name").fill(`P${++n}`);
    await r.press("Save profile");
    await r.see(`Saved “P${n}”`);
    await r.section("profiles");
    await page.locator(".card", { hasText: `P${n}` }).locator("button", { hasText: "Import with this" }).click();
    r.picks.push(archives.Everything);
    await r.press("Open a .roadie folder");
    await r.step("About");
    await r.next();
    await r.step("Choose");
    await r.next();
    await r.see(/restore point is always made first|These files lived outside/);
    if (await page.locator(".steps .now", { hasText: "Outside files" }).count()) await r.next();
    await r.see("restore point is always made first");
    assert.deepEqual(plan(), before, answers[0]);
  }
  // Another mode has questions of its own, so the profile is put aside.
  await r.section("profiles");
  await page.locator(".card", { hasText: "P1" }).locator("button", { hasText: "Import with this" }).click();
  r.picks.push(archives.Everything);
  await r.press("Open a .roadie folder");
  await r.step("About");
  await r.choose("Guided");
  await r.see("The profile “P1” isn't used now");
}));

test("a double click moves one step, and Enter still works", () => roadie("main", {}, async (r, page) => {
  await r.section("export");
  await r.step("How");
  await r.choose("Advanced");
  await page.locator(".footer button.primary").dblclick();
  await r.step("Choose");
  await r.tick("Media");
  await page.locator(".footer button.primary").focus();
  await page.keyboard.press("Enter");
  await r.step("Outside files");
}));

test("a hidden note stays hidden, whatever is saved after it", () => roadie("main", {}, async (r, page) => {
  await startExport(r, "Advanced");
  await r.tick("Macros");
  await r.next();
  await r.see("outside file(s)");
  await r.next();
  await toReview(r);
  await r.next("Review");
  await r.see("Do your macros use anything else?");
  await page.locator(".adv", { hasText: "Do your macros" }).locator("input").click();
  await page.getByText("Do your macros use anything else?").waitFor({ state: "detached" });
  await r.section("readiness");
  await r.see("Checked ");
  await page.locator("label.switch", { hasText: "Skip this check" }).first().click();
  await pause(300);
  await r.section("settings");
  await r.see("1 note(s) hidden");
  await r.press("Show all notes again");
  await r.see("0 note(s) hidden");
}));

test("what's picked for an undo can't change while it's being checked", () => roadie("portable", {}, async (r, page) => {
  await startImport(r, archives.Everything, "Advanced");
  await r.tick("Themes (slide templates)");
  await r.tick("Media");
  await r.next();
  await r.see("restore point is always made first");
  await r.next("Review");
  await r.see("Will write");
  await r.next("Import");
  await r.see("verified");
  await r.section("restore");
  await r.press("Choose items");
  await r.see("Choose what to restore");
  const boxes = page.locator(".change-row input");
  await boxes.nth(0).check();
  r.hooks.restore_check = async (_, real) => { await pause(500); return real(); };
  r.hooks.restore_undo = async () => ({ err: "Stopped by the test." });
  await r.press("Undo selected");
  await pause(100);
  await boxes.nth(1).click({ force: true, timeout: 500 }).catch(() => undefined);
  await r.see("Stopped by the test.");
  assert.deepEqual(lastCall(r, "restore_check").seqs, lastCall(r, "restore_undo").seqs);
}));

test("a restore point with thousands of files stays quick", () => roadie("portable", {}, async (r, page) => {
  const meta = { size: 10, fileCount: 1, isDir: false, modified: null, created: null, owner: null, drive: "/" };
  const change = (n) => ({ seq: n, kind: "replaced", relinked: false, path: `p${n}`, key: "docs/Media", item: `docs/Item ${n % 2}`, category: "Media", displayPath: `docs/Media/file ${n}.mov`, fileName: `file ${n}.mov`,
    extension: "mov", meta, together: `t${n}`, reverted: false, originalAvailable: true });
  r.hooks.restore_contents = async ({ id }) => ({ ok: { info: { id, title: "Big", createdAt: "2026-01-01T00:00:00Z" }, changes: Array.from({ length: 8000 }, (_, n) => change(n)) } });
  await r.section("restore");
  await r.press("Choose items");
  await r.see("Choose what to restore");
  assert.equal(await page.locator(".change-row").count(), 0, "closed lists aren't drawn");
  await page.locator(".group-head button").first().click();
  assert.equal(await page.locator(".change-row").count(), 500);
  await r.press("Show more");
  const took = await page.evaluate(async () => {
    const start = performance.now();
    document.querySelector(".group-head input").click();
    document.querySelectorAll(".change-row input")[3].click();
    await new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done)));
    return performance.now() - start;
  });
  assert.ok(took < 1000, `two ticks took ${took} ms`);
  await r.see("3999 changes selected");
}));

test("nothing with the keyboard's focus hides behind the bottom bar", () => roadie("main", {}, async (r, page) => {
  for (const size of [{ width: 900, height: 640 }, { width: 720, height: 480 }]) {
    await page.setViewportSize(size);
    await startExport(r, "Guided");
    assert.match(await page.evaluate(() => document.activeElement.textContent), /^Step 2 of 6: Your situation$/);
    for (const c of ["Run our service", "The same screens", "No, or only", "A USB stick"]) await r.choose(c);
    await page.evaluate(() => document.querySelector(".step-title").focus());
    for (let i = 0; i < 12; i++) {
      await page.keyboard.press("Tab");
      const covered = await page.evaluate(() => {
        const e = document.activeElement;
        const bar = document.querySelector(".footer");
        return !bar.contains(e) && e.closest("#view") && e.getBoundingClientRect().bottom > bar.getBoundingClientRect().top;
      });
      assert.ok(!covered, `tab ${i} at ${size.width}`);
    }
  }
}));

test("large text: nothing is cut off and nothing needs sideways scrolling", () => roadie("main", {}, async (r, page) => {
  for (const width of [560, 450, 320]) {
    await page.setViewportSize({ width, height: 420 });
    await startExport(r, "Guided");
    const wide = () => page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
    assert.equal(await wide(), 0, `situation at ${width}`);
    await answer(r, "Because of your answers", "Keep a safety copy", "A USB stick");
    assert.equal(await wide(), 0, `list at ${width}`);
    await r.next();
    await r.see("Name and notes");
    assert.equal(await wide(), 0, `destination at ${width}`);
    const next = await page.locator(".footer button.primary").boundingBox();
    assert.ok(next.x >= 0 && next.x + next.width <= width);
    await r.section("home");
    await r.see("This computer");
    assert.equal(await wide(), 0, `home at ${width}`);
  }
}));

test("names read out well, tips close with Escape, and edges are easy to see", () => roadie("main", {}, async (r, page) => {
  await r.section("export");
  await r.step("How");
  await r.see("Rough guide");
  assert.ok(await page.getByRole("radio", { name: /^Guided \(recommended\) safe choice/ }).count());
  const tip = page.locator(".tip-btn").first();
  await page.keyboard.press("Tab"); // focus made with the keyboard is shown
  await tip.focus();
  const shown = async () => { await pause(100); return page.locator(".tip-pop").first().evaluate((e) => getComputedStyle(e).visibility); };
  assert.equal(await shown(), "visible");
  assert.ok(await page.evaluate(() => document.getElementById(document.querySelector(".tip-btn").getAttribute("aria-describedby"))));
  await page.keyboard.press("Escape");
  assert.equal(await shown(), "hidden");
  const ratios = await page.evaluate(() => {
    const css = getComputedStyle(document.documentElement);
    const light = (name) => {
      const [r2, g, b] = css.getPropertyValue(name).trim().match(/\w\w/g).map((x) => parseInt(x, 16) / 255).map((c) => (c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4));
      return 0.2126 * r2 + 0.7152 * g + 0.0722 * b;
    };
    return ["--bg", "--panel", "--panel-2"].map((p) => (light("--control") + 0.05) / (light(p) + 0.05));
  });
  assert.ok(ratios.every((x) => x >= 3), ratios.join(", "));
}));

test("zoom is switched on, with the one permission it needs", () => {
  const read = (f) => JSON.parse(fs.readFileSync(new URL(`../src-tauri/${f}`, import.meta.url), "utf8"));
  assert.ok(read("tauri.conf.json").app.windows[0].zoomHotkeysEnabled);
  assert.ok(read("capabilities/default.json").permissions.includes("core:webview:allow-set-webview-zoom"));
});

test("the other screens work on the real engine", async () => {
  const own = makeShows();
  const r = await openRoadie(own.portable, "portable");
  const page = r.page;
  const there = (f) => path.join(own.picked, f);
  try {
    r.hooks.reveal = async () => ({ ok: null });
    // Fleet: two snapshots, compared and saved, and a layout report.
    await r.section("fleet");
    for (const name of ["One", "Two"]) {
      await page.getByLabel("Nickname").fill(name);
      r.picks.push(own.picked);
      await r.press("Save snapshot");
      await r.see("Saved ");
      await page.locator(".success").first().evaluate((e) => e.remove());
    }
    const snaps = fs.readdirSync(own.picked).map(there);
    assert.equal(snaps.length, 2);
    r.picks.push(snaps, there("drift.md"));
    await r.press("Choose snapshots");
    await r.press("Save as Markdown");
    r.picks.push(there("layout.md"));
    await r.press("Create report");
    await expectFile(there("drift.md"), /One.*Two/);
    await expectFile(there("layout.md"), /Libraries/);
    // Systems.
    await r.section("systems");
    await page.getByLabel("Notes").first().fill("Rack 2");
    await r.press("Save");
    await r.see("Saved.");
    await r.section("home");
    await r.section("systems");
    assert.equal(await page.getByLabel("Notes").first().inputValue(), "Rack 2");
    // An import, then its restore point: copied out, and deleted.
    await startImport(r, archives.Everything, "Advanced");
    await r.tick("Themes (slide templates)");
    await r.tick(LIBRARIES);
    await r.next();
    await r.see("restore point is always made first");
    await r.choose("No, the restore point");
    await r.next("Review");
    await r.see("Will write");
    await page.locator("summary", { hasText: "Save these" }).click();
    await page.getByLabel("Profile name").fill("Weekly");
    r.picks.push(own.out);
    await r.press("Save profile");
    await r.see("Saved “Weekly”");
    await r.understandAll();
    await r.next("Import");
    await r.see("and verified them.");
    await r.section("restore");
    await r.press("Choose items");
    await r.see("Choose what to restore");
    await r.press("Select all shown");
    await r.press("Check selected");
    await r.see("nothing selected has changed");
    r.picks.push(own.out);
    await r.press("Copy out for inspection");
    await r.see("Copied 1 original");
    await r.section("restore");
    await r.press("Delete");
    await r.see("No restore points yet.");
    // Profiles: deleted, and added again from the copy.
    await r.section("profiles");
    await r.press("Delete");
    await r.see("No profiles yet.");
    r.picks.push(path.join(own.out, fs.readdirSync(own.out).find((f) => f.endsWith(".roadieprofile"))));
    await r.press("Add a profile file");
    await r.see("Import with this");
    // Fonts, and the shortcut to a folder.
    r.hooks.app_info = async (_, real) => { const x = await real(); x.ok.settings.experimental.fontTransfer = true; return x; };
    await r.section("settings");
    await r.press("Show logs");
    await startExport(r, "Advanced");
    await r.tick(LIBRARIES);
    await r.next();
    await r.see("Fonts the show uses");
    assert.deepEqual(r.errors, []);
  } finally {
    await r.close();
    own.remove();
  }
});

/** Waits for a file with this in it. */
async function expectFile(file, text) {
  for (let i = 0; i < 50 && !fs.existsSync(file); i++) await pause(100);
  assert.match(fs.readFileSync(file, "utf8"), text);
}
