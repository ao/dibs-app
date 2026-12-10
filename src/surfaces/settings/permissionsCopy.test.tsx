/**
 * The Permissions pane's closing paragraph is a privacy statement, so every clause is checked
 * against what 0.4.0 does (final hunt 040, upgrade #8): sync sends the history to the sync folder
 * once another Mac joins, and Dibs reads the disk well beyond its own database — Files, the
 * vault, the sync folder. "Nothing you copy leaves this Mac unless you turn on Ask AI" and "No disk
 * access beyond its own database" were both false.
 */
import { render, screen } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';

vi.mock('../../ipc/client', () => import('../clipboard/testing'));

import { PermissionsPane } from './PermissionsPane';

describe('the closing paragraph', () => {
  it('names every way what you copy leaves this Mac, and every other request — and no false limit', async () => {
    render(<PermissionsPane />);
    const paragraph = (await screen.findByText(/What you copy leaves this Mac only if/u)).textContent ?? '';
    expect(paragraph).toContain('Ask AI with an online provider');
    // Either way round: this Mac sends once it joins another's sync, too (the re-check's #21).
    expect(paragraph).toContain('once it syncs with another of your Macs');
    expect(paragraph).toContain('encrypted');
    expect(paragraph).toContain('update check');
    expect(paragraph).toContain('live answers');
    expect(paragraph).not.toContain('No disk access beyond its own database');
    expect(paragraph).not.toContain('Nothing you copy leaves this Mac unless you turn on Ask');
  });

  it('names what setting sync up asks macOS for, for any provider and not iCloud Drive alone', async () => {
    // "Anything else" listed every prompt but sync's: the Keychain for its key, and the folder chosen
    // in the picker — iCloud Drive's or any other provider's (the final hunt's copy; FX-P).
    render(<PermissionsPane />);
    const paragraph = (await screen.findByText(/What you copy leaves this Mac only if/u)).textContent ?? '';
    expect(paragraph).toContain('the Keychain and the sync folder when you set up sync');
    expect(paragraph).not.toMatch(/iCloud Drive when you set up sync/u);
  });
});
