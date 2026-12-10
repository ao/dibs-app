/**
 * A slow icon reply must not land on the row that replaced it.
 *
 * Its own file because the only way to construct the race is to control when the fetch
 * resolves, which means replacing `appIcon` itself — and a module mock is per file.
 *
 * **What this does and does not claim.** An earlier version of this comment said the race
 * was reachable through the shipped list: that `VirtualList` "keys rows by the application
 * id, so React keeps the same DOM node and the same `AppIcon` instance for whatever is now
 * at a given index". That is the opposite of what keying by id does. `getKey` *is* the id
 * (`AppList.tsx`) and `UnifiedList` keys on `` `${row.type}:${row.id}` ``, so a different
 * application at index 2 is a different React element: the old instance unmounts and a new
 * one mounts with its own effect. Cross-row contamination — Safari's icon on Slack's row —
 * is therefore structurally impossible through either list, and no test here should be read
 * as evidence that it is prevented by `live`.
 *
 * What `live` genuinely does is drop a reply that resolves **after its row is gone**, which
 * is an ordinary unmounted-`setState` and the reason the effect returns a cleanup. These
 * tests reach the stronger version of that — a reply arriving into an instance now showing a
 * different application — by re-rendering `AppRowBody` with a new `app` directly, which is
 * the one thing the keying stops the lists from doing. That makes them a guard on the
 * component's contract rather than a reproduction of a shipped bug, and the guard is worth
 * keeping: `AppRowBody` is exported, and the next list to use it need not key by id.
 */
import { act, render, waitFor } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { AppEntry } from './launcherIpc';

/** One deferred promise per application id, resolvable from the test. */
const pending = new Map<string, (url: string | null) => void>();

vi.mock('./launcherIpc', async (importOriginal) => {
  const actual = await importOriginal<typeof import('./launcherIpc')>();
  return {
    ...actual,
    appIcon: (id: string) =>
      new Promise<string | null>((resolve) => {
        pending.set(id, resolve);
      }),
  };
});

import { AppRowBody } from './AppList';

const SAFARI_PNG = 'data:image/png;base64,c2FmYXJp';
const SLACK_PNG = 'data:image/png;base64,c2xhY2s=';

const SAFARI: AppEntry = { id: 'app.safari', title: 'Safari', alias: null };
const SLACK: AppEntry = { id: 'app.slack', title: 'Slack', alias: null };

beforeEach(() => pending.clear());

function slot(container: HTMLElement): Element {
  const found = container.querySelector('.dibs-row-kind');
  if (found === null) throw new Error('the row has no leading slot');
  return found;
}

describe('a reply for the application a row used to show', () => {
  it('is discarded rather than painted', async () => {
    // One row, rendered for Safari, then re-rendered for Slack without remounting. Note
    // that this is *not* what a keystroke does — both lists key by id and would remount —
    // it is the contract `AppRowBody` has to honour for a caller that does not.
    const { container, rerender } = render(<AppRowBody app={SAFARI} />);
    await waitFor(() => expect(pending.has('app.safari')).toBe(true));

    rerender(<AppRowBody app={SLACK} />);
    await waitFor(() => expect(pending.has('app.slack')).toBe(true));

    // Safari's reply arrives late, into a component that is now showing Slack.
    //
    // Resolved inside `act` so React actually commits whatever state the reply sets. A bare
    // `await Promise.resolve()` here is what this test had first, and it passes with the
    // guard removed: the assertion runs before React has flushed, so the stale paint is
    // invisible. Measured — the mutation survived.
    await act(async () => {
      pending.get('app.safari')?.(SAFARI_PNG);
    });

    expect(container.querySelector('img')).toBeNull();
    expect(slot(container).firstElementChild?.tagName.toLowerCase()).toBe('svg');

    // And the row is not stuck: Slack's own reply still lands.
    pending.get('app.slack')?.(SLACK_PNG);
    await waitFor(() => expect(container.querySelector('img')).toHaveAttribute('src', SLACK_PNG));
  });

  it('does not strand the next row on a previous failure', async () => {
    // The mirror case, and the reason `broken` is reset on every id change: a row that
    // showed a picture which would not decode must not keep that verdict when the
    // application under it changes.
    const { container, rerender } = render(<AppRowBody app={SAFARI} />);
    await waitFor(() => expect(pending.has('app.safari')).toBe(true));
    pending.get('app.safari')?.(SAFARI_PNG);
    await waitFor(() => expect(container.querySelector('img')).not.toBeNull());

    // jsdom never loads an `<img>`, so `onError` has to be fired by hand — which is also
    // the only way the real failure (truncated or mislabelled bytes) reports itself.
    const picture = container.querySelector('img');
    if (picture === null) throw new Error('no picture to break');
    picture.dispatchEvent(new Event('error'));
    await waitFor(() => expect(container.querySelector('img')).toBeNull());

    rerender(<AppRowBody app={SLACK} />);
    await waitFor(() => expect(pending.has('app.slack')).toBe(true));
    pending.get('app.slack')?.(SLACK_PNG);
    await waitFor(() => expect(container.querySelector('img')).toHaveAttribute('src', SLACK_PNG));
  });
});
