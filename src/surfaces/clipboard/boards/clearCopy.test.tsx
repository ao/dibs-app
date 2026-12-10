/**
 * What the Clear sheet says about boards and snippets (design §3.4): Clear unpinned keeps the clips
 * on boards, and Erase everything empties the boards and keeps their names, the notes and the
 * snippets — hidden ones included, which is why the sheet has to say it. The sentences are
 * `eraseCopy.ts`'s, which a Rust test holds to the constant that decides the erase.
 */
import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { beforeEach, describe, expect, it } from 'vitest';

vi.mock('../../../ipc/client', () => import('../testing'));

import { ClearConfirm } from '../ClearConfirm';
import { defaultFakeSettings, fake, resetFake } from '../testing';
import { CLEAR_KEEPS_BOARD_CLIPS, eraseEverythingKeeps } from './eraseCopy';

beforeEach(() => {
  resetFake();
  fake.settings = defaultFakeSettings();
});

describe('Scenario: the Clear sheet says what happens to boards and snippets', () => {
  it('Given the Clear sheet, Then it says clips on boards are kept; and Erase everything says what it keeps, on both of its steps', async () => {
    render(<ClearConfirm onConfirm={() => {}} onErase={() => {}} onCancel={() => {}} keepDays={7} />);
    expect(document.body.textContent).toContain(CLEAR_KEEPS_BOARD_CLIPS);
    expect(document.querySelector('#dibs-hub-erase-note')?.textContent).toContain(eraseEverythingKeeps());

    fireEvent.click(screen.getByRole('button', { name: /Erase everything now/u }));
    await waitFor(() => expect(screen.getByRole('button', { name: 'Erase for good' })).toBeInTheDocument());
    expect(document.body.textContent).toContain(eraseEverythingKeeps());
  });
});

describe('Scenario: the button that clears pins says it clears boards’ clips too (final hunt nit)', () => {
  it('Given the Clear sheet, Then the pins-included button names the clips on boards — which it takes, and Clear unpinned keeps', () => {
    // `trash::clear_list`: "Keep pinned" keeps the clips on boards; the other choice takes them,
    // and its label said only "pins included".
    render(<ClearConfirm onConfirm={() => {}} onErase={() => {}} onCancel={() => {}} keepDays={7} />);
    expect(screen.getByRole('button', { name: 'Clear everything, pins and board clips included' })).toBeInTheDocument();
  });
});
