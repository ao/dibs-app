import { describe, expect, it } from 'vitest';
import catalog from '../../fixtures/actions.json';
import {
  describeShape,
  formatInfo,
  lastStructureFormat,
  rememberStructureFormat,
  stepFormat,
  STRUCTURE_FORMATS,
  structureView,
} from './structure';

describe('the views the paste verbs name', () => {
  it('opens on the named format, on the caller’s choice for plain "structure", and is not ours otherwise', () => {
    expect(structureView('structure:csv')).toBe('csv');
    expect(structureView('structure:jsonStrings')).toBe('jsonStrings');
    expect(structureView('structure')).toBeNull();
    // A format a newer backend names that this build cannot draw still opens the preview.
    expect(structureView('structure:xml')).toBeNull();
    expect(structureView('image')).toBeUndefined();
    expect(structureView('ask')).toBeUndefined();
    expect(structureView('structures')).toBeUndefined();
  });
});

describe('the formats', () => {
  it('are Rust’s six wire names, in Rust’s order', () => {
    // `actions::structure::Format::ALL` and `as_str` — the preview sends these back.
    expect(STRUCTURE_FORMATS.map((f) => f.format)).toEqual(['markdown', 'csv', 'tsv', 'json', 'jsonStrings', 'aligned']);
  });

  it('each copy verb is one the shipped registry has', () => {
    const ids = new Set(catalog.map((action) => action.id));
    for (const f of STRUCTURE_FORMATS) expect(ids.has(f.copyVerb), f.copyVerb).toBe(true);
  });

  it('← and → step through them and wrap at both ends', () => {
    expect(stepFormat('markdown', 1)).toBe('csv');
    expect(stepFormat('markdown', -1)).toBe('aligned');
    expect(stepFormat('aligned', 1)).toBe('markdown');
    expect(stepFormat('csv', 7)).toBe('tsv');
  });

  it('falls back to the first for a format it does not know', () => {
    expect(formatInfo('markdown').label).toBe('Markdown');
    expect(formatInfo('nope' as never).format).toBe('markdown');
  });

  it('remembers the last one pasted for the plain view', () => {
    const before = lastStructureFormat();
    rememberStructureFormat('tsv');
    expect(lastStructureFormat()).toBe('tsv');
    rememberStructureFormat(before);
  });
});

describe('the shape line', () => {
  it('counts rows and columns and names the source', () => {
    expect(describeShape(12, 3, 'csv')).toBe('12 rows × 3 columns, from CSV');
    expect(describeShape(1, 2, 'aligned')).toBe('1 row × 2 columns, from aligned columns');
    expect(describeShape(2, 2, 'html')).toBe('2 rows × 2 columns, from the copied web table');
    expect(describeShape(2, 2, 'future-reader')).toBe('2 rows × 2 columns');
  });
});
