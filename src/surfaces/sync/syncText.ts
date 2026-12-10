/**
 * What sync says, as pure functions: the footer's word, the Settings sentence, a sentence and a
 * remedy per problem, a sentence per note, and the confirmations of the two verbs that end a
 * synced copy ("Erase synced data", "A Mac was lost…").
 *
 * Pure so the words are tested once, here, and the components only place them. The rules, from
 * AGENTS.md §1.1 and `DIBS-M71` criterion 4:
 *
 * - a problem names what is wrong AND what to do, and the remedy is never "turn sync off" — that is
 *   abandoning the feature under another name;
 * - nothing says "synced" while anything is still on its way, and nothing says "problem" for a
 *   download in flight, or for a change that only waits for room on a board;
 * - READY IS SAID AS READY (the owner's ruling 1 of 2026-10-29): until another of the user's Macs
 *   joins, nothing from the history leaves this Mac, and every surface says so in those words —
 *   never "Synced", which would read as "already in iCloud";
 * - why sync is not running although it is on (`status.notice`) reaches the screen — Settings'
 *   headline, and the footer's word and hover — never only the log (upgrade-sync-ux #5).
 */
import type { SyncNote, SyncProblem, SyncProvider, SyncState, SyncStatusView } from './types';
import { ERASE_EVERYTHING_KEEPS_BOARDS_AND_SNIPPETS } from '../clipboard/boards/eraseCopy';

// ---------------------------------------------------------------------------------------------
// What the other fix streams add to the status, read when Rust sends it.
// ---------------------------------------------------------------------------------------------

/**
 * Whether this Mac sends its history to the folder: FX-S1's `publishing` (the owner's ruling 1),
 * `{ allowed, reason }`. A build whose Rust does not send it yet is read from what it does send: a
 * Mac publishes once another Mac is in its sync.
 */
export interface Publishing {
  readonly allowed: boolean;
  readonly reason?: string | null;
  /** Alone, with its earlier copy in the folder: removals are still sent there (ruling 6). */
  readonly copyInFolder?: boolean;
}

export function publishingOf(status: SyncStatusView): Publishing {
  const sent = (status as SyncStatusView & { publishing?: Publishing }).publishing;
  if (sent !== undefined && sent !== null && typeof sent.allowed === 'boolean') return sent;
  return { allowed: status.devices.some((d) => !d.thisMac), reason: null };
}

/**
 * A change from another Mac that waits here — for room on a board at its cap, or for a name another
 * board here still holds — and is applied when that changes (s4-recheck b). Not a failure: shown as
 * what it is, never as "Sync problem". Proposed to Rust as `Problem::Waiting { count, why }`.
 */
export interface WaitingProblem {
  readonly kind: 'waiting';
  readonly count: number;
  readonly why: string;
}

export type ShownProblem = SyncProblem | WaitingProblem;

/**
 * Said as information, never as a problem: a change waiting for room, and conflict copies the
 * provider made of nothing that matters, or a late eviction Dibs skipped without downloading
 * (providers.md R25; Rust's `Problem::is_failure` agrees).
 */
export function isInformation(p: ShownProblem): boolean {
  return p.kind === 'waiting' || p.kind === 'evictedDuringRead' || (p.kind === 'conflictCopies' && p.segments === 0);
}

/** The problems that are problems: a change waiting for room is not one. */
export function realProblems(status: SyncStatusView): ShownProblem[] {
  return (status.problems as ShownProblem[]).filter((p) => !isInformation(p));
}

/** The state as the footer and Settings show it: a round whose only "problem" is a wait is synced. */
function shownState(status: SyncStatusView): SyncState {
  return status.state === 'problem' && realProblems(status).length === 0 ? 'synced' : status.state;
}

/** This Mac runs macOS 13: sync needs 14 or later and stays off (providers.md R7). */
export function needsNewerMacos(status: SyncStatusView | null): boolean {
  return status?.noticeKind === 'needsNewerMacos';
}

/** `settings.json` could not be read: sync is off and its verbs wait (the final round's L8). */
export function inSafeMode(status: SyncStatusView | null): boolean {
  return status?.noticeKind === 'safeMode';
}

/** The tour's line on macOS 13 (the final hunt's wording). */
export const NEEDS_MACOS_14_TOUR = 'Sync needs macOS 14 or later, so it stays off on this Mac. Everything else works.';

/** Sync is on, and Ready: this Mac sends nothing until another Mac joins (ruling 1). */
export function isReady(status: SyncStatusView): boolean {
  if (!status.enabled) return false;
  if (status.noticeKind === 'ready') return true;
  const state = shownState(status);
  return (state === 'synced' || state === 'syncing') && !publishingOf(status).allowed;
}

// ---------------------------------------------------------------------------------------------
// The footer.
// ---------------------------------------------------------------------------------------------

/**
 * The footer's word. `null` when sync is off, and when it is on with iCloud Drive off — an
 * indicator for a feature that cannot run here is noise; Settings says why.
 */
export function footerWord(status: SyncStatusView): string | null {
  // The safe mode is said where the user looks (the final round's L8): sync is off, and why is
  // one hover away.
  if (inSafeMode(status)) return 'Sync off';
  if (!status.enabled && status.state !== 'problem') return null;
  if (isReady(status)) return 'Sync ready';
  // A folder tidied by hand: this Mac waits for a Mac's files, sending nothing (the final round's L13).
  if (waitingFor(status) !== null && shownState(status) === 'syncing') return `Waiting for ${waitingFor(status)}’s files…`;
  if (status.state === 'off' && status.enabled) {
    switch (status.noticeKind) {
      case 'anotherMac':
      case 'folderAway':
      case 'folderNeverArrived':
      case 'keyOpensElsewhere':
        return 'Sync waiting';
      case 'downloading':
        return 'Syncing…';
      case 'keychain':
      case 'couldNotStart':
        return 'Sync problem';
      default:
        return null;
    }
  }
  switch (shownState(status)) {
    case 'off':
      return null;
    case 'synced':
      return 'Synced';
    case 'syncing':
      return 'Syncing…';
    case 'paused':
      return 'Sync paused';
    case 'problem':
      return 'Sync problem';
  }
}

/** The footer's data-state: `ready` and `waiting` beside Rust's own states. */
export function footerState(status: SyncStatusView): string {
  const word = footerWord(status);
  if (word === 'Sync ready') return 'ready';
  if (word === 'Sync off') return 'off';
  if (word === 'Sync waiting' || word?.startsWith('Waiting for ')) return 'waiting';
  if (word === 'Sync problem') return 'problem';
  if (word === 'Syncing…') return 'syncing';
  return shownState(status);
}

function plural(n: number, one: string, many: string): string {
  return `${n.toLocaleString()} ${n === 1 ? one : many}`;
}

/** What Ready means, in one place: every surface says the same. Either way round — another Mac
 * joining this one, or this one typing another's code under Join (`ADD_A_MAC`) — and alone with
 * the copy kept in the folder (`sync.backup`): "until another of your Macs joins it" contradicted
 * the Join advice beside it (the re-check's #21). */
export const READY_SENTENCE = 'Nothing from your history leaves this Mac until it syncs with another of your Macs, or you keep a copy in the sync folder.';
/**
 * How to add a Mac, in Settings › Sync, above its Join field. The code goes FROM the Mac that
 * already syncs: Show recovery code on a Mac that does not yet makes a second synced copy beside
 * the first one when that Mac's files have not arrived yet (the final hunt's item 15).
 */
export const ADD_A_MAC =
  'To sync with another Mac: if it already syncs, type the recovery code its Settings › Sync shows under Join, below. Otherwise choose Show recovery code here and type it under Join on that Mac.';
/** `ADD_A_MAC` where there is no Join field below it: the footer's hover. */
export const ADD_A_MAC_ELSEWHERE =
  'To sync with another Mac, open Settings › Sync: if that Mac already syncs, type the recovery code it shows under Join here; otherwise choose Show recovery code and type it under Join on that Mac.';

/** The footer's hover text: the detail behind the word. */
export function footerDetail(status: SyncStatusView): string {
  if (inSafeMode(status) && status.notice !== null) return status.notice;
  if (isReady(status)) return `${publishingOf(status).copyInFolder === true ? COPY_KEPT_SENTENCE : READY_SENTENCE} ${ADD_A_MAC_ELSEWHERE}`;
  const waitsFor = waitingForText(status);
  if (waitsFor !== null && shownState(status) === 'syncing') return waitsFor;
  if (status.enabled && status.state === 'off' && status.notice !== null) return status.notice;
  const others = status.devices.filter((d) => !d.thisMac).length;
  const withWhom = others === 0 ? 'No other Mac has joined yet' : `With ${plural(others, 'other Mac', 'other Macs')}`;
  const waiting = (status.problems as ShownProblem[]).filter((p): p is WaitingProblem => p.kind === 'waiting');
  const waits = waiting.length > 0 ? ` ${waiting.map((w) => waitingSentence(w)).join(' ')}` : '';
  switch (shownState(status)) {
    case 'synced': {
      const last = humanTime(status.lastRoundAt);
      return `${withWhom}.${last !== '' ? ` Last synced ${last}.` : ''}${waits}`;
    }
    case 'syncing':
      return `${plural(status.pending, 'change', 'changes')} on the way. ${withWhom}.${waits}`;
    case 'paused':
      return status.paused?.reason === 'capturePaused'
        ? 'Paused while Dibs is paused.'
        : 'Paused in Settings › Sync.';
    case 'problem':
      return realProblems(status)
        .map((p) => problemText(p, status.provider).sentence)
        .join(' ');
    case 'off':
      return 'Sync is off.';
  }
}

// ---------------------------------------------------------------------------------------------
// Times.
// ---------------------------------------------------------------------------------------------

function sameDay(a: Date, b: Date): boolean {
  return a.getFullYear() === b.getFullYear() && a.getMonth() === b.getMonth() && a.getDate() === b.getDate();
}

/**
 * An ISO 8601 time from Rust as a person says it: "just now", "5 minutes ago", "today at 10:02",
 * "yesterday at 18:40", "on 28 Oct at 09:15". Anything that is not a time is shown as it came, and
 * nothing is shown for nothing.
 */
export function humanTime(value: string | null | undefined, now: Date = new Date()): string {
  if (value === null || value === undefined || value.trim() === '') return '';
  if (!/^\d{4}-\d{2}-\d{2}T/.test(value)) return value;
  const at = new Date(value);
  if (Number.isNaN(at.getTime())) return value;
  const seconds = Math.round((now.getTime() - at.getTime()) / 1000);
  if (seconds >= 0 && seconds < 60) return 'just now';
  if (seconds >= 60 && seconds < 3600) {
    const minutes = Math.floor(seconds / 60);
    return `${minutes} ${minutes === 1 ? 'minute' : 'minutes'} ago`;
  }
  const time = at.toLocaleTimeString(undefined, { hour: '2-digit', minute: '2-digit' });
  if (sameDay(at, now)) return `today at ${time}`;
  const yesterday = new Date(now);
  yesterday.setDate(now.getDate() - 1);
  if (sameDay(at, yesterday)) return `yesterday at ${time}`;
  return `on ${at.toLocaleDateString(undefined, { day: 'numeric', month: 'short' })} at ${time}`;
}

// ---------------------------------------------------------------------------------------------
// Problems and notes.
// ---------------------------------------------------------------------------------------------

export interface ProblemText {
  sentence: string;
  remedy: string;
}

function waitingSentence(w: WaitingProblem): string {
  return `${plural(w.count, 'change', 'changes')} from your other Macs ${w.count === 1 ? 'waits' : 'wait'} here: ${w.why}.`;
}

/** How to reach a folder that is gone, for the service that carries it (every provider first-class,
 * the owner's ruling 4): iCloud Drive's switch is no help to a folder in Dropbox. */
function reachAgain(provider: SyncProvider | null): string {
  if (provider === null) return 'Turn iCloud Drive on in System Settings, reconnect the drive, or choose the folder again.';
  switch (provider.kind) {
    case 'iCloudDrive':
      return 'Turn iCloud Drive on in System Settings, or choose the folder again.';
    case 'dropbox':
    case 'googleDrive':
    case 'oneDrive':
    case 'sharePoint':
    case 'box':
    case 'fileProvider':
      return `Check that ${provider.name} is running and signed in on this Mac, or choose the folder again.`;
    case 'networkVolume':
      return `Connect to ${provider.name} again in Finder, then choose the folder again.`;
    case 'drive':
      return `Plug in ${provider.name}, then choose the folder again.`;
    case 'syncthing':
    case 'resilio':
    case 'thisMac':
      return 'Put the folder back where it was, or choose the folder again.';
  }
}

/** Two copies writing as one Mac: one of them stops — never "Erase synced data", which ends sync on
 * every Mac (the final hunt's item 6; the providers re-check's #6). */
const TWO_WRITERS_REMEDY = "Sync Dibs from one of them only: quit the other copy, or turn sync off in it. Don't choose Erase synced data — it stops sync on every Mac.";

/** One sentence and one remedy. Exhaustive over the problems Rust can report. */
export function problemText(problem: ShownProblem, provider: SyncProvider | null = null): ProblemText {
  switch (problem.kind) {
    case 'folderMissing':
      return {
        sentence: `The sync folder can't be reached: ${problem.why}.`,
        remedy: reachAgain(provider),
      };
    case 'wrongKey':
      return {
        sentence: `${plural(problem.objects, 'file in the sync folder was', 'files in the sync folder were')} made by Dibs with a different recovery code — another Mac's synced copy, or one left from before it was erased.`,
        remedy:
          'If one of your Macs syncs here with another code, type the recovery code its Settings › Sync shows under Join. Files left from an erased synced copy go when the Mac that wrote them next syncs.',
      };
    case 'diskFull':
      // ENOSPC, and EDQUOT — a share's or a provider volume's quota (the final round's L9).
      return {
        sentence: 'The disk holding the sync folder is full, or over its quota. Nothing was half-written; your changes are waiting.',
        remedy: 'Free some space there; Dibs sends them as soon as there is room.',
      };
    case 'identityConflict':
      return {
        // What can still write as this Mac (its id is the keyed hardware id AND the account's own
        // id): a second copy of the app in this account, or a virtual machine copied whole.
        sentence:
          'Another copy of Dibs is writing to the sync folder as this Mac — a second copy of the app running in this user account, or a virtual machine copied from this Mac.',
        // Never "Erase synced data": it retires the synced copy for every Mac (the final hunt's item 6).
        remedy: TWO_WRITERS_REMEDY,
      };
    case 'damaged':
      // Rust's `why` says which: damaged or altered, cut short, missing, larger than any sync file,
      // in a renamed folder. Nothing in a damaged or cut-short file is applied (0.4.0 security review).
      return {
        sentence: `A file in the sync folder has a problem: ${problem.why}.`,
        remedy:
          'Unless that says what to do: what is in that file doesn’t reach this Mac, but the Mac that wrote it keeps its own copy, and its other changes sync.',
      };
    case 'waitingForICloud': {
      // Any File Provider's placeholders, not iCloud's alone (providers.md R19, R21): named, with how
      // to keep the folder downloaded in that provider's own words.
      const who = provider?.name ?? 'iCloud Drive';
      const pin = provider?.pinHint ? ` ${provider.pinHint}` : '';
      return {
        sentence: `${who} hasn't downloaded ${plural(problem.objects, 'sync file', 'sync files')} to this Mac yet.`,
        remedy: `Check that this Mac is online and signed in to ${who}; Dibs keeps asking for them.${pin}`,
      };
    }
    case 'evictedDuringRead': {
      const who = provider?.name ?? 'iCloud Drive';
      return {
        sentence: `${who} evicted ${plural(problem.objects, 'sync file', 'sync files')} while Dibs was reading ${problem.objects === 1 ? 'it' : 'them'}.`,
        remedy: 'Dibs skipped the read without downloading anything and tries again on the next sync.',
      };
    }
    case 'newerFormat':
      return {
        sentence: `${plural(problem.objects, 'sync file was', 'sync files were')} written by a newer version of Dibs.`,
        remedy: 'Update Dibs on this Mac.',
      };
    case 'applyFailed':
      return {
        sentence: `${plural(problem.count, 'change', 'changes')} from your other Macs could not be saved here.`,
        remedy: 'Dibs tries again on the next sync. If this stays, check that the disk is not full.',
      };
    case 'retired':
      return {
        sentence:
          'Synced data was erased on another Mac, or that Mac started a new synced copy after a Mac was lost, so this Mac stopped syncing. Your history here is untouched.',
        // This Mac forgot the retired key and turned sync off (`SyncService::round`): on again it is
        // Ready, and the new copy starts when its code is shown — none starts at the switch.
        remedy:
          'If your other Mac shows a new recovery code, type it under Join to sync again. Otherwise turn sync on again, choose Show recovery code, and type that code under Join on your other Macs.',
      };
    case 'eraseNotSent':
      return {
        sentence: `Your history was erased on this Mac, but your other Macs were not told: ${problem.why}. They still have their copies, and this Mac does not sync until they are told.`,
        remedy: 'Choose Try again once that is fixed.',
      };
    case 'waiting':
      return {
        sentence: waitingSentence(problem),
        remedy: 'Nothing to do: it is applied as soon as there is room, or the name is free.',
      };
    case 'notSaved':
      return {
        sentence: `Changes on this Mac could not be saved for your other Macs: ${problem.why}.`,
        remedy: 'Free some space on this Mac; Dibs tries again on the next sync, and nothing is lost meanwhile.',
      };
    case 'duplicateFolder':
      // providers.md R17: a second copy of one of Dibs's folders, made by iCloud Drive (" 2") or
      // Dropbox and Google Drive (" (1)") when two Macs made it at about the same time.
      return {
        sentence: `The app that syncs this folder made a second copy of one of Dibs's folders, “${problem.folder}”, when two Macs set up sync at about the same time. Dibs reads nothing in it, and another Mac's history may be in it.`,
        // Never "delete it" (R17): a Mac's history may be in it, and only that Mac can send it again.
        remedy: `If one of your Macs doesn't list the others in Settings › Sync, type this Mac's recovery code under Join on it. Leave “${problem.folder}” where it is: that history may be only there.`,
      };
    case 'conflictCopies':
      // providers.md R25. Never deleted by the app in 0.4.0; and a Resilio `.Conflict` file must not
      // be deleted at all — that deletes the real file on the other Mac.
      return problem.segments > 0
        ? {
            sentence: `The app that syncs this folder made ${plural(problem.count, 'conflict copy', 'conflict copies')} of Dibs's files, and ${problem.segments === 1 ? 'one is a copy of another Mac’s sync file' : `${problem.segments} are copies of other Macs’ sync files`}, and say something else than the original: two copies of Dibs wrote as one Mac — a second copy of the app running in one user account, or a virtual machine copied from a Mac. Dibs reads none of them.`,
            // The two-writers remedy, never "Erase synced data" (the providers re-check's #6).
            remedy: TWO_WRITERS_REMEDY,
          }
        : {
            sentence: `The app that syncs this folder made ${plural(problem.count, 'conflict copy', 'conflict copies')} of Dibs's files. Dibs ignores them.`,
            remedy: 'Nothing to do. Leave them where they are: in a Resilio Sync folder, deleting a conflict copy deletes the real file on your other Mac.',
          };
    case 'selectiveSync':
      // providers.md R22.
      return {
        sentence: `Resilio Sync keeps ${plural(problem.count, 'file', 'files')} of this folder as ${problem.count === 1 ? 'a placeholder' : 'placeholders'} (Selective Sync), so Dibs can't read your other Macs' history in ${problem.count === 1 ? 'it' : 'them'}.`,
        remedy: 'In Resilio Sync, set this folder to Synced. Don’t delete the placeholders: that deletes the files on every Mac.',
      };
    case 'notPublished':
      return {
        sentence: `This Mac could not put one of its sync files in the folder: ${problem.why}.`,
        remedy: 'Dibs tries again on the next sync, and sends nothing newer until it is there. If this stays, check that the folder is there and can be written.',
      };
    case 'statementRemoved':
      return problem.stopped
        ? {
            sentence: 'A statement that sync was ended on this folder was removed before this Mac could read it, so this Mac stopped syncing.',
            remedy:
              'Nothing is sent or applied here until you choose: if you chose Erase synced data on another Mac, choose it here too; if another Mac started a new synced copy, type its recovery code under Join.',
          }
        : {
            sentence: 'A statement that sync was ended on this folder was removed before this Mac could read it.',
            remedy: 'If you chose Erase synced data on another Mac, choose it here too.',
          };
    case 'notPermitted':
      // providers.md R35: EPERM is Privacy & Security's refusal; EACCES the folder's own permissions.
      return problem.privacy
        ? {
            sentence: `macOS isn't letting Dibs read ${provider?.name ?? 'the sync folder'}.`,
            remedy: 'Open System Settings › Privacy & Security › Files & Folders, turn on Dibs, then reopen Dibs.',
          }
        : {
            sentence: 'Dibs may not read the sync folder.',
            remedy: 'In Finder, choose the folder, then File › Get Info, and under Sharing & Permissions give yourself Read & Write.',
          };
    case 'vanished': {
      // The stop for a Mac whose files have all gone (FX-T, review item #3), and its way out that
      // is not the end of the synced copy (the 0.4.0 integration).
      const who = problem.name !== '' ? problem.name : 'another of your Macs';
      return {
        sentence: `Every file of ${who} has gone from the sync folder, with no word that sync was ended there or that it left, so this Mac stopped sending.`,
        remedy:
          'If that Mac was yours and is gone, choose Forget that Mac. If you chose Erase synced data on another Mac, choose it here too. Otherwise put the folder’s files back.',
      };
    }
    case 'leftFolder': {
      // The final round's L15: the side a Mac moved away from is told, rather than going on "Synced".
      const who = problem.name !== '' ? problem.name : 'One of your Macs';
      return {
        sentence: `${who} left this sync folder — it now syncs through another folder, or joined another synced copy — so it no longer syncs with this Mac.`,
        remedy: `To sync with it again, choose the folder it uses now with Choose folder… in Settings › Sync. If you meant ${problem.name !== '' ? problem.name : 'it'} to leave, choose OK.`,
      };
    }
    case 'notUploading': {
      // The final round's L9: a provider that stopped taking files is said, never "Synced".
      const who = provider?.name ?? 'The service that syncs this folder';
      return {
        sentence: `${who} is not uploading Dibs's files: ${problem.why}. Your other Macs get nothing new from this Mac until it does.`,
        remedy: 'If its storage is full, free some or choose a bigger plan; Dibs’s changes wait on this Mac and go once it uploads again.',
      };
    }
  }
}

/** The name a vanished Mac is called by in the sentences and on the button. */
function vanishedName(problem: Extract<SyncProblem, { kind: 'vanished' }>): string {
  return problem.name !== '' ? problem.name : 'that Mac';
}

/** The button that confirms "Forget that Mac" (`forgetMacText`). */
export function forgetMacButton(problem: Extract<SyncProblem, { kind: 'vanished' }>): string {
  return `Forget ${vanishedName(problem)}`;
}

/**
 * The "Forget that Mac" confirmation: what it does here and on the other Macs, when not to, and how
 * it is undone — the Mac syncing again (AGENTS.md's rule for a verb that cannot simply be taken back).
 */
export function forgetMacText(problem: Extract<SyncProblem, { kind: 'vanished' }>): string {
  const name = vanishedName(problem);
  return (
    `Forget ${name}? Choose this only if ${name} was yours and you no longer use it — sold, erased, or set up again from scratch. ` +
    `This Mac stops waiting for its files and syncs again, and tells your other Macs to do the same. ` +
    `If ${name} syncs again, your Macs follow it again. ` +
    'If its files went because Erase synced data was chosen on another Mac, forgetting it sends your history on into a synced copy that was meant to end: choose Erase synced data instead.'
  );
}

/** A note, as one sentence. */
export function noteText(note: SyncNote): string {
  switch (note.kind) {
    case 'aliasMoved':
      return `⌥${note.letter.toUpperCase()} now opens “${note.toTitle}” — it was set on another Mac. “${note.fromTitle}” no longer has it.`;
    case 'historyErased': {
      // What another Mac's Erase everything takes here: every clip it knew of, and its boards and
      // snippets (the owner's ruling 3; `local::erase_scope`). What it never knew of — a clip that
      // never left this Mac — is not named by its erase and stays (`apply::plan`).
      const when = humanTime(note.erasedAt);
      const erased = ERASE_EVERYTHING_KEEPS_BOARDS_AND_SNIPPETS
        ? 'Your clipboard history was erased'
        : 'Your clipboard history, boards and snippets were erased';
      const kept = ERASE_EVERYTHING_KEEPS_BOARDS_AND_SNIPPETS ? 'Notes, boards, snippets' : 'Notes';
      return `${erased} on ${note.deviceName || 'another Mac'}${when ? ` (${when})` : ''}, so ${ERASE_EVERYTHING_KEEPS_BOARDS_AND_SNIPPETS ? 'it was' : 'they were'} erased here too. ${kept} and clips that never left this Mac were kept.`;
    }
    // The suffix rule (design §5.2): two of your Macs each had one of that name — "a notice says so once".
    case 'nameTaken':
      return note.item === 'snippet'
        ? `Another snippet is also named ;${note.name}, so this one is ;${note.shownAs} on all your Macs.`
        : `Another board is also named “${note.name}”, so this one is “${note.shownAs}” on all your Macs.`;
    // A change sync could not send (D14): which item, and why — never silently dropped.
    case 'notSent': {
      const t = note.title;
      const what =
        note.item === 'note' ? (t ? `The note “${t}”` : 'A note')
        : note.item === 'snippet' ? (t ? `The snippet ;${t}` : 'A snippet')
        : note.item === 'board' ? (t ? `The board “${t}”` : 'A board')
        : note.item === 'setting' ? `The setting ${t}`
        : note.item === 'clip' ? (t ? `“${t}”` : 'A clip')
        : 'A change';
      return `${what} did not sync to your other Macs: ${note.why}. It stays as it is on this Mac.`;
    }
  }
}

/**
 * The other Macs in sync now that were not before, as one sentence for the banner — on both Macs
 * when a second joins ("When the second Mac joins, both Macs say so") — or `null`.
 */
export function joinedText(status: SyncStatusView, seen: ReadonlySet<string>): string | null {
  const fresh = status.devices.filter((d) => !d.thisMac && !seen.has(d.deviceId)).map((d) => d.name || 'another Mac');
  if (fresh.length === 0) return null;
  return `${listNames(fresh)} and this Mac now sync: your clipboard history, pins, notes, boards and snippets go between them, encrypted.`;
}

/** What stayed on this Mac, as one sentence, or `null` for nothing. */
export function keptHereText(kept: Record<string, number>): string | null {
  const hidden = kept.hidden ?? 0;
  const concealed = kept.concealed ?? 0;
  const excluded = kept['excluded app'] ?? 0;
  // `sync::local::tally`'s names for a Finder copy of a file and a clip made from one kept here.
  const files = kept['file reference'] ?? 0;
  const derived = kept['made from a clip kept here'] ?? 0;
  // 0.5.0: a copy from a password manager, recorded with "Never capture from password managers"
  // off, and one an app marked concealed that an exception let in (`capture::secrecy::Uncertain`).
  const managers = kept['password manager'] ?? 0;
  const marked = kept['marked concealed'] ?? 0;
  const others: string[] = [];
  if (concealed > 0) others.push(plural(concealed, 'password-manager copy', 'password-manager copies'));
  if (managers > 0) others.push(plural(managers, 'copy from password managers', 'copies from password managers'));
  if (marked > 0) others.push(plural(marked, 'clip marked private by its app', 'clips marked private by their app'));
  if (excluded > 0) others.push(plural(excluded, 'clip from an excluded app', 'clips from excluded apps'));
  if (files > 0) others.push(plural(files, 'copied file', 'copied files'));
  if (derived > 0) others.push(plural(derived, 'clip made from one that stays here', 'clips made from ones that stay here'));
  const sentences: string[] = [];
  // A clip hidden AFTER it synced was already sent (upgrade-sync-ux #19): from the hide on, the
  // other Macs show only its name, and its earlier encrypted copy stays in the folder.
  if (hidden > 0) {
    sentences.push(
      `${plural(hidden, 'hidden clip', 'hidden clips')}: a clip hidden before it syncs never leaves this Mac; one hidden after it synced shows only its name on your other Macs from then on.`,
    );
  }
  if (others.length > 0) {
    const one = concealed + managers + marked + excluded + files + derived === 1;
    sentences.push(`${others.join(', ')} stayed on this Mac and ${one ? 'was' : 'were'} not synced.`);
  }
  return sentences.length === 0 ? null : sentences.join(' ');
}

/** A folder's own name, the last part of its path: what the user sees in Finder. */
export function folderName(path: string): string {
  const parts = path.split('/').filter((p) => p !== '');
  return parts[parts.length - 1] ?? path;
}

/** Where, in words. */
function whereOf(status: SyncStatusView): string {
  return status.provider?.name ?? (status.folderIsICloud ? 'iCloud Drive' : status.folder ?? 'the chosen folder');
}

/** Settings' headline sentence. `backup`: `sync.backup` is on. */
export function settingsSentence(status: SyncStatusView, backup = false): string {
  // providers.md R7: on macOS 13 sync stays off whatever the switch says, and says why.
  if (needsNewerMacos(status) && status.notice !== null) return status.notice;
  // The safe mode: off whatever the switch says, and why (the final round's L8).
  if (inSafeMode(status) && status.notice !== null) return status.notice;
  if (!status.enabled) {
    return status.problems.some((p) => p.kind === 'retired')
      ? retiredText(status)
      : 'Sync is off. Turn it on to have the same clipboard history, pins, names, notes, boards and snippets on every Mac you use.';
  }
  // Why it is not running, in Rust's words (upgrade-sync-ux #5).
  if (status.noticeKind === 'ready') return `Sync is ready. ${READY_SENTENCE}`;
  if (status.state === 'off' && status.notice !== null) return status.notice;
  const encrypted = 'Everything is encrypted on this Mac before it is written; only your Macs hold the key.';
  if (isReady(status)) {
    // The backup turned off with its copy kept (ruling 6): nothing new leaves, removals still do.
    const ready = publishingOf(status).copyInFolder === true ? COPY_KEPT_SENTENCE : READY_SENTENCE;
    return `Ready to sync through ${whereOf(status)}. ${ready} ${encrypted}`;
  }
  const waits = waitingForText(status);
  if (waits !== null && shownState(status) === 'syncing') return `${waits} ${encrypted}`;
  const alone = !status.devices.some((d) => !d.thisMac);
  const where = whereOf(status);
  const state: Record<SyncState, string> = {
    off: 'Sync is off.',
    synced:
      alone && backup
        ? `Synced through ${where}: an encrypted copy of this Mac's history is kept there, as you chose.`
        : `Synced through ${where}.`,
    syncing: `Syncing through ${where}…`,
    paused: `Paused. Nothing is sent or read until you resume.`,
    problem: `Sync needs attention.`,
  };
  return `${state[shownState(status)]} ${encrypted}`;
}

/** A hint under Settings' headline while sync runs: what the folder says beside this Nest. */
export function settingsHint(status: SyncStatusView): string | null {
  if (status.state === 'off') return null;
  switch (status.noticeKind) {
    case 'alsoHereGiveCode':
    case 'alsoHereJoinIt':
    case 'secondFolder':
    case 'testBuild':
      return status.notice;
    default:
      return null;
  }
}

// ---------------------------------------------------------------------------------------------
// The two verbs that end a synced copy.
// ---------------------------------------------------------------------------------------------

/** "Air", "Air and iMac", "Air, iMac and Studio". */
function listNames(names: string[]): string {
  if (names.length <= 1) return names[0] ?? '';
  return `${names.slice(0, -1).join(', ')} and ${names[names.length - 1]}`;
}

function otherMacs(status: SyncStatusView): string[] {
  return status.devices.filter((d) => !d.thisMac).map((d) => d.name || 'another Mac');
}

/** What the folder's provider keeps after a delete, without promising what it does not. */
function afterDelete(status: SyncStatusView): string {
  return status.folderIsICloud
    ? 'iCloud Drive keeps deleted files in Recently Deleted for 30 days'
    : 'the service behind that folder — Dropbox, OneDrive, a backup — may keep deleted files and earlier versions for a while';
}

/** What THIS folder's provider keeps after Dibs deletes its files, in Rust's words per provider
 * (providers.md R37) — or, not known, what any may. Never a promise that they are gone. */
function afterErase(status: SyncStatusView): string {
  const said = status.provider?.afterErase ?? '';
  if (said !== '') return said;
  const kept = afterDelete(status);
  return `${kept.charAt(0).toUpperCase()}${kept.slice(1)}.`;
}

/** The "Erase synced data" confirmation (sync-security's nit: no more than it does). */
export function eraseSyncedDataText(status: SyncStatusView): string {
  const others = otherMacs(status);
  const elsewhere =
    others.length === 0
      ? ''
      : ` ${listNames(others)} ${others.length === 1 ? 'stops and removes its own files' : 'stop and remove their own files'} the next time ${others.length === 1 ? 'it syncs' : 'they sync'}; files of a Mac that never syncs again stay until you delete the folder in Finder.`;
  // providers.md R37: the erase deletes the key too — the copies a provider keeps are encrypted,
  // and the key is what would open them — and says what THIS provider keeps, never that it is gone.
  // The tail (the final hunt's copy): what every Mac keeps, then what this provider keeps, that
  // nothing brings the copy back, and how to start again — the switch first: with sync off and no
  // key, Settings › Sync offers no Show recovery code (`SyncService::recovery_code` refuses).
  return (
    `Stop syncing on all your Macs and retire the synced copy in the sync folder? This Mac removes its own files there now, and deletes the key that unlocks them.${elsewhere}` +
    ` Each Mac keeps its own history, pins, notes, boards and snippets. ${afterErase(status)}` +
    ' This cannot be undone. To sync again, turn sync on in Settings › Sync on one Mac, choose Show recovery code there, and type the new code under Join on the others.'
  );
}

/** How to cut a lost Mac off from the folder, by the service that carries it (FX-P: every provider). */
function cutOffLostMac(status: SyncStatusView): string {
  const kind = status.provider?.kind ?? (status.folderIsICloud ? 'iCloudDrive' : null);
  if (kind === 'iCloudDrive') {
    return 'If it is still signed in to your Apple Account, remove it at appleid.apple.com › Devices so it can no longer reach iCloud Drive, and change any password you copied on it.';
  }
  // A drive: the lost Mac has no way into it from afar.
  if (kind === 'drive') return 'Change any password you copied on it.';
  // A folder Dibs knows nothing copies — but an app it does not recognise may (the re-check's #21).
  if (kind === 'thisMac') {
    return 'If an app copies the sync folder to your Macs, remove the lost Mac’s access in that app, and change any password you copied on it.';
  }
  const where = status.provider === null ? ' (Dropbox, OneDrive, Google Drive or the shared drive)' : ` in ${status.provider.name}`;
  return `Remove its access to the sync folder${where}, and change any password you copied on it.`;
}

/** The "A Mac was lost…" confirmation (the owner's ruling 2; sync-security #15). The new code is
 * typed on the Macs that remain, never on the lost one — which the list of this Nest's Macs still
 * names (the final hunt's item 7). */
export function lostMacText(status: SyncStatusView): string {
  return (
    'Lost a Mac, or had one stolen? This retires the recovery code it holds: every Mac that has it — the lost one too, if it ever runs Dibs again — stops syncing. ' +
    'This Mac then starts a new synced copy with a new recovery code, which you type under Join on each Mac you still use — not the lost one. ' +
    'The lost Mac keeps whatever it had already synced, on its own disk, but can read nothing written from now on. This cannot be undone. ' +
    cutOffLostMac(status)
  );
}

/** Under the new code, after "A Mac was lost…". */
export const NEW_CODE_SENTENCE =
  'The new recovery code. Type it under Join on each Mac you still use — not the lost one; until then they do not sync. The lost Mac’s code opens nothing written from now on.';

// ---------------------------------------------------------------------------------------------
// What the Clear and Erase sheets say about the other Macs (the ruling of 2026-10-29 on Erase
// everything: the sheet says what happens there, and what stays in the folder).
// ---------------------------------------------------------------------------------------------

/**
 * Sync is running on this Mac: a round has run (or is paused, which queues), so what the user does
 * now is queued for the other Macs. A problem with no devices listed is sync that could not start
 * — a folder on a drive that is not connected — and not a running one.
 */
function syncingHere(status: SyncStatusView | null): status is SyncStatusView {
  if (status === null || !status.enabled) return false;
  const state = shownState(status);
  if (state === 'synced' || state === 'syncing' || state === 'paused') return true;
  return state === 'problem' && status.devices.length > 0;
}

/**
 * The Erase sheet's sentences about sync. What the other Macs do, and what an erase does not
 * reach: the encrypted copies already written to the sync folder, which stay until "Erase synced
 * data" (Dibs does not compact the folder yet), and the provider's own deleted-files bin after
 * that. Never silent where the erase reaches further than this Mac, and never promising where it
 * does not (upgrade-sync-ux #13): the status not read yet is said as what is true either way;
 * sync off with a synced copy in the folder says the copy stays.
 */
export function eraseSyncText(status: SyncStatusView | null): string[] {
  if (status === null) {
    return [
      'If this Mac syncs with your other Macs, they erase their copies too when it next syncs, and notes stay; Settings › Sync says which Macs those are.',
    ];
  }
  // An earlier erase the other Macs were not told of: no round runs until it is, so neither is
  // this one — said, rather than promising that they erase (`SyncService::record`).
  const unsent = status.problems.find((p) => p.kind === 'eraseNotSent');
  if (unsent !== undefined) {
    return [
      `Your other Macs have not been told of the last erase on this Mac (${unsent.why}), so they still have their copies. They are told of this one only once that is fixed and you choose Try again.`,
    ];
  }
  const folder = status.folderIsICloud ? 'the Dibs Sync folder in iCloud Drive' : 'the sync folder';
  const stays = `Encrypted copies stay in ${folder} until you choose Settings › Sync › Erase synced data — Dibs does not compact the folder yet — and ${afterDelete(status)}.`;
  if (!status.enabled) {
    // Published before, not now (the final hunt's wording): the erase is not sent, and the copy stays.
    return status.hasKey === true
      ? [
          'Sync is off on this Mac, so your other Macs keep their copies. This Mac is not sending to the sync folder now, but its earlier encrypted copy is still there, and a Mac that joins later would get what you erase. To remove it, choose Settings › Sync › Erase synced data.',
        ]
      : [];
  }
  // Alone, with the backup's copy kept in the folder (the orchestrator's ruling 6): the erase is
  // sent there, so a Mac that joins later never shows what was erased.
  if (publishingOf(status).copyInFolder === true && !publishingOf(status).allowed) {
    return [
      `No other Mac has joined this Mac’s sync, but its earlier encrypted copy is in ${folder}: the erase is sent there too, so a Mac that joins later does not get what you erase.`,
      stays,
    ];
  }
  if (status.noticeKind === 'ready' || (syncingHere(status) && !publishingOf(status).allowed)) {
    return ['No other Mac has joined this Mac’s sync, so nothing from your history has left it: the erase is this Mac’s alone.'];
  }
  const others = syncingHere(status) ? otherMacs(status) : [];
  // What the other Macs erase: every clip this Mac knows of, and the boards and snippets (the
  // owner's ruling 3; `local::erase_scope`) — not a clip that never left them, which this Mac's
  // erase cannot name (`apply::plan`), nor one copied there after it.
  const one = others.length === 1;
  const erased = ERASE_EVERYTHING_KEEPS_BOARDS_AND_SNIPPETS ? 'clipboard history' : 'clipboard history, boards and snippets';
  // On, but not running here: Rust queues the erase for when it can (`SyncService::record`), and
  // only where this Mac has synced before.
  const there = !syncingHere(status)
    ? 'Sync is on but not running on this Mac right now. If this Mac has synced before, your other Macs erase their copies the next time it syncs, and notes stay.'
    : others.length === 0
      ? 'Sync is on, so a Mac that joins later does not keep any of it.'
      : `Sync is on, so ${listNames(others)} ${one ? 'erases its' : 'erase their'} ${erased} too when ${one ? 'it next syncs' : 'they next sync'}, and ${one ? 'says' : 'say'} ${ERASE_EVERYTHING_KEEPS_BOARDS_AND_SNIPPETS ? 'it was' : 'they were'} erased on this Mac. Notes stay on every Mac, as do clips that never left ${one ? others[0] : 'those Macs'} and anything copied there after that.`;
  return [there, stays];
}

/** The Clear sheet's sentence about sync, or `null` when no other Mac syncs with this one. */
export function clearSyncText(status: SyncStatusView | null): string | null {
  if (status === null) return 'If this Mac syncs with your other Macs, they clear these clips too.';
  if (status.problems.some((p) => p.kind === 'eraseNotSent')) {
    return 'Your other Macs are told of this only once the last erase on this Mac reaches them.';
  }
  if (!syncingHere(status)) return null;
  const others = otherMacs(status);
  if (others.length === 0) return null;
  return `Sync is on, so ${listNames(others)} ${others.length === 1 ? 'clears' : 'clear'} them too.`;
}

// ---------------------------------------------------------------------------------------------
// The final round (ff2-life): the backup's copy, a retirement's reason, a Mac waited for, a move,
// the size a join sends, Macs not seen for days, and the safe mode's verbs.
// ---------------------------------------------------------------------------------------------

/** Ready, with the backup's copy kept in the folder (ruling 6). */
export const COPY_KEPT_SENTENCE =
  'Nothing new from your history leaves this Mac until it syncs with another of your Macs. Its earlier encrypted copy is still in the sync folder, and what you delete, hide or erase here is removed from it too.';

/**
 * What turning the backup off asks on a Mac alone (the orchestrator's ruling 6): remove the copy it
 * kept? Yes is the default. Says which provider keeps deleted files, and for how long (R37).
 */
export function removeCopyText(status: SyncStatusView): string {
  return (
    `Remove this Mac’s encrypted copy from ${whereOf(status)} too? Turning the backup off stops sending anything new, but the copy already there stays until it is removed, and a Mac you set up later would get it. ` +
    `Removing it deletes Dibs’s files there and the key that unlocks them; this Mac’s own history is untouched, and sync stays ready. ${afterErase(status)}`
  );
}

/** Under the backup sheet, once the copy is kept. */
export const COPY_KEPT_HINT =
  'The copy stays. What you delete, hide or erase on this Mac is still removed from it; to remove the copy itself later, choose Erase synced data.';

/** The Mac a round waits for — its files have all gone from the folder — or `null`. */
export function waitingFor(status: SyncStatusView): string | null {
  const names = status.waitingFor ?? [];
  if (names.length === 0) return null;
  return listNames(names.map((n) => (n !== '' ? n : 'another Mac')));
}

/** Why this Mac sends nothing while it waits for a Mac's files (the final round's L13), or `null`. */
export function waitingForText(status: SyncStatusView): string | null {
  const who = waitingFor(status);
  if (who === null) return null;
  return `Waiting for ${who}’s files… They have all gone from the sync folder, so this Mac sends nothing until they come back, or until word comes that sync was ended there.`;
}

/** Why this Mac stopped syncing after another ended the copy (the final round's L12). */
export function retiredText(status: SyncStatusView): string {
  const r = status.retirement;
  if (r === null || r === undefined || r.by === '') return problemText({ kind: 'retired' }).sentence;
  return r.lost
    ? `${r.by} started a new synced copy after a Mac was lost, so this Mac stopped syncing. Type the new recovery code shown in Settings › Sync on ${r.by} under Join, here.`
    : `Synced data was erased on ${r.by}, so this Mac stopped syncing. Your history here is untouched.`;
}

/**
 * The confirmation before this Mac moves to another folder while other Macs sync with it (the final
 * round's L15): it names the folder they use, and what happens on both sides.
 */
export function moveFolderText(status: SyncStatusView, to: string): string {
  const others = otherMacs(status);
  const who = others.length === 0 ? 'Your other Macs' : listNames(others);
  const from = status.folder !== null ? `“${folderName(status.folder)}” in ${whereOf(status)}` : whereOf(status);
  return (
    `${who} ${others.length === 1 ? 'syncs' : 'sync'} with this Mac through ${from}. Move this Mac to ${to}? ` +
    `It stops syncing with ${others.length === 1 ? 'it' : 'them'} until you choose the same folder there too, and ${others.length === 1 ? 'it says' : 'they say'} this Mac left. ` +
    'Nothing is deleted: the old folder keeps what this Mac sent there.'
  );
}

/** Decimal units, as macOS and the providers' plans count them. */
function sizeOf(bytes: number): string {
  if (bytes < 1_000_000) return 'less than 1 MB';
  const units = ['MB', 'GB', 'TB'];
  let value = bytes / 1_000_000;
  let unit = 0;
  while (value >= 1000 && unit < units.length - 1) {
    value /= 1000;
    unit += 1;
  }
  return `about ${value >= 10 ? Math.round(value) : Math.round(value * 10) / 10} ${units[unit]}`;
}

/**
 * What a join sends, before it is typed or the code that adds a Mac is shown (the final round's
 * L9). One sentence for both: either way this Mac's history goes to the folder, and the other's
 * too. Settings › Sync said the size twice — once over "Show recovery code", once under Join.
 */
export function joinSizeText(bytes: number): string {
  return `Whichever Mac joins the other, this Mac sends its history to the sync folder, encrypted — ${sizeOf(bytes)} — and your other Mac sends its own there too: check that the folder’s storage has room for both.`;
}

/** Under the Macs listed: one not seen for more than a day is explained (the final round's L15). */
export function staleMacsText(status: SyncStatusView, now: Date = new Date()): string | null {
  const stale = status.devices.filter((d) => {
    if (d.thisMac || !/^\d{4}-\d{2}-\d{2}T/.test(d.lastReadAt)) return false;
    const at = new Date(d.lastReadAt).getTime();
    return Number.isFinite(at) && now.getTime() - at > 24 * 3600 * 1000;
  });
  if (stale.length === 0) return null;
  const who = listNames(stale.map((d) => d.name || 'another Mac'));
  return `${who} ${stale.length === 1 ? 'hasn’t' : 'haven’t'} synced for over a day: ${stale.length === 1 ? 'it is' : 'they are'} off or away, or now ${stale.length === 1 ? 'syncs' : 'sync'} through another folder. Dibs syncs with ${stale.length === 1 ? 'it' : 'them'} again once ${stale.length === 1 ? 'it is' : 'they are'} back in this folder.`;
}

/** Why the verbs that act on the sync folder wait in the safe mode (the final round's L8). */
export const SAFE_MODE_VERBS =
  'Erase synced data, A Mac was lost…, Join and Show recovery code wait until Dibs can read its settings again: until then it doesn’t know which sync folder you chose.';

// ---------------------------------------------------------------------------------------------
// The tour's sync line, and the Join field's hint (stream ff2-copy).
// ---------------------------------------------------------------------------------------------

/**
 * The tour's line while sync is Ready (the final hunt's wording): which way the code goes, as
 * `ADD_A_MAC` says it. On macOS 13 the line is `NEEDS_MACOS_14_TOUR`.
 */
export const TOUR_READY = `Sync is ready too. ${READY_SENTENCE} If another of your Macs already syncs, type its recovery code under Join in Settings › Sync here; if not, choose Show recovery code here and type it on the other Mac.`;

/**
 * The tour's sync line, as sync is on this Mac — or `null`, nothing, until the status is read: a
 * line guessed before it flashed "ready" on macOS 13 and in safe mode (the re-check's #8).
 *
 * "Ready" only when it is (`isReady`). Otherwise why it is not running, in Rust's words
 * (`status.notice`): iCloud Drive off, the Keychain refusing the key, a folder still downloading,
 * another Mac's copy in the folder — and safe mode, whose sync is off however the switch is set,
 * so "Settings › Sync turns it on" would fail closed (#22). Then off, or already sending. The tour
 * can be opened again at any time, so each is said as it is now.
 */
export function tourSyncLine(status: SyncStatusView | null): string | null {
  if (status === null) return null;
  if (needsNewerMacos(status)) return NEEDS_MACOS_14_TOUR;
  if (isReady(status)) return TOUR_READY;
  if (status.notice !== null) return status.notice;
  if (!status.enabled) {
    return 'Sync is off on this Mac. Settings › Sync turns it on, for the same clipboard history, pins, notes, boards and snippets on every Mac you use.';
  }
  if (publishingOf(status).allowed) {
    return 'Sync is on: Settings › Sync says which of your Macs it syncs with, and how to add another.';
  }
  return null;
}

/**
 * Under the Join field: whose code, and the prompt macOS may show as Dibs first reads the folder
 * (the final hunt's copy, which named iCloud Drive: the folder may be any provider's — FX-P).
 */
export const JOIN_HINT =
  'Type only a code shown in Settings › Sync on one of your own Macs. macOS may ask to let Dibs use the sync folder — allow it.';

// ---------------------------------------------------------------------------------------------
// The final re-check (ff2-life2): a move while this Mac's copy is in the folder.
// ---------------------------------------------------------------------------------------------

/** How Rust's refusal of such a move begins (`COPY_MOVE_ASKS_FIRST`): what opens the question. */
export const COPY_MOVE_ASKS = "This Mac's encrypted copy is in its sync folder.";

/**
 * The question before this Mac moves while its copy is in the folder and no other Mac syncs with it
 * (the re-check's #3): left there, the copy no longer hears what is removed here, and a Mac set up
 * later with this Mac's code lands in it. Removing is ruling 6's answer, and the default.
 */
export function moveCopyText(status: SyncStatusView, to: string): string {
  const where = whereOf(status);
  return (
    `This Mac’s encrypted copy is in ${where}. Move this Mac to ${to}? Left there, the copy no longer hears what you delete, hide or erase here, and a Mac you set up later with this Mac’s code would still get it. ` +
    `Remove it from ${where} first? ${afterErase(status)}`
  );
}

// ---------------------------------------------------------------------------------------------
// Every provider (stream FX-P2, the providers re-check).
// ---------------------------------------------------------------------------------------------

/** The services whose app brings the folder to each Mac signed in to the same account. */
const CLOUD_KINDS: ReadonlyArray<SyncProvider['kind']> = ['iCloudDrive', 'dropbox', 'googleDrive', 'oneDrive', 'sharePoint', 'box', 'fileProvider'];

/** Where the other Mac finds this synced copy, by its provider's name (#2): said after ADD_A_MAC,
 * and on the code screen. A join looks for the code in every cloud folder that Mac has. */
export function whereOtherMacsFindIt(provider: SyncProvider | null, folder: string | null = null): string {
  const name = provider?.name ?? 'iCloud Drive';
  // iCloud Drive's is always looked in; another service's only where that Mac chose it in macOS's
  // folder window before (P7) — so the way to point at it is said (P2).
  if (provider === null || provider.kind === 'iCloudDrive') {
    return `This Mac syncs through ${name}: your other Mac needs ${name} too, signed in to the same account, and finds this synced copy there when you type the code on it.`;
  }
  return CLOUD_KINDS.includes(provider.kind)
    ? `This Mac syncs through ${name}: your other Mac needs ${name} too, signed in to the same account. When you type the code there, if this synced copy isn’t found, choose Find it… and choose the folder “${folder === null ? 'Dibs Sync' : folderName(folder)}” in ${name}.`
    : `This Mac syncs through ${name}: on your other Mac, choose the same folder with Choose folder… before you type the code there.`;
}

/** The folder a notice offers to sync through — "…choose Sync through Dropbox." — for its button. */
export function syncThroughName(notice: string): string | null {
  return /choose Sync through (.+)\.$/.exec(notice.trim())?.[1] ?? null;
}

/** Whether a refusal or a notice says to point macOS's folder window at the folder (P1, P2). */
export function saysFindIt(text: string): boolean {
  return text.includes('choose Find it…');
}

/** The cloud folder a join's refusal named — "…choose Join through Dropbox." — for its button. */
export function joinThroughName(error: string): string | null {
  return /choose Join through (.+)\.$/.exec(error.trim())?.[1] ?? null;
}
