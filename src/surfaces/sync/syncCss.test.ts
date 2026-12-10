/**
 * What the folder check says (`SyncFolderPicker`'s "What happens there") is drawn as the rest of
 * Settings › Sync is: the hint's size and colour. It was body text, larger and darker than every
 * sentence around it, because its colour was a token that does not exist (`--dibs-text-secondary`)
 * and its size was never set.
 *
 * Read as source, as `clipboard/appIcons.test.tsx` reads its sheets: vitest draws no CSS.
 */
import { describe, expect, it } from 'vitest';

declare const process: { cwd(): string };
const NODE_FS: string = 'node:fs';
const { readFileSync } = (await import(NODE_FS)) as { readFileSync(path: string, encoding: string): string };

function sheet(relative: string, control: string): string {
  const source = readFileSync(`${process.cwd()}/${relative}`, 'utf8').replace(/\/\*[\s\S]*?\*\//g, '');
  // A positive control on the read: an empty string would make every assertion below vacuous.
  if (!source.includes(control)) throw new Error(`${relative} did not read: no ${control}`);
  return source;
}

/** The declarations of every rule whose selector list includes exactly `selector`, merged in order. */
function declarations(css: string, selector: string): Record<string, string> {
  const out: Record<string, string> = {};
  for (const m of css.matchAll(/([^{}]+)\{([^{}]*)\}/g)) {
    const selectors = m[1]!.split(',').map((s) => s.trim());
    if (!selectors.includes(selector)) continue;
    for (const decl of m[2]!.split(';')) {
      const at = decl.indexOf(':');
      if (at > 0) out[decl.slice(0, at).trim()] = decl.slice(at + 1).trim();
    }
  }
  return out;
}

describe('the folder check, in Settings › Sync', () => {
  const sync = sheet('src/surfaces/sync/sync.css', '.dibs-sync-check');
  const settings = sheet('src/surfaces/settings/settings.css', '.dibs-set-hint');
  const tokens = sheet('src/ui/tokens.css', '--dibs-fg-muted');

  it('is drawn at the hint’s size and in its colour', () => {
    const hint = declarations(settings, '.dibs-set-hint');
    const check = declarations(sync, '.dibs-sync-check');
    expect(hint['font-size']).toBe('var(--dibs-text-sm)');
    expect(check['font-size']).toBe(hint['font-size']);
    expect(check['color']).toBe(hint['color']);
    expect(check['max-width']).toBe(hint['max-width']);
  });

  it('names no colour or size token that does not exist', () => {
    const defined = new Set([...tokens.matchAll(/(--dibs-[a-z0-9-]+)\s*:/g)].map((m) => m[1]!));
    const named = [...sync.matchAll(/var\((--dibs-[a-z0-9-]+)\s*(,[^)]*)?\)/g)];
    expect(named.length).toBeGreaterThan(5);
    // A token with a literal fallback (`--dibs-success, #34c759`) is drawn as that fallback; one with
    // `inherit` is drawn as whatever is around it, which is how the check came out in body text.
    const missing = named.filter(([, name, fallback]) => !defined.has(name!) && (fallback === undefined || /inherit|initial|unset/.test(fallback)));
    expect(missing.map((m) => m[0])).toEqual([]);
  });
});
