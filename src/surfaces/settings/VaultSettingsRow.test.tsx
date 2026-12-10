/**
 * Settings › Obsidian's sentences: what the copy would do, and what the index left out.
 */
import { describe, expect, it } from 'vitest';
import { copiedSentence, copySentence, vaultSentence } from './VaultSettingsRow';
import { fakeVaultStatus } from '../clipboard/testing';

describe('the copy of Dibs notes', () => {
  it('says what happens to each note, and never promises a numbered duplicate', () => {
    const plan = {
      applied: false,
      written: 0,
      files: [
        { noteId: 'a', path: 'Dibs/A.md', state: 'new' },
        { noteId: 'b', path: 'Dibs/B.md', state: 'copied' },
        { noteId: 'c', path: 'Dibs/C.md', state: 'changed' },
        { noteId: 'd', path: 'Dibs/D.md', state: 'taken' },
      ],
    };
    const said = copySentence(plan);
    expect(said).toContain('Copy 1 of 4');
    // The folder Rust copies into, `vault::notes_files::FOLDER`: a sentence naming another folder
    // sends the user looking for notes that are not there (tests/identity.rs pins the name).
    expect(said).toContain('Dibs notes to the “Dibs” folder in your vault');
    expect(said).toContain('1 changed in Dibs since it was copied, and is not rewritten');
    expect(said).toContain('nothing is overwritten or numbered');
  });

  // FIN round 2: one note of a kind read "1 are there already", "1 were deleted …".
  it('one note of a kind is one, and two are two', () => {
    const plan = (n: number) => ({
      applied: false,
      written: 0,
      files: ['new', 'copied', 'changed', 'taken', 'missing', 'not_downloaded', 'templater'].flatMap((state) =>
        Array.from({ length: n }, (_, i) => ({ noteId: `${state}${i}`, path: `Dibs/${state}${i}.md`, state })),
      ),
    });
    expect(copySentence(plan(1))).toBe(
      'Copy 1 of 7 Dibs notes to the “Dibs” folder in your vault, each as its title.md holding exactly what you wrote? ' +
        '1 is there already. 1 changed in Dibs since it was copied, and is not rewritten. ' +
        '1 has a name another file already has, and is skipped — nothing is overwritten or numbered. ' +
        '1 was deleted from the vault after copying, and is not made again. ' +
        '1 is in the cloud and not on this Mac, so Dibs did not download or compare it. ' +
        '1 holds <%, which Templater would run, and is skipped. Your notes stay in Dibs as well.',
    );
    expect(copySentence(plan(2))).toBe(
      'Copy 2 of 14 Dibs notes to the “Dibs” folder in your vault, each as its title.md holding exactly what you wrote? ' +
        '2 are there already. 2 changed in Dibs since they were copied, and are not rewritten. ' +
        '2 have a name another file already has, and are skipped — nothing is overwritten or numbered. ' +
        '2 were deleted from the vault after copying, and are not made again. ' +
        '2 are in the cloud and not on this Mac, so Dibs did not download or compare them. ' +
        '2 hold <%, which Templater would run, and are skipped. Your notes stay in Dibs as well.',
    );
    const one = { applied: false, written: 0, files: [{ noteId: 'a', path: 'Dibs/A.md', state: 'new' }] };
    expect(copySentence(one)).toBe(
      'Copy 1 of 1 Dibs note to the “Dibs” folder in your vault, as its title.md holding exactly what you wrote? Your note stays in Dibs as well.',
    );
  });

  it('what the copy did says one note, or how many', () => {
    expect(copiedSentence(1)).toBe('Copied 1 note to the vault.');
    expect(copiedSentence(3)).toBe('Copied 3 notes to the vault.');
  });
});

describe('the status sentence', () => {
  it('names the macOS signal and says Dibs does not lock a nonlocal vault', () => {
    const warning =
      'This vault is on a volume macOS does not mark as local. Some such filesystems, including SMB and NFS, can place an append at a cached end while another computer saves. Dibs does not lock notes. If more than one computer can edit this vault, use only one at a time.';
    const status = fakeVaultStatus({ message: warning });

    expect(vaultSentence(status)).toContain(warning);
  });

  it('shows the nonlocal-volume warning in every state that still permits a vault write', () => {
    const warning =
      'This vault is on a volume macOS does not mark as local. Some such filesystems, including SMB and NFS, can place an append at a cached end while another computer saves. Dibs does not lock notes. If more than one computer can edit this vault, use only one at a time.';

    for (const state of ['ready', 'indexing', 'erased', 'error']) {
      const sentence = vaultSentence(fakeVaultStatus({ state, message: warning }));
      expect(sentence, `${state} hid the nonlocal append warning`).toContain(warning);
    }
  });

  it('counts notes in iCloud that were not downloaded', () => {
    expect(vaultSentence(fakeVaultStatus({ dataless: 4 }))).toContain('4 notes in iCloud and not on this Mac');
  });
});
