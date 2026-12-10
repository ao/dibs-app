/**
 * What Settings › Privacy says, as a pure function of Rust's facts (`privacy::facts`) and the
 * settings the pane already holds (DIBS-M84).
 *
 * Every count and chord comes from `values`, never a literal (AGENTS.md §1.7), and it is derived
 * during render rather than copied into state, so an edit to a list below the statement changes
 * the count at once (COMMON bug class 2).
 */
import type { NetworkCallView, PrivacyFacts } from '@dibs/api';
import { formatAccelerator } from '../clipboard/accelerator';

/** The statement Settings › Privacy opens with. */
export interface Statement {
  readonly heading: string;
  /** What Dibs refuses, and whether the password-manager switch is on. */
  readonly refused: string;
  /** How many apps and patterns the user's own lists exclude. */
  readonly lists: string;
  readonly cannotTellIntro: string;
  /** One sentence per route on which a copied password is still recorded. */
  readonly cannotTell: readonly string[];
  /** Where the history is, and that it is not encrypted. */
  readonly stored: string;
  /** How to keep a clip out of search, Ask and sync. */
  readonly hide: string;
}

export const STATEMENT_HEADING = 'What Dibs does with a password you copy';
export const NETWORK_HEADING = 'What leaves this Mac';
export const NETWORK_INTRO =
  'Dibs has no account and no server of its own, and sends no analytics or telemetry. It connects to the internet only for these:';
export const NOT_OWN_HEADING = "Not Dibs's own connections";

/** "A", "A and B", "A, B and C". */
export function joinNames(names: readonly string[]): string {
  if (names.length <= 1) return names[0] ?? '';
  return `${names.slice(0, -1).join(', ')} and ${names[names.length - 1]}`;
}

/** The entries of a list setting that are not blank — the ones capture actually applies. */
function entries(value: unknown): number {
  return Array.isArray(value) ? value.filter((v) => typeof v === 'string' && v.trim() !== '').length : 0;
}

function count(n: number, one: string, many: string, none: string): string {
  if (n === 0) return none;
  return `${n} ${n === 1 ? one : many}`;
}

export function statement(facts: PrivacyFacts, values: Readonly<Record<string, unknown>>): Statement {
  const names = joinNames(facts.passwordManagers.map((m) => m.name));
  const marked =
    "Dibs refuses a copy that an app marks as concealed or transient, or with Apple's com.apple.is-sensitive marker, before it reads a byte of it.";
  // Clipy records no app (`import::clipy`), and the rule by app and the user's app list decide by
  // the app, so neither reaches an import from it (findings F6-1, F3-1). With the list inverted, an
  // item from no named app is refused like any app not on it, so nothing from Clipy comes in and
  // there is no exception to name.
  const clipy =
    values['clipboard.ignoredAppsInverted'] === true
      ? ''
      : " An import from Clipy is the exception: Clipy doesn't record which app a copy came from, so what it kept unmarked from these apps, such as a password from Apple's Passwords, comes in like any text, and so does a copy from an app you excluded below.";
  // `!== false`, as Rust reads it: on unless switched off (`capture::filter`'s step 3a).
  const refused =
    values['clipboard.ignorePasswordManagers'] !== false
      ? `${marked} It also refuses every copy from ${names}, marked or not.${clipy}`
      : `${marked} Never capture from password managers is off, so other copies from ${names} are recorded like any copy. They still never sync.${clipy}`;

  const apps = entries(values['clipboard.ignoredApps']);
  const patterns = entries(values['clipboard.ignoredRegexps']);
  let lists: string;
  if (values['clipboard.ignoredAppsInverted'] === true) {
    lists =
      apps === 0
        ? 'Only the apps you list below are recorded from, and you have listed none, so nothing is.'
        : apps === 1
          ? 'Only the 1 app you listed below is recorded from.'
          : `Only the ${apps} apps you listed below are recorded from.`;
  } else if (apps === 0 && patterns === 0) {
    lists = 'Your own lists below are empty.';
  } else {
    lists = `You have excluded ${count(apps, 'app', 'apps', 'no apps')} and ${count(patterns, 'pattern', 'patterns', 'no patterns')} below.`;
  }

  const chord = typeof values['hotkey.secret'] === 'string' ? values['hotkey.secret'].trim() : '';
  const hide =
    chord === ''
      ? "To keep a clip out of search, Ask and sync, give Hide the selected item's contents a shortcut in Hotkeys."
      : `To keep a clip out of search, Ask and sync, hide it with ${formatAccelerator(chord)}.`;

  return {
    heading: STATEMENT_HEADING,
    refused,
    lists,
    cannotTellIntro: 'Dibs cannot tell these are passwords, so it records them:',
    cannotTell: facts.cannotTell.map((route) => route.says),
    // Where and how, not "stays on this Mac": with sync on, as shipped, the history goes to the sync
    // folder, and Ask sends what it is asked about (review I3b).
    stored:
      'Dibs keeps what you copy in files on this Mac that only your user account can read. They are not encrypted: anyone who can read your files can read them.',
    hide,
  };
}

/** The state of the switch that controls `call`, or `null` when it has none. */
export function networkState(call: NetworkCallView, values: Readonly<Record<string, unknown>>): string | null {
  switch (call.switch) {
    case 'setting': {
      const value = call.setting === null ? undefined : values[call.setting];
      const on = typeof value === 'boolean' ? value : call.onByDefault === true;
      return on ? 'On' : 'Off';
    }
    case 'askProvider':
      // Not "and that provider chosen": the model list asks every provider set up. Each Ask row's
      // own sentence says which provider it reaches, and when.
      return 'Only with Ask on';
    case 'youRunIt':
      return 'Only when you open or run it';
    case 'none':
      return null;
  }
}
