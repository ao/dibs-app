/**
 * How many clips the delete window holds, for the footer's ⌘Z hint (`DIBS-M55` criterion 11).
 *
 * The toast that follows a delete names ⌘Z for six seconds; after that, without this, nothing
 * on screen says the window exists. A count rather than a flag because the hint says how many.
 *
 * Asked of Rust rather than counted here, because the window outlives this component — a
 * restart, another panel's delete, the hourly purge — and the store is the only one that knows.
 * Refreshed on mount, whenever the panel is shown (which is when a purge since the last look
 * would show), on the events that change the window from outside (a re-copy revives a held
 * clip and arrives as `clip:added`; an erase arrives as `history:cleared`), and by `refresh()`
 * after this panel's own delete, clear, ⌘Z and erase.
 *
 * A failed read draws no hint rather than a wrong one: the count is an advertisement for a
 * chord, and the chord itself still answers truthfully when pressed.
 */
import { useCallback, useEffect, useState } from 'react';
import { onDibsEvent } from '../../ipc/events';
import { deletedItems } from './clipboardIpc';

export function useDeletedItems(): { readonly count: number; readonly refresh: () => void } {
  const [count, setCount] = useState(0);

  const refresh = useCallback(() => {
    deletedItems()
      .then((held) => setCount(held.count))
      .catch(() => setCount(0));
  }, []);

  useEffect(() => {
    refresh();
    let live = true;
    const offs: (() => void)[] = [];
    const track = (p: Promise<() => void>) =>
      void p.then((off) => {
        if (live) offs.push(off);
        else off();
      });
    track(onDibsEvent('surface:shown', () => refresh()));
    track(onDibsEvent('clip:added', () => refresh()));
    track(onDibsEvent('history:cleared', () => refresh()));
    // Undo this import puts the import's clips in the window.
    track(onDibsEvent('history:imported', () => refresh()));
    return () => {
      live = false;
      for (const off of offs) off();
    };
  }, [refresh]);

  return { count, refresh };
}
