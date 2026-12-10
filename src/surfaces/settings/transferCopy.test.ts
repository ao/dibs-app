/**
 * The Import and Export rows' copy, as functions of the report: each clause only when its count is
 * above zero, and every failure Rust can name has a sentence (bug classes 11 and 12).
 */
import { describe, expect, it } from 'vitest';
import type { ExportReport, ImportReport } from '@dibs/api';
import {
  CLIPY_NO_APP,
  FAILURE_KINDS,
  LEDE,
  exportFailure,
  exportSummary,
  importFailure,
  importSummary,
  undoFailure,
  undoQuestion,
  undoneSummary,
} from './transferCopy';

const EMPTY: ImportReport = {
  source: 'maccy',
  batch: 'b1',
  added: 0,
  pinned: 0,
  alreadyHere: 0,
  snippetsAdded: 0,
  snippetsAlreadyHere: 0,
  snippetsRefused: 0,
  private: 0,
  passwordManagers: 0,
  ignoredApps: 0,
  outsideAllowlist: 0,
  ignoredPatterns: 0,
  typesNotRecorded: 0,
  deletedHere: 0,
  tooLarge: 0,
  noRoom: 0,
  tooOld: 0,
  unreadable: 0,
  cancelled: false,
  failed: false,
  keepDays: 7,
};

const report = (over: Partial<ImportReport>): ImportReport => ({ ...EMPTY, ...over });

describe('what an import says it did', () => {
  it('a report with only additions says one sentence', () => {
    expect(importSummary(report({ added: 3912 }))).toBe(`Brought ${(3912).toLocaleString()} clips from Maccy.`);
    expect(importSummary(report({ added: 3912, pinned: 12 }))).toBe(
      `Brought ${(3912).toLocaleString()} clips from Maccy, 12 of them pinned.`,
    );
    expect(importSummary(report({}))).toBe('Nothing new came from Maccy.');
  });

  // Every count, and a phrase only its clause says. The table is the whole report: a field added
  // to `ImportReport` and left out here fails the completeness check below.
  const CLAUSES: [keyof ImportReport, string][] = [
    ['alreadyHere', '2 were already here'],
    ['private', 'passwords'],
    ['ignoredApps', 'passwords'],
    ['passwordManagers', 'came from a password manager'],
    ['outsideAllowlist', 'apps on your list'],
    ['ignoredPatterns', 'ignore patterns'],
    ['typesNotRecorded', 'set not to record'],
    ['deletedHere', 'deleted here'],
    ['tooLarge', 'larger than Dibs keeps'],
    ['noRoom', 'history was full'],
    ['tooOld', 'older than your history keeps'],
    ['unreadable', "couldn't be read"],
    ['snippetsAdded', 'Brought 2 snippets'],
    ['snippetsAlreadyHere', 'snippets were already here'],
    ['snippetsRefused', 'too long for a snippet'],
  ];

  it('each clause appears only when its count is not zero', () => {
    for (const [field, phrase] of CLAUSES) {
      expect(importSummary(report({ added: 1, [field]: 2 }))).toContain(phrase);
      // With every other count set, and this one zero, the phrase is gone — unless another count
      // shares its clause (passwords and ignored apps are one sentence).
      const others = Object.fromEntries(CLAUSES.filter(([f, p]) => f !== field && p !== phrase).map(([f]) => [f, 2]));
      expect(importSummary(report({ added: 1, ...others, [field]: 0 }))).not.toContain(phrase);
    }
    expect(importSummary(report({ cancelled: true }))).toContain('import again to bring the rest');
    expect(importSummary(report({}))).not.toContain('import again to bring the rest');
    expect(importSummary(report({ failed: true }))).toContain('went wrong part-way');
    expect(importSummary(report({}))).not.toContain('went wrong');

    const counted = Object.keys(EMPTY).filter((k) => typeof EMPTY[k as keyof ImportReport] === 'number');
    const covered = new Set<string>([...CLAUSES.map(([f]) => f), 'added', 'pinned', 'keepDays']);
    expect(counted.filter((k) => !covered.has(k))).toEqual([]);
  });

  it('one and many read correctly', () => {
    expect(importSummary(report({ added: 1 }))).toBe('Brought 1 clip from Maccy.');
    expect(importSummary(report({ added: 1, alreadyHere: 1 }))).toContain('1 was already here.');
    expect(importSummary(report({ added: 1, alreadyHere: 2 }))).toContain('2 were already here.');
    expect(importSummary(report({ added: 1, noRoom: 1 }))).toContain("so the oldest wasn't brought");
    expect(importSummary(report({ added: 1, noRoom: 5 }))).toContain("so the 5 oldest weren't brought");
    expect(importSummary(report({ added: 1, deletedHere: 1 }))).toContain('so it stays deleted');
    expect(importSummary(report({ added: 1, snippetsAdded: 1 }))).toContain('Brought 1 snippet.');
    // REL2 finding 3: one kept out read "1 weren't brought".
    expect(importSummary(report({ added: 1, private: 1 }))).toContain(
      "1 wasn't brought: Dibs doesn't keep copies marked as passwords, its own recovery code, or copies from apps you've told it to ignore.",
    );
    expect(importSummary(report({ added: 1, private: 1, ignoredApps: 1 }))).toContain("2 weren't brought: Dibs doesn't keep");
    expect(importSummary(report({ added: 1, outsideAllowlist: 1 }))).toContain(
      "1 wasn't brought: Dibs records only from the apps on your list.",
    );
    expect(importSummary(report({ added: 1, outsideAllowlist: 3 }))).toContain("3 weren't brought: Dibs records only");
    expect(importSummary(report({ added: 1, private: 1, outsideAllowlist: 1 }))).not.toContain("1 weren't");
  });

  it('copies from a password manager are said to be, with the setting that kept them out', () => {
    // Review I2: they were counted as "kinds Dibs is set not to record", which is false, and hid
    // that the passwords were kept out. The sentence names the switch, the one way to bring them.
    expect(importSummary(report({ added: 1, passwordManagers: 1 }))).toContain(
      "1 wasn't brought: it came from a password manager, and “Never capture from password managers” is on in Settings › Privacy.",
    );
    expect(importSummary(report({ added: 1, passwordManagers: 40 }))).toContain(
      "40 weren't brought: they came from a password manager, and “Never capture from password managers” is on in Settings › Privacy.",
    );
    expect(importSummary(report({ added: 1, passwordManagers: 40 }))).not.toContain('set not to record');
  });

  it('promises nothing about a delete the import cannot see, nor that nothing comes twice', () => {
    // Findings F6-3 and F3-2: a clip deleted here is known only while it is in Deleted items, and a
    // hidden one deleted here is erased at once, so a later import brings it back as new.
    expect(LEDE).not.toContain('brought twice');
    expect(LEDE).toContain("a clip already in Dibs isn't brought again");
    expect(importSummary(report({ added: 1, deletedHere: 1 }))).toContain(
      '1 you deleted here is still in Deleted items, so it stays deleted.',
    );
    expect(importSummary(report({ added: 1, deletedHere: 3 }))).toContain(
      '3 you deleted here are still in Deleted items, so they stay deleted.',
    );
  });

  it('an import from Clipy says what the app rules could not keep out, as soon as it brought anything', () => {
    // Findings F6-1 and F3-1: Clipy records no app, so a password it kept from Apple's Passwords,
    // which marks nothing, and a copy from an ignored app came in like any text.
    expect(CLIPY_NO_APP).toContain("Clipy doesn't record which app a copy came from");
    expect(CLIPY_NO_APP).toContain("Apple's Passwords");
    expect(importSummary(report({ source: 'clipy', added: 3 }))).toContain(CLIPY_NO_APP);
    expect(importSummary(report({ source: 'clipy', added: 0, alreadyHere: 3 }))).not.toContain(CLIPY_NO_APP);
    for (const source of ['maccy', 'flycut'] as const) {
      expect(importSummary(report({ source, added: 3 }))).not.toContain(CLIPY_NO_APP);
    }
    // The marked ones are still refused, and the sentence for them says no more than that.
    expect(importSummary(report({ source: 'clipy', added: 1, private: 2 }))).toContain('copies marked as passwords');
  });

  it('says which app is unnamed only for the source that names none', () => {
    // Maccy records the app, so "doesn't say which app" would be false of it.
    expect(importSummary(report({ outsideAllowlist: 2 }))).not.toContain("doesn't say which app");
    expect(importSummary(report({ source: 'clipy', outsideAllowlist: 2 }))).toContain(
      "Clipy doesn't say which app they came from",
    );
    expect(importSummary(report({ source: 'clipy', outsideAllowlist: 1 }))).toContain(
      "1 wasn't brought: Dibs records only from the apps on your list, and Clipy doesn't say which app it came from.",
    );
  });
});

describe('undoing an import', () => {
  it('the undo question names the days it was given', () => {
    // §1.7: the days are the setting's, as Rust read it, never a number in a component.
    expect(undoQuestion(report({ added: 4 }), 7)).toContain('for 7 days');
    expect(undoQuestion(report({ added: 4 }), 30)).toContain('for 30 days');
    expect(undoQuestion(report({ added: 4 }), 1)).toContain('for 1 day,');
  });

  it('asks about exactly what goes, and says what stays and how it comes back', () => {
    const asked = undoQuestion(report({ added: 4, snippetsAdded: 2 }), 7);
    expect(asked).toMatch(/^Remove the 4 clips and 2 snippets this import added\?/);
    expect(asked).toContain('Clips that were here before stay');
    expect(asked).toContain("any you've hidden since");
    expect(asked).toContain('⌘Z in the panel puts the clips back');
  });

  it('says what it removed and how to get it back', () => {
    expect(undoneSummary({ clips: 4, snippets: 0, keepDays: 7 })).toBe(
      'Removed 4 clips. ⌘Z in the panel puts the clips back, for 7 days.',
    );
    expect(undoneSummary({ clips: 1, snippets: 1, keepDays: 30 })).toBe(
      'Removed 1 clip and 1 snippet. ⌘Z in the panel puts the clips back; ⌘Z in ; puts the snippet back, for 30 days.',
    );
  });

  it('names the panel’s ⌘Z only when clips went, and ;’s only when snippets did', () => {
    // Finding F3-7: a Clipy import whose clips were all already here brought only snippets, and both
    // sentences said "⌘Z in the panel puts the clips back" — which restores some earlier delete or
    // Clear — and the summary began "Removed 0 clips".
    const asked = undoQuestion(report({ snippetsAdded: 30 }), 7);
    expect(asked).toBe(
      "Remove the 30 snippets this import added? Snippets that were here before stay, and so do any you've hidden since. They wait in Deleted items, above, for 7 days, and ⌘Z in ; puts the snippets back, one at a time.",
    );
    expect(asked).not.toContain('clip');
    const undone = undoneSummary({ clips: 0, snippets: 30, keepDays: 7 });
    expect(undone).toBe('Removed 30 snippets. ⌘Z in ; puts the snippets back, one at a time, for 7 days.');
    expect(undone).not.toContain('clip');

    expect(undoQuestion(report({ added: 4 }), 7)).not.toContain('⌘Z in ;');
    expect(undoneSummary({ clips: 4, snippets: 0, keepDays: 7 })).not.toContain('⌘Z in ;');
    expect(undoQuestion(report({ added: 4, snippetsAdded: 2 }), 7)).toContain(
      '⌘Z in the panel puts the clips back; ⌘Z in ; puts the snippets back, one at a time.',
    );
    expect(undoneSummary({ clips: 0, snippets: 0, keepDays: 7 })).toBe(
      'Nothing was left to remove: what this import added was deleted or hidden since.',
    );
  });
});

describe('what an export says it did', () => {
  const done: ExportReport = {
    folder: '/Users/someone/Documents/Dibs export 2026-11-04 14.02',
    clips: 3,
    notes: 1,
    snippets: 2,
    hiddenClips: 0,
    hiddenSnippets: 0,
    unreadable: 0,
    cancelled: false,
    failed: null,
  };

  it('names the folder by its own name and counts what it left out', () => {
    expect(exportSummary(done)).toBe('Exported 3 clips, 1 note and 2 snippets to “Dibs export 2026-11-04 14.02”.');
    expect(exportSummary({ ...done, hiddenClips: 2, hiddenSnippets: 1 })).toContain('3 hidden items were left out.');
    expect(exportSummary({ ...done, hiddenClips: 1 })).toContain('1 hidden item was left out.');
    expect(exportSummary(done)).not.toContain('hidden');
    expect(exportSummary({ ...done, cancelled: true, folder: '' })).toBe('The export was stopped. Nothing was left behind.');
  });

  it('a stopped or failed export whose folder could not be removed says so, and where', () => {
    // Finding F3-9: Rust keeps `folder` when `remove_dir_all` fails, and sets `failed` on a failure.
    const left = '/Volumes/STICK/Dibs export 2026-11-04 14.02';
    expect(exportSummary({ ...done, cancelled: true, folder: left })).toBe(
      `The export was stopped. Dibs couldn’t remove the part it wrote, in “${left}”.`,
    );
    const failed = exportSummary({ ...done, folder: left, failed: 'writeFailed' });
    expect(failed).toBe(
      `The export stopped: a file couldn’t be written — the disk may be full. Dibs couldn’t remove the part it wrote, in “${left}”.`,
    );
    expect(failed).not.toContain('Nothing was left behind');
    expect(exportFailure('writeFailed')).toContain('Nothing was left behind.');
  });
});

describe('failures', () => {
  it('every failure kind has a sentence', () => {
    for (const kind of FAILURE_KINDS) {
      for (const sentence of [importFailure(kind, 'maccy'), exportFailure(kind)]) {
        expect(sentence.length).toBeGreaterThan(20);
      }
    }
    // The import's own kinds read as sentences, not as the identifier.
    // Not `paused`, which is the word its sentence says (below).
    for (const kind of ['notFound', 'notPermitted', 'unknownLayout', 'oldClipy', 'empty', 'symlink', 'tooLarge', 'busy']) {
      expect(importFailure(kind, 'maccy')).not.toContain(kind);
    }
    for (const kind of ['noFolder', 'writeFailed', 'store', 'busy']) {
      expect(exportFailure(kind)).not.toContain(kind);
    }
    // Review M11: a kind Rust names for the log, or an error's own text, is not a sentence.
    for (const raw of ['io', 'store', 'database is locked']) {
      expect(importFailure(raw, 'maccy')).not.toContain(raw);
      expect(exportFailure(raw)).not.toContain(raw);
      expect(undoFailure(raw)).not.toContain(raw);
    }
    expect(importFailure('empty', 'flycut')).toContain('quit it and try again');
    expect(importFailure('unknownLayout', 'clipy')).toContain('perhaps from a newer Clipy');
  });

  it('an import refused while capture is paused says why, and how to resume', () => {
    // Finding F4-2: Rust refuses `import_from` while capture is paused, the settings safe mode's
    // pause included. Said as the generic "couldn't read Maccy's history", the user had no way on.
    const said = importFailure('paused', 'maccy');
    expect(said).toContain('Capture is paused');
    expect(said).toContain('nothing was imported');
    expect(said).toContain('Resume capturing');
    expect(said).toContain('Settings › Privacy');
    expect(said).not.toContain("couldn't read");
  });
});
