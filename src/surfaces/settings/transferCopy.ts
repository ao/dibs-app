/**
 * Every sentence Settings › Storage's Import and Export rows say, each a function of the report Rust
 * returned (`import::run::ImportReport`, `export::ExportReport`), so nothing on screen is a claim
 * the code did not make. A clause appears only when its count is above zero: "0 were already here"
 * is noise, and a clause about passwords on an import that met none would alarm for nothing.
 *
 * Pure, so its tests are the specification of the copy.
 */
import type { ExportReport, FoundSource, ImportReport, ImportSource, UndoneImport } from '@dibs/api';

const NAMES: Record<ImportSource, string> = { maccy: 'Maccy', clipy: 'Clipy', flycut: 'Flycut' };

export function sourceName(source: ImportSource): string {
  return NAMES[source];
}

function count(n: number, one: string, many: string): string {
  return `${n.toLocaleString()} ${n === 1 ? one : many}`;
}

/** "were" or "was", for a count. */
function were(n: number): string {
  return n === 1 ? 'was' : 'were';
}

export const TITLE = 'Bring your history from another clipboard manager';
/**
 * Not "nothing is brought twice": an import finds a clip by what is in Dibs now, so one deleted
 * here comes back once it has left Deleted items, and a hidden one deleted here — erased at once,
 * leaving no trace — comes back at the next import, and not hidden (findings F6-3, F3-2; review M4).
 */
export const LEDE =
  "Dibs copies what Maccy, Clipy or Flycut kept on this Mac. Nothing in them is changed, and a clip already in Dibs isn't brought again.";
/**
 * Said before an import from Clipy, which records no app (`import::clipy`, `app: None`): the
 * password-manager rule and the user's app list decide by the app, so neither can keep out what
 * Clipy kept from Apple's Passwords, which marks nothing (findings F6-1, F3-1). Its marked copies
 * are still refused, by their type, before a byte is read.
 */
export const CLIPY_NO_APP =
  "Clipy doesn't record which app a copy came from, so Dibs can't keep out what it kept from a password manager that marks nothing, such as Apple's Passwords, or from an app you've told Dibs to ignore. They come in like any text.";
export const NONE_FOUND = 'Maccy, Clipy and Flycut have kept no history on this Mac that Dibs can find.';
export const QUIT_FLYCUT = 'Quit Flycut first: it saves its history when it quits.';
export const OLD_CLIPY =
  "This is Clipy's older database, which Dibs can't read. Update Clipy to 1.4 and open it once — it moves your history into a file Dibs can read — then import again.";
export const BUSY = 'Dibs is already importing or exporting; wait for it to finish.';
/**
 * Rust refuses an import while capture is paused (`import::commands::refuse_while_paused`): it
 * records what it brings as a copy would. The settings safe mode pauses capture too, and says so in
 * its own alert; either way, resuming is what lets an import run.
 */
export const PAUSED =
  'Capture is paused, and an import records what it brings as a copy would, so nothing was imported. Resume capturing — in the menu bar, or in Settings › Privacy — then import again.';
export const UNDO_STAYS = 'Undo this import stays here until Dibs quits.';
/** Why it could not look is in the log (`import::commands::logged`); the row says only that. */
export const LOOK_FAILED = "Dibs couldn't look for other clipboard managers on this Mac.";
/**
 * The plain-files export, labelled for what it is: D41, decided by the owner (2026-11-05), is that 0.5.0
 * ships this export alone, said to be plain files and not encrypted; the encrypted export (D13) is not
 * in 0.5.0.
 */
export const EXPORT_TITLE = 'Export your history as plain files';
export const EXPORT_LEDE =
  'Writes every clip, note and snippet to a folder of ordinary files — text as .txt, pictures as they were copied, notes as .md — with an index.json saying when and where each was copied. The files are not encrypted: anyone who can open the folder can read them. Hidden clips and hidden snippets are left out.';

export function importButton(found: FoundSource): string {
  return `Import from ${found.name}`;
}

/** "Importing from Maccy… 1,200 of 4,000". */
export function progressLine(source: ImportSource, done: number, total: number | null): string {
  const of = total === null ? done.toLocaleString() : `${done.toLocaleString()} of ${total.toLocaleString()}`;
  return `Importing from ${sourceName(source)}… ${of}`;
}

/** What an import did, in one sentence per thing it has to say. */
export function importSummary(r: ImportReport): string {
  const name = sourceName(r.source);
  const parts: string[] = [];
  parts.push(
    r.added === 0
      ? `Nothing new came from ${name}.`
      : `Brought ${count(r.added, 'clip', 'clips')} from ${name}${r.pinned > 0 ? `, ${r.pinned.toLocaleString()} of them pinned` : ''}.`,
  );
  if (r.alreadyHere > 0) parts.push(`${r.alreadyHere.toLocaleString()} ${were(r.alreadyHere)} already here.`);
  const kept = r.private + r.ignoredApps;
  if (kept > 0) {
    // "Marked as passwords", not "passwords": a password from a manager that marks nothing is kept
    // out by its app, which Clipy does not record (below).
    parts.push(
      `${kept.toLocaleString()} ${kept === 1 ? "wasn't" : "weren't"} brought: Dibs doesn't keep copies marked as passwords, its own recovery code, or copies from apps you've told it to ignore.`,
    );
  }
  if (r.passwordManagers > 0) {
    // Not "passwords": a password manager's copy may be a username or a note, and the user can let
    // those in. So the sentence says where they came from, and the switch that kept them out.
    const n = r.passwordManagers;
    parts.push(
      `${n.toLocaleString()} ${n === 1 ? "wasn't brought: it" : "weren't brought: they"} came from a password manager, and “Never capture from password managers” is on in Settings › Privacy.`,
    );
  }
  if (r.outsideAllowlist > 0) {
    // Clipy records no app at all, so with the list inverted nothing of it can be on the list.
    const one = r.outsideAllowlist === 1;
    const why = r.source === 'clipy' ? `, and Clipy doesn't say which app ${one ? 'it' : 'they'} came from` : '';
    parts.push(`${r.outsideAllowlist.toLocaleString()} ${one ? "wasn't" : "weren't"} brought: Dibs records only from the apps on your list${why}.`);
  }
  if (r.ignoredPatterns > 0) parts.push(`${r.ignoredPatterns.toLocaleString()} matched your ignore patterns.`);
  if (r.typesNotRecorded > 0) {
    parts.push(`${r.typesNotRecorded.toLocaleString()} ${r.typesNotRecorded === 1 ? 'is a kind' : 'are kinds'} Dibs is set not to record.`);
  }
  // Only what is still in Deleted items: past the window, or hidden and so erased at once, a clip
  // deleted here is not known to have been, and comes in as new (findings F6-3, F3-2).
  if (r.deletedHere > 0) {
    parts.push(
      r.deletedHere === 1
        ? '1 you deleted here is still in Deleted items, so it stays deleted.'
        : `${r.deletedHere.toLocaleString()} you deleted here are still in Deleted items, so they stay deleted.`,
    );
  }
  if (r.tooLarge > 0) parts.push(`${r.tooLarge.toLocaleString()} ${were(r.tooLarge)} larger than Dibs keeps one item.`);
  if (r.noRoom > 0) {
    parts.push(
      r.noRoom === 1
        ? "Your history was full, so the oldest wasn't brought — raise Storage's limits and import again."
        : `Your history was full, so the ${r.noRoom.toLocaleString()} oldest weren't brought — raise Storage's limits and import again.`,
    );
  }
  if (r.tooOld > 0) parts.push(`${r.tooOld.toLocaleString()} ${were(r.tooOld)} older than your history keeps.`);
  if (r.unreadable > 0) parts.push(`${r.unreadable.toLocaleString()} couldn't be read.`);
  if (r.snippetsAdded > 0) parts.push(`Brought ${count(r.snippetsAdded, 'snippet', 'snippets')}.`);
  if (r.snippetsAlreadyHere > 0) {
    parts.push(`${count(r.snippetsAlreadyHere, 'snippet', 'snippets')} ${were(r.snippetsAlreadyHere)} already here.`);
  }
  if (r.snippetsRefused > 0) {
    parts.push(
      `${count(r.snippetsRefused, 'snippet', 'snippets')} ${r.snippetsRefused === 1 ? "wasn't" : "weren't"} brought: too long for a snippet, or past the most Dibs keeps.`,
    );
  }
  if (r.source === 'clipy' && r.added > 0) parts.push(CLIPY_NO_APP);
  if (r.cancelled) parts.push('Stopped before the end; import again to bring the rest.');
  if (r.failed) parts.push('Something went wrong part-way; what came before it stays, and Undo this import removes it.');
  return parts.join(' ');
}

/** Whether there is anything for Undo this import to remove. */
export function undoable(r: ImportReport): boolean {
  return r.added + r.snippetsAdded > 0;
}

/** How what Undo this import removed comes back: the clips by the panel's ⌘Z, as one batch; the
 * snippets by `;`'s, which brings back the newest deleted one each time (`snippets::undo_delete`). Each
 * clause only for what there is: the panel's ⌘Z after an undo that took no clips restores some
 * earlier delete or Clear instead (finding F3-7). */
function comesBack(clips: number, snippets: number): string {
  return [
    clips > 0 ? '⌘Z in the panel puts the clips back' : '',
    snippets === 1 ? '⌘Z in ; puts the snippet back' : '',
    snippets > 1 ? '⌘Z in ; puts the snippets back, one at a time' : '',
  ]
    .filter((p) => p !== '')
    .join('; ');
}

/**
 * The question Undo asks (`AGENTS.md` §1.2): what goes, what stays, and how it comes back. The days
 * are `clipboard.keepDeletedForDays`, as Rust read it — never a number written here (§1.7).
 */
export function undoQuestion(r: ImportReport, keepDays: number): string {
  const what = [
    r.added > 0 ? `the ${count(r.added, 'clip', 'clips')}` : '',
    r.snippetsAdded > 0 ? `${r.added > 0 ? '' : 'the '}${count(r.snippetsAdded, 'snippet', 'snippets')}` : '',
  ]
    .filter((p) => p !== '')
    .join(' and ');
  const stays = r.added > 0 ? 'Clips that were here before stay' : 'Snippets that were here before stay';
  return `Remove ${what} this import added? ${stays}, and so do any you've hidden since. They wait in Deleted items, above, for ${count(keepDays, 'day', 'days')}, and ${comesBack(r.added, r.snippetsAdded)}.`;
}

export function undoneSummary(u: UndoneImport): string {
  if (u.clips + u.snippets === 0) return 'Nothing was left to remove: what this import added was deleted or hidden since.';
  const removed = [
    u.clips > 0 ? count(u.clips, 'clip', 'clips') : '',
    u.snippets > 0 ? count(u.snippets, 'snippet', 'snippets') : '',
  ]
    .filter((p) => p !== '')
    .join(' and ');
  return `Removed ${removed}. ${comesBack(u.clips, u.snippets)}, for ${count(u.keepDays, 'day', 'days')}.`;
}

/**
 * Undo's failure. Not "nothing was removed": the clips are held in chunks and the snippets after
 * them, so an error part-way leaves some in the delete window — which is where it says to look.
 */
export function undoFailure(kind: string): string {
  return kind === 'busy' ? BUSY : "The import couldn't be undone. Anything it removed is in Deleted items, above.";
}

export function notPermitted(source: ImportSource): string {
  return `macOS didn't let Dibs read ${sourceName(source)}'s history. Choose its folder, and macOS lets Dibs read it.`;
}

/**
 * The folder chooser could not be shown; why is in the log (`import::commands::logged`). Its button
 * goes with the failure, and importing again brings it back: the refused read offers it again.
 */
export function chooserFailure(source: ImportSource): string {
  return `Dibs couldn't show the folder chooser. Import from ${sourceName(source)} again to try once more.`;
}

export function chooseFolderButton(source: ImportSource): string {
  return `Choose ${sourceName(source)}'s folder…`;
}

/** The last part of a folder's path: what the user sees in Finder. */
export function folderName(folder: string): string {
  const parts = folder.split('/').filter((p) => p !== '');
  return parts[parts.length - 1] ?? folder;
}

/**
 * What an export did. A report with `failed` is a failure whose folder could not be removed, and
 * `folder` is where it is (`export::export_with`, finding F3-9); stopped, `folder` is empty only
 * once the folder is gone.
 */
export function exportSummary(r: ExportReport): string {
  if (r.failed !== null) return exportFailure(r.failed, r.folder);
  if (r.cancelled) return `The export was stopped. ${r.folder === '' ? NOTHING_LEFT : leftBehind(r.folder)}`;
  const parts = [
    `Exported ${count(r.clips, 'clip', 'clips')}, ${count(r.notes, 'note', 'notes')} and ${count(r.snippets, 'snippet', 'snippets')} to “${folderName(r.folder)}”.`,
  ];
  const hidden = r.hiddenClips + r.hiddenSnippets;
  if (hidden > 0) parts.push(`${count(hidden, 'hidden item was', 'hidden items were')} left out.`);
  if (r.unreadable > 0) parts.push(`${count(r.unreadable, 'clip', 'clips')} couldn't be read, and ${r.unreadable === 1 ? "isn't" : "aren't"} in it.`);
  return parts.join(' ');
}

/** Every kind of failure Rust names (`ImportError::kind`, `ExportError::kind`). */
export const FAILURE_KINDS = [
  'notFound',
  'notPermitted',
  'unknownLayout',
  'oldClipy',
  'empty',
  'symlink',
  'tooLarge',
  'busy',
  'paused',
  'io',
  'noFolder',
  'writeFailed',
  'store',
] as const;

/** The sentence for an import's failure `kind`, about `source`. */
export function importFailure(kind: string, source: ImportSource): string {
  const name = sourceName(source);
  switch (kind) {
    case 'notFound':
      return `${name}'s history isn't where ${name} keeps it on this Mac. Nothing was imported.`;
    case 'notPermitted':
      return notPermitted(source);
    case 'unknownLayout':
      return `This ${name} history is in a layout Dibs doesn't know, perhaps from a newer ${name}. Nothing was imported.`;
    case 'oldClipy':
      return OLD_CLIPY;
    case 'empty':
      return source === 'flycut'
        ? 'Flycut has no saved history on this Mac. It saves when it quits — quit it and try again.'
        : `${name} has no saved history on this Mac.`;
    case 'symlink':
      return `${name}'s history is a link to somewhere else, which Dibs doesn't follow. Nothing was imported.`;
    case 'tooLarge':
      return `${name}'s history file is larger than any ${name} writes, so Dibs didn't read it. Nothing was imported.`;
    case 'busy':
      return BUSY;
    case 'paused':
      return PAUSED;
    // Anything else is for the log, which Rust has written (`import::commands`): a kind like `io`,
    // or an error's own text, is not a sentence (review M11).
    default:
      return `Dibs couldn't read ${name}'s history. Nothing was imported.`;
  }
}

const NOTHING_LEFT = 'Nothing was left behind.';

/** Where a stopped or failed export's part is, when Dibs could not remove it. */
function leftBehind(folder: string): string {
  return `Dibs couldn’t remove the part it wrote, in “${folder}”.`;
}

/**
 * The sentence for an export's failure `kind`. `folder` is the part it wrote and could not remove;
 * with none, the folder is gone.
 */
export function exportFailure(kind: string, folder = ''): string {
  const reason: Record<string, string> = {
    noFolder: 'Dibs couldn’t make a folder there',
    writeFailed: 'a file couldn’t be written — the disk may be full',
    store: 'the history couldn’t be read',
  };
  if (kind === 'busy') return BUSY;
  return `The export stopped: ${reason[kind] ?? 'something went wrong'}. ${folder === '' ? NOTHING_LEFT : leftBehind(folder)}`;
}
