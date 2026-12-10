/**
 * The answer to what you just typed, when it means something — a sum, a conversion, a time
 * somewhere else, a date, a rate, the weather.
 *
 * ## Why Rust decides
 *
 * `src-tauri/src/answers/` is a router of grammars with NEVER and ALWAYS corpora — hundreds of
 * strings that must not answer (`PST file`, `weather app`, a phone number) beside the ones that
 * must. A second copy here would be a second set of corpora to keep in agreement. This hook asks
 * `answer_query` and draws what comes back; `null` is the ordinary case.
 *
 * ## The row is reserved, not late
 *
 * Currency and weather may need a fetch. Rust never waits for one: it answers at once with a
 * `pending` row and fetches in the background, then emits `answers:ready`, and this hook asks
 * again — a cache hit — so the row that was already drawn fills in and the list under it does
 * not move.
 *
 * ## A forecast waits for the query to be still
 *
 * Each keystroke of `weather in san francisco` used to be a request — for `san`, a city in Mali,
 * among others (the re-check, 2026-10-27). So asks while typing say `typing`, and Rust fetches no
 * forecast for them; once the query has been still for `SETTLE_MS` the hook asks once more with
 * `settled`, and Rust fetches unless the city could be the start of a longer name. ↵ on such a
 * row asks with `now`.
 *
 * ## What the webview knows that Rust does not
 *
 * The locale and the clock style: °F and the 12-hour clock are preferences, and the webview's
 * `navigator.language` and `Intl` are where macOS hands them over. Where the Mac *is* (which
 * `IST` or which `$`) Rust reads from the system time zone.
 */
import { useCallback, useEffect, useRef, useState } from 'react';
import type { Answer } from '@dibs/api';
import { invoke } from '../../ipc/client';
import { onDibsEvent } from '../../ipc/events';

/**
 * The same 60ms the clip and note searches use, for the reason `useCalc` had: the answer is the
 * *first* row, so it must not arrive late above a list a finger is already moving through.
 */
const DEBOUNCE_MS = 60;

/**
 * How long the answer row's slot is held, empty and inert, after the query stops having an
 * answer — the debounce before a new one, or a keystroke that stops the grammar matching
 * (`2+2` → `2+2a` → `2+2`). Dropping the row at once moved every row under it by a row and a
 * half (the re-check, 2026-10-27); holding it longer would be an empty row that means nothing.
 */
const GRACE_MS = 200;

/** How long the query must be still before a forecast may be fetched for it. */
const SETTLE_MS = 500;

/** Which keystroke an ask is: Rust fetches a forecast only for `settled` and `now`. */
type FetchMode = 'typing' | 'settled' | 'now';

export interface UseAnswer {
  /** The answer, or `null` — which is the ordinary case. */
  readonly answer: Answer | null;
  /** ↵ on a row that fetches (`fetchOnEnter`): ask Rust to fetch it now. */
  readonly fetchNow: () => void;
}

/** The webview's locale and whether its clock is 12-hour, as `answer_query` takes them. */
export function clockAndLocale(): { locale: string | null; hour12: boolean | null } {
  try {
    const options = new Intl.DateTimeFormat(undefined, { hour: 'numeric' }).resolvedOptions();
    const cycle = options.hourCycle;
    return {
      locale: typeof navigator !== 'undefined' ? navigator.language : options.locale,
      hour12: cycle === undefined ? null : cycle === 'h11' || cycle === 'h12',
    };
  } catch {
    return { locale: null, hour12: null };
  }
}

/**
 * @param live `answers.live`, so turning it on from the row asks again at once rather than at the
 * next keystroke.
 */
export function useAnswer(query: string, enabled: boolean, live: boolean): UseAnswer {
  const [answer, setAnswer] = useState<Answer | null>(null);

  /** The newest request. An out-of-order reply must not overwrite a newer answer. */
  const latest = useRef(0);
  /** The latest reply, read by the settle timer without re-arming it. */
  const latestAnswer = useRef<Answer | null>(null);

  const ask = useCallback((trimmed: string, fetch: FetchMode) => {
    const seq = ++latest.current;
    const { locale, hour12 } = clockAndLocale();
    invoke<Answer | null>('answer_query', { query: trimmed, locale, hour12, fetch })
      .then((next) => {
        if (seq !== latest.current) return;
        latestAnswer.current = next ?? null;
        setAnswer(next ?? null);
      })
      .catch((err: unknown) => {
        // Debug, not a toast. `answer_query` cannot fail for a reason the user can act on — a
        // fetch that fails is an answer row saying so — so the only way here is a backend
        // without the command, and then the honest behaviour is no answer row and a list that
        // works.
        if (seq !== latest.current) return;
        latestAnswer.current = null;
        setAnswer(null);
        console.debug('[clipboard] answers unavailable', err);
      });
  }, []);

  useEffect(() => {
    const trimmed = query.trim();
    if (!enabled || trimmed === '') {
      latest.current += 1;
      latestAnswer.current = null;
      setAnswer(null);
      return;
    }
    const timer = setTimeout(() => ask(trimmed, 'typing'), DEBOUNCE_MS);
    // Still for `SETTLE_MS`: ask once more, allowing a fetch — only when the reply was a row
    // Rust reserved while typing.
    const settle = setTimeout(() => {
      const reply = latestAnswer.current;
      if (reply !== null && reply.query === trimmed && reply.pending && reply.fetchOnEnter) {
        ask(trimmed, 'settled');
      }
    }, SETTLE_MS);
    return () => {
      clearTimeout(timer);
      clearTimeout(settle);
    };
  }, [ask, enabled, query, live]);

  // `answers:ready`: a fetch ended, so ask again for what is typed now — not a keystroke, so it
  // may fetch, though it is a cache hit.
  const queryNow = useRef(query);
  queryNow.current = query;
  const enabledNow = useRef(enabled);
  enabledNow.current = enabled;
  useEffect(() => {
    let unlisten: (() => void) | undefined;
    let mounted = true;
    void onDibsEvent('answers:ready', () => {
      const trimmed = queryNow.current.trim();
      if (enabledNow.current && trimmed !== '') ask(trimmed, 'settled');
    }).then((off) => {
      if (mounted) unlisten = off;
      else off();
    });
    return () => {
      mounted = false;
      unlisten?.();
    };
  }, [ask]);

  const fetchNow = useCallback(() => {
    const trimmed = query.trim();
    if (enabled && trimmed !== '') ask(trimmed, 'now');
  }, [ask, enabled, query]);

  // Only an answer to the query in the field now. A reply to `2+2` that is still in state after
  // a `0` was typed is not drawn under `2+20` — and so cannot be pasted there (the re-check).
  const current = query.trim();
  const fresh = enabled && answer !== null && answer.query === current ? answer : null;

  // The last fresh answer, kept for `GRACE_MS` after the query stopped having one.
  const [held, setHeld] = useState<Answer | null>(null);
  useEffect(() => {
    if (fresh !== null) {
      setHeld(fresh);
      return;
    }
    if (held === null) return;
    const timer = setTimeout(() => setHeld(null), GRACE_MS);
    return () => clearTimeout(timer);
  }, [fresh, held]);

  if (fresh !== null) return { answer: fresh, fetchNow };
  if (held === null || !enabled || current === '') return { answer: null, fetchNow };
  // The slot, reserved: the same kind of row, nothing in it, nothing to paste, copy or fetch.
  return {
    answer: {
      ...held,
      query: current,
      expression: current,
      text: '…',
      valueToPaste: '',
      subtitle: '',
      needsLive: false,
      pending: true,
      fetchOnEnter: false,
    },
    fetchNow,
  };
}
