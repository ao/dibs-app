/**
 * The ⌘K action panel — contextual, searchable, ranked (spec §9).
 *
 * ## Verb-object
 *
 * You select a noun and then choose a verb: a clip is selected in the clipboard
 * list, `→` opens this panel, and every action that applies to that clip is one
 * fuzzy match away. That ordering is the product. Maccy's answer to "trim this
 * whitespace", "rewrite this text", "diff these two clips" is a label reading
 * *"can be implemented with Shortcuts"* on seven closed issues (§15.2) — users
 * asking for verbs, told to leave the app. This panel is the reply.
 *
 * ## The typed string is also a noun
 *
 * `kind: 'query'` actions operate on what you typed. So the search field filters
 * the list *and* supplies an argument, and a query action stays reachable even
 * when it matches nothing textually — "explain this like I'm five" names no
 * action, and *Ask AI* still has to be one ↵ away. That generalisation is why
 * "Ask AI" is an ordinary registry entry here rather than a hardcoded row
 * (§5.2), and it is implemented in `ranking.ts`, not special-cased in this file.
 *
 * ## Two ways to mount it
 *
 * `variant="overlay"` draws it over a host panel — the intended production shape,
 * because a fourth window would need a fourth `SurfaceId` and `SurfaceId` is a
 * frozen contract. `variant="surface"` fills the viewport, which is what
 * `?surface=actions` uses.
 */
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { List, Toast } from '../../ui';
import { useDestructiveConfirmation, type DestructiveActivation } from '../../ui/DestructiveConfirmation';
import { formatAccelerator, isImeKeystroke } from '../clipboard/accelerator';
import { stopShortcutVerbs } from '../clipboard/shortcuts/shortcutsIpc';
import { isStopChord } from '../clipboard/shortcuts/useShortcutRun';
import { kindLabel } from '../clipboard/format';
import { ActionRow } from './ActionRow';
import { errorMessage, runAction } from './actionsIpc';
import { highlightColorVar, oneLine } from './format';
import { actionChords, intentFor } from './keymap';
import { rankActions, usageKindFor, type RankedAction } from './ranking';
import { ACTION_SETTINGS, boolSetting, joinSeparator, stringSetting } from './settings';
import { describeEffect, describeResult, stackView, type ToastMessage } from './stackView';
import { lastStructureFormat, structureView, type StructureFormat } from './structure';
import { StructurePreview } from './StructurePreview';
import { useActionRegistry, useActionSettings } from './useActions';
import { useStack } from './useStack';
import type { ActionTarget } from './types';
import './actions.css';

export interface ActionsPanelProps {
  /** The noun: a clip reached with `→`, or nothing at all. */
  readonly target: ActionTarget;
  /** Dismiss. The host decides what that means — hide a window, or unmount. */
  readonly onClose: () => void;
  readonly variant?: 'surface' | 'overlay';
  /**
   * A verb asked for a view. The host owns the screen, so it owns opening one.
   *
   * `ActionResult::Reveal` names a view — `"image"` for a full-size picture, `"ask"` for
   * a question about the clip — and this panel deliberately does not know what any of
   * them look like. That is what keeps a *presentation* verb from turning the action
   * registry into a thing that depends on the UI.
   *
   * Optional, so a host with nowhere to put a view simply gets the verb ignored rather
   * than a crash — the ⌘K surface in `dev:web` being the case that exists today.
   */
  readonly onReveal?: (view: string, clipId: string | null) => void;
  /**
   * A verb finished by sending the user somewhere else, so the window should get out of
   * the way.
   *
   * `ActionResult::Close` means "dismiss the panel" — the *whole* panel. This overlay's
   * own `onClose` only unmounts the overlay, which left Dibs floating on top of the
   * thing the verb had just opened: `app.reveal` activated Finder behind an always-on-top
   * panel, and `app.<bundle>` launched an application the user then could not see. Both
   * read as "it did nothing".
   *
   * The list already got this right — `launch()` in the clipboard surface calls `close()`
   * on `close`, with the comment "leaving the hub floating over the application it just
   * started is the one outcome nobody wants." This is that reasoning, applied to the route
   * that was missing it.
   *
   * Optional, so the standalone `?surface=actions` route and the browser harness — neither
   * of which owns a window to hide — keep working.
   */
  readonly onHide?: () => void;
  /**
   * Open straight onto "Paste table as…" for the clip — `hotkey.pasteAs`, ⌥↵ in the list.
   *
   * Then ⎋ closes the overlay rather than going back to a verb list the user never saw.
   */
  readonly openStructure?: boolean;
}

export function ActionsPanel({
  target,
  onClose,
  variant = 'surface',
  onReveal,
  onHide,
  openStructure = false,
}: ActionsPanelProps) {
  const settings = useActionSettings();
  const { actions, applicable, usage, loading, error, reload, noteUse } = useActionRegistry(
    target.type === 'clip' ? target.clip.id : null,
    target.type === 'file' ? target.file.path : null,
  );
  const stack = useStack();

  const [query, setQuery] = useState('');
  const [selected, setSelected] = useState(0);
  const [toast, setToast] = useState<ToastMessage | null>(null);
  /**
   * The shortcut running on the clip now (`shortcut.*` verbs), by its verb's title — said on screen
   * with its Stop, ⌘., because a run on a clip has no card of its own and can take two minutes.
   */
  const [runningShortcut, setRunningShortcut] = useState<string | null>(null);
  /**
   * Every shortcut run this panel started that has not ended, by a number of its own: two can run
   * at once, and the first to end must not take the second's line, and its Stop, with it.
   */
  const shortcutRuns = useRef(new Map<number, string>());
  const shortcutRunCount = useRef(0);
  /**
   * The id of a destructive verb waiting for a second `↵`.
   *
   * A confirmation *step* rather than a modal dialog, because the panel is a keyboard
   * surface: a dialog would need its own focus trap and its own escape handling, and the
   * gesture that runs a verb here is `↵`. So the first `↵` arms and the second commits,
   * which is the same shape as `⌫⌫` in mail clients — and it stays on the keyboard.
   *
   * Held as an **id**, not a boolean, so that arrowing to a different row cancels it: an
   * armed confirmation that survived a change of selection would apply to whatever row
   * the cursor landed on, which is the one failure a confirmation exists to prevent.
   */
  const [confirming, setConfirming] = useState<string | null>(null);
  const confirmation = useDestructiveConfirmation(confirming);
  /**
   * The format "Paste table as…" is showing, or `null` while the verb list is.
   *
   * The paste verbs name this view (`structure`, `structure:<format>`) and it is drawn here
   * rather than by the host: it is the second step of the verb, and ⎋ from it means "back to
   * the verbs", which only this panel has.
   */
  const [structure, setStructure] = useState<StructureFormat | null>(() =>
    openStructure && target.type === 'clip' ? lastStructureFormat() : null,
  );

  /**
   * Frozen for the life of the panel.
   *
   * Frecency decay is measured in days, so re-reading the clock on every
   * keystroke would change nothing except making the ranking memo impure — and
   * an impure memo is a list that can reorder while you are reading it.
   */
  const now = useRef(Date.now()).current;

  const results = useMemo(
    () => rankActions({ actions, query, target, usage, now, applicable }),
    [actions, applicable, now, query, target, usage],
  );

  // A new query means a new best answer; start at the top of it.
  useEffect(() => setSelected(0), [query]);

  // A narrowing query must not leave the selection pointing past the end.
  useEffect(() => {
    setSelected((i) => (results.length === 0 ? 0 : Math.min(i, results.length - 1)));
  }, [results.length]);

  const notify = useCallback((message: ToastMessage | null) => {
    if (message !== null) setToast(message);
  }, []);

  const failed = useCallback((what: string, err: unknown) => {
    // Spec §10: surface the real message. A panel that fails quietly is
    // indistinguishable from one that did nothing.
    setToast({ message: `${what}: ${errorMessage(err)}`, variant: 'error' });
  }, []);

  const pastes = boolSetting(settings, ACTION_SETTINGS.pasteAutomatically);
  const nextLabel = formatAccelerator(stringSetting(settings, ACTION_SETTINGS.pasteNext));
  const markLabel = formatAccelerator(stringSetting(settings, ACTION_SETTINGS.mark));
  const joinLabel = formatAccelerator(stringSetting(settings, ACTION_SETTINGS.join));

  // ── Running an action ─────────────────────────────────────────────────
  const run = useCallback(
    (index: number, activation?: DestructiveActivation) => {
      const entry = results[index];
      if (!entry) return;

      // A destructive verb takes two presses. `app.trash` moves an application bundle to
      // the Trash — recoverable, but only via Finder and only if you noticed — and this
      // list is one the user is *typing into*, so the row under `↵` changes as they type.
      if (entry.action.destructive === true && confirming !== entry.action.id) {
        confirmation.close();
        setConfirming(entry.action.id);
        return;
      }
      if (entry.action.destructive === true && !confirmation.accept(activation)) {
        return;
      }
      setConfirming(null);

      const clipId = target.type === 'clip' ? target.clip.id : null;
      const appId = target.type === 'app' ? target.app.id : null;
      // A file's path — Rust checks it again (`FileNoun::from_wire`) before any verb sees it.
      // Sent only for a file, so a call about a clip or an app is the call it always was.
      const file = target.type === 'file' ? { filePath: target.file.path } : {};
      const shortcut = entry.action.id.startsWith('shortcut.');
      const mine = ++shortcutRunCount.current;
      if (shortcut) {
        shortcutRuns.current.set(mine, entry.action.title);
        setRunningShortcut(entry.action.title);
      }
      runAction({ id: entry.action.id, clipId, appId, ...file, query })
        .finally(() => {
          if (!shortcut) return;
          shortcutRuns.current.delete(mine);
          setRunningShortcut([...shortcutRuns.current.values()].at(-1) ?? null);
        })
        .then((result) => {
          // An error toast is an answered command, but the action still failed. Recording either
          // backend or local frecency would make the broken verb climb every time it broke.
          if (!(result.type === 'toast' && result.variant === 'error')) {
            noteUse(entry.action.id, usageKindFor(entry.action, target));
          }
          notify(describeResult(result, entry.action.title));
          // The clip list refreshes from `clip:updated` / `clip:added`, which
          // Rust emits as part of performing the action — this panel does not
          // reach into another surface's state.
          if (result.type === 'close') {
            // The overlay *and* the window. `Close` means the verb has sent the user
            // somewhere else — Finder, or an application it just launched — and a panel
            // left floating on top of that destination is why "Reveal in Finder" looked
            // like it did nothing.
            onClose();
            onHide?.();
          }
          if (result.type === 'reveal' && structureView(result.view) !== undefined) {
            // This panel's own view: the preview replaces the list, and the host is not told.
            setStructure(structureView(result.view) ?? lastStructureFormat());
            return;
          }
          if (result.type === 'reveal') {
            // Closed *as well as* revealed, and in that order: the view replaces this
            // panel rather than appearing behind it. Leaving the palette mounted over a
            // full-size image would put a search field on top of the thing the user asked
            // to look at, and both would be listening for ⎋.
            onClose();
            // The clip id goes with it. The host could read its own state instead, but
            // `onClose` has just asked it to forget which clip this panel was opened on —
            // so relying on that value still being there in the same tick would be relying
            // on React not having processed a `setState` yet.
            onReveal?.(result.view, clipId);
          }
        })
        .catch((err: unknown) => failed(entry.action.title, err));
    },
    [confirmation, confirming, failed, noteUse, notify, onClose, onHide, onReveal, query, results, target],
  );

  // Moving the cursor, or narrowing the list, disarms. Both change which row `↵` would
  // reach, and a confirmation is a statement about *one* row.
  useEffect(() => setConfirming(null), [selected, query]);

  // ── Stacks ────────────────────────────────────────────────────────────
  const view = stackView(stack.state);
  const effectOptions = useMemo(() => ({ pastes, nextLabel }), [nextLabel, pastes]);

  const mark = useCallback(() => {
    if (target.type !== 'clip') {
      setToast({ message: 'Select a clip first — ⇥ marks the selected clip.', variant: 'info' });
      return;
    }
    stack
      .mark(target.clip.id)
      .then(({ effect }) => notify(describeEffect(effect, effectOptions)))
      .catch((err: unknown) => failed('Mark failed', err));
  }, [effectOptions, failed, notify, stack, target]);

  const drainNext = useCallback(() => {
    stack
      .drainNext()
      .then(({ effect }) => notify(describeEffect(effect, effectOptions)))
      .catch((err: unknown) => failed('Paste failed', err));
  }, [effectOptions, failed, notify, stack]);

  const join = useCallback(() => {
    stack
      .join(joinSeparator(settings))
      .then(({ effect }) => notify(describeEffect(effect, effectOptions)))
      .catch((err: unknown) => failed('Join failed', err));
  }, [effectOptions, failed, notify, settings, stack]);

  const escape = useCallback(() => {
    // The armed confirmation is the shallowest thing to undo and so the first: ⎋ after
    // "Move Safari to the Trash?" means "no", and closing the whole panel instead would
    // be a correct answer delivered as a disappearance.
    if (confirming !== null) {
      setConfirming(null);
      return;
    }
    // Layered: Esc walks back out of whatever you are in the middle of. A stack
    // is the deepest state, so it is the first thing Esc undoes — closing the
    // panel and silently keeping a stack armed would leave the next ⌘⇧V
    // unexplainable.
    if (view.visible) {
      stack
        .clear()
        .then(({ effect }) => notify(describeEffect(effect, effectOptions)))
        .catch((err: unknown) => failed('Clear failed', err));
      return;
    }
    onClose();
  }, [confirming, effectOptions, failed, notify, onClose, stack, view.visible]);

  // ── The keymap ────────────────────────────────────────────────────────
  //
  // ↑ / ↓ / ↵ are the `List` primitive's, which already listens on the document
  // and clamps the selection. Only the chords it knows nothing about are here,
  // so no key is handled twice.
  const chords = useMemo(() => actionChords(settings), [settings]);

  const onKeyDown = useCallback(
    (event: KeyboardEvent) => {
      // A composition owns the *bare* keys — ⇥ ⎋ ← mid-composition are the input
      // method's, and so are the ↵ and ⎋ WebKit delivers just after `compositionend`. It
      // does not own ⌘⇧V, ⌥⌘V or ⌘K: this used to be `if (event.isComposing) return`, the
      // blanket guard `isImeKeystroke` replaced everywhere else, so mid-composition those
      // three did nothing, and a chord rebound to a ⌥ dead key did nothing but leave its
      // glyph in the filter (`TKT-063`). It runs now; the glyph is still left there as
      // marked text, which no keydown handler can prevent (see `isImeKeystroke`). ⌥⎋ and
      // ⌘⎋ always close, so the panel can always be left.
      if (isImeKeystroke(event)) return;
      // ⌘. stops the shortcuts running on clips — here, where one was started and is said to run,
      // and where Rust's "too many" is drawn naming ⌘. (the window's own ⌘. is off under this
      // overlay). A chord the user bound to ⌘. keeps it while no run of this panel's is going.
      if (isStopChord(event) && (runningShortcut !== null || intentFor(event, chords, query === '') === null)) {
        event.preventDefault();
        const own = runningShortcut !== null;
        stopShortcutVerbs()
          .then((names) => {
            // A run of this panel's says it was stopped itself, as it ends.
            if (own) return;
            const stopped = [...new Set(names)].map((name) => `“${name}”`).join(', ');
            setToast({ message: stopped === '' ? 'No shortcut is running on a clip.' : `Stopped ${stopped}.`, variant: 'info' });
          })
          .catch((err: unknown) => failed('Could not stop it', err));
        return;
      }
      // The preview holds the keyboard while it is up: its ⎋ goes back to the verbs, and its
      // ←/→ choose a format rather than closing the panel.
      if (structure !== null) return;

      const intent = intentFor(event, chords, query === '');
      if (intent === null) return;
      // Every intent consumes its key. `⇥` is the one that must: its default
      // action moves focus out of the search field, so a mark that let it
      // through would work once and then leave the panel unable to type.
      event.preventDefault();

      switch (intent) {
        case 'mark':
          mark();
          return;
        case 'drainNext':
          drainNext();
          return;
        case 'join':
          join();
          return;
        case 'toggle':
        case 'escape':
          escape();
          return;
        case 'back':
          // `onClose`, not `escape()`. Escape is layered and clears an armed
          // stack before closing anything; `←` is the inverse of the `→` that
          // opened this panel, and losing your marks is not what "go back"
          // should mean.
          onClose();
          return;
      }
    },
    [chords, drainNext, escape, failed, join, mark, onClose, query, runningShortcut, structure],
  );

  // A layout effect, not a passive one. The keymap is this render's — whether a stack is drawn,
  // whether the preview is up, which chords Settings bound — and React runs a commit's passive
  // effects in a later task than the commit (it yields to paint first). Bound in `useEffect`, a
  // key in between reached the previous render's keymap: ⎋ pressed as the stack appeared closed
  // the panel instead of dropping the stack. A layout effect re-binds it inside the commit.
  useLayoutEffect(() => {
    document.addEventListener('keydown', onKeyDown);
    return () => document.removeEventListener('keydown', onKeyDown);
  }, [onKeyDown]);

  // ── Render ────────────────────────────────────────────────────────────
  const highlight = boolSetting(settings, ACTION_SETTINGS.highlightMatches);

  /**
   * The armed verb, or `null`.
   *
   * Resolved from `results` rather than stored, so a verb that has been narrowed out of
   * the list cannot leave a confirmation bar naming a row that is no longer reachable.
   */
  const confirmed =
    confirming === null
      ? null
      : (results.find((entry) => entry.action.id === confirming)?.action ?? null);

  if (structure !== null && target.type === 'clip') {
    return (
      <div
        className="dibs-root dibs-actions-root"
        data-variant={variant}
        style={highlightColorVar(stringSetting(settings, ACTION_SETTINGS.highlightColor))}
      >
        <Noun target={target} />
        <StructurePreview
          // Keyed by the format it opened on, so a second verb naming another format starts
          // the preview again there rather than keeping the first one's choice.
          key={`${target.clip.id}:${structure}`}
          clip={target.clip}
          initialFormat={structure}
          onBack={openStructure ? onClose : () => setStructure(null)}
          onPasted={onClose}
          onNotice={notify}
        />
        {toast && (
          <Toast message={toast.message} variant={toast.variant} onDismiss={() => setToast(null)} />
        )}
      </div>
    );
  }

  return (
    <div
      className="dibs-root dibs-actions-root"
      data-variant={variant}
      style={highlightColorVar(stringSetting(settings, ACTION_SETTINGS.highlightColor))}
    >
      <Noun target={target} />

      <input
        className="dibs-search"
        placeholder={
          target.type === 'none' ? 'Type to search, or ask…' : 'Run an action…'
        }
        value={query}
        onChange={(e) => setQuery(e.target.value)}
        autoFocus
        aria-label="Search actions"
        spellCheck={false}
        autoComplete="off"
        type="text"
      />

      {confirmed !== null && (
        // `role="alert"`, not `status`: a screen reader must interrupt for this one,
        // because the next `↵` is the one that acts.
        <div className="dibs-actions-confirm" role="alert">
          <span className="dibs-actions-confirmverb">{confirmed.title}</span>
          <span className="dibs-actions-confirmnoun">{nounName(target)}</span>
          <span className="dibs-actions-confirmhint">
            <kbd>↵</kbd> confirm · <kbd>⎋</kbd> cancel
          </span>
        </div>
      )}

      {view.visible && (
        <div className="dibs-actions-stack" role="status">
          <span className="dibs-actions-stackphase">{view.phase === 'marking' ? 'Stack' : 'Draining'}</span>
          <span className="dibs-actions-stacklabel">{view.label}</span>
          <span className="dibs-actions-stackhint">
            {view.phase === 'marking' ? (
              <>
                <kbd>{nextLabel}</kbd> paste next · <kbd>{joinLabel}</kbd> join
              </>
            ) : (
              <>
                <kbd>{nextLabel}</kbd> next · <kbd>⎋</kbd> stop
              </>
            )}
          </span>
        </div>
      )}

      {results.length === 0 ? (
        <Empty error={error} loading={loading} query={query} target={target} onRetry={reload} />
      ) : (
        <List<RankedAction>
          items={results}
          selectedIndex={selected}
          onSelectionChange={setSelected}
          onActivate={run}
          onKeyActivate={run}
          getKey={(entry) => entry.action.id}
          renderItem={(entry) => <ActionRow entry={entry} highlight={highlight} />}
          ariaLabel="Actions"
        />
      )}

      {boolSetting(settings, ACTION_SETTINGS.showFooter) && (
        <div className="dibs-footer dibs-actions-footer">
          <span>
            {results.length} {results.length === 1 ? 'action' : 'actions'}
          </span>
          <span className="dibs-actions-hints">
            <span>
              <kbd>↵</kbd> run
            </span>
            <span>
              <kbd>{markLabel}</kbd> mark
            </span>
            <span>
              <kbd>{nextLabel}</kbd> paste next
            </span>
            <span>
              <kbd>{joinLabel}</kbd> join
            </span>
          </span>
        </div>
      )}

      {runningShortcut !== null && (
        <p className="dibs-actions-running" role="status">
          {runningShortcut}… <kbd>⌘.</kbd> stops it.
        </p>
      )}
      {toast && (
        <Toast message={toast.message} variant={toast.variant} onDismiss={() => setToast(null)} />
      )}
    </div>
  );
}

/**
 * What the panel is about to act on, shown before anything is chosen.
 *
 * Verb-object only works if the object is visible: a panel that has forgotten
 * which clip you selected is a panel you cannot trust with a destructive verb.
 */
function Noun({ target }: { target: ActionTarget }) {
  if (target.type === 'app') {
    return (
      <div className="dibs-actions-noun">
        <span className="dibs-actions-nounkind">Application</span>
        <span className="dibs-actions-nountext">{target.app.title}</span>
      </div>
    );
  }

  if (target.type === 'file') {
    return (
      <div className="dibs-actions-noun">
        <span className="dibs-actions-nounkind">File</span>
        <span className="dibs-actions-nountext" title={target.file.path}>
          {target.file.title}
        </span>
      </div>
    );
  }

  if (target.type !== 'clip') {
    return (
      <div className="dibs-actions-noun" data-empty="true">
        <span className="dibs-actions-nounkind">No clip</span>
        <span className="dibs-actions-nountext">Global actions, and whatever you type</span>
      </div>
    );
  }

  return (
    <div className="dibs-actions-noun">
      <span className="dibs-actions-nounkind">{kindLabel(target.clip.kind)}</span>
      <span className="dibs-actions-nountext" title={target.clip.previewText}>
        {oneLine(target.clip.previewText)}
      </span>
    </div>
  );
}

/**
 * What the confirmation bar calls the thing about to be acted on.
 *
 * Named, never described: "Move to Trash" over a paragraph of clipboard text would put
 * the question and its object on two different lines of a panel 700px wide, and the
 * object is the half that decides the answer.
 */
function nounName(target: ActionTarget): string {
  if (target.type === 'app') return target.app.title;
  if (target.type === 'file') return target.file.title;
  if (target.type === 'clip') return oneLine(target.clip.previewText);
  return '';
}

interface EmptyProps {
  readonly error: string | null;
  readonly loading: boolean;
  readonly query: string;
  readonly target: ActionTarget;
  readonly onRetry: () => void;
}

/**
 * Every reason the list can be empty, told apart.
 *
 * "No action matches" and "the registry is unreachable" look identical
 * otherwise, and only one of them is something the user can fix by typing less.
 */
function Empty({ error, loading, query, target, onRetry }: EmptyProps) {
  if (error !== null) {
    return (
      <div className="dibs-empty">
        <p className="dibs-actions-error">Could not load the actions.</p>
        <p className="dibs-actions-meta">{error}</p>
        <button type="button" className="dibs-actions-retry" onClick={onRetry}>
          Try again
        </button>
      </div>
    );
  }

  if (loading) {
    return (
      <div className="dibs-empty">
        <p>Loading…</p>
      </div>
    );
  }

  if (query.trim() !== '') {
    return (
      <div className="dibs-empty">
        <p>No action matches “{query}”</p>
        <p className="dibs-actions-meta">
          <kbd>⌫</kbd> to widen the search.
        </p>
      </div>
    );
  }

  return (
    <div className="dibs-empty">
      <p>No actions apply</p>
      <p className="dibs-actions-meta">
        {target.type === 'clip'
          ? `Nothing in the registry applies to a ${kindLabel(target.clip.kind)} clip.`
          : target.type === 'app'
            ? `Nothing in the registry applies to ${target.app.title}.`
            : target.type === 'file'
              ? `Nothing in the registry applies to ${target.file.title}.`
              : 'Select a clip and press → to act on it.'}
      </p>
    </div>
  );
}
