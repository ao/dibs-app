/**
 * What the hub does about stickies — kept here so the hub's own file (`ClipboardSurface.tsx`, the
 * one every stream collides on) holds a call per hook and no logic.
 *
 * ## One note, one editor
 *
 * A note that is on screen as a sticky is opened *in its sticky*: ↵ on its row in the hub brings
 * the sticky up with the keyboard and puts the hub away. Two editors on one note would each hold a
 * draft and each save the whole note, and whichever wrote last would silently undo the other's
 * typing. The reverse holds too: making a sticky of the note the hub's editor has open writes the
 * editor's pending save and closes it first, so the sticky opens on the saved text.
 */
import { stickyFocusIfOpen, stickyMake } from './stickiesIpc';

function message(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}

/**
 * Open note `id` in the hub's editor (`open`) — unless it is a sticky, which is brought up instead
 * and the hub hidden (`hide`). A question that fails is not a reason to refuse to open the note.
 */
export function openUnlessSticky(id: string, open: () => void, hide: () => void): void {
  stickyFocusIfOpen(id)
    .then((wasSticky) => (wasSticky ? hide() : open()))
    .catch(() => open());
}

export interface MakeStickyHost {
  /** The hub editor's pending save, written now, when the editor is open — `null` once saved. */
  readonly flush: (() => Promise<string | null>) | null;
  /** Close the hub's editor if it has `id` open. */
  readonly closeEditor: (id: string) => void;
  /** Hide the hub: the new sticky has the keyboard. */
  readonly hide: () => void;
  readonly notify: (message: string, tone?: 'info' | 'error') => void;
}

/** ⌥⌘S on a note row or in the editor: make it a sticky. In flight once per note. */
const making = new Set<string>();

/**
 * Make note `id` a sticky. `name` is what the note is called on screen (`noteTitle`): a refusal
 * says which note it was about, as every toast must (the re-check's open item 6).
 */
export function makeStickyFromHub(id: string, name: string, host: MakeStickyHost): void {
  // A held key or a second press while the first is still on its way does not make it twice.
  if (making.has(id)) return;
  making.add(id);
  const saving = host.flush?.() ?? Promise.resolve(null);
  saving
    .then((unsaved) => {
      if (unsaved !== null) {
        host.notify(`“${name}” was not made a sticky — ${unsaved.replace(/\.$/, '')}.`, 'error');
        return;
      }
      host.closeEditor(id);
      return stickyMake(id).then((warning) => {
        // On screen, and its place not saved for the next launch: said where the user is looking,
        // with the hub left up to say it (re-check #14).
        if (warning !== null) host.notify(warning, 'error');
        else host.hide();
      });
    })
    .catch((err: unknown) => host.notify(`Could not make “${name}” a sticky: ${message(err)}`, 'error'))
    .finally(() => making.delete(id));
}
