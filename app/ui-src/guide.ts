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
  /** Parts ticked or unticked by hand on the page after the questions. */
  byHand: Map<string, boolean>;
}

export function noAnswers(): Answers {
  return { purpose: null, share: new Set(), screens: null, schedule: null, travel: null, changes: null, byHand: new Map() };
}

type Single = "purpose" | "screens" | "schedule" | "travel" | "changes";

/** One question. A new answer starts the list of parts afresh. */
export function ask(a: Answers, which: Single, title: string, help: string | null, choices: Choice[], redraw: () => void): HTMLElement {
  return radioQuestion(title, help, choices, a[which], (id) => {
    a[which] = id;
    a.byHand.clear();
    redraw();
  });
}

const NOT_SURE = "notSure";

// MARK: - "Just a few things" ----------------------------------------------------------------------

interface Wish { id: string; title: string; detail: string; is: string[]; uses: string[] }

/** What someone can ask for: the parts it is, and the parts it can use. */
const WISHES: Wish[] = [
  { id: "songs", title: "Songs and lyrics", detail: "ProPresenter keeps songs and sermons in the same place, so all presentations come along.", is: ["libraries"], uses: ["themes", "media", "external", "organization"] },
  { id: "sermons", title: "Sermon slides and scriptures", detail: "All presentations come along here too.", is: ["libraries"], uses: ["themes", "media", "external"] },
  { id: "videos", title: "Videos, backgrounds and pictures", detail: "Also the ones kept outside ProPresenter's folders.", is: ["media", "external"], uses: [] },
  { id: "overlays", title: "Lower thirds, logos and other overlays", detail: "Text or pictures on top of the slides.", is: ["props"], uses: ["themes", "media", "external"] },
  { id: "timers", title: "Countdowns and messages", detail: "Timers, clocks and messages such as nursery calls.", is: ["timers", "messages"], uses: ["themes"] },
  { id: "service", title: "A whole service, in order", detail: "The playlist and everything it can use.", is: ["playlists"], uses: ["libraries", "themes", "media", "external", "props", "macros", "messages", "timers", "presets", "organization"] },
  { id: "look", title: "The look of our slides", detail: "Fonts, colors, layouts, backgrounds and transitions.", is: ["themes", "presets"], uses: ["media", "external"] },
];

/** ProPresenter 22 keeps all of these in one library, which can't be split. */
const IN_LIBRARY = ["libraries", "playlists", "themes", "media"];

/** The things that can be asked for here, given the parts that exist. */
export function shareQuestion(a: Answers, title: string, present: Set<string>, redraw: () => void): HTMLElement {
  const has = (c: string) => present.has(c) || (present.has("workspace") && IN_LIBRARY.includes(c));
  const choices: Choice[] = WISHES.filter((w) => w.is.some(has)).map(({ id, title: t, detail }) => ({ id, title: t, detail }));
  choices.push({ id: NOT_SURE, title: "Not sure", detail: "Everything the show itself is made of.", safe: true });
  return checkQuestion(title, "Tick all that apply. Roadie adds whatever these need to work.", choices, a.share, (id, on) => {
    if (id === NOT_SURE) a.share.clear();
    else a.share.delete(NOT_SURE);
    if (on) a.share.add(id);
    else a.share.delete(id);
    a.byHand.clear();
    redraw();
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
  external: { title: "Files kept outside ProPresenter", why: "The show uses these from places such as Downloads, Dropbox or another drive." },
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
  if (list.some((w) => w.is.includes(cat))) return take(`You asked for this. ${PARTS[cat]?.why ?? ""}`.trim());
  const users = list.filter((w) => w.uses.includes(cat)).map((w) => `“${w.title}”`);
  if (users.length) return take(`${users.join(" and ")} can use these.`);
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
    if (a.screens === "same") return take("The other computer has the same screens and equipment.");
    if (a.screens === "different") return leave("The other computer has different screens or equipment, so it keeps its own setup.");
    return take("Packed to be safe. Nothing about the other computer's screens changes unless someone there says they're the same.");
  }
  if (a.purpose === "share") return cat === "calendar" ? leave("A schedule isn't part of what's being shared.") : wished(cat, a, "the other computer's");
  if (cat === "calendar") {
    if (backup) return take(PARTS.calendar.why);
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

/** Is "are the screens the same?" worth asking? */
export function asksScreens(a: Answers, sameComputer = false): boolean {
  if (a.purpose === null || a.purpose === "share" || a.purpose === "backup") return false;
  return !(a.purpose === "restore" && sameComputer);
}

/** Is "should it start things by itself?" worth asking? */
export const asksSchedule = asksScreens;

/** Does this part come onto this computer, and why? */
export function importVerdict(cat: string, tier: string, a: Answers, here: Arrival): Verdict {
  if (cat === "thumbnails") return PREVIEWS;
  const back = a.purpose === "restore" && here.sameComputer;
  if (tier === "preferences") {
    if (!here.settingsAllowed) return leave("These only move between two Macs or two Windows computers.");
    if (a.purpose === "restore") return take("Brings the settings back too. This computer keeps its own passwords and identity.");
    if (a.purpose === "replace") return take("This computer takes over, so it gets the same settings. It keeps its own passwords and identity.");
    return leave("This computer keeps its own settings.");
  }
  if (tier === "setup") {
    if (back) return take("It was made on this computer, so it fits these screens and this equipment.");
    if (a.purpose === "share") return leave("This computer keeps its own screens and equipment.");
    if (a.screens === "same") return take("You said the screens and equipment are the same.");
    return leave(a.screens === "different" ? "The screens or equipment are different, so this computer keeps its own setup." : "Not sure if they're the same, so this computer keeps its own setup.");
  }
  if (a.purpose === "share") return cat === "calendar" ? leave("A schedule isn't part of what you picked.") : wished(cat, a, "this computer's");
  if (cat === "calendar") {
    if (back) return take(PARTS.calendar.why);
    if (a.schedule === "yes") return take("You want this computer to start the same things by itself.");
    return leave(a.schedule === "no" ? "This computer shouldn't start these by itself." : "Not sure, so nothing will start by itself here because of this import.");
  }
  return take(PARTS[cat]?.why ?? "Part of the show.");
}

// MARK: - "Here's what we'll take, and why" --------------------------------------------------------

export interface Part { cat: string; bytes: number; files: number; verdict: Verdict }

/** Is this part ticked: by hand, or else because of the answers? */
export function isOn(a: Answers, cat: string, verdict: Verdict): boolean {
  return a.byHand.get(cat) ?? verdict.take;
}

/** Two lists: what the answers bring, and what they leave out. Every part
 * says why, and can be ticked or unticked. Parts stay in their list, so
 * nothing jumps around. */
export function partsPage(a: Answers, parts: Part[], titles: [string, string], redraw: () => void, locked: (cat: string) => boolean = () => false): HTMLElement[] {
  const sorted = parts.filter((p) => p.files > 0).sort((x, y) => rank(x.cat) - rank(y.cat));
  const list = (some: Part[], title: string, help: string) => {
    if (!some.length) return [];
    return [checkQuestion(title, help,
      some.map((p) => ({ id: p.cat, title: `${partTitle(p.cat)} · ${plural(p.files, "file")}, ${bytes(p.bytes)}`, detail: p.verdict.why })),
      new Set(some.filter((p) => isOn(a, p.cat, p.verdict)).map((p) => p.cat)),
      (cat, on) => { a.byHand.set(cat, on); redraw(); })];
  };
  const open = sorted.filter((p) => !locked(p.cat));
  const shut = sorted.filter((p) => locked(p.cat));
  return [
    ...list(open.filter((p) => p.verdict.take), titles[0], "Because of your answers. Untick anything you don't want."),
    ...list(open.filter((p) => !p.verdict.take), titles[1], "Your answers say these aren't needed. Tick one to bring it anyway."),
    ...shut.map((p) => h("p", { class: "muted small" }, `${partTitle(p.cat)}: ${p.verdict.why}`)),
  ];
}

function rank(cat: string): number {
  const at = ORDER.indexOf(cat);
  return at < 0 ? ORDER.length : at;
}
