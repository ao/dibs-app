/**
 * ⌘↵ in the `!` scope — what is asked, and what comes back — pure.
 *
 * Two questions, and both only on ⌘↵ (safety rule 8: output reaches Ask on that key and no other):
 *
 * - **While typing English** — "find files bigger than 1 GB" — Ask is asked for one command. The
 *   answer fills the field, editable, with its risk badge, and **never runs**: it came from AI, so
 *   ↵ arms and a second ↵ runs (`ShellProvenance::Ai`, rule 2).
 * - **On a finished run** — Ask is asked to *fix* it (a non-zero exit) or *explain* it (zero). What
 *   goes with the question is Rust's `shell_ask_context`: the command, the folder, the exit status
 *   and the last 4 KB of output, secrets taken out. A command in the answer becomes a "Use" row.
 *
 * In other scopes ⌘↵ is the field's own Ask (`fieldIntent.ts`, from the `next-field` stream); here
 * it means these two, because what is typed after `!` is a command, not a question about clips.
 */

export type ShellAskKind = 'command' | 'fix' | 'explain';

export interface ShellAskRequest {
  readonly kind: ShellAskKind;
  /** What is sent as the user's turn. */
  readonly prompt: string;
  /** What the card says was asked. */
  readonly title: string;
  /** Rides along as context (fix and explain). */
  readonly context: string | null;
}

/** Ask for one command that does what `english` says, in `cwd`. */
export function commandRequest(english: string, cwd: string): ShellAskRequest {
  return {
    kind: 'command',
    title: `A command to: ${english}`,
    context: null,
    prompt:
      `Write one macOS shell command (zsh) that does this: ${english}\n` +
      `It will run in ${cwd}, with no terminal and no input, so nothing interactive.\n` +
      'Reply with the command alone in a ```sh code block, then one short line saying what it does. ' +
      'Prefer what macOS ships with; say so if it needs something installed.',
  };
}

/** Ask why a run failed and how to fix it, or what its output means. */
export function runRequest(failed: boolean, context: string): ShellAskRequest {
  return failed
    ? {
        kind: 'fix',
        title: 'Why did this fail?',
        context,
        prompt:
          'This command failed. Say briefly why, and how to fix it. If a corrected command would fix it, ' +
          'give that command alone in a ```sh code block.',
      }
    : {
        kind: 'explain',
        title: 'What does this output mean?',
        context,
        prompt: 'Explain briefly what this command did and what its output means.',
      };
}

/**
 * The command in an answer: the first fenced block (```sh, ```bash, ```zsh, ```shell, ```console or
 * bare ```), its `$ ` prompts taken off; else a line that is wholly inline code. `null` when the
 * answer holds none — a "Use" row is only offered for a command that is plainly there.
 */
export function extractCommand(answer: string): string | null {
  const fence = /```(?:sh|bash|zsh|shell|console|terminal)?[ \t]*\n([\s\S]*?)```/i.exec(answer);
  if (fence) {
    const body = (fence[1] ?? '')
      .split('\n')
      .map((line) => line.replace(/^\s*[$%]\s+/, ''))
      .join('\n')
      .trim();
    return body === '' ? null : body;
  }
  for (const line of answer.split('\n')) {
    const inline = /^\s*`([^`]+)`\s*$/.exec(line);
    if (inline?.[1]) return inline[1].trim();
  }
  return null;
}
