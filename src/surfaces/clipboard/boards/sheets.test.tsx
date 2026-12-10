/**
 * The board sheets and the board chip, held to bug hunt 040's findings:
 *
 * - #4: the ↵ that accepts an input method's conversion, and the ⎋ that closes its candidate
 *   window, are the input method's. On macOS 26.7.1's WebKit both arrive as `keyCode` 229 with
 *   `isComposing` already false (`src/ui/ime.ts`), and a sheet that acted on them made or added to
 *   a board named by half a word, or closed under the candidate window.
 * - #16: the picker keeps its selection in sight.
 * - #17: a long board name does not squeeze the search field to nothing.
 * - (nit) a name is capped as Rust caps it: 64 characters, between graphemes.
 */
import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it } from 'vitest';
import type { BoardSummary } from '@dibs/api/generated/BoardSummary';

vi.mock('../../../ipc/client', () => import('../testing'));

import { resetFake } from '../testing';
import { BoardNameSheet, BoardPicker, capBoardName } from './BoardPicker';

beforeEach(() => resetFake());

const board = (id: string, name: string): BoardSummary => ({ id, name, clipCount: 0, firstPreview: null, updatedAt: '2026-10-29T10:00:00Z' });

/** WebKit's mark on a key the input method took (`CompositionEventKeyCode`). */
const IME = { keyCode: 229, isComposing: false } as const;

describe('Scenario: an input method’s ↵ and ⎋ belong to it, in every board sheet (#4)', () => {
  it('"Add to board…": the ↵ that accepts a conversion makes no board, the ⎋ that closes the candidates keeps the sheet — and a real ↵ does make it', async () => {
    const onCreate = vi.fn(async () => null);
    const onDismiss = vi.fn();
    render(<BoardPicker mode="add" clipIds={['c0']} boards={[]} onCreate={onCreate} onDone={() => {}} onError={() => {}} onDismiss={onDismiss} />);
    const field = screen.getByLabelText('Find a board, or name a new one');
    fireEvent.change(field, { target: { value: 'とうきょう' } });
    fireEvent.keyDown(field, { key: 'Enter', ...IME });
    fireEvent.keyDown(field, { key: 'Escape', ...IME });
    expect(onCreate).not.toHaveBeenCalled();
    expect(onDismiss).not.toHaveBeenCalled();
    // The control: the same keys, not the input method's.
    fireEvent.keyDown(field, { key: 'Enter', keyCode: 13 });
    await waitFor(() => expect(onCreate).toHaveBeenCalledWith('とうきょう'));
  });

  it('Naming a board: the conversion’s ↵ saves nothing, the candidates’ ⎋ keeps the sheet', () => {
    const onSubmit = vi.fn(async () => null);
    const onDismiss = vi.fn();
    render(<BoardNameSheet title="New board" initial="" onSubmit={onSubmit} onDismiss={onDismiss} />);
    const field = screen.getByLabelText('Board name');
    fireEvent.change(field, { target: { value: 'きょう' } });
    fireEvent.keyDown(field, { key: 'Enter', ...IME });
    fireEvent.keyDown(field, { key: 'Escape', ...IME });
    expect(onSubmit).not.toHaveBeenCalled();
    expect(onDismiss).not.toHaveBeenCalled();
    fireEvent.keyDown(field, { key: 'Enter', keyCode: 13 });
    expect(onSubmit).toHaveBeenCalledWith('きょう');
  });
});

describe('Scenario: the picker keeps its selection in sight (#16)', () => {
  const real = Element.prototype.scrollIntoView;
  afterEach(() => {
    Element.prototype.scrollIntoView = real;
  });

  it('When I press ↓ past the visible boards, Then the selected one is scrolled to', () => {
    const scrolledTo: Element[] = [];
    Element.prototype.scrollIntoView = function (this: Element) {
      scrolledTo.push(this);
    };
    const boards = Array.from({ length: 20 }, (_, i) => board(`b${i}`, `Board ${i}`));
    render(<BoardPicker mode="add" clipIds={['c0']} boards={boards} onCreate={async () => null} onDone={() => {}} onError={() => {}} onDismiss={() => {}} />);
    const field = screen.getByLabelText('Find a board, or name a new one');
    for (let i = 0; i < 12; i += 1) fireEvent.keyDown(field, { key: 'ArrowDown' });
    const selected = screen.getAllByRole('option').find((o) => o.getAttribute('aria-selected') === 'true')!;
    expect(selected.textContent).toContain('Board 12');
    expect(scrolledTo.at(-1)).toBe(selected);
  });
});

describe('Scenario: a board’s name is cut as Rust cuts it (nit)', () => {
  const family = '\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}'; // five characters, one grapheme

  it('cuts at 64 characters, between graphemes — not at 64 UTF-16 units, which is 32 emoji', () => {
    expect(capBoardName('a'.repeat(70))).toBe('a'.repeat(64));
    const cut = capBoardName(family.repeat(20));
    expect([...cut].length).toBeLessThanOrEqual(64);
    expect(cut).toBe(family.repeat(12));
    expect(capBoardName('Recipes')).toBe('Recipes');
  });

  it('the name field holds what Rust will keep', () => {
    render(<BoardNameSheet title="New board" initial="" onSubmit={async () => null} onDismiss={() => {}} />);
    const field = screen.getByLabelText('Board name') as HTMLInputElement;
    fireEvent.change(field, { target: { value: family.repeat(20) } });
    expect(field.value).toBe(family.repeat(12));
  });
});

// The stylesheet, read as text — `FooterActions.test.tsx` says why it is read this way.
declare const process: { cwd(): string };
const NODE_FS: string = 'node:fs';
const { readFileSync } = (await import(NODE_FS)) as { readFileSync(path: string, encoding: string): string };
const BOARDS_CSS = readFileSync(`${process.cwd()}/src/surfaces/clipboard/boards/boards.css`, 'utf8');

describe('Scenario: a long board name does not squeeze the field to nothing (#17)', () => {
  it('the Boards chip may shrink, to half the row at most, and its label ends in an ellipsis', () => {
    expect(BOARDS_CSS.length).toBeGreaterThan(500);
    const rule = (selector: string) => {
      const at = BOARDS_CSS.indexOf(`${selector} {`);
      expect(at, `no rule for ${selector}`).toBeGreaterThanOrEqual(0);
      return BOARDS_CSS.slice(at, BOARDS_CSS.indexOf('}', at));
    };
    const chip = rule(".dibs-hub-scopechip[data-scope='boards']");
    expect(chip).toMatch(/flex:\s*0 1 auto/u);
    expect(chip).toMatch(/min-width:\s*0/u);
    expect(chip).toMatch(/max-width:\s*50%/u);
    const label = rule(".dibs-hub-scopechip[data-scope='boards'] .dibs-hub-scopelabel");
    expect(label).toMatch(/text-overflow:\s*ellipsis/u);
    expect(label).toMatch(/overflow:\s*hidden/u);
    expect(label).toMatch(/white-space:\s*nowrap/u);
  });
});
