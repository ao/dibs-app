/**
 * A file row's keys and verbs as the panel draws them — through `ClipboardSurface`, against the
 * test fake (`../testing.ts`): → into a folder and back, Quick Look that follows the cursor, a
 * terminal, Paste as…, ⌘K's File noun, Move to… browsed in the field, and ⌘↵ attaching a file
 * to Ask with nothing sent until ↵ — as a chip on the field's card, as every row's is
 * (`askOrAttach.ts`), and a file in the cloud downloaded only once the question is asked.
 */
import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type { UserEvent } from '@testing-library/user-event';
import type { FileHit } from '@dibs/api';
import { beforeEach, describe, expect, it } from 'vitest';

vi.mock('../../../ipc/client', () => import('../testing'));

import { invalidateProviderCatalogue } from '../../ask/providerCatalogue';
import { ClipboardSurface } from '../ClipboardSurface';
import { callsTo, defaultFakeSettings, emitMock, fake, makeClip, resetFake, withAiProvider } from '../testing';

const SRC: FileHit = { path: '/Users/me/src', display: '~/src', name: 'src', isDir: true, reveals: false, source: 'path', field: '~/src/' };
const PROJECT: FileHit = { path: '/Users/me/src/dibs', display: '~/src/dibs', name: 'dibs', isDir: true, reveals: false, source: 'path', field: '~/src/dibs/' };
const README: FileHit = { path: '/Users/me/src/dibs/README.md', display: '~/src/dibs/README.md', name: 'README.md', isDir: false, reveals: false, source: 'path', field: '~/src/dibs/README.md' };
const CARGO: FileHit = { ...README, path: '/Users/me/src/dibs/Cargo.toml', display: '~/src/dibs/Cargo.toml', name: 'Cargo.toml', field: '~/src/dibs/Cargo.toml' };

beforeEach(() => {
  resetFake();
  fake.settings = defaultFakeSettings();
  // The catalogue is cached for the module's life; each test states its own providers.
  invalidateProviderCatalogue();
  fake.files.byQuery = {
    '~/s': [SRC],
    '~/src/': [PROJECT],
    '~/src/dibs/': [README, CARGO],
  };
});

async function renderHub(): Promise<UserEvent> {
  fake.clips = [makeClip({ id: 'one', previewText: 'first clip' })];
  const user = userEvent.setup();
  render(<ClipboardSurface />);
  await waitFor(() => expect(callsTo('list_clips').length).toBeGreaterThan(0));
  await screen.findAllByRole('option');
  return user;
}

function field(): HTMLInputElement {
  return document.querySelector<HTMLInputElement>('input.dibs-search')!;
}

/** The chips on the field's card, as the user reads them. */
async function chips(): Promise<HTMLElement> {
  return screen.findByLabelText('Attached to the question');
}

/** Every `ask_attachment` for a file, as sent. */
function fileReads(): Record<string, unknown>[] {
  return callsTo('ask_attachment').filter((call) => call.args.kind === 'file').map((call) => call.args);
}

async function onRow(name: string): Promise<void> {
  await waitFor(() => expect(screen.getAllByRole('option')[0]).toHaveTextContent(name));
}

function ops(op: string): Record<string, unknown>[] {
  return fake.files.ops.filter((o) => o.op === op);
}

describe('a file row’s keys in the panel', () => {
  it('→ goes into a folder by its path, ⌘↑ goes up, and ⌘[ ⌘] go back and forward', async () => {
    const user = await renderHub();
    await user.type(field(), '~/s');
    await onRow('src');
    await user.keyboard('{ArrowRight}');
    expect(field().value).toBe('~/src/');
    await waitFor(() => expect(ops('visit')).toEqual([{ op: 'visit', path: '/Users/me/src' }]));
    await onRow('dibs');
    await user.keyboard('{ArrowRight}');
    expect(field().value).toBe('~/src/dibs/');
    await onRow('README.md');
    await user.keyboard('{Meta>}{ArrowUp}{/Meta}');
    expect(field().value).toBe('~/src/');
    await onRow('dibs');
    await user.keyboard('{Meta>}[BracketLeft]{/Meta}');
    expect(field().value).toBe('~/src/dibs/');
    await onRow('README.md');
    await user.keyboard('{Meta>}[BracketRight]{/Meta}');
    expect(field().value).toBe('~/src/');
  });

  it('← at the end of a folder path goes up; elsewhere it is the caret’s', async () => {
    const user = await renderHub();
    await user.type(field(), '~/src/dibs/');
    await onRow('README.md');
    await user.keyboard('{ArrowLeft}');
    expect(field().value).toBe('~/src/');
  });

  it('⌘Y Quick Looks the row, follows the cursor, and ⎋ puts it away before anything else', async () => {
    const user = await renderHub();
    await user.type(field(), '~/src/dibs/');
    await onRow('README.md');
    // The fake's `hotkey.togglePreview` is ⌘Y, spelled out (`testing.ts` says why).
    await user.keyboard('{Meta>}y{/Meta}');
    await waitFor(() => expect(ops('quickLook')).toEqual([{ op: 'quickLook', path: README.path }]));
    await user.keyboard('{ArrowDown}');
    await waitFor(() => expect(ops('quickLook').at(-1)).toEqual({ op: 'quickLook', path: CARGO.path }));
    await user.keyboard('{Escape}');
    await waitFor(() => expect(ops('quickLookClose')).toHaveLength(1));
    // The field was not cleared by that ⎋: Quick Look was the frontmost thing.
    expect(field().value).toBe('~/src/dibs/');
  });

  // The re-check of the hunt's 14: ⌘Y on a package in the cloud said so in an error toast, where
  // ⌘K's Quick Look offers the download sheet. Its row cannot say (a package's own metadata is not
  // a placeholder's), so Rust answers ⌘Y with the sheet, and the panel shows it.
  it('⌘Y on a package in the cloud offers the download sheet, as ⌘K does', async () => {
    const DECK: FileHit = { path: '/Users/me/OneDrive/Deck.key', display: 'OneDrive (contoso.com) › Deck.key', name: 'Deck.key', isDir: false, reveals: false, source: 'path', cloud: 'OneDrive (contoso.com)', field: '~/OneDrive/Deck.key' };
    fake.files.byQuery['~/OneDrive/'] = [DECK];
    fake.files.opResults.quickLook = { kind: 'action', result: { type: 'reveal', view: 'files:download:files.quickLook' } };
    const user = await renderHub();
    await user.type(field(), '~/OneDrive/');
    await onRow('Deck.key');
    await user.keyboard('{Meta>}y{/Meta}');
    await waitFor(() => expect(ops('quickLook')).toEqual([{ op: 'quickLook', path: DECK.path }]));
    await screen.findByText('Download Deck.key?');
    expect(screen.queryByText(/Could not Quick Look/u)).toBeNull();
  });

  it('⌘T opens a terminal there and gets out of the way', async () => {
    fake.files.opResults.terminal = { kind: 'done', message: null, path: null, close: true };
    const user = await renderHub();
    await user.type(field(), '~/src/dibs/');
    await onRow('README.md');
    await user.keyboard('{Meta>}t{/Meta}');
    await waitFor(() => expect(ops('terminal')).toEqual([{ op: 'terminal', path: README.path }]));
    await waitFor(() => expect(callsTo('hide_surface').length).toBeGreaterThan(0));
  });

  it('⌥↵ offers Rust’s forms for the file and pastes the one chosen', async () => {
    fake.files.opResults.pasteForms = {
      kind: 'forms',
      forms: [
        { form: 'path', label: 'Path', preview: README.path },
        { form: 'markdown', label: 'Markdown link', preview: '[README.md](file:///Users/me/src/dibs/README.md)' },
      ],
    };
    const user = await renderHub();
    await user.type(field(), '~/src/dibs/');
    await onRow('README.md');
    await user.keyboard('{Alt>}{Enter}{/Alt}');
    const sheet = await screen.findByRole('dialog', { name: 'Paste README.md as…' });
    await user.click(within(sheet).getByRole('button', { name: /Markdown link/ }));
    await waitFor(() => expect(ops('pasteAs')).toEqual([{ op: 'pasteAs', path: README.path, form: 'markdown' }]));
    // The forms were asked for once, however often the panel drew while the sheet was up.
    expect(ops('pasteForms')).toHaveLength(1);
  });

  it('while a file is attached, ↵ on a path is still the row’s — nothing is sent with the file', async () => {
    fake.settings['ai.enabled'] = true;
    fake.settings['ai.defaultProvider'] = 'anthropic';
    withAiProvider();
    fake.files.attachments[README.path] = 'One field for everything you copied.';
    const user = await renderHub();
    await user.type(field(), '~/src/dibs/');
    await onRow('README.md');
    await user.keyboard('{Meta>}{Enter}{/Meta}');
    expect(within(await chips()).getByText('README.md')).toBeInTheDocument();
    await user.type(field(), '~/src/dibs/');
    await onRow('README.md');
    await user.keyboard('{Enter}');
    await waitFor(() => expect(fake.files.opened).toEqual([{ path: README.path, reveal: false }]));
    expect(callsTo('ask_send')).toHaveLength(0);
    // Still attached: the next question goes with it.
    expect(within(await chips()).getByText('README.md')).toBeInTheDocument();
  });

  it('⌘K opens the verbs on the file, asked of Rust with its path', async () => {
    fake.actions = [
      ...fake.actions,
      { id: 'files.info', title: 'Get info', kind: 'file' },
    ];
    const user = await renderHub();
    await user.type(field(), '~/src/dibs/');
    await onRow('README.md');
    await user.keyboard('{Control>}k{/Control}');
    await waitFor(() => expect(callsTo('list_actions').some((c) => c.args.filePath === README.path)).toBe(true));
    expect(await screen.findByText('Get info')).toBeInTheDocument();
    await user.keyboard('{Enter}');
    await waitFor(() => expect(callsTo('run_action').at(-1)?.args).toMatchObject({ id: 'files.info', filePath: README.path, clipId: null }));
  });

  it('Move to… browses the field for a folder and ↵ puts it in the one the field names; ⎋ would have cancelled', async () => {
    fake.actions = [
      ...fake.actions,
      { id: 'files.moveTo', title: 'Move to…', kind: 'file' },
    ];
    fake.actionResult = { type: 'reveal', view: 'files:moveTo' };
    const user = await renderHub();
    await user.type(field(), '~/src/dibs/');
    await onRow('README.md');
    await user.keyboard('{Control>}k{/Control}');
    await screen.findByText('Move to…');
    await user.keyboard('{Enter}');
    await screen.findByText(/to…/, { selector: '.dibs-files-destination-what' });
    // The field starts in the file's own folder (a folder's would start above it); up one, and ↵
    // there: the field names `~/src/`, whatever row is under the cursor.
    expect(field().value).toBe('~/src/dibs/');
    await user.keyboard('{Meta>}{ArrowUp}{/Meta}');
    await onRow('dibs');
    await user.keyboard('{Enter}');
    // The folder row under the cursor goes with it, for Rust to use if the field named no folder.
    await waitFor(() => expect(ops('transfer')).toEqual([{ op: 'transfer', path: README.path, into: '~/src/', copy: false, row: PROJECT.path }]));
    expect(document.querySelector('.dibs-files-destination')).toBeNull();
  });

  // The 0.3.0 hunt's 11: with the field on a folder, ↵ put the file in the folder under the
  // cursor — `~/Documents/Clients` — not the one the field names. The field names it; → goes into
  // a folder first to name that one.
  it('Move to… with the field naming a folder puts it in that folder, not the row under the cursor', async () => {
    const CLIENTS: FileHit = { path: '/Users/me/Documents/Clients', display: '~/Documents/Clients', name: 'Clients', isDir: true, reveals: false, source: 'path', field: '~/Documents/Clients/' };
    fake.files.byQuery['~/Documents/'] = [CLIENTS];
    fake.actions = [...fake.actions, { id: 'files.moveTo', title: 'Move to…', kind: 'file' }];
    fake.actionResult = { type: 'reveal', view: 'files:moveTo' };
    const user = await renderHub();
    await user.type(field(), '~/src/dibs/');
    await onRow('README.md');
    await user.keyboard('{Control>}k{/Control}');
    await screen.findByText('Move to…');
    await user.keyboard('{Enter}');
    await screen.findByText(/to…/, { selector: '.dibs-files-destination-what' });
    await user.clear(field());
    await user.type(field(), '~/Documents/');
    await onRow('Clients');
    await user.keyboard('{Enter}');
    await waitFor(() => expect(ops('transfer')).toEqual([{ op: 'transfer', path: README.path, into: '~/Documents/', copy: false, row: CLIENTS.path }]));
  });

  // The owner's refinement of the hunt's 11: a field that names no folder — still being guessed
  // at — goes into the folder row under the cursor, as 0.3.0's first build did. The panel cannot
  // tell whether `~/s/di/` names a folder, so it sends the row with the field and Rust decides
  // (`commands::destination`); a file row sends none, and Rust then says what is wrong. The
  // re-check's own test of this took the cursor to the file row and so held only the second
  // half: with the row left off the wire it still passed.
  async function moveWithTheFieldAt(text: string, rows: FileHit[], onFolderRow: boolean): Promise<void> {
    fake.files.byQuery[text] = rows;
    fake.actions = [...fake.actions, { id: 'files.moveTo', title: 'Move to…', kind: 'file' }];
    fake.actionResult = { type: 'reveal', view: 'files:moveTo' };
    const user = await renderHub();
    await user.type(field(), '~/src/dibs/');
    await onRow('README.md');
    await user.keyboard('{Control>}k{/Control}');
    await screen.findByText('Move to…');
    await user.keyboard('{Enter}');
    await screen.findByText(/to…/, { selector: '.dibs-files-destination-what' });
    await user.clear(field());
    await user.type(field(), text);
    await onRow(rows[0]?.name ?? '');
    if (!onFolderRow) await user.keyboard('{ArrowDown}');
    await user.keyboard('{Enter}');
  }
  const DOCS: FileHit = { ...PROJECT, path: '/Users/me/src/dibs/docs', display: '~/src/dibs/docs', name: 'docs', field: '~/src/dibs/docs/' };

  it('Move to… with a field still being guessed at sends the folder row under the cursor with it', async () => {
    await moveWithTheFieldAt('~/s/di/', [DOCS, CARGO], true);
    await waitFor(() => expect(ops('transfer')).toEqual([{ op: 'transfer', path: README.path, into: '~/s/di/', copy: false, row: DOCS.path }]));
  });

  it('Move to… with a field still being guessed at sends no row from a file row under the cursor', async () => {
    await moveWithTheFieldAt('~/s/di/', [DOCS, CARGO], false);
    await waitFor(() => expect(ops('transfer')).toEqual([{ op: 'transfer', path: README.path, into: '~/s/di/', copy: false }]));
  });

  // The 0.3.0 hunt's 12: the rows were fetched by path alone, so after New folder, Duplicate,
  // Compress or the Trash the folder showed what it held before.
  it('a verb on a file row is followed by its folder read again', async () => {
    fake.actions = [...fake.actions, { id: 'files.newFolder', title: 'New folder', kind: 'file' }];
    fake.actionResult = { type: 'toast', message: 'Made untitled folder.', variant: 'info' };
    const user = await renderHub();
    await user.type(field(), '~/src/');
    await onRow('dibs');
    const reads = () => callsTo('files_search').filter((c) => c.args.query === '~/src/').length;
    await waitFor(() => expect(reads()).toBeGreaterThan(0));
    const before = reads();
    await user.keyboard('{Control>}k{/Control}');
    await screen.findByText('New folder');
    await user.keyboard('{Enter}');
    await screen.findByText('Made untitled folder.');
    await user.keyboard('{Escape}');
    await waitFor(() => expect(reads()).toBeGreaterThan(before));
  });

  /** Until no `files_search` has been asked for a while — past the rows' 80 ms debounce. */
  async function readsSettle(reads: () => number): Promise<number> {
    for (let last = -1; last !== reads(); ) {
      last = reads();
      await new Promise((done) => setTimeout(done, 200));
    }
    return reads();
  }

  // The re-check of the hunt's 12: a move changes the folders the rows list, and only ⌘K's way out
  // was held to read them again. After Move to… they are read again too.
  it('Move to… is followed by its folder read again', async () => {
    fake.actions = [...fake.actions, { id: 'files.moveTo', title: 'Move to…', kind: 'file' }];
    fake.actionResult = { type: 'reveal', view: 'files:moveTo' };
    const user = await renderHub();
    await user.type(field(), '~/src/dibs/');
    await onRow('README.md');
    await user.keyboard('{Control>}k{/Control}');
    await screen.findByText('Move to…');
    await user.keyboard('{Enter}');
    await screen.findByText(/to…/, { selector: '.dibs-files-destination-what' });
    await user.keyboard('{Meta>}{ArrowUp}{/Meta}');
    await onRow('dibs');
    const reads = () => callsTo('files_search').filter((c) => c.args.query === '~/src/').length;
    const before = await readsSettle(reads);
    await user.keyboard('{Enter}');
    await waitFor(() => expect(ops('transfer')).toHaveLength(1));
    await waitFor(() => expect(reads()).toBeGreaterThan(before));
  });

  // The re-check of the hunt's 12: a verb run after its download — Duplicate, Compress — makes a
  // file beside the one downloaded, and the sheet's way out was not held to read the rows again.
  it('a verb run after the download sheet is followed by its folder read again', async () => {
    fake.actions = [...fake.actions, { id: 'files.duplicate', title: 'Duplicate', kind: 'file' }];
    fake.actionResult = { type: 'reveal', view: 'files:download:files.duplicate' };
    const user = await renderHub();
    await user.type(field(), '~/src/dibs/');
    await onRow('README.md');
    await user.keyboard('{Control>}k{/Control}');
    await screen.findByText('Duplicate');
    await user.keyboard('{Enter}');
    await screen.findByText('Download README.md?');
    const reads = () => callsTo('files_search').filter((c) => c.args.query === '~/src/dibs/').length;
    const before = await readsSettle(reads);
    await user.click(screen.getByRole('button', { name: 'Download it' }));
    await waitFor(() => expect(ops('runDownloading')).toEqual([{ op: 'runDownloading', path: README.path, verb: 'files.duplicate' }]));
    await waitFor(() => expect(reads()).toBeGreaterThan(before));
  });

  it('⌘↵ attaches the file and sends nothing; ↵ asks the question about it with its text', async () => {
    fake.settings['ai.enabled'] = true;
    fake.settings['ai.defaultProvider'] = 'anthropic';
    withAiProvider();
    fake.files.attachments[README.path] = 'One field for everything you copied.';
    const user = await renderHub();
    await user.type(field(), '~/src/dibs/');
    await onRow('README.md');
    await user.keyboard('{Meta>}{Enter}{/Meta}');
    expect(within(await chips()).getByText('README.md')).toBeInTheDocument();
    expect(field().value).toBe('');
    expect(callsTo('ask_send')).toHaveLength(0);
    await user.type(field(), 'what is this project?');
    await user.keyboard('{Enter}');
    await waitFor(() => expect(callsTo('ask_send')).toHaveLength(1));
    expect(callsTo('ask_attachment').some((c) => c.args.kind === 'file' && c.args.id === README.path)).toBe(true);
    expect(JSON.stringify(callsTo('ask_send')[0]!.args)).toContain('One field for everything you copied.');
  });

  it('a file on this Mac is read when it is attached, and never with a download', async () => {
    fake.settings['ai.enabled'] = true;
    fake.settings['ai.defaultProvider'] = 'anthropic';
    withAiProvider();
    fake.files.attachments[README.path] = 'One field for everything you copied.';
    const user = await renderHub();
    await user.type(field(), '~/src/dibs/');
    await onRow('README.md');
    await user.keyboard('{Meta>}{Enter}{/Meta}');
    // Read at once — so the chip can say what goes, or that it will not — and only as it is.
    await waitFor(() => expect(fileReads()).toEqual([{ kind: 'file', id: README.path, download: false }]));
    expect(within(await chips()).queryByText(/downloads it/)).toBeNull();
    await user.type(field(), 'what is this project?');
    await user.keyboard('{Enter}');
    await waitFor(() => expect(callsTo('ask_send')).toHaveLength(1));
    expect(fileReads().every((read) => read.download === false)).toBe(true);
    expect(fake.files.downloaded).toEqual([]);
  });

  describe('a file in the cloud, whose contents are not on this Mac', () => {
    const CLOUDY: FileHit = { ...README, cloud: 'OneDrive', dataless: true };

    beforeEach(() => {
      fake.settings['ai.enabled'] = true;
      fake.settings['ai.defaultProvider'] = 'anthropic';
      withAiProvider();
      fake.files.byQuery['~/src/dibs/'] = [CLOUDY, CARGO];
      fake.files.inCloud = [README.path];
      fake.files.attachments[README.path] = 'One field for everything you copied.';
    });

    it('⌘↵ attaches it unread, and the chip says ↵ downloads it — never a refusal', async () => {
      const user = await renderHub();
      await user.type(field(), '~/src/dibs/');
      await onRow('README.md');
      await user.keyboard('{Meta>}{Enter}{/Meta}');
      const attached = await chips();
      expect(within(attached).getByText('README.md')).toBeInTheDocument();
      expect(within(attached).getByText('In OneDrive, not on this Mac — ↵ downloads it to ask.')).toBeInTheDocument();
      expect(attached.querySelector('[data-refused]')).toBeNull();
      // Not read: a read would download it, and nothing has been asked.
      expect(fileReads()).toEqual([]);
      expect(callsTo('ask_send')).toHaveLength(0);
    });

    it('↵ on the question downloads it and sends it with the question', async () => {
      const user = await renderHub();
      await user.type(field(), '~/src/dibs/');
      await onRow('README.md');
      await user.keyboard('{Meta>}{Enter}{/Meta}');
      await chips();
      await user.type(field(), 'what is this project?');
      await user.keyboard('{Enter}');
      await waitFor(() => expect(callsTo('ask_send')).toHaveLength(1));
      expect(fileReads()).toEqual([{ kind: 'file', id: README.path, download: true }]);
      expect(fake.files.downloaded).toEqual([README.path]);
      expect(JSON.stringify(callsTo('ask_send')[0]!.args)).toContain('One field for everything you copied.');
    });

    it('dropping the chip, or ↵ with no question, downloads nothing', async () => {
      const user = await renderHub();
      await user.type(field(), '~/src/dibs/');
      await onRow('README.md');
      await user.keyboard('{Meta>}{Enter}{/Meta}');
      await chips();
      await user.keyboard('{Enter}');
      expect(await screen.findByText(/Type a question — ↵ asks about README.md/)).toBeInTheDocument();
      await user.keyboard('{Escape}');
      await waitFor(() => expect(screen.queryByLabelText('Attached to the question')).toBeNull());
      expect(fileReads()).toEqual([]);
      expect(fake.files.downloaded).toEqual([]);
      expect(callsTo('ask_send')).toHaveLength(0);
    });
  });

  it('Ask about this on a file’s verbs puts it on the card as ⌘↵ does', async () => {
    fake.settings['ai.enabled'] = true;
    fake.settings['ai.defaultProvider'] = 'anthropic';
    withAiProvider();
    fake.files.attachments[README.path] = 'One field for everything you copied.';
    fake.actions = [...fake.actions, { id: 'files.ask', title: 'Ask about this', kind: 'file' }];
    fake.actionResult = { type: 'reveal', view: 'files:ask' };
    const user = await renderHub();
    await user.type(field(), '~/src/dibs/');
    await onRow('README.md');
    await user.keyboard('{Control>}k{/Control}');
    await screen.findByText('Ask about this');
    await user.keyboard('{Enter}');
    expect(within(await chips()).getByText('README.md')).toBeInTheDocument();
    expect(field().value).toBe('');
    expect(callsTo('ask_send')).toHaveLength(0);
  });
});

describe('the Files switch (`files.enabled`)', () => {
  // Review focus 3: Files switched off in Settings while `~/src/` is already in the field. The rows
  // must go on the next render — ↵ on one would open a folder from a feature that is off — and no
  // further `files_search` may be asked, or Spotlight is still being asked by name.
  it('switching files off takes the file rows away from the field already showing them', async () => {
    const user = await renderHub();
    await user.type(field(), '~/src/');
    await onRow('dibs');
    const before = callsTo('files_search').length;
    expect(before).toBeGreaterThan(0);

    act(() => emitMock('settings:changed', { key: 'files.enabled', value: false }));
    await waitFor(() => expect(screen.queryByText('dibs')).toBeNull());
    expect(screen.queryByText('Files')).toBeNull();
    // Past the rows' 80 ms debounce (`useFiles`) on the test's clock, never the wall's (bug class 9).
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
    try {
      fireEvent.change(field(), { target: { value: '~/src/m' } });
      act(() => vi.advanceTimersByTime(1000));
      expect(callsTo('files_search').length).toBe(before);
      // The control: the same clock does drive the debounce, once Files is on again.
      act(() => emitMock('settings:changed', { key: 'files.enabled', value: true }));
      act(() => vi.advanceTimersByTime(1000));
      expect(callsTo('files_search').some((c) => c.args.query === '~/src/m')).toBe(true);
    } finally {
      vi.useRealTimers();
    }
  });

  // Catches the field asking Rust anyway with the switch off from the start: `/` and `~` are then
  // ordinary characters, searched for, with no Files section above the clips.
  it('with files off, typing ~/ asks for no files at all', async () => {
    fake.settings['files.enabled'] = false;
    await renderHub();
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
    try {
      fireEvent.change(field(), { target: { value: '~/s' } });
      act(() => vi.advanceTimersByTime(1000));
      expect(callsTo('files_search')).toEqual([]);
      expect(screen.queryByText('src')).toBeNull();
      // The control, on the same clock: switched on, the same text asks for files.
      act(() => emitMock('settings:changed', { key: 'files.enabled', value: true }));
      act(() => vi.advanceTimersByTime(1000));
      expect(callsTo('files_search').some((c) => c.args.query === '~/s')).toBe(true);
    } finally {
      vi.useRealTimers();
    }
  });
});
