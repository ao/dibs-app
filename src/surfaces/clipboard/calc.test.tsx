/**
 * The answer row, in the window. Still `calc.test.tsx`, though it tests every kind of answer now:
 * the spec suite's manifest (`spec-trace.tsv`, a copy of `~/src/dibs-spec`'s) names this file
 * and its first test for DIBS-188 and DIBS-200.
 *
 * The engine is `src-tauri/src/answers/` — calc and five more grammars, each with its NEVER and
 * ALWAYS corpora, asserted there. This file asserts only what the assembled surface adds: that
 * the answer is the first row, what ↵ and ⌘C do on it, the "turn on live answers" offer, a row
 * reserved while a fetch runs, and that a query which means nothing leaves the list as it was.
 */
import { render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { beforeEach, describe, expect, it } from 'vitest';
import type { Answer } from '@dibs/api';

vi.mock('../../ipc/client', () => import('./testing'));

import { ClipboardSurface } from './ClipboardSurface';
import { callsTo, defaultFakeSettings, emitMock, fake, makeClip, resetFake } from './testing';

beforeEach(() => {
  resetFake();
  fake.settings = defaultFakeSettings();
  fake.clips = [makeClip({ id: 'c1', previewText: 'two plus two is four' })];
});

async function renderHub() {
  const user = userEvent.setup();
  render(<ClipboardSurface />);
  await waitFor(() => expect(callsTo('list_clips').length).toBeGreaterThan(0));
  return user;
}

function searchField(): HTMLInputElement {
  return screen.getByLabelText('Search everything') as HTMLInputElement;
}

function rows(): HTMLElement[] {
  return screen.queryAllByRole('option');
}

/** The footer's hints, where ↵ and ⌘C are named for the row under the cursor. */
function footer() {
  return within(document.querySelector('.dibs-hub-footer') as HTMLElement);
}

/** What the answer row shows as its answer, or `null` with no answer row. */
function answerValue(): string | null {
  return document.querySelector('.dibs-hub-answervalue')?.textContent ?? null;
}

function groupTitles(): string[] {
  return Array.from(document.querySelectorAll('.dibs-hub-groupheader')).map((el) => el.textContent ?? '');
}

const CONVERTED: Answer = {
  query: '100 usd to aed',
  kind: 'currency',
  expression: '100 USD → AED',
  text: '367.25 AED',
  valueToPaste: '367.25',
  subtitle: '1 USD = 3.6725 AED · Rates 27 Oct · Frankfurter',
  needsLive: false,
  pending: false,
  fetchOnEnter: false,
};

describe('an answer', () => {
  it('is the first row, above the clips that also matched', async () => {
    // If you typed a question, the answer is what you want — Alfred, Raycast, Spotlight and
    // Tinycast all put it first, and the clip that happens to contain the words is not
    // competing with it.
    const user = await renderHub();
    await user.type(searchField(), '2+2');

    await waitFor(() => expect(groupTitles()[0]).toBe('Answer'));
    expect(rows()[0]!.textContent).toContain('4');
  });

  it('shows the question as read, the answer, and where it came from', async () => {
    // "Arithmetic", "Rates 27 Oct · Frankfurter", "PST read as Pacific time". Without the
    // subtitle, `367.25` under `100 usd to aed` hides what it assumed and how old it is.
    fake.answers['100 usd to aed'] = CONVERTED;
    const user = await renderHub();
    await user.type(searchField(), '100 usd to aed');

    await waitFor(() => expect(groupTitles()[0]).toBe('Answer'));
    const row = rows()[0]!;
    expect(row.textContent).toContain('100 USD → AED');
    expect(row.textContent).toContain('367.25 AED');
    expect(row.textContent).toContain('Rates 27 Oct · Frankfurter');
    // The row truncates a long subtitle, so the whole of it is a tooltip too (the re-check).
    expect(row.querySelector('.dibs-hub-answersub')?.getAttribute('title')).toBe(CONVERTED.subtitle);
    expect(row.querySelector('.dibs-hub-answerexpr')?.getAttribute('title')).toBe(CONVERTED.expression);
  });

  it('pastes its value on ↵, as a clip pastes', async () => {
    // The design's G1, and a deliberate change from the calculator's ↵, which copied: the
    // answer goes where you were typing. What goes is the paste form — `367.25`, not the row's
    // `367.25 AED` — because a number pasted into a spreadsheet must not carry its unit.
    fake.answers['100 usd to aed'] = CONVERTED;
    const user = await renderHub();
    await user.type(searchField(), '100 usd to aed');
    await waitFor(() => expect(groupTitles()[0]).toBe('Answer'));

    await user.keyboard('{Enter}');

    await waitFor(() => expect(fake.answerPastes).toEqual(['367.25']));
    expect(callsTo('paste_clip')).toHaveLength(0);
    expect(callsTo('copy_text')).toHaveLength(0);
  });

  it('never pastes an answer to a query that is no longer the one in the field', async () => {
    // The race the re-check found: `2+2` answered `4`, a `0` was typed, and ↵ landed before
    // `2+20` was answered — pasting `4`. The row shows only an answer to the query in the field,
    // and the paste is Rust's answer to that query, worked out again when ↵ is pressed.
    const user = await renderHub();
    await user.type(searchField(), '2+2');
    await waitFor(() => expect(answerValue()).toBe('4'));

    await user.type(searchField(), '0');
    // Before `2+20` is answered (the hook waits 60 ms), the row must not offer `2+2`'s answer.
    expect(answerValue()).not.toBe('4');
    await user.keyboard('{Enter}');

    await waitFor(() => expect(callsTo('answer_query').at(-1)?.args.query).toBe('2+20'));
    expect(fake.answerPastes).not.toContain('4');
    for (const call of callsTo('paste_answer')) expect(call.args.query).toBe('2+20');
  });

  it('keeps its row for a moment while a keystroke stops the query meaning anything', async () => {
    // Mid-typing a query often stops matching for a keystroke or two — `2+2` → `2+2a` → `2+2`.
    // Dropping the row at once moved every row under it; the slot is held, empty and inert, for
    // a moment, then let go (the re-check, 2026-10-27).
    const user = await renderHub();
    await user.type(searchField(), '2+2');
    await waitFor(() => expect(answerValue()).toBe('4'));

    await user.type(searchField(), 'a');
    const held = rows()[0]!;
    expect(held.getAttribute('data-type')).toBe('calc');
    expect(held.querySelector('[aria-busy="true"]')).not.toBeNull();
    expect(answerValue()).not.toBe('4');
    await user.keyboard('{Enter}');
    expect(callsTo('paste_answer')).toHaveLength(0);

    await waitFor(() => expect(rows()[0]?.getAttribute('data-type')).not.toBe('calc'));
  });

  it('asks Rust to paste the query, never a value of its own', async () => {
    const user = await renderHub();
    await user.type(searchField(), '2+2');
    await waitFor(() => expect(groupTitles()[0]).toBe('Answer'));

    await user.keyboard('{Enter}');

    await waitFor(() => expect(callsTo('paste_answer')).toHaveLength(1));
    expect(callsTo('paste_answer')[0]?.args).toMatchObject({ query: '2+2' });
    expect(callsTo('paste_answer')[0]?.args).not.toHaveProperty('text');
    expect(fake.answerPastes).toEqual(['4']);
  });

  it('copies its value on ⌘C and leaves the panel open', async () => {
    // ⌘C is the answer's other verb: take it without leaving. jsdom reports a non-Apple
    // platform, so `CmdOrCtrl` is Control here (AGENTS.md §2).
    const user = await renderHub();
    await user.type(searchField(), '2+2');
    await waitFor(() => expect(groupTitles()[0]).toBe('Answer'));

    await user.keyboard('{Control>}c{/Control}');

    await waitFor(() => expect(callsTo('copy_text').length).toBe(1));
    expect(callsTo('copy_text')[0]?.args).toEqual({ text: '4' });
    expect(fake.answerPastes).toEqual([]);
    expect(callsTo('hide_surface')).toHaveLength(0);
  });

  it('leaves ⌘C to the field when text in it is selected', async () => {
    // A selection is what ⌘C copies when there is one. Taking it for the answer would break
    // the field's own copy.
    const user = await renderHub();
    await user.type(searchField(), '2+2');
    await waitFor(() => expect(groupTitles()[0]).toBe('Answer'));
    searchField().setSelectionRange(0, 3);

    await user.keyboard('{Control>}c{/Control}');

    expect(callsTo('copy_text')).toHaveLength(0);
  });

  it('is not recorded as a learned choice', async () => {
    // An answer was not chosen among alternatives. Latching it would add a row for every
    // expression ever typed, none of which can be usefully recalled.
    const user = await renderHub();
    await user.type(searchField(), '2+2');
    await waitFor(() => expect(groupTitles()[0]).toBe('Answer'));

    await user.keyboard('{Enter}');

    await waitFor(() => expect(fake.answerPastes).toHaveLength(1));
    expect(callsTo('record_query_choice')).toHaveLength(0);
  });

  it('says ↵ pastes and ⌘C copies, and does not offer → on it', async () => {
    // The footer follows the row: an answer has no verbs, so advertising `→` there would be the
    // same untrue hint that made `→` on an application row a bug report.
    const user = await renderHub();
    await user.type(searchField(), '2+2');
    await waitFor(() => expect(groupTitles()[0]).toBe('Answer'));

    expect(await footer().findByText('paste')).toBeInTheDocument();
    expect(footer().getByText('copy')).toBeInTheDocument();
    expect(footer().queryByText('actions')).not.toBeInTheDocument();
  });

  it('leaves the list alone when the query is a search', async () => {
    // The failure mode that matters: `two plus` is not a question, and an answer row on it
    // would be the field hijacking a search.
    const user = await renderHub();
    await user.type(searchField(), 'two plus');

    await waitFor(() => expect(rows().length).toBeGreaterThan(0));
    expect(groupTitles()).not.toContain('Answer');
  });

  it('asks nothing of the backend until something is typed, and tells it the locale', async () => {
    const user = await renderHub();
    expect(callsTo('answer_query')).toHaveLength(0);

    await user.type(searchField(), '2+2');
    // The whole question is waited for, not any question: on a loaded runner the debounce can fire
    // between keystrokes, and '2' alone was then the last thing asked (the shape that failed
    // notes.test.tsx and vault.test.tsx in the 0.5.1 release gate's record step, 2026-12-10).
    await waitFor(() => expect(callsTo('answer_query').at(-1)?.args.query).toBe('2+2'));
    const args = callsTo('answer_query').at(-1)?.args ?? {};
    expect('locale' in args && 'hour12' in args).toBe(true);
  });
});

describe('where the cursor starts', () => {
  const PST: Answer = {
    ...CONVERTED,
    kind: 'time',
    expression: '3:00 PM Pacific time → Dubai time',
    text: '2:00 AM Wed 28 Oct',
    valueToPaste: '2:00 AM Wed 28 Oct',
    subtitle: 'PST read as Pacific time (PDT on that day)',
  };

  function selectedIndex(): number {
    return rows().findIndex((row) => row.getAttribute('aria-selected') === 'true');
  }

  it('is the answer when the query is the grammar and no clip contains it', async () => {
    fake.answers['3pm pst'] = PST;
    const user = await renderHub();
    await user.type(searchField(), '3pm pst');
    await waitFor(() => expect(groupTitles()[0]).toBe('Answer'));
    expect(selectedIndex()).toBe(0);
  });

  it('is the top clip when a clip contains the query, with the answer still above it', async () => {
    // `3pm pst` is a question and also what a copied invite says. With such a clip, ↵ should
    // not take an answer the user may not have wanted over the clip they were looking for
    // (the re-check, 2026-10-27).
    fake.clips = [makeClip({ id: 'c2', previewText: 'Standup moves to 3pm PST tomorrow' })];
    fake.answers['3pm pst'] = PST;
    const user = await renderHub();
    await user.type(searchField(), '3pm pst');
    await waitFor(() => expect(groupTitles()[0]).toBe('Answer'));
    await waitFor(() => expect(rows()[1]?.getAttribute('data-type')).toBe('clip'));
    expect(selectedIndex()).toBe(1);
  });

  it('is the top clip when the answer is a city that may still be growing', async () => {
    // `weather man`: Man is a city in Côte d'Ivoire, and the start of Manila and Manchester —
    // a weak match, which waits for ↵ to fetch, and does not take the cursor.
    fake.clips = [makeClip({ id: 'c3', previewText: 'the weather man said rain' })];
    fake.answers['weather man'] = {
      ...CONVERTED,
      kind: 'weather',
      expression: 'Weather in Man',
      text: '↵ for the forecast',
      valueToPaste: '',
      fetchOnEnter: true,
    };
    const user = await renderHub();
    await user.type(searchField(), 'weather man');
    await waitFor(() => expect(answerValue()).toBe('↵ for the forecast'));
    await waitFor(() => expect(rows()[1]?.getAttribute('data-type')).toBe('clip'));
    expect(selectedIndex()).toBe(1);
  });
});

describe('a forecast', () => {
  const RESERVED: Answer = {
    ...CONVERTED,
    kind: 'weather',
    expression: 'Weather in New York City',
    text: '…',
    valueToPaste: '',
    subtitle: 'Asks Open-Meteo once you stop typing',
    pending: true,
    fetchOnEnter: true,
  };

  it('is asked for only once the query has been still for half a second', async () => {
    // Every keystroke of `weather in san francisco` was a request — for `san`, a city in Mali,
    // among others (the re-check). While typing, the hook asks without fetching; once the query
    // is still it asks once more, allowing a fetch.
    fake.answers['weather in new york'] = RESERVED;
    const user = await renderHub();
    await user.type(searchField(), 'weather in new york');

    await waitFor(() => expect(callsTo('answer_query').some((call) => call.args.fetch === 'settled')).toBe(true));
    const modes = callsTo('answer_query').map((call) => call.args.fetch);
    expect(modes.filter((mode) => mode === 'settled')).toHaveLength(1);
    expect(modes.filter((mode) => mode !== 'settled').every((mode) => mode === 'typing')).toBe(true);
  });

  it('is asked for on ↵ when the city could be the start of a longer name', async () => {
    fake.answers['weather la'] = { ...RESERVED, text: '↵ for the forecast', pending: false };
    const user = await renderHub();
    await user.type(searchField(), 'weather la');
    await waitFor(() => expect(answerValue()).toBe('↵ for the forecast'));
    expect(footer().getByText('get the forecast')).toBeInTheDocument();

    await user.keyboard('{Enter}');

    await waitFor(() =>
      expect(callsTo('answer_query').map((call) => call.args)).toContainEqual(
        expect.objectContaining({ query: 'weather la', fetch: 'now' }),
      ),
    );
    expect(callsTo('paste_answer')).toHaveLength(0);
  });
});

describe('a live answer', () => {
  const OFFER_SUBTITLE =
    'From Frankfurter: the whole rate table, once a day — nothing you type. ' +
    'From Open-Meteo: the rounded coordinates of a city you ask about.';

  /** `100 usd to aed` offering live answers until they are on, then converting. */
  function offerUntilLive() {
    fake.answers['100 usd to aed'] = () =>
      fake.settings['answers.live'] === true
        ? CONVERTED
        : { ...CONVERTED, text: 'Turn on live answers', valueToPaste: '', subtitle: OFFER_SUBTITLE, needsLive: true };
  }

  function liveSettings(): unknown[] {
    return callsTo('set_setting')
      .map((call) => call.args)
      .filter((args) => args.key === 'answers.live')
      .map((args) => args.value);
  }

  it('asks before turning live answers on: ↵ opens a confirmation, and ↵ again does not consent', async () => {
    // Off as shipped: nothing leaves the Mac without the user's say. A plain ↵ on a row is how
    // a clip is pasted, so it must not also be how two hosts start being contacted (the
    // re-check, 2026-10-27): ↵ shows what turning them on fetches, and only an explicit
    // "Turn on" — a click, or ⌘↵ — says yes.
    offerUntilLive();
    const user = await renderHub();
    await user.type(searchField(), '100 usd to aed');
    await waitFor(() => expect(answerValue()).toBe('Turn on live answers'));
    expect(footer().getByText('turn on live answers…')).toBeInTheDocument();

    await user.keyboard('{Enter}');

    const confirm = await screen.findByRole('group', { name: 'Turn on live answers?' });
    expect(confirm.textContent).toContain('Frankfurter');
    expect(confirm.textContent).toContain('Open-Meteo');
    await user.keyboard('{Enter}');
    expect(liveSettings()).toEqual([]);
  });

  it('turns live answers on with the button, says so, and offers to undo it', async () => {
    offerUntilLive();
    const user = await renderHub();
    await user.type(searchField(), '100 usd to aed');
    await waitFor(() => expect(answerValue()).toBe('Turn on live answers'));
    await user.keyboard('{Enter}');

    await user.click(await screen.findByRole('button', { name: 'Turn on' }));

    expect(liveSettings()).toEqual([true]);
    await waitFor(() => expect(answerValue()).toBe('367.25 AED'));
    expect(screen.queryByRole('group', { name: 'Turn on live answers?' })).not.toBeInTheDocument();
    await user.click(await screen.findByRole('button', { name: 'Undo' }));
    expect(liveSettings()).toEqual([true, false]);
  });

  it('turns them on with ⌘↵ in the confirmation, and ⎋ leaves them off without closing the panel', async () => {
    offerUntilLive();
    const user = await renderHub();
    await user.type(searchField(), '100 usd to aed');
    await waitFor(() => expect(answerValue()).toBe('Turn on live answers'));

    await user.keyboard('{Enter}');
    await screen.findByRole('group', { name: 'Turn on live answers?' });
    await user.keyboard('{Escape}');
    expect(screen.queryByRole('group', { name: 'Turn on live answers?' })).not.toBeInTheDocument();
    expect(callsTo('hide_surface')).toHaveLength(0);
    expect(liveSettings()).toEqual([]);

    await user.keyboard('{Enter}');
    await screen.findByRole('group', { name: 'Turn on live answers?' });
    // jsdom reports a non-Apple platform, so `CmdOrCtrl` is Control here (AGENTS.md §2).
    await user.keyboard('{Control>}{Enter}{/Control}');
    expect(liveSettings()).toEqual([true]);
  });

  it('reserves its row while the answer is fetched, and fills it in when it arrives', async () => {
    // Rust answers at once with a pending row and fetches in the background; `answers:ready`
    // says when to ask again. The row is there from the first keystroke, so the clips under it
    // do not move when the answer lands — and ↵ on it does nothing yet, so the footer offers
    // nothing.
    let arrived = false;
    fake.answers['weather in new york'] = () =>
      arrived
        ? { ...CONVERTED, kind: 'weather', expression: 'Weather in New York City', text: '52°F Clear', valueToPaste: '52°F Clear' }
        : { ...CONVERTED, kind: 'weather', expression: 'Weather in New York City', text: '…', valueToPaste: '', pending: true };
    const user = await renderHub();
    await user.type(searchField(), 'weather in new york');
    await waitFor(() => expect(rows()[0]?.getAttribute('data-type')).toBe('calc'));
    expect(rows()[0]!.querySelector('[aria-busy="true"]')).not.toBeNull();
    expect(footer().queryByText('paste')).not.toBeInTheDocument();

    await user.keyboard('{Enter}');
    expect(fake.answerPastes).toEqual([]);

    arrived = true;
    emitMock('answers:ready', null);

    await waitFor(() => expect(rows()[0]?.textContent).toContain('52°F Clear'));
    expect(rows()[0]!.querySelector('[aria-busy="true"]')).toBeNull();
  });
});
