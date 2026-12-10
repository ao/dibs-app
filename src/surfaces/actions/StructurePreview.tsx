/**
 * "Paste table as…" — the converted table, shown before it is pasted.
 *
 * A conversion is a guess about what was copied (which row is the header, where a column
 * ends, whether `02134` is a number), and a paste sends the guess somewhere Dibs cannot take
 * it back from. So the paste verbs open this rather than pasting: the table in the chosen
 * format, the shape Rust read ("12 rows × 3 columns, from CSV"), and ↵ to paste it.
 *
 * Drawn by the ⌘K panel in place of its list, so ⎋ goes back to the verbs. Keys:
 *
 * | Key | Does |
 * |---|---|
 * | ← → | the previous or next format |
 * | 1 – 6 | that format |
 * | ↵ | paste it into the app behind the panel (`paste_structure`) |
 * | ⌘C | copy it as a new clip (the format's `structure.copy*` verb) — unless text is selected in the preview, which ⌘C then copies as usual |
 * | ⎋ | back |
 *
 * Nothing is converted here. The preview is Rust's (`structure_preview`), and the paste
 * converts again in Rust from the clip itself.
 */
import { useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react';
import { isImeKeystroke, matchesChord, parseAccelerator } from '../clipboard/accelerator';
import { refusedPasteBack } from '../clipboard/pasteRefusal';
import { errorMessage, runAction } from './actionsIpc';
import {
  describeShape,
  formatInfo,
  rememberStructureFormat,
  stepFormat,
  STRUCTURE_FORMATS,
  type StructureFormat,
} from './structure';
import { pasteStructure, structurePreview, type StructurePreviewData } from './structureIpc';
import { describeResult, type ToastMessage } from './stackView';
import type { Clip } from './types';

export interface StructurePreviewProps {
  readonly clip: Clip;
  readonly initialFormat: StructureFormat;
  /** ⎋: back to the verbs, or closed when the preview was opened directly (⌥↵). */
  readonly onBack: () => void;
  /** The table went out. The host closes the overlay; Rust has already hidden the panel. */
  readonly onPasted: () => void;
  readonly onNotice: (message: ToastMessage) => void;
}

type Loaded =
  | { readonly status: 'loading' }
  | { readonly status: 'ready'; readonly preview: StructurePreviewData }
  | { readonly status: 'error'; readonly message: string };

const COPY = parseAccelerator('CmdOrCtrl+C');

/**
 * How long a format must stay chosen before it is converted. Each conversion reads the whole
 * clip in Rust — up to 8 MB — and a user stepping through formats with → → → wants the last.
 */
const SETTLE_MS = 150;

/** Text the user has selected in the page — which ⌘C must copy rather than be taken from. */
function hasSelection(): boolean {
  const selection = typeof window === 'undefined' ? null : window.getSelection();
  return selection !== null && selection.toString() !== '';
}

export function StructurePreview({ clip, initialFormat, onBack, onPasted, onNotice }: StructurePreviewProps) {
  const [format, setFormat] = useState<StructureFormat>(initialFormat);
  const [loaded, setLoaded] = useState<Loaded>({ status: 'loading' });
  const [pasting, setPasting] = useState(false);

  // The first format converts at once; a change waits until the user has settled on one, and
  // a change while a conversion is in flight discards its answer.
  const settled = useRef(false);
  useEffect(() => {
    let live = true;
    setLoaded({ status: 'loading' });
    const load = () =>
      structurePreview(clip.id, format).then(
        (preview) => {
          if (live) setLoaded({ status: 'ready', preview });
        },
        (err: unknown) => {
          if (live) setLoaded({ status: 'error', message: errorMessage(err) });
        },
      );
    let timer: ReturnType<typeof setTimeout> | undefined;
    if (settled.current) timer = setTimeout(() => void load(), SETTLE_MS);
    else void load();
    settled.current = true;
    return () => {
      live = false;
      if (timer !== undefined) clearTimeout(timer);
    };
  }, [clip.id, format]);

  const ready = loaded.status === 'ready';

  // The format on screen — the one Rust answered with — and not the one last chosen: what ↵
  // pastes is what the user is looking at.
  const shown = loaded.status === 'ready' ? loaded.preview.format : null;

  const paste = useCallback(() => {
    // One paste per press, and none of a preview that did not load: ↵ on an error is not
    // consent to paste whatever Rust would have made of the clip.
    if (pasting || shown === null) return;
    setPasting(true);
    pasteStructure(clip.id, shown).then(
      () => {
        rememberStructureFormat(shown);
        onPasted();
      },
      (err: unknown) => {
        setPasting(false);
        // The same refusals as a clip's paste, in the same words: `paste_structure` ends in
        // `paste_clip`'s own delivery, so when macOS would not let Dibs press ⌘V the table
        // is on the clipboard, and "Paste failed" would be false about the one thing the
        // user needs to know.
        const refused = refusedPasteBack(err);
        onNotice(
          refused !== null
            ? { message: refused.message, variant: refused.variant }
            : { message: `Paste failed: ${errorMessage(err)}`, variant: 'error' },
        );
      },
    );
  }, [clip.id, onNotice, onPasted, pasting, shown]);

  const copy = useCallback(() => {
    if (shown === null) return;
    const info = formatInfo(shown);
    runAction({ id: info.copyVerb, clipId: clip.id, query: '' }).then(
      (result) => {
        const outcome = describeResult(result, `Copy as ${info.label}`);
        if (outcome !== null) onNotice(outcome);
      },
      (err: unknown) => onNotice({ message: `Neither copied nor kept — ${errorMessage(err)}`, variant: 'error' }),
    );
  }, [clip.id, onNotice, shown]);

  // A layout effect, not a passive one. The handler is this render's — `paste` reads `shown`, the
  // format on screen — and React runs a commit's passive effects in a later task than the commit
  // (it yields to paint first). Bound in `useEffect`, the listener in place while the converted
  // table was already on screen was the "Converting…" render's, whose `shown` is `null`, so a ↵
  // that landed between the two did nothing and said nothing. A layout effect re-binds it inside
  // the commit, before the table can be seen.
  useLayoutEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (isImeKeystroke(event)) return;
      const plain = !event.metaKey && !event.ctrlKey && !event.altKey && !event.shiftKey;
      if (event.code === 'Escape') {
        event.preventDefault();
        onBack();
        return;
      }
      if (plain && (event.code === 'ArrowRight' || event.code === 'ArrowLeft')) {
        event.preventDefault();
        setFormat((current) => stepFormat(current, event.code === 'ArrowRight' ? 1 : -1));
        return;
      }
      const digit = /^Digit([1-9])$/.exec(event.code);
      if (plain && digit) {
        const chosen = STRUCTURE_FORMATS[Number(digit[1]) - 1];
        if (chosen) {
          event.preventDefault();
          setFormat(chosen.format);
        }
        return;
      }
      if (plain && (event.code === 'Enter' || event.code === 'NumpadEnter')) {
        event.preventDefault();
        paste();
        return;
      }
      if (matchesChord(event, COPY) && !hasSelection()) {
        event.preventDefault();
        copy();
      }
    };
    document.addEventListener('keydown', onKeyDown);
    return () => document.removeEventListener('keydown', onKeyDown);
  }, [copy, onBack, paste]);

  return (
    <section className="dibs-actions-structure" aria-label="Paste table as">
      <div className="dibs-actions-structure-head">
        <span className="dibs-actions-structure-title">Paste table as</span>
        {ready && (
          <span className="dibs-actions-structure-shape">
            {describeShape(loaded.preview.rows, loaded.preview.columns, loaded.preview.source)}
          </span>
        )}
      </div>

      <div className="dibs-actions-structure-tabs" role="tablist" aria-label="Format">
        {STRUCTURE_FORMATS.map((info, i) => (
          <button
            key={info.format}
            type="button"
            role="tab"
            className="dibs-actions-structure-tab"
            aria-selected={info.format === format}
            // The panel is a keyboard surface: the tabs answer the mouse, and the keys above
            // answer everything else, so focus stays where the panel keeps it.
            tabIndex={-1}
            onClick={() => setFormat(info.format)}
          >
            <span className="dibs-actions-structure-key">{i + 1}</span>
            {info.label}
          </button>
        ))}
      </div>

      <div className="dibs-actions-structure-body" role="tabpanel" aria-label={`${formatInfo(format).label} preview`}>
        {loaded.status === 'loading' && <p className="dibs-actions-meta">Converting…</p>}
        {loaded.status === 'error' && (
          <div className="dibs-empty">
            <p className="dibs-actions-error">{loaded.message}</p>
            <p className="dibs-actions-meta">
              <kbd>⎋</kbd> to go back.
            </p>
          </div>
        )}
        {ready && <pre className="dibs-actions-structure-text">{loaded.preview.text}</pre>}
        {ready && loaded.preview.truncated && (
          <p className="dibs-actions-meta">The start of the table — the paste converts all {loaded.preview.rows} rows.</p>
        )}
      </div>

      <div className="dibs-footer dibs-actions-footer">
        <span className="dibs-actions-hints">
          <button type="button" className="dibs-actions-retry" tabIndex={-1} disabled={!ready || pasting} onClick={paste}>
            <kbd>↵</kbd> Paste
          </button>
          <button type="button" className="dibs-actions-retry" tabIndex={-1} disabled={!ready} onClick={copy}>
            <kbd>⌘C</kbd> Copy
          </button>
        </span>
        <span className="dibs-actions-hints">
          <span>
            <kbd>←</kbd>
            <kbd>→</kbd> format
          </span>
          <span>
            <kbd>⎋</kbd> back
          </span>
        </span>
      </div>
    </section>
  );
}
