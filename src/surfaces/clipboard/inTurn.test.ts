/**
 * The queue a family's commands are sent through (`inTurn.ts`) goes on whatever the command before
 * did — answered, refused, threw — and never sends the next one before this one's own answer, however
 * long it takes. A caller left waiting a minute is told its command may still finish.
 *
 * ff2's first version gave up on a command after a minute and sent the next while Rust was still
 * running the first (the UI re-check, #9): a retry then flipped a pin twice, made a second note,
 * snippet or board, or ran an undo before its delete.
 *
 * On a fake clock: the minute is never waited out.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { commandQueue, STILL_RUNNING, StillRunning, UNANSWERED_AFTER_MS } from './inTurn';

/** A command whose answer the test gives, when it likes — or never. */
function held<T>(): { send: () => Promise<T>; sent: () => boolean; answer: (value: T) => void; refuse: (reason: unknown) => void } {
  let sent = false;
  let answer: (value: T) => void = () => {};
  let refuse: (reason: unknown) => void = () => {};
  const promise = new Promise<T>((yes, no) => {
    answer = yes;
    refuse = no;
  });
  return {
    send: () => {
      sent = true;
      return promise;
    },
    sent: () => sent,
    answer: (value) => answer(value),
    refuse: (reason) => refuse(reason),
  };
}

/** What a promise came to, without leaving a refusal unheard while the clock moves. */
function outcome<T>(promise: Promise<T>): Promise<{ value: T } | { reason: unknown }> {
  return promise.then(
    (value) => ({ value }),
    (reason: unknown) => ({ reason }),
  );
}

const settled = () => vi.advanceTimersByTimeAsync(0);

beforeEach(() => vi.useFakeTimers());
afterEach(() => vi.useRealTimers());

describe('Scenario: a command before this one did not answer as asked', () => {
  it('When it is refused while the next waits, Then the next is sent, and each caller hears its own answer', async () => {
    const inTurn = commandQueue();
    const first = held<string>();
    const second = held<string>();
    const refused = inTurn(first.send);
    const answered = inTurn(second.send);
    await settled();
    expect(first.sent()).toBe(true);
    expect(second.sent()).toBe(false);

    first.refuse(new Error('that board is gone'));
    await expect(refused).rejects.toThrow('that board is gone');
    await settled();
    expect(second.sent()).toBe(true);
    second.answer('moved');
    await expect(answered).resolves.toBe('moved');
  });

  it('When it throws instead of answering, Then that is its refusal, and the next is sent', async () => {
    const inTurn = commandQueue();
    const thrown = inTurn(() => {
      throw new Error('no webview');
    });
    const next = inTurn(() => Promise.resolve(7));
    await expect(thrown).rejects.toThrow('no webview');
    await expect(next).resolves.toBe(7);
  });

  it('When it answers only at 70 s, Then its caller hears at 60 s that it may still finish, and the one queued at 61 s is sent only once it has answered', async () => {
    const inTurn = commandQueue();
    const late = vi.fn();
    inTurn.onLate(late);
    const slow = held<string>();
    const after = held<string>();
    const heard = outcome(inTurn(slow.send));

    await vi.advanceTimersByTimeAsync(UNANSWERED_AFTER_MS);
    const told = await heard;
    expect('reason' in told && told.reason).toBeInstanceOf(StillRunning);
    expect('reason' in told && (told.reason as Error).message).toBe(STILL_RUNNING);

    // A retry, or the next key, at 61 s: it waits for the command still with Rust.
    await vi.advanceTimersByTimeAsync(1_000);
    const next = inTurn(after.send);
    await vi.advanceTimersByTimeAsync(8_999);
    expect(after.sent()).toBe(false);
    expect(late).not.toHaveBeenCalled();

    // 70 s: the first answers. Nobody is handed its value; the family is told to read again.
    slow.answer('pinned');
    await settled();
    expect(late).toHaveBeenCalledTimes(1);
    expect(after.sent()).toBe(true);
    after.answer('done');
    await expect(next).resolves.toBe('done');
  });

  it('tells the family of a command refused after its caller was told it may still finish, too', async () => {
    const inTurn = commandQueue();
    const late = vi.fn();
    const stop = inTurn.onLate(late);
    const slow = held<string>();
    const heard = outcome(inTurn(slow.send));
    await vi.advanceTimersByTimeAsync(UNANSWERED_AFTER_MS);
    expect(await heard).toMatchObject({ reason: expect.any(StillRunning) });

    slow.refuse(new Error('the disk is full'));
    await settled();
    expect(late).toHaveBeenCalledTimes(1);

    // And a view that has gone is told nothing.
    stop();
    const another = held<string>();
    const again = outcome(inTurn(another.send));
    await vi.advanceTimersByTimeAsync(UNANSWERED_AFTER_MS);
    await again;
    another.answer('x');
    await settled();
    expect(late).toHaveBeenCalledTimes(1);
  });

  it('counts the minute from when a command is sent, not from when it was queued', async () => {
    const inTurn = commandQueue();
    const slow = held<string>();
    const queued = held<string>();
    const first = inTurn(slow.send);
    const second = inTurn(queued.send);
    // The first answers just inside its minute; the second, sent then, has a minute of its own.
    await vi.advanceTimersByTimeAsync(UNANSWERED_AFTER_MS - 1);
    slow.answer('slow');
    await expect(first).resolves.toBe('slow');
    await vi.advanceTimersByTimeAsync(UNANSWERED_AFTER_MS - 1);
    queued.answer('in time');
    await expect(second).resolves.toBe('in time');
  });

  it('leaves no timer behind for a command that answered', async () => {
    const inTurn = commandQueue();
    await inTurn(() => Promise.resolve('ok'));
    await expect(inTurn(() => Promise.reject(new Error('no')))).rejects.toThrow('no');
    expect(vi.getTimerCount()).toBe(0);
  });
});
