/**
 * Snippets in the field, as scenarios (design §4, §9) — the real panel over the harness's snippets
 * (`src/ipc/mockSnippets.ts`, seeded `;sig`, `;greet {input:Name}`, `;today {date}` and a hidden
 * `;pw`).
 *
 * What Rust decides — the grammar, the filling-in, the hidden flag's reads — is asserted in
 * `src-tauri/src/snippets/` and `store/snippets.rs`. These hold what the field does: which keys make
 * the chip, which rows a text draws, and what ↵ sends — an id and the answers, never the text.
 */
import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type { UserEvent } from '@testing-library/user-event';
import type { Clip } from '@dibs/api';
import { beforeEach, describe, expect, it } from 'vitest';

vi.mock('../../../ipc/client', () => import('../testing'));

import { ClipboardSurface } from '../ClipboardSurface';
import { invalidateProviderCatalogue } from '../../ask/providerCatalogue';
import { mockSnippets, snippetDeliveries } from '../../../ipc/mockSnippets';
import { callsTo, defaultFakeSettings, emitMock, fake, fakeVaultStatus, holdCommand, invoke as invokeFake, makeClip, resetFake, withAiProvider } from '../testing';

beforeEach(() => {
  resetFake();
  fake.settings = defaultFakeSettings();
  invalidateProviderCatalogue();
});

const CLIPS: Clip[] = [makeClip({ id: 'one', previewText: 'first clip' }), makeClip({ id: 'two', previewText: 'second clip' })];

async function renderHub(): Promise<UserEvent> {
  fake.clips = CLIPS.map((clip) => ({ ...clip }));
  const user = userEvent.setup();
  render(<ClipboardSurface />);
  await waitFor(() => expect(callsTo('list_clips').length).toBeGreaterThan(0));
  await screen.findAllByRole('option');
  return user;
}

const field = () => document.querySelector<HTMLInputElement>('input.dibs-search')!;
const chip = () => document.querySelector('.dibs-hub-scopechip .dibs-hub-scopelabel')?.textContent ?? null;
const rowTitles = () => screen.queryAllByRole('option').map((row) => row.textContent ?? '');
const toast = () => document.querySelector('.dibs-toast')?.textContent ?? '';

async function snippetsChip(user: UserEvent, text = ''): Promise<void> {
  await user.type(field(), ';');
  expect(chip()).toBe('Snippets');
  if (text !== '') await user.type(field(), text);
  await waitFor(() => expect(document.querySelector('[data-type="snippet"]')).not.toBeNull());
}

describe('Scenario: `;` alone lists the snippets, and ↵ pastes one', () => {
  it('Given four snippets, When I type ";", Then the chip is Snippets and every snippet is a row, with "New snippet…" last', async () => {
    const user = await renderHub();
    await snippetsChip(user);
    const titles = rowTitles();
    expect(titles.filter((t) => /^;?(sig|greet|today|pw)/u.test(t.replace(/^;/u, '')))).toHaveLength(4);
    expect(titles.at(-1)).toContain('New snippet…');
  });

  it('When I type "sig" in the chip and press ↵, Then Rust is asked to paste ;sig with no answers — the text never crosses', async () => {
    const user = await renderHub();
    await snippetsChip(user, 'sig');
    await waitFor(() => expect(rowTitles()[0]).toContain('sig'));
    await user.keyboard('{Enter}');
    await waitFor(() => expect(callsTo('snippet_paste')).toHaveLength(1));
    const sent = callsTo('snippet_paste')[0]!.args;
    expect(sent.answers).toEqual([]);
    expect(JSON.stringify(sent)).not.toContain('Best');
  });
});

describe('Scenario: `;name text` fills the snippet’s question', () => {
  it('When I type ";greet Sam Smith" and press ↵, Then it is pasted with Name = "Sam Smith" and no sheet asks', async () => {
    const user = await renderHub();
    await snippetsChip(user, 'greet Sam Smith');
    await waitFor(() => expect(rowTitles()[0]).toContain('Sam Smith'));
    await user.keyboard('{Enter}');
    await waitFor(() => expect(callsTo('snippet_paste')).toHaveLength(1));
    expect(callsTo('snippet_paste')[0]!.args.answers).toEqual([{ label: 'Name', value: 'Sam Smith' }]);
  });

  it('When I type ";greet" and press ↵, Then a sheet asks for Name; ↵ there pastes it, and ⎋ instead pastes nothing', async () => {
    const user = await renderHub();
    await snippetsChip(user, 'greet');
    await waitFor(() => expect(rowTitles()[0]).toContain('greet'));
    await user.keyboard('{Enter}');
    const name = await screen.findByLabelText('Name');
    await waitFor(() => expect(name).toHaveFocus());
    await user.keyboard('{Escape}');
    await waitFor(() => expect(screen.queryByLabelText('Name')).toBeNull());
    expect(callsTo('snippet_paste')).toHaveLength(0);

    await user.keyboard('{Enter}');
    const again = await screen.findByLabelText('Name');
    await user.type(again, 'Ana');
    await user.keyboard('{Enter}');
    await waitFor(() => expect(callsTo('snippet_paste')).toHaveLength(1));
    expect(callsTo('snippet_paste')[0]!.args.answers).toEqual([{ label: 'Name', value: 'Ana' }]);
  });
});

describe('Scenario: a name no snippet has is offered as a new one', () => {
  it('When I type ";addr" and press ↵ on "New snippet ;addr", Then the editor opens with the name filled in', async () => {
    const user = await renderHub();
    await snippetsChip(user, 'addr');
    await waitFor(() => expect(rowTitles().at(-1)).toContain('New snippet'));
    // The offer is the only row: ↵ takes it.
    await user.keyboard('{Enter}');
    const name = await screen.findByLabelText('Snippet name');
    expect((name as HTMLInputElement).value).toBe('addr');
    expect(screen.getByLabelText('Snippet text')).toBeInTheDocument();
  });
});

describe('Scenario: a pasted `;sig` is a search', () => {
  it('When ";sig" is pasted into the field, Then no chip is made and the history is searched for it', async () => {
    await renderHub();
    const input = field();
    act(() => {
      fireEvent.paste(input, { clipboardData: { getData: () => ';sig' } });
    });
    act(() => {
      fireEvent.change(input, { target: { value: ';sig' } });
    });
    expect(chip()).toBeNull();
    await waitFor(() => expect(callsTo('list_clips').some((c) => c.args.query === ';sig')).toBe(true));
  });

  it('And `;` typed inside another chip is that chip’s text', async () => {
    const user = await renderHub();
    await user.type(field(), '@notes ');
    expect(chip()).toBe('Notes');
    await user.type(field(), ';');
    expect(chip()).toBe('Notes');
    expect(field().value).toBe(';');
  });
});

describe('Scenario: a hidden snippet shows its name only, and still pastes', () => {
  it('When I type ";pw", Then its row says hidden and draws none of its text, and ↵ pastes it', async () => {
    const user = await renderHub();
    await snippetsChip(user, 'pw');
    await waitFor(() => expect(rowTitles()[0]).toContain('pw'));
    expect(rowTitles()[0]).toContain('hidden');
    expect(document.body.textContent).not.toContain('battery staple');
    await user.keyboard('{Enter}');
    await waitFor(() => expect(callsTo('snippet_paste')).toHaveLength(1));
  });

  it('retries the visible erase after a failed attempt instead of leaving its button dead', async () => {
    const user = await renderHub();
    await snippetsChip(user, 'pw');
    await waitFor(() => expect(rowTitles()[0]).toContain('pw'));
    await user.keyboard('{Alt>}{Backspace}{/Alt}');
    const erase = await screen.findByRole('button', { name: 'Erase' });
    fake.failures.set('snippet_delete', 'the snippet store is busy');

    await user.click(erase);
    await waitFor(() => expect(toast()).toContain('the snippet store is busy'));
    fake.failures.delete('snippet_delete');
    await user.click(erase);

    await waitFor(() => expect(callsTo('snippet_delete')).toHaveLength(2));
    await waitFor(() => expect(screen.queryByRole('button', { name: 'Erase' })).toBeNull());
  });
});

describe('Scenario: ⌥⌫ deletes a snippet and ⌘Z brings it back', () => {
  it('When I press ⌥⌫ on ;sig, Then it goes with a toast naming ⌘Z, and ⌘Z puts it back', async () => {
    const user = await renderHub();
    await snippetsChip(user, 'sig');
    await waitFor(() => expect(rowTitles()[0]).toContain('sig'));
    await user.keyboard('{Alt>}{Backspace}{/Alt}');
    await waitFor(() => expect(toast()).toContain('Deleted ;sig'));
    await waitFor(() => expect(callsTo('snippet_delete')).toHaveLength(1));
    await user.keyboard('{Meta>}z{/Meta}');
    await waitFor(() => expect(callsTo('snippet_undo_delete')).toHaveLength(1));
    await waitFor(() => expect(toast()).toContain(';sig is back'));
  });
});

describe('Scenario: what is typed under `;` is never asked', () => {
  it('Given Ask AI is on, When I type ";greet hunter2" and press ⌘↵, Then nothing goes to a provider and the toast says what ↵ does', async () => {
    fake.settings['ai.enabled'] = true;
    fake.settings['ai.defaultProvider'] = 'anthropic';
    withAiProvider();
    const user = await renderHub();
    await snippetsChip(user, 'greet hunter2');
    await waitFor(() => expect(rowTitles()[0]).toContain('hunter2'));
    expect(document.body.textContent).not.toContain('⌘↵ ask AI');
    await user.keyboard('{Meta>}{Enter}{/Meta}');
    // Long enough for a send to have gone, had ⌘↵ asked: the field's own ⌘↵ sends at once.
    await new Promise((done) => setTimeout(done, 300));
    expect(callsTo('ask_send')).toHaveLength(0);
    expect(toast()).toContain('↵ pastes');
    expect(callsTo('snippet_paste')).toHaveLength(0);
  });
});

describe('Scenario: a hidden snippet’s question does not show its default', () => {
  it('Given a hidden ;pin with {input:Card=4821}, When I press ↵ on it, Then the field is empty, nothing on screen says 4821, and ↵ pastes the default', async () => {
    const made = mockSnippets('snippet_create', { name: 'pin', body: 'PIN {input:Card=4821}' }, { clips: () => [] }) as { id: string };
    mockSnippets('snippet_set_secret', { id: made.id, secret: true }, { clips: () => [] });
    const user = await renderHub();
    await snippetsChip(user, 'pin');
    await waitFor(() => expect(rowTitles()[0]).toContain('pin'));
    await user.keyboard('{Enter}');
    const card = (await screen.findByLabelText('Card')) as HTMLInputElement;
    expect(card.value).toBe('');
    expect(document.body.textContent).not.toContain('4821');
    await user.keyboard('{Enter}');
    await waitFor(() => expect(callsTo('snippet_paste')).toHaveLength(1));
    expect(callsTo('snippet_paste')[0]!.args.answers).toEqual([{ label: 'Card', value: '' }]);
    expect(snippetDeliveries.at(-1)?.text).toBe('PIN 4821');
  });
});

describe('Scenario: an edit made just before hiding a snippet is kept', () => {
  it('When I edit ;sig and press ⌥S at once, Then the edit is written before the snippet is hidden, and shown again it is there', async () => {
    const user = await renderHub();
    await snippetsChip(user, 'sig');
    await waitFor(() => expect(rowTitles()[0]).toContain('sig'));
    await user.keyboard('{ArrowRight}');
    const body = (await screen.findByLabelText('Snippet text')) as HTMLTextAreaElement;
    await waitFor(() => expect(body.value).toBe('Best,\nSam'));

    // The write of the body lands late — as an IPC call does when the other is quicker.
    const release = holdCommand('snippet_update');
    await user.type(body, ' — edited');
    await user.keyboard('{Alt>}s{/Alt}');
    // Hiding waits for the edit: a hidden snippet's body cannot be written from an editor that
    // never has it, so a hide that went first dropped the edit without a word.
    expect(callsTo('snippet_set_secret')).toHaveLength(0);
    release();
    await waitFor(() => expect(callsTo('snippet_set_secret')).toHaveLength(1));
    await waitFor(() => expect(screen.queryByLabelText('Snippet text')).toBeNull());

    await user.click(screen.getByLabelText('Snippet name'));
    await user.keyboard('{Alt>}s{/Alt}');
    const shown = (await screen.findByLabelText('Snippet text')) as HTMLTextAreaElement;
    await waitFor(() => expect(shown.value).toBe('Best,\nSam — edited'));
  });
});

describe('Scenario: the footer says what the keys do on a snippet', () => {
  it('On ;sig it says ↵ paste, → edit, ⌥⌫ delete — and not → actions, which a snippet has none of', async () => {
    const user = await renderHub();
    await snippetsChip(user, 'sig');
    await waitFor(() => expect(rowTitles()[0]).toContain('sig'));
    const hints = [...document.querySelectorAll('.dibs-hub-footer .dibs-hub-hint')].map((h) => (h.textContent ?? '').replace(/\s+/gu, ' ').trim());
    expect(hints).toEqual(expect.arrayContaining(['↵ paste', '→ edit', '⌥⌫ delete']));
    expect(hints).not.toContain('→ actions');
  });
});

// ── Bug hunt 040 (boards & snippets), the fixes ────────────────────────────────────────────

const settle = () => act(() => new Promise((done) => setTimeout(done, 60)));

/** A snippet made in the harness before the panel opens; hidden when `secret`. */
function seedSnippet(name: string, body: string, secret = false): string {
  const deps = { clips: () => fake.clips };
  const made = mockSnippets('snippet_create', { name, body }, deps) as { id: string };
  if (secret) mockSnippets('snippet_set_secret', { id: made.id, secret: true }, deps);
  return made.id;
}

describe('Scenario: while the field holds `name text`, ⌥⌫ and → are the field’s (#3)', () => {
  it('Given a hidden ;pin with a question, When I type ";pin dear friend" and press ⌥⌫ and →, Then no snippet is deleted and no editor opens', async () => {
    seedSnippet('pin', 'PIN {input:Who}', true);
    const user = await renderHub();
    await snippetsChip(user, 'pin dear friend');
    await waitFor(() => expect(rowTitles()[0]).toContain('pin'));
    await user.keyboard('{Alt>}{Backspace}{/Alt}');
    await user.keyboard('{ArrowRight}');
    await settle();
    expect(callsTo('snippet_delete')).toHaveLength(0);
    expect(screen.queryByLabelText('Snippet name')).toBeNull();
    expect(screen.queryByRole('dialog')).toBeNull();
  });

  it('Given hidden ;pw, When I press ⌥⌫ on it, Then it asks first — Cancel erases nothing, Erase erases it', async () => {
    const user = await renderHub();
    await snippetsChip(user, 'pw');
    await waitFor(() => expect(rowTitles()[0]).toContain('pw'));
    await user.keyboard('{Alt>}{Backspace}{/Alt}');
    const dialog = await screen.findByRole('dialog');
    expect(dialog.textContent).toContain('⌘Z cannot bring it back');
    expect(callsTo('snippet_delete')).toHaveLength(0);
    // It opens on Cancel: a second ⌥⌫ or a stray ↵ erases nothing.
    expect(screen.getByRole('button', { name: 'Cancel' })).toHaveFocus();
    await user.keyboard('{Enter}');
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    expect(callsTo('snippet_delete')).toHaveLength(0);

    await user.keyboard('{Alt>}{Backspace}{/Alt}');
    await user.click(await screen.findByRole('button', { name: 'Erase' }));
    await waitFor(() => expect(callsTo('snippet_delete')).toHaveLength(1));
    await waitFor(() => expect(toast()).toContain('Erased ;pw'));
  });
});

describe('Scenario: under `;`, what is typed is searched nowhere else (#8)', () => {
  it('Given the vault, meaning search and Ask on, When I type ";greet Sam Smith", Then no All source is asked for any of it', async () => {
    fake.settings['recall.semantic'] = true;
    fake.settings['ai.enabled'] = true;
    fake.vault.status = fakeVaultStatus();
    withAiProvider();
    const user = await renderHub();
    await snippetsChip(user, 'greet Sam Smith');
    await waitFor(() => expect(rowTitles()[0]).toContain('Sam Smith'));
    await settle();
    await settle();
    const leaked = fake.calls.filter((c) => !c.cmd.startsWith('snippet') && /greet|Sam|Smith/u.test(JSON.stringify(c.args)));
    expect(leaked.map((c) => c.cmd)).toEqual([]);
  });
});

describe('Scenario: a paste refused after the copy says "Copied — press ⌘V" (#10)', () => {
  it('Given no Accessibility grant, When I paste ;sig, Then the toast says it is copied, not a red failure, and the sheet closes', async () => {
    fake.failures.set('snippet_paste', 'accessibility permission not granted');
    const user = await renderHub();
    await snippetsChip(user, 'sig');
    await waitFor(() => expect(rowTitles()[0]).toContain('sig'));
    await user.keyboard('{Enter}');
    await waitFor(() => expect(toast()).toContain('Copied'));
    expect(document.querySelector('.dibs-toast')?.getAttribute('data-variant')).not.toBe('error');
  });
});

describe('Scenario: ⌘Z under `;` follows the field, and reaches every snippet the window holds (#12, final #5)', () => {
  it('When I delete ;sig and type, Then ⌘Z is the field’s own; and with no deleted snippet left in the window, ⌘Z is the panel’s', async () => {
    const user = await renderHub();
    await snippetsChip(user, 'sig');
    await waitFor(() => expect(rowTitles()[0]).toContain('sig'));
    await user.keyboard('{Alt>}{Backspace}{/Alt}');
    await waitFor(() => expect(toast()).toContain('Deleted ;sig'));
    await user.type(field(), 'x');
    await user.keyboard('{Meta>}z{/Meta}');
    await settle();
    expect(callsTo('snippet_undo_delete')).toHaveLength(0);

    await user.clear(field());
    await user.keyboard('{Meta>}z{/Meta}');
    await waitFor(() => expect(callsTo('snippet_undo_delete')).toHaveLength(1));
    await user.keyboard('{Meta>}z{/Meta}');
    await waitFor(() => expect(callsTo('undo_delete')).toHaveLength(1));
    expect(callsTo('snippet_undo_delete')).toHaveLength(1);
  });
});

describe('Scenario: ⇥ completes the name and keeps the answer typed after it (#13)', () => {
  it('When I type ";greet Sam" and press ⇥, Then the field still reads "greet Sam"', async () => {
    const user = await renderHub();
    await snippetsChip(user, 'GREET Sam');
    await waitFor(() => expect(rowTitles()[0]).toContain('Sam'));
    await user.keyboard('{Tab}');
    expect(field().value).toBe('greet Sam');
  });
});

describe('Scenario: `;name text` splits at an ideographic space too (#14)', () => {
  it('When an input method types ";greet　さくら", Then さくら answers greet’s question', async () => {
    const user = await renderHub();
    await snippetsChip(user, 'greet　さくら');
    await waitFor(() => expect(rowTitles()[0]).toContain('さくら'));
    await user.keyboard('{Enter}');
    await waitFor(() => expect(callsTo('snippet_paste')).toHaveLength(1));
    expect(callsTo('snippet_paste')[0]!.args.answers).toEqual([{ label: 'Name', value: 'さくら' }]);
  });
});

describe('Scenario: "New snippet from clip…" opens `;` with a fresh field (#15)', () => {
  it('Given "first" typed in All, When I run the verb on a clip, Then the chip is Snippets and the field is empty', async () => {
    fake.actions = [...fake.actions, { id: 'snippet.fromClip', title: 'New snippet from clip…', kind: 'clip' }];
    fake.actionResult = { type: 'reveal', view: 'snippets:new-from-clip' };
    const user = await renderHub();
    await user.type(field(), 'first');
    await waitFor(() => expect(rowTitles()[0]).toContain('first clip'));
    await user.keyboard('{ArrowRight}');
    const panel = await waitFor(() => {
      const open = document.querySelector<HTMLElement>('.dibs-actions-root[data-variant="overlay"]');
      expect(open).not.toBeNull();
      return open!;
    });
    await within(panel).findByText('New snippet from clip…');
    const verbs = within(panel).getAllByRole('option');
    const at = verbs.findIndex((o) => (o.textContent ?? '').includes('New snippet from clip…'));
    for (let i = 0; i < at; i += 1) await user.keyboard('{ArrowDown}');
    await user.keyboard('{Enter}');
    await screen.findByLabelText('Snippet name');
    expect(chip()).toBe('Snippets');
    expect(field().value).toBe('');
  });
});

describe('Scenario: a new snippet’s text is never thrown away without a word (#9)', () => {
  it('When I type a body with no name and press ⎋, Then the editor stays and says why — and a second ⎋ closes it', async () => {
    const user = await renderHub();
    await snippetsChip(user);
    // "New snippet…" is the last row.
    const last = rowTitles().length - 1;
    for (let i = 0; i < last; i += 1) await user.keyboard('{ArrowDown}');
    await user.keyboard('{Enter}');
    const name = await screen.findByLabelText('Snippet name');
    await waitFor(() => expect(name).toHaveFocus());
    await user.click(screen.getByLabelText('Snippet text'));
    await user.keyboard('Dear team,');
    await user.keyboard('{Escape}');
    await settle();
    expect(screen.queryByLabelText('Snippet text')).not.toBeNull();
    expect(screen.getByRole('alert').textContent).toContain('Name it to keep what you typed');
    expect((screen.getByLabelText('Snippet text') as HTMLTextAreaElement).value).toBe('Dear team,');
    await user.keyboard('{Escape}');
    await waitFor(() => expect(screen.queryByLabelText('Snippet text')).toBeNull());
    expect(callsTo('snippet_create')).toHaveLength(0);
  });

  it('When I name a new snippet with a taken name and press Done, Then it stays and says who has the name', async () => {
    const user = await renderHub();
    await snippetsChip(user, 'fresh');
    await waitFor(() => expect(rowTitles().at(-1)).toContain('New snippet'));
    await user.keyboard('{Enter}');
    const name = (await screen.findByLabelText('Snippet name')) as HTMLInputElement;
    await user.click(screen.getByLabelText('Snippet text'));
    await user.keyboard('Kind regards');
    await user.clear(name);
    await user.type(name, 'sig');
    await user.click(screen.getByRole('button', { name: 'Done' }));
    await waitFor(() => expect(screen.getByRole('alert').textContent).toContain('Taken by ;sig'));
    expect((screen.getByLabelText('Snippet text') as HTMLTextAreaElement).value).toBe('Kind regards');
  });

  it('When the name is written while I type the body, Then what I typed since is kept', async () => {
    const user = await renderHub();
    await snippetsChip(user, 'sig');
    await waitFor(() => expect(rowTitles()[0]).toContain('sig'));
    await user.keyboard('{Alt>}r{/Alt}');
    const name = (await screen.findByLabelText('Snippet name')) as HTMLInputElement;
    const body = screen.getByLabelText('Snippet text') as HTMLTextAreaElement;
    await waitFor(() => expect(body.value).toBe('Best,\nSam'));
    const release = holdCommand('snippet_update');
    await user.clear(name);
    await user.type(name, 'signoff');
    await user.keyboard('{Enter}');
    await user.type(body, ' — typed while the name was saving');
    release();
    await waitFor(() => expect(callsTo('snippet_update').some((c) => c.args.name === 'signoff')).toBe(true));
    await settle();
    expect(body.value).toBe('Best,\nSam — typed while the name was saving');
  });
});

// ── Re-check of bug hunt 040's fixes ───────────────────────────────────────────────────────

describe('Scenario: ⌘Z under `;` reaches a snippet deleted in an earlier opening of the panel (final #5)', () => {
  it('Given ;sig deleted, When the panel is hidden and opened again, Then ⌘Z under `;` still brings it back — the window holds it, and the Storage tooltip promises ⌘Z until then', async () => {
    const user = await renderHub();
    await snippetsChip(user, 'sig');
    await waitFor(() => expect(rowTitles()[0]).toContain('sig'));
    await user.keyboard('{Alt>}{Backspace}{/Alt}');
    await waitFor(() => expect(toast()).toContain('Deleted ;sig'));
    act(() => emitMock('surface:hidden', { surface: 'clipboard' }));
    act(() => emitMock('surface:shown', { surface: 'clipboard' }));
    await settle();
    if (chip() !== 'Snippets') await snippetsChip(user);
    await waitFor(() => expect(field().value).toBe(''));
    await user.click(field());
    await user.keyboard('{Meta>}z{/Meta}');
    await waitFor(() => expect(callsTo('snippet_undo_delete')).toHaveLength(1));
    await waitFor(() => expect(toast()).toContain(';sig is back'));
    expect(callsTo('undo_delete')).toHaveLength(0);
  });
});

describe('Scenario (re-check): ⌘Z under `;` with nothing of its own to put back is the panel’s (#12)', () => {
  it('Given a clip deleted in All, When I type ";" and press ⌘Z, Then the clip comes back', async () => {
    const user = await renderHub();
    await user.click(field());
    await user.keyboard('{Alt>}{Backspace}{/Alt}');
    await waitFor(() => expect(callsTo('delete_clip')).toHaveLength(1));
    await waitFor(() => expect(toast()).toContain('⌘Z puts it back'));
    await snippetsChip(user);
    await user.keyboard('{Meta>}z{/Meta}');
    await waitFor(() => expect(callsTo('undo_delete')).toHaveLength(1));
    expect(callsTo('snippet_undo_delete')).toHaveLength(0);
  });
});

describe('Scenario: an erase reaches the `;` list on screen (final #7)', () => {
  it('Given `;` open on its snippets, When everything is erased, Then no snippet is listed and ⌘Z brings none back', async () => {
    // Final hunt 040 #7: `;` read its snippets only when the chip came on, so after Erase
    // everything — which takes the snippets (owner ruling 3) — the list went on showing them, and
    // ⌘Z, counting this session's deletes, still offered to put one back.
    const user = await renderHub();
    await snippetsChip(user, 'gre');
    await waitFor(() => expect(rowTitles()[0]).toContain('greet'));
    await user.keyboard('{Alt>}{Backspace}{/Alt}');
    await waitFor(() => expect(toast()).toContain('Deleted ;greet'));
    await user.clear(field());
    await waitFor(() => expect(rowTitles().some((t) => t.includes('sig'))).toBe(true));
    await act(async () => {
      await invokeFake('erase_history', {});
    });
    act(() => emitMock('history:cleared', null));
    await waitFor(() => expect(rowTitles().some((t) => t.includes('sig'))).toBe(false));
    await user.keyboard('{Meta>}z{/Meta}');
    await waitFor(() => expect(callsTo('undo_delete')).toHaveLength(1));
    expect(callsTo('snippet_undo_delete')).toHaveLength(0);
  });
});

describe('Scenario: ⌘K on a snippet says what does work (final hunt nit)', () => {
  it('When I press ⌘K on ;sig, Then a toast says a snippet has no ⌘K verbs, and what ↵ and ⌘E do', async () => {
    // A key that silently does nothing is AGENTS.md §1.1's dead control: ⌘K opens the verbs on a
    // clip, an app and a file, and on a snippet it did nothing at all. (`CmdOrCtrl+K` is ⌃K under
    // jsdom, which reports no Mac — AGENTS.md §2.)
    const user = await renderHub();
    await snippetsChip(user, 'sig');
    await waitFor(() => expect(rowTitles()[0]).toContain('sig'));
    await user.keyboard('{Control>}k{/Control}');
    // Named by the chord it is bound to (`hotkey.actions`), which jsdom prints as ⌃K.
    await waitFor(() => expect(toast()).toMatch(/has no \S+ verbs/u));
    expect(toast()).toContain('⌘E edits it');
  });

  it('When I press ⌘K on "New snippet ;zz", Then nothing says ↵ pastes it or ⌘E edits it — there is nothing to paste yet', async () => {
    // The toast above is a snippet's. On the row that makes one it was false: ↵ there opens the
    // editor for a new snippet, and ⌘E does nothing (recheck of ff1).
    const user = await renderHub();
    await snippetsChip(user, 'zz');
    await waitFor(() => expect(rowTitles()[0]).toContain('New snippet'));
    await user.keyboard('{Control>}k{/Control}');
    expect(toast()).not.toMatch(/verbs|pastes it|edits it/u);
  });
});
