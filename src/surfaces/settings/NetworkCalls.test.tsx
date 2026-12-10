/**
 * Settings › Privacy closes with *What leaves this Mac*: every network call Rust lists
 * (`privacy::network`), its hosts, and the state of the switch that controls it, read from the
 * settings the pane holds — so switching live answers on says On while the pane is still open.
 */
import { render, screen, within } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import facts from '../../fixtures/privacy-facts.json';
import { NetworkCalls } from './NetworkCalls';

const { invokeMock } = vi.hoisted(() => ({ invokeMock: vi.fn() }));

vi.mock('../../ipc/client', () => ({
  isTauri: false,
  invoke: (cmd: string, args?: Record<string, unknown>) => invokeMock(cmd, args),
  onEvent: async () => () => {},
  emitMock: () => {},
}));

beforeEach(() => {
  invokeMock.mockReset();
  invokeMock.mockImplementation((cmd: string) =>
    cmd === 'privacy_facts' ? Promise.resolve(structuredClone(facts)) : Promise.reject(new Error(`unexpected command '${cmd}'`)),
  );
});

/** The list item of the call named `what`. */
async function item(what: string) {
  const name = await screen.findByText(what);
  return name.closest('li')!;
}

describe('What leaves this Mac', () => {
  it('every socket in the facts is listed with its hosts', async () => {
    render(<NetworkCalls values={{}} />);
    expect(await screen.findByRole('heading', { name: 'What leaves this Mac' })).toBeInTheDocument();
    const sockets = facts.network.filter((call) => call.connection === 'socket');
    expect(sockets.length).toBeGreaterThanOrEqual(5);
    for (const call of sockets) {
      const li = await item(call.what);
      for (const host of call.hosts) {
        expect(within(li).getByText(host).tagName).toBe('CODE');
      }
    }
    expect(screen.getByRole('heading', { name: "Not Dibs's own connections" })).toBeInTheDocument();
  });

  it('live answers reads Off as shipped and On once switched', async () => {
    const { rerender } = render(<NetworkCalls values={{ 'answers.live': false }} />);
    expect(within(await item('Live answers: weather')).getByText('Off')).toBeInTheDocument();
    rerender(<NetworkCalls values={{ 'answers.live': true }} />);
    expect(within(await item('Live answers: weather')).getByText('On')).toBeInTheDocument();
  });

  it('the update check reads On as shipped', async () => {
    render(<NetworkCalls values={{}} />);
    expect(within(await item('Update checks')).getByText('On')).toBeInTheDocument();
  });
});
