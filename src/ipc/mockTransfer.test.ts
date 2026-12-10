/**
 * The harness's import refuses what Rust refuses, so a row that works in `dev:web` is not one the
 * binary turns away. Each refusal here has its Rust twin named beside it.
 */
import { beforeEach, describe, expect, it } from 'vitest';
import type { ImportOutcome } from '@dibs/api';
import { mockTransfer, resetMockTransfer } from './mockTransfer';

beforeEach(() => resetMockTransfer());

describe('the harness’s import', () => {
  it('is refused while capture is paused, as `import::commands::refuse_while_paused` refuses it', () => {
    // Finding F4-2: the pause (the settings safe mode's too) held for every way in but an import.
    expect(() => mockTransfer('import_from', { source: 'maccy', folder: null }, 7, true)).toThrow('paused');
    const done = mockTransfer('import_from', { source: 'maccy', folder: null }, 7, false) as ImportOutcome;
    expect(done.kind).toBe('done');
  });
});
