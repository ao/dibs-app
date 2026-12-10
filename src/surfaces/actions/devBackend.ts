/**
 * Browser-only runs for the ⌘K verbs a browser tab can genuinely perform — and nothing else.
 *
 * **This file never ships.** `actionsIpc.ts` only imports it when
 * `import.meta.env.DEV && !TEST && !isTauri`, and `import.meta.env.DEV` is
 * statically replaced, so `vite build` eliminates the whole module.
 *
 * ## What it used to be, and why that went
 *
 * It began as a stand-in for the whole action registry and the stack commands, from
 * before the shared mock (`src/ipc/mock.ts`) answered them. Its roster was
 * hand-written from spec §9, and it outlived the registry it was standing in for: the
 * website's screenshot of the ⌘K panel showed *Save to file…*, *Append to Obsidian*
 * and *Paste without formatting*, which the app parks in `builtin::DEFERRED` and has
 * never offered, and *Explain this*, which it has never had — over a list that left out
 * *Open link*, *SHA-512* and *Reverse line order*, which it does have. The titles had
 * drifted too ("Base64-encode" where Rust says "Base64 encode"), and its subtitles were
 * words no build of the app has drawn.
 *
 * So the list is no longer here at all. `list_actions` goes to the mock, which
 * serves `src/fixtures/actions.json` — generated from the shipped registry by
 * `cargo test export_action_catalog_fixture` — and `devBackend.test.ts` fails if this
 * file can run a verb that fixture does not have. The stack, `get_clip` and the
 * frecency table went with it: the mock answers the first two, and the third does
 * not exist in the app (`ipc::commands` says why), so a demo with "believable"
 * frecency was ranking the panel in an order the app cannot produce.
 *
 * ## What is left
 *
 * `run_action`, for the verbs in [`IN_A_BROWSER`]. Each is a port of its Rust row in
 * `src-tauri/src/actions/builtin.rs`, *including* the answer it gives: every built-in
 * there returns `NewClip` and never `ReplaceClip` (that file's module docs say why),
 * so these do too, and the new clip is recorded through the mock so it really is at
 * the top of the history the way the pasteboard write puts it there in the app.
 *
 * Every other verb **fails**, with a message that says it runs in Rust. Not a toast
 * that reads like a result and not an invented one: the panel's error path is what a
 * verb that did not run should reach, and it is also the path that does not count the
 * run towards the verb's ranking.
 *
 * The refusals — an unknown id, Ask AI off, a missing noun, a clip of the wrong kind —
 * are the mock's, asked first, so there is one copy of them in the harness rather than
 * two that can disagree. What the mock cannot know is the part of Rust's `applies_to`
 * that is narrower than `appliesToKinds` (which serialises `preferred_kinds`, not the
 * predicate), so each row below carries that half itself.
 */
import { invoke } from '../../ipc/client';
import { readablePicture } from '../../ipc/mockImageText';
import { uncertainInMock } from '../../ipc/mockPrivacy';
import catalogFixture from '../../fixtures/actions.json';
import type { ActionResult, Clip } from './types';

/** A real IPC round trip is not free; an instant one hides ordering bugs. */
const DEV_DELAY_MS = 8;

/** One verb the browser can run, as its Rust row runs it. */
interface BrowserRun {
  /**
   * The rest of Rust's `applies_to`, after the mock has applied `appliesToKinds`.
   *
   * Not decoration. The panel narrows on `appliesToKinds` alone, so it offers *Sort
   * lines* on a single-line clip and *Base64 encode* on a picture in the app as well —
   * and Rust then refuses the run. A harness that ran them anyway would show a verb
   * working that the app refuses.
   */
  readonly applies: (clip: Clip) => boolean;
  /** The clip's text in, the verb's answer out. Throws with the verb's own message. */
  readonly run: (text: string) => ActionResult | Promise<ActionResult>;
}

// ── Rust's predicates (`builtin.rs`) ─────────────────────────────────────────

/** `store::clips::is_secret`: a secret has no verbs at all, so its value never reaches a new clip. */
function isSecret(clip: Clip): boolean {
  return (clip.meta as Record<string, unknown> | null)?.secret === true;
}

/** `any_text` — `carries_text`: everything but an image or a file. */
function anyText(clip: Clip): boolean {
  return clip.kind !== 'image' && clip.kind !== 'file';
}

/** `image_only`. */
function imageOnly(clip: Clip): boolean {
  return clip.kind === 'image';
}

/** `json_only`. */
function jsonOnly(clip: Clip): boolean {
  return clip.kind === 'json';
}

/**
 * `multiline_text`: text whose `meta.lineCount` is not 1. A clip with no count is
 * included, as in Rust — and none of the fixture clips carry one.
 */
function multilineText(clip: Clip): boolean {
  return anyText(clip) && (clip.meta as Record<string, unknown> | null)?.lineCount !== 1;
}

/** `actions::obsidian`'s `applies_to`: text, and not a clip Ask never reads (`uncertainInMock`). */
function forTheVault(clip: Clip): boolean {
  return anyText(clip) && !uncertainInMock(clip);
}

/**
 * The table verbs' predicate, narrowed to what a browser can be sure of: not hidden, and two
 * or more lines that all hold a tab — a spreadsheet range. Rust's readers
 * (`actions::structure::detect`) find far more (CSV, Markdown, terminal columns, HTML), and
 * narrower is the right way for this to be wrong: a harness that offered a verb the app
 * refuses is the drift this file exists to prevent.
 */
function tabular(clip: Clip): boolean {
  if (!anyText(clip) || isSecret(clip)) return false;
  const lines = clip.previewText.split('\n').filter((line) => line.trim() !== '');
  return lines.length >= 2 && lines.every((line) => line.includes('\t'));
}

// ── Rust's transforms (`text.rs`, `codec.rs`, `json_fmt.rs`) ─────────────────

function newClip(text: string): ActionResult {
  return { type: 'newClip', text };
}

/** `codec::encode_base64`: the standard alphabet, padded, not line-wrapped, over UTF-8. */
function base64Encode(text: string): string {
  let binary = '';
  for (const byte of new TextEncoder().encode(text)) binary += String.fromCharCode(byte);
  return btoa(binary);
}

/**
 * `codec::encode_percent`: everything outside RFC 3986's unreserved set, as uppercase
 * escapes of the UTF-8 bytes. Not `encodeURIComponent`, which leaves `!'()*` alone.
 */
function percentEncode(text: string): string {
  let out = '';
  for (const byte of new TextEncoder().encode(text)) {
    const ch = String.fromCharCode(byte);
    out += /[A-Za-z0-9\-._~]/.test(ch) ? ch : `%${byte.toString(16).toUpperCase().padStart(2, '0')}`;
  }
  return out;
}

/**
 * `text::title_case`: whitespace-delimited words, first letter up and the rest down, so
 * `well-known` stays `Well-known` and every space and newline keeps its place.
 */
function titleCase(text: string): string {
  let out = '';
  let atWordStart = true;
  for (const ch of text) {
    if (/\s/u.test(ch)) {
      out += ch;
      atWordStart = true;
    } else {
      out += atWordStart ? ch.toUpperCase() : ch.toLowerCase();
      atWordStart = false;
    }
  }
  return out;
}

/**
 * `text::split_lines` and `join_lines`: the ending (CRLF if any line uses it) and the
 * trailing newline survive, because a transform that dropped either would break every
 * `cat`-style paste. `str::lines` splits on `\n` and drops one `\r` before it.
 */
function relines(text: string, reorder: (lines: string[]) => string[]): string {
  const ending = text.includes('\r\n') ? '\r\n' : '\n';
  const trailing = text.endsWith('\n');
  const parts = text.split('\n');
  // Only a `\r` that a `\n` follows is part of an ending; a bare one at the very end is text.
  const lines = parts.map((line, at) =>
    at < parts.length - 1 && line.endsWith('\r') ? line.slice(0, -1) : line,
  );
  if (trailing) lines.pop();
  const out = reorder(lines).join(ending);
  return trailing && out !== '' ? out + ending : out;
}

/** `text::sort_lines`: case-insensitively, with the case-sensitive order as the tiebreak. */
function sortLines(lines: string[]): string[] {
  const order = (a: string, b: string) => (a < b ? -1 : a > b ? 1 : 0);
  return lines
    .map((line) => [line.toLowerCase(), line] as const)
    .sort((a, b) => order(a[0], b[0]) || order(a[1], b[1]))
    .map(([, line]) => line);
}

/**
 * `json_fmt::pretty` and `minify`: validate with a real parser, then re-indent at the
 * token level, so key order, number spelling and duplicate keys all survive.
 * `JSON.stringify(JSON.parse(…))` would sort integer-like keys first and turn `1.0`
 * into `1`, which is the reason the Rust is not four lines of `serde_json` either.
 */
function reformatJson(input: string, indent: string | null): string {
  try {
    JSON.parse(input);
  } catch (err) {
    // The parser's own words, as Rust surfaces `serde_json`'s; `JSON.parse` does not put
    // the input in its message either.
    throw new Error(`not valid JSON: ${err instanceof Error ? err.message : String(err)}`);
  }

  const isSpace = (ch: string | undefined) => ch === ' ' || ch === '\t' || ch === '\n' || ch === '\r';
  const nextSignificant = (from: number) => {
    let i = from;
    while (i < input.length && isSpace(input[i])) i += 1;
    return input[i];
  };
  let out = '';
  let depth = 0;
  let containerIsEmpty = false;
  const newline = () => {
    if (indent !== null) out += `\n${indent.repeat(depth)}`;
  };

  let i = 0;
  while (i < input.length) {
    const ch = input[i] as string;
    if (isSpace(ch)) {
      i += 1;
    } else if (ch === '"') {
      let end = i + 1;
      while (end < input.length && input[end] !== '"') end += input[end] === '\\' ? 2 : 1;
      out += input.slice(i, end + 1);
      i = end + 1;
      containerIsEmpty = false;
    } else if (ch === '{' || ch === '[') {
      out += ch;
      depth += 1;
      containerIsEmpty = nextSignificant(i + 1) === (ch === '{' ? '}' : ']');
      if (!containerIsEmpty) newline();
      i += 1;
    } else if (ch === '}' || ch === ']') {
      depth -= 1;
      if (!containerIsEmpty) newline();
      out += ch;
      containerIsEmpty = false;
      i += 1;
    } else if (ch === ',') {
      out += ',';
      newline();
      i += 1;
    } else if (ch === ':') {
      out += indent === null ? ':' : ': ';
      i += 1;
    } else {
      let end = i;
      while (end < input.length && !isSpace(input[end]) && !',:{}[]"'.includes(input[end] as string)) end += 1;
      end = Math.max(end, i + 1);
      out += input.slice(i, end);
      i = end;
      containerIsEmpty = false;
    }
  }
  return out;
}

async function digest(algorithm: 'SHA-256' | 'SHA-512', text: string): Promise<string> {
  const bytes = await crypto.subtle.digest(algorithm, new TextEncoder().encode(text));
  return [...new Uint8Array(bytes)].map((b) => b.toString(16).padStart(2, '0')).join('');
}

/**
 * The verbs a browser tab can run, keyed by registry id.
 *
 * Only ids the shipped registry has — `devBackend.test.ts` holds every key to
 * `src/fixtures/actions.json` — and only ports that give Rust's answer. The decoders,
 * the colour conversions, *Strip tracking parameters* and *Count lines, words and
 * characters* are missing on purpose: each has edge cases (a URL-safe alphabet, a
 * malformed escape, forty host-scoped parameters, a message's exact wording) where a
 * quick port would answer differently from the app, and a demo that shows a result
 * the app would not give is the thing this file was rewritten to stop doing.
 */
export const IN_A_BROWSER: Readonly<Record<string, BrowserRun>> = {
  'json.pretty': { applies: jsonOnly, run: (t) => newClip(reformatJson(t, '  ')) },
  'json.minify': { applies: jsonOnly, run: (t) => newClip(reformatJson(t, null)) },
  'base64.encode': { applies: anyText, run: (t) => newClip(base64Encode(t)) },
  'url.encode': { applies: anyText, run: (t) => newClip(percentEncode(t)) },
  'hash.sha256': { applies: anyText, run: async (t) => newClip(await digest('SHA-256', t)) },
  'hash.sha512': { applies: anyText, run: async (t) => newClip(await digest('SHA-512', t)) },
  'case.upper': { applies: anyText, run: (t) => newClip(t.toUpperCase()) },
  'case.lower': { applies: anyText, run: (t) => newClip(t.toLowerCase()) },
  'case.title': { applies: anyText, run: (t) => newClip(titleCase(t)) },
  'text.trim': { applies: anyText, run: (t) => newClip(t.trim()) },
  'lines.sort': { applies: multilineText, run: (t) => newClip(relines(t, sortLines)) },
  'lines.reverse': { applies: multilineText, run: (t) => newClip(relines(t, (l) => [...l].reverse())) },
  'lines.dedupe': {
    applies: multilineText,
    run: (t) => newClip(relines(t, (l) => [...new Set(l)])),
  },
  // The two verbs that open a view rather than rewrite the clip. `Reveal` names the view
  // and the host opens it — the same answer Rust gives, so the browser really can run them.
  'image.fullscreen': { applies: imageOnly, run: () => ({ type: 'reveal', view: 'image' }) },
  'ai.ask': { applies: anyText, run: () => ({ type: 'reveal', view: 'ask' }) },
  // Paste as structure. The paste verbs name the preview — `structure`, or
  // `structure:<format>` to open on one — exactly as `actions::structure::verbs` does, and
  // the preview itself is the mock's `structure_preview`.
  'structure.pasteAs': { applies: tabular, run: () => ({ type: 'reveal', view: 'structure' }) },
  'structure.pasteMarkdown': { applies: tabular, run: () => ({ type: 'reveal', view: 'structure:markdown' }) },
  'structure.pasteCsv': { applies: tabular, run: () => ({ type: 'reveal', view: 'structure:csv' }) },
  'structure.pasteTsv': { applies: tabular, run: () => ({ type: 'reveal', view: 'structure:tsv' }) },
  'structure.pasteJson': { applies: tabular, run: () => ({ type: 'reveal', view: 'structure:json' }) },
  // The vault's verbs name the sheet the host draws (`actions/obsidian.rs`); the writes they
  // lead to are `src/ipc/mockVault.ts`'s.
  // Not on a clip Ask never reads (`actions/obsidian.rs` `applies_to`, the bug hunt's F2-4): Ask reads
  // the vault.
  'obsidian.append': { applies: forTheVault, run: () => ({ type: 'reveal', view: 'vault-append-today' }) },
  'obsidian.appendTo': { applies: forTheVault, run: () => ({ type: 'reveal', view: 'vault-append' }) },
  'obsidian.newNote': { applies: forTheVault, run: () => ({ type: 'reveal', view: 'vault-new-note' }) },
  // "Pipe into command…" (`shell/`): the `!` scope with the clip as stdin — a view, like these two.
  'shell.pipe': { applies: anyText, run: () => ({ type: 'reveal', view: 'shell' }) },
  // "Make a note" / "Make a sticky" (`stickies/from_clip.rs`): a view each; the note is the mock's
  // `note_from_clip`.
  'note.fromClip': { applies: anyText, run: () => ({ type: 'reveal', view: 'notes:from-clip' }) },
  'sticky.fromClip': { applies: anyText, run: () => ({ type: 'reveal', view: 'stickies:from-clip' }) },
  // "Copy text from image" and a note or a sticky of it (`recall/image_text.rs`): a view each; the
  // reading is the mock's `copy_image_text` and `note_from_image`.
  // Offered as Rust offers them: on a picture shown, within the 40 MB bound (`readablePicture`).
  'image.copyText': { applies: readablePicture, run: () => ({ type: 'reveal', view: 'image:copyText' }) },
  'note.fromImage': { applies: readablePicture, run: () => ({ type: 'reveal', view: 'notes:from-image' }) },
  'sticky.fromImage': { applies: readablePicture, run: () => ({ type: 'reveal', view: 'stickies:from-image' }) },
};

/** The registry's title for an id, for a message. The mock has already refused an unknown one. */
function titleOf(id: string): string {
  return catalogFixture.find((action) => action.id === id)?.title ?? id;
}

async function run(args: Record<string, unknown>): Promise<ActionResult> {
  const id = String(args.id ?? '');
  // The mock first, for every refusal Rust makes before a verb runs. Its answer for a
  // verb it accepts is a toast saying the work is Rust's, which is what this file
  // replaces below — so only its rejection is kept.
  const answered = await invoke<ActionResult>('run_action', args);
  // A file verb is the exception: the harness has a file system of its own
  // (`src/ipc/mockFiles.ts`), which answers it as Rust's `fileverbs` would — a view to open,
  // a placeholder to ask about, a refusal — so that answer is the one to show.
  if (args.filePath !== undefined && args.filePath !== null) return answered;

  const browser = IN_A_BROWSER[id];
  if (browser === undefined) {
    throw new Error(
      `${titleOf(id)} runs in Dibs's Rust core, and this browser demo has no process, ` +
        'pasteboard, file system or model to run it with.',
    );
  }

  // `run_action` has already refused a clip verb with no clip, so a clip is here.
  const clip = await invoke<Clip>('get_clip', { id: String(args.clipId) });
  if (isSecret(clip) || !browser.applies(clip)) {
    // `ActionError::NotApplicable`, in its words.
    throw new Error(`action '${id}' does not apply to a ${clip.kind} clip`);
  }

  // `previewText` is the whole of a fixture clip — the harness stores nothing else. In
  // the app it is a truncation and Rust reads the full text instead, which is why a hash
  // of it would be wrong there and is right here.
  const result = await browser.run(clip.previewText);
  if (result.type === 'newClip') {
    // `run_action` writes a new clip to the pasteboard and capture records it, which is
    // how it becomes the top row. `push_clip` is the mock's way to record one.
    await invoke<void>('push_clip', { text: result.text });
  }
  return result;
}

export async function devInvoke<T>(cmd: string, args: Record<string, unknown>): Promise<T> {
  await new Promise((resolve) => setTimeout(resolve, DEV_DELAY_MS));

  switch (cmd) {
    case 'run_action':
      return (await run(args)) as T;

    default:
      throw new Error(`actions dev backend: unhandled command '${cmd}'`);
  }
}
