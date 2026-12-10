/**
 * One answer the renderer cannot draw shows as its own plain text, and the thread goes on.
 *
 * `Thread` had no boundary, so a Markdown or HTML render error in one answer unmounted the
 * whole window — every earlier answer, the composer, the clip list behind the tab.
 */
import { render, screen } from '@testing-library/react';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';

vi.mock('./Markdown', () => ({
  Markdown: ({ source }: { source: string }) => {
    if (source.includes('trips the renderer')) throw new Error('the renderer tripped');
    return <p>{source}</p>;
  },
}));

import { Thread } from './Thread';
import type { ThreadTurn } from './useAsk';

beforeEach(() => {
  vi.spyOn(console, 'error').mockImplementation(() => {});
});

afterEach(() => {
  vi.restoreAllMocks();
});

it('shows an answer that could not be formatted as its own text, and keeps the others', () => {
  const turns: ThreadTurn[] = [
    { id: 'u1', role: 'user', content: 'first question' },
    { id: 'a1', role: 'assistant', content: 'an answer that formats' },
    { id: 'u2', role: 'user', content: 'second question' },
    { id: 'a2', role: 'assistant', content: 'an answer that trips the renderer' },
  ];
  render(<Thread turns={turns} streaming={false} />);

  expect(screen.getByText('an answer that formats')).toBeInTheDocument();
  expect(screen.getByText('an answer that trips the renderer')).toBeInTheDocument();
  expect(screen.getByText('Shown as plain text: it could not be formatted.')).toBeInTheDocument();
  expect(screen.getByText('second question')).toBeInTheDocument();
});
