/**
 * Permissions: the one screen where a wrong answer sends someone to change a setting
 * that was already correct.
 *
 * So the tests below are mostly about *honesty*. That the pasteboard gate is never
 * reported as granted, because macOS gives no way to know. That "Checking…" is shown
 * before the first answer rather than "Not granted", which would flash red over a
 * permission the user has in fact allowed. And that the state is re-read, because the
 * grant is changed in another application and nothing notifies us when it lands.
 */
import { act, cleanup, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

const { invokeMock } = vi.hoisted(() => ({ invokeMock: vi.fn() }));

vi.mock('../../ipc/client', () => ({
  isTauri: false,
  invoke: (cmd: string, args?: Record<string, unknown>) => invokeMock(cmd, args),
  onEvent: async () => () => {},
  emitMock: () => {},
}));

import { NOT_CHECKED_AFTER, POLL_MS, PermissionsPane, unansweredView } from './PermissionsPane';

/** What `permissions_state` reports. Mutable, so a test can grant mid-flight. */
let report: Record<string, unknown>;
/**
 * What `paste_readiness` reports — the second question this pane asks, and the one no
 * permission answers.
 *
 * Kept **coherent with `report.accessibility`** by every test that moves either. The two
 * commands read one machine, so a double answering `{accessibility: false}` to one and
 * `{accessibility: true}` to the other describes a Mac that cannot exist, and
 * `src/ipc/mock.ts:218-224` records what that class of divergence already cost: an
 * impossible pair in the browser harness made `DIBS-407` criterion 1 unreachable there.
 */
let readiness: Record<string, unknown>;

beforeEach(() => {
  report = { accessibility: false, pasteboardGated: true, osVersion: '26.6' };
  readiness = { accessibility: false, layoutWithoutV: null };
  invokeMock.mockReset();
  invokeMock.mockImplementation((cmd: string) => {
    switch (cmd) {
      case 'permissions_state':
        return Promise.resolve(report);
      case 'paste_readiness':
        return Promise.resolve(readiness);
      case 'request_accessibility':
        return Promise.resolve(false);
      case 'open_privacy_pane':
        return Promise.resolve(undefined);
      default:
        return Promise.reject(new Error(`unexpected command '${cmd}'`));
    }
  });
});

function callsTo(cmd: string): Record<string, unknown>[] {
  return invokeMock.mock.calls.filter(([c]) => c === cmd).map(([, args]) => args ?? {});
}

/**
 * One row, by its title.
 *
 * Every assertion about a row's state or note goes through this rather than querying the
 * document, and the reason is new: four rows now draw their state from the same five
 * `STATE_LABELS` words, so `getByText('Not granted')` names a row only by accident. An
 * ambiguous query that happens to match one element today stops meaning what it says the
 * moment a row is added — which is exactly what adding the Paste-back row did to the
 * three assertions below. The idiom is the one this file already used to scope the
 * buttons, for the same reason stated there.
 */
function row(title: string): HTMLElement {
  const found = screen.getByText(title).closest('.dibs-perm-row');
  expect(found, `no .dibs-perm-row is titled "${title}"`).not.toBeNull();
  return found as HTMLElement;
}

function stateOf(title: string): string {
  return row(title).querySelector('.dibs-perm-state')?.textContent?.trim() ?? '';
}

function noteOf(title: string): string {
  return row(title).querySelector('.dibs-perm-note')?.textContent?.trim() ?? '';
}

describe('the accessibility row', () => {
  it('says what is lost without it, not just that it is missing', async () => {
    render(<PermissionsPane />);
    await waitFor(() => expect(stateOf('Accessibility')).toBe('Not granted'));
    // The copy has to name the consequence: "Accessibility: not granted" tells someone
    // nothing about why their ↵ only copies.
    expect(noteOf('Accessibility')).toMatch(/still copies — it just cannot paste for you/);
  });

  it('offers the system prompt first and System Settings second', async () => {
    // The prompt adds Dibs to the list already selected; the pane leaves the user
    // hunting for a + and a file picker, which is the step most people abandon. So the
    // prompt is the primary button and the pane is the fallback.
    const user = await Promise.resolve(userEvent.setup());
    render(<PermissionsPane />);

    await user.click(await screen.findByRole('button', { name: 'Allow Accessibility' }));
    expect(callsTo('request_accessibility')).toHaveLength(1);

    // Scoped to the row: every row offers "Open System Settings", and each must open its
    // *own* pane. A global query would pass while sending the user to the wrong one.
    const row = screen.getByText('Accessibility').closest('.dibs-perm-row');
    expect(row).not.toBeNull();
    await user.click(
      within(row as HTMLElement).getByRole('button', { name: 'Open System Settings' }),
    );
    expect(callsTo('open_privacy_pane')[0]).toEqual({ pane: 'accessibility' });
  });

  it('explains that the prompt only appears once per launch', async () => {
    // Otherwise a user who dismissed it presses the button again, sees nothing, and
    // concludes the button is broken.
    const user = userEvent.setup();
    render(<PermissionsPane />);
    await user.click(await screen.findByRole('button', { name: 'Allow Accessibility' }));

    expect(await screen.findByText(/once per launch/)).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Ask again' })).toBeInTheDocument();
  });

  it('notices a grant made in System Settings, without being told', async () => {
    // Nothing notifies the app, so the pane polls. Without this it would sit saying
    // "Not granted" while the user stared at the tick they had just clicked — the app
    // looking broken twice over.
    vi.useFakeTimers();
    try {
      render(<PermissionsPane />);
      await vi.waitFor(() => expect(stateOf('Accessibility')).toBe('Not granted'));

      // Both, because one machine granted the permission — see `readiness`'s comment.
      // It also makes the poll's reach the subject: the Paste-back row is read on the
      // same tick, and a pane that polled only `permissions_state` would leave this row
      // saying paste-back was blocked by a grant the user had just made.
      report = { ...report, accessibility: true };
      readiness = { ...readiness, accessibility: true };
      await vi.advanceTimersByTimeAsync(2100);

      await vi.waitFor(() => expect(stateOf('Accessibility')).toBe('Granted'));
      expect(stateOf('Paste-back')).toBe('Granted');
    } finally {
      vi.useRealTimers();
    }
  });

  it('shows Checking… before the first answer rather than Not granted', async () => {
    // A red "Not granted" that turns out to be "we have not asked yet" is worse than
    // saying nothing: the user leaves for System Settings before the answer arrives.
    invokeMock.mockImplementation(() => new Promise(() => {}));
    render(<PermissionsPane />);
    await waitFor(() => expect(stateOf('Accessibility')).toBe('Checking…'));
    // Still a claim about the whole pane: no row may say "Not granted" before an answer
    // arrives, and there are four rows that could.
    expect(screen.queryByText('Not granted')).not.toBeInTheDocument();
  });
});

describe('the pasteboard row', () => {
  it('never claims a state macOS does not report', async () => {
    // `NSPasteboard` exposes `accessBehavior` as a request, not a report. A green tick
    // over something unknowable is worse than the honest paragraph, because the user
    // would stop looking here when clips went missing.
    render(<PermissionsPane />);
    expect(await screen.findByText('Paste from Other Apps')).toBeInTheDocument();
    expect(screen.getByText('Ask macOS')).toBeInTheDocument();
    expect(screen.getByText(/gives no way to check the answer/)).toBeInTheDocument();
  });

  it('names the OS whose rule it is describing', async () => {
    render(<PermissionsPane />);
    expect(await screen.findByText(/macOS 26\.6 asks before an app reads/)).toBeInTheDocument();
  });

  it('is absent on a macOS that has no such gate', async () => {
    // Below 15.4 there is nothing to explain, and a row about a rule that does not apply
    // is a row that sends someone looking for a switch that is not there.
    report = { accessibility: true, pasteboardGated: false, osVersion: '14.7' };
    readiness = { accessibility: true, layoutWithoutV: null };
    const { container } = render(<PermissionsPane />);
    await waitFor(() => expect(stateOf('Accessibility')).toBe('Granted'));
    expect(screen.queryByText('Paste from Other Apps')).not.toBeInTheDocument();

    // `DIBS-407` criterion 3's shape, asserted here because this is the only test that
    // reaches it: three rows about pasting below 15.4, and the deleted one is *Paste from
    // Other Apps* and only that one — Paste-back is not conditional on the gate, so it is
    // present in both shapes of the pane. Then Calendars and Reminders, which are not
    // conditional on the OS either (`agenda/`, 0.3.0): five in all.
    expect(container.querySelectorAll('.dibs-perm-row')).toHaveLength(5);
    expect(stateOf('Paste-back')).toBe('Granted');
  });
});

/**
 * `T-03.8` criteria 1–5, and `DIBS-407` criterion 9.
 *
 * The defect these hold is not a missing permission — it is a *sentence about* a
 * permission. On `com.apple.keylayout.Turkmen` this pane said `Granted` and promised
 * "Dibs can paste straight into the app you were using." while the clipboard panel two
 * windows away said paste-back was off. One of the two screens was wrong and it was this
 * one, because `PermissionsReport` carries no layout and `paste_readiness` does.
 */
describe('the paste-back row', () => {
  const TURKMEN_GATED = { accessibility: true, layoutWithoutV: 'Turkmen' };
  /** The promise the Accessibility row may not make when the layout vetoes it. */
  const PROMISE = 'Dibs can paste straight into the app you were using.';

  it('is a fourth row that names the layout the grant cannot fix', async () => {
    // [T-03.8 #1]. The count is asserted *and* the row is named: a count alone is
    // satisfied by any fourth row, and `3` is reachable both by deleting this row and by
    // a test that never opened the pasteboard-gated shape at all.
    report = { accessibility: true, pasteboardGated: true, osVersion: '26.6' };
    readiness = TURKMEN_GATED;
    const { container } = render(<PermissionsPane />);

    await waitFor(() => expect(noteOf('Paste-back')).toMatch(/Turkmen/));
    // Four about pasting, then Calendars and Reminders (`agenda/`, 0.3.0) after them.
    expect(container.querySelectorAll('.dibs-perm-row')).toHaveLength(6);
    expect(stateOf('Paste-back')).not.toBe('Granted');
  });

  it('stops the accessibility row promising what the layout vetoes', async () => {
    // [T-03.8 #2]. The assertion that makes the two screens agree. `DIBS-087` criterion 13
    // forbids the mirror-image error in the banner — its text does *not* contain
    // "Privacy" — because sending this user to Privacy & Security is instructions that
    // cannot work for a grant they already have. This is the same error pointed the other
    // way: a true statement about the permission and a false one about the machine.
    report = { accessibility: true, pasteboardGated: true, osVersion: '26.6' };
    readiness = TURKMEN_GATED;
    render(<PermissionsPane />);

    await waitFor(() => expect(stateOf('Accessibility')).toBe('Granted'));
    expect(noteOf('Accessibility')).not.toContain(PROMISE);
  });

  it('says Granted, and lets the accessibility row keep its promise, when both are fine', async () => {
    // [T-03.8 #3]. The positive case, and it is not decoration: criteria 1 and 2 are both
    // satisfied by a row that is permanently pessimistic and by an Accessibility note
    // that never makes the promise at all. `DIBS-087` criterion 11 is this lesson in the
    // banner — "a layout name reported on an ordinary keyboard shows every user a banner
    // saying paste cannot work while it does".
    report = { accessibility: true, pasteboardGated: true, osVersion: '26.6' };
    readiness = { accessibility: true, layoutWithoutV: null };
    render(<PermissionsPane />);

    await waitFor(() => expect(stateOf('Paste-back')).toBe('Granted'));
    expect(noteOf('Accessibility')).toContain('paste straight into');
  });

  it('reports both reasons at once, and still offers one route to the pane', async () => {
    // [T-03.8 #4]. Neither reason shadows the other — `PasteReadiness` carries both
    // fields every time, for exactly this case — and there is still exactly **one**
    // control that opens the Accessibility pane, because two buttons for two reasons of
    // which only one is a permission is the confusion this row exists to remove.
    const user = userEvent.setup();
    report = { accessibility: false, pasteboardGated: true, osVersion: '26.6' };
    readiness = { accessibility: false, layoutWithoutV: 'Turkmen' };
    render(<PermissionsPane />);

    await waitFor(() => expect(noteOf('Paste-back')).toMatch(/Turkmen/));
    expect(stateOf('Accessibility')).toBe('Not granted');

    // Measured by clicking rather than by reading a prop: a test that counted
    // `onClick` handlers would pass against a handler wired to the wrong pane, and
    // which pane each button opens is the thing worth holding (`DIBS-407` criterion 5's
    // argument one tier up).
    for (const button of screen.getAllByRole('button', { name: 'Open System Settings' })) {
      await user.click(button);
    }
    expect(callsTo('open_privacy_pane').filter((args) => args.pane === 'accessibility')).toHaveLength(1);
    // And the new row adds no route of its own, which is where a second one would come
    // from. Scoped to the row, so a button added anywhere else still fails the count
    // above rather than passing here by omission.
    expect(within(row('Paste-back')).queryAllByRole('button')).toHaveLength(0);
  });

  it('says Checking… rather than accusing anyone when it could not ask', async () => {
    // [T-03.8 #5]. "We could not ask" is not a denial — the four-state rule in
    // `usePasteReadiness.ts`, which this pane reads rather than reimplements. And it is
    // not an alert: `role="alert"` is reserved for a failed `permissions_state`, whose
    // message is the backend's own; a layout we merely failed to ask about is the false
    // alarm this row exists to prevent, which is the banner's `role="status"` choice too.
    invokeMock.mockImplementation((cmd: string) =>
      cmd === 'paste_readiness'
        ? Promise.reject(new Error('no backend'))
        : Promise.resolve(cmd === 'permissions_state' ? report : undefined),
    );
    render(<PermissionsPane />);

    await waitFor(() => expect(stateOf('Accessibility')).toBe('Not granted'));
    expect(stateOf('Paste-back')).toBe('Checking…');

    /*
     * Measured, and the first version of this was vacuous.
     *
     * `T-03.8` criterion 5 asks for `0` elements with `role="alert"` that **mention
     * paste-back**, and a filter on the word "paste-back" is green against the exact
     * defect the criterion is about: routing the rejection into `setError` raises
     * "Could not read the permission state — no backend", which mentions the permission
     * state and not paste-back. Found by breaking the pane on purpose and watching this
     * test stay green.
     *
     * So the claim is made the way it can fail. `permissions_state` resolved in this
     * scenario, so the *only* thing that could have raised an alert here is the paste
     * read — and the rejection's own message is named, which catches the same mistake
     * made under any role or none.
     */
    expect(screen.queryAllByRole('alert')).toHaveLength(0);
    expect(screen.queryByText(/no backend/)).not.toBeInTheDocument();
  });
});

describe('every visible control in the missing-permission state', () => {
  it('has an observable effect at the boundary or leaves for the Tour', async () => {
    // One walk rather than seven isolated existence assertions. A button can remain on screen after
    // its callback is lost during a refactor; this test presses every control in this reachable
    // shape and names the command or navigation each one must cause.
    const onShowTour = vi.fn();
    invokeMock.mockImplementation((cmd: string) => {
      switch (cmd) {
        case 'permissions_state':
          return Promise.resolve(report);
        case 'paste_readiness':
          return Promise.resolve(readiness);
        case 'agenda_access':
          return Promise.resolve({ events: 'denied', reminders: 'writeOnly' });
        case 'request_accessibility':
          return Promise.resolve(false);
        case 'open_privacy_pane':
          return Promise.resolve(undefined);
        default:
          return Promise.reject(new Error(`unexpected command '${cmd}'`));
      }
    });
    const user = userEvent.setup();
    render(<PermissionsPane onShowTour={onShowTour} />);
    await waitFor(() => expect(stateOf('Calendars')).toBe('Not granted'));

    await user.click(screen.getByRole('button', { name: 'Allow Accessibility' }));
    for (const title of [
      'Accessibility',
      'Paste from Other Apps',
      'Login items',
      'Calendars',
      'Reminders',
    ]) {
      await user.click(within(row(title)).getByRole('button', { name: 'Open System Settings' }));
    }
    await user.click(screen.getByRole('button', { name: 'See what the shortcuts are' }));

    expect(callsTo('request_accessibility')).toHaveLength(1);
    expect(callsTo('open_privacy_pane')).toEqual([
      { pane: 'accessibility' },
      { pane: 'pasteboard' },
      { pane: 'loginItems' },
      { pane: 'calendars' },
      { pane: 'reminders' },
    ]);
    expect(onShowTour).toHaveBeenCalledTimes(1);
  });
});

describe('when the check itself fails', () => {
  it('reports the backend’s own message rather than guessing', async () => {
    // §10. "Not granted" and "this build has no permissions command" look identical
    // otherwise, and only one of them is fixed in System Settings.
    invokeMock.mockImplementation(() => Promise.reject(new Error('no backend')));
    render(<PermissionsPane />);
    await waitFor(() =>
      expect(screen.getByRole('alert')).toHaveTextContent('no backend'),
    );
  });
});

/**
 * TKT-075: a check that has stopped answering stops saying it is still asking.
 *
 * `Checking…` and "Still asking" are the words for a request in flight. Before this, a
 * `paste_readiness` that rejected on every poll said them for ever, and the rejection's
 * message reached nothing — the user waited on a row that would never answer, and whoever
 * they reported it to had no trace. The test above (`T-03.8` #5) holds the first read and
 * stays unedited; these hold the tenth. Polls are counted, never timed: each
 * `poll()` is one `POLL_MS` of fake time, so one more check.
 */
describe('a check that keeps failing', () => {
  /** The pane's own words for a state we could not read. Neither is an accusation. */
  const ACCUSATION = [/not granted/i, /denied/i];

  /** One more check, with React's work flushed: `POLL_MS` of fake time is one poll. */
  async function poll(times = 1): Promise<void> {
    for (let i = 0; i < times; i += 1) {
      await act(async () => {
        await vi.advanceTimersByTimeAsync(POLL_MS);
      });
    }
  }

  /**
   * Mount, and let the first check settle: one check made. So `mount()` then
   * `poll(NOT_CHECKED_AFTER - 1)` is exactly the bound's number of checks.
   */
  async function mount(): Promise<ReturnType<typeof render>> {
    const view = render(<PermissionsPane />);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    return view;
  }

  /** Every command answers as `beforeEach` says, except these, which reject with `no backend`. */
  function failing(...commands: string[]): void {
    const answer = invokeMock.getMockImplementation();
    invokeMock.mockImplementation((cmd: string, args?: Record<string, unknown>) =>
      commands.includes(cmd) ? Promise.reject(new Error('no backend')) : answer?.(cmd, args),
    );
  }

  let warn: ReturnType<typeof vi.spyOn>;
  beforeEach(() => {
    vi.useFakeTimers();
    warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
  });
  afterEach(() => {
    warn.mockRestore();
    vi.useRealTimers();
  });

  it('after three failed checks paste-back says Not checked, not Checking…', async () => {
    // TKT-075 clause 4. Two failures are still the first read's word — a check can fail once
    // and answer on the next poll — and the third is not: by then "Still asking" is false.
    failing('paste_readiness');
    await mount();
    await poll();
    expect(stateOf('Paste-back')).toBe('Checking…');

    await poll();
    expect(stateOf('Paste-back')).toBe('Not checked');
    expect(noteOf('Paste-back')).not.toContain('Still asking');
    for (const accusation of ACCUSATION) expect(noteOf('Paste-back')).not.toMatch(accusation);
  });

  it('three failed checks still raise no alert', async () => {
    // Clause 5. The lazy fix for clause 4 is to route the failure into `setError`, which is the
    // false alarm `T-03.8` #5 exists to prevent: `permissions_state` resolved, so nothing on this
    // screen could not be read about permissions.
    failing('paste_readiness');
    await mount();
    await poll(NOT_CHECKED_AFTER - 1);
    expect(stateOf('Paste-back')).toBe('Not checked');
    expect(screen.queryAllByRole('alert')).toHaveLength(0);
  });

  it('the reason is kept, not shown', async () => {
    // Clause 6. The rejection's message reaches the log — once per streak, in the shape the
    // clipboard panel's reader of the same command uses — and never the document.
    failing('paste_readiness');
    await mount();
    await poll(NOT_CHECKED_AFTER - 1);

    const pasteWarnings = warn.mock.calls.filter(([message]) =>
      String(message).includes('paste_readiness'),
    );
    expect(pasteWarnings).toHaveLength(1);
    expect(pasteWarnings[0]?.[0]).toBe(
      '[settings] paste_readiness unavailable — paste-back status unknown.',
    );
    expect(pasteWarnings[0]?.[1]).toEqual(new Error('no backend'));
    expect(screen.queryByText(/no backend/)).not.toBeInTheDocument();
  });

  it('an answer after the bound is shown within one poll', async () => {
    // Clause 7. A row that latched at "Not checked" would be this defect inverted: the pane polls
    // because the answer changes in another application.
    failing('paste_readiness');
    await mount();
    await poll(NOT_CHECKED_AFTER - 1);
    expect(stateOf('Paste-back')).toBe('Not checked');

    report = { ...report, accessibility: true };
    readiness = { accessibility: true, layoutWithoutV: null };
    invokeMock.mockImplementation((cmd: string) => {
      switch (cmd) {
        case 'permissions_state':
          return Promise.resolve(report);
        case 'paste_readiness':
          return Promise.resolve(readiness);
        default:
          return Promise.reject(new Error(`unexpected command '${cmd}'`));
      }
    });
    await poll();
    expect(stateOf('Paste-back')).toBe('Granted');
  });

  it('the Accessibility row takes the same bound', async () => {
    // Clause 8, dispositioned: the row read `Checking…` for ever while the alert above it said
    // why. It keeps its two buttons — they open System Settings, which is where a broken check
    // is most often fixed — and stops claiming to be asking.
    failing('permissions_state');
    await mount();
    await poll();
    expect(stateOf('Accessibility')).toBe('Checking…');

    await poll();
    expect(stateOf('Accessibility')).toBe('Not checked');
    expect(screen.getByRole('alert')).toHaveTextContent('no backend');
    for (const accusation of ACCUSATION) expect(noteOf('Accessibility')).not.toMatch(accusation);
  });

  it('a calendar that never answered says Not checked; one that answered once keeps its answer', async () => {
    // `agenda_access`'s "the last answer stands" is kept: EventKit answers one call at a time, so a
    // rejection after an answer is a busy calendar, not a permission the pane failed to read.
    failing('agenda_access');
    await mount();
    await poll(NOT_CHECKED_AFTER - 1);
    expect(stateOf('Calendars')).toBe('Not checked');
    expect(stateOf('Reminders')).toBe('Not checked');
    for (const accusation of ACCUSATION) expect(noteOf('Calendars')).not.toMatch(accusation);
    cleanup();

    let answered = false;
    invokeMock.mockImplementation((cmd: string) => {
      if (cmd !== 'agenda_access') return Promise.resolve(cmd === 'permissions_state' ? report : readiness);
      if (answered) return Promise.reject(new Error('busy'));
      answered = true;
      return Promise.resolve({ events: 'fullAccess', reminders: 'notDetermined' });
    });
    await mount();
    await poll(NOT_CHECKED_AFTER + 2);
    expect(stateOf('Calendars')).toBe('Granted');
    expect(stateOf('Reminders')).toBe('Optional');
  });

  it('a check still in flight keeps saying Checking…', async () => {
    // Review focus 1: slow is not failing. Only a rejection counts — a `paste_readiness` that has
    // not settled after ten polls is still a request in flight, and `Checking…` is still true.
    invokeMock.mockImplementation((cmd: string) =>
      cmd === 'paste_readiness' ? new Promise(() => {}) : Promise.resolve(cmd === 'permissions_state' ? report : undefined),
    );
    await mount();
    await poll(10);
    expect(stateOf('Paste-back')).toBe('Checking…');
    expect(noteOf('Paste-back')).toContain('Still asking');
  });
});

describe('unansweredView', () => {
  // The decision, apart from the timer: the word changes only for a row that has no answer, and
  // only once the streak reaches the bound.
  it('keeps the row’s own word below the bound', () => {
    expect(unansweredView('pasteBack', 'unknown', NOT_CHECKED_AFTER - 1)).toEqual({ word: null, note: null });
  });

  it('says Not checked at the bound', () => {
    const view = unansweredView('pasteBack', 'unknown', NOT_CHECKED_AFTER);
    expect(view.word).toBe('Not checked');
    expect(view.note).not.toBeNull();
  });

  it('never overrides an answer, however many checks failed since', () => {
    // A `missing` row is an answer the pane read; a failed re-read does not take it back.
    expect(unansweredView('pasteBack', 'missing', 9)).toEqual({ word: null, note: null });
    expect(unansweredView('agenda', 'granted', 9)).toEqual({ word: null, note: null });
  });

  it('three is six seconds at the poll', () => {
    // TKT-075 clause 2's PROPOSED bound, taken: the number the spec amendment names.
    expect(NOT_CHECKED_AFTER * POLL_MS).toBe(6000);
  });
});
