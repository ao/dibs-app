/**
 * The note commands go to Rust one at a time, in the order the editor asked (final hunt 040 #1).
 *
 * `update_note` runs off the main thread since 0.4.0, where two saves in flight can finish in
 * either order: an autosave of "deploy at" still with Rust when the next one, "deploy at four",
 * is sent could land last, and the note kept "deploy at" — the last words lost, with "Saved" on
 * screen. And a delete followed by the editor's unmount flush could reach sync as "saved" after
 * "removed". So each waits for the one before it to answer.
 */
import { afterEach, describe, expect, it } from 'vitest';

vi.mock('../../ipc/client', () => import('./testing'));

import { callsTo, fake, holdCommand, resetFake } from './testing';
import { createNote, deleteNote, getNote, setNotePinned, updateNote } from './notesIpc';

const tick = () => new Promise((done) => setTimeout(done, 30));

afterEach(() => resetFake());

describe('Scenario: note commands are sent in turn', () => {
  it('When an autosave is still with Rust, Then the next save waits for it and the newer text is what stays', async () => {
    resetFake();
    const note = await createNote();
    const release = holdCommand('update_note');
    const first = updateNote(note.id, '', 'deploy at');
    const second = updateNote(note.id, '', 'deploy at four');
    await tick();
    // The second save is not sent while the first is unanswered.
    expect(callsTo('update_note')).toHaveLength(1);
    release();
    await first;
    await second;
    expect(callsTo('update_note').map((c) => c.args.body)).toEqual(['deploy at', 'deploy at four']);
    expect((await getNote(note.id))?.body).toBe('deploy at four');
  });

  it('A delete and the save after it reach Rust in that order, and a pin waits for a save', async () => {
    resetFake();
    const note = await createNote();
    const release = holdCommand('delete_note');
    const gone = deleteNote(note.id);
    const flushed = updateNote(note.id, '', 'typed just before the delete');
    await tick();
    expect(callsTo('update_note')).toHaveLength(0);
    release();
    expect(await gone).toBe(true);
    // Deleted first, so the late save finds nothing: the note is not saved back into existence.
    expect(await flushed).toBeNull();
    expect(fake.notes).toHaveLength(0);

    const kept = await createNote();
    const releaseSave = holdCommand('update_note');
    const saving = updateNote(kept.id, '', 'text');
    const pinning = setNotePinned(kept.id, true);
    await tick();
    expect(callsTo('set_note_pinned')).toHaveLength(0);
    releaseSave();
    await saving;
    expect((await pinning)?.pinned).toBe(true);
  });

  it('A refused save holds nothing up', async () => {
    resetFake();
    const note = await createNote();
    fake.failures.set('update_note', 'disk full');
    await expect(updateNote(note.id, '', 'x')).rejects.toThrow('disk full');
    fake.failures.delete('update_note');
    expect((await updateNote(note.id, '', 'after a refusal'))?.body).toBe('after a refusal');
  });
});
