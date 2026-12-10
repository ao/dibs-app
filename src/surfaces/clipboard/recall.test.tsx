/**
 * Recall in the window (`next`'s G5): the page a clip came from on its row and in its preview,
 * ⌘O to go back to it, *Paste as quote with link*, and the "by meaning" group in All.
 *
 * The rules that are privacy rules are asserted as such: a hidden clip shows no page and no
 * image text, whatever its `meta` holds.
 */
import { act, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type { Clip } from '@dibs/api';
import { beforeEach, describe, expect, it } from 'vitest';

vi.mock('../../ipc/client', () => import('./testing'));

import schema from '../../fixtures/settings-schema.json';
import { ClipboardSurface } from './ClipboardSurface';
import { imageText, MEANING_CAP, MEANING_VAULT_CAP, meaningRows, meaningTitle, meaningVaultRows, patchMeaning, sourceHost, sourceUrl } from './recall';
import type { SemanticResults } from './recallIpc';
import { buildSections } from './rows';
import { CLIPBOARD_SETTING_FALLBACKS } from './settings';
import { recallFacts, SourceHost } from './SourceHost';
import { callsTo, defaultFakeSettings, emitMock, fake, fakeVaultStatus, makeClip, resetFake } from './testing';
import type { VaultHit } from './vaultIpc';

function note(path: string, snippet = ''): VaultHit {
  const at = path.lastIndexOf('/');
  return {
    path,
    title: path.slice(at + 1).replace(/\.md$/, ''),
    folder: at < 0 ? '' : path.slice(0, at),
    heading: null,
    snippet,
    modifiedMs: 1_793_059_200_000,
  };
}

const FROM_WEB = makeClip({
  id: 'w1',
  previewText: 'jackdaws are corvids',
  meta: { sourceUrl: 'https://www.en.wikipedia.org/wiki/Western_jackdaw' },
});
const HIDDEN = makeClip({
  id: 'h1',
  previewText: 'reset code',
  meta: { secret: true, sourceUrl: 'https://bank.example.com/reset', ocrText: 'hunter2' },
});
const PLAIN = makeClip({ id: 'p1', previewText: 'a plain copy' });

function results(clips: Clip[], filters: string[] = []): SemanticResults {
  return { matches: clips.map((clip) => ({ clip, score: 0.02, why: ['meaning'] })), filters };
}

beforeEach(() => {
  resetFake();
  fake.settings = defaultFakeSettings();
});

describe('the page a clip came from', () => {
  it('is its host, without www.', () => {
    expect(sourceHost(FROM_WEB)).toBe('en.wikipedia.org');
    expect(sourceHost(PLAIN)).toBeNull();
  });

  it('is never shown for a hidden clip, whatever its meta holds', () => {
    expect(sourceUrl(HIDDEN)).toBeNull();
    expect(sourceHost(HIDDEN)).toBeNull();
    expect(imageText({ ...HIDDEN, kind: 'image' })).toBeNull();
    expect(recallFacts(HIDDEN)).toEqual([]);
    const { container } = render(<SourceHost clip={HIDDEN} />);
    expect(container.textContent).toBe('');
  });

  it('is only ever a web page', () => {
    const odd = makeClip({ meta: { sourceUrl: 'javascript:alert(1)' } });
    expect(sourceHost(odd)).toBeNull();
  });

  it('and the text read in an image are facts in the preview', () => {
    const shot = makeClip({ kind: 'image', meta: { ocrText: '  Invoice 4471 ', sourceUrl: 'https://example.com/a' } });
    expect(recallFacts(shot)).toEqual([
      { label: 'Page', value: 'example.com' },
      { label: 'Text in image', value: 'Invoice 4471' },
    ]);
  });
});

describe('the "by meaning" group', () => {
  it('adds only what the words did not find, at most a handful, and never a hidden clip', () => {
    const many = Array.from({ length: 9 }, (_, i) => makeClip({ id: `m${i}`, previewText: `match ${i}` }));
    const shown = new Set(['m0']);
    const rows = meaningRows(results([...many, HIDDEN]), shown);
    expect(rows.map((r) => r.clip.id)).toEqual(['m1', 'm2', 'm3', 'm4', 'm5'].slice(0, MEANING_CAP));
    expect(meaningRows(null, shown)).toEqual([]);
  });

  it('is titled by the date and app words that narrowed it', () => {
    expect(meaningTitle(results([]))).toBe('By meaning');
    expect(meaningTitle(results([], ['yesterday', 'from Slack']))).toBe('By meaning · yesterday · from Slack');
  });

  it('sits right under the clips and never repeats one', () => {
    const word = { clip: makeClip({ id: 'a', previewText: 'car insurance' }), spans: [], labelSpans: [] };
    const meant = { clip: makeClip({ id: 'b', previewText: 'automobile cover' }), spans: [], labelSpans: [] };
    const sections = buildSections({
      clips: { pinned: [], unpinned: [word] },
      notes: [],
      apps: [],
      query: 'car insurance',
      meaning: [meant, word],
      meaningTitle: 'By meaning',
    });
    expect(sections.map((s) => s.id)).toEqual(['clips', 'meaning']);
    expect(sections[1]!.rows.map((r) => r.id)).toEqual(['b']);
    // And nothing at all with nothing typed.
    expect(
      buildSections({ clips: { pinned: [], unpinned: [word] }, notes: [], apps: [], query: '', meaning: [meant] }).some(
        (s) => s.id === 'meaning',
      ),
    ).toBe(false);
  });

  it('shows in All when Rust finds what the words missed', async () => {
    fake.clips = [FROM_WEB, PLAIN].map((c) => ({ ...c }));
    const meant = makeClip({ id: 'x9', previewText: 'automobile cover renewal' });
    fake.meaning = results([meant]);
    const user = userEvent.setup();
    render(<ClipboardSurface />);
    await waitFor(() => expect(callsTo('list_clips').length).toBeGreaterThan(0));
    await user.type(screen.getByLabelText('Search everything'), 'car insurance');
    // The whole query's search is waited for before the row: the fake finds this clip by meaning
    // whatever is asked, so 'c' alone draws it, and on a loaded runner the debounce can fire
    // between keystrokes (the shape that failed notes.test.tsx and vault.test.tsx in the 0.5.1
    // release gate's record step, 2026-12-10).
    await waitFor(() => expect(callsTo('semantic_search').at(-1)?.args).toEqual({ query: 'car insurance', limit: 8 }));
    await waitFor(() => expect(screen.getByText('automobile cover renewal')).toBeTruthy());
    expect(Array.from(document.querySelectorAll('.dibs-hub-groupheader')).map((el) => el.textContent)).toContain('By meaning');
  });

  it('adds the vault notes the words missed, as vault rows, never one the vault group holds', () => {
    const word = note('Projects/Lighthouse.md', 'repaint in may');
    const meant = note('Projects/Boats.md', 'the hull needs paint');
    const many = Array.from({ length: 6 }, (_, i) => note(`M${i}.md`));
    expect(meaningVaultRows({ matches: [], filters: [], vault: [word, ...many] }, new Set([word.path])).map((h) => h.path)).toEqual(
      many.slice(0, MEANING_VAULT_CAP).map((h) => h.path),
    );
    expect(meaningVaultRows({ matches: [], filters: [] }, new Set())).toEqual([]);
    const sections = buildSections({
      clips: { pinned: [], unpinned: [] },
      notes: [],
      apps: [],
      vault: [word],
      query: 'painting',
      meaningVault: [meant, word],
      meaningTitle: 'By meaning',
    });
    expect(sections.map((s) => s.id)).toEqual(['vault', 'meaning']);
    expect(sections[1]!.rows.map((r) => [r.type, r.id])).toEqual([['vault', 'Projects/Boats.md']]);
  });

  it('opens a vault note found by meaning in Obsidian, as a vault row does', async () => {
    fake.clips = [PLAIN].map((c) => ({ ...c }));
    fake.vault.status = fakeVaultStatus();
    fake.meaning = { matches: [], filters: [], vault: [note('Projects/Boats.md', 'the hull needs paint')] };
    const user = userEvent.setup();
    render(<ClipboardSurface />);
    await waitFor(() => expect(callsTo('list_clips').length).toBeGreaterThan(0));
    await user.type(screen.getByLabelText('Search everything'), 'painting the boat');
    const row = await screen.findByText('Boats');
    expect(Array.from(document.querySelectorAll('.dibs-hub-groupheader')).map((el) => el.textContent)).toContain('By meaning');

    await user.click(row);

    await waitFor(() => expect(fake.vault.opened).toEqual(['Projects/Boats.md']));
  });

  it('is not asked for with recall.semantic off', async () => {
    fake.settings = { ...defaultFakeSettings(), 'recall.semantic': false };
    fake.clips = [PLAIN].map((c) => ({ ...c }));
    const user = userEvent.setup();
    render(<ClipboardSurface />);
    await waitFor(() => expect(callsTo('list_clips').length).toBeGreaterThan(0));
    await user.type(screen.getByLabelText('Search everything'), 'anything');
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 300));
    });
    expect(callsTo('semantic_search')).toEqual([]);
  });
});

describe('⌘O, open where I copied this', () => {
  it('asks Rust to open the selected clip\'s page', async () => {
    // `Cmd`, not the shipped `CmdOrCtrl`, for the reason `defaultFakeSettings` binds the preview
    // to `Cmd+Y`: `CmdOrCtrl` is Control off a Mac, and this runs under jsdom on Linux too.
    fake.settings = { ...defaultFakeSettings(), 'hotkey.openSource': 'Cmd+O' };
    fake.clips = [FROM_WEB].map((c) => ({ ...c }));
    const user = userEvent.setup();
    render(<ClipboardSurface />);
    await waitFor(() => expect(screen.getAllByText('jackdaws are corvids').length).toBeGreaterThan(0));
    await user.keyboard('{Meta>}o{/Meta}');
    await waitFor(() => expect(callsTo('open_clip_source').map((c) => c.args)).toEqual([{ clipId: 'w1' }]));
  });

  it('shows the host on the row', async () => {
    fake.clips = [FROM_WEB].map((c) => ({ ...c }));
    render(<ClipboardSurface />);
    await waitFor(() => expect(screen.getAllByTestId('source-host')[0]!.textContent).toContain('en.wikipedia.org'));
  });
});

describe('the fallbacks', () => {
  it('are the schema\'s defaults', () => {
    for (const key of ['recall.semantic', 'hotkey.openSource'] as const) {
      const shipped = schema.find((def) => def.key === key);
      expect(shipped, `${key} is missing from the generated schema fixture`).toBeDefined();
      expect(CLIPBOARD_SETTING_FALLBACKS[key]).toBe(shipped?.default);
    }
  });
});

/**
 * The "by meaning" group hears what happens to its clips.
 *
 * Its rows came only from a `semantic_search` reply, and nothing told it when one of them was
 * deleted, hidden, renamed or cleared: the panel's other clip sources all hear `clip:*` events,
 * and this one was added later and did not. So a clip hidden while it was shown there kept its
 * text on screen until the query changed — `meaningRows`' secret filter read the stale snapshot.
 */
describe('the by-meaning group follows its clips', () => {
  const A = makeClip({ id: 'a', previewText: 'automobile cover' });
  const B = makeClip({ id: 'b', previewText: 'vehicle policy' });

  it('a deleted clip leaves the by-meaning group', () => {
    const next = patchMeaning(results([A, B]), { type: 'removed', id: 'a' });
    expect(next?.matches.map((m) => m.clip.id)).toEqual(['b']);
  });

  it('a renamed or pinned clip is drawn as it is now', () => {
    const renamed = { ...A, pinned: true, pinAlias: 'insurance' };
    const next = patchMeaning(results([A, B]), { type: 'updated', clip: renamed });
    expect(next?.matches[0]?.clip).toBe(renamed);
    // The match keeps its place, score and reasons: the clip changed, not why it was found.
    expect(next?.matches[0]?.why).toEqual(['meaning']);
    expect(next?.matches.map((m) => m.clip.id)).toEqual(['a', 'b']);
  });

  it('a clip hidden while it is shown leaves the group', () => {
    // A privacy rule (AGENTS.md §1.4): a hidden clip's text never stays on screen. Removed from the
    // results rather than left for `meaningRows` to filter, so nothing that reads them later — the
    // surface's `clipById`, the image viewer — can find it either.
    const hidden = { ...A, meta: { ...A.meta, secret: true } };
    const next = patchMeaning(results([A, B]), { type: 'updated', clip: hidden });
    expect(next?.matches.map((m) => m.clip.id)).toEqual(['b']);
  });

  it('clearing the history drops the group\'s clips and keeps its vault notes', () => {
    // Review M3. A note is not history, so a Clear leaves it. Which clips survived — the pinned
    // ones, after a Clear that keeps them — the event does not say, and "Erase everything now"
    // takes those too, so none stays here: the hook asks Rust again (`useMeaning`).
    const vault = [note('Projects/Cover.md', 'the policy renews in March')];
    const next = patchMeaning({ ...results([{ ...A, pinned: true }, B]), vault }, { type: 'cleared' });
    expect(next?.matches).toEqual([]);
    expect(next?.vault).toBe(vault);
    expect(patchMeaning(null, { type: 'cleared' })).toBeNull();
  });

  it('an event about another clip changes nothing', () => {
    // The same object, so React bails out and the group does not re-render for every copy.
    const before = results([A, B]);
    expect(patchMeaning(before, { type: 'removed', id: 'zz' })).toBe(before);
    expect(patchMeaning(before, { type: 'updated', clip: makeClip({ id: 'zz' }) })).toBe(before);
    expect(patchMeaning(null, { type: 'removed', id: 'a' })).toBeNull();
  });

  it('an unhidden clip waits for the next search', () => {
    // Review focus 3: Rust decides what a query means; the panel does not. A clip un-hidden while a
    // query is up is not in the results, and an update about it does not add it.
    const before = results([B]);
    expect(patchMeaning(before, { type: 'updated', clip: A })).toBe(before);
  });

  it('a clip hidden while it is shown under By meaning leaves the window', async () => {
    // The surface, end to end: the row's text goes the moment Rust announces the hide.
    fake.clips = [PLAIN].map((c) => ({ ...c }));
    const meant = makeClip({ id: 'x9', previewText: 'automobile cover renewal' });
    fake.meaning = results([meant]);
    const user = userEvent.setup();
    render(<ClipboardSurface />);
    await waitFor(() => expect(callsTo('list_clips').length).toBeGreaterThan(0));
    await user.type(screen.getByLabelText('Search everything'), 'car insurance');
    await waitFor(() => expect(screen.getByText('automobile cover renewal')).toBeTruthy());

    act(() => emitMock('clip:updated', { ...meant, meta: { secret: true } }));

    expect(screen.queryByText('automobile cover renewal')).toBeNull();
    expect(callsTo('semantic_search')).toHaveLength(1);
  });
});
