// =============================================================================
// File        : guide.ts
// Project     : Roadie for ProPresenter (https://github.com/id10tmau5/roadie-pp)
// Description : Guided mode: questions about someone's situation, and what
//               each answer means for every part of a show. People never have
//               to know which ProPresenter parts they need. No answer is ever
//               picked for them; the answers pick the parts, and the page
//               after the questions shows why and lets them change it.
// Author      : Rocky Cooper (id10tmau5)
// Version     : 1.0.0
// Created     : 2026-12-24
// License     : MIT
// =============================================================================

import { bytes, checkQuestion, Choice, h, plural, radioQuestion } from "./dom.js";

// MARK: - Answers ----------------------------------------------------------------------------------

export type Answer = string | null;

export interface Answers {
  /** What the person is trying to do. */
  purpose: Answer;
  /** "Just a few things": which ones. */
  share: Set<string>;
  /** Are the screens and equipment the same? "same", "different", "notSure" */
  screens: Answer;
  /** Should things start by themselves there too? "yes", "no", "notSure" */
  schedule: Answer;
  /** Export: how it travels. "cloud", "drive", "file", "notSure" */
  travel: Answer;
  /** Import: what happens to this computer's own changes.
   * "keep", "theirs", "match", "notSure" */
  changes: Answer;
  /** Import: use the archive's show library after all, or keep this
   * computer's (the button on Compare). null: as `changes` says. */
  library: "theirs" | "keep" | null;
  /** Parts ticked or unticked by hand on the page after the questions. */
  byHand: Map<string, boolean>;
  /** A new answer undid some of those: the list says so once. */
  startedOver: boolean;
}

export function noAnswers(): Answers {
  return { purpose: null, share: new Set(), screens: null, schedule: null, travel: null, changes: null, library: null, byHand: new Map(), startedOver: false };
}

type Single = "purpose" | "screens" | "schedule" | "travel" | "changes";

/** One rule for a changed answer: keep every choice that still fits, and
 * drop the ones that were made for the old answer. */
export function settle(a: Answers, changed: Single | "share", tierOf: (cat: string) => string): void {
  const before = a.byHand.size;
  if (changed === "purpose" || changed === "share") a.byHand.clear();
  if (changed === "screens") for (const cat of [...a.byHand.keys()]) if (tierOf(cat) === "setup") a.byHand.delete(cat);
  if (changed === "schedule") a.byHand.delete("calendar");
  if (changed === "changes") a.library = null;
  // These aren't offered any more, so their questions are open again.
  if (a.purpose === "backup" && a.travel === "file") a.travel = null;
  if (a.purpose === "share" && a.changes === "match") a.changes = null;
  if (a.byHand.size < before) a.startedOver = true;
}

/** One question. `answered` runs after the answer is stored. */
export function ask(a: Answers, which: Single, title: string, help: string | null, choices: Choice[], answered: (which: Single) => void): HTMLElement {
  return radioQuestion(title, help, choices, a[which], (id) => {
    a[which] = id;
    answered(which);
  });
}

const NOT_SURE = "notSure";

// MARK: - "Just a few things" ----------------------------------------------------------------------

interface Wish {
  id: string;
  title: string;
  detail: string;
  /** The parts it is. */
  is: string[];
  /** The parts it needs. Each file is compared on its own, so they come along. */
  needs: string[];
  /** Parts its slides may use. Most of these swap a whole set on the other
   * computer, so they're offered, not ticked. */
  mayUse: string[];
}

const SLIDES_MAY_USE = ["props", "macros", "messages", "timers", "presets", "organization"];

/** What someone can ask for. */
const WISHES: Wish[] = [
  { id: "songs", title: "Songs and lyrics", detail: "ProPresenter keeps songs and sermons in the same place, so all presentations come along.", is: ["libraries"], needs: ["themes", "media", "external"], mayUse: SLIDES_MAY_USE },
  { id: "sermons", title: "Sermon slides and scriptures", detail: "All presentations come along here too.", is: ["libraries"], needs: ["themes", "media", "external"], mayUse: SLIDES_MAY_USE },
  { id: "videos", title: "Videos, backgrounds and pictures", detail: "Also the ones kept outside ProPresenter's folders.", is: ["media", "external"], needs: [], mayUse: [] },
  { id: "overlays", title: "Lower thirds, logos and other overlays", detail: "Text or pictures on top of the slides.", is: ["props"], needs: ["themes", "media", "external"], mayUse: ["timers"] },
  { id: "timers", title: "Countdowns and messages", detail: "Timers, clocks and messages such as nursery calls.", is: ["timers", "messages"], needs: ["themes", "media", "external"], mayUse: [] },
  { id: "service", title: "A whole service, in order", detail: "All your service orders come along, because ProPresenter keeps them together. So does everything they can use.", is: ["playlists"], needs: ["libraries", "themes", "media", "external", ...SLIDES_MAY_USE], mayUse: [] },
  { id: "look", title: "The look of our slides", detail: "Fonts, colors, layouts, backgrounds and transitions.", is: ["themes", "presets"], needs: ["media", "external"], mayUse: [] },
];

/** Each of these is one file (or one set of files), so all of it is either
 * kept or swapped. Songs, themes and media are compared one by one. */
const WHOLE = new Set(["playlists", "props", "macros", "messages", "timers", "organization", "calendar", "stage"]);

export function isWhole(cat: string): boolean {
  return WHOLE.has(cat);
}

/** ProPresenter 22 keeps all of these in one library, which can't be split. */
const IN_LIBRARY = ["libraries", "playlists", "themes", "media"];

/** The things that can be asked for here, given the parts that exist. */
export function shareQuestion(a: Answers, title: string, present: Set<string>, answered: (which: "share") => void): HTMLElement {
  const has = (c: string) => present.has(c) || (present.has("workspace") && IN_LIBRARY.includes(c));
  const choices: Choice[] = WISHES.filter((w) => w.is.some(has)).map(({ id, title: t, detail }) => ({ id, title: t, detail }));
  choices.push({ id: NOT_SURE, title: "Not sure", detail: "Everything the show itself is made of.", safe: true });
  return checkQuestion(title, "Tick all that apply. Roadie adds whatever these need to work.", choices, a.share, (id, on) => {
    if (id === NOT_SURE) a.share.clear();
    else a.share.delete(NOT_SURE);
    if (on) a.share.add(id);
    else a.share.delete(id);
    answered("share");
  });
}

function wishes(a: Answers): Wish[] {
  return WISHES.filter((w) => a.share.has(w.id));
}

// MARK: - What each answer means -------------------------------------------------------------------

export interface Verdict { take: boolean; why: string }

const take = (why: string): Verdict => ({ take: true, why });
const leave = (why: string): Verdict => ({ take: false, why });

/** What a part is for, for someone who has never seen its name. */
const PARTS: Record<string, { title: string; why: string }> = {
  workspace: { title: "The show library", why: "ProPresenter 22 keeps songs, service orders, themes and its list of media together in here, so it always travels as a whole." },
  libraries: { title: "Songs, sermons and other presentations", why: "These are the slides themselves." },
  playlists: { title: "Service orders (playlists)", why: "They put everything in the right order." },
  themes: { title: "The look of the slides (themes)", why: "Slides and lower thirds get their fonts, colors and layout from these." },
  media: { title: "Videos, backgrounds, pictures and audio", why: "Slides can use these. Without them, they'd show missing media." },
  external: { title: "Files kept outside ProPresenter", why: "The show uses these from places such as Downloads, a cloud folder or another drive." },
  props: { title: "Lower thirds, logos and other overlays (props)", why: "Text and pictures that appear on top of the slides." },
  macros: { title: "One-click actions (macros)", why: "Buttons and slides can use these to do several things at once." },
  messages: { title: "Messages, such as nursery calls", why: "Ready-made messages for the screens." },
  timers: { title: "Countdowns and clocks", why: "Used before and during the service." },
  organization: { title: "Song groups, labels and shortcuts", why: "Verse and chorus names, slide labels, keyboard shortcuts and CCLI details." },
  presets: { title: "Effects and transitions", why: "The saved ways slides and videos appear." },
  calendar: { title: "The schedule", why: "What ProPresenter starts by itself at set times." },
  other: { title: "Files Roadie doesn't recognize", why: "They belong to the show's folders, so they come along to be safe." },
  looks: { title: "What each screen shows (Looks)", why: "" },
  stage: { title: "Stage screen layouts", why: "" },
  screens: { title: "Screens and outputs", why: "" },
  audio: { title: "Sound devices", why: "" },
  devices: { title: "Connected equipment (MIDI, switchers, network)", why: "" },
  preferences: { title: "ProPresenter's own settings", why: "" },
  thumbnails: { title: "Preview pictures", why: "" },
};
const ORDER = Object.keys(PARTS);

export function partTitle(cat: string): string {
  return PARTS[cat]?.title ?? cat;
}

const PREVIEWS = leave("ProPresenter normally makes these again by itself. Bringing them only saves it some work the first time.");

/** Show content when only a few things were asked for. */
function wished(cat: string, a: Answers, whose: string): Verdict {
  if (a.share.has(NOT_SURE)) return cat === "calendar" ? leave("A schedule isn't part of what's being shared.") : take(PARTS[cat]?.why ?? "Part of the show.");
  const list = wishes(a);
  if (cat === "workspace") {
    // It swaps a whole library, so only for things that are kept in it.
    return list.some((w) => w.is.some((c) => IN_LIBRARY.includes(c)))
      ? take(`What you picked is kept in here with the rest of the show. It can't be split: importing it swaps ${whose} whole ProPresenter 22 library, if it has one.`)
      : leave("What you picked isn't kept in here.");
  }
  if (list.some((w) => w.is.includes(cat))) {
    const extra = cat === "media" ? "They go into ProPresenter's media folder. If they don't appear in its media list, drag them in from there." : PARTS[cat]?.why ?? "";
    return take(`You asked for this. ${extra}`.trim());
  }
  const users = list.filter((w) => w.needs.includes(cat)).map((w) => `“${w.title}”`);
  if (users.length) return take(`${users.join(" and ")} can use these.`);
  if (list.some((w) => w.mayUse.includes(cat))) {
    return leave(`What you picked may use these. Tick this if yours does.${isWhole(cat) ? ` It comes as one set, which takes the place of ${whose} set.` : ""}`);
  }
  return leave("Not needed for what you picked.");
}

/** Does this part go into the archive, and why? */
export function exportVerdict(cat: string, tier: string, a: Answers): Verdict {
  if (cat === "thumbnails") return PREVIEWS;
  const backup = a.purpose === "backup";
  if (tier === "preferences") {
    if (backup) return take("A safety copy should be able to bring this computer back the way it is. Passwords are never included.");
    if (a.purpose === "replace") return take("The new computer takes over from this one, so its settings go along. Passwords are never included.");
    return leave("These describe this computer. The other one keeps its own.");
  }
  if (tier === "setup") {
    if (backup) return take("A safety copy should be able to bring this computer back the way it is.");
    if (a.purpose === "share") return leave("The other computer keeps its own screens and equipment.");
    if (a.purpose === "update") return leave("The other computer already runs your show and keeps its own screens and equipment.");
    if (a.screens === "same") return take("The other computer has the same screens and equipment.");
    if (a.screens === "different") return leave("The other computer has different screens or equipment, so it keeps its own setup.");
    return take("Packed to be safe. Nothing about the other computer's screens changes unless someone there says they're the same.");
  }
  if (a.purpose === "share") return cat === "calendar" ? leave("A schedule isn't part of what's being shared.") : wished(cat, a, "the other computer's");
  if (cat === "calendar") {
    if (backup) return take(PARTS.calendar.why);
    if (a.purpose === "update") return leave("The other computer already runs your show and keeps its own schedule.");
    if (a.schedule === "yes") return take("You want the other computer to start the same things by itself.");
    if (a.schedule === "no") return leave("The other computer shouldn't start these by itself.");
    return take("Packed to be safe. The other computer asks before using it.");
  }
  const why = PARTS[cat]?.why ?? "Part of the show.";
  return take(a.purpose === "update" && ["libraries", "media", "external"].includes(cat) ? `${why} The other computer skips the ones it already has.` : why);
}

export interface Arrival {
  /** The archive was made on this very computer. */
  sameComputer: boolean;
  /** Settings only move between two Macs or two Windows computers. */
  settingsAllowed: boolean;
}

/** Are the screens, equipment and schedule worth asking about? Only when a
 * computer is going to run another one's service. */
export function asksScreens(a: Answers, sameComputer = false): boolean {
  return !sameComputer && ["run", "replace", NOT_SURE].includes(a.purpose ?? "");
}

export const asksSchedule = asksScreens;

/** Does this part come onto this computer, and why? */
export function importVerdict(cat: string, tier: string, a: Answers, here: Arrival): Verdict {
  if (cat === "thumbnails") return PREVIEWS;
  const back = a.purpose === "restore";
  // This computer already runs the show: only the show itself changes.
  const keepsOwn = a.purpose === "update" || a.purpose === "return" || (here.sameComputer && !back);
  if (tier === "preferences") {
    if (!here.settingsAllowed) return leave("These only move between two Macs or two Windows computers.");
    if (back) return take("Brings the settings back too. This computer keeps its own passwords and identity.");
    if (a.purpose === "replace") return take("This computer takes over, so it gets the same settings. It keeps its own passwords and identity.");
    return leave("This computer keeps its own settings.");
  }
  if (tier === "setup") {
    if (back) return take("It was made on this computer, so it fits these screens and this equipment.");
    if (a.purpose === "share" || keepsOwn) return leave("This computer keeps the screens and equipment it has now.");
    if (a.screens === "same") return take("You said the screens and equipment are the same.");
    return leave(a.screens === "different" ? "The screens or equipment are different, so this computer keeps its own setup." : "Not sure if they're the same, so this computer keeps its own setup.");
  }
  if (a.purpose === "share") return cat === "calendar" ? leave("A schedule isn't part of what you picked.") : wished(cat, a, "this computer's");
  if (cat === "calendar") {
    if (back) return take(PARTS.calendar.why);
    if (keepsOwn) return leave("This computer keeps its own schedule.");
    if (a.schedule === "yes") return take("You want this computer to start the same things by itself.");
    return leave(a.schedule === "no" ? "This computer shouldn't start these by itself." : "Not sure, so nothing will start by itself here because of this import.");
  }
  return take(PARTS[cat]?.why ?? "Part of the show.");
}

// MARK: - "Here's what we'll take, and why" --------------------------------------------------------

export interface Part {
  cat: string;
  bytes: number;
  files: number;
  /** How many files there are, when only some of them are ticked. */
  outOf?: number;
  verdict: Verdict;
}

/** Is this part ticked: by hand, or else because of the answers? */
export function isOn(a: Answers, cat: string, verdict: Verdict): boolean {
  return a.byHand.get(cat) ?? verdict.take;
}

/** Two lists: what the answers bring, and what they leave out. Every part
 * says why, and can be ticked or unticked. Parts stay in their list, so
 * nothing jumps around. `locked` parts can't be ticked, and say why. */
export function partsPage(a: Answers, parts: Part[], titles: [string, string], on: (p: Part) => boolean, pick: (cat: string, on: boolean) => void, locked: (cat: string) => string | null = () => null): HTMLElement[] {
  const sorted = parts.filter((p) => (p.outOf ?? p.files) > 0).sort((x, y) => rank(x.cat) - rank(y.cat));
  const amount = (p: Part) => p.outOf !== undefined && p.files < p.outOf ? `${p.files} of ${plural(p.outOf, "file")}` : plural(p.files, "file");
  const why = (p: Part) => p.verdict.take && isWhole(p.cat) ? `${p.verdict.why} Comes as one set.` : p.verdict.why;
  const list = (some: Part[], title: string, help: string) => {
    if (!some.length) return [];
    return [checkQuestion(title, help,
      some.map((p) => ({ id: p.cat, title: `${partTitle(p.cat)} · ${amount(p)}, ${bytes(p.bytes)}`, detail: why(p) })),
      new Set(some.filter(on).map((p) => p.cat)), pick)];
  };
  const open = sorted.filter((p) => !locked(p.cat));
  const shut = sorted.filter((p) => locked(p.cat));
  return [
    ...(a.startedOver ? [h("div", { class: "adv info", role: "status" }, "You changed an answer, so this list starts fresh.")] : []),
    ...list(open.filter((p) => p.verdict.take), titles[0], "Because of your answers. Untick anything you don't want."),
    ...list(open.filter((p) => !p.verdict.take), titles[1], "Left out because of your answers. Tick one to bring it anyway."),
    ...shut.map((p) => h("p", { class: "muted small" }, `${partTitle(p.cat)}: ${locked(p.cat)}`)),
  ];
}

/** Parts in the same order everywhere. */
export function rank(cat: string): number {
  const at = ORDER.indexOf(cat);
  return at < 0 ? ORDER.length : at;
}
