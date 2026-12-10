/**
 * The clip "Ask AI about this" handed over is cited on its answer by Rust, as a card
 * (`ipc::commands`'s `CitingHanded`; the UI re-check, #25): the model is no longer shown its id, so
 * it cannot write the link itself. The card is drawn as a look-up's is, and opens the clip.
 */
import { fireEvent, render, screen } from '@testing-library/react';
import type { ToolCard } from '@dibs/api';
import { describe, expect, it, vi } from 'vitest';
import { ToolCards } from './ToolCards';
import { CLIP_LINK } from './links';

const HANDED: ToolCard = {
  callId: 'handed',
  tool: 'handed_clip',
  policy: 'auto',
  phase: 'done',
  summary: 'Asked about “Deploy notes”',
  items: [{ cite: `${CLIP_LINK}c7`, label: 'Deploy notes', detail: 'Notes' }],
};

describe('the handed clip’s card on an answer', () => {
  it('names the clip, with the context chip’s glyph, and opens it', () => {
    const onCite = vi.fn();
    render(<ToolCards cards={[HANDED]} onCite={onCite} />);
    const line = screen.getByRole('button', { name: /Asked about “Deploy notes”/ });
    expect(line).toHaveTextContent('⌗');
    fireEvent.click(line);
    fireEvent.click(screen.getByRole('button', { name: /Deploy notes\s*Notes/ }));
    expect(onCite).toHaveBeenCalledWith({ kind: 'clip', id: 'c7' });
  });
});
