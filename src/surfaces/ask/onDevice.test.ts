/**
 * What the on-device status adds to Rust's words, without a DOM: how long the one-time notice
 * stays, and when the ways out are offered.
 */
import { describe, expect, it } from 'vitest';
import { NOTICE_MIN_MS, noticeDurationMs, waysOut } from './onDevice';
import type { OnDeviceStatus } from './types';

const NOTICE =
  "Ask is on now, answered on this Mac by Apple's on-device model. Nothing you ask leaves this Mac. Settings › Ask turns it off.";

describe('noticeDurationMs — the one-time notice stays long enough to be read', () => {
  // It is said once, ever (Rust hands it over once): a 2.5 s confirmation's timer would take a
  // three-sentence notice away before most people finish it, and there is no second chance.
  it('outlasts an ordinary confirmation by enough to read the notice', () => {
    expect(noticeDurationMs(NOTICE)).toBeGreaterThanOrEqual(8_000);
    expect(noticeDurationMs(NOTICE)).toBeGreaterThan(2_500);
  });

  it('grows with the sentence, and never falls under its floor', () => {
    expect(noticeDurationMs(`${NOTICE} ${NOTICE}`)).toBeGreaterThan(noticeDurationMs(NOTICE));
    expect(noticeDurationMs('Ask is on.')).toBe(NOTICE_MIN_MS);
    expect(noticeDurationMs('')).toBe(NOTICE_MIN_MS);
  });
});

describe('waysOut', () => {
  const base: OnDeviceStatus = {
    state: 'available',
    reason: null,
    title: 't',
    detail: 'd',
    askOn: true,
    appleChosen: true,
    canOpenSettings: false,
    notice: null,
  };

  it('offers a key, a local model and skipping only while the model cannot answer', () => {
    expect(waysOut({ ...base, state: 'downloading' }).map((way) => way.id)).toEqual(['key', 'local', 'skip']);
    expect(waysOut({ ...base, state: 'unsupported' }).map((way) => way.id)).toEqual(['key', 'local', 'skip']);
    expect(waysOut(base)).toEqual([]);
    // Apple Intelligence off: the way is the button, and Rust's sentence names the other two.
    expect(waysOut({ ...base, state: 'appleIntelligenceOff', canOpenSettings: true })).toEqual([]);
  });
});
