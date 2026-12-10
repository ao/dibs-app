/**
 * The snippet commands go to Rust one at a time, in the order the panel asked (re-check of bug hunt
 * 040 #6). They run off the main thread now, where two that are in flight together can finish in
 * either order; so each waits for the one before it to answer. A paste is the exception: it can
 * wait seconds for the keyboard, and nothing it does is ordered against an edit.
 */
import { afterEach, describe, expect, it } from 'vitest';

vi.mock('../../../ipc/client', () => import('../testing'));

import { callsTo, fake, holdCommand, resetFake } from '../testing';
import { createSnippet, deleteSnippet, pasteSnippet, setSnippetSecret, updateSnippet } from './snippetsIpc';

const tick = () => new Promise((done) => setTimeout(done, 30));

afterEach(() => resetFake());

describe('Scenario: snippet commands are sent in turn', () => {
  it('When an edit is still with Rust, Then the next command waits for its answer — and a failed one does not hold the rest up', async () => {
    resetFake();
    const made = await createSnippet('turns', 'Best');
    const release = holdCommand('snippet_update');
    const edit = updateSnippet(made.id, { body: 'Kind regards' });
    const hide = setSnippetSecret(made.id, true);
    await tick();
    expect(callsTo('snippet_set_secret')).toHaveLength(0);
    release();
    await edit;
    await hide;
    expect(callsTo('snippet_set_secret')).toHaveLength(1);

    fake.failures.set('snippet_set_secret', 'refused');
    await expect(setSnippetSecret(made.id, false)).rejects.toThrow('refused');
    fake.failures.delete('snippet_set_secret');
    await expect(updateSnippet(made.id, { body: 'after a refusal' })).resolves.toBeTruthy();
  });

  it('A paste waiting for the keyboard holds no edit up', async () => {
    resetFake();
    const made = await createSnippet('paste', 'Best');
    const release = holdCommand('snippet_paste');
    const pasted = pasteSnippet(made.id, []);
    const gone = deleteSnippet(made.id);
    await tick();
    expect(callsTo('snippet_delete')).toHaveLength(1);
    release();
    await Promise.allSettled([pasted, gone]);
  });
});
