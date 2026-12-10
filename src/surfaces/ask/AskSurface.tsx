import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import type { ToastVariant } from '@dibs/api';
import { onDibsEvent } from '../../ipc/events';
import { Toast } from '../../ui';
import { isImeKeystroke } from '../clipboard/accelerator';
import { loadPasswordManagers } from '../clipboard/passwordManagers';
import { settingsView } from '../clipboard/settings';
import { AttachmentChips } from './AttachmentChips';
import { ContextChip } from './ContextChip';
import { MentionPicker, type PickerKind } from './MentionPicker';
import { EmptyState } from './EmptyState';
import { HistoryPanel } from './HistoryPanel';
import { KeyPrompt } from './KeyPrompt';
import { LinkConfirm } from './LinkConfirm';
import { LookupOffer } from './LookupOffer';
import { wouldLookUp } from './lookups';
import { ModelPicker } from './ModelPicker';
import { AnswerLinks, type AnswerLinkHandlers } from './Markdown';
import { Thread } from './Thread';
import {
  ASK_SETTINGS,
  CONTEXT_CHAR_LIMIT_FALLBACK,
  boolSetting,
  intSetting,
  stringSetting,
} from './askSettings';
import {
  askAttachment,
  askSelection,
  copyToClipboard,
  deleteConversation,
  errorMessage,
  getClip,
  getConversation,
  getNote,
  hideAsk,
  listConversations,
  listSavedPrompts,
  pushClip,
  readSettings,
  tolerant,
  writeSetting,
} from './askIpc';
import {
  catalogueIsStale,
  loadProviderCatalogue,
  reloadAfterProvidersChanged,
  reloadForSetting,
  setKeyAndReload,
} from './providerCatalogue';
import { contextToSend } from './context';
import {
  chipKey,
  fitAttachments,
  mentionAt,
  MENTIONS,
  RECENT_COUNT,
  removeMention,
  type Attachment,
  type MentionKind,
} from './attachments';
import type { Citation } from './citations';
import { CLIP_LINK } from './links';
import {
  catalogueWaitsFor,
  findModel,
  remedyIsKey,
  resolveChoice,
  resumedRoute,
  sendGate,
  setupNeed,
  staysOnTheMac,
  type ResumedThread,
} from './models';
import { argumentAfterKeyword, expandPrompt, matchSavedPrompts, type PromptMatch } from './savedPrompts';
import { useAsk, type ThreadHandoff } from './useAsk';
import type { AiProviderInfo, AskSelection, ConversationSummary, ModelChoice, SavedPrompt, SelectionCapture } from './types';
import './ask.css';

/** How many conversations the empty state and ⌘Y's first paint hold. */
const RECENTS_LIMIT = 8;
/** Composer growth ceiling. Past this it scrolls, so the thread keeps its room. */
const COMPOSER_MAX_PX = 148;
/** Suggestions are a hint, not a menu. */
const MAX_SUGGESTIONS = 3;
/** How long a toast that offers a button stays: long enough to reach it, as the hub's Undo. */
const ACTION_TOAST_MS = 6000;

type Overlay = 'models' | 'history' | PickerKind | null;

/** Everything a send needs, held while the user pastes a key (spec §10). */
interface PreparedTurn {
  prompt: string;
  target: ModelChoice;
  context: string | null;
  contextSource: string | null;
  contextTruncated: boolean;
  /** True when the chip should be detached once this actually goes out. */
  detachAfter: boolean;
  /** The @-chips, as they will be sent. */
  attachments: Attachment[];
  /** The clip `context` is — a seeded one (`seededContext.clipId`) — to read again at send. */
  contextClipId: string | null;
  /**
   * A saved prompt quoted the attached text in `prompt` itself (`{{selection}}`), so `context` is
   * null and the clip is still the question's: read again at send, and cited.
   */
  inlinesContext: boolean;
  /**
   * Set in a resumed conversation that this question would take somewhere the user has not
   * agreed to (`resumedRoute`): the sentence the card asks with. Nothing is sent until ↵ says yes.
   */
  hold: string | null;
  /** With `hold`: the yes makes `target` the conversation's provider from here on. */
  adoptTarget: boolean;
}

/**
 * Each clip the chips hold, read again from Rust at send: a clip hidden since its chip was made is
 * refused there (`ask_attachment`), and its item is left out — the chip too, when it held nothing
 * else. The text sent is what was attached and fitted; only the refusal is new.
 */
async function readClipsAgain(attachments: Attachment[]): Promise<{ kept: Attachment[]; leftOut: string[] }> {
  const leftOut: string[] = [];
  const kept: Attachment[] = [];
  for (const attachment of attachments) {
    const items = [];
    for (const item of attachment.items) {
      const id = item.cite.startsWith(CLIP_LINK) ? item.cite.slice(CLIP_LINK.length) : null;
      const refused = id === null ? false : await askAttachment('clip', { id }).then(() => false, () => true);
      if (refused) leftOut.push(item.label);
      else items.push(item);
    }
    if (items.length > 0) kept.push(items.length === attachment.items.length ? attachment : { ...attachment, items });
  }
  return { kept, leftOut };
}

/** Which provider the inline key prompt is for, and what it owes the user. */
interface KeyPromptState {
  providerId: string;
  providerName: string;
  /** The question that is waiting on the key, if the prompt interrupted one. */
  pending: PreparedTurn | null;
  /**
   * Opened by ↵ with nothing yet to send to — a first run — so the question the composer holds is
   * the one the user asked, and goes once the key is saved. Opened from ⌘M, the empty state or an
   * error, the composer holds a draft nobody sent, and saving a key sends nothing (the bug hunt's
   * #11).
   */
  fromSend: boolean;
  /** A key is stored already, and this one replaces it. */
  replacing: boolean;
  /**
   * Which opening of the prompt this is. The prompt's `key`, so every opening is a fresh field:
   * one instance across openings kept its typed value, and text typed for Gemini sat in
   * Anthropic's field and was saved as Anthropic's key.
   */
  opening: number;
}

/**
 * The Ask surface — ⌥Space anywhere on the machine, then type straight to your
 * own AI (spec §8).
 *
 * ## Shape
 *
 * Composer at the top, answer below it. Not the other way round, and not a
 * bottom-anchored chat box: the field is where the caret already is when the
 * panel appears, and keeping it above the answer means growing text pushes
 * nothing. That is the "no layout jump as tokens arrive" requirement satisfied by
 * construction rather than by fighting scroll anchoring.
 *
 * ## The 300ms budget (spec §8.1)
 *
 * First paint depends on nothing asynchronous. The composer renders focused, and
 * models, saved prompts, recent conversations and the selected-text capture all
 * arrive afterwards and fill in. Anything that blocked the caret on an IPC round
 * trip would spend the entire budget before the user's first keystroke.
 */
/**
 * Something the host asks Ask for — a question to put in the composer, a conversation to reopen
 * — numbered, so that asking for the same value twice is two requests.
 *
 * Ask stays mounted across visits, so these arrive as prop changes, and its effects run when one
 * changes. They used to be bare strings, never reset after use: asking "hi" a second time was
 * the same value, the effect did not run, and the question was lost; reopening a conversation
 * after ⌘N had started a fresh one was the same id, and Ask went on showing the fresh one.
 */
export interface AskRequest {
  readonly value: string;
  /** Distinct per request: the identity the effects run on. */
  readonly seq: number;
}

export interface AskSurfaceProps {
  /**
   * Text the host has already decided the question is about, replacing the live
   * selection capture.
   *
   * This is what makes **"Ask AI about this"** actually ask about the thing. The verb ran on
   * a clip, so the noun is settled before Ask is on screen — and `ask_selection` would
   * answer with whatever happens to be selected in the frontmost application, which is not
   * it. Reported as: "that action doesn't seem to actually send the info to that action".
   *
   * `source` is what the context chip is labelled with, so the user can see *what* is
   * attached rather than having to trust that something is.
   */
  readonly seededContext?: {
    readonly text: string;
    readonly source: string;
    /** The text is less than the thing it came from — a clip's capped preview. */
    readonly truncated?: boolean;
    /**
     * The clip it is, read again at ↵ (`ask_attachment`): hidden since it was handed over, it is
     * left out of the question and said to be — as the @-chips are (`readClipsAgain`).
     */
    readonly clipId?: string | null;
  } | null;
  /**
   * A saved conversation to reopen, replacing whatever thread is on screen.
   *
   * This is the other half of "how do i ever get back to that specific Ask AI?". The
   * archive at ⌘Y could always resume one, but only from inside Ask — so the host now
   * offers conversations as rows in the main list and hands the chosen id here.
   *
   * An **id**, so the fetch, its failure toast and the composer focus stay in the one
   * place that already knows how to resume: `resumeConversation`.
   */
  readonly resumeId?: AskRequest | null;
  /**
   * A question the host has already collected, dropped into the composer.
   *
   * This is what makes the in-window Ask chord worth pressing: you type the question in the
   * main search field and ⌘⇧A brings it here rather than making you retype it.
   *
   * Distinct from `seededContext`, and the distinction is the design: context is the *thing
   * the question is about* (a clip, from `ai.ask`), this is the question. Seeding a typed
   * sentence as context would attach the user's words to themselves.
   *
   * Not sent automatically. The composer is where a question is reviewed before it costs a
   * token, and a chord that fired a request the user had not finished writing would be a
   * chord nobody presses twice.
   */
  readonly initialInput?: AskRequest | null;
  /**
   * A thread to take over from the host — ⌘J on the field's inline answer — still streaming if
   * it is, replacing whatever thread is on screen (as `resumeId` does).
   *
   * A `take` rather than the thread itself, called only once this surface's own `ai:*`
   * subscriptions have landed: the card goes on hearing its turn until the moment this one can,
   * and both happen in one task, so not a word of the answer falls between them. Keyed on the
   * request, like `resumeId`.
   */
  readonly takeThread?: { readonly seq: number; readonly take: () => ThreadHandoff | null } | null;
  /**
   * Whether Ask is the tab on screen. The hub keeps Ask mounted behind its other tabs, so
   * entering the tab is not a mount. Absent means on screen — the standalone dev route.
   */
  readonly visible?: boolean;
  /**
   * How many times the host's window has been put on screen. Read with `visible`: the window
   * shown again while Ask is the tab is an arrival, as entering the tab is.
   */
  readonly shows?: number;
  /**
   * What was selected in the frontmost app for this opening of the panel, as the host read it
   * (`ask_selection` with `fresh: true`, the hub's `useSelection`) — or `undefined` when there is
   * no host to read it, and Ask reads it itself (the standalone route).
   *
   * In the hub, Rust's capture has one reader. Ask reading too could reach Rust before the hub's
   * fresh read in the same opening and find nothing, or read twice; and behind another tab it
   * has no reason to read at all. So the host hands its capture down, and a change of it —
   * the fresh read landing after Ask is on screen, a hide dropping it — is an arrival like any.
   */
  readonly selection?: AskSelection | null;
  /**
   * Whether Ask is the frontmost thing — the tab on screen with nothing drawn over it. Its
   * document keymap is subscribed only while this is true, and its overlays close when it is
   * not. Absent means frontmost — the standalone dev route.
   *
   * The hub used to stand a hidden Ask down by marking its chords handled in the capture phase,
   * because this keymap was not the hub's to unsubscribe. That worked only by claiming those
   * chords from everything else: ⌘C did nothing in the search field while Ask was mounted, and
   * once a covered Ask counted as hidden, nothing in a Settings field either.
   */
  readonly active?: boolean;
  /**
   * Open a citation from an answer or a tool card — a clip or note in Dibs, a note in the
   * vault. Return `true` when the host took it; otherwise Ask shows it itself (a peek with Copy).
   * The hub opens a vault note in Obsidian (`vault_open_link`) and leaves clips and notes to Ask.
   */
  /**
   * Drawn at the composer's left, inside its row — the hub's Ask chip (`ScopeChip`). Absent in
   * the separate Ask window, which is not a scope of anything.
   */
  readonly leading?: React.ReactNode;
  /**
   * ⎋ with nothing left to peel — no overlay, no stream, an empty composer. The hub drops the Ask
   * chip here (back to All); without it, Ask hides, as the separate window always has.
   */
  readonly onEscapeEmpty?: () => void;
  readonly onOpenCitation?: (citation: Citation) => boolean;
}

export function AskSurface({
  seededContext,
  resumeId,
  initialInput,
  takeThread,
  visible = true,
  shows = 0,
  selection: hostSelection,
  active = true,
  onOpenCitation,
  leading,
  onEscapeEmpty,
}: AskSurfaceProps = {}) {
  const ask = useAsk();

  // The password managers `clipUncertain` knows Rust's refusals by (`passwordManagers.ts`): this
  // window also opens on its own, with no hub to have read them (fix round 3).
  useEffect(() => {
    void loadPasswordManagers();
  }, []);
  const [input, setInput] = useState('');
  /** Where the caret is in the composer, for an @-mention typed mid-sentence. */
  const [caret, setCaret] = useState(0);
  /** The @-chips for the next question, as attached (before `ai.contextCharLimit`). */
  const [attachments, setAttachments] = useState<Attachment[]>([]);
  /** A question that needs look-ups while they are off, waiting on `LookupOffer`. */
  const [lookupOffer, setLookupOffer] = useState<PreparedTurn | null>(null);
  /**
   * The conversation reopened from the history, while it is on screen, and the provider it was had
   * with (`resumedRoute`). A ref beside the state, so the yes to `resumeHold` is read by the send it
   * starts in the same tick.
   */
  const [resumed, setResumedState] = useState<ResumedThread | null>(null);
  const resumedRef = useRef<ResumedThread | null>(null);
  const setResumed = useCallback((next: ResumedThread | null) => {
    resumedRef.current = next;
    setResumedState(next);
  }, []);
  /** A question in a resumed conversation, held until the user says where it may go. */
  const [resumeHold, setResumeHold] = useState<PreparedTurn | null>(null);
  /** A link from an answer, waiting for the user to see it whole (`LinkConfirm`). */
  const [linkToConfirm, setLinkToConfirm] = useState<{ url: string; open: () => void } | null>(null);
  const [overlay, setOverlay] = useState<Overlay>(null);
  const [providers, setProviders] = useState<AiProviderInfo[]>([]);
  const [choice, setChoice] = useState<ModelChoice | null>(null);
  const [prompts, setPrompts] = useState<SavedPrompt[]>([]);
  const [recents, setRecents] = useState<ConversationSummary[]>([]);
  const [selection, setSelection] = useState<SelectionCapture | null>(null);
  const [attached, setAttached] = useState(false);
  const [contextLimit, setContextLimit] = useState(CONTEXT_CHAR_LIMIT_FALLBACK);
  const [loading, setLoading] = useState(true);
  const [refreshing, setRefreshing] = useState(false);
  const [keyPrompt, setKeyPromptState] = useState<KeyPromptState | null>(null);
  const keyPromptOpenings = useRef(0);
  /** Open the key prompt — always as a new field — or close it with `null`. */
  const setKeyPrompt = useCallback((next: Omit<KeyPromptState, 'opening'> | null) => {
    if (next === null) {
      setKeyPromptState(null);
      return;
    }
    keyPromptOpenings.current += 1;
    setKeyPromptState({ ...next, opening: keyPromptOpenings.current });
  }, []);
  const [toast, setToast] = useState<{
    message: string;
    variant: ToastVariant;
    action?: { readonly label: string; readonly onActivate: () => void };
  } | null>(null);

  const composerRef = useRef<HTMLTextAreaElement>(null);
  /**
   * The settings read on mount, kept so the model choice can be re-derived when
   * the catalogue changes under it — a key added, a local server started — without
   * a second `get_settings` round trip. Kept current by `settings:changed` (below).
   */
  const settingsRef = useRef<Record<string, unknown>>({});
  /** The catalogue as the `settings:changed` handler needs it: that handler is made once. */
  const providersRef = useRef<AiProviderInfo[]>([]);
  /** Whether a turn is streaming, for the same handler. Assigned each render. */
  const streamingRef = useRef(false);
  streamingRef.current = ask.phase === 'streaming';
  /** A provider or model chosen in Settings while a turn streamed, waiting for it to end. */
  const choiceWaitsRef = useRef(false);
  /**
   * Bumped by every `ai.*` change (and `hotkey.delete`'s), because `settingsRef` is a ref and a memo that reads it
   * cannot see it move: the setup step would go on asking for the old provider's key after
   * Settings chose a new one.
   */
  const [settingsSeen, setSettingsSeen] = useState(0);
  /**
   * The newest catalogue read, by number. Reads overlap — a slow endpoint asked about after
   * the URL moved, then a key added — and adopting whichever *finished* last put the older
   * catalogue back over the newer one: a provider said "Key saved", then "No key" again.
   */
  const catalogueReads = useRef(0);
  /** Number a catalogue read; what it returns says whether that read is still the newest. */
  const startRead = useCallback(() => {
    catalogueReads.current += 1;
    const mine = catalogueReads.current;
    return () => mine === catalogueReads.current;
  }, []);

  const notify = useCallback((message: string, variant: ToastVariant = 'info') => {
    setToast({ message, variant });
  }, []);

  /**
   * A citation chosen in an answer or a tool card. The host opens it where it can (the clip in
   * the list, the note in Obsidian); otherwise Ask peeks at it here, with a way to copy it.
   */
  const openCitation = useCallback(
    (citation: Citation) => {
      if (onOpenCitation?.(citation)) return;
      const offerCopy = (message: string, text: string) =>
        setToast({
          message,
          variant: 'info',
          action: {
            label: 'Copy',
            onActivate: () => {
              copyToClipboard(text)
                .then(() => notify('Copied'))
                .catch((err: unknown) => notify(`Copy failed: ${errorMessage(err)}`, 'error'));
            },
          },
        });
      if (citation.kind === 'vault') {
        offerCopy(`From your vault: [[${citation.target}]]`, `[[${citation.target}]]`);
        return;
      }
      const peek =
        citation.kind === 'clip'
          ? getClip(citation.id).then((clip) => (clip ? { title: 'Clip', text: clip.previewText } : null))
          : getNote(citation.id).then((note) => (note ? { title: note.title || 'Note', text: note.body } : null));
      peek
        .then((found) => {
          if (!found) {
            notify(`That ${citation.kind} is no longer in Dibs`, 'error');
            return;
          }
          const line = found.text.replace(/\s+/g, ' ').trim();
          offerCopy(`${found.title}: ${line.length > 140 ? `${line.slice(0, 140)}…` : line}`, found.text);
        })
        .catch((err: unknown) => notify(`Could not open it: ${errorMessage(err)}`, 'error'));
    },
    [notify, onOpenCitation],
  );

  /**
   * A link in an answer that the OS would not open is said so, with the way to take it
   * elsewhere: a click on it used to do nothing on screen at all (`AnswerLinks`).
   */
  const answerLinks = useMemo<AnswerLinkHandlers>(() => {
    const copy = (url: string) => {
      copyToClipboard(url)
        .then(() => notify('Link copied'))
        .catch((err: unknown) => notify(`Copy failed: ${errorMessage(err)}`, 'error'));
    };
    return {
      copy,
      cite: openCitation,
      confirm: (url, open) => setLinkToConfirm({ url, open }),
      refused: (url, reason) =>
        setToast({
          message: `Not opened: ${reason.replace(/\.$/, '')}. ⌘C on the link copies it.`,
          variant: 'info',
          action: { label: 'Copy link', onActivate: () => copy(url) },
        }),
    };
  }, [notify, openCitation]);

  const focusComposer = useCallback(() => {
    composerRef.current?.focus();
  }, []);

  /** The resumed conversation, while it is the one on screen — not once ⌘N, a hand-over or another resume replaced it. */
  const thread = resumed !== null && resumed.conversationId === ask.conversationId ? resumed : null;
  /** Where its next question would go (`resumedRoute`): the footer names that, not the global choice. */
  const threadRoute = useMemo(() => (thread ? resumedRoute(providers, thread, choice) : null), [providers, thread, choice]);
  const resolved = useMemo(
    () => findModel(providers, threadRoute !== null && threadRoute.kind !== 'none' ? threadRoute.choice : choice),
    [providers, threadRoute, choice],
  );
  // `settingsRef` is written before `loading` goes false, so once loading is done it is the
  // settings this catalogue was resolved against.
  const setup = useMemo(
    () => (loading ? null : setupNeed(providers, settingsRef.current, resolved)),
    // `settingsSeen` stands for `settingsRef.current`, which no dependency list can name.
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [loading, providers, resolved, settingsSeen],
  );

  const contextPayload = useMemo(
    () => (attached && selection ? contextToSend(selection, contextLimit) : null),
    [attached, selection, contextLimit],
  );

  const suggestions = useMemo(
    () => (overlay === null ? matchSavedPrompts(input, prompts).slice(0, MAX_SUGGESTIONS) : []),
    [input, prompts, overlay],
  );

  /** An @-mention being typed at the caret, while nothing is drawn over the composer. */
  const mention = useMemo(
    () => (overlay === null ? mentionAt(input, Math.min(caret, input.length)) : null),
    [caret, input, overlay],
  );

  /**
   * The chips as they will be sent: within `ai.contextCharLimit` together with the selection
   * chip, so what the chips say is what the request carries.
   */
  const fittedAttachments = useMemo(
    () => fitAttachments(attachments, contextLimit - (contextPayload?.chars ?? 0)),
    [attachments, contextLimit, contextPayload],
  );

  const attach = useCallback((attachment: Attachment) => {
    setAttachments((current) => [...current, attachment]);
    setOverlay(null);
    composerRef.current?.focus();
  }, []);

  /** Take up the mention at the caret: `@recent` attaches at once, the others open a picker. */
  const acceptMention = useCallback(
    (kind: MentionKind) => {
      if (!mention) return;
      const { text, caret: at } = removeMention(input, mention);
      setInput(text);
      setCaret(at);
      if (kind !== 'recent') {
        setOverlay(kind);
        return;
      }
      askAttachment('recent', { count: RECENT_COUNT })
        .then((items) => {
          if (items.length === 0) {
            notify('Nothing recent to attach', 'error');
            return;
          }
          attach({ key: chipKey('recent'), kind: 'recent', label: `Last ${items.length} clips`, items });
        })
        .catch((err: unknown) => notify(`Could not attach: ${errorMessage(err)}`, 'error'));
    },
    [attach, input, mention, notify],
  );

  const refreshRecents = useCallback(async () => {
    try {
      setRecents(await listConversations('', RECENTS_LIMIT));
    } catch (err) {
      // Absent history is not worth interrupting anyone over; the empty state
      // simply has one fewer section.
      console.debug('list_conversations unavailable', errorMessage(err));
    }
  }, []);

  /**
   * A host-supplied subject wins over the live selection, and arrives attached.
   *
   * Keyed on the text so a *second* "Ask AI about this" on a different clip replaces the
   * first: the panel stays mounted across visits (it holds a conversation), so this arrives
   * as a prop change rather than as a fresh mount, and reading it once on mount would attach
   * the first clip of the session to every question after it.
   *
   * `truncated` is the host's word, not a constant. This said `false` "because the host handed
   * over the clip's full text" — it never did: the webview holds a clip's 4 KiB preview and
   * nothing longer, so a 50 KB log went out as its first 4 KiB under a chip promising the whole
   * thing. `contextToSend` still applies `ai.contextCharLimit` on the way out.
   */
  const seeded = useRef(false);
  /** The seeded context's clip, while it is the subject (`seededContext.clipId`). */
  const seededClip = useRef<string | null>(null);
  useEffect(() => {
    seededClip.current = seededContext && seededContext.text.trim() !== '' ? (seededContext.clipId ?? null) : null;
    if (!seededContext || seededContext.text.trim() === '') {
      // The host took the subject back (a hide, a handover, another verb). It used to stay
      // attached here regardless — this effect returned early on `null` — so a clip handed over
      // hours ago went out with the next question unless an arrival happened to replace it.
      if (seeded.current) {
        setSelection(null);
        setAttached(false);
      }
      seeded.current = false;
      return;
    }
    seeded.current = true;
    setSelection({
      text: seededContext.text,
      appName: seededContext.source,
      bundleId: null,
      truncated: seededContext.truncated ?? false,
    });
    setAttached(true);
  }, [seededContext]);

  /**
   * The selection the user has already dealt with — detached (⌘⇧↵), or sent with a question.
   *
   * Every arrival re-reads the selection and attaches it by default, so without this a chip the
   * user had detached came straight back on the next ⌘5, attached, and the next ↵ sent it: the
   * implicit egress spec §8.4 forbids. Only a selection that has changed since is attached again.
   */
  const settledText = useRef<string | null>(null);

  /** The host's capture as the arrival effect reads it, which must not re-run on every change. */
  const hostSelectionRef = useRef(hostSelection);
  hostSelectionRef.current = hostSelection;

  const refreshSelection = useCallback(async () => {
    // Never over a subject the host has already settled: the verb ran on a *clip*, and
    // whatever is selected in the frontmost application is not what the question is about.
    if (seededContext) return;
    // `ask_selection`'s capture — once per opening, behind Ask's gates, with the app's name for
    // the chip: the host's when there is a host (see `selection`), read here only when there is
    // none. Never `get_selected_text`, which sent the text alone and applied none of the gates.
    const read = hostSelectionRef.current !== undefined ? hostSelectionRef.current : await askSelection();
    const captured: SelectionCapture | null =
      read === null ? null : { text: read.text, appName: read.appName, bundleId: read.bundleId, truncated: read.truncated };
    setSelection(captured);
    // Attached by default, and immediately visible. Spec §8.4 requires that it
    // be *shown*, not that it be opt-in — offering it pre-attached but obvious
    // is what makes "explain this" a one-keystroke action.
    //
    // **Unless the user turned that off.** `ai.attachSelectionAutomatically` shipped in the
    // schema, promising "offer the current selection as context", and nothing read it — so
    // switching it off changed nothing at all. Found by `tests/settings_coverage.rs`.
    //
    // It governs the *default*, not the capability: the chip is still there to attach, and
    // nothing is ever sent without being shown. `settingsRef` rather than `settings`, because
    // this callback is a dependency of the arrival effect below, which must not re-run on
    // every settings change.
    const attachByDefault = boolSetting(
      settingsRef.current,
      ASK_SETTINGS.attachSelectionAutomatically,
      true,
    );
    setAttached(attachByDefault && captured !== null && captured.text !== settledText.current);
  }, [seededContext]);

  /**
   * Adopt a freshly loaded catalogue.
   *
   * The choice is re-derived only when the current one is no longer offered: a
   * refresh must not move the user off the model they picked, but a model that has
   * gone away has to stop being what the next ↵ sends.
   */
  const adoptProviders = useCallback((loaded: AiProviderInfo[]) => {
    providersRef.current = loaded;
    setProviders(loaded);
    setChoice((current) =>
      findModel(loaded, current) ? current : resolveChoice(loaded, settingsRef.current),
    );
  }, []);

  /**
   * Adopt a reload when it lands — unless a newer read began meanwhile (`startRead`). A
   * failure keeps what the picker had, as `refreshProviders` does: an empty list would be a lie.
   */
  const adoptNewest = useCallback(
    (pending: Promise<AiProviderInfo[]>) => {
      const current = startRead();
      pending.then(
        (loaded) => {
          if (current()) adoptProviders(loaded);
        },
        (err: unknown) => console.debug('list_ai_providers unavailable', errorMessage(err)),
      );
    },
    [adoptProviders, startRead],
  );

  /**
   * Take up a provider or model chosen in Settings, which shares this window and covers this
   * tab while it is open. This tab read the settings once, at mount, so a provider chosen
   * there never reached a conversation already open here.
   *
   * Never under a turn that is streaming: the answer arriving is the old model's, and the
   * footer saying otherwise would be wrong about it. The change waits for the turn to end.
   */
  const followSettings = useCallback(() => {
    if (streamingRef.current) {
      choiceWaitsRef.current = true;
      return;
    }
    setChoice(resolveChoice(providersRef.current, settingsRef.current));
  }, []);

  useEffect(() => {
    if (ask.phase === 'streaming' || !choiceWaitsRef.current) return;
    choiceWaitsRef.current = false;
    setChoice(resolveChoice(providersRef.current, settingsRef.current));
  }, [ask.phase]);

  useEffect(() => {
    let cancelled = false;
    const current = startRead();
    void (async () => {
      const [settings, loadedProviders, loadedPrompts] = await Promise.all([
        readSettings(),
        tolerant(loadProviderCatalogue(), [] as AiProviderInfo[], 'list_ai_providers'),
        tolerant(listSavedPrompts(), [] as SavedPrompt[], 'list_saved_prompts'),
      ]);
      if (cancelled) return;
      // Merged under rather than replacing: a `settings:changed` that landed while this read
      // was in flight is newer than what the read returned.
      settingsRef.current = { ...settings, ...settingsRef.current };
      if (current()) {
        providersRef.current = loadedProviders;
        setProviders(loadedProviders);
      }
      setPrompts(loadedPrompts);
      setChoice(resolveChoice(providersRef.current, settingsRef.current));
      setContextLimit(
        intSetting(settingsRef.current, ASK_SETTINGS.contextCharLimit, CONTEXT_CHAR_LIMIT_FALLBACK),
      );
      setLoading(false);
    })();
    // The selection and the recents are the arrival effect's, below: the mount is one arrival.
    return () => {
      cancelled = true;
    };
  }, [startRead]);

  /**
   * Re-ask every provider for its models.
   *
   * `force` bypasses the cache — what ⌘M's Refresh does. Without it this only
   * refetches a catalogue that has aged past its TTL, which is what reopening the
   * panel should cost: nothing, four times in a row, and a fresh list eventually.
   */
  const refreshProviders = useCallback(
    async (options: { force?: boolean } = {}) => {
      if (options.force) setRefreshing(true);
      const current = startRead();
      try {
        const loaded = await loadProviderCatalogue(options);
        if (current()) adoptProviders(loaded);
      } catch (err) {
        // The picker keeps whatever it already had; an empty list would be a lie.
        console.debug('list_ai_providers unavailable', errorMessage(err));
        if (options.force) notify(`Could not list models: ${errorMessage(err)}`, 'error');
      } finally {
        if (options.force) setRefreshing(false);
      }
    },
    [adoptProviders, notify, startRead],
  );

  /**
   * Every arrival on screen re-reads what can have changed while Ask was away.
   *
   * Ask is kept warm (spec §8.1): mounted once, then hidden behind the hub's other tabs, in a
   * window that is itself hidden rather than unmounted — so neither entering the tab nor
   * reopening the window is a mount. This listened for `surface:shown` with `surface === 'ask'`,
   * which nothing has sent since Ask became a tab: Rust says `'clipboard'` on every show. So the
   * chip read at the first mount stayed attached for hours and went out with an unrelated
   * question, and the recents went stale.
   *
   * The host says when Ask arrives instead: the tab entered (`visible` turning true) or the
   * window shown while on it (`shows` moving). The first run is the mount. Focus is the host's
   * to give, because a Settings pane drawn over the tab must keep the keyboard.
   */
  const arrived = useRef(false);
  /** The handover (`takeThread`) whose arrival has been seen, so it skips the selection once. */
  const handoverArrived = useRef<number | null>(null);
  useEffect(() => {
    if (!visible) return;
    if (takeThread && handoverArrived.current !== takeThread.seq) {
      // An arrival from the field's card is not an arrival to ask about the frontmost
      // selection: the thread is about what the card asked, and a chip attached by default here
      // would ride along with the very next follow-up, unasked. Whatever was attached goes too.
      handoverArrived.current = takeThread.seq;
      setSelection(null);
      setAttached(false);
      void refreshRecents();
      arrived.current = true;
      return;
    }
    void refreshSelection();
    void refreshRecents();
    // Not on the mount, which has just read the catalogue; after that only once it has aged
    // out — every provider is asked for its models over the network, and showing the window is
    // not a reason to do that again.
    if (arrived.current && catalogueIsStale()) void refreshProviders();
    arrived.current = true;
    // `takeThread` is read, not followed: it only ever changes on an arrival, which `visible`
    // and `shows` already announce.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [refreshProviders, refreshRecents, refreshSelection, shows, visible]);

  /**
   * The host's capture changing while Ask is on screen — its fresh read landing after a show onto
   * this tab, or a hide taking it away — is read as an arrival reads it. Behind another tab it
   * waits for the next arrival.
   */
  const hostSeen = useRef(hostSelection);
  useEffect(() => {
    if (hostSeen.current === hostSelection) return;
    hostSeen.current = hostSelection;
    if (!visible || hostSelection === undefined) return;
    void refreshSelection();
    // Keyed on the capture alone: an arrival (`visible`, `shows`) is the effect above's.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [hostSelection]);

  /**
   * A key stored or removed — in Settings › Ask, in another window, or by this tab's own
   * prompt. Without it this tab kept saying "No key" beside a key Settings had just saved, or
   * offered a provider whose key was gone, until the cache aged out.
   */
  useEffect(() => {
    let disposed = false;
    let off: (() => void) | null = null;
    void onDibsEvent('ai:providers-changed', () => adoptNewest(reloadAfterProvidersChanged())).then(
      (unsubscribe) => {
        if (disposed) unsubscribe();
        else off = unsubscribe;
      },
    );
    // Apple's model came or went: its row and models move with it, now rather than when the
    // cache ages out.
    let offDevice: (() => void) | null = null;
    void onDibsEvent('ai:on-device-changed', () => adoptNewest(reloadAfterProvidersChanged())).then((unsubscribe) => {
      if (disposed) unsubscribe();
      else offDevice = unsubscribe;
    });
    return () => {
      disposed = true;
      off?.();
      offDevice?.();
    };
  }, [adoptNewest]);

  /**
   * Erase everything erased every kept conversation (`conversations:erased`, the owner's decision
   * of 2026-11-05): `useAsk` has emptied the thread on screen, and ⌘Y and the empty state's
   * recents are read again, so they list none. The composer's draft stays: it was never sent.
   */
  useEffect(() => {
    let disposed = false;
    let off: (() => void) | null = null;
    void onDibsEvent('conversations:erased', () => {
      setResumed(null);
      void refreshRecents();
    }).then((unsubscribe) => {
      if (disposed) unsubscribe();
      else off = unsubscribe;
    });
    return () => {
      disposed = true;
      off?.();
    };
  }, [refreshRecents, setResumed]);

  /** Ask settings and clipboard.sortBy, kept current for model choice and the clip picker. */
  useEffect(() => {
    let disposed = false;
    let off: (() => void) | null = null;
    void onDibsEvent('settings:changed', ({ key, value }) => {
      if (!key.startsWith('ai.') && key !== ASK_SETTINGS.deleteHotkey && key !== 'clipboard.sortBy') return;
      settingsRef.current = { ...settingsRef.current, [key]: value };
      setSettingsSeen((n) => n + 1);
      switch (key) {
        case 'clipboard.sortBy':
          // The picker is an alternate view of clipboard history, not a separate ordering.
          return;
        case ASK_SETTINGS.provider:
          // Choosing a provider whose sign-in waited for the choice (Bedrock's AWS profile) is
          // what lists its models; until the reload lands, `followSettings` falls back.
          if (catalogueWaitsFor(providersRef.current, value)) adoptNewest(reloadForSetting(key, value));
          followSettings();
          return;
        case ASK_SETTINGS.model:
          followSettings();
          return;
        case ASK_SETTINGS.contextCharLimit:
          setContextLimit(intSetting(settingsRef.current, key, CONTEXT_CHAR_LIMIT_FALLBACK));
          return;
        case ASK_SETTINGS.compatibleBaseUrl:
        case ASK_SETTINGS.bedrockProfile:
        case ASK_SETTINGS.bedrockRegion:
          // A provider's models and whether Dibs will call it at all depend on these, so the
          // cached catalogue describes a configuration that is no longer the one set.
          adoptNewest(reloadForSetting(key, value));
          return;
        default:
          // `ai.attachSelectionAutomatically` is read from `settingsRef` when it is needed.
          return;
      }
    }).then((unsubscribe) => {
      if (disposed) unsubscribe();
      else off = unsubscribe;
    });
    return () => {
      disposed = true;
      off?.();
    };
  }, [adoptNewest, followSettings]);

  // Grow with the question, up to a ceiling. A one-line field that scrolls at
  // eighty characters makes people write shorter prompts than they meant to.
  useEffect(() => {
    const el = composerRef.current;
    if (!el || !el.scrollHeight) return;
    el.style.height = 'auto';
    el.style.height = `${Math.min(el.scrollHeight, COMPOSER_MAX_PX)}px`;
  }, [input]);

  const detachContext = useCallback(() => {
    if (!attached) return;
    setAttached(false);
    settledText.current = selection?.text ?? null;
    notify('Context detached');
  }, [attached, notify, selection]);

  const newConversation = useCallback(() => {
    ask.reset();
    setInput('');
    void refreshRecents();
    focusComposer();
  }, [ask, focusComposer, refreshRecents]);

  const copyAnswer = useCallback(async () => {
    const text = ask.lastAnswer;
    if (!text) {
      notify('No answer to copy yet', 'error');
      return;
    }
    try {
      await copyToClipboard(text, ask.lastAnswerTurnId ?? undefined);
      notify('Answer copied');
    } catch (err) {
      notify(`Copy failed: ${errorMessage(err)}`, 'error');
    }
  }, [ask.lastAnswer, ask.lastAnswerTurnId, notify]);

  const fileAsClip = useCallback(async () => {
    const text = ask.lastAnswer;
    if (!text) {
      notify('No answer to file yet', 'error');
      return;
    }
    try {
      const outcome = await pushClip(text);
      notify(outcome.message, outcome.copied ? 'info' : 'error');
    } catch (err) {
      notify(`Neither copied nor kept — ${errorMessage(err)}`, 'error');
    }
  }, [ask.lastAnswer, notify]);

  const pickModel = useCallback(
    (next: ModelChoice) => {
      setChoice(next);
      // Picked for the conversation on screen as well, when it was resumed: its next question goes
      // there — asked about first if the conversation stayed on this Mac (`resumedRoute`).
      const live = resumedRef.current;
      if (live !== null && live.conversationId === ask.conversationId) setResumed({ ...live, choice: next });
      setOverlay(null);
      focusComposer();
      // Ahead of the writes, so their own `settings:changed` echoes — provider first, model
      // second — re-derive this choice rather than a mix of the new provider and the old model.
      settingsRef.current = {
        ...settingsRef.current,
        [ASK_SETTINGS.provider]: next.provider,
        [ASK_SETTINGS.model]: next.model,
      };
      // Remembered as a setting, so it survives a restart and shows up in the
      // settings UI rather than hiding in this component (AGENTS.md rule 7).
      void writeSetting(ASK_SETTINGS.provider, next.provider);
      void writeSetting(ASK_SETTINGS.model, next.model);
    },
    [ask.conversationId, focusComposer, setResumed],
  );

  const resumeConversation = useCallback(
    async (id: string) => {
      try {
        const conversation = await getConversation(id);
        ask.resume(conversation);
        // Its questions go to the provider it was had with (`resumedRoute`), not to whatever is
        // chosen now — and one that stayed on this Mac is never sent off it without asking.
        setResumeHold(null);
        setResumed({
          conversationId: conversation.id,
          choice: { provider: conversation.provider, model: conversation.model },
          onTheMac: staysOnTheMac(providersRef.current, conversation.provider),
        });
        setOverlay(null);
        focusComposer();
      } catch (err) {
        notify(`Could not open that conversation: ${errorMessage(err)}`, 'error');
      }
    },
    [ask, focusComposer, notify, setResumed],
  );

  /**
   * ⌘Y's delete, after it has asked (`HistoryPanel`). For good, and said so: there is no undo for
   * a conversation, and the panel's question already said it could not be undone. Deleting the
   * open thread starts a new one — a follow-up under the deleted id would be kept again as a
   * thread with half its history missing.
   */
  const deleteConversationRow = useCallback(
    async (row: ConversationSummary): Promise<boolean> => {
      try {
        const deleted = await deleteConversation(row.id);
        if (ask.conversationId === row.id) ask.reset();
        notify(deleted ? 'Deleted.' : 'That conversation was already gone.');
        void refreshRecents();
        return true;
      } catch (err) {
        notify(`Could not delete it: ${errorMessage(err)}`, 'error');
        return false;
      }
    },
    [ask, notify, refreshRecents],
  );

  /** The delete chord ⌘Y offers, as the setting holds it; read once settings have loaded. */
  const deleteAccel = useMemo(
    () => (loading ? null : stringSetting(settingsRef.current, ASK_SETTINGS.deleteHotkey)),
    // `settingsSeen` stands for `settingsRef.current`, which no dependency list can name.
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [loading, settingsSeen],
  );

  /**
   * Reopen the conversation the host asked for.
   *
   * Keyed on the request, not on the id it carries, so it runs once per request: a re-render
   * does not refetch — this surface stays mounted across visits, and leaving Ask and coming back
   * (which makes no request) must not discard a reply typed since — while choosing the same
   * conversation again, after ⌘N for instance, does reopen it (`AskRequest`).
   *
   * `resumeConversation` is deliberately not a dependency. It is rebuilt whenever `ask`
   * changes — which is every streamed token — and including it would reload the thread
   * from the database mid-answer, replacing the streaming text with the saved version.
   */
  // eslint-disable-next-line react-hooks/exhaustive-deps
  useEffect(() => {
    if (resumeId === null || resumeId === undefined) return;
    void resumeConversation(resumeId.value);
  }, [resumeId]);

  /**
   * Take the thread the host is handing over (`takeThread`) — once per request, and only once
   * this surface can hear its turn. `take` answers `null` for a thread already taken, which is
   * what makes a second run of this effect (StrictMode, a re-render) harmless.
   */
  const { adopt, listening } = ask;
  /** What adopting would replace, read when it happens: the thread on screen, and a draft. */
  const replacing = useRef({ turns: 0, draft: '' });
  replacing.current = { turns: ask.turns.length, draft: input.trim() };
  useEffect(() => {
    if (!takeThread || !listening) return;
    const handoff = takeThread.take();
    if (handoff === null) return;
    const { turns, draft } = replacing.current;
    adopt(handoff);
    setOverlay(null);
    // Said rather than done silently: where the replaced thread went — to ⌘Y, where its finished
    // turns are kept while history is on (`ai::kept`), or nowhere. A draft stays in the composer,
    // where it would become a follow-up to the new one.
    if (turns > 0 || draft !== '') {
      const kept = boolSetting(settingsRef.current, ASK_SETTINGS.keepHistory, true);
      notify(
        [
          turns > 0
            ? kept
              ? 'This replaced the conversation that was open here; it is kept in ⌘Y.'
              : 'This replaced the conversation that was open here, which is not kept.'
            : '',
          draft !== '' ? 'Your unsent text is still in the box.' : '',
        ]
          .filter(Boolean)
          .join(' '),
      );
    }
    // `notify` is stable; the effect is keyed on the request and on being able to hear it.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [adopt, listening, takeThread]);

  /**
   * Adopt a question the host collected, and put the cursor after it.
   *
   * Keyed on the request, so a re-render does not overwrite what has been typed since — this
   * surface stays mounted across visits, and clobbering a half-written follow-up would be the
   * worst kind of helpfulness — while the same question asked again is a new request and lands.
   */
  useEffect(() => {
    const seeded = initialInput?.value.trim() ?? '';
    if (seeded === '') return;
    setInput(seeded);
    focusComposer();
    // `focusComposer` is stable; `setInput` is a setter. Neither belongs in the deps, and
    // including them would re-seed on every render that rebuilt either.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [initialInput]);

  const acceptSuggestion = useCallback(
    (match: PromptMatch) => {
      if (!match.exact) {
        setInput(`${match.prompt.keyword} `);
      } else {
        setInput(
          expandPrompt(match.prompt, {
            input: argumentAfterKeyword(input, match.prompt.keyword),
            selection: contextPayload?.text ?? null,
          }),
        );
      }
      focusComposer();
    },
    [contextPayload, focusComposer, input],
  );

  /**
   * Everything the composer's current contents mean, resolved once.
   *
   * Separated from the send itself because the send can be *deferred* — a missing
   * key interrupts it, and what comes back after the key is stored has to be the
   * question as it was understood then, not a re-expansion against a composer the
   * user has since typed into.
   */
  const prepare = useCallback(
    (override: ModelChoice | null = null): PreparedTurn | null => {
      const raw = input;
      if (!raw.trim()) return null;
      // A resumed conversation goes to the provider it was had with, or asks first (`resumedRoute`).
      // The catalogue from the ref: a key saved a moment ago is in it before the state is.
      const live =
        resumedRef.current !== null && resumedRef.current.conversationId === ask.conversationId ? resumedRef.current : null;
      const route = live ? resumedRoute(providersRef.current, live, choice ?? override) : null;
      if (route?.kind === 'none') {
        notify(route.why, 'error');
        return null;
      }
      const chosen = route ? route.choice : choice ?? override;
      if (!chosen) {
        // Nothing to send to. On a first run that is because no key exists yet,
        // and spec §10 wants a field rather than a dead end — so offer one for the
        // provider `ai.defaultProvider` names, which is the one Dibs would have
        // used. Never a guess: if that provider is not the problem, say what is.
        const preferred = stringSetting(settingsRef.current, ASK_SETTINGS.provider);
        const needsKey = providers.find((p) => p.id === preferred && p.requiresKey && !p.keyStored);
        if (needsKey) {
          setKeyPrompt({ providerId: needsKey.id, providerName: needsKey.name, pending: null, replacing: false, fromSend: true });
          return null;
        }
        notify('No provider configured yet. Press ⌘M to pick a model.', 'error');
        return null;
      }

      const match = matchSavedPrompts(raw, prompts).find((m) => m.exact);
      const templateInlinesSelection = match
        ? /\{\{\s*(selection|clip)\s*\}\}/.test(match.prompt.template)
        : false;

      let prompt = raw.trim();
      let target = chosen;
      if (match) {
        prompt = expandPrompt(match.prompt, {
          input: argumentAfterKeyword(raw, match.prompt.keyword),
          selection: contextPayload?.text ?? null,
        });
        // A saved prompt may pin its own model — "translate" against a local model
        // is a different privacy decision from "translate" against a hosted one.
        if (match.prompt.provider) {
          target = { provider: match.prompt.provider, model: match.prompt.model ?? chosen.model };
        }
      }

      // What the card asks before a resumed conversation goes where the user has not said it may:
      // the route's own question, or — a saved prompt pinned to a provider off this Mac, in a
      // conversation that stayed on it — the same question about that provider.
      const routed =
        route?.kind === 'ask' && route.choice.provider === target.provider && route.choice.model === target.model
          ? route.why
          : null;
      const offTheMac = live !== null && live.onTheMac && !staysOnTheMac(providersRef.current, target.provider);
      const targetName = providersRef.current.find((p) => p.id === target.provider)?.name ?? target.provider;
      const hold =
        routed ??
        (offTheMac
          ? `This conversation has stayed on this Mac. ↵ sends your question to ${targetName} — and this conversation’s earlier messages go with it.`
          : null);

      return {
        prompt,
        target,
        // When the template already inlined the selection, sending it again as
        // context would duplicate it in the request — and bill for it twice.
        context: templateInlinesSelection ? null : contextPayload?.text ?? null,
        contextSource: selection?.appName ?? null,
        contextTruncated: contextPayload?.truncated ?? false,
        detachAfter: contextPayload !== null,
        attachments: fittedAttachments,
        // Only while the chip shows the seeded clip, not a selection read since.
        contextClipId: contextPayload !== null && seeded.current ? seededClip.current : null,
        inlinesContext: templateInlinesSelection && contextPayload !== null,
        hold,
        adoptTarget: routed !== null,
      };
    },
    [ask.conversationId, choice, contextPayload, fittedAttachments, input, notify, prompts, providers, selection],
  );

  /**
   * Send a prepared turn, and offer a key if the backend says one is missing.
   *
   * A rejection means the catalogue this surface was working from is wrong — the
   * pre-flight gate already cleared everything the catalogue knew about — so the
   * catalogue is re-read before deciding what the remedy is. That is one extra
   * round trip, on a failure only, and it repairs the staleness that caused it: a
   * key revoked in another window, a local server that stopped.
   *
   * The rejection is rendered on the thread by `useAsk` regardless. Spec §10
   * forbids replacing a real message with a friendlier one, so the field appears
   * beside the provider's own words, never instead of them.
   */
  const dispatch = useCallback(
    async (turn: PreparedTurn) => {
      setInput('');
      // The chip has done its job: the attachment is now recorded on the user turn
      // and travels with the thread. Leaving it attached would re-attach it to the
      // next question too, which is exactly the implicit egress spec §8.4 forbids.
      if (turn.detachAfter) {
        setAttached(false);
        settledText.current = selection?.text ?? null;
      }
      // The chips have gone with this question, as the selection chip has.
      if (turn.attachments.length > 0) setAttachments([]);

      // Every clip a chip holds is read again now (the bug hunt's #2): one hidden since it was
      // attached is refused by Rust, left out, and said to have been.
      const { kept, leftOut } = await readClipsAgain(turn.attachments);
      if (leftOut.length > 0) {
        const names = leftOut.length === 1 ? `“${leftOut[0]}”` : `${leftOut.length} clips`;
        notify(`${names} ${leftOut.length === 1 ? 'was' : 'were'} hidden since it was attached, so the question went without ${leftOut.length === 1 ? 'it' : 'them'}.`);
      }
      // And the clip the host handed over ("Ask AI about this"), read again the same way: hidden
      // since, in the list behind this tab, it is left out and its chip taken off.
      // A saved prompt that quoted it (`{{selection}}`) is read again too: its text is in the
      // question itself, so hidden since, the question does not go at all.
      let context = turn.context;
      if ((context !== null || turn.inlinesContext) && turn.contextClipId !== null) {
        const refused = await askAttachment('clip', { id: turn.contextClipId }).then(
          () => false,
          () => true,
        );
        if (refused) {
          context = null;
          setSelection(null);
          setAttached(false);
          if (turn.inlinesContext) {
            notify(`“${turn.contextSource ?? 'That clip'}” was hidden since it was handed to Ask, and the saved prompt quotes it, so the question was not sent.`);
            return;
          }
          notify(`“${turn.contextSource ?? 'That clip'}” was hidden since it was handed to Ask, so the question went without it.`);
        }
      }

      const rejection = await ask.send(turn.prompt, {
        provider: turn.target.provider,
        model: turn.target.model,
        context,
        contextSource: context === null ? null : turn.contextSource,
        contextTruncated: context === null ? false : turn.contextTruncated,
        // Cited when it went — fenced as context, or quoted by a saved prompt.
        contextClipId: context === null && !turn.inlinesContext ? null : turn.contextClipId,
        attachments: kept,
      });

      if (!rejection) return;

      const current = startRead();
      const fresh = await loadProviderCatalogue({ force: true }).catch(() => providers);
      if (current()) adoptProviders(fresh);
      if (remedyIsKey(fresh, turn.target)) {
        const provider = fresh.find((p) => p.id === turn.target.provider);
        setKeyPrompt({
          providerId: turn.target.provider,
          providerName: provider?.name ?? turn.target.provider,
          pending: null,
          replacing: false,
          fromSend: false,
        });
      }
    },
    [adoptProviders, ask, notify, providers, selection, startRead],
  );

  const submit = useCallback(async () => {
    if (ask.phase === 'streaming') return;
    const turn = prepare();
    if (!turn) return;

    // A resumed conversation the question would take somewhere new: said, and asked, first.
    if (turn.hold !== null) {
      setResumeHold(turn);
      return;
    }

    // Decided from the catalogue, not from a failure message: `ask_send` flattens
    // `MissingKey` into a string, and matching on that string would break the day
    // its wording changed. `requiresKey && !keyStored` is the same fact, held
    // structurally, and it is known before the request rather than after it.
    const gate = sendGate(providers, turn.target);
    if (!gate.ok) {
      if (gate.reason === 'missing-key') {
        // The composer keeps the question — it is about to be sent, and a field
        // that empties itself while you go and find an API key is a field that
        // loses the thing you were asking.
        setKeyPrompt({ providerId: gate.providerId, providerName: gate.providerName, pending: turn, replacing: false, fromSend: true });
        return;
      }
      // An endpoint Dibs refuses to call. The backend's own sentence, which says
      // what is wrong with the URL — never a generic "could not send".
      notify(`${gate.providerName}: ${gate.message}`, 'error');
      return;
    }

    // A question about the user's own things, with look-ups off: ask once, before anything goes.
    const lookupsOn = boolSetting(settingsRef.current, ASK_SETTINGS.tools, false);
    const offer = boolSetting(settingsRef.current, ASK_SETTINGS.offerLookups, true);
    if (!lookupsOn && offer && wouldLookUp(turn.prompt)) {
      setLookupOffer(turn);
      return;
    }

    await dispatch(turn);
  }, [ask.phase, dispatch, notify, prepare, providers]);

  /**
   * The user's answer to `resumeHold`. Yes: the conversation may go there from here on — its
   * provider is the one agreed to, and it no longer counts as kept on this Mac once its messages
   * have left — and the question is asked as the composer holds it now. No: nothing is sent, and
   * the question stays in the composer.
   */
  const answerResumeHold = useCallback(
    (yes: boolean) => {
      const held = resumeHold;
      setResumeHold(null);
      const live = resumedRef.current;
      if (!yes || held === null || live === null || live.conversationId !== ask.conversationId) {
        focusComposer();
        return;
      }
      setResumed({
        ...live,
        choice: held.adoptTarget ? held.target : live.choice,
        onTheMac: live.onTheMac && staysOnTheMac(providersRef.current, held.target.provider),
      });
      void submit();
    },
    [ask.conversationId, focusComposer, resumeHold, setResumed, submit],
  );

  // A question held for one conversation is not asked in another.
  useEffect(() => {
    setResumeHold(null);
  }, [ask.conversationId]);

  /**
   * The user's answer to `LookupOffer`. Either way the question goes — with look-ups switched
   * on first, or as it is — and the card does not come back: `ai.tools` on, or
   * `ai.offerLookups` off. Written before the send, so Rust reads the new value for it.
   */
  const answerLookupOffer = useCallback(
    async (turnOn: boolean) => {
      const waiting = lookupOffer;
      setLookupOffer(null);
      if (!waiting) return;
      const key = turnOn ? ASK_SETTINGS.tools : ASK_SETTINGS.offerLookups;
      settingsRef.current = { ...settingsRef.current, [key]: turnOn };
      await writeSetting(key, turnOn);
      await dispatch(waiting);
    },
    [dispatch, lookupOffer],
  );

  /**
   * The key prompt for a provider, from ⌘M, the empty state or a refused key's error — to add
   * its key, or to replace the stored one. It used to be reachable only while a key was
   * missing, so a key that had stopped working could not be swapped from Ask at all.
   */
  const openKeyPrompt = useCallback(
    (providerId: string) => {
      const provider = providers.find((p) => p.id === providerId);
      setOverlay(null);
      setKeyPrompt({
        providerId,
        providerName: provider?.name ?? providerId,
        pending: null,
        replacing: provider?.keyStored ?? false,
        fromSend: false,
      });
    },
    [providers],
  );

  /**
   * Store the key, reload the catalogue, and send the question that was waiting.
   *
   * The reload is not optional: `keyStored` and the provider's model list both
   * change, and a stale catalogue would send the very next question straight back
   * into the pre-flight gate the user just cleared.
   *
   * `key` is passed straight through to `set_ai_key` and never held here.
   */
  const saveKey = useCallback(
    async (key: string) => {
      const target = keyPrompt;
      if (!target) return;
      const current = startRead();
      const loaded = await setKeyAndReload(target.providerId, key);
      if (current()) adoptProviders(loaded);
      setKeyPrompt(null);
      notify(`${target.providerName} key ${target.replacing ? 'replaced' : 'saved'}`);

      // The question that was interrupted goes out now. On a first run there was
      // no model to interrupt it *with* — the catalogue was empty of usable
      // providers — so the target is resolved from the catalogue this key just
      // produced, and the question the composer is still holding is sent with it.
      // Only a question the user sent: a prompt opened from ⌘M sends no draft.
      const waiting = target.pending ?? (target.fromSend ? prepare(resolveChoice(loaded, settingsRef.current)) : null);
      if (waiting?.hold != null) setResumeHold(waiting);
      else if (waiting) await dispatch(waiting);
      else focusComposer();
    },
    [adoptProviders, dispatch, focusComposer, keyPrompt, notify, prepare, setKeyPrompt, startRead],
  );

  const dismissKeyPrompt = useCallback(() => {
    setKeyPrompt(null);
    focusComposer();
  }, [focusComposer]);

  const toggleOverlay = useCallback(
    (next: Exclude<Overlay, null>) => {
      setOverlay((current) => (current === next ? null : next));
      if (next === 'history') void refreshRecents();
    },
    [refreshRecents],
  );

  // An overlay's `List` listens on the document too, so one left open behind another tab, or
  // under Settings, would go on taking the arrows and ↵ meant for whatever is in front.
  useEffect(() => {
    if (!active) setOverlay(null);
  }, [active]);

  useEffect(() => {
    // Only while Ask is frontmost (`active`). Hidden behind another tab or covered by a pane, it
    // must not act on ⎋ (it would cancel a stream), ⌘N (reset a conversation out of sight) or
    // ⌘C (copy its last answer over whatever the user meant to copy).
    if (!active) return;
    function onKeyDown(e: KeyboardEvent): void {
      // `List` (inside an overlay) claims arrows and ↵ at the document level and
      // marks them handled. Respecting that is what keeps ↵ from both activating
      // a row and sending the composer's text.
      if (e.defaultPrevented) return;
      // The ⎋ that dismisses a candidate window is the input method's. Every layer below
      // — close an overlay, stop a stream, clear the composer, hide — would otherwise take
      // a keystroke the user spent on their own language. ⌘ chords stay ours.
      if (isImeKeystroke(e)) return;

      if (e.key === 'Escape') {
        e.preventDefault();
        if (linkToConfirm !== null) {
          setLinkToConfirm(null);
          return;
        }
        if (lookupOffer !== null) {
          setLookupOffer(null);
          return;
        }
        if (resumeHold !== null) {
          setResumeHold(null);
          return;
        }
        if (overlay !== null) {
          setOverlay(null);
          focusComposer();
          return;
        }
        if (keyPrompt !== null) {
          dismissKeyPrompt();
          return;
        }
        if (ask.cancel()) {
          notify('Response stopped');
          return;
        }
        if (input !== '') {
          setInput('');
          return;
        }
        if (onEscapeEmpty) onEscapeEmpty();
        else void hideAsk();
        return;
      }

      const mod = e.metaKey || e.ctrlKey;
      if (!mod) return;

      if (e.shiftKey && e.key === 'Enter') {
        e.preventDefault();
        detachContext();
        return;
      }

      switch (e.key.toLowerCase()) {
        case 'm':
          e.preventDefault();
          toggleOverlay('models');
          return;
        case 'y':
          e.preventDefault();
          toggleOverlay('history');
          return;
        case 'n':
          e.preventDefault();
          newConversation();
          return;
        case 'c': {
          if (e.shiftKey) {
            e.preventDefault();
            void fileAsClip();
            return;
          }
          // A real selection means the user is copying *that*, not the answer.
          // Hijacking ⌘C there would break the one thing Maccy users complain
          // most about not being able to do in a preview pane (spec §15.4).
          if ((window.getSelection()?.toString() ?? '').trim() !== '') return;
          e.preventDefault();
          void copyAnswer();
          return;
        }
        default:
          return;
      }
    }

    document.addEventListener('keydown', onKeyDown);
    return () => document.removeEventListener('keydown', onKeyDown);
  }, [
    active,
    ask,
    copyAnswer,
    detachContext,
    dismissKeyPrompt,
    fileAsClip,
    focusComposer,
    input,
    keyPrompt,
    linkToConfirm,
    lookupOffer,
    newConversation,
    notify,
    onEscapeEmpty,
    overlay,
    resumeHold,
    toggleOverlay,
  ]);

  const streaming = ask.phase === 'streaming';

  /** The composer, alone in the window or after the hub's chip in its row. */
  const composer = (
    <textarea
      ref={composerRef}
      className="dibs-search dibs-search-ask ask-composer"
      value={input}
      onChange={(e) => {
        setInput(e.target.value);
        setCaret(e.target.selectionStart ?? e.target.value.length);
      }}
      onSelect={(e) => setCaret(e.currentTarget.selectionStart ?? 0)}
      onKeyDown={(e) => {
        // ↵ belongs to whatever is in front of the composer: an overlay's list,
        // or the key field that is waiting on a paste.
        if (overlay !== null || keyPrompt !== null || linkToConfirm !== null || lookupOffer !== null) return;
        // ↵ accepts a candidate and ⇥ walks predictions while a composition is open, so
        // neither is "send" or "expand the prompt" until the input method is done.
        // `nativeEvent`, because React's synthetic event carries no `isComposing`.
        if (isImeKeystroke(e.nativeEvent)) return;
        // A question held in a resumed conversation: ↵ is the yes, as the card's Send is.
        if (resumeHold !== null && e.key === 'Enter' && !e.shiftKey && !e.metaKey && !e.ctrlKey && !e.altKey) {
          e.preventDefault();
          answerResumeHold(true);
          return;
        }
        // An @-mention at the caret: ⇥ takes the first it could be, ↵ the one it already is.
        if (mention && e.key === 'Tab' && !e.shiftKey) {
          e.preventDefault();
          const first = mention.matches[0];
          if (first) acceptMention(first);
          return;
        }
        if (mention?.exact && e.key === 'Enter' && !e.shiftKey && !e.metaKey && !e.ctrlKey && !e.altKey) {
          e.preventDefault();
          acceptMention(mention.exact);
          return;
        }
        if (e.key === 'Enter' && !e.shiftKey && !e.metaKey && !e.ctrlKey && !e.altKey) {
          e.preventDefault();
          void submit();
          return;
        }
        const top = suggestions[0];
        if (e.key === 'Tab' && top) {
          e.preventDefault();
          acceptSuggestion(top);
        }
      }}
      placeholder={ask.turns.length === 0 ? 'Ask anything…' : 'Follow up…'}
      aria-label="Ask AI"
      rows={1}
      autoFocus
      spellCheck={false}
    />
  );

  return (
    <div className="dibs-root ask-root">
      {/* The hub's Ask chip sits at the composer's left, in one row with it; the separate
          window draws the composer alone, as it always has. */}
      {leading === undefined ? (
        composer
      ) : (
        // A handle around the chip and the composer, which take their own presses — as every row
        // of chrome in the hub is (`ClipboardSurface`'s field row says how Tauri's walk goes).
        <div className="ask-fieldrow" data-tauri-drag-region="deep">
          {leading}
          {composer}
        </div>
      )}

      {mention && (
        <div className="ask-suggestions" aria-label="Attach with @">
          {MENTIONS.filter((m) => mention.matches.includes(m.kind)).map((m, i) => (
            <button
              key={m.kind}
              type="button"
              className="ask-suggestion ask-mention-hint"
              data-primary={i === 0 || undefined}
              onMouseDown={(e) => e.preventDefault()}
              onClick={() => acceptMention(m.kind)}
            >
              <kbd>@{m.kind}</kbd>
              <span className="ask-suggestion-title">{m.hint}</span>
              {i === 0 && (
                <span className="ask-suggestion-hint">
                  <kbd>⇥</kbd>
                </span>
              )}
            </button>
          ))}
        </div>
      )}

      {!mention && suggestions.length > 0 && (
        <div className="ask-suggestions" aria-label="Matching saved prompts">
          {suggestions.map((match, i) => (
            <button
              key={match.prompt.id}
              type="button"
              className="ask-suggestion"
              data-primary={i === 0 || undefined}
              onClick={() => acceptSuggestion(match)}
              title={match.prompt.template}
            >
              <kbd>{match.prompt.keyword}</kbd>
              <span className="ask-suggestion-title">{match.prompt.title}</span>
              {i === 0 && (
                <span className="ask-suggestion-hint">
                  <kbd>⇥</kbd>
                </span>
              )}
            </button>
          ))}
        </div>
      )}

      {contextPayload && (
        <ContextChip
          payload={contextPayload}
          source={selection?.appName ?? null}
          onDetach={detachContext}
        />
      )}

      {lookupOffer && (
        <LookupOffer
          providerName={providers.find((p) => p.id === lookupOffer.target.provider)?.name ?? 'your AI provider'}
          onTurnOn={() => void answerLookupOffer(true)}
          onNotNow={() => void answerLookupOffer(false)}
        />
      )}

      {resumeHold && (
        <div className="ask-lookup-offer" role="group" aria-label="Where this conversation goes">
          <p className="ask-lookup-text">{resumeHold.hold}</p>
          <div className="ask-tool-actions">
            <button type="button" className="ask-tool-allow" onClick={() => answerResumeHold(true)}>
              Send
            </button>
            <button type="button" className="ask-tool-deny" onClick={() => answerResumeHold(false)}>
              Not now
            </button>
          </div>
        </div>
      )}

      <AttachmentChips
        attachments={fittedAttachments}
        onRemove={(key) => setAttachments((current) => current.filter((a) => a.key !== key))}
      />

      {keyPrompt && (
        <KeyPrompt
          key={keyPrompt.opening}
          providerId={keyPrompt.providerId}
          providerName={keyPrompt.providerName}
          pending={keyPrompt.pending !== null || (keyPrompt.fromSend && input.trim() !== '')}
          replacing={keyPrompt.replacing}
          onSave={saveKey}
          onCancel={dismissKeyPrompt}
        />
      )}

      {ask.turns.length === 0 ? (
        <EmptyState
          recents={recents}
          prompts={prompts}
          resolved={resolved}
          loading={loading}
          setup={setup}
          onAddKey={openKeyPrompt}
          onResume={(id) => void resumeConversation(id)}
          onUsePrompt={(prompt) => {
            setInput(`${prompt.keyword} `);
            focusComposer();
          }}
          onOpenModels={() => toggleOverlay('models')}
          onOpenHistory={() => toggleOverlay('history')}
        />
      ) : (
        <AnswerLinks.Provider value={answerLinks}>
          <Thread
            turns={ask.turns}
            streaming={streaming}
            providers={providers}
            onKey={openKeyPrompt}
            onRetry={ask.retry}
            onDecide={ask.decide}
            onCite={openCitation}
          />
        </AnswerLinks.Provider>
      )}

      {/* A handle, as the hub's footers are, around the model button. Alone in the `ask` window
          it is the only one — and an undecorated window with none cannot be moved at all. */}
      <div className="dibs-footer ask-footer" data-tauri-drag-region="deep">
        <button
          type="button"
          className="ask-footer-model"
          onClick={() => toggleOverlay('models')}
          title="Change provider and model (⌘M)"
        >
          {resolved ? (
            <>
              <span className="ask-footer-model-name">{resolved.model.label}</span>
              <span className="ask-footer-model-provider">{resolved.provider.name}</span>
              {resolved.model.local && (
                <span className="ask-badge-local" title="Served from this machine — nothing leaves it">
                  Local
                </span>
              )}
            </>
          ) : (
            <span className="ask-footer-model-name">{loading ? 'Loading…' : 'No model'}</span>
          )}
        </button>

        <span className="ask-footer-hints">
          {streaming ? (
            <>
              <kbd>esc</kbd> stop
            </>
          ) : ask.turns.length > 0 ? (
            <>
              <kbd>↵</kbd> follow up · <kbd>⌘C</kbd> copy · <kbd>⌘⇧C</kbd> new clip · <kbd>⌘N</kbd> new
            </>
          ) : (
            <>
              <kbd>↵</kbd> send · <kbd>⌘M</kbd> model · <kbd>⌘Y</kbd> history
            </>
          )}
        </span>
      </div>

      {overlay === 'models' && (
        <ModelPicker
          providers={providers}
          current={choice}
          onPick={pickModel}
          onKey={openKeyPrompt}
          onRefresh={() => void refreshProviders({ force: true })}
          refreshing={refreshing}
        />
      )}
      {overlay === 'history' && (
        <HistoryPanel
          initial={recents}
          onResume={(id) => void resumeConversation(id)}
          deleteAccel={deleteAccel}
          onDelete={deleteConversationRow}
        />
      )}
      {(overlay === 'clip' || overlay === 'note' || overlay === 'vault') && (
        <MentionPicker
          kind={overlay}
          sort={settingsView(settingsRef.current).sortBy()}
          onAttach={attach}
          onRefused={(message) => {
            setOverlay(null);
            focusComposer();
            notify(message, 'error');
          }}
        />
      )}

      {linkToConfirm && (
        <LinkConfirm
          url={linkToConfirm.url}
          onOpen={() => {
            const { open } = linkToConfirm;
            setLinkToConfirm(null);
            open();
          }}
          onCopy={() => {
            answerLinks.copy(linkToConfirm.url);
            setLinkToConfirm(null);
          }}
          onCancel={() => {
            setLinkToConfirm(null);
            focusComposer();
          }}
        />
      )}

      {toast && (
        <Toast
          message={toast.message}
          variant={toast.variant}
          action={toast.action}
          // Long enough to reach the button: 2.5 s is a confirmation's, not an offer's.
          durationMs={toast.action ? ACTION_TOAST_MS : undefined}
          onDismiss={() => setToast(null)}
        />
      )}
    </div>
  );
}
