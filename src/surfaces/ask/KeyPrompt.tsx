import { useEffect, useRef, useState } from 'react';

export interface KeyPromptProps {
  providerId: string;
  providerName: string;
  /** What follows saving — "Save and send" reads better than a bare "Save". */
  pending: boolean;
  onSave: (key: string) => Promise<void>;
  onCancel: () => void;
  /**
   * A key is already stored, and this one replaces it. Changes the words only: the field is
   * empty either way, because no command returns the key it would be showing.
   */
  replacing?: boolean;
  /**
   * Where it is drawn. `ask` is the band under the composer; `settings` is the same prompt
   * inside a Settings › Ask provider row, wearing that pane's field and buttons.
   */
  variant?: 'ask' | 'settings';
}

/** The two skins. One component, so the rules below hold in both places by construction. */
const CLASSES = {
  ask: {
    root: 'ask-keyprompt',
    head: 'ask-keyprompt-head',
    title: 'ask-keyprompt-title',
    note: 'ask-keyprompt-note',
    row: 'ask-keyprompt-row',
    field: 'dibs-search ask-keyprompt-field',
    save: 'ask-keyprompt-save',
    cancel: 'ask-keyprompt-cancel',
    error: 'ask-keyprompt-error',
  },
  settings: {
    root: 'dibs-set-keyprompt',
    head: 'dibs-set-keyprompt-head',
    title: 'dibs-set-keyprompt-title',
    note: 'dibs-set-hint',
    row: 'dibs-set-keyprompt-row',
    field: 'dibs-input dibs-set-keyfield',
    save: 'dibs-set-button dibs-set-keysave',
    cancel: 'dibs-set-button',
    error: 'dibs-set-error',
  },
} as const;

/**
 * The inline API key prompt (spec §10).
 *
 * A missing key is the one failure with an unambiguous remedy, so it gets a field
 * here instead of a message pointing at a settings window the user then has to
 * find. It appears where the question was typed, keeps the question, and sends it
 * once the key is stored. Settings › Ask draws the same prompt in a provider's row, and ⌘M
 * and a rejected key's error both open it to *replace* a stored key.
 *
 * ## What this component deliberately cannot do
 *
 * It cannot show a stored key, and no version of it should. There is no command
 * that returns one — `ApiKey` is not serialisable on the Rust side, by design — so
 * the honest field is always empty: it accepts a new key, it never reflects the
 * existing one. `keyStored` is the only thing the UI is entitled to know, and the
 * picker already shows that.
 *
 * The value lives in local state for exactly as long as it takes to type it, is
 * cleared the moment `onSave` resolves, and is never logged, never put in a
 * `title`, and never written to a setting. `type="password"` with autocomplete off
 * keeps the browser and any password manager out of it too.
 */
export function KeyPrompt({
  providerId,
  providerName,
  pending,
  onSave,
  onCancel,
  replacing = false,
  variant = 'ask',
}: KeyPromptProps) {
  const [value, setValue] = useState('');
  const [busy, setBusy] = useState(false);
  const [failure, setFailure] = useState<string | null>(null);
  const inputRef = useRef<HTMLInputElement>(null);
  const css = CLASSES[variant];

  // Focus follows the remedy: the user pressed ↵ expecting an answer and got a
  // field instead, so the field had better be the thing the next keystroke fills.
  useEffect(() => {
    inputRef.current?.focus();
  }, [providerId]);

  async function save(): Promise<void> {
    const key = value.trim();
    if (!key || busy) return;
    setBusy(true);
    setFailure(null);
    try {
      await onSave(key);
      // Out of component state as soon as the Keychain has it.
      setValue('');
    } catch (err) {
      setFailure(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  }

  // In Ask the prompt interrupts a send, so it says what the send needs; in Settings nothing
  // was interrupted — and a hosted OpenAI-compatible endpoint takes a key without needing one.
  const title = replacing
    ? `Replace the ${providerName} API key`
    : variant === 'settings'
      ? `Add an API key for ${providerName}`
      : `${providerName} needs an API key`;
  const note = replacing
    ? 'The saved key stays in use until you save this one. Stored in the macOS Keychain; Dibs cannot read it back.'
    : 'Stored in the macOS Keychain. Dibs cannot read it back.';

  return (
    <div
      className={css.root}
      role="group"
      aria-label={replacing ? `Replace the API key for ${providerName}` : `Add an API key for ${providerName}`}
    >
      <div className={css.head}>
        <span className={css.title}>{title}</span>
        <span className={css.note}>{note}</span>
      </div>

      <form
        className={css.row}
        onSubmit={(e) => {
          e.preventDefault();
          void save();
        }}
      >
        <input
          ref={inputRef}
          className={css.field}
          type="password"
          value={value}
          onChange={(e) => setValue(e.target.value)}
          onKeyDown={(e) => {
            // Esc belongs to the prompt while it is open, not to the panel.
            if (e.key === 'Escape') {
              e.preventDefault();
              e.stopPropagation();
              onCancel();
            }
          }}
          placeholder={replacing ? `Paste a new ${providerName} API key` : `Paste your ${providerName} API key`}
          aria-label={`${providerName} API key`}
          autoComplete="off"
          spellCheck={false}
          disabled={busy}
        />
        <button type="submit" className={css.save} disabled={busy || value.trim() === ''}>
          {busy ? 'Saving…' : pending ? 'Save and send' : 'Save'}
        </button>
        <button type="button" className={css.cancel} onClick={onCancel} disabled={busy}>
          Cancel
        </button>
      </form>

      {failure && (
        <div className={css.error} role="alert">
          Could not store the key: {failure}
        </div>
      )}
    </div>
  );
}
