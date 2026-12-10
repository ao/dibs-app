/**
 * A snippet's questions, asked before it is pasted (design §4.5): one field per question, in the
 * order the body asks them, the first filled from `;name text` or each from its default — and what
 * ↵ will paste, drawn below as it is typed. Nothing is drawn for a hidden snippet: Rust sends no
 * expansion for one (census row S3).
 *
 * ↵ pastes, ⌘C copies, ⇥ and ⇧⇥ move between the questions, ⎋ goes back.
 */
import { useEffect, useMemo, useRef, useState, type KeyboardEvent } from 'react';
import { isImeKeystroke } from '../accelerator';
import { PanelSheet } from '../PanelSheet';
import { previewSnippet, type SnippetAnswer, type SnippetSummary } from './snippetsIpc';
import './snippets.css';

export interface SnippetInputsProps {
  readonly summary: SnippetSummary;
  /** `;name text`'s text, for the first question. */
  readonly first: string | null;
  readonly onPaste: (answers: SnippetAnswer[]) => void;
  readonly onCopy: (answers: SnippetAnswer[]) => void;
  readonly onDismiss: () => void;
}

export function SnippetInputs({ summary, first, onPaste, onCopy, onDismiss }: SnippetInputsProps) {
  const [values, setValues] = useState<string[]>(() =>
    summary.inputs.map((input, i) => (i === 0 && first !== null && first !== '' ? first : (input.default ?? ''))),
  );
  const [preview, setPreview] = useState<{ text: string | null; error: string | null }>({ text: null, error: null });
  const fields = useRef<(HTMLInputElement | null)[]>([]);
  const answers = useMemo(
    (): SnippetAnswer[] => summary.inputs.map((input, i) => ({ label: input.label, value: values[i] ?? '' })),
    [summary.inputs, values],
  );

  useEffect(() => {
    let live = true;
    const timer = setTimeout(() => {
      previewSnippet(summary.id, answers)
        .then((p) => live && setPreview({ text: p.text, error: p.error }))
        .catch(() => live && setPreview({ text: null, error: null }));
    }, 150);
    return () => {
      live = false;
      clearTimeout(timer);
    };
  }, [answers, summary.id]);

  useEffect(() => {
    // The first question with nothing in it, or the first.
    const empty = values.findIndex((v) => v === '');
    fields.current[empty >= 0 ? empty : 0]?.focus();
    // Once, on open: the values are the ones the sheet opened with.
  }, []);

  const onKey = (event: KeyboardEvent<HTMLInputElement>, i: number) => {
    // The ↵ that accepts a conversion and the ⎋ that closes the candidate window are the input
    // method's (`isImeKeystroke`): pasted, the answer was half a word, and the ⎋ closed the sheet
    // (bug hunt 040 #4). Stopped here, so `PanelSheet`'s ⎋ never sees it either.
    if (isImeKeystroke(event.nativeEvent)) {
      event.stopPropagation();
      return;
    }
    if (event.key === 'Tab' && !event.metaKey && !event.altKey && !event.ctrlKey) {
      event.preventDefault();
      event.stopPropagation();
      const n = summary.inputs.length;
      fields.current[(i + (event.shiftKey ? n - 1 : 1)) % n]?.focus();
      return;
    }
    if (event.key === 'Enter' && !event.metaKey && !event.altKey && !event.ctrlKey && !event.shiftKey) {
      event.preventDefault();
      onPaste(answers);
      return;
    }
    if (event.metaKey && !event.altKey && !event.ctrlKey && event.code === 'KeyC') {
      const input = event.currentTarget;
      if (input.selectionStart !== input.selectionEnd) return;
      event.preventDefault();
      onCopy(answers);
    }
  };

  return (
    <PanelSheet title={`;${summary.name}`} label={`Fill in ;${summary.name}`} onDismiss={onDismiss}>
      {summary.inputs.map((input, i) => (
        <label key={input.label} className="dibs-hub-snippetsheet-question">
          <span>{input.label}</span>
          <input
            ref={(el) => {
              fields.current[i] = el;
            }}
            aria-label={input.label}
            value={values[i] ?? ''}
            maxLength={4096}
            onChange={(e) => {
              const next = [...values];
              next[i] = e.target.value;
              setValues(next);
            }}
            onKeyDown={(e) => onKey(e, i)}
          />
        </label>
      ))}
      {summary.secret ? (
        <p className="dibs-hub-snippetsheet-hidden">Hidden — what it pastes stays off the screen.</p>
      ) : preview.error !== null ? (
        <p className="dibs-hub-snippetsheet-problem" role="alert">
          {preview.error}
        </p>
      ) : (
        <pre className="dibs-hub-snippetsheet-preview" aria-label="What it pastes">
          {preview.text ?? ''}
        </pre>
      )}
      <div className="dibs-hub-sheet-buttons">
        <button type="button" className="dibs-hub-sheet-btn" onClick={onDismiss}>
          Cancel
        </button>
        <button type="button" className="dibs-hub-sheet-btn" onClick={() => onCopy(answers)}>
          Copy (⌘C)
        </button>
        <button type="button" className="dibs-hub-sheet-btn" data-primary onClick={() => onPaste(answers)}>
          Paste (↵)
        </button>
      </div>
    </PanelSheet>
  );
}
