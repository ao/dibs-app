/**
 * What the text after the `!` chip asks for — pure, so each reading is a test.
 *
 * | After the chip | Means                                                              |
 * |----------------|--------------------------------------------------------------------|
 * | (nothing)      | The commands run before: pinned first, then recent                 |
 * | `cd path`      | Move the folder chip — no process starts                           |
 * | `| cmd`        | `cmd` with a clip as stdin: the one under the cursor, or the newest |
 * | anything else  | A command to run on ↵                                              |
 *
 * `!!` never reaches here: the second `!` is read as a keystroke, and puts the last command in
 * the field to edit (`useShell`).
 */

export type ShellInput =
  | { readonly kind: 'browse' }
  | { readonly kind: 'cd'; readonly path: string }
  | { readonly kind: 'pipe'; readonly command: string }
  | {
      readonly kind: 'command';
      readonly command: string;
      /** The first word, for alias lookup: `gs` in `gs -s`. */
      readonly head: string;
      /** What follows the first word: `-s`. */
      readonly rest: string;
    };

/** Shell syntax that makes `cd …` a command of its own rather than a move of the chip. */
const COMPOUND = /[;&|<>`$()]/;

export function parseShellInput(text: string): ShellInput {
  const trimmed = text.trim();
  if (trimmed === '') return { kind: 'browse' };
  if (trimmed.startsWith('|')) return { kind: 'pipe', command: trimmed.slice(1).trim() };
  const cd = /^cd(?:\s+([\s\S]*))?$/.exec(trimmed);
  if (cd && !COMPOUND.test(cd[1] ?? '') && !trimmed.includes('\n')) {
    return { kind: 'cd', path: (cd[1] ?? '').trim() };
  }
  const space = trimmed.search(/\s/);
  const head = space < 0 ? trimmed : trimmed.slice(0, space);
  const rest = space < 0 ? '' : trimmed.slice(space).trim();
  // The command keeps its own text — inner newlines included — less the blanks around it.
  return { kind: 'command', command: text.trim(), head, rest };
}

/** The placeholders a saved command may carry. */
export const PLACEHOLDERS = ['{clipboard}', '{selection}', '{query}'] as const;

export function hasPlaceholder(command: string): boolean {
  return PLACEHOLDERS.some((p) => command.includes(p));
}

/**
 * The command an alias stands for, with what was typed after the alias: into `{query}` when the
 * saved command has one (Rust fills and quotes it — `shell_expand`), else appended as arguments,
 * so `gs -s` with `gs` = `git status` runs `git status -s`.
 */
export function aliasCommand(saved: string, rest: string): { command: string; query: string } {
  if (saved.includes('{query}')) return { command: saved, query: rest };
  return { command: rest === '' ? saved : `${saved} ${rest}`, query: '' };
}
