/**
 * The paste-back-unavailable banner, rendered on its own.
 *
 * The surface-level behaviour — when it appears, that it blocks nothing — is in
 * `ClipboardSurface.test.tsx`. This file holds what the sentence itself must say.
 */
import { render } from '@testing-library/react';
import { describe, expect, it } from 'vitest';
import { DegradedBanner } from './DegradedBanner';

function bannerText(state: Parameters<typeof DegradedBanner>[0]['state']): string {
  const { container } = render(<DegradedBanner state={state} />);
  return container.textContent ?? '';
}

describe('the paste-back banner', () => {
  /**
   * Accessibility is granted per code signature. A user whose list already shows Dibs
   * switched on — the grant of a dev build, or of a copy signed differently — was told to
   * "enable Dibs" and had nothing left to switch on.
   */
  it('tells a user whose grant is another copy’s to remove that entry and add this one', () => {
    const text = bannerText({ kind: 'accessibilityDenied' });

    expect(text).toContain('If Dibs is already on there, that entry is another copy’s');
    // `textContent`, because the `<kbd>`s split the sentence across nodes — and spaced, the
    // defect this banner has shipped once (`⌘Vyourself`).
    expect(text).toContain('remove it with −, and add this copy with +.');
  });

  it('keeps the advice off the layout banner, where no permission is the problem', () => {
    const text = bannerText({ kind: 'layoutHasNoV', layout: 'Turkmen' });

    expect(text).not.toContain('remove it with');
    expect(text).not.toContain('Privacy & Security');
  });

  it('draws nothing when paste-back works or cannot be determined', () => {
    expect(bannerText({ kind: 'ready' })).toBe('');
    expect(bannerText({ kind: 'unknown' })).toBe('');
  });
});
