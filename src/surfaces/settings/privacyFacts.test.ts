/**
 * What Settings › Privacy says, from Rust's facts and the user's own settings (DIBS-M84).
 *
 * Against the generated fixture (`privacy::facts`), so a route or a password manager added in Rust
 * reaches these sentences with no edit here — and the counts come from `values`, the settings the
 * pane already holds, so an edit to a list below the statement changes it at once.
 */
import { describe, expect, it } from 'vitest';
import type { PrivacyFacts } from '@dibs/api';
import fixture from '../../fixtures/privacy-facts.json';
import { formatAccelerator } from '../clipboard/accelerator';
import { joinNames, networkState, statement } from './privacyFacts';

const facts = fixture as PrivacyFacts;
const SHIPPED = { 'clipboard.ignorePasswordManagers': true, 'clipboard.ignoredApps': [], 'clipboard.ignoredRegexps': [], 'hotkey.secret': 'Alt+S' };

const CLIPY_EXCEPTION =
  "An import from Clipy is the exception: Clipy doesn't record which app a copy came from, so what it kept unmarked from these apps, such as a password from Apple's Passwords, comes in like any text, and so does a copy from an app you excluded below.";

describe('the privacy statement', () => {
  it('the statement counts the apps and patterns the user excluded', () => {
    expect(statement(facts, SHIPPED).lists).toBe('Your own lists below are empty.');
    expect(statement(facts, { ...SHIPPED, 'clipboard.ignoredApps': ['com.apple.Passwords'] }).lists).toBe(
      'You have excluded 1 app and no patterns below.',
    );
    expect(
      statement(facts, { ...SHIPPED, 'clipboard.ignoredApps': ['a', 'b', '  '], 'clipboard.ignoredRegexps': ['^sk-'] }).lists,
    ).toBe('You have excluded 2 apps and 1 pattern below.');
    expect(statement(facts, { ...SHIPPED, 'clipboard.ignoredRegexps': ['x', 'y'] }).lists).toBe(
      'You have excluded no apps and 2 patterns below.',
    );
  });

  it('the allowlist reads as an allowlist', () => {
    const allow = (apps: string[]) =>
      statement(facts, { ...SHIPPED, 'clipboard.ignoredAppsInverted': true, 'clipboard.ignoredApps': apps }).lists;
    expect(allow(['com.apple.Safari', 'com.apple.Notes'])).toBe('Only the 2 apps you listed below are recorded from.');
    expect(allow(['com.apple.Safari'])).toBe('Only the 1 app you listed below is recorded from.');
    expect(allow([])).toBe('Only the apps you list below are recorded from, and you have listed none, so nothing is.');
  });

  it('the statement says where the history is without saying it stays there', () => {
    // Review I3b: with sync on (as shipped) the history goes to the sync folder, and Ask sends what
    // it is asked about, so "stays on this Mac" was untrue; criterion 4 needs only where and how.
    expect(statement(facts, SHIPPED).stored).toBe(
      'Dibs keeps what you copy in files on this Mac that only your user account can read. They are not encrypted: anyone who can read your files can read them.',
    );
  });

  it('the statement says the history is not encrypted and never calls it safe', () => {
    const said = Object.values(statement(facts, SHIPPED)).flat().join(' ');
    expect(said).toContain('They are not encrypted');
    for (const banned of [/encrypted at rest/i, /secure storage/i, /\bsafe\b/i, /\bnative\b/i]) {
      expect(said).not.toMatch(banned);
    }
  });

  it('the routes are the facts’ captured routes, naming no vendor’s extension', () => {
    const s = statement(facts, SHIPPED);
    expect(s.cannotTell).toEqual(facts.cannotTell.map((route) => route.says));
    expect(s.cannotTell).toHaveLength(4);
    const others = facts.passwordManagers.map((m) => m.name).filter((name) => name !== 'Passwords');
    for (const name of others) {
      expect(s.cannotTell.join(' ')).not.toContain(name);
    }
  });

  it('names Apple’s sensitive marker everywhere the refusal is summarized', () => {
    // Capture rejects this type before reading bytes. The generated fact and the hand-written
    // Settings lead must both name it, or the two privacy summaries drift from the real gate.
    const s = statement(facts, SHIPPED);
    expect(s.refused).toContain('com.apple.is-sensitive');
    expect(facts.neverLeaves.filter((line) => line.includes('com.apple.is-sensitive'))).toHaveLength(1);
  });

  it('names every password manager it refuses, and says the switch is on', () => {
    const s = statement(facts, SHIPPED);
    expect(s.refused).toBe(
      "Dibs refuses a copy that an app marks as concealed or transient, or with Apple's com.apple.is-sensitive marker, before it reads a byte of it. " +
        `It also refuses every copy from ${joinNames(facts.passwordManagers.map((m) => m.name))}, marked or not. ` +
        CLIPY_EXCEPTION,
    );
    expect(joinNames(['A', 'B', 'C'])).toBe('A, B and C');
    expect(joinNames(['A', 'B'])).toBe('A and B');
    expect(joinNames(['A'])).toBe('A');
  });

  it('with the switch off the statement says copies are recorded and still never sync', () => {
    const s = statement(facts, { ...SHIPPED, 'clipboard.ignorePasswordManagers': false });
    expect(s.refused).toMatch(
      /^Dibs refuses a copy that an app marks as concealed or transient, or with Apple's com\.apple\.is-sensitive marker, before it reads a byte of it\. /,
    );
    expect(s.refused).toContain('Never capture from password managers is off, so other copies from Passwords,');
    expect(s.refused).toMatch(/are recorded like any copy\. They still never sync\. An import from Clipy is the exception: /);
    expect(s.refused).not.toContain('marked or not');
  });

  it('says an import from Clipy is not held to the rules by app, unless the app list lets nothing from it in', () => {
    // Findings F6-1 and F3-1: Clipy records no app, so step 3a and the user's own list cannot reach
    // its items; "refuses every copy from Passwords, marked or not" was false of one. With the list
    // inverted, an item from no named app is refused, so nothing from Clipy comes in.
    expect(statement(facts, SHIPPED).refused).toContain(CLIPY_EXCEPTION);
    expect(statement(facts, { ...SHIPPED, 'clipboard.ignorePasswordManagers': false }).refused).toContain(CLIPY_EXCEPTION);
    expect(statement(facts, { ...SHIPPED, 'clipboard.ignoredAppsInverted': true }).refused).not.toContain('Clipy');
  });

  it('the hide chord is the one the user set', () => {
    // Compared to formatAccelerator's own output: jsdom is not a Mac (AGENTS.md §2).
    expect(statement(facts, { ...SHIPPED, 'hotkey.secret': 'Alt+H' }).hide).toBe(
      `To keep a clip out of search, Ask and sync, hide it with ${formatAccelerator('Alt+H')}.`,
    );
    expect(statement(facts, { ...SHIPPED, 'hotkey.secret': '' }).hide).toBe(
      "To keep a clip out of search, Ask and sync, give Hide the selected item's contents a shortcut in Hotkeys.",
    );
  });
});

describe('a network call’s state', () => {
  const call = (id: string) => facts.network.find((c) => c.id === id)!;

  it('reads a setting from the values, with the shipped default when the values have none', () => {
    expect(networkState(call('answers.rates'), {})).toBe('Off');
    expect(networkState(call('answers.rates'), { 'answers.live': true })).toBe('On');
    expect(networkState(call('updates'), {})).toBe('On');
    expect(networkState(call('updates'), { 'updates.checkAutomatically': false })).toBe('Off');
  });

  it('says who turns on what has no setting', () => {
    // REL2 finding 1: listing the models asks every provider with a saved key, chosen or not, so
    // the state names Ask alone; each Ask row's own sentence says which provider, and when.
    for (const id of ['ask.hosted', 'ask.aws-sign-in', 'ask.on-device']) expect(networkState(call(id), {})).toBe('Only with Ask on');
    // A link is opened and a command run: one sentence true of both, and of a cloud folder.
    for (const id of ['commands', 'links', 'cloud-files']) expect(networkState(call(id), {})).toBe('Only when you open or run it');
    expect(networkState(call('window'), {})).toBeNull();
  });
});
