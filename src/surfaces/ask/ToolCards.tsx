import { useState } from 'react';
import type { CardItem, ToolCard } from '@dibs/api';
import { citationOfCite, type Citation } from './citations';
import { formatCount } from './format';
import './tools.css';

export interface ToolCardsProps {
  cards: ToolCard[];
  /** Who the results went to — the provider this turn was asked of. */
  providerName?: string | undefined;
  /** The user's ✓ or ✗ on an ask-first call. */
  onDecide?: (approvalId: string, approved: boolean) => void;
  /** Open something a card found. */
  onCite?: (citation: Citation) => void;
}

/** A glyph per tool, so a row reads at a glance. Text, not images: nothing to load. */
function glyph(tool: string): string {
  if (tool.startsWith('search') || tool === 'recent_clips' || tool === 'semantic_search') return '⌕';
  if (tool === 'calculate' || tool === 'convert' || tool === 'time_in') return '=';
  if (tool === 'copy') return '⧉';
  if (tool === 'open_app') return '↗';
  // The clip "Ask AI about this" handed over, which Rust shows on its answer (`ipc::commands`'s
  // `HANDED_TOOL`): the context chip's glyph, since no tool ran.
  if (tool === 'handed_clip') return '⌗';
  // A turn Rust could not keep for ⌘Y (`ai::kept::NOT_KEPT_TOOL`): no tool ran, nothing was saved.
  if (tool === 'conversation_kept') return '⊘';
  return '✎';
}

const PHASE_WORD: Record<ToolCard['phase'], string> = {
  running: 'Running',
  waiting: 'Needs your OK',
  done: 'Done',
  failed: 'Failed',
  declined: 'Not run',
};

/**
 * The tool calls of one answer, drawn above its text: what the model looked up and what came
 * back, so the user sees what the model saw (spec G3, "tool results are shown in the turn").
 *
 * A read is one line — what was searched, how many came back — that opens to the list, each
 * row a way back to the clip or note. A write that waits for the user is a card that says
 * exactly what will happen and shows the text it will write, with Allow and Don't. Neither
 * button has focus when the card appears: a ↵ meant for the composer must never approve a
 * write.
 */
/**
 * Whether the provider is Apple's on-device model (`apple::DISPLAY_NAME`, "Apple on-device"),
 * where nothing a card shows was *sent* anywhere: it stayed on this Mac.
 */
function onThisMac(providerName: string | undefined): boolean {
  return providerName?.startsWith('Apple on-device') === true;
}

export function ToolCards({ cards, providerName, onDecide, onCite }: ToolCardsProps) {
  if (cards.length === 0) return null;
  return (
    <div className="ask-tools" role="list" aria-label="What Ask looked up">
      {cards.map((card) => (
        <ToolCardRow key={card.callId} card={card} providerName={providerName} onDecide={onDecide} onCite={onCite} />
      ))}
    </div>
  );
}

function ToolCardRow({
  card,
  providerName,
  onDecide,
  onCite,
}: {
  card: ToolCard;
  providerName: ToolCardsProps['providerName'];
  onDecide: ToolCardsProps['onDecide'];
  onCite: ToolCardsProps['onCite'];
}) {
  const [open, setOpen] = useState(false);
  const [showSent, setShowSent] = useState(false);
  const waiting = card.phase === 'waiting' && card.approvalId !== undefined;

  if (waiting) {
    const approvalId = card.approvalId as string;
    return (
      <div className="ask-tool ask-tool-approval" role="listitem" data-phase={card.phase}>
        <div className="ask-tool-approval-head">
          <span className="ask-tool-glyph" aria-hidden>
            {glyph(card.tool)}
          </span>
          <span className="ask-tool-ask">Ask wants to:</span>
          <span className="ask-tool-summary">{card.summary}</span>
        </div>
        {card.preview !== undefined && card.preview !== '' && (
          <>
            {/* Every character, scrolling: what the user approves is what they could read. */}
            <div className="ask-tool-note">All {formatCount([...card.preview].length)} characters, exactly as they will be written:</div>
            <pre className="ask-tool-preview" aria-label="Exactly what will be written" tabIndex={0}>
              {card.preview}
            </pre>
          </>
        )}
        <div className="ask-tool-actions">
          <button
            type="button"
            className="ask-tool-allow"
            onClick={() => onDecide?.(approvalId, true)}
            aria-label={`Allow: ${card.summary}`}
          >
            Allow
          </button>
          <button
            type="button"
            className="ask-tool-deny"
            onClick={() => onDecide?.(approvalId, false)}
            aria-label={`Don't: ${card.summary}`}
          >
            Don’t
          </button>
          <span className="ask-tool-note">Nothing happens until you choose.</span>
        </div>
      </div>
    );
  }

  const items = card.items;
  return (
    <div className="ask-tool" role="listitem" data-phase={card.phase} data-policy={card.policy}>
      <button
        type="button"
        className="ask-tool-line"
        aria-expanded={items.length > 0 ? open : undefined}
        disabled={items.length === 0}
        onClick={() => setOpen((v) => !v)}
        title={PHASE_WORD[card.phase]}
      >
        <span className="ask-tool-glyph" aria-hidden>
          {glyph(card.tool)}
        </span>
        <span className="ask-tool-summary">{card.summary}</span>
        {card.outcome !== undefined && <span className="ask-tool-outcome">{card.outcome}</span>}
        {card.phase === 'running' && <span className="ask-tool-spinner" aria-label="Running" />}
        {items.length > 0 && (
          <span className="ask-tool-more" aria-hidden>
            {open ? '▾' : '▸'}
          </span>
        )}
      </button>
      {open && items.length > 0 && (
        <ul className="ask-tool-items" aria-label="What came back">
          {items.map((item, i) => (
            <ToolItem key={`${item.cite ?? item.label}-${i}`} item={item} onCite={onCite} />
          ))}
        </ul>
      )}
      {/* What left the Mac, character for character — not only the labels above. */}
      {card.sent !== undefined && (
        <>
          <div className="ask-tool-sent">
            <span>{onThisMac(providerName) ? 'Given to Apple’s on-device model, on this Mac' : `Sent to ${providerName ?? 'your AI provider'}`}</span>
            <button
              type="button"
              className="ask-tool-sent-toggle"
              aria-expanded={showSent}
              onClick={() => setShowSent((v) => !v)}
            >
              Show exactly what was sent
            </button>
          </div>
          {showSent && (
            <pre className="ask-tool-preview" aria-label="Exactly what was sent" tabIndex={0}>
              {card.sent}
            </pre>
          )}
        </>
      )}
    </div>
  );
}

function ToolItem({ item, onCite }: { item: CardItem; onCite: ToolCardsProps['onCite'] }) {
  const citation = item.cite !== undefined ? citationOfCite(item.cite) : null;
  const body = (
    <>
      <span className="ask-tool-item-label">{item.label}</span>
      {item.detail !== undefined && <span className="ask-tool-item-detail">{item.detail}</span>}
    </>
  );
  return (
    <li className="ask-tool-item">
      {citation !== null && onCite ? (
        <button type="button" className="ask-tool-item-open" onClick={() => onCite(citation)} title="Open in Dibs">
          {body}
        </button>
      ) : (
        body
      )}
    </li>
  );
}
