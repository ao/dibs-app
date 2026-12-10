/**
 * Mock backend for `npm run dev:web`.
 *
 * Mirrors the real command signatures the Tauri backend exposes (`list_clips`,
 * `paste_clip`, ...). **Every `#[tauri::command]` has an arm here**, and that is
 * asserted rather than intended: `src-tauri/tests/ipc_contract.rs` reads this
 * file's `switch` and `src-tauri/src/**`'s attributes as source text and fails
 * the build when they disagree (decision D4). Before that test existed there were
 * 22 arms against 53 commands, and the Launcher scope, the `→` action panel,
 * conversation rows and learned ordering could not be exercised in a browser at
 * all — which made them untestable without a signing identity, since
 * `dev:web` is the substrate every parallel session uses.
 *
 * State is realistic, not just static fixture playback: `toggle_pin` and
 * `delete_clip` actually mutate the in-memory clip list, `record_query_choice`
 * changes what the next `list_query_latches` says, and `ask_send` streams real
 * `ai:delta` events — so a UI stream can exercise pin/delete/search/learning
 * end-to-end in a plain browser tab.
 *
 * ## The rule this file is written against
 *
 * **A double must not accept what production refuses** (AGENTS.md §1.5's
 * corollary). Every place below where an argument is required, a mode is refused
 * by name, a URL scheme is checked or a limit is applied is here because the
 * alternative is a harness that makes a caller look correct against a binary that
 * rejects it. Where this file cannot do what Rust does — spawn a process, reach
 * the pasteboard, run a model — it says so rather than inventing a success.
 *
 * The complement is just as important and is the standing risk decision D4 names:
 * a mock that answers everything can *diverge* from Rust and lie in a new way. It
 * has already done so three times, and the three are fixed below with the reason
 * at each site: the label was not searched, whitespace survived a fuzzy query, and
 * the note list re-sorted itself.
 */
import type {
  Answer,
  Clip,
  ClipFlavor,
  DeleteOutcome,
  DeletedItems,
  LatchTargetKind,
  LatchedTarget,
  Note,
  NoteSummary,
  Reclaimed,
  StoredTwice,
  UndoOutcome,
  UpdateStatus,
} from '@dibs/api';
import type { OnDeviceStatus } from '../surfaces/ask/types';
import { HIDDEN_ANSWER, HIDDEN_QUESTION, citesClip } from '../surfaces/ask/redact';
import { CLIP_LINK, NOTE_LINK } from '../surfaces/ask/links';
import { DEMO, DEMO_ANSWERS, DEMO_BUILD_LABEL, DEMO_NOTES, DEMO_VERSION, demoAppIcon } from './demo';
import { emitMock } from './events';
import { emptyMockVault, mockVault, mockVaultAttachment } from './mockVault';
import { __resetMockShell, eraseMockShell, forgetMockShellOutputGiven, mockShell } from './mockShell';
import { __resetMockFiles, mockFileAttachment, mockFileNoun, mockFilesOp, mockFilesOpen, mockFilesSearch, mockFileVerbApplies, mockRunFileVerb, type MockFileNoun } from './mockFiles';
import { mockShortcuts, resetMockShortcuts } from './mockShortcuts';
import { mockAgenda, resetMockAgenda } from './mockAgenda';
import { mockSync, resetMockSync } from './mockSync';
import { eraseHeldMockBoards, forgetMockBoards, heldMockBoards, mockBoards, resetMockBoards } from './mockBoards';
import { mockSettingsPanes, resetMockSettingsPanes } from './mockSettingsPanes';
import { eraseHeldMockSnippets, forgetMockSnippets, heldMockSnippets, mockSnippets, resetMockSnippets } from './mockSnippets';
import { imageNoteTitle, lineCount, mockImageText } from './mockImageText';
import { mockStickies, mockStickyMade, mockStickyNoteDeleted, resetMockStickies } from './mockStickies';
import {
  COMMAND_SELECTION_IN_A_SECURE_FIELD,
  COMMAND_SELECTION_IN_DIBS,
  COMMAND_SELECTION_WHILE_PAUSED,
  OWN_BUNDLE_ID,
  UNCERTAIN_TO_AI,
  UNCERTAIN_TO_VAULT,
  attachedClipIds,
  commandSelectionRefusedIn,
  handedClipIds,
  mockPrivacyFacts,
  passwordManagerIds,
  passwordManagerNamed,
  uncertainInMock,
} from './mockPrivacy';
import { mockTransfer, resetMockTransfer } from './mockTransfer';
import fixtures from '../fixtures/clips.json';
// GENERATED from src-tauri/src/settings/schema.rs by `cargo test commands`. A
// hand-written copy would drift the first time someone appended a setting, which
// is the same argument as ts-rs generating the type definitions.
import schemaFixture from '../fixtures/settings-schema.json';

/**
 * The owner's demo script (design 2026-10-27, G1), as Rust answered it on 2026-10-27, so the
 * harness draws every kind of answer row. Currency and weather need `answers.live`, which ships
 * off: until it is on they are the offer Rust sends (`MOCK_LIVE`), as in the app.
 */
const MOCK_ANSWERS: Record<string, Omit<Answer, 'query'>> = {
  '100 divided by 12': {
    kind: 'calculation',
    expression: '100 ÷ 12',
    text: '8.333333333',
    valueToPaste: '8.33333333333',
    subtitle: 'Arithmetic',
    needsLive: false,
    pending: false,
    fetchOnEnter: false,
  },
  '3pm pst in dubai': {
    kind: 'time',
    expression: '3:00 PM Pacific time → Dubai',
    text: '2:00 AM Wed 28 Oct',
    valueToPaste: '2:00 AM Wed 28 Oct',
    subtitle:
      'PST read as Pacific time (PDT on that day) · the next day in Dubai, United Arab Emirates (UTC+4)',
    needsLive: false,
    pending: false,
    fetchOnEnter: false,
  },
  'days until christmas': {
    kind: 'date',
    expression: 'Days until Christmas',
    text: '59 days',
    valueToPaste: '59',
    subtitle: 'Christmas · Fri, Dec 25, 2026 · 8 weeks, 3 days',
    needsLive: false,
    pending: false,
    fetchOnEnter: false,
  },
};

/** `answers::WHAT_LIVE_ANSWERS_FETCH`, which every offer carries. Mirrored: the harness has no Rust. */
const WHAT_LIVE_ANSWERS_FETCH =
  'From Frankfurter: the whole rate table, once a day — nothing you type. ' +
  'From Open-Meteo: the rounded coordinates of a city you ask about.';

/** The demo's network answers, from the EC2 run against the real services on 2026-10-27. */
const MOCK_LIVE: Record<string, Omit<Answer, 'query'>> = {
  '100 usd to aed': {
    kind: 'currency',
    expression: '100 USD → AED',
    text: '367.25 AED',
    valueToPaste: '367.25',
    subtitle: '1 USD = 3.6725 AED · Rates 27 Oct · Frankfurter',
    needsLive: false,
    pending: false,
    fetchOnEnter: false,
  },
  'weather in new york': {
    kind: 'weather',
    expression: 'Weather in New York City',
    text: '51°F Clear',
    valueToPaste: '51°F Clear',
    subtitle: 'New York City, New York · H 63° L 46° · feels like 47° · 11°C · Open-Meteo, just now',
    needsLive: false,
    pending: false,
    fetchOnEnter: false,
  },
};
// GENERATED from the real registry by `cargo test export_action_catalog_fixture`.
// The ⌘K catalogue is 60 verbs whose ids, kinds and `appliesToKinds` are Rust's
// to decide, so a hand-written roster here would drift the first time one was
// renamed — and one did: `src/surfaces/actions/devBackend.ts` used to carry its own,
// which had no `source` (the field `launcherIpc::commandsOnly` filters on) and offered
// verbs Rust parks as deferred. This fixture is now the only list in the harness.
import catalogFixture from '../fixtures/actions.json';
// The next three are `scripts/generate-fixtures.mjs`'s, because installed
// applications, saved conversations and learned preferences are properties of a
// machine and a person rather than of the build — there is nothing in Rust to
// generate them from.
import appsFixture from '../fixtures/apps.json';
import conversationsFixture from '../fixtures/conversations.json';
import latchesFixture from '../fixtures/latches.json';
// Hand-written, for the same reason, and the only fixture in this list whose *row
// order* is load-bearing rather than incidental — see `notes` below and
// `40-validation/fixture-contract.md` §6.1-6.6.
import notesFixture from '../fixtures/notes.json';

/** A small delay so loading states stay honest — instant mocks hide spinner bugs. */
const MOCK_DELAY_MS = 8;

function delay(): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, MOCK_DELAY_MS));
}

// ─── What was sent ───────────────────────────────────────────────────────────

/** One call, as it arrived. */
export interface MockCall {
  readonly cmd: string;
  readonly args: Record<string, unknown>;
}

let calls: MockCall[] = [];

/**
 * Every call this backend has been handed, oldest first, optionally for one command.
 *
 * `src/surfaces/clipboard/testing.ts` has had `fake.calls` since it was written and
 * this file had nothing, so any scenario whose claim is about *what was sent* — "⌘C
 * copied through Rust rather than through the webview", "the choice was recorded
 * under the query the user committed on" — could only be written against the vitest
 * double and never against the harness. Worse, one such test passed **vacuously**
 * because it read the recorder before a 60 ms debounce had fired; a recorder that
 * only exists on one side of the seam makes that mistake easy to repeat and
 * impossible to check.
 *
 * Recorded **before** the artificial delay, deliberately. A caller that has not yet
 * awaited the promise must still be visible in here, because "did this fire at all?"
 * is a different question from "what did it answer?" and only the first one can be
 * asked before the round trip completes.
 */
export function mockCalls(cmd?: string): readonly MockCall[] {
  return cmd === undefined ? calls : calls.filter((call) => call.cmd === cmd);
}

/**
 * Record a call this module did not answer — the Ask dev backend's (`src/surfaces/ask/devBackend.ts`),
 * which serves `ask_send` and the rest of Ask's commands in `dev:web` and is therefore what tier 1
 * drives. Without it a scenario asserting "no `ask_send` was sent" passed by construction: the
 * recorder never saw one either way.
 */
export function __recordDevCall(cmd: string, args: Record<string, unknown>): void {
  calls.push({ cmd, args });
}

/**
 * A turn the Ask dev backend finished streaming, kept as Rust keeps it (`ai::answered`), so the
 * field card's ↵ pastes it in `dev:web` as it does in the app — `paste_text` is answered here.
 */
export function __recordFinishedTurn(turnId: string): void {
  finishedTurns.add(turnId);
}

/**
 * What a `paste_clip` call **did**, which is a different question from what it was
 * handed.
 *
 * `mockCalls('paste_clip')` answers the second: it records the arguments verbatim,
 * so an assertion over it is an assertion about the *renderer*. That is worth
 * having and it is not enough — `plain: true` and `plain: false` were
 * indistinguishable here, because the arm dropped the argument, so no `web`
 * criterion about format could read anything but the argument it had just sent
 * (the vacuous shape `TKT-041` is the general case of). This records the board
 * write the way `FakePaster::calls()` records the keystroke on the Rust side.
 */
export interface MockPaste {
  readonly id: string;
  /**
   * `plain: Option<bool>` (`src-tauri/src/ipc/commands.rs:344`) has **three**
   * states on the wire and all three are kept: `true`, `false`, and `undefined`
   * for absent. `DIBS-095` criterion 4 turns on exactly that distinction for
   * `keepOpen` — *"the setting decided, not the chord"* — so collapsing absent to
   * `false` here would make the pair untestable.
   */
  readonly plain: boolean | undefined;
  /**
   * The flavours written to the board, in the clip's own order.
   *
   * `plain: true` writes only `public.utf8-plain-text`, which is
   * `commands.rs:382-392` — and the reason that filter is observable at all here.
   */
  readonly flavors: readonly ClipFlavor[];
  /** `keepOpen` as received. See the `paste_clip` arm: it is recorded, not obeyed. */
  readonly keepOpen: boolean | undefined;
  /**
   * Whether the clipboard surface was hidden.
   *
   * There is no window to hide in a browser tab, so this is *the decision*, which
   * is the honest observable `DIBS-095` `## Fixtures required` names: *"in `dev:web`
   * the panel is the page, so 'still on screen' is the absence of a `hide` call"*.
   * `behavior.keepOpenAfterPaste` decides it, exactly as `commands.rs:414-420`
   * does.
   */
  readonly surfaceHidden: boolean;
}

let pastes: MockPaste[] = [];

/** Every `paste_clip` this backend has performed, oldest first. */
export function mockPastes(): readonly MockPaste[] {
  return pastes;
}

function freshClips(): Clip[] {
  // Deep-cloned so mutations from one test/dev-session never leak into the
  // imported fixture module itself.
  return structuredClone(fixtures) as unknown as Clip[];
}

let clips: Clip[] = freshClips();

/**
 * The shipped defaults, read off the generated schema rather than written out.
 *
 * This used to be twelve hand-written literals, which is the second source of truth
 * §1.7 exists to forbid — and it was already wrong by omission rather than by value:
 * `ai.defaultProvider` and `ai.defaultModel` are schema entries with defaults, and
 * their absence here meant `ask_send` in the harness could not resolve a provider at
 * all. Derived from `schemaFixture`, every one of the 56 keys is present with exactly
 * the value `Settings::effective()` would report, which is what the real
 * `get_settings` returns.
 */
const DEFAULT_SETTINGS: Record<string, unknown> = Object.fromEntries(
  schemaFixture.map((def) => [def.key, def.default as unknown]),
);

let settings: Record<string, unknown> = { ...DEFAULT_SETTINGS };

/**
 * The apps the user keeps out of sync (`sync.excludeApps`), as the verbs that make a synced item of
 * a clip read them — and every password manager, whose clips Rust keeps from those verbs whatever
 * the list says (`stickies::from_clip::kept_here`, 0.5.0). A fake must not accept what production
 * refuses (AGENTS.md §1.5).
 */
function excludedApps(): string[] {
  const apps = settings['sync.excludeApps'];
  const listed = Array.isArray(apps) ? apps.filter((app): app is string => typeof app === 'string') : [];
  return [...listed, ...passwordManagerIds()];
}

/** The updater's state in the harness — see the `update_status` arm. */
function freshUpdateStatus(): UpdateStatus {
  return {
    // `?demo=1` names the release, as `app_info` does below; otherwise a version no build has.
    currentVersion: DEMO ? DEMO_VERSION : '0.1.0-dev',
    automatic: true,
    checking: false,
    lastCheck: null,
    available: null,
    install: { state: 'idle' },
    installed: null,
    installBlocker: 'notABundle',
    dismissed: false,
  };
}
let mockUpdateStatus: UpdateStatus = freshUpdateStatus();

/**
 * Ask AI's switch, read the way `ai::enabled` reads it: only a stored `true` is on, and the
 * schema default is off. Every arm below that Rust refuses while it is off refuses here too —
 * a harness that streamed answers to a fresh install would screenshot a product that does
 * not exist. Turn it on from Settings → Ask in `npm run dev:web`, as a user would.
 */
function aiOn(): boolean {
  return settings['ai.enabled'] === true;
}

/**
 * `ai::keep_history`'s switch: a turn is kept unless `ai.keepConversationHistory` is off (the schema
 * ships it on); Ask itself is on wherever a turn is sent. Exported for `dev:web`'s Ask backend, which
 * keeps its own threads (the bug hunt: both doubles kept every turn with the switch off, the way
 * STATUS.md #16's bug hid).
 */
export function mockKeepsAskHistory(): boolean {
  return settings['ai.keepConversationHistory'] !== false;
}

/** `stickies::commands::refuse_unless_on`: every command that makes a sticky, refused while Stickies are off. */
function refuseUnlessStickiesOn(): void {
  if (settings['stickies.enabled'] === false) {
    throw new Error('Stickies are off — Settings › General › Keep notes on screen as stickies turns them on.');
  }
}

/** `ai::is_ai_verb` — the `ai` namespace. */
function isAiVerb(id: string): boolean {
  return id.split('.')[0] === 'ai' && id.includes('.');
}

/** `AiError::Disabled`'s message, verbatim, so the harness shows what the app shows. */
const AI_OFF = 'Ask AI is turned off (ai.enabled). Turn it on in Settings → Ask.';

/** `shell::enabled`: only a stored `true` is on, as for Ask. */
function shellOn(): boolean {
  return settings['shell.enabled'] === true;
}

/** `ipc::commands::withhold_verbs`: the `ai.*` verbs with Ask AI off, the `shell.*` ones with the shell off. */
function withholdVerbs(actions: MockRankedAction[]): MockRankedAction[] {
  return actions.filter(
    (action) => (aiOn() || !isAiVerb(action.id)) && (shellOn() || action.id.split('.')[0] !== 'shell'),
  );
}

/**
 * Whether paste-back is available. Real on the desktop, forced on here so the
 * degraded-mode banner does not dominate every harness screenshot.
 */
let accessibilityGranted = true;

/** Dev/test only: exercise the degraded copy-only path. */
export function __setAccessibilityGranted(granted: boolean): void {
  accessibilityGranted = granted;
}

/**
 * The layout that has no `v` on any key, when there is one. `null` is an ordinary
 * keyboard.
 *
 * The second reason paste-back can fail and the only one no permission fixes:
 * `com.apple.keylayout.Turkmen` ships with macOS and the Turkmen alphabet has no `v`.
 * Off here for the same reason the grant is on — the ordinary machine is what the
 * harness should look like.
 */
let layoutWithoutV: string | null = null;

/** Dev/test only: exercise the layout-has-no-`v` refusal. Pass `null` to restore. */
export function __setLayoutWithoutV(layout: string | null): void {
  layoutWithoutV = layout;
}

/** Whether the app in front changed after the mock wrote the clipboard but before ⌘V. */
let pasteTargetChanged = false;

/** Dev/test only: exercise the same post-copy destination refusal as production. */
export function __setPasteTargetChanged(changed: boolean): void {
  pasteTargetChanged = changed;
}

/**
 * The macOS version this harness answers as, and with it whether the pasteboard
 * read is gated.
 *
 * **One value, because Rust derives both from one probe.**
 * `permissions::pasteboard_access_is_gated` is exactly
 * `major > 15 || (major == 15 && minor >= 4)` over
 * `permissions::os_version` (`src-tauri/src/platform/macos/permissions.rs:85-88`),
 * and `permissions_state` reads the pair together
 * (`src-tauri/src/ipc/commands.rs:551-557`). So the gate is not separately
 * settable here either: this file used to answer
 * `{ pasteboardGated: false, osVersion: '26.6' }`, which is a shape **no Mac can
 * produce** — 26.6 is past 15.4, so the real binary on this machine answers
 * `true`. A double answering an impossible pair is the divergence class
 * `40-validation/fixture-contract.md` §3 is about, and it made `DIBS-407`
 * criterion 1 (the gate present) unreachable in `dev:web` while criterion 3 (the
 * gate absent, i.e. an older OS) was reachable only by the hard-coded value.
 */
let osVersion = '26.6';

/** macOS 15.4 introduced the prompt; `permissions.rs:86-87` is this predicate in Rust. */
function pasteboardIsGated(version: string): boolean {
  const [major = 0, minor = 0] = version.split('.').map((part) => Number.parseInt(part, 10) || 0);
  return major > 15 || (major === 15 && minor >= 4);
}

/**
 * Dev/test only: answer `permissions_state` as a different macOS.
 *
 * `'26.6'` — the default and this machine — gates the pasteboard; `'15.3'` is the
 * OS on which the Paste row does not exist at all, which is the only honest way to
 * reach `pasteboardGated: false`.
 */
export function __setOsVersion(version: string): void {
  osVersion = version;
}

/** Dev/test only: restore the mock to its fixture-fresh state. */
export function __resetMock(): void {
  resetMockSync();
  clips = freshClips();
  held = [];
  heldBatch = 0;
  settings = { ...DEFAULT_SETTINGS };
  accessibilityGranted = true;
  layoutWithoutV = null;
  pasteTargetChanged = false;
  osVersion = '26.6';
  calls = [];
  pastes = [];
  // `freshNotes()`, not `[]`: "fixture-fresh" for notes means the declared rows in
  // the declared order, and emptying the list here would silently undo every notes
  // scenario's Background (fixture-contract.md §6.1-6.4).
  notes = freshNotes();
  resetMockStickies();
  apps = freshApps();
  conversations = freshConversations();
  latches = freshLatches();
  stack = { items: [], next: 0 };
  keysHeld = new Set(PROVIDERS.filter((provider) => provider.keyStored).map((p) => p.id));
  // Timers outlive the test that started them otherwise, and a delta arriving in
  // the next test is the kind of cross-talk that makes a suite flaky rather than
  // failing.
  for (const handle of streaming.values()) clearTimeout(handle);
  streaming.clear();
  secretPreviews.clear();
  sequence = 0;
  mockUpdateStatus = freshUpdateStatus();
  onDeviceState = 'appleIntelligenceOff';
  askSwitchedOffByUser = false;
  providerEverChosen = false;
  onDeviceNotice = null;
  mockSelection = null;
  mockSelectionSecure = false;
  __resetMockShell();
  __resetMockFiles();
  resetMockShortcuts();
  resetMockAgenda();
  resetMockBoards();
  resetMockSettingsPanes();
  resetMockSnippets();
  resetMockTransfer();
}

function sortClips(list: Clip[]): Clip[] {
  // Pinned first, then most-recently-first-copied — the shipped default sort
  // (spec §7.4). Fixtures ship pre-sorted; this keeps it true after a mutation.
  return [...list].sort(
    (a, b) => Number(b.pinned) - Number(a.pinned) || Date.parse(b.firstCopiedAt) - Date.parse(a.firstCopiedAt),
  );
}

function sortForRequest(list: Clip[], sort: MockClipSort): Clip[] {
  const value = (clip: Clip): number =>
    sort === 'numberOfCopies'
      ? clip.copyCount
      : Date.parse(sort === 'lastCopiedAt' ? clip.lastCopiedAt : clip.firstCopiedAt);
  return [...list].sort((a, b) => Number(b.pinned) - Number(a.pinned) || value(b) - value(a));
}

/**
 * The four modes `list_clips` accepts, mirroring `store::search::MODES`.
 *
 * Written out here rather than imported from `src/surfaces/clipboard/search.ts` on purpose:
 * this is the harness's copy of what *Rust* accepts, so borrowing the renderer's list would
 * make it impossible for this to refuse a mode the renderer had invented — which is the
 * disagreement a double exists to surface (AGENTS.md §1.5's corollary).
 */
const SEARCH_MODES = ['exact', 'fuzzy', 'regex', 'mixed'] as const;

type MockSearchMode = (typeof SEARCH_MODES)[number];

const CLIP_SORTS = ['lastCopiedAt', 'firstCopiedAt', 'numberOfCopies'] as const;
type MockClipSort = (typeof CLIP_SORTS)[number];

function requireClipSort(value: unknown): MockClipSort {
  if (typeof value !== 'string' || !(CLIP_SORTS as readonly string[]).includes(value)) {
    throw new Error(`mock IPC: list_clips — unknown or missing sort '${String(value)}'; expected one of ${CLIP_SORTS.join(', ')}`);
  }
  return value as MockClipSort;
}

/**
 * The mode a `list_clips` request names.
 *
 * **Required**, exactly as in Rust: the command declares `mode: String` with no default and
 * no `Option`, so a caller that omits it does not get `fuzzy` — it gets a command Tauri
 * cannot deserialize. Guessing here would let the harness make a caller look correct that the
 * real binary rejects outright, and an unknown value is refused by name for the same reason
 * `store::search::SearchMode::parse` refuses it: results from a mode nobody asked for are
 * worse than an error, because they look like an answer.
 */
function requireSearchMode(value: unknown): MockSearchMode {
  if (typeof value !== 'string') {
    throw new Error(
      'mock IPC: list_clips — `mode` is required (src/ipc/mock.ts); a search has to say how ' +
        'to read its query',
    );
  }
  const known = SEARCH_MODES.find((mode) => mode === value);
  if (!known) {
    throw new Error(
      `mock IPC: list_clips — unknown search mode '${value}' (src/ipc/mock.ts); expected one ` +
        `of ${SEARCH_MODES.join(', ')}`,
    );
  }
  return known;
}

/**
 * One clip's searchable text: **its name, then its content**.
 *
 * `store::search::indexed_body`, mirrored — and it is the first of the three
 * divergences decision D4 names. This file used to match `previewText` alone, so a
 * clip findable only by the name the user gave it (`search.rs:716-740`: "for a named
 * credential it is very often the *only* string they could type, because the content
 * is a random token") was findable in vitest, where
 * `src/surfaces/clipboard/testing.ts` did match the label, and **not** in the
 * harness. Naming a clip worked everywhere except the one place a UI stream could
 * look at it.
 *
 * One string with a newline between the two halves rather than two separate matches,
 * because that is what Rust indexes and the newline is load-bearing: a single-line
 * search box cannot produce one and `RegExp`'s `.` does not cross one, so `exact` and
 * `regex` cannot match a phrase that is half name and half content. `fuzzy` can,
 * because a subsequence crosses anything — the same asymmetry Rust has.
 *
 * A **hidden** clip contributes its name and nothing else, mirroring
 * `clips::may_index_contents`: a secret is absent from the search index (§1.4), and a
 * double that went on matching its contents would let a test prove a leak was fine.
 */
function indexedBody(clip: Clip): string {
  const meta = (clip.meta ?? {}) as Record<string, unknown>;
  const label = typeof meta.label === 'string' ? meta.label.trim() : '';
  // `pin_alias` joins the name only when it is longer than one character, because a
  // single character is the ⌥<letter> accelerator and indexing "f" would make one
  // clip match a third of everything anyone types (`clips::search_label`).
  const alias = typeof clip.pinAlias === 'string' ? clip.pinAlias.trim() : '';
  const name = label !== '' ? label : alias.length > 1 ? alias : '';
  const text = meta.secret === true ? '' : clip.previewText;

  if (name === '') return text;
  return text === '' ? name : `${name}\n${text}`;
}

/**
 * The history, filtered the way `store::search` filters it in `mode`.
 *
 * A deliberately small mirror of the real thing — exact is a substring, fuzzy is a
 * subsequence, regex is a `RegExp`, mixed is either — and it honours the mode the *request*
 * names rather than looking `clipboard.searchMode` up in `settings`. That distinction is the
 * point of the argument existing: the panel writes the setting optimistically, so a harness
 * that read the setting itself would answer a just-switched mode with the old one and the
 * `dev:web` harness would show the stale results the app no longer does.
 */
/**
 * `semantic_search` without the Mac's sentence model, which is what Rust answers on a platform
 * with none: the index's words and nothing by meaning. Here that is the half of
 * `recall::hybrid::word_hits` a phrase search misses — clips holding every word of three letters
 * or more, in any order — which is what the "by meaning" group would show. Hidden clips never.
 */
function semanticSearch(query: string, limit: number): { matches: unknown[]; filters: string[] } {
  const words = query
    .toLowerCase()
    .split(/\s+/)
    .map((w) => w.replace(/^[^\p{L}\p{N}]+|[^\p{L}\p{N}]+$/gu, ''))
    .filter((w) => w.length >= 3);
  if (words.length === 0) return { matches: [], filters: [] };
  const matches = clips
    .filter((c) => !isHidden(c))
    .filter((c) => {
      const text = c.previewText.toLowerCase();
      return words.every((w) => text.includes(w));
    })
    .slice(0, Math.max(0, limit))
    .map((clip, rank) => ({ clip, score: 1 / (61 + rank), why: ['words'] }));
  return { matches, filters: [] };
}

function listClips(query: string, mode: MockSearchMode, sort: MockClipSort, limit: number): Clip[] {
  // Trimmed once, and every matcher below is built from the *trimmed* string —
  // `store::search::search` trims before it builds `Matcher`, so a pattern compiled
  // from the raw query was a third small lie: a trailing space in `regex` mode
  // matched here and not in the app.
  const trimmed = query.trim();
  if (trimmed === '') return sortForRequest(clips, sort).slice(0, Math.max(0, limit));

  const needle = trimmed.toLowerCase();
  // Whitespace is dropped for the subsequence, and **only** for the subsequence —
  // the second divergence D4 names. `Matcher::subsequence` filters it out and
  // `Matcher::substring` does not, so `ret fn` finds `retry function` in Rust
  // (`search.rs:203-204`, the doc comment's own example) and matched nothing in
  // either double. Dropping it for `exact` as well would go the other way and make
  // the double *more* permissive than production, which is the direction §1.5's
  // corollary forbids.
  const loose = [...needle].filter((ch) => !/\s/.test(ch)).join('');

  const substring = (haystack: string) => haystack.toLowerCase().includes(needle);
  const subsequence = (haystack: string) => {
    const lower = haystack.toLowerCase();
    let at = 0;
    for (const ch of loose) {
      at = lower.indexOf(ch, at);
      if (at === -1) return false;
      at += 1;
    }
    return true;
  };
  // A malformed pattern matches nothing here, where the real backend reports it as an error
  // the panel renders. The harness has no way to show that, and crashing the whole list on a
  // half-typed `(` would be worse than an empty one.
  let pattern: RegExp | null = null;
  if (mode === 'regex') {
    try {
      pattern = new RegExp(trimmed, 'i');
    } catch {
      pattern = null;
    }
  }

  const matches = (haystack: string): boolean => {
    switch (mode) {
      case 'exact':
        return substring(haystack);
      case 'fuzzy':
        return subsequence(haystack);
      case 'regex':
        return pattern !== null && pattern.test(haystack);
      case 'mixed':
        return substring(haystack) || subsequence(haystack);
    }
  };

  return sortForRequest(clips.filter((c) => matches(indexedBody(c))), sort).slice(0, Math.max(0, limit));
}

function requireClip(id: string, cmd: string): Clip {
  const clip = clips.find((c) => c.id === id);
  if (!clip) throw new Error(`mock IPC: ${cmd} — no clip with id '${id}'`);
  return clip;
}

/**
 * An `Option<bool>` argument, with absent kept apart from `false`.
 *
 * serde gives `Option<bool>` three inhabitants and refuses a fourth: missing and
 * `null` are `None`, a boolean is `Some`, and anything else is a deserialization
 * error before the command body runs. A double that coerced — `Boolean(args.plain)`
 * or `args.plain === true` — would accept a caller the binary rejects *and* lose
 * the distinction `DIBS-095` criterion 4 is about.
 */
function optionalBool(value: unknown, cmd: string, field: string): boolean | undefined {
  if (value === undefined || value === null) return undefined;
  if (typeof value !== 'boolean') {
    throw new Error(`mock IPC: ${cmd} — ${field} must be a boolean or absent`);
  }
  return value;
}

/** The plain-text UTI, spelled once. `commands.rs:387` is the same string in Rust. */
const PLAIN_TEXT_UTI = 'public.utf8-plain-text';

/**
 * Write a clip to the board, mirroring `paste_clip` (`commands.rs:341-424`).
 *
 * There is no real caret to paste into in a browser tab, so the keystroke is
 * logged — but **which bytes reached the board is not a keystroke**, and this arm
 * used to drop that too: it took `id` alone, so `plain: true` and `plain: false`
 * did the same thing and every `web` assertion about format could only read back
 * the argument it had just sent.
 *
 * The three refusals are Rust's, in Rust's order: an unknown id (`requireClip`),
 * a clip with nothing readable (`:377-379`), and a `plain` paste of a clip with no
 * plain-text flavour (`:394-396`). The last one is the reason the filter is not
 * silent — a clip that is only `public.html` cannot be pasted as plain text, and a
 * double that wrote nothing and returned success would make that a green test.
 */
function pasteClip(args: Record<string, unknown>): void {
  const id = String(args.id);
  const clip = requireClip(id, 'paste_clip');
  const plain = optionalBool(args.plain, 'paste_clip', 'plain');

  // `keepOpen`, not `keep_open`. Rust will declare `keep_open` and Tauri presents
  // it to JavaScript camelCased — the same boundary the `clipId` comment below the
  // dispatch switch documents — so a renderer sending the snake_case spelling is a
  // renderer whose keep-open is silently dropped by serde and whose panel closes
  // against the built binary while passing here. Refused rather than tolerated.
  if ('keep_open' in args) {
    throw new Error(
      "mock IPC: paste_clip — the wire field is `keepOpen`; Rust's `keep_open` is camelCased by Tauri",
    );
  }
  const keepOpen = optionalBool(args.keepOpen, 'paste_clip', 'keepOpen');

  if (clip.flavors.length === 0) {
    throw new Error(`mock IPC: paste_clip — clip ${id} has no readable content`);
  }
  const written =
    plain === true ? clip.flavors.filter((flavor) => flavor.uti === PLAIN_TEXT_UTI) : clip.flavors;
  if (written.length === 0) {
    throw new Error('mock IPC: paste_clip — clip has no plain-text representation');
  }

  // **`keepOpen` is recorded and not obeyed, and that is deliberate.** The wire
  // argument does not exist yet: `paste_clip` declares two arguments today and
  // `DIBS-095` criterion 8 says so in as many words — *"there are exactly 3 after
  // this lands — `id`, `plain`, `keep_open` — and 2 today"*. Until it lands
  // (T-03.4), serde drops the field and the real binary hides the panel whatever
  // the caller sent, so a double that let the argument win would turn `DIBS-095`
  // criteria 3 and 5 green over a binary that closes the window — a double more
  // permissive than production, which is the one direction
  // `40-validation/fixture-contract.md` §3 forbids. The setting decides here
  // because the setting is what decides there (`commands.rs:414-420`). When the
  // argument lands, this line becomes `keepOpen ?? <the setting>`.
  //
  // **And the keystroke is refused where Rust refuses it.** The board is written first
  // and `state.paster.paste()`'s error is propagated with `?`, so with paste-back on
  // (`unwrap_or(true)`) and the grant missing the real command rejects *after* the copy
  // and *before* the hide. This used to resolve whatever `__setAccessibilityGranted` said,
  // so the degraded copy-only path that switch exists to exercise ran the surface's
  // `.then` branch, which production takes only with the setting off (roadmap step 14
  // (b), `AGENTS.md` §1.5).
  const refusal = settings['behavior.pasteAutomatically'] === false ? null : pasteRefusal();
  const surfaceHidden = refusal === null && settings['behavior.keepOpenAfterPaste'] !== true;

  pastes.push({
    id,
    plain,
    keepOpen,
    flavors: written.map((flavor) => ({ ...flavor })),
    surfaceHidden,
  });
  console.info(
    `[mock ipc] paste_clip -> "${clip.previewText.slice(0, 80).replace(/\s+/g, ' ')}" ` +
      `(${written.length} flavour${written.length === 1 ? '' : 's'}${plain === true ? ', plain' : ''})` +
      (refusal === null ? '' : ` — copied; ⌘V refused: ${refusal}`),
  );
  // No `mock IPC:` prefix, unlike the refusals above. Those are this harness's own words;
  // this one is Rust's `Display`, and `refusedPasteBack` matches on it.
  if (refusal !== null) throw new Error(refusal);
}

/**
 * Why `Paster::paste` would refuse in this harness, as the sentence Rust sends —
 * `PlatformError`'s `Display` in `platform/mod.rs`, verbatim. The grant first and the
 * layout second, the order `MacPaster::post_command_v` checks them in. Secure keyboard
 * entry refuses nothing since 2026-10-26, so it has no switch here.
 */
function pasteRefusal(): string | null {
  if (!accessibilityGranted) return 'accessibility permission not granted';
  if (layoutWithoutV !== null) {
    return (
      `no key on the ${layoutWithoutV} keyboard layout types "v", so Dibs cannot press ` +
      "⌘V for you — the clip is on the clipboard; paste it from the app's Edit menu"
    );
  }
  if (pasteTargetChanged) {
    return 'Copied, not pasted — the application in front changed. Return to the application you meant to paste into, then press ⌘V.';
  }
  return null;
}

/**
 * Dev/test only: give one fixture clip a flavour list it does not ship with.
 *
 * **Why a door rather than a fixture.** `plain: true` is only observable against a
 * clip that has something to lose, and not one of the 999 has: every clip in
 * `src/fixtures/clips.json` carries exactly one `public.utf8-plain-text` flavour
 * (`scripts/generate-fixtures.mjs:220`), so 999 clips answer 999 identical flavour
 * lists. `DIBS-094` `## Fixtures required` flags the gap and leaves it open —
 * *"whether any single clip carries both a rich and a plain flavour is not
 * stated"*; it does not, and a `clips.json` change is the expensive kind
 * (`40-validation/fixture-contract.md` §5.4: the PRNG is consumed in order, so
 * inserting shifts every random-tail clip and the id arithmetic `latches.json`
 * depends on).
 *
 * So this is the narrow dev-only export §3.1 names as the sanctioned route,
 * beside `__setLayoutWithoutV` and `__seedNotes`: it reaches a state a browser tab
 * cannot otherwise reach and it invents no data of its own. A multi-flavour clip
 * is production-legal — a list is what `ClipFlavor` is for, *"what makes RTF and
 * HTML round-trip into Pages and Word with formatting intact"*.
 */
export function __setClipFlavors(id: string, flavors: readonly ClipFlavor[]): void {
  const clip = requireClip(id, '__setClipFlavors');
  clip.flavors = flavors.map((flavor) => ({ ...flavor }));
}

/**
 * Rust's `refuse_handed_clips` for a question's messages: the refusal of a clip "Ask AI about this"
 * handed over that is hidden, or one Ask never reads, or `null`. Shared by this mock's `ask_send` and
 * `dev:web`'s (`surfaces/ask/devBackend.ts`), so neither sends what the app will not (AGENTS.md §1.5).
 */
export function handedClipRefusal(messages: unknown): string | null {
  const list = Array.isArray(messages) ? (messages as { role?: unknown; content?: unknown }[]) : [];
  const last = [...list].reverse().find((m) => m.role === 'user');
  const content = typeof last?.content === 'string' ? last.content : '';
  // And its @-chips' clips, each read when it was attached and perhaps hidden since (the bug hunt).
  for (const id of [...handedClipIds(content), ...attachedClipIds(content)]) {
    const handed = clips.find((candidate) => candidate.id === id);
    if (handed === undefined) continue;
    if (isHidden(handed)) return 'Hidden clips are never sent to an AI provider.';
    if (uncertainInMock(handed)) return UNCERTAIN_TO_AI;
  }
  return null;
}

/**
 * `ShellClips::kept_from_ai`: a clip piped into a command that is hidden, one Ask never reads, or
 * gone — what it is piped into is then never asked about (`mockShell`'s `shell_ask_context`).
 */
function clipKeptFromAi(clipId: string): boolean {
  const clip = clips.find((candidate) => candidate.id === clipId);
  return clip === undefined || isHidden(clip) || uncertainInMock(clip);
}

/** A clip's `meta` — a mark the fixture has none of (`markedConcealed`). */
export function __setClipMeta(id: string, meta: Record<string, unknown>): void {
  requireClip(id, '__setClipMeta').meta = { ...meta };
}

/** The app a clip was copied from — a password manager's, say, which the fixture has none of. */
export function __setClipSource(id: string, source: Clip['source']): void {
  requireClip(id, '__setClipSource').source = { ...source };
}

/**
 * The delete window, mirroring `store::trash` (`DIBS-M55`).
 *
 * A deleted clip is held with the batch it left in, and `undo_delete` puts back the newest
 * batch whole — one ⌥⌫ or one Clear is one batch, exactly as one stamp is in Rust. A hidden
 * clip is never held, because in Rust it is erased at once; a harness that let ⌘Z bring one
 * back would show the one undo the product refuses to offer.
 *
 * No purge: a browser tab does not stay open for the days a window lasts, and inventing a
 * clock here would be data the backend does not have.
 */
interface HeldClip {
  readonly clip: Clip;
  readonly batch: number;
  /** When it was deleted, as Rust's batch stamp says it — for "an earlier delete (2d ago)". */
  readonly at: string;
}

let held: HeldClip[] = [];
let heldBatch = 0;

function isHidden(clip: Clip): boolean {
  return (clip.meta as { secret?: unknown } | null)?.secret === true;
}

/** `clipboard.keepDeletedForDays`, clamped as `store::trash::keep_days` clamps it. */
function keepDeletedForDays(): number {
  const n = Math.trunc(Number(settings['clipboard.keepDeletedForDays']));
  return Number.isFinite(n) ? Math.min(Math.max(n, 1), 3650) : 1;
}

function discard(ids: readonly string[]): DeleteOutcome {
  heldBatch += 1;
  let removed = 0;
  let recoverable = 0;
  for (const id of ids) {
    const index = clips.findIndex((c) => c.id === id);
    if (index === -1) continue;
    const [clip] = clips.splice(index, 1);
    removed += 1;
    if (clip && !isHidden(clip)) {
      held.push({ clip, batch: heldBatch, at: new Date().toISOString() });
      recoverable += 1;
    }
  }
  return { removed, recoverable, keepDays: keepDeletedForDays() };
}

function deleteClip(id: string, hiddenConfirmed: boolean): DeleteOutcome {
  const clip = clips.find((candidate) => candidate.id === id);
  if (!clip) {
    throw new Error(`mock IPC: delete_clip — no clip with id '${id}'`);
  }
  if (isHidden(clip) && !hiddenConfirmed) {
    throw new Error('hidden clip deletion requires confirmation');
  }
  return discard([id]);
}

/**
 * One ⌘Z, as `store::trash::restore_latest` does it, for the item budget only (the mock keeps
 * no byte or age accounting): the newest batch with anything that would rank among the newest
 * `clipboard.historySize` unpinned clips once put back. Pinned clips always go back. What
 * would rank below stays held, a batch with nothing that fits is passed over, and the oldest
 * live clips the restore pushes out are evicted, as `undo` evicts them.
 */
/** `store::trash::UNDO_PAGE`: a ⌘Z of more than this answers with the count alone. */
const UNDO_PAGE = 200;

function undoDelete(): UndoOutcome {
  const keepDays = keepDeletedForDays();
  if (held.length === 0)
    return { restored: [], restoredCount: 0, stillHeld: 0, keepDays, evicted: 0, earlierDeleteAt: null };
  const limit = Math.trunc(Number(settings['clipboard.historySize']));
  const newestFirst = (a: Clip, b: Clip) =>
    b.lastCopiedAt.localeCompare(a.lastCopiedAt) || b.id.localeCompare(a.id);
  const batches = [...new Set(held.map((h) => h.batch))].sort((a, b) => b - a);
  let passedOver = 0;
  for (const stamp of batches) {
    const batch = held.filter((h) => h.batch === stamp);
    const kept =
      limit > 0
        ? [...clips.filter((c) => !c.pinned), ...batch.filter((h) => !h.clip.pinned).map((h) => h.clip)]
            .sort(newestFirst)
            .slice(0, limit)
        : null;
    const back = batch.filter((h) => h.clip.pinned || kept === null || kept.includes(h.clip));
    if (back.length === 0) {
      passedOver += batch.length;
      continue;
    }
    held = held.filter((h) => !back.includes(h));
    clips.push(...back.map((h) => h.clip));
    const before = clips.length;
    if (kept !== null) clips = clips.filter((c) => c.pinned || kept.includes(c));
    return {
      restored: back.length <= UNDO_PAGE ? back.map((h) => ({ ...h.clip })) : [],
      restoredCount: back.length,
      stillHeld: passedOver + batch.length - back.length,
      keepDays,
      evicted: before - clips.length,
      earlierDeleteAt: passedOver > 0 ? (batch[0]?.at ?? null) : null,
    };
  }
  return { restored: [], restoredCount: 0, stillHeld: held.length, keepDays, evicted: 0, earlierDeleteAt: null };
}

/**
 * `store::reclaim`'s candidates: live clips storing a PNG and a TIFF that no check has ruled on —
 * screenshots stored before `capture::rebuild`.
 */
function storedTwiceClips(): Clip[] {
  return clips.filter((clip) => {
    const meta = clip.meta as { rebuiltFlavors?: unknown; rebuildRefused?: unknown };
    return (
      clip.flavors.some((f) => f.uti === 'public.png') &&
      clip.flavors.some((f) => f.uti === 'public.tiff') &&
      meta.rebuiltFlavors === undefined &&
      meta.rebuildRefused === undefined
    );
  });
}

/** `store::reclaim::stored_twice`; the harness's clips are never hidden or ruled on. */
function storedTwice(): StoredTwice {
  const found = storedTwiceClips();
  const bytes = found.reduce(
    (sum, clip) => sum + Number(clip.flavors.find((f) => f.uti === 'public.tiff')?.byteSize ?? 0),
    0,
  );
  return { clips: found.length, bytes, hidden: 0, kept: 0, keptBytes: 0 };
}

/**
 * `store::reclaim::reclaim`, taking every candidate's TIFF as its PNG's rebuild: the harness has no
 * AppKit to ask, and a refusal it invented would be a verdict the backend never gave. What the
 * clip looks like after is Rust's: the TIFF's flavour gone, `meta.rebuiltFlavors` naming its slot.
 */
function reclaimScreenshots(): Reclaimed {
  const found = storedTwiceClips();
  let bytes = 0;
  for (const clip of found) {
    const at = clip.flavors.findIndex((f) => f.uti === 'public.tiff');
    const tiff = Number(clip.flavors[at]?.byteSize ?? 0);
    bytes += tiff;
    clip.flavors = clip.flavors.filter((_, i) => i !== at);
    clip.meta = {
      ...clip.meta,
      rebuiltFlavors: [
        {
          uti: 'public.tiff',
          from: 'public.png',
          at,
          bytes: tiff,
          digest: 'harness',
          rendering: 'harness',
          dropsComment: false,
          stale: false,
        },
      ],
    };
  }
  return { clips: found.length, bytes, hidden: 0, kept: 0, skipped: 0 };
}

/** `store::trash::held`: the count, and every flavour's bytes. */
function heldItems(of: readonly HeldClip[]): DeletedItems {
  const bytes = of.reduce(
    (sum, h) => sum + h.clip.flavors.reduce((n, f) => n + Number(f.byteSize), 0),
    0,
  );
  return { count: of.length, bytes, keepDays: keepDeletedForDays(), boards: heldMockBoards(), snippets: heldMockSnippets() };
}

/**
 * Name a clip, mirroring `clips::set_label`.
 *
 * Pins as a side effect, because the store does: every eviction budget spares
 * only pinned clips, so a named clip that was not pinned would be deleted by the
 * user's next few hundred copies. A harness that let you name without pinning
 * would make that data loss invisible until the app did it for real.
 *
 * Blank clears the name and, matching the store, does not pin.
 */
function setClipLabel(id: string, label: string | null): Clip {
  const clip = requireClip(id, 'set_clip_label');
  const trimmed = label?.trim() ?? '';
  const meta = { ...((clip.meta ?? {}) as Record<string, unknown>) };

  if (trimmed === '') {
    delete meta.label;
  } else {
    meta.label = trimmed.slice(0, 60);
    clip.pinned = true;
  }

  clip.meta = meta;
  clips = sortClips(clips);
  return clip;
}

/**
 * The text a hidden clip used to draw, by id.
 *
 * `clips::set_secret` restores the preview from the clip's *flavour* when a secret is
 * revealed, and the harness has no flavour bytes — so the string is kept here instead.
 * Not a convenience: a reveal that came back empty would make "hide, look, unhide" read
 * as data loss in the harness and work in the app, and the mode's whole point is that
 * nothing is destroyed.
 */
const secretPreviews = new Map<string, string>();


/** A kept thread as both browser doubles hold one: its turns, in order. */
interface ThreadLike {
  messages: { role: string; content: string }[];
}

/** How many of `threads` cite clip `id` — `store::conversations::citing_clip`. */
export function threadsCitingClip(threads: Iterable<ThreadLike>, id: string): number {
  return [...threads].filter((thread) => thread.messages.some((message) => citesClip(message.content, id))).length;
}

/**
 * Hiding takes the clip out of every kept thread that used it, as
 * `store::conversations::redact_clip_on` does in `set_secret`'s transaction: each question citing
 * it, and every answer from the first message citing it on.
 */
export function redactClipIn(threads: Iterable<ThreadLike>, id: string): void {
  for (const thread of threads) {
    redaction(thread.messages, (text) => citesClip(text, id)).forEach((withText, at) => {
      if (withText !== null) thread.messages[at]!.content = withText;
    });
  }
}

/**
 * `store::conversations::redaction`: what hiding takes out of a thread, message by message — a
 * question citing a hidden clip becomes {@link HIDDEN_QUESTION}, every answer from the first message
 * citing one on {@link HIDDEN_ANSWER}; `null` keeps the message.
 */
function redaction(messages: readonly { role: string; content: string }[], citesHidden: (text: string) => boolean): (string | null)[] {
  // A question or an answer that cited it taints every answer after it (REREVIEW2 N8).
  let usedIt = false;
  return messages.map((message) => {
    const citesIt = citesHidden(message.content);
    const withText = message.role === 'user' ? (citesIt ? HIDDEN_QUESTION : null) : usedIt || citesIt ? HIDDEN_ANSWER : null;
    usedIt ||= citesIt;
    return withText;
  });
}

/**
 * `ipc::commands::resendable`: the thread an open panel resends from its memory, with each earlier
 * message a clip hidden since took out of the kept archive sent as the archive now says it — so a
 * follow-up sends what the same thread resumed from ⌘Y would. A clip Ask never reads counts as
 * hidden; the newest question is the user's own, and what it hands over is refused first
 * ({@link handedClipRefusal}). Shared by this mock's `ask_send` and `dev:web`'s.
 */
export function resendable<M extends { role?: unknown; content?: unknown }>(messages: readonly M[]): M[] {
  const newest = messages.map((m) => m.role).lastIndexOf('user');
  const earlier = messages.slice(0, newest < 0 ? messages.length : newest).map((m) => ({ role: String(m.role ?? ''), content: String(m.content ?? '') }));
  const taken = clips.filter((clip) => isHidden(clip) || uncertainInMock(clip));
  const withText = redaction(earlier, (text) => taken.some((clip) => citesClip(text, clip.id)));
  return messages.map((message, at) => {
    const replaced = withText[at];
    return replaced === undefined || replaced === null ? message : ({ ...message, content: replaced } as M);
  });
}

/**
 * Told of every hide. The Ask dev backend (`src/surfaces/ask/devBackend.ts`) keeps the threads
 * ⌘Y reads in `npm run dev:web`, apart from this file's, and redacts them here (REREVIEW N5).
 */
const clipHiddenListeners = new Set<(id: string) => void>();
export function onMockClipHidden(listener: (id: string) => void): () => void {
  clipHiddenListeners.add(listener);
  return () => clipHiddenListeners.delete(listener);
}

/**
 * Told of every Erase everything. The Ask dev backend (`src/surfaces/ask/devBackend.ts`) keeps the
 * threads ⌘Y reads in `npm run dev:web`, apart from this file's, and erases them here.
 */
const historyErasedListeners = new Set<() => void>();
export function onMockHistoryErased(listener: () => void): () => void {
  historyErasedListeners.add(listener);
  return () => historyErasedListeners.delete(listener);
}

// The archive's sentences and its reading of a link, from the one home the panel uses too
// (`surfaces/ask/redact.ts`), so the hide, the open panel and the doubles cannot disagree.
export { HIDDEN_ANSWER };

/**
 * Whether what a turn sent cites a clip that is hidden now — `store::conversations::keep_turn`'s
 * rule for an answer that streamed across a hide: such an answer is kept as {@link HIDDEN_ANSWER}.
 * Read with {@link citesClip}, the hide's own reading of a link, so the hide and the answer that
 * outlives it cannot disagree about which message used the clip.
 */
export function sentAHiddenClip(messages: readonly { content?: unknown }[]): boolean {
  const hidden = clips.filter(isHidden);
  return messages.some((message) => {
    const text = String(message.content ?? '');
    return hidden.some((clip) => citesClip(text, clip.id));
  });
}

/**
 * Hide a clip's contents, or show them again — `clips::set_secret`.
 *
 * Three things happen and all three matter. `meta.secret` is set; `previewText` becomes
 * the **name**, not a mask, because a stored "•••" would be searchable text that reads
 * as content in every consumer; and the clip is pinned, because a clip the user
 * deliberately hid and then lost to eviction is the same bug as a lost pin arriving
 * through a new door.
 *
 * Unmarking removes the key rather than writing `false`: one spelling for "not a
 * secret", the same rule a cleared label follows.
 */
function setClipSecret(id: string, secret: boolean): Clip {
  const clip = requireClip(id, 'set_clip_secret');
  const meta = { ...((clip.meta ?? {}) as Record<string, unknown>) };
  const label = typeof meta.label === 'string' ? meta.label : '';

  if (secret) {
    if (!secretPreviews.has(id)) secretPreviews.set(id, clip.previewText);
    redactClipIn(conversations, id);
    // And what every command it was given printed (`shell::forget_output_given`), as Rust's hide does.
    forgetMockShellOutputGiven(id);
    for (const listener of clipHiddenListeners) listener(id);
    meta.secret = true;
    clip.previewText = label;
    clip.pinned = true;
  } else {
    delete meta.secret;
    clip.previewText = secretPreviews.get(id) ?? clip.previewText;
    secretPreviews.delete(id);
  }

  clip.meta = meta;
  clips = sortClips(clips);
  return clip;
}

/**
 * Assign a clip its `⌥<letter>` shortcut — `clips::set_alias`.
 *
 * One character, and the limit is the feature rather than a validation: the alias *is*
 * the accelerator (`contracts.rs`, spec §5.1), and a sentence stored here would silently
 * cost the clip its ⌥ chord. Naming is `set_clip_label`'s job.
 */
function setClipAlias(id: string, alias: string | null): Clip {
  const clip = requireClip(id, 'set_clip_alias');
  const trimmed = alias?.trim() ?? '';
  clip.pinAlias = trimmed === '' ? null : [...trimmed][0] ?? null;
  return clip;
}

function togglePin(id: string, pinned?: boolean): Clip {
  const clip = requireClip(id, 'toggle_pin');
  // The state meant when it is sent (`clips::pin_to`), else the old flip.
  clip.pinned = pinned ?? !clip.pinned;
  if (!clip.pinned) clip.pinAlias = null;
  clips = sortClips(clips);
  return clip;
}

/** A monotonic counter for the ids this backend mints. */
let sequence = 0;

function nextId(prefix: string): string {
  sequence += 1;
  return `${prefix}-${String(sequence).padStart(4, '0')}`;
}

/**
 * Put text in history and on the clipboard — `ipc::commands::push_clip`.
 *
 * Production inserts directly, emits the row event, and then makes a suppress-only pasteboard
 * write. The browser has no pasteboard, so a successful return models that copy while this double
 * performs the observable history half and emits the same event.
 *
 * This helper performs only the observable history half. The command arm returns the separate
 * four-way copy outcome after this succeeds.
 */
function pushClip(text: string): void {
  if (text === '') throw new Error('mock IPC: push_clip — nothing to push');
  const now = new Date().toISOString();
  const clip: Clip = {
    id: nextId('pushed'),
    kind: 'text',
    hash: `hash-${nextId('push')}`,
    previewText: text,
    flavors: [
      {
        uti: 'public.utf8-plain-text',
        // `bigint` in the generated contract, a JSON number on the wire. The cast
        // keeps the fixture honest about which of the two this actually is.
        byteSize: text.length as unknown as bigint,
        inline: true,
      },
    ],
    source: { bundleId: 'com.ataiva.dibs.harness', appName: 'Dibs' },
    firstCopiedAt: now,
    lastCopiedAt: now,
    copyCount: 1,
    pinned: false,
    pinAlias: null,
    meta: {},
  };
  clips = sortClips([clip, ...clips]);
  emitMock('clip:added', clip);
}

interface MockCopyOutcome {
  readonly copied: boolean;
  readonly kept: boolean;
  readonly message: string;
}

/** The history half of a generated text result, using the rules this harness can observe. */
function generatedHistoryRefusal(text: string): 'paused' | 'rule' | null {
  if (settings['clipboard.capturePaused'] === true) return 'paused';
  const enabled = settings['clipboard.enabledPasteboardTypes'];
  if (!Array.isArray(enabled) || !enabled.includes('public.utf8-plain-text')) return 'rule';
  // There is no frontmost process in a tab. In allowlist mode that is itself a refusal, exactly as
  // `capture::filter::should_capture` treats a source with no bundle id.
  if (settings['clipboard.ignoredAppsInverted'] === true) return 'rule';
  const patterns = settings['clipboard.ignoredRegexps'];
  if (Array.isArray(patterns)) {
    for (const pattern of patterns) {
      if (typeof pattern !== 'string' || pattern.trim() === '') continue;
      try {
        if (new RegExp(pattern, 'u').test(text)) return 'rule';
      } catch {
        // Production warns about an invalid pattern and keeps evaluating the remaining rules.
      }
    }
  }
  return null;
}

/** Copy a generated result and insert it only when production's history rules allow it. */
function pushClipOutcome(text: string): MockCopyOutcome {
  const refusal = generatedHistoryRefusal(text);
  if (refusal === null) {
    pushClip(text);
    return { copied: true, kept: true, message: 'Copied and kept in your history.' };
  }
  if (refusal === 'paused') {
    return {
      copied: true,
      kept: false,
      message: 'Copied, but not kept in your history — capture is paused.',
    };
  }
  return {
    copied: true,
    kept: false,
    message: "Copied, but not kept in your history — your history's rules refused it.",
  };
}

function downloadedNewClip(text: string): unknown {
  const outcome = pushClipOutcome(text);
  return { type: 'toast', message: outcome.message, variant: 'info' };
}

// ─── QuickNotes ──────────────────────────────────────────────────────────────

/**
 * QuickNotes, in memory.
 *
 * `Note` and not `NoteSummary`: the harness stores whole notes and derives the
 * preview on the way out, exactly as `store::notes` does — a store of previews
 * could not answer `get_note`, and the editor is the half of this mode worth
 * exercising in a browser.
 *
 * Seeded from `src/fixtures/notes.json` rather than empty, because every notes
 * scenario in Tier 1 was unrunnable while this was `[]`
 * (`40-validation/fixture-contract.md` §6.1-6.4).
 *
 * Declared **below** its initialiser deliberately: `NOTES_FIXTURE` is a `const`, so
 * calling `freshNotes()` from above it would read it in its temporal dead zone and
 * throw at module evaluation — which in `dev:web` is a blank tab rather than a
 * stack trace anybody sees.
 */

/**
 * The declared notes, annotated rather than cast — so `tsc` checks the JSON against
 * the wire type and a row that stops matching `Note` is a type error here rather
 * than an `undefined` in a row.
 *
 * `notes` is the whole declared file, in **one** order: `pinned DESC, updated_at
 * DESC, id DESC`, which is what both branches of `store::notes::list` return
 * (`src-tauri/src/store/notes.rs:175` for the empty query, `:191` for the `MATCH`).
 * That one order serves every subset, because production's `ORDER BY` is a total
 * order over these rows and filtering preserves it — which is precisely why
 * `listNotes` below needs no sort of its own.
 *
 * `seeded` is the subset served on load: the four rows `[DIBS-130 #1-#3]` and `#5`
 * are written against. The two `NOTE-RANK-TIE-*` rows are the second declared set of
 * §6.5-6.6 and are reached only through `__seedNotes`, because `[DIBS-130 #4]`
 * requires the other four absent.
 */
const NOTES_FIXTURE: {
  readonly declaredIn: string;
  readonly orderedBy: string;
  readonly seeded: readonly string[];
  readonly notes: readonly Note[];
} = notesFixture;

function freshNotes(): Note[] {
  // Deep-cloned for the same reason `freshClips` is: `updateNote` mutates a row in
  // place, and a mutation that reached the imported module would leak into the next
  // test in the same page — or into the next `dev:web` navigation.
  const fresh = structuredClone(NOTES_FIXTURE.notes.filter((note) => NOTES_FIXTURE.seeded.includes(note.id)));
  // `?demo=1` (src/ipc/demo.ts): two notes' words only — ids, pins, dates and so order are the
  // fixture's. Off in every test and every BDD run, none of which load the page with `?demo`.
  if (DEMO) {
    for (const note of fresh) {
      const words = DEMO_NOTES[note.id];
      if (words !== undefined) Object.assign(note, words);
    }
  }
  return fresh;
}

let notes: Note[] = freshNotes();

/**
 * Serve a vault with no notes, for a scenario about Dibs's own notes: Notes mode lists the
 * vault's after them, and the seeded demo vault would add its seven to every count.
 */
export function __emptyVault(): void {
  emptyMockVault();
}

/**
 * Dev/test only: serve exactly the named declared notes.
 *
 * `40-validation/fixture-contract.md` §6.5-6.6, option (b). `[DIBS-130 #4]` asserts a
 * tiebreak, and a tiebreak is only observable when the rows that are *not* tied are
 * absent — so a scenario has to be able to ask for one declared set rather than all
 * six rows.
 *
 * **Order comes from the file, never from `ids`.** A caller that could choose the
 * order could hand a scenario the answer it is about to assert, which is the §4
 * failure this whole contract exists to prevent. Passing the six ids in any
 * permutation serves the same six rows in the same declared order.
 *
 * Throws on an id the file does not declare, rather than serving a shorter list: a
 * silently-smaller set is a count assertion that fails four steps later naming the
 * wrong cause.
 */
export function __seedNotes(ids: readonly string[]): void {
  const wanted = new Set(ids);
  const found = NOTES_FIXTURE.notes.filter((note) => wanted.has(note.id));
  if (found.length !== wanted.size) {
    const declared = new Set(NOTES_FIXTURE.notes.map((note) => note.id));
    const missing = [...wanted].filter((id) => !declared.has(id));
    throw new Error(
      `__seedNotes: src/fixtures/notes.json declares no note ${missing.map((id) => `"${id}"`).join(', ')} ` +
        `(it declares ${[...declared].join(', ')})`,
    );
  }
  notes = structuredClone(found);
}

function nowIso(): string {
  return new Date().toISOString();
}

function createNote(): Note {
  const note: Note = {
    id: `note-${notes.length + 1}-${Date.now()}`,
    title: '',
    body: '',
    createdAt: nowIso(),
    updatedAt: nowIso(),
    pinned: false,
    pinAlias: null,
  };
  notes = [note, ...notes];
  return note;
}

/**
 * `update_note`, as `store::notes` answers it (`Saved`): `gone` for a note deleted from under an
 * open editor, `changed` — nothing written — when `base` names an older copy than the one held,
 * unless the words are already these. Every write moves `updatedAt`, a millisecond past the last
 * when the clock has not moved, as `notes::NEXT` does.
 */
function updateNote(id: string, title: string, body: string, base?: string): unknown {
  const note = notes.find((candidate) => candidate.id === id);
  if (!note) return { outcome: 'gone' };
  if (base !== undefined && base !== note.updatedAt) {
    return note.title === title.trim() && note.body === body ? { outcome: 'written', note } : { outcome: 'changed', note: { ...note } };
  }
  note.title = title.trim();
  note.body = body;
  note.updatedAt = nextNoteStamp(note.updatedAt, nowIso());
  return { outcome: 'written', note };
}

/** `notes::NEXT`: now, or a millisecond after `previous` when now is not later. */
function nextNoteStamp(previous: string, now: string): string {
  if (now > previous) return now;
  const after = Date.parse(previous) + 1;
  return Number.isNaN(after) ? now : new Date(after).toISOString();
}

/** Mirrors `store::notes::preview_of` — one line, 200 characters. */
function notePreview(body: string): string {
  return body.replace(/[\n\r\t]/g, ' ').trim().slice(0, 200);
}

/**
 * Notes matching `query`, in the order this backend holds them, capped at `limit`.
 *
 * **It does not order them, and that is the third divergence D4 names.** This used to
 * re-sort by `pinned, updatedAt` on every read, which meant the harness rendered a
 * correctly-ordered list whatever `store::notes::list`'s `ORDER BY` actually returned
 * — so the note order being wrong today was invisible here and would have stayed
 * invisible after it was fixed. A double that re-derives the answer cannot disagree
 * with the backend, and disagreeing is the only thing it is for.
 *
 * So ordering is a *write*-time property of the list this file holds (a new note goes
 * to the front, and nothing else moves), and the read plays it back. Relevance
 * ordering is not computed either: Rust's non-empty branch is an FTS5 `MATCH` with no
 * bm25 term, and inventing one here would be a second opinion about what "best match"
 * means.
 *
 * `limit` is applied because `list_notes` applies it (default 200). Ignoring it made
 * the harness answer with everything, which is a list the real command cannot return.
 */
function listNotes(query: string, limit: number): NoteSummary[] {
  const needle = query.trim().toLowerCase();
  return notes
    .filter(
      (note) =>
        needle === '' ||
        note.title.toLowerCase().includes(needle) ||
        note.body.toLowerCase().includes(needle),
    )
    .slice(0, Math.max(0, limit))
    .map((note) => ({
      id: note.id,
      title: note.title,
      preview: notePreview(note.body),
      createdAt: note.createdAt,
      updatedAt: note.updatedAt,
      pinned: note.pinned,
      pinAlias: note.pinAlias,
    }));
}

// ─── The ⌘K catalogue, and the Launcher ──────────────────────────────────────

/**
 * `actions::ranking::RankedAction`, as the wire carries it.
 *
 * Declared here rather than imported from `src/surfaces/clipboard/launcherIpc.ts`'s
 * `LauncherRow` or `src/surfaces/actions/types.ts`'s `ActionDescriptor`, both of which
 * are a *subset*: the first has no `kind`, `needs` or `destructive`, the second has no
 * `source`. Borrowing either would let this file omit a field production always sends,
 * and a row missing `source` is precisely the bug that left Apps mode empty.
 *
 * The two fixture assignments below are plain annotated `const`s and not casts, so
 * `tsc` checks the generated JSON against this shape: a field that stopped being
 * serialised on the Rust side becomes a type error rather than a runtime `undefined`.
 */
interface MockRankedAction {
  id: string;
  title: string;
  keywords: string[];
  icon: string | null;
  /** `contracts::ActionKind` — `clip`, `query`, `app` or `global`. */
  kind: string;
  /** `contracts::Permission`, which has both unit and struct variants. */
  needs: unknown[];
  destructive: boolean;
  /** `registry` for a built-in verb, `discovered` for something on this machine. */
  source: string;
  tier: string;
  score: number;
  reason: string;
  appliesToKinds: string[];
}

const catalog: MockRankedAction[] = catalogFixture;
const appCatalog: MockRankedAction[] = appsFixture;

function freshApps(): MockRankedAction[] {
  return structuredClone(appCatalog);
}

let apps: MockRankedAction[] = freshApps();

/**
 * How many discovered rows survive one ranking pass — `ranking::MAX_DISCOVERED_ROWS`.
 *
 * Copied rather than approximated, because it is a *refusal*: a user has hundreds of
 * applications and almost any two-letter filter matches most of them, so Rust caps them
 * so that no built-in verb can be pushed out of the palette by the launcher. A harness
 * with no cap would let a list of thirty applications look reasonable in a browser and
 * arrive as twelve in the app.
 */
const MAX_DISCOVERED_ROWS = 12;

/** Whether `filter`'s characters appear in order in `haystack`. */
function fuzzyHit(filter: string, haystack: string): boolean {
  const lower = haystack.toLowerCase();
  let at = 0;
  for (const ch of filter) {
    at = lower.indexOf(ch, at);
    if (at === -1) return false;
    at += 1;
  }
  return true;
}

/**
 * Whether `filter` named this action — `MatchTier::Matched`'s rule.
 *
 * Title, keywords or id, which is what Rust searches. The id matters more than it
 * looks: `system.` and `window.` are how the machine verbs are reachable by name at
 * all, and a matcher that only looked at titles would make half of them unfindable.
 */
function namedBy(action: MockRankedAction, filter: string): boolean {
  return [action.title, action.id, ...action.keywords].some((word) => fuzzyHit(filter, word));
}

/**
 * Whether a context carrying these nouns may be *offered* this kind of action —
 * `ActionContext::supports`.
 *
 * Copied exactly, including the part that reads as an omission: `query` is supported
 * only when the typed text is non-empty, so the query verbs are absent from a panel
 * opened on nothing. A double that offered them anyway would let a test assert a row
 * the app does not draw.
 */
function supportsKind(
  kind: string,
  clip: Clip | null,
  app: MockRankedAction | null,
  query: string,
  file: MockFileNoun | null = null,
): boolean {
  switch (kind) {
    case 'clip':
      return clip !== null;
    case 'query':
      return query.trim() !== '';
    case 'app':
      return app !== null;
    case 'file':
      return file !== null;
    default:
      return true;
  }
}

/**
 * Whether a clip verb declares itself useful for this clip — the serialised stand-in
 * for `applies_to` (spec §5.2).
 *
 * Empty means "makes no claim", which must be read as "might apply" rather than
 * "applies to nothing" — `RankedAction::applies_to_kinds` says so, and reading it the
 * other way would empty the panel for every verb that applies to any text.
 */
function appliesToClip(action: MockRankedAction, clip: Clip | null): boolean {
  if (action.kind !== 'clip' || clip === null) return true;
  return action.appliesToKinds.length === 0 || action.appliesToKinds.includes(clip.kind);
}

/**
 * What `get_app_icon` answers with — and it is deliberately **not** an application icon.
 *
 * A 16×16 checkerboard. The harness has no bundles to read, so the choice is between
 * answering `null` for everything (which leaves the feature unexercisable in `dev:web`,
 * the one thing decision D4 exists to prevent) and inventing a picture. Inventing one is
 * right here *provided it cannot be mistaken for the real thing*, which is the same
 * argument `src/surfaces/clipboard/testing.ts` makes for giving `appInfo` a build number
 * no real build produces: a screenshot of this harness must never be filed as a screenshot
 * of the app.
 *
 * PNG rather than SVG on purpose. Rust produces `data:image/png;base64,…` and nothing
 * else, and a double that answered a format production never emits would let a consumer
 * that only handles PNG pass here and fail in the app.
 */
const PLACEHOLDER_APP_ICON =
  'data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAABAAAAAQCAYAAAAf8/9hAAAAKElEQVR42mPIq2j/' +
  'D8JnL90BY1L5DBQbQK5GGJ9yA0bDYDQMRsMAjAFdY/MffK0rYwAAAABJRU5ErkJggg==';

/**
 * Applications the harness answers `null` for.
 *
 * Because production can: a `.app` is not required to carry an icon AppKit will
 * rasterise, and `/Applications` on a managed Mac holds directories the user cannot
 * enter. `None` is an ordinary answer there, so one fixture application has to be able to
 * produce it — otherwise the row's fallback is a branch that only ever runs in the app,
 * which is the shape of every bug this file has already had.
 */
const APPS_WITHOUT_AN_ICON = new Set(['app.cap']);

/**
 * The bundle id each fixture application declares, as `list_installed_apps` reads it from its
 * `Info.plist` (`actions::apps::bundle_identifier`). The clips' sources (`src/fixtures/clips.json`)
 * use the same ids, so a list of them reads as the apps the history came from.
 */
const MOCK_BUNDLE_IDS: Readonly<Record<string, string>> = {
  'app.safari': 'com.apple.Safari',
  'app.visual-studio-code': 'com.microsoft.VSCode',
  'app.slack': 'com.tinyspeck.slackmacgap',
  'app.terminal': 'com.apple.Terminal',
  'app.figma': 'com.figma.Desktop',
  'app.obsidian': 'md.obsidian',
  'app.calendar': 'com.apple.iCal',
  'app.mail': 'com.apple.mail',
  'app.notes': 'com.apple.Notes',
  'app.calculator': 'com.apple.calculator',
  'app.cap': 'so.cap.desktop',
  'app.finder': 'com.apple.finder',
  'app.sublime-text': 'com.sublimetext.4',
  'app.system-settings': 'com.apple.systempreferences',
};

function requireApp(id: string, cmd: string): MockRankedAction {
  const app = apps.find((candidate) => candidate.id === id);
  // Rust's own words, and its own refusal: `action_context` resolves an application
  // **by id against the catalogue** and never from a path sent over the wire, because
  // `app.trash` moves a directory to the Trash and the set it can be pointed at has to
  // be the set the launcher found.
  if (!app) throw new Error(`mock IPC: ${cmd} — no application with id '${id}'`);
  return app;
}

/**
 * The ⌘K palette, ranked — `ipc::commands::list_actions`'s second shape.
 *
 * A small mirror, and the smallness is stated rather than hidden: Rust ranks on a fuzzy
 * score times type affinity times frecency, none of which can cross IPC, and **the
 * order of the array is the answer** on both sides. What this reproduces is the part a
 * surface can legitimately depend on — the membership rules (`supports`,
 * `appliesToKinds`, applications only once something is typed), the tier split that
 * keeps a `query` fallback below anything the user actually named, and the discovered
 * cap. Within a tier it prefers a prefix match and then keeps fixture order, which is
 * deterministic and is *not* a claim about Rust's ordering.
 */
function rankActions(
  clipId: string | null,
  appId: string | null,
  query: string,
  filter: string,
  filePath: string | null = null,
): MockRankedAction[] {
  // A file is checked as `FileNoun::from_wire` checks it, and alone: a file beside a clip or an
  // application is an error in Rust (`action_context`), not a precedence.
  if (filePath !== null && (clipId !== null || appId !== null)) {
    throw new Error('A verb acts on one thing at a time: a file, an application or a clip.');
  }
  const file = filePath === null ? null : mockFileNoun(filePath);
  // `app_id` wins and the clip is ignored, exactly as `action_context` does: it
  // returns `for_app(app)` before it ever looks at the clip.
  const app = appId === null ? null : requireApp(appId, 'list_actions');
  const clip = app !== null || clipId === null ? null : requireClip(clipId, 'list_actions');
  const needle = filter.trim().toLowerCase();

  const offered = catalog.filter(
    (action) =>
      supportsKind(action.kind, clip, app, query, file) &&
      appliesToClip(action, clip) &&
      (action.kind !== 'file' || file === null || mockFileVerbApplies(action.id, file)),
  );
  // Applications reach the palette only on the ranked path and only for a non-empty
  // filter: "show applications once something is typed" is a membership rule, and
  // `AppCatalog::candidates` answers nothing for an empty one.
  const discovered = needle === '' ? [] : apps;

  const rows = [...offered, ...discovered];
  const prefers = (action: MockRankedAction) =>
    action.title.toLowerCase().startsWith(needle) || action.id.toLowerCase().startsWith(needle);

  if (needle === '') return rows;

  const matched = rows.filter((action) => namedBy(action, needle));
  // A `query` verb survives a fuzzy miss because the typed text is its *argument*
  // rather than its name — `MatchTier::QueryFallback`, and only `kind: 'query'` can
  // be in it, so no combination of scores can lift a fallback above a real match.
  const fallback = rows.filter(
    (action) => action.kind === 'query' && !matched.includes(action),
  );

  const ordered = [
    ...matched.filter(prefers),
    ...matched.filter((action) => !prefers(action)),
    ...fallback,
  ];

  let kept = 0;
  return ordered.filter((action) => {
    if (action.source !== 'discovered') return true;
    kept += 1;
    return kept <= MAX_DISCOVERED_ROWS;
  });
}

/**
 * Applications for the hub's Apps mode — `ipc::commands::list_apps`.
 *
 * Separate from `list_actions` because the two answer different questions: the palette
 * offers nothing for an empty filter so that `→` shows six verbs rather than six
 * hundred applications, and Apps mode shows everything, because an empty ⌘3 reads as
 * broken rather than as empty.
 *
 * The fixture's order *is* the frecency order (`unfiltered_descriptors` sorts on it and
 * then on title), so this plays it back rather than re-deriving it.
 */
function listApps(filter: string, limit: number): MockRankedAction[] {
  const needle = filter.trim().toLowerCase();
  const rows = needle === '' ? apps : apps.filter((app) => namedBy(app, needle));
  return rows.slice(0, Math.max(1, limit));
}

/**
 * Run one verb — `ipc::commands::run_action`.
 *
 * Refuses everything Rust refuses, and that is most of the value here: an id neither
 * the registry nor the catalogue knows, a verb whose noun the context does not carry,
 * and a clip verb that does not apply to this clip's kind. A harness that ran anything
 * it was handed would let a panel offer a verb the app rejects.
 *
 * What it does *not* do is pretend. A launch, a `system.*` verb and a filesystem verb
 * all need a process, and there is none in a browser tab — so they answer a toast that
 * says where the work happens, rather than a `replaceClip` the harness invented. The
 * verbs a browser can genuinely compute live in `src/surfaces/actions/devBackend.ts`,
 * which is what the ⌘K overlay itself reaches in `dev:web` — and which asks this
 * function first, so these refusals are the only copy of them in the harness.
 */
function runAction(
  id: string,
  clipId: string | null,
  appId: string | null,
  query: string,
  filePath: string | null = null,
): unknown {
  const action = [...catalog, ...apps].find((candidate) => candidate.id === id);
  if (!action) throw new Error(`mock IPC: run_action — no action with id '${id}'`);

  if (filePath !== null && (clipId !== null || appId !== null)) {
    throw new Error('A verb acts on one thing at a time: a file, an application or a clip.');
  }
  const file = filePath === null ? null : mockFileNoun(filePath);
  const app = appId === null ? null : requireApp(appId, 'run_action');
  const clip = app !== null || clipId === null ? null : requireClip(clipId, 'run_action');

  if (!supportsKind(action.kind, clip, app, query, file)) {
    const noun =
      action.kind === 'clip'
        ? 'a selected clip'
        : action.kind === 'app'
          ? 'a selected application'
          : action.kind === 'file'
            ? 'a selected file'
            : 'a typed query';
    throw new Error(`mock IPC: run_action — ${action.title} needs ${noun}`);
  }
  // A file verb, on a file the page named: `files::` judges it, and refuses as Rust does.
  if (action.kind === 'file' && file !== null) return mockRunFileVerb(action.id, action.title, file, false);
  if (!appliesToClip(action, clip)) {
    throw new Error(
      `mock IPC: run_action — ${action.title} does not apply to a '${clip?.kind}' clip`,
    );
  }

  if (action.source === 'discovered') {
    console.info(`[mock ipc] run_action -> launch ${action.title}`);
    // A launch answers `close`: the user has been sent somewhere else, and leaving the
    // hub floating over the application it just started is the one outcome nobody
    // wants (`ActionResult::Close` means the window, not the overlay).
    return { type: 'close' };
  }

  return {
    type: 'toast',
    message: `${action.title} runs in Rust — there is no process, pasteboard or model in a browser tab.`,
    variant: 'info',
  };
}

// ─── Paste as structure ──────────────────────────────────────────────────────

/** `actions::structure::Format`'s wire names. */
const STRUCTURE_FORMATS = ['markdown', 'csv', 'tsv', 'json', 'jsonStrings', 'aligned'] as const;

interface MockStructurePreview {
  readonly format: string;
  readonly text: string;
  readonly truncated: boolean;
  readonly rows: number;
  readonly columns: number;
  readonly header: boolean;
  readonly source: string;
}

/**
 * "Paste table as…" — a puppet of `ipc::commands::structure_preview`, so the preview has
 * something to draw in a browser.
 *
 * Rust's readers (`src-tauri/src/actions/structure/`) tell six formats apart and are held to
 * a corpus of what must and must not be a table; this splits a preview on tabs or commas and
 * nothing else. If the two disagree, Rust is right — do not add rules here, add them there.
 * The refusals are Rust's own: an unknown format, a hidden clip, and no table.
 */
function structurePreview(clipId: string, format: string): MockStructurePreview {
  const clip = requireClip(clipId, 'structure_preview');
  if (!(STRUCTURE_FORMATS as readonly string[]).includes(format)) {
    throw new Error(`mock IPC: structure_preview — '${format}' is not a format Dibs converts tables to`);
  }
  if (clip.meta.secret === true) {
    throw new Error('mock IPC: structure_preview — This clip is hidden, so it is not converted.');
  }
  const lines = clip.previewText.split('\n').filter((line) => line.trim() !== '');
  const delimiter = lines.every((l) => l.includes('\t')) ? '\t' : lines.every((l) => l.includes(',')) ? ',' : null;
  if (delimiter === null || lines.length < 2) {
    throw new Error('mock IPC: structure_preview — No table found in this clip.');
  }
  const split = lines.map((line) => line.split(delimiter).map((cell) => cell.trim()));
  const width = Math.max(...split.map((row) => row.length));
  const grid = split.map((row) => Array.from({ length: width }, (_, i) => row[i] ?? ''));
  return {
    format,
    text: writeMockTable(grid, format),
    truncated: false,
    rows: grid.length - 1,
    columns: width,
    header: true,
    source: delimiter === '\t' ? 'tsv' : 'csv',
  };
}

function writeMockTable(grid: string[][], format: string): string {
  const quote = (cell: string, d: string) =>
    cell.includes(d) || /["\n]/.test(cell) ? `"${cell.replace(/"/g, '""')}"` : cell;
  const header = grid[0] ?? [];
  const cell = (row: string[], i: number) => row[i] ?? '';
  switch (format) {
    case 'csv':
      return grid.map((row) => row.map((c) => quote(c, ',')).join(',')).join('\n');
    case 'tsv':
      return grid.map((row) => row.map((c) => quote(c, '\t')).join('\t')).join('\n');
    case 'json':
    case 'jsonStrings': {
      const objects = grid.slice(1).map((row) => Object.fromEntries(header.map((key, i) => [key, cell(row, i)])));
      return JSON.stringify(objects, null, 2);
    }
    case 'aligned': {
      const widths = header.map((_, i) => Math.max(...grid.map((row) => cell(row, i).length)));
      return grid
        .map((row) => row.map((c, i) => c.padEnd(widths[i] ?? 0)).join('  ').trimEnd())
        .join('\n');
    }
    default: {
      const cells = grid.map((row) => row.map((c) => c.replace(/\|/g, '\\|')));
      const widths = header.map((_, i) => Math.max(3, ...cells.map((row) => cell(row, i).length)));
      const line = (row: string[]) => `| ${row.map((c, i) => c.padEnd(widths[i] ?? 0)).join(' | ')} |`;
      const rule = `| ${widths.map((w) => '-'.repeat(w)).join(' | ')} |`;
      return [line(cells[0] ?? []), rule, ...cells.slice(1).map(line)].join('\n');
    }
  }
}

// ─── Stacks ──────────────────────────────────────────────────────────────────

/**
 * The multi-clip stack — a deliberately minimal mirror of `src-tauri/src/stacks.rs`.
 *
 * That file is the specification and its tests are the proof; this is a puppet so the
 * stack bar has something to draw in a browser. If the two disagree, Rust is right —
 * do not add rules here, add them there.
 *
 * `items` is every id in mark order, drained ones included; `next` is the index `⌘⇧V`
 * will paste. The two illegal states — a `marking` with nothing in it, a `draining`
 * whose cursor has run off the end — collapse to `idle` on the way out, which is why
 * nothing below has to ask "but what if the list is empty".
 */
let stack: { items: string[]; next: number } = { items: [], next: 0 };

function stackSnapshot(): unknown {
  const { items, next } = stack;
  if (items.length === 0 || next >= items.length) return { phase: 'idle' };
  return next === 0
    ? { phase: 'marking', items: [...items] }
    : { phase: 'draining', items: [...items], next };
}

/** `⇥` — a toggle, so pressing it twice on one clip leaves the stack empty. */
function stackMark(clipId: string): unknown {
  const { items, next } = stack;
  // Only the *pending* tail is toggleable: an id that appears solely in the drained
  // head has already been pasted, so `⇥` means "queue it again" — which is how you
  // paste the same clip into two fields without re-finding it.
  const pendingAt = items.indexOf(clipId, next);
  if (pendingAt !== -1) {
    items.splice(pendingAt, 1);
    if (stack.next >= items.length) stack = { items: [], next: 0 };
    return { state: stackSnapshot(), effect: { type: 'unmarked', id: clipId } };
  }
  items.push(clipId);
  return {
    state: stackSnapshot(),
    effect: { type: 'marked', id: clipId, position: items.length - next },
  };
}

/** `⌘⇧V` — paste the next pending item and advance the cursor. */
function stackDrainNext(): unknown {
  const { items, next } = stack;
  // A paste key that invents content when no stack exists is worse than one that does
  // nothing: the user would have to guess what it just pasted.
  if (items.length === 0 || next >= items.length) {
    return { state: stackSnapshot(), effect: { type: 'nothing' } };
  }
  const id = items[next] as string;
  stack = { items, next: next + 1 };
  const remaining = items.length - stack.next;
  console.info(`[mock ipc] stack_drain_next -> ${id}, ${remaining} left`);
  return { state: stackSnapshot(), effect: { type: 'paste', id, remaining } };
}

/** `⌥⌘V` — join everything still pending and spend the stack. */
function stackJoin(separator: string): unknown {
  const ids = stack.items.slice(stack.next);
  if (ids.length === 0) return { state: stackSnapshot(), effect: { type: 'nothing' } };
  // Joining spends the whole stack: it is the "all at once" verb, and leaving the
  // marks behind would make the next `⌘⇧V` paste text the user has already pasted.
  stack = { items: [], next: 0 };
  return { state: stackSnapshot(), effect: { type: 'join', ids, separator } };
}

function stackClear(): unknown {
  const was = stack.items.length - stack.next;
  stack = { items: [], next: 0 };
  return { state: stackSnapshot(), effect: { type: 'cleared', was } };
}

// ─── Query latching ──────────────────────────────────────────────────────────

/** One row of `query_latches`, as `src/fixtures/latches.json` declares it. */
interface MockLatch {
  query: string;
  kind: string;
  targetId: string;
  choiceCount: number;
  chosenAt: string;
}

const latchFixture: MockLatch[] = latchesFixture;

function freshLatches(): MockLatch[] {
  return structuredClone(latchFixture);
}

let latches: MockLatch[] = freshLatches();

/** `store::latch::normalise` — trimmed, lowercased, capped at `MAX_QUERY_CHARS`. */
function normaliseQuery(query: string): string {
  return [...query.trim().toLowerCase()].slice(0, 64).join('');
}

/**
 * `store::latch::weight` — how much one learned choice still counts for.
 *
 * `ln(1 + count)` decayed by a fourteen-day half-life, and the arithmetic is here
 * only so the *order* comes out right; it never reaches the wire. `LatchedTarget`
 * carries an ordinal `rank` and deliberately no score, because a float a caller can
 * add to a fuzzy score is a float that can jump a match tier — which is Sol #315,
 * Cerebro #313 and Kunkun #131, all still open.
 *
 * A future timestamp is clamped to zero age rather than amplified: `0.5^negative`
 * grows without bound, so one bad clock could pin a target to the top forever.
 */
function latchWeight(choiceCount: number, ageDays: number): number {
  const age = Math.max(0, ageDays);
  return Math.log(1 + choiceCount) * Math.pow(0.5, age / 14);
}

/**
 * The learned preferences relevant to `query`, most preferred first.
 *
 * The containment rule is the whole of it: a query inherits from **every prefix of
 * itself and nothing longer**, so `cal` may read what `c`, `ca` and `cal` learned. One
 * entry per target, because `cal` may have latched an app that `c` also latched and
 * returning it twice would hand the dedupe — and therefore the order — to the caller.
 */
function latchedFor(query: string, limit: number): LatchedTarget[] {
  const asked = normaliseQuery(query);
  if (asked === '' || limit <= 0) return [];
  const keys = new Set([...asked].map((_, index) => asked.slice(0, index + 1)));
  const now = Date.now();

  const best = new Map<string, { row: MockLatch; specificity: number; weight: number }>();
  for (const row of latches) {
    if (!keys.has(row.query)) continue;
    const ageDays = (now - Date.parse(row.chosenAt)) / 86_400_000;
    const candidate = {
      row,
      specificity: [...row.query].length,
      weight: latchWeight(row.choiceCount, ageDays),
    };
    const key = `${row.kind}\u0000${row.targetId}`;
    const held = best.get(key);
    // The more specific key wins, then the heavier one: a target latched under both
    // `c` and `cal` is reported as what `cal` learned, because that is the answer to
    // the query being asked.
    if (
      held === undefined ||
      candidate.specificity > held.specificity ||
      (candidate.specificity === held.specificity && candidate.weight > held.weight)
    ) {
      best.set(key, candidate);
    }
  }

  return [...best.values()]
    .sort(
      (a, b) =>
        b.specificity - a.specificity ||
        b.weight - a.weight ||
        // The last two tiebreaks are the target itself, so an ordering never depends
        // on iteration order: a list that reorders itself when nothing changed reads
        // as a bug even when the top row is right.
        a.row.kind.localeCompare(b.row.kind) ||
        a.row.targetId.localeCompare(b.row.targetId),
    )
    .slice(0, limit)
    .map((scored, index) => ({
      rank: index + 1,
      latchedQuery: scored.row.query,
      kind: scored.row.kind as LatchTargetKind,
      targetId: scored.row.targetId,
      choiceCount: scored.row.choiceCount,
      lastChosenAt: scored.row.chosenAt,
      exact: scored.row.query === asked,
    }));
}

/**
 * Learn that `query` led to this target being chosen — `store::latch::record`.
 *
 * `false` when there was nothing to learn. An empty query is unlatchable on purpose,
 * twice over: it is the state the list opens in, where the design shows what the user
 * *kept* in recency order, and it is a prefix of every other query, so one accidental
 * ↵ on an empty field would boost that row for every search they ever run.
 */
function recordQueryChoice(query: string, kind: string, targetId: string): boolean {
  const key = normaliseQuery(query);
  if (key === '' || targetId === '') return false;
  const existing = latches.find(
    (row) => row.query === key && row.kind === kind && row.targetId === targetId,
  );
  if (existing) {
    existing.choiceCount += 1;
    existing.chosenAt = nowIso();
    return true;
  }
  latches.push({ query: key, kind, targetId, choiceCount: 1, chosenAt: nowIso() });
  return true;
}

/**
 * Forget what one query learned — `store::latch::clear`.
 *
 * Scoped to the exact normalised query and deliberately **not** to its prefixes: a
 * user who mis-selected on `cal` is complaining about `cal`, and deleting what `c` and
 * `ca` learned as well would silently destroy habits they never mentioned.
 */
function clearQueryLatches(query: string): number {
  const key = normaliseQuery(query);
  if (key === '') return 0;
  const before = latches.length;
  latches = latches.filter((row) => row.query !== key);
  return before - latches.length;
}

// ─── Ask ─────────────────────────────────────────────────────────────────────

/** One stored turn — `store::conversations::StoredMessage`. */
interface MockMessage {
  id: string;
  conversationId: string;
  role: string;
  content: string;
  createdAt: string;
  usage: { inputTokens: number; outputTokens: number } | null;
}

/** One thread with its turns — `store::conversations::Conversation` plus messages. */
interface MockConversation {
  id: string;
  title: string;
  provider: string;
  model: string;
  createdAt: string;
  updatedAt: string;
  messages: MockMessage[];
}

/** A keyword-invoked prompt — `store::conversations::SavedPrompt`. */
interface MockSavedPrompt {
  id: string;
  keyword: string;
  title: string;
  template: string;
  provider: string | null;
  model: string | null;
}

const conversationFixture: MockConversation[] = conversationsFixture.conversations;
const savedPrompts: MockSavedPrompt[] = conversationsFixture.savedPrompts;

function freshConversations(): MockConversation[] {
  const fresh = structuredClone(conversationFixture);
  // `?demo=1` (src/ipc/demo.ts): the answers' text only — ids, counts and order are the fixture's.
  if (DEMO) {
    for (const conversation of fresh) {
      const answer = DEMO_ANSWERS[conversation.title];
      const reply = conversation.messages.find((message) => message.role === 'assistant');
      if (answer !== undefined && reply !== undefined) reply.content = answer;
    }
  }
  return fresh;
}

let conversations: MockConversation[] = freshConversations();

/**
 * The six providers, and only the six.
 *
 * `ProviderId::ALL`'s ids exactly — `anthropic`, `openai`, `gemini`, `compatible`, `bedrock`, and
 * from 0.3.0 `apple`, Apple's on-device model, which answers only while `onDeviceState` says it can —
 * because the same string is the `ai.defaultProvider` variant, the Keychain account
 * name and the `provider` column of `conversations`. A fixture inventing `ollama` or
 * `google` would make the harness offer a provider that `set_ai_key` then rejects.
 *
 * `configured` and `keyStored` are different fields on purpose: `compatible` is a
 * local server that takes no key at all, so it is usable while no key is stored.
 * `gemini` ships keyless here so the inline key prompt is one ⌘M away in a browser tab
 * rather than something only a real install can show.
 */
const PROVIDERS = [
  {
    id: 'anthropic',
    name: 'Anthropic',
    requiresKey: true,
    local: false,
    keyStored: true,
    models: [
      { id: 'claude-opus-5', label: 'Opus 5', displayName: 'Opus 5', local: false },
      { id: 'claude-sonnet-5', label: 'Sonnet 5', displayName: 'Sonnet 5', local: false },
    ],
  },
  {
    id: 'openai',
    name: 'OpenAI',
    requiresKey: true,
    local: false,
    keyStored: true,
    models: [{ id: 'gpt-5', label: 'GPT-5', displayName: 'GPT-5', local: false }],
  },
  {
    id: 'gemini',
    name: 'Google Gemini',
    requiresKey: true,
    local: false,
    keyStored: false,
    models: [
      { id: 'gemini-2.5-pro', label: 'Gemini 2.5 Pro', displayName: 'Gemini 2.5 Pro', local: false },
    ],
  },
  {
    id: 'compatible',
    name: 'OpenAI-compatible',
    requiresKey: false,
    local: true,
    keyStored: false,
    models: [
      { id: 'llama3.3:70b', label: 'Llama 3.3 70B', displayName: 'Llama 3.3 70B', local: true },
    ],
  },
  {
    // Signs in with an AWS profile (`MOCK_AWS_PROFILES`) unless a key is stored, and is asked for
    // models only once chosen or keyed — `bedrockStanding` has the rules, `ai/bedrock.rs` why.
    id: 'bedrock',
    name: 'Amazon Bedrock',
    requiresKey: false,
    local: false,
    keyStored: false,
    models: [
      {
        id: 'us.anthropic.claude-sonnet-5',
        label: 'US Anthropic Claude Sonnet 5',
        displayName: 'US Anthropic Claude Sonnet 5',
        local: false,
      },
      {
        id: 'global.anthropic.claude-sonnet-4-5-20250929-v1:0',
        label: 'Global Anthropic Claude Sonnet 4.5',
        displayName: 'Global Anthropic Claude Sonnet 4.5',
        local: false,
      },
      { id: 'amazon.nova-pro-v1:0', label: 'Amazon Nova Pro', displayName: 'Amazon Nova Pro', local: false },
    ],
  },
  {
    // On this Mac, with no key: listed as Rust lists it, its one model offered only while
    // `onDeviceState` is `available` (`onDeviceStatus` below).
    id: 'apple',
    name: 'Apple on-device',
    requiresKey: false,
    local: true,
    keyStored: false,
    models: [
      { id: 'apple-on-device', label: 'Apple on-device model', displayName: 'Apple on-device model', local: true },
    ],
  },
] as const;

/**
 * The harness's stand-in for `~/.aws`: the profiles a browser tab pretends exist. One, `default`,
 * so `dev:web` shows the profile route as shipped — and naming any other shows a missing one.
 */
const MOCK_AWS_PROFILES: readonly string[] = ['default'];

/** An AWS Region code — `aws::is_region_code`'s rule, since the value becomes part of a host. */
function isRegionCode(region: string): boolean {
  return /^[a-z0-9-]{4,32}$/.test(region) && region.includes('-') && !region.startsWith('-') && !region.endsWith('-');
}

/**
 * How Bedrock stands, as `bedrock::standing` decides it: configured by a key or a profile that
 * exists, waiting for the choice while it would sign in with a profile and is not chosen, and
 * refused for a Region that is not one.
 *
 * `forSettings` is `ListedFor::Settings`: while Bedrock is not chosen, its profile is looked at
 * only for Settings › Ask. Listed for Ask, what the profile would have said is unknown — not
 * configured, no problem claimed, and waiting for the choice.
 */
function bedrockStanding(
  keyStored: boolean,
  forSettings: boolean,
): {
  configured: boolean;
  endpointObjection: string | null;
  signIn: { via: string; problem: string | null; waitsForChoice: boolean };
} {
  const profile = String(settings['ai.bedrockProfile'] ?? '').trim() || 'default';
  const typed = String(settings['ai.bedrockRegion'] ?? '').trim();
  const chosen = settings['ai.defaultProvider'] === 'bedrock';
  const unread = !chosen && !forSettings && (!keyStored || typed === '');
  const found = !unread && MOCK_AWS_PROFILES.includes(profile);
  return {
    configured: keyStored || found,
    endpointObjection:
      typed === '' || isRegionCode(typed)
        ? null
        : `ai.bedrockRegion is “${typed}”, which is not an AWS Region code such as us-east-1.`,
    signIn: {
      via: `AWS profile ${profile}`,
      problem:
        !keyStored && !found && !unread
          ? `There is no AWS profile named ${profile} in ~/.aws/config or ~/.aws/credentials. Run ` +
            `\`aws configure --profile ${profile}\` in Terminal, name another profile, or add a Bedrock API key.`
          : null,
      waitsForChoice: unread || (!keyStored && found && !chosen),
    },
  };
}

/** Which providers this browser session holds a key for. Never a value — only whether. */
let keysHeld = new Set<string>(PROVIDERS.filter((provider) => provider.keyStored).map((p) => p.id));

function requireProvider(name: string, cmd: string): (typeof PROVIDERS)[number] {
  const provider = PROVIDERS.find((candidate) => candidate.id === name);
  if (!provider) {
    // Rust's refusal and roughly Rust's words. `ProviderId::from_str_opt` answers
    // `None` rather than defaulting, because silently falling back to Anthropic when
    // settings say `openai` would send a request to a provider the user did not
    // choose, with a key they did not intend to use.
    throw new Error(
      `mock IPC: ${cmd} — '${name}' is not a provider Dibs knows; expected one of ` +
        PROVIDERS.map((candidate) => candidate.id).join(', '),
    );
  }
  return provider;
}

/**
 * The catalogue, derived the way the service derives it: a provider with no key is
 * never asked for models, so it reports none.
 *
 * `error` is per provider rather than per call, because one unreachable local server
 * must not empty the picker for the three that are working.
 */
function providerCatalogue(forSettings: boolean): unknown[] {
  return PROVIDERS.map((provider) => {
    const keyStored = keysHeld.has(provider.id);
    const bedrock = provider.id === 'bedrock' ? bedrockStanding(keyStored, forSettings) : null;
    // Apple's model: configured exactly when it can answer, and otherwise one sentence saying why.
    const apple = provider.id === 'apple' ? onDeviceStatus(false) : null;
    const appleObjection = apple === null || apple.state === 'available' ? null : `${apple.title}.`;
    const configured = apple !== null ? appleObjection === null : bedrock?.configured ?? (keyStored || !provider.requiresKey);
    const asked = configured && !bedrock?.endpointObjection && !bedrock?.signIn.waitsForChoice;
    return {
      id: provider.id,
      name: provider.name,
      configured,
      keyStored,
      requiresKey: provider.requiresKey,
      local: provider.local,
      endpointObjection: bedrock?.endpointObjection ?? appleObjection,
      signIn: bedrock?.signIn ?? null,
      models: asked ? provider.models.map((model) => ({ ...model, provider: provider.id })) : [],
      error: null,
    };
  });
}

/** The streaming turns in flight, by conversation id, so `ask_cancel` can stop them. */
const streaming = new Map<string, ReturnType<typeof setTimeout>>();
/**
 * The turn each conversation is streaming, as `ask_send` named it — echoed on every `ai:*`
 * event as `turnId`, as `TauriEventSink` does, because the panel matches on it.
 */
const streamingTurn = new Map<string, string | undefined>();
/** The turns whose answer finished streaming — what `paste_text` may paste from. */
const finishedTurns = new Set<string>();

/** One delta every 8 ms — a real stream is not one character at a time. */
const MOCK_AI_TOKEN_MS = 8;

/**
 * Send a turn and stream the answer back over `ai:delta` / `ai:done`.
 *
 * Rejects **only** on a pre-flight problem — no provider, no model, no key, nothing to
 * send — and leaves the event stream untouched when it does, exactly as `AiService::begin`
 * does: rejecting *and* emitting an `ai:error` would double-report one failure.
 *
 * Every one of those four refusals is Rust's. A harness that accepted an empty thread,
 * or a send against a provider with no key, would let the surface's send gate pass here
 * and fail in the app — which is the whole class §1.5's corollary is about.
 */
function askSend(args: Record<string, unknown>): void {
  const conversationId = String(args.conversationId ?? '');
  const turnId = typeof args.turnId === 'string' ? args.turnId : undefined;
  const requested = typeof args.provider === 'string' ? args.provider.trim() : '';
  const fromSettings = String(settings['ai.defaultProvider'] ?? '').trim();
  const providerId = requested !== '' ? requested : fromSettings;
  if (providerId === '') {
    throw new Error('mock IPC: ask_send — no provider chosen and ai.defaultProvider is empty');
  }
  const provider = requireProvider(providerId, 'ask_send');

  const model =
    (typeof args.model === 'string' && args.model.trim() !== ''
      ? args.model.trim()
      : String(settings['ai.defaultModel'] ?? '').trim()) || '';
  if (model === '') {
    throw new Error(
      'mock IPC: ask_send — no model chosen and ai.defaultModel is empty; pick one with ⌘M ' +
        'or set a default in settings',
    );
  }

  const messages = Array.isArray(args.messages) ? (args.messages as { role?: unknown; content?: unknown }[]) : [];
  if (messages.length === 0) throw new Error('mock IPC: ask_send — nothing to send');
  if (provider.requiresKey && !keysHeld.has(provider.id)) {
    throw new Error(`mock IPC: ask_send — no API key stored for ${provider.id}`);
  }
  // Apple's model answers only while it is there — Rust refuses a send to it otherwise.
  if (provider.id === 'apple' && onDeviceState !== 'available') throw new Error(`${onDeviceStatus(false).title}.`);

  const asked = [...messages].reverse().find((m) => m.role === 'user');
  const question = String(asked?.content ?? '').trim();
  const answer =
    `A considered answer to **${question.slice(0, 120) || 'your question'}**.\n\n` +
    'Tokens arrive over `ai:delta`, so the layout must not jump as they land, and a ' +
    'cancelled turn ends with `ai:done` carrying whatever partial text arrived.\n';

  const conversation =
    conversations.find((candidate) => candidate.id === conversationId) ??
    ({
      // The id is the caller's: `ask_send` returns immediately and never tells anyone
      // one, and the `ai:*` events are tagged with what was sent.
      id: conversationId,
      // Empty, as `keep_turn` creates it: a title cut from the question would outlive a hide that
      // redacted the question (REREVIEW2 N10).
      title: '',
      provider: provider.id,
      model,
      createdAt: nowIso(),
      updatedAt: nowIso(),
      messages: [],
    } satisfies MockConversation);
  // Kept only while `ai::keep_history` says so, read at the send as Rust reads it.
  const keeping = mockKeepsAskHistory();
  if (keeping && !conversations.includes(conversation)) conversations = [conversation, ...conversations];
  if (keeping) {
    conversation.messages.push({
      id: nextId('msg'),
      conversationId: conversation.id,
      role: 'user',
      content: question,
      createdAt: nowIso(),
      usage: null,
    });
  }

  const pieces = answer.match(/\s*\S+|\s+/g) ?? [];
  let at = 0;
  const tick = (): void => {
    if (at >= pieces.length) {
      streaming.delete(conversation.id);
      if (keeping) {
        conversation.messages.push({
          id: nextId('msg'),
          conversationId: conversation.id,
          role: 'assistant',
          content: sentAHiddenClip(messages) ? HIDDEN_ANSWER : answer,
          createdAt: nowIso(),
          usage: { inputTokens: question.length, outputTokens: answer.length },
        });
        conversation.updatedAt = nowIso();
      }
      // Rust keeps the finished answer under its turn before `ai:done` (`ai::answered`).
      if (typeof turnId === 'string') finishedTurns.add(turnId);
      emitMock('ai:done', { conversationId: conversation.id, turnId });
      return;
    }
    emitMock('ai:delta', { conversationId: conversation.id, turnId, delta: pieces[at] as string });
    at += 1;
    streaming.set(conversation.id, setTimeout(tick, MOCK_AI_TOKEN_MS));
  };
  streamingTurn.set(conversation.id, turnId);
  streaming.set(conversation.id, setTimeout(tick, MOCK_AI_TOKEN_MS));
}

/**
 * What an @-chip attaches — `ipc::commands::ask_attachment`: one clip, one note, or the most
 * recent clips, each with the text that will be sent. A hidden clip is refused by id, as Rust
 * refuses it, whatever the picker showed.
 */
function askAttachment(args: Record<string, unknown>): unknown[] {
  const kind = String(args.kind ?? '');
  const dto = (cite: string, label: string, text: string, detail: string | null) => ({
    cite,
    label,
    detail,
    text,
    chars: text.length,
    truncated: false,
  });
  const clipDto = (clip: Clip) =>
    dto(
      `${CLIP_LINK}${clip.id}`,
      clip.previewText.replace(/\s+/g, ' ').trim().slice(0, 60),
      clip.previewText,
      clip.source.appName ?? null,
    );
  switch (kind) {
    case 'clip': {
      const clip = clips.find((candidate) => candidate.id === String(args.id ?? ''));
      if (!clip) throw new Error('that clip is no longer in the history');
      if (isHidden(clip)) throw new Error('Hidden clips are never sent to an AI provider.');
      if (uncertainInMock(clip)) throw new Error(UNCERTAIN_TO_AI);
      return [clipDto(clip)];
    }
    case 'note': {
      const note = notes.find((candidate) => candidate.id === String(args.id ?? ''));
      if (!note) throw new Error('that note is gone');
      return [dto(`${NOTE_LINK}${note.id}`, note.title || note.body.slice(0, 60), note.body, null)];
    }
    case 'recent': {
      const count = Math.min(Math.max(Number(args.count ?? 5) || 5, 1), 20);
      return clips
        .filter((clip) => !isHidden(clip) && !uncertainInMock(clip))
        .slice()
        .sort((a, b) => b.lastCopiedAt.localeCompare(a.lastCopiedAt) || b.id.localeCompare(a.id))
        .slice(0, count)
        .map(clipDto);
    }
    case 'vault':
      return mockVaultAttachment(String(args.id ?? ''), typeof args.heading === 'string' ? args.heading : null);
    case 'file':
      return mockFileAttachment(String(args.id ?? ''), args.download === true);
    default:
      throw new Error(`'${kind}' is not something Ask can attach`);
  }
}

// ─── Apple's on-device model, the selection, the one-key verbs (0.3.0) ──────────

/**
 * Where Apple's on-device model stands in this harness — the states `ask_on_device_status` answers
 * with on a Mac, as one value. `appleIntelligenceOff` by default: it is the state that agrees with
 * the harness's other defaults (macOS 26.6, `ai.enabled` off — Rust turns Ask on by itself only
 * where the model can answer), and it is the one with a button. `__setOnDeviceState` reaches the rest.
 */
export type MockOnDeviceState = 'available' | 'appleIntelligenceOff' | 'downloading' | 'deviceNotEligible' | 'osTooOld';
let onDeviceState: MockOnDeviceState = 'appleIntelligenceOff';
/** Rust's own memory of the user switching Ask off, which stops it turning Ask on again by itself. */
let askSwitchedOffByUser = false;
/** Whether a provider was ever chosen (`ai.defaultProvider` written) — Rust chooses Apple only if not. */
let providerEverChosen = false;
/** "Ask is on now…", handed to the first `takeNotice: true` read and then gone, as Rust's is. */
let onDeviceNotice: string | null = null;

/** `ask_on_device_status`'s words, as stream A's Rust writes them (the contract's default copy). */
const ON_DEVICE_NOTICE =
  "Ask is on now, answered on this Mac by Apple's on-device model. Nothing you ask leaves this Mac. Settings › Ask turns it off.";

/** What `ask_on_device_status` answers now. */
function onDeviceStatus(takeNotice: boolean): OnDeviceStatus {
  const askOn = aiOn();
  const appleChosen = settings['ai.defaultProvider'] === 'apple';
  const notice = takeNotice ? onDeviceNotice : null;
  if (takeNotice) onDeviceNotice = null;
  const base = { askOn, appleChosen, canOpenSettings: false, notice };
  switch (onDeviceState) {
    case 'available':
      // The contract's copy is for Ask on with Apple chosen; the other two are this double's
      // own words for states Rust words itself, so a screen never draws a stale headline.
      if (askOn && appleChosen) {
        return {
          ...base,
          state: 'available',
          reason: null,
          title: 'Ask is on, answered on this Mac',
          detail: "Apple's on-device model answers your questions. Nothing you ask leaves this Mac.",
        };
      }
      // `on_device::status`'s words, as Rust writes them (the bug hunt: this double had its own, and
      // promised nothing would leave the Mac with a hosted provider chosen).
      if (askOn) {
        return {
          ...base,
          state: 'available',
          reason: null,
          title: "Apple's on-device model is ready",
          detail: 'Ask is using another provider. Choose Apple on-device in Settings › Ask to keep questions on this Mac.',
        };
      }
      return {
        ...base,
        state: 'available',
        reason: null,
        title: 'Ask is off',
        detail: appleChosen
          ? "Apple's on-device model is ready on this Mac. Turn Ask on in Settings › Ask — nothing you ask would leave this Mac."
          : "Apple's on-device model is ready on this Mac. Turn Ask on in Settings › Ask with Apple on-device as its provider, and nothing you ask leaves this Mac.",
      };
    case 'appleIntelligenceOff':
      return {
        ...base,
        state: 'appleIntelligenceOff',
        reason: 'appleIntelligenceNotEnabled',
        title: 'Apple Intelligence is off',
        detail:
          'Turn it on in System Settings › Apple Intelligence & Siri and Ask turns on by itself, answered on this Mac. Or add an API key, or use a local model.',
        canOpenSettings: true,
      };
    case 'downloading':
      return {
        ...base,
        state: 'downloading',
        reason: 'modelNotReady',
        title: "Apple's model is downloading",
        detail: "Ask turns on by itself when it's ready. Meanwhile you can add an API key, or use a local model.",
      };
    case 'deviceNotEligible':
      return {
        ...base,
        state: 'unsupported',
        reason: 'deviceNotEligible',
        title: "Apple's on-device model can't run on this Mac",
        detail: 'It needs Apple silicon and Apple Intelligence. Ask can use your own API key, or a local model with Ollama — or skip it.',
      };
    case 'osTooOld':
      return {
        ...base,
        state: 'unsupported',
        reason: 'osTooOld',
        title: "Apple's on-device model needs macOS 26",
        detail: 'Ask can use your own API key, or a local model with Ollama — or skip it.',
      };
  }
}

/**
 * Apple's provider as the Ask dev backend lists it in `dev:web`: whether it can answer, and the
 * sentence when it cannot — one state for both catalogues, so they cannot disagree.
 */
export function mockAppleStanding(): { readonly available: boolean; readonly objection: string | null } {
  const status = onDeviceStatus(false);
  return status.state === 'available' ? { available: true, objection: null } : { available: false, objection: `${status.title}.` };
}

/**
 * Dev/test only: put Apple's model in another state, as macOS would — and do exactly what Rust does
 * when it becomes available, and no more. Only where Apple will answer — no provider was ever
 * chosen, or Apple was: Ask is turned on unless the user switched it off, Apple is chosen if none
 * was, and the one-time notice is kept for the hub; a user who turned Ask on before the model was
 * ready, with no provider chosen, gets Apple (and the notice) once it is. A user who chose another
 * provider is left as they are, Ask off included, and `ai.defaultModel` is never touched. The
 * change is announced (`ai:on-device-changed`), so a screen already up redraws. A double that
 * overwrote a user's provider would make "Ask turned itself on with Apple" look true for a user
 * whose own choice the app keeps (AGENTS.md §1.5).
 */
export function __setOnDeviceState(state: MockOnDeviceState): void {
  onDeviceState = state;
  const appleWillAnswer = !providerEverChosen || settings['ai.defaultProvider'] === 'apple';
  if (state === 'available' && appleWillAnswer) {
    const turnOn = !aiOn() && !askSwitchedOffByUser;
    const giveApple = settings['ai.defaultProvider'] !== 'apple' && (turnOn || aiOn());
    if (turnOn) {
      settings['ai.enabled'] = true;
      emitMock('settings:changed', { key: 'ai.enabled', value: true });
    }
    if (giveApple) {
      settings['ai.defaultProvider'] = 'apple';
      emitMock('settings:changed', { key: 'ai.defaultProvider', value: 'apple' });
    }
    if (turnOn || giveApple) onDeviceNotice = ON_DEVICE_NOTICE;
  }
  emitMock('ai:on-device-changed', onDeviceStatus(false));
  emitMock('ai:providers-changed', { provider: 'apple' });
}

/** `ask_selection`'s answer: `null` here unless set — a browser tab has no frontmost application. */
interface MockSelection {
  text: string;
  chars: number;
  truncated: boolean;
  appName: string | null;
  bundleId: string | null;
}
/**
 * `?selection=short` or `?selection=big` in `dev:web`: a selection "in Safari" from the start, the
 * knob the Ask dev backend had before Ask read `ask_selection`.
 */
function selectionFromUrl(): MockSelection | null {
  if (typeof window === 'undefined') return null;
  const knob = new URLSearchParams(window.location.search).get('selection');
  if (knob !== 'short' && knob !== 'big') return null;
  const text =
    knob === 'big'
      ? Array.from({ length: 90 }, (_, i) => `${i + 1}. A paragraph of selected prose that exists only to exceed the context character limit.`).join('\n')
      : 'Everything you copy, kept. Double-tap ⌘ to find it, and to reach everything else on your Mac.';
  return { text, chars: text.length, truncated: false, appName: 'Safari', bundleId: 'com.apple.Safari' };
}
let mockSelection: MockSelection | null = selectionFromUrl();
/** The front app's focused element is a secure field (`FocusedSelection::Secure`): nothing is read. */
let mockSelectionSecure = false;

/**
 * Dev/test only: what the frontmost app "has selected", as Rust would capture it — or `null`. With
 * `bundleId`, the app's refusals apply as Rust's do; `secure` is a password field in front.
 */
export function __setAskSelection(
  selection: { text: string; appName?: string | null; bundleId?: string | null; secure?: boolean } | null,
): void {
  mockSelectionSecure = selection?.secure === true;
  mockSelection =
    selection === null
      ? null
      : {
          // Rust's cap, so the double cannot hand over what the real gate refuses (§1.5).
          text: selection.text.slice(0, 32 * 1024),
          chars: Math.min(selection.text.length, 32 * 1024),
          truncated: selection.text.length > 32 * 1024,
          appName: selection.appName ?? null,
          bundleId: selection.bundleId ?? null,
        };
}

/** Dibs itself, as `ai::selection` tells its own windows: by bundle id, whatever its case. */
function isOwnApp(bundleId: string | null): boolean {
  return bundleId?.trim().toLowerCase() === OWN_BUNDLE_ID;
}

/**
 * `ai::selection::app_refused`: a password manager whatever any list says, then
 * `clipboard.ignoredApps` — or not on it, when `clipboard.ignoredAppsInverted` makes it an allowlist.
 */
function selectionAppRefused(bundleId: string | null): boolean {
  if (passwordManagerNamed(bundleId) !== null) return true;
  const apps = settings['clipboard.ignoredApps'];
  const listed = Array.isArray(apps) ? apps.filter((app): app is string => typeof app === 'string') : [];
  const id = bundleId?.trim().toLowerCase();
  const onList = id !== undefined && id !== '' && listed.some((entry) => entry.trim() !== '' && entry.trim().toLowerCase() === id);
  return settings['clipboard.ignoredAppsInverted'] === true ? !onList : onList;
}

/**
 * `ai::selection::for_a_command`: a saved command's `{selection}`, refused in Rust's words while
 * capture is paused, in a refused app and in a password field; `null` when nothing is selected.
 * Not Ask's switches: the command is the user's own act.
 */
function commandSelection(): string | null {
  if (settings['clipboard.capturePaused'] === true) throw new Error(COMMAND_SELECTION_WHILE_PAUSED);
  if (mockSelection === null) return null;
  if (isOwnApp(mockSelection.bundleId)) throw new Error(COMMAND_SELECTION_IN_DIBS);
  if (selectionAppRefused(mockSelection.bundleId)) throw new Error(commandSelectionRefusedIn(mockSelection.appName, mockSelection.bundleId));
  if (mockSelectionSecure) throw new Error(COMMAND_SELECTION_IN_A_SECURE_FIELD);
  return mockSelection.text;
}

/** The text a verb works on, read as Rust reads it — or Rust's refusal. */
function verbSourceText(source: unknown): { text: string; label: string } {
  const s = (source ?? {}) as { kind?: unknown; id?: unknown; text?: unknown; label?: unknown };
  switch (s.kind) {
    case 'clip': {
      const clip = clips.find((candidate) => candidate.id === String(s.id ?? ''));
      if (!clip) throw new Error('that clip is no longer in the history');
      // Rust's refusal, word for word: a double that rewrote a hidden clip would let a test pass
      // against the one verb the product refuses (AGENTS.md §1.5).
      if (isHidden(clip)) throw new Error('Hidden clips are never sent to an AI provider.');
      if (uncertainInMock(clip)) throw new Error(UNCERTAIN_TO_AI);
      if (clip.kind === 'image' || clip.kind === 'file') throw new Error('there is no text in that clip to work on');
      return { text: clip.previewText, label: clip.previewText.replace(/\s+/g, ' ').trim().slice(0, 40) };
    }
    case 'note': {
      const note = notes.find((candidate) => candidate.id === String(s.id ?? ''));
      if (!note) throw new Error('that note is gone');
      return { text: note.body, label: note.title || 'Untitled note' };
    }
    case 'vault': {
      const [item] = mockVaultAttachment(String(s.id ?? ''), null) as { text: string; label: string }[];
      if (!item) throw new Error('that note is not in the vault');
      return { text: item.text, label: item.label };
    }
    case 'selection':
      if (mockSelection === null) throw new Error('nothing is selected to work on');
      return { text: mockSelection.text, label: mockSelection.appName ? `Selected in ${mockSelection.appName}` : 'Selected text' };
    case 'text':
      return { text: String(s.text ?? ''), label: typeof s.label === 'string' && s.label !== '' ? s.label : 'what you typed' };
    default:
      throw new Error(`'${String(s.kind)}' is not something a verb can work on`);
  }
}

/**
 * `ask_verb`: Rust's pre-flight refusals in Rust's order — the source (a hidden clip above all),
 * nothing to work on, Ask off for a rewrite or a summary, no model — then canned text streamed
 * as `ask_send` streams it, and the finished turn kept for `paste_text`. Translation is done "on
 * this Mac" on macOS 26 whatever Ask's switch says, as Apple's Translation would.
 */
function askVerb(args: Record<string, unknown>): unknown {
  const verb = String(args.verb ?? '');
  if (verb !== 'rewrite' && verb !== 'summarise' && verb !== 'translate') {
    throw new Error(`mock IPC: ask_verb — '${verb}' is not a verb`);
  }
  const conversationId = String(args.conversationId ?? '');
  const turnId = typeof args.turnId === 'string' ? args.turnId : undefined;
  const { text, label } = verbSourceText(args.source);
  if (text.trim() === '') throw new Error(`there is nothing to ${verb}`);
  const onDeviceTranslation = verb === 'translate' && (Number.parseInt(osVersion, 10) || 0) >= 26;
  if (!onDeviceTranslation && !aiOn()) throw new Error(AI_OFF);
  let via = 'On-device translation';
  if (!onDeviceTranslation) {
    const providerId = typeof args.provider === 'string' && args.provider !== '' ? args.provider : String(settings['ai.defaultProvider'] ?? '');
    const provider = requireProvider(providerId, 'ask_verb');
    // Rust's `resolve(None, None)`: no model named and `ai.defaultModel` empty is a refusal, not
    // the provider's first model — the field always names the model its saved choice resolved to.
    const model =
      (typeof args.model === 'string' && args.model.trim() !== ''
        ? args.model.trim()
        : String(settings['ai.defaultModel'] ?? '').trim()) || '';
    if (model === '') {
      throw new Error('mock IPC: ask_verb — no model chosen and ai.defaultModel is empty; pick one with ⌘M');
    }
    if (provider.requiresKey && !keysHeld.has(provider.id)) throw new Error(`mock IPC: ask_verb — no API key stored for ${provider.id}`);
    if (provider.id === 'apple' && onDeviceState !== 'available') throw new Error(`${onDeviceStatus(false).title}.`);
    const listed = provider.models as readonly { readonly id: string; readonly label: string }[];
    via = `${listed.find((m) => m.id === model)?.label ?? model} · ${provider.name}`;
  }
  const title = verb === 'rewrite' ? 'Rewrite' : verb === 'summarise' ? 'Summary' : 'Translation into French';
  const answer =
    verb === 'rewrite'
      ? `A clearer version of **${label}**, keeping its voice.\n`
      : verb === 'summarise'
        ? `The gist of **${label}**, in two lines.\n`
        : `Une traduction de **${label}**.\n`;
  const pieces = answer.match(/\s*\S+|\s+/g) ?? [];
  let at = 0;
  const tick = (): void => {
    if (at >= pieces.length) {
      streaming.delete(conversationId);
      if (typeof turnId === 'string') finishedTurns.add(turnId);
      emitMock('ai:done', { conversationId, turnId });
      return;
    }
    emitMock('ai:delta', { conversationId, turnId, delta: pieces[at] as string });
    at += 1;
    streaming.set(conversationId, setTimeout(tick, MOCK_AI_TOKEN_MS));
  };
  streamingTurn.set(conversationId, turnId);
  streaming.set(conversationId, setTimeout(tick, MOCK_AI_TOKEN_MS));
  return {
    started: true,
    title,
    via,
    onDevice: onDeviceTranslation || via.endsWith('· Apple on-device'),
    sourceLabel: label,
    chars: text.length,
    truncated: false,
  };
}

/**
 * Stop a streaming answer. `null` stops every one of them.
 *
 * Returns whether anything *was* streaming, never an error: cancelling a turn that has
 * just finished is a no-op the user cannot distinguish from success. A cancelled turn
 * ends with `ai:done` and the partial text it already sent — never `ai:error`, because
 * a cancellation is not a failure and must not arrive as one.
 */
function askCancel(conversationId: string | null): boolean {
  const targets = conversationId === null ? [...streaming.keys()] : [conversationId];
  let stopped = false;
  for (const id of targets) {
    const handle = streaming.get(id);
    if (handle === undefined) continue;
    clearTimeout(handle);
    streaming.delete(id);
    stopped = true;
    emitMock('ai:done', { conversationId: id, turnId: streamingTurn.get(id) });
  }
  return stopped;
}

/** First line of the opening question, for the archive row. */
function conversationPreview(conversation: MockConversation): string {
  const first = conversation.messages.find((message) => message.role === 'user');
  return (first?.content ?? conversation.title).replace(/\s+/g, ' ').trim().slice(0, 140);
}

/**
 * The resumable archive — `store::conversations::list_summaries`.
 *
 * Title *and* the opening question, because that is what makes "type a word from it"
 * work: the question is in the preview and the generated title often is not.
 */
/** `questionsOnly` is All's search, which leaves the answers out (`conversations::Within`). */
function listConversations(query: string, limit: number, questionsOnly = false): unknown[] {
  const needle = query.trim().toLowerCase();
  return conversations
    .filter(
      (conversation) =>
        needle === '' ||
        conversation.title.toLowerCase().includes(needle) ||
        conversation.messages.some(
          (message) => (!questionsOnly || message.role === 'user') && message.content.toLowerCase().includes(needle),
        ),
    )
    .slice()
    .sort((a, b) => Date.parse(b.updatedAt) - Date.parse(a.updatedAt))
    .slice(0, Math.max(0, limit))
    .map((conversation) => ({
      id: conversation.id,
      title: conversation.title,
      provider: conversation.provider,
      model: conversation.model,
      createdAt: conversation.createdAt,
      updatedAt: conversation.updatedAt,
      messageCount: conversation.messages.length,
      preview: conversationPreview(conversation),
    }));
}

// ─── Dispatch ────────────────────────────────────────────────────────────────

export async function mockInvoke<T>(cmd: string, args: Record<string, unknown> = {}): Promise<T> {
  // Before the delay and before any refusal, so `mockCalls` answers "was this sent?"
  // for a call that is still in flight or about to reject. See `mockCalls`.
  calls.push({ cmd, args });

  await delay();

  switch (cmd) {
    case 'list_clips':
      return listClips(
        String(args.query ?? ''),
        requireSearchMode(args.mode),
        requireClipSort(args.sort),
        Number(args.limit ?? 50),
      ) as T;
    case 'paste_clip':
      // The whole payload, not `args.id` alone: `plain` and `keepOpen` are part of
      // the shape this command declares, and an arm that read one field of three
      // made the other two unobservable in the only tier every parallel session
      // can run.
      pasteClip(args);
      return undefined as T;
    // `paste_text`: an Ask answer from the field's card. Rust's two refusals in Rust's order —
    // nothing to paste before the board is touched, then the keystroke refused *after* the copy
    // exactly as `paste_clip`'s is — and the keystroke logged, since a tab has no caret.
    case 'paste_text': {
      const text = typeof args.text === 'string' ? args.text : '';
      // Rust pastes only text drawn from a turn it finished streaming (`ai::answered`).
      if (typeof args.turnId !== 'string' || !finishedTurns.has(args.turnId)) {
        throw new Error('that answer is not one Ask has finished, so it is not pasted — ask again');
      }
      if (text.trim() === '') throw new Error('there is no text to paste');
      const refusal = settings['behavior.pasteAutomatically'] === false ? null : pasteRefusal();
      console.info(
        `[mock ipc] paste_text -> "${text.slice(0, 80).replace(/\s+/g, ' ')}"` +
          (refusal === null ? '' : ` — copied; ⌘V refused: ${refusal}`),
      );
      if (refusal !== null) throw new Error(refusal);
      return undefined as T;
    }
    // `clipId` first: the Rust commands declare `clip_id`, which Tauri presents
    // to JavaScript as `clipId`. `args.id` stays as a fallback only because
    // `paste_clip` genuinely takes `id`, so a caller that sends one payload to
    // both is not wrong. Reading `id` alone was: delete and pin were being
    // invoked with a field the real commands do not declare, so serde dropped it
    // and both failed against the built binary while passing here.
    case 'delete_clip':
      return deleteClip(
        String(args.clipId ?? args.id),
        args.hiddenConfirmed === true,
      ) as T;
    case 'undo_delete':
      return undoDelete() as T;
    case 'deleted_items':
      return heldItems(held) as T;
    case 'erase_deleted_items': {
      // The deleted boards and snippets go with the window's clips (`trash::erase_window`).
      const erased = heldItems(held);
      held = [];
      eraseHeldMockBoards();
      eraseHeldMockSnippets();
      return erased as T;
    }
    case 'screenshots_stored_twice':
      return storedTwice() as T;
    case 'reclaim_screenshots':
      return reclaimScreenshots() as T;
    case 'erase_history': {
      // `trash::forget_everything`: every clip, pins included, and the window.
      const erased = clips.length + held.length;
      clips = [];
      held = [];
      // And the boards and snippets (owner ruling 3, `boards::forget_with_history`); notes stay.
      forgetMockBoards();
      forgetMockSnippets();
      // "Everything" includes the shell's history (`Shell::erase`).
      eraseMockShell();
      // And Ask's kept conversations (the owner's decision, 2026-11-05; `erase_history`): every turn
      // stopped first, as `cancel_all` does, then the threads — the Ask dev backend's too — and the
      // panel told, with the event a Clear never sends. Saved prompts stay.
      askCancel(null);
      conversations = [];
      for (const listener of historyErasedListeners) listener();
      emitMock('conversations:erased', null);
      return erased as T;
    }
    case 'reset_shell_history':
      // The browser has no commands.db to damage. It can still prove the reset clears every
      // in-memory command card and emits the same event as the real recovery action.
      eraseMockShell();
      emitMock('shell:erased', null);
      return undefined as T;
    case 'toggle_pin':
      return togglePin(String(args.clipId ?? args.id), typeof args.pinned === 'boolean' ? args.pinned : undefined) as T;
    case 'set_clip_label':
      return setClipLabel(
        String(args.clipId ?? args.id),
        args.label === null || args.label === undefined ? null : String(args.label),
      ) as T;
    case 'set_clip_alias':
      return setClipAlias(
        String(args.clipId ?? args.id),
        args.alias === null || args.alias === undefined ? null : String(args.alias),
      ) as T;
    case 'set_clip_secret': {
      // `secret: bool` in Rust — no `Option`, no serde default, and the wrong guess
      // either exposes a credential or hides one the user wanted back. So: no guess.
      if (typeof args.secret !== 'boolean') {
        throw new Error('mock IPC: set_clip_secret — secret is required and must be a boolean');
      }
      return setClipSecret(String(args.clipId ?? args.id), args.secret) as T;
    }
    case 'get_clip':
      // An error rather than `null`, because unlike a list this is asked for a clip the
      // caller believes in — a silent `null` would leave the ⌘K panel showing actions
      // with no noun to apply them to.
      return { ...requireClip(String(args.id), 'get_clip') } as T;
    case 'get_clip_image':
      // The harness has no real image bytes, and inventing some would make the
      // pane look right in `dev:web` and wrong in the app. `null` exercises the
      // fallback the app shows for a clip with no stored image.
      return null as T;
    case 'get_settings':
      return { ...settings } as T;
    // `!` commands (`src-tauri/src/shell/`). The harness runs `echo` and nothing else, and says
    // so — see `mockShell.ts`.
    case 'shell_classify':
    case 'shell_arm':
    case 'shell_run':
    case 'shell_kill':
    case 'shell_keep_running':
    case 'shell_history':
    case 'shell_get_run':
    case 'shell_last':
    case 'shell_pin':
    case 'shell_alias':
    case 'shell_delete':
    case 'shell_env_refresh':
    case 'shell_cwd':
    case 'shell_expand':
    case 'shell_paste':
    case 'shell_copy':
    case 'shell_open_terminal':
    case 'shell_suggestions':
    case 'shell_ask_context':
    case 'shell_runs_given_clip':
      return mockShell(cmd, args, shellOn(), {
        clipKeptFromAi,
        clipKnown: (id) => clips.some((clip) => clip.id === id),
        clipHidden: (id) => clips.some((clip) => clip.id === id && isHidden(clip)),
        commandSelection,
      }) as T;
    // On only after a yes the page cannot give itself: Rust asks in a dialog of macOS's own
    // (`Shell::enable`); a tab's nearest thing is `window.confirm`, which the page cannot answer.
    case 'shell_enable': {
      if (shellOn()) return true as T;
      const yes =
        typeof window !== 'undefined' && typeof window.confirm === 'function'
          ? window.confirm(
              "Turn on shell commands? Commands you run from Dibs run as you, with Dibs's privacy permissions.",
            )
          : false;
      if (!yes) return false as T;
      settings['shell.enabled'] = true;
      emitMock('settings:changed', { key: 'shell.enabled', value: true });
      return true as T;
    }
    // `~` and `/` (`files/`), over a small file system in memory (`./mockFiles.ts`).
    case 'files_search':
      // `refuse_unless_files_on`, as Rust refuses.
      if (settings['files.enabled'] === false) {
        throw new Error('Files are off — Settings › General › Find files with / and ~ turns them on.');
      }
      return mockFilesSearch(String(args.query ?? ''), args.spotlight === true) as T;
    case 'files_open':
      return mockFilesOpen(String(args.path ?? ''), args.reveal === true) as T;
    case 'files_op':
      return mockFilesOp(
        (args.op ?? {}) as Record<string, unknown>,
        downloadedNewClip,
      ) as T;
    // The answers router. `null` is the ordinary answer and the important one — every grammar in
    // `answers/` keeps a corpus of what it must refuse. The real router is Rust's; this answers
    // simple arithmetic and the owner's demo script, so the harness can render each kind of row.
    case 'answer_query': {
      const q = String(args.query ?? '').trim();
      const demo = MOCK_ANSWERS[q.toLowerCase()];
      if (demo !== undefined) return { ...demo, query: q } as T;
      const live = MOCK_LIVE[q.toLowerCase()];
      if (live !== undefined) {
        if (settings['answers.live'] === true) return { ...live, query: q } as T;
        return {
          ...live,
          query: q,
          text: 'Turn on live answers',
          valueToPaste: '',
          subtitle: WHAT_LIVE_ANSWERS_FETCH,
          needsLive: true,
        } as T;
      }
      const m = /^(-?\d+(?:\.\d+)?)\s*([+\-*/])\s*(-?\d+(?:\.\d+)?)$/.exec(q);
      if (!m) return null as T;
      const a = Number(m[1]);
      const b = Number(m[3]);
      const value =
        m[2] === '+' ? a + b : m[2] === '-' ? a - b : m[2] === '*' ? a * b : b === 0 ? null : a / b;
      if (value === null || !Number.isFinite(value)) return null as T;
      const text = String(value);
      return {
        query: q,
        kind: 'calculation',
        expression: q,
        text,
        valueToPaste: text,
        subtitle: 'Arithmetic',
        needsLive: false,
        pending: false,
        fetchOnEnter: false,
      } satisfies Answer as T;
    }
    case 'paste_answer':
      // Rust works the answer to the query out again and pastes that; the harness has no
      // pasteboard, so it says which query it was asked to paste.
      console.info(`[mock ipc] paste_answer -> the answer to "${String(args.query ?? '').slice(0, 80)}"`);
      return undefined as T;
    case 'get_settings_schema':
      return schemaFixture as T;
    case 'set_setting': {
      const key = String(args.key);
      // `shell::refuses_setting`: the shell goes on only through `shell_enable`'s dialog.
      if (key === 'shell.enabled' && args.value === true && !shellOn()) {
        throw new Error(
          "Shell commands are turned on in a dialog of macOS's own — use the switch in Settings › Shell, or ! in the panel.",
        );
      }
      // `Settings::refusal`'s one rule, in Rust's words: a Bedrock profile name is printed into
      // "Run `aws configure --profile X`", so one with shell syntax in it is refused here too.
      if (key === 'ai.bedrockProfile' && typeof args.value === 'string') {
        const name = args.value.trim();
        if (name !== '' && !/^[A-Za-z0-9_\-/.%@:+]+$/.test(name)) {
          throw new Error(
            'ai.bedrockProfile has a character an AWS profile name cannot have. A profile name is ' +
              'letters, digits and _ - / . % @ : + — the AWS CLI\'s own rule.',
          );
        }
      }
      // Rust remembers a user switching Ask off, so it never turns Ask on again by itself — and a
      // provider chosen, which it never replaces with Apple.
      if (key === 'ai.enabled' && args.value === false) askSwitchedOffByUser = true;
      if (key === 'ai.defaultProvider') providerEverChosen = true;
      settings[key] = args.value;
      // As `ipc::commands::set_setting` does after every write: it is how the hub hears
      // that Settings — another pane, or another window — changed something. Without it,
      // turning Ask AI on in dev:web left the hub drawing the app with AI off.
      emitMock('settings:changed', { key, value: args.value });
      return undefined as T;
    }
    case 'paste_readiness':
      // Both reasons paste-back can fail, and never collapsed to one: which sentence the
      // banner says is `usePasteReadiness.ts`'s judgement, and a harness that decided it
      // here would make that judgement untestable. Granted and ordinary by default so the
      // degraded banners do not dominate every screenshot — `__setAccessibilityGranted(false)`
      // and `__setLayoutWithoutV('Turkmen')` are how each is looked at, and
      // `?a11y=denied` / `?a11y=nov` reach them from the URL in `npm run dev:web`.
      return { accessibility: accessibilityGranted, layoutWithoutV } as T;
    case 'permissions_state':
      // One struct rather than three commands, because the Permissions pane redraws all
      // of it together. `pasteboardGated` is **not** a grant state: `NSPasteboard`
      // exposes `accessBehavior` as a request and not as a report, so there is no API
      // that says whether the user allowed it — which is why the harness answers the
      // question rather than inventing a verdict.
      // The gate is **derived from the version**, not hard-coded, because that is
      // all it is in Rust: one predicate over `os_version` (`permissions.rs:85-88`).
      // `__setOsVersion('15.3')` is the door to the other answer and moves both
      // fields together, so the pair stays one a real Mac could report.
      return {
        accessibility: accessibilityGranted,
        pasteboardGated: pasteboardIsGated(osVersion),
        osVersion,
      } as T;
    case 'double_tap_status':
      // `commands::double_tap_status`. A browser tab has no key monitors and no secure keyboard
      // entry, so "watching" follows the grant — which is what the app does a few seconds after
      // Accessibility arrives — and the keyboard is never protected.
      return {
        enabled: settings['hotkey.doubleTapCommand'] !== false,
        accessibility: accessibilityGranted,
        watching: accessibilityGranted,
        keyboardProtected: false,
      } as T;
    case 'request_accessibility':
      // The trust state *now*, which is what Rust returns: the TCC prompt is
      // asynchronous and nobody has clicked yet. There is no TCC in a browser tab, so
      // this cannot change the answer and says so rather than flipping the flag —
      // a harness that granted itself Accessibility would make the degraded path
      // unreachable.
      console.info('[mock ipc] request_accessibility — no TCC prompt exists in a browser tab');
      return accessibilityGranted as T;
    case 'open_privacy_pane': {
      // `PrivacyPane` is an enum on the wire, not a URL, and the five variants are the
      // whole allowlist: `x-apple.systempreferences:` reaches every pane on the machine,
      // so the webview may never hand Rust one. Refusing an unknown value here is that
      // boundary — serde refuses it in the app, and a double that shrugged would let a
      // caller invent a fourth pane and look correct.
      const panes = ['accessibility', 'pasteboard', 'loginItems', 'calendars', 'reminders'];
      const pane = String(args.pane ?? '');
      if (!panes.includes(pane)) {
        throw new Error(
          `mock IPC: open_privacy_pane — '${pane}' is not a pane; expected one of ${panes.join(', ')}`,
        );
      }
      console.info(`[mock ipc] open_privacy_pane ${pane}`);
      return undefined as T;
    }
    case 'hotkey_conflicts':
      // Empty is the ordinary case and the whole banner is conditional on it, so a
      // working install never pays a pixel for the feature. A harness that wants the
      // banner emits nothing here — it is reached by refusing a chord, which a browser
      // cannot do, and that is a stated gap rather than a fixture.
      return [] as T;
    case 'instance_notice':
      // `null`: a browser tab is never handed over to and never meets an older copy of
      // itself, so the banner is unreachable here — a stated gap, like `hotkey_conflicts`.
      return null as T;
    case 'dismiss_instance_notice':
      return undefined as T;
    case 'switch_to_requested_build':
      // Rust's own answer when there is nothing recorded to switch to.
      throw new Error('there is no other build to switch to');
    case 'database_recovery':
      // `null` on every ordinary launch. A quarantined database cannot happen in a
      // browser tab: there is no database to damage.
      return null as T;
    case 'database_damage':
      // `null`, for the same reason: no database, so nothing to find damaged in it.
      return null as T;
    case 'capture_refusal':
      // `null` until a copy is refused for its size, which needs a pasteboard and a
      // capture loop — neither exists in a browser tab.
      return null as T;
    case 'dismiss_capture_refusal':
      return undefined as T;
    // The updater. A browser tab has no bundle to replace, so it answers `notABundle`, as a
    // bare binary does, and a check reports the 404 every real check gets until the releases
    // repository exists, rather than inventing an update or a success.
    case 'update_status':
      return mockUpdateStatus as T;
    case 'check_for_updates':
      mockUpdateStatus = {
        ...mockUpdateStatus,
        automatic: settings['updates.checkAutomatically'] !== false,
        lastCheck: {
          atMs: Date.now(),
          result: {
            kind: 'failed',
            failure: 'noRelease',
            detail: 'mock IPC: a browser tab has no update server',
          },
        },
      };
      emitMock('update:status', mockUpdateStatus);
      return mockUpdateStatus as T;
    case 'install_update':
      throw new Error('mock IPC: install_update — a browser tab has no app bundle to replace');
    case 'dismiss_update': {
      // Exactly `Updates::dismiss`: hide this version for the session, and end a failed install
      // — except a relaunch failure, whose update is already on disk.
      const install = mockUpdateStatus.install;
      const endsFailure = install.state === 'failed' && install.failure !== 'relaunch';
      mockUpdateStatus = {
        ...mockUpdateStatus,
        dismissed: mockUpdateStatus.available !== null,
        install: endsFailure ? { state: 'idle' } : install,
      };
      return mockUpdateStatus as T;
    }
    case 'hide_surface':
      return undefined as T;
    case 'open_settings':
    case 'quit_app':
      // No window to open and no process to exit in a browser tab. Logged rather
      // than silent, as `paste_clip` is, so dev tooling can see it happened.
      console.info(`[mock ipc] ${cmd}`);
      return undefined as T;
    // A quit's erase finished at launch: never in this harness, which has no quit.
    case 'forget_notice':
      return null as T;
    // A Clear finished at launch: never in this harness, which is never killed mid-Clear.
    case 'clear_notice':
      return null as T;
    // The byte budget's notice: none in this harness, whose history is never over it.
    case 'history_trim':
      return null as T;
    case 'dismiss_history_trim':
      return undefined as T;
    case 'app_info':
      // `clip_count` in commands.rs, camelCased by Tauri. Counted from `clips`
      // rather than fixed, because the real command runs SELECT COUNT(*) — a
      // constant here would hide the difference between "how many you have" and
      // "how many are on screen", which is the distinction the About copy rests
      // on. The version deliberately differs from the app's (Cargo.toml's), so a
      // harness screenshot is never mistaken for the app — except under `?demo=1`, whose
      // screenshots are the website's pictures of the release and have to name it.
      // `totalBytes` from the clips too, and as their flavour bytes: the real number
      // is the database's pages plus files, which this harness has neither of, and a
      // constant would draw a size no fixture change could move.
      return {
        name: 'Dibs',
        version: DEMO ? DEMO_VERSION : '0.1.0-dev',
        // `?demo=1` (src/ipc/demo.ts): a build line for the footer, instead of "no build id".
        ...(DEMO ? { buildLabel: DEMO_BUILD_LABEL } : {}),
        clipCount: clips.length,
        totalBytes: clips.reduce(
          (sum, clip) => sum + clip.flavors.reduce((n, f) => n + Number(f.byteSize), 0),
          0,
        ),
      } as T;
    case 'reveal_log':
      // A browser tab writes no log file, which is the Rust command's own no-log case — and
      // `app_info` above sends no `logPath`, so the About panel draws no control that could
      // reach this. Rejecting with Rust's wording keeps a caller that bypassed that honest.
      throw new Error('Dibs is not writing a log file this session');

    // ── The bridges between surfaces ─────────────────────────────────────
    // The browser harness has no setup to hold a pane in, so there is never one waiting.
    case 'take_pending_pane':
      return null as T;
    // Nothing to spend: the harness has no launch flag of its own to keep.
    case 'tour_shown':
      return undefined as T;
    case 'push_clip':
      return pushClipOutcome(String(args.text ?? '')) as T;
    case 'copy_text':
      // The opposite policy from `push_clip`, and the difference is the user's intent:
      // "copy this" is Dibs acting on their behalf, so recording it would inflate the
      // clip's copy count and float it up the last-copied sort. So this does **not**
      // add a clip, and the harness has no pasteboard to write to either.
      console.info(`[mock ipc] copy_text -> "${String(args.text ?? '').slice(0, 80)}"`);
      return undefined as T;
    case 'open_url': {
      // The scheme allowlist is the security control, not a formality, and it is the
      // reason this arm is not a one-line log: the command is reachable from *model
      // output* rendered in a webview, so a prompt injection handing `file:///…` or
      // some other installed app's scheme to Launch Services is the threat. A double
      // that opened anything would let a test prove the guard was unnecessary.
      const url = String(args.url ?? '');
      if (!['http://', 'https://', 'mailto:'].some((prefix) => url.startsWith(prefix))) {
        throw new Error('mock IPC: open_url — only http, https and mailto links can be opened');
      }
      console.info('[mock ipc] open_url');
      return undefined as T;
    }

    // ── Recall (`src-tauri/src/recall/`) ─────────────────────────────────
    case 'semantic_search':
      return semanticSearch(String(args.query ?? ''), Number(args.limit ?? 8)) as T;
    case 'open_clip_source': {
      // Rust's rule, not a softer one: a clip opens its page only if it has one, and never a
      // hidden clip — `recall::source::of_clip`.
      const clip = clips.find((c) => c.id === String(args.clipId ?? ''));
      const url = clip && !isHidden(clip) ? (clip.meta as { sourceUrl?: unknown } | null)?.sourceUrl : undefined;
      if (typeof url !== 'string' || !/^https?:\/\//.test(url)) {
        throw new Error('This clip has no page to go back to.');
      }
      console.info('[mock ipc] open_clip_source');
      return undefined as T;
    }
    case 'paste_clip_as_quote': {
      const clip = clips.find((c) => c.id === String(args.clipId ?? ''));
      const url = clip && !isHidden(clip) ? (clip.meta as { sourceUrl?: unknown } | null)?.sourceUrl : undefined;
      if (typeof url !== 'string' || !/^https?:\/\//.test(url)) {
        throw new Error('This clip has no page to go back to.');
      }
      console.info('[mock ipc] paste_clip_as_quote');
      return undefined as T;
    }
    case 'recall_status':
      // A browser tab has neither of the Mac's engines — what Rust reports on a platform
      // without them (`embed::Unavailable`, `ocr::NoRecognizer`).
      return {
        sourceUrls: true,
        semantic: true,
        ocr: true,
        model: 'none',
        embedderAvailable: false,
        recognizerAvailable: false,
        clipsEmbedded: 0,
        notesEmbedded: 0,
        vaultChunksEmbedded: 0,
        imagesRead: 0,
        imagesWaiting: 0,
      } as T;

    // ── The ⌘K panel and the Launcher ────────────────────────────────────
    case 'list_actions': {
      // Two calls in one, exactly as in Rust. No arguments at all is the *catalogue*:
      // the registry, and deliberately no applications, because several hundred bundles
      // would be a six-figure payload on every panel open and would hand their ordering
      // to a client that cannot see `applies_to`. Anything else is the ranked answer.
      const bare =
        args.clipId === undefined &&
        args.appId === undefined &&
        args.filePath === undefined &&
        args.query === undefined &&
        args.filter === undefined;
      if (bare) return withholdVerbs(catalog) as T;
      return withholdVerbs(
        rankActions(
          args.clipId === undefined || args.clipId === null ? null : String(args.clipId),
          args.appId === undefined || args.appId === null ? null : String(args.appId),
          String(args.query ?? ''),
          String(args.filter ?? ''),
          args.filePath === undefined || args.filePath === null ? null : String(args.filePath),
        ),
      ) as T;
    }
    case 'list_apps':
      return listApps(String(args.filter ?? ''), Number(args.limit ?? 50)) as T;
    /**
     * `{ id }` → a `data:image/png;base64,…` icon, or `null`.
     *
     * Refuses an id the catalogue does not hold, because Rust does: `get_app_icon`
     * resolves through `AppCatalog::noun`, the one route from an id to a path, and
     * answers `no application with id '…'` for anything else. An arm that produced an
     * icon for any string would let a caller look correct against a binary that
     * rejects it — this file's rule, stated in its header.
     */
    case 'get_app_icon': {
      const app = requireApp(String(args.id ?? ''), 'get_app_icon');
      // `source === 'discovered'` as well as present in the catalogue, which is a *narrower*
      // refusal than `requireApp` alone and matches `AppCatalog::noun`: that resolves
      // applications found on this machine, never a registry verb. `requireApp` is shared
      // with `list_actions` and `run_action`, whose boundary is the wider one, so the extra
      // clause belongs here rather than in it.
      //
      // Unreachable today and written anyway: every row of `src/fixtures/apps.json` is
      // `discovered`, so nothing can currently reach this line — `src/ipc/mock.test.ts`
      // pins that premise, so adding a registry row to the fixture turns it red instead of
      // silently making the looser behaviour observable. `src/surfaces/clipboard/testing.ts`
      // has stated the boundary this way from the start; the two doubles for one command
      // disagreeing about where it sits is how a double ends up accepting what production
      // refuses.
      if (app.source !== 'discovered') {
        throw new Error(`mock IPC: get_app_icon — no application with id '${app.id}'`);
      }
      if (APPS_WITHOUT_AN_ICON.has(app.id)) return null as T;
      // `?demo=1` (src/ipc/demo.ts): a coloured initial rather than the 16×16 checkerboard.
      return (DEMO ? demoAppIcon(app.id, app.title) : PLACEHOLDER_APP_ICON) as T;
    }
    /**
     * → every application found on this machine with a bundle id, by name (Settings' lists of
     * apps). Rust reads each bundle's `Info.plist`; the harness has `MOCK_BUNDLE_IDS`.
     */
    case 'list_installed_apps':
      return apps
        .filter((app) => app.source === 'discovered' && MOCK_BUNDLE_IDS[app.id] !== undefined)
        .map((app) => ({ id: app.id, name: app.title, bundleId: MOCK_BUNDLE_IDS[app.id]! }))
        .sort((a, b) => a.name.toLowerCase().localeCompare(b.name.toLowerCase())) as T;
    case 'run_action':
      if (!aiOn() && isAiVerb(String(args.id ?? ''))) throw new Error(AI_OFF);
      // `ShellError::Disabled`'s words, for "Pipe into command…" with the shell off.
      if (!shellOn() && String(args.id ?? '').split('.')[0] === 'shell') {
        throw new Error('Shell commands are off. Turn them on in Settings › Shell.');
      }
      return runAction(
        String(args.id ?? ''),
        args.clipId === undefined || args.clipId === null ? null : String(args.clipId),
        args.appId === undefined || args.appId === null ? null : String(args.appId),
        String(args.query ?? ''),
        args.filePath === undefined || args.filePath === null ? null : String(args.filePath),
      ) as T;

    // ── Paste as structure ──────────────────────────────────────────────
    case 'structure_preview':
      return structurePreview(String(args.clipId ?? ''), String(args.format ?? '')) as T;
    case 'paste_structure': {
      // Converted as the preview is, so a format or a clip the preview refuses is refused
      // here too; then recorded rather than pasted — there is no ⌘V in a browser tab.
      const preview = structurePreview(String(args.clipId ?? ''), String(args.format ?? ''));
      console.info(`[mock ipc] paste_structure -> ${preview.columns} columns as ${preview.format}`);
      return undefined as T;
    }

    // ── Stacks ──────────────────────────────────────────────────────────
    case 'stack_state':
      return stackSnapshot() as T;
    case 'stack_mark':
      return stackMark(String(args.clipId ?? args.id)) as T;
    case 'stack_clear':
      return stackClear() as T;
    case 'stack_drain_next':
      return stackDrainNext() as T;
    case 'stack_join':
      // `separator` arrives already unescaped, or falls back to the module's default.
      // `\n`, because "join five clips" almost always means a list.
      return stackJoin(args.separator === undefined ? '\n' : String(args.separator)) as T;

    // ── Query latching ──────────────────────────────────────────────────
    case 'list_query_latches':
      // Twenty, because that is roughly what a list shows: a latch on the
      // twenty-first-most-likely target for a query cannot change what the user sees.
      return latchedFor(String(args.query ?? ''), Number(args.limit ?? 20)) as T;
    case 'record_query_choice':
      return recordQueryChoice(
        String(args.query ?? ''),
        String(args.kind ?? ''),
        String(args.id ?? ''),
      ) as T;
    case 'clear_query_latches':
      return clearQueryLatches(String(args.query ?? '')) as T;

    // ── QuickNotes ───────────────────────────────────────────────────────
    //
    // Stateful like the clips are, and for the same reason: a note that could not
    // be written, listed and found again in a browser tab would leave the mode
    // untestable outside the app, which is where its worst bug — losing what you
    // typed — is hardest to see.
    case 'list_notes':
      return listNotes(String(args.query ?? ''), Number(args.limit ?? 200)) as T;
    case 'get_note':
      return (notes.find((note) => note.id === String(args.id)) ?? null) as T;
    case 'create_note':
      return createNote() as T;
    case 'update_note':
      return updateNote(
        String(args.id),
        String(args.title ?? ''),
        String(args.body ?? ''),
        typeof args.base === 'string' ? args.base : undefined,
      ) as T;
    case 'delete_note': {
      const before = notes.length;
      notes = notes.filter((note) => note.id !== String(args.id));
      mockStickyNoteDeleted(String(args.id));
      return (notes.length < before) as T;
    }
    // "Make a note" / "Make a sticky" (`stickies::from_clip`): the note made of the clip's text,
    // refused for a hidden clip, and its Undo — refused for a note written since.
    case 'note_from_clip': {
      if (args.sticky === true) refuseUnlessStickiesOn();
      const clip = clips.find((candidate) => candidate.id === String(args.clipId));
      if (!clip) throw new Error('That clip is gone.');
      if ((clip.meta as Record<string, unknown>).secret === true) {
        throw new Error('A hidden clip cannot become a note — show it first.');
      }
      // `KeptHere::Uncertain`'s refusal: a password manager's clip never syncs, and a note does.
      const manager = passwordManagerNamed(clip.source.bundleId);
      if (manager !== null) {
        throw new Error(
          `This clip came from ${manager}, a password manager, and notes go to your other Macs when sync is on — so it cannot become a note.`,
        );
      }
      const note = createNote();
      const title = clip.previewText.split('\n').map((line) => line.trim()).find((line) => line !== '') ?? '';
      note.title = title.slice(0, 120);
      note.body = clip.previewText;
      if (args.sticky === true) mockStickyMade(note.id);
      return { note: { ...note }, warning: null } as T;
    }
    // "Copy text from image" and a note or a sticky of it (`recall::image_text`): the fixture
    // picture's text is its `meta.ocrText` — there is no Vision in a browser — and Rust's refusals.
    case 'copy_image_text': {
      const text = mockImageText(clips, String(args.clipId), excludedApps(), false);
      const lines = lineCount(text);
      if (text === '') return { lines, outcome: null } as T;
      const outcome = pushClipOutcome(text);
      return { lines, outcome } as T;
    }
    case 'note_from_image': {
      if (args.sticky === true) refuseUnlessStickiesOn();
      const text = mockImageText(clips, String(args.clipId), excludedApps(), true);
      if (text === '') return null as T;
      const title = imageNoteTitle(text);
      const note = createNote();
      note.title = title;
      note.body = text;
      if (args.sticky === true) mockStickyMade(note.id);
      return { note: { ...note }, warning: null } as T;
    }
    case 'note_from_clip_undo': {
      const note = notes.find((candidate) => candidate.id === String(args.noteId));
      if (!note) return false as T;
      if (note.updatedAt !== String(args.made)) {
        throw new Error(`“${note.title}” was changed after it was made, so Undo left it. Delete it from Notes if you meant to.`);
      }
      notes = notes.filter((candidate) => candidate !== note);
      mockStickyNoteDeleted(note.id);
      return true as T;
    }
    // ── Stickies (`src-tauri/src/stickies/`, `./mockStickies.ts`) ─────────
    case 'sticky_view':
    case 'sticky_make':
    case 'sticky_new':
    case 'sticky_change':
    case 'sticky_close':
    case 'sticky_focus_if_open':
    case 'stickies_toggle':
    case 'sticky_held':
    case 'sticky_hold':
    case 'sticky_quit_answer':
    case 'sticky_undo_answer':
    case 'sticky_keep_as_new':
      if (cmd === 'sticky_make' || cmd === 'sticky_new' || cmd === 'stickies_toggle') refuseUnlessStickiesOn();
      return mockStickies(cmd, args, {
        get: (id) => notes.find((note) => note.id === id) ?? null,
        create: createNote,
      }) as T;
    case 'set_note_pinned': {
      const note = notes.find((candidate) => candidate.id === String(args.id));
      if (!note) return null as T;
      note.pinned = Boolean(args.pinned);
      return note as T;
    }

    // ── Ask ──────────────────────────────────────────────────────────────
    // `AiService::require_enabled`: while Ask AI is off these three refuse before Rust touches
    // the keychain, because a provider's status is a read of the key itself, and so on macOS
    // is a delete (`Secrets::delete`).
    case 'list_ai_providers':
      if (!aiOn()) throw new Error(AI_OFF);
      return providerCatalogue(args.forSettings === true) as T;
    case 'set_ai_key': {
      // Rust's order: the provider id (`set_ai_key`), then the switch (`AiService::set_key`),
      // then the key's shape (`Secrets::set`).
      const provider = requireProvider(String(args.provider ?? ''), 'set_ai_key');
      if (!aiOn()) throw new Error(AI_OFF);
      if (String(args.key ?? '').trim() === '') {
        throw new Error('mock IPC: set_ai_key — the key is empty');
      }
      // Only *that* a key exists is recorded. The value is dropped here for the same
      // reason the real backend hands it to the Keychain and keeps no accessor:
      // nothing in the webview may hold one, and no command returns one (§1.4).
      keysHeld.add(provider.id);
      // After the change, as `ipc::commands::set_ai_key` does: Settings › Ask and the Ask tab
      // both listen, and a refusal above changed nothing to announce.
      emitMock('ai:providers-changed', { provider: provider.id });
      return undefined as T;
    }
    case 'delete_ai_key': {
      // Validated as strictly as `set_ai_key`, because Rust validates both: a forget
      // against a provider id that does not exist is a caller bug, and a double that
      // shrugged at it would hide a typo until a real install rejected it.
      const provider = requireProvider(String(args.provider ?? ''), 'delete_ai_key');
      if (!aiOn()) throw new Error(AI_OFF);
      keysHeld.delete(provider.id);
      emitMock('ai:providers-changed', { provider: provider.id });
      return undefined as T;
    }
    case 'ask_send': {
      // `ai::build` refuses every provider while Ask AI is off, so `ask_send` rejects.
      if (!aiOn()) throw new Error(AI_OFF);
      // `refuse_handed_clips`: a clip handed over that Rust will never send refuses the question.
      const refused = handedClipRefusal(args.messages);
      if (refused !== null) throw new Error(refused);
      // `resendable`: a clip hidden since the panel was given it is not sent again.
      askSend({ ...args, messages: Array.isArray(args.messages) ? resendable(args.messages as { role?: unknown; content?: unknown }[]) : args.messages });
      return undefined as T;
    }
    case 'ask_cancel':
      return askCancel(
        args.conversationId === undefined || args.conversationId === null
          ? null
          : String(args.conversationId),
      ) as T;
    case 'ask_tool_decision':
      // `AiService::decide`. This harness's `ask_send` streams canned text and calls no tool, so
      // nothing is ever waiting — and Rust answers a click on nothing with `false`, not an error.
      return false as T;
    case 'ask_attachment':
      if (!aiOn()) throw new Error(AI_OFF);
      return askAttachment(args) as T;
    // Never refused, Ask off included: it reads whether the model is here, and sends nothing.
    case 'ask_on_device_status':
      return onDeviceStatus(args.takeNotice === true) as T;
    case 'ask_open_settings_pane': {
      const pane = String(args.pane ?? '');
      if (pane !== 'appleIntelligence' && pane !== 'translationLanguages') {
        throw new Error(`mock IPC: ask_open_settings_pane — '${pane}' is not a pane Dibs opens`);
      }
      // A browser tab has no System Settings to open; the call is the record.
      console.info(`[mock ipc] ask_open_settings_pane -> ${pane}`);
      return undefined as T;
    }
    // Behind Ask's switch, as Rust's capture is; `null` is nothing to offer. `fresh` starts an
    // opening's read in Rust; this harness has one capture, set by `__setAskSelection`, for both.
    case 'ask_selection':
      // `ai::selection::read`'s refusals, in its order, as Rust's (§1.5): Ask off, the Selection
      // switch off, capture paused, Dibs itself in front, a refused app, a password field.
      if (!aiOn() || settings['ai.readSelection'] === false || settings['clipboard.capturePaused'] === true) return null as T;
      if (mockSelection !== null && (isOwnApp(mockSelection.bundleId) || mockSelectionSecure || selectionAppRefused(mockSelection.bundleId))) return null as T;
      return mockSelection as T;
    case 'ask_verb':
      return askVerb(args) as T;
    case 'list_conversations':
      return listConversations(String(args.query ?? ''), Number(args.limit ?? 50), args.questionsOnly === true) as T;
    case 'conversations_citing_clip':
      return threadsCitingClip(conversations, String(args.clipId)) as T;
    case 'delete_conversation': {
      // `true` if there was one, `false` if already gone — `conversations::delete`'s answer.
      const before = conversations.length;
      conversations = conversations.filter((candidate) => candidate.id !== String(args.id));
      return (conversations.length < before) as T;
    }
    case 'get_conversation': {
      // `Ok(None)` for an id that is gone, not an error — `load` answers `Option`, and
      // a thread deleted from under a resume is a race rather than a failure.
      //
      // **The shape is `LoadedConversation`**: `{ conversation, messages }`, nested,
      // because that is what `store::conversations::load` serialises. This was the one
      // double that said so; the others, and the surface's own type, answered a flat
      // `Conversation`, so a resumed thread lost its id against the real binary while
      // every test passed. `askIpc.getConversation` unwraps it now, and
      // `src/ipc/wireShapes.test.ts` holds all of them to the shape Rust sends.
      const found = conversations.find((candidate) => candidate.id === String(args.id));
      if (!found) return null as T;
      const { messages, ...conversation } = found;
      return { conversation, messages } as T;
    }
    case 'list_saved_prompts':
      return savedPrompts as T;

    case 'clear_history': {
      // `keep_pinned: bool` in Rust — no `Option`, no serde default. Guessing here
      // would let a caller that omits it pass in the harness and fail against the
      // binary, and the wrong guess destroys named credentials. So: no guess.
      if (typeof args.keepPinned !== 'boolean') {
        throw new Error(
          'mock IPC: clear_history — keepPinned is required and must be a boolean',
        );
      }
      const going = (args.keepPinned ? clips.filter((c) => !c.pinned) : clips).map((c) => c.id);
      return discard(going) as T;
    }
    // ── Apple Shortcuts (`src-tauri/src/shortcuts/`, `./mockShortcuts.ts`) ──
    case 'shortcuts_status':
    case 'shortcuts_search':
    case 'shortcuts_run':
    case 'shortcuts_cancel':
    case 'shortcuts_paste':
    case 'shortcuts_copy':
    case 'shortcuts_stop_verbs':
      // `!= false`, as Rust reads it: on as shipped (`shortcuts::enabled`).
      return mockShortcuts(cmd, args, settings['shortcuts.enabled'] !== false) as T;
    // ── Calendar & Reminders (`src-tauri/src/agenda/`, `./mockAgenda.ts`) ──
    case 'agenda_preview':
    case 'agenda_run':
    case 'agenda_peek':
    case 'agenda_undo':
    case 'agenda_access':
      return mockAgenda(cmd, args, {
        enabled: settings['agenda.enabled'] !== false,
        asYouType: settings['agenda.readAsYouType'] === true,
      }) as T;
    // ── The Obsidian vault (`src-tauri/src/vault/`, `./mockVault.ts`) ─────
    case 'vault_status':
    case 'vault_search':
    case 'vault_open':
    case 'vault_open_link':
    case 'vault_link':
    case 'vault_templates':
    case 'vault_append_clip':
    case 'vault_create_from_clip':
    case 'vault_choose_folder':
    case 'vault_rebuild':
    case 'vault_erase_index':
    case 'vault_notes_migrate':
      return mockVault(cmd, args, (id) => {
        const clip = requireClip(id, cmd);
        // Rust's `vault::commands::clip_text`: a hidden clip is never written to the vault, nor one
        // Ask never reads (`UNCERTAIN_TO_VAULT`; the bug hunt).
        if (isHidden(clip)) throw new Error('a hidden clip is never written to the vault');
        if (uncertainInMock(clip)) throw new Error(UNCERTAIN_TO_VAULT);
        return clip.previewText;
      }) as T;
    // ── Sync across your Macs (`src-tauri/src/sync/commands.rs`, `./mockSync.ts`) ─────
    case 'sync_status':
    case 'sync_set_enabled':
    case 'sync_choose_folder':
    case 'sync_set_folder':
    case 'sync_recovery_code':
    case 'sync_join':
    case 'sync_now':
    case 'sync_pause':
    case 'sync_erase_synced_data':
    case 'sync_lost_mac':
    case 'sync_start_here':
    case 'sync_check_key':
    case 'sync_copy_recovery_code':
    case 'sync_dismiss_note':
    case 'sync_retry_erase':
    case 'sync_forget_mac':
    case 'sync_folder_choices':
    case 'sync_check_folder':
    case 'sync_remove_copy':
    case 'sync_upload_size':
    case 'sync_dismiss_left':
    case 'sync_follow_key':
      return mockSync<T>(cmd, args);
    // ── Boards (`src-tauri/src/boards/`, `./mockBoards.ts`) ──────────────────────────
    case 'boards_list':
    case 'board_create':
    case 'board_rename':
    case 'board_move':
    case 'board_delete':
    case 'board_undo_delete':
    case 'board_clips':
    case 'board_add':
    case 'board_remove':
    case 'board_restore_member':
    case 'board_move_clip':
    case 'boards_for_clip':
      // The live history: a clip in the delete window is held apart from `clips`, so it is on no
      // board's list until ⌘Z puts it back, as in Rust.
      return mockBoards(cmd, args, { clips: () => clips }) as T;
    // ── Snippets (`src-tauri/src/snippets/`, `./mockSnippets.ts`) ────────────────────
    case 'snippets_list':
    case 'snippet_get':
    case 'snippet_create':
    case 'snippet_from_clip':
    case 'snippet_update':
    case 'snippet_set_secret':
    case 'snippet_delete':
    case 'snippet_undo_delete':
    case 'snippet_check':
    case 'snippet_preview':
    case 'snippet_paste':
    case 'snippet_copy':
      return mockSnippets(cmd, args, { clips: () => clips, excludedApps }) as T;
    // ── System Settings (`src-tauri/src/settings_panes/`, `./mockSettingsPanes.ts`) ─────────
    // Settings › Privacy's facts (`privacy::facts`, `./mockPrivacy.ts`): the generated fixture.
    case 'privacy_facts':
      return mockPrivacyFacts() as T;
    case 'settings_panes_status':
    case 'settings_panes_search':
    case 'settings_panes_open':
    case 'settings_panes_copy_link':
    case 'settings_panes_icon':
      // `!= false`, as Rust reads it: on as shipped (`settings_panes::enabled`).
      return mockSettingsPanes(cmd, args, settings['launcher.systemSettings'] !== false) as T;
    // ── Import and export (`src-tauri/src/import/`, `src-tauri/src/export/`, `./mockTransfer.ts`) ──
    case 'import_sources':
    case 'import_from':
    case 'import_choose_folder':
    case 'undo_import':
    case 'transfer_cancel':
    case 'export_history':
      // `import::commands::refuse_while_paused`: an import is refused while capture is paused.
      return mockTransfer(cmd, args, keepDeletedForDays(), settings['clipboard.capturePaused'] === true) as T;
    // ── Measurement mode (`src-tauri/src/measure.rs`) ────────────────────────────────
    // A browser tab is never a launch being measured: no `DIBS_MEASURE` reaches it, so the page
    // installs no listener (`surfaces/clipboard/measure.ts`) and never sends a mark. A mark sent
    // anyway is refused as Rust refuses it while off, so a stray caller fails here too (§1.5).
    case 'measure_enabled':
      return false as T;
    case 'measure_mark':
      throw new Error('measurement mode is off: Dibs was not started with DIBS_MEASURE set');
    default:
      throw new Error(
        `mock IPC: unhandled command '${cmd}'. Add it to src/ipc/mock.ts so the browser ` +
          `dev harness stays in sync with the real backend.`,
      );
  }
}
