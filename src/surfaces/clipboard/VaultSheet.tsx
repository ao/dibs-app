/**
 * What the `obsidian.*` verbs open (`actions/obsidian.rs` names the view; this draws it).
 *
 * - **`vault-append-today`** — no questions: it adds the clip to today's note at once and says
 *   "Adding…" meanwhile, because a daily note made from a Templater template is created by
 *   Obsidian and Dibs waits for it (up to fifteen seconds).
 * - **`vault-append`** — pick a note (the field searches the index; empty lists the most
 *   recently edited), then append at its end.
 * - **`vault-new-note`** — a title (the clip's first line to start with) and a template.
 *
 * Every write goes by clip id; Rust reads the clip and refuses a hidden one. The result comes
 * back to the host as a `VaultWrite`, which it turns into a toast with **Open**.
 */
import { useEffect, useMemo, useRef, useState, type KeyboardEvent } from 'react';
import { PanelSheet } from './PanelSheet';
import {
  titleFromText,
  vaultAppendClip,
  vaultCreateFromClip,
  vaultSearch,
  vaultTemplates,
  type VaultHit,
  type VaultTemplate,
  type VaultWrite,
} from './vaultIpc';
import './vault.css';

export const VAULT_VIEWS = ['vault-append-today', 'vault-append', 'vault-new-note'] as const;
export type VaultView = (typeof VAULT_VIEWS)[number];

export function isVaultView(view: string): view is VaultView {
  return (VAULT_VIEWS as readonly string[]).includes(view);
}

export interface VaultSheetProps {
  readonly view: VaultView;
  readonly clipId: string;
  /** The clip's preview, for the new note's title. */
  readonly clipText: string;
  /** The vault the sheet was opened on; every write goes there. */
  readonly vaultRoot: string | null;
  readonly onDone: (written: VaultWrite) => void;
  readonly onError: (message: string) => void;
  readonly onDismiss: () => void;
}

function message(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}

export function VaultSheet(props: VaultSheetProps) {
  switch (props.view) {
    case 'vault-append-today':
      return <AppendToday {...props} />;
    case 'vault-append':
      return <AppendToNote {...props} />;
    case 'vault-new-note':
      return <NewNote {...props} />;
  }
}

function AppendToday({ clipId, vaultRoot, onDone, onError, onDismiss }: VaultSheetProps) {
  const started = useRef(false);
  useEffect(() => {
    // Once, even under StrictMode's double effect: this is a write.
    if (started.current) return;
    started.current = true;
    vaultAppendClip(clipId, { kind: 'today' }, vaultRoot)
      .then(onDone)
      .catch((err: unknown) => onError(message(err)));
  }, [clipId, onDone, onError, vaultRoot]);
  return (
    <PanelSheet title="Adding to today's note…" onDismiss={onDismiss}>
      <p className="dibs-hub-sheet-note">
        If today's note is made from a Templater template, Obsidian creates it first and Dibs
        waits for it. Hiding this does not stop it, and adding again before it finishes is
        refused rather than done twice.
      </p>
      <div className="dibs-hub-sheet-buttons">
        <button type="button" className="dibs-hub-sheet-btn" onClick={onDismiss}>
          Hide
        </button>
      </div>
    </PanelSheet>
  );
}

function AppendToNote({ clipId, vaultRoot, onDone, onError, onDismiss }: VaultSheetProps) {
  const [query, setQuery] = useState('');
  const [hits, setHits] = useState<readonly VaultHit[]>([]);
  const [selected, setSelected] = useState(0);
  const [busy, setBusy] = useState(false);
  const chosen = hits[selected];

  useEffect(() => {
    let live = true;
    const timer = setTimeout(() => {
      vaultSearch(query, 30)
        .then((found) => {
          if (!live) return;
          setHits(found);
          setSelected(0);
        })
        .catch(() => live && setHits([]));
    }, 60);
    return () => {
      live = false;
      clearTimeout(timer);
    };
  }, [query]);

  const add = () => {
    if (!chosen || busy) return;
    setBusy(true);
    vaultAppendClip(clipId, { kind: 'note', path: chosen.path }, vaultRoot)
      .then(onDone)
      .catch((err: unknown) => {
        setBusy(false);
        onError(message(err));
      });
  };

  const onFieldKey = (event: KeyboardEvent<HTMLInputElement>) => {
    if (event.key === 'ArrowDown') {
      event.preventDefault();
      setSelected((i) => Math.min(i + 1, Math.max(0, hits.length - 1)));
    } else if (event.key === 'ArrowUp') {
      event.preventDefault();
      setSelected((i) => Math.max(0, i - 1));
    } else if (event.key === 'Enter') {
      event.preventDefault();
      add();
    }
  };

  return (
    <PanelSheet title="Append to note" onDismiss={onDismiss}>
      <input
        className="dibs-hub-vaultsheet-field"
        placeholder="Find a note in your vault"
        aria-label="Find a note in your vault"
        value={query}
        data-default
        onChange={(e) => setQuery(e.target.value)}
        onKeyDown={onFieldKey}
      />
      <ul className="dibs-hub-vaultsheet-list" role="listbox" aria-label="Notes">
        {hits.map((hit, i) => (
          <li
            key={hit.path}
            role="option"
            aria-selected={i === selected}
            onMouseDown={() => setSelected(i)}
            onDoubleClick={add}
          >
            {hit.title}
            {hit.folder !== '' && <span className="dibs-hub-vaultwhere"> · {hit.folder}</span>}
          </li>
        ))}
        {hits.length === 0 && <li aria-disabled="true">No note matches</li>}
      </ul>
      <p className="dibs-hub-sheet-note">
        Dibs adds at the end. It does not rewrite the middle of a note while another editor may
        have it open.
      </p>
      <div className="dibs-hub-sheet-buttons">
        <button type="button" className="dibs-hub-sheet-btn" onClick={onDismiss}>
          Cancel
        </button>
        <button type="button" className="dibs-hub-sheet-btn" data-primary disabled={!chosen || busy} onClick={add}>
          Append
        </button>
      </div>
    </PanelSheet>
  );
}

function NewNote({ clipId, clipText, vaultRoot, onDone, onError, onDismiss }: VaultSheetProps) {
  const [title, setTitle] = useState(() => titleFromText(clipText));
  const [templates, setTemplates] = useState<readonly VaultTemplate[]>([]);
  const [template, setTemplate] = useState('');
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    let live = true;
    vaultTemplates()
      .then((t) => live && setTemplates(t))
      .catch(() => live && setTemplates([]));
    return () => {
      live = false;
    };
  }, []);

  const usable = useMemo(() => templates.filter((t) => !t.templater && !t.problem), [templates]);
  const unavailable = useMemo(() => templates.filter((t) => t.problem), [templates]);

  const create = () => {
    if (busy || title.trim() === '') return;
    setBusy(true);
    vaultCreateFromClip(clipId, title.trim(), template === '' ? null : template, vaultRoot)
      .then(onDone)
      .catch((err: unknown) => {
        setBusy(false);
        onError(message(err));
      });
  };

  return (
    <PanelSheet title="New note from clip" onDismiss={onDismiss}>
      <input
        className="dibs-hub-vaultsheet-field"
        aria-label="Title"
        placeholder="Title"
        value={title}
        data-default
        onChange={(e) => setTitle(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === 'Enter') {
            e.preventDefault();
            create();
          }
        }}
      />
      <label className="dibs-hub-vaultsheet-label">
        Template
        <select className="dibs-hub-vaultsheet-field" value={template} onChange={(e) => setTemplate(e.target.value)}>
          <option value="">None</option>
          {templates.map((t) => (
            <option key={t.path} value={t.path} disabled={t.templater || Boolean(t.problem)}>
              {t.problem
                ? `${t.name} (${t.problem})`
                : t.templater
                  ? `${t.name} (Templater — only Obsidian can run it)`
                  : t.name}
            </option>
          ))}
        </select>
      </label>
      {unavailable.length > 0 && (
        <p className="dibs-hub-sheet-note">Unavailable templates stay listed and disabled; each row says why.</p>
      )}
      {templates.length > 0 && usable.length === 0 && unavailable.length === 0 && (
        <p className="dibs-hub-sheet-note">Every template here uses Templater, which only Obsidian can run.</p>
      )}
      <p className="dibs-hub-sheet-note">The note records where the clip came from and when, in its frontmatter.</p>
      <div className="dibs-hub-sheet-buttons">
        <button type="button" className="dibs-hub-sheet-btn" onClick={onDismiss}>
          Cancel
        </button>
        <button type="button" className="dibs-hub-sheet-btn" data-primary disabled={busy || title.trim() === ''} onClick={create}>
          Create
        </button>
      </div>
    </PanelSheet>
  );
}
