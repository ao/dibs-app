/**
 * The ⌘K panel in `npm run dev:web` lists exactly the verbs the app has, and runs only
 * the ones a browser can run the way Rust runs them.
 *
 * Written because it did not. `devBackend.ts` used to answer `list_actions` from a
 * roster typed in by hand, and the website's screenshot of the panel offered *Save to
 * file…*, *Append to Obsidian*, *Paste without formatting* and *Explain this* — none of
 * which any build of the app has offered — while leaving out *Open link*, which every
 * build has. Nothing failed, because nothing compared the two lists. These tests are
 * the comparison: against `src/fixtures/actions.json`, which
 * `cargo test export_action_catalog_fixture` writes from the shipped registry.
 *
 * `invoke` is pointed at the shared mock explicitly rather than left to `client.ts`'s
 * routing, so what is under test is the harness's answer and not the test runner's
 * environment flags. The import is lazy because the mock imports `client.ts` itself.
 */
import { beforeEach, describe, expect, it, vi } from 'vitest';

vi.mock('../../ipc/client', async (importOriginal) => ({
  ...(await importOriginal<typeof import('../../ipc/client')>()),
  invoke: async (cmd: string, args: Record<string, unknown> = {}) =>
    (await import('../../ipc/mock')).mockInvoke(cmd, args),
}));

import catalogFixture from '../../fixtures/actions.json';
import { __resetMock, mockInvoke } from '../../ipc/mock';
import { ACTION_DEV_COMMANDS, listActions } from './actionsIpc';
import { IN_A_BROWSER, devInvoke } from './devBackend';
import type { ActionResult, Clip } from './types';

const ids = (rows: readonly { id: string }[]) => rows.map((row) => row.id);

/** `ai::is_ai_verb` — what the palette withholds while Ask AI is off, which it ships as. */
const isAiVerb = (id: string) => id.startsWith('ai.');

async function clipOfKind(kind: string): Promise<Clip> {
  const clips = await mockInvoke<Clip[]>('list_clips', { query: '', mode: 'exact', sort: 'firstCopiedAt', limit: 1000 });
  const found = clips.find((clip) => clip.kind === kind);
  if (!found) throw new Error(`the fixtures have no ${kind} clip`);
  return found;
}

function runIn(id: string, clip: Clip | null): Promise<ActionResult> {
  return devInvoke<ActionResult>('run_action', { id, clipId: clip?.id ?? null, appId: null, query: '' });
}

beforeEach(() => {
  __resetMock();
});

describe('the ⌘K list in the browser demo', () => {
  it('is not answered by the dev backend at all', async () => {
    // The structural half: the only command routed past the shared mock is the one that
    // runs a verb. A list from here would be a second list, and a second list drifts.
    expect([...ACTION_DEV_COMMANDS]).toEqual(['run_action']);
    await expect(devInvoke('list_actions', {})).rejects.toThrow(/unhandled command 'list_actions'/);
  });

  // The two features that ship off each hold their verbs back while they are off, as
  // `ipc::commands::withhold_verbs` does: Ask's `ai.*`, and the shell's `shell.*` ("Pipe into
  // command…"). Both are part of "the catalogue less what is switched off".
  const isShellVerb = (id: string) => id.split('.')[0] === 'shell';

  it('is the generated catalogue, verb for verb and in its order, less Ask and the shell while they are off', async () => {
    const listed = await listActions();
    const offered = (id: string) => !isAiVerb(id) && !isShellVerb(id);
    expect(ids(listed)).toEqual(ids(catalogFixture).filter(offered));
    // Titles too, not only ids: "Base64-encode" against Rust's "Base64 encode" was half of
    // what was wrong with the old list.
    expect(listed.map((action) => action.title)).toEqual(
      catalogFixture.filter((action) => offered(action.id)).map((action) => action.title),
    );
  });

  it('is the whole catalogue once Ask AI and the shell are on', async () => {
    await mockInvoke('set_setting', { key: 'ai.enabled', value: true });
    expect(ids(await listActions())).toEqual(ids(catalogFixture).filter((id) => !isShellVerb(id)));
    // The shell goes on only through its dialog (`shell_enable`), never `set_setting` — answered yes.
    const confirm = vi.spyOn(window, 'confirm').mockReturnValue(true);
    expect(await mockInvoke('shell_enable', {})).toBe(true);
    confirm.mockRestore();
    expect(ids(await listActions())).toEqual(ids(catalogFixture));
  });

  it('offers none of the verbs Rust parks as deferred', async () => {
    // `builtin::DEFERRED`'s ids. The registry never registers one, so neither may the demo.
    const deferred = [
      'json.jq',
      'file.open',
      'file.quickLook',
      'file.save',
      'web.search',
      'paste.plain',
      'paste.markdown',
      'ai.transform',
    ];
    await mockInvoke('set_setting', { key: 'ai.enabled', value: true });
    const listed = ids(await listActions());
    expect(listed.filter((id) => deferred.includes(id))).toEqual([]);
  });
});

describe('running a verb in the browser demo', () => {
  it('can run only verbs the shipped registry has, and only clip verbs', () => {
    const byId = new Map(catalogFixture.map((action) => [action.id, action]));
    for (const id of Object.keys(IN_A_BROWSER)) {
      expect(byId.has(id), `${id} is not in src/fixtures/actions.json`).toBe(true);
      expect(byId.get(id)?.kind).toBe('clip');
    }
  });

  it('answers as Rust does: a new clip, never a replaced one, and the new clip is recorded', async () => {
    const json = await clipOfKind('json');
    const result = await runIn('json.minify', json);
    expect(result.type).toBe('newClip');
    // Token-level, so key order and spelling survive — `userId` stays first.
    expect(result).toEqual({ type: 'newClip', text: JSON.stringify(JSON.parse(json.previewText)) });

    // In the history, where the pasteboard write puts it in the app. Not asserted as row 0:
    // pinned clips sort above everything, so the newest copy is the first *unpinned* row.
    const clips = await mockInvoke<Clip[]>('list_clips', { query: '', mode: 'exact', sort: 'firstCopiedAt', limit: 1000 });
    const newest = clips.find((clip) => !clip.pinned);
    expect(newest?.previewText).toBe((result as { text: string }).text);
  });

  it('pretty-prints with two spaces and leaves the keys in the order they were written', async () => {
    // The fixture's JSON is already in that shape, so a faithful port gives it back unchanged.
    // `JSON.stringify(JSON.parse(…), null, 2)` would too, for this one; the token-level port is
    // there for the documents where it would not (integer-like keys, `1.0`, 23-digit numbers).
    const json = await clipOfKind('json');
    expect(await runIn('json.pretty', json)).toEqual({ type: 'newClip', text: json.previewText });
  });

  it('fails a verb it cannot run, saying that it runs in Rust, instead of answering for it', async () => {
    const url = await clipOfKind('url');
    // A real verb, offered for this clip in the app: the failure is the demo's boundary.
    await expect(runIn('url.open', url)).rejects.toThrow(/Open link runs in Dibs's Rust core/);
  });

  it('refuses what Rust refuses before anything runs', async () => {
    const url = await clipOfKind('url');
    // Not in the registry: a deferred verb is refused by id, in Rust's words.
    await expect(runIn('file.save', url)).rejects.toThrow(/no action with id 'file.save'/);
    // Ask AI is off, as it ships.
    await expect(runIn('ai.ask', url)).rejects.toThrow(/Ask AI is turned off/);
    // `any_text` is narrower than an empty `appliesToKinds`: no base64 of a picture.
    const image = await clipOfKind('image');
    await expect(runIn('base64.encode', image)).rejects.toThrow(
      /action 'base64.encode' does not apply to a image clip/,
    );
  });
});
