/**
 * The Obsidian vault for `npm run dev:web` — a small vault in memory, shaped like the owner's:
 * daily notes, a few projects, Syncthing conflict copies counted but never listed as notes.
 *
 * Mirrors `src-tauri/src/vault/` in what the UI can see: search ranks a title match first and
 * matches without case, an empty query lists the most recently edited, writes name a clip id
 * and refuse a hidden clip, and a new note never overwrites — a taken name gets ` 1`.
 */
import type { AppendTarget } from '@dibs/api/generated/AppendTarget';
import type { MigrationReport } from '@dibs/api/generated/MigrationReport';
import type { VaultHit } from '@dibs/api/generated/VaultHit';
import type { VaultId } from '@dibs/api/generated/VaultId';
import type { VaultStatus } from '@dibs/api/generated/VaultStatus';
import type { VaultTemplate } from '@dibs/api/generated/VaultTemplate';
import type { VaultWrite } from '@dibs/api/generated/VaultWrite';
import { emitMock } from './events';

interface MockNote {
  path: string;
  body: string;
  modifiedMs: number;
}

const DAY = 86_400_000;
const NOW = Date.UTC(2026, 9, 27, 9, 0, 0);
const VAULT_ID: VaultId = {
  root: '/Users/demo/src/obsidianvault',
  device: '1',
  inode: '42',
};

function seed(): MockNote[] {
  return [
    { path: 'Daily/2026-10-26.md', body: '# Log\n- shipped the vault index\n\n## Tasks\n- [ ] email Sam', modifiedMs: NOW - DAY },
    { path: 'Daily/2026-10-25.md', body: '# Log\n- garden: planted garlic', modifiedMs: NOW - 2 * DAY },
    { path: 'Projects/Dibs roadmap.md', body: '# Next\nOne field that answers.\n\n## Obsidian\nAppend to today’s note.', modifiedMs: NOW - 3 * DAY },
    { path: 'Projects/Lighthouse.md', body: 'The lighthouse plan: deploy on Friday.', modifiedMs: NOW - 5 * DAY },
    { path: 'Recipes/Shakshuka.md', body: 'Tomatoes, peppers, eggs, cumin.', modifiedMs: NOW - 9 * DAY },
    { path: 'Templates/Clip.md', body: '---\ntags: [clip]\n---\n# {{title}}\n', modifiedMs: NOW - 30 * DAY },
    { path: 'Templates/Daily.md', body: '# <% tp.file.title %>\n', modifiedMs: NOW - 30 * DAY },
  ];
}

const CONFLICTS = [
  'Daily/2026-10-20.sync-conflict-20261020-081500-ABCDEFG.md',
  'Projects/Lighthouse.sync-conflict-20261018-190000-ABCDEFG.md',
  'Welcome (Ann’s conflicted copy 2026-09-30).md',
];

let notes: MockNote[] = seed();
let erased = false;

/** For tests: start from the seeded vault again. */
export function resetMockVault(): void {
  notes = seed();
  erased = false;
}

/**
 * For tests: a vault with no notes. Notes mode lists the vault's notes after Dibs's own
 * (`vaultRows.ts`), so a scenario about Dibs's notes alone ([DIBS-130]) empties it first.
 */
export function emptyMockVault(): void {
  notes = [];
  erased = false;
  // The field searches the vault again when its note count changes (`useVault.ts`).
  emitMock('vault:changed', status());
}

function title(path: string): string {
  const name = path.split('/').pop() ?? path;
  return name.replace(/\.md$/, '');
}

function folder(path: string): string {
  const at = path.lastIndexOf('/');
  return at < 0 ? '' : path.slice(0, at);
}

function status(): VaultStatus {
  return {
    enabled: true,
    state: erased ? 'erased' : 'ready',
    root: '/Users/demo/src/obsidianvault',
    name: 'obsidianvault',
    source: 'auto',
    notes: erased ? 0 : notes.length,
    conflicts: erased ? 0 : CONFLICTS.length,
    conflictPaths: erased ? [] : CONFLICTS,
    tooLarge: 0,
    lastScanMs: 41,
    watching: true,
    dataless: 0,
    otherVault: null,
    useMarkdownLinks: false,
    daily: {
      path: 'Daily/2026-10-27.md',
      exists: notes.some((n) => n.path === 'Daily/2026-10-27.md'),
      folder: 'Daily',
      format: 'YYYY-MM-DD',
      source: 'Daily notes',
      template: 'Templates/Daily',
      usesTemplater: true,
      problem: null,
    },
    message: null,
  };
}

function hit(note: MockNote, needle: string): VaultHit {
  const lower = note.body.toLowerCase();
  const at = needle === '' ? -1 : lower.indexOf(needle);
  const start = Math.max(0, at - 40);
  const snippet = at < 0 && needle !== '' ? '' : note.body.slice(start, start + 160).replace(/\s+/g, ' ').trim();
  const heading = at < 0 ? null : (note.body.slice(0, at).match(/^#{1,6}\s+(.*)$/gm)?.pop()?.replace(/^#+\s+/, '') ?? null);
  return {
    path: note.path,
    title: title(note.path),
    folder: folder(note.path),
    heading,
    snippet,
    vaultId: VAULT_ID,
    modifiedMs: note.modifiedMs,
  };
}

function search(query: string, limit: number): VaultHit[] {
  if (erased) return [];
  const needle = query.trim().toLowerCase();
  if (needle === '') {
    return [...notes].sort((a, b) => b.modifiedMs - a.modifiedMs).slice(0, limit).map((n) => hit(n, ''));
  }
  const words = needle.split(/\s+/);
  const scored = notes
    .map((n) => {
      const name = title(n.path).toLowerCase();
      const all = `${n.path.toLowerCase()} ${n.body.toLowerCase()}`;
      if (!words.every((w) => all.includes(w))) return null;
      return { n, score: words.some((w) => name.includes(w)) ? 0 : 1 };
    })
    .filter((x): x is { n: MockNote; score: number } => x !== null)
    .sort((a, b) => a.score - b.score || b.n.modifiedMs - a.n.modifiedMs);
  return scored.slice(0, limit).map(({ n }) => hit(n, words[0] ?? ''));
}

function changed(): void {
  emitMock('vault:changed', status());
}

function append(path: string, text: string): MockNote {
  let note = notes.find((n) => n.path === path);
  if (!note) {
    note = { path, body: '', modifiedMs: NOW };
    notes.push(note);
  }
  const block = text.replace(/\n+$/, '');
  note.body = `${note.body}${note.body === '' ? '' : '\n\n'}${block}\n`;
  note.modifiedMs = Date.now();
  changed();
  return note;
}

/**
 * One vault command. `clipText` reads a clip by id, or throws for a gone or hidden one — the
 * mock's half of Rust's `clip_text`.
 */
/**
 * `@vault`'s chip (`ask_attachment` with `kind: 'vault'`): the note read whole, or its part under
 * a heading — and, as Rust's `Vault::attachment`, never a note marked private.
 */
export function mockVaultAttachment(path: string, heading: string | null): unknown[] {
  const note = notes.find((n) => n.path === path);
  if (!note) throw new Error('that note does not exist');
  if (/^dibs:\s*private\s*$/m.test(note.body) || /(^|\s)#private\b/.test(note.body)) {
    throw new Error('that note is marked private (dibs: private, or #private), so it is never sent to an AI provider');
  }
  let text = note.body;
  if (heading) {
    const lines = note.body.split('\n');
    const at = lines.findIndex((line) => /^#{1,6}\s/.test(line) && line.replace(/^#{1,6}\s+/, '').trim().toLowerCase() === heading.toLowerCase());
    if (at < 0) throw new Error(`no note in the vault is called “${title(path)}#${heading}”`);
    const end = lines.findIndex((line, i) => i > at && /^#{1,6}\s/.test(line));
    text = lines.slice(at, end < 0 ? undefined : end).join('\n');
  }
  const cite = `[[${path.replace(/\.md$/, '')}${heading ? `#${heading}` : ''}]]`;
  return [
    {
      contentKind: 'vault',
      cite,
      label: heading ? `${title(path)} › ${heading}` : title(path),
      detail: path,
      chars: text.trim().length,
      truncated: false,
      reference: {
        vaultId: VAULT_ID,
        path,
        heading,
        label: heading ? `${title(path)} › ${heading}` : title(path),
        maxChars: 64 * 1024,
        presentation: 'attachment',
      },
    },
  ];
}

export function mockVault(cmd: string, args: Record<string, unknown>, clipText: (id: string) => string): unknown {
  switch (cmd) {
    case 'vault_status':
      return status();
    case 'vault_search':
      return search(String(args.query ?? ''), Number(args.limit ?? 20));
    case 'vault_open':
      if (!notes.some((n) => n.path === String(args.path))) throw new Error('that note does not exist');
      return null;
    case 'vault_open_link': {
      // Rust's `Vault::resolve_note`: `[[Folder/Note#Heading|alias]]`, a path, or a unique title.
      const inner = String(args.link ?? '').trim().replace(/^\[\[/, '').replace(/\]\]$/, '').split('|')[0]!;
      const name = inner.split('#')[0]!.trim().replace(/\.md$/, '');
      const found =
        notes.find((n) => n.path === `${name}.md`) ??
        (notes.filter((n) => title(n.path).toLowerCase() === name.toLowerCase()).length === 1
          ? notes.find((n) => title(n.path).toLowerCase() === name.toLowerCase())
          : undefined);
      if (!found) throw new Error(`no note in the vault is called “${name}”`);
      return null;
    }
    case 'vault_link': {
      const path = String(args.path);
      const heading = typeof args.heading === 'string' && args.heading !== '' ? `#${args.heading}` : '';
      const unique = notes.filter((n) => title(n.path).toLowerCase() === title(path).toLowerCase()).length <= 1;
      return `[[${unique ? title(path) : path.replace(/\.md$/, '')}${heading}]]`;
    }
    case 'vault_templates':
      return notes
        .filter((n) => n.path.startsWith('Templates/'))
        .map((n): VaultTemplate => ({ path: n.path, name: title(n.path), templater: n.body.includes('<%') }));
    case 'vault_append_clip': {
      const text = clipText(String(args.clipId));
      const target = args.target as AppendTarget;
      const path = target.kind === 'today' ? 'Daily/2026-10-27.md' : target.path;
      if (target.kind === 'note' && !notes.some((n) => n.path === path)) throw new Error('that note does not exist');
      const created = !notes.some((n) => n.path === path);
      append(path, text);
      return { path, title: title(path), created } satisfies VaultWrite;
    }
    case 'vault_create_from_clip': {
      const text = clipText(String(args.clipId));
      const stem = String(args.title).replace(/[*"\\/<>:|?#^[\]]/g, ' ').replace(/\s+/g, ' ').trim() || 'Untitled';
      let path = `${stem}.md`;
      for (let n = 1; notes.some((note) => note.path === path); n += 1) path = `${stem} ${n}.md`;
      notes.push({ path, body: `---\ncaptured: "${new Date(NOW).toISOString()}"\n---\n${text}\n`, modifiedMs: Date.now() });
      changed();
      return { path, title: title(path), created: true } satisfies VaultWrite;
    }
    case 'vault_choose_folder':
      return null;
    case 'vault_rebuild':
      erased = false;
      changed();
      return status();
    case 'vault_erase_index':
      erased = true;
      changed();
      return status();
    case 'vault_notes_migrate':
      return { files: [], written: 0, applied: Boolean(args.apply) } satisfies MigrationReport;
    default:
      throw new Error(`mock IPC: unhandled vault command '${cmd}'`);
  }
}
