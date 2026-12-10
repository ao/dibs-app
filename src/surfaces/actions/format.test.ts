import { describe, expect, it } from 'vitest';
import { highlightColorVar, NOUN_PREVIEW_MAX, oneLine, permissionLabel } from './format';

describe('oneLine', () => {
  it('collapses every whitespace run so a row cannot grow a second line', () => {
    expect(oneLine('{\n  "a": 1\n}')).toBe('{ "a": 1 }');
    expect(oneLine('  padded\t\tout  ')).toBe('padded out');
  });

  it('truncates with an ellipsis, so a clipped preview looks clipped', () => {
    const long = 'x'.repeat(NOUN_PREVIEW_MAX + 40);
    const line = oneLine(long);
    expect(line).toHaveLength(NOUN_PREVIEW_MAX);
    expect(line.endsWith('…')).toBe(true);
  });

  it('leaves text that already fits exactly as it was', () => {
    expect(oneLine('short')).toBe('short');
    expect(oneLine('')).toBe('');
  });
});

describe('permissionLabel', () => {
  it('shows the host or path, which is the whole point of showing it', () => {
    // "net" tells the user nothing; "net:api.anthropic.com" tells them exactly
    // what is about to be contacted, before they press ↵ rather than after.
    expect(permissionLabel({ net: 'api.anthropic.com' })).toBe('net:api.anthropic.com');
    expect(permissionLabel({ fs: '~/Obsidian' })).toBe('fs:~/Obsidian');
  });

  it('reads the bare permissions as English', () => {
    expect(permissionLabel('clipboardRead')).toBe('clipboard read');
    expect(permissionLabel('clipboardWrite')).toBe('clipboard write');
    expect(permissionLabel('shell')).toBe('shell');
    expect(permissionLabel('ai')).toBe('ai');
  });

  it('never renders a payload permission as [object Object]', () => {
    // The generated type is a union of strings and single-key objects, because
    // that is how serde represents a Rust enum with payloads. `String(...)` on
    // one produces "[object Object]" on exactly the permissions that matter most.
    for (const permission of [{ net: 'x' }, { fs: 'y' }] as const) {
      expect(permissionLabel(permission)).not.toContain('object');
    }
  });
});

describe('highlightColorVar', () => {
  it('passes a valid hex preference through', () => {
    expect(highlightColorVar('#1E40AF')).toEqual({ '--dibs-actions-hl-color': '#1E40AF' });
    expect(highlightColorVar(' #abc ')).toEqual({ '--dibs-actions-hl-color': '#abc' });
  });

  it('falls back to the theme accent for anything else', () => {
    // Two reasons, both real: an unset preference must stay legible in dark mode
    // as well as light, and an arbitrary string in a CSS custom property is an
    // injection surface.
    expect(highlightColorVar('')).toEqual({ '--dibs-actions-hl-color': 'var(--dibs-accent)' });
    expect(highlightColorVar('red; background: url(evil)')).toEqual({
      '--dibs-actions-hl-color': 'var(--dibs-accent)',
    });
  });
});
