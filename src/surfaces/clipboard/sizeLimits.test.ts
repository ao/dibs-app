/**
 * What the size limits did to a copy, in words (`src-tauri/src/capture/limits.rs`).
 *
 * Two observables, and both exist because the alternative was silence: a clipboard type
 * that was shed from a stored clip, and a whole copy that was refused. TKT-057 is the
 * reason the second one carries a number — a refusal whose only remedy is "set the budget
 * to 0" is the protection being turned off, not the user being helped.
 */
import { describe, expect, it } from 'vitest';
import type { CaptureRefusal } from '@dibs/api';
import schemaFixture from '../../fixtures/settings-schema.json';
import { makeClip } from './testing';
import { droppedFlavors, droppedNote, LIMIT_SETTINGS, refusalText, typeName } from './sizeLimits';

const REFUSAL: CaptureRefusal = {
  id: 1,
  at: '2026-10-13T12:02:00.000Z',
  appName: 'Photos',
  bytes: 3_100_000_000,
  flavorLimit: null,
  totalLimit: 2_147_483_648,
  pinnedBytes: 0,
  totalNeeded: 3_100_000_000,
};

describe('the dropped types on a stored clip', () => {
  it('reads them from meta, and nothing at all from an ordinary clip', () => {
    const dropped = [{ uti: 'public.tiff', bytes: 300_000_000, limit: 'flavorBytes' as const }];

    expect(droppedFlavors(makeClip({ meta: { droppedFlavors: dropped } }))).toEqual(dropped);
    expect(droppedFlavors(makeClip({ meta: {} }))).toEqual([]);
  });

  it('ignores a malformed entry rather than drawing a sentence about nothing', () => {
    // `meta` is `Record<string, unknown>` on the wire. A row whose meta is not what this
    // version wrote must not crash the pane or invent a type it did not lose.
    const clip = makeClip({
      meta: { droppedFlavors: [{ uti: 'public.tiff' }, 'TIFF', { uti: 'public.png', bytes: 5, limit: 'flavorBytes' }] },
    });

    expect(droppedFlavors(clip)).toEqual([{ uti: 'public.png', bytes: 5, limit: 'flavorBytes' }]);
  });

  it('names each type the way a person would, and falls back to the UTI it cannot name', () => {
    expect(typeName('public.tiff')).toBe('TIFF');
    expect(typeName('public.html')).toBe('HTML');
    expect(typeName('com.acme.private')).toBe('com.acme.private');
  });

  it('says what was not kept, how large it was, which setting took it, and what still pastes', () => {
    const note = droppedNote([{ uti: 'public.tiff', bytes: 300_000_000, limit: 'flavorBytes' }]);

    expect(note).toContain('TIFF');
    expect(note).toContain('300 MB');
    expect(note).toContain(LIMIT_SETTINGS.flavorBytes.label);
    expect(note).toMatch(/pastes/);
  });

  it('gives each limit its own reason when both took something', () => {
    const note = droppedNote([
      { uti: 'public.tiff', bytes: 300_000_000, limit: 'flavorBytes' },
      { uti: 'public.rtf', bytes: 90_000_000, limit: 'totalBytes' },
    ]);

    expect(note).toContain(LIMIT_SETTINGS.flavorBytes.label);
    expect(note).toContain(LIMIT_SETTINGS.totalBytes.label);
    expect(note).toContain('RTF');
  });

  it('has nothing to say about a clip that lost nothing', () => {
    expect(droppedNote([])).toBeNull();
  });
});

describe('a refused copy', () => {
  it('names the copy by its size, its app and its time, so it stays true after later copies', () => {
    const { title } = refusalText(REFUSAL);

    expect(title).toContain('3.1 GB');
    expect(title).toContain('Photos');
    expect(title).toMatch(/not recorded/);
  });

  it('carries the exact number to type, never "0"', () => {
    // The Settings field takes bytes (DIBS-079 open question 4), so the remedy carries the
    // digits the user has to type — a rounded "3.1 GB" typed back in could still be too small.
    const { remedy } = refusalText(REFUSAL);

    expect(remedy).toContain(LIMIT_SETTINGS.totalBytes.label);
    expect(remedy).toContain('3100000000');
    expect(remedy).not.toMatch(/\b0\b/);
  });

  it('says why a budget larger than the copy still could not take it', () => {
    const { reasons } = refusalText({
      ...REFUSAL,
      bytes: 100,
      totalLimit: 150,
      pinnedBytes: 100,
      totalNeeded: 200,
    });

    expect(reasons.join(' ')).toMatch(/pinned/i);
    expect(reasons.join(' ')).toContain('100 B');
  });

  it('does not call a copy larger than the budget when it is only too large to fit beside the history', () => {
    // The byte budget counts the pages the history occupies (s-forever), and a copy stored is a
    // row and index entries as well as its bytes — so with nothing pinned a copy a little
    // smaller than the budget can still be refused (`capture/limits.rs`, `CopyLimits::overhead`).
    // "It is larger than Maximum total size" would then be false, beside a number that says so.
    const { reasons } = refusalText({
      ...REFUSAL,
      bytes: 2_147_000_000,
      totalLimit: 2_147_483_648,
      pinnedBytes: 0,
      totalNeeded: 2_147_600_000,
    });

    expect(reasons.join(' ')).not.toMatch(/larger than/);
    expect(reasons.join(' ')).toMatch(/cannot fit/);
    expect(reasons.join(' ')).toContain(LIMIT_SETTINGS.totalBytes.label);
  });

  it('names the per-type limit when that is what stood in the way', () => {
    const text = refusalText({
      ...REFUSAL,
      bytes: 400_000_000,
      flavorLimit: 268_435_456,
      totalLimit: null,
      totalNeeded: null,
    });

    expect(text.reasons.join(' ')).toContain(LIMIT_SETTINGS.flavorBytes.label);
    expect(text.remedy).toContain('400000000');
    expect(text.remedy).not.toContain(LIMIT_SETTINGS.totalBytes.label);
  });

  it('names both limits when both stood in the way, so one fix does not meet the other', () => {
    const { remedy } = refusalText({
      ...REFUSAL,
      bytes: 400_000_000,
      flavorLimit: 268_435_456,
      totalLimit: 300_000_000,
      totalNeeded: 400_000_000,
    });

    expect(remedy).toContain(LIMIT_SETTINGS.flavorBytes.label);
    expect(remedy).toContain(LIMIT_SETTINGS.totalBytes.label);
  });

  it('copes with a copy from an app the platform could not name', () => {
    expect(refusalText({ ...REFUSAL, appName: null }).title).not.toContain('null');
  });
});

describe('the setting names', () => {
  it('are the labels the Settings pane draws, read from the generated schema', () => {
    // One label, one home: the schema. A banner that told the user to raise a setting by a
    // name the pane no longer uses would be a remedy they cannot find.
    for (const { key, label } of Object.values(LIMIT_SETTINGS)) {
      const def = (schemaFixture as { key: string; label: string }[]).find((d) => d.key === key);
      expect(def, key).toBeDefined();
      expect(label).toBe(def!.label);
    }
  });
});
