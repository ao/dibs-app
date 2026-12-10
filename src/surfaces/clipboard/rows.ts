/**
 * One list, mixed. The model behind the single-tab surface.
 *
 * ## What was wrong with four tabs
 *
 * "at the moment Dibs can do a whole bunch of things, but they all seem quite
 * disconnected and random. 'Clips', 'Apps', 'Ask', 'Notes'.. while useful to me, new users
 * might wonder how all these things are related or work."
 *
 * The tab strip was the problem, and it was a *modelling* problem rather than a visual
 * one. Three of those four are lists of things you have — clips, notes, applications — and
 * the fourth, Ask, is a **verb**. Three nouns and a verb presented as peers, so a new user
 * reads the window as four apps sharing a frame, because that is what it said.
 *
 * ## The idea, which is Dibs's own lineage
 *
 * Quicksilver's grammar: **noun → verb.** You find a thing, then you say what to do with
 * it. Dibs's `→` gesture already *is* that gesture, and the action registry already is
 * the verb half. Tuna — a Quicksilver revival — describes its own modes as *"not four
 * separate apps, four ways into the same command system"*.
 *
 * So: one field, one list of **things**, and `→` for the **verbs**. Ask stops being a
 * place and becomes `ai.ask`, a verb like any other. This module is the "one list" half.
 *
 * ## Why sections rather than one blended ranking
 *
 * The tempting move is a single score across clips, notes and applications. It is the
 * wrong one, twice over:
 *
 * 1. **The scores are not comparable.** Clips are matched here by `search.ts`, notes by
 *    SQLite's FTS5, applications by `nucleo` in Rust. Three different scales with three
 *    different meanings; normalising them would be inventing a number, and an invented
 *    number produces a list that reorders as you type for reasons nobody can explain.
 * 2. **Type is information the user already has.** Someone typing `sla` to launch Slack
 *    knows they want an application. A section header answers that instantly, where a
 *    blended list makes them read every row to find out what it is. Spotlight, Alfred and
 *    Raycast all group, and they did not arrive there by accident.
 *
 * What *is* shared is the keyboard: sections flatten into **one** sequence, so ↓ walks out
 * of Clips and into Notes without a mode switch — the same trick the pinned section and the
 * history already play on one list.
 *
 * ## Why this file is pure
 *
 * Ordering and grouping are the part of a launcher a user notices instantly and a
 * screenshot never shows. Every rule below is assertable without a DOM.
 */
import type { Answer, FileHit, LatchTargetKind, LatchedTarget, NoteSummary } from '@dibs/api';
import type { AskSelection, ConversationSummary } from '../ask/types';
import type { AppEntry, CommandEntry } from './launcherIpc';
import type { DibsCommand } from './dibsCommands';
import type { ChipScope, PrefixHelp, ScopeWord } from './prefix';
import type { RankedClip } from './results';
import type { VaultHit } from './vaultIpc';
import type { AgendaRowItem, ShortcutRowItem } from './shortcuts/sections';
import type { BoardRowItem } from './boards/sections';
import type { SnippetRowItem } from './snippets/sections';
import {
  orderLaunchGroup,
  paneNameTier,
  paneRowItem,
  panesLookLikeALaunch,
  PANES_TITLE,
  titleNameTier,
  windowTier,
  type SettingsPaneRowItem,
} from './settingsPanes/sections';
import type { SettingsPaneRow } from './settingsPanes/settingsPanesIpc';

/**
 * One thing you can act on.
 *
 * A discriminated union rather than a common interface with optional fields, because the
 * three carry genuinely different data and the row renderer has to switch anyway. An
 * `id`-and-`title` shape would force every consumer to re-derive what it is looking at.
 *
 * `type` is also the extension seam. A community extension will one day contribute rows,
 * and the thing that makes that possible is that this list is a list of *things* rather
 * than four hardcoded tabs — a tab is not something an extension can add.
 */
export type Row =
  | { readonly type: 'clip'; readonly id: string; readonly ranked: RankedClip }
  | { readonly type: 'note'; readonly id: string; readonly note: NoteSummary }
  | { readonly type: 'app'; readonly id: string; readonly app: AppEntry }
  | { readonly type: 'chat'; readonly id: string; readonly chat: ConversationSummary }
  /**
   * A worked-out answer, not a thing Dibs has — a sum, a conversion, a time, a date, a rate.
   *
   * The one row type with no store behind it: `useAnswer` asks Rust's `answers::route` what the
   * query means and gets an answer or nothing. Still `'calc'` and `calc`, because calc was its
   * first grammar and other streams' rows sit beside this one. Its `id` is the query itself,
   * which is the only stable identity a computed row can have — and the reason it is
   * deliberately never latched (see `latchKind`).
   */
  | { readonly type: 'calc'; readonly id: string; readonly calc: Answer }
  /**
   * A machine or window command — "Restart", "Screenshot Region", "Left Half".
   *
   * Here rather than in an application's verb list, which is where they were and where they
   * were wrong: "should these not be from the primary window rather?" A verb about the whole
   * Mac is not one of Safari's verbs.
   */
  | { readonly type: 'command'; readonly id: string; readonly command: CommandEntry }
  /**
   * "Ask AI: …" — the query, as a question to the user's own model.
   *
   * Not a thing Dibs has, like `calc`, and placed by `fieldIntent.arrangeField` rather than
   * here: last, or first when the user forces it with `? ` and a word. With Ask AI off it offers
   * to turn Ask on instead (`enabled: false`) and sends nothing.
   */
  | {
      readonly type: 'ask';
      readonly id: string;
      readonly ask: { readonly question: string; readonly enabled: boolean; readonly forced: boolean };
    }
  /** A note in the user's Obsidian vault (`src-tauri/src/vault/`), keyed by its path. */
  | { readonly type: 'vault'; readonly id: string; readonly hit: VaultHit }
  /**
   * A file or folder, for `/…` and `~…` (`files.rs`): ↵ opens it — or shows it in Finder, for
   * anything that would run — ⌘R reveals it and ⌘C copies its path. Placed above the results,
   * never instead of them (`prefix.ts`).
   */
  | { readonly type: 'file'; readonly id: string; readonly file: FileHit }
  /** One of Dibs's own commands, under the Dibs chip — a Settings pane, About, Quit. */
  | { readonly type: 'dibs'; readonly id: string; readonly dibs: DibsCommand }
  /** A prefix row of the `?` (Help) sheet: ↵ puts its prefix in the field. */
  | { readonly type: 'prefixHelp'; readonly id: string; readonly help: PrefixHelp }
  /** A scope word `@` could be the start of: ↵ makes its chip. */
  | { readonly type: 'scope'; readonly id: string; readonly scope: ScopeWord }
  /**
   * "Nothing in Vault for 'x' — search everything (⌘1)": a scope with nothing to show, and the
   * way out of it. ↵ drops the chip and keeps the text.
   */
  | {
      readonly type: 'scopeEmpty';
      readonly id: string;
      /** `note`: why the scope is empty, when that is not "nothing matched" (`emptyScopeLine`). */
      readonly empty: { readonly scope: ChipScope; readonly query: string; readonly note?: string };
    }
  /**
   * What was selected in the frontmost app when the panel opened (`ask_selection`), at the top of
   * All while Ask is on. ↵ attaches it to a question and ⌘↵ asks or attaches; it never takes the
   * cursor a fresh panel starts on (`selection.ts`).
   */
  | { readonly type: 'selection'; readonly id: string; readonly selection: AskSelection }
  /** One of the user's Apple Shortcuts (`shortcuts/`): ↵ runs it, its output in the card. */
  | ShortcutRowItem
  /** "Next meeting", "Today's agenda", "Remind me: …" (`agenda/`): ↵ reads or adds, on Rust's reading of the text. */
  | AgendaRowItem
  /** A board, the offer to make one, or the line an empty board shows (`boards/`): ↵ or → opens it. */
  | BoardRowItem
  /** A snippet under `;`, or the offer to make one (`snippets/`): ↵ pastes it, filled in by Rust. */
  | SnippetRowItem
  /** A System Settings pane or page (`settingsPanes/`): ↵ opens it, by an id only Rust can turn into a URL. */
  | SettingsPaneRowItem;

/** Which kind of thing a section holds. Also the order sections appear in. */
export type SectionId =
  | 'selection'
  | 'help'
  | 'scopes'
  | 'scopeEmpty'
  | 'files'
  | 'dibs'
  | 'kept'
  | 'clips'
  | 'notes'
  | 'vault'
  | 'meaning'
  | 'apps'
  | 'chats'
  | 'calc'
  | 'commands'
  // System Settings (`settingsPanes/`), beside the commands.
  | 'sysPanes'
  | 'shortcuts'
  | 'agenda'
  | 'boards'
  | 'snippets'
  | 'ask';

export interface Section {
  readonly id: SectionId;
  /**
   * The header. **Empty means draw no header**, which is a real case rather than a
   * missing value: a lone section spanning the whole window has nothing to distinguish
   * itself from, so a label over it is decoration.
   */
  readonly title: string;
  readonly rows: readonly Row[];
}

/**
 * How many rows of each type a *mixed* result shows.
 *
 * Caps exist so no single type can bury the others: without them a query matching 300
 * clips would push Notes and Applications off the bottom, and the user would conclude
 * Dibs cannot find their note. Narrowing with ⌘2/⌘3/⌘4 removes the cap entirely, because
 * a scope keeps its own dedicated renderer — the windowed clip list, `AppList`, `NoteList` —
 * each of which is better at its one type than a generic mixed list can be. This module is
 * only the **mixed** view, which is what ⌘1 shows.
 *
 * Clips get the largest share because they are the reason the window exists and because
 * the history is the biggest set. Five each for notes and applications is enough to
 * recognise the one you meant — past five you are better off scoping.
 */
export const MIXED_CAPS: Readonly<
  Record<'clips' | 'notes' | 'vault' | 'apps' | 'chats' | 'commands', number>
> = {
  clips: 8,
  notes: 5,
  // The vault's notes are notes too, and get a note's share.
  vault: 5,
  apps: 5,
  // Three, the smallest cap here, because a conversation is the *least* likely thing a
  // given query is aiming at and the most expensive row to mistake for another: opening
  // one switches surface. Three is enough to recognise the one you meant, and the archive
  // (⌘Y inside Ask) is where you go to browse them.
  chats: 3,
  // Four. A command is named, not browsed — you type "resta" because you already know what you
  // want — so the cap only has to cover the near-misses of a real name, and a machine verb is
  // the most consequential row here to hit by accident.
  commands: 4,
};

export interface BuildInput {
  /** Clips, already matched and ranked by `rankClips`. */
  readonly clips: { readonly pinned: readonly RankedClip[]; readonly unpinned: readonly RankedClip[] };
  readonly notes: readonly NoteSummary[];
  readonly apps: readonly AppEntry[];
  /**
   * Saved AI conversations matching the query.
   *
   * Optional, and empty is the ordinary case — a build with no AI key configured has
   * none, and every existing caller and test stays valid without mentioning them.
   */
  readonly chats?: readonly ConversationSummary[];
  /**
   * What the query evaluates to, or `null` — which is the ordinary case.
   *
   * Not a list, because a calculation is not a set of matches: there is one answer or none.
   */
  readonly calc?: Answer | null;
  /** Machine and window commands matching the query. */
  readonly commands?: readonly CommandEntry[];
  /** Obsidian vault notes matching the query. Optional, and empty without a vault. */
  readonly vault?: readonly VaultHit[];
  /** The trimmed query. Empty changes the shape of the answer entirely — see below. */
  readonly query: string;
  /**
   * What this query has resolved to before, in preference order.
   *
   * The learned half of the ordering. Empty is the ordinary case — a query nobody has ever
   * committed to — and everything still works without it, which is the point: latching
   * *refines* an order that is already correct rather than being the thing that makes it
   * correct. Optional so every existing caller and test stays valid.
   */
  readonly latches?: readonly LatchedTarget[];
  /**
   * Clips found by meaning (and by plain date and app words) that the clip search did not find
   * — `recall.ts`'s `meaningRows`. Optional, and empty is the ordinary case.
   */
  readonly meaning?: readonly RankedClip[];
  /**
   * Vault notes found by meaning that the vault's own group does not hold — `recall.ts`'s
   * `meaningVaultRows`. Vault rows, under the clips found by meaning.
   */
  readonly meaningVault?: readonly VaultHit[];
  /** The "by meaning" group's header — `recall.ts`'s `meaningTitle`. */
  readonly meaningTitle?: string;
  /**
   * System Settings' panes and pages for the query (`settingsPanes/`), already capped by Rust — five,
   * two from one pane. Optional, and empty is the ordinary case.
   */
  readonly sysPanes?: readonly SettingsPaneRow[];
}

/**
 * The sections to draw.
 *
 * ## Empty query: what you kept, then what you copied
 *
 * Deliberately *not* empty, and this is the one place Dibs differs from every competitor
 * on purpose: Spotlight, Alfred and Raycast all show nothing until you type. Dibs's whole
 * claim is durable memory, so opening shows the things you chose to keep — pinned clips and
 * pinned notes together, because "pinned" means the same thing to both and splitting them
 * would be filing by implementation rather than by intent.
 *
 * Applications are **absent** from the empty view, and that is not an oversight. A list of
 * every installed bundle is noise, `AppCatalog::candidates` answers an empty filter with
 * nothing, and "show applications once something is typed" is the same bargain Spotlight
 * makes.
 */
export function buildSections(input: BuildInput): readonly Section[] {
  const normalised = {
    ...input,
    latches: input.latches ?? [],
    chats: input.chats ?? [],
    calc: input.calc ?? null,
    commands: input.commands ?? [],
    meaning: input.meaning ?? [],
    meaningVault: input.meaningVault ?? [],
    meaningTitle: input.meaningTitle ?? 'By meaning',
    vault: input.vault ?? [],
    sysPanes: input.sysPanes ?? [],
  };
  return normalised.query.trim() === '' ? keptSections(normalised) : mixedSections(normalised);
}

function keptSections(input: Required<BuildInput>): readonly Section[] {
  const keptClips: Row[] = input.clips.pinned.map(clipRow);
  const keptNotes: Row[] = input.notes.filter((note) => note.pinned).map(noteRow);
  const recent: Row[] = input.clips.unpinned.map(clipRow);

  const sections: Section[] = [];
  if (keptClips.length + keptNotes.length > 0) {
    sections.push({
      id: 'kept',
      // One header over both, because the user pinned them for one reason.
      title: 'Kept',
      rows: [...keptClips, ...keptNotes],
    });
  }
  if (recent.length > 0) {
    sections.push({
      id: 'clips',
      // No header when it is the only section: a lone "Recent" over the whole window is a
      // label with nothing to distinguish it from, which is decoration.
      title: sections.length === 0 ? '' : 'Recent',
      rows: recent,
    });
  }
  return sections;
}

/**
 * Whether a query is *aiming* at an application.
 *
 * The problem this solves, reported: "if i type 'out' to open Outlook (as an example) then I
 * may have a lot of Clips above it, which means the launcher becomes slow as i have to move
 * quite far down the list."
 *
 * Clips-always-first is wrong for the launcher case and right for everything else, so the
 * order has to follow **intent**. The signal is a *prefix* match on an application's name:
 * typing `out` for Outlook, `saf` for Safari, `sl` for Slack is how launcher use looks, and it
 * is nothing like how clipboard search looks — you search a clip by a word from the middle of
 * it, almost never by the first letters of the first word.
 *
 * A prefix match, specifically, and not "any application matched":
 *
 * - Fuzzy matching means almost any 3 characters hit *some* bundle. `ort` matches "Microsoft
 *   Word" as a subsequence, and promoting applications on that would put them first
 *   permanently, which is the current bug with the sides swapped.
 * - A prefix match on a title is close to a statement of intent. It is also what Alfred and
 *   Raycast both weight most heavily.
 *
 * Short queries only. Past a handful of characters the user is describing content rather than
 * naming an app — nobody types eleven characters to launch Outlook — and by then a clip match
 * is the better guess again.
 */
export function looksLikeALaunch(
  query: string,
  apps: readonly AppEntry[],
  commands: readonly CommandEntry[] = [],
): boolean {
  const needle = query.trim().toLowerCase();
  if (needle.length < 2 || needle.length > LAUNCH_QUERY_MAX_CHARS) return false;

  // Commands count as launch intent, exactly like applications, and the reason is the report
  // that put them in this list: "if i wanted to 'restart' or 'screenshot' or whatever". Typing
  // `resta` is naming a thing to *run*; it is not searching content. Without this, a clip that
  // merely mentions the word — "restart the deploy" — leads, and the command the user was
  // reaching for sits below it.
  const named = (title: string) => {
    const lower = title.toLowerCase();
    if (lower.startsWith(needle)) return true;
    // Also a prefix of any *word* in the title, so `word` reaches "Microsoft Word",
    // `code` reaches "Visual Studio Code" and `screen` reaches "Screenshot Region".
    return lower.split(/[\s-]+/).some((word) => word.startsWith(needle));
  };

  return apps.some((app) => named(app.title)) || commands.some((c) => named(c.title));
}

/**
 * The longest query still treated as a possible app launch.
 *
 * Eight characters covers `outlook`, `terminal`, `slack`, `safari` and `notion` in full while
 * excluding the sentence fragments people search clips with. It is a heuristic and it is
 * deliberately generous: being wrong here costs a section order, not a result.
 */
export const LAUNCH_QUERY_MAX_CHARS = 8;

function mixedSections(input: Required<BuildInput>): readonly Section[] {
  const clipRows = [...input.clips.pinned, ...input.clips.unpinned]
    .slice(0, MIXED_CAPS.clips)
    .map(clipRow);
  const noteRows = input.notes.slice(0, MIXED_CAPS.notes).map(noteRow);
  const appRows = input.apps.slice(0, MIXED_CAPS.apps).map(appRow);
  const chatRows = input.chats.slice(0, MIXED_CAPS.chats).map(chatRow);
  const commandRows = input.commands.slice(0, MIXED_CAPS.commands).map(commandRow);
  const vaultRows = input.vault.slice(0, MIXED_CAPS.vault).map(vaultRow);

  const clips: Section = { id: 'clips', title: 'Clips', rows: promote(clipRows, input.latches) };
  // Clips the words missed. After everything the words found — Dibs's notes and the vault's —
  // because a match by meaning is the weaker kind, and before applications and commands, which are
  // a different intent. Never one the clips section already holds: one clip twice in one sequence
  // is two rows with one identity.
  const shownClips = new Set(clipRows.map((row) => row.id));
  const meaning: Section = {
    id: 'meaning',
    title: input.meaningTitle,
    rows: [
      ...input.meaning.filter((ranked) => !shownClips.has(ranked.clip.id)).map(clipRow),
      // And the vault's notes the words missed, as vault rows — never one the vault group holds.
      ...input.meaningVault.filter((hit) => !vaultRows.some((row) => row.id === hit.path)).map(vaultRow),
    ],
  };
  const notes: Section = { id: 'notes', title: 'Notes', rows: promote(noteRows, input.latches) };
  // Not latched (`latchKind`), so no `promote`: the vault's own ranking is its order.
  const vault: Section = { id: 'vault', title: 'Obsidian', rows: vaultRows };
  const apps: Section = { id: 'apps', title: 'Applications', rows: promote(appRows, input.latches) };
  const chats: Section = {
    id: 'chats',
    title: 'Conversations',
    rows: promote(chatRows, input.latches),
  };
  const commands: Section = {
    id: 'commands',
    title: 'Commands',
    rows: promote(commandRows, input.latches),
  };
  const sysPanes: Section = { id: 'sysPanes', title: PANES_TITLE, rows: promote(input.sysPanes.map(paneRowItem), input.latches) };

  // Applications lead when the query is aiming at one; clips lead otherwise. The order is
  // *stable per query* rather than per keystroke-score, so the list does not reshuffle under a
  // finger already moving toward a row.
  // Conversations go last in both orders, and that is a claim about what a query means
  // rather than about their value: `sla` is almost never "find the chat where I mentioned
  // Slack", so a conversation earning a place above a clip would need the *latch* to say
  // so — which it can, below, once you have chosen one for that query.
  // A pane or page named by the text is launch intent too — and its exact name at any length
  // (`settingsPanes/sections.ts`).
  const launching =
    looksLikeALaunch(input.query, input.apps, input.commands) || panesLookLikeALaunch(input.query, input.sysPanes);
  // Commands sit beside Applications in both orders, and above Clips when the query is naming
  // something: "resta" and "outl" are the same kind of intent — you are naming a thing to run,
  // not searching content — so the two belong on the same side of the list.
  // The vault's notes sit beside Dibs's own, in both orders, and "by meaning" under both.
  // System Settings joins the launch group, which its first rows' name tiers order: `display` puts
  // Displays, the exact name, above Sleep Displays (`orderLaunchGroup`).
  const order = launching
    ? [...orderLaunchGroup([apps, commands, sysPanes], (section) => launchTier(section, input.query)), clips, notes, vault, meaning, chats]
    : // Without it, beside the commands — and a setting, which only opens a window, ahead of a
      // command neither is named by (`monitor`: Display Settings, not Sleep Displays).
      [clips, notes, vault, meaning, apps, ...orderLaunchGroup([commands, sysPanes], (section) => launchTier(section, input.query)), chats];

  const present = order.filter((section) => section.rows.length > 0);

  /**
   * An answer leads, always, and ahead of the latch.
   *
   * This is the one section whose position is not up for negotiation, and the reason is that
   * it is not a *guess*. Every other section is a set of things that might be what you meant;
   * `2+2` has one answer, `actions::calc` refused everything it was not sure about to say so,
   * and if you typed a calculation the answer is what you want. Alfred, Raycast, Spotlight
   * and Tinycast all put it first for the same reason.
   *
   * Prepended after the latch has ordered everything else, so learning still applies to the
   * rows *below* the answer. A latch cannot displace it: `2+2` is not a preference.
   */
  const answer: readonly Section[] =
    input.calc === null
      ? []
      : [
          {
            id: 'calc',
            title: 'Answer',
            rows: [calcRow(input.query, input.calc)],
          },
        ];

  /**
   * The section holding the top latched row leads.
   *
   * This is the *learned* half, and it is what finally answers "i type 'out' to open Outlook
   * ... i have to move quite far down the list" without a heuristic: once you have chosen
   * Outlook for `out`, `out` means Outlook.
   *
   * It moves a whole **section**, and only after `promote` has already put the latched row
   * first inside it — so the row you learned ends up as row one. Moving the *row* out of its
   * section instead would put an application under a "Clips" header, which is the one thing
   * grouping exists to prevent.
   *
   * ## And it cannot override the match tier
   *
   * When the query is a **prefix of an application's name**, that is a strong textual signal and
   * Applications leads *regardless* of what has been learned. The latch then only orders the
   * sections behind it.
   *
   * This is the whole lesson of Sol #315 and Cerebro #313 — open since May 2017 — where "has
   * this ever been chosen" is compared *before* match quality, so one historical pick outranks
   * every exact prefix match forever and typing `cal` surfaces an app called "Cap". Kunkun #131
   * is the same class. Raycast's published ladder demotes frecency to the last tiebreak for
   * exactly this reason.
   *
   * A test caught this in the first draft of this function, which promoted unconditionally and
   * therefore reproduced the bug in section form.
   *
   * Where there is *no* strong textual signal about type — an ordinary content search — the
   * latch may lead, because then nothing better is being overridden.
   */
  const top = topLatch(input.latches);
  if (top === null) return [...answer, ...present];

  const winner = present.findIndex((section) => section.rows[0]?.id === top.targetId);
  if (winner <= 0) return [...answer, ...present];
  // Index 0 is the tier's own choice and is not up for negotiation when the tier had an opinion.
  const firstMovable = launching ? 1 : 0;
  if (winner < firstMovable) return [...answer, ...present];

  const held = present.slice(0, firstMovable);
  const rest = present.slice(firstMovable).filter((section) => section !== present[winner]);
  return [...answer, ...held, present[winner]!, ...rest];
}

/** How well a launch section's first row is named by the query (`settingsPanes/sections.ts`' scale). */
function launchTier(section: Section, query: string): number {
  const first = section.rows[0];
  switch (first?.type) {
    case 'app':
      return windowTier(
        Math.min(titleNameTier(first.app.title, query), first.app.alias === null ? Infinity : titleNameTier(first.app.alias, query)),
        first.app.window === true,
      );
    case 'command':
      return titleNameTier(first.command.title, query);
    case 'settingsPane':
      return paneNameTier(first.pane);
    default:
      return Infinity;
  }
}

/**
 * Latched rows to the front of their own section, in rank order.
 *
 * Stable for everything else: rows the query has never resolved to keep the order their own
 * source ranked them in, because that order is the textual match quality and this function has
 * no business second-guessing it.
 */
function promote(rows: readonly Row[], latches: readonly LatchedTarget[]): readonly Row[] {
  if (latches.length === 0 || rows.length === 0) return rows;

  const rankOf = new Map<string, number>();
  for (const latch of latches) {
    rankOf.set(`${latch.kind}:${latch.targetId}`, latch.rank);
  }

  // `Infinity` for an unlatched row rather than a large number: "never chosen" is not a worse
  // rank, it is the absence of one, and a sentinel integer could be compared arithmetically
  // against a real rank by some later change.
  const keyed = rows.map((row, index) => ({
    row,
    index,
    rank: rankOf.get(`${latchKind(row)}:${row.id}`) ?? Number.POSITIVE_INFINITY,
  }));

  keyed.sort((a, b) => (a.rank === b.rank ? a.index - b.index : a.rank - b.rank));
  return keyed.map((entry) => entry.row);
}

/** A row's kind in the latch store's vocabulary. */
export function latchKind(row: Row): LatchTargetKind | null {
  switch (row.type) {
    case 'clip':
      return 'clip';
    case 'note':
      return 'note';
    case 'app':
      return 'app';
    case 'chat':
      return 'chat';
    // `null`, and it has to be `null` rather than a new `'calc'` kind.
    //
    // Two reasons, either sufficient. Rust deserialises this into
    // `store::latch::LatchTargetKind` and would reject a value that enum does not have. And
    // more importantly there is nothing here worth learning: a latch records "for this query
    // you chose *that thing*", and the answer to `2+2` is not a choice among alternatives —
    // it is the only candidate. Recording it would fill the table with one row per arithmetic
    // expression the user ever typed, each of which can never be usefully recalled.
    case 'calc':
      return null;
    // Latched like anything else, and worth it: this is exactly the case latching is for.
    // Type "res" and pick Restart twice and `res` means Restart, instead of whatever clip
    // happens to contain those letters.
    case 'command':
    // A pane or page, by its opaque id: picking one twice makes it lead for that query
    // (`store::latch::record` takes any target id, so no migration).
    case 'settingsPane':
      return 'action';
    // `null`, as for `calc`: asking is a verb on the query, not a choice among its results, and
    // a latch for it would teach the list to put Ask above the user's own clips.
    case 'ask':
    // `null`: `store::latch::LatchTargetKind` has no vault kind, and `dibs.db`'s schema does
    // not change on this branch. A vault note's path is its identity, and the index ranks it.
    case 'vault':
    // `null`, as for `calc`: a path, a pane and a prefix are not results this ranking competes
    // over, and `LatchTargetKind` has no kind for any of them.
    case 'file':
    case 'dibs':
    case 'prefixHelp':
    case 'scope':
    case 'scopeEmpty':
    // `null`: a selection lives for one panel show and is never the same thing twice.
    case 'selection':
    // `null`: `LatchTargetKind` has no kind for either, and `dibs.db`'s schema does not change
    // for them. A calendar row is the text's meaning, like `calc`, not a choice among results.
    case 'shortcut':
    case 'agenda':
    // `null`: `LatchTargetKind` has neither, and `dibs.db`'s latch table is not where a board or
    // a snippet is ranked — a board by its own order, a snippet by this Mac's frecency (`;`).
    case 'board':
    case 'snippet':
      return null;
  }
}

/** The single most-preferred target for this query, or `null`. */
function topLatch(latches: readonly LatchedTarget[]): LatchedTarget | null {
  let best: LatchedTarget | null = null;
  for (const latch of latches) {
    if (best === null || latch.rank < best.rank) best = latch;
  }
  return best;
}

function clipRow(ranked: RankedClip): Row {
  return { type: 'clip', id: ranked.clip.id, ranked };
}

function noteRow(note: NoteSummary): Row {
  return { type: 'note', id: note.id, note };
}

function appRow(app: AppEntry): Row {
  return { type: 'app', id: app.id, app };
}

function chatRow(chat: ConversationSummary): Row {
  return { type: 'chat', id: chat.id, chat };
}

/**
 * The answer row.
 *
 * Keyed by the **query**, because a computed row has no other stable identity — and that is
 * the right key: it is what makes the cursor stay on the answer while you keep typing
 * digits, since `indexOf` compares type and id.
 */
function calcRow(query: string, calc: Answer): Row {
  return { type: 'calc', id: query.trim(), calc };
}

function commandRow(command: CommandEntry): Row {
  return { type: 'command', id: command.id, command };
}

export function vaultRow(hit: VaultHit): Row {
  return { type: 'vault', id: hit.path, hit };
}

/**
 * Every row, in one sequence.
 *
 * This is what makes the sections a presentation detail rather than a navigation one: ↓
 * walks out of Clips and into Notes, and the selection is one number. The alternative —
 * a per-section cursor — is four cursors to keep in step and a ↓ that stops at a boundary
 * for no reason the user can see.
 */
export function flatten(sections: readonly Section[]): readonly Row[] {
  return sections.flatMap((section) => section.rows);
}

/** The row at a flat index, or `undefined`. */
export function rowAt(sections: readonly Section[], index: number): Row | undefined {
  return flatten(sections)[index];
}

/**
 * A row's flat index, or `-1`.
 *
 * Ids are unique across types in practice — clips and notes are uuidv7, applications are
 * `app.<bundle>` — but this compares `type` as well, because "unique in practice" is not a
 * property to build a selection on.
 */
export function indexOf(sections: readonly Section[], row: Row): number {
  return flatten(sections).findIndex(
    (candidate) => candidate.type === row.type && candidate.id === row.id,
  );
}

/** What a row is called, for the count in the footer and for a screen reader. */
export function rowTypeLabel(type: Row['type']): string {
  switch (type) {
    case 'clip':
      return 'Clip';
    case 'note':
      return 'Note';
    case 'app':
      return 'Application';
    case 'chat':
      return 'Conversation';
    case 'calc':
      return 'Answer';
    case 'command':
      return 'Command';
    case 'ask':
      return 'Ask AI';
    case 'vault':
      return 'Obsidian note';
    case 'file':
      return 'File';
    case 'dibs':
      return 'Dibs command';
    case 'prefixHelp':
      return 'Help';
    case 'scope':
      return 'Scope';
    case 'scopeEmpty':
      return 'Search everything';
    case 'selection':
      return 'Selection';
    case 'shortcut':
      return 'Shortcut';
    case 'agenda':
      return 'Calendar';
    case 'board':
      return 'Board';
    case 'snippet':
      return 'Snippet';
    // "System setting", as "Obsidian note": the count says "2 system settings".
    case 'settingsPane':
      return 'System setting';
  }
}
