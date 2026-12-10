/**
 * The stickies' rows in the Dibs chip (`>`): *New sticky*, and *Show or hide stickies*.
 *
 * Rows here and the work in Rust, like every other `>` command; what the hub must do around them
 * — get out of the way of a sticky that has just taken the keyboard, say what happened — is
 * [`runStickyCommand`], which the hub's `runDibsCommand` asks first.
 */
import type { DibsCommand } from '../clipboard/dibsCommands';
import { stickiesToggle, stickyNew } from './stickiesIpc';

export const NEW_STICKY = 'sticky:new';
export const TOGGLE_STICKIES = 'stickies:toggle';

export const STICKY_COMMANDS: readonly DibsCommand[] = [
  {
    id: NEW_STICKY,
    title: 'New sticky',
    keywords: ['sticky', 'stickies', 'note', 'reminder', 'todo', 'new'],
    glyph: '▤',
  },
  {
    id: TOGGLE_STICKIES,
    title: 'Show or hide stickies',
    keywords: ['sticky', 'stickies', 'show', 'hide', 'reminders'],
    glyph: '▤',
  },
];

export interface StickyCommandHost {
  /** A toast where the user is looking. */
  readonly notify: (message: string, tone?: 'info' | 'error') => void;
  /** Empty the field, as every `>` command does when it has run. */
  readonly clearField: () => void;
  /** Hide the hub: a new sticky has the keyboard, and the hub at its level would cover it. */
  readonly close: () => void;
}

function message(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}

/** "New sticky" is on its way from `>`. */
let makingNew = false;

/** Run `id` if it is one of these, and say whether it was. */
export function runStickyCommand(id: string, host: StickyCommandHost): boolean {
  switch (id) {
    case NEW_STICKY:
      host.clearField();
      // A second ↵ while the first is on its way makes nothing more (re-check #16): Rust answers
      // `noteId: null` for it, and this side does not ask twice either.
      if (makingNew) return true;
      makingNew = true;
      stickyNew()
        .then((made) => {
          if (made.noteId === null) return;
          if (made.warning !== null) host.notify(made.warning, 'error');
          else host.close();
        })
        .catch((err: unknown) => host.notify(`Could not make a new sticky: ${message(err)}`, 'error'))
        .finally(() => {
          makingNew = false;
        });
      return true;
    case TOGGLE_STICKIES:
      host.clearField();
      stickiesToggle()
        .then((said) => host.notify(said))
        // "No stickies yet…" is Rust's answer with none to show: information, not a failure.
        .catch((err: unknown) => host.notify(message(err)));
      return true;
    default:
      return false;
  }
}
