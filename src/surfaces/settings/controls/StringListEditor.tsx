/**
 * `stringList` — add / remove editor.
 *
 * Entries are chips rather than editable fields: every string list in the schema
 * holds an *identifier* (bundle IDs, pasteboard UTIs, regexps), and a half-typed
 * identifier is not a state worth persisting. Adding and removing is the whole
 * interaction; a typo is a remove and a re-add.
 *
 * Monospaced, because `com.agilebits.onepassword7` and `public.utf8-plain-text`
 * are read character by character.
 */
import { useState } from 'react';
import { isImeKeystroke } from '../../clipboard/accelerator';

export interface StringListEditorProps {
  id: string;
  labelledBy: string;
  describedBy?: string | undefined;
  /** Used for the add field's accessible name — the setting's own label. */
  itemLabel: string;
  values: readonly string[];
  invalid?: boolean;
  placeholder?: string | undefined;
  onChange: (next: string[]) => void;
}

export function StringListEditor({
  id,
  labelledBy,
  describedBy,
  itemLabel,
  values,
  invalid,
  placeholder,
  onChange,
}: StringListEditorProps) {
  const [draft, setDraft] = useState('');
  const [message, setMessage] = useState<string | null>(null);

  const add = () => {
    const entry = draft.trim();
    if (entry === '') return;
    if (values.includes(entry)) {
      setMessage(`“${entry}” is already listed.`);
      return;
    }
    setMessage(null);
    setDraft('');
    onChange([...values, entry]);
  };

  return (
    <div
      className="dibs-set-listedit"
      id={id}
      role="group"
      aria-labelledby={labelledBy}
      aria-describedby={describedBy}
      aria-invalid={invalid || undefined}
    >
      {values.length === 0 ? (
        <p className="dibs-set-hint">Nothing listed.</p>
      ) : (
        <ul className="dibs-chips">
          {values.map((entry) => (
            <li key={entry} className="dibs-chip">
              <span className="dibs-chip-text">{entry}</span>
              <button
                type="button"
                className="dibs-set-ghost"
                aria-label={`Remove ${entry}`}
                onClick={() => onChange(values.filter((v) => v !== entry))}
              >
                ✕
              </button>
            </li>
          ))}
        </ul>
      )}

      <div className="dibs-set-inline">
        <input
          type="text"
          className="dibs-input dibs-input-text"
          aria-label={`Add to ${itemLabel}`}
          value={draft}
          placeholder={placeholder}
          spellCheck={false}
          autoComplete="off"
          onChange={(e) => {
            setDraft(e.target.value);
            setMessage(null);
          }}
          onKeyDown={(e) => {
            // Not on the ↵ that accepts a candidate, which would add the entry with the
            // composition still in it. See `isImeKeystroke`.
            if (e.key === 'Enter' && !isImeKeystroke(e.nativeEvent)) {
              e.preventDefault();
              add();
            }
          }}
        />
        <button
          type="button"
          className="dibs-set-button"
          onClick={add}
          disabled={draft.trim() === ''}
        >
          Add
        </button>
      </div>

      {message !== null && (
        <p className="dibs-set-error" role="alert">
          {message}
        </p>
      )}
    </div>
  );
}
