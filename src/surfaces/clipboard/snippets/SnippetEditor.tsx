/**
 * The snippet editor (design §4.3): a name, a body, the placeholders marked and the problems
 * listed — over the panel, in a sheet.
 *
 * **It saves itself, as the note editor does.** The body is written a moment after typing stops and
 * again as the sheet closes; the name is written when it is a valid name, on ↵ or on leaving the
 * field, and a name another snippet holds is said under it ("Taken by ;sig") and not written. A new
 * snippet comes into being at its first valid name.
 *
 * **Closing never throws away what was typed without saying so** (bug hunt 040 #9). Done or ⎋ on a
 * new snippet waits for its name to be written; with no usable name — none, an invalid one, a
 * taken one — the sheet stays, says why under the name, and a second Done or ⎋ closes without it.
 * The same for a rename of an existing snippet, whose body is saved either way. And a name written
 * while the body is being typed never puts the body back as it was (`apply`'s `keep`).
 *
 * **A hidden snippet's body is never here.** Rust does not send it (`store::snippets::get`); the
 * editor says ⌥S shows it, and ⌥S does — after which the body is Rust's to send.
 *
 * The placeholders and problems are Rust's reading of the body (`snippet_check`): one parser,
 * `snippets::template`, which the fuzz target holds.
 */
import { useCallback, useEffect, useRef, useState, type KeyboardEvent } from 'react';
import { isImeKeystroke } from '../accelerator';
import { PanelSheet } from '../PanelSheet';
import {
  checkSnippet,
  createSnippet,
  getSnippet,
  setSnippetSecret,
  snippetError,
  updateSnippet,
  type Snippet,
  type SnippetCheck,
} from './snippetsIpc';
import { isValidName } from './route';
import './snippets.css';

export interface SnippetEditorProps {
  /** The snippet, or `null` for a new one. */
  readonly id: string | null;
  readonly initialName: string;
  readonly focus: 'name' | 'body';
  readonly onClose: () => void;
  readonly notify: (message: string, variant?: 'info' | 'error') => void;
}

/** How long typing rests before the body is written. */
const SAVE_AFTER_MS = 400;

/** The one-line reference under the body. */
export const PLACEHOLDER_HELP =
  '{clipboard} {clipboard:1} {date} {date+1:EEEE} {time} {datetime} {input:Name} {input:Name=default} — \\{date} for the text';

export function SnippetEditor({ id: givenId, initialName, focus, onClose, notify }: SnippetEditorProps) {
  const [id, setId] = useState<string | null>(givenId);
  const [name, setName] = useState(initialName);
  const [body, setBody] = useState('');
  const [secret, setSecret] = useState(false);
  const [loaded, setLoaded] = useState(givenId === null);
  const [nameProblem, setNameProblem] = useState<string | null>(null);
  const [check, setCheck] = useState<SnippetCheck | null>(null);
  const saved = useRef<{ name: string; body: string }>({ name: initialName, body: '' });
  const bodyRef = useRef(body);
  bodyRef.current = body;
  const idRef = useRef(id);
  idRef.current = id;
  const nameField = useRef<HTMLInputElement>(null);
  /**
   * A create in flight: ↵, a blur and the close can all ask for one, and only one is made — and a
   * close that comes while it is (a click on Done blurs the name field first) waits for its answer.
   */
  const creating = useRef<Promise<string | null> | null>(null);
  const bodyField = useRef<HTMLTextAreaElement>(null);

  /**
   * Take what Rust holds. `load` puts its body in the field; `keep` — after a name or a hide was
   * written — leaves the field's body alone when it has been typed in since the last save, so the
   * typing of the round trip is not undone, and the next save writes it.
   */
  const apply = useCallback((s: Snippet, body: 'load' | 'keep' = 'keep') => {
    setId(s.id);
    setName(s.name);
    setSecret(s.secret);
    const typedSince = bodyRef.current !== saved.current.body;
    if (s.body !== null && (body === 'load' || !typedSince)) setBody(s.body);
    saved.current = { name: s.name, body: s.body ?? '' };
  }, []);
  /** A close was asked for and refused, and said why: the next one closes, without what was refused. */
  const warned = useRef(false);
  /** A close is waiting for its name to be written. */
  const closing = useRef(false);

  useEffect(() => {
    if (givenId === null) return;
    let live = true;
    getSnippet(givenId)
      .then((s) => {
        if (!live) return;
        if (s === null) {
          notify('That snippet is gone', 'error');
          onClose();
          return;
        }
        apply(s, 'load');
        setLoaded(true);
      })
      .catch((err: unknown) => notify(snippetError(err), 'error'));
    return () => {
      live = false;
    };
  }, [apply, givenId, notify, onClose]);

  useEffect(() => {
    (focus === 'name' ? nameField : bodyField).current?.focus();
  }, [focus, loaded]);

  // Rust's reading of the body and the name, as they are typed.
  useEffect(() => {
    let live = true;
    const timer = setTimeout(() => {
      checkSnippet(secret ? '' : body, name)
        .then((c) => live && setCheck(c))
        .catch(() => live && setCheck(null));
    }, 120);
    return () => {
      live = false;
      clearTimeout(timer);
    };
  }, [body, name, secret]);

  /**
   * Write the name, when it is a valid one that changed. A new snippet is made here. Resolves to
   * the problem that kept it from being written — shown under the name — or `null`.
   */
  const commitName = useCallback((): Promise<string | null> => {
    const wanted = name.trim();
    if (!isValidName(wanted)) {
      const problem = wanted === '' ? 'A snippet needs a name' : 'Letters, digits, - _ and . only, starting with a letter or digit, and no spaces';
      setNameProblem(problem);
      return Promise.resolve(problem);
    }
    const current = idRef.current;
    if (current !== null && wanted === saved.current.name) return Promise.resolve(null);
    if (current === null && creating.current !== null) return creating.current;
    const write = current === null ? createSnippet(wanted, bodyRef.current) : updateSnippet(current, { name: wanted });
    const written = write
      .then((s) => {
        apply(s);
        idRef.current = s.id;
        setNameProblem(null);
        return null;
      })
      .catch((err: unknown) => {
        const problem = snippetError(err);
        setNameProblem(problem);
        return problem;
      })
      .finally(() => {
        if (current === null) creating.current = null;
      });
    if (current === null) creating.current = written;
    return written;
  }, [apply, name]);

  /**
   * Write the body, when it changed — for an existing snippet; a new one waits for its name. Whether
   * it is written (or had nothing to write), for a caller that must not go on before it is.
   */
  const flushBody = useCallback((): Promise<boolean> => {
    const current = idRef.current;
    if (current === null || secret || bodyRef.current === saved.current.body) return Promise.resolve(true);
    const text = bodyRef.current;
    return updateSnippet(current, { body: text })
      .then((s) => {
        saved.current = { ...saved.current, body: s.body ?? text };
        return true;
      })
      .catch((err: unknown) => {
        notify(snippetError(err), 'error');
        return false;
      });
  }, [notify, secret]);

  useEffect(() => {
    const timer = setTimeout(() => void flushBody(), SAVE_AFTER_MS);
    return () => clearTimeout(timer);
  }, [body, flushBody]);

  // Leaving saves, whichever way the sheet goes.
  const flushRef = useRef(flushBody);
  flushRef.current = flushBody;
  useEffect(
    () => () => {
      void flushRef.current();
    },
    [],
  );

  /** Refuse this close, and say what the next one leaves behind. */
  const refuseClose = useCallback((problem: string, isNew: boolean) => {
    warned.current = true;
    setNameProblem(
      isNew
        ? `${problem} — Done or ⎋ again throws this snippet away`
        : `${problem} — Done or ⎋ again closes, keeping ;${saved.current.name}`,
    );
    nameField.current?.focus();
  }, []);

  const close = useCallback(() => {
    if (closing.current) return;
    const wanted = name.trim();
    const isNew = idRef.current === null;
    const unsavedName = isNew ? wanted !== '' : wanted !== saved.current.name;
    const unsavedBody = isNew && bodyRef.current !== '';
    // Nothing would be lost — or this is the second close, which was told what it drops.
    if ((!unsavedName && !unsavedBody) || warned.current) {
      void flushBody();
      onClose();
      return;
    }
    if (wanted === '') {
      refuseClose('Name it to keep what you typed', isNew);
      return;
    }
    closing.current = true;
    void commitName().then((problem) => {
      closing.current = false;
      if (problem !== null) {
        refuseClose(problem, isNew);
        return;
      }
      void flushBody();
      onClose();
    });
  }, [commitName, flushBody, name, onClose, refuseClose]);

  const toggleSecret = useCallback(() => {
    const current = idRef.current;
    if (current === null) {
      notify('Name the snippet first — then ⌥S hides it');
      return;
    }
    // The edit first, then the hide: a hidden snippet's body cannot be written from an editor that
    // never has it (`store::snippets::update` leaves it be), so a hide that landed first dropped
    // the last thing typed without a word. A write that fails leaves the snippet as it was.
    void flushBody().then((written) => {
      if (!written) return;
      setSnippetSecret(current, !secret)
        .then((s) => {
          apply(s);
          if (s.secret) setBody('');
          notify(s.secret ? `;${s.name} is hidden — its text stays off the screen` : `;${s.name} is shown`);
        })
        .catch((err: unknown) => notify(snippetError(err), 'error'));
    });
  }, [apply, flushBody, notify, secret]);

  /** The editor's own keys, before the sheet's: ⇥ between the two fields, ⌥S, ⎋. */
  const onKey = (event: KeyboardEvent<HTMLElement>, which: 'name' | 'body') => {
    // The ↵ that accepts a conversion and the ⎋ that closes the candidate window are the input
    // method's (`isImeKeystroke`): a name committed from half a word, an editor closed on the
    // candidate window (bug hunt 040 #4). Stopped here, so `PanelSheet`'s ⎋ never sees it either.
    if (isImeKeystroke(event.nativeEvent)) {
      event.stopPropagation();
      return;
    }
    if (event.key === 'Escape') {
      event.preventDefault();
      event.stopPropagation();
      close();
      return;
    }
    if (event.altKey && !event.metaKey && !event.ctrlKey && event.code === 'KeyS') {
      event.preventDefault();
      event.stopPropagation();
      toggleSecret();
      return;
    }
    if (event.key === 'Tab' && !event.metaKey && !event.altKey && !event.ctrlKey) {
      event.preventDefault();
      event.stopPropagation();
      if (which === 'name') {
        void commitName();
        (secret ? nameField : bodyField).current?.focus();
      } else {
        nameField.current?.focus();
      }
      return;
    }
    if (which === 'name' && event.key === 'Enter') {
      event.preventDefault();
      void commitName();
      bodyField.current?.focus();
    }
  };

  const problems = check?.problems ?? [];
  const nameNote = nameProblem ?? (name.trim() !== '' ? (check?.nameProblem ?? null) : null);

  return (
    <PanelSheet title={id === null ? 'New snippet' : `;${saved.current.name}`} label="Snippet editor" onDismiss={close}>
      <label className="dibs-hub-snippetsheet-name">
        <span aria-hidden>;</span>
        <input
          ref={nameField}
          aria-label="Snippet name"
          placeholder="name"
          value={name}
          maxLength={32}
          aria-invalid={nameNote !== null}
          data-default={focus === 'name' ? true : undefined}
          onChange={(e) => {
            setName(e.target.value);
            setNameProblem(null);
            warned.current = false;
          }}
          onBlur={() => void commitName()}
          onKeyDown={(e) => onKey(e, 'name')}
        />
      </label>
      {nameNote !== null && (
        <p className="dibs-hub-snippetsheet-problem" role="alert">
          {nameNote}
        </p>
      )}
      {secret ? (
        <p className="dibs-hub-snippetsheet-hidden">Hidden — its text stays off the screen. ⌥S shows it to edit.</p>
      ) : (
        <textarea
          ref={bodyField}
          className="dibs-hub-snippetsheet-body"
          aria-label="Snippet text"
          placeholder="What it pastes — with {date}, {clipboard} or {input:Name} where they go"
          value={body}
          rows={8}
          data-default={focus === 'body' ? true : undefined}
          onChange={(e) => {
            setBody(e.target.value);
            warned.current = false;
          }}
          onKeyDown={(e) => onKey(e, 'body')}
        />
      )}
      {!secret && problems.length > 0 && (
        <ul className="dibs-hub-snippetsheet-problems" aria-label="Problems">
          {problems.map((p) => (
            <li key={`${p.span.start}-${p.message}`} data-blocks={p.blocks || undefined}>
              <code>{body.slice(p.span.start, p.span.end)}</code> {p.message}
            </li>
          ))}
        </ul>
      )}
      {!secret && (
        <p className="dibs-hub-snippetsheet-help">
          {(check?.placeholders.length ?? 0) > 0 ? `${check!.placeholders.length} placeholder${check!.placeholders.length === 1 ? '' : 's'} · ` : ''}
          {PLACEHOLDER_HELP}
        </p>
      )}
      <div className="dibs-hub-sheet-buttons">
        <button type="button" className="dibs-hub-sheet-btn" onClick={toggleSecret}>
          {secret ? 'Show (⌥S)' : 'Hide (⌥S)'}
        </button>
        <button type="button" className="dibs-hub-sheet-btn" data-primary onClick={close}>
          Done
        </button>
      </div>
    </PanelSheet>
  );
}
