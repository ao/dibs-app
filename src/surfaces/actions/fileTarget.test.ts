/**
 * The ⌘K panel on a file row: only file verbs, and only those Rust said are for *this* file
 * (`applies_to_file`, asked with `list_actions { filePath }`) — no *Eject* on a PDF.
 */
import { describe, expect, it } from 'vitest';
import { applies } from './ranking';
import { makeAction } from './testing';
import type { ActionTarget } from './types';

const PDF: ActionTarget = { type: 'file', file: { path: '/Users/me/Q3.pdf', title: 'Q3.pdf' } };
const CLIP: ActionTarget = { type: 'none' };

describe('a file as the noun', () => {
  const eject = makeAction({ id: 'files.eject', title: 'Eject', kind: 'file' });
  const pdfText = makeAction({ id: 'files.pdfText', title: 'Copy text from PDF', kind: 'file' });
  const pretty = makeAction({ id: 'json.pretty', title: 'Pretty-print JSON', kind: 'clip' });
  const restart = makeAction({ id: 'system.restart', title: 'Restart', kind: 'global' });

  it('offers file verbs alone — never a clip’s, never the whole Mac’s', () => {
    expect(applies(pdfText, PDF, '')).toBe(true);
    expect(applies(pretty, PDF, '')).toBe(false);
    expect(applies(restart, PDF, '')).toBe(false);
    expect(applies(pdfText, CLIP, '')).toBe(false);
  });

  it('narrows to Rust’s verdict for this file when the panel has it', () => {
    const verdict = new Set(['files.pdfText']);
    expect(applies(pdfText, PDF, '', verdict)).toBe(true);
    expect(applies(eject, PDF, '', verdict)).toBe(false);
    // Without one, every file verb is offered and Rust refuses the wrong one when run.
    expect(applies(eject, PDF, '', null)).toBe(true);
  });
});
