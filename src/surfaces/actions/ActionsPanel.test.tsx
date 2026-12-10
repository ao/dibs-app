import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { invoke } from '../../ipc/client';
import { DESTRUCTIVE_CONFIRMATION_MIN_AGE_MS } from '../../ui/DestructiveConfirmation';
import { parseAccelerator, type KeyEventLike } from '../clipboard/accelerator';
import { ActionsPanel } from './ActionsPanel';
import { makeAction, makeClip } from './testing';
import type { ActionDescriptor, ActionResult, ActionTarget, Clip, StackApplied, StackState } from './types';

/**
 * Only `invoke` is stubbed. `onEvent` and `emitMock` come through from the real
 * module, so the panel subscribes to the same listener registry the browser
 * harness drives — the same arrangement the Ask surface's tests use.
 */
vi.mock('../../ipc/client', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../../ipc/client')>();
  return { ...actual, invoke: vi.fn() };
});

const jsonClip = makeClip({ id: 'c-json', kind: 'json', previewText: '{\n  "a": 1\n}' });

const ACTIONS: ActionDescriptor[] = [
  makeAction({ id: 'json.pretty', title: 'Pretty-print JSON', kind: 'clip', appliesToKinds: ['json'] }),
  makeAction({ id: 'hash.sha256', title: 'SHA-256', kind: 'clip' }),
  makeAction({ id: 'image.save', title: 'Save image to file', kind: 'clip', appliesToKinds: ['image'] }),
  makeAction({ id: 'ask.query', title: 'Ask AI', kind: 'query', needs: ['ai'] }),
];

/**
 * Which modifier `CmdOrCtrl` resolves to in this environment — Command on the
 * desktop, Control under jsdom, which reports no platform. Asked of the parser so
 * the assertions stay about the binding rather than about the test runner.
 */
const PRIMARY: 'metaKey' | 'ctrlKey' = parseAccelerator('CmdOrCtrl+A')?.meta ? 'metaKey' : 'ctrlKey';

function primary(mods: Partial<Omit<KeyEventLike, 'code'>> = {}): Record<string, unknown> {
  return { ...mods, [PRIMARY]: true };
}

/** The document-level keymap reads `code`; the `List` primitive reads `key`. */
function press(init: Record<string, unknown>): void {
  fireEvent.keyDown(document, init);
}

/** A second Enter whose physical down is after the shared decision-reading interval. */
function decidedEnter(): void {
  const event = new KeyboardEvent('keydown', { bubbles: true, cancelable: true, key: 'Enter', code: 'Enter' });
  Object.defineProperty(event, 'timeStamp', {
    value: performance.now() + DESTRUCTIVE_CONFIRMATION_MIN_AGE_MS,
  });
  fireEvent(document, event);
}

interface Backend {
  /** What `get_settings` answers. Empty means every chord is at its shipped default. */
  settings: Record<string, unknown>;
  actions: ActionDescriptor[];
  stack: StackState;
  result: ActionResult;
  applied: StackApplied;
  failures: Map<string, string>;
  calls: { cmd: string; args: Record<string, unknown> }[];
  /** The clips the panel was opened on, so `list_actions` with a clip id can find its kind. */
  clips: Clip[];
  /**
   * Verbs Rust's `applies_to` refuses for every clip here although their declared kinds accept
   * it — the stricter predicate a descriptor cannot carry ("Sort lines" on a one-line clip).
   */
  refuses: Set<string>;
  /** The format `structure_preview` answers with, when it is not the one asked for. */
  previewAs: Record<string, string>;
  /** While set, `run_action` has not answered: a shortcut still running on the clip. */
  running: Promise<void> | null;
}

let backend: Backend;

function callsTo(cmd: string): Record<string, unknown>[] {
  return backend.calls.filter((c) => c.cmd === cmd).map((c) => c.args);
}

beforeEach(() => {
  backend = {
    settings: {},
    actions: ACTIONS,
    stack: { phase: 'idle' },
    result: { type: 'none' },
    applied: { state: { phase: 'idle' }, effect: { type: 'nothing' } },
    failures: new Map(),
    calls: [],
    clips: [],
    refuses: new Set(),
    previewAs: {},
    running: null,
  };

  vi.mocked(invoke).mockImplementation(async (cmd: string, args: Record<string, unknown> = {}) => {
    backend.calls.push({ cmd, args });
    const failure = backend.failures.get(cmd);
    if (failure !== undefined) throw new Error(failure);

    switch (cmd) {
      case 'get_settings':
        return { ...backend.settings } as never;
      case 'list_actions': {
        // With a clip, the ranked path: only what applies to it, as `applies_to` decides — here
        // the declared kinds, less whatever `refuses` says Rust would also turn down.
        if (args.clipId === undefined) return backend.actions as never;
        const refused = backend.failures.get('list_actions with a clip');
        if (refused !== undefined) throw new Error(refused);
        const clip = backend.clips.find((candidate) => candidate.id === args.clipId);
        if (!clip) throw new Error(`no clip ${String(args.clipId)}`);
        return backend.actions.filter(
          (action) =>
            action.kind === 'clip' &&
            !backend.refuses.has(action.id) &&
            (!action.appliesToKinds?.length || action.appliesToKinds.includes(clip.kind)),
        ) as never;
      }
      case 'list_action_usage':
        return [] as never;
      case 'record_action_use':
        return undefined as never;
      case 'stack_state':
        return backend.stack as never;
      case 'run_action':
        if (backend.running !== null) await backend.running;
        return backend.result as never;
      case 'shortcuts_stop_verbs':
        return ['Translate'] as never;
      case 'stack_mark':
      case 'stack_drain_next':
      case 'stack_join':
      case 'stack_clear':
        backend.stack = backend.applied.state;
        return backend.applied as never;
      case 'hide_surface':
        return undefined as never;
      // "Paste table as…": the converted text names its format, so a test can see which one
      // is on screen without restating a converter.
      case 'structure_preview': {
        const answered = backend.previewAs[String(args.format)] ?? String(args.format);
        return {
          format: answered,
          text: `TEXT:${answered}`,
          truncated: false,
          rows: 2,
          columns: 3,
          header: true,
          source: 'tsv',
        } as never;
      }
      case 'paste_structure':
        return undefined as never;
      default:
        throw new Error(`test invoke: unhandled command '${cmd}'`);
    }
  });
});

function renderPanel(target: ActionTarget = { type: 'clip', clip: jsonClip }, onClose = vi.fn()) {
  if (target.type === 'clip') backend.clips.push(target.clip);
  const result = render(<ActionsPanel target={target} onClose={onClose} />);
  return { ...result, onClose };
}

async function rows(): Promise<HTMLElement[]> {
  // No act() flush before the caller presses a key. One stood here because `List` and the panel
  // bound their `document` keydown listeners in `useEffect`, which React runs a task after the
  // commit `findBy*` resolves on, so a ↵ pressed straight after could find no listener and was
  // dropped — under load, "sends the clip and the query" and "closes only when the action says
  // to" failed that way. Both bind in the commit now (`src/ui/List.tsx`, `ActionsPanel.tsx`), and
  // the MutationObserver tests here and in `List.test.tsx` hold it; a flush here would only hide
  // the race again if it came back.
  const list = await screen.findByRole('listbox', { name: 'Actions' });
  return within(list).getAllByRole('option');
}

describe('the noun', () => {
  it('shows what the action will act on', async () => {
    // Verb-object only works if the object stays visible: a panel that has
    // forgotten which clip you selected cannot be trusted with a destructive verb.
    renderPanel();
    expect(await screen.findByText('JSON')).toBeInTheDocument();
    // Collapsed to one line, so a 400-line blob and a one-word clip are the same
    // height.
    expect(screen.getByText('{ "a": 1 }')).toBeInTheDocument();
  });

  it('says so when there is no clip', async () => {
    renderPanel({ type: 'none' });
    expect(await screen.findByText('No clip')).toBeInTheDocument();
  });
});

describe('what the panel offers', () => {
  it('puts the action for this clip kind first and hides the ones that do not apply', async () => {
    renderPanel();
    const options = await rows();
    expect(options[0]).toHaveTextContent('Pretty-print JSON');
    expect(options[1]).toHaveTextContent('SHA-256');
    // An image action on a JSON clip is not demoted, it is absent.
    expect(screen.queryByText('Save image to file')).not.toBeInTheDocument();
    // And a query action needs something typed before it has a noun.
    expect(screen.queryByText('Ask AI')).not.toBeInTheDocument();
  });

  it('offers only what Rust says applies to this clip, not all its kinds would allow', async () => {
    // A descriptor carries the kinds a verb *prefers*, and `applies_to` is arbitrary Rust that
    // can be stricter. Narrowed by the kinds alone, the panel offered verbs Rust then refused
    // when they were chosen — "Sort lines" on a one-line clip, "Base64 encode" on an image.
    backend.refuses.add('json.pretty');
    renderPanel();
    const options = await rows();

    expect(options).toHaveLength(1);
    expect(options[0]).toHaveTextContent('SHA-256');
    expect(callsTo('list_actions')).toContainEqual({ clipId: 'c-json' });
  });

  it('falls back to the declared kinds when Rust cannot say what applies', async () => {
    // Tolerant like the usage table: the panel is still usable, as it was before it asked.
    backend.failures.set('list_actions with a clip', 'unreachable');
    renderPanel();
    const options = await rows();
    expect(options.map((option) => option.textContent)).toEqual([
      expect.stringContaining('Pretty-print JSON'),
      expect.stringContaining('SHA-256'),
    ]);
  });

  it('marks the part of the title that matched', async () => {
    const user = userEvent.setup();
    renderPanel();
    await screen.findByRole('listbox', { name: 'Actions' });

    await user.type(screen.getByRole('textbox', { name: 'Search actions' }), 'pretty');

    const options = await rows();
    // Two: the match, and Ask AI — which a query cannot filter out, because the
    // query is its argument. SHA-256 is gone, having matched nothing.
    expect(options).toHaveLength(2);
    expect(options[0]).toHaveTextContent('Pretty-print JSON');
    expect(options[1]).toHaveTextContent('Ask AI');

    // A <mark>, so assistive technology announces it as a highlight, and it
    // covers the letters that were typed rather than an arbitrary run.
    const marked = [...options[0]!.querySelectorAll('mark')].map((m) => m.textContent).join('');
    expect(marked.toLowerCase()).toBe('pretty');
    expect(options[1]!.querySelectorAll('mark')).toHaveLength(0);
  });

  it('keeps a query action reachable when nothing matches it', async () => {
    // §5.2: the typed string is the noun for `kind: 'query'`. "explain this…"
    // names no action, and Ask AI still has to be one ↵ away.
    const user = userEvent.setup();
    renderPanel();
    await screen.findByRole('listbox', { name: 'Actions' });

    await user.type(screen.getByRole('textbox', { name: 'Search actions' }), 'explain this to me');

    const options = await rows();
    expect(options).toHaveLength(1);
    expect(options[0]).toHaveTextContent('Ask AI');
    // Labelled, because a row that ignored your search needs to say why it is here.
    expect(options[0]).toHaveTextContent('on your text');
  });

  it('tells the user what an action will reach before they run it', async () => {
    const user = userEvent.setup();
    renderPanel();
    await screen.findByRole('listbox', { name: 'Actions' });
    await user.type(screen.getByRole('textbox', { name: 'Search actions' }), 'ask');
    expect((await rows())[0]).toHaveTextContent('ai');
  });
});

describe('a shortcut running on the clip', () => {
  it('says it is running and that ⌘. stops it — and ⌘. does', async () => {
    // A run on a clip has no card of its own, and can take two minutes: its Stop is ⌘., here.
    backend.actions = [makeAction({ id: 'shortcut.6BD27B46-3F85-4A42-B8B1-04781446C6A7', title: 'Run “Translate” on this clip', kind: 'clip' })];
    let finish: () => void = () => {};
    backend.running = new Promise<void>((resolve) => {
      finish = resolve;
    });
    renderPanel();
    await rows();
    press({ key: 'Enter' });
    const running = () => document.querySelector('.dibs-actions-running');
    await waitFor(() => expect(running()).toHaveTextContent('Run “Translate” on this clip… ⌘. stops it.'));
    press({ key: '.', code: 'Period', metaKey: true });
    await waitFor(() => expect(callsTo('shortcuts_stop_verbs')).toHaveLength(1));
    backend.failures.set('run_action', '“Translate” was stopped.');
    await act(async () => finish());
    await waitFor(() => expect(running()).toBeNull());
  });

  it('refused because four already run on clips, the refusal names ⌘. — and ⌘. here stops them and says which', async () => {
    // Rust's TooMany says "or ⌘. stops them", and the toast is drawn here. The panel's ⌘. waited
    // on a run of its own, which a refused run never was, and the window's keys are off under the
    // overlay: ⌘. did nothing where the sentence told the user to press it.
    backend.actions = [makeAction({ id: 'shortcut.6BD27B46-3F85-4A42-B8B1-04781446C6A7', title: 'Run “Translate” on this clip', kind: 'clip' })];
    backend.failures.set('run_action', '4 shortcuts are already running on clips. Each ends on its own within 120 seconds — or ⌘. stops them.');
    renderPanel();
    await rows();
    press({ key: 'Enter' });
    await screen.findByText(/already running on clips/);
    press({ key: '.', code: 'Period', metaKey: true });
    await waitFor(() => expect(callsTo('shortcuts_stop_verbs')).toHaveLength(1));
    await screen.findByText('Stopped “Translate”.');
  });

  it('two started here: the first ending leaves the second said to run, with its Stop', async () => {
    // One slot for "the shortcut running": the first run's end cleared it while the second ran on,
    // and the panel said nothing was running, nor how to stop it.
    backend.actions = [makeAction({ id: 'shortcut.6BD27B46-3F85-4A42-B8B1-04781446C6A7', title: 'Run “Translate” on this clip', kind: 'clip' })];
    let finishFirst: () => void = () => {};
    backend.running = new Promise<void>((resolve) => {
      finishFirst = resolve;
    });
    renderPanel();
    await rows();
    press({ key: 'Enter' });
    await waitFor(() => expect(callsTo('run_action')).toHaveLength(1));
    let finishSecond: () => void = () => {};
    backend.running = new Promise<void>((resolve) => {
      finishSecond = resolve;
    });
    press({ key: 'Enter' });
    await waitFor(() => expect(callsTo('run_action')).toHaveLength(2));
    await act(async () => finishFirst());
    const running = () => document.querySelector('.dibs-actions-running');
    expect(running(), 'the second run went unsaid once the first ended').toHaveTextContent('Run “Translate” on this clip… ⌘. stops it.');
    await act(async () => finishSecond());
    await waitFor(() => expect(running()).toBeNull());
  });

  it('a verb that is not a shortcut says nothing of ⌘.', async () => {
    let finish: () => void = () => {};
    backend.running = new Promise<void>((resolve) => {
      finish = resolve;
    });
    renderPanel();
    await rows();
    press({ key: 'Enter' });
    await waitFor(() => expect(callsTo('run_action')).toHaveLength(1));
    expect(document.querySelector('.dibs-actions-running')).toBeNull();
    await act(async () => finish());
  });
});

describe('running an action', () => {
  it('sends the clip and the query, and reports the result', async () => {
    backend.result = { type: 'replaceClip', text: '{\n  "a": 1\n}' };
    renderPanel();
    await rows();

    press({ key: 'Enter' });

    await waitFor(() => expect(callsTo('run_action')).toHaveLength(1));
    // `appId: null` rides along on every call. Sent explicitly rather than omitted
    // because Rust's `run_action` takes both nouns and a missing key is indistinguishable
    // from a forgotten one at the boundary.
    expect(callsTo('run_action')[0]).toEqual({
      id: 'json.pretty',
      clipId: 'c-json',
      appId: null,
      query: '',
    });
    expect(await screen.findByText('Copied and kept in your history.')).toBeInTheDocument();
  });

  it('sends the typed string as the noun for a query action', async () => {
    const user = userEvent.setup();
    backend.result = { type: 'toast', message: 'Asked.', variant: 'info' };
    renderPanel({ type: 'none' });
    // No clip and nothing typed means no candidates at all — this fixture has no
    // global actions — so wait for the noun chip rather than for a list.
    await screen.findByText('No clip');

    await user.type(screen.getByRole('textbox', { name: 'Search actions' }), 'why is the sky blue');
    press({ key: 'Enter' });

    await waitFor(() => expect(callsTo('run_action')).toHaveLength(1));
    expect(callsTo('run_action')[0]).toEqual({
      id: 'ask.query',
      clipId: null,
      appId: null,
      query: 'why is the sky blue',
    });
  });

  it('records the run against the clip kind, for next time', async () => {
    renderPanel();
    await rows();
    press({ key: 'Enter' });

    await waitFor(() => expect(callsTo('record_action_use')).toHaveLength(1));
    expect(callsTo('record_action_use')[0]).toEqual({ actionId: 'json.pretty', clipKind: 'json' });
  });

  it('does not record a run that failed', async () => {
    // A broken action is not a habit. Counting it would rank it higher every time
    // it broke.
    backend.failures.set('run_action', 'jq: command not found');
    renderPanel();
    await rows();
    press({ key: 'Enter' });

    expect(await screen.findByText(/jq: command not found/)).toBeInTheDocument();
    expect(callsTo('record_action_use')).toHaveLength(0);
  });

  it('does not record a run that returned an error toast', async () => {
    backend.result = {
      type: 'toast',
      message: 'Kept in your history, but not copied — the clipboard is unavailable',
      variant: 'error',
    };
    renderPanel();
    await rows();
    press({ key: 'Enter' });

    expect(await screen.findByText(/Kept in your history, but not copied/)).toBeInTheDocument();
    expect(callsTo('record_action_use')).toHaveLength(0);
  });

  it('closes only when the action says to', async () => {
    backend.result = { type: 'close' };
    const { onClose } = renderPanel();
    await rows();
    press({ key: 'Enter' });
    await waitFor(() => expect(onClose).toHaveBeenCalledTimes(1));
  });
});

describe('stacks', () => {
  it('marks the selected clip on ⇥ and shows the stack', async () => {
    backend.applied = {
      state: { phase: 'marking', items: ['c-json'] },
      effect: { type: 'marked', id: 'c-json', position: 1 },
    };
    renderPanel();
    await rows();

    press({ code: 'Tab' });

    await waitFor(() => expect(callsTo('stack_mark')).toEqual([{ clipId: 'c-json' }]));
    expect(await screen.findByText('1 marked')).toBeInTheDocument();
  });

  it('pastes the next item on ⌘⇧V and says how many are left', async () => {
    backend.applied = {
      state: { phase: 'draining', items: ['a', 'b', 'c'], next: 1 },
      effect: { type: 'paste', id: 'a', remaining: 2 },
    };
    renderPanel();
    await rows();

    press({ code: 'KeyV', ...primary({ shiftKey: true }) });

    await waitFor(() => expect(callsTo('stack_drain_next')).toHaveLength(1));
    expect(await screen.findByText(/2 to go/)).toBeInTheDocument();
    expect(screen.getByText('1 of 3 pasted')).toBeInTheDocument();
  });

  it('joins on ⌥⌘V with the configured separator', async () => {
    backend.applied = {
      state: { phase: 'idle' },
      effect: { type: 'join', ids: ['a', 'b'], separator: '\n' },
    };
    renderPanel();
    await rows();

    press({ code: 'KeyV', ...primary({ altKey: true }) });

    // `\n` in the settings field, an actual newline on the wire.
    await waitFor(() => expect(callsTo('stack_join')).toEqual([{ separator: '\n' }]));
    expect(await screen.findByText('Pasted 2 items joined.')).toBeInTheDocument();
  });

  it('never claims ⌘V', async () => {
    // The load-bearing assertion (spec §9): intercepting the system paste key
    // app-wide is invasive and fails in ways users blame on the OS.
    renderPanel();
    await rows();

    press({ code: 'KeyV', ...primary() });

    await Promise.resolve();
    expect(callsTo('stack_drain_next')).toHaveLength(0);
    expect(callsTo('stack_join')).toHaveLength(0);
  });

  it('says what is wrong instead of marking when there is no clip', async () => {
    renderPanel({ type: 'none' });
    await screen.findByText('No clip');

    press({ code: 'Tab' });

    expect(await screen.findByText(/marks the selected clip/)).toBeInTheDocument();
    expect(callsTo('stack_mark')).toHaveLength(0);
  });
});

describe('Escape', () => {
  it('closes the panel when there is no stack', async () => {
    const { onClose } = renderPanel();
    await rows();
    press({ code: 'Escape' });
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it('drops the stack first, and leaves the panel open', async () => {
    // Esc walks back out of whatever you are in the middle of. Closing while
    // silently keeping a stack armed would make the next ⌘⇧V unexplainable.
    backend.stack = { phase: 'marking', items: ['a', 'b'] };
    backend.applied = { state: { phase: 'idle' }, effect: { type: 'cleared', was: 2 } };
    const { onClose } = renderPanel();
    await screen.findByText('2 marked');

    press({ code: 'Escape' });

    await waitFor(() => expect(callsTo('stack_clear')).toHaveLength(1));
    expect(onClose).not.toHaveBeenCalled();
    expect(await screen.findByText('Stack cleared — 2 items dropped.')).toBeInTheDocument();
  });

  it('drops a stack on a ⎋ pressed the moment the stack is drawn, and leaves the panel open', async () => {
    // The race the test above used to step around, hit every time: ⎋ from a MutationObserver
    // that sees "2 marked" arrive. The stack comes from `stack_state` after the panel is drawn,
    // a commit of React's own scheduling, and React runs that commit's passive effects in a later
    // task (it yields to paint first). A keymap re-bound in `useEffect` was still the one from
    // before the stack, for which ⎋ means "close".
    backend.stack = { phase: 'marking', items: ['a', 'b'] };
    backend.applied = { state: { phase: 'idle' }, effect: { type: 'cleared', was: 2 } };
    const { onClose } = renderPanel();

    let pressed = false;
    const observer = new MutationObserver(() => {
      if (pressed || screen.queryByText('2 marked') === null) return;
      pressed = true;
      press({ code: 'Escape' });
    });
    observer.observe(document.body, { childList: true, subtree: true, characterData: true });
    try {
      await screen.findByText('2 marked');
    } finally {
      observer.disconnect();
    }

    expect(pressed).toBe(true);
    expect(onClose).not.toHaveBeenCalled();
    expect(callsTo('stack_clear')).toHaveLength(1);
    expect(await screen.findByText('Stack cleared — 2 items dropped.')).toBeInTheDocument();
  });
});

/**
 * A composition owns the bare keys in the verb panel too, and the modified chords stay
 * the app's (`TKT-063`, `DIBS-468` criterion 10).
 *
 * The panel used to get this wrong in both directions at once: `List` claimed ↑ ↓ ↵ with
 * no test at all, and the panel's own keymap began `if (event.isComposing) return`, which
 * is the blanket guard `isImeKeystroke` exists to replace — so mid-composition it dropped
 * ⌘⇧V, ⌥⌘V and ⌘K, and a chord rebound to a ⌥ dead key typed its glyph into the filter.
 * The rule has three faces, and they are kept in one block because they are one rule.
 */
describe('a composition in the filter field', () => {
  /** What the input method sends: mid-composition, the key it handled carries 229. */
  const COMPOSING = { isComposing: true, keyCode: 229 } as const;

  async function settled(): Promise<void> {
    // The chords are read from `get_settings`, so a press before it lands is a press
    // against the defaults.
    await waitFor(() => expect(callsTo('get_settings')).toHaveLength(1));
    await act(async () => {});
  }

  it('leaves ⇥, ↵, ⎋ and ← to the input method, so nothing is marked, run or closed', async () => {
    const { onClose } = renderPanel();
    await rows();
    await settled();

    press({ key: 'Tab', code: 'Tab', ...COMPOSING });
    press({ key: 'Enter', code: 'Enter', ...COMPOSING });
    press({ key: 'Escape', code: 'Escape', ...COMPOSING });
    // ← with an empty filter is "back", which is `onClose`.
    press({ key: 'ArrowLeft', code: 'ArrowLeft', ...COMPOSING });
    // And WebKit's shape for the two that end a composition: delivered after
    // `compositionend`, so `isComposing` is already false and only the keyCode is left.
    press({ key: 'Enter', code: 'Enter', isComposing: false, keyCode: 229 });
    press({ key: 'Escape', code: 'Escape', isComposing: false, keyCode: 229 });
    await act(async () => {});

    expect(callsTo('stack_mark')).toHaveLength(0);
    expect(callsTo('run_action')).toHaveLength(0);
    expect(onClose).toHaveBeenCalledTimes(0);
  });

  it('still pastes the next stacked item on ⌘⇧V mid-composition', async () => {
    backend.applied = {
      state: { phase: 'draining', items: ['a', 'b'], next: 1 },
      effect: { type: 'paste', id: 'a', remaining: 1 },
    };
    renderPanel();
    await rows();
    await settled();

    // Its own keyCode (86, V), not 229: the input method is not handed a ⌘ chord, so WebKit
    // leaves the code alone while still reporting the open composition. It matters here
    // because jsdom makes `primary` ⌃ (AGENTS.md §2), and a ⌃ chord stamped 229 is one the
    // input method took — so `COMPOSING` would make this a test about the runner.
    press({ code: 'KeyV', ...primary({ shiftKey: true }), isComposing: true, keyCode: 86 });

    await waitFor(() => expect(callsTo('stack_drain_next')).toHaveLength(1));
  });

  it('runs a chord rebound to a ⌥ dead key, and cancels its keydown', async () => {
    // ⌥N is the tilde dead key: WebKit opens a composition for it, so the keydown carries
    // `isComposing`. The user bound it on purpose, and a dead key is not a statement of
    // intent that outranks a binding.
    backend.settings = { 'hotkey.stack.mark': 'Alt+N' };
    backend.applied = {
      state: { phase: 'marking', items: ['c-json'] },
      effect: { type: 'marked', id: 'c-json', position: 1 },
    };
    renderPanel();
    await rows();
    await settled();

    const accepted = fireEvent.keyDown(document, {
      key: 'Dead',
      code: 'KeyN',
      altKey: true,
      ...COMPOSING,
    });

    await waitFor(() => expect(callsTo('stack_mark')).toEqual([{ clipId: 'c-json' }]));
    // `false` is `preventDefault`: the key is the binding's and nothing else acts on it.
    // That is all it claims. It does NOT keep the `˜` out of the filter in WKWebView, which
    // hands the key to the input method before dispatching this keydown — the accent is
    // already marked text when the binding runs, and WebKit's own comment is *"preventing
    // default handling of keydown and keypress events has no effect on IM input"*. The
    // glyph left behind is a documented gap (`isImeKeystroke`), not something this holds.
    expect(accepted).toBe(false);
  });

  it('cancels the composition on a bare ⎋, and closes the panel on a modified one', async () => {
    // The precedence `TKT-063` #4 asks to be stated: bare ⎋ (and ⇧⎋, since ⇧ is part of
    // composing) dismisses the candidate window — a composition that cannot be cancelled
    // is the worse outcome, and the panel is one more ⎋ away. ⌥⎋ and ⌘⎋ are always the
    // app's (⌃⎋ too, unless the input method claims it), so a panel is never impossible to
    // close.
    const { onClose } = renderPanel();
    await rows();
    await settled();

    press({ key: 'Escape', code: 'Escape', ...COMPOSING });
    press({ key: 'Escape', code: 'Escape', shiftKey: true, ...COMPOSING });
    expect(onClose).toHaveBeenCalledTimes(0);

    press({ key: 'Escape', code: 'Escape', altKey: true, ...COMPOSING });
    expect(onClose).toHaveBeenCalledTimes(1);
  });
});

describe('when the registry is unreachable', () => {
  it('says so, with the real message, and offers a retry', async () => {
    // Spec §10: never a generic failure. "No action matches" and "the registry is
    // unreachable" look identical otherwise, and only one is the user's fault.
    backend.failures.set('list_actions', 'action registry not registered');
    renderPanel();

    expect(await screen.findByText('Could not load the actions.')).toBeInTheDocument();
    expect(screen.getByText('action registry not registered')).toBeInTheDocument();

    backend.failures.delete('list_actions');
    await userEvent.setup().click(screen.getByRole('button', { name: 'Try again' }));

    expect(await screen.findByText('Pretty-print JSON')).toBeInTheDocument();
  });
});

describe('a destructive global verb', () => {
  beforeEach(() => {
    backend.actions = [
      makeAction({ id: 'system.shutdown', title: 'Shut Down', kind: 'global', destructive: true }),
    ];
  });

  it('does not turn one held Enter into two confirmation presses', async () => {
    // A held key emits one ordinary keydown followed by repeat keydowns. Those repeats must
    // neither answer the confirmation nor run the verb more than once; only a new press may.
    renderPanel({ type: 'none' });
    await rows();

    press({ key: 'Enter', repeat: false });
    expect(await screen.findByRole('alert')).toHaveTextContent('Shut Down');

    press({ key: 'Enter', repeat: true });
    press({ key: 'Enter', repeat: true });
    await act(async () => {});
    expect(callsTo('run_action')).toHaveLength(0);

    decidedEnter();
    await waitFor(() => expect(callsTo('run_action')).toHaveLength(1));
  });

  it('requires a pointer press that starts after the destructive warning is visible', async () => {
    // A double-click can queue its second pointer press while the main thread is still drawing
    // the warning from the first click. The queued click is not informed consent: only a press
    // whose pointerdown began after the prompt's layout boundary may run the action.
    const user = userEvent.setup();
    renderPanel({ type: 'none' });
    const [row] = await rows();

    await user.click(row!);
    expect(await screen.findByRole('alert')).toHaveTextContent('Shut Down');

    const queuedPointerDown = new MouseEvent('pointerdown', { bubbles: true });
    Object.defineProperty(queuedPointerDown, 'timeStamp', { value: 1 });
    const armedRow = screen.getByRole('option');
    fireEvent(armedRow, queuedPointerDown);
    fireEvent.click(armedRow);
    expect(callsTo('run_action')).toHaveLength(0);

    await user.click(screen.getByRole('option'));
    await waitFor(() => expect(callsTo('run_action')).toHaveLength(1));
  });

  it('asks before it runs a machine-wide destructive action', async () => {
    // The panel keys off Rust's property, not an app-verb allowlist. System shutdown, restart,
    // logout, eject and Empty Trash therefore receive the same two-press confirmation as Trash.
    renderPanel({ type: 'none' });
    await rows();

    press({ key: 'Enter' });
    expect(await screen.findByRole('alert')).toHaveTextContent('Shut Down');
    expect(callsTo('run_action')).toHaveLength(0);

    decidedEnter();
    await waitFor(() => expect(callsTo('run_action')).toHaveLength(1));
    expect(callsTo('run_action')[0]).toEqual({
      id: 'system.shutdown',
      clipId: null,
      appId: null,
      query: '',
    });
  });
});

describe('an application as the noun', () => {
  const SAFARI: ActionTarget = { type: 'app', app: { id: 'app.safari', title: 'Safari' } };

  /**
   * The launcher's verbs, as Rust reports them.
   *
   * `app.trash` is the only destructive application verb, and this fixture mirrors that.
   * System verbs carry the same property and are covered above; a second destructive app entry
   * here would make the application-specific confirmation tests pass for the wrong reason.
   */
  const APP_VERBS: ActionDescriptor[] = [
    makeAction({ id: 'app.reveal', title: 'Reveal in Finder', kind: 'app' }),
    makeAction({ id: 'app.info', title: 'Show size and version', kind: 'app' }),
    makeAction({ id: 'app.trash', title: 'Move to Trash', kind: 'app', destructive: true }),
  ];

  beforeEach(() => {
    backend.actions = [...ACTIONS, ...APP_VERBS];
  });

  it('offers the app verbs and no clip verb', async () => {
    // The whole reason `ActionKind::App` exists: *Pretty-print JSON* must not be offered
    // on Safari, and "no actions apply" must not be the answer either.
    renderPanel(SAFARI);

    const titles = (await rows()).map((row) => row.textContent);
    expect(titles.some((t) => t?.includes('Reveal in Finder'))).toBe(true);
    expect(titles.some((t) => t?.includes('Pretty-print JSON'))).toBe(false);
  });

  it('names the application it is about', async () => {
    // Verb-object needs the object visible — the more so when one of the verbs is
    // "Move to Trash".
    renderPanel(SAFARI);
    expect(await screen.findByText('Application')).toBeInTheDocument();
    expect(screen.getByText('Safari')).toBeInTheDocument();
  });

  it('sends the application id, and never a path', async () => {
    // Rust resolves the id against its own catalogue. A `path` on the wire would let the
    // webview aim `app.trash` at any directory on the machine.
    renderPanel(SAFARI);
    const user = userEvent.setup();
    await user.type(screen.getByRole('textbox', { name: 'Search actions' }), 'reveal');
    press({ key: 'Enter' });

    await waitFor(() => expect(callsTo('run_action')).toHaveLength(1));
    const args = callsTo('run_action')[0]!;
    expect(args).toEqual({ id: 'app.reveal', clipId: null, appId: 'app.safari', query: 'reveal' });
    expect(Object.keys(args)).not.toContain('path');
  });

  it('asks before it moves an application to the Trash', async () => {
    // The promise `Action::destructive` makes in Rust, kept here: one ↵ arms, and
    // nothing has run yet.
    renderPanel(SAFARI);
    const user = userEvent.setup();
    await user.type(screen.getByRole('textbox', { name: 'Search actions' }), 'trash');
    press({ key: 'Enter' });

    expect(await screen.findByRole('alert')).toHaveTextContent('Move to Trash');
    expect(screen.getByRole('alert')).toHaveTextContent('Safari');
    expect(callsTo('run_action')).toHaveLength(0);
  });

  it('runs it on the second ↵', async () => {
    renderPanel(SAFARI);
    const user = userEvent.setup();
    await user.type(screen.getByRole('textbox', { name: 'Search actions' }), 'trash');
    press({ key: 'Enter' });
    await screen.findByRole('alert');
    decidedEnter();

    await waitFor(() => expect(callsTo('run_action')).toHaveLength(1));
    expect(callsTo('run_action')[0]).toMatchObject({ id: 'app.trash', appId: 'app.safari' });
  });

  it('lets ⎋ answer no without closing the panel', async () => {
    // ⎋ over an armed confirmation means "no". Closing the whole panel would be a
    // correct answer delivered as a disappearance.
    const { onClose } = renderPanel(SAFARI);
    const user = userEvent.setup();
    await user.type(screen.getByRole('textbox', { name: 'Search actions' }), 'trash');
    press({ key: 'Enter' });
    await screen.findByRole('alert');

    press({ code: 'Escape' });

    await waitFor(() => expect(screen.queryByRole('alert')).not.toBeInTheDocument());
    expect(callsTo('run_action')).toHaveLength(0);
    expect(onClose).not.toHaveBeenCalled();
  });

  it('disarms when the cursor moves to another verb', async () => {
    // An armed confirmation that survived a change of selection would apply to whatever
    // row the cursor landed on — the one failure a confirmation exists to prevent.
    renderPanel(SAFARI);
    const user = userEvent.setup();
    await user.type(screen.getByRole('textbox', { name: 'Search actions' }), 'a');
    const armed = (await rows()).findIndex((row) => row.textContent?.includes('Move to Trash'));
    expect(armed).toBeGreaterThan(0);

    // Walk to the trash row, arm it, then walk away and press ↵ again.
    for (let i = 0; i < armed; i += 1) press({ key: 'ArrowDown' });
    press({ key: 'Enter' });
    await screen.findByRole('alert');

    press({ key: 'ArrowUp' });
    press({ key: 'Enter' });

    await waitFor(() => expect(callsTo('run_action')).toHaveLength(1));
    expect(callsTo('run_action')[0]).not.toMatchObject({ id: 'app.trash' });
  });

  /**
   * `TKT-063` #5: two ↵ that belong to an input method cannot arm *and* answer the
   * confirmation. Both presses of the confirmation are ↵, and ↵ is what accepts a
   * candidate — so a user filtering the verbs in their own language who accepted two
   * candidates in a row used to move an application to the Trash.
   *
   * Asserted on `run_action`, not on the keymap, so it holds whichever guard is what
   * stops it.
   */
  it('cannot be armed or answered by a ↵ that accepts a candidate', async () => {
    renderPanel(SAFARI);
    const user = userEvent.setup();
    await user.type(screen.getByRole('textbox', { name: 'Search actions' }), 'trash');

    // Both shapes the accepting ↵ arrives in: mid-composition, and WebKit's — after
    // `compositionend`, with only `keyCode` 229 to say the input method took it.
    press({ key: 'Enter', isComposing: true, keyCode: 229 });
    press({ key: 'Enter', isComposing: false, keyCode: 229 });
    await act(async () => {});
    expect(screen.queryByRole('alert')).not.toBeInTheDocument();

    // Armed for real, then answered by the input method: still nothing runs.
    press({ key: 'Enter', keyCode: 13 });
    await screen.findByRole('alert');
    press({ key: 'Enter', isComposing: true, keyCode: 229 });
    press({ key: 'Enter', isComposing: false, keyCode: 229 });
    await act(async () => {});

    expect(callsTo('run_action')).toHaveLength(0);

    // The control: the user's own ↵ still answers it.
    decidedEnter();
    await waitFor(() => expect(callsTo('run_action')).toHaveLength(1));
    expect(callsTo('run_action')[0]).toMatchObject({ id: 'app.trash' });
  });

  it('does not confirm a harmless verb', async () => {
    // A confirmation in front of *Reveal in Finder* would train people to press ↵ twice
    // for everything, which is how a confirmation stops being one.
    renderPanel(SAFARI);
    const user = userEvent.setup();
    await user.type(screen.getByRole('textbox', { name: 'Search actions' }), 'reveal');
    press({ key: 'Enter' });

    await waitFor(() => expect(callsTo('run_action')).toHaveLength(1));
    expect(screen.queryByRole('alert')).not.toBeInTheDocument();
  });
});

describe('a verb that sends you somewhere else', () => {
  const SAFARI: ActionTarget = { type: 'app', app: { id: 'app.safari', title: 'Safari' } };

  beforeEach(() => {
    backend.actions = [
      ...ACTIONS,
      makeAction({ id: 'app.reveal', title: 'Reveal in Finder', kind: 'app' }),
    ];
    backend.result = { type: 'close' };
  });

  it('closes the window, not just the overlay', async () => {
    // Reported as "Reveal in Finder... did nothing". Two bugs met: Finder was asked to
    // select the bundle without being activated, *and* `close` only unmounted this
    // overlay — leaving an always-on-top panel over the Finder window that had just
    // opened behind it. `onClose` alone is not what `ActionResult::Close` means.
    const onClose = vi.fn();
    const onHide = vi.fn();
    render(<ActionsPanel target={SAFARI} onClose={onClose} onHide={onHide} />);

    const user = userEvent.setup();
    await user.type(screen.getByRole('textbox', { name: 'Search actions' }), 'reveal');
    press({ key: 'Enter' });

    await waitFor(() => expect(callsTo('run_action')).toHaveLength(1));
    await waitFor(() => expect(onHide).toHaveBeenCalled());
    expect(onClose).toHaveBeenCalled();
  });

  it('still works where there is no window to hide', async () => {
    // `?surface=actions` and the browser harness own no window. The verb must run and the
    // overlay must close; the absent host simply gets no hide.
    const onClose = vi.fn();
    render(<ActionsPanel target={SAFARI} onClose={onClose} />);

    const user = userEvent.setup();
    await user.type(screen.getByRole('textbox', { name: 'Search actions' }), 'reveal');
    press({ key: 'Enter' });

    await waitFor(() => expect(onClose).toHaveBeenCalled());
    expect(callsTo('run_action')).toHaveLength(1);
  });

  it('does not hide the window for a verb that produced a toast', async () => {
    // `app.info` reports a size and stays put — hiding the window would take the answer
    // away with it.
    backend.actions = [
      ...ACTIONS,
      makeAction({ id: 'app.info', title: 'Show size and version', kind: 'app' }),
    ];
    backend.result = { type: 'toast', message: 'Safari · 22.4 MB', variant: 'info' };
    const onHide = vi.fn();
    render(<ActionsPanel target={SAFARI} onClose={vi.fn()} onHide={onHide} />);

    const user = userEvent.setup();
    await user.type(screen.getByRole('textbox', { name: 'Search actions' }), 'size');
    press({ key: 'Enter' });

    await waitFor(() => expect(callsTo('run_action')).toHaveLength(1));
    expect(await screen.findByText(/22.4 MB/)).toBeInTheDocument();
    expect(onHide).not.toHaveBeenCalled();
  });
});

describe('paste table as…', () => {
  const sheet = makeClip({ id: 'c-sheet', kind: 'text', previewText: 'a\tb\tc\n1\t2\t3\n4\t5\t6' });
  const PASTE = makeAction({ id: 'structure.pasteMarkdown', title: 'Paste as Markdown table', kind: 'clip' });
  const SHEET: ActionTarget = { type: 'clip', clip: sheet };

  beforeEach(() => {
    backend.actions = [PASTE];
    backend.result = { type: 'reveal', view: 'structure:markdown' };
  });

  /** Run the paste verb, and wait for the preview it opens. */
  async function openPreview(): Promise<void> {
    await rows();
    press({ key: 'Enter' });
    await screen.findByText('TEXT:markdown');
  }

  it('opens the converted table in place of the verbs, and the host never hears of the view', async () => {
    const onReveal = vi.fn();
    backend.clips.push(sheet);
    render(<ActionsPanel target={SHEET} onClose={vi.fn()} onReveal={onReveal} />);
    await openPreview();

    expect(screen.queryByRole('listbox', { name: 'Actions' })).toBeNull();
    expect(screen.getByText('2 rows × 3 columns, from tab-separated text')).toBeInTheDocument();
    expect(screen.getByRole('tab', { name: /Markdown/ })).toHaveAttribute('aria-selected', 'true');
    expect(callsTo('structure_preview')).toEqual([{ clipId: 'c-sheet', format: 'markdown' }]);
    expect(onReveal).not.toHaveBeenCalled();
  });

  it('pastes the format on screen with ↵ — by clip id, never by text — and closes', async () => {
    const { onClose } = renderPanel(SHEET);
    await openPreview();

    press({ code: 'ArrowRight', key: 'ArrowRight' });
    await screen.findByText('TEXT:csv');
    press({ code: 'Enter', key: 'Enter' });

    await waitFor(() => expect(onClose).toHaveBeenCalled());
    expect(callsTo('paste_structure')).toEqual([{ clipId: 'c-sheet', format: 'csv' }]);
  });

  it('pastes on a ↵ pressed the moment the converted table is on screen', async () => {
    // The ↵ the test above presses once `findByText` has seen the new format, pressed at the
    // earliest moment instead, and so every time: from a MutationObserver that sees the table
    // arrive, which is where `findByText` looks too. React yields after every commit (to let the
    // page paint) and runs that commit's passive effects in a later task, so a keydown listener
    // re-bound in `useEffect` is still the "Converting…" render's when the table is already on
    // screen — `shown === null`, and the ↵ is dropped without a word. That is the flake the test
    // above showed under load, where the ↵ that followed `findByText` sometimes beat the effect.
    const { onClose } = renderPanel(SHEET);
    await openPreview();

    let pressed = false;
    const observer = new MutationObserver(() => {
      if (pressed || screen.queryByText('TEXT:csv') === null) return;
      pressed = true;
      press({ code: 'Enter', key: 'Enter' });
    });
    observer.observe(document.body, { childList: true, subtree: true, characterData: true });
    try {
      press({ code: 'ArrowRight', key: 'ArrowRight' });
      await screen.findByText('TEXT:csv');
    } finally {
      observer.disconnect();
    }

    expect(pressed).toBe(true);
    // Asked of the call, not of `onClose`: `paste_structure` is invoked inside the keydown, so
    // a ↵ the handler acted on has already reached the backend, and one it dropped never will.
    expect(callsTo('paste_structure')).toEqual([{ clipId: 'c-sheet', format: 'csv' }]);
    await waitFor(() => expect(onClose).toHaveBeenCalled());
  });

  it('chooses a format by its number and wraps with ←', async () => {
    renderPanel(SHEET);
    await openPreview();
    press({ code: 'Digit4', key: '4' });
    await screen.findByText('TEXT:json');
    press({ code: 'ArrowLeft', key: 'ArrowLeft' });
    press({ code: 'ArrowLeft', key: 'ArrowLeft' });
    press({ code: 'ArrowLeft', key: 'ArrowLeft' });
    press({ code: 'ArrowLeft', key: 'ArrowLeft' });
    expect(await screen.findByText('TEXT:aligned')).toBeInTheDocument();
  });

  it('goes back to the verbs on ⎋ without closing', async () => {
    const { onClose } = renderPanel(SHEET);
    await openPreview();
    press({ code: 'Escape', key: 'Escape' });
    expect(await screen.findByRole('listbox', { name: 'Actions' })).toBeInTheDocument();
    expect(onClose).not.toHaveBeenCalled();
    expect(callsTo('paste_structure')).toEqual([]);
  });

  it('opened straight onto the preview (⌥↵), ⎋ closes the overlay', async () => {
    const onClose = vi.fn();
    backend.clips.push(sheet);
    render(<ActionsPanel target={SHEET} onClose={onClose} openStructure />);
    expect(await screen.findByText(/^TEXT:/)).toBeInTheDocument();
    press({ code: 'Escape', key: 'Escape' });
    expect(onClose).toHaveBeenCalled();
    expect(callsTo('run_action')).toEqual([]);
  });

  it('copies the format as a new clip through its verb on ⌘C', async () => {
    renderPanel(SHEET);
    await openPreview();
    backend.result = { type: 'newClip', text: '| a |' };
    press({ ...primary(), code: 'KeyC', key: 'c' });
    await waitFor(() =>
      expect(callsTo('run_action')).toContainEqual({ id: 'structure.copyMarkdown', clipId: 'c-sheet', query: '' }),
    );
    expect(await screen.findByText('Copied and kept in your history.')).toBeInTheDocument();
  });

  it('says why a preview failed and does not paste it', async () => {
    backend.failures.set('structure_preview', 'No table found in this clip.');
    renderPanel(SHEET);
    await rows();
    press({ key: 'Enter' });
    expect(await screen.findByText('No table found in this clip.')).toBeInTheDocument();
    press({ code: 'Enter', key: 'Enter' });
    await act(async () => {});
    expect(callsTo('paste_structure')).toEqual([]);
  });

  it('says the table is copied, not that the paste failed, when macOS would not let it press ⌘V', async () => {
    renderPanel(SHEET);
    await openPreview();
    backend.failures.set('paste_structure', 'accessibility permission not granted');
    press({ code: 'Enter', key: 'Enter' });
    expect(await screen.findByText('Copied — press ⌘V to paste it yourself.')).toBeInTheDocument();
    expect(screen.queryByText(/Paste failed/)).toBeNull();
  });

  it('converts once for a run of ←/→ rather than once per press', async () => {
    renderPanel(SHEET);
    await openPreview();
    press({ code: 'ArrowRight', key: 'ArrowRight' });
    press({ code: 'ArrowRight', key: 'ArrowRight' });
    press({ code: 'ArrowRight', key: 'ArrowRight' });
    await screen.findByText('TEXT:json');
    expect(callsTo('structure_preview').map((a) => a.format)).toEqual(['markdown', 'json']);
  });

  it('pastes the format on screen, which is the one Rust answered with', async () => {
    backend.previewAs = { csv: 'tsv' };
    renderPanel(SHEET);
    await openPreview();
    press({ code: 'ArrowRight', key: 'ArrowRight' });
    await screen.findByText('TEXT:tsv');
    press({ code: 'Enter', key: 'Enter' });
    await waitFor(() => expect(callsTo('paste_structure')).toEqual([{ clipId: 'c-sheet', format: 'tsv' }]));
  });

  it('says why a paste failed and stays open', async () => {
    const { onClose } = renderPanel(SHEET);
    await openPreview();
    backend.failures.set('paste_structure', 'Dibs cannot paste into itself');
    press({ code: 'Enter', key: 'Enter' });
    expect(await screen.findByText(/Paste failed: Dibs cannot paste into itself/)).toBeInTheDocument();
    expect(onClose).not.toHaveBeenCalled();
  });
});
