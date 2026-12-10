import { render, screen } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import { ModeTabs } from './ModeTabs';
import { dragsByPath } from './tauriDrag.testing';

describe('ModeTabs', () => {
  it('lets the strip move the window from everywhere but a tab', () => {
    // A tester could not move the panel at all (2026-10-22). Tauri drags when a press lands
    // in a `data-tauri-drag-region`; "deep" takes in the strip's children — the divider — and
    // Tauri's walk still stops at a button, so the tabs inside it must stay unmarked to stay
    // buttons. Through Tauri's own walk (`tauriDrag.testing.ts`), not the attribute alone.
    render(<ModeTabs mode="all" onSelect={vi.fn()} />);
    const strip = screen.getByRole('tablist', { name: 'Dibs tabs' });
    expect(dragsByPath(strip)).toBe(true);
    expect(dragsByPath(strip.querySelector('.dibs-hub-modesep')!)).toBe(true);
    for (const tab of screen.getAllByRole('tab')) {
      expect(tab.hasAttribute('data-tauri-drag-region')).toBe(false);
      expect(dragsByPath(tab)).toBe(false);
      expect(dragsByPath(tab.querySelector('kbd')!)).toBe(false);
    }
  });
});
