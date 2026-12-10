/**
 * What sync says. The rules under test: a problem names what to do and never "turn sync off"; the
 * footer says nothing while sync is off; nothing reads "Synced" while something is on its way.
 */
import { describe, expect, it } from 'vitest';
import {
  COPY_KEPT_SENTENCE,
  moveCopyText,
  clearSyncText,
  eraseSyncText,
  eraseSyncedDataText,
  footerDetail,
  footerWord,
  forgetMacText,
  humanTime,
  joinedText,
  keptHereText,
  lostMacText,
  noteText,
  problemText,
  joinSizeText,
  moveFolderText,
  realProblems,
  removeCopyText,
  retiredText,
  settingsHint,
  settingsSentence,
  staleMacsText,
  type WaitingProblem,
} from './syncText';
import type { SyncProblem, SyncProvider, SyncStatusView } from './types';

function status(over: Partial<SyncStatusView> = {}): SyncStatusView {
  const devices = over.devices ?? [
    { deviceId: 'a', name: 'Studio', appVersion: '0.4.0', lastReadAt: '10:00', thisMac: true },
    { deviceId: 'b', name: 'Air', appVersion: '0.4.0', lastReadAt: '09:59', thisMac: false },
  ];
  return {
    // What Rust sends (FX-S1's `publishing`): a Mac publishes once another is in its sync.
    publishing: devices.some((d) => !d.thisMac)
      ? { allowed: true, reason: 'anotherMac', copyInFolder: false }
      : { allowed: false, reason: 'oneMac', copyInFolder: false },
    provider: { kind: 'iCloudDrive', name: 'iCloud Drive', warning: null, pinHint: null, afterErase: 'iCloud Drive keeps deleted files in Recently Deleted for 30 days. To remove them now: iCloud.com › Drive › Recently Deleted › Delete All. Time Machine backups of your Macs may still hold copies.' },
    enabled: true,
    state: 'synced',
    paused: null,
    problems: [],
    pending: 0,
    devices,
    notes: [],
    keptHere: {},
    lastRoundAt: '10:00',
    folder: '/x',
    folderIsICloud: true,
    keyStorage: 'thisMac',
    notice: null,
    noticeKind: null,
    hasKey: true,
    waitingFor: [],
    retirement: null,
    ...over,
  };
}

const EVERY_PROBLEM: SyncProblem[] = [
  { kind: 'folderMissing', why: 'it is not mounted' },
  { kind: 'wrongKey', objects: 3 },
  { kind: 'diskFull' },
  { kind: 'identityConflict', key: 'devices/x/log-000001.dibs' },
  { kind: 'damaged', key: 'devices/x/log-000001.dibs', why: 'part 2 of it is damaged' },
  { kind: 'waitingForICloud', objects: 1 },
  { kind: 'evictedDuringRead', objects: 1 },
  { kind: 'newerFormat', objects: 2 },
  { kind: 'applyFailed', count: 1 },
  { kind: 'retired' },
  { kind: 'eraseNotSent', why: 'the sync key could not be read from the Keychain' },
  { kind: 'notSaved', why: 'the sync database could not be written (database or disk is full)' },
  { kind: 'waiting', count: 1, why: 'Dibs keeps at most 64 boards, so “Acme” from another Mac waits until one is deleted here' },
  { kind: 'vanished', device: '3f2b1c0d-0000-8000-8000-000000000009', name: 'Studio' },
  { kind: 'duplicateFolder', folder: 'devices 2' },
  { kind: 'conflictCopies', count: 3, segments: 0 },
  { kind: 'conflictCopies', count: 2, segments: 1 },
  { kind: 'selectiveSync', count: 4 },
  { kind: 'leftFolder', device: 'aa11bb22-0000-8000-8000-000000000002', name: 'Air' },
  { kind: 'notUploading', why: 'Your iCloud storage is full' },
];

describe('the footer word', () => {
  it('is one of four words, and nothing while sync is off', () => {
    expect(footerWord(status())).toBe('Synced');
    expect(footerWord(status({ state: 'syncing', pending: 2 }))).toBe('Syncing…');
    expect(footerWord(status({ state: 'paused', paused: { reason: 'user' } }))).toBe('Sync paused');
    expect(footerWord(status({ state: 'problem', problems: [{ kind: 'diskFull' }] }))).toBe('Sync problem');
    expect(footerWord(status({ enabled: false, state: 'off' }))).toBeNull();
  });

  it('says how many changes are on their way while syncing, and who it syncs with when synced', () => {
    expect(footerDetail(status({ state: 'syncing', pending: 3 }))).toMatch(/^3 changes on the way\. With 1 other Mac\.$/);
    expect(footerDetail(status())).toBe('With 1 other Mac. Last synced 10:00.');
    expect(footerDetail(status({ state: 'problem', devices: [], problems: [{ kind: 'diskFull' }] }))).toMatch(/disk holding the sync folder is full/);
  });
});

describe('a problem', () => {
  it('says what is wrong and what to do, and the remedy is never to turn sync off', () => {
    for (const p of EVERY_PROBLEM) {
      const { sentence, remedy } = problemText(p);
      expect(sentence.length, p.kind).toBeGreaterThan(10);
      expect(remedy.length, p.kind).toBeGreaterThan(10);
      // DIBS-M71 criterion 4. The one exception: two copies writing as one Mac are fixed only by one
      // of them stopping — on the OTHER copy, never this Mac's own sync (the final hunt's item 6).
      const twoWriters = p.kind === 'identityConflict' || (p.kind === 'conflictCopies' && p.segments > 0);
      if (!twoWriters) expect(remedy.toLowerCase(), p.kind).not.toMatch(/turn (sync )?off|disable/);
    }
  });

  it('conflict copies of nothing that matters are information, and of a sync file a problem', () => {
    const harmless = { kind: 'conflictCopies', count: 3, segments: 0 } as const;
    const twoWriters = { kind: 'conflictCopies', count: 2, segments: 1 } as const;
    expect(problemText(harmless).sentence).toMatch(/3 conflict copies of Dibs's files\. Dibs ignores them\./);
    expect(problemText(harmless).remedy).toMatch(/deleting a conflict copy deletes the real file/);
    expect(problemText(twoWriters).sentence).toMatch(/two copies of Dibs wrote as one Mac/);
    expect(realProblems(status({ state: 'synced', problems: [harmless] }))).toEqual([]);
    expect(realProblems(status({ state: 'problem', problems: [twoWriters] }))).toEqual([twoWriters]);
    expect(footerWord(status({ state: 'synced', problems: [harmless] }))).toBe('Synced');
  });

  it('a Resilio placeholder is never to be deleted', () => {
    expect(problemText({ kind: 'selectiveSync', count: 1 }).remedy).toMatch(/Don’t delete the placeholders/);
  });

  it('two copies writing as one Mac are told to sync from one of them only, never to erase', () => {
    const { remedy } = problemText({ kind: 'identityConflict', key: 'devices/x/log-000001.dibs' });
    expect(remedy).toBe(
      "Sync Dibs from one of them only: quit the other copy, or turn sync off in it. Don't choose Erase synced data — it stops sync on every Mac.",
    );
  });

  it('a wait for files to download names the provider and says how to keep the folder downloaded', () => {
    const onedrive = { kind: 'oneDrive', name: 'OneDrive (contoso.com)', warning: null, pinHint: 'To keep it on this Mac: in Finder, Control-click the Dibs Sync folder and choose Always Keep on This Device.', afterErase: '' } as const;
    const { sentence, remedy } = problemText({ kind: 'waitingForICloud', objects: 12 }, onedrive);
    expect(sentence).toBe("OneDrive (contoso.com) hasn't downloaded 12 sync files to this Mac yet.");
    expect(remedy).toMatch(/Always Keep on This Device/);
    expect(settingsSentence(status({ provider: onedrive, folderIsICloud: false, folder: '/Users/me/Library/CloudStorage/OneDrive-contoso.com/Dibs Sync' }))).toMatch(/^Synced through OneDrive \(contoso\.com\)\./);
  });

  it('a late eviction is visible and says no download was triggered', () => {
    const onedrive = { kind: 'oneDrive', name: 'OneDrive (contoso.com)', warning: null, pinHint: null, afterErase: '' } as const;
    const { sentence, remedy } = problemText({ kind: 'evictedDuringRead', objects: 2 }, onedrive);
    expect(sentence).toBe('OneDrive (contoso.com) evicted 2 sync files while Dibs was reading them.');
    expect(remedy).toMatch(/skipped the read without downloading anything/);
  });

  it('a copy of a folder the provider made is named, and moving it away waits until every Mac syncs', () => {
    const { sentence, remedy } = problemText({ kind: 'duplicateFolder', folder: 'devices 2' });
    expect(sentence).toMatch(/“devices 2”/);
    expect(sentence).toMatch(/another Mac's history may be in it/);
    expect(remedy).toMatch(/^If one of your Macs doesn't list the others/);
  });

  it('a wrong key points at the recovery code, and a download in flight is not called damage', () => {
    expect(problemText({ kind: 'wrongKey', objects: 1 }).remedy).toMatch(/recovery code/);
    // Never an unconditional "join that Mac": the files may be an erased copy's, or planted.
    expect(problemText({ kind: 'wrongKey', objects: 1 }).remedy).toMatch(/^If one of your Macs/);
    expect(problemText({ kind: 'waitingForICloud', objects: 2 }).sentence).not.toMatch(/damage/i);
  });

  it('a Mac whose files have all gone is named, and the remedies are Forget that Mac, Erase synced data, or the files back', () => {
    const { sentence, remedy } = problemText({ kind: 'vanished', device: 'd', name: 'Studio' });
    expect(sentence).toMatch(/^Every file of Studio has gone from the sync folder/);
    expect(sentence).toMatch(/this Mac stopped sending/);
    expect(remedy).toMatch(/Forget that Mac/);
    expect(remedy).toMatch(/Erase synced data/);
    expect(problemText({ kind: 'vanished', device: 'd', name: '' }).sentence).toMatch(/^Every file of another of your Macs has gone/);
  });

  it('Forget that Mac asks first, says what it does on every Mac, and how it is undone', () => {
    const text = forgetMacText({ kind: 'vanished', device: 'd', name: 'Studio' });
    expect(text).toMatch(/^Forget Studio\?/);
    expect(text).toMatch(/your other Macs/);
    expect(text).toMatch(/If Studio syncs again, your Macs follow it again/);
    // Never the way out of an erase whose statement went missing: that is Erase synced data.
    expect(text).toMatch(/choose Erase synced data instead/);
  });
});

describe('the notes', () => {
  it('names the letter and both clips when an alias moved, and the Mac when history was erased', () => {
    expect(noteText({ kind: 'aliasMoved', id: 'x', letter: 't', fromTitle: 'old token', toTitle: 'deploy token' })).toBe(
      '⌥T now opens “deploy token” — it was set on another Mac. “old token” no longer has it.',
    );
    // Another Mac's Erase everything takes the boards and snippets too (the owner's ruling 3), and
    // leaves what it never knew of: it said "history" alone (the final hunt's item 9).
    expect(noteText({ kind: 'historyErased', id: 'y', deviceName: 'Studio', erasedAt: '12:00' })).toBe(
      'Your clipboard history, boards and snippets were erased on Studio (12:00), so they were erased here too. Notes and clips that never left this Mac were kept.',
    );
  });

  it('says once that a board or a snippet another Mac also named is shown under a suffix', () => {
    expect(noteText({ kind: 'nameTaken', id: 'n', item: 'snippet', name: 'sig', shownAs: 'sig-2' })).toBe(
      'Another snippet is also named ;sig, so this one is ;sig-2 on all your Macs.',
    );
    expect(noteText({ kind: 'nameTaken', id: 'm', item: 'board', name: 'Acme', shownAs: 'Acme (2)' })).toBe(
      'Another board is also named “Acme”, so this one is “Acme (2)” on all your Macs.',
    );
  });

  it('names the item a change of could not be sent, and why', () => {
    expect(noteText({ kind: 'notSent', id: 'n', item: 'note', title: 'Draft', why: 'it is too large for sync to send' })).toBe(
      'The note “Draft” did not sync to your other Macs: it is too large for sync to send. It stays as it is on this Mac.',
    );
    expect(noteText({ kind: 'notSent', id: 's', item: 'snippet', title: '', why: 'sync could not write it' })).toBe(
      'A snippet did not sync to your other Macs: sync could not write it. It stays as it is on this Mac.',
    );
  });
});

describe('what stayed here, and the settings sentence', () => {
  it('counts hidden clips, says one hidden after it synced was already sent, and nothing when there were none', () => {
    expect(keptHereText({ hidden: 2 })).toBe(
      '2 hidden clips: a clip hidden before it syncs never leaves this Mac; one hidden after it synced shows only its name on your other Macs from then on.',
    );
    expect(keptHereText({ hidden: 1 })).toMatch(/^1 hidden clip: /);
    expect(keptHereText({})).toBeNull();
  });

  it('says the data is encrypted on this Mac, and names the folder', () => {
    expect(settingsSentence(status())).toMatch(/^Synced through iCloud Drive\. Everything is encrypted on this Mac/);
    const dropbox = { kind: 'dropbox', name: 'Dropbox', warning: null, pinHint: null, afterErase: '' } as const;
    expect(settingsSentence(status({ folderIsICloud: false, folder: '/Users/me/Dropbox/Dibs Sync', provider: dropbox }))).toMatch(/^Synced through Dropbox\./);
    expect(settingsSentence(status({ folderIsICloud: false, folder: '/Users/me/Dropbox/Dibs Sync', provider: null }))).toMatch(/Dropbox/);
    expect(settingsSentence(status({ enabled: false, state: 'off' }))).toMatch(/^Sync is off\./);
    expect(settingsSentence(status({ enabled: false, state: 'off', problems: [{ kind: 'retired' }] }))).toMatch(/erased on another Mac/);
  });
});

describe('what the Clear and Erase sheets say about the other Macs', () => {
  it('names the other Macs, says notes stay, and says what stays in iCloud Drive and for how long', () => {
    const [there, stays] = eraseSyncText(status());
    // The boards and snippets go there too, and what never left Air stays (the final hunt's item 9).
    expect(there).toBe(
      'Sync is on, so Air erases its clipboard history, boards and snippets too when it next syncs, and says they were erased on this Mac. Notes stay on every Mac, as do clips that never left Air and anything copied there after that.',
    );
    expect(stays).toContain('Encrypted copies stay in the Dibs Sync folder in iCloud Drive');
    expect(stays).toContain('Settings › Sync › Erase synced data');
    expect(stays).toContain('Recently Deleted for 30 days');
    expect(stays).toContain('does not compact');
  });

  it('lists several Macs, and a folder that is not iCloud Drive says so without promising 30 days', () => {
    const three = status({
      folderIsICloud: false,
      folder: '/Users/me/Dropbox/Dibs Sync',
      provider: null,
      devices: [
        { deviceId: 'a', name: 'Studio', appVersion: '0.4.0', lastReadAt: '', thisMac: true },
        { deviceId: 'b', name: 'Air', appVersion: '0.4.0', lastReadAt: '', thisMac: false },
        { deviceId: 'c', name: 'iMac', appVersion: '0.4.0', lastReadAt: '', thisMac: false },
      ],
    });
    const [there, stays] = eraseSyncText(three);
    expect(there).toContain('Air and iMac erase their clipboard history, boards and snippets too when they next sync, and say they were erased on this Mac.');
    expect(there).toContain('as do clips that never left those Macs');
    expect(stays).toContain('the sync folder');
    expect(stays).not.toContain('30 days');
    expect(clearSyncText(three)).toBe('Sync is on, so Air and iMac clear them too.');
  });

  it('says nothing of other Macs when sync is off here, and nothing about clearing when none has joined', () => {
    expect(eraseSyncText(status({ enabled: false, state: 'off', hasKey: false }))).toEqual([]);
    // On, but it could not start here (the folder's drive is not connected): the erase waits.
    const stopped = status({ state: 'problem', devices: [], problems: [{ kind: 'folderMissing', why: 'it is not mounted' }] });
    expect(eraseSyncText(stopped)[0]).toContain('not running on this Mac right now');
    expect(eraseSyncText(stopped)[0]).toContain('the next time it syncs');
    expect(clearSyncText(stopped)).toBeNull();
    expect(clearSyncText(status({ enabled: false, state: 'off' }))).toBeNull();
    const alone = status({ devices: [{ deviceId: 'a', name: 'Studio', appVersion: '0.4.0', lastReadAt: '', thisMac: true }] });
    expect(eraseSyncText(alone)).toEqual(['No other Mac has joined this Mac’s sync, so nothing from your history has left it: the erase is this Mac’s alone.']);
    expect(clearSyncText(alone)).toBeNull();
    // Alone, with the backup on (FX-S1's `publishing`): the history is in the folder.
    const backedUp = { ...alone, publishing: { allowed: true, reason: 'backup' } } as SyncStatusView;
    expect(eraseSyncText(backedUp)[0]).toBe('Sync is on, so a Mac that joins later does not keep any of it.');
    expect(eraseSyncText(backedUp)[1]).toContain('Encrypted copies stay');
  });
});

describe('an erase the other Macs were not told of', () => {
  const unsent = (over: Partial<SyncStatusView> = {}) =>
    status({ state: 'problem', problems: [{ kind: 'eraseNotSent', why: 'the sync key could not be read from the Keychain' }], ...over });

  it('is said with its reason, that the other Macs keep their copies, and how to send it', () => {
    const { sentence, remedy } = problemText({ kind: 'eraseNotSent', why: 'the sync key could not be read from the Keychain' });
    expect(sentence).toContain('your other Macs were not told: the sync key could not be read from the Keychain');
    expect(sentence).toContain('still have their copies');
    expect(remedy).toContain('Try again');
  });

  it('makes neither sheet promise that the other Macs erase or clear', () => {
    for (const s of [unsent(), unsent({ enabled: false, state: 'off', devices: [] })]) {
      const erase = eraseSyncText(s);
      expect(erase.join(' ')).toContain('have not been told of the last erase');
      expect(erase.join(' ')).not.toMatch(/erases? (its|their) (cop(y|ies)|clipboard history)/);
      expect(clearSyncText(s)).not.toMatch(/clears? them too/);
    }
  });
});

describe('what stayed on this Mac', () => {
  it('counts copied files and clips made from ones that stay here, as Rust tallies them', () => {
    expect(keptHereText({ 'file reference': 2, 'made from a clip kept here': 1 })).toBe(
      '2 copied files, 1 clip made from one that stays here stayed on this Mac and were not synced.',
    );
    expect(keptHereText({ 'file reference': 1 })).toBe('1 copied file stayed on this Mac and was not synced.');
  });

  it('keptHereText names copies from password managers and clips marked private', () => {
    // 0.5.0: `sync::local::tally`'s names for a copy from a password manager (recorded with
    // "Never capture from password managers" off) and one an app marked concealed that an
    // exception let in. Dropped, the line said nothing about why they did not reach the other Mac.
    expect(keptHereText({ 'password manager': 1 })).toBe(
      '1 copy from password managers stayed on this Mac and was not synced.',
    );
    expect(keptHereText({ 'password manager': 2, 'marked concealed': 3 })).toBe(
      '2 copies from password managers, 3 clips marked private by their app stayed on this Mac and were not synced.',
    );
    expect(keptHereText({ 'marked concealed': 1 })).toBe(
      '1 clip marked private by its app stayed on this Mac and was not synced.',
    );
  });
});

describe('ready, before another Mac joins (the owner\'s ruling 1)', () => {
  it('says ready either way round — this Mac joining another, or another joining it — and with the copy kept alone', () => {
    // "Until another of your Macs joins it" contradicted ADD_A_MAC's advice beside it, which has
    // this Mac type another's code under Join (the re-check's #21).
    const ready = status({ state: 'off', devices: [], noticeKind: 'ready', notice: 'Sync is ready.', hasKey: false });
    expect(settingsSentence(ready)).toBe(
      'Sync is ready. Nothing from your history leaves this Mac until it syncs with another of your Macs, or you keep a copy in the sync folder.',
    );
    expect(footerDetail(ready)).not.toMatch(/joins it/);
  });

  const lone = (over: Partial<SyncStatusView> = {}) =>
    status({ devices: [{ deviceId: 'a', name: 'Studio', appVersion: '0.4.0', lastReadAt: '', thisMac: true }], ...over });

  it('says Sync ready, never Synced, and that nothing leaves this Mac — with no key yet, and alone with one', () => {
    for (const s of [status({ state: 'off', devices: [], noticeKind: 'ready', notice: 'Sync is ready.', hasKey: false }), lone()]) {
      expect(footerWord(s)).toBe('Sync ready');
      expect(footerDetail(s)).toContain('Nothing from your history leaves this Mac until it syncs with another of your Macs, or you keep a copy in the sync folder.');
      expect(footerDetail(s)).toContain('Show recovery code');
      expect(settingsSentence(s)).toContain('Nothing from your history leaves this Mac until it syncs with another of your Macs, or you keep a copy in the sync folder.');
    }
  });

  it('reads Synced once another Mac has joined, or the backup is on', () => {
    expect(footerWord(status())).toBe('Synced');
    const backedUp = { ...lone(), publishing: { allowed: true, reason: 'backup' } } as SyncStatusView;
    expect(footerWord(backedUp)).toBe('Synced');
    expect(settingsSentence(backedUp, true)).toMatch(/an encrypted copy of this Mac's history is kept there/);
  });

  it('a Mac that has just joined is said on both, once', () => {
    expect(joinedText(status(), new Set())).toBe(
      'Air and this Mac now sync: your clipboard history, pins, notes, boards and snippets go between them, encrypted.',
    );
    expect(joinedText(status(), new Set(['b']))).toBeNull();
  });
});

describe('why sync is not running reaches the screen (upgrade-sync-ux #5)', () => {
  const stopped = (noticeKind: SyncStatusView['noticeKind'], notice: string) => status({ state: 'off', devices: [], noticeKind, notice });

  it('in the footer and as Settings\' headline, in Rust\'s own words', () => {
    const cases: Array<[SyncStatusView['noticeKind'], string | null]> = [
      ['anotherMac', 'Sync waiting'],
      ['downloading', 'Syncing…'],
      ['keychain', 'Sync problem'],
      ['couldNotStart', 'Sync problem'],
      ['iCloudOff', null],
    ];
    for (const [kind, word] of cases) {
      const s = stopped(kind, `the ${kind} notice`);
      expect(footerWord(s), String(kind)).toBe(word);
      expect(settingsSentence(s), String(kind)).toBe(`the ${kind} notice`);
      if (word !== null) expect(footerDetail(s)).toBe(`the ${kind} notice`);
    }
  });

  it('a hint while sync runs is shown under the headline, not as a stop', () => {
    const s = status({ noticeKind: 'alsoHereJoinIt', notice: 'Another copy of Dibs also set up sync in this folder.' });
    expect(footerWord(s)).toBe('Synced');
    expect(settingsHint(s)).toBe('Another copy of Dibs also set up sync in this folder.');
  });
});

describe('a change waiting for room is not a problem (s4-recheck b)', () => {
  const wait: WaitingProblem = { kind: 'waiting', count: 2, why: 'the board “Acme” is full here' };
  it('reads Synced, and says what waits and that nothing is to be done', () => {
    const s = status({ state: 'problem', problems: [wait] as unknown as SyncProblem[] });
    expect(footerWord(s)).toBe('Synced');
    expect(footerDetail(s)).toContain('2 changes from your other Macs wait here: the board “Acme” is full here.');
    expect(problemText(wait).remedy).toMatch(/^Nothing to do/);
    const both = status({ state: 'problem', problems: [wait, { kind: 'diskFull' }] as unknown as SyncProblem[] });
    expect(footerWord(both)).toBe('Sync problem');
  });
});

describe('times', () => {
  const now = new Date('2026-10-30T12:00:00Z');
  it('are said as a person says them, and anything else as it came', () => {
    expect(humanTime('2026-10-30T11:59:40Z', now)).toBe('just now');
    expect(humanTime('2026-10-30T11:55:00Z', now)).toBe('5 minutes ago');
    expect(humanTime('2026-10-30T11:59:00Z', now)).toBe('1 minute ago');
    expect(humanTime('2026-10-30T09:00:00Z', now)).toMatch(/^(today|yesterday) at /);
    expect(humanTime('2026-10-28T09:00:00Z', now)).toMatch(/^on .+ at /);
    expect(humanTime('10:02', now)).toBe('10:02');
    expect(humanTime(null, now)).toBe('');
  });
});

describe('the verbs that end a synced copy', () => {
  it('Erase synced data says each Mac removes its own, what a Mac that never syncs leaves, and what the provider keeps', () => {
    const text = eraseSyncedDataText(status());
    expect(text).toContain('This Mac removes its own files there now, and deletes the key that unlocks them.');
    expect(text).toContain('Air stops and removes its own files the next time it syncs');
    expect(text).toContain('files of a Mac that never syncs again stay until you delete the folder in Finder');
    expect(text).toContain('Recently Deleted for 30 days');
    const unknown = eraseSyncedDataText(status({ folderIsICloud: false, folder: '/Users/me/Dropbox/Dibs Sync', provider: null }));
    expect(unknown).toContain('Dropbox, OneDrive');
    expect(unknown).not.toContain('30 days');
  });

  it('Erase synced data says it deletes the key too, and what this folder’s provider keeps, never that the copies are gone', () => {
    const syncthing = {
      kind: 'syncthing',
      name: 'Syncthing',
      warning: null,
      pinHint: null,
      afterErase: 'Your other Macs delete their copies when they next connect. If File Versioning is on for this folder, each Mac keeps old copies in the hidden .stversions folder; empty it on every Mac.',
    } as const;
    const text = eraseSyncedDataText(status({ folderIsICloud: false, folder: '/Users/me/Sync/Dibs Sync', provider: syncthing }));
    expect(text).toContain('This Mac removes its own files there now, and deletes the key that unlocks them.');
    expect(text).toContain('.stversions');
    expect(text).not.toContain('Recently Deleted');
    expect(text).not.toMatch(/cannot be read|are gone/);
  });

  it('A Mac was lost says what it retires, who types the new code, and what the lost Mac can and cannot still read', () => {
    const text = lostMacText(status());
    expect(text).toContain('retires the recovery code it holds');
    expect(text).toContain('keeps whatever it had already synced');
    expect(text).toContain('can read nothing written from now on');
    expect(text).toContain('appleid.apple.com');
  });

  it('A Mac was lost sends the new code to the Macs still used, never the lost one, and says it cannot be undone', () => {
    // The list of this copy's Macs names the lost one too: "type on Air" told the user to type the
    // new code on the very Mac that was stolen (the final hunt's item 7).
    expect(lostMacText(status())).toBe(
      'Lost a Mac, or had one stolen? This retires the recovery code it holds: every Mac that has it — the lost one too, if it ever runs Dibs again — stops syncing. ' +
        'This Mac then starts a new synced copy with a new recovery code, which you type under Join on each Mac you still use — not the lost one. ' +
        'The lost Mac keeps whatever it had already synced, on its own disk, but can read nothing written from now on. This cannot be undone. ' +
        'If it is still signed in to your Apple Account, remove it at appleid.apple.com › Devices so it can no longer reach iCloud Drive, and change any password you copied on it.',
    );
    expect(lostMacText(status())).not.toMatch(/on Air/);
  });

  it('A Mac was lost says how to cut the lost Mac off from the folder for the provider that carries it', () => {
    const dropbox = { kind: 'dropbox', name: 'Dropbox', warning: null, pinHint: null, afterErase: '' } as const;
    const atDropbox = lostMacText(status({ folderIsICloud: false, folder: '/Users/me/Dropbox/Dibs Sync', provider: dropbox }));
    expect(atDropbox).toMatch(/This cannot be undone\. Remove its access to the sync folder in Dropbox, and change any password you copied on it\.$/);
    expect(atDropbox).not.toContain('Apple Account');
    // Not known: the final hunt's sentence, naming the usual ones.
    expect(lostMacText(status({ folderIsICloud: false, folder: '/Volumes/Share/Dibs Sync', provider: null }))).toMatch(
      /Remove its access to the sync folder \(Dropbox, OneDrive, Google Drive or the shared drive\), and change any password you copied on it\.$/,
    );
    // A folder Dibs knows nothing copies: an app it does not recognise may (the re-check's #21).
    const plain = { kind: 'thisMac', name: 'a folder on this Mac', warning: null, pinHint: null, afterErase: '' } as const;
    expect(lostMacText(status({ folderIsICloud: false, folder: '/Users/me/Shared/Dibs Sync', provider: plain }))).toMatch(
      /This cannot be undone\. If an app copies the sync folder to your Macs, remove the lost Mac’s access in that app, and change any password you copied on it\.$/,
    );
    // A drive: nothing to take away from afar.
    const drive = { kind: 'drive', name: 'the drive “BACKUP”', warning: null, pinHint: null, afterErase: '' } as const;
    expect(lostMacText(status({ folderIsICloud: false, folder: '/Volumes/BACKUP/Dibs Sync', provider: drive }))).toMatch(
      /This cannot be undone\. Change any password you copied on it\.$/,
    );
    // A folder in iCloud Drive that is not the default one is still iCloud Drive's.
    const inICloud = { kind: 'iCloudDrive', name: 'iCloud Drive', warning: null, pinHint: null, afterErase: '' } as const;
    expect(lostMacText(status({ folderIsICloud: false, folder: '/Users/me/Library/Mobile Documents/com~apple~CloudDocs/Sync', provider: inICloud }))).toContain('appleid.apple.com');
  });

  it('Erase synced data ends with what every Mac keeps, that it cannot be undone, and how to sync again from sync off', () => {
    const syncthing = { kind: 'syncthing', name: 'Syncthing', warning: null, pinHint: null, afterErase: 'Syncthing’s sentence.' } as const;
    // FX-P's per-provider sentence (R37) stays in the middle; the final hunt's tail around it.
    // "Choose Show recovery code" alone is not offered with sync off and no key (`recovery_code`).
    expect(eraseSyncedDataText(status({ folderIsICloud: false, folder: '/Users/me/Sync/Dibs Sync', provider: syncthing }))).toMatch(
      /Each Mac keeps its own history, pins, notes, boards and snippets\. Syncthing’s sentence\. This cannot be undone\. To sync again, turn sync on in Settings › Sync on one Mac, choose Show recovery code there, and type the new code under Join on the others\.$/,
    );
  });

  it('with sync off but a synced copy in the folder, the Erase sheet says the copy stays', () => {
    const [off] = eraseSyncText(status({ enabled: false, state: 'off', hasKey: true }));
    expect(off).toContain('your other Macs keep their copies');
    expect(off).toContain('Erase synced data');
  });

  it('while the status is not read yet, the sheets say what is true either way', () => {
    expect(eraseSyncText(null)[0]).toMatch(/^If this Mac syncs with your other Macs, they erase their copies too/);
    expect(clearSyncText(null)).toMatch(/^If this Mac syncs with your other Macs/);
  });
});

describe('the final round (ff2-life)', () => {
  const lone = (over: Partial<SyncStatusView> = {}) =>
    status({ devices: [{ deviceId: 'a', name: 'Studio', appVersion: '0.4.0', lastReadAt: '', thisMac: true }], ...over });
  const kept = () => lone({ publishing: { allowed: false, reason: 'oneMac', copyInFolder: true } });

  it('L1: alone with the backup\'s copy kept, says removals still reach it, and nothing new leaves', () => {
    expect(footerWord(kept())).toBe('Sync ready');
    expect(footerDetail(kept())).toContain(COPY_KEPT_SENTENCE);
    expect(settingsSentence(kept())).toContain('Its earlier encrypted copy is still in the sync folder');
    const erase = eraseSyncText(kept());
    expect(erase[0]).toBe(
      'No other Mac has joined this Mac’s sync, but its earlier encrypted copy is in the Dibs Sync folder in iCloud Drive: the erase is sent there too, so a Mac that joins later does not get what you erase.',
    );
    expect(erase.join(' ')).not.toContain('nothing from your history has left it');
    expect(erase[1]).toContain('Encrypted copies stay');
  });

  it('L1: with sync off and a key, says the copy stays and a later Mac would get what is erased', () => {
    expect(eraseSyncText(status({ enabled: false, state: 'off', hasKey: true }))).toEqual([
      'Sync is off on this Mac, so your other Macs keep their copies. This Mac is not sending to the sync folder now, but its earlier encrypted copy is still there, and a Mac that joins later would get what you erase. To remove it, choose Settings › Sync › Erase synced data.',
    ]);
  });

  it('L1: the backup-off sheet says what removing does, and what the provider keeps', () => {
    const text = removeCopyText(kept());
    expect(text).toMatch(/^Remove this Mac’s encrypted copy from iCloud Drive too\?/);
    expect(text).toContain('a Mac you set up later would get it');
    expect(text).toContain('sync stays ready');
    expect(text).toContain('Recently Deleted for 30 days');
  });

  it('L8: in the safe mode the footer says Sync off, and why', () => {
    const notice = "Dibs couldn't read its settings, so sync is off until they are fixed: nothing is read from or written to the sync folder.";
    const safe = status({ enabled: false, state: 'off', noticeKind: 'safeMode', notice });
    expect(footerWord(safe)).toBe('Sync off');
    expect(footerDetail(safe)).toBe(notice);
    expect(settingsSentence(safe)).toBe(notice);
  });

  it('L12: a retirement says who, and after a lost Mac which code to type here', () => {
    const retired = (lost: boolean) => status({ enabled: false, state: 'off', problems: [{ kind: 'retired' }], retirement: { by: 'Studio', lost } });
    expect(retiredText(retired(true))).toBe(
      'Studio started a new synced copy after a Mac was lost, so this Mac stopped syncing. Type the new recovery code shown in Settings › Sync on Studio under Join, here.',
    );
    expect(settingsSentence(retired(false))).toBe('Synced data was erased on Studio, so this Mac stopped syncing. Your history here is untouched.');
    expect(retiredText(status({ problems: [{ kind: 'retired' }], retirement: null }))).toBe(problemText({ kind: 'retired' }).sentence);
  });

  it('L13: a Mac waited for is named in the footer and in Settings, never "Syncing…" alone', () => {
    const waiting = status({ state: 'syncing', pending: 1, waitingFor: ['Air'] });
    expect(footerWord(waiting)).toBe('Waiting for Air’s files…');
    expect(footerDetail(waiting)).toMatch(/^Waiting for Air’s files… They have all gone from the sync folder, so this Mac sends nothing/);
    expect(settingsSentence(waiting)).toMatch(/^Waiting for Air’s files…/);
  });

  it('L15: the move sheet names the folder the others use', () => {
    expect(moveFolderText(status(), '“Dropbox › Dibs Sync”')).toBe(
      'Air syncs with this Mac through “x” in iCloud Drive. Move this Mac to “Dropbox › Dibs Sync”? It stops syncing with it until you choose the same folder there too, and it says this Mac left. Nothing is deleted: the old folder keeps what this Mac sent there.',
    );
    const now = new Date('2026-10-30T12:00:00Z');
    const stale = status({ devices: [
      { deviceId: 'a', name: 'Studio', appVersion: '0.4.0', lastReadAt: '2026-10-30T11:00:00Z', thisMac: true },
      { deviceId: 'b', name: 'Air', appVersion: '0.4.0', lastReadAt: '2026-10-27T09:00:00Z', thisMac: false },
    ] });
    expect(staleMacsText(stale, now)).toBe(
      'Air hasn’t synced for over a day: it is off or away, or now syncs through another folder. Dibs syncs with it again once it is back in this folder.',
    );
    expect(staleMacsText(status(), now)).toBeNull();
  });

  it('L9: says about how much a join sends, in the units the providers count', () => {
    expect(joinSizeText(1_234_000_000)).toContain('— about 1.2 GB —');
    // Either way round — another Mac joining this one, or this one joining another — in one sentence.
    expect(joinSizeText(42_000_000)).toBe(
      'Whichever Mac joins the other, this Mac sends its history to the sync folder, encrypted — about 42 MB — and your other Mac sends its own there too: check that the folder’s storage has room for both.',
    );
    expect(joinSizeText(10)).toContain('less than 1 MB');
  });
});

describe('which way the code goes, and what a problem asks of the provider (stream ff2-copy)', () => {
  it('adding a Mac types the code of the Mac that already syncs, and the footer says so without a Join below it', () => {
    const alone = status({ devices: [{ deviceId: 'a', name: 'Studio', appVersion: '0.4.0', lastReadAt: '', thisMac: true }] });
    // "Open Settings › Sync on it and type this Mac's code" sent the code the wrong way: Show
    // recovery code on a Mac that does not sync yet makes a second synced copy while the first
    // one's files are still arriving (the final hunt's item 15).
    expect(footerDetail(alone)).toBe(
      'Nothing from your history leaves this Mac until it syncs with another of your Macs, or you keep a copy in the sync folder. To sync with another Mac, open Settings › Sync: if that Mac already syncs, type the recovery code it shows under Join here; otherwise choose Show recovery code and type it under Join on that Mac.',
    );
    expect(footerDetail(alone)).not.toContain('below');
  });

  it('a remounted share or drive is reselected after it is brought back', () => {
    const why = { kind: 'folderMissing', why: 'it is not there' } as const;
    const named = (kind: SyncProvider['kind'], name: string): SyncProvider => ({ kind, name, warning: null, pinHint: null, afterErase: '' });
    expect(problemText(why, named('iCloudDrive', 'iCloud Drive')).remedy).toBe('Turn iCloud Drive on in System Settings, or choose the folder again.');
    // iCloud Drive's switch is no help to a folder in Dropbox (the owner's ruling 4).
    expect(problemText(why, named('dropbox', 'Dropbox')).remedy).toBe('Check that Dropbox is running and signed in on this Mac, or choose the folder again.');
    expect(problemText(why, named('networkVolume', 'the network share “NAS”')).remedy).toBe(
      'Connect to the network share “NAS” again in Finder, then choose the folder again.',
    );
    expect(problemText(why, named('drive', 'the drive “BACKUP”')).remedy).toBe('Plug in the drive “BACKUP”, then choose the folder again.');
    expect(problemText(why, named('syncthing', 'Syncthing')).remedy).toBe('Put the folder back where it was, or choose the folder again.');
    expect(problemText(why).remedy).toBe('Turn iCloud Drive on in System Settings, reconnect the drive, or choose the folder again.');
    for (const kind of ['googleDrive', 'oneDrive', 'sharePoint', 'box', 'fileProvider', 'resilio', 'thisMac'] as const) {
      expect(problemText(why, named(kind, 'X')).remedy, kind).not.toContain('iCloud');
    }
  });

  it('a Mac whose copy was retired is told to show a code to start again, not that the switch starts one', () => {
    // Retired, this Mac forgot the key (`SyncService::round`): on again it is Ready, and a new copy
    // starts only with Show recovery code (the owner's ruling 1).
    expect(problemText({ kind: 'retired' }).remedy).toBe(
      'If your other Mac shows a new recovery code, type it under Join to sync again. Otherwise turn sync on again, choose Show recovery code, and type that code under Join on your other Macs.',
    );
  });
});

describe('the final re-check (ff2-life2)', () => {
  it('#3: a move while the copy is in the folder asks to remove it, saying what it no longer hears and what the provider keeps', () => {
    const lone = status({ devices: [{ deviceId: 'a', name: 'Studio', appVersion: '0.4.0', lastReadAt: '', thisMac: true }] });
    expect(moveCopyText(lone, '“Dropbox › Dibs Sync”')).toBe(
      'This Mac’s encrypted copy is in iCloud Drive. Move this Mac to “Dropbox › Dibs Sync”? Left there, the copy no longer hears what you delete, hide or erase here, and a Mac you set up later with this Mac’s code would still get it. Remove it from iCloud Drive first? iCloud Drive keeps deleted files in Recently Deleted for 30 days. To remove them now: iCloud.com › Drive › Recently Deleted › Delete All. Time Machine backups of your Macs may still hold copies.',
    );
  });
});
