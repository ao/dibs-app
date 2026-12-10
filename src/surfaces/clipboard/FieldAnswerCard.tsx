/**
 * The inline answer: what ⌘↵ (or ↵ on the Ask row) streams into, at the top of All.
 *
 * ## A fixed frame, so nothing jumps
 *
 * The card takes its full height the moment it opens and the answer scrolls inside it, pinned to
 * the newest line until the user scrolls up (`useStickyScroll`, Ask's own). A card that grew with
 * every token would push the list down under the user's eyes once per word — the reshuffle the
 * whole cursor discipline in `cursor.ts` exists to prevent, at a much higher rate.
 *
 * ## Everything that will be sent is on it
 *
 * The question, and the chip for what rides along with it — counted as sent, "truncated" when
 * it is — before anything leaves. A row that was *not* attached (a hidden clip, an image) says so,
 * because a user who pressed ⌘↵ on it expects it to have gone and deserves to know it did not.
 *
 * ## Composing: attached, and nothing asked yet
 *
 * ⌘↵ on a row whose own search was in the field attaches it (`askOrAttach.ts`): the card opens
 * with the row as a chip and no question — "Type a question — ↵ asks about it". Each chip says
 * what it is and how much of it would go, has a ✕, and says so when Rust would not read it (a
 * file before files can be attached). The ✕ keeps the keyboard in the search field: the field
 * owns focus for the panel's lifetime, and a click that moved it would leave the next keystroke
 * nowhere.
 *
 * ## A verb's card
 *
 * ⌘⇧R / ⌘⇧S / ⌘⇧T: the header names what Rust made and from what ("Summary · Deploy runbook") and
 * who made it, "on this Mac" when it was. A refusal with a door — translation languages not
 * downloaded — carries the button that opens System Settings there.
 *
 * The keys are the card's, not the list's, while it is up (`useFieldAsk.onKeyDown`), and the line
 * at the bottom names them — the panel footer's hints switch to the same set.
 */
import { useEffect, useLayoutEffect, useMemo, useState } from 'react';
import { AnswerLinks, Markdown, type AnswerLinkHandlers } from '../ask/Markdown';
import { ToolCards } from '../ask/ToolCards';
import { LinkConfirm } from '../ask/LinkConfirm';
import { describeContext } from '../ask/context';
import { describeAttachment } from '../ask/attachments';
import { formatCount } from '../ask/format';
import { useStickyScroll } from '../ask/useStickyScroll';
import { verbDone } from './aiVerbs';
import { cmdEnterHint, subjectOf } from './askOrAttach';
import type { Row } from './rows';
import type { FieldAnswer, FieldCard, FieldChip, FieldLinkConfirm } from './useFieldAsk';
import './fieldAsk.css';

export interface FieldAnswerCardProps {
  readonly card: FieldCard;
  readonly answer: FieldAnswer;
  readonly bodyRef: React.RefObject<HTMLDivElement | null>;
  readonly links: AnswerLinkHandlers;
  /** Allow or Don't on an ask-first tool call (`useFieldAsk.decide`). */
  readonly onDecide?: (approvalId: string, approved: boolean) => void;
  /** A link waiting to be seen whole before it opens (`useFieldAsk.linkConfirm`). */
  readonly linkConfirm?: FieldLinkConfirm | null;
  /** A chip's ✕ on a composing card (`useFieldAsk.removeChip`). */
  readonly onRemoveChip?: (key: string) => void;
  /** A blocked card's door: System Settings, at the pane that fixes it (`useFieldAsk.openDoor`). */
  readonly onOpenDoor?: () => void;
  /**
   * A blocked card's offer: the model it names makes the translation this Mac cannot — the
   * explicit yes, after which the text is sent (`useFieldAsk.acceptOffer`).
   */
  readonly onAcceptOffer?: () => void;
  /** What ⌘↵ does now and whether the field is empty — for a composing card's hints (`FieldKeys`). */
  readonly field?: FieldKeys;
}

/** What the field and the row under the cursor make of ⌘↵ and ⌫, for the composing card's hints. */
export interface FieldKeys {
  /** `cmdEnterHint`'s answer. */
  readonly cmdEnter: 'attach' | 'ask' | null;
  /** ⌫ takes the last chip off only in an empty field; otherwise it is the field's. */
  readonly empty: boolean;
}

/** The keys a composing card names when nothing else is known: an empty field, and ⌘↵ attaches. */
const COMPOSING_DEFAULT: FieldKeys = { cmdEnter: 'attach', empty: true };

/** What each kind of chip is called on it. */
const CHIP_KIND: Readonly<Record<FieldChip['kind'], string>> = {
  clip: 'Clip',
  note: 'Note',
  vault: 'Obsidian',
  file: 'File',
  app: 'App',
  selection: 'Selection',
};

/** The rows ⌘↵ attached: each named, counted as it will be sent, and removable while composing. */
function Chips({ card, onRemove }: { readonly card: FieldCard; readonly onRemove?: (key: string) => void }) {
  if (card.chips.length === 0) return null;
  const removable = card.stage === 'composing' && onRemove !== undefined;
  return (
    <div className="dibs-hub-fieldcard-chips" aria-label="Attached to the question">
      {card.chips.map((chip) => {
        const truncated = chip.attachment?.items.some((one) => one.truncated) ?? false;
        return (
          <span
            key={chip.key}
            className="dibs-hub-fieldcard-chip"
            data-kind={chip.kind}
            data-refused={chip.refused !== null || undefined}
            data-pending={chip.pending !== null || undefined}
            data-truncated={truncated || undefined}
          >
            <span className="dibs-hub-fieldcard-chipicon" aria-hidden>
              ⌗
            </span>
            <span className="dibs-hub-fieldcard-chipkind">{CHIP_KIND[chip.kind]}:</span>
            <span className="dibs-hub-fieldcard-chipsource">{chip.label}</span>
            <span className="dibs-hub-fieldcard-chipcount">
              {chip.refused !== null
                ? chip.refused
                : chip.pending !== null
                  ? chip.pending
                  : chip.attachment === null
                    ? 'reading…'
                    : describeAttachment(chip.attachment)}
            </span>
            {truncated && <span className="dibs-hub-fieldcard-chipwarn">truncated</span>}
            {removable && (
              <button
                type="button"
                className="dibs-hub-fieldcard-chipremove"
                aria-label={`Remove ${chip.label}`}
                // The field keeps the keyboard (see the module comment): a click must not take it.
                onMouseDown={(event) => event.preventDefault()}
                onClick={() => onRemove(chip.key)}
              >
                ✕
              </button>
            )}
          </span>
        );
      })}
    </div>
  );
}

/**
 * Whether the answer runs past the card, and whether the user is at its end — so the card can say
 * there is more than it shows before ↵ pastes all of it.
 */
function useOverflow(bodyRef: React.RefObject<HTMLDivElement | null>, watch: unknown) {
  const [state, setState] = useState({ overflows: false, atEnd: true });
  const measure = () => {
    const el = bodyRef.current;
    if (!el) return;
    const overflows = el.scrollHeight > el.clientHeight + 1;
    const atEnd = el.scrollHeight - el.scrollTop - el.clientHeight <= 2;
    setState((was) => (was.overflows === overflows && was.atEnd === atEnd ? was : { overflows, atEnd }));
  };
  // eslint-disable-next-line react-hooks/exhaustive-deps
  useLayoutEffect(measure, [watch]);
  useEffect(() => {
    const el = bodyRef.current;
    if (!el) return;
    el.addEventListener('scroll', measure, { passive: true });
    return () => el.removeEventListener('scroll', measure);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [bodyRef]);
  return state;
}

export function FieldAnswerCard({
  card,
  answer,
  bodyRef,
  links,
  onDecide,
  linkConfirm = null,
  onRemoveChip,
  onOpenDoor,
  onAcceptOffer,
  field = COMPOSING_DEFAULT,
}: FieldAnswerCardProps) {
  useStickyScroll(bodyRef, answer.text);
  const { overflows, atEnd } = useOverflow(bodyRef, answer.text);
  const busy = card.stage === 'preparing' || card.stage === 'sending' || answer.streaming;

  return (
    <section
      className="dibs-hub-fieldcard"
      aria-label="Answer from Ask AI"
      aria-busy={busy}
      data-stage={card.stage}
      data-verb={card.verb?.verb}
    >
      <header className="dibs-hub-fieldcard-question">
        <span className="dibs-hub-fieldcard-glyph" aria-hidden>
          ✦
        </span>
        {card.verb !== null ? (
          <>
            <strong className="dibs-hub-fieldcard-verbtitle">{card.verb.title}</strong>
            <span className="dibs-hub-fieldcard-verbsource">· {card.verb.sourceLabel}</span>
          </>
        ) : card.stage === 'composing' ? (
          <span className="dibs-hub-fieldcard-composing">Ask about</span>
        ) : (
          <q>{card.question}</q>
        )}
        {/* Who answers, named before anything is sent: the provider saved for Ask, never a
            fallback the user did not choose — and "on this Mac" when nothing left it. */}
        {card.via !== null && (
          <span className="dibs-hub-fieldcard-via">
            {card.via}
            {card.verb?.onDevice ? ' · on this Mac' : ''}
          </span>
        )}
      </header>

      <Chips card={card} onRemove={onRemoveChip} />

      {card.context !== null && (
        <div
          className="dibs-hub-fieldcard-chip"
          data-truncated={(card.context.payload ?? card.context.vaultPayload)?.truncated || undefined}
        >
          <span className="dibs-hub-fieldcard-chipicon" aria-hidden>
            ⌗
          </span>
          <span className="dibs-hub-fieldcard-chipsource">
            {card.context.kind === 'note' ? 'Note: ' : card.context.kind === 'vault' ? 'Obsidian: ' : 'Clip: '}
            {card.context.source}
          </span>
          <span className="dibs-hub-fieldcard-chipcount">
            {card.context.payload === null && card.context.vaultPayload === undefined
              ? 'reading…'
              : describeContext(card.context.payload ?? card.context.vaultPayload!)}
          </span>
          {(card.context.payload ?? card.context.vaultPayload)?.truncated && (
            <span className="dibs-hub-fieldcard-chipwarn">truncated</span>
          )}
        </div>
      )}
      {card.withheld !== null && <p className="dibs-hub-fieldcard-withheld">{card.withheld}</p>}
      {/* Rust worked on only the start — Apple's model takes about 4,096 tokens — and ↵ replaces
          the user's whole selection with the result, so it is said before ↵ can be pressed. */}
      {card.verb?.truncated && card.verb.chars !== null && (
        <p className="dibs-hub-fieldcard-withheld" role="note">
          Only the first {formatCount(card.verb.chars)} characters were {verbDone(card.verb.verb)} — ↵ pastes the
          result for that part alone.
        </p>
      )}
      {card.offered !== null && (
        <p className="dibs-hub-fieldcard-withheld">
          Not included: <q>{card.offered.label}</q>. <kbd>⌘↵</kbd> again to include it.
        </p>
      )}

      <div className="dibs-hub-fieldcard-body" ref={bodyRef}>
        {/* What the model looked up, and what it sent — as Ask's own thread shows it — and an
            ask-first write's Allow/Don't, which nothing else on screen could answer. */}
        {answer.tools.length > 0 && (
          <ToolCards
            cards={[...answer.tools]}
            providerName={card.via?.split(' · ').pop()}
            {...(onDecide ? { onDecide } : {})}
            {...(links.cite ? { onCite: links.cite } : {})}
          />
        )}
        <CardBody card={card} answer={answer} links={links} onOpenDoor={onOpenDoor} onAcceptOffer={onAcceptOffer} />
      </div>

      {(overflows || card.confirmPaste) && (
        <p className="dibs-hub-fieldcard-more" role="status">
          {card.confirmPaste
            ? '↵ again pastes all of it — the part out of view too.'
            : atEnd
              ? 'Longer than the card — ↑ to read the start.'
              : 'More below — ↓ to read it all.'}
        </p>
      )}

      <div className="dibs-hub-fieldcard-hints" aria-hidden>
        <FieldCardHintList card={card} answer={answer} field={field} />
      </div>

      {/* Over the card, as Ask draws it over the thread: the whole address before it opens. */}
      {linkConfirm !== null && (
        <LinkConfirm url={linkConfirm.url} onOpen={linkConfirm.open} onCopy={linkConfirm.copy} onCancel={linkConfirm.cancel} />
      )}
    </section>
  );
}

function CardBody({
  card,
  answer,
  links,
  onOpenDoor,
  onAcceptOffer,
}: {
  readonly card: FieldCard;
  readonly answer: FieldAnswer;
  readonly links: AnswerLinkHandlers;
  readonly onOpenDoor?: () => void;
  readonly onAcceptOffer?: () => void;
}) {
  if (card.stage === 'composing') {
    const about = card.chips.length === 1 ? card.chips[0]!.label : `these ${card.chips.length}`;
    return (
      <p className="dibs-hub-fieldcard-waiting">
        Nothing is sent yet. Type a question — <kbd>↵</kbd> asks about {about}.
      </p>
    );
  }
  if (card.stage === 'blocked') {
    return (
      <>
        <p className="dibs-hub-fieldcard-blocked">{card.blocked}</p>
        {card.door !== null && onOpenDoor !== undefined && (
          <button
            type="button"
            className="dibs-hub-fieldcard-door"
            onMouseDown={(event) => event.preventDefault()}
            onClick={onOpenDoor}
          >
            {card.door.label}
          </button>
        )}
        {card.offer !== null && onAcceptOffer !== undefined && (
          <button
            type="button"
            className="dibs-hub-fieldcard-door"
            onMouseDown={(event) => event.preventDefault()}
            onClick={onAcceptOffer}
          >
            Translate with {card.offer}
          </button>
        )}
      </>
    );
  }
  return (
    <>
      {answer.text.trim() !== '' ? (
        <AnswerLinks.Provider value={links}>
          <Markdown source={answer.text} />
        </AnswerLinks.Provider>
      ) : answer.error === null && !answer.stopped ? (
        <p className="dibs-hub-fieldcard-waiting">{card.stage === 'preparing' ? 'Getting ready…' : 'Thinking…'}</p>
      ) : null}
      {answer.stopped && <p className="dibs-hub-fieldcard-stopped">Stopped</p>}
      {answer.error !== null && (
        // The provider's own words, verbatim (spec §10): never a friendlier sentence instead.
        <p className="dibs-hub-fieldcard-error" role="alert">
          {answer.error.status !== null ? `${answer.error.status}: ` : ''}
          {answer.error.message}
        </p>
      )}
    </>
  );
}

/** The card's keys, for the card and for the panel footer while the card is up. */
function FieldCardHintList({
  card,
  answer,
  field,
}: {
  readonly card: FieldCard;
  readonly answer: FieldAnswer;
  readonly field: FieldKeys;
}) {
  const hints = useMemo(() => cardHints(card, answer, field), [card, answer, field]);
  return (
    <>
      {hints.map(([key, label]) => (
        <span className="dibs-hub-hint" key={key}>
          <kbd>{key}</kbd> {label}
        </span>
      ))}
    </>
  );
}

/** What each key does to the card right now — a hint is never shown for a key that would not. */
export function cardHints(
  card: FieldCard,
  answer: FieldAnswer,
  field: FieldKeys = COMPOSING_DEFAULT,
): ReadonlyArray<readonly [string, string]> {
  if (card.stage === 'composing') {
    // ⌘↵ attaches only on a row's own search, and ⌫ takes a chip off only in an empty field —
    // with a question typed, ⌘↵ asks (as ↵ does) and ⌫ is the field's.
    return [
      ['↵', 'ask'],
      ...(field.cmdEnter === 'attach' ? ([['⌘↵', 'attach another']] as const) : []),
      ...(field.empty ? ([['⌫', 'remove the last']] as const) : []),
      ['esc', 'drop them'],
    ];
  }
  // A verb's card has no ⌘J — Rust built its prompt, so there is no question to follow up on.
  const handOff = card.verb === null ? ([['⌘J', 'open in Ask']] as const) : [];
  if (card.stage === 'blocked' && card.door !== null) {
    return [
      ['↵', 'open System Settings'],
      ['esc', 'back'],
    ];
  }
  if (card.stage === 'blocked' && card.offer !== null) {
    return [
      ['↵', `translate with ${card.offer}`],
      ['esc', 'back'],
    ];
  }
  if (card.stage === 'blocked' || card.stage === 'preparing') {
    return [...handOff, ['esc', 'back']];
  }
  if (answer.streaming || card.stage === 'sending') {
    return [['esc', 'stop'], ...handOff];
  }
  const hasText = answer.text.trim() !== '';
  // ↵ pastes only a finished answer (`useFieldAsk`): never one stopped, failed or cut short.
  const finished = answer.error === null && !answer.stopped;
  return [
    ...(hasText && finished ? ([['↵', card.confirmPaste ? 'paste all' : 'paste']] as const) : []),
    ...(hasText
      ? ([
          // A rewrite is something to keep: ⌘C files it as a new clip (`push_clip`).
          ['⌘C', card.verb !== null ? 'keep as a clip' : 'copy'],
        ] as const)
      : []),
    ...(card.offered !== null ? ([['⌘↵', 'include it']] as const) : []),
    ...handOff,
    ['esc', 'back'],
  ];
}

/** The panel footer's hints while the card holds the keyboard. */
export function FieldCardHints({
  card,
  answer,
  field = COMPOSING_DEFAULT,
}: {
  readonly card: FieldCard;
  readonly answer: FieldAnswer;
  readonly field?: FieldKeys;
}) {
  return (
    <span className="dibs-hub-hints">
      <FieldCardHintList card={card} answer={answer} field={field} />
    </span>
  );
}

/** What the composing card's hints need from the field and the row under the cursor. */
export function fieldKeys(fieldText: string, row: Row | undefined, aiEnabled: boolean): FieldKeys {
  return { cmdEnter: cmdEnterHint(fieldText, subjectOf(row), aiEnabled), empty: fieldText === '' };
}

/**
 * The footer's Ask hint in All, from the same judgement as the key (`cmdEnterHint`, §1.1): "⌘↵
 * ask AI" where ⌘↵ asks, "⌘↵ attach" where it attaches the row and sends nothing — with the tab's
 * chord beside it, which still asks — and the tab's chord alone where ⌘↵ does nothing to name.
 */
export function FieldAskHint({
  fieldText,
  tabChord,
  row,
  aiEnabled,
}: {
  readonly fieldText: string;
  readonly tabChord: string;
  /** The row under the cursor. */
  readonly row: Row | undefined;
  readonly aiEnabled: boolean;
}) {
  const hint = cmdEnterHint(fieldText, subjectOf(row), aiEnabled);
  if (hint === 'ask') {
    return (
      <span className="dibs-hub-hint">
        <kbd>⌘↵</kbd> ask AI
      </span>
    );
  }
  return (
    <>
      {hint === 'attach' && (
        <span className="dibs-hub-hint">
          <kbd>⌘↵</kbd> attach
        </span>
      )}
      <span className="dibs-hub-hint">
        <kbd>{tabChord}</kbd> ask AI
      </span>
    </>
  );
}
