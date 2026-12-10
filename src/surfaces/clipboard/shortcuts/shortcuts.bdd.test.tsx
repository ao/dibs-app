/**
 * Apple Shortcuts in the field, as scenarios — over the browser harness's backend
 * (`src/ipc/mockShortcuts.ts`) through the real hooks and card.
 *
 * What Rust decides — the matching corpora, the argv, the environment, the bounds, the hung and
 * flooding tools — is asserted in `src-tauri/src/shortcuts/` and `tests/chaos_shortcuts.rs`. These
 * hold what the field does with it: which rows a keystroke draws, that a keystroke never lists,
 * what ↵ sends, and that the card's keys do what its hints say.
 */
import { act, render, renderHook, screen, waitFor } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';

const calls: { cmd: string; args: Record<string, unknown> }[] = [];
let shortcutsOn = true;
const listeners = new Map<string, Set<(payload: unknown) => void>>();
/** While set, `shortcuts_run` has not answered yet: Rust has the ↵, and the card has no run id. */
let runAnswered: Promise<void> | null = null;

vi.mock('../../../ipc/client', async () => {
  const { mockShortcuts } = await import('../../../ipc/mockShortcuts');
  return {
    isTauri: false,
    invoke: async (cmd: string, args: Record<string, unknown> = {}) => {
      calls.push({ cmd, args });
      if (cmd === 'shortcuts_run' && runAnswered !== null) {
        // Started now, as Rust starts it on receipt; answered when the test lets it.
        const started = mockShortcuts(cmd, args, shortcutsOn);
        await runAnswered;
        return started;
      }
      return mockShortcuts(cmd, args, shortcutsOn);
    },
    onEvent: async (name: string, handler: (payload: unknown) => void) => {
      const set = listeners.get(name) ?? new Set();
      set.add(handler);
      listeners.set(name, set);
      return () => set.delete(handler);
    },
    emitMock: (name: string, payload: unknown) => listeners.get(name)?.forEach((h) => h(payload)),
  };
});

import { liveMockShortcuts, resetMockShortcuts } from '../../../ipc/mockShortcuts';
import { ShortcutCard } from './ShortcutViews';
import type { ShortcutRow } from './shortcutsIpc';
import { useShortcutRun } from './useShortcutRun';
import { useShortcuts, type ShortcutScope } from './useShortcuts';

const callsTo = (cmd: string) => calls.filter((c) => c.cmd === cmd).map((c) => c.args);

function key(init: Partial<KeyboardEventInit> & { key: string; code?: string }): KeyboardEvent {
  return new KeyboardEvent('keydown', { cancelable: true, ...init });
}

beforeEach(() => {
  calls.length = 0;
  listeners.clear();
  shortcutsOn = true;
  runAnswered = null;
  resetMockShortcuts();
});

async function rowsFor(query: string, scope: ShortcutScope = 'all'): Promise<readonly ShortcutRow[]> {
  const { result } = renderHook(() => useShortcuts(query, scope, true));
  await waitFor(() => expect(callsTo('shortcuts_search').length).toBeGreaterThan(0));
  await waitFor(() => expect(result.current.rows.length).toBeGreaterThanOrEqual(0));
  // One more turn for the reply to land.
  await act(async () => {
    await new Promise((r) => setTimeout(r, 20));
  });
  return result.current.rows;
}

describe('Scenario: typing the start of a shortcut’s name finds it in All', () => {
  it('Given a library with Translate and Translate Clipboard, When I type "tra", Then both are rows and nothing else is', async () => {
    const rows = await rowsFor('tra');
    expect(rows.map((r) => r.name)).toEqual(['Translate', 'Translate Clipboard']);
  });

  it('When I type the start of a word inside a name ("brea"), Then that shortcut is a row', async () => {
    expect((await rowsFor('brea')).map((r) => r.name)).toEqual(['Take a Break']);
  });

  it('When I type one letter, Then All offers no shortcut — but @shortcuts lists them', async () => {
    const { result, rerender } = renderHook(({ q, scope }: { q: string; scope: ShortcutScope }) => useShortcuts(q, scope, true), {
      initialProps: { q: 't', scope: 'all' as ShortcutScope },
    });
    await act(async () => {
      await new Promise((r) => setTimeout(r, 120));
    });
    expect(result.current.rows).toEqual([]);
    rerender({ q: '', scope: 'scoped' });
    await waitFor(() => expect(result.current.rows.length).toBe(5));
  });

  it('When I type the whole name and then text, Then the row says it will hand that text over', async () => {
    const rows = await rowsFor('translate bonjour tout le monde');
    expect(rows[0]).toEqual({ id: '6BD27B46-3F85-4A42-B8B1-04781446C6A7', name: 'Translate', input: 'bonjour tout le monde' });
  });

  it('When Shortcuts are switched off, Then no keystroke finds one', async () => {
    shortcutsOn = false;
    expect(await rowsFor('tra')).toEqual([]);
  });
});

describe('Scenario: a keystroke never lists the library', () => {
  it('Given the panel is open, When I type ten keystrokes, Then the status was asked once on open and once per show, never per key', async () => {
    const { rerender } = renderHook(({ q }: { q: string }) => useShortcuts(q, 'all', true), { initialProps: { q: '' } });
    for (const q of ['t', 'tr', 'tra', 'tran', 'trans', 'transl', 'transla', 'translat', 'translate', 'translate ']) {
      rerender({ q });
    }
    await act(async () => {
      await new Promise((r) => setTimeout(r, 120));
    });
    expect(callsTo('shortcuts_status').length).toBe(1);
    await act(async () => {
      listeners.get('surface:shown')?.forEach((h) => h({ surface: 'clipboard' }));
      await new Promise((r) => setTimeout(r, 10));
    });
    expect(callsTo('shortcuts_status').length).toBe(2);
  });

  it('When a keystroke puts a chip on and takes it off again (`@vault `, then ⌫), Then the status is not asked again — a chip is a keystroke too', async () => {
    // The status is what starts a stale listing in Rust (`shortcuts_status` → `refresh_if_stale`),
    // so asking it when the rows' scope comes back on — `@vault` and `>` turn the rows off, ⌫
    // turns them on — would list the library on a key.
    const { rerender } = renderHook(({ q, scope }: { q: string; scope: ShortcutScope }) => useShortcuts(q, scope, true), {
      initialProps: { q: '', scope: 'all' as ShortcutScope },
    });
    await act(async () => {
      await new Promise((r) => setTimeout(r, 20));
    });
    expect(callsTo('shortcuts_status').length).toBe(1);
    for (const scope of ['off', 'all', 'off', 'scoped', 'all'] as const) {
      rerender({ q: '', scope });
      await act(async () => {
        await new Promise((r) => setTimeout(r, 10));
      });
    }
    expect(callsTo('shortcuts_status').length).toBe(1);
  });
});

function Card({ start }: { readonly start: ShortcutRow | null }) {
  const notify = vi.fn();
  const run = useShortcutRun({ notify });
  // Exposed for the test's keystrokes.
  (globalThis as { __run?: typeof run }).__run = run;
  return (
    <>
      <button onClick={() => start && run.start(start)}>run</button>
      {run.card && <ShortcutCard card={run.card} />}
    </>
  );
}

const run = () => (globalThis as unknown as { __run: ReturnType<typeof useShortcutRun> }).__run;

describe('Scenario: ↵ runs a shortcut and its output lands in the card', () => {
  it('Given "translate bonjour", When I press ↵ on Translate, Then it is given "bonjour", the card shows what it gave back, and ↵ pastes it by run id', async () => {
    const [row] = await rowsFor('translate bonjour');
    render(<Card start={row!} />);
    await act(async () => screen.getByText('run').click());
    expect(callsTo('shortcuts_run')[0]).toMatchObject({ request: { shortcutId: row!.id, input: { kind: 'text', text: 'bonjour' } } });
    await screen.findByText('BONJOUR (translated)');
    expect(screen.getByText('paste')).toBeTruthy();
    const enter = key({ key: 'Enter', code: 'Enter' });
    await act(async () => {
      expect(run().onKeyDown(enter)).toBe(true);
    });
    expect(enter.defaultPrevented).toBe(true);
    const pasted = callsTo('shortcuts_paste');
    expect(pasted).toHaveLength(1);
    // The run, never the text: the webview cannot send what is pasted.
    expect(Object.keys(pasted[0]!)).toEqual(['runId']);
  });

  it('When I press ⌘C on the card, Then Rust copies the output it kept for the run', async () => {
    const [row] = await rowsFor('translate x');
    render(<Card start={row!} />);
    await act(async () => screen.getByText('run').click());
    await screen.findByText('X (translated)');
    await act(async () => {
      expect(run().onKeyDown(key({ key: 'c', code: 'KeyC', metaKey: true }))).toBe(true);
    });
    expect(callsTo('shortcuts_copy')).toHaveLength(1);
  });

  it('Given a shortcut that waits on a question, When I press ⌘., Then it is stopped — and the card says so; ⎋ and ↵ are not the card’s while it runs', async () => {
    const [row] = await rowsFor('take a break');
    render(<Card start={row!} />);
    await act(async () => screen.getByText('run').click());
    await screen.findByText(/Running/);
    expect(screen.getByText('stop')).toBeTruthy();
    expect(screen.getByText('⌘.')).toBeTruthy();
    await waitFor(() => expect(liveMockShortcuts()).toBe(1));
    expect(run().onKeyDown(key({ key: 'Escape', code: 'Escape' })), '⎋ was taken from the panel while the run went on').toBe(false);
    expect(run().onKeyDown(key({ key: 'Enter', code: 'Enter' })), '↵ was taken from the list while the run went on').toBe(false);
    expect(callsTo('shortcuts_cancel')).toHaveLength(0);
    await act(async () => {
      expect(run().stop()).toBe(true);
    });
    expect(callsTo('shortcuts_cancel')).toHaveLength(1);
    await screen.findByText('Stopped');
    expect(liveMockShortcuts()).toBe(0);
  });

  it('Given a shortcut that waits on a question, When I press ⌘. before Rust has said it started, Then it is stopped as soon as it has — not left running with no card', async () => {
    // Rust starts the run when the ↵ arrives (`Shortcuts::start`) and only then answers with its
    // id; until that answer the card cannot name the run to stop. A ⎋ in that moment that only
    // closed the card would leave a shortcut with no deadline running and nothing on screen to
    // stop it — the panel stepped aside behind it for as long as it ran.
    let answer: () => void = () => {};
    runAnswered = new Promise<void>((resolve) => {
      answer = resolve;
    });
    const [row] = await rowsFor('take a break');
    render(<Card start={row!} />);
    await act(async () => screen.getByText('run').click());
    await waitFor(() => expect(liveMockShortcuts()).toBe(1));
    await act(async () => {
      expect(run().stop()).toBe(true);
    });
    expect(screen.getByText('Stopping…')).toBeTruthy();
    await act(async () => {
      answer();
      await new Promise((r) => setTimeout(r, 20));
    });
    expect(callsTo('shortcuts_cancel')).toHaveLength(1);
    await screen.findByText('Stopped');
    expect(liveMockShortcuts()).toBe(0);
  });

  it('Given a shortcut that gives nothing back, When it ends, Then the card says so and ↵ pastes nothing', async () => {
    const [row] = await rowsFor('quiet');
    render(<Card start={row!} />);
    await act(async () => screen.getByText('run').click());
    await screen.findByText('It ran, and gave nothing back.');
    expect(screen.queryByText('paste')).toBeNull();
    await act(async () => {
      run().onKeyDown(key({ key: 'Enter', code: 'Enter' }));
    });
    expect(callsTo('shortcuts_paste')).toHaveLength(0);
  });

  it('Given a shortcut that fails, When it ends, Then the card shows the tool’s own words', async () => {
    const [row] = await rowsFor('broken');
    render(<Card start={row!} />);
    await act(async () => screen.getByText('run').click());
    await screen.findByText('Error: The operation couldn’t be completed.');
  });

  it('When Shortcuts were switched off after the row was drawn, Then ↵ is refused with the reason', async () => {
    const [row] = await rowsFor('translate');
    shortcutsOn = false;
    render(<Card start={row!} />);
    await act(async () => screen.getByText('run').click());
    await screen.findByText('Shortcuts are switched off in Settings › Shortcuts.');
  });

  it('While an input method is composing, ↵ is the candidate’s and not a paste', async () => {
    const [row] = await rowsFor('translate x');
    render(<Card start={row!} />);
    await act(async () => screen.getByText('run').click());
    await screen.findByText('X (translated)');
    const composing = key({ key: 'Enter', code: 'Enter', isComposing: true });
    expect(run().onKeyDown(composing)).toBe(false);
    expect(callsTo('shortcuts_paste')).toHaveLength(0);
  });
});
