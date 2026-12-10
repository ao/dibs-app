import { useEffect, useMemo, useState } from 'react';
import type { Clip, NoteSummary } from '@dibs/api';
import type { ClipSort } from '../clipboard/search';
import { PickerOverlay } from './PickerOverlay';
import { askAttachment, errorMessage, pickerClips, pickerNotes, searchVault, type VaultHit } from './askIpc';
import { chipKey, type Attachment } from './attachments';
import { timeAgo } from './format';

/** Long enough to skip a keystroke's worth of queries, short enough to feel live. */
const SEARCH_DEBOUNCE_MS = 100;

export type PickerKind = 'clip' | 'note' | 'vault';

export interface MentionPickerProps {
  kind: PickerKind;
  /** The same sort the clipboard panel reads from Settings. */
  sort: ClipSort;
  /** The chosen thing, read by Rust (`ask_attachment`) or the vault, as a chip. */
  onAttach: (attachment: Attachment) => void;
  /** Why it could not be attached — a hidden clip, a note that is gone. */
  onRefused: (message: string) => void;
}

type Row =
  | { readonly kind: 'clip'; readonly clip: Clip }
  | { readonly kind: 'note'; readonly note: NoteSummary }
  | { readonly kind: 'vault'; readonly hit: VaultHit };

const TITLES: Record<PickerKind, { label: string; placeholder: string; empty: string }> = {
  clip: { label: 'Attach a clip', placeholder: 'Find a clip…', empty: 'No clip matches.' },
  note: { label: 'Attach a note', placeholder: 'Find a Dibs note…', empty: 'No note matches.' },
  vault: { label: 'Attach a vault note', placeholder: 'Find an Obsidian note…', empty: 'No vault note matches.' },
};

function clipTitle(clip: Clip): string {
  const label = (clip.meta as { label?: unknown } | null)?.label;
  if (typeof label === 'string' && label.trim() !== '') return label.trim();
  return clip.previewText.replace(/\s+/g, ' ').trim().slice(0, 80) || '(empty)';
}

/** As Rust cites a vault note (`vault::ask::cite`): by its path, so the link is unambiguous. */
function vaultCite(hit: VaultHit): string {
  return `[[${hit.path.replace(/\.md$/, '')}${hit.heading ? `#${hit.heading}` : ''}]]`;
}

/**
 * The picker `@clip`, `@note` and `@vault` open: search, ↑↓, ↵ to attach. Hidden clips are not
 * offered — and Rust refuses one by id whatever this offered (`ask_attachment`).
 */
export function MentionPicker({ kind, sort, onAttach, onRefused }: MentionPickerProps) {
  const [query, setQuery] = useState('');
  const [rows, setRows] = useState<Row[]>([]);
  const [failure, setFailure] = useState<string | null>(null);

  useEffect(() => {
    let cancelled = false;
    const handle = window.setTimeout(
      () => {
        const pending: Promise<Row[]> =
          kind === 'clip'
            ? pickerClips(query, sort).then((clips) => clips.map((clip): Row => ({ kind: 'clip', clip })))
            : kind === 'note'
              ? pickerNotes(query).then((notes) => notes.map((note): Row => ({ kind: 'note', note })))
              : searchVault(query).then((hits) => hits.map((hit): Row => ({ kind: 'vault', hit })));
        pending
          .then((found) => {
            if (cancelled) return;
            setRows(found);
            setFailure(null);
          })
          .catch((err: unknown) => {
            if (cancelled) return;
            setRows([]);
            setFailure(
              kind === 'vault'
                ? 'No Obsidian vault is connected — Settings › Obsidian chooses one.'
                : `Could not search: ${errorMessage(err)}`,
            );
          });
      },
      query === '' ? 0 : SEARCH_DEBOUNCE_MS,
    );
    return () => {
      cancelled = true;
      window.clearTimeout(handle);
    };
  }, [kind, query, sort]);

  const titles = TITLES[kind];
  const header = useMemo(
    () => (failure ? <div className="dibs-empty ask-mention-error">{failure}</div> : null),
    [failure],
  );

  const attach = (row: Row) => {
    // Read by Rust, every kind: a hidden clip is refused by id, and a vault note is read from
    // its file with the vault's privacy rules — never the snippet the picker drew.
    const pending =
      row.kind === 'vault'
        ? askAttachment('vault', {
            id: row.hit.path,
            vaultId: row.hit.vaultId,
            heading: row.hit.heading ?? null,
          })
        : askAttachment(row.kind, { id: row.kind === 'clip' ? row.clip.id : row.note.id });
    pending
      .then((items) => {
        const first = items[0];
        if (!first) throw new Error('nothing came back to attach');
        onAttach({ key: chipKey(row.kind), kind: row.kind, label: first.label, items });
      })
      .catch((err: unknown) => onRefused(errorMessage(err)));
  };

  return (
    <PickerOverlay<Row>
      label={titles.label}
      placeholder={titles.placeholder}
      query={query}
      onQueryChange={setQuery}
      items={rows}
      getKey={(row) => (row.kind === 'clip' ? row.clip.id : row.kind === 'note' ? row.note.id : row.hit.path + (row.hit.heading ?? ''))}
      renderItem={(row) => (
        <div className="ask-mention-row">
          {row.kind === 'clip' && (
            <>
              <span className="ask-tool-item-label">{clipTitle(row.clip)}</span>{' '}
              <span className="ask-tool-item-detail">
                {[row.clip.source.appName, timeAgo(row.clip.lastCopiedAt)].filter(Boolean).join(' · ')}
              </span>
            </>
          )}
          {row.kind === 'note' && (
            <>
              <span className="ask-tool-item-label">{row.note.title || row.note.preview || 'Untitled'}</span>{' '}
              <span className="ask-tool-item-detail">{timeAgo(row.note.updatedAt)}</span>
            </>
          )}
          {row.kind === 'vault' && (
            <>
              <span className="ask-tool-item-label">{vaultCite(row.hit)}</span>{' '}
              <span className="ask-tool-item-detail">{row.hit.snippet ?? ''}</span>
            </>
          )}
        </div>
      )}
      onActivate={attach}
      emptyMessage={failure ? '' : titles.empty}
      header={header}
      footer={
        <>
          <kbd>↵</kbd> attach · <kbd>esc</kbd> close
        </>
      }
    />
  );
}
