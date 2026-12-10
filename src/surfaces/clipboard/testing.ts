/**
 * Test doubles for the clipboard surface.
 *
 * Not a `*.test.ts` file, so vitest does not collect it — it is the module that
 * `vi.mock('../../ipc/client')` swaps in. It reimplements the IPC boundary's
 * *shape* (`invoke` / `onEvent` / `emitMock` / `isTauri`) rather than the mock
 * backend's behaviour, so a test can pin the exact clips, settings and failures
 * it is about instead of asserting against 999 shared fixtures.
 *
 * `src/ipc/mock.ts` stays the harness for `npm run dev:web`; this is for
 * assertions.
 *
 * ## The action and stack commands
 *
 * `list_actions`, `run_action` and `stack_*` do not exist in Rust yet (P3
 * streams F and G's report lists the signatures). They are answered here for the
 * same reason the surface calls them at all: the ⌘K overlay is mounted *inside*
 * this surface, so a test about the overlay is a test about this component. The
 * stack below is a puppet — `src-tauri/src/stacks.rs` is the specification and
 * its tests are the proof. A test that wants the pre-Rust behaviour instead puts
 * the command in `fake.unimplemented`, which is exactly what the native app does
 * today.
 */
import settingsSchemaFixture from '../../fixtures/settings-schema.json';
import privacyFactsFixture from '../../fixtures/privacy-facts.json';
import type {
  Answer,
  CaptureRefusal,
  Clip,
  ClipFlavor,
  DatabaseDamage,
  DatabaseRecovery,
  DeleteOutcome,
  FileHit,
  HistoryTrimmedPayload,
  HotkeyConflict,
  InstanceNotice,
  LatchedTarget,
  Note,
  NoteSummary,
  UpdateStatus,
} from '@dibs/api';
import type { ActionDescriptor, ActionResult, StackApplied, StackState } from '../actions/types';
import type {
  AiProviderInfo,
  AskSelection,
  AskVerbResult,
  ConversationSummary,
  LoadedConversation,
  OnDeviceStatus,
  SavedPrompt,
} from '../ask/types';
import type { AppInfo } from './appIpc';
import type { LauncherRow } from './launcherIpc';
import type { VaultHit, VaultStatus, VaultTemplate, VaultWrite } from './vaultIpc';
// A leaf module with no imports of its own, deliberately: importing this from
// `launcherIpc` instead would be `testing.ts` → `launcherIpc` → `ipc/client` →
// `testing.ts`, and that cycle hangs vitest before the first test reports.
import { clearAppIconCache } from './appIconCache';
import { clipByteSize } from './format';
import type { SemanticResults } from './recallIpc';
import type { AgendaAnswer, AgendaPreview } from './agenda/agendaIpc';
// Boards and snippets (`boards/`, `snippets/`): the browser harness's in-memory copies, over
// `fake.clips` — leaf modules with type-only imports, so no cycle through `ipc/client`.
import { eraseHeldMockBoards, forgetMockBoards, heldMockBoards, mockBoards, resetMockBoards } from '../../ipc/mockBoards';
import { eraseHeldMockSnippets, forgetMockSnippets, heldMockSnippets, mockSnippets, resetMockSnippets } from '../../ipc/mockSnippets';
import { imageNoteTitle, lineCount, mockImageText } from '../../ipc/mockImageText';
import { mockSettingsPanes, mockSettingsPanesOpened, resetMockSettingsPanes } from '../../ipc/mockSettingsPanes';
// The leaf module, never `settingsPanesIpc`: that imports `ipc/client`, which is this file (`paneIconCache.ts`).
import { clearPaneIcons } from './settingsPanes/paneIconCache';
import type { ShortcutOutcome, ShortcutRow } from './shortcuts/shortcutsIpc';
// A leaf module with no imports of its own, so no cycle through `ipc/client`.
import { CLIP_LINK, FILE_LINK } from '../ask/links';

/**
 * Ask AI's switch, as Rust reads it (`ai::enabled`): only a stored `true` is on. Shared by the
 * arms that must refuse what the backend refuses while it is off — a double that offered
 * "Ask AI about this" to a fresh install would let a test pass that the binary fails.
 */
function aiOn(): boolean {
  return fake.settings['ai.enabled'] === true;
}

/**
 * `stickies::commands::refuse_unless_on`: every command that makes a sticky refuses while Stickies
 * are off, as Rust does — a fake that made one would let a test pass on a door production shuts.
 */
function refuseUnlessStickiesOn(): void {
  if (fake.settings['stickies.enabled'] === false) {
    throw new Error('Stickies are off — Settings › General › Keep notes on screen as stickies turns them on.');
  }
}

/** `ai::is_ai_verb` — the `ai` namespace. */
function isAiVerb(id: string): boolean {
  return id.split('.')[0] === 'ai' && id.includes('.');
}

/** `AiError::Disabled`'s message, verbatim. */
const AI_OFF = 'Ask AI is turned off (ai.enabled). Turn it on in Settings → Ask.';

/** The apps the user keeps out of sync (`sync.excludeApps`), from `fake.settings`. */
function fakeExcludedApps(): string[] {
  const apps = fake.settings['sync.excludeApps'];
  return Array.isArray(apps) ? apps.filter((app): app is string => typeof app === 'string') : [];
}

/**
 * One `paste_clip`, as the board would show it.
 *
 * The mirror of `MockPaste` in `src/ipc/mock.ts`, so a claim proved against one
 * double reads the same way against the other.
 */
export interface FakePaste {
  readonly id: string;
  /**
   * `plain: Option<bool>` (`src-tauri/src/ipc/commands.rs:344`) — three states on
   * the wire, and absent is kept apart from `false` because `DIBS-095` criterion 4
   * turns on that distinction for `keepOpen`.
   */
  readonly plain: boolean | undefined;
  /** The flavours written. `plain: true` writes only plain text (`commands.rs:382-392`). */
  readonly flavors: readonly ClipFlavor[];
  /** `keepOpen` as received — recorded, not obeyed. See the `paste_clip` arm. */
  readonly keepOpen: boolean | undefined;
  /** Whether the surface was hidden, which `behavior.keepOpenAfterPaste` decides (`commands.rs:414-420`). */
  readonly surfaceHidden: boolean;
}

export interface IpcCall {
  cmd: string;
  args: Record<string, unknown>;
}

type Handler = (payload: unknown) => void;

const listeners = new Map<string, Set<Handler>>();

/** Two clip actions, which is enough for the overlay to have a list at all. */
function defaultFakeActions(): ActionDescriptor[] {
  return [
    { id: 'text.trim', title: 'Trim whitespace', kind: 'clip' },
    { id: 'case.upper', title: 'UPPERCASE', kind: 'clip', appliesToKinds: ['text'] },
    // The two verbs that open a *view* rather than rewriting text. Present here because
    // the seam worth testing on this side is "the panel ran it and a view appeared" —
    // whether the registry offers them on the right kinds is Rust's claim, asserted by
    // `the_view_verbs_are_offered_on_exactly_the_kinds_they_are_for`.
    {
      id: 'image.fullscreen',
      title: 'View image full size',
      kind: 'clip',
      appliesToKinds: ['image'],
    },
    { id: 'ai.ask', title: 'Ask AI about this', kind: 'clip' },
    // The launcher's verbs. In the catalogue like everything else, and kept off a clip's
    // panel by `kind: 'app'` alone — which is the property worth having them here for:
    // if the kind gate broke, "Move to Trash" would appear under a copied paragraph.
    { id: 'app.reveal', title: 'Reveal in Finder', kind: 'app' },
    { id: 'app.info', title: 'Show size and version', kind: 'app' },
    { id: 'app.trash', title: 'Move to Trash', kind: 'app', destructive: true },
    // The openers — the answer to "how do i access files/folders, go to links, go to urls".
    // Here so a surface test can assert that a `file` clip has verbs at all, which it did not
    // until `actions::openers` shipped.
    { id: 'file.reveal', title: 'Reveal in Finder', kind: 'clip', appliesToKinds: ['file'] },
    { id: 'url.open', title: 'Open link', kind: 'clip', appliesToKinds: ['url', 'email'] },
  ];
}

/**
 * Applications, as `list_apps` returns them — and as `list_actions` returns them
 * once a filter is typed.
 *
 * Three, and one of them shares a prefix with another, so "sa" is a real ranking
 * question rather than a single hit. Deliberately still three: `list_apps` now answers
 * an empty filter with all of them, so every existing assertion about *how many* rows a
 * query produces is an assertion about this fixture's size. A larger default would have
 * rewritten those tests silently — `manyFakeApps` is how a test asks for a long list.
 */
export function defaultFakeApps(): LauncherRow[] {
  return [
    { id: 'app.safari', title: 'Safari', icon: 'app', source: 'discovered', keywords: [] },
    { id: 'app.slack', title: 'Slack', icon: 'app', source: 'discovered', keywords: ['Slack Beta'] },
    { id: 'app.sublime-text', title: 'Sublime Text', icon: 'app', source: 'discovered', keywords: [] },
  ];
}

/**
 * `count` applications with distinct, predictable names — a list longer than a viewport.
 *
 * For the two claims only a long list can carry: that `VirtualList` mounts a window
 * rather than the list, and therefore that icons are fetched for rows a person can see
 * and not for the rest. Numbered rather than named so a test can say exactly which row
 * is beyond the window: `Browser 0` … `Browser N-1`, zero-padded so the titles sort the
 * same way as the indices and a `toContain` assertion cannot pass on a prefix.
 *
 * Titles carry no digit a one-letter filter would reach by accident — `Browser` shares
 * no first letter with `Safari`, `Slack` or `Sublime Text` — so a test may append this
 * to `defaultFakeApps()` without disturbing what the `s` queries match.
 */
export function manyFakeApps(count: number): LauncherRow[] {
  const width = String(count - 1).length;
  return Array.from({ length: count }, (_unused, i) => {
    const label = String(i).padStart(width, '0');
    return {
      id: `app.browser-${label}`,
      title: `Browser ${label}`,
      icon: 'app',
      source: 'discovered',
      keywords: [],
    };
  });
}

/**
 * What `app_info` reports about the build, minus the count.
 *
 * A function rather than a shared object literal, because `resetFake` has to hand out
 * a *fresh* copy: a test that reaches into `fake.appInfo` to blank `buildLabel` would
 * otherwise leave the next test asserting against its edit.
 *
 * The values are deliberately **not** the shipped ones. `buildLabel` carries a
 * different build number and sha from anything a real build produces, so a screenshot
 * or a failing assertion from this double can never be mistaken for the app, and
 * `builtAt` is inside the fixture clock's week — the same reason `src/ipc/mock.ts`
 * answers `0.1.0-dev` rather than `0.1.0`.
 */
function defaultFakeAppInfo(): Omit<AppInfo, 'clipCount' | 'totalBytes'> {
  return {
    name: 'Dibs',
    version: '0.1.0',
    buildLabel: 'build 00007 · abc1234 · uncommitted',
    builtAt: '2026-09-16 10:00',
    logPath: '/Users/test/Library/Logs/Dibs/dibs.log',
  };
}

/**
 * What `update_status` answers on an ordinary launch: nothing checked yet, nothing on offer.
 *
 * The banner is conditional on an offer, so this default is what every other test in the
 * hub asserts against without saying so — exactly as `hotkeyConflicts: []` is.
 */
export function defaultFakeUpdateStatus(): UpdateStatus {
  return {
    currentVersion: '0.1.0',
    automatic: true,
    checking: false,
    lastCheck: null,
    available: null,
    install: { state: 'idle' },
    installed: null,
    installBlocker: null,
    dismissed: false,
  };
}

export const fake = {
  clips: [] as Clip[],
  /**
   * The delete window, as `store::trash` keeps it: each held clip with the batch it left in
   * and where it sat. `undo_delete` puts the newest batch back where it was, latest removal
   * first, so a test that refetches sees the list it had. A hidden clip is never held — Rust
   * erases it at once — and a double that let ⌘Z restore one would pass a test against the
   * one undo the product refuses.
   */
  trash: [] as { clip: Clip; batch: number; index: number }[],
  /**
   * How many clips of a batch one ⌘Z may put back before the history's limits are reached —
   * `store::trash::fitting`, reduced to a number a test sets. `null` is "no limit in the way".
   * The rest of the batch stays in `trash`, as the store leaves it held under its stamp.
   */
  undoRoom: null as number | null,
  settings: {} as Record<string, unknown>,
  accessibilityGranted: true as boolean,
  /**
   * The active layout's name when it has no `v` on any key; `null` when it has one.
   *
   * The second reason paste-back can fail, and the one no permission fixes —
   * `com.apple.keylayout.Turkmen` ships with macOS and the Turkmen alphabet has no `v`.
   * Modelled separately from `accessibilityGranted` because a machine can be both, and a
   * double that could only be one of them would make the precedence untestable.
   */
  layoutWithoutV: null as string | null,
  /**
   * What `paste_clip` resolves with: `null` for a whole paste, a sentence for one that went out
   * without part of the clip — a screenshot whose TIFF macOS no longer rebuilds exactly
   * (`capture::rebuild::STALE_WARNING`), which the surface must put on screen (§1.1).
   */
  pasteWarning: null as string | null,
  /**
   * The macOS version `permissions_state` answers as — and therefore whether the
   * pasteboard read is gated.
   *
   * There is no separate `pasteboardGated` flag on purpose. In Rust the gate is a
   * predicate over this one number and nothing else:
   * `major > 15 || (major == 15 && minor >= 4)`
   * (`src-tauri/src/platform/macos/permissions.rs:85-88`), read together with the
   * version by one command (`src-tauri/src/ipc/commands.rs:551-557`). A fake with
   * two independent fields could answer `{ pasteboardGated: false, osVersion:
   * '26.6' }`, which is a report **no Mac produces** — and `src/ipc/mock.ts` used
   * to answer exactly that. `'15.3'` is the OS with no such gate, which is what
   * `DIBS-407` criterion 3's two-row pane is about.
   */
  osVersion: '26.6',
  /** The ⌘K registry, as an unfiltered `list_actions` would return it. */
  actions: defaultFakeActions(),
  /**
   * Installed applications — what `list_apps` browses, and what a *filtered*
   * `list_actions` adds to the registry.
   *
   * Separate from `actions` because that is what Rust does: the ⌘K catalogue fetch is
   * registry-only, and an application reaches *that* surface only on the ranked path and
   * only for a non-empty filter (`actions/apps.rs`, `actions/ranking.rs`). A fake that
   * answered both calls with one list would let the palette pass here while burying its
   * six verbs under six hundred bundles in the app.
   *
   * It is read by **three** arms, which is why rows of both `source` kinds live in one
   * array: `list_actions` returns all of it on a match, `list_apps` returns only the
   * `discovered` rows (`browse()` reads the application snapshot and cannot see a verb),
   * and `get_app_icon` refuses anything that is not `discovered`.
   */
  apps: defaultFakeApps(),
  /**
   * Real bundle icons by application id, as `get_app_icon` returns them.
   *
   * **Empty by default, and that is the interesting default.** `None` is an ordinary
   * answer in Rust — a `.app` need not carry an icon AppKit will rasterise — so the
   * common case is a row drawing its own glyph, and every assertion about an application
   * row has to hold without a picture. A test that wants the arrival path puts a
   * `data:image/…` URL in here, exactly as `clipImages` works for a clip's preview.
   */
  appIcons: {} as Record<string, string>,
  /**
   * Rust's `applies_to` for a verb, where it is stricter than the kinds the descriptor declares
   * — "Sort lines" prefers text and refuses a one-line clip. Absent, a verb applies to the kinds
   * it declares (any clip when it declares none). Read only by `list_actions` with a clip, the
   * ranked path, which is where Rust applies the real predicate.
   */
  appliesTo: {} as Record<string, (clip: Clip) => boolean>,
  /** What `run_action` resolves with. */
  actionResult: { type: 'none' } as ActionResult,
  /** Clip ids in mark order, and the index the next drain would paste. */
  stack: { items: [] as string[], next: 0 },
  /** Full-resolution preview images by clip id, as `get_clip_image` returns them. */
  clipImages: {} as Record<string, string>,
  /**
   * What `app_info` reports about the build.
   *
   * `clipCount` is *not* here: the real command runs `SELECT COUNT(*) FROM clips`,
   * so it is derived from `fake.clips` below. A settable number would let a test
   * assert an About panel showing 40 clips over a store holding two.
   */
  appInfo: { ...defaultFakeAppInfo() } as Omit<AppInfo, 'clipCount' | 'totalBytes'>,
  /** The byte budget's notice as `store::clips::TrimLedger` holds it; `null` for none. */
  historyTrim: null as HistoryTrimmedPayload | null,
  /** `forget_notice`: clips a launch erased to finish a quit's cut-short erase; taken once. */
  forgetNotice: null as number | null,
  /** `clear_notice`: clips a launch cleared to finish a cut-short Clear; taken once. */
  clearNotice: null as number | null,
  /**
   * QuickNotes, as `store::notes` holds them: whole notes, previews derived on the
   * way out. A store of previews could not answer `get_note`, and the editor is the
   * half of Notes mode most worth asserting on.
   */
  notes: [] as Note[],
  /** The notes that are stickies (`stickies/`): only which, as the hub asks only that. */
  stickies: new Set<string>(),
  /**
   * Learned query preferences, keyed by normalised query.
   *
   * Empty is the ordinary case — nothing has been learned — and every list must be correct
   * without it, because latching only refines an order that is already right.
   */
  latches: {} as Record<string, LatchedTarget[]>,
  /**
   * Saved AI conversations, as `list_conversations` returns them.
   *
   * Empty by default, and that is the shipped default too: a build where no provider has
   * been configured has none, so every list has to be correct without them.
   */
  conversations: [] as ConversationSummary[],
  /** `conversations_citing_clip`'s answers by clip id; a clip not named here is cited by none. */
  conversationsCitingClip: {} as Record<string, number>,
  /** `shell_runs_given_clip` reports all attributable ids and how many still have output. */
  shellRunsGivenClip: {} as Record<string, { runIds: string[]; newlyMasked: number }>,
  /**
   * Global accelerators the OS refused.
   *
   * Empty by default, because that is the working install — and the banner is
   * conditional on it, so every other test in this file asserts against a window with no
   * banner in it without saying so.
   */
  hotkeyConflicts: [] as HotkeyConflict[],
  /**
   * What `answer_query` returns for a query, by the trimmed query — an `Answer`, or a function for
   * one that changes between asks (a fetch that lands). Anything else falls to the arithmetic
   * the fake does itself, then to `null`.
   */
  answers: {} as Record<string, Answer | (() => Answer | null)>,
  /** Every value `paste_answer` was asked to paste, in order. */
  answerPastes: [] as string[],
  /**
   * A pane Rust is holding for the window until it can listen — the first-run Tour — or `null`.
   * `take_pending_pane` hands it over once and clears it, as `PendingPane::take` does.
   */
  pendingPane: null as string | null,
  /**
   * Which build is running when it is not the one asked for (`instance.rs`), or `null` —
   * every ordinary launch, and so the default every other test asserts against.
   */
  instanceNotice: null as InstanceNotice | null,
  /**
   * A quarantined database, or `null` — which is every ordinary launch and therefore the
   * default every other test in this file asserts against without saying so.
   */
  databaseRecovery: null as DatabaseRecovery | null,
  /** Damage found while this session ran, or `null` — every ordinary session. */
  databaseDamage: null as DatabaseDamage | null,
  /** What `update_status` answers; `check_for_updates` answers `updateAfterCheck` if set. */
  updateStatus: defaultFakeUpdateStatus(),
  /** The status a `check_for_updates` produces, or `null` to leave `updateStatus` as it is. */
  updateAfterCheck: null as UpdateStatus | null,
  /**
   * A copy refused for its size, or `null` — every ordinary session. `dismiss_capture_refusal`
   * clears it only when the `id` it is sent matches, as the Rust slot does.
   */
  captureRefusal: null as CaptureRefusal | null,
  /**
   * AI providers, as `list_ai_providers` reports them.
   *
   * Empty by default — a fresh install with no key — so Ask shows its key prompt. A test
   * that needs the composer calls `withAiProvider()`.
   */
  aiProviders: [] as AiProviderInfo[],
  /** Ask's saved prompts, as `list_saved_prompts` reports them. None by default. */
  savedPrompts: [] as SavedPrompt[],
  /**
   * The frontmost application's selection, as text — what `ask_selection` answers with no
   * application named, or `null` for none. The shorthand most tests want; `selection` below names
   * the application too.
   */
  selectedText: null as string | null,
  /**
   * What `ask_selection` answers, when a test names the application; otherwise it is built from
   * `selectedText` with none. The gates (Ask on, not an ignored app…) are Rust's, and the one this
   * double keeps is Ask off, which reads nothing.
   */
  selection: null as AskSelection | null,
  /**
   * What `ask_on_device_status` answers. `null` — the default — rejects, as a binary without the
   * command does, so every screen that draws the state draws nothing in a test not about it.
   */
  onDevice: null as OnDeviceStatus | null,
  /** The one-time notice, handed to the first `takeNotice: true` read and then gone, as Rust's is. */
  onDeviceNotice: null as string | null,
  /**
   * What `ask_verb` resolves with, by verb; a verb not named here starts, titled as Rust titles it.
   * The answer then streams as a test emits it, exactly like `ask_send`.
   */
  verbResults: {} as Partial<Record<'rewrite' | 'summarise' | 'translate', AskVerbResult>>,
  /** What `push_clip` says happened to the clipboard and history. */
  pushClipOutcome: {
    copied: true,
    kept: true,
    message: 'Copied and kept in your history.',
  },
  /** What `copy_image_text` says happened after Vision found one or more lines. */
  imageCopyOutcome: {
    lines: 1,
    outcome: {
      copied: true,
      kept: true,
      message: 'Copied and kept in your history.',
    },
  },
  /**
   * What each `paste_clip` wrote to the board, oldest first.
   *
   * `calls` answers *what the renderer sent*; this answers *what the command did*,
   * and the two are different questions. `callsTo('paste_clip')[0].args.plain` is
   * an assertion about `ClipboardSurface.tsx`, not about a paste: this arm dropped
   * `plain` entirely, so a plain paste and a styled one were indistinguishable
   * here and the only thing a test could read back was the argument it had just
   * sent.
   */
  pastes: [] as FakePaste[],
  /** What each `paste_text` wrote to the board, oldest first — an Ask answer has no clip id. */
  pastedTexts: [] as string[],
  /**
   * The Ask turns a test has finished (`ai:done` through `emitMock`), by their wire name: Rust
   * keeps each finished answer under its turn and `paste_text` pastes only from one
   * (`ai::answered`), so the fake refuses a paste that names no finished turn.
   */
  finishedTurns: new Set<string>(),
  /**
   * What `semantic_search` answers — the "by meaning" group (`recall/hybrid.rs`). Empty by
   * default, which is what Rust answers with no sentence model and nothing the words missed.
   */
  meaning: { matches: [], filters: [] } as SemanticResults,
  /** Commands that reject, mapped to the message they reject with. */
  failures: new Map<string, string>(),
  /** Commands with no implementation at all, as the real mock backend does. */
  unimplemented: new Set<string>(),
  /**
   * Commands whose answer waits for a promise the test settles — a source landing late. Hold one
   * with `holdCommand`, which returns the release.
   */
  holds: new Map<string, Promise<void>>(),
  calls: [] as IpcCall[],
  /**
   * The Obsidian vault (`src-tauri/src/vault/commands.rs`). The default is what a Mac with no
   * vault answers — `state: 'none'` — so a test that is not about the vault never sees one.
   */
  vault: defaultFakeVault(),
  /**
   * Apple Shortcuts and the calendar (`src-tauri/src/shortcuts/`, `src-tauri/src/agenda/`). Inert by
   * default — no shortcut matches and no text is a calendar question — so a test that is not about
   * them never sees a row of theirs.
   */
  miniApps: defaultFakeMiniApps(),
  /**
   * `/` and `~` in the field (`src-tauri/src/files.rs`): the rows every `files_search` answers, and
   * every `files_open` as Rust received it. Rust reveals a row marked `reveals` even on ↵.
   */
  files: defaultFakeFiles(),
  /**
   * System Settings (`src-tauri/src/settings_panes/`). Inert by default — no pane matches — so a test
   * that is not about them never sees a row of theirs. `live` answers from the harness's small
   * catalogue (`ipc/mockSettingsPanes.ts`) instead; `opened` is every URL Rust would have opened.
   */
  settingsPanes: defaultFakeSettingsPanes(),
};

function defaultFakeSettingsPanes() {
  /** `building`: the first catalogue is still being read — every answer says `ready: false`. */
  return { live: false, opened: mockSettingsPanesOpened, building: false };
}

function defaultFakeFiles() {
  return {
    hits: [] as FileHit[],
    /** Rows by the exact `query` asked, for a test that moves through folders; else `hits`. */
    byQuery: {} as Record<string, FileHit[]>,
    opened: [] as { readonly path: string; readonly reveal: boolean }[],
    /** Every `files_op` request, as sent (`files/commands.rs`). */
    ops: [] as Record<string, unknown>[],
    /** What a `files_op` answers, by its `op`; `done` with nothing to say otherwise. */
    opResults: {} as Record<string, unknown>,
    /** `ask_attachment` kind `file`: the text Rust would read, by path. */
    attachments: {} as Record<string, string>,
    /** Paths whose contents are in the cloud: `ask_attachment` refuses them without `download`. */
    inCloud: [] as string[],
    /** The cloud files an `ask_attachment` with `download` read — downloaded, in Rust. */
    downloaded: [] as string[],
  };
}

/**
 * A configured provider with one model, so Ask draws its composer.
 *
 * Ask shows a key prompt when nothing is configured, and that is the right default for every
 * other test — so a test that needs the composer says so explicitly by calling this.
 */
export function withAiProvider(): void {
  fake.aiProviders = [
    {
      id: 'anthropic',
      name: 'Anthropic',
      configured: true,
      keyStored: true,
      requiresKey: true,
      local: false,
      endpointObjection: null,
      models: [
        { id: 'claude-opus-5', label: 'Claude Opus 5', provider: 'anthropic', local: false },
      ],
      error: null,
    },
  ];
}

/** `answer_query`'s answer: a canned one for the query, else the fake's arithmetic, else `null`. */
function fakeAnswer(query: string): Answer | null {
  const q = query.trim();
  const canned = fake.answers[q];
  if (canned !== undefined) {
    const answer = typeof canned === 'function' ? canned() : canned;
    return answer === null ? null : { ...answer, query: q };
  }
  const text = simpleArithmetic(q);
  if (text === null) return null;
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
  };
}

/** `2+2`, `10 / 4`: the one shape the fake answers on its own, as calc would display it. */
function simpleArithmetic(q: string): string | null {
  const m = /^(-?\d+(?:\.\d+)?)\s*([+\-*/])\s*(-?\d+(?:\.\d+)?)$/.exec(q);
  if (!m) return null;
  const a = Number(m[1]);
  const b = Number(m[3]);
  const value =
    m[2] === '+' ? a + b : m[2] === '-' ? a - b : m[2] === '*' ? a * b : b === 0 ? null : a / b;
  return value === null || !Number.isFinite(value) ? null : String(value);
}

/** Hold every answer to `cmd` until the returned function is called. */
export function holdCommand(cmd: string): () => void {
  let release = () => {};
  fake.holds.set(
    cmd,
    new Promise<void>((resolve) => {
      release = () => {
        fake.holds.delete(cmd);
        resolve();
      };
    }),
  );
  return () => release();
}

/** A vault for the tests that want one: 3 notes, 2 conflict copies, wikilinks. */
export function fakeVaultStatus(over: Partial<VaultStatus> = {}): VaultStatus {
  return {
    enabled: true,
    state: 'ready',
    root: '/Users/me/src/obsidianvault',
    name: 'obsidianvault',
    source: 'auto',
    notes: 3,
    conflicts: 2,
    conflictPaths: ['a.sync-conflict-1.md', 'b.sync-conflict-2.md'],
    tooLarge: 0,
    lastScanMs: 12,
    watching: true,
    dataless: 0,
    otherVault: null,
    useMarkdownLinks: false,
    daily: null,
    message: null,
    ...over,
  };
}

function defaultFakeVault() {
  return {
    status: fakeVaultStatus({ state: 'none', root: null, name: null, source: null, notes: 0, conflicts: 0, conflictPaths: [] }),
    hits: [] as VaultHit[],
    templates: [] as VaultTemplate[],
    /**
     * A note's text as Rust's `Vault::attachment` reads it for `@vault` and ⌘↵, by path; `null`
     * for a note marked private, which it refuses.
     */
    texts: {} as Record<string, string | null>,
    /** Every write a test made, by command, as Rust would have received it. */
    writes: [] as IpcCall[],
    opened: [] as string[],
  };
}

export function resetFake(): void {
  fake.clips = [];
  fake.answers = {};
  fake.answerPastes = [];
  fake.trash = [];
  fake.undoRoom = null;
  fake.settings = {};
  fake.accessibilityGranted = true;
  fake.layoutWithoutV = null;
  fake.pasteWarning = null;
  fake.osVersion = '26.6';
  fake.pastes = [];
  fake.pastedTexts = [];
  fake.actions = defaultFakeActions();
  fake.apps = defaultFakeApps();
  fake.appIcons = {};
  fake.appliesTo = {};
  fake.actionResult = { type: 'none' };
  fake.stack = { items: [], next: 0 };
  fake.clipImages = {};
  fake.appInfo = { ...defaultFakeAppInfo() };
  fake.historyTrim = null;
  fake.forgetNotice = null;
  fake.clearNotice = null;
  fake.notes = [];
  fake.stickies = new Set();
  fake.latches = {};
  fake.conversations = [];
  fake.conversationsCitingClip = {};
  fake.shellRunsGivenClip = {};
  fake.hotkeyConflicts = [];
  fake.pendingPane = null;
  fake.instanceNotice = null;
  fake.databaseRecovery = null;
  fake.databaseDamage = null;
  fake.captureRefusal = null;
  fake.updateStatus = defaultFakeUpdateStatus();
  fake.updateAfterCheck = null;
  fake.aiProviders = [];
  fake.savedPrompts = [];
  fake.selectedText = null;
  fake.selection = null;
  fake.onDevice = null;
  fake.onDeviceNotice = null;
  fake.verbResults = {};
  fake.pushClipOutcome = {
    copied: true,
    kept: true,
    message: 'Copied and kept in your history.',
  };
  fake.imageCopyOutcome = {
    lines: 1,
    outcome: {
      copied: true,
      kept: true,
      message: 'Copied and kept in your history.',
    },
  };
  fake.meaning = { matches: [], filters: [] };
  fake.failures = new Map();
  fake.unimplemented = new Set();
  fake.holds = new Map();
  fake.finishedTurns = new Set();
  fake.calls = [];
  fake.vault = defaultFakeVault();
  fake.files = defaultFakeFiles();
  fake.miniApps = defaultFakeMiniApps();
  fake.settingsPanes = defaultFakeSettingsPanes();
  resetMockSettingsPanes();
  clearPaneIcons();
  resetMockBoards();
  resetMockSnippets();
  listeners.clear();
  // `launcherIpc` holds every icon it has ever been handed, for the life of the
  // module — which under vitest is the life of the *file*, not of the test. Leaving it
  // would let one test's fetch satisfy the next test's assertion that a row asked at
  // all, which is the shape of `appIcons.test.tsx`'s "asks once per row" claim.
  clearAppIconCache();
}

/** The stack as the UI reads it — mirrors `stacks.rs`'s serialized shape. */
function stackSnapshot(): StackState {
  const { items, next } = fake.stack;
  if (items.length === 0 || next >= items.length) return { phase: 'idle' };
  return next === 0 ? { phase: 'marking', items: [...items] } : { phase: 'draining', items: [...items], next };
}

/** `⇥` — a toggle, so pressing it twice on one clip leaves the stack empty. */
function applyMark(clipId: string): StackApplied {
  const { items, next } = fake.stack;
  const pendingAt = items.indexOf(clipId, next);
  if (pendingAt !== -1) {
    items.splice(pendingAt, 1);
    if (fake.stack.next >= items.length) fake.stack = { items: [], next: 0 };
    return { state: stackSnapshot(), effect: { type: 'unmarked', id: clipId } };
  }
  items.push(clipId);
  return { state: stackSnapshot(), effect: { type: 'marked', id: clipId, position: items.length - next } };
}

let fakeBatch = 0;

function fakeKeepDays(): number {
  const days = Math.trunc(Number(fake.settings['clipboard.keepDeletedForDays'] ?? 7));
  return Number.isFinite(days) ? Math.max(1, days) : 1;
}

/** `store::reclaim`'s candidate: a PNG and a TIFF stored, and no verdict on the TIFF yet. */
function storedTwice(clip: Clip): boolean {
  const meta = clip.meta as { rebuiltFlavors?: unknown; rebuildRefused?: unknown };
  return (
    clip.flavors.some((f) => f.uti === 'public.png') &&
    clip.flavors.some((f) => f.uti === 'public.tiff') &&
    meta.rebuiltFlavors === undefined &&
    meta.rebuildRefused === undefined
  );
}

/** `store::trash::held` over the fake: the count, and every flavour's bytes. */
function fakeHeld(held: readonly { clip: Clip }[]): { count: number; bytes: number } {
  const bytes = held.reduce(
    (sum, h) => sum + h.clip.flavors.reduce((n, f) => n + Number(f.byteSize), 0),
    0,
  );
  return { count: held.length, bytes };
}

/** `store::trash::discard`, over the fake: one batch, hidden clips erased, the rest held. */
function discardFake(ids: readonly string[]): DeleteOutcome {
  fakeBatch += 1;
  let removed = 0;
  let recoverable = 0;
  for (const id of ids) {
    const index = fake.clips.findIndex((c) => c.id === id);
    if (index === -1) continue;
    const [clip] = fake.clips.splice(index, 1);
    removed += 1;
    if (clip && (clip.meta as { secret?: unknown } | null)?.secret !== true) {
      fake.trash.push({ clip, batch: fakeBatch, index });
      recoverable += 1;
    }
  }
  return { removed, recoverable, keepDays: fakeKeepDays() };
}

/** Calls recorded for one command, oldest first. */
export function callsTo(cmd: string): IpcCall[] {
  return fake.calls.filter((c) => c.cmd === cmd);
}

/**
 * The clip a command's arguments name.
 *
 * `clipId` first, because that is what the landed commands take (`clip_id` in
 * `commands.rs`, camelCased by Tauri); `id` as well, because `paste_clip` and
 * `src/ipc/mock.ts` use that spelling and `clipboardIpc.clipRef` sends both until
 * they agree.
 */
function clipIdOf(args: Record<string, unknown>): string {
  return String(args.clipId ?? args.id);
}

/** The clip itself, or the backend's own "it is gone" rejection. */
function clipArg(args: Record<string, unknown>): Clip {
  const id = clipIdOf(args);
  const clip = fake.clips.find((c) => c.id === id);
  if (!clip) throw new Error(`clip ${id} is gone`);
  return clip;
}

/**
 * An `Option<bool>` argument, with absent kept apart from `false`.
 *
 * serde gives it three inhabitants and refuses a fourth: missing and `null` are
 * `None`, a boolean is `Some`, and anything else fails to deserialize before the
 * command body runs. Coercing — `Boolean(args.plain)` — would accept a caller the
 * binary rejects and lose the distinction `DIBS-095` criterion 4 is about.
 */
function optionalBool(value: unknown, cmd: string, field: string): boolean | undefined {
  if (value === undefined || value === null) return undefined;
  if (typeof value !== 'boolean') throw new Error(`${cmd}: ${field} must be a boolean or absent`);
  return value;
}

/**
 * Does `filter` name this row the way Rust's matcher does? — `ranking::best_match`.
 *
 * **Subsequence, not substring**, and the difference is the whole reason this helper
 * exists. Rust builds `Pattern::new(filter, …, AtomKind::Fuzzy)` and scores it against
 * the title, then the keywords, then the **id** (`ranking.rs`); a subsequence match is
 * what that accepts. This arm used to test `title.includes(filter)`, and
 * `"adobe photoshop 2025".includes("ps")` is `false` — so a double built on `includes`
 * **refuses what production accepts**, which is the named defect class of this repo
 * pointing the other way. A test for the `ps` fallback written against the old double
 * got an empty answer and could only be made green by asserting the feature did not
 * work.
 *
 * Measured against nucleo 0.5.0 under the exact production configuration, so the
 * agreement is not assumed: `ps` → "Adobe Photoshop 2025" scores 46, `ps2025` 144,
 * `ps 2025` 160, and all three are subsequence hits here. Negative controls that miss
 * in both: `zzz` against everything, and `ort` against "Microsoft Word" — there is no
 * `t` after the last `r`.
 *
 * The **id** is searched because Rust searches it, and that is deliberately
 * uncomfortable: every application id begins with `app.` (`apps.rs`), so the `p` of a
 * two-letter query is free and a measured 75 of this machine's 139 real bundles match
 * `ps`, against 13 by title alone. A double that hid that would make the fallback look
 * cleaner here than it is on a Mac. (`launcherIpc`'s header states how the 139 is
 * enumerated; the "77 of 142" this once said was measured over a probe that descends into
 * bundles, which `AppCatalog::walk` refuses to do.)
 *
 * Two divergences from Rust remain, stated rather than smoothed over, because neither
 * can be closed without putting a second real matcher in the repo:
 *
 * 1. **No atoms.** nucleo splits a pattern on whitespace and matches each piece
 *    independently and in any order (`filter_words_are_matched_independently`); this
 *    matches the filter whole, spaces included. `ps 2025` happens to agree because the
 *    space falls in the right place in "Adobe Photoshop 2025"; `2025 ps` would not.
 * 2. **No scoring, so no rank order.** Rust returns its 12 best by score × frecency;
 *    this returns fixture order. A test must therefore not assert *which three* rows a
 *    broad query yields — only that a specific one is reachable from a fixture narrow
 *    enough to have an unambiguous answer.
 *
 * `src/ipc/mock.ts` already did exactly this, in `fuzzyHit`/`namedBy`, which is where
 * the shape came from — it is copied rather than reinvented so the two doubles cannot
 * disagree about one query.
 */
function fuzzyNames(filter: string, row: { title: string; keywords?: readonly string[] | null; id: string }): boolean {
  const hit = (haystack: string): boolean => {
    const lower = haystack.toLowerCase();
    let at = 0;
    for (const ch of filter) {
      at = lower.indexOf(ch, at);
      if (at === -1) return false;
      at += 1;
    }
    return true;
  };
  return [row.title, ...(row.keywords ?? []), row.id].some(hit);
}

/**
 * Why `Paster::paste` would refuse on the machine this double describes, as the sentence
 * Rust sends — `PlatformError`'s `Display` in `platform/mod.rs`, verbatim, because
 * `ClipboardSurface`'s `refusedPasteBack` matches on it. The grant first and the layout
 * second, the order `MacPaster::post_command_v` checks them in. Secure keyboard entry, the
 * third refusal, has no field on this double.
 */
function fakePasteRefusal(): string | null {
  if (!fake.accessibilityGranted) return 'accessibility permission not granted';
  if (fake.layoutWithoutV !== null) {
    return (
      `no key on the ${fake.layoutWithoutV} keyboard layout types "v", so Dibs cannot press ` +
      "⌘V for you — the clip is on the clipboard; paste it from the app's Edit menu"
    );
  }
  return null;
}

/** macOS 15.4 introduced the pasteboard prompt; `permissions.rs:86-87` is this in Rust. */
function pasteboardIsGated(version: string): boolean {
  const [major = 0, minor = 0] = version.split('.').map((part) => Number.parseInt(part, 10) || 0);
  return major > 15 || (major === 15 && minor >= 4);
}

export const isTauri = false;

export async function invoke<T>(cmd: string, args: Record<string, unknown> = {}): Promise<T> {
  fake.calls.push({ cmd, args });

  const failure = fake.failures.get(cmd);
  if (failure !== undefined) throw new Error(failure);
  if (fake.unimplemented.has(cmd)) throw new Error(`unhandled command '${cmd}'`);
  // A source that lands late, on the test's word rather than on a timer.
  const hold = fake.holds.get(cmd);
  if (hold !== undefined) await hold;

  switch (cmd) {
    case 'list_clips': {
      const query = String(args.query ?? '').trim();
      const limit = Number(args.limit ?? 50);
      // Mirrors `store::search`, which now honours **all four** of
      // `clipboard.searchMode`'s modes rather than only a substring `LIKE`.
      //
      // This used to be a substring filter, and it had to change with the backend: the
      // renderer no longer drops a row its own matcher missed (`results.ts` explains why — Rust
      // matches 128 KiB of full text while the renderer sees a 4 KB preview), so a fake that
      // returned everything would make every mode test assert against an unfiltered list. The
      // division of labour is the thing under test, so the double has to have the same shape.
      //
      // The mode comes from the **request**, and reading it from `fake.settings` instead —
      // which is what this did — is the exact defect the argument was added to remove: the
      // chip's write is optimistic, so a double that looked the mode up itself would answer a
      // just-switched mode with the old one and every test would call that correct.
      const mode = requiredSearchMode(args);
      const sort = requiredClipSort(args);
      const matched = query === '' ? fake.clips : fake.clips.filter(matchesFakeSearch(query, mode));
      return sortFakeClips(matched, sort).slice(0, limit) as T;
    }
    case 'get_settings':
      return { ...fake.settings } as T;
    case 'set_setting':
      fake.settings[String(args.key)] = args.value;
      return undefined as T;
    /** `{}` → `PasteReadiness`. Both reasons paste-back can fail, never collapsed to one. */
    case 'paste_readiness':
      return { accessibility: fake.accessibilityGranted, layoutWithoutV: fake.layoutWithoutV } as T;
    /**
     * `{}` → `PermissionsReport`. Three fields, and the gate is **derived**.
     *
     * The arm this file did not have at all, which is why the Permissions pane's own
     * tests had to mock `../../ipc/client` a second time with a bespoke `vi.fn()`
     * (`src/surfaces/settings/PermissionsPane.test.tsx:17-43`) — a fourth double,
     * whose report nothing else in the suite can reach.
     *
     * `pasteboardGated` is computed from `fake.osVersion` rather than stored, for the
     * reason `fake.osVersion` gives: in Rust it is a predicate over the version and
     * nothing else, so two independent fields here could answer a pair no machine can
     * report. Both answers `DIBS-407` needs are reachable — the default gates it, and
     * `fake.osVersion = '15.3'` is the OS that does not.
     */
    case 'permissions_state':
      return {
        accessibility: fake.accessibilityGranted,
        // `permissions.rs:86-87`, and Rust is the only source of this boundary —
        // `src/ipc/mock.ts` mirrors it independently rather than importing it, because
        // that file is the `dev:web` backend and this one is deliberately not.
        pasteboardGated: pasteboardIsGated(fake.osVersion),
        osVersion: fake.osVersion,
      } as T;
    /** `commands::double_tap_status`, answered as `src/ipc/mock.ts` answers it. */
    case 'double_tap_status':
      return {
        enabled: fake.settings['hotkey.doubleTapCommand'] !== false,
        accessibility: fake.accessibilityGranted,
        watching: fake.accessibilityGranted,
        keyboardProtected: false,
      } as T;
    /** `{ clipId }` → the updated `Clip`. `clip_id` in `commands.rs`. */
    case 'toggle_pin': {
      const clip = clipArg(args);
      // The state meant when it is sent (`clips::pin_to`), else the old flip.
      clip.pinned = typeof args.pinned === 'boolean' ? args.pinned : !clip.pinned;
      if (!clip.pinned) clip.pinAlias = null;
      return { ...clip } as T;
    }
    /**
     * `{ clipId, label }` → the updated `Clip`.
     *
     * Stored in `meta.label` — where `clipLabel` reads it, and the only place it
     * can live: `Clip` is frozen (spec §5) and `meta` is the field the contract
     * designates as loose. **Naming pins**, mirroring `store::clips::set_label`,
     * which sets `pinned` in the same transaction because every eviction budget
     * selects `WHERE pinned = 0`.
     */
    case 'conversations_citing_clip':
      // How many kept Ask conversations hiding the clip will take it out of (`store::conversations::citing_clip`).
      return (fake.conversationsCitingClip[String(args.clipId)] ?? 0) as T;
    case 'shell_runs_given_clip':
      // All ids clear stale cards; only newlyMasked is true toast copy.
      return (fake.shellRunsGivenClip[String(args.clipId)] ?? { runIds: [], newlyMasked: 0 }) as T;
    case 'set_clip_secret': {
      // Mirrors `store::clips::set_secret`, including the part that is easy to forget: the
      // preview becomes the **name**, not a mask and not an empty string. A fake that only
      // flipped the flag would let a renderer bug — one that put the contents back — pass.
      const clip = clipArg(args);
      const meta = { ...(clip.meta as Record<string, unknown>) };
      const label = typeof meta.label === 'string' ? meta.label : '';
      if (args.secret === true) {
        meta.secret = true;
        clip.previewText = label;
        clip.pinned = true;
      } else {
        delete meta.secret;
        // The real thing re-reads the flavour; this fake has none, so a test that needs the
        // restored text sets it up itself. Unmarking here only clears the flag.
      }
      clip.meta = meta;
      return { ...clip } as T;
    }
    case 'set_clip_label': {
      const clip = clipArg(args);
      const label = args.label;
      const meta = { ...(clip.meta as Record<string, unknown>) };
      if (typeof label === 'string' && label.trim() !== '') {
        meta.label = label.trim();
        clip.pinned = true;
      } else {
        delete meta.label;
      }
      clip.meta = meta;
      return { ...clip } as T;
    }
    /** `{ clipId, alias }` → the updated `Clip`. The ⌥<letter> chord, not a name. */
    case 'set_clip_alias': {
      const clip = clipArg(args);
      const alias = args.alias;
      clip.pinAlias = typeof alias === 'string' && alias.trim() !== '' ? alias.trim() : null;
      return { ...clip } as T;
    }
    /**
     * `{ clipId }` → a data URL, or `null`.
     *
     * `null` by default: a clip with no image flavour is the common case, and it
     * is not an error. A test that wants the full-resolution preview path puts a
     * data URL in `fake.clipImages`.
     */
    case 'get_clip_image':
      return (fake.clipImages[clipIdOf(args)] ?? null) as T;
    /**
     * `{ clipId, hiddenConfirmed? }` → a `DeleteOutcome`.
     *
     * Hidden state comes from the fake store at invocation time, not from the row React drew. A
     * stale visible row must get the same refusal as Rust before any irreversible erase.
     */
    case 'delete_clip': {
      const id = clipIdOf(args);
      const clip = fake.clips.find((candidate) => candidate.id === id);
      if (
        (clip?.meta as { secret?: unknown } | null)?.secret === true &&
        args.hiddenConfirmed !== true
      ) {
        throw new Error('hidden clip deletion requires confirmation');
      }
      return discardFake([id]) as T;
    }
    /** `{}` → the clips the newest batch put back, `[]` when the window is empty. */
    /**
     * `{}` → an `UndoOutcome`: the clips the newest batch put back (`[]` when the window is
     * empty), and how many of it `fake.undoRoom` left held, as `store::trash::fitting` would.
     */
    case 'undo_delete': {
      const keepDays = fakeKeepDays();
      if (fake.trash.length === 0)
        return { restored: [], restoredCount: 0, stillHeld: 0, keepDays, evicted: 0, earlierDeleteAt: null } as T;
      const latest = Math.max(...fake.trash.map((h) => h.batch));
      const batch = fake.trash.filter((h) => h.batch === latest);
      const back = fake.undoRoom === null ? batch : batch.slice(0, Math.max(0, fake.undoRoom));
      fake.trash = fake.trash.filter((h) => !back.includes(h));
      for (const h of [...back].reverse()) {
        fake.clips.splice(Math.min(h.index, fake.clips.length), 0, h.clip);
      }
      // `store::trash::UNDO_PAGE`: more than a page back is answered with the count alone.
      return {
        restored: back.length <= 200 ? back.map((h) => ({ ...h.clip })) : [],
        restoredCount: back.length,
        stillHeld: batch.length - back.length,
        keepDays,
        evicted: 0,
        earlierDeleteAt: null,
      } as T;
    }
    /** `{}` → a `DeletedItems`: what the window holds. */
    case 'deleted_items':
      return { ...fakeHeld(fake.trash), boards: heldMockBoards(), snippets: heldMockSnippets(), keepDays: fakeKeepDays() } as T;
    /** `{}` → a `DeletedItems` naming what was erased; the window is empty after. */
    case 'erase_deleted_items': {
      const erased = fakeHeld(fake.trash);
      fake.trash = [];
      return { ...erased, boards: eraseHeldMockBoards(), snippets: eraseHeldMockSnippets(), keepDays: fakeKeepDays() } as T;
    }
    /**
     * `{}` → a `StoredTwice`: live clips storing a PNG and a TIFF that no check has ruled on
     * (`store::reclaim`), and their TIFFs' bytes.
     */
    case 'screenshots_stored_twice': {
      const twice = fake.clips.filter(storedTwice);
      const bytes = twice.reduce(
        (sum, clip) => sum + Number(clip.flavors.find((f) => f.uti === 'public.tiff')?.byteSize ?? 0),
        0,
      );
      return { clips: twice.length, bytes, hidden: 0, kept: 0, keptBytes: 0 } as T;
    }
    /**
     * `{}` → a `Reclaimed`, every candidate's TIFF taken as its PNG's rebuild — the fake has no
     * AppKit to ask — and each clip left as Rust leaves it: the TIFF's flavour gone, its slot in
     * `meta.rebuiltFlavors`.
     */
    case 'reclaim_screenshots': {
      const twice = fake.clips.filter(storedTwice);
      let bytes = 0;
      for (const clip of twice) {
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
              digest: 'fake',
              rendering: 'fake',
              dropsComment: false,
              stale: false,
            },
          ],
        };
      }
      return { clips: twice.length, bytes, hidden: 0, kept: 0, skipped: 0 } as T;
    }
    /** `{}` → how many clips went: the whole history, pins included, and the window. */
    case 'erase_history': {
      const erased = fake.clips.length + fake.trash.length;
      fake.clips = [];
      fake.trash = [];
      // Boards and snippets go too (owner ruling 3, `trash::forget_everything`); notes stay.
      forgetMockBoards();
      forgetMockSnippets();
      return erased as T;
    }
    case 'reset_shell_history':
      // There is no commands.db in this focused fake. The real and full-browser mocks both erase
      // shell cards; this arm proves the Clear sheet reaches the registered command.
      return undefined as T;
    /**
     * `{ id, plain? }` → nothing, and the board write is recorded.
     *
     * This used to share `hide_surface`'s arm and therefore did nothing at all, which
     * made `plain` unobservable on this double as well: the surface sends
     * `{ id, plain }` (`ClipboardSurface.tsx:633`) and the only assertion available
     * was over `fake.calls`, i.e. over the renderer.
     */
    case 'paste_clip': {
      const clip = clipArg(args);
      const plain = optionalBool(args.plain, 'paste_clip', 'plain');
      // `keepOpen`, not `keep_open`: Tauri camelCases Rust's `keep_open`, so the
      // snake_case spelling is one serde drops — the panel would close against the
      // built binary while the test passed here. The same trap as `clip_id`/`clipId`.
      if ('keep_open' in args) {
        throw new Error(
          'paste_clip: the wire field is `keepOpen`; Rust’s `keep_open` is camelCased by Tauri',
        );
      }
      const keepOpen = optionalBool(args.keepOpen, 'paste_clip', 'keepOpen');
      if (clip.flavors.length === 0) throw new Error(`clip ${clip.id} has no readable content`);
      const written =
        plain === true
          ? clip.flavors.filter((flavor) => flavor.uti === 'public.utf8-plain-text')
          : clip.flavors;
      if (written.length === 0) throw new Error('clip has no plain-text representation');
      // `keepOpen` is recorded and **not** obeyed: the argument is not on the wire
      // yet (`DIBS-095` criterion 8 — *"exactly 3 after this lands … and 2 today"*,
      // `commands.rs:341-345`), so until it is, serde drops it and the real binary
      // hides the panel whatever the caller sent. A double that let it win would turn
      // a `[fails-today]` criterion green over a binary that closes the window, which
      // is the one direction `40-validation/fixture-contract.md` §3 forbids. The
      // setting decides here because the setting decides there (`:414-420`).
      //
      // **And the keystroke is refused where Rust refuses it.** `paste_clip` writes the
      // board first and then propagates `state.paster.paste()`'s error with `?`, so with
      // paste-back on (`unwrap_or(true)`) and no grant the command rejects *after* the
      // copy and *before* the hide. This arm used to resolve whatever
      // `accessibilityGranted` said — while this file's own `paste_readiness` and
      // `permissions_state` arms read it — so every ↵ pressed against a denied grant took
      // the surface's `.then` branch, which production reaches only with the setting off
      // (roadmap step 14 (b), `AGENTS.md` §1.5).
      const refusal =
        fake.settings['behavior.pasteAutomatically'] === false ? null : fakePasteRefusal();
      fake.pastes.push({
        id: clip.id,
        plain,
        keepOpen,
        flavors: written.map((flavor) => ({ ...flavor })),
        surfaceHidden: refusal === null && fake.settings['behavior.keepOpenAfterPaste'] !== true,
      });
      if (refusal !== null) throw new Error(refusal);
      return fake.pasteWarning as T;
    }
    /**
     * `{ text }` → nothing: an Ask answer pasted from the field's card. Rust's refusals in
     * Rust's order — nothing to paste before the board is touched, the keystroke after it —
     * and what reached the board kept in `fake.pastedTexts`, for the reason `fake.pastes` is.
     */
    case 'paste_text': {
      const text = typeof args.text === 'string' ? args.text : '';
      if (typeof args.turnId !== 'string' || !fake.finishedTurns.has(args.turnId)) {
        throw new Error('that answer is not one Ask has finished, so it is not pasted — ask again');
      }
      if (text.trim() === '') throw new Error('there is no text to paste');
      const refusal =
        fake.settings['behavior.pasteAutomatically'] === false ? null : fakePasteRefusal();
      fake.pastedTexts.push(text);
      if (refusal !== null) throw new Error(refusal);
      return undefined as T;
    }
    case 'hide_surface':
      return undefined as T;
    /** `{}` → the pane held for this window, once; then `null`. */
    case 'take_pending_pane': {
      const pane = fake.pendingPane;
      fake.pendingPane = null;
      return pane as T;
    }
    /** `{}` → nothing; the call is the claim (`fake.calls`), as `spend_tour_flag` is Rust's. */
    case 'tour_shown':
      return undefined as T;

    // ── The footer action bar's commands ────────────────────────────────
    case 'open_settings':
    case 'quit_app':
      // Nothing to model: the assertion is always that the command was reached,
      // which `fake.calls` already records.
      return undefined as T;
    /** `{}` → how many clips the launch erased to finish a quit's erase, once; then `null`. */
    case 'forget_notice': {
      const n = fake.forgetNotice;
      fake.forgetNotice = null;
      return n as T;
    }
    /** `{}` → how many clips the launch cleared to finish a cut-short Clear, once; then `null`. */
    case 'clear_notice': {
      const n = fake.clearNotice;
      fake.clearNotice = null;
      return n as T;
    }
    case 'history_trim':
      return fake.historyTrim as T;
    case 'dismiss_history_trim':
      fake.historyTrim = null;
      return undefined as T;
    /** `{}` → `{ name, version, buildLabel, builtAt, clipCount, logPath, totalBytes }`. Camel-cased by Tauri. */
    case 'app_info':
      // Both derived from the store, for the reason `appInfo` below gives for the
      // count: the bytes are the flavours of every clip held, not of a page.
      return {
        ...fake.appInfo,
        clipCount: fake.clips.length,
        totalBytes: fake.clips.reduce((sum, clip) => sum + clipByteSize(clip), 0),
      } as T;
    /**
     * `{}` → nothing. Rust reveals the file it is writing and hides the panel; there is no
     * path argument to model, and a failure comes through `fake.failures` like any other.
     */
    case 'reveal_log':
      return undefined as T;
    /**
     * `{ keepPinned }` → a `DeleteOutcome`: how many left, how many ⌘Z can put back.
     *
     * The argument is **required**, exactly as it is in Rust — `keep_pinned: bool`
     * with no default and no `Option`. A caller that omits it is a caller whose
     * clear would fail against the real binary while passing here, which is the
     * `toggle_pin` trap all over again with data loss on the other side of it. So
     * this rejects rather than guessing, and it guesses in neither direction.
     */
    case 'clear_history': {
      if (typeof args.keepPinned !== 'boolean') {
        throw new Error('clear_history: keepPinned is required and must be a boolean');
      }
      const going = (args.keepPinned ? fake.clips.filter((c) => !c.pinned) : fake.clips).map(
        (c) => c.id,
      );
      return discardFake(going) as T;
    }

    // ── The ⌘K overlay's commands ───────────────────────────────────────
    /**
     * Two calls in one, exactly as in `ipc::commands::list_actions`.
     *
     * No arguments is the *catalogue*: the registry, and deliberately no
     * applications — several hundred bundles would be a six-figure payload on
     * every panel open. A filter is the *ranked* answer, which is the only path an
     * application can reach the panel on, and only for a non-empty filter, because
     * "show applications once something is typed" is a membership rule
     * (`AppCatalog::candidates`). The matching is `fuzzyNames` — a subsequence over
     * title, keywords and id, which is what `ranking::best_match` accepts. It used to
     * be `includes`, and that was a double **refusing what production accepts**: see
     * `fuzzyNames` for the measurement and for the two divergences that remain.
     *
     * These discovered rows are the fallback's whole supply. `commandsOnly` used to
     * throw them away; `appsOnly` on the same reply is what `useLauncher` now reads
     * when the local filter finds nothing (`launcherIpc::listRanked`).
     */
    case 'list_actions': {
      // `ai.*` verbs are withheld while Ask AI is off, as `ipc::commands::withhold_verbs`
      // withholds them — `fake.settings` starts empty, which reads as off, exactly as a
      // fresh install does. A test about "Ask AI about this" says `'ai.enabled': true`.
      const offered = fake.actions.filter((action) => aiOn() || !isAiVerb(action.id));
      // With a clip: the ranked path, which applies `applies_to` for real — only the clip
      // verbs that accept this clip. Answering the catalogue here instead would let the panel
      // pass a test while offering a verb Rust refuses.
      // With a file: its verbs, as `applies_to_file` would answer for any file.
      if (args.filePath !== undefined && args.filePath !== null) {
        return offered.filter((action) => action.kind === 'file') as T;
      }
      if (args.clipId !== undefined && args.clipId !== null) {
        const clip = clipArg(args);
        return offered.filter((action) => {
          if (action.kind !== 'clip') return false;
          const declared = action.appliesToKinds ?? [];
          const byKind = declared.length === 0 || declared.includes(clip.kind);
          return fake.appliesTo[action.id]?.(clip) ?? byKind;
        }) as T;
      }
      const filter = String(args.filter ?? '').trim().toLowerCase();
      if (filter === '') return offered as T;
      const matched = fake.apps.filter((app) => fuzzyNames(filter, app));
      return [...offered, ...matched] as T;
    }
    /**
     * `{ id }` → a `data:image/…` icon, or `null`.
     *
     * Refuses an id `fake.apps` does not hold, because Rust refuses it: `get_app_icon`
     * resolves through `AppCatalog::noun` and answers `no application with id '…'` for
     * anything the catalogue did not find. A double that answered for any string would
     * let a component pass here while sending the app an id it will reject.
     */
    case 'get_app_icon': {
      const id = String(args.id ?? '');
      // `source === 'discovered'`, not merely "present in `fake.apps`": that list also
      // carries the registry rows a launch query surfaces, and `AppCatalog::noun` resolves
      // applications only. A verb id must be refused here exactly as Rust refuses it.
      if (!fake.apps.some((app) => app.id === id && app.source === 'discovered')) {
        throw new Error(`testing invoke: get_app_icon — no application with id '${id}'`);
      }
      return (fake.appIcons[id] ?? null) as T;
    }
    /**
     * Apps mode's browse — `ipc::commands::list_apps`.
     *
     * The *other* half of the pair, and the reason there are two commands. Where
     * `list_actions` above answers an empty filter with the registry and no
     * applications, this one answers it with every application and no verbs: Rust
     * routes it through `AppCatalog::browse()`, whose own doc says the palette's rule
     * is "wrong for a mode whose entire job is showing applications".
     *
     * Three things it has to get right, because the surface leans on all three:
     *
     * 1. **`source === 'discovered'` only.** `fake.apps` also carries the registry rows
     *    a launch query surfaces (see `unified.test.tsx`), and Rust's `browse()` cannot
     *    return one — it reads the application snapshot. A double that returned them
     *    would let `appsOnly` look like a redundant filter.
     * 2. **The limit is honoured and reported by length.** `launcherIpc::browseApps`
     *    infers `truncated` from the reply arriving at exactly `limit`, so a double that
     *    ignored the argument would make the disclosure row untestable.
     * 3. **The fixture order is the answer.** `unfiltered_descriptors` sorts on frecency
     *    then title; this plays the fixture back rather than re-deriving it, exactly as
     *    `src/ipc/mock.ts` does.
     *
     * A filter is accepted and applied, because the command takes one and a double that
     * threw on it would be lying about the wire. `fuzzyNames` again, and in **both** arms
     * rather than one: Rust's typed `list_apps` branch goes through the same `rank_all`
     * and therefore the same `best_match`, so two doubles disagreeing about one query
     * would be a difference no binary has. Nothing in the surface sends a filter here —
     * the narrowing is `filterApps` client-side and the fallback rides `list_actions` —
     * which is itself worth asserting, and `appsBrowse.test.tsx` does.
     */
    case 'list_apps': {
      const filter = String(args.filter ?? '').trim().toLowerCase();
      const limit = Math.max(1, Number(args.limit ?? 50));
      const found = fake.apps.filter((app) => app.source === 'discovered');
      const matched = filter === '' ? found : found.filter((app) => fuzzyNames(filter, app));
      return matched.slice(0, limit) as T;
    }
    case 'list_action_usage':
      return [] as T;
    case 'record_action_use':
      return undefined as T;
    case 'run_action':
      // Refused with Rust's own words (`AiError::Disabled`), for the same reason.
      if (!aiOn() && isAiVerb(String(args.id ?? ''))) throw new Error(AI_OFF);
      return fake.actionResult as T;
    // "Paste table as…" — the converted text names its format, so a test sees which is shown.
    case 'structure_preview':
      return {
        format: args.format,
        text: `TEXT:${String(args.format)}`,
        truncated: false,
        rows: 1,
        columns: 2,
        header: true,
        source: 'tsv',
      } as T;
    case 'paste_structure':
      return undefined as T;
    case 'get_clip': {
      const clip = fake.clips.find((c) => c.id === args.id);
      if (!clip) throw new Error(`no clip ${String(args.id)}`);
      return { ...clip } as T;
    }
    // ── Ask mode's commands ─────────────────────────────────────────────
    //
    // `AskSurface` is mounted *inside* this surface now (⌘3), so a test about the
    // hub is a test about a tree that includes it. Every one of these is answered
    // emptily rather than left to reject: Ask tolerates all four failing, but a
    // console full of "unhandled command" makes a real failure harder to see, and
    // `copy_text` in particular has to be *recorded* — "the hidden Ask surface did
    // not copy its answer when ⌘C was pressed in Clips mode" is only assertable if
    // the call would have shown up in `fake.calls`.
    // Configurable, because whether a provider exists decides whether Ask draws a
    // **composer** or a key prompt — and a hub test about reaching Ask cannot assert
    // anything about the composer against a hard-coded empty list. Empty stays the default:
    // that is a fresh install, and every other test asserts against it without saying so.
    case 'list_ai_providers':
      // Refused while Ask AI is off, as `AiService::require_enabled` refuses it.
      if (!aiOn()) throw new Error(AI_OFF);
      return fake.aiProviders as T;
    case 'list_saved_prompts':
      return fake.savedPrompts as T;
    /**
     * `{ conversationId, messages, provider?, model? }` → nothing, at once — as Rust's does: the
     * answer arrives as `ai:*` events, which a test emits itself, tagged from `callsTo('ask_send')`.
     */
    case 'ask_send':
      if (!aiOn()) throw new Error(AI_OFF);
      return undefined as T;
    /** `{ conversationId }` → whether anything was streaming; here, whether anything was sent. */
    case 'ask_cancel':
      return (callsTo('ask_send').length > 0) as T;
    /** `{ approvalId, approved }` → whether an approval was waiting; the call is the record. */
    case 'ask_tool_decision':
      return true as T;
    // `list_conversations` used to be stubbed here alongside them, back when the only
    // caller was the hidden Ask surface. It is answered properly below now, because the
    // mixed list asks it too: a conversation is a row, so a stub that always said "none"
    // would make the Conversations section untestable while looking like it worked.
    case 'ask_selection': {
      // Rust's gates are its own; the one kept here is the switch: with Ask off nothing is read. `fresh` (the hub's
      // read that starts an opening) and a cached read answer alike: this double holds one
      // capture, the test's, so there is nothing for a fresh read to re-read.
      if (!aiOn()) return null as T;
      if (fake.selection !== null) return fake.selection as T;
      const text = fake.selectedText;
      return (text === null ? null : { text, chars: text.length, truncated: false, appName: null, bundleId: null }) as T;
    }
    case 'ask_on_device_status': {
      // Never refused by Rust, Ask off included — but absent from a binary that predates it, which
      // is what `null` stands for here.
      if (fake.onDevice === null) throw new Error("testing invoke: unhandled command 'ask_on_device_status'");
      const notice = args.takeNotice === true ? fake.onDeviceNotice : null;
      if (args.takeNotice === true) fake.onDeviceNotice = null;
      return { ...fake.onDevice, notice } as T;
    }
    case 'ask_open_settings_pane':
      if (args.pane !== 'appleIntelligence' && args.pane !== 'translationLanguages') {
        throw new Error(`ask_open_settings_pane: '${String(args.pane)}' is not a pane Dibs opens`);
      }
      return undefined as T;
    case 'ask_verb': {
      // Rust's pre-flight refusals, in Rust's order: a hidden clip is never sent anywhere, and a
      // rewrite or a summary needs Ask on. Translation may happen on this Mac, so it goes on.
      const verb = String(args.verb) as 'rewrite' | 'summarise' | 'translate';
      const source = (args.source ?? {}) as { kind?: unknown; id?: unknown };
      if (source.kind === 'clip') {
        const clip = fake.clips.find((c) => c.id === String(source.id));
        if (!clip) throw new Error('that clip is no longer in the history');
        if ((clip.meta as { secret?: unknown } | null)?.secret === true) {
          throw new Error('Hidden clips are never sent to an AI provider.');
        }
      }
      if (verb !== 'translate' && !aiOn()) throw new Error(AI_OFF);
      const titles = { rewrite: 'Rewrite', summarise: 'Summary', translate: 'Translation' } as const;
      return (fake.verbResults[verb] ?? {
        started: true,
        title: titles[verb],
        via: 'Claude Opus 5 · Anthropic',
        onDevice: false,
        sourceLabel: 'the clip',
        chars: 0,
        truncated: false,
      }) as T;
    }
    case 'copy_text':
      return undefined as T;
    case 'push_clip':
      return { ...fake.pushClipOutcome } as T;

    case 'stack_state':
      return stackSnapshot() as T;
    case 'stack_mark':
      return applyMark(String(args.clipId)) as T;
    case 'stack_clear': {
      const was = fake.stack.items.length - fake.stack.next;
      fake.stack = { items: [], next: 0 };
      return { state: stackSnapshot(), effect: { type: 'cleared', was } } as T;
    }

    // ── Query latching ───────────────────────────────────────────────────
    //
    // The learned "this query means that thing" preference. `fake.latches` is keyed by the
    // normalised query so a test can pin exactly what has been learned, and `record_query_choice`
    // is recorded in `fake.calls` like everything else — asserting *that the choice was recorded*
    // is most of what the frontend owes here, since the ordering rules are Rust's.
    case 'list_query_latches':
      return (fake.latches[String(args.query ?? '').trim().toLowerCase()] ?? []) as T;
    case 'record_query_choice':
      return true as T;
    case 'clear_query_latches':
      return 0 as T;

    // ── QuickNotes ───────────────────────────────────────────────────────
    case 'list_notes': {
      const needle = String(args.query ?? '').trim().toLowerCase();
      return fake.notes
        .filter(
          (note) =>
            needle === '' ||
            note.title.toLowerCase().includes(needle) ||
            note.body.toLowerCase().includes(needle),
        )
        // Pinned first, then most recently edited — the order Rust returns, so a
        // test cannot pass against an order the app will not produce.
        .slice()
        .sort((a, b) => {
          if (a.pinned !== b.pinned) return a.pinned ? -1 : 1;
          return b.updatedAt.localeCompare(a.updatedAt);
        })
        .map(noteSummary) as T;
    }
    // The answers router. `null` is the ordinary answer and the important one — every grammar
    // in `answers/` keeps a corpus of what it must refuse. The real router is Rust's; this
    // answers simple arithmetic as calc would, and whatever a test put in `fake.answers` for a
    // query — including the shapes Rust sends while fetching (`pending`) or with live answers
    // off (`needsLive`) — so the row can be driven through each of them.
    case 'answer_query':
      return fakeAnswer(String(args.query ?? '')) as T;
    /**
     * `{ query, locale, hour12 }` → nothing, after the write. Like Rust's, it works the answer to
     * the query out again and pastes only that (`Service::paste_value`) — there is no `text` to
     * send. Refused where `paste_clip` is refused, and for the same reason: Rust writes the board
     * first and then presses ⌘V, so a denied grant rejects after the copy (`deliver`).
     */
    case 'paste_answer': {
      if ('text' in args) throw new Error('paste_answer takes the query; Rust works out what to paste');
      const answer = fakeAnswer(String(args.query ?? ''));
      if (answer === null) throw new Error('there is no answer to paste for that');
      if (answer.pending || answer.needsLive || answer.valueToPaste === '') {
        throw new Error('that answer is not ready to paste yet');
      }
      const text = answer.valueToPaste;
      const refusal =
        fake.settings['behavior.pasteAutomatically'] === false ? null : fakePasteRefusal();
      fake.answerPastes.push(text);
      if (refusal !== null) throw new Error(refusal);
      return undefined as T;
    }
    case 'hotkey_conflicts':
      return fake.hotkeyConflicts as T;
    /** `{}` → the notice or `null`; Dismiss clears it, as Rust's does. */
    case 'instance_notice':
      return fake.instanceNotice as T;
    case 'dismiss_instance_notice':
      fake.instanceNotice = null;
      return undefined as T;
    /** `privacy::facts`: the generated fixture, as Rust answers it. */
    case 'privacy_facts':
      return structuredClone(privacyFactsFixture) as T;
    /** `{}` → nothing: Rust hands over to the copy it recorded; no path crosses the wire. */
    case 'switch_to_requested_build':
      return undefined as T;
    case 'database_recovery':
      return fake.databaseRecovery as T;
    case 'database_damage':
      return fake.databaseDamage as T;
    case 'capture_refusal':
      return fake.captureRefusal as T;
    case 'dismiss_capture_refusal':
      if (fake.captureRefusal !== null && fake.captureRefusal.id === args.id) {
        fake.captureRefusal = null;
      }
      return undefined as T;
    // The updater (`ipc::commands`, "Updates"). `install_update` resolves to nothing because in
    // the app a successful one never returns — the process exits — and a failed one arrives as
    // an `update:status` event, which a test emits itself.
    case 'update_status':
      return fake.updateStatus as T;
    case 'check_for_updates':
      if (fake.updateAfterCheck !== null) fake.updateStatus = fake.updateAfterCheck;
      return fake.updateStatus as T;
    case 'install_update':
      return undefined as T;
    case 'dismiss_update': {
      // Exactly `Updates::dismiss`: hide this version for the session, and end a failed install
      // — except a relaunch failure, whose update is already on disk.
      const install = fake.updateStatus.install;
      const endsFailure = install.state === 'failed' && install.failure !== 'relaunch';
      fake.updateStatus = {
        ...fake.updateStatus,
        dismissed: fake.updateStatus.available !== null,
        install: endsFailure ? { state: 'idle' } : install,
      };
      return fake.updateStatus as T;
    }
    // The schema, from the same generated fixture `src/ipc/mock.ts` serves.
    //
    // Settings is a *pane of this surface* now rather than a window of its own, so a test
    // that opens it is a test about this component — and without the schema it opened to
    // its own "could not load settings" state, which is a truthful answer to a question
    // nobody asked.
    case 'get_settings_schema':
      return settingsSchemaFixture as T;
    case 'list_conversations': {
      // Title *and* preview, because that is what makes "type a word from it" work: the
      // question you asked is in the preview, and the generated title often is not.
      const needle = String(args.query ?? '').trim().toLowerCase();
      const limit = Number(args.limit ?? 20);
      return fake.conversations
        .filter(
          (chat) =>
            needle === '' ||
            chat.title.toLowerCase().includes(needle) ||
            chat.preview.toLowerCase().includes(needle),
        )
        .slice(0, limit) as T;
    }
    case 'get_conversation': {
      // `Ok(None)` for a thread that is gone, as `store::conversations::load` answers.
      const found = fake.conversations.find((chat) => chat.id === String(args.id));
      if (!found) return null as T;
      // **Nested** — `LoadedConversation` — because that is what Rust sends; this answered a
      // flat thread once, and so did the surface's type, so a resumed thread lost its id in the
      // app and kept it here. One user message, reconstructed from the preview: enough for the
      // assertion that matters here — that resuming reaches Ask with *that* thread.
      const { id, title, provider, model, createdAt, updatedAt } = found;
      const loaded: LoadedConversation = {
        conversation: { id, title, provider, model, createdAt, updatedAt },
        messages: [
          {
            id: `${id}-msg-1`,
            conversationId: id,
            role: 'user',
            content: found.preview,
            createdAt,
            usage: null,
          },
        ],
      };
      return loaded as T;
    }
    case 'get_note':
      return (fake.notes.find((note) => note.id === String(args.id)) ?? null) as T;
    case 'create_note': {
      const note: Note = {
        id: `note-${++seq}`,
        title: '',
        body: '',
        createdAt: noteStamp(),
        updatedAt: noteStamp(),
        pinned: false,
        pinAlias: null,
      };
      fake.notes = [note, ...fake.notes];
      return note as T;
    }
    case 'update_note': {
      const note = fake.notes.find((candidate) => candidate.id === String(args.id));
      // `gone`, as Rust answers it: a note deleted from under an open editor is a race, not a
      // failure, and the editor has a message for exactly that.
      if (!note) return { outcome: 'gone' } as T;
      const title = String(args.title ?? '').trim();
      const body = String(args.body ?? '');
      // A guarded save from an older copy is refused with what is held (`notes::update_if_unchanged`).
      if (typeof args.base === 'string' && args.base !== note.updatedAt) {
        return (note.title === title && note.body === body ? { outcome: 'written', note } : { outcome: 'changed', note: { ...note } }) as T;
      }
      note.title = title;
      note.body = body;
      // `noteStamp` is a clock of its own that only moves forward, so every write moves it.
      note.updatedAt = noteStamp();
      return { outcome: 'written', note } as T;
    }
    case 'delete_note': {
      const before = fake.notes.length;
      fake.notes = fake.notes.filter((note) => note.id !== String(args.id));
      fake.stickies.delete(String(args.id));
      return (fake.notes.length < before) as T;
    }
    // "Make a note" / "Make a sticky" (`stickies::from_clip`): Rust's refusals, and the note made
    // of the clip's text — the clip itself untouched.
    case 'note_from_clip': {
      if (args.sticky === true) refuseUnlessStickiesOn();
      const clip = fake.clips.find((candidate) => candidate.id === String(args.clipId));
      if (!clip) throw new Error('That clip is gone.');
      if ((clip.meta as Record<string, unknown>).secret === true) {
        throw new Error('A hidden clip cannot become a note — show it first.');
      }
      const body = clip.previewText;
      const stamp = noteStamp();
      const note: Note = {
        id: `note-${++seq}`,
        title: body.split('\n').map((line) => line.trim()).find((line) => line !== '') ?? '',
        body,
        createdAt: stamp,
        updatedAt: stamp,
        pinned: false,
        pinAlias: null,
      };
      fake.notes = [note, ...fake.notes];
      if (args.sticky === true) fake.stickies.add(note.id);
      return { note: { ...note }, warning: null } as T;
    }
    // "Copy text from image" and a note or a sticky of it (`recall::image_text`): the lines copied,
    // or the note made of the picture's text — `null` and `0` for one with none.
    // The rules, refusals and words are `src/ipc/mockImageText.ts`'s, shared with the harness's double.
    case 'copy_image_text': {
      const lines = lineCount(mockImageText(fake.clips, String(args.clipId), fakeExcludedApps(), false));
      if (lines === 0) return { lines: 0, outcome: null } as T;
      return { ...fake.imageCopyOutcome, lines } as T;
    }
    case 'note_from_image': {
      if (args.sticky === true) refuseUnlessStickiesOn();
      const body = mockImageText(fake.clips, String(args.clipId), fakeExcludedApps(), true);
      if (body === '') return null as T;
      const title = imageNoteTitle(body);
      const stamp = noteStamp();
      const note: Note = {
        id: `note-${++seq}`,
        title,
        body,
        createdAt: stamp,
        updatedAt: stamp,
        pinned: false,
        pinAlias: null,
      };
      fake.notes = [note, ...fake.notes];
      if (args.sticky === true) fake.stickies.add(note.id);
      return { note: { ...note }, warning: null } as T;
    }
    case 'note_from_clip_undo': {
      const note = fake.notes.find((candidate) => candidate.id === String(args.noteId));
      if (!note) return false as T;
      if (note.updatedAt !== String(args.made)) {
        throw new Error(`“${note.title}” was changed after it was made, so Undo left it. Delete it from Notes if you meant to.`);
      }
      fake.notes = fake.notes.filter((candidate) => candidate !== note);
      fake.stickies.delete(note.id);
      return true as T;
    }
    // The stickies' hub-side commands (`stickies/hubHooks.ts`, `stickyCommands.ts`).
    case 'sticky_focus_if_open':
      return fake.stickies.has(String(args.noteId)) as T;
    case 'sticky_make':
      refuseUnlessStickiesOn();
      if (!fake.notes.some((note) => note.id === String(args.noteId))) throw new Error('That note is no longer there.');
      fake.stickies.add(String(args.noteId));
      return null as T;
    case 'stickies_toggle':
      refuseUnlessStickiesOn();
      if (fake.stickies.size === 0) throw new Error('No stickies yet.');
      return `${fake.stickies.size} shown.` as T;
    case 'set_note_pinned': {
      const note = fake.notes.find((candidate) => candidate.id === String(args.id));
      if (!note) return null as T;
      note.pinned = Boolean(args.pinned);
      return note as T;
    }

    /** `{ url }` → nothing; refused outside Rust's allowlist (`http`, `https`, `mailto`). */
    case 'open_url': {
      const url = String(args.url ?? '');
      if (!/^(https?:|mailto:)/.test(url)) throw new Error('open_url: only http, https and mailto');
      return undefined as T;
    }
    // ── Recall (`src-tauri/src/recall/`) ──────────────────────────────────
    case 'semantic_search':
      return fake.meaning as T;
    case 'open_clip_source':
    case 'paste_clip_as_quote': {
      // Rust's rule (`recall::source::of_clip`): only a clip with a page, and never a hidden one.
      const clip = fake.clips.find((c) => c.id === String(args.clipId));
      const meta = (clip?.meta ?? {}) as { sourceUrl?: unknown; secret?: unknown };
      if (typeof meta.sourceUrl !== 'string' || meta.secret === true) {
        throw new Error('This clip has no page to go back to.');
      }
      return undefined as T;
    }
    // ── The Obsidian vault ────────────────────────────────────────────────
    case 'vault_status':
      return fake.vault.status as T;
    case 'vault_search': {
      const q = String(args.query ?? '').trim().toLowerCase();
      const found = fake.vault.hits.filter(
        (hit) => q === '' || `${hit.path} ${hit.title} ${hit.snippet}`.toLowerCase().includes(q),
      );
      return found.slice(0, Number(args.limit ?? 20)) as T;
    }
    case 'vault_open':
      fake.vault.opened.push(String(args.path));
      return undefined as T;
    case 'ask_attachment': {
      // The kinds the field's ⌘↵ chips read beside `@vault`'s: a clip — refused when hidden, as
      // Rust refuses it whatever the chip showed — and a file (`files::attach`): the text Rust
      // would read, Rust's refusal for one it never reads, and for one in the cloud the refusal
      // `download` lifts.
      if (args.kind === 'clip') {
        const clip = fake.clips.find((c) => c.id === String(args.id));
        if (!clip) throw new Error('that clip is no longer in the history');
        if ((clip.meta as { secret?: unknown } | null)?.secret === true) {
          throw new Error('Hidden clips are never sent to an AI provider.');
        }
        const label = clip.previewText.replace(/\s+/g, ' ').trim().slice(0, 60);
        return [
          { cite: `${CLIP_LINK}${clip.id}`, label, detail: clip.source?.appName ?? null, text: clip.previewText, chars: clip.previewText.length, truncated: false },
        ] as T;
      }
      if (args.kind === 'file') {
        const path = String(args.id);
        if (fake.files.inCloud.includes(path) && args.download !== true) {
          throw new Error('That file is in OneDrive and not on this Mac — reading it downloads it.');
        }
        const text = fake.files.attachments[path];
        if (text === undefined) throw new Error('That holds keys or passwords, so Dibs does not read it out.');
        if (fake.files.inCloud.includes(path)) fake.files.downloaded.push(path);
        const label = path.split('/').pop() ?? '';
        return [{ cite: `${FILE_LINK}${path}`, label, detail: path, text, chars: text.length, truncated: false }] as T;
      }
      if (args.kind !== 'vault') throw new Error(`testing invoke: ask_attachment '${String(args.kind)}' is not faked`);
      const path = String(args.id);
      const text = fake.vault.texts[path];
      if (text === undefined) throw new Error('that note does not exist');
      if (text === null) {
        throw new Error('that note is marked private (dibs: private, or #private), so it is never sent to an AI provider');
      }
      const title = path.split('/').pop()!.replace(/\.md$/, '');
      return [
        {
          contentKind: 'vault',
          cite: `[[${path.replace(/\.md$/, '')}]]`,
          label: title,
          detail: path,
          chars: text.length,
          truncated: false,
          reference: {
            vaultId: args.vaultId,
            path,
            heading: typeof args.heading === 'string' ? args.heading : null,
            label: title,
            maxChars: 64 * 1024,
            presentation: 'attachment',
          },
        },
      ] as T;
    }
    case 'vault_open_link':
      // Rust resolves the citation to its note (`Vault::resolve_note`); the fake keeps what it was
      // asked to open, as it does for `vault_open`.
      fake.vault.opened.push(String(args.link));
      return undefined as T;
    case 'vault_link': {
      const name = String(args.path).split('/').pop()!.replace(/\.md$/, '');
      return `[[${name}${typeof args.heading === 'string' && args.heading !== '' ? `#${args.heading}` : ''}]]` as T;
    }
    case 'vault_templates':
      return fake.vault.templates as T;
    case 'vault_append_clip':
    case 'vault_create_from_clip': {
      // Rust's `clip_text`: the clip by id, and never a hidden one.
      const clip = fake.clips.find((c) => c.id === String(args.clipId));
      if (!clip) throw new Error('that clip is gone');
      if ((clip.meta as { secret?: unknown }).secret === true) throw new Error('a hidden clip is never written to the vault');
      fake.vault.writes.push({ cmd, args });
      const target = args.target as { kind: string; path?: string } | undefined;
      const path =
        cmd === 'vault_create_from_clip'
          ? `${String(args.title)}.md`
          : target?.kind === 'today'
            ? 'Daily/2026-10-27.md'
            : String(target?.path);
      const written: VaultWrite = { path, title: path.split('/').pop()!.replace(/\.md$/, ''), created: cmd === 'vault_create_from_clip' };
      return written as T;
    }
    case 'vault_choose_folder':
      return null as T;
    case 'vault_rebuild':
    case 'vault_erase_index':
      return fake.vault.status as T;
    case 'vault_notes_migrate':
      return { files: [], written: 0, applied: Boolean(args.apply) } as T;

    // ── Files from the field ──────────────────────────────────────────────
    case 'files_search':
      // As `ipc::commands::refuse_unless_files_on` refuses: a fake that answered here would let a
      // test pass on a search production never runs (AGENTS.md §1.5's corollary).
      if (fake.settings['files.enabled'] === false) {
        throw new Error('Files are off — Settings › General › Find files with / and ~ turns them on.');
      }
      return (fake.files.byQuery[String(args.query ?? '')] ?? fake.files.hits) as T;
    case 'files_op': {
      const op = (args.op ?? {}) as Record<string, unknown>;
      fake.files.ops.push(op);
      return (fake.files.opResults[String(op.op)] ?? { kind: 'done', message: null, path: null, close: false }) as T;
    }
    case 'files_open': {
      const path = String(args.path ?? '');
      const reveal = args.reveal === true || fake.files.hits.some((hit) => hit.path === path && hit.reveals);
      fake.files.opened.push({ path, reveal });
      return reveal as T;
    }

    // ── Apple Shortcuts and the calendar ─────────────────────────────────
    case 'shortcuts_status':
      return {
        enabled: true,
        count: fake.miniApps.shortcuts.length,
        refreshing: false,
        unlisted: false,
        error: null,
        ...fake.miniApps.status,
      } as T;
    case 'shortcuts_search': {
      // The test names the rows a text gets; Rust's matching rules are its own tests'.
      const q = String(args.query ?? '').trim();
      return (q === '' && args.scoped !== true ? [] : fake.miniApps.shortcuts.filter((row) => fake.miniApps.matches(q, row))) as T;
    }
    case 'shortcuts_run': {
      const request = args.request as { shortcutId: string };
      const row = fake.miniApps.shortcuts.find((r) => r.id === request.shortcutId);
      if (!row) throw new Error('That shortcut is not in your library any more.');
      fake.miniApps.runs += 1;
      const runId = `fake-shortcut-run-${fake.miniApps.runs}`;
      const channel = args.onEvent as { onmessage: (event: unknown) => void } | undefined;
      const outcome: ShortcutOutcome = { runId, name: row.name, state: 'done', text: fake.miniApps.output, truncated: false, totalBytes: fake.miniApps.output.length, message: null };
      const finish = (ended: ShortcutOutcome) => {
        delete fake.miniApps.live[runId];
        channel?.onmessage({ type: 'finished', outcome: ended });
      };
      fake.miniApps.live[runId] = finish;
      // A held run goes on until it is stopped or the test ends it (`fake.miniApps.finishAll`) —
      // the way a shortcut waiting on its own question does. Otherwise it answers at once.
      if (!fake.miniApps.hold) setTimeout(() => finish(outcome), 0);
      else fake.miniApps.held[runId] = () => finish(outcome);
      return { runId, name: row.name } as T;
    }
    case 'shortcuts_cancel': {
      const runId = String(args.runId);
      const finish = fake.miniApps.live[runId];
      delete fake.miniApps.held[runId];
      if (finish) setTimeout(() => finish({ runId, name: '', state: 'stopped', text: '', truncated: false, totalBytes: 0, message: null }), 0);
      return undefined as T;
    }
    case 'shortcuts_paste':
    case 'shortcuts_copy':
      fake.miniApps.pasted.push({ cmd, runId: String(args.runId) });
      return undefined as T;
    // ⌘. with no field run going: the shortcuts a test says are running on clips, stopped.
    case 'shortcuts_stop_verbs': {
      const stopped = fake.miniApps.verbsRunning;
      fake.miniApps.verbsRunning = [];
      return stopped as T;
    }
    case 'agenda_preview': {
      const preview = fake.miniApps.agenda;
      return (preview !== null && preview.query === String(args.text ?? '').trim() ? preview : null) as T;
    }
    case 'agenda_run':
      if (fake.miniApps.answer === null) throw new Error('That is not something Dibs can ask the calendar.');
      return fake.miniApps.answer as T;
    case 'agenda_peek':
      return null as T;
    case 'agenda_undo':
      return undefined as T;
    case 'agenda_access':
      return { events: 'notDetermined', reminders: 'notDetermined' } as T;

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
      return mockBoards(cmd, args, { clips: () => fake.clips }) as T;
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
      return mockSnippets(cmd, args, { clips: () => fake.clips, excludedApps: fakeExcludedApps }) as T;

    // ── System Settings: inert, or the harness's catalogue when a test asks for it ──────────
    case 'settings_panes_status':
    case 'settings_panes_search':
    case 'settings_panes_open':
    case 'settings_panes_copy_link':
    case 'settings_panes_icon': {
      const on = fake.settings['launcher.systemSettings'] !== false;
      if (fake.settingsPanes.live && fake.settingsPanes.building && on) {
        if (cmd === 'settings_panes_status') return { enabled: true, ready: false, building: true, panes: 0 } as T;
        if (cmd === 'settings_panes_search') return { rows: [], ready: false } as T;
      }
      if (fake.settingsPanes.live) return mockSettingsPanes(cmd, args, on) as T;
      if (cmd === 'settings_panes_status') return { enabled: on, ready: on, building: false, panes: 0 } as T;
      if (cmd === 'settings_panes_search') return { rows: [], ready: on } as T;
      if (cmd === 'settings_panes_icon') return null as T;
      throw new Error("That setting isn't on this Mac any more.");
    }

    default:
      throw new Error(`testing invoke: unhandled command '${cmd}'`);
  }
}

/** Shortcuts and the calendar, inert: nothing matches, nothing is a calendar question. */
function defaultFakeMiniApps() {
  return {
    shortcuts: [] as ShortcutRow[],
    /** What `shortcuts_status` says over the library's own count: a listing running, or one that failed. */
    status: {} as Partial<{ refreshing: boolean; unlisted: boolean; error: string | null }>,
    /** Whether `row` is one of the rows `query` gets — a prefix of its name, by default. */
    matches: (query: string, row: ShortcutRow) => row.name.toLowerCase().startsWith(query.toLowerCase()),
    /** What every run gives back. */
    output: '',
    /** Runs do not end by themselves: each waits for ⎋ or for `finishAll`. */
    hold: false,
    /** The held runs, by id, each ending as it would have. */
    held: {} as Record<string, () => void>,
    /** Every run still going, by id: how it ends, given how. */
    live: {} as Record<string, (outcome: ShortcutOutcome) => void>,
    /** End every held run, as each would have ended by itself. */
    finishAll(): void {
      for (const [id, finish] of Object.entries(this.held)) {
        delete this.held[id];
        finish();
      }
    },
    runs: 0,
    pasted: [] as { cmd: string; runId: string }[],
    /** The shortcuts running on clips, by name, for ⌘. to stop (`shortcuts_stop_verbs`). */
    verbsRunning: [] as string[],
    /** The calendar row for one text, when there is one. */
    agenda: null as AgendaPreview | null,
    /** What ↵ on it answers. */
    answer: null as AgendaAnswer | null,
  };
}

/**
 * A monotonic ISO timestamp for notes.
 *
 * Counted rather than read from the clock: two notes written in one test land inside
 * the same millisecond, and an ordering assertion against `Date.now()` would be
 * asserting how fast the machine is — the same reason `store::notes`'s own tests
 * backdate instead of racing the wall clock.
 */
let noteClock = 0;
function noteStamp(): string {
  noteClock += 1000;
  return new Date(Date.UTC(2026, 8, 16) + noteClock).toISOString();
}

/** Mirrors `store::notes::preview_of` — one line, 200 characters. */
function noteSummary(note: Note): NoteSummary {
  return {
    id: note.id,
    title: note.title,
    preview: note.body.replace(/[\n\r\t]/g, ' ').trim().slice(0, 200),
    createdAt: note.createdAt,
    updatedAt: note.updatedAt,
    pinned: note.pinned,
    pinAlias: note.pinAlias,
  };
}

export async function onEvent(name: string, handler: Handler): Promise<() => void> {
  const set = listeners.get(name) ?? new Set<Handler>();
  set.add(handler);
  listeners.set(name, set);
  return () => set.delete(handler);
}

export function emitMock(name: string, payload: unknown): void {
  /**
   * `settings:changed` moves the backend's own copy too, because in production it
   * already has.
   *
   * `ipc::commands::set_setting` writes the store and *then* emits, so the event is
   * Rust's announcement of a completed write — there is no moment in the app where a
   * listener has the new value and the backend does not. A double that only notified
   * listeners left exactly that moment available, which is a lie in the *lenient*
   * direction: it lets a test pass against a backend state the app can never be in.
   *
   * This used to matter most for `clipboard.searchMode`, because `list_clips` read the
   * mode off the settings store rather than taking it as an argument. It does not any
   * more — the mode travels with the request — and the moment that read created is
   * exactly the race that change closed. The mirroring stays for every preference the
   * commands here still read out of band (`clipboard.sortBy`, the eviction budgets),
   * and for `get_settings`, which has to agree with the events already emitted.
   */
  if (name === 'settings:changed') {
    const { key, value } = (payload ?? {}) as { key?: unknown; value?: unknown };
    if (typeof key === 'string') fake.settings[key] = value;
  }
  // Same argument: the capture loop records the refusal in `LastRefusal` and *then* emits, so
  // a listener that re-reads `capture_refusal` on the event must find it there.
  if (name === 'capture:refused') fake.captureRefusal = payload as CaptureRefusal;
  // And the store holds the damage before the daily check's loop sends it.
  if (name === 'database:damaged') fake.databaseDamage = payload as DatabaseDamage;
  // And Rust has kept the finished answer before `ai:done` goes (`ai::answered::Recording`).
  if (name === 'ai:done') {
    const { turnId } = (payload ?? {}) as { turnId?: unknown };
    if (typeof turnId === 'string') fake.finishedTurns.add(turnId);
  }
  listeners.get(name)?.forEach((handler) => handler(payload));
}

let seq = 0;

/**
 * A `Clip` with realistic defaults. Only the fields a test is about need to be
 * passed, so what a test is asserting stays visible.
 */
export function makeClip(partial: Partial<Clip> = {}): Clip {
  seq += 1;
  const text = partial.previewText ?? `clip ${seq}`;
  return {
    id: partial.id ?? `clip-${seq}`,
    kind: partial.kind ?? 'text',
    hash: partial.hash ?? `hash-${seq}`,
    previewText: text,
    flavors: partial.flavors ?? [
      // `byteSize` is `bigint` in the generated contract but arrives from JSON
      // as a number; the cast keeps the fixture honest about what the wire does.
      { uti: 'public.utf8-plain-text', byteSize: text.length as unknown as bigint, inline: true },
    ],
    source: partial.source ?? { bundleId: 'com.apple.Terminal', appName: 'Terminal' },
    firstCopiedAt: partial.firstCopiedAt ?? '2026-09-10T10:00:00.000Z',
    lastCopiedAt: partial.lastCopiedAt ?? '2026-09-14T10:00:00.000Z',
    copyCount: partial.copyCount ?? 1,
    pinned: partial.pinned ?? false,
    pinAlias: partial.pinAlias ?? null,
    meta: partial.meta ?? {},
  };
}

/** The shipped defaults (§7.4), as `get_settings` would return them. */
export function defaultFakeSettings(): Record<string, unknown> {
  return {
    /**
     * **Off**, as shipped (`schema.rs`, AGENTS.md §1.7). A test about Ask states its premise
     * with `fake.settings['ai.enabled'] = true` — the user who turned it on — rather than
     * inheriting a default no fresh install has.
     */
    'ai.enabled': false,
    'clipboard.searchMode': 'fuzzy',
    'clipboard.historySize': 0,
    'appearance.previewWidth': 400,
    'appearance.showApplicationIcons': false,
    'appearance.showFooter': true,
    'appearance.showSearch': true,
    'appearance.showTitle': true,
    /** Off, as shipped: the field's chip names the scope. A test about the strip turns it on. */
    'ui.showTabs': false,
    'appearance.highlightMatches': true,
    /** One dial; the row height follows it. Mirrors the schema default. */
    'appearance.textSize': 15,
    /**
     * **Closed**, unlike the shipped default.
     *
     * `schema.rs` ships `previewAutoOpen: true` and that is the product's behaviour —
     * `the_preview_pane_ships_open` asserts it. This fake says `false` because a pane that is
     * always up duplicates every row's text into the document, and then `getByText` finds two
     * of everything: the assertion "the row shows ⌥A" starts failing because the *pane* shows
     * it too. A fake exists to be controllable, so the noisy state is opt-in per test.
     */
    'appearance.previewAutoOpen': false,
    'behavior.numericShortcutsEnabled': true,
    'behavior.pasteAutomatically': true,
    'hotkey.pin': 'Alt+P',
    'hotkey.delete': 'Alt+Backspace',
    // ⌘Y, not ⌃Space. macOS claims ⌃Space for switching input sources, so a panel
    // bound to it never sees the key — which is what "neither should the Preview
    // [work]" turned out to be.
    //
    // Spelled `Cmd+Y` rather than the schema's `CmdOrCtrl+Y`, and that is not a
    // divergence: `CmdOrCtrl` *is* Command on the only platform Dibs ships to. It has
    // to be spelled out here because `accelerator.ts` resolves the token from
    // `navigator.platform`, and under jsdom that is empty — so `CmdOrCtrl` would parse as
    // **Ctrl** and every test would be pressing a chord the app never uses.
    'hotkey.togglePreview': 'Cmd+Y',
    // `hotkey.rename` is deliberately absent, so the tests keep exercising the
    // panel's fallback to `CLIPBOARD_SETTING_FALLBACKS` — the same path it takes
    // against a backend one version behind. ⌥R rather than ⌥N there: ⌥N is a dead
    // key and macOS may never dispatch it at all.
  };
}

/**
 * The four modes, spelled out here rather than imported from `./search`.
 *
 * Duplicated **deliberately**, the way `FakeBundles` duplicates the URL scheme allowlist
 * (AGENTS.md §1.5's corollary): this list is the double's copy of `store::search::MODES`, and
 * a double that borrowed the renderer's own list could not refuse a mode the renderer had
 * invented — which is precisely the disagreement it exists to catch.
 */
const FAKE_SEARCH_MODES = ['exact', 'fuzzy', 'regex', 'mixed'] as const;

type FakeSearchMode = (typeof FAKE_SEARCH_MODES)[number];
const FAKE_CLIP_SORTS = ['lastCopiedAt', 'firstCopiedAt', 'numberOfCopies'] as const;
type FakeClipSort = (typeof FAKE_CLIP_SORTS)[number];

function requiredClipSort(args: Record<string, unknown>): FakeClipSort {
  const value = args.sort;
  const known = FAKE_CLIP_SORTS.find((sort) => sort === value);
  if (!known) {
    throw new Error(`list_clips: unknown or missing sort '${String(value)}'; expected one of ${FAKE_CLIP_SORTS.join(', ')}`);
  }
  return known;
}

function sortFakeClips(clips: readonly Clip[], sort: FakeClipSort): Clip[] {
  const value = (clip: Clip): number =>
    sort === 'numberOfCopies'
      ? clip.copyCount
      : Date.parse(sort === 'lastCopiedAt' ? clip.lastCopiedAt : clip.firstCopiedAt);
  return [...clips].sort((a, b) => Number(b.pinned) - Number(a.pinned) || value(b) - value(a));
}

/**
 * The mode a `list_clips` request names, or the rejection Rust would give.
 *
 * Required, with no default and no `Option` on either side of the wire: a caller that omits
 * it is a caller whose search would fail against the real binary (Tauri cannot deserialize the
 * command at all) while quietly passing here, and one that names a mode this build does not
 * know would get a page of results from a mode nobody asked for — §1.1 with an answer attached.
 * The message names the value *and* the modes that work, mirroring
 * `store::search::SearchMode::parse`, because "invalid mode" tells the next person nothing.
 */
function requiredSearchMode(args: Record<string, unknown>): FakeSearchMode {
  const value = args.mode;
  if (typeof value !== 'string') {
    throw new Error('list_clips: mode is required — a search has to say how to read its query');
  }
  const known = FAKE_SEARCH_MODES.find((mode) => mode === value);
  if (!known) {
    throw new Error(
      `list_clips: unknown search mode '${value}'; expected one of ${FAKE_SEARCH_MODES.join(', ')}`,
    );
  }
  return known;
}

/**
 * The fake backend's search predicate for one mode.
 *
 * A deliberately small mirror of `store::search`: exact is a substring, fuzzy is a
 * subsequence, regex is a `RegExp`, mixed is either. What it is *not* is a reimplementation —
 * it exists so a surface test can assert "the backend filtered and the renderer drew what came
 * back", which is the seam that moved.
 *
 * It matches the clip's **name** as well as its text. `results.ts` matches the label locally,
 * and now that the backend filters first, a clip findable only by its name has to survive the
 * backend or naming stops working — the same gap that had to be fixed in `search.rs` itself.
 */
function matchesFakeSearch(query: string, mode: FakeSearchMode): (clip: Clip) => boolean {
  const needle = query.toLowerCase();
  /**
   * The same needle with whitespace dropped, for the subsequence **only**.
   *
   * `Matcher::subsequence` filters whitespace out of the query and `Matcher::substring`
   * does not, so `ret fn` finds `retry function` in Rust — the example
   * `store::search::SearchMode::Fuzzy`'s own doc comment gives — and used to match
   * nothing here or in `src/ipc/mock.ts`. Dropping it for `exact` too would go the
   * other way and make the double accept what production refuses, which is the
   * direction AGENTS.md §1.5's corollary forbids.
   */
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

  let pattern: RegExp | null = null;
  if (mode === 'regex') {
    try {
      pattern = new RegExp(query, 'i');
    } catch {
      // A malformed pattern matches nothing here. The real backend returns an error the
      // surface renders; a test that needs *that* puts `list_clips` in `fake.failures`.
      pattern = null;
    }
  }

  const test = (haystack: string): boolean => {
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

  return (clip) => {
    const label = (clip.meta as { label?: unknown }).label;
    return test(clip.previewText) || (typeof label === 'string' && test(label));
  };
}
