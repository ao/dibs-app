/**
 * The privacy facts in the browser harness (`privacy::facts`, `./mockPrivacy.ts`), and the one
 * refusal they imply for the mock's own verbs.
 *
 * AGENTS.md §1.5: a fake must not accept what production refuses. Rust keeps a password manager's
 * clip from becoming a note (`stickies::from_clip::kept_here`), so the harness does too, with
 * Rust's words — otherwise a test of "Make a note" could pass on the one clip it must refuse.
 */
import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { Clip, ShellEvent, ShellExpansion, ShellRunDetail, ShellStarted, ShellStdin } from '@dibs/api';
import facts from '../fixtures/privacy-facts.json';
import { __resetMock, __setAskSelection, __setClipMeta, __setClipSource, mockInvoke } from './mock';
import { OWN_BUNDLE_ID } from './mockPrivacy';
import { CLIP_LINK } from '../surfaces/ask/links';
import { HIDDEN_OUTPUT } from '../surfaces/clipboard/shell/runs';

beforeEach(() => {
  __resetMock();
});

describe('privacy facts in the harness', () => {
  it('the mock answers privacy_facts with the generated fixture', async () => {
    expect(await mockInvoke('privacy_facts')).toEqual(facts);
    expect(facts.passwordManagers.length).toBeGreaterThanOrEqual(8);
  });

  it("the mock keeps a password manager's clip from becoming a note, as Rust does", async () => {
    const clips = await mockInvoke<Clip[]>('list_clips', { query: '', mode: 'exact', sort: 'firstCopiedAt', limit: 50 });
    const text = clips.find((clip) => clip.kind === 'text' && (clip.meta as Record<string, unknown>).secret !== true);
    expect(text, 'the fixture has an ordinary text clip').toBeDefined();
    const id = text!.id;
    await expect(mockInvoke('note_from_clip', { clipId: id })).resolves.toBeTruthy();

    __setClipSource(id, { bundleId: 'com.apple.Passwords', appName: 'Passwords' });
    await expect(mockInvoke('note_from_clip', { clipId: id })).rejects.toThrow(
      'This clip came from Passwords, a password manager, and notes go to your other Macs when sync is on — so it cannot become a note.',
    );
  });

  // Re-review minor (AGENTS §1.5): the harness refuses what Rust refuses — a clip from a password
  // manager, or one its app marked private, is never attached, worked on or handed to a model.
  it('the mock never sends a clip whose secrecy is uncertain to a model, as Rust does not', async () => {
    const UNCERTAIN = 'This clip came from a password manager or was marked private by its app, or was made from such a clip, so it is never sent to an AI provider.';
    await mockInvoke('set_setting', { key: 'ai.enabled', value: true });
    const clips = await mockInvoke<Clip[]>('list_clips', { query: '', mode: 'exact', sort: 'firstCopiedAt', limit: 50 });
    const texts = clips.filter((clip) => clip.kind === 'text' && (clip.meta as Record<string, unknown>).secret !== true);
    const [fromManager, marked] = [texts[0]!, texts[1]!];
    __setClipSource(fromManager.id, { bundleId: 'com.1password.1password', appName: '1Password' });
    __setClipMeta(marked.id, { ...(marked.meta as Record<string, unknown>), markedConcealed: true });

    for (const clip of [fromManager, marked]) {
      await expect(mockInvoke('ask_attachment', { kind: 'clip', id: clip.id })).rejects.toThrow(UNCERTAIN);
      await expect(mockInvoke('ask_verb', { verb: 'rewrite', source: { kind: 'clip', id: clip.id } })).rejects.toThrow(UNCERTAIN);
      const handed = `what is this?\n\nContext from 1Password (${CLIP_LINK}${clip.id}):\n"""\nsecret\n"""`;
      await expect(
        mockInvoke('ask_send', { conversationId: 'c', messages: [{ role: 'user', content: handed }] }),
      ).rejects.toThrow(UNCERTAIN);
      // The bug hunt (F2-4): nor written to the vault, which Ask reads (`UNCERTAIN_TO_VAULT`).
      await expect(
        mockInvoke('vault_create_from_clip', { clipId: clip.id, title: 'x' }),
      ).rejects.toThrow('so it is never written to your vault, which Ask can read.');
    }
    const recent = await mockInvoke<{ cite: string }[]>('ask_attachment', { kind: 'recent', count: 20 });
    expect(recent.some((a) => a.cite.endsWith(fromManager.id) || a.cite.endsWith(marked.id))).toBe(false);
  });

  // S-PRIV fix round 4, ruling 4 (AGENTS §1.5): Rust never asks about a command given a clip Ask
  // never reads, nor one piped on from it (`Shell::ask_context`), and records each so in
  // `commands.db` — the harness asked about any run, and recorded its stdin as `clip`.
  it('the mock never asks about a command given a clip Ask never reads, and records it as Rust does', async () => {
    vi.spyOn(window, 'confirm').mockReturnValue(true);
    expect(await mockInvoke('shell_enable')).toBe(true);
    const clips = await mockInvoke<Clip[]>('list_clips', { query: '', mode: 'exact', sort: 'firstCopiedAt', limit: 50 });
    const texts = clips.filter((clip) => clip.kind === 'text' && (clip.meta as Record<string, unknown>).secret !== true);
    const [marked, ordinary] = [texts[0]!, texts[1]!];
    __setClipMeta(marked.id, { ...(marked.meta as Record<string, unknown>), markedConcealed: true });
    const run = async (stdin: ShellStdin): Promise<ShellStarted> => {
      let ended = (): void => {};
      const exited = new Promise<void>((resolve) => {
        ended = () => resolve();
      });
      const onEvent = {
        onmessage: (event: ShellEvent) => {
          if (event.kind === 'exit') ended();
        },
      };
      const request = { command: 'echo hi', cwd: null, stdin, provenance: 'typed', token: null, args: [], record: true, parentRunId: null };
      const started = await mockInvoke<ShellStarted>('shell_run', { request, onEvent });
      await exited;
      return started;
    };
    const kindOf = async (runId: string) => (await mockInvoke<ShellRunDetail>('shell_get_run', { runId })).summary.stdinKind;

    const first = await run({ kind: 'clip', clipId: marked.id });
    expect(first.keptFromAi).toBe(true);
    expect(await kindOf(first.runId)).toBe(`privateClip,clip:${marked.id}`);
    await expect(mockInvoke('shell_ask_context', { runId: first.runId })).rejects.toThrow(
      'This command was given a clip that is never sent to an AI provider, so what it printed is not sent either. Ask without it by typing your question.',
    );
    const next = await run({ kind: 'run', runId: first.runId });
    expect(next.keptFromAi).toBe(true);
    expect(await kindOf(next.runId)).toBe(`privateRun,run:${first.runId}`);
    await expect(mockInvoke('shell_ask_context', { runId: next.runId })).rejects.toThrow('never sent to an AI provider');

    const control = await run({ kind: 'clip', clipId: ordinary.id });
    expect(control.keptFromAi).toBe(false);
    expect(await kindOf(control.runId)).toBe(`clip:${ordinary.id}`);
    await expect(mockInvoke('shell_ask_context', { runId: control.runId })).resolves.toContain('Command: echo hi');
    const after = await run({ kind: 'run', runId: control.runId });
    await expect(mockInvoke('shell_ask_context', { runId: after.runId })).resolves.toContain('Command: echo hi');

    // The bug hunt (F2-2): hidden after the runs started, the clip is asked about again at ⌘↵ —
    // of the run it was piped into, and of the run after that one's `|`.
    await mockInvoke('set_clip_secret', { clipId: ordinary.id, secret: true });
    for (const runId of [control.runId, after.runId]) {
      await expect(mockInvoke('shell_ask_context', { runId })).rejects.toThrow('never sent to an AI provider');
    }
    vi.restoreAllMocks();
  });

  // S-PRIV fix round 5, ruling 1 (AGENTS §1.5): Rust reads a saved command's `{selection}` behind
  // the Selection row's refusals (`ai::selection::for_a_command`), each said in a sentence; the
  // harness refused every `{selection}` as unreadable, so a test could not see which ones Rust fills.
  it("the mock fills a command's {selection} only where Rust would, and says why not in Rust's words", async () => {
    vi.spyOn(window, 'confirm').mockReturnValue(true);
    expect(await mockInvoke('shell_enable')).toBe(true);
    const expand = () => mockInvoke<ShellExpansion>('shell_expand', { command: 'printf %s {selection} | base64' });

    __setAskSelection({ text: 'recovery codes', appName: '1Password', bundleId: 'com.1password.1password' });
    await expect(expand()).rejects.toThrow('Dibs does not read a selection in 1Password.');
    await mockInvoke('set_setting', { key: 'clipboard.ignoredApps', value: ['com.work.vpn'] });
    __setAskSelection({ text: 'hunter2', appName: 'Work VPN', bundleId: 'com.Work.VPN' });
    await expect(expand()).rejects.toThrow('Dibs does not read a selection in Work VPN.');
    __setAskSelection({ text: 'hunter2', appName: 'Safari', bundleId: 'com.apple.Safari', secure: true });
    await expect(expand()).rejects.toThrow('Dibs does not read a selection in a password field, or while secure keyboard entry is on.');

    __setAskSelection({ text: 'the selected words', appName: 'Safari', bundleId: 'com.apple.Safari' });
    await expect(expand()).resolves.toMatchObject({
      token: expect.stringMatching(/^expansion-/),
      command: 'printf %s "${1}" | base64',
      args: ['the selected words'],
      filled: ['selection'],
      provenance: 'clip',
    });
    await mockInvoke('set_setting', { key: 'clipboard.capturePaused', value: true });
    await expect(expand()).rejects.toThrow('Dibs does not read a selection while capture is paused.');
    vi.restoreAllMocks();
  });

  // The bug hunt (S-PRIV REREVIEW5): the harness had no arm for Dibs's own windows, and its
  // `ask_selection` offered a selection where Rust's `read` refuses one.
  it("the mock refuses a selection in Dibs's own windows, and offers Ask none where Rust's read refuses", async () => {
    vi.spyOn(window, 'confirm').mockReturnValue(true);
    expect(await mockInvoke('shell_enable')).toBe(true);
    // Matched whatever its case, as Rust's `eq_ignore_ascii_case`.
    __setAskSelection({ text: 'x', appName: 'Dibs', bundleId: OWN_BUNDLE_ID.toUpperCase() });
    await expect(mockInvoke('shell_expand', { command: 'printf %s {selection}' })).rejects.toThrow(
      'Dibs does not read a selection in its own windows.',
    );

    await mockInvoke('set_setting', { key: 'ai.enabled', value: true });
    const offered = () => mockInvoke<{ text: string } | null>('ask_selection', {});
    expect(await offered()).toBeNull();
    __setAskSelection({ text: 'the selected words', appName: 'Safari', bundleId: 'com.apple.Safari' });
    expect(await offered()).toMatchObject({ text: 'the selected words' });
    await mockInvoke('set_setting', { key: 'ai.readSelection', value: false });
    expect(await offered()).toBeNull();
    await mockInvoke('set_setting', { key: 'ai.readSelection', value: true });
    await mockInvoke('set_setting', { key: 'clipboard.capturePaused', value: true });
    expect(await offered()).toBeNull();
    vi.restoreAllMocks();
  });
});

describe('a hide in the harness (owner decision 2026-11-05)', () => {
  // AGENTS §1.5: Rust's hide replaces what every command given the clip printed — on stdin, or
  // through a `|` from such a run — with one sentence, and refuses to paste, copy or pipe it on;
  // a run still going sends nothing more and records the sentence. The harness does the same.
  it('takes what every run given the clip printed, as Rust does, and hands none of it on', async () => {
    vi.spyOn(window, 'confirm').mockReturnValue(true);
    expect(await mockInvoke('shell_enable')).toBe(true);
    const clips = await mockInvoke<Clip[]>('list_clips', { query: '', mode: 'exact', sort: 'firstCopiedAt', limit: 50 });
    const texts = clips.filter((clip) => clip.kind === 'text' && (clip.meta as Record<string, unknown>).secret !== true);
    const [hidden, other] = [texts[0]!, texts[1]!];
    const run = async (stdin: ShellStdin, events: ShellEvent[] = [], hideFirst: string | null = null): Promise<ShellStarted> => {
      let ended = (): void => {};
      const exited = new Promise<void>((resolve) => {
        ended = () => resolve();
      });
      const onEvent = {
        onmessage: (event: ShellEvent) => {
          events.push(event);
          if (event.kind === 'exit') ended();
        },
      };
      const request = { command: 'echo hi', cwd: null, stdin, provenance: 'typed', token: null, args: [], record: true, parentRunId: null };
      // A hide sent with the run lands while it is going: each call waits the harness's one delay, in
      // the order sent, and the run prints one delay after it starts.
      const starting = mockInvoke<ShellStarted>('shell_run', { request, onEvent });
      const hiding = hideFirst === null ? Promise.resolve() : mockInvoke('set_clip_secret', { clipId: hideFirst, secret: true });
      const started = await starting;
      await hiding;
      await exited;
      return started;
    };
    const stored = (runId: string) => mockInvoke<ShellRunDetail>('shell_get_run', { runId });

    const first = await run({ kind: 'clip', clipId: hidden.id });
    const child = await run({ kind: 'run', runId: first.runId });
    const control = await run({ kind: 'clip', clipId: other.id });
    expect(await mockInvoke('shell_runs_given_clip', { clipId: hidden.id })).toEqual({
      runIds: [first.runId, child.runId],
      newlyMasked: 2,
    });

    await mockInvoke('set_clip_secret', { clipId: hidden.id, secret: true });
    for (const runId of [first.runId, child.runId]) {
      expect((await stored(runId)).stdout).toBe(HIDDEN_OUTPUT);
      expect((await stored(runId)).summary.firstLine).toBe(HIDDEN_OUTPUT);
      await expect(mockInvoke('shell_paste', { runId })).rejects.toThrow(HIDDEN_OUTPUT);
      await expect(mockInvoke('shell_copy', { runId, part: 'output' })).rejects.toThrow(HIDDEN_OUTPUT);
    }
    await expect(mockInvoke('shell_copy', { runId: first.runId, part: 'command' })).resolves.toBeUndefined();
    await expect(run({ kind: 'run', runId: child.runId })).rejects.toThrow(HIDDEN_OUTPUT);
    expect((await stored(control.runId)).stdout, 'another clip’s run').toBe('hi\n');
    expect(await mockInvoke('shell_runs_given_clip', { clipId: hidden.id }), 'the same ids after, for the panel').toEqual({
      runIds: [first.runId, child.runId],
      newlyMasked: 0,
    });

    // Still going when its clip is hidden: no output reaches the panel, and the sentence is recorded.
    const events: ShellEvent[] = [];
    const going = await run({ kind: 'clip', clipId: other.id }, events, other.id);
    expect(events.some((event) => event.kind === 'output'), 'what it printed after the hide reached the panel').toBe(false);
    expect((await stored(going.runId)).stdout).toBe(HIDDEN_OUTPUT);
    expect((await stored(control.runId)).stdout, 'given the clip hidden second').toBe(HIDDEN_OUTPUT);

    // Asked with the shell off too, as Rust answers: commands.db outlives the switch.
    await mockInvoke('set_setting', { key: 'shell.enabled', value: false });
    expect(await mockInvoke('shell_runs_given_clip', { clipId: hidden.id })).toEqual({
      runIds: [first.runId, child.runId],
      newlyMasked: 0,
    });
    vi.restoreAllMocks();
  });
});
