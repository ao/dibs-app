/**
 * The browser harness's snippets (`src-tauri/src/snippets/`, `store::snippets`), in memory.
 *
 * It refuses what Rust refuses — an invalid or taken name, a hidden snippet's body to any surface —
 * and records every paste and copy so a scenario can read what was sent. **Its filling-in is a
 * sketch of Rust's**, enough to draw a preview in a browser tab: the placeholders, `{input}` by
 * label, `{clipboard}` from the newest text clip that is not hidden, and the backslash escape. The
 * grammar's truth is `snippets::template`, its corpora and its fuzz target, never this file.
 */
import type { Clip } from '@dibs/api';
import type { DeletedSnippet } from '@dibs/api/generated/DeletedSnippet';
import type { Snippet } from '@dibs/api/generated/Snippet';
import type { SnippetAnswer } from '@dibs/api/generated/SnippetAnswer';
import type { SnippetCheck } from '@dibs/api/generated/SnippetCheck';
import type { SnippetSummary } from '@dibs/api/generated/SnippetSummary';
import { keptHere, snippetRefusal } from './mockImageText';

interface Stored {
  id: string;
  name: string;
  body: string;
  secret: boolean;
  createdAt: string;
  updatedAt: string;
  usedAt: string | null;
  useCount: number;
  deletedAt: number | null;
}

/** What a scenario reads back: every paste and copy, by snippet and with what Rust filled in. */
export interface SnippetDelivery {
  readonly how: 'paste' | 'copy';
  readonly id: string;
  readonly text: string;
  readonly concealed: boolean;
}

const SEED: readonly Pick<Stored, 'name' | 'body' | 'secret'>[] = [
  { name: 'sig', body: 'Best,\nSam', secret: false },
  { name: 'greet', body: 'Hi {input:Name}, thanks for getting in touch.', secret: false },
  { name: 'today', body: 'Notes for {date}', secret: false },
  { name: 'pw', body: 'correct horse battery staple', secret: true },
];

let snippets: Stored[] = [];
let sequence = 0;
export const snippetDeliveries: SnippetDelivery[] = [];

export function resetMockSnippets(): void {
  sequence = 0;
  snippetDeliveries.length = 0;
  snippets = SEED.map((s) => {
    sequence += 1;
    return { id: `snippet-${sequence}`, ...s, createdAt: '2026-10-29T09:00:00Z', updatedAt: '2026-10-29T09:00:00Z', usedAt: null, useCount: 0, deletedAt: null };
  });
}
resetMockSnippets();

/** The deleted snippets waiting for ⌘Z, bodies and all — `trash::held`'s `snippets`. */
export function heldMockSnippets(): number {
  return snippets.filter((s) => s.deletedAt !== null).length;
}

/** "Erase deleted items now" (`trash::erase_window`): the deleted snippets go for good. */
export function eraseHeldMockSnippets(): number {
  const held = heldMockSnippets();
  snippets = snippets.filter((s) => s.deletedAt === null);
  return held;
}

/** "Erase everything" (owner ruling 3): every snippet, hidden ones too. */
export function forgetMockSnippets(): void {
  snippets = [];
}

const live = () => snippets.filter((s) => s.deletedAt === null);
const fold = (name: string) =>
  [...name.trim()].map((ch) => {
    const code = ch.codePointAt(0) ?? 0;
    return code >= 0xff01 && code <= 0xff5e ? String.fromCodePoint(code - 0xfee0) : ch;
  }).join('').toLowerCase();

function validName(raw: unknown): string {
  const name = String(raw ?? '').trim();
  if (name === '') throw new Error('A snippet needs a name');
  if ([...name].length > 32) throw new Error('A name is at most 32 characters');
  if (/\s/u.test(name)) throw new Error('A name has no spaces — the text after a space fills the snippet’s first input');
  const bad = [...name].find((c) => !/^[\p{L}\p{N}_.-]$/u.test(c));
  if (bad !== undefined) throw new Error(`A name holds letters, digits, '-', '_' and '.' only — not '${bad}'`);
  if (!/^[\p{L}\p{N}]/u.test(name)) throw new Error('A name starts with a letter or a digit');
  return name;
}

function taken(name: string, except: string | null): Stored | undefined {
  return live().find((s) => s.id !== except && fold(s.name) === fold(name));
}

function requireSnippet(id: unknown): Stored {
  const s = live().find((x) => x.id === id);
  if (!s) throw new Error('That snippet is gone');
  return s;
}

const TOKEN = /(\\*)\{(clipboard|date|time|datetime|input)([+-]\d{1,4})?(?::([^{}\r\n]*))?\}/gu;

/** The questions, distinct by label (folded), in the order the body asks them. */
function inputsOf(body: string): { label: string; default: string | null }[] {
  const out: { label: string; default: string | null }[] = [];
  for (const m of body.matchAll(TOKEN)) {
    if ((m[1]?.length ?? 0) % 2 === 1 || m[2] !== 'input' || !m[4]) continue;
    const [label, def] = m[4].includes('=') ? [m[4].slice(0, m[4].indexOf('=')).trim(), m[4].slice(m[4].indexOf('=') + 1)] : [m[4].trim(), null];
    if (label === '') continue;
    const seen = out.find((i) => fold(i.label) === fold(label));
    if (seen) {
      if (seen.default === null) seen.default = def;
    } else out.push({ label, default: def });
  }
  return out;
}

function summaryOf(s: Stored): SnippetSummary {
  return {
    id: s.id,
    name: s.name,
    preview: s.secret ? '' : s.body.split(/\s+/u).join(' ').trim().slice(0, 120),
    secret: s.secret,
    // A hidden snippet's questions by label alone, as Rust sends them: a default is its text.
    inputs: inputsOf(s.body).map((input) => (s.secret ? { ...input, default: null } : input)),
    blocked: false,
    usedAt: s.usedAt,
    useCount: s.useCount,
  };
}

function snippetOf(s: Stored): Snippet {
  return { id: s.id, name: s.name, body: s.secret ? null : s.body, secret: s.secret, createdAt: s.createdAt, updatedAt: s.updatedAt };
}

const pad = (n: number) => String(n).padStart(2, '0');

/**
 * The answers as Rust reads them (`snippets::commands::expanded`): a hidden snippet's sheet never had
 * its defaults, so an empty answer to a question that has one means the default.
 */
function answersFor(s: Stored, answers: readonly SnippetAnswer[]): readonly SnippetAnswer[] {
  if (!s.secret) return answers;
  const defaulted = new Set(inputsOf(s.body).filter((i) => i.default !== null).map((i) => fold(i.label)));
  return answers.filter((a) => !(a.value === '' && defaulted.has(fold(a.label))));
}

/** A sketch of `snippets::expand` — see the module header. */
function expand(body: string, answers: readonly SnippetAnswer[], clips: readonly Clip[]): string {
  const text = clips
    .filter((c) => (c.meta as { secret?: unknown }).secret !== true && c.kind !== 'image' && c.kind !== 'file')
    .sort((a, b) => b.lastCopiedAt.localeCompare(a.lastCopiedAt));
  return body.replace(TOKEN, (whole, slashes: string, name: string, offset: string | undefined, arg: string | undefined) => {
    const kept = '\\'.repeat(Math.floor(slashes.length / 2));
    if (slashes.length % 2 === 1) return kept + whole.slice(slashes.length);
    const now = new Date();
    const day = new Date(now.getTime() + Number(offset ?? 0) * 86_400_000);
    const date = `${day.getFullYear()}-${pad(day.getMonth() + 1)}-${pad(day.getDate())}`;
    const time = `${pad(now.getHours())}:${pad(now.getMinutes())}`;
    switch (name) {
      case 'clipboard': {
        const clip = text[Number(arg ?? 0)];
        if (!clip) throw new Error('There is no text clip for {clipboard} yet');
        return kept + clip.previewText;
      }
      case 'date':
        return kept + date;
      case 'time':
        return kept + time;
      case 'datetime':
        return kept + `${date} ${time}`;
      default: {
        const label = (arg ?? '').split('=')[0]!.trim();
        const answer = answers.find((a) => fold(a.label) === fold(label));
        const fallback = inputsOf(body).find((i) => fold(i.label) === fold(label))?.default;
        if (answer === undefined && (fallback === null || fallback === undefined)) throw new Error(`“${label}” has no answer yet`);
        return kept + (answer?.value ?? fallback ?? '');
      }
    }
  });
}

export interface MockSnippetsDeps {
  readonly clips: () => readonly Clip[];
  /** `sync.excludeApps`: "New snippet from clip…" refuses a clip sync keeps on this Mac, as Rust does. */
  readonly excludedApps?: () => readonly string[];
}

export function mockSnippets(cmd: string, args: Record<string, unknown>, deps: MockSnippetsDeps): unknown {
  switch (cmd) {
    case 'snippets_list':
      return live()
        .slice()
        .sort((a, b) => b.useCount - a.useCount || (b.usedAt ?? '').localeCompare(a.usedAt ?? '') || fold(a.name).localeCompare(fold(b.name)))
        .map(summaryOf);
    case 'snippet_get': {
      const s = live().find((x) => x.id === args.id);
      return s ? snippetOf(s) : null;
    }
    case 'snippet_create': {
      const name = validName(args.name);
      const holder = taken(name, null);
      if (holder) throw new Error(`Taken by ;${holder.name}`);
      sequence += 1;
      const now = new Date().toISOString();
      const s: Stored = { id: `snippet-${sequence}`, name, body: String(args.body ?? ''), secret: false, createdAt: now, updatedAt: now, usedAt: null, useCount: 0, deletedAt: null };
      snippets.push(s);
      return snippetOf(s);
    }
    case 'snippet_from_clip': {
      const clip = deps.clips().find((c) => c.id === args.clipId);
      if (!clip) throw new Error('That clip is gone');
      if ((clip.meta as { secret?: unknown }).secret === true) throw new Error('A hidden clip cannot become a snippet — show it first (⌥S)');
      const kept = keptHere(clip, deps.excludedApps?.() ?? []);
      if (kept !== null) throw new Error(snippetRefusal(kept));
      let name = (clip.previewText.split(/\s+/u).find((w) => /^[\p{L}\p{N}]/u.test(w)) ?? 'snippet').replace(/[^\p{L}\p{N}_.-]/gu, '').toLowerCase().slice(0, 32) || 'snippet';
      for (let n = 2; taken(name, null); n++) name = `${name.replace(/-\d+$/u, '')}-${n}`;
      sequence += 1;
      const now = new Date().toISOString();
      const s: Stored = { id: `snippet-${sequence}`, name, body: clip.previewText, secret: false, createdAt: now, updatedAt: now, usedAt: null, useCount: 0, deletedAt: null };
      snippets.push(s);
      return snippetOf(s);
    }
    case 'snippet_update': {
      const s = requireSnippet(args.id);
      if (typeof args.name === 'string') {
        const name = validName(args.name);
        const holder = taken(name, s.id);
        if (holder) throw new Error(`Taken by ;${holder.name}`);
        s.name = name;
      }
      // A hidden snippet's body cannot be overwritten from an editor that never had it.
      if (typeof args.body === 'string' && !s.secret) s.body = args.body;
      s.updatedAt = new Date().toISOString();
      return snippetOf(s);
    }
    case 'snippet_set_secret': {
      const s = requireSnippet(args.id);
      s.secret = args.secret === true;
      return snippetOf(s);
    }
    case 'snippet_delete': {
      const s = requireSnippet(args.id);
      if (s.secret) snippets = snippets.filter((x) => x.id !== s.id);
      else s.deletedAt = Date.now() + sequence++;
      return { id: s.id, name: s.name, undoable: !s.secret } satisfies DeletedSnippet;
    }
    case 'snippet_undo_delete': {
      const s = snippets.filter((x) => x.deletedAt !== null).sort((a, b) => (b.deletedAt ?? 0) - (a.deletedAt ?? 0))[0];
      if (!s) throw new Error('Nothing to put back');
      let name = s.name;
      for (let n = 2; taken(name, s.id); n++) name = `${s.name}-${n}`;
      s.name = name;
      s.deletedAt = null;
      return snippetOf(s);
    }
    case 'snippet_check': {
      const body = String(args.body ?? '');
      const spans: SnippetCheck['placeholders'] = [];
      for (const m of body.matchAll(TOKEN)) {
        if ((m[1]?.length ?? 0) % 2 === 1) continue;
        const start = (m.index ?? 0) + (m[1]?.length ?? 0);
        spans.push({ start, end: (m.index ?? 0) + m[0].length });
      }
      let nameProblem: string | null = null;
      if (typeof args.name === 'string') {
        try {
          validName(args.name);
        } catch (err) {
          nameProblem = err instanceof Error ? err.message : String(err);
        }
      }
      return { placeholders: spans, problems: [], nameProblem } satisfies SnippetCheck;
    }
    case 'snippet_preview': {
      const s = requireSnippet(args.id);
      try {
        const text = expand(s.body, answersFor(s, (args.answers ?? []) as SnippetAnswer[]), deps.clips());
        return { text: s.secret ? null : text, error: null };
      } catch (err) {
        return { text: null, error: err instanceof Error ? err.message : String(err) };
      }
    }
    case 'snippet_paste':
    case 'snippet_copy': {
      const s = requireSnippet(args.id);
      const text = expand(s.body, answersFor(s, (args.answers ?? []) as SnippetAnswer[]), deps.clips());
      snippetDeliveries.push({ how: cmd === 'snippet_paste' ? 'paste' : 'copy', id: s.id, text, concealed: s.secret });
      s.useCount += 1;
      s.usedAt = new Date().toISOString();
      return undefined;
    }
    default:
      throw new Error(`mock IPC: mockSnippets has no arm for '${cmd}'`);
  }
}
