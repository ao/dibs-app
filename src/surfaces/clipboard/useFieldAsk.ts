/**
 * Asking from the one field: ⌘↵ on any row, ↵ on the Ask row, and the one-key verbs, each into a
 * card at the top of All.
 *
 * ## What it is, and what it reuses
 *
 * A second `useAsk` — the Ask tab's own hook, so the card gets `turnId` matching, the heartbeat
 * and its watchdog, cancel and the pre-flight rejection exactly as Ask has them. What is new is
 * only what the field needs around it: the rows it may take along, the model, the card's keymap,
 * and the handover to the Ask tab (⌘J).
 *
 * ## ⌘↵: ask, or attach (0.3.0)
 *
 * The owner's rule is "nothing is sent until ↵". So ⌘↵ on a row with anything but a plain
 * question in the field — nothing, `saf` on Safari, "convert to json" on a clip, a path on a file —
 * **attaches** it: the card opens *composing*, the row a removable chip on it, and nothing sent.
 * **What was typed is kept**, selected, as the card's question (the bug hunt's I1): a request is
 * then asked about the row on ↵, and a search that found the row is replaced by the first key
 * typed. Only a path is cleared — it is where a file was found, never a question. ↵ on the
 * Selection row attaches it the same way (I5). More ⌘↵-attaches add chips, up to [`MAX_CHIPS`].
 * ↵ with a question sends it with the chips, composed as Ask composes its @-chips
 * (`attachments.ts`); ↵ with nothing typed says what to do; ⎋ drops them; ⌫ in the empty field
 * takes the last one off; typing is the question, so it does not take the card away. With a
 * **question** in the field — it ends with "?" or starts with a question word — ⌘↵ sends, as it
 * always has. The judgement is `askOrAttach.ts`'s, a pure function with its own corpus.
 *
 * Every chip that Rust reads — a clip, a vault note — is **read again at ↵** (the bug hunt's #2):
 * a clip hidden after it was attached (⌥S reaches the list under a composing card) is refused
 * there, and its chip says so; the question goes without it. A new opening of the panel takes a
 * selection chip off a composing card (#10): it was the last app's.
 *
 * ## Nothing leaves without being asked — each part of it
 *
 * - **The question** goes on ⌘↵ with a question, on ↵ on a composing card, or on ↵ / one click
 *   on the Ask row once the user has chosen it — moved to it, or forced it first with `? `. A
 *   cursor that is merely resting on it (it is the only row while the sources land) does not
 *   count. A second click of a double-click is not a second ask (`UnifiedList`).
 * - **A row** rides along with a question only when the user moved the cursor to it this query,
 *   it is plainly what the query asks for (`fieldIntent.plainlyAbout`), or it is already a chip.
 *   Otherwise the question goes without it and the card offers it: "⌘↵ again to include …".
 *   Whatever rides along is on the card's chip, counted as sent and clipped to
 *   `ai.contextCharLimit` (`contextToSend`, `fitAttachments`). A hidden clip never does; nor an
 *   image or a file clip, which carry no text (`actions::carries_text`).
 * - **What a chip sends is what Rust read**: a clip's whole text and a vault note through
 *   `ask_attachment` (which refuses a hidden clip and a private note), a note's body, a file
 *   through `ask_attachment` too (refused by name until the stream that adds files lands — the
 *   chip then says why and the question goes without it). An application is the few facts this
 *   side holds about it; the Selection row is what Rust read behind its own gates
 *   (`ask_selection`). A shell run is the `!` scope's to ask about, with its own ⌘↵.
 * - **The provider** is the one saved for Ask (`ai.defaultProvider`, and `ai.defaultModel` when
 *   one is set). Ask's tab falls back to any provider with a key; the field does not — a question
 *   typed into a search box must not go somewhere the user did not choose. The card names the
 *   model before anything is sent.
 * - **Ask AI off** sends nothing: ⌘↵ puts the cursor on the Ask row, which opens the Ask tab's
 *   own card, as ⌘5 does; it never attaches either, since the chip could go nowhere.
 *
 * Everything else that touches the card takes it away — typing (except into a composing card), ⎋,
 * a hide (`surface:hidden`), the switch going off, Erase everything (`conversations:erased`) — and
 * a running answer is stopped at Rust with it.
 *
 * ## The one-key verbs (⌘⇧R, ⌘⇧S, ⌘⇧T)
 *
 * Rewrite, summarise, translate the row under the cursor (`aiVerbs.ts` says which row and which
 * text). Streamed into the same card through `useAsk.send`'s verb option — `ask_verb` rather than
 * `ask_send` — so it is stopped, watched and pasted exactly as an answer is. The card names what
 * Rust titled it ("Translation into French") and who answered; ⌘C keeps it **as a new clip**
 * (`push_clip`), because a rewrite is something to keep, not only to paste once. A refusal with a
 * door (the translation languages not downloaded) is said on the card, with the button — and ↵ —
 * that opens System Settings there. When Rust worked on only the start of the text (Apple's
 * model takes about 4,096 tokens), the card says so before ↵ replaces a whole selection with it.
 * "Kept as a new clip" is said once capture has recorded it (`clip:added`), not before: capture
 * may be paused, or the app in front one Dibs ignores, and then the text is on the board only.
 *
 * ## What ↵ pastes
 *
 * What the card drew (`answerText`), not the model's source; never while the card's error
 * boundary stands in for it; and, for an answer longer than the card, only on a second ↵ — the
 * first scrolls to the end and says that all of it, the part out of view too, will go.
 *
 * ## ⌘J: the thread goes to the Ask tab, still streaming if it is
 *
 * `ask_send` sends what it is handed and a turn is kept for ⌘Y only once it ends (`ai::kept`), so
 * the card's thread — its streaming turn above all — *is* the conversation.
 * ⌘J hands it over whole (`useAsk.release` → `adopt`), at the moment the Ask tab can hear its
 * events (`AskSurface.takeThread`), so an answer still arriving keeps arriving there. Not a verb's
 * card, whose prompt is Rust's and not the thread's, and not a composing card, which has asked
 * nothing yet: each says so.
 */
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import type { LatchedTarget, ToolCard } from '@dibs/api';
import { contextToSend, type ContextPayload } from '../ask/context';
import type { Clip } from '@dibs/api';
import { askAttachment, askOpenSettingsPane, errorMessage, pushClip } from '../ask/askIpc';
import { ASK_SETTINGS, CONTEXT_CHAR_LIMIT_FALLBACK, intSetting } from '../ask/askSettings';
import { chipKey, fitAttachments, type AttachedItem, type Attachment, type AttachmentKind, type VaultRef } from '../ask/attachments';
import { savedChoice as sharedSavedChoice, type AskDoor, type SavedChoice } from '../ask/savedChoice';
import { loadProviderCatalogue } from '../ask/providerCatalogue';
import type { AiProviderInfo, AskError, AskVerb, AskVerbSource, ModelChoice, SystemSettingsPane } from '../ask/types';
import { useAsk, type ThreadHandoff } from '../ask/useAsk';
import type { AnswerLinkHandlers } from '../ask/Markdown';
import type { Citation } from '../ask/citations';
import { NOTE_LINK } from '../ask/links';
import { onDibsEvent } from '../../ipc/events';
import { pasteableAnswer } from './answerText';
import { copyText } from './clipboardIpc';
import { isImeKeystroke } from './accelerator';
import { isAskChord } from './keymap/askChord';
import { askOrAttach, canRideAlong, looksLikePath, subjectOf } from './askOrAttach';
import { verbTarget, verbWhileAskIsOff } from './aiVerbs';
import { askIntent, plainlyAbout } from './fieldIntent';
import { clipLabel, clipSecret, clipUncertain, previewIsPartial } from './format';
import { fileAttachment } from './files/filesIpc';
import { getNote } from './notesIpc';
import type { Row } from './rows';
import { selectionTitle } from './selection';

/** What rides along with the question, as the chip shows it — one row, by the pre-0.3.0 route. */
export interface FieldContext {
  readonly kind: 'clip' | 'note' | 'vault';
  readonly id: string;
  /** The chip's label, and the `Context from …` line in the message. */
  readonly source: string;
  /** Exactly what will be sent; `null` while a note's body is still being read. */
  readonly payload: ContextPayload | null;
  /** A vault context carries no text in the webview, only the count the settled chip displays. */
  readonly vaultPayload?: Pick<ContextPayload, 'chars' | 'totalChars' | 'truncated'>;
  /** A vault context crosses Ask IPC only as this identity. */
  readonly vaultRef?: VaultRef;
}

/** The kinds a ⌘↵ chip holds — every `AttachmentKind` but `recent`, which only `@` names. */
export type FieldChipKind = Exclude<AttachmentKind, 'recent'>;

/** A row attached with ⌘↵ (or ↵ on the Selection row): a chip on the card. */
export interface FieldChip {
  readonly key: string;
  readonly kind: FieldChipKind;
  /** Its identity within its kind — the same row twice is one chip. */
  readonly id: string;
  /** What the chip says it is. */
  readonly label: string;
  /** Exactly what will be sent, as Rust read it; `null` while it is being read, or refused. */
  readonly attachment: Attachment | null;
  /** Why it will not go, when reading it was refused — said on the chip. */
  readonly refused: string | null;
  /**
   * Not read yet, on purpose, and what ↵ will do about it — a file whose contents are in the
   * cloud (`FileHit.dataless`): reading it downloads it, which Dibs does only once the question
   * is asked (`ask_attachment` with `download`), and never on ⌘↵ alone.
   */
  readonly pending: string | null;
  /** A vault note's heading and root identity, for the read again at ↵. */
  readonly heading?: string | null;
  readonly vaultId?: import('@dibs/api/generated/VaultId').VaultId;
}

/**
 * Why the clip under the cursor does not go with a question, or `null` when its text may: hidden,
 * one Rust will not send (`clipUncertain`, whose question `ask_send` would refuse whole), or with
 * no text to send.
 */
export function withheldClip(clip: Clip): string | null {
  if (clipSecret(clip)) return 'Hidden clips are never sent, so this one was left out.';
  if (clipUncertain(clip)) return 'This clip came from a password manager or was marked private by its app, or was made from such a clip, so it was left out.';
  if (!carriesText(clip.kind)) return `${clip.kind === 'image' ? 'An image' : 'A file'} has no text to send, so it was left out.`;
  return null;
}

/** What a one-key verb's card is about. */
export interface FieldVerb {
  readonly verb: AskVerb;
  /** Rust's title once it has started ("Translation into French"); the verb's own until then. */
  readonly title: string;
  /** What it works on, as the card names it. */
  readonly sourceLabel: string;
  /** Answered on this Mac. */
  readonly onDevice: boolean;
  /** How much of the source Rust worked on, once it has said (`AskVerbStarted.chars`). */
  readonly chars: number | null;
  /** Rust worked on only the start of it — said on the card, so ↵ is not a silent partial paste. */
  readonly truncated: boolean;
}

/** A refusal that has a way to fix it: the sentence, and the pane of System Settings that does. */
export interface FieldDoor {
  readonly pane: SystemSettingsPane;
  readonly label: string;
}

export type FieldStage =
  /** Rows attached with ⌘↵ and nothing asked yet: ↵ with a question sends them. */
  | 'composing'
  /** Reading a note, resolving the model: nothing has left the Mac. */
  | 'preparing'
  /** `ask_send` (or `ask_verb`) is in flight. */
  | 'sending'
  /** Sent: the answer, or its failure, is the thread's. */
  | 'asked'
  /** Nothing was sent, and `blocked` says why. */
  | 'blocked';

export interface FieldCard {
  /** Which ask this is, so a preparation the user has since dismissed sends nothing. */
  readonly seq: number;
  readonly question: string;
  /** The field as it was when the card opened. Any change to it dismisses the card — unless composing. */
  readonly fieldText: string;
  readonly context: FieldContext | null;
  /** The rows attached with ⌘↵, in the order they were. */
  readonly chips: readonly FieldChip[];
  /** Why the selected row was not attached, said on the card rather than silently. */
  readonly withheld: string | null;
  /** A row the user did not choose, left out and offered: ⌘↵ again takes it along. */
  readonly offered: { readonly row: Row; readonly label: string } | null;
  /** Who answers — "Claude Opus 5 · Anthropic" — known before anything is sent. */
  readonly via: string | null;
  readonly stage: FieldStage;
  readonly blocked: string | null;
  /** Beside `blocked`: the System Settings pane that fixes it, when there is one. */
  readonly door: FieldDoor | null;
  /**
   * Beside `blocked`: who would make a translation this Mac cannot — "Claude Opus 5 · Anthropic"
   * — and ↵ is the explicit yes (`ask_verb` with `viaModel`). Nothing is sent before it.
   */
  readonly offer: string | null;
  /** A one-key verb's card, or `null` for a question's. */
  readonly verb: FieldVerb | null;
  /** ⌘J was pressed and the Ask tab has not taken the thread yet. */
  readonly handingOff: boolean;
  /** ↵ was pressed on an answer longer than the card: the next ↵ pastes all of it. */
  readonly confirmPaste: boolean;
}

export interface FieldAnswer {
  readonly text: string;
  readonly streaming: boolean;
  readonly error: AskError | null;
  readonly stopped: boolean;
  /** The turn's wire name, which `paste_text` names (`ThreadTurn.wireTurnId`). */
  readonly turnId: string | null;
  /**
   * What the model looked up or asked to do this turn (`ai:tool`), drawn on the card as Ask
   * draws them: what was sent, and an ask-first write's Allow/Don't — without which a write the
   * model asked for from the field would wait, unanswerable, until it timed out.
   */
  readonly tools: readonly ToolCard[];
}

const NO_ANSWER: FieldAnswer = { text: '', streaming: false, error: null, stopped: false, turnId: null, tools: [] };

/**
 * The most chips one question takes. Five is enough to compare a handful of things and few enough
 * that every chip stays readable on the card — and that `ai.contextCharLimit`, shared among them,
 * leaves each a useful share.
 */
export const MAX_CHIPS = 5;

export interface FieldAskOptions {
  /** `ai.enabled`. */
  readonly aiEnabled: boolean;
  /**
   * A citation chosen in the card's answer or a tool card — the hub's own door, which opens a
   * vault note in Obsidian. `false` when it did not take it (a clip, a Dibs note), and the card
   * says where it can be opened.
   */
  readonly openCitation?: (citation: Citation) => boolean;
  /** Give the keyboard back to the search field — after the link question closes. */
  readonly refocus?: () => void;
  /** The settings as `get_settings` answered them — the model choice and the context limit. */
  readonly settings: Readonly<Record<string, unknown>>;
  /** What is in the field now. */
  readonly fieldText: string;
  /** What this query has been latched to, for "plainly what it asks for". */
  readonly latches: readonly LatchedTarget[];
  /** Whether the Ask tab is showing — where a handed-over thread is waiting to be taken. */
  readonly onAskTab: boolean;
  readonly notify: (message: string, variant?: 'info' | 'error') => void;
  /**
   * ↵ on a finished answer: the text to paste, as drawn, and the turn it is the answer of —
   * Rust pastes only text drawn from a turn it finished (`paste_text`).
   */
  readonly pasteAnswer: (text: string, turnId: string) => void;
  /** ⌘C on an answer: the text to copy, as drawn. */
  readonly copyAnswer: (text: string) => void;
  /** ⌘J with a thread: the host hands `take` to the Ask tab (`AskSurface.takeThread`) and shows it. */
  readonly openThread: (take: () => ThreadHandoff | null) => void;
  /**
   * The question, and what it is about, into the Ask tab — its composer, or with Ask AI off its
   * card with the question waiting. ⌘5's door: nothing is sent and no setting changes.
   */
  readonly openQuestion: (question: string, context: FieldContext | null) => void;
  /** ⌘↵ with Ask AI off: put the cursor on the Ask row, which opens Ask. */
  readonly selectAskRow: () => void;
  /**
   * Empty the field, as ⌘↵ attaching a row with nothing kept does — a path, the search that found
   * a file, is spent.
   */
  readonly clearField: () => void;
  /**
   * Select all of the field, as ⌘↵ attaching a row with what was typed kept does: it is the
   * question, and typing replaces it.
   */
  readonly selectField?: () => void;
}

export interface UseFieldAsk {
  readonly card: FieldCard | null;
  readonly answer: FieldAnswer;
  /** The card's scrolling body, so ↑ ↓ can read a long answer without leaving the field. */
  readonly bodyRef: React.RefObject<HTMLDivElement | null>;
  /**
   * ⌘↵ in All, on the row under the cursor: attach it, or ask the field's question
   * (`askOrAttach`). `moved`: the user put the cursor there this query, which is what lets the
   * row ride along with a question.
   */
  readonly askFrom: (row: Row | undefined, moved: boolean) => void;
  /** ↵ on the Selection row: a chip on the card, nothing sent. */
  readonly attach: (row: Row) => void;
  /** A chip's ✕. */
  readonly removeChip: (key: string) => void;
  /** ⌘⇧R / ⌘⇧S / ⌘⇧T on the row under the cursor (`aiVerbs.ts`). */
  readonly runVerb: (verb: AskVerb, row: Row | undefined) => void;
  /** The door on a blocked card: open System Settings there. */
  readonly openDoor: () => void;
  /** The offer on a blocked card: make the translation with the model it names. */
  readonly acceptOffer: () => void;
  /**
   * ↵ or a click on the Ask row. `moved`: the user put the cursor on it this query (a click
   * does), which — or a forcing `? ` — is what lets ↵ act on it at all.
   */
  readonly activateAskRow: (row: Extract<Row, { type: 'ask' }>, moved: boolean) => void;
  /** ⎋, a hide, a typed character: the card goes, and a running answer is stopped. */
  readonly dismiss: () => void;
  /** For `AskSurface.takeThread`: the thread, released, or `null` if there is none to give. */
  readonly release: () => ThreadHandoff | null;
  /**
   * The card's keymap, which replaces All's while the card is up — except a composing card's,
   * which takes only its own keys and answers `false` for the rest, so the list's keys (↑ ↓, ⌘↵ on
   * another row) still reach the list.
   */
  readonly onKeyDown: (event: KeyboardEvent) => boolean;
  /** The user's Allow or Don't on an ask-first tool call drawn on the card (`useAsk.decide`). */
  readonly decide: (approvalId: string, approved: boolean) => void;
  /**
   * A link in the answer, waiting to be seen whole before it opens (`ask/LinkConfirm`) — the
   * Ask tab's own step, so a model's address cannot carry what it saw anywhere on one click.
   * `null` when none is.
   */
  readonly linkConfirm: FieldLinkConfirm | null;
  /** What a link in the answer does when the OS will not open it, and its ⌘C (`AnswerLinks`). */
  readonly links: AnswerLinkHandlers;
}

/** The link question on the card: the address, and the three ways out of it. */
export interface FieldLinkConfirm {
  readonly url: string;
  readonly open: () => void;
  readonly copy: () => void;
  readonly cancel: () => void;
}

/** ⌘↵, exactly — its home is `keymap/askChord.ts`, which Settings reads too; re-exported for the keymaps. */
export { isAskChord };

/** A ⌘<letter> chord with nothing else held, by physical key (⌥ composes `key` on a Mac). */
function commandLetter(event: KeyboardEvent, code: string): boolean {
  return event.code === code && event.metaKey && !event.shiftKey && !event.altKey && !event.ctrlKey;
}

/** A clip's text can be sent; an image's and a file's cannot (`actions::carries_text`). */
function carriesText(kind: string): boolean {
  return kind !== 'image' && kind !== 'file';
}

/** How the card names a row it left out, or a chip names the row it holds. */
function rowLabel(row: Row): string {
  switch (row.type) {
    case 'note':
      return row.note.title.trim() || 'Untitled note';
    case 'vault':
      return row.hit.title;
    case 'file':
      return row.file.name;
    case 'app':
      return row.app.title;
    case 'selection':
      return selectionTitle(row.selection);
    case 'clip': {
      const clip = row.ranked.clip;
      const name = clipLabel(clip) ?? clip.previewText.replace(/\s+/g, ' ').trim();
      return name.length > 40 ? `${name.slice(0, 39)}…` : name;
    }
    default:
      return '';
  }
}

/** Where the field's card sends a user to fix what Ask is missing: ⌘J, to the Ask tab. */
const FIELD_DOOR: AskDoor = {
  joiner: '. ',
  choose: '⌘J opens Ask to choose one.',
  addKey: '⌘J opens Ask to add one.',
  chooseModel: '⌘J opens Ask to choose a model.',
};

/** The provider and model the user saved for Ask — and nothing else — or why there is none. */
export function savedChoice(
  providers: readonly AiProviderInfo[],
  settings: Readonly<Record<string, unknown>>,
): SavedChoice {
  return sharedSavedChoice(providers, settings, FIELD_DOOR);
}

/** The verb's own name on its card until Rust titles it, and in the thread's user turn. */
const VERB_TITLE: Readonly<Record<AskVerb, string>> = {
  rewrite: 'Rewrite',
  summarise: 'Summary',
  translate: 'Translation',
};

/** The words on a door's button, by the pane it opens. */
const DOOR_LABEL: Readonly<Record<SystemSettingsPane, string>> = {
  appleIntelligence: 'Open Apple Intelligence settings',
  translationLanguages: 'Open Translation Languages settings',
};

/** How far ↑ and ↓ scroll the answer, and ⇟ ⇞. */
const LINE_PX = 40;
const PAGE_FRACTION = 0.85;

/** Whether the card's body holds more than it shows. */
function overflows(body: HTMLElement): boolean {
  return body.scrollHeight > body.clientHeight + 1;
}

/** One item as a chip sends it, from text this side holds. */
function item(label: string, text: string, detail: string | null, truncated = false): AttachedItem {
  return { cite: '', label, detail, text, chars: text.length, truncated };
}

/** A chip's sentence for a read that was refused: Rust's reason, and that the question goes without it. */
function goesWithout(why: string): string {
  return `${why.charAt(0).toUpperCase()}${why.slice(1).replace(/\.$/, '')}. The question goes without it.`;
}

/** What a cloud file's chip says until ↵: where it is, and that ↵ downloads it. */
export function cloudFileNote(file: { readonly cloud?: string }): string {
  return `In ${file.cloud ?? 'the cloud'}, not on this Mac — ↵ downloads it to ask.`;
}

/** A file read for a chip (`files::attach`): never a key or an `.env`; a placeholder only with `download`. */
async function readFileChip(chip: FieldChip, path: string, download: boolean): Promise<FieldChip> {
  try {
    const got = await fileAttachment(path, download);
    if (got === null || got.text.trim() === '') return { ...chip, pending: null, refused: goesWithout('there was nothing to read in it') };
    return { ...chip, pending: null, attachment: { key: chip.key, kind: chip.kind, label: chip.label, items: [got] }, refused: null };
  } catch (err) {
    return { ...chip, pending: null, attachment: null, refused: goesWithout(errorMessage(err)) };
  }
}

/**
 * A chip Rust gates read again, at ↵ (the bug hunt's #2): what was read at ⌘↵ is not what is sent
 * if the clip has been hidden since, or the vault note made private. Refused now, the chip says
 * why and the question goes without it; read, it sends what Rust reads now.
 */
async function readAgain(chip: FieldChip): Promise<FieldChip> {
  if (chip.attachment === null || (chip.kind !== 'clip' && chip.kind !== 'vault')) return chip;
  const attachment = chip.attachment;
  try {
    const items =
      chip.kind === 'clip'
        ? await askAttachment('clip', { id: chip.id })
        : await askAttachment('vault', {
            id: chip.id,
            vaultId: chip.vaultId,
            heading: chip.heading ?? null,
          });
    // Rust refuses what it will not send; an answer of nothing is no refusal, and what was read stands.
    return items.length === 0 ? chip : { ...chip, attachment: { ...attachment, items } };
  } catch (err) {
    return { ...chip, attachment: null, refused: goesWithout(errorMessage(err)) };
  }
}

/** A chip's identity: a vault root and relative path together name its row. */
interface ChipIdentity {
  readonly kind: FieldChipKind;
  readonly id: string;
  readonly vaultId?: import('@dibs/api/generated/VaultId').VaultId;
}

function chipIdentity(row: Row): ChipIdentity | null {
  switch (row.type) {
    case 'vault':
      return { kind: row.type, id: row.id, vaultId: row.hit.vaultId };
    case 'clip':
    case 'note':
    case 'file':
    case 'app':
    case 'selection':
      return { kind: row.type, id: row.id };
    default:
      return null;
  }
}

function sameChip(chip: FieldChip, identity: ChipIdentity): boolean {
  if (chip.kind !== identity.kind || chip.id !== identity.id) return false;
  if (identity.kind !== 'vault') return true;
  const left = chip.vaultId;
  const right = identity.vaultId;
  return (
    left?.root === right?.root &&
    left?.device === right?.device &&
    left?.inode === right?.inode
  );
}

export function useFieldAsk(options: FieldAskOptions): UseFieldAsk {
  const thread = useAsk();
  const [card, setCard] = useState<FieldCard | null>(null);
  /** A link the user clicked in the answer, shown whole before it opens (`FieldLinkConfirm`). */
  const [pendingLink, setPendingLink] = useState<{ readonly url: string; readonly open: () => void } | null>(null);
  const pendingLinkRef = useRef(pendingLink);
  pendingLinkRef.current = pendingLink;
  const bodyRef = useRef<HTMLDivElement | null>(null);

  // The options as the async preparation and the stable callbacks need them: read at the moment
  // they act, not at the render that created them.
  const optionsRef = useRef(options);
  optionsRef.current = options;
  const cardRef = useRef(card);
  cardRef.current = card;
  const seqRef = useRef(0);
  /** Each chip being read, by key, so a send waits for what its chips will carry. */
  const chipReads = useRef(new Map<string, Promise<FieldChip>>());
  /**
   * The last verb run, for the yes to its card's offer (`acceptOffer`) — with the provider and model
   * it was asked with, which the offer names: the yes goes there, not to whatever Ask has saved by
   * the time ↵ is pressed.
   */
  const lastVerbRef = useRef<{
    verb: AskVerb;
    target: { readonly source: AskVerbSource; readonly label: string };
    choice: ModelChoice | null;
  } | null>(null);

  const { reset: resetThread, release: releaseThread, send } = thread;

  const dismiss = useCallback(() => {
    // Any preparation still in flight belongs to a card that is gone, and must send nothing.
    seqRef.current += 1;
    // `reset` stops a streaming turn at Rust; a finished one costs nothing to forget.
    resetThread();
    setPendingLink(null);
    chipReads.current.clear();
    cardRef.current = null;
    setCard(null);
  }, [resetThread]);

  const update = useCallback((seq: number, change: (card: FieldCard) => FieldCard) => {
    setCard((current) => {
      const next = current?.seq === seq ? change(current) : current;
      cardRef.current = next;
      return next;
    });
  }, []);

  const block = useCallback(
    (seq: number, why: string) => {
      if (seqRef.current !== seq) return;
      update(seq, (current) => ({ ...current, stage: 'blocked', blocked: why }));
    },
    [update],
  );

  /** A fresh card, replacing whatever was up. */
  const open = useCallback(
    (fields: Partial<FieldCard> & Pick<FieldCard, 'question' | 'stage'>): number => {
      seqRef.current += 1;
      const seq = seqRef.current;
      // A new card is a new thread; an answer still streaming into the old one is stopped
      // rather than left running out of sight.
      resetThread();
      setPendingLink(null);
      const next: FieldCard = {
        seq,
        fieldText: optionsRef.current.fieldText,
        context: null,
        chips: [],
        withheld: null,
        offered: null,
        via: null,
        blocked: null,
        door: null,
        offer: null,
        verb: null,
        handingOff: false,
        confirmPaste: false,
        ...fields,
      };
      cardRef.current = next;
      setCard(next);
      return seq;
    },
    [resetThread],
  );

  /**
   * A chip for this row, and its text read in the background — a clip and a vault note by Rust
   * (`ask_attachment`), a note's body, a file. Kept in `chipReads` until a send takes it; the
   * card's copy is updated when it lands, if the card is still the one it was made for.
   */
  const makeChip = useCallback(
    (row: Row, seqOf: () => number): FieldChip | null => {
      const identity = chipIdentity(row);
      if (identity === null) return null;
      const key = chipKey(identity.kind);
      const label = rowLabel(row);
      const chip: FieldChip = {
        key,
        kind: identity.kind,
        id: identity.id,
        label,
        attachment: null,
        refused: null,
        pending: null,
        ...(row.type === 'vault'
          ? { heading: row.hit.heading ?? null, vaultId: row.hit.vaultId }
          : {}),
      };
      const done = (attachment: Attachment | null, refused: string | null): FieldChip => ({ ...chip, attachment, refused });
      const as = (items: AttachedItem[]): Attachment => ({ key, kind: identity.kind, label, items });

      // The two this side already holds whole: no round trip, and nothing to wait for.
      if (row.type === 'app') {
        const lines = [`Application: ${row.app.title}`, ...(row.app.alias ? [`Also known as: ${row.app.alias}`] : [])];
        return done(as([item(row.app.title, lines.join('\n'), null)]), null);
      }
      if (row.type === 'selection') {
        const { selection } = row;
        return done(as([item(label, selection.text, selection.appName, selection.truncated)]), null);
      }

      // A file in the cloud is not read now: that would download it on ⌘↵, before anything was
      // asked. The chip says so, and ↵ downloads it (`ask`).
      if (row.type === 'file' && row.file.dataless === true) return { ...chip, pending: cloudFileNote(row.file) };

      const said = goesWithout;
      const read: Promise<FieldChip> = (async (): Promise<FieldChip> => {
        try {
          if (row.type === 'clip') {
            const items = await askAttachment('clip', { id: row.id });
            return items.length === 0 ? done(null, said('there was nothing to read in it')) : done(as(items), null);
          }
          if (row.type === 'note') {
            const note = await getNote(row.id);
            const body = note?.body ?? '';
            return body.trim() === ''
              ? done(null, said('this note is empty'))
              : done(as([{ ...item(label, body, null), cite: `${NOTE_LINK}${row.id}` }]), null);
          }
          if (row.type === 'vault') {
            const items = await askAttachment('vault', {
              id: row.hit.path,
              vaultId: row.hit.vaultId,
              heading: row.hit.heading ?? null,
            });
            return items.length === 0 ? done(null, said('there was nothing to read in it')) : done(as(items), null);
          }
          if (row.type === 'file') return await readFileChip(chip, row.file.path, false);
          return done(null, said('it is not something Ask can attach'));
        } catch (err) {
          return done(null, said(errorMessage(err)));
        }
      })();
      const seqAtStart = seqOf();
      chipReads.current.set(key, read);
      void read.then((settled) => {
        if (seqRef.current !== seqAtStart) return;
        update(seqAtStart, (current) => ({
          ...current,
          chips: current.chips.map((candidate) => (candidate.key === key ? settled : candidate)),
        }));
      });
      return chip;
    },
    [update],
  );

  /** Ask `question`, taking `row` along — the caller has decided it may — and any chips. */
  const ask = useCallback(
    (question: string, row: Row | undefined, offered: FieldCard['offered'], carried: readonly FieldChip[] = []) => {
      const opts = optionsRef.current;
      const limit = intSetting(
        opts.settings as Record<string, unknown>,
        ASK_SETTINGS.contextCharLimit,
        CONTEXT_CHAR_LIMIT_FALLBACK,
      );
      let context: FieldContext | null = null;
      let withheld: string | null = null;
      let chips: readonly FieldChip[] = carried;
      // With chips on the card, a row that rides along is one more chip, composed as they are; on
      // its own, a clip, a note or a vault note goes by the route it always has (`context`).
      const asChip = chips.length > 0 || row?.type === 'file' || row?.type === 'app' || row?.type === 'selection';
      if (row?.type === 'clip') {
        const clip = row.ranked.clip;
        const leftOut = withheldClip(clip);
        if (leftOut !== null) {
          withheld = leftOut;
          row = undefined;
        } else if (!asChip && clip.previewText.trim() !== '') {
          const source = clipLabel(clip) ?? 'Clipboard';
          context = {
            kind: 'clip',
            id: clip.id,
            source,
            payload: contextToSend(
              { text: clip.previewText, appName: source, bundleId: null, truncated: previewIsPartial(clip) },
              limit,
            ),
          };
        }
      } else if (row?.type === 'note' && !asChip) {
        context = { kind: 'note', id: row.id, source: row.note.title.trim() || 'Untitled note', payload: null };
      } else if (row?.type === 'vault' && !asChip) {
        context = { kind: 'vault', id: row.hit.path, source: row.hit.title, payload: null };
      }

      const seq = open({ question, stage: 'preparing', context, withheld, offered, chips: [] });
      if (asChip && row !== undefined) {
        const already = chipIdentity(row);
        const known = already !== null && chips.some((chip) => sameChip(chip, already));
        const extra = known ? null : makeChip(row, () => seq);
        if (extra !== null) chips = [...chips, extra];
      }
      update(seq, (current) => ({ ...current, chips }));

      void (async () => {
        try {
          // The model first: it is what the card names before anything is read or sent.
          const providers = await loadProviderCatalogue();
          if (seqRef.current !== seq) return;
          const saved = savedChoice(providers, optionsRef.current.settings);
          if ('blocked' in saved) {
            block(seq, saved.blocked);
            return;
          }
          update(seq, (current) => ({ ...current, via: saved.via }));

          let attached = context;
          if (attached?.kind === 'clip') {
            // Rust's word on the clip now, not the row's when it was drawn: a clip offered on the
            // card ("⌘↵ again to include …") and hidden since is refused here, as a chip's is.
            const refused = await askAttachment('clip', { id: attached.id }).then(
              () => null,
              (err: unknown) => errorMessage(err),
            );
            if (seqRef.current !== seq) return;
            if (refused !== null) {
              attached = null;
              update(seq, (current) => ({ ...current, context: null, withheld: `${refused.replace(/\.$/, '')}, so this one was left out.` }));
            }
          } else if (attached?.kind === 'note') {
            const note = await getNote(attached.id);
            if (seqRef.current !== seq) return;
            const body = note?.body ?? '';
            attached =
              body.trim() === ''
                ? null
                : {
                    ...attached,
                    payload: contextToSend(
                      { text: body, appName: attached.source, bundleId: null, truncated: false },
                      limit,
                    ),
                  };
            const settled = attached;
            update(seq, (current) => ({ ...current, context: settled }));
          } else if (attached?.kind === 'vault') {
            // Rust reads the note from its file: a note marked private is refused, and a passage
            // that looks like a credential is left out (`ask_attachment`, `Vault::attachment`).
            // Refused, the question goes alone and the card says why, as for a hidden clip.
            const vaultRow = row?.type === 'vault' ? row : null;
            const read = await askAttachment('vault', {
              id: attached.id,
              vaultId: vaultRow?.hit.vaultId,
              heading: vaultRow?.hit.heading ?? null,
            }).then(
              (items) => items[0] ?? null,
              (err: unknown) => {
                const why = errorMessage(err);
                update(seq, (current) => ({ ...current, withheld: `${why.charAt(0).toUpperCase()}${why.slice(1)}. The question went alone.` }));
                return null;
              },
            );
            if (seqRef.current !== seq) return;
            attached =
              read?.contentKind !== 'vault' || read.chars === 0
                ? null
                : {
                    ...attached,
                    vaultRef: {
                      ...read.reference,
                      maxChars: Math.min(read.chars, limit),
                      presentation: 'context',
                    },
                    vaultPayload: {
                      chars: Math.min(read.chars, limit),
                      totalChars: read.chars,
                      truncated: read.truncated || read.chars > limit,
                    },
                    payload: null,
                  };
            const settled = attached;
            update(seq, (current) => ({ ...current, context: settled }));
          }

          // A cloud file is downloaded now, and only now: the question is asked, and a provider
          // is there to take it (`readFileChip`, `ask_attachment` with `download`).
          if (chips.some((chip) => chip.pending !== null)) {
            update(seq, (current) => ({
              ...current,
              chips: current.chips.map((chip) => (chip.pending === null ? chip : { ...chip, pending: 'Downloading…' })),
            }));
          }
          // The chips as they will be sent: each read, then fitted together to the limit, so a
          // chip says what goes and not what was asked for (`fitAttachments`).
          const settledChips = await Promise.all(
            chips.map(async (chip) =>
              readAgain(
                chip.attachment !== null || chip.refused !== null
                  ? chip
                  : chip.pending !== null && chip.kind === 'file'
                    ? await readFileChip(chip, chip.id, true)
                    : await (chipReads.current.get(chip.key) ?? chip),
              ),
            ),
          );
          if (seqRef.current !== seq) return;
          const going = settledChips.flatMap((chip) => (chip.attachment === null ? [] : [chip.attachment]));
          const fitted = fitAttachments(
            going,
            limit - (attached?.payload?.chars ?? attached?.vaultRef?.maxChars ?? 0),
          );
          const fittedChips = settledChips.map((chip) => ({
            ...chip,
            attachment: chip.attachment === null ? null : fitted.find((a) => a.key === chip.key) ?? chip.attachment,
          }));
          for (const chip of chips) chipReads.current.delete(chip.key);
          update(seq, (current) => ({ ...current, chips: fittedChips, stage: 'sending' }));

          await send(question, {
            provider: saved.choice.provider,
            model: saved.choice.model,
            context: attached?.payload?.text ?? null,
            contextSource: attached?.source ?? null,
            contextTruncated: attached?.payload?.truncated ?? false,
            // The clip's link, in the context's header (`composeUserContent`): what Rust reads to
            // refuse it at the send, to name the answer's sources, and to take it out of the kept
            // conversation when it is hidden — without it, hiding the clip left its text in ⌘Y (the
            // bug hunt). Rust takes the link out of what the provider is sent.
            contextClipId: attached?.kind === 'clip' ? attached.id : null,
            contextVault: attached?.kind === 'vault' ? attached.vaultRef ?? null : null,
            attachments: fitted,
          });
          // A rejection is already on the thread (`useAsk.send` renders it), and the card draws
          // the thread — so from here the card only has to say it is no longer sending.
          update(seq, (current) => ({ ...current, stage: 'asked' }));
        } catch (err) {
          block(seq, `Could not ask: ${errorMessage(err)}`);
        }
      })();
    },
    [block, makeChip, open, send, update],
  );

  /**
   * A chip on the composing card — opening one if none is up — and the field kept, selected, as its
   * question (`keep`), or emptied for one.
   */
  const attachTarget = useCallback(
    (target: Row, keep: boolean) => {
      const opts = optionsRef.current;
      const identity = chipIdentity(target);
      if (identity === null) return;
      // Typed text is never thrown away (I1, I5): it is the question, selected so typing replaces it.
      const settleField = () => (keep ? opts.selectField?.() : opts.clearField());
      const current = cardRef.current?.stage === 'composing' ? cardRef.current : null;
      if (current !== null) {
        const same = current.chips.find((chip) => sameChip(chip, identity));
        if (same !== undefined) {
          opts.notify(`${same.label} is already attached — ${keep ? '↵ asks it' : 'type a question, then ↵'}.`);
          settleField();
          return;
        }
        if (current.chips.length >= MAX_CHIPS) {
          opts.notify(`${MAX_CHIPS} things are attached, the most one question takes — ↵ asks about them, ⎋ starts again.`);
          return;
        }
      }
      const seq = current?.seq ?? open({ question: '', stage: 'composing', fieldText: '' });
      const chip = makeChip(target, () => seq);
      if (chip === null) return;
      update(seq, (was) => ({ ...was, chips: [...was.chips, chip] }));
      settleField();
    },
    [makeChip, open, update],
  );

  const attach = useCallback(
    (row: Row) => {
      const opts = optionsRef.current;
      // Nothing of Ask's is live with the switch off, and a chip could go nowhere.
      if (!opts.aiEnabled) {
        opts.notify('Ask AI is off, so nothing is attached — Settings › Ask turns it on.');
        return;
      }
      // A row that cannot ride along is never a chip, and the key says why (§1.1).
      const decision = askOrAttach('', subjectOf(row));
      if (decision.action === 'nothing') {
        opts.notify(decision.why);
        return;
      }
      // ↵ never sends: whatever is typed — a question too — is kept as the card's question (I5).
      // Not a path: it is where a file was found (Ask about this on a file's actions), never a question.
      attachTarget(row, opts.fieldText.trim() !== '' && !looksLikePath(opts.fieldText));
    },
    [attachTarget],
  );

  const removeChip = useCallback(
    (key: string) => {
      const current = cardRef.current;
      if (current === null || current.stage !== 'composing') return;
      chipReads.current.delete(key);
      const chips = current.chips.filter((chip) => chip.key !== key);
      if (chips.length === 0) {
        dismiss();
        return;
      }
      update(current.seq, (was) => ({ ...was, chips }));
    },
    [dismiss, update],
  );

  /** ↵ on a composing card: the field's question, with the chips. */
  const sendComposed = useCallback(
    (question: string, row: Row | undefined, moved: boolean) => {
      const opts = optionsRef.current;
      const current = cardRef.current;
      if (current === null) return;
      if (row === undefined || !canRideAlong(subjectOf(row))) {
        // Handed over anyway, so a hidden clip under the cursor is said to have been left out.
        ask(question, row, null, current.chips);
        return;
      }
      const identity = chipIdentity(row);
      const chipped = identity !== null && current.chips.some((chip) => sameChip(chip, identity));
      const chosen = chipped || moved || plainlyAbout(row, question, opts.latches);
      if (chosen) ask(question, chipped ? undefined : row, null, current.chips);
      else ask(question, undefined, { row, label: rowLabel(row) }, current.chips);
    },
    [ask],
  );

  const askFrom = useCallback(
    (row: Row | undefined, moved: boolean) => {
      const opts = optionsRef.current;
      const { question } = askIntent(opts.fieldText);
      if (!opts.aiEnabled) {
        // Never a send, never the switch, never a chip: the Ask row is where the cursor goes, and
        // ↵ there opens Ask with the question waiting.
        if (question === '') {
          opts.notify('Type a question first — ⌘↵ asks it.');
          return;
        }
        opts.selectAskRow();
        opts.notify('Ask AI is off. ↵ on the Ask row opens Ask, where it can be turned on.');
        return;
      }
      const decision = askOrAttach(opts.fieldText, subjectOf(row));
      if (decision.action === 'nothing') {
        opts.notify(decision.why);
        return;
      }
      if (decision.action === 'attach' && row !== undefined) {
        attachTarget(row, decision.keep);
        return;
      }
      if (cardRef.current?.stage === 'composing') {
        sendComposed(question, row?.type === 'ask' ? undefined : row, moved);
        return;
      }
      if (row === undefined || row.type === 'ask') {
        ask(question, undefined, null);
        return;
      }
      // The row the cursor is on rides along only when the user put it there, or it is plainly
      // what was asked about. Otherwise the question goes alone, and the row is offered.
      const chosen = moved || plainlyAbout(row, question, opts.latches);
      if (chosen || !canRideAlong(subjectOf(row))) {
        ask(question, chosen ? row : undefined, null);
        return;
      }
      ask(question, undefined, { row, label: rowLabel(row) });
    },
    [ask, attachTarget, sendComposed],
  );

  const activateAskRow = useCallback(
    (row: Extract<Row, { type: 'ask' }>, moved: boolean) => {
      const opts = optionsRef.current;
      // The Ask row is last, but it is also the *only* row while nothing else has matched — and
      // the sources land at different times, so for a moment after a keystroke it can be under
      // a cursor nobody moved, with the calculator's answer a debounce away. ↵ there is not a
      // choice of this row, and a choice of this row is the only ↵ that may ask.
      if (!moved && !row.ask.forced) {
        opts.notify('⌘↵ asks AI — or move to the Ask row and press ↵.');
        return;
      }
      if (!opts.aiEnabled || !row.ask.enabled) {
        // ⌘5's door, exactly: the Ask tab's own card, with the question waiting.
        opts.openQuestion(row.ask.question, null);
        return;
      }
      // A click on the Ask row under a composing card asks with its chips, as ↵ there does.
      const composing = cardRef.current?.stage === 'composing' ? cardRef.current.chips : [];
      ask(row.ask.question, undefined, null, composing);
    },
    [ask],
  );

  /**
   * The verb on what it works on — once more with `viaModel` after the user said yes to a model
   * making a translation this Mac cannot (the offer on a blocked card).
   */
  const startVerb = useCallback(
    (
      verb: AskVerb,
      target: { readonly source: AskVerbSource; readonly label: string },
      viaModel: boolean,
      /** The yes to an offer: the provider and model the offer named (`lastVerbRef`). */
      offered?: ModelChoice | null,
    ) => {
      const opts = optionsRef.current;
      const run = { verb, target, choice: offered ?? null };
      lastVerbRef.current = run;
      const fieldVerb: FieldVerb = {
        verb,
        title: VERB_TITLE[verb],
        sourceLabel: target.label,
        onDevice: false,
        chars: null,
        truncated: false,
      };
      const seq = open({ question: `${VERB_TITLE[verb]}: ${target.label}`, stage: 'preparing', verb: fieldVerb });

      void (async () => {
        try {
          // The saved choice, as an ask sends it — and a translation with none still goes, to be
          // done on this Mac if Rust can (`onDevice`). With Ask off nothing reads the catalogue,
          // which Rust refuses then.
          let choice: ModelChoice | null = null;
          if (offered !== undefined) {
            // The yes to an offer: the model it named, whatever Ask has saved since.
            choice = offered;
          } else if (opts.aiEnabled) {
            const providers = await loadProviderCatalogue();
            if (seqRef.current !== seq) return;
            const saved = savedChoice(providers, optionsRef.current.settings);
            if ('blocked' in saved) {
              if (verb !== 'translate') {
                block(seq, saved.blocked);
                return;
              }
            } else {
              choice = saved.choice;
              update(seq, (current) => ({ ...current, via: saved.via }));
            }
          }
          // Kept with the run, so a yes to the offer its card may make goes where this went.
          if (lastVerbRef.current === run) run.choice = choice;
          update(seq, (current) => ({ ...current, stage: 'sending' }));
          await send(`${VERB_TITLE[verb]}: ${target.label}`, {
            provider: choice?.provider ?? '',
            model: choice?.model ?? '',
            context: null,
            verb: {
              verb,
              source: target.source,
              target: null,
              viaModel,
              onResult: (result) => {
                if (seqRef.current !== seq) return;
                if (result.started) {
                  update(seq, (current) => ({
                    ...current,
                    via: result.via,
                    verb: {
                      verb,
                      title: result.title,
                      sourceLabel: result.sourceLabel,
                      onDevice: result.onDevice,
                      chars: result.chars,
                      truncated: result.truncated,
                    },
                  }));
                  return;
                }
                update(seq, (current) => ({
                  ...current,
                  stage: 'blocked',
                  blocked: result.message,
                  door: result.settingsPane === null ? null : { pane: result.settingsPane, label: DOOR_LABEL[result.settingsPane] },
                  offer: result.offer ?? null,
                }));
              },
            },
          });
          update(seq, (current) => (current.stage === 'blocked' ? current : { ...current, stage: 'asked' }));
        } catch (err) {
          block(seq, `Could not ${verb}: ${errorMessage(err)}`);
        }
      })();
    },
    [block, open, send, update],
  );

  const runVerb = useCallback(
    (verb: AskVerb, row: Row | undefined) => {
      const opts = optionsRef.current;
      const target = verbTarget(verb, row, opts.fieldText);
      if ('refused' in target) {
        opts.notify(target.refused);
        return;
      }
      if (!opts.aiEnabled) {
        const off = verbWhileAskIsOff(verb);
        if (off !== null) {
          opts.notify(off);
          return;
        }
      }
      startVerb(verb, target, false);
    },
    [startVerb],
  );

  /** ↵ or the button on a card offering a model for a translation this Mac cannot make: yes. */
  const acceptOffer = useCallback(() => {
    const last = lastVerbRef.current;
    if (cardRef.current?.offer == null || last === null) return;
    startVerb(last.verb, last.target, true, last.choice);
  }, [startVerb]);

  const openDoor = useCallback(() => {
    const door = cardRef.current?.door;
    if (!door) return;
    askOpenSettingsPane(door.pane).catch((err: unknown) =>
      optionsRef.current.notify(`System Settings did not open: ${errorMessage(err)}`, 'error'),
    );
  }, []);

  const release = useCallback((): ThreadHandoff | null => {
    if (cardRef.current === null) return null;
    seqRef.current += 1;
    const handoff = releaseThread();
    cardRef.current = null;
    setCard(null);
    return handoff;
  }, [releaseThread]);

  // The card answers what is in the field. The field changing — a character typed, ⌫, the field
  // emptied by a tab switch or a hide — means it no longer does. Except while the Ask tab is
  // taking the thread: that switch empties the field too, and it must not stop the answer. And
  // except a composing card, whose question the field is: typing is how it is asked.
  useEffect(() => {
    const current = cardRef.current;
    if (current === null || current.handingOff || current.stage === 'composing') return;
    if (options.fieldText !== current.fieldText) dismiss();
  }, [dismiss, options.fieldText]);

  // A handover the Ask tab never took — it failed to draw, or the user left it first — is not
  // left streaming out of sight. Keyed on the handover starting as well as on the tab: a ⌘J whose
  // host never reached the tab is the same case as one the user walked away from.
  const handingOff = card?.handingOff === true;
  useEffect(() => {
    if (handingOff && !options.onAskTab) dismiss();
  }, [dismiss, handingOff, options.onAskTab]);

  // The hub's reset on a hide (`surface:hidden`) — the field is emptied there too, which the
  // effect above would answer, but a card is cleared by name rather than as a side effect of
  // something else: a hidden panel must never be streaming into a card nobody can see, nor keep
  // chips — a selection among them — for whoever opens it next.
  //
  // And a show — a new opening, with or without a hide before it (`useSelection`) — takes a
  // selection chip off a composing card (the bug hunt's #10): it was the last app's selection, and
  // the row now offers this opening's.
  useEffect(() => {
    let disposed = false;
    const offs: (() => void)[] = [];
    const track = (pending: Promise<() => void>) => {
      void pending.then((unsubscribe) => (disposed ? unsubscribe() : offs.push(unsubscribe)));
    };
    track(
      onDibsEvent('surface:hidden', (payload) => {
        if (payload.surface === 'clipboard') dismiss();
      }),
    );
    track(
      onDibsEvent('surface:shown', (payload) => {
        if (payload.surface !== 'clipboard') return;
        const current = cardRef.current;
        if (current === null || current.stage !== 'composing') return;
        const kept = current.chips.filter((chip) => chip.kind !== 'selection');
        if (kept.length === current.chips.length) return;
        if (kept.length === 0) {
          dismiss();
          return;
        }
        for (const chip of current.chips) if (chip.kind === 'selection') chipReads.current.delete(chip.key);
        update(current.seq, (was) => ({ ...was, chips: was.chips.filter((chip) => chip.kind !== 'selection') }));
      }),
    );
    // Erase everything erased Ask's kept conversations, this card's thread among them, and the
    // clips its chips were read from (the owner's decision, 2026-11-05): the card goes, as on a
    // hide. A Clear keeps them, and sends only `history:cleared`.
    track(onDibsEvent('conversations:erased', () => dismiss()));
    return () => {
      disposed = true;
      for (const off of offs) off();
    };
  }, [dismiss, update]);

  // Ask AI turned off: nothing of Ask's may stay live.
  useEffect(() => {
    if (!options.aiEnabled && cardRef.current !== null) dismiss();
  }, [dismiss, options.aiEnabled]);

  const assistant = useMemo(
    () => [...thread.turns].reverse().find((turn) => turn.role === 'assistant'),
    [thread.turns],
  );
  const answer = useMemo<FieldAnswer>(
    () =>
      assistant === undefined
        ? NO_ANSWER
        : {
            text: assistant.content,
            streaming: thread.phase === 'streaming',
            error: assistant.error ?? null,
            stopped: assistant.cancelled === true,
            turnId: assistant.wireTurnId ?? null,
            tools: assistant.tools ?? [],
          },
    [assistant, thread.phase],
  );
  const answerRef = useRef(answer);
  answerRef.current = answer;

  // A changed answer is a new thing to confirm.
  useEffect(() => {
    if (cardRef.current?.confirmPaste) setCard((was) => (was === null ? was : { ...was, confirmPaste: false }));
  }, [answer.text]);

  /**
   * ⌘C on a verb's card: put the text in history and on the clipboard through `push_clip`, then
   * repeat Rust's one sentence for the two independent outcomes. A row event can arrive before
   * clipboard delivery finishes, so it updates the list but never settles this copy control.
   */
  const keepAsClip = useCallback((text: string) => {
    const opts = optionsRef.current;
    void pushClip(text).then(
      (outcome) => opts.notify(outcome.message, outcome.copied ? 'info' : 'error'),
      (err: unknown) => opts.notify(`Neither copied nor kept — ${errorMessage(err)}`, 'error'),
    );
  }, []);

  /** A composing card's own keys: ↵, ⎋, ⌫ in an empty field, ⌘J. Everything else is the list's. */
  const onComposingKeyDown = useCallback(
    (event: KeyboardEvent, current: FieldCard): boolean => {
      const opts = optionsRef.current;
      const plain = !event.metaKey && !event.altKey && !event.ctrlKey && !event.shiftKey;
      if (event.key === 'Escape' && plain) {
        event.preventDefault();
        dismiss();
        return true;
      }
      if (event.key === 'Enter' && plain) {
        // A path in the field is somewhere to go — the user is finding a file to attach — so ↵
        // is that row's, as it is with no card (`files/`), and nothing is sent: not the path as a
        // question, and not the chips with it.
        if (looksLikePath(opts.fieldText)) return false;
        // Otherwise claimed whatever happens: ↵ here is the card's, never a paste of the row behind it.
        event.preventDefault();
        const { question } = askIntent(opts.fieldText);
        if (question === '') {
          const labels = current.chips.map((chip) => chip.label);
          const about = labels.length === 1 ? labels[0]! : `${labels.length} things`;
          opts.notify(`Type a question — ↵ asks about ${about}.`);
          return true;
        }
        ask(question, undefined, null, current.chips);
        return true;
      }
      if (event.key === 'Backspace' && plain && opts.fieldText === '') {
        event.preventDefault();
        const last = current.chips.at(-1);
        if (last !== undefined) removeChip(last.key);
        return true;
      }
      if (commandLetter(event, 'KeyJ')) {
        event.preventDefault();
        opts.notify('Nothing is asked yet — type a question and press ↵; ⌘J opens Ask once it is answering.');
        return true;
      }
      return false;
    },
    [ask, dismiss, removeChip],
  );

  const onKeyDown = useCallback(
    (event: KeyboardEvent): boolean => {
      // A composition owns the bare keys; ⌘ chords stay ours (`isImeKeystroke`).
      if (isImeKeystroke(event)) return false;
      const current = cardRef.current;
      if (current === null) return false;
      if (current.stage === 'composing') return onComposingKeyDown(event, current);
      const opts = optionsRef.current;
      const now = answerRef.current;
      const plain = !event.metaKey && !event.altKey && !event.ctrlKey && !event.shiftKey;
      const body = bodyRef.current;

      // The link question, while it is up, has the keyboard: ⎋ closes it (the card stays), and
      // ↵ does nothing — not paste the answer behind it, and not open the link unread. Its
      // buttons are clicked; everything else is left alone.
      if (pendingLinkRef.current !== null) {
        if (event.key === 'Escape' || event.key === 'Enter') {
          event.preventDefault();
          if (event.key === 'Escape') {
            setPendingLink(null);
            opts.refocus?.();
          }
        }
        return true;
      }

      if (event.key === 'Escape' && plain) {
        event.preventDefault();
        dismiss();
        if (now.streaming) opts.notify('Answer stopped.');
        return true;
      }

      if (event.key === 'Enter' && plain) {
        // Claimed whatever happens: ↵ must never fall through to a row behind the card.
        event.preventDefault();
        // A refusal with a door: ↵ is the door, as its button is.
        if (current.stage === 'blocked' && current.door !== null) {
          openDoor();
          return true;
        }
        // A model offered for a translation this Mac cannot make: ↵ is the yes, as its button is.
        if (current.stage === 'blocked' && current.offer !== null) {
          acceptOffer();
          return true;
        }
        if (now.streaming) {
          opts.notify('Still answering — ⎋ stops it, or wait for it to finish.');
          return true;
        }
        const text = pasteableAnswer(now.text);
        if (text === '') {
          opts.notify('There is no answer to paste.');
          return true;
        }
        // The card's body is not drawn while its error boundary stands in for it, and what the
        // user cannot see is not pasted.
        if (body === null) {
          opts.notify('The answer could not be drawn, so it is not pasted.');
          return true;
        }
        if (overflows(body) && !current.confirmPaste) {
          body.scrollTop = body.scrollHeight;
          setCard((was) => (was === null ? was : { ...was, confirmPaste: true }));
          return true;
        }
        // A stopped or failed turn has no finished answer for Rust to paste from.
        if (now.turnId === null || now.stopped || now.error !== null) {
          opts.notify('Only a finished answer is pasted — ⌘C copies what is here.');
          return true;
        }
        opts.pasteAnswer(text, now.turnId);
        return true;
      }

      if (isAskChord(event)) {
        event.preventDefault();
        // The row it left out, asked for by name: the same question again, with it this time —
        // and with the chips it was asked with, if any.
        if (current.offered !== null) {
          if (current.chips.length > 0) {
            const extra = makeChip(current.offered.row, () => seqRef.current);
            ask(current.question, undefined, null, extra === null ? current.chips : [...current.chips, extra]);
          } else {
            ask(current.question, current.offered.row, null);
          }
        }
        return true;
      }

      if (commandLetter(event, 'KeyC')) {
        // Text selected in the field or in the answer is the user copying *that* — the rule
        // Ask's own ⌘C follows.
        const field = document.activeElement;
        const fieldSelection =
          field instanceof HTMLInputElement && field.selectionStart !== field.selectionEnd;
        if (fieldSelection || (window.getSelection()?.toString() ?? '').trim() !== '') return false;
        const text = pasteableAnswer(now.text);
        if (text === '' || body === null) return false;
        event.preventDefault();
        if (current.verb !== null) {
          // A rewrite or a summary is something to keep: a new clip, at the top of the history,
          // rather than a copy that is gone with the next one (`push_clip`, not `copy_text`).
          if (now.streaming) {
            opts.notify('Still answering — ⌘C keeps it once it has finished.');
            return true;
          }
          keepAsClip(text);
          return true;
        }
        opts.copyAnswer(text);
        return true;
      }

      if (commandLetter(event, 'KeyJ')) {
        event.preventDefault();
        if (current.verb !== null) {
          // Rust built a verb's prompt from its source, so the thread holds the answer and not
          // the question — there is nothing coherent for the Ask tab to follow up on.
          opts.notify(`A ${current.verb.title.toLowerCase()} stays on this card — ↵ pastes it, ⌘C keeps it as a clip.`);
          return true;
        }
        if (current.stage === 'preparing' || current.stage === 'blocked') {
          // Nothing has been sent: Ask's composer gets the question to send, or to fix what
          // stopped it (a key, a model) first.
          const context = current.context;
          dismiss();
          opts.openQuestion(current.question, context);
          return true;
        }
        if (current.stage === 'sending') {
          opts.notify('One moment — the question is still on its way.');
          return true;
        }
        setCard((was) => (was === null ? was : { ...was, handingOff: true }));
        cardRef.current = { ...current, handingOff: true };
        // One take per ⌘J. The request outlives its use in the host's state, and an Ask tab that
        // mounted again later (a crash, retried) would otherwise take whatever card is up *then*.
        let taken = false;
        opts.openThread(() => {
          if (taken) return null;
          taken = true;
          return release();
        });
        return true;
      }

      const step =
        event.key === 'ArrowDown'
          ? LINE_PX
          : event.key === 'ArrowUp'
            ? -LINE_PX
            : event.key === 'PageDown'
              ? (body?.clientHeight ?? 0) * PAGE_FRACTION
              : event.key === 'PageUp'
                ? -(body?.clientHeight ?? 0) * PAGE_FRACTION
                : null;
      if (step !== null && plain) {
        event.preventDefault();
        if (body) body.scrollTop += step;
        return true;
      }

      // ⇥ would move focus off the field, which owns it for the panel's lifetime.
      if (event.key === 'Tab' && !event.metaKey && !event.altKey && !event.ctrlKey) {
        event.preventDefault();
        return true;
      }
      // Everything else — typing above all — is the field's, and typing dismisses the card.
      return false;
    },
    [acceptOffer, ask, dismiss, keepAsClip, makeChip, onComposingKeyDown, openDoor, release],
  );

  const links = useMemo<AnswerLinkHandlers>(() => {
    const copy = (url: string) => {
      copyText(url)
        .then(() => optionsRef.current.notify('Link copied.'))
        .catch((err: unknown) => optionsRef.current.notify(`Could not copy the link: ${errorMessage(err)}`, 'error'));
    };
    return {
      copy,
      // Ask's step before a link opens (`LinkConfirm`): the address whole, then Open, Copy or
      // Cancel. `open` is `OsLink`'s — `openExternal`, so Rust's `open_url` and its scheme
      // allowlist are the last word, as in the Ask tab.
      confirm: (url, open) => setPendingLink({ url, open }),
      refused: (_url, reason) =>
        optionsRef.current.notify(`Not opened: ${reason.replace(/\.$/, '')}. ⌘C on the link copies it.`),
      cite: (citation) => {
        if (optionsRef.current.openCitation?.(citation)) return;
        optionsRef.current.notify(`⌘J opens this in Ask, where the ${citation.kind === 'note' ? 'note' : 'clip'} it cites can be read.`);
      },
    };
  }, []);

  const linkConfirm = useMemo<FieldLinkConfirm | null>(() => {
    if (pendingLink === null) return null;
    const close = () => {
      setPendingLink(null);
      optionsRef.current.refocus?.();
    };
    return {
      url: pendingLink.url,
      open: () => {
        close();
        pendingLink.open();
      },
      copy: () => {
        close();
        links.copy(pendingLink.url);
      },
      cancel: close,
    };
  }, [links, pendingLink]);

  return {
    card,
    answer,
    bodyRef,
    askFrom,
    attach,
    removeChip,
    runVerb,
    openDoor,
    acceptOffer,
    activateAskRow,
    dismiss,
    release,
    onKeyDown,
    links,
    decide: thread.decide,
    linkConfirm,
  };
}
