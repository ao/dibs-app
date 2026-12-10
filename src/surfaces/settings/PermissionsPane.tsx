/**
 * What macOS has let Dibs do, and the one button that fixes each gap.
 *
 * ## The two permissions, and why only one of them has a state
 *
 * **Accessibility** is observable and decisive: without it `CGEvent` posts a ⌘V that
 * the OS silently drops, so paste-back appears to work and does nothing. Dibs
 * already degrades to copy-only when it notices, but a banner cannot say *which
 * switch*, and the System Settings route ends at a `+` button and a file picker —
 * the step most people abandon. So the primary action is the system **prompt**, which
 * adds Dibs to the list already selected.
 *
 * **Pasteboard access** (macOS 15.4+) is not observable. `NSPasteboard` exposes
 * `accessBehavior` as a request, not as a report, so there is no API that says whether
 * the user allowed it. This pane therefore describes the gate rather than claiming a
 * state — a green tick over something unknowable would be worse than the honest
 * paragraph, because the user would stop looking there.
 *
 * ## And one row that is not a permission at all
 *
 * **Paste-back.** There are *two* reasons a synthetic ⌘V does not arrive, and only one
 * of them is a grant: the other is a keyboard layout with no `v` on any key, so there
 * is no ⌘V to send and **no permission that would change that**. A screen whose stated
 * job is *"what Dibs is allowed to do on your machine"* and which answers `Granted`
 * to a user who cannot paste is §1.1 in report shape — the same argument the section
 * above makes against a green tick over something unknowable, pointed at a sentence
 * instead of at a tick. So the layout gets its own row, and the Accessibility row stops
 * promising a thing the layout can veto.
 *
 * Its source is `paste_readiness`, which carries both facts and collapses neither, and
 * its verdict comes from `pasteStateFrom` — **the same function the clipboard panel's
 * banner reads**. That shared call is the point rather than a convenience: two screens
 * deriving one verdict from two copies of the precedence is two screens that can come
 * to disagree, and this pane and that banner are two windows apart describing the same
 * machine. `PermissionsReport` is deliberately *not* widened to carry the layout — the
 * two answers stay two round trips, because which sentence helps is a front-end
 * judgement and collapsing it in Rust would decide it in the core.
 *
 * ## Why it polls
 *
 * The grant is changed in *another application*, and there is no notification when it
 * lands. A pane that read the state once would sit there saying "not granted" while
 * the user stared at the tick they had just clicked in System Settings, which reads as
 * the app being broken twice over. Polling stops when the pane closes.
 *
 * The layout is re-read on the same tick, for a reason the grant does not have: a
 * layout switch is one ⌘Space away and nothing announces it to the webview, so a
 * Paste-back row read once could keep naming a layout the user has already left.
 */
import { useCallback, useEffect, useRef, useState } from 'react';
import type { PasteReadiness, PermissionsReport, PrivacyPane } from '@dibs/api';
import { invoke } from '../../ipc/client';
import { pasteStateFrom, type PasteState } from '../clipboard/usePasteReadiness';
import type { AgendaAccess, AgendaAccessReport } from '../clipboard/agenda/agendaIpc';

/**
 * How often to re-read the permission state.
 *
 * The user is in System Settings while this runs, so the pane is not on screen and the
 * cost is one cheap `AXIsProcessTrusted` call. Two seconds is fast enough that the
 * tick appears to be waiting for them when they come back, and slow enough to be free.
 */
export const POLL_MS = 2000;

/**
 * How many checks in a row may fail before a row stops saying it is still asking: three, which
 * is six seconds at {@link POLL_MS} (TKT-075 clause 2's PROPOSED number, taken here).
 *
 * `Checking…` and "Still asking" are the words for a request in flight. One rejection is not
 * enough to take them back — a check can fail once and answer on the next poll, and the first
 * read's word is `T-03.8` criterion 5's — but a row that has failed three times running is not
 * asking any more, and saying so is the pane's own rule (describe the gate, do not claim a state)
 * applied to time. Only a **rejection** counts: a check that is slow to settle is still in flight.
 */
export const NOT_CHECKED_AFTER = 3;

/** The rows a failing check can leave without an answer, each with its own true sentence. */
export type UnansweredRow = 'accessibility' | 'pasteBack' | 'agenda';

/**
 * What each row says once its check has failed {@link NOT_CHECKED_AFTER} times running.
 *
 * None accuses anyone — no "not granted", no "denied" — because we could not ask, which is not
 * the same as the answer being no. Paste-back's points at the half the user *can* check, and
 * Accessibility's at the alert above it, which carries the backend's own words.
 */
const NOT_CHECKED_NOTES: Record<UnansweredRow, string> = {
  pasteBack:
    'Dibs could not ask whether it can paste for you, and keeps trying. Nothing here says it ' +
    'cannot — the Accessibility row above is the half you can check yourself.',
  accessibility: 'Dibs could not read this from macOS, and keeps trying. The message above says why.',
  agenda: 'Dibs could not ask macOS about this, and keeps trying.',
};

/**
 * The word and note a row shows, given its state and how many of its checks in a row have been
 * rejected — `null` for "the row's own". Pure, so the bound is assertable without a timer.
 *
 * Only a row with **no answer** changes: an answer the pane once read stands through a failed
 * re-read (`agenda_access`'s "the last answer stands"), and `data-state` keeps its value, so there
 * is no sixth `RowState` (`PASTE_ROW_STATE`'s reason) — the word is overridden, not the state.
 */
export function unansweredView(
  row: UnansweredRow,
  state: RowState,
  rejections: number,
): { word: string | null; note: string | null } {
  if (state !== 'unknown' || rejections < NOT_CHECKED_AFTER) return { word: null, note: null };
  return { word: 'Not checked', note: NOT_CHECKED_NOTES[row] };
}

/** One more rejection, counted up to the bound and no further, so a dead check stops re-rendering. */
const rejected = (n: number) => Math.min(n + 1, NOT_CHECKED_AFTER);

export interface PermissionsPaneProps {
  /** Go to the Tour, which is where the chords this permission unlocks are taught. */
  readonly onShowTour?: () => void;
}

export function PermissionsPane({ onShowTour }: PermissionsPaneProps) {
  const [report, setReport] = useState<PermissionsReport | null>(null);
  const [error, setError] = useState<string | null>(null);
  /** Set once the prompt has been asked for, so the copy can stop repeating itself. */
  const [asked, setAsked] = useState(false);
  /**
   * Why paste-back cannot work, which is not the same question as which permissions
   * exist. Starts `unknown` for `STATE_LABELS`' reason: before the first answer the
   * honest word is "Checking…", not a verdict.
   */
  const [paste, setPaste] = useState<PasteState>({ kind: 'unknown' });
  /** What macOS says about Calendars and Reminders (`agenda_access`, which never asks). */
  const [agenda, setAgenda] = useState<AgendaAccessReport | null>(null);
  /**
   * How many times in a row each check has been rejected — reset by an answer. What turns a
   * `Checking…` that has stopped being true into `Not checked` (`unansweredView`).
   */
  const [reportRejections, setReportRejections] = useState(0);
  const [pasteRejections, setPasteRejections] = useState(0);
  const [agendaRejections, setAgendaRejections] = useState(0);
  /** Whether `paste_readiness` is in a failing streak, so its reason is logged once per streak. */
  const pasteFailing = useRef(false);

  const refresh = useCallback(() => {
    invoke<PermissionsReport>('permissions_state')
      .then((next) => {
        setReport(next);
        setError(null);
        setReportRejections(0);
      })
      .catch((err: unknown) => {
        // §10: the backend's own words. "Not granted" and "this build cannot check"
        // look identical otherwise, and only one of them is fixed in System Settings.
        setError(err instanceof Error ? err.message : String(err));
        setReportRejections(rejected);
      });

    // A second round trip rather than a wider struct, and its failure is **not** the
    // pane's `error`. The two commands answer two different questions, so one of them
    // being unavailable is not a reason to tell the user the permission state could
    // not be read — and `role="alert"` for a layout we merely failed to ask about
    // would be the false alarm this row exists to prevent. It stays `unknown`, and
    // `unknown` has a word — the first read's word, until `NOT_CHECKED_AFTER` failures
    // in a row make it false (TKT-075). The reason goes to the log, once per streak and
    // in the clipboard panel's shape (`usePasteReadiness.ts`), never to the document:
    // it must be recordable without being rendered on the first failure.
    invoke<PasteReadiness>('paste_readiness')
      .then((next) => {
        setPaste(pasteStateFrom(next));
        setPasteRejections(0);
        pasteFailing.current = false;
      })
      .catch((err: unknown) => {
        setPaste({ kind: 'unknown' });
        setPasteRejections(rejected);
        if (!pasteFailing.current) {
          pasteFailing.current = true;
          console.warn('[settings] paste_readiness unavailable — paste-back status unknown.', err);
        }
      });

    // A third, for the same reason: a calendar that is busy answering (one EventKit call at a time,
    // `agenda/worker.rs`) is not a permission the pane failed to read. The last answer stands; the
    // count only changes the word while no answer has ever arrived.
    invoke<AgendaAccessReport>('agenda_access')
      .then((next) => {
        setAgenda(next);
        setAgendaRejections(0);
      })
      .catch(() => setAgendaRejections(rejected));
  }, []);

  useEffect(() => {
    refresh();
    const timer = setInterval(refresh, POLL_MS);
    return () => clearInterval(timer);
  }, [refresh]);

  const openPane = useCallback((pane: PrivacyPane) => {
    void invoke('open_privacy_pane', { pane }).catch((err: unknown) => {
      setError(err instanceof Error ? err.message : String(err));
    });
  }, []);

  const prompt = useCallback(() => {
    setAsked(true);
    void invoke<boolean>('request_accessibility')
      // The answer is almost always `false` — the prompt is asynchronous and nobody
      // has clicked yet — so it is deliberately not used. The poll above is what
      // notices.
      .then(refresh)
      .catch((err: unknown) => setError(err instanceof Error ? err.message : String(err)));
  }, [refresh]);

  const accessibilityState: RowState =
    report === null ? 'unknown' : report.accessibility ? 'granted' : 'missing';
  const accessibilityView = unansweredView('accessibility', accessibilityState, reportRejections);
  const pasteRowState = PASTE_ROW_STATE[paste.kind];
  const pasteView = unansweredView('pasteBack', pasteRowState, pasteRejections);

  return (
    <section className="dibs-set-section">
      <h2 className="dibs-set-section-title">Permissions</h2>

      {error !== null && (
        <p className="dibs-set-status dibs-perm-error" role="alert">
          Could not read the permission state — {error}
        </p>
      )}

      <div className="dibs-settings-card">
        <PermissionRow
          title="Accessibility"
          state={accessibilityState}
          // TKT-075 clause 8: the same bound as Paste-back. Its two buttons stay — they open
          // System Settings, which is also where a broken check is most often fixed.
          stateWord={accessibilityView.word ?? undefined}
          // The grant is real and the promise is not, whenever the layout vetoes it.
          // "Dibs can paste straight into the app you were using." over a `Granted`
          // state is a true statement about the permission and a false one about the
          // machine, and it is the sentence that contradicts the clipboard banner two
          // windows away. So the permission keeps its state and loses the promise;
          // the Paste-back row carries the consequence.
          grantedNote={
            paste.kind === 'layoutHasNoV'
              ? 'Dibs is allowed to press ⌘V for you — but the keyboard layout in force ' +
                'has no ⌘V to press, so paste-back is still off. See the Paste-back row.'
              : 'Dibs can paste straight into the app you were using.'
          }
          missingNote={
            accessibilityView.note ??
            'Without this, Dibs still copies — it just cannot paste for you. ' +
              'Press ↵ on a clip and you will get “Copied — press ⌘V to paste it yourself.”'
          }
        >
          {report?.accessibility !== true && (
            <div className="dibs-perm-actions">
              <button type="button" className="dibs-perm-primary" onClick={prompt}>
                {asked ? 'Ask again' : 'Allow Accessibility'}
              </button>
              <button
                type="button"
                className="dibs-perm-secondary"
                onClick={() => openPane('accessibility')}
              >
                Open System Settings
              </button>
            </div>
          )}
          {asked && report?.accessibility !== true && (
            <p className="dibs-perm-hint">
              macOS shows that prompt once per launch. If nothing appeared, open System
              Settings and switch Dibs on under Privacy &amp; Security →
              Accessibility — this page notices as soon as you do.
            </p>
          )}
        </PermissionRow>

        {/*
         * Directly below Accessibility, because it is the consequence of the row above
         * and of one thing that row knows nothing about. Unconditional: unlike the
         * pasteboard gate, neither reason paste-back fails depends on the macOS
         * version, so this row is present in both shapes of the pane.
         *
         * **No button, and that is the decision rather than an omission.** Two buttons
         * for two reasons of which only one is a permission is the confusion this row
         * exists to remove: the layout is not fixed in System Settings, and the grant
         * already has its own two buttons one row up. Whether the *banner* should carry
         * a button is a separate open question and is not answered here.
         *
         * Both notes are the same string because this row's note is a function of
         * `paste` rather than of granted-versus-missing — `PermissionRow` picks one of
         * the two, and for this row either choice must say the same true thing. That
         * includes `unknown`, which renders `missingNote` and must not read as a
         * denial.
         */}
        <PermissionRow
          title="Paste-back"
          state={pasteRowState}
          stateWord={pasteView.word ?? undefined}
          grantedNote={pasteRowNote(paste)}
          missingNote={pasteView.note ?? pasteRowNote(paste)}
        />

        {report?.pasteboardGated === true && (
          <PermissionRow
            title="Paste from Other Apps"
            // Deliberately not a granted/missing state. See the header: macOS gives no
            // way to read the answer, so this row asks rather than reports.
            state="unknowable"
            grantedNote=""
            missingNote={
              `macOS ${report.osVersion} asks before an app reads what you copied ` +
              'elsewhere, and gives no way to check the answer afterwards. If clips ' +
              'stop appearing, this is the first place to look.'
            }
          >
            <div className="dibs-perm-actions">
              <button
                type="button"
                className="dibs-perm-secondary"
                onClick={() => openPane('pasteboard')}
              >
                Open System Settings
              </button>
            </div>
          </PermissionRow>
        )}

        <PermissionRow
          title="Login items"
          state="optional"
          grantedNote=""
          missingNote={
            'Not a permission — but “Launch at login” under General puts Dibs here, ' +
            'and macOS sometimes needs the switch confirmed on its side too.'
          }
        >
          <div className="dibs-perm-actions">
            <button
              type="button"
              className="dibs-perm-secondary"
              onClick={() => openPane('loginItems')}
            >
              Open System Settings
            </button>
          </div>
        </PermissionRow>

        {/* Asked for the first time they are used, not before — so after the four above, which
            are about pasting at all. Never a prompt from here: macOS asks when ↵ asks it to. */}
        <AgendaRow
          title="Calendars"
          access={agenda?.events ?? null}
          rejections={agendaRejections}
          use={'Read when you press ↵ on “next meeting”, “agenda” or “tomorrow” — and as you type, if you turned that on.'}
          onOpen={() => openPane('calendars')}
        />
        <AgendaRow
          title="Reminders"
          access={agenda?.reminders ?? null}
          rejections={agendaRejections}
          use={'Used when you press ↵ on “remind me at 5 to …”, which adds the reminder; ⌘Z takes it back for 30 seconds.'}
          onOpen={() => openPane('reminders')}
        />
      </div>

      {/* A privacy statement, so each clause is what the code does (final hunt 040, upgrade #8):
          the prompts are `Info.plist`'s usage strings, each asked the first time its feature
          runs — setting sync up asks for the Keychain and whichever folder was chosen, iCloud
          Drive or another provider's (FX-P; the final hunt's copy); sync publishes only once a
          second Mac joins or `sync.backup` is on (owner ruling 1); the requests are the update
          check (`updates`) and live answers (`answers::live`). It said "Nothing you copy leaves
          this Mac unless you turn on Ask AI" and "No disk access beyond its own database" — false
          since sync, Files and the vault. */}
      <p className="dibs-set-status">
        Dibs asks macOS for anything else the first time you use what needs it: Calendars and
        Reminders when you press ↵ on one of their rows, a folder — Desktop, Documents, Downloads, or
        a cloud, USB or network folder — when you type a path into it, the Keychain and the sync
        folder when you set up sync, and System Events, Finder or Bluetooth when something you
        choose needs them. What you copy leaves this Mac only if you
        use Ask AI with an online provider, or — encrypted, to the sync folder — once it syncs
        with another of your Macs or you choose to keep a copy there. The only other requests are the
        update check — one small file from GitHub, shortly after launch and once a day — which
        General can turn off, and, if you turn on live answers, the day&apos;s exchange rates and
        the forecast for a city you ask about.
        {onShowTour !== undefined && (
          <>
            {' '}
            <button type="button" className="dibs-perm-link" onClick={onShowTour}>
              See what the shortcuts are
            </button>
          </>
        )}
      </p>
    </section>
  );
}

export type RowState = 'granted' | 'missing' | 'unknown' | 'unknowable' | 'optional';

/**
 * Calendars or Reminders, in the five row states and no sixth (`PASTE_ROW_STATE`'s reason):
 * never asked is `optional` — the feature works without it until it is used, and the first ↵
 * asks — and anything that stops a read is `missing`, with the reason in the note.
 */
function agendaRowState(access: AgendaAccess | null): RowState {
  switch (access) {
    case null:
      return 'unknown';
    case 'fullAccess':
      return 'granted';
    case 'notDetermined':
      return 'optional';
    case 'denied':
    case 'restricted':
    case 'writeOnly':
      return 'missing';
  }
}

function agendaRowNote(title: string, access: AgendaAccess | null, use: string): string {
  switch (access) {
    case 'notDetermined':
      return `Not asked yet. macOS asks the first time you use it. ${use}`;
    case 'denied':
      return `You said no. Dibs cannot read ${title} until it is allowed in System Settings.`;
    case 'restricted':
      return `A profile or Screen Time decides this on this Mac, not Dibs.`;
    case 'writeOnly':
      return `Allowed to add, not to read: “next meeting” and “agenda” need full access.`;
    default:
      return use;
  }
}

function AgendaRow({
  title,
  access,
  rejections,
  use,
  onOpen,
}: {
  readonly title: string;
  readonly access: AgendaAccess | null;
  /** How many `agenda_access` checks in a row have been rejected. */
  readonly rejections: number;
  readonly use: string;
  readonly onOpen: () => void;
}) {
  const state = agendaRowState(access);
  const view = unansweredView('agenda', state, rejections);
  const note = view.note ?? agendaRowNote(title, access, use);
  return (
    <PermissionRow
      title={title}
      state={state}
      stateWord={view.word ?? undefined}
      grantedNote={note}
      missingNote={note}
    >
      {/* Only where System Settings is the way: after a no, or write-only. A restriction is not
          the user's to change there, and a row never asked has nothing to open. */}
      {(access === 'denied' || access === 'writeOnly') && (
        <div className="dibs-perm-actions">
          <button type="button" className="dibs-perm-secondary" onClick={onOpen}>
            Open System Settings
          </button>
        </div>
      )}
    </PermissionRow>
  );
}

interface PermissionRowProps {
  readonly title: string;
  readonly state: RowState;
  /**
   * The word to show instead of `STATE_LABELS[state]`, which `data-state` keeps: how a row
   * whose check keeps failing says `Not checked` without a sixth `RowState` (TKT-075).
   */
  readonly stateWord?: string;
  readonly grantedNote: string;
  readonly missingNote: string;
  readonly children?: React.ReactNode;
}

/**
 * One permission: what it is, where it stands, and what to do about it.
 *
 * The status word is text as well as colour. A tick that is only green is a tick a
 * colour-blind user cannot read, and this is the one screen where misreading the state
 * sends someone to change a setting that was already correct.
 */
function PermissionRow({ title, state, stateWord, grantedNote, missingNote, children }: PermissionRowProps) {
  return (
    <div className="dibs-perm-row" data-state={state}>
      <div className="dibs-perm-head">
        <span className="dibs-perm-title">{title}</span>
        <span className="dibs-perm-state">{stateWord ?? STATE_LABELS[state]}</span>
      </div>
      <p className="dibs-perm-note">{state === 'granted' ? grantedNote : missingNote}</p>
      {children}
    </div>
  );
}

const STATE_LABELS: Record<RowState, string> = {
  granted: 'Granted',
  missing: 'Not granted',
  // Before the first answer arrives. Not "Not granted", which would flash a red state
  // over a permission the user has in fact allowed. Not for ever either: a row whose
  // check keeps failing says `Not checked` instead (`unansweredView`, TKT-075).
  unknown: 'Checking…',
  // The honest word for the pasteboard gate. See the header.
  unknowable: 'Ask macOS',
  optional: 'Optional',
};

/**
 * The four paste states as three row states, and **no sixth `RowState`**.
 *
 * A layout with no `v` is not a permission, so it would be tempting to give it a word
 * of its own. It gets `Not granted` instead, because the question this row answers is
 * *"can Dibs paste for you"* and the answer there is plainly no — the *reason*, and
 * the fact that no grant will fix it, is the note's job, where there is room to say it.
 * A fourth label here would also break the one thing `DIBS-407` criterion 2 pins: the
 * state is text as well as colour for all five values of `RowState`, and five is the
 * number two other statements in this suite depend on.
 */
const PASTE_ROW_STATE: Record<PasteState['kind'], RowState> = {
  ready: 'granted',
  accessibilityDenied: 'missing',
  layoutHasNoV: 'missing',
  unknown: 'unknown',
};

/**
 * What this row says, and why each branch says it.
 *
 * `layoutHasNoV` **names the layout**, because naming it is the message: a user told
 * "paste-back is off" goes hunting for a grant, and a user told which keyboard it is
 * reaches for ⌘Space. `accessibilityDenied` points one row up rather than repeating its
 * two buttons. `unknown` is not an accusation — we could not ask, which is not the same
 * as the answer being no.
 *
 * `unknown`'s sentence is the **first read's** only: "Still asking" is true while a check is
 * in flight or has failed fewer than `NOT_CHECKED_AFTER` times running, and after that
 * `unansweredView` replaces it with one that says the pane could not ask (TKT-075).
 */
function pasteRowNote(paste: PasteState): string {
  switch (paste.kind) {
    case 'ready':
      return 'Dibs can press ⌘V for you: Accessibility is allowed, and the keyboard layout in force has a key that types v.';
    case 'layoutHasNoV':
      return (
        `No key on the ${paste.layout} keyboard layout types v, so there is no ⌘V for Dibs ` +
        'to press. This is not a permission and granting one will not change it — ↵ still ' +
        'copies the clip; paste it from the app’s Edit menu, or switch to a layout that has a v.'
      );
    case 'accessibilityDenied':
      return 'Blocked by Accessibility above, which is the row that fixes it. Until then ↵ copies the clip and you press ⌘V yourself.';
    case 'unknown':
      return 'Still asking. This depends on both Accessibility and the keyboard layout in force, and says nothing until both answers are in.';
  }
}
