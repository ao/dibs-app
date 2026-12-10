/**
 * The stickies' commands go to Rust one at a time, in the order they were asked for — the
 * stickies' family queue (`stickiesIpc.ts`, `clipboard/inTurn.ts`). They run off the main thread,
 * where two in flight finish in either order; the newer must never be sent before the older has
 * answered. (fx-st had its own `saveQueue.ts` for this; 0.4.0's `commandQueue` is the one queue.)
 */
import { describe, expect, it, vi } from 'vitest';

const ipc = vi.hoisted(() => ({
  sent: [] as { cmd: string; args: Record<string, unknown> }[],
  answers: [] as { resolve: (value: unknown) => void; reject: (err: unknown) => void }[],
}));

vi.mock('../../ipc/client', () => ({
  isTauri: false,
  invoke: (cmd: string, args: Record<string, unknown> = {}) => {
    ipc.sent.push({ cmd, args });
    return new Promise((resolve, reject) => ipc.answers.push({ resolve, reject }));
  },
  onEvent: () => Promise.resolve(() => {}),
}));

import { stickyChange, stickyClose } from './stickiesIpc';

const flush = () => new Promise<void>((resolve) => setTimeout(resolve, 0));

function layout(over: Record<string, unknown> = {}) {
  return { frame: { x: 0, y: 0, width: 260, height: 220 }, collapsed: false, onTop: true, allSpaces: true, colour: 'yellow', translucent: false, ...over };
}

describe('the stickies’ command queue', () => {
  it('does not send a second command until the first, held open, has answered', async () => {
    ipc.sent.length = 0;
    ipc.answers.length = 0;
    const one = stickyChange('n', { onTop: false });
    const two = stickyChange('n', { onTop: true });
    const three = stickyClose('n');
    await flush();
    expect(ipc.sent.map((call) => call.args)).toEqual([{ noteId: 'n', change: { onTop: false } }]);
    ipc.answers[0]!.resolve({ layout: layout({ onTop: false }), warning: null });
    await expect(one).resolves.toMatchObject({ layout: { onTop: false } });
    await flush();
    expect(ipc.sent).toHaveLength(2);
    ipc.answers[1]!.resolve({ layout: layout({ onTop: true }), warning: null });
    await expect(two).resolves.toMatchObject({ layout: { onTop: true } });
    await flush();
    ipc.answers[2]!.resolve(null);
    await three;
    expect(ipc.sent.map((call) => call.cmd)).toEqual(['sticky_change', 'sticky_change', 'sticky_close']);
  });

  it('goes on to the next command when one is refused, and the refusal reaches its own caller', async () => {
    ipc.sent.length = 0;
    ipc.answers.length = 0;
    const one = stickyChange('n', { colour: 'pink' });
    const two = stickyChange('n', { colour: 'green' });
    await flush();
    ipc.answers[0]!.reject(new Error('disk full'));
    await expect(one).rejects.toThrow('disk full');
    await flush();
    ipc.answers[1]!.resolve({ layout: layout({ colour: 'green' }), warning: null });
    await expect(two).resolves.toMatchObject({ layout: { colour: 'green' } });
    expect(ipc.sent).toHaveLength(2);
  });
});
