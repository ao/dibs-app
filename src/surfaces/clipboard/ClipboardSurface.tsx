/**
 * The clipboard surface — a full-parity Maccy replacement (§7.3), and the hub
 * every other surface is now a mode of.
 *
 * ## The shape of the thing
 *
 * A floating, non-activating panel: a real search field, a pinned section with
 * its own height budget, a windowed history, an optional preview pane, and a
 * footer. Rows are 44px and single-line, because showing twenty clips at once
 * beats showing six large tiles (§15.4) — density is the feature.
 *
 * ## One window, three modes
 *
 * "The AI screen and the CLIPBOARD screen seem like 2 completely separate
 * apps.... we need to integrate them all in together.... same with the
 * applauncher." They were separate: three windows, three hotkeys, three React
 * trees. This window is now the hub and the others are modes inside it —
 * ⌘1 Clips, ⌘2 Apps, ⌘3 Ask — which needs no new `SurfaceId` (frozen, §5)
 * because no window is being added. The modes are one keystroke apart, so there
 * is no routing menu and no extra hop; a menu-then-choose design would be
 * strictly slower than what Spotlight and Tuna already do.
 *
 * Rust decides which mode a hotkey lands in (`surfaces::hub_mode_for`): ⌥Space
 * shows this window and asks for Ask, while ⌘⇧M shows it and names no mode at
 * all. Both arrive as `surface:shown`, and a payload without a `mode` means
 * *leave the mode alone* — pressing the clipboard's own hotkey must not throw
 * away the mode the user switched to with ⌘2.
 *
 * `AskSurface` is mounted the first time the Ask tab is shown with Ask AI on, and then
 * kept across tab switches — see `askLive` and the mount comment below. Its keymap runs
 * only while it is frontmost (`active`). Turning Ask AI off is the one thing that
 * unmounts it.
 *
 * ## Keyboard-first is the entire product
 *
 * One document-level keymap per mode owns every chord, so the search field can
 * keep DOM focus at all times. That is what makes ⌘A, ⌥←/→ and ⌘←/→ work in the
 * search box — Maccy closed those as `wontfix` (#311, #428) because `NSMenu` could
 * not host a text field, and a webview gets them for nothing (§15.3). The panel
 * therefore intercepts a deliberately *small*, named set of chords and lets
 * everything else fall through to the input.
 *
 * Exactly one of those keymaps is subscribed at a time, from one
 * `addEventListener`; above them sits `onHubKeyDown`, which owns the handful of
 * chords that belong to the window rather than to a mode. See both for why the
 * discipline is "unsubscribe", not "ignore".
 *
 * The pin / delete / preview chords come from `hotkey.pin`, `hotkey.delete` and
 * `hotkey.togglePreview` rather than from constants, so rebinding one is a
 * settings change (parity: "configurable modifiers"). The paste-the-nth-clip
 * chords — ⌘<`NUMERIC_PASTE_FIRST_INDEX` + 1> through ⌘9, so ⌘6–⌘9 as
 * `modes.ts` currently stands — obey `behavior.numericShortcutsEnabled`, which
 * exists because those chords collide with the frontmost app's own (#1392). The
 * digits below that boundary are the **tab** chords (⌘1–⌘5: All, Clips,
 * Launcher, Notes, Ask) and are not part of it, because they are how the user
 * gets around the window at all. Both ranges are derived from `TABS` rather than
 * written down twice — see `modes.ts`.
 *
 * ## The ⌘K overlay
 *
 * `→` on the selected clip mounts Stream G's `ActionsPanel` over this one
 * (`variant="overlay"`), which is the verb half of verb-object (§9): the noun is
 * already selected, so `→` only has to pick a verb. It is an overlay rather than
 * a fourth window because a fourth window needs a fourth `SurfaceId`, and
 * `SurfaceId` is frozen (§5).
 *
 * While it is mounted **this keymap unsubscribes itself**. Both keymaps listen
 * on the document, so a host listener that merely ignored the overlay would
 * still double-handle every chord the two share — ⎋ would dismiss the overlay
 * *and* hide the window, and ⇥ would mark the clip twice, which in a toggle
 * means marking and instantly unmarking it.
 *
 * ## The footer action bar
 *
 * Preferences, About, Clear and Quit, in their own row under the counts
 * (`FooterActions`). Every one of them was previously reachable only through the
 * menu bar item, which can be invisible for three separate reasons the app cannot
 * detect — the same argument that put ⌘, in this keymap.
 *
 * The two that raise a sheet do it the way the ⌘K overlay does: `PanelSheet` owns
 * the keyboard and this keymap stands down, because ↵ on a focused "Clear
 * unpinned" button has to press that button rather than paste a clip. Clear also
 * asks first, and the safe answer — pins and named clips kept — is the default,
 * since naming a clip pins it and a named clip is usually a credential.
 */
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import type { Clip, FileHit, Note } from '@dibs/api';
import { invoke } from '../../ipc/client';
import { onDibsEvent } from '../../ipc/events';
import { Crashed, ErrorBoundary, Toast } from '../../ui';
import { ActionsPanel } from '../actions/ActionsPanel';
import { listActionsFor } from '../actions/actionsIpc';
import { PASTE_AS_VERB } from '../actions/structure';
import { ACTION_SETTINGS, stringSetting } from '../actions/settings';
import { describeEffect } from '../actions/stackView';
import type { ActionTarget } from '../actions/types';
import { AskOff } from '../ask/AskOff';
import { AskSurface, type AskRequest } from '../ask/AskSurface';
import { AboutPanel } from './AboutPanel';
import { AppList } from './AppList';
import { ClearConfirm } from './ClearConfirm';
import { HiddenClipDeleteConfirm } from './HiddenClipDeleteConfirm';
import { DeletedHint } from './DeletedHint';
import { useDeletedItems } from './useDeletedItems';
import {
  UNDO_TOAST_MS,
  clearedMessage,
  deletedMessage,
  erasedMessage,
  forgetFinishedMessage,
  clearFinishedMessage,
  isUndoChord,
  offersUndo,
  restoredMessage,
  undoRoute,
} from './undoDelete';
import { ClipPreview } from './ClipPreview';
import { ClipRow } from './ClipRow';
import { DegradedBanner } from './DegradedBanner';
import { DatabaseRecoveryBanner } from './DatabaseRecoveryBanner';
import { HotkeyConflictBanner } from './HotkeyConflictBanner';
import { InstanceNoticeBanner } from './InstanceNoticeBanner';
import { loadPasswordManagers } from './passwordManagers';
import { CaptureRefusalBanner } from './CaptureRefusalBanner';
import { SyncNotesBanner } from '../sync/SyncNotesBanner';
import { LIMITS_SECTION } from './sizeLimits';
import { useCaptureRefusal } from './useCaptureRefusal';
import { UpdateBanner } from './UpdateBanner';
import { StorageTrimBanner } from './StorageTrimBanner';
import { FooterActions } from './FooterActions';
import { highlightColorStyle } from './HighlightedText';
import { ImageViewer } from './ImageViewer';
import { ModeTabs, MODE_PANEL_ID } from './ModeTabs';
import { NoteEditor } from './NoteEditor';
import { NoteList } from './NoteList';
import { PinnedSection } from './PinnedSection';
import { RenameField } from './RenameField';
import { VirtualList, optionId } from './VirtualList';
import {
  formatAccelerator,
  imeHoldsTheKeyboard,
  isImeKeystroke,
  matchesChord,
  numericShortcutIndex,
  parseAccelerator,
  pinAliasLetter,
  type KeyEventLike,
} from './accelerator';
// `openSettings` is deliberately not imported: Settings is a pane of this window now,
// so opening it is `setSettingsPane`, not a round trip asking Rust to raise a window.
// The command still exists for the status item, which has no webview to ask.
import {
  clearHistory,
  clearNotice,
  eraseHistory,
  forgetNotice,
  quitApp,
  revealLog,
  takePendingPane,
  tourShown,
} from './appIpc';
import { SettingsSurface } from '../settings/SettingsSurface';
import { launchApp, runCommand } from './launcherIpc';
import {
  NUMERIC_PASTE_FIRST_INDEX,
  TAB_LABELS,
  modeForChord,
  requestedMode,
  tabChordLabel,
  type Mode,
} from './modes';
import { UnifiedList, describeSections } from './UnifiedList';
import { buildSections, flatten, latchKind, type Row } from './rows';
import {
  allPlaceholder,
  CHIP_LABELS,
  HINT_LINE,
  chipFromTyping,
  chipPrefix,
  routeField,
  type ChipScope,
  type FieldChipScope,
  type FieldRoute,
} from './prefix';
import { fieldSections } from './scopes';
import { dibsCommands, matchDibs } from './dibsCommands';
import { makeStickyFromHub, openUnlessSticky } from '../stickies/hubHooks';
import { runStickyCommand } from '../stickies/stickyCommands';
import { isFromClipView, makeFromClip } from '../stickies/fromClip';
import { isImageTextView, readImageText } from './imageText';
import { isMakeStickyChord } from '../stickies/stickyChord';
import { openFile, refreshFiles, useFiles } from './useFiles';
import { DestinationChip, FileSheet } from './files/FileSheet';
import { useFileMode, type FileMode } from './files/useFileMode';
import { ScopeChip } from './ScopeChip';
import { ScopeEmptyLine } from './FieldRows';
import { FieldAnswerCard, FieldAskHint, FieldCardHints, fieldKeys } from './FieldAnswerCard';
import { pasteText } from './fieldAskIpc';
import { isAskChord, useFieldAsk } from './useFieldAsk';
import { startAfterSelection, withSelection } from './selection';
import { useSelection } from './useSelection';
import { verbChord } from './aiVerbs';
import { useOnDeviceNotice } from '../ask/useOnDeviceStatus';
import type { ThreadHandoff } from '../ask/useAsk';
import { cursorAfterRebuild, type CursorMark } from './cursor';
import { useQueryLatches } from './useQueryLatches';
import { useLauncher } from './useLauncher';
import { clockAndLocale, useAnswer } from './useAnswer';
import { CONFIRM_LIVE_CHORD, LiveAnswersConfirm } from './LiveAnswersConfirm';
import { activateAnswer, answerEnterHint, answerTakesTheCursor, canCopyAnswer } from './AnswerRow';
import { useMeaning } from './useMeaning';
import { meaningRows, meaningTitle, meaningVaultRows } from './recall';
import { openClipSource, pasteClipAsQuote } from './recallIpc';
import { useConversations } from './useConversations';
import { useDatabaseRecovery } from './useDatabaseRecovery';
import { useHotkeyConflicts } from './useHotkeyConflicts';
import { useInstanceNotice } from './useInstanceNotice';
import { useNotes } from './useNotes';
import { useVault } from './useVault';
import { AgendaCard, AgendaCardHints } from './agenda/AgendaViews';
import { useAgenda, useAgendaPreview, useAgendaSuggestions } from './agenda/useAgenda';
import { ShortcutCard, ShortcutCardHints } from './shortcuts/ShortcutViews';
import { isStopChord, useShortcutRun } from './shortcuts/useShortcutRun';
import { stopShortcutVerbs } from './shortcuts/shortcutsIpc';
import { useShortcuts } from './shortcuts/useShortcuts';
import { BOARD_DELETE_VIEW, isBoardView, useBoards, type ToastAction } from './boards/useBoards';
import { SNIPPET_FROM_CLIP_VIEW, useSnippets } from './snippets/useSnippets';
import { agendaTakesTheCursor, calendarScopeNote, shortcutsScopeNote } from './shortcuts/sections';
import { VaultConflictsBadge, claimVaultCopy } from './VaultRow';
import { everyRowKeys } from './keymap/everyRow';
import { EveryRowHelpKeys, HelpKeys, LevelHelpKeys, useTranslates } from './keymap/HelpKeys';
import { dispatchRowChord, helpKeys, type RowChordEnv } from './keymap/rowChords';
import { boardRowHints } from './boards/hints';
import { paneRowHints, settingsScopeNote } from './settingsPanes/sections';
import { useSettingsPanes } from './settingsPanes/useSettingsPanes';
import { snippetRowHints } from './snippets/hints';
import { VaultSheet, isVaultView, type VaultView } from './VaultSheet';
import { notesModeRow, notesModeSections } from './vaultRows';
import { vaultOpen, vaultOpenLink, type VaultWrite } from './vaultIpc';
import type { Citation } from '../ask/citations';
import { conversationsCitingClip } from '../ask/askIpc';
import { getNote, noteTitle } from './notesIpc';
import {
  copyText,
  deleteClip,
  hiddenDeleteConfirmationRequired,
  undoDelete,
  errorMessage,
  setClipLabel,
  setClipSecret,
  togglePinned,
} from './clipboardIpc';
import {
  clipLabel,
  clipSecret,
  countLabel,
  formatBytes,
  listSetSize,
  pluralize,
  previewIsPartial,
} from './format';
import { rankClips, type RankedClip } from './results';
import { createMatcher, SEARCH_MODES } from './search';
import { usePasteReadiness, type PasteState } from './usePasteReadiness';
import { COPIED_PRESS_IT_YOURSELF, copyOnlyMessage, refusedPasteBack } from './pasteRefusal';
import { useClips } from './useClips';
import { useHoverPreview } from './useHoverPreview';
import { useSettings } from './useSettings';
import { textMetrics, textSizeStyle } from './textMetrics';
import { useStackMarks } from './useStackMarks';
import { CwdChip, ShellHints, StdinChip } from './shell/ShellChips';
import { ShellView } from './shell/ShellView';
import { enableShell, pasteOutput, reason as shellReason, runsGivenClip } from './shell/shellIpc';
import type { StdinSource } from './shell/runs';
import { useShell } from './shell/useShell';
import './clipboard.css';
import './files/files.css';

// The row height is no longer a constant: it follows `appearance.textSize`, because a
// bigger font in a fixed row is a cramped row. `textMetrics` derives both from one
// setting, so the number the virtual list multiplies and the token the CSS reads cannot
// disagree — which a `const` beside a token could only ask for, never enforce.

/**
 * The last ⌘<digit> that pastes: nine, because ⌘0 is not a natural "tenth".
 *
 * The *first* is `NUMERIC_PASTE_FIRST_INDEX`, which is `TABS.length` — the
 * leading digits belong to the tab strip (⌘1–⌘5 today), so pasting starts at
 * ⌘6 and moves on its own if a tab is ever added or removed.
 */
const NUMERIC_SHORTCUT_COUNT = 9;

/** The route of a field with a chip on, or outside All: no prefix at all. */
const NO_ROUTE: FieldRoute = { kind: 'all' };

/**
 * The two footer chords, as glyphs.
 *
 * Written out rather than passed through `formatAccelerator`, because unlike the
 * pin / delete / preview chords these are *not* settings — they are hardcoded in
 * `onHubKeyDown` (⌘, has to be, since it is the fallback route to the window that
 * edits the settings). Formatting a string that no schema entry backs would only
 * dress up a constant as a preference. `formatAccelerator` also has no glyph for
 * `Comma`, which is the honest signal that this is not one of its cases.
 */
const PREFERENCES_CHORD_LABEL = '⌘,';
const QUIT_CHORD_LABEL = '⌘Q';

/** ⌘↵ in the live-answers confirmation: the keyboard's explicit yes. */
const LIVE_CHORD = parseAccelerator(CONFIRM_LIVE_CHORD);

/**
 * The clip history listbox's `id`, which also names each of its options
 * (`optionId`).
 *
 * The search field never gives up DOM focus — not to the list, not to the pinned
 * section, not for the lifetime of the panel. So the list cannot be *focused*; it
 * has to be *addressed*, and the only vocabulary for that is `role="combobox"` on
 * the field with `aria-controls` naming the listbox and `aria-activedescendant`
 * naming the live option. Both take an IDREF, so the id is the mechanism rather
 * than a convenience, and it is a constant rather than a `useId()` because the
 * one thing a Tier 1 scenario can read is a literal.
 *
 * Fixed string and not per-instance: exactly one clipboard panel is mounted at a
 * time (`main.tsx` renders one surface per window), so a generated id would buy
 * uniqueness nothing needs and cost every assertion its name.
 */
const CLIP_LIST_ID = 'dibs-hub-cliplist';

/**
 * How long "Quit again to leave without it" stands after a quit was refused over a note that would
 * not save: long enough to read the toast and press ⌘Q again, short of a quit that is not an
 * answer to it.
 */
const QUIT_AGAIN_MS = 10_000;

/**
 * The keys whose auto-repeat a mode keymap still sees: the ones that move a cursor. Holding one
 * is how a long list is walked; holding anything else repeated an act (see `heldClaim`).
 */
const REPEATING_KEYS: ReadonlySet<string> = new Set(['ArrowDown', 'ArrowUp', 'PageDown', 'PageUp']);

/** A keystroke as a chord — the physical key and the modifiers held — for `heldClaim`. */
function heldChord(event: KeyboardEvent): string {
  const mods = [event.metaKey, event.altKey, event.ctrlKey, event.shiftKey].map(Number).join('');
  return `${event.code}:${mods}`;
}

/** A mixed row's identity for `cursor.ts`: type and id, the pair `rows.indexOf` compares. */
function rowKey(row: Row): string {
  return rowKeyOf(row.type, row.id);
}

function rowKeyOf(type: Row['type'], id: string): string {
  return `${type}\u0000${id}`;
}

export interface ClipboardSurfaceProps {
  /**
   * Which mode to open in. `main.tsx` reads it from `?mode=`, so every mode is
   * developable and screenshottable on its own in `npm run dev:web` — the same
   * courtesy `?surface=` already extends to the surfaces.
   *
   * In the app this is always absent: Rust decides the mode per hotkey and says
   * so in `surface:shown`.
   */
  readonly initialMode?: Mode;
}

export function ClipboardSurface({ initialMode }: ClipboardSurfaceProps = {}) {
  const { settings, setSetting, loaded: settingsLoaded } = useSettings();
  const pasteBack = usePasteReadiness();
  const marks = useStackMarks();
  /**
   * The Ask AI switch (`ai.enabled`, off by default). While it is off the Ask tab shows
   * `AskOff` — what Ask does, and the switch — and `AskSurface` is not mounted (`askLive`), so
   * nothing in this window reads the provider catalogue, a conversation or a key. There are no
   * conversation rows either. Rust withholds the rest — ⌥Space, the tray item, the `ai.*`
   * verbs, every provider call.
   */
  const aiEnabled = settings.bool('ai.enabled');
  /** `files.enabled`: off, `/` and `~` are search text — no Files rows, no `files_search` (`prefix.ts`). */
  const filesEnabled = settings.bool('files.enabled');
  /**
   * `stickies.enabled`: off, no door here makes a sticky — ⌥⌘S on a note and in the editor, the
   * editor's ▤, `>`'s rows — and Rust refuses the rest (`stickies::commands::refuse_unless_on`).
   */
  const stickiesEnabled = settings.bool('stickies.enabled');

  const [mode, setMode] = useState<Mode>(initialMode ?? 'all');
  /**
   * Whether `AskSurface` has been shown, with Ask AI on, since the switch last moved.
   *
   * Mounted lazily and then kept: Ask's first paint costs four IPC calls
   * (settings, providers, saved prompts, the selection capture), and a user who
   * only ever pastes clips should not pay them. Once it is up it stays up, even
   * hidden, because it holds a conversation and possibly a streaming turn —
   * unmounting on a mode switch would drop an answer mid-stream.
   *
   * Latched by an effect below, never by `switchMode`: the Ask tab is reachable with the
   * switch off (it shows `AskOff`), and a latch set then would mount Ask *behind another tab*
   * the moment the switch was turned on from Settings.
   */
  const [askMounted, setAskMounted] = useState(false);
  /**
   * Whether `AskSurface` is in the DOM: Ask AI on, and Ask showing or shown before.
   *
   * `mode === 'ask'` is here as well as in the latch, so the render that first shows the tab
   * mounts Ask in the same commit rather than one effect later. Turning the switch off
   * unmounts it and clears the latch; the next mount is a fresh one, made when Ask is shown.
   */
  const askLive = aiEnabled && (askMounted || mode === 'ask');
  /**
   * How many times this window has been put on screen — one per `surface:shown` for it.
   *
   * Handed to Ask with whether Ask is the tab showing, because a reopen onto the Ask tab is an
   * arrival too, and arrivals are when Ask re-reads the frontmost selection. Ask cannot tell by
   * itself: Rust says `'clipboard'` on every show, and the tab may not have changed at all.
   */
  const [shows, setShows] = useState(0);

  /**
   * What the user has typed, and what the panel searched for — two values, because
   * an input method makes them different for the length of a composition.
   *
   * `fieldText` is the field's own value. It follows every keystroke, including the
   * ones inside a composition, and it has to: the input is controlled, and a
   * controlled input whose `value` stops following the keystrokes cannot hold a
   * composition at all — React writes the stale value back and the candidate window
   * loses the text the user is in the middle of choosing.
   *
   * `query` is what the search pipeline sees, and it is held still while a
   * composition is open. Everything downstream reads it — the six fetch hooks, the
   * matcher, the three selection-reset effects, both empty states and the
   * highlighters — so each of them is asking about a string the user has committed
   * to rather than about a half-composed one.
   *
   * **Why both halves and not just the suppression.** Gating requests *while*
   * composing and stopping there gives `(0 during, 0 after)`: a list that never
   * updates at all for anyone whose input method composes, who would type a query
   * and watch nothing happen. The second half — exactly one request *when the
   * composition commits* — is `onCompositionEnd` below, and it is the half that is
   * about the user. See `70-epics/EPIC-05-search-that-finds-it.md` criterion 5 of
   * `T-05.4`, which says so, and `features/search-normalisation/`'s
   * `DIBS-430-a-composition-owns-the-bare-keys.feature`, which measures the pair.
   */
  const [fieldText, setFieldText] = useState('');
  const [query, setQuery] = useState('');
  /**
   * All's own chips — Vault (`@vault`) and Dibs (`>`, `@cmd`) — which narrow All rather than
   * being a tab of their own. The other chips *are* the mode: `@notes` and ⌘4 are one state
   * (`prefix.ts`, design G8), so the chip showing is [`chip`] below, derived from both.
   */
  const [allScope, setAllScope] = useState<
    'vault' | 'dibs' | 'shell' | 'shortcuts' | 'calendar' | 'boards' | 'snippets' | 'settings' | null
  >(null);
  /** What was typed to make the chip on, for Backspace to give back (`chipPrefix`). */
  const [chipOrigin, setChipOrigin] = useState<string | null>(null);
  /**
   * The `!` chip — All's own like Vault and Dibs, but its view and keys are the shell's
   * (`shell/useShell.ts`), which turns it on and off through `setShellChip`.
   */
  const shellChip = allScope === 'shell';
  const setShellChip = useCallback((on: boolean) => {
    if (on) {
      setMode('all');
      setAllScope('shell');
      setChipOrigin('!');
    } else {
      setAllScope((scope) => (scope === 'shell' ? null : scope));
    }
  }, []);
  /**
   * Whether anything was pasted or dropped into the field since it was last empty. A paste never
   * makes a chip and never offers scope words: a quoted mail's `> On Mon … wrote:` and a CSS
   * `@media` rule are searches. State for the routing a render reads, and a ref for the `input`
   * that can arrive in the same tick as its `paste`.
   */
  const [pasted, setPasted] = useState(false);
  const pastedRef = useRef(false);
  /**
   * What All's searches look for: the field, and nothing under the `!` chip — a command is not a
   * search of the history, and typing one must not send it to every source as a query. Nor under
   * `;` or `@boards`, whose rows are their own (`snippets/`, `boards/`, which read `query`): what is
   * typed there is a snippet's name and the answer to its question, or a board's filter, and every
   * All source — the clip search, the vault, the sentence model, the latches, notes, conversations —
   * searched it on each keystroke for rows nothing drew (bug hunt 040 #8).
   */
  // And under `@settings`, whose rows are System Settings' alone (`settingsPanes/`).
  const routedQuery = shellChip || allScope === 'boards' || allScope === 'snippets' || allScope === 'settings' ? '' : query;
  const markPasted = useCallback((on: boolean) => {
    pastedRef.current = on;
    setPasted(on);
  }, []);
  /**
   * True between `compositionstart` and `compositionend` on the search field.
   *
   * A ref and not state, because `onChange` and `onCompositionEnd` can land in the
   * same tick: a `useState` value read inside `onChange` is the value from the render
   * that scheduled the handler, which is one keystroke stale exactly when it matters.
   *
   * **It is cleared on reopen and on blur as well, because `compositionend` can be
   * lost and a stuck flag used to end searching for the session.** The path is
   * measured: a ⌘ or ⌥ chord reaches the app while a composition is open *by design* —
   * that is `DIBS-430` #2's whole point, `isImeKeystroke`'s *"a composition owns the bare
   * keys, and a chord with ⌘ or ⌥ held is still ours"* (`src/ui/ime.ts`) — and `close()` calls
   * `hide_surface` and nothing else, so the webview hides and this component stays
   * mounted (`src/main.tsx` mounts it once with no key, and `DIBS-048` is an entire
   * capability about a reopened panel keeping its query). The flag survived the hide
   * set, and after that **every keystroke updated the field and none updated the query:
   * the user typed and the list never changed again.**
   *
   * **Why the recovery is on reopen and not in `onChange`, which is where it was first
   * written and where it was wrong.** The first fix made this a three-state machine:
   * one `input` with `isComposing` false kept the gate, a second one cleared it, on the
   * reasoning that nothing legitimately fires two non-composing `input`s inside one
   * composition. **That reasoning is false, and an auditor measured it against this
   * component.** A DOM that under-reports `isComposing` — which is the exact failure
   * the second signal in this pair exists to cover — fires a run of them, and the
   * machine then issued a request on every keystroke after the second: four inputs
   * inside one open composition produced `["ni","nih","niho","日本"]`, three of them
   * mid-composition, where the plain boolean produced `["日本"]` alone. **The fix for a
   * latch cannot live on the event whose unreliability caused the latch.** Nothing an
   * `input` carries tells "the composition ended and nobody said so" apart from "the
   * composition is open and the flag is wrong", so the recovery has to come from
   * somewhere that is not an `input`: the panel being shown again, or the field losing
   * focus. Both are unambiguous and neither is in the hot path.
   */
  const composingRef = useRef(false);
  /**
   * Clear the field and the query together.
   *
   * One function rather than two `set` calls at each site. Two states that must agree
   * and two independent writers is a bug waiting for the third writer, and both
   * callers — a scope switch, and handing the typed text to Ask — mean both. The
   * composition flag is cleared with them: if the field is emptied mid-composition
   * there is no composition left to wait for, and no `compositionend` need arrive to
   * say so.
   */
  const clearField = useCallback(() => {
    composingRef.current = false;
    setFieldText('');
    setQuery('');
    pastedRef.current = false;
    setPasted(false);
  }, []);
  /** The chip on the field: the mode's own, or one of All's — `null` in All itself. */
  const chip: ChipScope | null = mode === 'all' ? allScope : mode;
  /**
   * The latest mode decision, including one queued in this browser task but not rendered yet.
   *
   * React batches keydowns delivered in one task. Reading `mode` and `chip` from the handler's
   * render made the fourth of a rapid ⌘3, ⌘4, ⌘1, ⌘2 sequence compare against the original Clips
   * mode and interpret ⌘2 as "press the active tab again", widening back to All. These refs move
   * with each decision synchronously; render writes keep every non-keyboard mode change in step.
   */
  const modeForKeys = useRef(mode);
  const chipForKeys = useRef<ChipScope | null>(chip);
  modeForKeys.current = mode;
  chipForKeys.current = chip;
  /**
   * What the unscoped field's prefix means (`prefix.ts`). Only in All with no chip: inside a
   * chip every character is the search, and the other tabs search exactly what was typed.
   */
  const fieldRoute = useMemo<FieldRoute>(
    () => (mode === 'all' && allScope === null ? routeField({ text: query, pasted, files: filesEnabled }) : NO_ROUTE),
    [allScope, filesEnabled, mode, pasted, query],
  );
  const [selected, setSelected] = useState(0);
  /** Whether the user moved the Clips cursor since it last started an answer (`cursor.ts`). */
  const clipsMoved = useRef(false);
  /** Put the Clips cursor somewhere on purpose — the user's move, which a rebuild then follows. */
  const placeClipsCursor = useCallback((next: number | ((i: number) => number)) => {
    clipsMoved.current = true;
    setSelected(next);
  }, []);
  /**
   * Apps mode's own cursor.
   *
   * Separate from `selected` on purpose: that one indexes the clip list, and one
   * shared number would mean switching modes silently pointed at whatever
   * happened to occupy that row in the other list — the same class of bug the
   * ⌘K overlay avoids by holding a clip *id*.
   */
  const [appSelected, setAppSelected] = useState(0);
  /** Notes mode's own cursor — its own for the same reason `appSelected` is. */
  const [noteSelected, setNoteSelected] = useState(0);
  /**
   * The note being edited, with its body, or `null` for the list.
   *
   * The whole `Note` rather than an id, because the editor needs the body and the
   * list rows carry only a preview — so opening one is a fetch, and holding the
   * result here is what makes the editor's first paint immediate rather than empty.
   */
  const [openNote, setOpenNote] = useState<Note | null>(null);
  const [pinsCollapsed, setPinsCollapsed] = useState(false);
  const [previewOpen, setPreviewOpen] = useState(false);
  /**
   * What the ⌘K overlay is acting on, or `null` when it is shut.
   *
   * A `(type, id)` pair rather than a clip id, because `→` now works on a launcher row
   * too — "the applications show in the list, when i hover over them i am not able to
   * press right key to get to their actions". Carrying the type is what lets the id be
   * looked up in the right list: a clip id indexes `flat`, an application id indexes the
   * launcher's own snapshot, and the two id spaces are not interchangeable.
   *
   * A clip target also carries **the clip as it was when → was pressed**. The overlay is about
   * that clip, and a list that is merely *filtered* under it — a search landing a few
   * milliseconds after the →, which is exactly what CI caught — must not take it away. Only
   * the clip ceasing to exist closes the overlay (the `clip:removed` / `history:cleared`
   * effect below); the live row, when there is one, still wins for fresh data.
   */
  const [actionsOn, setActionsOn] = useState<
    // `structure`: opened by ⌥↵ straight onto "Paste table as…" (`hotkey.pasteAs`).
    | { type: 'clip'; id: string; clip: Clip; structure?: boolean }
    | { type: 'app'; id: string }
    // A file or folder from `~`/`/` (`files/`): its path is the noun, checked again in Rust.
    | { type: 'file'; id: string; file: FileHit }
    | null
  >(null);
  /** The file the ⌘K overlay was last opened on — what a `files:*` view it names is about. */
  const fileTargetRef = useRef<FileHit | null>(null);
  /** The file rows' mode (`files/useFileMode`), for the callbacks declared before it. */
  const filesRef = useRef<FileMode | null>(null);
  /** The id of the clip whose name is being edited, or `null`. */
  const [renamingOn, setRenamingOn] = useState<string | null>(null);
  /** Which modal sheet is up, or `null`. Only ever one can own the keyboard. */
  const [sheet, setSheet] = useState<
    | 'about'
    | 'clear'
    | { kind: 'hidden-delete'; clip: Clip; afterDelete?: (held: boolean) => void }
    | null
  >(null);
  /** An `obsidian.*` verb's sheet, on the clip it ran on (`VaultSheet`). */
  const [vaultSheet, setVaultSheet] = useState<{
    readonly view: VaultView;
    readonly clipId: string;
    readonly root: string | null;
  } | null>(null);
  /**
   * The Settings pane's requested screen, or `null` when Settings is closed.
   *
   * **A pane, not a mode, and not a window.** Settings used to be a separate
   * decorated window and failed twice to be visible — once to the activation policy,
   * once by opening beneath the `alwaysOnTop` panel that launched it. "it would be
   * more ideal if it opened in the same window that we do everything else in. we
   * should never have it more complex or less UX than we need to."
   *
   * Not a fifth mode either: the tabs are the four places your *content* lives, and
   * Settings, Permissions and the Tour are screens about the *application*. A fifth
   * tab would also have taken another ⌘<digit> from the numeric paste range.
   *
   * The string is the screen — `'settings'`, `'tour'`, `'permissions'`, or a section
   * name — so one piece of state answers both "is it open" and "showing what".
   */
  const [settingsPane, setSettingsPane] = useState<string | null>(null);
  // The password managers `clipUncertain` knows Ask's refusals by (`passwordManagers.ts`), read
  // once: no ⌘↵ or one-key verb is offered on a row Rust will not send (AGENTS.md §1.1).
  useEffect(() => {
    void loadPasswordManagers();
  }, []);
  /**
   * The clip id being shown full size, or `null`.
   *
   * An id rather than the clip, so the viewer follows a clip that gets rewritten under it
   * and unmounts if the clip goes away — the same rule `actionsOn` follows, and for the
   * same reason: a view holding a frozen copy of a row shows a moment that has passed.
   */
  const [imageOn, setImageOn] = useState<string | null>(null);
  /**
   * What the next question is about, when a verb settled it.
   *
   * Held here rather than inside `AskSurface` because the *host* knows: the verb ran on a row
   * this component owns, and Ask's own capture reads the frontmost application's selection,
   * which is a different thing entirely.
   */
  const [askContext, setAskContext] = useState<{
    text: string;
    source: string;
    /** The text is the clip's 4 KiB preview and the clip is longer (`previewIsPartial`). */
    truncated: boolean;
    /** The clip it is, which Ask reads again at ↵ — hidden since, it is not sent. */
    clipId: string | null;
  } | null>(null);
  /**
   * A conversation Ask should reopen, or `null` for a fresh thread.
   *
   * The id rather than the conversation, because the messages are a fetch and `AskSurface`
   * already owns `get_conversation` — handing it the id keeps the loading, the failure
   * toast and the composer focus in the one place that knows what to do with them.
   */
  const [askResumeId, setAskResumeId] = useState<AskRequest | null>(null);
  /**
   * A question typed in the main field and handed to Ask's composer, or `null`.
   *
   * Distinct from `askContext`: that is the *subject* a verb settled, this is the user's own
   * words. Held here rather than pushed into Ask imperatively, because Ask stays mounted
   * across visits and the hub has no handle on its state.
   */
  const [askQuestion, setAskQuestion] = useState<AskRequest | null>(null);
  /** The last `AskRequest.seq` handed out. A ref: nothing renders from the counter itself. */
  const askRequests = useRef(0);
  /** A new request for `value` — new even when the value is not (see `AskRequest`). */
  const askRequest = useCallback((value: string): AskRequest => {
    askRequests.current += 1;
    return { value, seq: askRequests.current };
  }, []);
  /**
   * The one transient report, and the third field is what makes it clearable.
   *
   * `explains` records *which paste-back state this sentence was true of*. A toast
   * saying "press ⌘V to paste it yourself" stops being true the moment the user
   * grants Accessibility in System Settings — which they can do with the panel
   * open, because macOS does not require a relaunch — and nothing re-evaluated a
   * live toast, so the advice outlived the fact. Only toasts that carry it are
   * cleared by a readiness change; a confirmation like "Pinned." is about a clip
   * and has nothing to do with the permission, and the secure-input refusal has no
   * readiness state at all (`secure_input_enabled` is an inherent method on
   * `MacPaster`, not a `Paster` method, so `paste_readiness` cannot see it).
   */
  const [toast, setToast] = useState<{
    message: string;
    variant: 'info' | 'error';
    explains?: PasteState['kind'];
    /** An Undo button, on the report of a delete ⌘Z can take back (`DIBS-M55`). */
    action?: { readonly label: string; readonly onActivate: () => void };
    /** How long an info toast stays, when it must outlast a confirmation's — Ask's one-time notice. */
    durationMs?: number;
    /**
     * Which report this is — a counter, never read for its value.
     *
     * It exists to be the `<Toast>` element's `key`, and that is the only thing it is
     * for. `Toast`'s timer resets when its `message` changes, because `message` is the
     * only identity the props carry; that cannot tell a *second* `"Pinned."` from a
     * re-render of the first, so a repeated identical confirmation inherited whatever
     * was left of the previous one's 2.5 seconds and could flash. React's own identity
     * signal for "this is a new thing, not the old thing re-rendered" is `key`, and
     * only the caller knows a new report happened — so supplying it is the caller's
     * job, not something the primitive can derive.
     */
    seq: number;
  } | null>(null);
  /**
   * The next report's `seq`. A ref and not state: nothing renders from it, and a second
   * state update per toast would be a re-render bought for nothing.
   */
  const toastSeq = useRef(0);
  /** The identity of the toast on screen, updated synchronously with every replacement/dismissal. */
  const toastIdentity = useRef<number | null>(null);
  const dismissToast = useCallback(() => {
    toastIdentity.current = null;
    setToast(null);
  }, []);
  const currentToastIdentity = useCallback(() => toastIdentity.current, []);
  const searchRef = useRef<HTMLInputElement>(null);
  /** The footer action bar, so ⇧⇥ can move keyboard focus into it. */
  const actionBarRef = useRef<HTMLDivElement>(null);
  /** The pane `AskSurface` is mounted in, so the hub can hand it the keyboard. */
  const askRef = useRef<HTMLDivElement>(null);
  /** The Ask tab's card while Ask AI is off (`AskOff`), for the same reason. */
  const askOffRef = useRef<HTMLDivElement>(null);
  /** The note editor's body field, so a re-shown window puts the caret back in it. */
  const noteRef = useRef<HTMLTextAreaElement>(null);
  /** The note editor's pending save, written on demand before a quit or a hide (`flushRef`). */
  const noteFlushRef = useRef<(() => Promise<string | null>) | null>(null);
  /**
   * Destructured rather than kept as an object, so `clearHover` is a stable
   * reference. The keymap depends on it transitively, and the keymap is a
   * document listener that re-subscribes whenever its identity changes — an
   * object literal that changed on every hover would tear down and re-add a
   * `keydown` listener on every pixel of mouse travel.
   */
  const { hoveredId, onRowMove: onRowHover, clear: clearHover } = useHoverPreview();

  /**
   * The *search* mode — fuzzy, exact, regex, mixed.
   *
   * Spelled out rather than left as `mode`, because `mode` is now the window's
   * mode (Clips / Apps / Ask) and two things called `mode` in one keymap is how a
   * ⌘2 ends up doing the wrong one.
   */
  const searchMode = settings.searchMode();
  const {
    clips,
    historyCount,
    historyBytes,
    truncated,
    loadMore,
    loading,
    error,
    reload,
    removeLocal,
    replaceLocal,
    restoreLocal,
  } = useClips(
    routedQuery,
    searchMode,
    settings.sortBy(),
    settings.int('clipboard.historySize'),
  );

  /**
   * Apps mode's rows: every application, narrowed by the query.
   *
   * Asked for only while a mode that draws application rows is on screen — mounting
   * the hub must not cost a walk of /Applications nobody is looking at — but **once**
   * per such arrival rather than once per keystroke, because the narrowing is now
   * local (`useLauncher`, `launcherIpc::filterApps`). ⌘1 and ⌘3 are both such modes,
   * so moving between them is not a refetch.
   *
   * ⌘1 shares the hook, and the empty-query rule it has to keep is `rows.ts`'s, not
   * this call's: `buildSections` routes an empty query to `keptSections`, which never
   * reads `apps`. So "applications are absent from the empty view on purpose"
   * (decision D1, DIBS-031) holds structurally, and holds whatever this hook returns.
   *
   * The third argument is the one thing ⌘1 and ⌘3 do **not** share: whether applications
   * are the whole list. Only ⌘3's list is allowed the fuzzy fallback, because only there
   * does it fill an empty list rather than invent a section in a list of clips — see
   * `useLauncher`'s `appsAreTheWholeList`, and `unified.test.tsx` for the absence.
   */
  const launcher = useLauncher(routedQuery, mode === 'apps' || mode === 'all', mode === 'apps');

  /**
   * Notes mode's rows.
   *
   * Shaped like the launcher: an empty query is a list rather than a prompt. It was
   * once the exception — "a list of every installed bundle is noise" was the reason
   * Apps mode showed nothing — and that reason is gone, reported as "the launcher
   * panel should show all the applications". See `useNotes`.
   */
  const notes = useNotes(routedQuery, mode === 'notes' || mode === 'all');
  /**
   * The Obsidian vault's notes (`useVault`): in All once something is typed, beside Dibs's
   * own; in Notes under them, the most recently edited before anything is typed.
   */
  // All shows five (`MIXED_CAPS.vault`); Notes and the Vault chip are scopes, and show more —
  // the Vault chip its most recent notes before anything is typed, as Notes does.
  const vaultScoped = mode === 'notes' || allScope === 'vault';
  const vault = useVault(routedQuery, vaultScoped || (mode === 'all' && routedQuery.trim() !== ''), vaultScoped ? 30 : 8);
  /**
   * Saved conversations, searched only from the mixed list.
   *
   * Not in the Clips, Notes or Launcher scopes: a scope is a promise about what the list
   * holds, and ⌘2 promising clips and then returning a conversation would break it. All is
   * where everything meets, and All is where "how do i get back to that Ask" is answered.
   */
  // And only while Ask AI is on: a conversation row opens Ask, so with it off the row is a
  // control that could only refuse.
  const conversations = useConversations(routedQuery, mode === 'all' && aiEnabled);
  const refreshChats = conversations.refresh;
  /**
   * Chords another application took first.
   *
   * Not gated on a mode: a taken hotkey is a fact about the whole app, and the banner has
   * to be visible in whichever view the user opened — which, when the *clipboard* chord
   * is the one that was refused, is whatever the tray menu gave them.
   */
  const hotkeyConflicts = useHotkeyConflicts();
  /**
   * A history that could not be read on this launch, and damage found since that the next
   * launch will repair.
   *
   * `null` on every ordinary launch, so the banner costs nothing. Not gated on a mode: a lost
   * history is a fact about the whole app.
   */
  const dbRecovery = useDatabaseRecovery();
  /**
   * Which build is running, when it is not the one the user last asked for: a handover whose
   * successor never started, or an older copy kept out (`instance.rs`). Not gated on a mode.
   */
  const instanceNotice = useInstanceNotice();
  /**
   * A copy too large for a limit the user set, which was therefore not recorded (TKT-057).
   * `null` on every ordinary session. Not gated on a mode: the copy is missing from all of them.
   */
  const captureRefusal = useCaptureRefusal();
  /**
   * What the query means, when it means anything — `answers::route` (`useAnswer`).
   *
   * Only in All, like conversations: a scope is a promise about what the list holds, and ⌘2
   * promising clips and then answering `2+2` would break it.
   */
  // Not under All's own chips either, for the same promise. Under `=` the router is asked for
  // what follows the sign (`prefix.ts`); the results below still search the whole text.
  const calculation = useAnswer(
    fieldRoute.kind === 'answer' ? fieldRoute.expression : routedQuery,
    mode === 'all' && allScope === null,
    settings.bool('answers.live'),
  );

  /**
   * The user's Apple Shortcuts the text names (`shortcuts/`): in All by its prefix rule, every one
   * under `@shortcuts`. A keystroke reads Rust's cache; only a panel open lists (`useShortcuts`).
   */
  const shortcutsOn = settings.bool('shortcuts.enabled');
  const shortcuts = useShortcuts(
    routedQuery,
    mode !== 'all' || !shortcutsOn ? 'off' : allScope === 'shortcuts' ? 'scoped' : allScope === null ? 'all' : 'off',
    shortcutsOn,
  );
  /**
   * The calendar's row for the text (`agenda/`), in All and under `@calendar`: the grammar and the
   * clock, no EventKit — the calendar is read, and a reminder written, only on ↵.
   */
  const agendaOn = settings.bool('agenda.enabled') && mode === 'all' && (allScope === null || allScope === 'calendar');
  const agendaPreview = useAgendaPreview(routedQuery, agendaOn);
  const agendaSuggestions = useAgendaSuggestions(agendaOn && allScope === 'calendar' && routedQuery.trim() === '');
  /**
   * System Settings' panes and pages (`settingsPanes/`): in All by name and keyword, every pane under
   * `@settings`, one pane's pages after →. A keystroke reads Rust's snapshot; nothing while off.
   */
  const settingsPanesOn = settings.bool('launcher.systemSettings');
  const settingsPanes = useSettingsPanes({
    query: allScope === 'settings' ? query : routedQuery,
    scope: mode !== 'all' || !settingsPanesOn ? 'off' : allScope === 'settings' ? 'scoped' : allScope === null ? 'all' : 'off',
    enabled: settingsPanesOn,
    enterScope: useCallback(() => {
      setMode('all');
      setAllScope('settings');
      setChipOrigin('@settings');
    }, []),
    clearField,
  });
  /** Why `@shortcuts`, `@calendar` or `@settings` is empty, when that is not "nothing matched" (§1.1). */
  const scopeNote =
    allScope === 'shortcuts'
      ? shortcutsScopeNote(shortcutsOn, shortcuts.status)
      : allScope === 'calendar'
        ? calendarScopeNote(settings.bool('agenda.enabled'))
        : allScope === 'settings'
          ? settingsScopeNote(settingsPanesOn, settingsPanes.status, settingsPanes.ready, query, settingsPanes.drilled?.title ?? null)
          : null;

  /**
   * Boards (`@boards`, `boards/`) and snippets (`;`, `snippets/`): their rows for the text, their
   * keys and their sheets. The toast is defined further down, so it is reached through a ref.
   */
  const notifyLater = useRef<(message: string, variant?: 'info' | 'error', explains?: undefined, action?: ToastAction) => void>(() => {});
  /**
   * A mixed row the cursor is to stay on as the list rebuilds — a board or a clip just moved, the
   * board just left (`boards/`) — by `rowKey`, until a rebuild has it (the effect below the cursor).
   */
  const [mixedFollow, setMixedFollow] = useState<string | null>(null);
  const boards = useBoards({
    active: mode === 'all' && allScope === 'boards',
    query,
    mode: searchMode,
    notify: useCallback(
      (message: string, variant?: 'info' | 'error', action?: ToastAction) => notifyLater.current(message, variant, undefined, action),
      [],
    ),
    clearField,
    enterBoards: useCallback(() => {
      setMode('all');
      setAllScope('boards');
      setChipOrigin('@boards');
    }, []),
    follow: useCallback((type: Row['type'], id: string) => setMixedFollow(rowKeyOf(type, id)), []),
    marked: useCallback(() => (marks.state.phase === 'marking' ? marks.state.items : []), [marks.state]),
  });
  const snippets = useSnippets({
    active: mode === 'all' && allScope === 'snippets',
    query,
    notify: useCallback((message: string, variant?: 'info' | 'error') => notifyLater.current(message, variant), []),
    setField: useCallback((text: string) => {
      setFieldText(text);
      setQuery(text);
    }, []),
    searchEverything: useCallback(
      (text: string) => {
        setMode('all');
        setAllScope(null);
        setChipOrigin(null);
        // Set, not typed: `chipFromTyping` reads keystrokes, so `;x` here is a search for `;x`.
        markPasted(true);
        setFieldText(text);
        setQuery(text);
      },
      [markPasted],
    ),
    enterSnippets: useCallback(() => {
      setMode('all');
      setAllScope('snippets');
      setChipOrigin(';');
    }, []),
  });

  /**
   * Clips found by meaning — and by plain date and app words — that the clip search did not
   * find: the "by meaning" group under Clips (`recall.ts`, `useMeaning`). Only in All, like the
   * answer, and only while `recall.semantic` is on; of what All searches for.
   */
  const meaning = useMeaning(routedQuery, mode === 'all' && settings.bool('recall.semantic'));

  /**
   * What this query has resolved to before — the learned half of the ranking.
   *
   * Only in the mixed list: the scoped views show one type, so there is nothing for a
   * cross-type preference to reorder.
   */
  const latching = useQueryLatches(routedQuery, mode === 'all');

  /**
   * A clip the panel draws, by id — what a verb's view (`reveal`), the image viewer and the
   * vault sheet resolve the id they were handed against.
   *
   * Not `clips` alone. That is `useClips`' page — the word search — and All draws clip rows from
   * a second source: the "by meaning" group (`useMeaning`), which holds exactly the clips the
   * word search did *not* return. Looked up in `clips` only, a row from there resolved to
   * nothing, so "Ask AI about this" switched to Ask and handed it nothing: "It doesn't populate
   * the AI tab with the clip, it only takes me there." "Pipe into command…" did nothing at all,
   * the full-size viewer closed as it opened, and a new vault note started with no title.
   *
   * `clips` first, because it is the list `clip:updated` lands in.
   *
   * **And the open board's clips** (`useBoards`), a third source: a board holds clips from anywhere
   * in the history, and one older than the word search's page of 200 was in neither — so on a board
   * ⌥R closed as it opened, the viewer shut, "Ask AI about this" attached nothing and "Pipe into
   * command…" did nothing (bug hunt 040 #1).
   */
  const clipById = useCallback(
    (id: string): Clip | undefined =>
      clips.find((clip) => clip.id === id) ??
      meaning?.matches.find((match) => match.clip.id === id)?.clip ??
      boards.clips.find((clip) => clip.id === id),
    [boards.clips, clips, meaning],
  );

  /**
   * Text size and everything derived from it — the row height above all.
   *
   * `ROW_HEIGHT` used to be a module constant mirroring a CSS token by hand. Now both come
   * from one setting through `textMetrics`, so they cannot drift.
   */
  const metrics = useMemo(
    () => textMetrics(settings.int('appearance.textSize')),
    [settings],
  );
  const ROW_HEIGHT = metrics.rowHeight;

  /**
   * The pane follows `appearance.previewAutoOpen` **in both directions**.
   *
   * It used to only ever open — `if (autoOpen) setPreviewOpen(true)` — which is a real bug and
   * not only a test artefact: turning the setting *off* left the pane up until the app
   * restarted, because nothing ever set it back. It also misled the whole test suite, since
   * `useSettings` starts from the fallback table before `get_settings` resolves, so the first
   * render opened the pane and the arriving `false` could not close it again.
   *
   * Following the setting both ways does not fight the chord: the effect re-runs only when the
   * *setting* changes, so a manual toggle stands until the preference itself does.
   */
  const autoOpen = settings.bool('appearance.previewAutoOpen');
  useEffect(() => {
    setPreviewOpen(autoOpen);
  }, [autoOpen]);

  // ── Matching and ordering ──────────────────────────────────────────────
  const compiled = useMemo(() => createMatcher(searchMode, routedQuery), [searchMode, routedQuery]);
  /**
   * Inside a board the field is the board's own filter (`boards/sections.ts`), which the clip search
   * no longer sees (`routedQuery`) — and a pattern that does not compile is still the field's to
   * mark, as it is everywhere else.
   */
  const boardMatcher = useMemo(() => (boards.inBoard ? createMatcher(searchMode, query) : null), [boards.inBoard, query, searchMode]);
  const patternError = !compiled.ok ? compiled.error : boardMatcher !== null && !boardMatcher.ok ? boardMatcher.error : null;

  const results = useMemo(
    () =>
      rankClips(
        clips,
        compiled.ok ? compiled.matcher : null,
        compiled.ok && compiled.matchesEverything,
      ),
    [clips, compiled],
  );

  /**
   * The navigation order: pins first, then history — one sequence, so ↓ walks
   * out of the pinned section and into the list without a mode switch. A
   * collapsed pinned section drops out of it entirely, which is what makes
   * collapsing worth doing.
   */
  const flat = useMemo<readonly RankedClip[]>(
    () => (pinsCollapsed ? results.unpinned : [...results.pinned, ...results.unpinned]),
    [pinsCollapsed, results],
  );

  /**
   * Every clip matched, pins first, whatever the Clips tab's collapse says — the clips All draws.
   *
   * `flat` is the Clips tab's own sequence, and a collapsed pinned section belongs to that tab.
   * All draws every pin regardless, so its verbs look a clip up here: through `flat`, ↵, ⌥⌫
   * and a pin's ⌥<letter> on a pinned row in All did nothing while ⌘2's pins were collapsed,
   * and a rename there was closed the moment it opened. A pin's ⌥<letter> is looked up here in
   * the Clips tab too, because an alias is a chord the user gave the clip, and collapsing a
   * section to save room is not a reason for it to stop working.
   */
  const allClips = useMemo<readonly RankedClip[]>(
    () => [...results.pinned, ...results.unpinned],
    [results],
  );

  const pinCount = pinsCollapsed ? 0 : results.pinned.length;
  const current = flat[selected];

  /**
   * Which listbox the search field controls, and which option in it is live.
   *
   * `null` means "the field is a plain text box this frame" — no `role="combobox"`,
   * no `aria-controls`, no `aria-activedescendant`. That is not a fallback, it is
   * the only correct answer when there is nothing to name: `aria-controls` and
   * `aria-activedescendant` both take an IDREF, and an IDREF that resolves to
   * nothing is worse than an absent attribute, because a screen reader announces
   * the combobox pattern and then finds no popup in it.
   *
   * `null` for the whole field — not Clips. Apps, Notes and All draw their rows
   * through `AppList`, `NoteList` and `UnifiedList`, none of which takes an `id`.
   * Those three files are outside this change's paths, so their options have no ids
   * to point at and their lists stay unaddressed. Reported, not worked around.
   *
   * Inside Clips the role is unconditional and the *relationships* are what vary,
   * because a field that stops being a `combobox` when a query matches nothing is a
   * role change under the user mid-interaction, which is worse than an honest
   * `aria-expanded="false"`. Two relationships can be missing:
   *
   * 1. **No rows.** `flat.length === 0` draws `EmptyState` instead of the listbox,
   *    so there is no popup: `aria-expanded` is `false` and `aria-controls` is
   *    absent rather than naming an element that is not in the document.
   * 2. **The live row is a pinned row.** `PinnedSection` renders its own
   *    `role="listbox"` with its own options and takes no `id` either — also
   *    outside this change's paths. So while the selection sits in the pinned
   *    section (which, with the 6-pin fixture, is where it *starts*) the field can
   *    say a list exists but not which row is live. `aria-activedescendant` is
   *    absent rather than wrong for those six rows, and that is the single largest
   *    hole left in this capability. See the stream report for T-05.4.
   */
  const combobox = useMemo<{
    expanded: boolean;
    listId: string | undefined;
    activeOptionId: string | undefined;
  } | null>(() => {
    if (mode !== 'clips') return null;
    const expanded = flat.length > 0;
    return {
      expanded,
      listId: expanded ? CLIP_LIST_ID : undefined,
      // `optionId`'s index is the position in the whole navigable sequence, and
      // `selected` already is that — the pinned rows occupy `0 … pinCount - 1` and
      // `VirtualList` adds `posinsetOffset` back on. So no arithmetic here, which is
      // the point of indexing the ids that way.
      activeOptionId:
        expanded && selected >= pinCount && selected < flat.length
          ? optionId(CLIP_LIST_ID, selected)
          : undefined,
    };
  }, [flat.length, mode, pinCount, selected]);

  /**
   * The mixed list — clips, notes and applications in one sequence, grouped by type.
   *
   * What ⌘1 shows, and the reason the window stopped being four apps in a frame. See
   * `rows.ts` for why it groups rather than blending three incomparable scores.
   *
   * Built even when another scope is showing, because it costs one pass over lists that are
   * already in memory and because gating it on `mode` would mean the ⌘1 selection had to be
   * rebuilt — and re-clamped — on every switch back.
   */
  const meaningVault = useMemo(
    () => meaningVaultRows(meaning, new Set(vault.hits.map((hit) => hit.path))),
    [meaning, vault.hits],
  );
  const built = useMemo(
    () =>
      buildSections({
        clips: { pinned: results.pinned, unpinned: results.unpinned },
        notes: notes.notes,
        apps: launcher.apps,
        chats: conversations.chats,
        calc: calculation.answer,
        commands: launcher.commands,
        vault: vault.hits,
        query: routedQuery,
        latches: latching.latches,
        // Excluding every clip the search found, not only the eight All draws: "by meaning" is
        // for what the words missed.
        meaning: meaningRows(meaning, new Set([...results.pinned, ...results.unpinned].map((r) => r.clip.id))),
        // And the vault's notes by meaning that its word search did not find.
        meaningVault,
        meaningTitle: meaningTitle(meaning),
        // In All only: under `@settings` the rows are the chip's (`fieldSections`).
        sysPanes: mode === 'all' && allScope === null ? settingsPanes.rows : undefined,
      }),
    [
      allScope,
      mode,
      settingsPanes.rows,
      calculation.answer,
      meaning,
      meaningVault,
      vault.hits,
      conversations.chats,
      launcher.commands,
      latching.latches,
      launcher.apps,
      notes.notes,
      routedQuery,
      results.pinned,
      results.unpinned,
    ],
  );

  /** The file rows for `/…` and `~…`, above the results (`files.rs`). */
  const fileHits = useFiles(fieldRoute.kind === 'files' ? fieldRoute.path : null);
  const tabsShown = settings.bool('ui.showTabs');
  const shellEnabled = settings.bool('shell.enabled');
  /** Dibs's own commands the Dibs chip's text names (`dibsCommands.ts`). */
  const dibsMatches = useMemo(
    () =>
      allScope === 'dibs' ? matchDibs(dibsCommands({ aiEnabled, tabsShown, shellEnabled, stickiesEnabled }), query) : [],
    [aiEnabled, allScope, query, shellEnabled, stickiesEnabled, tabsShown],
  );

  /**
   * What was selected in the frontmost app when the panel opened (`ask_selection`), for the
   * Selection row at the top of All while Ask is on — never the cursor's starting row
   * (`selection.ts`, `useSelection`).
   */
  const inAllUnscoped = mode === 'all' && allScope === null;
  const selection = useSelection(aiEnabled, settings.raw);
  /**
   * …as the prefix or All's chip arranges it — the `?` sheet, the scope words `@` offers, files
   * above everything under `/` and `~`, the vault's notes under the Vault chip, Dibs's commands
   * and the Mac's under the Dibs chip (`scopes.ts`) — and then "Ask AI: …" slotted in, always
   * last, first only when forced with `? ` (`fieldIntent.ts`); and above it all, in All with Ask
   * on, the Selection row (`selection.ts`).
   */
  const sections = useMemo(
    () =>
      withSelection(
        fieldSections({
          built,
          route: fieldRoute,
          chip: allScope === 'shell' ? null : allScope,
          query,
          ai: aiEnabled,
          filesOn: filesEnabled,
          files: fileHits,
          dibs: dibsMatches,
          commands: allScope === 'dibs' ? launcher.commands : [],
          vault: vault.hits,
          meaningVault,
          shortcuts: shortcuts.rows,
          agenda: agendaPreview,
          agendaSuggestions,
          scopeNote,
          scoped: allScope === 'boards' ? boards.sections : allScope === 'snippets' ? snippets.sections : undefined,
          boardsInAll: inAllUnscoped ? boards.inAll : null,
          settingsPanes: allScope === 'settings' ? settingsPanes.rows : undefined,
        }),
        aiEnabled && inAllUnscoped ? selection : null,
      ),
    [
      agendaPreview,
      agendaSuggestions,
      aiEnabled,
      allScope,
      boards.inAll,
      boards.sections,
      snippets.sections,
      built,
      fieldRoute,
      fileHits,
      filesEnabled,
      inAllUnscoped,
      launcher.commands,
      dibsMatches,
      meaningVault,
      query,
      scopeNote,
      selection,
      shortcuts.rows,
      settingsPanes.rows,
      vault.hits,
    ],
  );

  /** The `?` (Help) sheet is what the list shows — its prefix rows, and the keys under them. */
  const helpUp = sections.some((section) => section.id === 'help');
  /** Whether ⌘⇧T does anything here, for the sheet's every-row keys (`useTranslates`). */
  const translates = useTranslates(helpUp, aiEnabled);

  /** The mixed list's own cursor, over the flattened sequence. */
  const [mixedSelected, setMixedSelected] = useState(0);
  const mixedRows = useMemo(() => flatten(sections), [sections]);
  /**
   * Where a cursor nobody moved starts: on the answer row only when it is a strong match, else on
   * the row below it (`answerTakesTheCursor`).
   *
   * "Below it" is the first result, or an Ask row the user forced with `? ` — never the Ask row
   * that is only there because it is always last. Its ↵ asks nothing until the user moves to it
   * (`useFieldAsk.activateAskRow`), so a cursor parked there by this rule would make ↵ do
   * nothing on a list whose only other row is the answer.
   */
  // And never on the Selection row, which sits above everything without taking the cursor: ↵ on
  // a panel just opened still pastes the newest clip (`selection.ts`).
  const mixedTop = useMemo(
    () =>
      startAfterSelection(mixedRows, (rows) => {
        const first = rows[0];
        // The calendar's row gives way to a clip the text matches, unless the text is a calendar
        // command (`agendaTakesTheCursor`): ↵ on what looks like a paste is a paste.
        if (first?.type === 'agenda') {
          if (agendaTakesTheCursor(first.agenda, allScope === 'calendar')) return 0;
          const clip = rows.findIndex((row) => row.type === 'clip');
          return clip > 0 ? clip : 0;
        }
        if (first?.type !== 'calc') return 0;
        // `=` asked for the answer: it is where the cursor starts, whatever else matched.
        if (fieldRoute.kind === 'answer') return 0;
        const below = rows.findIndex((row, i) => i > 0 && !(row.type === 'ask' && !row.ask.forced));
        if (below < 0) return 0;
        const clipTexts = rows.flatMap((row) =>
          row.type === 'clip' && !clipSecret(row.ranked.clip) ? [row.ranked.clip.previewText] : [],
        );
        return answerTakesTheCursor(first.calc, query, clipTexts) ? 0 : below;
      }),
    [allScope, fieldRoute.kind, mixedRows, query],
  );
  const mixedCurrent = mixedRows[mixedSelected];
  /** The rows as the once-subscribed `surface:shown` listener sees them. */
  const mixedRowsRef = useRef(mixedRows);
  mixedRowsRef.current = mixedRows;
  /** Whether the user moved the mixed cursor since it last started an answer (`cursor.ts`). */
  const mixedMoved = useRef(false);
  /**
   * A ↵ held for System Settings' reply to this text, still to come (`useSettingsPanes.pending`): the
   * text it was pressed on, or `null`. `display` and a fast ↵ ran Sleep Displays, because the pane
   * rows go while their reply for the new text is on its way and the launcher keeps its commands
   * (re-check UI #2). A cursor nobody moved, on a row a pane can outrank — an application, a
   * command, a shortcut, or nothing yet — acts on the list the text settles to, so ↵ waits for it;
   * a move, new text or a hide drops it (the effect after `activateRow`).
   */
  const heldEnter = useRef<string | null>(null);
  /** Put the mixed cursor somewhere on purpose — the user's move, which a rebuild then follows. */
  const placeMixedCursor = useCallback((next: number | ((i: number) => number)) => {
    mixedMoved.current = true;
    heldEnter.current = null;
    setMixedSelected(next);
  }, []);

  // A new query is a new answer; start at the top of it. A layout effect, like the follow below,
  // so no frame shows — or lets ↵ act on — the old index in the new answer.
  useLayoutEffect(() => {
    mixedMoved.current = false;
    setMixedSelected(mixedTop);
    // On a new query only; a rebuild under the same query is the effect below's.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [query]);

  /**
   * The selection follows the **row**, not the row number, when the list rebuilds.
   *
   * This is the failure it prevents, and it is not hypothetical. The three sources arrive at
   * different times: clips are already in memory, notes and applications land after a 60ms
   * debounce and an IPC round trip. So the list is *rebuilt* mid-keystroke, and when the query
   * is a launch query the applications section is inserted **above** the clips — which moves
   * whatever was under the cursor. Press ↵ in that window and you act on something you never
   * chose.
   *
   * Tuna treats exactly this as a bug class ("Results no longer reshuffle after first
   * appearing"), and the fix is the one the pinned clip list already uses: remember the row's
   * *identity* and re-find it, rather than trusting an index across a rebuild. The rule, with
   * its two exceptions (the top stays the top; a new search starts there), is `cursor.ts`'s.
   *
   * **The mark is written after the commit, never during render.** It used to be assigned in
   * the render body, so by the time this effect ran it already held the row that had slid under
   * the old index — the effect "found" it where it was, and the cursor kept its row number. That
   * is also why a new query did not start at the top: the reset to 0 was overridden by a follow
   * that found the old index's row.
   */
  const mixedMark = useRef<CursorMark | null>(null);
  /** The rows' identities, for the follow and for the mark it reads (`CursorMark.on`). */
  const mixedKeys = useMemo(() => mixedRows.map(rowKey), [mixedRows]);

  // Layout effects, both: a passive effect runs after the browser has painted the rebuilt rows,
  // which leaves a frame in which the old index is lit on the wrong row — and a ↵ landing in that
  // frame acts on it. This one re-renders before anything can read the stale cursor.
  useLayoutEffect(() => {
    // Read now, not inside the updater: React runs the updater on the next render, after the
    // effect below has already written this commit's mark over the one being followed. And a ↓
    // in this same render — a source landing as it was pressed — moved the index on from that
    // mark, into the rows the mark was taken on, which is why the mark carries them (`on`).
    const mark = mixedMark.current;
    const keys = mixedKeys;
    setMixedSelected((i) => cursorAfterRebuild(mark, query, keys, i, mixedTop));
    // The rows rather than their count: a rebuild that changes the *order* without changing
    // the count is the case this exists for, and a length dependency would miss it.
  }, [mixedKeys, query, mixedTop]);

  useLayoutEffect(() => {
    mixedMark.current =
      mixedCurrent === undefined
        ? null
        : { key: rowKey(mixedCurrent), search: query, at: mixedSelected, moved: mixedMoved.current, on: mixedKeys };
  });

  /**
   * A row the cursor was asked to stay on (`mixedFollow`, from `boards/`): put there — a cursor the
   * user put somewhere, which the rebuild above then follows by the row (`cursor.ts`) — as soon as a
   * rebuild has it. A board or clip moved with ⌥⌘↓ is the same row a moment later, one place down,
   * and a cursor left on the row number moved the next one back on the second press (bug hunt 040
   * #5). Dropped after a few rebuilds without it, so a row that never comes cannot take the cursor
   * later.
   */
  const followMisses = useRef(0);
  useLayoutEffect(() => {
    if (mixedFollow === null) return;
    const at = mixedRows.findIndex((row) => rowKey(row) === mixedFollow);
    if (at < 0) {
      followMisses.current += 1;
      if (followMisses.current > 3) {
        followMisses.current = 0;
        setMixedFollow(null);
      }
      return;
    }
    followMisses.current = 0;
    placeMixedCursor(at);
    setMixedFollow(null);
  }, [mixedFollow, mixedRows, placeMixedCursor]);

  /**
   * The clip the pointer is over, resolved by id against the *current* list rather
   * than remembered as a row number — so a list that reorders under a stationary
   * pointer (a clip arrives, a pin jumps sections) falls back to the selection
   * instead of silently describing whatever now occupies that row.
   */
  const hovered = useMemo(
    () => (hoveredId === null ? undefined : flat.find((entry) => entry.clip.id === hoveredId)),
    [flat, hoveredId],
  );

  /**
   * The clip the panel is currently *about*: the hovered row, else the selected one.
   *
   * This is what the preview pane shows, and — for pin and name — what the keyboard
   * acts on. "when hovering over a clipboard history item, if you press the shortcut
   * to 'name' it": the pointer is resting on a row and the preview beside it is
   * describing that row, so a chord that named a different clip would be acting on
   * something the user is not looking at.
   *
   * **↵ and delete deliberately stay on `selected`.** Every keyboard *move* calls
   * `clearHover`, but typing does not — so a pointer left resting over row 5 while
   * the user types a query still counts as hovered. Pasting or deleting row 5
   * because the mouse happened to be there is a data-losing surprise; pinning or
   * naming it is one keystroke to undo.
   */
  const previewed = hovered ?? current;

  // A new query means a new best answer; start at the top of it. A layout effect, for the
  // reason the mixed list's reset is one.
  useLayoutEffect(() => {
    clipsMoved.current = false;
    setSelected(0);
  }, [query, searchMode]);

  /**
   * The Clips cursor follows its **clip** across a rebuild, by the mixed list's rule
   * (`cursor.ts`), and is clamped when the clip is gone — a delete, a narrowing search.
   *
   * It was a row number, and was only clamped. `clip:added` reloads the list with the new clip
   * on top, which moved every row down one under a cursor that stayed put, so ↵ pasted the clip
   * above the one the user had chosen — into whatever they were typing in.
   */
  const clipSearch = `${searchMode}\u0000${query}`;
  const clipsMark = useRef<CursorMark | null>(null);
  /** The clips' ids in order, for the follow and for the mark it reads (`CursorMark.on`). */
  const clipKeys = useMemo(() => flat.map((entry) => entry.clip.id), [flat]);

  // Layout effects, for the reason the mixed list's are.
  useLayoutEffect(() => {
    const mark = clipsMark.current; // now, for the reason the mixed list's follow gives
    const keys = clipKeys;
    setSelected((i) => cursorAfterRebuild(mark, clipSearch, keys, i));
  }, [clipSearch, clipKeys]);

  useLayoutEffect(() => {
    clipsMark.current =
      current === undefined
        ? null
        : { key: current.clip.id, search: clipSearch, at: selected, moved: clipsMoved.current, on: clipKeys };
  });

  // The same two rules for Apps mode, whose list is re-ranked by Rust on every
  // keystroke and can therefore shrink under the cursor just as abruptly.
  useEffect(() => setAppSelected(0), [query]);
  useEffect(() => {
    setAppSelected((i) => (launcher.apps.length === 0 ? 0 : Math.min(i, launcher.apps.length - 1)));
  }, [launcher.apps.length]);

  // And again for Notes, whose list is re-queried on every keystroke and shrinks
  // as the search narrows.
  useEffect(() => setNoteSelected(0), [query]);
  // Notes mode's list is Dibs's notes and then the vault's (`vaultRows.ts`).
  const notesModeCount = notes.notes.length + vault.hits.length;
  /**
   * Whether a scope has nothing for what was typed — the case that says "Nothing in Notes for 'x'
   * — search everything (⌘1)" and where ↵ does it. Settled answers only: a list still loading,
   * or one that failed, says that instead.
   */
  const notesScopeEmpty =
    notesModeCount === 0 && query.trim() !== '' && !notes.loading && notes.error === null;
  const appsScopeEmpty =
    launcher.apps.length === 0 && query.trim() !== '' && !launcher.loading && launcher.error === null;
  useEffect(() => {
    setNoteSelected((i) => (notesModeCount === 0 ? 0 : Math.min(i, notesModeCount - 1)));
  }, [notesModeCount]);

  /**
   * A toast that explained a paste-back state does not outlive that state.
   *
   * The user can grant Accessibility in System Settings with the panel open —
   * macOS does not require a relaunch, which is why `usePasteReadiness` listens for
   * `perm:accessibility-changed` and the banner disappears by itself. The toast did
   * not: nothing re-evaluated a live one, so "press ⌘V to paste it yourself" sat
   * there advising a workaround for a permission the user had just granted.
   *
   * Keyed on `.kind` and not on `pasteBack`, because the hook merges rather than
   * re-reads and hands back a fresh object for an unchanged verdict — on identity
   * this would fire on every `perm:accessibility-changed`, including one that
   * changed nothing.
   *
   * Only toasts carrying `explains` are touched. "Pinned." is about a clip, and the
   * secure-input refusal has no readiness state to change — clearing either on an
   * unrelated readiness read would be this fix causing the silent disappearance it
   * exists to prevent.
   */
  useEffect(() => {
    setToast((live) => {
      if (live !== null && live.explains !== undefined && live.explains !== pasteBack.kind) {
        toastIdentity.current = null;
        return null;
      }
      return live;
    });
  }, [pasteBack.kind]);

  /**
   * After pinning, follow the clip rather than the index: it has just jumped
   * from the history into the pinned section, and staying on the old row number
   * would silently select a different clip.
   */
  const [followId, setFollowId] = useState<string | null>(null);
  useEffect(() => {
    if (followId === null) return;
    const at = flat.findIndex((entry) => entry.clip.id === followId);
    // A pin, a name or an undo moved the clip the user acted on: the cursor goes with it, and
    // that is a cursor the user put somewhere (`cursor.ts`).
    if (at >= 0) placeClipsCursor(at);
    setFollowId(null);
  }, [followId, flat, placeClipsCursor]);

  // ── Actions ───────────────────────────────────────────────────────────
  const notify = useCallback(
    (
      message: string,
      variant: 'info' | 'error' = 'info',
      explains?: PasteState['kind'],
      action?: { readonly label: string; readonly onActivate: () => void },
      durationMs?: number,
    ) => {
      // `seq` bumped here rather than inside the setter, so that **every** route to a
      // new toast goes through one place that stamps it. The only other writer of a
      // non-null toast is `mark()`, which stamps it the same way.
      toastSeq.current += 1;
      toastIdentity.current = toastSeq.current;
      setToast({ message, variant, explains, action, durationMs, seq: toastSeq.current });
      return toastSeq.current;
    },
    [],
  );

  /**
   * The live-answers confirmation, open with what turning them on fetches (the offer's own
   * subtitle), or `null`. ↵ on an offer opens it; only "Turn on" or ⌘↵ turns them on.
   */
  const [liveConfirm, setLiveConfirm] = useState<string | null>(null);
  // It is about the row under it: a new query is a new row.
  useEffect(() => setLiveConfirm(null), [query]);
  const confirmLive = useCallback(() => {
    setLiveConfirm(null);
    setSetting('answers.live', true);
    notify('Live answers are on. Settings › Search turns them off.', 'info', undefined, {
      label: 'Undo',
      onActivate: () => setSetting('answers.live', false),
    });
  }, [notify, setSetting]);

  // Once, on the first mount after a launch that finished an erase on quit macOS had cut short
  // (`trash::finish_pending_forget`). Rust hands the number over once; a failed read is silent,
  // because it is a notice and not a state the user must act on.
  useEffect(() => {
    forgetNotice()
      .then((erased) => {
        if (erased !== null) notify(forgetFinishedMessage(erased));
      })
      .catch(() => {});
  }, [notify]);

  // And once after a launch that finished a Clear cut short (`trash::finish_pending_clear`).
  useEffect(() => {
    clearNotice()
      .then((cleared) => {
        if (cleared !== null) notify(clearFinishedMessage(cleared));
      })
      .catch(() => {});
  }, [notify]);

  notifyLater.current = notify;

  const failed = useCallback(
    (what: string) => (err: unknown) => {
      // Surface the real message. Design §10's table is the source and these are
      // its actual words: *"Never a silent no-op"* (row 1, Accessibility) and
      // *"Surface the real status and message. Never swallow"* (row 6).
      //
      // This comment used to read *"a clipboard manager that fails quietly is
      // indistinguishable from one that is not running"*, attributed to §10. **That
      // sentence is not in the design document.** It is a gloss written in
      // `clipboardIpc.ts`, tagged §10, which then propagated here and into
      // `ActionsPanel.tsx` as if it were a quotation — the project's own worst
      // recorded pattern, a drifted citation. The principle is sound and §10 does
      // support it; the words above are the ones §10 actually uses. The other two
      // copies are outside this lease and are in the hand-back.
      notify(`${what}: ${err instanceof Error ? err.message : String(err)}`, 'error');
    },
    [notify],
  );

  /**
   * Paste one clip — the clip itself, not a row number.
   *
   * Two lists draw clips and they number them differently: `flat` is the Clips tab's sequence,
   * which drops the pins while that tab's pinned section is collapsed, and All draws every pin
   * regardless. All used to look its row up in `flat`, so with the pins collapsed in ⌘2, ↵ on a
   * pinned row in ⌘1 found nothing and did nothing.
   */
  /**
   * One paste request at a time.
   *
   * A second fresh ↵ can arrive in the same browser task, before React can render anything and
   * before Rust has answered the first. Without this synchronous guard both requests rewrite the
   * pasteboard and send paste-back, so one physical choice can paste twice.
   */
  const pasteInFlight = useRef(false);

  const paste = useCallback(
    (clip: Clip | undefined, plain = false) => {
      if (!clip || pasteInFlight.current) return;
      pasteInFlight.current = true;
      void invoke<string | null>('paste_clip', { id: clip.id, plain })
        .then((partial) => {
          // A paste that went out, but not whole: a screenshot whose TIFF macOS no longer
          // rebuilds exactly went out as its PNG (`capture::rebuild`). Said here, and on the clip.
          if (typeof partial === 'string') {
            notify(partial, 'error');
            return;
          }
          // Resolving does not mean a keystroke was sent — with
          // `behavior.pasteAutomatically` off nothing tries — so when readiness says
          // paste-back cannot work, ↵ was a copy and the toast has to say so. Which
          // reason matters: "press ⌘V yourself" is useless advice on a layout that has
          // no `v`, so that case names the layout instead (§1.1).
          if (pasteBack.kind === 'layoutHasNoV') {
            notify(copyOnlyMessage(pasteBack.layout), 'info', 'layoutHasNoV');
          } else if (pasteBack.kind === 'accessibilityDenied') {
            notify(COPIED_PRESS_IT_YOURSELF, 'info', 'accessibilityDenied');
          } else if (plain) {
            notify('Pasted without formatting.');
          }
        })
        .catch((err: unknown) => {
          // A refusal is not a failure, and the difference is whether the clip is on
          // the clipboard. `paste_clip` writes the board **first** and only then calls
          // `state.paster.paste()`, propagating its error with `?` — so every refusal
          // `refusedPasteBack` recognises arrives *after* a successful copy. Reporting
          // those as "Paste failed" was false about the one thing the user needed to
          // know, and it contradicted `DegradedBanner` two inches above it, which was
          // promising that ↵ copies the clip. A user hit exactly that and could not
          // tell which of the two was lying.
          //
          // This is also the path the degraded `.then` branch above was written for and
          // never sees in production: that branch needs `behavior.pasteAutomatically`
          // OFF, and it defaults to ON (`commands.rs`, `unwrap_or(true)`).
          //
          // Narrowing, not emptying. Anything else — a missing blob, an unreadable
          // file, a refusal to paste into Dibs itself — is a real failure, stays red
          // and keeps its real message (§10: never a silent no-op, never swallow).
          // `refused.variant`, not a literal `'info'`. Two of the three refusals have a
          // `DegradedBanner` on screen saying the same thing and can leave on a timer;
          // the secure-input one has no banner at all, so its toast is the whole account
          // and has to persist and carry a dismissal. See `refusedPasteBack`.
          const refused = refusedPasteBack(err);
          if (refused === null) {
            failed('Paste failed')(err);
            return;
          }
          notify(refused.message, refused.variant, refused.explains);
        })
        .finally(() => {
          pasteInFlight.current = false;
        });
    },
    [pasteBack, failed, notify],
  );

  /** ↵, ⌘<n> and a click in the Clips tab: the row at `index` of the sequence that tab draws. */
  const activate = useCallback(
    (index: number, plain = false) => paste(flat[index]?.clip, plain),
    [flat, paste],
  );

  /**
   * Pin or unpin one clip.
   *
   * Takes the clip, not a row number: the ★ control is on a row the pointer is
   * over, which is not necessarily the selected row, and a mouse affordance that
   * acted on the keyboard's selection instead of the row it is drawn on would
   * pin the wrong clip.
   */
  const togglePin = useCallback(
    (clip: Clip | undefined) => {
      if (!clip) return;
      togglePinned(clip)
        .then((updated) => {
          replaceLocal(updated);
          setFollowId(updated.id);
          // What the flip made, not what the row showed when the key was pressed: ⌥P twice is
          // two flips in turn (`clipboardIpc`'s `clipEdits`), and the second press's row was
          // still the first's "unpinned" (final hunt 040 #3).
          notify(updated.pinned ? 'Pinned.' : 'Unpinned.');
        })
        .catch(failed('Pin failed'));
    },
    [failed, notify, replaceLocal],
  );

  /**
   * Open the inline name editor on one clip.
   *
   * The document keymap unsubscribes while this is set (see the keymap effect):
   * ↵, ⎋, `hotkey.pin` and every ⌥<letter> alias would otherwise be swallowed
   * before the field could see them, which is most of what you need to type a
   * name.
   */
  const startRename = useCallback((clip: Clip | undefined) => {
    if (!clip) return;
    setRenamingOn(clip.id);
  }, []);

  /**
   * A name typed and then dropped — the window hid under it, or its row left the list — to be
   * said out loud: a hide cancels a rename, and it used to do it silently, so a name the user
   * had half typed was simply gone the next time the panel opened. Said at once if the panel is
   * up, otherwise on the next show (the show clears toasts, so one raised while hiding would
   * never be seen). Not put back in a field: a panel that opens with a focused rename makes the
   * first ↵ a save rather than the paste the user opened it for.
   */
  const panelHidden = useRef(false);
  const droppedName = useRef<string | null>(null);
  const sayNameNotSaved = useCallback(
    (typed: string) => notify(`The name you were typing, “${typed.trim()}”, was not saved.`),
    [notify],
  );
  const onRenameDropped = useCallback(
    (typed: string) => {
      if (panelHidden.current) droppedName.current = typed;
      else sayNameNotSaved(typed);
    },
    [sayNameNotSaved],
  );

  const endRename = useCallback(() => {
    setRenamingOn(null);
    // The rename field held DOM focus; unmounting it drops focus on <body>, and
    // this panel's search field only autofocuses on mount. Same reason
    // `closeActions` does it.
    searchRef.current?.focus();
  }, []);

  const commitRename = useCallback(
    (id: string, value: string) => {
      endRename();
      // `clipById`, so a row All found by meaning is found too, rather than read as "no name".
      const clip = clipById(id);
      // Nothing typed and nothing there before: not worth an IPC round trip, and
      // definitely not worth a toast.
      if (clip && (clipLabel(clip) ?? '') === value.trim()) return;
      setClipLabel(id, value)
        .then((updated) => {
          replaceLocal(updated);
          // Naming pins (`store::clips::set_label`), so the clip has just jumped
          // into the pinned section. Follow the clip, not the row number — the
          // same reason `togglePin` does.
          setFollowId(updated.id);
          notify(value.trim() === '' ? 'Name cleared.' : `Named “${value.trim()}”.`);
        })
        .catch((err: unknown) =>
          // Spec §10, and the reason this is a toast rather than an optimistic
          // local edit: a name that looks saved and is gone after the next
          // reload is worse than one that visibly could not be saved.
          notify(`Could not name this clip: ${errorMessage(err)}`, 'error'),
        );
    },
    [clipById, endRename, notify, replaceLocal],
  );

  /**
   * Hide a clip's contents, or show them again.
   *
   * "there is still no feature to be able to set a named text clip to a secret or change
   * it back from a secret."
   *
   * The state is sent explicitly rather than toggled backend-side: the row on screen is the
   * user's evidence for which way they meant it, and a blind toggle flips the wrong way any
   * time the list is one `clip:updated` behind. `togglePin` predates that lesson.
   *
   * No optimistic local edit, for the same reason `commitRename` has none: a clip that
   * *looks* hidden and comes back in the clear on the next reload is the one failure this
   * feature cannot have.
   */
  const toggleSecret = useCallback(
    (clip: Clip | undefined) => {
      if (!clip) return;
      const next = !clipSecret(clip);
      // Hiding takes the clip out of every kept Ask conversation that used it, for good
      // (`store::conversations::redact_clip_on`), and out of what every command it was given
      // printed (`shell::forget_output_given`), so the toast says how many of each. Ask is counted
      // first because redaction removes its citations; the shell reports both all attributable runs
      // and the subset whose output has not already been removed. A count that fails says nothing.
      const citing = next ? conversationsCitingClip(clip.id).catch(() => 0) : Promise.resolve(0);
      const runs = next ? runsGivenClip(clip.id).then((report) => report.newlyMasked).catch(() => 0) : Promise.resolve(0);
      Promise.all([citing, runs])
        .then(([used, ran]) => setClipSecret(clip.id, next).then((updated) => ({ updated, used, ran })))
        .then(({ updated, used, ran }) => {
          replaceLocal(updated);
          // Hiding pins (`store::clips::set_secret`), so the clip may have just jumped into
          // the pinned section. Follow the clip, not the row number.
          setFollowId(updated.id);
          // The chat rows All is showing may quote what the hide just took out (REREVIEW N3).
          if (used > 0) refreshChats();
          const fromAsk =
            used === 0
              ? ''
              : used === 1
                ? ' 1 Ask conversation removed direct copies of this clip.'
                : ` ${used} Ask conversations removed direct copies of this clip.`;
          const notRetroactive =
            ' Existing Ask answers, text already sent to a provider, and text pasted into another app cannot be recalled.';
          const fromShell =
            ran === 0
              ? ''
              : ran === 1
                ? ' 1 command run it was given to no longer keeps its output.'
                : ` ${ran} command runs it was given to no longer keep their output.`;
          notify(
            next
              ? clipLabel(updated) === null
                ? `Hidden.${fromAsk}${fromShell}${notRetroactive} Name it so you can tell it apart.`
                : `Hidden.${fromAsk}${fromShell}${notRetroactive}`
              : 'Contents shown again.',
          );
        })
        .catch((err: unknown) =>
          notify(`Could not change this clip: ${errorMessage(err)}`, 'error'),
        );
    },
    [notify, refreshChats, replaceLocal],
  );

  /**
   * Whether a delete, a clear or a ⌘Z that put something back is newer than the last edit to
   * the search field — which of the two ⌘Z belongs to (`undoDelete.undoRoute`). A ref: nothing
   * renders from it. Cleared by **every** `input` on the field, in its `onChange` below, and
   * not by a change of `query`: the query is held still while an input method composes, so a
   * delete would otherwise look newer than everything typed in Japanese since.
   */
  const deletedSinceTyping = useRef(false);

  /** How many clips the window holds, for the footer's ⌘Z hint (`DIBS-M55` criterion 11). */
  const { count: deletedCount, refresh: refreshDeleted } = useDeletedItems();

  /**
   * ⌘Z, and the toast's Undo: put back the most recent delete or clear (`DIBS-M55`).
   *
   * Rust owns the order — last deleted, first restored — so pressing it again walks back
   * through everything still in the window, after a reopen or a restart as well. The rows go
   * back in place without a refetch (`useClips.restoreLocal`) — a batch of more than a page is
   * answered with its count and the list reloads — and a single restored clip is
   * selected so the user can see what came back. An empty window says so: §1.1, a chord that
   * did nothing must not look like one that is broken.
   */
  const undoLast = useCallback(() => {
    undoDelete()
      .then((outcome) => {
        const { restored, restoredCount } = outcome;
        restoreLocal(restored, restoredCount);
        // An open board draws clips of its own, and one put back may be on it ("Delete from
        // history" there, then ⌘Z): it is read again, as a delete's `clip:removed` reads it.
        if (restoredCount > 0) boards.reloadClips();
        if (restoredCount === 1 && restored.length === 1) setFollowId(restored[0]!.id);
        // Putting something back is a delete-family action: the next ⌘Z walks on back
        // through the window until the user types (`undoDelete`'s routing table).
        if (restoredCount > 0) deletedSinceTyping.current = true;
        refreshDeleted();
        // What did not fit the history's limits stayed deleted, and the toast says where
        // the limits are — with the button that goes there, which also keeps a sentence
        // that long on screen long enough to read.
        notify(
          restoredMessage(outcome),
          'info',
          undefined,
          outcome.stillHeld > 0
            ? { label: 'Storage settings', onActivate: () => setSettingsPane('Storage') }
            : undefined,
        );
      })
      .catch(failed('Could not put it back'));
  }, [boards.reloadClips, failed, notify, refreshDeleted, restoreLocal]);

  const undoAction = useMemo(() => ({ label: 'Undo', onActivate: undoLast }), [undoLast]);

  /** ⌘Z for the two keymaps that draw clips. `true` when it was claimed. */
  const claimUndo = useCallback(
    (event: KeyboardEvent): boolean => {
      if (!isUndoChord(event)) return false;
      const route = undoRoute({
        fieldHasText: (searchRef.current?.value ?? '') !== '',
        deletedSinceTyping: deletedSinceTyping.current,
      });
      // The field's: let its own text undo run, untouched.
      if (route !== 'restore') return false;
      event.preventDefault();
      undoLast();
      return true;
    },
    [undoLast],
  );

  /**
   * Delete one clip after any required question — by the clip, for the reason `paste` takes one.
   * Resolves to whether the delete is held for ⌘Z (`false` when the store requires hidden-clip
   * consent or a delete failed), for callers with an undo order of their own to keep in step (a
   * board's).
   */
  const deleteClipNow = useCallback(
    (clip: Clip, hiddenConfirmed = false): Promise<boolean> =>
      deleteClip(clip.id, hiddenConfirmed)
        .then((outcome) => {
          removeLocal(clip.id);
          refreshDeleted();
          deletedSinceTyping.current = offersUndo(outcome);
          // An ordinary delete asks afterwards through Undo. A hidden clip reached here only
          // after HiddenClipDeleteConfirm stated that its immediate erase cannot be undone.
          notify(
            deletedMessage(outcome),
            'info',
            undefined,
            offersUndo(outcome) ? undoAction : undefined,
          );
          return offersUndo(outcome);
        })
        .catch((err: unknown) => {
          if (hiddenDeleteConfirmationRequired(err)) return Promise.reject(err);
          failed('Delete failed')(err);
          return false;
        }),
    [failed, notify, refreshDeleted, removeLocal, undoAction],
  );

  const removeClip = useCallback(
    (
      clip: Clip | undefined,
      afterDelete?: (held: boolean) => void,
    ): Promise<boolean> | undefined => {
      if (!clip) return undefined;
      // Rust classifies the live row and performs the delete in one store transaction. If sync hid
      // a row after this render, the first request changes nothing and asks this surface to show
      // the same irreversible warning as a row already drawn hidden.
      const deletion = deleteClipNow(clip).then(
        (held) => {
          afterDelete?.(held);
          return held;
        },
        (err: unknown) => {
          if (hiddenDeleteConfirmationRequired(err)) {
            setSheet({ kind: 'hidden-delete', clip, afterDelete });
            return false;
          }
          return false;
        },
      );
      return deletion;
    },
    [deleteClipNow],
  );

  /** ⌥⌫ in the Clips tab: the row at `index` of the sequence that tab draws. */
  const remove = useCallback((index: number) => removeClip(flat[index]?.clip), [flat, removeClip]);

  const close = useCallback(() => {
    // Absent in the browser dev harness, where there is no panel to hide.
    invoke('hide_surface', { surface: 'clipboard' }).catch((err: unknown) =>
      console.info('[clipboard] hide_surface unavailable', err),
    );
  }, []);

  const cycleSearchMode = useCallback(() => {
    const next = SEARCH_MODES[(SEARCH_MODES.indexOf(searchMode) + 1) % SEARCH_MODES.length]!;
    // Persisted rather than kept in component state: the search mode is a
    // preference, and every other surface reading it must see the same value.
    setSetting('clipboard.searchMode', next);
  }, [searchMode, setSetting]);

  // ── The footer action bar ──────────────────────────────────────────────
  //
  // Four commands that are about the application rather than about a clip, plus
  // the two sheets they raise. `appIpc` owns the boundary, and every one of them
  // reports its own failure: a Preferences button that does nothing, a Quit
  // button that does nothing and a Clear that says "Cleared." without clearing
  // are each worse than an error (§10).

  /** Give the search field its focus back — see `closeActions` for why. */
  const refocusSearch = useCallback(() => {
    searchRef.current?.focus();
  }, []);

  /**
   * Give Ask's composer the keyboard.
   *
   * A DOM query rather than a prop or a method, because `AskSurface` exposes
   * neither. It only autofocuses on *mount*, and it leaves focus to the host on
   * every arrival after that (`visible`, `shows`), because only the host knows
   * whether something is drawn over the tab. `querySelector('textarea')` rather
   * than a class or an aria-label: the composer is the only textarea Ask renders,
   * which makes this the least specific claim about Ask's markup that still works.
   */
  const focusAsk = useCallback(() => {
    // With Ask AI off the tab is `AskOff`, and the keyboard goes to the card — **not** to its
    // switch. The mode survives a hide, so the next clipboard hotkey can open straight onto
    // the card, and a focused switch would be pressed by the reflex ↵ that pastes, or by the
    // first space of a query. Turning on the feature that sends things off the machine takes
    // a click, or ⇥ to the button and then ↵.
    (askRef.current?.querySelector('textarea') ?? askOffRef.current?.querySelector<HTMLElement>('section'))?.focus();
  }, []);

  /**
   * Put the keyboard back where this mode expects it.
   *
   * One function, because "where the caret lives" is per mode and every caller —
   * a mode switch, a click on a tab, leaving the footer bar — wants the same
   * answer rather than its own guess.
   */
  const refocusMode = useCallback(() => {
    // Not while Settings or a footer sheet is open: each is drawn over the mode and holds the
    // keyboard itself, and focusing the mode's field under one sent what the user typed next
    // into a search box they could not see — which a re-show did, every time, under Settings;
    // and a sheet's own focus lost to this effect when Settings closed as the sheet opened.
    // Closing either calls this again: the effect that follows `refocusMode` runs when they
    // change.
    if (settingsPane !== null || sheet !== null || vaultSheet !== null || boards.sheetOpen || snippets.sheetOpen) return;
    if (mode === 'ask') focusAsk();
    // With the editor up there is no search field to focus, and the caret belongs in
    // the note. Re-shown by a hotkey, the window comes back with focus on <body>, so
    // without this a note you were halfway through typing stops accepting keys.
    else if (mode === 'notes' && openNote !== null) noteRef.current?.focus();
    else refocusSearch();
  }, [boards.sheetOpen, focusAsk, mode, openNote, refocusSearch, settingsPane, sheet, snippets.sheetOpen, vaultSheet]);

  /**
   * Open Settings — in this window.
   *
   * No IPC at all now, which is the simplification: the old route asked Rust to raise
   * a window, and the two ways that could fail invisibly were the two bugs the user
   * reported. Rendering a pane cannot fail invisibly.
   */
  const openPreferences = useCallback(() => {
    setSettingsPane((current) => current ?? 'settings');
  }, []);

  /**
   * Close Settings, and give the keyboard back to the mode under it.
   *
   * Not by calling `refocusSearch`, which this did: in Ask, or with a note open in the editor,
   * there is no search field, so focus fell to <body> and the next keystroke went nowhere. Not by
   * calling `refocusMode` here either — it stands down while the pane is set, and in this
   * callback it still is. The effect that follows `refocusMode` does it, after the pane is gone.
   */
  const closeSettings = useCallback(() => {
    setSettingsPane(null);
  }, []);

  /**
   * Settings › Storage can empty the delete window ("Erase deleted items now"), and nothing tells
   * the panel: what counts the window is read again as the pane closes, however it closes — the
   * footer's ⌘Z hint, and the deleted boards and snippets ⌘Z in `@boards` and `;` reaches (final
   * hunt 040 #5), which would otherwise offer a board the erase took.
   */
  const settingsOpen = settingsPane !== null;
  const settingsWasOpen = useRef(settingsOpen);
  const { refreshHeld: refreshHeldBoards } = boards;
  const { refreshHeld: refreshHeldSnippets } = snippets;
  useEffect(() => {
    if (settingsWasOpen.current && !settingsOpen) {
      refreshDeleted();
      refreshHeldBoards();
      refreshHeldSnippets();
    }
    settingsWasOpen.current = settingsOpen;
  }, [refreshDeleted, refreshHeldBoards, refreshHeldSnippets, settingsOpen]);

  /**
   * Quit — once the note being written is saved.
   *
   * The editor saves 400 ms after the last keystroke and a quit ends the process, so a ⌘Q a
   * moment after typing took the tail of the note with it. The save goes first now. A quit over
   * a note that would not save is refused once, with the reason: the text is still in the editor,
   * and the next ⌘Q quits without it — the "Don't Save" every Mac app offers, without a dialog.
   *
   * "Next" means an answer to that refusal, so it holds for `QUIT_AGAIN_MS` and no longer. It
   * used to hold until a quit went through: refused once, then an hour later a ⌘Q over another
   * note that would not save quit at once, without a word, and took the note with it.
   */
  const quitRefusedAt = useRef<number | null>(null);
  const quit = useCallback(() => {
    const saving = noteFlushRef.current?.() ?? Promise.resolve(null);
    void saving
      .then((unsaved) => {
        const refusedAt = quitRefusedAt.current;
        const answering = refusedAt !== null && Date.now() - refusedAt < QUIT_AGAIN_MS;
        if (unsaved !== null && !answering) {
          quitRefusedAt.current = Date.now();
          notify(
            `Dibs did not quit — ${unsaved.replace(/\.$/, '')}. Quit again to leave without it.`,
            'error',
          );
          return;
        }
        quitRefusedAt.current = null;
        return quitApp();
      })
      .catch(failed('Could not quit'));
  }, [failed, notify]);

  /** Close a footer sheet; the keyboard goes back where the mode keeps it, as for Settings. */
  const closeSheet = useCallback(() => {
    setSheet(null);
  }, []);

  /**
   * Actually clear, once the user has answered the pinned question.
   *
   * The sheet closes first, which is also what makes a double clear impossible —
   * there is no second button left to press while the first call is in flight.
   */
  const clearNow = useCallback(
    (keepPinned: boolean) => {
      closeSheet();
      clearHistory(keepPinned)
        .then((outcome) => {
          // The store's own count, not a guess from the page of clips this panel
          // happens to be holding — and its own word on how many ⌘Z can put back.
          deletedSinceTyping.current = offersUndo(outcome);
          refreshDeleted();
          notify(
            clearedMessage(outcome),
            'info',
            undefined,
            offersUndo(outcome) ? undoAction : undefined,
          );
          // Rust emits `history:cleared` and `useClips` empties the list on it;
          // this covers a build that does not, so the panel cannot be left drawing
          // rows for clips that are gone.
          reload();
        })
        .catch(failed('Clear failed'));
    },
    [closeSheet, failed, notify, refreshDeleted, reload, undoAction],
  );

  /**
   * The Clear sheet's "Erase everything now": every clip, pins included, and the whole delete
   * window, gone at once and for good. The sheet asked; the toast says it is done, and there is
   * deliberately no Undo on it — after this, ⌘Z answers "Nothing deleted to put back", which is
   * the point for a user handing the Mac to someone else.
   */
  const eraseNow = useCallback(() => {
    closeSheet();
    eraseHistory()
      .then((erased) => {
        deletedSinceTyping.current = false;
        refreshDeleted();
        notify(erasedMessage(erased));
        reload();
      })
      .catch(failed('Erase failed'));
  }, [closeSheet, failed, notify, refreshDeleted, reload]);

  /**
   * The tray's "Clear history…". Rust shows this panel and asks for the sheet, because a
   * destructive verb asks first and the tray cannot ask. Nothing listened for it, so the menu
   * item opened the panel and did nothing more.
   *
   * **Settings closes first.** The pane is drawn at z-index 40 and a sheet at 25
   * (`clipboard.css`), so a sheet raised under an open pane was out of sight while its default
   * button — "Clear unpinned" — held the keyboard, and the next ↵ or Space cleared the history
   * without the question ever being seen. A confirmation is only a confirmation on top.
   */
  useEffect(() => {
    let live = true;
    let off: (() => void) | undefined;
    const ask = () => {
      setSettingsPane(null);
      setSheet('clear');
    };
    void onDibsEvent('tray:clear-requested', ask).then((unsub) => {
      if (live) off = unsub;
      else unsub();
    });
    return () => {
      live = false;
      off?.();
    };
  }, []);

  /**
   * A pane Rust held for this window until it could listen — the first-run Tour.
   *
   * Setup used to ask for it with `surface:shown`, emitted before this page had subscribed to
   * anything, so it reached no listener; and the flag deciding it was spent at the same moment,
   * so the Tour never opened on any launch. Rust holds it now and spends the flag when this asks
   * (`surfaces::take_pending_pane`). No unmount guard on the answer: the take is destructive, and
   * under StrictMode's rehearsal unmount the first ask is the one that gets the pane.
   */
  useEffect(() => {
    takePendingPane()
      .then((pane) => {
        if (typeof pane !== 'string' || pane.trim() === '') return;
        if (pane === 'tour') setLaunchTourWaiting(true);
        setSettingsPane(pane);
      })
      .catch((err: unknown) => console.info('[clipboard] take_pending_pane unavailable', err));
  }, []);

  /**
   * Whether the Tour Rust held is still to be acknowledged — set when the hub takes it, cleared
   * by `ackLaunchTour` once the Tour has mounted.
   *
   * The first-run flag is spent by that ack (`tour_shown`), not by the take: taking it only
   * says the page asked, and a Tour that then failed to draw would have spent the one launch
   * that shows it. Only this route acks — the Tour opened from General must not switch off a
   * flag the user has just turned back on.
   */
  const [launchTourWaiting, setLaunchTourWaiting] = useState(false);
  const ackLaunchTour = useCallback(() => {
    setLaunchTourWaiting(false);
    tourShown().catch((err: unknown) => console.info('[clipboard] tour_shown unavailable', err));
  }, []);

  /**
   * A quit the tray asked for and Rust refused — `clipboard.clearHistoryOnQuit` could not erase
   * the history, so Dibs stayed. The tray cannot draw that; it opens this panel, and this is
   * where the reason reaches the screen (§1.1).
   */
  useEffect(() => {
    let live = true;
    let off: (() => void) | undefined;
    void onDibsEvent('app:quit-refused', (reason) => notify(reason, 'error')).then((unsub) => {
      if (live) off = unsub;
      else unsub();
    });
    return () => {
      live = false;
      off?.();
    };
  }, [notify]);

  /** ⇧⇥ — the keyboard route into the bar. See the keymap below. */
  const focusActionBar = useCallback(() => {
    actionBarRef.current?.querySelector<HTMLButtonElement>('button')?.focus();
  }, []);

  // ── Modes ─────────────────────────────────────────────────────────────
  //
  // The tab strip, in `TABS` order, which is also chord order: ⌘1 All · ⌘2
  // Clips · ⌘3 Launcher · ⌘4 Notes │ ⌘5 Ask. Ask is a tab but not a scope — it is
  // not a filter over the list — and with Ask AI off its tab shows `AskOff`. ⌘⇧A
  // opens it too. The labels are `TAB_LABELS`, not the ids: `apps` is shown as
  // "Launcher". See `modes.ts` for why the chords are digits at all and what it
  // cost the numeric paste shortcuts.

  /**
   * Show a mode. Mounting Ask on the way in is the only side effect.
   *
   * Focus is deliberately *not* done here — see the effect below.
   */
  const switchMode = useCallback((next: Mode) => {
    // Move the key-routing view now, before React renders it; see `modeForKeys`.
    modeForKeys.current = next;
    chipForKeys.current = next === 'all' ? null : next;
    // Every mode is reachable. Ask with Ask AI off is `AskOff`, which reaches for nothing;
    // `askLive` is what keeps `AskSurface` itself unmounted until the switch is on.
    setMode(next);
    // "as i switch between Clips, Apps and Notes, the search field at the top should
    // clear, obviously."
    //
    // It used to persist, and the argument for that was real: typing `sla` and pressing
    // ⌘2 finds Slack, which is what Spotlight's scope bar does with the text you have
    // already typed. But it is the wrong default, because the *common* case is not
    // re-scoping one query — it is going somewhere else. A stale filter makes the new
    // mode look empty, and "Notes is broken" is a worse outcome than retyping three
    // characters.
    //
    // Clearing also resets `selected` / `appSelected` / `noteSelected` through the
    // effects that watch `query`, so a mode arrives at the top of its list rather than
    // wherever the last one's cursor was.
    clearField();
    // A mode is a chip of its own, so All's chips go — and so does what was typed for any.
    setAllScope(null);
    setChipOrigin(null);
  }, [clearField]);

  /**
   * The keyboard follows the mode.
   *
   * In an effect rather than inside `switchMode`, because Ask has to be in the DOM
   * before it can be focused and it may have been mounted by this very switch.
   *
   * And it is not decoration: the search field and Ask's composer each keep DOM
   * focus permanently in their own mode, so a switch that left focus behind would
   * produce a panel whose keymap works and whose typing goes nowhere — the bug
   * `closeActions` and `endRename` already exist to prevent, one level up.
   */
  useEffect(() => {
    refocusMode();
  }, [refocusMode]);

  /**
   * Rust says which mode a hotkey meant.
   *
   * ⌥Space asks for Ask; the clipboard's own hotkey asks for nothing, and a
   * payload with no `mode` must leave the mode alone — the user's place in the app
   * is not something a window becoming visible should discard.
   *
   * The listener is subscribed **once** and reaches the current focus target
   * through a ref, rather than depending on `mode` and re-subscribing on every
   * switch: `onDibsEvent` resolves asynchronously, so a re-subscribing effect
   * has a window in which the old listener is gone and the new one has not
   * landed — and the `surface:shown` that is *about* to arrive is the one event
   * this must not drop.
   */
  const refocusModeRef = useRef(refocusMode);
  refocusModeRef.current = refocusMode;

  useEffect(() => {
    let disposed = false;
    let off: (() => void) | null = null;

    void onDibsEvent('surface:shown', (payload) => {
      if (payload.surface !== 'clipboard') return;
      // The cursor goes back to the top, in every mode, before anything else.
      //
      // The panel is hidden rather than unmounted (`close` calls `hide_surface` and nothing
      // else), so React state survives a hide — and the three reset effects above all key on
      // the *query*. Reopening with the query it already had, which is what an empty field
      // always is, restored wherever the cursor was left: press ↓ three times, dismiss, come
      // back, and row 4 is selected in a list you have not looked at yet.
      //
      // Reported on the first signed run: "on a new/fresh search, the selected item should be
      // the first in the list, at the moment the index stays where it was the last time."
      //
      // The mode is deliberately NOT touched here: a payload without one leaves the user's
      // scope alone (`requestedMode`). The query is emptied on the way *out* instead — the
      // `surface:hidden` effect below says why not here. This was the fourth piece of reopen
      // state when it was written, against DIBS-048's own table of three; the toast below
      // makes five. The count is maintained in one place — the comment on `setToast(null)`.
      //
      // **Four cursors, not three.** `mixedSelected` is the default mode's own, and the first
      // version of this reset covered the other three — so Apps and Notes came back at the top
      // while ⌘1, the mode the user actually sees first, did not. The test for the mixed list is
      // what caught it.
      // The top, past a Selection row still up — a show of a panel already on screen keeps it.
      setMixedSelected(startAfterSelection(mixedRowsRef.current, () => 0));
      setSelected(0);
      mixedMoved.current = false;
      clipsMoved.current = false;
      setAppSelected(0);
      setNoteSelected(0);
      // A composition cannot still be open in a panel that is being shown. This is the
      // recovery for a lost `compositionend` — see `composingRef`'s declaration for why
      // it belongs here and not in the field's `onChange`. The hide is where the event
      // goes missing, so the show is where the flag is retired.
      composingRef.current = false;
      // **Five pieces of reopen state, not four.** A toast reports an action the user
      // just took, so it is stale by construction in a panel that is being opened —
      // and because an `error` toast sets no timer, a stale one came back on every
      // single reopen and stayed. That is the mechanism behind the report *"this text
      // in red is showing at the bottom of the modal the whole time … and i can't get
      // rid of it"*: `close()` calls `hide_surface` and nothing else, so React state
      // survives a hide, and nothing here retired it.
      //
      // This cannot hide a real failure. The failure was shown when it happened, in
      // red, and the user dismissed the panel after reading it; the next open is a new
      // interaction.
      dismissToast();
      panelHidden.current = false;
      if (droppedName.current !== null) {
        sayNameNotSaved(droppedName.current);
        droppedName.current = null;
      }
      setShows((n) => n + 1);
      const requested = requestedMode(payload);
      if (requested !== null) switchMode(requested);
      // A pane request from Rust: the status item's Settings entry. Only when present — a
      // plain re-show carries no pane, and must not reopen one the user has closed. (Not the
      // first-run Tour any more: it is asked for on mount, below `tray:clear-requested`.)
      //
      // The pane is drawn over everything, so whatever was modal under it is closed first: a
      // footer sheet, the ⌘K overlay, a rename and the image viewer each hold the keyboard while
      // they are up, and left under the pane they went on holding it out of sight — the Clear
      // sheet's focused "Clear unpinned" was one ↵ from clearing the history unseen.
      const pane = (payload as { readonly pane?: unknown }).pane;
      if (typeof pane === 'string' && pane.trim() !== '') {
        setSheet(null);
        setActionsOn(null);
        setRenamingOn(null);
        setImageOn(null);
        setSettingsPane(pane);
      }
      // Unconditionally, because a re-show into the same mode changes no state at
      // all: the effect above would not run, and the window comes back from the
      // OS with focus on <body> — a panel that is visible and cannot be typed
      // into. When the mode *did* change, that effect runs after this commit and
      // has the last word. Except under a pane — one already open, which
      // `refocusMode` stands down for, or one this very payload asked for, which takes
      // the keyboard as it mounts.
      if (typeof pane !== 'string' || pane.trim() === '') refocusModeRef.current();
    }).then((unsubscribe) => {
      if (disposed) unsubscribe();
      else off = unsubscribe;
    });

    return () => {
      disposed = true;
      off?.();
    };
  }, [sayNameNotSaved, switchMode]);

  /**
   * **Fresh: nothing typed last time comes back.** The user's call on 2026-10-26, which answers
   * DIBS-048's open row (the query across a hide — "no rule found"): *"everytime we reopen the
   * [Dibs] popup, it should be fresh without showing anything we typed in last time."*
   *
   * So when the panel goes away, the search field empties, and the things that sit over the
   * list close with it — the actions overlay (which has a filter field of its own), a rename,
   * a footer sheet, and the full-size image — because each would put the last visit back on
   * screen. What is the user's *content* stays: an open note, an Ask conversation and its
   * draft, the scope, and the Settings pane (a permission request hides every panel and
   * promises the pane is still there when the user comes back from System Settings).
   *
   * **On the way out, not on the way in**, for two reasons a review found. `surface:shown` is
   * also sent to a panel that is already up — Settings… in the menu bar — so a reset there
   * emptied the field the user was typing in, and saved a half-typed rename as it went. And
   * the show is when the window server puts the last frame back on screen, so a reset there
   * could let the old query flash before React replaced it. Rust sends `surface:hidden` from
   * every route that hides the panel (`Surfaces::on_hidden`).
   */
  useEffect(() => {
    let disposed = false;
    let off: (() => void) | null = null;

    void onDibsEvent('surface:hidden', (payload) => {
      // Only this window's own hide. Ask's ⎋ arrives as `clipboard` already (`hide_surface`
      // maps it), and the separate Ask window going away says nothing about this one.
      if (payload.surface !== 'clipboard') return;
      panelHidden.current = true;
      clearField();
      // Wherever the pointer was, it is not over this window's rows when it next appears.
      clearHover();
      // A note being written stays open across the hide, but its pending save is written now:
      // a quit from the menu bar can follow inside the autosave's 400 ms, and ends the process.
      void noteFlushRef.current?.();
      // And the clip "Ask AI about this" handed over goes. Unsent, it stayed attached across
      // every hide — Ask will not read the live selection over a subject the host settled — so
      // a clip chosen hours ago went out with the next question. The conversation stays.
      setAskContext(null);
      setActionsOn(null);
      setRenamingOn(null);
      setSheet(null);
      setImageOn(null);
      // The field's answer card goes too, and a running answer is stopped at Rust: it listens
      // for this same event itself (`useFieldAsk`).
    }).then((unsubscribe) => {
      if (disposed) unsubscribe();
      else off = unsubscribe;
    });

    return () => {
      disposed = true;
      off?.();
    };
  }, [clearField, clearHover]);

  /** ↵ in Apps mode. */
  const launch = useCallback(
    (index: number) => {
      const app = launcher.apps[index];
      if (!app) return;
      launchApp(app.id)
        .then((result) => {
          // A launch answers `close`: leaving the hub floating over the
          // application it just started is the one outcome nobody wants. The
          // other variants cannot come from a launch, but `run_action` is one
          // command for every action id, so a toast is reported rather than
          // swallowed.
          if (result.type === 'close') close();
          else if (result.type === 'toast') notify(result.message, result.variant);
        })
        .catch(failed(`Could not launch ${app.title}`));
    },
    [close, failed, launcher.apps, notify],
  );

  // ── The ⌘K overlay ────────────────────────────────────────────────────
  //
  // `hotkey.actions`, `hotkey.stack.mark` and `hotkey.stack.pasteNext` are read
  // through Stream G's `ACTION_SETTINGS` / `stringSetting` rather than copied
  // into this surface's own fallback table. All three are still absent from
  // `settings/schema.rs` (they are in the P3 stream report), and a second copy of
  // a default that has not shipped yet is a second thing to keep in step with the
  // schema entry when it does.

  /** Stable, so `onClose` does not churn the overlay's `keydown` listener. */
  const refreshMarks = marks.refresh;

  /**
   * The noun, or `null` when the overlay is not on screen.
   *
   * Looked up by **id** rather than read from `selected`, so the object of the
   * verb is the clip the user pressed `→` on and stays that clip. A row can be
   * evicted or pushed down the list while the overlay is open, and an overlay
   * that silently re-pointed at whatever now occupies that row number would aim
   * a destructive verb at a clip the user never chose — the worst failure
   * verb-object has available. If the clip goes away the overlay unmounts
   * instead.
   *
   * Re-reading it from `flat` rather than freezing the object keeps `clip:updated`
   * working: an action that rewrites the clip lands in the list and the noun chip
   * follows, instead of showing the pre-action text.
   *
   * Memoised because `ActionsPanel` ranks against `target` inside a `useMemo`: a
   * fresh object literal every render would recompute the ranking on every
   * keystroke, and a ranking that recomputes as you type is a list that can
   * reorder while you are reading it.
   */
  const actionsTarget = useMemo<ActionTarget | null>(() => {
    if (actionsOn === null) return null;
    if (actionsOn.type === 'file') return { type: 'file', file: { path: actionsOn.file.path, title: actionsOn.file.name } };
    if (actionsOn.type === 'app') {
      const app = launcher.apps.find((candidate) => candidate.id === actionsOn.id);
      // The title, not the path: the webview never holds one. Rust resolves the id
      // against its own catalogue, which is what bounds `app.trash` to applications.
      return app ? { type: 'app', app: { id: app.id, title: app.title } } : null;
    }
    const entry = flat.find((candidate) => candidate.clip.id === actionsOn.id);
    return { type: 'clip', clip: entry?.clip ?? actionsOn.clip };
  }, [actionsOn, flat, launcher.apps]);

  const openActions = useCallback(() => {
    // Verb-object needs the object. With nothing selected there is no noun, and
    // an overlay reading "No clip" is a worse answer than not opening.
    if (current) setActionsOn({ type: 'clip', id: current.clip.id, clip: current.clip });
  }, [current]);

  /**
   * ⌥↵ — the actions overlay, opened on "Paste table as…" for `clip`.
   *
   * Only on a clip Rust calls a table: the chord asks `list_actions` for the clip — the same
   * `applies_to` the → panel offers "Paste table as…" by — rather than opening a preview that
   * can only say "No table found".
   */
  const openPasteAs = useCallback(
    (clip: Clip | undefined) => {
      if (!clip) return;
      listActionsFor(clip.id).then(
        (verbs) => {
          if (verbs.some((verb) => verb.id === PASTE_AS_VERB)) {
            setActionsOn({ type: 'clip', id: clip.id, clip, structure: true });
          } else {
            notify('No table in this clip to paste as Markdown, CSV or JSON.');
          }
        },
        (err: unknown) => notify(`Paste as failed: ${errorMessage(err)}`, 'error'),
      );
    },
    [notify],
  );

  /**
   * A verb asked for a view.
   *
   * The registry names views (`ActionResult::Reveal`) and this is where a name becomes a
   * screen. `"image"` opens the full-size viewer on the clip the verb ran against;
   * `"ask"` switches to Ask, which is the first half of Ask becoming a verb rather than a
   * mode. An unknown name is ignored on purpose — a backend one version ahead can offer a
   * view this build cannot draw, and the honest response is to do nothing rather than to
   * break.
   */
  /** `shell.pipeClip`, which is made below this — "Pipe into command…" reaches it through here. */
  const pipeClipRef = useRef<(clip: StdinSource) => void>(() => {});
  /**
   * What the hub shows — mode, field text, the note in the editor — as of this render, for a slow
   * verb that would move it (`imageText.ts`): read through the ref, so a read that answers seconds
   * later compares the hub as it is then, not as `reveal` last closed over it (bug class 2).
   */
  const hubAsIsRef = useRef('');
  hubAsIsRef.current = `${mode}\u0000${fieldText}\u0000${openNote?.id ?? ''}`;
  const reveal = useCallback(
    (view: string, clipId: string | null) => {
      // A file verb's second step (`files:pasteAs`, `files:moveTo`, …), on the file it ran on.
      const fileTarget = fileTargetRef.current;
      if (fileTarget !== null && filesRef.current?.reveal(view, fileTarget) === true) return;
      // "Add to board…" and "Remove from board…" (`boards/verbs.rs`): on the clip they ran on — or,
      // adding, on every clip marked with ⇥, in one write.
      if (isBoardView(view)) {
        if (clipId === null) return;
        // Adding: every marked clip, one of them as much as forty — a single mark is a choice too,
        // and adding the cursor's clip instead ignored it (bug hunt 040 #18).
        const marked = view === 'boards:add' && marks.state.phase === 'marking' ? marks.state.items : [];
        boards.openPicker(view, marked.length > 0 ? marked : [clipId], marked.length > 0);
        return;
      }
      // "Delete from history" on a board's clip (`boards/verbs.rs`): the delete ⌥⌫ makes in All,
      // its toast and its ⌘Z — and the board's own ⌘Z reaches it in its turn (bug hunt 040 #11).
      if (view === BOARD_DELETE_VIEW) {
        const clip = clipId === null ? undefined : clipById(clipId);
        if (clip === undefined) return;
        void removeClip(clip, boards.noteHistoryDelete);
        return;
      }
      // "Make a note" / "Make a sticky" (`stickies/from_clip.rs`): Rust reads the clip's text and
      // refuses a hidden one; a note opens in Notes, a sticky beside the hub, and the toast offers Undo.
      // On an image, "Copy text from image" and a note or a sticky of its text (`recall/image_text.rs`):
      // the same, with the text Rust reads in the picture.
      if (isFromClipView(view) || isImageTextView(view)) {
        if (clipId !== null) {
          (isFromClipView(view) ? makeFromClip : readImageText)(view, clipId, {
            openInNotes: (note) => {
              switchMode('notes');
              setOpenNote(note);
              notes.reload();
            },
            notify: (said, variant, action, durationMs) => notify(said, variant ?? 'info', undefined, action, durationMs),
            flushEditor: () => noteFlushRef.current?.() ?? Promise.resolve(null),
            closeEditor: (id) => setOpenNote((open) => (open?.id === id ? null : open)),
            hubAsIs: () => hubAsIsRef.current,
          });
        }
        return;
      }
      // "New snippet from clip…" (`snippets/verbs.rs`): Rust reads the clip's text and refuses a hidden one.
      if (view === SNIPPET_FROM_CLIP_VIEW) {
        if (clipId !== null) snippets.fromClip(clipId);
        return;
      }
      // The `obsidian.*` verbs: a picker, a form, or "adding…" — on the clip they ran on.
      if (isVaultView(view)) {
        // The vault it is opened on is the one it writes to (`WriteScope` in Rust).
        if (clipId !== null) setVaultSheet({ view, clipId, root: vault.status?.root ?? null });
        return;
      }
      if (view === 'shell') {
        // "Pipe into command…": the `!` scope in All, with this clip as the command's stdin.
        // Nothing runs until ↵ on a command the user types.
        const clip = clipId === null ? undefined : clipById(clipId);
        if (clip) {
          pipeClipRef.current({ kind: 'clip', id: clip.id, label: clipLabel(clip) ?? clip.previewText.slice(0, 40) });
          switchMode('all');
        }
        return;
      }
      if (view === 'image') {
        if (clipId !== null) setImageOn(clipId);
        return;
      }
      if (view === 'ask') {
        // The clip *is* the question's subject, and handing it over is the whole verb.
        // Without this Ask fell back to the frontmost app's selection, which is whatever is
        // selected in the frontmost application — so "Ask AI about this" asked about
        // something else, or about nothing. "that action doesn't seem to actually send the
        // info to that action." By `clipById`, not `clips`: a row All found by meaning is not
        // in the word search's page, and that lookup handed Ask nothing for it.
        const clip = clipId === null ? undefined : clipById(clipId);
        if (clip) {
          setAskContext({
            text: clip.previewText,
            source: clipLabel(clip) ?? 'Clipboard',
            // The preview is all the webview holds, and Rust caps it at 4 KiB: say so on the
            // chip rather than send the first 4 KiB of a 50 KB log marked whole.
            truncated: previewIsPartial(clip),
            clipId: clip.id,
          });
        }
        // The way back is the strip, which stays on screen in Ask: "when I 'ask ai about'
        // something, like a clip, then how do i get back to it?" — the tab it came from.
        switchMode('ask');
        return;
      }
      if (view === 'pasteQuote') {
        // *Paste as quote with link* (`recall/back.rs`): a verb cannot press ⌘V, so it names
        // this, and the paste goes out the way every paste does — `paste_clip`'s machinery.
        if (clipId !== null) pasteClipAsQuote(clipId).catch(failed('Could not paste the quote'));
        return;
      }
      console.info('[clipboard] ignoring an unknown view', view);
    },
    [boards.noteHistoryDelete, boards.openPicker, clipById, failed, marks.state, notes, notify, removeClip, snippets.fromClip, switchMode, vault.status],
  );

  /**
   * Open Ask from the main window, carrying whatever has been typed as the question.
   *
   * The query becomes the **composer text**, not the attached context, and the distinction
   * is the whole design: `seededContext` means "this clip is what the question is *about*",
   * which is what `ai.ask` sends. What is in the search field is the question itself. Seeding
   * it as context would attach the user's words to themselves and leave the composer empty.
   *
   * The field is cleared on the way out. Leaving it populated behind Ask would mean
   * returning to a list still filtered by a sentence the user has since sent as a question.
   */
  const enterAsk = useCallback(() => {
    // `fieldText` and not `query`: the question is what the user has typed, which is
    // what they can see in the field. Those are the same string except during a
    // composition, and during one `query` is deliberately the *older* value — so
    // reading it here would send Ask the question the user had before they started
    // composing the one they are looking at.
    const question = fieldText.trim();
    setAskContext(null);
    setAskResumeId(null);
    setAskQuestion(question === '' ? null : askRequest(question));
    if (question !== '') clearField();
    switchMode('ask');
  }, [askRequest, clearField, fieldText, switchMode]);

  /**
   * The Ask tab: ⌘5, a click on it, and ⌘⇧A.
   *
   * Three cases, and only one of them is a new question:
   *
   * - From Ask itself: nothing. There is no field to take a question from, and `enterAsk`
   *   would only wipe the clip the conversation is about.
   * - With something typed in a field that is **on screen**: `enterAsk`, so the text becomes
   *   the question. A field hidden behind the note editor still holds the Notes query, and
   *   sending that as a question is sending something the user cannot see.
   * - Otherwise it is going *back* to Ask, and the tab is now the main way back: keep what
   *   Ask is holding. Clearing the seeded clip here made `AskSurface` fall back to the
   *   frontmost app's selection, so the next question in the same thread asked about
   *   something else — the bug `reveal` documents.
   */
  const openAskTab = useCallback(() => {
    if (mode === 'ask') return;
    const fieldShown = !(mode === 'notes' && openNote !== null) && settings.bool('appearance.showSearch');
    if (fieldShown && fieldText.trim() !== '') enterAsk();
    else switchMode('ask');
  }, [enterAsk, fieldText, mode, openNote, settings, switchMode]);

  /**
   * Drop the chip and search everything — ⌘1, the active scope's digit again, Esc in the empty
   * field, a click on the chip, and ↵ on "search everything (⌘1)".
   *
   * **The text stays.** Widening is the one move that is not "going somewhere else" (see
   * `switchMode`): the empty scope says "Nothing in Notes for 'x' — search everything", and that
   * is a promise to search everything *for x*. A field the note editor was hiding is the
   * exception — its text is a query the user cannot see — and is cleared.
   */
  const widenToAll = useCallback(() => {
    const fieldHidden = modeForKeys.current === 'notes' && openNote !== null;
    modeForKeys.current = 'all';
    chipForKeys.current = null;
    setMode('all');
    setAllScope(null);
    setChipOrigin(null);
    if (fieldHidden) clearField();
  }, [clearField, mode, openNote]);

  /**
   * Put a chip on, from a typed prefix (`@notes `, `>`) or a row that stands for one. Clips, Apps
   * and Notes are the modes ⌘2–⌘4 show — the same state, which is the point — and Vault and
   * Dibs narrow All. The prefix goes from the field; Backspace brings it back.
   */
  const applyChip = useCallback(
    (scope: FieldChipScope, origin: string | null) => {
      if (
        scope === 'vault' ||
        scope === 'dibs' ||
        scope === 'shell' ||
        scope === 'shortcuts' ||
        scope === 'calendar' ||
        scope === 'boards' ||
        scope === 'snippets' ||
        scope === 'settings'
      ) {
        modeForKeys.current = 'all';
        chipForKeys.current = scope;
        setMode('all');
        clearField();
        setAllScope(scope);
      } else {
        switchMode(scope);
      }
      setChipOrigin(origin);
    },
    [clearField, switchMode],
  );

  /** Backspace in the chip's empty field: the chip goes, and what made it is typed again. */
  const restoreChipPrefix = useCallback(() => {
    if (chip === null || chip === 'ask') return;
    const text = chipPrefix(chip, chipOrigin);
    widenToAll();
    setFieldText(text);
    setQuery(text);
  }, [chip, chipOrigin, widenToAll]);

  /**
   * ⎋, in every scope: the text first, then the chip, then the window. Each press changes
   * something the user can see, and the last one is the old meaning of ⎋.
   */
  const peelEscape = useCallback(() => {
    if (fieldText !== '') {
      clearField();
      return;
    }
    if (chip !== null) {
      widenToAll();
      return;
    }
    close();
  }, [chip, clearField, close, fieldText, widenToAll]);

  /**
   * ↵ on a row of the `?` sheet: its prefix goes into the field through the same rules as typing
   * it, so `>` makes the Dibs chip and `@` offers the scope words.
   */
  const insertPrefix = useCallback(
    (text: string) => {
      const made = chipFromTyping({ prev: '', next: text, pasted: false });
      if (made !== null) {
        applyChip(made.scope, made.origin);
        return;
      }
      markPasted(false);
      setFieldText(text);
      setQuery(text);
    },
    [applyChip, markPasted],
  );

  /**
   * A tab, chosen by its chord or a click. The active scope's own digit — and ⌘1 — drop the
   * chip and keep the text (`widenToAll`); ⌘1 in All with no chip clears the field, as it did.
   */
  const selectTab = useCallback(
    (next: Mode) => {
      const currentMode = modeForKeys.current;
      const currentChip = chipForKeys.current;
      if (next === 'all' ? currentChip !== null : next === currentMode) {
        widenToAll();
        return;
      }
      if (next === 'ask') openAskTab();
      else switchMode(next);
    },
    [openAskTab, switchMode, widenToAll],
  );

  // ── Ask from the one field (⌘↵) ───────────────────────────────────────
  //
  // The rules, the card and its keys are `fieldIntent.ts` and `useFieldAsk.ts`; what is here is
  // only what the hub owns — pasting, the toasts, and the way into the Ask tab.

  /** A thread the field's card is handing to the Ask tab (⌘J) — see `AskSurface.takeThread`. */
  const [askTake, setAskTake] = useState<{
    readonly seq: number;
    readonly take: () => ThreadHandoff | null;
  } | null>(null);

  /** ↵ on a finished answer: pasted like a clip, and its refusals reported like a clip's. */
  const pasteAnswer = useCallback(
    (text: string, turnId: string) => {
      pasteText(text, turnId)
        .then(() => {
          if (pasteBack.kind === 'layoutHasNoV') {
            notify(copyOnlyMessage(pasteBack.layout), 'info', 'layoutHasNoV');
          } else if (pasteBack.kind === 'accessibilityDenied') {
            notify(COPIED_PRESS_IT_YOURSELF, 'info', 'accessibilityDenied');
          }
        })
        .catch((err: unknown) => {
          const refused = refusedPasteBack(err);
          if (refused === null) failed('Paste failed')(err);
          else notify(refused.message, refused.variant, refused.explains);
        });
    },
    [failed, notify, pasteBack],
  );

  /**
   * A citation chosen in an Ask answer or a tool card — in the Ask tab or the field's card. A vault note opens in Obsidian, by the
   * `[[Folder/Note#Heading]]` the answer cites it with, and the window gets out of the way as a
   * vault row's ↵ does. A clip or a Dibs note is left to Ask's own peek, with Copy.
   */
  const openCitation = useCallback(
    (citation: Citation): boolean => {
      if (citation.kind !== 'vault') return false;
      vaultOpenLink(citation.target).then(close).catch(failed('Could not open that note'));
      return true;
    },
    [close, failed],
  );

  const field = useFieldAsk({
    openCitation,
    refocus: refocusSearch,
    aiEnabled,
    settings: settings.raw,
    fieldText,
    latches: latching.latches,
    onAskTab: mode === 'ask',
    notify,
    pasteAnswer,
    copyAnswer: (text) => {
      copyText(text)
        .then(() => notify('Answer copied.'))
        .catch(failed('Could not copy the answer'));
    },
    openThread: (take) => {
      // A clip "Ask AI about this" attached earlier is not this thread's subject.
      setAskContext(null);
      setAskResumeId(null);
      askRequests.current += 1;
      setAskTake({ seq: askRequests.current, take });
      switchMode('ask');
    },
    openQuestion: (question, context) => {
      setAskResumeId(null);
      setAskContext(
        context?.payload
          ? {
              text: context.payload.text,
              source: context.source,
              truncated: context.payload.truncated,
              clipId: context.kind === 'clip' ? context.id : null,
            }
          : null,
      );
      setAskQuestion(askRequest(question));
      switchMode('ask');
    },
    selectAskRow: () => {
      const at = mixedRows.findIndex((row) => row.type === 'ask');
      if (at < 0) return;
      clearHover();
      placeMixedCursor(at);
    },
    // ⌘↵ attaching a row: the field is kept, selected, as its question — or, for a path, emptied.
    clearField,
    selectField: () => searchRef.current?.select(),
  });

  // Ask's one-time "Ask is on now, answered on this Mac" — taken on a show, said once, never again
  // (`useOnDeviceNotice`). The tour and Settings › Ask draw the state; only the hub takes this.
  // It comes once, ever, so it stays long enough to read (`noticeDurationMs`), not 2.5 s.
  // Held while Settings, the Tour or Permissions covers the hub: the toast is drawn under them.
  useOnDeviceNotice((message, durationMs) => notify(message, 'info', undefined, undefined, durationMs), settingsPane !== null);

  /** ↵ on a shortcut row: the run, and the card its output lands in (`shortcuts/useShortcutRun`). */
  const shortcutRun = useShortcutRun({ notify });
  /** ↵ on a calendar row, and — with `agenda.readAsYouType` on — the read as you type (`agenda/`). */
  const agenda = useAgenda(routedQuery, agendaOn, { notify, readAsYouType: settings.bool('agenda.readAsYouType') });
  const { dismiss: dismissShortcutCard, stop: stopFieldRun, select: selectShortcutCard, deselect: deselectShortcutCard } = shortcutRun;
  // A card chosen with ↑ sits above the top row, as a row would: once the list's cursor is anywhere
  // else — ⇟, a rebuild — ↵ is the list's again, for the row drawn as chosen.
  useEffect(() => {
    if (mixedSelected !== 0) deselectShortcutCard();
  }, [deselectShortcutCard, mixedSelected]);
  /**
   * ⌘.: stop the shortcut running on the card (`useShortcutRun.stop`); with none there, every one
   * running on a clip — which has no card of its own (`shortcuts_stop_verbs`) — and say which, or
   * that nothing is running.
   */
  const stopShortcuts = useCallback(() => {
    if (stopFieldRun()) return;
    stopShortcutVerbs()
      .then((names) => {
        const stopped = [...new Set(names)].map((name) => `“${name}”`).join(', ');
        notify(stopped === '' ? 'No shortcut is running.' : `Stopped ${stopped}.`);
      })
      .catch((err: unknown) => notify(String(err instanceof Error ? err.message : err), 'error'));
  }, [notify, stopFieldRun]);
  const { dismiss: dismissAgendaCard } = agenda;
  // A new text is a new question, as for the answer card: both cards go. (A calendar card read as
  // you type is drawn again for the new text by its own hook.)
  useEffect(() => {
    dismissShortcutCard();
    dismissAgendaCard();
  }, [dismissAgendaCard, dismissShortcutCard, query]);
  // And on a hide, which may leave the text as it was — a card under `@calendar`'s empty field.
  useEffect(() => {
    let disposed = false;
    let off: (() => void) | null = null;
    void onDibsEvent('surface:hidden', (payload) => {
      if (payload.surface !== 'clipboard') return;
      dismissShortcutCard();
      dismissAgendaCard();
    }).then((unsubscribe) => {
      if (disposed) unsubscribe();
      else off = unsubscribe;
    });
    return () => {
      disposed = true;
      off?.();
    };
  }, [dismissAgendaCard, dismissShortcutCard]);

  // Switched off — from this window's own Settings pane, which sits over the tabs — `askLive`
  // goes false, which unmounts `AskSurface`, so nothing stays subscribed to a provider. The tab
  // stays where it is and shows `AskOff`. What Ask was holding is forgotten with it, so the
  // next mount is a fresh one rather than an old question re-seeded. Only on the transition:
  // before `get_settings` answers, the fallback reads "off" for every install.
  const aiWasEnabled = useRef(aiEnabled);
  useEffect(() => {
    if (aiWasEnabled.current && !aiEnabled) {
      setAskMounted(false);
      setAskContext(null);
      setAskResumeId(null);
      setAskQuestion(null);
      setAskTake(null);
    }
    aiWasEnabled.current = aiEnabled;
  }, [aiEnabled]);

  // The mount latch (see `askMounted`): set once Ask is *shown* with the switch on.
  useEffect(() => {
    if (aiEnabled && mode === 'ask') setAskMounted(true);
  }, [aiEnabled, mode]);

  const closeImage = useCallback(() => {
    setImageOn(null);
    refocusSearch();
  }, [refocusSearch]);

  const closeActions = useCallback(() => {
    setActionsOn(null);
    // The overlay's own search field held DOM focus; unmounting it drops focus on
    // <body>, and this panel's field only autofocuses on mount. Without this,
    // closing the overlay leaves a clipboard panel whose keymap works and whose
    // typing goes nowhere — the search field is the whole point of the surface
    // (§15.3), so it gets its focus back explicitly.
    searchRef.current?.focus();
    // The overlay can mark, drain and clear the stack, and an action can rewrite
    // the very clip it was opened on. Both are Rust's state, and for the stack
    // the host has no push notification at all — so re-read on the way out
    // rather than keep drawing badges and rows that describe a moment that has
    // passed.
    refreshMarks();
    reload();
    // A file verb can change the folder the file rows list (New folder, Duplicate, the Trash…).
    refreshFiles();
  }, [refreshMarks, reload]);

  // An application can leave the launcher's snapshot from under the overlay, which unmounts it
  // via `actionsTarget` above. Drop the id too, or a later reload that brings it back would
  // pop the overlay open again unbidden. (A clip target never resolves to `null`: see below.)
  useEffect(() => {
    if (actionsOn !== null && actionsTarget === null) setActionsOn(null);
  }, [actionsOn, actionsTarget]);

  // A clip target closes when the clip stops existing — deleted, evicted, or the history
  // cleared — and not when the list is filtered so that it is not showing.
  useEffect(() => {
    let live = true;
    const offs: Array<() => void> = [];
    const keep = (subscribed: Promise<() => void>) =>
      void subscribed.then((off) => {
        if (live) offs.push(off);
        else off();
      });
    keep(
      onDibsEvent('clip:removed', ({ id }) => {
        setActionsOn((on) => (on?.type === 'clip' && on.id === id ? null : on));
        // The full-size viewer too, by id, whichever list held the clip: `clips`, or the group
        // found by meaning, which `useMeaning` drops on this same event now (`patchMeaning`).
        setImageOn((on) => (on === id ? null : on));
      }),
    );
    keep(
      onDibsEvent('history:cleared', () => {
        setActionsOn((on) => (on?.type === 'clip' ? null : on));
        setImageOn(null);
      }),
    );
    return () => {
      live = false;
      for (const off of offs) off();
    };
  }, []);

  /**
   * The clip the full-size viewer is showing, or `undefined`.
   *
   * Looked up in `clips` rather than in `flat`, deliberately: `flat` is filtered by the
   * search box, and typing while an image is open would otherwise close the viewer as the
   * clip dropped out of the results. The viewer is about one clip, not about the list.
   *
   * Through `clipById`, so an image All found by meaning resolves too: looked up in `clips`
   * alone it was `undefined` on the first render, and the effect below shut the viewer as it
   * opened.
   */
  const imageClip = useMemo(
    () => (imageOn === null ? undefined : clipById(imageOn)),
    [clipById, imageOn],
  );

  // Gone from the store entirely: close rather than show a picture of something deleted.
  useEffect(() => {
    if (imageOn !== null && imageClip === undefined) setImageOn(null);
  }, [imageClip, imageOn]);

  // ── Stacks ────────────────────────────────────────────────────────────
  const effectOptions = useMemo(
    () => ({
      pastes: settings.bool('behavior.pasteAutomatically'),
      nextLabel: formatAccelerator(stringSetting(settings.raw, ACTION_SETTINGS.pasteNext)),
    }),
    [settings],
  );

  /** ⇥ on a clip: marked, or unmarked — in Clips, and on a board's clips (`markClip`'s callers). */
  const markClip = useCallback(
    (clip: Clip) => {
      marks
        .mark(clip.id)
        // `describeEffect` rather than a sentence written here: "2 items in the
        // stack" has an off-by-one in it, and Stream G's version is the tested
        // one the overlay also uses, so the two panels cannot word it
        // differently.
        .then(({ effect }) => {
          const message = describeEffect(effect, effectOptions);
          // Through `notify` rather than `setToast`, so this report is stamped with a
          // `seq` like every other one. Two ⇥ presses in a row produce the *same*
          // sentence when the stack length is unchanged, which is exactly the case a
          // `message`-keyed timer cannot tell apart from a re-render.
          if (message) notify(message.message, message.variant);
        })
        // Degrades to a toast, not a crash: `stack_mark` does not exist in the
        // native app yet and rejects with the backend's own message (§10).
        .catch(failed('Mark failed'));
    },
    [effectOptions, failed, marks, notify],
  );

  const mark = useCallback(
    (index: number) => {
      const entry = flat[index];
      if (entry) markClip(entry.clip);
    },
    [flat, markClip],
  );

  // ── The keymap ────────────────────────────────────────────────────────
  const pinAccel = settings.str('hotkey.pin');
  const renameAccel = settings.str('hotkey.rename');
  const deleteAccel = settings.str('hotkey.delete');
  const previewAccel = settings.str('hotkey.togglePreview');
  const secretAccel = settings.str('hotkey.secret');
  const askAccel = settings.str('hotkey.ask');
  const openSourceAccel = settings.str('hotkey.openSource');
  const pasteAsAccel = settings.str('hotkey.pasteAs');
  /** `hotkey.addToBoard`, unbound as shipped: a clip's "Add to board…" without → or ⌘K (`boards/`). */
  const addToBoardChord = useMemo(() => parseAccelerator(settings.str('hotkey.addToBoard')), [settings]);
  const actionsAccel = stringSetting(settings.raw, ACTION_SETTINGS.toggle);
  const markAccel = stringSetting(settings.raw, ACTION_SETTINGS.mark);
  const numericEnabled = settings.bool('behavior.numericShortcutsEnabled');

  // ── `!` commands (`shell/`) ───────────────────────────────────────────
  //
  // The scope, its rows, its pane and its keys are `useShell`'s; what is here is only what the
  // hub owns — the field, pasting, the toasts, and hiding the window.

  /** ↵ on a finished run: its stdout pasted like a clip, with a clip's refusals and notices. */
  const pasteRun = useCallback(
    (runId: string) => {
      pasteOutput(runId)
        .then(() => {
          if (pasteBack.kind === 'layoutHasNoV') {
            notify(copyOnlyMessage(pasteBack.layout), 'info', 'layoutHasNoV');
          } else if (pasteBack.kind === 'accessibilityDenied') {
            notify(COPIED_PRESS_IT_YOURSELF, 'info', 'accessibilityDenied');
          }
        })
        .catch((err: unknown) => {
          const refused = refusedPasteBack(err);
          if (refused === null) failed('Paste failed')(err);
          else notify(refused.message, refused.variant, refused.explains);
        });
    },
    [failed, notify, pasteBack],
  );

  /**
   * Shell commands on — after macOS's own dialog says yes (`Shell::enable`). `set_setting` refuses
   * to turn them on, so nothing this page does can skip the dialog.
   */
  const turnShellOn = useCallback(() => {
    enableShell()
      .then((on) => notify(on ? 'Shell commands are on. Type ! and a command.' : 'Shell commands stay off.'))
      .catch((err: unknown) => notify(shellReason(err), 'error'))
      // The dialog took the keyboard; the field has it back after, yes or no — with the `!` chip
      // still on (nothing here touches it). `refocusMode` stands down under Settings.
      .finally(() => refocusModeRef.current());
  }, [notify]);

  const shell = useShell({
    enabled: settings.bool('shell.enabled'),
    chip: shellChip,
    setChip: setShellChip,
    fieldText,
    inAll: mode === 'all',
    // Only in the unscoped field, like every prefix (design G8): `!` inside a chip is text.
    chipAllowed:
      mode === 'all' &&
      allScope === null &&
      actionsOn === null &&
      renamingOn === null &&
      sheet === null &&
      settingsPane === null &&
      imageOn === null,
    setFieldText: (text) => {
      composingRef.current = false;
      setFieldText(text);
      setQuery(text);
    },
    // `!|`: the clip the cursor was on when `!` was typed, else the newest. Never a hidden one —
    // Rust refuses those, and offering one would be a pipe that could only fail.
    clipForPipe: () => {
      const under = mixedCurrent?.type === 'clip' ? mixedCurrent.ranked.clip : undefined;
      const clip = [under, ...results.unpinned.map((e) => e.clip), ...results.pinned.map((e) => e.clip)].find(
        (c) => c !== undefined && !clipSecret(c),
      );
      return clip ? { kind: 'clip', id: clip.id, label: clipLabel(clip) ?? clip.previewText.slice(0, 40) } : null;
    },
    accelerators: { pin: pinAccel, remove: deleteAccel, secret: secretAccel },
    notify,
    currentToastIdentity,
    close,
    // ⎋ with nothing of the shell's own left to peel: the text, then the chip, then the window.
    escape: () => peelEscape(),
    turnOn: () => turnShellOn(),
    pasteRun,
    aiEnabled,
    settings: settings.raw,
  });
  pipeClipRef.current = shell.pipeClip;
  /**
   * The shell's state goes with its chip: dropped by ⌘1, ⎋ or a click, the next `!` starts clean
   * (no stdin, nothing armed), as it does after a hide (`useShell`'s own reset).
   */
  const shellReset = useRef(shell.reset);
  shellReset.current = shell.reset;
  const wasShell = useRef(false);
  useEffect(() => {
    if (wasShell.current && !shellChip) shellReset.current();
    wasShell.current = shellChip;
  }, [shellChip]);
  const fieldInputRef = useRef(shell.onFieldInput);
  fieldInputRef.current = shell.onFieldInput;
  // `beforeinput` names how text arrived — a drop, a paste, an autocorrect — which React's own
  // events do not, so it is listened for on the element: any of those makes a command foreign.
  useEffect(() => {
    const field = searchRef.current;
    if (!field) return;
    const onBeforeInput = (e: InputEvent) => fieldInputRef.current(e.inputType);
    field.addEventListener('beforeinput', onBeforeInput);
    return () => field.removeEventListener('beforeinput', onBeforeInput);
  });

  const chords = useMemo(
    () => ({
      pin: parseAccelerator(pinAccel),
      /** `hotkey.rename`, default `Alt+R` — not ⌥N, a dead key on the US layout (`settings/schema.rs`). */
      rename: parseAccelerator(renameAccel),
      remove: parseAccelerator(deleteAccel),
      preview: parseAccelerator(previewAccel),
      /**
       * `hotkey.secret`, default `Alt+S`.
       *
       * ⌥S and not ⌥H ("hide"): H is a plausible pin alias and ⌥H is macOS's own
       * Hide-Application chord in many apps. S also survives being a *character* key,
       * because the panel matches on `event.code` — the ß it would otherwise type never
       * reaches the field. Unlike ⌥N, S is not one of the five dead keys.
       */
      secret: parseAccelerator(secretAccel),
      /**
       * `hotkey.actions`, default `CmdOrCtrl+K`.
       *
       * An **in-panel** accelerator, never a `GlobalShortcut`: ⌘K is already
       * Slack's quick switcher, VS Code's chord prefix and every browser's
       * search bar, and taking it machine-wide breaks all three — which is what
       * the schema entry's own tooltip promises the user.
       *
       * There is deliberately no global equivalent to offer instead. The ⌘K
       * panel is an *overlay on this window* rather than a surface of its own
       * (`SurfaceId` is frozen, §5), so a machine-wide chord would have no
       * window to open; the three keys that are registered globally are
       * `hotkey.surface.clipboard`, `.ask` and `.settings`, which are the
       * surfaces that are windows. This comment used to name a
       * `hotkey.surface.actions` that has never existed in `settings/schema.rs`
       * — a promised binding nobody can make is §1.7's lying setting one level
       * up, in prose.
       */
      actions: parseAccelerator(actionsAccel),
      /** `hotkey.stack.mark`, default `Tab`. */
      mark: parseAccelerator(markAccel),
      /**
       * `hotkey.ask`, default `CmdOrCtrl+Shift+A` — the in-window door to Ask.
       *
       * An **in-panel** chord, like `hotkey.actions`: ⌥Space is the global one and stays
       * the global one. A second way to the Ask tab, which ⌘5 is the first — kept because
       * it predates the tab and someone may rely on it. The footer names ⌘5, the chord the
       * tab itself prints.
       */
      ask: parseAccelerator(askAccel),
      /**
       * `hotkey.openSource`, default `CmdOrCtrl+O` — *Open where I copied this*: the clip's page,
       * at the copied text (`recall/back.rs`). In the panel only; ⌘O is every app's Open….
       */
      openSource: parseAccelerator(openSourceAccel),
      /** `hotkey.pasteAs`, default `Alt+Enter` — ↵ pastes, ⌘⇧↵ pastes plain, ⌥↵ pastes as… */
      pasteAs: parseAccelerator(pasteAsAccel),
      /** `hotkey.addToBoard`, unbound as shipped — "Add to board…" on any clip row. */
      addToBoard: addToBoardChord,
    }),
    [
      addToBoardChord,
      openSourceAccel,
      pasteAsAccel,
      pinAccel,
      renameAccel,
      deleteAccel,
      previewAccel,
      secretAccel,
      askAccel,
      actionsAccel,
      markAccel,
    ],
  );

  /**
   * Keyboard navigation, which is also what hands the preview back to the
   * selection.
   *
   * `hover.clear()` here rather than in the `keydown` handler at large: the rule
   * is "the pointer proposes, the keyboard decides" (see `useHoverPreview`), and
   * the moment the keyboard decides is the moment it moves. Typing is not a
   * decision about *which row*, but it rebuilds the list, and a rebuild ends the
   * hover for its own reason — see the effect after this one.
   */
  const move = useCallback(
    (delta: number) => {
      clearHover();
      placeClipsCursor((i) => Math.max(0, Math.min(i + delta, Math.max(0, flat.length - 1))));
    },
    [clearHover, flat.length, placeClipsCursor],
  );

  const selectByKeyboard = useCallback(
    (index: number) => {
      clearHover();
      placeClipsCursor(index);
    },
    [clearHover, placeClipsCursor],
  );

  /**
   * The hover ends when the rows move under a still pointer: the list rebuilt (a search, a copy
   * landing, a pin jumping sections), or another tab shown. It was remembered by id, so it went on
   * naming its clip wherever that clip had moved to — and ⌥P, ⌥R and ⌥S, which act on the hovered
   * row, pinned, named or hid a clip that was no longer under the pointer. The pointer proposes
   * again the moment it really moves. A scroll does the same in the lists; a hide in
   * `surface:hidden`.
   */
  useEffect(() => clearHover(), [clearHover, flat, mode]);

  /**
   * ⌘O: the page a clip was copied from, opened at the copied text, and the window out of the
   * way — the browser is where the user is going. A clip with no page says so, in Rust's words.
   */
  const openSource = useCallback(
    (clip: Clip | undefined) => {
      if (!clip) return;
      openClipSource(clip.id)
        .then(() => close())
        .catch(failed('Could not open the page'));
    },
    [close, failed],
  );

  /**
   * Clips mode's keymap.
   *
   * ⌘, and ⌘Q used to be here and are now in `onHubKeyDown`: they are about the
   * application rather than about a clip, so they belong to the hub and have to
   * keep working in Apps and Ask mode too. Everything below is about a clip.
   */
  const onClipsKeyDown = useCallback(
    (event: KeyboardEvent) => {
      // A composition owns the *bare* keys — typing Japanese or Chinese in the
      // search field must not fire navigation. It does not own ⌥N, which is the
      // tilde dead key and was also `hotkey.rename`. See `isImeKeystroke`.
      if (isImeKeystroke(event)) return;

      const like: KeyEventLike = event;
      const plainModifiers = !event.metaKey && !event.altKey && !event.ctrlKey;

      if (claimUndo(event)) return;

      // Configured chords first: ⌥P is both `hotkey.pin` and a candidate
      // ⌥<letter> pin alias, and the binding has to win.
      if (matchesChord(like, chords.pin)) {
        event.preventDefault();
        // `previewed`, not `current` — the row the panel is about. See its comment.
        togglePin(previewed?.clip);
        return;
      }

      if (matchesChord(like, chords.rename)) {
        // Costs ⌥N as a pin alias, the same trade `hotkey.pin` makes for ⌥P.
        event.preventDefault();
        startRename(previewed?.clip);
        return;
      }

      if (matchesChord(like, chords.secret)) {
        // Costs ⌥S as a pin alias, the same trade again. `previewed`, not `current`, so
        // the row you are looking at is the row you hide — with a preview pane open those
        // two can legitimately differ, and hiding the wrong clip is the mistake this
        // feature can least afford.
        event.preventDefault();
        toggleSecret(previewed?.clip);
        return;
      }

      if (matchesChord(like, chords.remove)) {
        // Costs ⌥⌫'s "delete previous word" inside the search field. That is
        // the user's real Maccy binding (§7.4), so parity wins; rebinding
        // `hotkey.delete` gets the word-delete back.
        event.preventDefault();
        remove(selected);
        return;
      }

      if (matchesChord(like, chords.preview)) {
        event.preventDefault();
        // On an image, the same chord goes straight to full size. "the current small
        // previews are too small in most cases" — and for a picture that is not a
        // preference, it is what a preview *is*: a 400pt sidebar cannot show a screenshot
        // of a screen. Text still toggles the pane, where a sidebar is exactly right
        // because you keep arrowing the list while reading it.
        if (previewed?.clip.kind === 'image') setImageOn(previewed.clip.id);
        else setPreviewOpen((open) => !open);
        return;
      }

      if (matchesChord(like, chords.actions)) {
        event.preventDefault();
        openActions();
        return;
      }

      if (matchesChord(like, chords.openSource)) {
        event.preventDefault();
        openSource(previewed?.clip);
        return;
      }

      if (matchesChord(like, chords.pasteAs)) {
        event.preventDefault();
        openPasteAs(current?.clip);
        return;
      }

      if (matchesChord(like, chords.mark)) {
        // ⇥ has to be cancelled, not merely handled: its default action moves
        // focus out of the search field, so a mark that let it through would
        // work once and then leave the panel unable to type.
        event.preventDefault();
        mark(selected);
        return;
      }

      // `hotkey.addToBoard` (unbound as shipped): "Add to board…" — on every marked clip when
      // there are any, as → and ⌘K's verb is. Here too, where ⇥ marks (bug hunt 040 #18).
      if (matchesChord(like, chords.addToBoard)) {
        if (!current) return;
        event.preventDefault();
        const marked = marks.state.phase === 'marking' ? marks.state.items : [];
        boards.openPicker('boards:add', marked.length > 0 ? marked : [current.clip.id], marked.length > 0);
        return;
      }

      const numeric = numericShortcutIndex(like);
      if (numeric !== null) {
        // ⌘1–⌘5 are the tab chords and were claimed by `onHubKeyDown` before
        // this listener ran. Returning rather than falling through keeps the two
        // features from ever both firing on one press — see `modes.ts` for why
        // the mode chords win, and note that the row hints are drawn from the
        // same constant so nothing on screen advertises a chord that pastes
        // nothing.
        if (numeric < NUMERIC_PASTE_FIRST_INDEX) return;
        if (!numericEnabled) return; // #1392: let the frontmost app have it.
        event.preventDefault();
        if (numeric < flat.length) {
          selectByKeyboard(numeric);
          activate(numeric);
        }
        return;
      }

      const alias = pinAliasLetter(like);
      if (alias !== null) {
        // Among every pin, not `flat`: see `allClips`. Selected as well when the Clips tab is
        // drawing it, so the row that was pasted is the row that is lit.
        const aliased = allClips.find((entry) => entry.clip.pinAlias?.toLowerCase() === alias);
        if (aliased) {
          event.preventDefault();
          const at = flat.indexOf(aliased);
          if (at >= 0) selectByKeyboard(at);
          paste(aliased.clip);
        }
        return;
      }

      switch (event.key) {
        case 'ArrowDown':
          if (!plainModifiers) return;
          event.preventDefault();
          move(1);
          return;
        case 'ArrowUp':
          if (!plainModifiers) return;
          event.preventDefault();
          move(-1);
          return;
        case 'ArrowRight':
          // Verb-object (§9): the noun is already selected, so `→` only has to
          // choose the verb. Plain `→` only — ⌥→ and ⌘→ are the search field's
          // word and line motions and ⇧→ is its selection, all three of which
          // §15.5.8 exists to keep. That does cost the field its
          // one-character-right, which is the same trade the delete chord makes
          // for ⌥⌫; with nothing selected there is no noun, so the key stays
          // the field's rather than being swallowed for no effect.
          if (!plainModifiers || event.shiftKey || !current) return;
          event.preventDefault();
          openActions();
          return;
        case 'PageDown':
          event.preventDefault();
          move(10);
          return;
        case 'PageUp':
          event.preventDefault();
          move(-10);
          return;
        case 'Tab':
          // Both ⇥ and ⇧⇥ are cancelled, which is what `onAppsKeyDown`,
          // `onMixedKeyDown` and `onNotesKeyDown` have always done. Clips was the
          // one scope cancelling plain ⇥ *conditionally*, and it is the one scope
          // whose own mark branch above states that the cancellation is mandatory:
          // "⇥ has to be cancelled, not merely handled".
          //
          // Plain ⇥ is usually claimed above as `hotkey.stack.mark`, so reaching
          // here means the mark chord did not claim it — the user rebound it, or
          // left it unbound. The old `|| !event.shiftKey` returned in that case
          // and let the browser's focus traversal run, which moved focus off the
          // search field to no visible control and left the panel unable to accept
          // a typed character. That is strictly worse than swallowing the key: the
          // field is the whole surface (§15.3), and one focus owner for the panel's
          // lifetime is the decision this implements.
          //
          // ⇧⇥ still costs the field nothing — it has no text-editing meaning — and
          // still enters the footer action bar, which is where traversal backwards
          // from the top of the panel would land anyway.
          //
          // ⌘⇥ and ⌥⇥ stay the system's, which is what `plainModifiers` gates.
          if (!plainModifiers) return;
          event.preventDefault();
          if (event.shiftKey) focusActionBar();
          return;
        case 'Enter':
          if (plainModifiers && flat.length === 0 && query.trim() !== '') {
            // "Nothing in Clips for 'x' — search everything (⌘1)", and ↵ does it.
            event.preventDefault();
            widenToAll();
          } else if (plainModifiers) {
            event.preventDefault();
            activate(selected);
          } else if (event.metaKey && event.shiftKey && !event.altKey && !event.ctrlKey) {
            // Parity: "paste without formatting" — plain flavor only.
            event.preventDefault();
            activate(selected, true);
          }
          return;
        case 'Escape':
          // The text, then the chip, then the window (`peelEscape`).
          event.preventDefault();
          peelEscape();
          return;
        default:
          // Everything else — ⌘A, ⌥←/→, ⌘←/→, ordinary typing — is the search
          // field's. Not intercepting is a feature (§15.3).
          return;
      }
    },
    [
      activate,
      allClips,
      boards.openPicker,
      chords,
      claimUndo,
      current,
      flat,
      focusActionBar,
      mark,
      marks.state,
      peelEscape,
      query,
      widenToAll,
      move,
      numericEnabled,
      openActions,
      openSource,
      openPasteAs,
      paste,
      previewed,
      remove,
      selectByKeyboard,
      selected,
      startRename,
      togglePin,
    ],
  );

  /**
   * Apps mode's keymap — a launcher, and nothing else.
   *
   * Deliberately *not* Clips' keymap with the clip chords switched off. Pin,
   * name, delete, preview, ⇥-mark, → and ⌘4–⌘9 are all verbs about a clip, and
   * an application row is not a clip; a shared handler with eight `if (mode ===
   * 'clips')` guards is a handler where the ninth one gets forgotten. What the
   * two do share — ⌘, ⌘Q and the mode chords — is in the hub's listener, which is
   * the only reason this can be this short.
   *
   * ⎋ hides the window rather than dropping back to Clips: the modes are siblings
   * one keystroke apart, not a stack, and ⌘1 is right there. Making ⎋ mean two
   * different things depending on how you arrived is how a dismiss key becomes
   * untrustworthy.
   */
  const onAppsKeyDown = useCallback(
    (event: KeyboardEvent) => {
      if (isImeKeystroke(event)) return;

      const plainModifiers = !event.metaKey && !event.altKey && !event.ctrlKey;
      const last = Math.max(0, launcher.apps.length - 1);

      switch (event.key) {
        case 'ArrowDown':
          if (!plainModifiers) return;
          event.preventDefault();
          setAppSelected((i) => Math.min(i + 1, last));
          return;
        case 'ArrowUp':
          if (!plainModifiers) return;
          event.preventDefault();
          setAppSelected((i) => Math.max(0, i - 1));
          return;
        case 'PageDown':
          event.preventDefault();
          setAppSelected((i) => Math.min(i + 10, last));
          return;
        case 'PageUp':
          event.preventDefault();
          setAppSelected((i) => Math.max(0, i - 10));
          return;
        case 'ArrowRight': {
          // The same gesture as in All, so the verbs are reachable from the mode whose
          // whole subject is applications. A scope must not be able to do *less* to a
          // row than the mixed list can.
          if (!plainModifiers || event.shiftKey) return;
          const app = launcher.apps[appSelected];
          if (!app) return;
          event.preventDefault();
          setActionsOn({ type: 'app', id: app.id });
          return;
        }
        case 'Tab':
          // ⇧⇥ into the footer bar, exactly as in Clips mode. Plain ⇥ is not the
          // mark chord here — there is nothing to mark — but it still has to be
          // cancelled, because its default action moves focus off the search
          // field and leaves the mode unable to type. ⌘⇥ and ⌥⇥ stay the system's.
          if (!plainModifiers) return;
          event.preventDefault();
          if (event.shiftKey) focusActionBar();
          return;
        case 'Enter':
          if (!plainModifiers) return;
          event.preventDefault();
          if (appsScopeEmpty) widenToAll();
          else launch(appSelected);
          return;
        case 'Escape':
          // The text, then the chip, then the window (`peelEscape`).
          event.preventDefault();
          peelEscape();
          return;
        default:
          // Everything else is the search field's, which in this mode is the
          // filter Rust ranks applications against.
          return;
      }
    },
    [appSelected, appsScopeEmpty, focusActionBar, launch, launcher.apps, peelEscape, widenToAll],
  );

  // ── Notes ─────────────────────────────────────────────────────────────
  //
  // "Should add Notes to Dibs, often need just QuickNotes". The one mode where
  // the user *writes* rather than retrieves, which is why it is the only one with a
  // second screen: a list, and an editor over it.

  const newNote = useCallback(() => {
    notes
      .create()
      // Straight into the editor. A "New note" that added an empty row to a list and
      // waited for a second gesture would be two steps where the whole premise is
      // one.
      .then(setOpenNote)
      .catch(failed('Could not create a note'));
  }, [failed, notes]);

  /**
   * Open one for editing — a fetch, because the row has a preview and the editor
   * needs the body.
   */
  const openNoteAt = useCallback(
    (index: number) => {
      const row = notes.notes[index];
      if (!row) return;
      // A note on screen as a sticky opens there, never in two editors (`stickies/hubHooks.ts`).
      openUnlessSticky(row.id, () =>
        getNote(row.id)
          .then((note) => {
            if (note === null) {
              // Deleted between the list being drawn and this click. Re-read rather
              // than open an editor on nothing.
              notify('That note is no longer there.');
              notes.reload();
              return;
            }
            setOpenNote(note);
          })
          .catch(failed('Could not open that note')),
        close,
      );
    },
    [close, failed, notify, notes],
  );

  /** ↵ in Notes mode: a Dibs note opens in the editor, a vault note in Obsidian. */
  const openNotesRow = useCallback(
    (index: number) => {
      const at = notesModeRow(notes.notes, vault.hits, index);
      if (at?.kind === 'vault') vault.open(at.hit).then(close).catch(failed('Could not open that note'));
      else openNoteAt(index);
    },
    [close, failed, notes.notes, openNoteAt, vault],
  );

  /** A vault write landed: say where, with **Open**. */
  const vaultWritten = useCallback(
    (written: VaultWrite) => {
      setVaultSheet(null);
      notify(written.created ? `Created “${written.title}” in Obsidian` : `Added to “${written.title}”`, 'info', undefined, {
        label: 'Open',
        onActivate: () => {
          vaultOpen(written.path).then(close).catch(failed('Could not open that note'));
        },
      });
    },
    [close, failed, notify],
  );

  /** Leave the editor. The pending autosave is flushed by the unmount. */
  const closeNote = useCallback(() => {
    setOpenNote(null);
    refocusSearch();
    // The saved note has moved to the front of the list, and only Rust knows the
    // new order.
    notes.reload();
  }, [notes, refocusSearch]);

  const deleteNoteById = useCallback(
    (id: string, name: string): Promise<boolean> =>
      // The editor writes nothing while this is asked and keeps its draft until it answers
      // (`NoteEditor`'s ⌘⌫), and the delete goes in turn behind any save still with Rust
      // (`notesIpc`), so the note is never saved after it is deleted. The editor closes only once
      // the delete has happened: a refused delete leaves it open, the words typed since the last
      // autosave still in it (the ff1 re-check), and says so.
      notes.remove(id).then(
        () => {
          setOpenNote((open) => (open?.id === id ? null : open));
          refocusSearch();
          notify(`Deleted “${name}”.`);
          return true;
        },
        (err: unknown) => {
          notify(`Could not delete “${name}”: ${errorMessage(err)}`, 'error');
          return false;
        },
      ),
    [notify, notes, refocusSearch],
  );

  /** ⌥⌘S on a note row or in the editor: keep it on screen as a sticky (`stickies/hubHooks.ts`). */
  const makeSticky = useCallback(
    (id: string, name: string) =>
      makeStickyFromHub(id, name, {
        flush: noteFlushRef.current,
        closeEditor: (noteId) => setOpenNote((open) => (open?.id === noteId ? null : open)),
        hide: close,
        notify,
      }),
    [close, notify],
  );
  /** …offered only while Stickies are on: every user of it reads `undefined` as "not offered". */
  const offeredMakeSticky = stickiesEnabled ? makeSticky : undefined;

  const setNotePin = useCallback(
    (id: string, pinned: boolean) => {
      notes
        .setPinned(id, pinned)
        .then((updated) => {
          // Keep an open editor's star in step, without reopening it: the editor
          // holds the note it was given, and a pin from inside it would otherwise
          // show the old state until it was closed and reopened.
          if (updated !== null) setOpenNote((open) => (open?.id === id ? updated : open));
        })
        .catch(failed('Could not pin that note'));
    },
    [failed, notes],
  );

  /**
   * Notes mode's keymap — the list only. The editor brings its own, and this one
   * stands down while it is open (see `modeKeymap`).
   *
   * ⌘N creates. Chosen over ⌘⇧N or a button because ⌘N is the new-document chord in
   * every Mac application, and in this window it is otherwise unclaimed — Ask uses
   * it for a new conversation, and Ask's keymap is unsubscribed whenever Ask is not
   * frontmost (`active`).
   */
  // ── The mixed list (⌘1) ───────────────────────────────────────────────
  //
  // "we should move to the SINGLE tab approach discussed." One list, three kinds of thing,
  // one cursor — and ↵ means whatever the row under it means.

  /**
   * One of Dibs's own commands, from the Dibs chip (`dibsCommands.ts`). Each is a piece of
   * this hub's own state — a pane, a sheet, a switch — so each is done here and not in Rust.
   */
  const runDibsCommand = useCallback(
    (id: string) => {
      if (id.startsWith('settings:')) {
        clearField();
        setSettingsPane(id.slice('settings:'.length));
        return;
      }
      switch (id) {
        case 'about':
          clearField();
          setSheet('about');
          return;
        case 'clear':
          clearField();
          setSheet('clear');
          return;
        case 'quit':
          quit();
          return;
        case 'ai:on':
        case 'ai:off':
          setSetting('ai.enabled', id === 'ai:on');
          clearField();
          notify(id === 'ai:on' ? 'Ask AI is on.' : 'Ask AI is off.');
          return;
        case 'tabs:on':
        case 'tabs:off':
          setSetting('ui.showTabs', id === 'tabs:on');
          clearField();
          notify(id === 'tabs:on' ? 'The tab strip is back.' : 'The tab strip is hidden — the chip says where you are.');
          return;
        case 'shell:on':
          // The same dialog as Settings' switch: commands run with Dibs's privacy grants.
          clearField();
          turnShellOn();
          return;
        case 'shell:off':
          setSetting('shell.enabled', false);
          clearField();
          notify('Shell commands are off.');
          return;
        default:
          // New sticky, Show or hide stickies (`stickies/stickyCommands.ts`).
          if (runStickyCommand(id, { notify, clearField, close })) return;
          console.info('[clipboard] ignoring an unknown Dibs command', id);
      }
    },
    [clearField, close, notify, quit, setSetting, turnShellOn],
  );

  /** A file row's ↵ (`files.rs`): opened — or, if opening it would run anything, shown in Finder. */
  const openFileRow = useCallback(
    (file: FileHit, reveal: boolean) => {
      openFile(file.path, reveal)
        .then((revealed) => {
          // An app, a script or an alias is never opened from here: shown, to open there.
          if (revealed && !reveal) notify('Shown in Finder — Dibs does not open apps, scripts or aliases.');
          close();
        })
        .catch(failed(`Could not ${reveal ? 'reveal' : 'open'} ${file.name}`));
    },
    [close, failed, notify],
  );

  /** The file rows' keys and verbs (`files/`): into folders, Quick Look, Move to…, attach. */
  const files = useFileMode({
    fieldText,
    setField: (text) => {
      markPasted(false);
      setFieldText(text);
      setQuery(text);
    },
    input: () => searchRef.current,
    notify,
    close,
    openActions: (file) => {
      fileTargetRef.current = file;
      setActionsOn({ type: 'file', id: file.path, file });
    },
    attachToAsk: (file) => {
      // *Ask about this* on a file: a chip on the field's card, as ⌘↵ makes one, and the field
      // emptied for the question (`useFieldAsk.attach`). A file in the cloud waits for ↵.
      markPasted(false);
      field.attach({ type: 'file', id: file.path, file });
    },
    openFile: (file) => openFileRow(file, false),
    current: mixedCurrent?.type === 'file' ? mixedCurrent.file : null,
  });
  filesRef.current = files;

  /**
   * Do the obvious thing to a row.
   *
   * Per type, because "the obvious thing" genuinely differs and pretending otherwise would
   * be the incoherence this redesign removes: a clip is pasted where you were typing, an
   * application is launched, a note is opened to be read and edited. What they share is
   * that ↵ does it and `→` offers everything else.
   */
  /** A command's `run_action` is on its way (`activateRow`'s `command` case). */
  const commandRunning = useRef(false);
  const activateRow = useCallback(
    (row: Row | undefined) => {
      if (!row) return;
      // Learned on **commit**, before doing the thing — this is the press that says "for this
      // query, that row". Not on selection: arrowing past a row is not a statement about it, and
      // training on movement would teach the list every row the cursor crossed.
      //
      // `null` for a computed answer, which is `latchKind`'s way of saying "nothing to learn":
      // the answer to `2+2` was not chosen among alternatives, and recording it would add a
      // row to the latch table for every arithmetic expression ever typed.
      const kind = latchKind(row);
      if (kind !== null) latching.record(kind, row.id);
      switch (row.type) {
        case 'clip':
          // The row carries its clip. Looking it up in `flat` instead found nothing for a pin
          // while ⌘2's pinned section was collapsed — see `allClips`.
          paste(row.ranked.clip);
          return;
        case 'app': {
          const at = launcher.apps.findIndex((app) => app.id === row.id);
          if (at >= 0) launch(at);
          return;
        }
        case 'note': {
          const at = notes.notes.findIndex((note) => note.id === row.id);
          if (at >= 0) openNoteAt(at);
          return;
        }
        case 'chat': {
          // "how do i ever get back to that specific Ask AI?" — this is the answer: the
          // thread is a row, and ↵ resumes it with its messages.
          //
          // The context is cleared first. A seeded context is a *subject the host settled*
          // for a new question; carrying the last clip you asked about into a resumed
          // thread would attach it to a conversation that was never about it.
          setAskContext(null);
          setAskResumeId(askRequest(row.id));
          switchMode('ask');
          return;
        }
        case 'command': {
          // No noun, because a machine verb has none — `run_action` with a bare id. The
          // `Close` that `system.*` verbs return is what takes the window out of the way
          // before the screenshot crosshair or the restart dialog appears, which is the same
          // rule `launch()` follows and the same one `Reveal in Finder` needed.
          //
          // One at a time: a second ↵ (or a held one) while a command runs sends nothing — Toggle
          // Bluetooth, Keep Awake and Toggle Wi-Fi each read, then set, and two runs undo the
          // first (re-check UI #11). And a command that stays in the list after it ran is asked
          // for again, so its row says what ↵ does now: "Stop Keeping Awake".
          if (commandRunning.current) return;
          commandRunning.current = true;
          runCommand(row.id)
            .then((result) => {
              if (result.type === 'close') close();
              else if (result.type === 'toast') notify(result.message, result.variant);
              if (result.type !== 'close') launcher.refreshCommands();
            })
            .catch(failed(`Could not run ${row.command.title}`))
            .finally(() => {
              commandRunning.current = false;
            });
          return;
        }
        case 'vault':
          // In Obsidian, where the note lives — and the window out of the way, as `launch()`
          // leaves it, so the note does not open behind the panel.
          vault.open(row.hit).then(close).catch(failed('Could not open that note'));
          return;
        case 'calc': {
          // ↵ pastes the answer's value where you were typing, as it does a clip — the design's
          // G1 — and ⌘C copies it (`onMixedKeyDown`). A "Turn on live answers" row turns them
          // on, and the answer follows (`useAnswer` re-asks). A paste refused after the copy is
          // a copy, said as one, by the clip's own rule (`refusedPasteBack`).
          activateAnswer(row.calc, {
            paste: (answered) => {
              invoke('paste_answer', { query: answered, ...clockAndLocale() }).catch((err: unknown) => {
                const refused = refusedPasteBack(err);
                if (refused === null) failed('Paste failed')(err);
                else notify(refused.message, refused.variant, refused.explains);
              });
            },
            turnOnLive: () => setLiveConfirm(row.calc.subtitle),
            fetch: calculation.fetchNow,
          });
          return;
        }
        case 'ask':
          // Asks here, in a card above the list — or, with Ask AI off, turns it on and sends
          // nothing. `useFieldAsk.activateAskRow`.
          field.activateAskRow(row, mixedMoved.current);
          return;
        case 'file':
          // Opens it — or, while Move to… is browsing, puts it in the folder chosen.
          files.activate(row.file);
          return;
        case 'dibs':
          runDibsCommand(row.dibs.id);
          return;
        case 'prefixHelp':
          insertPrefix(row.help.insert);
          return;
        case 'scope':
          applyChip(row.scope.scope, `@${row.scope.word}`);
          return;
        case 'scopeEmpty':
          widenToAll();
          return;
        case 'selection':
          // Attached to a question as a chip, and nothing sent until ↵ (`useFieldAsk.attach`).
          field.attach(row);
          return;
        case 'shortcut':
          // ↵ runs it — given the text after its name, when the field held the whole name and more.
          shortcutRun.start(row.shortcut);
          return;
        case 'agenda':
          // Rust reads the field's text again, asks macOS the first time, and reads or writes.
          agenda.run(row.agenda);
          return;
        case 'board':
          // A board opens — from All's Boards section too, which puts the chip on first.
          boards.activate(row);
          return;
        case 'snippet':
          // Pasted, filled in by Rust — after its questions, unless `;name text` answered the only one.
          snippets.activate(row);
          return;
        case 'settingsPane':
          // System Settings at the pane or page — the panel hides once it opened; a refusal stays
          // on screen as a toast (`useSettingsPanes`).
          settingsPanes.activate(row, { close, notify });
          return;
      }
    },
    [
      settingsPanes.activate,
      close,
      notify,
      boards.activate,
      snippets.activate,
      agenda.run,
      shortcutRun.start,
      applyChip,
      field.attach,
      insertPrefix,
      files,
      openFileRow,
      runDibsCommand,
      widenToAll,
      askRequest,
      close,
      failed,
      field.activateAskRow,
      latching,
      launch,
      launcher.apps,
      launcher.refreshCommands,
      notify,
      notes.notes,
      openNoteAt,
      paste,
      runDibsCommand,
      setSetting,
      switchMode,
      calculation.fetchNow,
      vault,
    ],
  );

  // The ↵ held for System Settings' reply (`heldEnter`), once the reply has settled: on the row the
  // settled list puts under the cursor — for the text it was pressed on only, and only while nobody
  // moved the cursor since (a hide empties the field, so it is dropped then too).
  useEffect(() => {
    const held = heldEnter.current;
    if (held === null || settingsPanes.pending) return;
    heldEnter.current = null;
    if (held !== query || mixedMoved.current) return;
    activateRow(mixedRows[mixedSelected]);
  }, [activateRow, mixedRows, mixedSelected, query, settingsPanes.pending]);

  /**
   * The mixed list's keymap.
   *
   * The keys every row shares — undo, ⌘↵, the digits, navigation, ↵, ⇥ and ⎋ — and, between
   * undo and the ask, the row's own keys from `keymap/rowChords.ts`. Those were once a run of
   * `if (row.type === …)` blocks here, which is the shape where the next one gets forgotten
   * and where two could take one key on one row without anything saying so; the table is
   * checked for both, and the Help sheet lists it.
   */
  const onMixedKeyDown = useCallback(
    (event: KeyboardEvent) => {
      if (isImeKeystroke(event)) return;

      const plainModifiers = !event.metaKey && !event.altKey && !event.ctrlKey;
      const last = Math.max(0, mixedRows.length - 1);

      const like: KeyEventLike = event;

      // The live-answers confirmation, while it is open, has the keyboard's yes and no: ⌘↵
      // turns them on, ⎋ leaves them off (and not the panel), and a plain ↵ does nothing — the
      // whole point is that ↵ is not consent (`LiveAnswersConfirm`).
      if (liveConfirm !== null) {
        if (matchesChord(like, LIVE_CHORD)) {
          event.preventDefault();
          confirmLive();
          return;
        }
        if (event.key === 'Escape' || (event.key === 'Enter' && plainModifiers)) {
          event.preventDefault();
          if (event.key === 'Escape') setLiveConfirm(null);
          return;
        }
      }

      // The keys every row of a board or of `;` shares, first, under their chips: ⌘Z there undoes the
      // chip's own last delete, and ⌘↑ ⎋ ← leave a board (`boards/`, `snippets/`). A board's and a
      // snippet's row keys — ⌥⌫ inside a board taking the clip off it — are the chord table's, below.
      if (boards.onKeyDown(event, { fieldEmpty: fieldText === '' }) || snippets.onKeyDown(event, mixedCurrent)) {
        return;
      }
      // Inside a pane under `@settings`, ← and ⎋ in the empty field go back to the panes.
      if (settingsPanes.onKeyDown(event, fieldText === '')) return;

      // ⌘Z on any row: what it restores is a clip, but what it undoes is the user's last
      // delete, which may have been made from any row of this list.
      if (claimUndo(event)) return;

      /**
       * The row under the cursor's own keys — a clip's verbs, an answer's ⌘C, a vault note's
       * link, a file's ⌘R and ⌘C, → on a clip or an application — from one table
       * (`keymap/rowChords.ts`), which the Help sheet's key list is read from too.
       *
       * Here, after undo and before the ask, where these blocks always ran: a user who bound a
       * clip verb to ⌘↵ keeps it. The verbs are this surface's, so they are handed in; the table
       * says only which key on which row.
       */
      const rowChordEnv: RowChordEnv = {
        chords,
        preview: (clip) => {
          if (clip.kind === 'image') setImageOn(clip.id);
          else setPreviewOpen((open) => !open);
        },
        togglePin,
        startRename,
        toggleSecret,
        openSource,
        openPasteAs,
        removeClip,
        pasteAliased: (alias) => {
          const aliased = allClips.find((entry) => entry.clip.pinAlias?.toLowerCase() === alias);
          if (!aliased) return false;
          clearHover();
          const at = mixedRows.findIndex((row) => row.type === 'clip' && row.id === aliased.clip.id);
          if (at >= 0) placeMixedCursor(at);
          paste(aliased.clip);
          return true;
        },
        openActions: (row) =>
          setActionsOn(
            row.type === 'clip' ? { type: 'clip', id: row.id, clip: row.ranked.clip } : { type: 'app', id: row.id },
          ),
        copyAnswer: (answer) => {
          copyText(answer.valueToPaste)
            .then(() => notify(`Copied ${answer.valueToPaste}.`))
            .catch(failed('Could not copy that'));
        },
        copyVaultLink: (keyEvent, hit) => claimVaultCopy(keyEvent, hit, vault.link, copyText, notify),
        revealFile: (file) => openFileRow(file, true),
        copyFilePath: (file) => {
          copyText(file.path)
            .then(() => notify('Path copied.'))
            .catch(failed('Could not copy the path'));
        },
        fieldSelecting: () => {
          const input = searchRef.current;
          return input !== null && input.selectionStart !== input.selectionEnd;
        },
        files: files.chordEnv,
        inBoard: boards.inBoard,
        boards: boards.chordEnv(fieldText === ''),
        snippets: snippets.chordEnv,
        settingsPanes: settingsPanes.chordEnv({ close, notify }),
        makeSticky: offeredMakeSticky,
      };
      // ⌘K on a file row is the table's too (`rowChords.ts`'s `fileActionsHotkey`).
      if (dispatchRowChord(event, mixedCurrent, rowChordEnv)) return;

      // ⌘K on a board or a snippet: neither has verbs, and the key did nothing at all — a dead
      // control (AGENTS.md §1.1; final hunt 040 nit). Said, with the keys that do work there —
      // on a board or a snippet itself, not on "New board…", "New snippet…" or a "no match" row,
      // where those keys do something else.
      const verbless =
        mixedCurrent?.type === 'board'
          ? mixedCurrent.board.kind === 'board'
          : mixedCurrent?.type === 'snippet' && mixedCurrent.snippet.kind === 'snippet';
      if (verbless && matchesChord(like, chords.actions)) {
        event.preventDefault();
        const key = formatAccelerator(actionsAccel);
        notify(
          mixedCurrent?.type === 'snippet' && mixedCurrent.snippet.kind === 'snippet'
            ? `A snippet has no ${key} verbs — ↵ ${mixedCurrent.snippet.match.summary.blocked ? 'fixes' : 'pastes'} it, ⌘E edits it`
            : `A board has no ${key} verbs — ↵ or → opens it`,
        );
        return;
      }

      // Inside a board `hotkey.stack.mark` (⇥) marks the clip, as in Clips (design §3.5): "Add to
      // board…" then adds every marked clip, and the stack pastes them (bug hunt 040 #18).
      if (boards.inBoard && mixedCurrent?.type === 'clip' && matchesChord(like, chords.mark)) {
        event.preventDefault();
        markClip(mixedCurrent.ranked.clip);
        return;
      }

      // ⌘⇧R / ⌘⇧S / ⌘⇧T rewrite, summarise or translate the row under the cursor — or what is
      // typed (`aiVerbs.ts`). After the row's own keys, as ⌘↵ is, so a chord a user bound wins;
      // and never on a composition's text, which the user has not committed.
      const verb = verbChord(event);
      if (verb !== null) {
        event.preventDefault();
        if (composingRef.current || imeHoldsTheKeyboard(event)) {
          notify('Finish what you are typing first — then the key works on it.');
          return;
        }
        field.runVerb(verb, mixedCurrent);
        return;
      }

      // ⌘↵ asks the field's question from any row, with this row attached when it can ride
      // along — or, with only that row's own search in the field, attaches it and sends nothing
      // (`askOrAttach.ts`). After the clip chords, so a user who bound one of them to ⌘↵ keeps it.
      // Under the `!` chip the shell's keymap has ⌘↵.
      if (isAskChord(event)) {
        event.preventDefault();
        // Not while an input method is composing: the field holds text the user has not
        // committed, and ⌘↵ must never send that. `isImeKeystroke` lets ⌘ chords through by
        // design, so this asks the composition's own two signals (`imeHoldsTheKeyboard`).
        if (composingRef.current || imeHoldsTheKeyboard(event)) {
          notify('Finish what you are typing first — ⌘↵ asks it once it is in the field.');
          return;
        }
        // Whether the user put the cursor on this row, which is what lets it ride along.
        field.askFrom(mixedCurrent, mixedMoved.current);
        return;
      }

      const numeric = numericShortcutIndex(event);
      if (numeric !== null) {
        // ⌘1–⌘5 were claimed by `onHubKeyDown` before this ran. Above that, the digit
        // pastes the Nth *clip* — counted in the clips this list draws, not in this mixed
        // sequence, because "⌘6 pastes the sixth clip" must not depend on how many notes
        // matched. All of them, pins included, whatever ⌘2's collapse says (`allClips`).
        if (numeric < NUMERIC_PASTE_FIRST_INDEX) return;
        if (!numericEnabled) return;
        event.preventDefault();
        // Inside a board the digit counts the board's clips on screen; under `;` and in the boards
        // list no clip is drawn, so it pastes none — `allClips` is the history's search, and ⌘6
        // there pasted a clip the user could not see (bug hunt 040 #2).
        if (allScope === 'boards' || allScope === 'snippets') {
          const drawn = boards.inBoard ? mixedRows.flatMap((row) => (row.type === 'clip' ? [row.ranked.clip] : [])) : [];
          paste(drawn[numeric]);
          return;
        }
        paste(allClips[numeric]?.clip);
        return;
      }

      switch (event.key) {
        case 'ArrowDown':
          if (!plainModifiers) return;
          event.preventDefault();
          clearHover();
          placeMixedCursor((i) => Math.min(i + 1, last));
          return;
        case 'ArrowUp':
          if (!plainModifiers) return;
          event.preventDefault();
          clearHover();
          placeMixedCursor((i) => Math.max(0, i - 1));
          return;
        case 'PageDown':
          event.preventDefault();
          placeMixedCursor((i) => Math.min(i + 10, last));
          return;
        case 'PageUp':
          event.preventDefault();
          placeMixedCursor((i) => Math.max(0, i - 10));
          return;
        case 'Tab':
          if (!plainModifiers) return;
          event.preventDefault();
          if (event.shiftKey) focusActionBar();
          // ⇥ takes the first scope word `@` is offering, as it takes Ask's first mention.
          else if (fieldRoute.kind === 'scopes' && fieldRoute.matches[0] !== undefined) {
            applyChip(fieldRoute.matches[0].scope, `@${fieldRoute.matches[0].word}`);
          }
          return;
        case 'Enter': {
          if (!plainModifiers) return;
          event.preventDefault();
          // A cursor nobody moved, on a row that runs something and that System Settings' reply
          // for this text — still to come — can put a pane above (an application, a command, a
          // shortcut), or on nothing yet: ↵ waits for it, and then acts on the row the settled list
          // puts there (`heldEnter`). Every other row — a clip, an answer, a scope word — is not
          // displaced by a pane, and ↵ acts on it at once.
          const displaceable =
            mixedCurrent === undefined || mixedCurrent.type === 'app' || mixedCurrent.type === 'command' || mixedCurrent.type === 'shortcut';
          if (settingsPanes.pending && !mixedMoved.current && displaceable) {
            heldEnter.current = query;
            return;
          }
          activateRow(mixedCurrent);
          return;
        }
        case 'Escape':
          // Quick Look, a Move to… — then the text, the chip, the window.
          event.preventDefault();
          if (files.escape()) return;
          peelEscape();
          return;
        default:
          return;
      }
    },
    [
      actionsAccel,
      activateRow,
      allClips,
      allScope,
      boards.onKeyDown,
      boards.chordEnv,
      boards.inBoard,
      settingsPanes.onKeyDown,
      settingsPanes.chordEnv,
      settingsPanes.pending,
      markClip,
      snippets.onKeyDown,
      snippets.chordEnv,
      chords,
      claimUndo,
      clearHover,
      confirmLive,
      failed,
      field.askFrom,
      field.runVerb,
      fieldRoute,
      fieldText,
      files,
      applyChip,
      offeredMakeSticky,
      openFileRow,
      peelEscape,
      focusActionBar,
      liveConfirm,
      mixedCurrent,
      mixedRows,
      notify,
      numericEnabled,
      openSource,
      openPasteAs,
      paste,
      placeMixedCursor,
      query,
      removeClip,
      startRename,
      togglePin,
      vault.link,
    ],
  );

  const onNotesKeyDown = useCallback(
    (event: KeyboardEvent) => {
      if (isImeKeystroke(event)) return;

      const plainModifiers = !event.metaKey && !event.altKey && !event.ctrlKey;
      const last = Math.max(0, notesModeCount - 1);

      const atVault = notesModeRow(notes.notes, vault.hits, noteSelected);
      if (atVault?.kind === 'vault' && claimVaultCopy(event, atVault.hit, vault.link, copyText, notify)) return;
      // ⌥⌘S on a Dibs note: a sticky (`stickies/stickyChord.ts`). Not on a vault note.
      if (atVault?.kind === 'note' && offeredMakeSticky !== undefined && isMakeStickyChord(event)) {
        const note = notes.notes[atVault.index];
        if (note) {
          event.preventDefault();
          offeredMakeSticky(note.id, noteTitle(note));
        }
        return;
      }

      if (
        event.code === 'KeyN' &&
        event.metaKey &&
        !event.altKey &&
        !event.ctrlKey &&
        !event.shiftKey
      ) {
        event.preventDefault();
        newNote();
        return;
      }

      switch (event.key) {
        case 'ArrowDown':
          if (!plainModifiers) return;
          event.preventDefault();
          setNoteSelected((i) => Math.min(i + 1, last));
          return;
        case 'ArrowUp':
          if (!plainModifiers) return;
          event.preventDefault();
          setNoteSelected((i) => Math.max(0, i - 1));
          return;
        case 'PageDown':
          event.preventDefault();
          setNoteSelected((i) => Math.min(i + 10, last));
          return;
        case 'PageUp':
          event.preventDefault();
          setNoteSelected((i) => Math.max(0, i - 10));
          return;
        case 'Tab':
          // ⇧⇥ into the footer bar; plain ⇥ cancelled so it cannot move focus off
          // the search field — the same rule Apps mode follows.
          if (!plainModifiers) return;
          event.preventDefault();
          if (event.shiftKey) focusActionBar();
          return;
        case 'Enter':
          if (!plainModifiers) return;
          event.preventDefault();
          if (notesScopeEmpty) widenToAll();
          else openNotesRow(noteSelected);
          return;
        case 'Escape':
          // The text, then the chip, then the window (`peelEscape`).
          event.preventDefault();
          peelEscape();
          return;
        default:
          return;
      }
    },
    [focusActionBar, offeredMakeSticky, newNote, noteSelected, notes.notes, notesModeCount, notesScopeEmpty, notify, openNotesRow, peelEscape, vault.hits, vault.link, widenToAll],
  );

  /**
   * Whether something modal owns the keyboard.
   *
   * All four suspend the mode keymap *and* the hub's chords: you should not be able to
   * teleport out of a Clear confirmation with ⌘2, and ⎋ over the ⌘K overlay must close
   * the overlay rather than the window.
   *
   * Settings is in the list for the same reason, with one addition — ⌘, is *also*
   * suspended, so pressing it again while Settings is open does nothing rather than
   * re-requesting the pane it is already showing.
   */
  const modalOpen =
    actionsTarget !== null ||
    renamingOn !== null ||
    sheet !== null ||
    files.sheet !== null ||
    vaultSheet !== null ||
    boards.sheetOpen ||
    snippets.sheetOpen ||
    settingsPane !== null ||
    imageOn !== null;

  /**
   * Whether ⎋ has a layer to peel before it reaches the panel.
   *
   * Not in `modalOpen`: a toast steals no focus, covers nothing the user is reading
   * and blocks no chord — suspending the whole mode keymap for it would make a
   * report about the last action disable the next one. It gates exactly one key, in
   * `onHubKeyDown`, and only when `modeKeymapLive` says that key would otherwise have
   * meant `close()`. The toast is the **bottom** layer of ⎋, not the top; see the
   * precedence table at that gate for why, and for the regression that proved it.
   */
  const errorToastUp = toast !== null && toast.variant === 'error';

  /**
   * The mode keymap — **exactly one, and absent rather than inert.**
   *
   * There is one `addEventListener` for the three modes' keymaps, and which one it
   * gets is a single expression. That is the whole guarantee: two of these
   * listeners cannot be live at once, because there is only ever one subscription
   * and `null` unsubscribes it.
   *
   * `null` for Ask mode is the important case. `AskSurface` has its own document
   * keymap, so leaving this one attached would run two keymaps over one
   * keystroke: ⎋ would dismiss Ask *and* hide the window (the user sees the whole
   * app vanish for one press), and ⇥ would reach both a saved-prompt completion
   * and `stack_mark`. The reverse direction — Ask's keymap while another mode is
   * showing — is solved the same way, from Ask's side: it subscribes only while
   * `active`.
   *
   * `ActionsPanel` and the `List` primitive inside it also listen on the document,
   * which is why the ⌘K overlay suspends this listener too. The two overlap on
   * exactly the keys that matter: ⎋ would dismiss the overlay *and* hide the
   * window, and ⇥ would reach both `mark` implementations — which for a toggle
   * means marking the clip and unmarking it again, a key that visibly does
   * nothing.
   *
   * Unsubscribing is the mechanism rather than an `if` at the top of the
   * handler, because an early return still leaves a live listener for anything
   * added to this keymap later to trip over. `ActionsPanel` calls `onClose`, the
   * dependency flips back, and the listener returns on the next commit — after
   * the keystroke that closed it has finished dispatching, so the closing ⎋
   * cannot also reach `close()`.
   *
   * The rename field is the same problem in a smaller frame: Clips' keymap claims
   * ↵, ⎋, `hotkey.pin`, `hotkey.delete` and every bare ⌥<letter>, which between
   * them are most of what typing a name needs. `RenameField` owns ↵ and ⎋ while
   * it is mounted.
   *
   * A footer sheet — About, or the Clear confirmation — is the third instance, and
   * the one where getting it wrong would be expensive rather than merely
   * confusing: ↵ on a focused "Clear unpinned" button must press that button, and
   * with a mode keymap live it would paste a clip instead, leaving a modal on
   * screen that appears not to respond. `PanelSheet` owns ↵, ⎋ and ⇥ while it is
   * mounted.
   */
  /** The Ask tab with Ask AI off: ⎋ drops the Ask chip, as it does every other — then the window. */
  const onAskOffKeyDown = useCallback(
    (event: KeyboardEvent) => {
      if (isImeKeystroke(event)) return;
      if (event.key !== 'Escape' || event.metaKey || event.altKey || event.ctrlKey || event.shiftKey) return;
      event.preventDefault();
      // Ask is a chip like the others: ⎋ drops it, and the next ⎋ in All hides the window.
      peelEscape();
    },
    [peelEscape],
  );

  /**
   * A composing card's keys (↵ asks, ⎋ drops the chips, ⌫ takes the last one off) and then
   * All's own: the list stays live under it, so ↓ reaches another row and ⌘↵ attaches it too.
   */
  const onComposingKeyDown = useCallback(
    (event: KeyboardEvent) => {
      if (field.onKeyDown(event)) return;
      onMixedKeyDown(event);
    },
    [field.onKeyDown, onMixedKeyDown],
  );

  /**
   * A shortcut's or the calendar's card is up: its keys first (↵ paste and ⌘C copy on a finished
   * card that has them, ⎋ back, ⌘Z undo a new reminder), and anything it does not claim is the
   * list's, as before — ↵ and ⎋ included while a shortcut runs, whose stop is ⌘. (the hub's keys).
   */
  const shortcutKeys = shortcutRun.onKeyDown;
  const agendaKeys = agenda.onKeyDown;
  const onMiniCardKeyDown = useCallback(
    (event: KeyboardEvent) => {
      if (shortcutKeys(event) || agendaKeys(event)) return;
      // ↑ from the top row chooses a finished shortcut card the text or a hide moved on from, so
      // its ↵ pastes the output — the card sits above the list, as a row above the first would.
      const plainUp = event.key === 'ArrowUp' && !event.metaKey && !event.altKey && !event.ctrlKey && !event.shiftKey;
      if (plainUp && mixedSelected === 0 && selectShortcutCard()) {
        event.preventDefault();
        return;
      }
      onMixedKeyDown(event);
    },
    [agendaKeys, mixedSelected, onMixedKeyDown, selectShortcutCard, shortcutKeys],
  );

  const modeKeymap =
    mode === 'ask'
      ? // `AskSurface` owns ⎋ and layers it (see `onHubKeyDown`). `AskOff` has no layers, and
        // without a keymap nothing would hide the window from the Ask tab at all.
        askLive
        ? null
        : onAskOffKeyDown
      : mode === 'all'
        ? // The `!` scope holds All's keys while it is up: ↵ runs or pastes a run, not a row —
          // and ⌘↵ there is the shell's (asks for a command), never the field's ask.
          shell.active
          ? shell.onKeyDown
          : // The answer card, while it is up, holds All's keys: ↵ pastes the answer, not a row —
            // except a composing card, which holds only its own (`onComposingKeyDown`).
            field.card?.stage === 'composing'
            ? onComposingKeyDown
            : field.card !== null
              ? field.onKeyDown
              : // So do a shortcut's and the calendar's cards, for the keys they claim.
                shortcutRun.card !== null || agenda.card !== null
                ? onMiniCardKeyDown
              : onMixedKeyDown
        : mode === 'apps'
          ? onAppsKeyDown
          : mode === 'notes'
            ? // `null` while the editor is up, for the same reason Ask gets `null`: the
              // editor owns ⎋, ⌘↵, ⌘⌫, ⌥R and ⇥ on itself, and a live list keymap would
              // hide the window on the ⎋ that was meant to leave the editor.
              openNote === null
              ? onNotesKeyDown
              : null
            : onClipsKeyDown;

  /**
   * **Whether the mode keymap is actually subscribed** — one expression, read in two
   * places, and that is the whole point of its existing.
   *
   * The subscription below is the only thing that maps bare ⎋ to `close()`. Anything
   * that wants to *layer* ⎋ in front of the panel needs to know that it is
   * displacing `close()` and nothing else — and the only honest test for that is
   * "would the mode keymap have got this key". Two conditions suppress it and they
   * are different in kind: `modalOpen` (a sheet, a rename, the ⌘K overlay, Settings,
   * the image viewer), and `modeKeymap === null`, which is Ask mode and a note open
   * in the editor — each of those owns ⎋ itself and layers it on state this file
   * cannot see.
   *
   * A boolean rather than the keymap, because the keymap's identity changes on
   * nearly every render and `onHubKeyDown` must not be re-subscribed that often.
   * Derived from the same two operands as the guard below, so the two cannot drift —
   * which is the whole reason it is not written out twice.
   */
  const modeKeymapLive = modeKeymap !== null && !modalOpen;

  /**
   * The chord the last fresh press claimed, so that its auto-repeats are claimed and do nothing.
   *
   * **A held key repeats a move, never an act.** macOS sends a held key as a stream of keydowns
   * with `repeat: true`, and nothing here read the flag: holding ⌥⌫ a moment too long deleted a
   * run of clips — the hidden ones among them erased with no undo — and holding ↵ or ⌘6 with the
   * panel kept open pasted again and again. So a repeat reaches a keymap only for the keys that
   * move a cursor. Any other repeat of a chord the press claimed is claimed again and dropped
   * (let through, ⌥⌫ would start deleting words in the search field instead), and a repeat the
   * press did not claim — a held letter, a held ⌫ — stays the field's.
   *
   * **Dropped by a listener that is always there**, not by the keymap that claimed the press. The
   * press often takes that keymap away: ⌥R opens a rename, which unsubscribes the mode keymap
   * and focuses the field, so the repeats of a held ⌥R found no filter and typed "®®®" into the
   * name. And a chord the hub claims itself is not the mode keymap's to filter: a held ⌘Q over
   * a note that would not save was refused by the press and then answered by its own repeat,
   * which quit without the note. So the claim is recorded by both claimers, and the repeats are
   * stopped on the window, in the capture phase, before any listener in the panel — whichever
   * is subscribed by then — can see them.
   */
  const heldClaim = useRef<string | null>(null);

  useEffect(() => {
    const dropClaimedRepeat = (event: KeyboardEvent) => {
      // A fresh press ends the last hold; its own claim, if any, is recorded by the claimer.
      if (!event.repeat) {
        heldClaim.current = null;
        return;
      }
      if (REPEATING_KEYS.has(event.key) || heldClaim.current !== heldChord(event)) return;
      event.preventDefault();
      event.stopPropagation();
    };
    window.addEventListener('keydown', dropClaimedRepeat, true);
    return () => window.removeEventListener('keydown', dropClaimedRepeat, true);
  }, []);

  useEffect(() => {
    // `modeKeymap === null` is repeated here only to narrow the type; the
    // *condition* is `modeKeymapLive`.
    if (modeKeymap === null || !modeKeymapLive) return;
    const keymap = modeKeymap;
    const listener = (event: KeyboardEvent) => {
      // A claimed repeat never gets here (`heldClaim`); an unclaimed one stays the field's.
      if (event.repeat && !REPEATING_KEYS.has(event.key)) return;
      const claimed = event.defaultPrevented;
      keymap(event);
      if (!event.repeat && !claimed && event.defaultPrevented) heldClaim.current = heldChord(event);
    };
    document.addEventListener('keydown', listener);
    return () => document.removeEventListener('keydown', listener);
  }, [modeKeymapLive, modeKeymap]);

  /**
   * The hub's own keys, live in every mode: ⌘1/⌘2/⌘3, ⌘, and ⌘Q.
   *
   * ## Why the capture phase
   *
   * Capture on `document` runs before every bubble listener in the tree, so a chord
   * claimed here is claimed before any mode keymap, `ActionsPanel` or `List` sees it,
   * with no dependence on the order their `document` listeners happened to be
   * registered in. `AskSurface` bails out of its own keymap on `e.defaultPrevented`,
   * so a ⌘1 claimed here never also reaches Ask.
   *
   * It used to also mark Ask's own chords handled whenever Ask was hidden or covered,
   * because Ask's keymap was not this file's to unsubscribe. That claimed ⌘C from the
   * search field and from every Settings field while Ask was mounted; Ask now stands
   * itself down (`active`), and the claim is gone.
   *
   * ## ⌘, and ⌘Q
   *
   * Both are about the application rather than about a clip — the footer bar they
   * duplicate belongs to the hub and stays visible in every mode — so they live
   * here and keep working in Apps and Ask. They are handled in-panel rather than
   * as global accelerators because the panel has key focus while it is open, so
   * the webview swallows them either way: handling them means ⌘, reaches Settings
   * and ⌘Q quits, and not handling them means both do nothing at all in an app
   * whose only other route is a status item that can be invisible for three
   * reasons it cannot detect. ⇧⌘Q is excluded — that is the system's log-out
   * chord.
   */
  const onHubKeyDown = useCallback(
    (event: KeyboardEvent) => {
      if (isImeKeystroke(event)) return;

      // ⎋ closes Settings and nothing else.
      //
      // "if i am in the 'Settings' and I press ESC to go out, then the whole Dibs
      // window is closed, but only the settings should be closed and it should go back
      // to where it was before i opened the Settings."
      //
      // Handled here because the mode keymap is unsubscribed while a pane is up, and
      // before the `!modalOpen` gate because Settings is one of the things that gate
      // excludes. `stopPropagation` as well as `preventDefault`, and that is the part
      // that matters: this listener is on the **capture** phase, so without it the same
      // ⎋ still travels down to every bubble listener in the tree — including a mode
      // keymap that has not been torn down yet on the very first press, whose ⎋ calls
      // `hide_surface`. One key would then both close the pane and take the window
      // down, which is exactly what was reported.
      //
      // The mode is untouched, so closing returns to whatever was on screen before.
      if (settingsPane !== null && event.key === 'Escape') {
        event.preventDefault();
        event.stopPropagation();
        closeSettings();
        return;
      }

      // ⎋ dismisses a live ERROR toast before the panel gets it.
      //
      // "this text in red is showing at the bottom of the modal the whole time —
      // 'Paste failed: accessibility permission not granted' — and i can't get rid of
      // it."
      //
      // `Toast` now draws a close button, and that is a *pointer* route only from
      // inside this panel: `DIBS-M75` measures the panel's reach under plain ⇥ as a
      // closed set of two islands, because all four `case 'Tab':` arms cancel the key.
      // So the keyboard route for it has to be a `panel` route — a document-level
      // chord — and it belongs here rather than in the shared primitive, which must
      // not claim the document keymap on every surface's behalf.
      //
      // ⎋ rather than a new chord, and **layered**, which is the pattern Ask already
      // uses for ⎋ (its keymap peels an overlay, a key prompt, a streaming turn, then
      // the composer, then hides). Here it is one layer deep and the layer only
      // exists while an error toast is up, so the cost is one extra press in the state
      // the user is already stuck in. Taken in this one capture-phase listener because
      // all four mode keymaps map ⎋ to `close()`; intercepting it in four places is the
      // same key answered four times, and the `settingsPane` gate immediately above is
      // the established precedent for exactly this.
      //
      // ## `modeKeymapLive`, which is the whole of the precedence
      //
      // **The toast is the LAST thing in line for ⎋, not the first**, and the first
      // version of this gate had it the wrong way round. It ran before the `!modalOpen`
      // check and called `stopPropagation()`, so with an error toast up ⎋ no longer
      // closed the ⌘K/→ Actions overlay — `ActionsPanel` listens on `document` in the
      // *bubble* phase (`ActionsPanel.tsx`), and a stop flag set here at capture ends
      // the dispatch before it runs. The overlay is `z-index: 20` (`actions.css`) and
      // `.dibs-toast` has no z-index (`tokens.css`), so the toast was *behind* the
      // overlay: the user pressed ⎋, nothing on screen changed, and the overlay stayed.
      // A fix for a state the user could not get out of had introduced a keypress that
      // did nothing visible — and a key that sometimes works is worse than one that
      // never does, because the user cannot learn it. The warning against exactly this
      // is seventy lines above, in this function's own doc comment.
      //
      // So the rule, and it is one rule: **⎋ acts on the frontmost thing on screen.**
      //
      //   Settings pane up            → the pane closes          (the gate above)
      //   ⌘K overlay / rename / sheet / image viewer up
      //                               → that modal closes        (`modalOpen`)
      //   Ask mode                    → Ask peels one layer      (`modeKeymap === null`)
      //   Notes mode, editor open     → the editor closes        (`modeKeymap === null`)
      //   error toast, nothing above  → the red line goes        (THIS gate)
      //   otherwise                   → the window hides         (the mode keymap)
      //
      // Every row produces a visible change, and the order is the paint order. The
      // condition that expresses it is `modeKeymapLive` — "would the mode keymap have
      // got this key" — because `close()` is the only meaning of ⎋ that this layer is
      // allowed to displace. `!modalOpen` alone would NOT have been enough: a note open
      // in the editor is not in `modalOpen`, and `NoteEditor`'s ⎋ is a React handler on
      // its own subtree, which a document-capture `stopPropagation()` reaches first.
      //
      // `stopPropagation()` stays, and it is load-bearing *given* the gate: all four
      // mode keymaps map ⎋ to `close()` and none of them consults `defaultPrevented`
      // (`hub.test.tsx` is the test that says so), so without it one press would clear
      // the toast **and** take the window down. Dropping it, which was the other
      // proposal, would have swapped a wasted press for a lost window.
      //
      // The cost is stated rather than hidden: in Ask mode and in the note editor an
      // error toast has no ⎋ route, only its close button. That is correct for the
      // rule — in those configurations the toast is not the frontmost thing — and the
      // button is pointer-reachable there. Clearing the toast on a mode switch would
      // remove the case altogether and is probably right; it is a separate change and
      // it is in the hand-back.
      //
      // Errors only. An info toast is already leaving on its own 2.5s timer, and making
      // the user pay a keypress to dismiss a confirmation they never needed to read
      // would be a new annoyance bought with the fix for an old one.
      if (errorToastUp && modeKeymapLive && event.key === 'Escape') {
        event.preventDefault();
        event.stopPropagation();
        dismissToast();
        return;
      }

      // ⎋ is deliberately **not** intercepted for Ask, and the reason is worth stating so it
      // is not "fixed" later.
      //
      // Ask claims ⎋ unconditionally and *layers* it — dismiss an overlay, then a key prompt,
      // then cancel a streaming turn, then clear the composer, then hide (`AskSurface`).
      // Which layer fires is Ask's internal state, and this listener is capture-phase, so it
      // runs *before* Ask and cannot know. Taking ⎋ here would therefore abandon an answer
      // mid-stream some of the time — a data-losing surprise to buy a shortcut that already
      // exists.
      //
      // So going back is the strip, which stays on screen in Ask with every chord printed on
      // it. See `ModeTabs`.

      if (!modalOpen) {
        const requested = modeForChord(event);
        if (requested !== null) {
          event.preventDefault();
          selectTab(requested);
          return;
        }

        // Ask, from the main window.
        //
        // "there should be a shortcut/hotkey shown to 'Ask AI' directly from the main
        // Dibs Window.. right now you can only get to it from the alt+space hotkey."
        //
        // This chord came first; the ⌘5 tab came later and is the door the footer names.
        // Both are `openAskTab`. Here rather than in a mode keymap because it has to work
        // from every tab, and for the same reason ⌘, is here: this is the hub's own chord,
        // not a clip's. With Ask AI off it opens `AskOff`, which keeps the question the
        // field was holding, so the chord no longer has to stand down to protect it.
        if (matchesChord(event as KeyEventLike, chords.ask)) {
          event.preventDefault();
          openAskTab();
          return;
        }

        // Routed through `openPreferences` and `quit` rather than invoking here,
        // so each chord and its footer button are one implementation. They used
        // to be two, and two is how one of them ends up degrading differently
        // from the other.
        // ⌘. — the Mac's cancel key — stops a running shortcut, from any tab: the card leaves ↵ and
        // ⎋ to the panel while it runs (`useShortcutRun`).
        if (isStopChord(event)) {
          event.preventDefault();
          stopShortcuts();
          return;
        }

        if (event.key === ',' && event.metaKey && !event.altKey && !event.ctrlKey) {
          event.preventDefault();
          openPreferences();
          return;
        }

        // `code`, per this file's ⌥ rule: on macOS ⌥-chords compose, and `key`
        // would not be `'q'`.
        if (
          event.code === 'KeyQ' &&
          event.metaKey &&
          !event.altKey &&
          !event.ctrlKey &&
          !event.shiftKey
        ) {
          event.preventDefault();
          quit();
          return;
        }
      }
    },
    // `openAskTab` is here and has to be: through `enterAsk` it closes over `query`, so a
    // listener holding a stale copy switches to Ask with an empty question. That is exactly the bug the first
    // draft of the chord shipped with — the mode changed, so it *looked* wired up, and the
    // one thing it was for silently did not happen.
    // `errorToastUp` is the boolean and not `toast`, deliberately: the listener is
    // re-subscribed whenever anything in here changes, and on `toast` that would be
    // every confirmation the panel ever shows. The boolean moves only on the
    // transition the gate above turns on. `modeKeymapLive` is here for the same
    // reason and not `modeKeymap`, whose identity changes on nearly every render.
    [
      chords,
      closeSettings,
      errorToastUp,
      modalOpen,
      modeKeymapLive,
      openAskTab,
      openPreferences,
      quit,
      selectTab,
      settingsPane,
      stopShortcuts,
    ],
  );

  useEffect(() => {
    const listener = (event: KeyboardEvent) => {
      const claimed = event.defaultPrevented;
      onHubKeyDown(event);
      // Its chords are held like any other — see `heldClaim`.
      if (!event.repeat && !claimed && event.defaultPrevented) heldClaim.current = heldChord(event);
    };
    document.addEventListener('keydown', listener, true);
    return () => document.removeEventListener('keydown', listener, true);
  }, [onHubKeyDown]);

  /**
   * A rename cannot outlive its clip.
   *
   * The clip can be deleted, evicted or filtered out from under the editor while
   * it is open; without this the panel would be left with its keymap
   * unsubscribed and no field on screen to type into — a panel that has stopped
   * responding to the keyboard for no visible reason.
   *
   * Against the clips the current mode draws. All draws every pin, and checking `flat` there
   * closed a rename on a pin the moment it opened while ⌘2's pins were collapsed. All also draws
   * the "by meaning" group, which is not in the word search's clips at all — so it is asked of
   * `clipById`, which holds both; checking `allClips` closed a rename on such a row the same way.
   */
  useEffect(() => {
    if (renamingOn === null) return;
    const drawn =
      mode === 'all' ? clipById(renamingOn) !== undefined : flat.some((entry) => entry.clip.id === renamingOn);
    if (!drawn) setRenamingOn(null);
  }, [clipById, flat, mode, renamingOn]);

  /**
   * Nothing modal survives leaving Clips mode.
   *
   * All three belong to a clip the user is no longer looking at, and every one of
   * them suspends the mode keymap while it is set (`modalOpen`). A rename left
   * behind by ⌥Space would be a rename whose field is not on screen and whose
   * `renamingOn` is still holding the keyboard hostage — precisely the "stopped
   * responding for no visible reason" failure the effect above exists to prevent,
   * arrived at from the other direction.
   */
  useEffect(() => {
    if (mode === 'clips') return;
    setActionsOn(null);
    setRenamingOn(null);
    setSheet(null);
  }, [mode]);

  /**
   * Leaving Notes closes the editor, which is what saves it.
   *
   * ⌘1 out of a half-written note has to keep the note. Unmounting `NoteEditor`
   * flushes its pending autosave, so this effect *is* the save — which is why it
   * unmounts rather than hiding the editor the way Ask is hidden.
   */
  useEffect(() => {
    if (mode !== 'notes') setOpenNote(null);
  }, [mode]);

  // ── Render ────────────────────────────────────────────────────────────
  const highlightStyles = settings.highlightStyles();
  const showSymbols = settings.bool('appearance.showSpecialSymbols');
  const showAppIcons = settings.bool('appearance.showApplicationIcons');
  const pinLabel = formatAccelerator(pinAccel);
  const renameLabel = formatAccelerator(renameAccel);
  const secretLabel = formatAccelerator(secretAccel);

  /** Flat-index hover callbacks: the pinned section and the list share one sequence. */
  const onPinnedHover = useCallback(
    (index: number, x: number, y: number) => {
      const entry = results.pinned[index];
      if (entry) onRowHover(entry.clip.id, x, y);
    },
    [onRowHover, results.pinned],
  );

  const onListHover = useCallback(
    (index: number, x: number, y: number) => {
      const entry = results.unpinned[index];
      if (entry) onRowHover(entry.clip.id, x, y);
    },
    [onRowHover, results.unpinned],
  );

  const renderRow = useCallback(
    (entry: RankedClip, flatIndex: number) => {
      if (renamingOn === entry.clip.id) {
        return (
          <RenameField
            initial={clipLabel(entry.clip) ?? ''}
            onCommit={(value) => commitRename(entry.clip.id, value)}
            onCancel={endRename}
            onDrop={onRenameDropped}
          />
        );
      }
      return (
        <ClipRow
          clip={entry.clip}
          spans={entry.spans}
          labelSpans={entry.labelSpans}
          styles={highlightStyles}
          showSpecialSymbols={showSymbols}
          showApplicationIcons={showAppIcons}
          numericHint={
            numericEnabled &&
            flatIndex >= NUMERIC_PASTE_FIRST_INDEX &&
            flatIndex < NUMERIC_SHORTCUT_COUNT
              ? flatIndex + 1
              : null
          }
          pinAcceleratorLabel={pinLabel}
          renameAcceleratorLabel={renameLabel}
          stackPosition={marks.badge(entry.clip.id)}
          onTogglePin={() => togglePin(entry.clip)}
          onRename={() => startRename(entry.clip)}
        />
      );
    },
    [
      commitRename,
      endRename,
      highlightStyles,
      marks,
      numericEnabled,
      pinLabel,
      renameLabel,
      renamingOn,
      showAppIcons,
      showSymbols,
      startRename,
      togglePin,
    ],
  );

  /**
   * What the panel is called, for a screen reader announcing the body.
   *
   * The tab's label. A `region` with no name is what this avoids.
   */
  const panelLabel = chip !== null ? CHIP_LABELS[chip] : TAB_LABELS[mode];
  /** The search row is on screen: not in Ask, not behind the note editor, not switched off. */
  const searchShown =
    mode !== 'ask' && !(mode === 'notes' && openNote !== null) && settings.bool('appearance.showSearch');
  /** The tab strip: asked for (`ui.showTabs`), or the only place left to say the scopes exist. */
  const stripShown = tabsShown || !settings.bool('appearance.showSearch');

  /**
   * The clip the preview pane should describe, or `undefined` to collapse it.
   *
   * In Clips that is `previewed` — the hovered row, else the selected one. In All it is the
   * mixed cursor's row **when that row is a clip**: a note's body is already in the editor
   * one ↵ away and an application has nothing a text pane could say, so showing an empty
   * frame for them would be worse than showing nothing.
   */
  const previewPaneClip = useMemo(() => {
    if (mode === 'clips') return previewed?.clip;
    if (mode === 'all') return mixedCurrent?.type === 'clip' ? mixedCurrent.ranked.clip : undefined;
    return undefined;
  }, [mixedCurrent, mode, previewed]);

  // `aria-setsize` for the pinned section and the history together: the history's
  // census while the list pages in, unknown (-1) for a search that filled its page.
  const historySetSize = listSetSize(flat.length, historyCount, query.trim() !== '', truncated);

  // The store's size, not a sum over the clips this panel holds: that was a page's
  // flavours, about a fourteenth of what the byte budget counts for text and only
  // the newest page once the history outgrew one. Nothing is drawn for an empty
  // history, whose schema alone is a few hundred KB.
  const totalBytes = historyCount > 0 ? (historyBytes ?? 0) : 0;

  // What ↵, → and ⌥⌫ do on a board or a snippet row, for the footer (`boards/hints.ts`,
  // `snippets/hints.ts`): read from the row's own keys, so no hint names one it does not have.
  const rowKeys =
    mixedCurrent?.type === 'board'
      ? boardRowHints(mixedCurrent, boards.listed)
      : mixedCurrent?.type === 'snippet'
        ? snippetRowHints(mixedCurrent)
        : mixedCurrent?.type === 'settingsPane'
          ? paneRowHints(mixedCurrent)
          : null;

  return (
    <div
      className="dibs-root dibs-hub-root"
      data-mode={mode}
      data-chip={chip ?? undefined}
      // Two sets of custom properties, both preferences a stylesheet cannot see: the
      // match highlight colour, and the text scale that the row height follows.
      style={{
        ...highlightColorStyle(settings.str('appearance.highlightColor')),
        ...textSizeStyle(settings.int('appearance.textSize')),
      }}
    >
      {/* First, above everything, and the ordering is a judgement about cost.
          Paste-back being off degrades every use of the app; a taken chord degrades one route
          in; a history that could not be read is *data the user thought they had*, and the
          damaged file is only recoverable while they know it exists. */}
      <DatabaseRecoveryBanner
        recovery={dbRecovery.recovery}
        damage={dbRecovery.damage}
        onCopyPath={(path) => {
          copyText(path)
            .then(() => notify('Path copied.'))
            .catch(failed('Could not copy that path'));
        }}
      />

      <DegradedBanner state={pasteBack} />

      {/* A chord another application took first.
          Below the Accessibility banner, because paste-back being off degrades every
          use of the app while a taken chord degrades one route into it — and two
          banners at once should be ordered by how much they cost. */}
      <HotkeyConflictBanner
        conflicts={hotkeyConflicts.conflicts}
        onFix={() => setSettingsPane('Hotkeys')}
      />

      {/* Which build answered. Below the chord, because it is about a launch the user
          already made rather than one route in that is still broken. */}
      <InstanceNoticeBanner
        notice={instanceNotice.notice}
        onDismiss={instanceNotice.dismiss}
        onSwitch={() => {
          instanceNotice.switchAnyway().catch(failed('Could not switch to that build'));
        }}
        onRevealLog={() => {
          revealLog().catch(failed('Could not reveal the log'));
        }}
      />

      {/* The byte budget removed clips the user never asked to remove. Below the chord
          and build banners: the clips are already gone, so what is left to do is a
          setting — and while the history is still over, more will go until it is fixed. */}
      <StorageTrimBanner onOpenStorage={() => setSettingsPane('Storage')} />
      {/* A sync problem and its remedy, and the merge's notes — an ⌥-letter that moved, history
          erased on another Mac (`SyncNotesBanner`). */}
      <SyncNotesBanner onOpenSync={() => setSettingsPane('Sync')} />

      {/* A copy refused for its size. Last of the banners: it is one event that has already
          happened, where the ones above are states that keep costing until fixed. */}
      <CaptureRefusalBanner
        refusal={captureRefusal.refusal}
        onFix={() => setSettingsPane(LIMITS_SECTION)}
        onDismiss={captureRefusal.dismiss}
      />

      {/* An update on offer, last: it is the one banner that is good news, and it is never
          drawn for a failed automatic check (see `UpdateBanner`). */}
      <UpdateBanner />

      {/* Behind `ui.showTabs` now (design G8): the chip in the field says which scope is
          showing, and the hint line under an empty field names the chords. Drawn regardless
          when there is no field to put a chip in (`appearance.showSearch` off), because then
          this row is again the only thing on screen that says the scopes exist. */}
      {stripShown && <ModeTabs mode={mode} onSelect={selectTab} onAfterSelect={refocusMode} />}

      {settings.bool('appearance.showTitle') && (
        // Moves the window, like every row of chrome here — see the field's row below.
        <div className="dibs-hub-title" data-tauri-drag-region="deep">
          <span className="dibs-hub-wordmark">Dibs</span>
          {/* Parity: "current size display". The footer carries the counts, so
              the title row carries the one number it does not — and only in the
              mode it is about, since the history's size says nothing about an
              application list or a conversation. */}
          {mode === 'clips' && totalBytes > 0 && (
            <span className="dibs-hub-meta">{formatBytes(totalBytes)}</span>
          )}
        </div>
      )}

      {/*
        One search field, shared by Clips and Apps.

        Shared deliberately: typing `sla` and pressing ⌘2 should find Slack. That
        is the integration the user asked for — two fields for one caret would be
        two apps again — and it is what Spotlight's scope bar does with the string
        you have already typed.

        Absent in Ask mode, where `AskSurface` brings its own composer. Two text
        fields, one of them autofocused by another component, is a surface where
        nobody can say where a keystroke went.
      */}
      {/* Also absent while the note editor is up: the editor has two fields of its
          own, and a third one above them that filters a list nobody can see would be
          a place for a keystroke to disappear into. */}
      {/*
        `data-tauri-drag-region="deep"`, on this row and on every row of chrome in the panel —
        the hint line, the footers, the action bar, the strip, the title: a press anywhere in
        it moves the window, except on a control. Tauri's drag script (`drag.js`, Tauri 2.11.5)
        stops its walk at a button, an input, a link, a `role` of button/tab/option/…, anything
        with a `tabindex` and anything editable, so the field keeps its caret, selection and
        input method and the chips still click.

        Deep, not bare. A bare mark moves the window only from a press on the marked element
        itself — none of its children — and these rows are all children: spans, `<kbd>`s, an
        icon. 0.2.0 hid the tab strip, the one row with gaps of its own, and what was left was a
        panel that "stays where it has opened and it can be resized only" (owner, 2026-10-30).
        `dragRegions.test.tsx` runs Tauri's own walk over every screen.

        Never on the list, a preview, an answer or Ask's thread: that is text to select.
      */}
      {searchShown && (
        <div className="dibs-hub-searchrow" data-tauri-drag-region="deep">
          {/* Inline SVG rather than a glyph character: the Unicode magnifiers
              render inconsistently across the fonts a webview may fall back
              to, and `currentColor` keeps this correct in both themes. */}
          <svg className="dibs-hub-glyph" viewBox="0 0 16 16" width="13" height="13" aria-hidden>
            <circle cx="6.75" cy="6.75" r="4.5" fill="none" stroke="currentColor" strokeWidth="1.6" />
            <path d="M10.2 10.2 14 14" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" />
          </svg>
          {/* The scope chip, at the field's left: which kind of thing is being searched. None
              in All — the field with no chip is everything (`ScopeChip`, `prefix.ts`). */}
          {chip !== null && chip !== 'ask' && (
            <ScopeChip
              scope={chip}
              // While a command is being named, the field holds the name (⌘K › Name it…).
              label={
                chip === 'shell' && shell.naming !== null
                  ? 'Name'
                  : chip === 'boards'
                    ? boards.chipLabel
                    : chip === 'settings' && settingsPanes.drilled !== null
                      ? `System Settings › ${settingsPanes.drilled.title}`
                      : undefined
              }
              onClear={() => {
                widenToAll();
                refocusSearch();
              }}
            />
          )}
          {/* Under the `!` chip, the clip or run piped in with `|` (`useShell`). */}
          {mode === 'all' && shell.stdin !== null && <StdinChip stdin={shell.stdin} />}
          <input
            ref={searchRef}
            className="dibs-search"
            placeholder={
              mode === 'all' && shell.naming !== null
                ? 'Type a short name for the command…'
                : mode === 'all' && shell.chip && shell.held !== null
                ? 'A command of several lines is held — ↵ runs it, ⌫ drops it'
                : mode === 'all' && shell.chip
                ? 'Type a command, or search the ones you ran…'
                : mode === 'apps'
                ? 'Open an application…'
                : mode === 'notes'
                  ? 'Search your notes…'
                  : allScope === 'boards'
                    ? boards.open !== null
                      ? `Search ${boards.open.name}…`
                      : 'Find a board, or name a new one…'
                    : allScope === 'snippets'
                      ? 'A snippet’s name — and text to fill it in…'
                      : allScope === 'vault'
                        ? 'Search your Obsidian vault…'
                        : allScope === 'dibs'
                          ? 'Dibs’s commands, or anything…'
                          : allScope === 'settings'
                            ? settingsPanes.drilled !== null
                              ? `Search ${settingsPanes.drilled.title}…`
                              : 'Search System Settings…'
                          : mode === 'all'
                            ? allPlaceholder({ apps: settings.bool('launcher.enabled') })
                            : 'Search…'
            }
            value={fieldText}
            onPaste={(e) => {
              // A paste never makes a chip (`chipFromTyping`) — and under the `!` chip it marks the
              // command as one the user did not type, which earns it a second ↵. Several lines
              // are held by the shell rather than joined into one by the field.
              markPasted(true);
              if (shell.onFieldPaste(e.clipboardData.getData('text/plain'))) e.preventDefault();
            }}
            onDrop={() => markPasted(true)}
            onKeyDown={(e) => {
              // The `!` chip, Backspace on it, `!!` and `|` are the shell's (`useShell`) — the
              // chip only in the unscoped field, like every prefix.
              shell.onFieldKeyDown(e);
              if (e.defaultPrevented) return;
              // ⌫ in an open board's empty field goes back to the boards, before the chip goes.
              if (boards.onFieldKeyDown(e, fieldText === '')) return;
              // ⌫ in an open pane's empty field goes back to the panes, before the chip goes.
              if (settingsPanes.onFieldKeyDown(e, fieldText === '')) return;
              // Backspace in the chip's empty field gives back what made the chip (`chipPrefix`).
              if (e.key !== 'Backspace' || e.metaKey || e.altKey || e.ctrlKey || e.shiftKey) return;
              if (fieldText !== '' || chip === null || isImeKeystroke(e.nativeEvent)) return;
              e.preventDefault();
              restoreChipPrefix();
            }}
            onChange={(e) => {
              const typed = e.target.value;
              const composingNow =
                composingRef.current || (e.nativeEvent as InputEvent).isComposing === true;
              // A prefix typed into the unscoped field becomes its chip: `>` as the first key, or
              // a scope word after `@` and then a space. Never from a paste (`chipFromTyping`).
              if (!composingNow && mode === 'all' && allScope === null) {
                const made = chipFromTyping({ prev: query, next: typed, pasted: pastedRef.current });
                if (made !== null) {
                  deletedSinceTyping.current = false;
                  applyChip(made.scope, made.origin);
                  return;
                }
              }
              if (typed === '') markPasted(false);
              setFieldText(typed);
              // Any input, composing or not, makes typing the newest thing the user did,
              // so ⌘Z is the field's again (`undoDelete`'s routing table) — under `@boards` and
              // `;` as well, whose deletes keep their own ⌘Z (`boards/`, `snippets/`).
              deletedSinceTyping.current = false;
              boards.noteTyping();
              snippets.noteTyping();
              // Two signals for "a composition is open", and each covers the other's
              // failure. `composingRef` is set by `onCompositionStart`; `isComposing`
              // is what the DOM puts on the `input` events a composition fires. A
              // build or a driver where `compositionstart` never arrives still gates
              // on the DOM flag, and a final `input` whose flag has already gone false
              // is still gated by the ref. Neither is redundant: this is the whole
              // criterion, and getting it wrong in either direction is either a list
              // that searches for syllables nobody asked for or a list that never
              // searches at all.
              //
              // **A third failure neither signal covers: a `compositionend` that never
              // arrives.** Both of the pair reduce to the ref being stuck, so neither
              // can clear it. **It is not fixable from inside this handler** — see the
              // ref's declaration. It is cleared on reopen and on blur instead, because
              // nothing an `input` event carries distinguishes "the composition ended
              // and nobody told us" from "the composition is open and the DOM is
              // under-reporting `isComposing`", and an implementation that guesses
              // searches mid-composition, which is the thing this gate exists to stop.
              const composing =
                composingRef.current || (e.nativeEvent as InputEvent).isComposing === true;
              if (!composing) setQuery(typed);
            }}
            onCompositionStart={() => {
              composingRef.current = true;
            }}
            onBlur={() => {
              // A second escape from the latch above, and the cheaper one when it
              // fires at all: a field that is not focused has no composition open.
              // Not the primary fix — this input holds DOM focus for the lifetime of
              // the panel by design, so `blur` may never arrive — which is exactly
              // why the `'ending'` state carries the guarantee and this does not.
              composingRef.current = false;
            }}
            onCompositionEnd={(e) => {
              composingRef.current = false;
              // An input method that types `＞` or `＠ｎｏｔｅｓ　` is the user typing the sigil.
              if (mode === 'all' && allScope === null) {
                const made = chipFromTyping({ prev: query, next: e.currentTarget.value, pasted: pastedRef.current });
                if (made !== null) {
                  applyChip(made.scope, made.origin);
                  return;
                }
              }
              // `currentTarget.value`, not `fieldText`. Two reasons and both are
              // load-bearing. This handler may run before the `input` event that
              // carries the committed text, so `fieldText` can be one update stale;
              // and when the commit does not change the value — which is the normal
              // case, because the field already held the composed text while the
              // candidate window was open — React's value tracker suppresses
              // `onChange` entirely, so there is no later event to rely on. That
              // suppression is exactly why this build used to issue *no* request
              // after a commit: measured as `0` in DIBS-430's feature file before this
              // change, and it is the half of the criterion that is about the user.
              setQuery(e.currentTarget.value);
            }}
            autoFocus
            aria-label={
              mode === 'apps'
                ? 'Search applications'
                : mode === 'notes'
                  ? 'Search notes'
                  : allScope === 'vault'
                    ? 'Search the Obsidian vault'
                    : allScope === 'dibs'
                      ? 'Search Dibs’s commands'
                      : mode === 'all'
                        ? 'Search everything'
                        : 'Search clipboard history'
            }
            spellCheck={false}
            autoComplete="off"
            type="text"
            /*
              The combobox half of "one focus owner".

              The field holds DOM focus from open to close — no list container in
              the panel is ever focused programmatically, and the ⇥ cases in all
              four scope keymaps now cancel the browser's traversal rather than
              letting it move focus out. The consequence is that the list can never
              be focused, so the *only* way to tell a screen reader which row is
              live is to address it from here: `aria-activedescendant`.
              (The DOM call that would break the invariant is deliberately not
              spelled here: `src/ui/tokens.css`'s focus-ownership note is the place
              that names it, and a lint over these files greps for the literal.)

              `aria-autocomplete="list"` because that is what this is — typing
              filters a list and never writes into the field — and the ARIA pattern
              requires the field to say which flavour it is.

              Each relationship is conditional on there being something real to
              name; see `combobox` above for which can be missing and why an absent
              attribute beats a dangling IDREF.
            */
            role={combobox === null ? undefined : 'combobox'}
            aria-autocomplete={combobox === null ? undefined : 'list'}
            aria-expanded={combobox === null ? undefined : combobox.expanded}
            aria-controls={combobox?.listId}
            aria-activedescendant={combobox?.activeOptionId}
          />
          {mode === 'all' && shell.active && shell.cwd !== null && <CwdChip cwd={shell.cwd} />}
          {/* The chip is about how *clips* are matched. Applications are ranked in
              Rust, where fuzzy is not a preference, so offering the control here
              would be offering one that does nothing. */}
          {mode === 'clips' && (
            <button
              type="button"
              className="dibs-hub-chip"
              onClick={cycleSearchMode}
              data-invalid={patternError !== null}
              title={`Search mode: ${searchMode}. Click to change (also in Settings).`}
              aria-label={`Search mode: ${searchMode}`}
            >
              {searchMode}
            </button>
          )}
        </div>
      )}
      {/* Move to… browsing, or a file attached to the next question (`files/`). */}
      {searchShown && <DestinationChip files={files} />}
      {/* One line under an empty field: the scopes' chords and the sheet — the strip's whole
          job, in the space of a hint (design G8). Gone with the first character typed. */}
      {searchShown && fieldText === '' && (
        <div className="dibs-hub-hintline" data-tauri-drag-region="deep">
          {HINT_LINE}
        </div>
      )}
      {/* Ask's card with Ask AI off has no field, so its chip goes on a row of its own. */}
      {!stripShown && mode === 'ask' && settingsLoaded && !aiEnabled && (
        <div className="dibs-hub-searchrow dibs-hub-chiprow" data-tauri-drag-region="deep">
          <ScopeChip scope="ask" onClear={widenToAll} />
        </div>
      )}

      {/* One panel whose contents change, named after the mode showing in it — a `tabpanel`
          while the tab strip above it is drawn, and a named region when the chip says it. */}
      <div
        className="dibs-hub-body"
        id={MODE_PANEL_ID}
        role={stripShown ? 'tabpanel' : 'region'}
        aria-label={panelLabel}
      >
        {mode === 'all' && shell.active && (
          // Its own boundary: a run that will not draw must not take the window with it.
          <ErrorBoundary name="the shell" fallback={({ error: crash }) => <Crashed what="The shell" error={crash} />}>
            <ShellView
              shell={shell}
              rowHeight={ROW_HEIGHT}
              timeoutSecs={settings.int('shell.timeoutSecs')}
              onTurnOn={turnShellOn}
              onOpenSettings={() => setSettingsPane('Shell')}
            />
          </ErrorBoundary>
        )}

        {mode === 'all' && !shell.active && (
          <div
            className="dibs-hub-main"
            data-card={field.card !== null || shortcutRun.card !== null || agenda.card !== null || undefined}
            data-only-ask={(mixedRows.length > 0 && mixedRows.every(answersNothing)) || undefined}
            data-help={helpUp || undefined}
          >
            {liveConfirm !== null && (
              <LiveAnswersConfirm
                disclosure={liveConfirm}
                onTurnOn={confirmLive}
                onDismiss={() => setLiveConfirm(null)}
              />
            )}
            {field.card !== null && (
              // Its own boundary: an answer that will not draw must not take the list with it.
              <ErrorBoundary
                name="the answer"
                resetKey={field.card.seq}
                fallback={({ error: crash }) => (
                  <Crashed what="The answer" error={crash} onClose={field.dismiss} />
                )}
              >
                <FieldAnswerCard
                  card={field.card}
                  answer={field.answer}
                  bodyRef={field.bodyRef}
                  links={field.links}
                  onDecide={field.decide}
                  linkConfirm={field.linkConfirm}
                  onRemoveChip={(key) => {
                    field.removeChip(key);
                    refocusSearch();
                  }}
                  onOpenDoor={field.openDoor}
                  onAcceptOffer={field.acceptOffer}
                  field={fieldKeys(fieldText, mixedCurrent, aiEnabled)}
                />
              </ErrorBoundary>
            )}
            {field.card === null && shortcutRun.card !== null && <ShortcutCard card={shortcutRun.card} />}
            {field.card === null && agenda.card !== null && <AgendaCard card={agenda.card} now={Date.now()} />}
            {mixedRows.length > 0 && (
              <UnifiedList
                sections={sections}
                // A card chosen with ↑ holds ↵, so no row is drawn as chosen beside it (`useShortcutRun.select`).
                selectedIndex={shortcutRun.card?.selected === true ? -1 : mixedSelected}
                rowHeight={ROW_HEIGHT}
                onSelect={placeMixedCursor}
                onActivate={(index) => activateRow(mixedRows[index])}
                headerExtra={(section) => (section.id === 'vault' ? <VaultConflictsBadge status={vault.status} /> : null)}
                onHover={(row, x, y) => {
                  // Only a clip has a preview, and the pane is about clips. Hovering a note
                  // or an application deliberately clears it rather than leaving the last
                  // clip's preview up beside an unrelated row.
                  if (row.type === 'clip') onRowHover(row.id, x, y);
                  else clearHover();
                }}
                onHoverEnd={clearHover}
                // `-1` as the flat index: the numeric-paste hint is counted in the *clip*
                // list, and this row's position in a mixed sequence is not that number.
                // A hint that lies is worse than no hint, so the mixed list shows none.
                renderClip={(_clip, row) =>
                  row.type === 'clip' ? renderRow(row.ranked, -1) : null
                }
              />
            )}
            {/* The Help sheet's second half: each kind of row's own keys, from the chord table
                at the user's own chords (`keymap/rowChords.ts`). */}
            {helpUp && (
              <HelpKeys
                groups={helpKeys({
                  preview: previewAccel,
                  pin: pinAccel,
                  rename: renameAccel,
                  secret: secretAccel,
                  openSource: openSourceAccel,
                  pasteAs: pasteAsAccel,
                  remove: deleteAccel,
                  actions: actionsAccel,
                  addToBoard: settings.str('hotkey.addToBoard'),
                }, { stickies: stickiesEnabled })}
              />
            )}
            {/* And the keys every row answers — ⌘↵, ⌘Z, ⌘6–⌘9, the one-key verbs — from the
                keymap's own matchers (`keymap/everyRow.ts`). */}
            {helpUp && <EveryRowHelpKeys keys={everyRowKeys({ numeric: numericEnabled, translates, shortcuts: shortcutsOn })} />}
            {/* And the keys a level shares — an open board's way back and sideways, `;`'s ⇥ —
                from the hooks' own matchers (`keymap/levelKeys.ts`; final hunt 040 #14). */}
            {helpUp && <LevelHelpKeys />}
            {/* Under a lone Ask row as well: "nothing matches" is still true, and still says
                where else to look. */}
            {/* Nor under the Selection row, which is never a match: All's empty and error states, the
                first-run intro among them, are said with it there (the integration hunt's I4). */}
            {mixedRows.every(answersNothing) && (
              <MixedEmpty
                error={error ?? notes.error ?? launcher.error}
                patternError={patternError}
                loading={loading}
                query={query}
                onRetry={reload}
              />
            )}
          </div>
        )}

        {mode === 'apps' && (
          <div className="dibs-hub-main">
            <AppList
              apps={launcher.apps}
              selectedIndex={appSelected}
              rowHeight={ROW_HEIGHT}
              query={query}
              loading={launcher.loading}
              error={launcher.error}
              // The list is everything now, so the one case where it is not has to say
              // so — `AppList` draws a note rather than stopping silently.
              truncated={launcher.truncated}
              onSelect={setAppSelected}
              onActivate={launch}
              onWiden={widenToAll}
            />
          </div>
        )}

        {mode === 'notes' && (
          <div className="dibs-hub-main">
            {openNote === null && vault.hits.length > 0 ? (
              // With vault notes to show, one list of two groups (`vaultRows.ts`).
              <UnifiedList
                sections={notesModeSections(notes.notes, vault.hits)}
                selectedIndex={noteSelected}
                rowHeight={ROW_HEIGHT}
                onSelect={setNoteSelected}
                onActivate={openNotesRow}
                renderClip={() => null}
                headerExtra={(section) => (section.id === 'vault' ? <VaultConflictsBadge status={vault.status} /> : null)}
                label="Notes"
              />
            ) : openNote === null ? (
              <NoteList
                notes={notes.notes}
                selectedIndex={noteSelected}
                rowHeight={ROW_HEIGHT}
                query={query}
                loading={notes.loading}
                error={notes.error}
                onSelect={setNoteSelected}
                onActivate={openNoteAt}
                onTogglePin={(note) => setNotePin(note.id, !note.pinned)}
                onCreate={newNote}
                onWiden={widenToAll}
              />
            ) : (
              // Keyed by id, so opening a different note replaces the editor rather
              // than reusing it — the draft refs inside are per note, and a reused
              // instance would carry one note's unsaved text into another.
              <NoteEditor
                key={openNote.id}
                note={openNote}
                bodyRef={noteRef}
                flushRef={noteFlushRef}
                onSave={notes.save}
                onClose={closeNote}
                onDelete={deleteNoteById}
                onTogglePin={setNotePin}
                onError={(message) => notify(message, 'error')}
                // The editor closed holding words it could not write (a refused save left
                // unresolved): said, with the words one click from the clipboard (re-check #4).
                onLeftUnsaved={(lost) =>
                  notify(lost.reason, 'error', undefined, {
                    label: 'Copy what I typed',
                    onActivate: () => {
                      copyText(lost.title.trim() === '' ? lost.body : `${lost.title}\n${lost.body}`).catch(failed('Could not copy it'));
                    },
                  })
                }
                onMakeSticky={
                  offeredMakeSticky === undefined
                    ? undefined
                    : () => offeredMakeSticky(openNote.id, noteTitle({ title: openNote.title, preview: openNote.body }))
                }
              />
            )}
          </div>
        )}

        {/*
          `AskSurface`, rendered and never modified.

          **Mounted once and then hidden, not unmounted.** It holds the
          conversation and, while a turn is streaming, an in-flight response;
          remounting on every ⌘1 would drop an answer mid-stream, and hoisting its
          state out is not available — that state lives in `useAsk` and in the
          component itself, both of which belong to another stream. Hidden with
          `hidden` rather than by unmounting, so the DOM and the React state both
          survive the trip.

          Staying mounted does not mean staying in charge of the keyboard: Ask's
          `document` keymap is subscribed only while it is frontmost — the tab on
          screen with nothing modal over it (`active`).

          Not stretched across the full 860px either — see `.dibs-hub-askpane`.
        */}
        {askLive && (
          <div
            className="dibs-hub-askpane"
            ref={askRef}
            hidden={mode !== 'ask'}
            // Hidden from assistive technology as well, or a screen reader would
            // read out a composer and a thread that are not on screen.
            aria-hidden={mode !== 'ask'}
          >
            {/* Its own boundary: a conversation that will not draw must not take the clip
                list with it. The tab says so and offers to mount Ask afresh. */}
            <ErrorBoundary
              name="Ask"
              fallback={({ error, reset }) => <Crashed what="Ask" error={error} onRetry={reset} />}
            >
              <AskSurface
                seededContext={askContext}
                resumeId={askResumeId}
                initialInput={askQuestion}
                takeThread={askTake}
                visible={mode === 'ask'}
                shows={shows}
                // This opening's capture, read once by the hub (`useSelection`): Ask reads none.
                selection={selection}
                active={mode === 'ask' && !modalOpen}
                onOpenCitation={openCitation}
                // The Ask chip, at the composer's left like every chip at the field's — and ⎋
                // in the empty composer drops it, as it does in every other scope (G8).
                leading={stripShown ? undefined : <ScopeChip scope="ask" onClear={widenToAll} />}
                onEscapeEmpty={widenToAll}
              />
            </ErrorBoundary>
          </div>
        )}

        {/* The Ask tab while Ask AI is off. Not a hidden pane like `AskSurface` — it holds no
            state worth keeping across a trip to another tab — so it is simply not rendered
            elsewhere. Turning the switch on is the same write Settings → Ask makes; the
            question it is holding becomes `AskSurface`'s `initialInput` on the mount that
            follows. */}
        {/* Not before `get_settings` has answered: the fallback reads "off" for every install,
            and a window opened straight into Ask would flash this card at someone who has Ask
            AI on. */}
        {mode === 'ask' && settingsLoaded && !aiEnabled && (
          <div className="dibs-hub-askpane-off" ref={askOffRef}>
            <AskOff
              question={askQuestion?.value ?? null}
              onTurnOn={() => setSetting('ai.enabled', true)}
            />
          </div>
        )}

        <div className="dibs-hub-main" hidden={mode !== 'clips'}>
          <PinnedSection
            clips={results.pinned.map((entry) => entry.clip)}
            selectedIndex={pinsCollapsed || selected >= pinCount ? -1 : selected}
            collapsed={pinsCollapsed}
            onToggleCollapsed={() => setPinsCollapsed((collapsed) => !collapsed)}
            rowHeight={ROW_HEIGHT}
            maxRows={settings.int('appearance.pinnedSectionMaxRows')}
            setSize={historySetSize}
            renderRow={(_clip, i) => {
              const entry = results.pinned[i];
              return entry ? renderRow(entry, i) : null;
            }}
            onSelect={(i) => placeClipsCursor(i)}
            onActivate={(i) => activate(i)}
            onHover={onPinnedHover}
            onHoverEnd={clearHover}
          />

          {flat.length === 0 ? (
            <EmptyState
              error={error}
              patternError={patternError}
              loading={loading}
              query={query}
              onRetry={reload}
              onWiden={widenToAll}
            />
          ) : (
            <VirtualList
              count={results.unpinned.length}
              rowHeight={ROW_HEIGHT}
              selectedIndex={selected - pinCount}
              getKey={(i) => results.unpinned[i]?.clip.id ?? String(i)}
              renderRow={(i) => {
                const entry = results.unpinned[i];
                return entry ? renderRow(entry, i + pinCount) : null;
              }}
              onSelect={(i) => placeClipsCursor(i + pinCount)}
              onActivate={(i) => activate(i + pinCount)}
              onHover={onListHover}
              onHoverEnd={clearHover}
              ariaLabel="Clipboard history"
              posinsetOffset={pinCount}
              setSize={historySetSize}
              onReachEnd={loadMore}
              // What the search field's `aria-controls` names, and the stem of every
              // option id its `aria-activedescendant` can point at. One constant, two
              // readers, so the relationship cannot drift into a dangling IDREF.
              id={CLIP_LIST_ID}
            />
          )}
        </div>

        {/*
          The preview pane, in **All** as well as in Clips.

          Leaving it out of the mixed list was a regression, not a simplification: "the
          default view that shows the clips (All), doesn't have the preview pane on the
          right". The pane is how you tell two similar clips apart without pasting either,
          and All is now the view people live in — so removing it there removed it in
          practice.

          It shows the *previewed* clip in Clips and the mixed cursor's clip in All, and
          only for a clip: a note and an application have nothing a text preview would
          say, so the pane collapses rather than showing an empty frame.
        */}
        {previewOpen && previewPaneClip && !(mode === 'all' && shell.active) && (
          // Reset by clip, so the next clip previewed is tried afresh rather than inheriting the
          // last one's failure — a reset, not a `key`, which would remount the pane on every
          // move. The list beside it never depends on the pane.
          <ErrorBoundary
            resetKey={previewPaneClip.id}
            name="the preview"
            fallback={({ error }) => (
              <aside className="dibs-hub-preview" aria-label="Preview">
                <Crashed what="This preview" error={error} />
              </aside>
            )}
          >
            <ClipPreview
              clip={previewPaneClip}
              width={settings.int('appearance.previewWidth')}
              fromHover={mode === 'clips' && hovered !== undefined}
              secretAcceleratorLabel={secretLabel}
            />
          </ErrorBoundary>
        )}
      </div>

      {/*
        The counts-and-hints row is per mode; the action bar below it is not.

        Ask has a footer of its own — the model name, and the hints that go with a
        streaming answer — so a second one under it would be two footers saying
        different things about the same window.
      */}
      {/*
        All's counts and hints.

        Missing from the mixed list was a regression: "doesn't have ... the shortcut keys at
        the bottom.. this is a real missing problem." It is more than cosmetic — this row is
        the only thing on screen that says `→` exists, and `→` is now how *every* verb is
        reached. Without it the redesign hides its own central gesture.

        The count is per type (`describeSections`) rather than one total, because "18 items"
        over eight clips, five notes and five applications tells the reader less than the
        list already shows. What kinds matched is the useful fact.

        The hints follow the cursor's row type, so they describe what ↵ will actually do
        rather than a general truth about lists.
      */}
      {mode === 'all' && settings.bool('appearance.showFooter') && (
        <div className="dibs-footer dibs-hub-footer" data-tauri-drag-region="deep">
          <span className="dibs-hub-count">
            {shell.active ? pluralize(shell.rows.filter((r) => r.kind === 'history' || r.kind === 'live').length, 'command') : describeSections(sections)}
          </span>
          {shell.active && <ShellHints row={shell.rows[shell.selected]} />}
          {!shell.active && field.card !== null && (
            <FieldCardHints card={field.card} answer={field.answer} field={fieldKeys(fieldText, mixedCurrent, aiEnabled)} />
          )}
          {/* Only while the card has ↵: running, or moved on from, it leaves ↵ to the list, whose hints these are. */}
          {!shell.active && field.card === null && shortcutRun.card !== null && shortcutRun.holdsKeys && <ShortcutCardHints card={shortcutRun.card} />}
          {/* A detached calendar card (a reminder still being written when the text moved on) keeps
              its hints on itself: ↵ is the list's again, so the list's hints are what the footer says. */}
          {!shell.active && field.card === null && shortcutRun.card === null && agenda.card !== null && !agenda.card.detached && (
            <AgendaCardHints card={agenda.card} now={Date.now()} />
          )}
          <span
            className="dibs-hub-hints"
            hidden={shell.active || field.card !== null || shortcutRun.holdsKeys || (agenda.card !== null && !agenda.card.detached)}
          >
            <DeletedHint count={deletedCount} />
            {/* None on an answer still being fetched: ↵ does nothing there yet (`AnswerRow.tsx`). */}
            {!(mixedCurrent?.type === 'calc' && answerEnterHint(mixedCurrent.calc) === null) && rowKeys?.enter !== null && (
            <span className="dibs-hub-hint">
              <kbd>↵</kbd>{' '}
              {mixedCurrent?.type === 'app'
                ? 'open'
                : mixedCurrent?.type === 'note'
                  ? 'edit'
                  : mixedCurrent?.type === 'chat'
                    ? 'resume'
                    : mixedCurrent?.type === 'calc'
                      ? answerEnterHint(mixedCurrent.calc)
                      : mixedCurrent?.type === 'command'
                        ? 'run'
                        : mixedCurrent?.type === 'ask'
                          ? mixedCurrent.ask.enabled
                            ? 'ask'
                            : 'open Ask'
                          : mixedCurrent?.type === 'file'
                            ? mixedCurrent.file.reveals
                              ? 'show in Finder'
                              : 'open'
                            : mixedCurrent?.type === 'dibs'
                              ? 'run'
                              : mixedCurrent?.type === 'prefixHelp'
                                ? 'type it'
                                : mixedCurrent?.type === 'scope'
                                  ? 'search only these'
                                  : mixedCurrent?.type === 'scopeEmpty'
                                    ? 'search everything'
                                    : mixedCurrent?.type === 'selection'
                                      ? 'attach to a question'
                                      : mixedCurrent?.type === 'shortcut'
                                        ? 'run'
                                        : mixedCurrent?.type === 'agenda'
                                          ? mixedCurrent.agenda.writes
                                            ? 'add reminder'
                                            : 'read'
                                          : (rowKeys?.enter ?? 'paste')}
            </span>
            )}
            {mixedCurrent?.type === 'calc' && canCopyAnswer(mixedCurrent.calc) && (
              <span className="dibs-hub-hint">
                <kbd>{formatAccelerator('CmdOrCtrl+C')}</kbd> copy
              </span>
            )}
            {mixedCurrent?.type === 'file' && (
              <span className="dibs-hub-hint">
                <kbd>{formatAccelerator('CmdOrCtrl+R')}</kbd> reveal
              </span>
            )}
            {/* The one hint that is a whole feature rather than a shortcut: → is how every
                verb is reachable, and nothing else on screen says so.

                Hidden on a note row, because there it is not true yet — "the hotkey is
                shown however" was the complaint about applications, and advertising a
                gesture that does nothing is how that complaint happened. */}
            {mixedCurrent !== undefined &&
              mixedCurrent.type !== 'note' &&
              mixedCurrent.type !== 'calc' &&
              mixedCurrent.type !== 'command' &&
              mixedCurrent.type !== 'ask' &&
              mixedCurrent.type !== 'file' &&
              mixedCurrent.type !== 'dibs' &&
              mixedCurrent.type !== 'prefixHelp' &&
              mixedCurrent.type !== 'scope' &&
              mixedCurrent.type !== 'scopeEmpty' &&
              mixedCurrent.type !== 'selection' &&
              // A shortcut's verbs are on a clip, not on itself; a calendar row has none.
              mixedCurrent.type !== 'shortcut' &&
              mixedCurrent.type !== 'agenda' &&
              // A board's → opens it and a snippet's edits it: their own hints, below.
              mixedCurrent.type !== 'board' &&
              mixedCurrent.type !== 'snippet' &&
              // A pane's → shows its pages, a page has none: their own hints, below.
              mixedCurrent.type !== 'settingsPane' && (
              <span className="dibs-hub-hint">
                <kbd>→</kbd> actions
              </span>
            )}
            {rowKeys !== null && rowKeys.right !== null && (
              <span className="dibs-hub-hint">
                <kbd>→</kbd> {rowKeys.right}
              </span>
            )}
            {rowKeys !== null && rowKeys.remove !== null && (
              <span className="dibs-hub-hint">
                <kbd>{formatAccelerator(deleteAccel)}</kbd> {rowKeys.remove}
              </span>
            )}
            {/* A System Settings page opens its pane with ⌥↵; a pane or page copies its link with ⌘C. */}
            {mixedCurrent?.type === 'settingsPane' && !mixedCurrent.pane.isPane && (
              <span className="dibs-hub-hint">
                <kbd>⌥↵</kbd> open {mixedCurrent.pane.parent}
              </span>
            )}
            {mixedCurrent?.type === 'settingsPane' && mixedCurrent.pane.copyable && (
              <span className="dibs-hub-hint">
                <kbd>⌘C</kbd> copy link
              </span>
            )}
            {/* Ask, named on screen, as ⌘5 — the chord the tab prints. The label follows the
                field: with something typed, the chord takes the question with it, and saying
                so is what makes it worth pressing. Drawn with Ask AI off too, because the tab
                is: the chord opens the card that turns it on, and keeps the question. */}
            {/* `fieldText`, because this hint's own rule is "the label follows the field":
                ⌘5 with nothing typed, ⌘↵ once there is a question to ask here. */}
            {/* On a file row too: with a path in the field ⌘↵ attaches the file, and the hint
                says so (`askOrAttach.cmdEnterHint`). */}
            {/* Under `;` ⌘↵ asks nothing (`snippets/useSnippets.ts`): the field is a snippet's name
                and its answer, so the hint reads it as no question at all. */}
            <FieldAskHint
              fieldText={allScope === 'snippets' ? '' : fieldText}
              tabChord={tabChordLabel('ask')}
              row={mixedCurrent}
              aiEnabled={aiEnabled}
            />
            {/* A file row's other chords: → into a folder (or a file's actions), ⌘K its actions,
                ⌘C its path (⌘R reveals it, hinted above). The rest are on the Help sheet. */}
            {mixedCurrent?.type === 'file' && (
              <>
                <span className="dibs-hub-hint">
                  <kbd>→</kbd> {mixedCurrent.file.isDir && !mixedCurrent.file.reveals ? 'into' : 'actions'}
                </span>
                <span className="dibs-hub-hint">
                  <kbd>⌘C</kbd> copy path
                </span>
              </>
            )}
            {/* The clip verbs, advertised only on a clip row — a hint that names a chord the
                selected row cannot use is worse than no hint. Reported as: "in that 'all'
                view, not all the hotkeys are there, for example the 'name' something or 'pin'
                something." They work now; these say so. */}
            {mixedCurrent?.type === 'clip' && (
              <>
                <span className="dibs-hub-hint">
                  <kbd>{pinLabel}</kbd> pin
                </span>
                <span className="dibs-hub-hint">
                  <kbd>{renameLabel}</kbd> name
                </span>
                {/* "hide" / "show", following the row's own state, because a toggle whose
                    label does not change is a toggle you have to press to find out. */}
                <span className="dibs-hub-hint">
                  <kbd>{secretLabel}</kbd>{' '}
                  {clipSecret(mixedCurrent.ranked.clip) ? 'show' : 'hide'}
                </span>
                <span className="dibs-hub-hint" data-optional>
                  <kbd>{formatAccelerator(previewAccel)}</kbd> preview
                </span>
                <span className="dibs-hub-hint" data-optional>
                  <kbd>{formatAccelerator(deleteAccel)}</kbd> {boards.inBoard ? 'remove from board' : 'delete'}
                </span>
              </>
            )}
            <span className="dibs-hub-hint" data-optional>
              <kbd>⌘2</kbd> clips only
            </span>
          </span>
        </div>
      )}

      {mode === 'apps' && settings.bool('appearance.showFooter') && (
        <div className="dibs-footer dibs-hub-footer" data-tauri-drag-region="deep">
          <span className="dibs-hub-count">{pluralize(launcher.apps.length, 'application')}</span>
          <span className="dibs-hub-hints">
            <span className="dibs-hub-hint">
              <kbd>↵</kbd> open
            </span>
            <span className="dibs-hub-hint">
              <kbd>→</kbd> actions
            </span>
            <span className="dibs-hub-hint" data-optional>
              <kbd>⌘1</kbd> clips
            </span>
          </span>
        </div>
      )}

      {/* The editor draws its own footer — it is about saving, not about counting —
          so this row is the list's only. */}
      {mode === 'notes' && openNote === null && settings.bool('appearance.showFooter') && (
        <div className="dibs-footer dibs-hub-footer" data-tauri-drag-region="deep">
          <span className="dibs-hub-count">{pluralize(notes.notes.length, 'note')}</span>
          <span className="dibs-hub-hints">
            <span className="dibs-hub-hint">
              <kbd>⌘N</kbd> new
            </span>
            <span className="dibs-hub-hint">
              <kbd>↵</kbd> open
            </span>
            <span className="dibs-hub-hint" data-optional>
              <kbd>⌘1</kbd> clips
            </span>
          </span>
        </div>
      )}

      {mode === 'clips' && settings.bool('appearance.showFooter') && (
        <div className="dibs-footer dibs-hub-footer" data-tauri-drag-region="deep">
          <span className="dibs-hub-count">
            {/* "1 item of 2" — how much of the history the search let through, which is
                the one number that tells a user their query is narrow rather than their
                history empty. The rules, now that the panel holds a page rather than the
                history, are `countLabel`'s: no query reads the history's count, a search
                that filled its page reads "200+". */}
            {countLabel(results.matchedCount, historyCount, query.trim() !== '', truncated)}
          </span>
          {/* `data-optional` marks the hints a 450px panel drops. All of them
              used to be hidden below 520px, which is *the shipped width* — so at
              the size the app actually ships, nothing on screen said that
              pinning existed. That is a large part of why the user reported
              being unable to favourite anything. */}
          <span className="dibs-hub-hints">
            <DeletedHint count={deletedCount} />
            <span className="dibs-hub-hint">
              <kbd>↵</kbd> paste
            </span>
            <span className="dibs-hub-hint">
              <kbd>{pinLabel}</kbd> pin
            </span>
            <span className="dibs-hub-hint">
              <kbd>{renameLabel}</kbd> name
            </span>
            <span className="dibs-hub-hint">
              <kbd>{secretLabel}</kbd> {previewed && clipSecret(previewed.clip) ? 'show' : 'hide'}
            </span>
            <span className="dibs-hub-hint" data-optional>
              <kbd>{formatAccelerator(previewAccel)}</kbd> preview
            </span>
            {/* The one hint that is a whole feature rather than a shortcut: →
                is how ~20 verbs become reachable, and nothing else on screen
                says so. */}
            <span className="dibs-hub-hint">
              <kbd>→</kbd> actions
            </span>
          </span>
        </div>
      )}

      {/*
        A second row, below the counts, and **not** gated on
        `appearance.showFooter`.

        Two decisions, both deliberate:

        - *Its own row.* The counts row is already out of pixels at the shipped
          450px width — it drops two of its five hints there, and hiding the whole
          row below 520px is what once made pinning invisible in the app as it
          ships. Putting four buttons in it would take those hints back out.
          The rows also differ in kind: one is status and teaching, the other is
          four commands, one of which is destructive. Maccy separates them too.
        - *Always present.* `appearance.showFooter` turns off the counts and hints
          — a density preference. It must not also be the switch that removes the
          only mouse route to Preferences and to Quit, because "the status item is
          invisible and I cannot reach Settings" is the bug this bar exists to
          close, and a user who cannot find Preferences cannot turn the footer back
          on either.
      */}
      <FooterActions
        containerRef={actionBarRef}
        onPreferences={openPreferences}
        onAbout={() => setSheet('about')}
        onClear={() => setSheet('clear')}
        onQuit={quit}
        onLeave={refocusMode}
        preferencesAcceleratorLabel={PREFERENCES_CHORD_LABEL}
        quitAcceleratorLabel={QUIT_CHORD_LABEL}
      />

      {toast && (
        <Toast
          // The identity signal `Toast` cannot derive for itself.
          //
          // Its timer resets when `message` changes, because `message` is the only
          // identity the props carry — so two consecutive `notify('Pinned.')` calls
          // (pin one clip, then another) looked like a re-render of the first, the
          // effect did not re-run, and the second confirmation lived out whatever was
          // left of the first's 2.5 seconds. At 2.4s in, it flashed.
          //
          // A fresh `key` makes the second one a new component instance, so its timer
          // starts from zero. React's own answer to "new thing or same thing
          // re-rendered", asked by the only party that knows: the caller.
          key={toast.seq}
          message={toast.message}
          variant={toast.variant}
          action={toast.action}
          durationMs={toast.durationMs ?? (toast.action ? UNDO_TOAST_MS : undefined)}
          onDismiss={dismissToast}
        />
      )}

      {/* A file verb's second step: paste as, rename, open with, download first (`files/`). */}
      {files.sheet !== null && <FileSheet sheet={files.sheet} files={files} notify={notify} close={close} />}

      {/* Last, so it paints over the list, the preview and the footer. Its own
          `position: absolute; inset: 0` is anchored by `.dibs-hub-root`. */}
      {actionsTarget && (
        // The overlay holds the keyboard while it is up (the mode keymap stands down), so its
        // fallback must too: drawn where the overlay was, and closed by ⎋ or its button.
        <ErrorBoundary
          name="the actions panel"
          fallback={({ error }) => (
            <div className="dibs-actions-root" data-variant="overlay">
              <Crashed what="The actions" error={error} onClose={closeActions} escapeCloses />
            </div>
          )}
        >
          <ActionsPanel
            variant="overlay"
            target={actionsTarget}
            openStructure={actionsOn?.type === 'clip' && actionsOn.structure === true}
            onClose={closeActions}
            onReveal={reveal}
            // A verb that sent the user to Finder or launched an application has finished
            // with the window. Same rule `launch()` already applies from the list.
            onHide={close}
          />
        </ErrorBoundary>
      )}

      {/*
        An image at full size, over everything including the ⌘K overlay that opened it.

        Resolved by id against the current list, so a clip that is deleted or evicted from
        under the viewer closes it rather than leaving a picture of something that is gone.
      */}
      {imageClip && (
        <ErrorBoundary
          resetKey={imageClip.id}
          name="the image viewer"
          fallback={({ error }) => (
            <div className="dibs-hub-imageviewer">
              <Crashed what="This image" error={error} onClose={closeImage} escapeCloses />
            </div>
          )}
        >
          <ImageViewer clip={imageClip} onClose={closeImage} />
        </ErrorBoundary>
      )}

      {/* Later still, so a sheet is above the ⌘K overlay as well as the list.
          They cannot both be open — the keymap that reaches the overlay is
          unsubscribed while a sheet is up — but paint order should not be the
          thing standing between a modal and the panel it is modal over. */}
      {sheet === 'about' && <AboutPanel onDismiss={closeSheet} />}
      {vaultSheet !== null && (
        <VaultSheet
          view={vaultSheet.view}
          clipId={vaultSheet.clipId}
          clipText={clipById(vaultSheet.clipId)?.previewText ?? ''}
          vaultRoot={vaultSheet.root}
          onDone={vaultWritten}
          onError={(message) => {
            setVaultSheet(null);
            notify(message, 'error');
          }}
          onDismiss={() => setVaultSheet(null)}
        />
      )}
      {/* "Add to board…", naming a board, the snippet editor and a snippet's questions. */}
      {boards.sheet}
      {snippets.sheet}
      {sheet !== null && typeof sheet === 'object' && sheet.kind === 'hidden-delete' && (
        <HiddenClipDeleteConfirm
          onCancel={closeSheet}
          onConfirm={() => {
            const pending = sheet;
            setSheet(null);
            return deleteClipNow(pending.clip, true).then((held) => pending.afterDelete?.(held));
          }}
        />
      )}
      {sheet === 'clear' && (
        <ClearConfirm
          onConfirm={clearNow}
          onErase={eraseNow}
          onCancel={closeSheet}
          keepDays={settings.int('clipboard.keepDeletedForDays')}
        />
      )}

      {/*
        Settings, Permissions and the Tour — in this window, over everything.

        Last in the tree and `position: absolute; inset: 0` in CSS, so it covers the
        modes, the footer and the ⌘K overlay. Unmounted rather than hidden when closed:
        it holds no in-flight work (unlike Ask), and `PermissionsPane` polls while it is
        mounted — a hidden pane quietly asking macOS for the accessibility state twice a
        second forever is a cost with no reader.
      */}
      {settingsPane !== null && (
        <div className="dibs-hub-settingspane">
          {/* ⎋ already closes the pane (`onHubKeyDown`), so its fallback needs only the buttons.
              A Tour that fails to draw sends no `tour_shown`, and so it is offered again. */}
          <ErrorBoundary
            name="Settings"
            fallback={({ error, reset }) => (
              <Crashed what="Settings" error={error} onRetry={reset} onClose={closeSettings} />
            )}
          >
            <SettingsSurface
              initialPane={settingsPane}
              onClose={closeSettings}
              onTourShown={launchTourWaiting ? ackLaunchTour : undefined}
            />
          </ErrorBoundary>
        </div>
      )}
    </div>
  );
}

/** A row that is no answer to the query: the Ask row, always last, and the Selection row, always first. */
function answersNothing(row: Row): boolean {
  return row.type === 'ask' || row.type === 'selection';
}

interface EmptyStateProps {
  error: string | null;
  patternError: string | null;
  loading: boolean;
  query: string;
  onRetry: () => void;
  /** Clips is a scope: an empty match offers to search everything (`ScopeEmptyLine`). */
  onWiden?: () => void;
}

/**
 * Every reason the list can be empty, told apart. "No matches" and "the backend
 * is unreachable" look identical otherwise, and only one of them is the user's
 * fault.
 */
function EmptyState({ error, patternError, loading, query, onRetry, onWiden }: EmptyStateProps) {
  if (error !== null) {
    return (
      <div className="dibs-empty">
        <p className="dibs-hub-error">Could not read the clipboard history.</p>
        <p className="dibs-hub-meta">{error}</p>
        <button type="button" className="dibs-hub-retry" onClick={onRetry}>
          Try again
        </button>
      </div>
    );
  }

  if (patternError !== null) {
    return (
      <div className="dibs-empty">
        <p>Incomplete regular expression</p>
        <p className="dibs-hub-meta">{patternError}</p>
      </div>
    );
  }

  if (loading) {
    return (
      <div className="dibs-empty">
        <p>Loading…</p>
      </div>
    );
  }

  if (query.trim() !== '') {
    return (
      <div className="dibs-empty">
        {onWiden ? <ScopeEmptyLine scope="clips" query={query} onWiden={onWiden} /> : <p>No matches for “{query}”</p>}
        <p className="dibs-hub-meta">
          <kbd>⌫</kbd> to widen the search, or change the search mode.
        </p>
      </div>
    );
  }

  return (
    <div className="dibs-empty">
      <p>Nothing copied yet</p>
      <p className="dibs-hub-meta">Copy something and it appears here.</p>
    </div>
  );
}

/**
 * Every reason the *mixed* list can be empty, told apart.
 *
 * Its own component rather than reusing `EmptyState`, because the reasons differ. That one is
 * about clips and says "Copy something and it appears here"; this one is the whole surface, so
 * the first-run case has to say what the window is *for* — and the no-match case has to
 * mention that scoping exists, since a mixed search is capped and someone whose note did not
 * surface needs to know ⌘4 shows all of them.
 */
function MixedEmpty({ error, patternError, loading, query, onRetry }: EmptyStateProps) {
  if (error !== null) {
    return (
      <div className="dibs-empty">
        <p className="dibs-hub-error">Could not read your things.</p>
        <p className="dibs-hub-meta">{error}</p>
        <button type="button" className="dibs-hub-retry" onClick={onRetry}>
          Try again
        </button>
      </div>
    );
  }

  if (patternError !== null) {
    return (
      <div className="dibs-empty">
        <p>Incomplete regular expression</p>
        <p className="dibs-hub-meta">{patternError}</p>
      </div>
    );
  }

  if (loading) {
    return (
      <div className="dibs-empty">
        <p>Loading…</p>
      </div>
    );
  }

  if (query.trim() !== '') {
    return (
      <div className="dibs-empty">
        <p>Nothing matches “{query}”</p>
        <p className="dibs-hub-meta">
          Clips, notes, applications and conversations were all searched. <kbd>⌫</kbd> to
          widen it, or narrow to one kind with <kbd>⌘2</kbd> <kbd>⌘3</kbd> <kbd>⌘4</kbd>.
        </p>
      </div>
    );
  }

  // First run, and the one place the window gets to say what it is. Deliberately a sentence
  // about *things and doings* rather than a feature list: that is the model the whole surface
  // rests on, and it is what a new user was missing when four tabs told them nothing.
  return (
    <div className="dibs-empty">
      <p>Dibs keeps what you copy</p>
      <p className="dibs-hub-meta">
        Copy something and it appears here. Then <kbd>→</kbd> on anything to see what you can
        do with it — or start typing to find an application or a note.
      </p>
    </div>
  );
}
