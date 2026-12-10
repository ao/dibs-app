/**
 * "Ask AI about this" hands Ask the clip it ran on — from every row that offers it.
 *
 * Reported in 0.2.1: "I select a clip, go to actions, select 'Ask AI about this'. It doesn't
 * populate the AI tab with the clip, it only takes me there."
 *
 * The verb names a view (`ActionResult::Reveal { view: "ask" }`) and the host turns the clip id
 * into Ask's `seededContext`. It did that by looking the id up in `clips` — `useClips`' page,
 * the word search — and All draws clip rows from a second source as well: the "by meaning"
 * group (`useMeaning`, on by default as `recall.semantic`). A row from there is not in `clips`,
 * so the lookup missed, nothing was handed over, and Ask opened empty. The same lookup sat
 * under the other views a verb reveals, so a row found by meaning could not be piped into a
 * command, shown full size, or start a new note's title either.
 *
 * The routes are asserted as a person takes them: → or ⌘K on a row, ↓ to the verb, ↵.
 */
import { act, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type { UserEvent } from '@testing-library/user-event';
import type { Clip } from '@dibs/api';
import { beforeEach, describe, expect, it } from 'vitest';

// The shell double: `testing.ts` plus the `shell_*` commands, which "Pipe into command…" needs.
vi.mock('../../ipc/client', () => import('./shell/surfaceFake'));

import { ClipboardSurface } from './ClipboardSurface';
import { parseAccelerator } from './accelerator';
import {
  callsTo,
  defaultFakeSettings,
  emitMock,
  fake,
  fakeVaultStatus,
  makeClip,
  resetFake,
  resetShellFake,
  withAiProvider,
} from './shell/surfaceFake';
import { titleFromText } from './vaultIpc';

/** `CmdOrCtrl` as the parser resolves it here — Control under jsdom, Command on the Mac. */
const PRIMARY: 'Meta' | 'Control' = parseAccelerator('CmdOrCtrl+A')?.meta ? 'Meta' : 'Control';
/** `hotkey.actions`, as shipped: `CmdOrCtrl+K`. */
const ACTIONS_CHORD = `{${PRIMARY}>}[KeyK]{/${PRIMARY}}`;

const CLIPS: Clip[] = [
  makeClip({ id: 'one', previewText: 'first clip' }),
  makeClip({ id: 'two', previewText: 'kubectl rollout restart deployment/api' }),
  makeClip({ id: 'three', previewText: 'third clip' }),
];

/** A clip `semantic_search` finds and the word search does not: never in `list_clips`' page. */
const MEANT = makeClip({ id: 'meant', previewText: 'bounce the api pods once the config lands\nthen check' });

beforeEach(() => {
  resetFake();
  resetShellFake();
  fake.settings = defaultFakeSettings();
  // Premise: a user who turned Ask AI on and has a model, so Ask draws its composer.
  fake.settings['ai.enabled'] = true;
  // As shipped (`schema.rs`); stated, because the "by meaning" group is what this file is about.
  fake.settings['recall.semantic'] = true;
  withAiProvider();
  fake.actionResult = { type: 'reveal', view: 'ask' };
});

async function renderPanel(): Promise<UserEvent> {
  fake.clips = CLIPS.map((clip) => ({ ...clip }));
  const user = userEvent.setup();
  render(<ClipboardSurface />);
  await waitFor(() => expect(callsTo('list_clips').length).toBeGreaterThan(0));
  await screen.findAllByRole('option');
  return user;
}

function currentMode(): string {
  return document.querySelector('.dibs-hub-root')!.getAttribute('data-mode')!;
}

function searchField(): HTMLInputElement {
  return screen.getByLabelText(/^Search (everything|clipboard history)$/) as HTMLInputElement;
}

function overlay(): HTMLElement | null {
  return document.querySelector('.dibs-actions-root[data-variant="overlay"]');
}

/** The rows of the panel's own list — not the overlay's. */
function rows(): HTMLElement[] {
  return screen.getAllByRole('option').filter((option) => !overlay()?.contains(option));
}

/**
 * Type `text` into the field, and return once the list has settled to the whole of it.
 *
 * `cursorTo` counts rows, so it must count the list the typed text settles to. The meaning group
 * and the latches are the last sources to ask (120 ms; the rest wait 60 ms), so once both have
 * asked for `text` every source has, and the act lets their answers land. Without this, where a
 * loaded runner let the first keystroke settle first, the cursor was counted along that
 * keystroke's longer list, and the row it aimed at had moved by the time the rest landed (forced
 * in the follow-up to the 0.5.1 release gate's record-step failures, 2026-12-10).
 */
async function typeSettled(user: UserEvent, text: string): Promise<void> {
  await user.type(searchField(), text);
  await waitFor(() => {
    expect(callsTo('semantic_search').at(-1)?.args.query).toBe(text);
    expect(callsTo('list_query_latches').at(-1)?.args.query).toBe(text);
  });
  await act(async () => {});
}

/** ↓ until the panel's cursor is on the row whose text holds `text`. */
async function cursorTo(user: UserEvent, text: string): Promise<void> {
  await waitFor(() => expect(rows().some((row) => (row.textContent ?? '').includes(text))).toBe(true));
  const at = rows().findIndex((row) => (row.textContent ?? '').includes(text));
  const from = rows().findIndex((row) => row.getAttribute('aria-selected') === 'true');
  for (let i = Math.max(0, from); i < at; i += 1) await user.keyboard('{ArrowDown}');
  await waitFor(() => expect(rows()[at]).toHaveAttribute('aria-selected', 'true'));
}

/** Open the actions on the selected row with `open`, ↓ to the verb titled `title`, and ↵. */
async function runVerb(user: UserEvent, title: string, open: string = '{ArrowRight}'): Promise<void> {
  await user.keyboard(open);
  await waitFor(() => expect(overlay()).not.toBeNull());
  const panel = overlay()!;
  await within(panel).findByText(title);
  const verbs = within(panel).getAllByRole('option');
  const at = verbs.findIndex((option) => (option.textContent ?? '').includes(title));
  expect(at).toBeGreaterThanOrEqual(0);
  for (let i = 0; i < at; i += 1) await user.keyboard('{ArrowDown}');
  await waitFor(() => expect(within(panel).getAllByRole('option')[at]).toHaveAttribute('aria-selected', 'true'));
  await user.keyboard('{Enter}');
}

/**
 * What Ask will send as the question's subject: the chip under the composer, opened.
 * `null` when no chip is drawn — Ask holding nothing, which is the reported bug.
 */
async function askSubject(user: UserEvent): Promise<string | null> {
  await waitFor(() => expect(currentMode()).toBe('ask'));
  // Past every effect the switch sets off — the arrival, the providers, the recents.
  await new Promise((resolve) => setTimeout(resolve, 50));
  const chip = screen.queryByTitle('Show exactly what will be sent');
  if (chip === null) return null;
  await user.click(chip);
  return screen.getByLabelText('Context that will be sent').textContent;
}

// ───────────────────────────────────────────────────────────────────────────
describe('"Ask AI about this" attaches the clip it ran on', () => {
  it('in All, from a row: → and ↵', async () => {
    const user = await renderPanel();
    expect(currentMode()).toBe('all');
    await cursorTo(user, 'kubectl');
    await runVerb(user, 'Ask AI about this');

    expect(await askSubject(user)).toBe(CLIPS[1]!.previewText);
    expect(callsTo('run_action').at(-1)!.args).toMatchObject({ id: 'ai.ask', clipId: 'two' });
  });

  it('in All, from a row: ⌘K and ↵', async () => {
    // ⌘K is `hotkey.actions`, and opened the verbs only in ⌘2's list: in All, the view people
    // live in since 0.2.0, it did nothing at all.
    const user = await renderPanel();
    await cursorTo(user, 'kubectl');
    await runVerb(user, 'Ask AI about this', ACTIONS_CHORD);

    expect(await askSubject(user)).toBe(CLIPS[1]!.previewText);
  });

  it('in All, from a row found by meaning', async () => {
    // The reported bug. Something typed; the clip the user wants is one the words missed and
    // meaning found, under "By meaning" — a row `clips` never holds.
    fake.meaning = { matches: [{ clip: MEANT, score: 0.02, why: ['meaning'] }], filters: [] };
    const user = await renderPanel();
    await typeSettled(user, 'restart api');
    await cursorTo(user, 'bounce the api pods');
    await runVerb(user, 'Ask AI about this');

    expect(await askSubject(user)).toBe(MEANT.previewText);
    expect(callsTo('run_action').at(-1)!.args).toMatchObject({ id: 'ai.ask', clipId: 'meant' });
  });

  it('never sends the clip once it is hidden after it was handed over, in the same opening', async () => {
    // The re-check: the clip went to Ask as text alone, so nothing could read it again at ↵ — hidden
    // in the list behind the Ask tab (⌥S), it went with the next question. The host now hands its
    // id over, and Ask reads it again.
    const user = await renderPanel();
    await cursorTo(user, 'kubectl');
    await runVerb(user, 'Ask AI about this');
    expect(await askSubject(user)).toBe(CLIPS[1]!.previewText);

    fake.clips = fake.clips.map((clip) =>
      clip.id === 'two' ? { ...clip, meta: { ...(clip.meta as object), secret: true, label: 'Restart' } } : clip,
    );
    await user.type(screen.getByLabelText('Ask AI'), 'what does this do');
    await user.keyboard('{Enter}');

    await waitFor(() => expect(callsTo('ask_send')).toHaveLength(1));
    const messages = callsTo('ask_send')[0]!.args.messages as { content: string }[];
    expect(messages.at(-1)!.content).toBe('what does this do');
  });

  it('in the Clips scope (⌘2): → and ↵', async () => {
    const user = await renderPanel();
    await user.keyboard('{Meta>}2{/Meta}');
    await waitFor(() => expect(currentMode()).toBe('clips'));
    await cursorTo(user, 'kubectl');
    await runVerb(user, 'Ask AI about this');

    expect(await askSubject(user)).toBe(CLIPS[1]!.previewText);
  });

  it('in the Clips scope (⌘2): ⌘K and ↵', async () => {
    const user = await renderPanel();
    await user.keyboard('{Meta>}2{/Meta}');
    await waitFor(() => expect(currentMode()).toBe('clips'));
    await cursorTo(user, 'kubectl');
    await runVerb(user, 'Ask AI about this', ACTIONS_CHORD);

    expect(await askSubject(user)).toBe(CLIPS[1]!.previewText);
  });
});

// ───────────────────────────────────────────────────────────────────────────
describe('the other views a verb reveals, on a row found by meaning', () => {
  beforeEach(() => {
    fake.meaning = { matches: [{ clip: MEANT, score: 0.02, why: ['meaning'] }], filters: [] };
  });

  async function onMeantRow(): Promise<UserEvent> {
    const user = await renderPanel();
    await typeSettled(user, 'restart api');
    await cursorTo(user, 'bounce the api pods');
    return user;
  }

  it('"Pipe into command…" makes the clip the command\'s input', async () => {
    fake.settings['shell.enabled'] = true;
    fake.actions = [...fake.actions, { id: 'shell.pipe', title: 'Pipe into command…', kind: 'clip' }];
    fake.actionResult = { type: 'reveal', view: 'shell' };
    const user = await onMeantRow();
    await runVerb(user, 'Pipe into command…');

    await waitFor(() => expect(document.querySelector('.dibs-hub-stdinchip')).not.toBeNull());
    expect(document.querySelector('.dibs-hub-stdinchip')!.getAttribute('title')).toContain('bounce the api pods');
  });

  it('"New note from clip…" starts the title from the clip', async () => {
    fake.vault.status = fakeVaultStatus();
    fake.actions = [...fake.actions, { id: 'obsidian.newNote', title: 'New note from clip…', kind: 'clip' }];
    fake.actionResult = { type: 'reveal', view: 'vault-new-note' };
    const user = await onMeantRow();
    await runVerb(user, 'New note from clip…');

    const dialog = await screen.findByRole('dialog', { name: 'New note from clip' });
    expect(within(dialog).getByLabelText('Title')).toHaveValue(titleFromText(MEANT.previewText));
  });

  it('"Paste as quote with link" pastes that clip — it goes by id, and always did', async () => {
    fake.actions = [...fake.actions, { id: 'recall.pasteQuote', title: 'Paste as quote with link', kind: 'clip' }];
    fake.actionResult = { type: 'reveal', view: 'pasteQuote' };
    const user = await onMeantRow();
    await runVerb(user, 'Paste as quote with link');

    await waitFor(() => expect(callsTo('paste_clip_as_quote')).toHaveLength(1));
    expect(callsTo('paste_clip_as_quote')[0]!.args).toEqual({ clipId: 'meant' });
  });

  describe('on an image', () => {
    const PIXEL = 'data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///ywAAAAAAQABAAACAUwAOw==';
    const SHOT = makeClip({
      id: 'shot',
      kind: 'image',
      previewText: 'Screenshot of the api dashboard',
      meta: { width: 1200, height: 800, thumbnail: PIXEL, ocrText: 'api pods restarting' },
    });

    beforeEach(() => {
      fake.meaning = { matches: [{ clip: SHOT, score: 0.02, why: ['meaning'] }], filters: [] };
      fake.clipImages = { shot: PIXEL };
    });

    it('"View image full size" opens the viewer, and it stays open', async () => {
      fake.actionResult = { type: 'reveal', view: 'image' };
      const user = await renderPanel();
      await typeSettled(user, 'restart api');
      await cursorTo(user, 'Screenshot of the api dashboard');
      await runVerb(user, 'View image full size');

      expect(await screen.findByRole('dialog', { name: 'Image, full size' })).toBeInTheDocument();
      await new Promise((resolve) => setTimeout(resolve, 50));
      expect(screen.queryByRole('dialog', { name: 'Image, full size' })).toBeInTheDocument();
    });

    it('and goes when that clip is deleted, though it is not in the word search', async () => {
      // The viewer's own promise — "a clip deleted underneath it takes the viewer with it" —
      // kept for a clip `useMeaning` holds, which does not hear of a delete itself.
      fake.actionResult = { type: 'reveal', view: 'image' };
      const user = await renderPanel();
      await typeSettled(user, 'restart api');
      await cursorTo(user, 'Screenshot of the api dashboard');
      await runVerb(user, 'View image full size');
      expect(await screen.findByRole('dialog', { name: 'Image, full size' })).toBeInTheDocument();

      act(() => emitMock('clip:removed', { id: 'shot' }));

      await waitFor(() => expect(screen.queryByRole('dialog', { name: 'Image, full size' })).toBeNull());
    });

    it('the preview chord opens the viewer, and it stays open', async () => {
      // Not a verb, but the same lookup: ⌘Y on an image row in All is `setImageOn(id)`.
      const user = await renderPanel();
      await typeSettled(user, 'restart api');
      await cursorTo(user, 'Screenshot of the api dashboard');
      await user.keyboard('{Meta>}[KeyY]{/Meta}');

      expect(await screen.findByRole('dialog', { name: 'Image, full size' })).toBeInTheDocument();
      await new Promise((resolve) => setTimeout(resolve, 50));
      expect(screen.queryByRole('dialog', { name: 'Image, full size' })).toBeInTheDocument();
    });
  });
});

// ───────────────────────────────────────────────────────────────────────────
describe('⌘K in All', () => {
  it('opens the verbs on an application row, as → does', async () => {
    const user = await renderPanel();
    await user.type(searchField(), 'safari');
    await cursorTo(user, 'Safari');
    await user.keyboard(ACTIONS_CHORD);

    await waitFor(() => expect(overlay()).not.toBeNull());
    expect(await within(overlay()!).findByText('Show size and version')).toBeInTheDocument();
  });
});

// ───────────────────────────────────────────────────────────────────────────
describe('naming a row found by meaning (⌥R)', () => {
  // The same class without a verb: the rename editor closed itself as it opened, because the
  // effect that ends a rename whose clip is gone looked for it in the word search's clips only.
  beforeEach(() => {
    fake.meaning = { matches: [{ clip: MEANT, score: 0.02, why: ['meaning'] }], filters: [] };
  });

  /** All, with "restart api" typed: MEANT is in the store, and under "By meaning" only. */
  async function onMeantRow(): Promise<UserEvent> {
    fake.clips = [...CLIPS, MEANT].map((clip) => ({ ...clip }));
    const user = userEvent.setup();
    render(<ClipboardSurface />);
    await waitFor(() => expect(callsTo('list_clips').length).toBeGreaterThan(0));
    await screen.findAllByRole('option');
    await user.type(searchField(), 'restart api');
    // Gone from the word search's page, so the row below is the meaning group's.
    await waitFor(() => expect(callsTo('list_clips').at(-1)!.args.query).toBe('restart api'));
    await cursorTo(user, 'bounce the api pods');
    return user;
  }

  it('opens the name field, and the name is saved on ↵', async () => {
    const user = await onMeantRow();
    await user.keyboard('{Alt>}[KeyR]{/Alt}');

    const field = await screen.findByLabelText('Name this clip');
    await new Promise((resolve) => setTimeout(resolve, 50));
    expect(field).toBeInTheDocument();

    await user.type(field, 'api restart{Enter}');
    await waitFor(() => expect(callsTo('set_clip_label')).toHaveLength(1));
    expect(callsTo('set_clip_label')[0]!.args).toMatchObject({ clipId: 'meant', label: 'api restart' });
  });

  it('saves nothing when the name is left as it was', async () => {
    // `commitRename` skips the round trip for an unchanged name — by finding the clip, which it
    // also did in `clips` alone, so a meaning row's unchanged name went to Rust and toasted.
    const user = await onMeantRow();
    await user.keyboard('{Alt>}[KeyR]{/Alt}');
    const field = await screen.findByLabelText('Name this clip');
    await new Promise((resolve) => setTimeout(resolve, 50));

    await user.type(field, '{Enter}');
    await new Promise((resolve) => setTimeout(resolve, 50));
    expect(callsTo('set_clip_label')).toHaveLength(0);
  });
});
