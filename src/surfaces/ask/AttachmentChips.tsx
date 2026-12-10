import { useState } from 'react';
import { describeAttachment, type Attachment } from './attachments';
import './tools.css';

export interface AttachmentChipsProps {
  /** As they will be sent: already fitted to `ai.contextCharLimit`. */
  attachments: Attachment[];
  onRemove: (key: string) => void;
}

const KIND: Record<Attachment['kind'], string> = {
  clip: '@clip',
  recent: '@recent',
  note: '@note',
  vault: '@vault',
  // The field's ⌘↵ kinds, which no `@` names. A thread handed to Ask (⌘J) carries its turns,
  // not its chips, so these are drawn here only if Ask ever composes one itself.
  file: 'File',
  app: 'App',
  selection: 'Selection',
};

/**
 * The @-chips over the composer: what is attached to the next question, how much of it, and a
 * way to see exactly the text and to take it off — the same contract `ContextChip` keeps for a
 * selection (spec §8.4). The count is the *sent* count.
 */
export function AttachmentChips({ attachments, onRemove }: AttachmentChipsProps) {
  if (attachments.length === 0) return null;
  return (
    <div className="ask-attachments" aria-label="Attached to the next question">
      {attachments.map((attachment) => (
        <Chip key={attachment.key} attachment={attachment} onRemove={() => onRemove(attachment.key)} />
      ))}
    </div>
  );
}

function Chip({ attachment, onRemove }: { attachment: Attachment; onRemove: () => void }) {
  const [expanded, setExpanded] = useState(false);
  const truncated = attachment.items.some((item) => item.truncated);
  return (
    <span className="ask-attachment" data-truncated={truncated || undefined}>
      <button
        type="button"
        className="ask-chip"
        aria-expanded={expanded}
        onClick={() => setExpanded((v) => !v)}
        title={attachment.kind === 'vault' ? 'This note is read and checked again when you send' : 'Show exactly what will be sent'}
      >
        <span className="ask-attachment-kind">{KIND[attachment.kind]}</span>
        <span className="ask-chip-source">{attachment.label}</span>
        <span className="ask-chip-count">{describeAttachment(attachment)}</span>
        {truncated && <span className="ask-chip-warn">truncated</span>}
      </button>
      <button type="button" className="ask-chip-detach" onClick={onRemove} aria-label={`Remove ${attachment.label}`}>
        ✕
      </button>
      {expanded && (
        <pre className="ask-chip-preview" aria-label="Attachment that will be sent">
          {attachment.items
            .map((item) =>
              item.contentKind === 'vault'
                ? `${item.label}\nRead fresh from ${item.reference.path} and checked when you send.`
                : `${item.label}\n${item.text}`,
            )
            .join('\n\n')}
        </pre>
      )}
    </span>
  );
}
