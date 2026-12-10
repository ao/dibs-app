/**
 * The snippet sheets and an input method (bug hunt 040 #4): the ↵ that accepts a conversion and the
 * ⎋ that closes the candidate window arrive, on macOS 26.7.1's WebKit, as `keyCode` 229 with
 * `isComposing` already false (`src/ui/ime.ts`). They are the input method's: pasted, an answer
 * was half a word; committed, a name was; and the ⎋ closed the sheet.
 */
import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { beforeEach, describe, expect, it } from 'vitest';
import type { SnippetSummary } from '@dibs/api/generated/SnippetSummary';

vi.mock('../../../ipc/client', () => import('../testing'));

import { callsTo, resetFake } from '../testing';
import { SnippetEditor } from './SnippetEditor';
import { SnippetInputs } from './SnippetInputs';

beforeEach(() => resetFake());

const IME = { keyCode: 229, isComposing: false } as const;

const GREET: SnippetSummary = {
  id: 'snippet-2',
  name: 'greet',
  preview: 'Hi {input:Name}, thanks for getting in touch.',
  secret: false,
  inputs: [{ label: 'Name', default: null }],
  blocked: false,
  usedAt: null,
  useCount: 0,
};

describe('Scenario: an input method’s ↵ and ⎋ belong to it, in every snippet sheet (#4)', () => {
  it('The questions: the conversion’s ↵ pastes nothing, the candidates’ ⎋ keeps the sheet — and a real ↵ pastes', () => {
    const onPaste = vi.fn();
    const onDismiss = vi.fn();
    render(<SnippetInputs summary={GREET} first={null} onPaste={onPaste} onCopy={() => {}} onDismiss={onDismiss} />);
    const field = screen.getByLabelText('Name');
    fireEvent.change(field, { target: { value: 'さく' } });
    fireEvent.keyDown(field, { key: 'Enter', ...IME });
    fireEvent.keyDown(field, { key: 'Escape', ...IME });
    expect(onPaste).not.toHaveBeenCalled();
    expect(onDismiss).not.toHaveBeenCalled();
    fireEvent.keyDown(field, { key: 'Enter', keyCode: 13 });
    expect(onPaste).toHaveBeenCalledWith([{ label: 'Name', value: 'さく' }]);
  });

  it('The editor: the conversion’s ↵ commits no name, the candidates’ ⎋ closes nothing — and a real ⎋ does close it', async () => {
    const onClose = vi.fn();
    render(<SnippetEditor id={null} initialName="" focus="name" onClose={onClose} notify={() => {}} />);
    const name = screen.getByLabelText('Snippet name');
    fireEvent.change(name, { target: { value: 'あい' } });
    fireEvent.keyDown(name, { key: 'Enter', ...IME });
    fireEvent.keyDown(name, { key: 'Escape', ...IME });
    const body = screen.getByLabelText('Snippet text');
    fireEvent.keyDown(body, { key: 'Escape', ...IME });
    await new Promise((done) => setTimeout(done, 30));
    expect(callsTo('snippet_create')).toHaveLength(0);
    expect(onClose).not.toHaveBeenCalled();
    fireEvent.change(name, { target: { value: '' } });
    fireEvent.keyDown(name, { key: 'Escape', keyCode: 27 });
    await waitFor(() => expect(onClose).toHaveBeenCalledTimes(1));
  });
});
