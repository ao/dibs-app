/**
 * Sync's words for every provider (stream FX-P2, the providers re-check): where the other Mac finds
 * this synced copy, and remedies that are true for every provider.
 */
import { describe, expect, it } from 'vitest';
import { problemText, whereOtherMacsFindIt } from './syncText';
import type { SyncProblem, SyncProvider } from './types';

const provider = (kind: SyncProvider['kind'], name: string): SyncProvider => ({ kind, name, warning: null, pinHint: null, afterErase: '' });

describe('where the other Mac finds this synced copy (#2)', () => {
  it('names the cloud service the other Mac needs, signed in to the same account', () => {
    // Found there only where that Mac may look without macOS asking (P2, P7): otherwise Find it….
    expect(whereOtherMacsFindIt(provider('dropbox', 'Dropbox'), '/Users/me/Library/CloudStorage/Dropbox/Work')).toBe(
      'This Mac syncs through Dropbox: your other Mac needs Dropbox too, signed in to the same account. When you type the code there, if this synced copy isn’t found, choose Find it… and choose the folder “Work” in Dropbox.',
    );
    expect(whereOtherMacsFindIt(null)).toMatch(/^This Mac syncs through iCloud Drive: your other Mac needs iCloud Drive too/);
  });

  it('for a folder no cloud service carries, says to choose the same folder there first', () => {
    expect(whereOtherMacsFindIt(provider('syncthing', 'Syncthing'))).toBe(
      'This Mac syncs through Syncthing: on your other Mac, choose the same folder with Choose folder… before you type the code there.',
    );
  });
});

/** Every problem Rust reports that the providers re-check touched, and the stops beside them. */
const PROBLEMS: SyncProblem[] = [
  { kind: 'identityConflict', key: 'devices/x/log-000001.dibs' },
  { kind: 'damaged', key: 'devices/y/log-000001.dibs', why: 'part 2 of it is damaged' },
  { kind: 'duplicateFolder', folder: 'devices 2' },
  { kind: 'conflictCopies', count: 3, segments: 0 },
  { kind: 'conflictCopies', count: 2, segments: 1 },
  { kind: 'selectiveSync', count: 4 },
  { kind: 'wrongKey', objects: 3 },
  { kind: 'notPublished', key: 'devices/x/log-000002.dibs', why: 'the connection to the server was lost' },
  { kind: 'statementRemoved', key: 'devices/y/retired.dibs', stopped: true },
  { kind: 'statementRemoved', key: 'devices/z/retired.dibs', stopped: false },
  { kind: 'retired' },
  { kind: 'vanished', device: 'd', name: 'Studio' },
];

describe('remedies that are true for every provider', () => {
  it('none says Erase synced data but the stops that only it ends (#6)', () => {
    for (const p of PROBLEMS) {
      const { remedy } = problemText(p);
      const stop = p.kind === 'retired' || p.kind === 'vanished' || p.kind === 'statementRemoved';
      // A warning against it is not advice to choose it.
      const advised = remedy.replace("Don't choose Erase synced data — it stops sync on every Mac.", '');
      if (!stop) expect(advised, JSON.stringify(p)).not.toContain('Erase synced data');
    }
  });

  it('two writers under one Mac’s name are told to sync from one copy only, as they really happen (#6, #10)', () => {
    const identity = problemText({ kind: 'identityConflict', key: 'devices/x/log-000001.dibs' });
    const copies = problemText({ kind: 'conflictCopies', count: 2, segments: 1 });
    expect(identity.sentence).toBe(
      'Another copy of Dibs is writing to the sync folder as this Mac — a second copy of the app running in this user account, or a virtual machine copied from this Mac.',
    );
    const remedy = "Sync Dibs from one of them only: quit the other copy, or turn sync off in it. Don't choose Erase synced data — it stops sync on every Mac.";
    expect(identity.remedy).toBe(remedy);
    expect(copies.remedy).toBe(remedy);
    expect(identity.remedy).not.toMatch(/user account/);
  });

  it('a copy of a folder the provider made is never to be deleted: a Mac’s history may be in it (#7, R17)', () => {
    const { remedy } = problemText({ kind: 'duplicateFolder', folder: 'devices 2' });
    expect(remedy).not.toMatch(/Trash|delete/i);
    expect(remedy).toMatch(/Leave “devices 2” where it is/);
  });

  it('a damaged file of another Mac’s says what does not arrive, and this Mac’s own unwritten file says it is tried again (C6)', () => {
    expect(problemText({ kind: 'damaged', key: 'devices/y/log-000001.dibs', why: 'part 2 of it is damaged' }).remedy).toBe(
      'Unless that says what to do: what is in that file doesn’t reach this Mac, but the Mac that wrote it keeps its own copy, and its other changes sync.',
    );
    const unwritten = problemText({ kind: 'notPublished', key: 'devices/x/log-000002.dibs', why: 'the connection to the server was lost' });
    expect(unwritten.sentence).toBe('This Mac could not put one of its sync files in the folder: the connection to the server was lost.');
    expect(unwritten.remedy).toMatch(/^Dibs tries again on the next sync, and sends nothing newer until it is there/);
  });

  it('a removed statement that stopped this Mac says nothing is sent or applied until the user chooses (C6)', () => {
    const stopped = problemText({ kind: 'statementRemoved', key: 'devices/y/retired.dibs', stopped: true });
    expect(stopped.sentence).toMatch(/so this Mac stopped syncing\.$/);
    expect(stopped.remedy).toMatch(/^Nothing is sent or applied here until you choose/);
    const said = problemText({ kind: 'statementRemoved', key: 'devices/z/retired.dibs', stopped: false });
    expect(said.sentence).not.toMatch(/stopped/);
  });
});

describe('a folder macOS will not let Dibs list (#4, R35)', () => {
  it('names the provider and Files & Folders when Privacy & Security refused, and the folder’s permissions otherwise', () => {
    const dropbox = provider('dropbox', 'Dropbox');
    expect(problemText({ kind: 'notPermitted', privacy: true }, dropbox)).toEqual({
      sentence: "macOS isn't letting Dibs read Dropbox.",
      remedy: 'Open System Settings › Privacy & Security › Files & Folders, turn on Dibs, then reopen Dibs.',
    });
    expect(problemText({ kind: 'notPermitted', privacy: false }, dropbox).remedy).toMatch(/Get Info/);
  });
});

describe('a folder a test build set up (#14)', () => {
  it('is said under the headline while sync runs', async () => {
    const { settingsHint } = await import('./syncText');
    const notice = 'This sync folder was set up by a test build of Dibs, and this version doesn’t read the files it wrote.';
    const running = { state: 'synced', noticeKind: 'testBuild', notice } as unknown as Parameters<typeof settingsHint>[0];
    expect(settingsHint(running)).toBe(notice);
  });
});

describe('a key or a code whose copy is in another folder (P1, P2)', () => {
  it('names the button the notice offers, and waits in the footer', async () => {
    const { syncThroughName, footerWord } = await import('./syncText');
    const notice = 'Your other Mac syncs through Dropbox: this Mac’s sync key opens its synced copy there, not in iCloud Drive. To sync there too, choose Sync through Dropbox.';
    expect(syncThroughName(notice)).toBe('Dropbox');
    const waiting = { enabled: true, state: 'off', noticeKind: 'keyOpensElsewhere', notice, problems: [], devices: [] } as unknown as Parameters<typeof footerWord>[0];
    expect(footerWord(waiting)).toBe('Sync waiting');
  });
});
