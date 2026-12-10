/**
 * Every sentence the updater puts on screen, as pure functions of `UpdateStatus`.
 *
 * Rust decides *what happened* (`CheckFailure`, `InstallFailure`, `InstallBlocker`) and this
 * file decides *how it is said*, in one place, so the About line and the hub's banner cannot
 * describe the same failure two ways. The tests are the specification
 * (`updateCopy.test.ts`).
 *
 * ## The two registers
 *
 * - **About** gets one quiet line about the last check. Nobody asked for an automatic check,
 *   so its failure — and today *every* check fails, with a 404, because the hosting
 *   repository does not exist yet — must never be louder than this line. That is the whole
 *   "no error storm" rule, and it is enforced by `bannerFor` returning `null` for every
 *   status whose only news is a failed check.
 * - **The banner** appears only for an update the user can act on, or an install the user
 *   started. A failure there is loud on purpose: the user clicked.
 *
 * ## "Nothing was changed" is a claim, so it is checked
 *
 * The failed-install sentence says the old version is still installed only when Rust reports
 * `intact` — the bundle is still on disk. The swap is two renames, the first undone if the
 * second fails (`updates::swap_in`), and even the undo can fail in principle; a banner that said
 * "nothing changed" over a missing app would be the reassuring lie this project keeps finding in
 * its own copy.
 */
import type {
  CheckFailure,
  InstallBlocker,
  InstallFailure,
  UpdateStatus,
} from '@dibs/api';

export function checkFailureText(failure: CheckFailure): string {
  switch (failure) {
    case 'unreachable':
      return "couldn't reach the update server";
    case 'noRelease':
      // Every non-2xx answer, 404 included — which is what every check gets until the
      // releases repository exists. "Answered" is the true and useful half: the network is fine.
      return 'the update server answered, but had no release to offer';
    case 'badResponse':
      return "the update server's answer couldn't be read";
    case 'misconfigured':
      return 'this build has no usable update address';
  }
}

export function installFailureText(failure: InstallFailure): string {
  switch (failure) {
    case 'download':
      return "the download didn't finish";
    case 'signature':
      return "the download didn't match Dibs's update signature, so it was not used";
    case 'wrongSigner':
      // The reason this check exists, said in the user's terms: what they would have lost.
      return (
        "the new version isn't signed by the same identity as this one, and installing it " +
        'would have switched off paste-back'
      );
    case 'install':
      return "it couldn't be moved into place";
    case 'relaunch':
      return "Dibs couldn't restart itself";
    case 'notInstallable':
      return "this copy can't replace itself";
    case 'alreadyRestarting':
      // `instance::is_handing_over`: a newer build was launched, or Switch anyway, and that
      // handover owns the exit. Nothing was downloaded.
      return 'Dibs is already restarting into another build';
    case 'wrongVersion':
      // `updates::check_unpacked_version`: the signature proves who published the download, not
      // which release it is, so the app inside is asked — and was another version, or not newer.
      return "the download isn't the version that was offered, or isn't newer than this one, so it was not used";
  }
}

/** `running` is the version this copy is — named where the advice is to reinstall it. */
export function blockerText(blocker: InstallBlocker, running: string): string {
  switch (blocker) {
    case 'developmentBuild':
      // The user's own daily copy of Dibs is one of these (`dev-bundle.sh`), so the sentence says what
      // to do instead rather than only that the button is missing.
      return 'This is a development build, so it never replaces itself: rebuild from source, or install a release, to get it.';
    case 'notABundle':
      return "This copy is running outside an app bundle, so it can't update itself.";
    case 'translocated':
      return 'macOS is running this copy from a temporary location. Move Dibs to Applications and open it from there to update.';
    case 'readOnlyVolume':
      return 'This copy is on a read-only disk — the disk image, most likely. Drag Dibs to Applications and open it from there to update.';
    case 'previousVersionCopy':
      // After an update that did not start, the waiter brought this copy back from where the
      // update moved it aside. Updating it would install there, not in Applications.
      // Named: reinstalling Dibs with no version would install the latest release, which is
      // the update that did not start. `DIBS_VERSION` is install.sh's documented setting.
      return `This is the previous version, running from a temporary copy because the update did not start. Reinstall Dibs ${running} — the install command in its README, with DIBS_VERSION=${running} — to put a working copy in Applications, or wait for a release that fixes the update.`;
    case 'otherVolume':
      // Not "can't write here" — it can — but the swap goes through the startup disk's
      // temporary folder (`updates::swap_in`), and a rename cannot cross disks.
      return 'This copy is on a different disk from the one macOS runs from, and Dibs can only replace itself on that one. Move Dibs to Applications to update.';
    case 'notWritable':
      // `updates::can_replace`: /Applications to a user who is not an administrator, or a copy
      // another account installed. Said before the click, not after a 17 MB download.
      // `DIBS_INSTALL_DIR` is install.sh's documented setting; without it, install.sh replaces
      // the copy in /Applications and refuses for the same reason.
      return "This account can't replace Dibs where it is — an administrator installed it, most likely. Ask one to update it, or install your own copy with the install command in Dibs's README and DIBS_INSTALL_DIR=~/Applications.";
  }
}

/**
 * When the last check ran, relative to `now`, in the user's own clock format.
 *
 * `today at 14:23`, `yesterday at 09:10`, or `on 12 Oct at 09:10`. Relative rather than a
 * timestamp because the question the line answers is "is this recent", and a bare
 * `2026-10-13T14:23:07Z` makes the user do the subtraction.
 */
export function formatCheckedAt(atMs: number, now: Date): string {
  const at = new Date(atMs);
  const time = at.toLocaleTimeString(undefined, { hour: '2-digit', minute: '2-digit' });
  const startOfToday = new Date(now.getFullYear(), now.getMonth(), now.getDate()).getTime();
  const day = 24 * 60 * 60 * 1000;
  if (atMs >= startOfToday) return `today at ${time}`;
  if (atMs >= startOfToday - day) return `yesterday at ${time}`;
  const date = at.toLocaleDateString(undefined, { day: 'numeric', month: 'short' });
  return `on ${date} at ${time}`;
}

/** About's one line. Never empty: "no check yet" is a state with words too. */
export function statusLine(status: UpdateStatus, now: Date): string {
  const off = status.automatic ? '' : ' Automatic checks are off.';
  if (status.checking) return 'Checking for updates…';

  const last = status.lastCheck;
  if (last === null) {
    // A development build never checks on its own (`Updates::schedules_checks`), whatever the
    // switch says — so promising the schedule here would be the line lying.
    if (status.installBlocker === 'developmentBuild') {
      return "Development builds don't check for updates on their own.";
    }
    return status.automatic
      ? 'Dibs checks for updates shortly after it starts and once a day.'
      : 'Automatic update checks are off.';
  }

  const when = formatCheckedAt(last.atMs, now);
  switch (last.result.kind) {
    case 'upToDate':
      return `Dibs ${status.currentVersion} is up to date — checked ${when}.${off}`;
    case 'found':
      return status.available === null
        ? `Checked ${when}.${off}`
        : `Dibs ${status.available.version} is available — checked ${when}.${off}`;
    case 'failed':
      return `Last checked ${when}: ${checkFailureText(last.result.failure)}.${off}`;
  }
}

export type BannerAction = 'install' | 'retry' | 'later';

export interface BannerModel {
  readonly text: string;
  /** In display order. Empty while an install is running: nothing to press, nothing to undo. */
  readonly actions: readonly BannerAction[];
  /**
   * Actions drawn but not pressable yet, and `text` says why. Today only while a check is in
   * flight: Rust refuses an install then (`Updates::busy`), and an enabled button that did
   * nothing was AGENTS.md §1.1's defect.
   */
  readonly disabled: readonly BannerAction[];
  /** `error` only for an install the user started that failed. */
  readonly tone: 'info' | 'error';
}

/** Restart and Try again wait for a running check; Later never has to. */
function waitingOnCheck(status: UpdateStatus, actions: readonly BannerAction[]): readonly BannerAction[] {
  return status.checking ? actions.filter((action) => action !== 'later') : [];
}

/**
 * The hub's banner, or `null` when there is nothing the user can act on.
 *
 * `null` for every status whose only news is a failed *check* — see the header. And `null`
 * once the user has said "Later" to this version, unless an install is under way (they
 * cannot have dismissed something they then clicked).
 */
export function bannerFor(status: UpdateStatus): BannerModel | null {
  const offer = status.available;
  const install = status.install;
  if (offer === null) return null;
  const version = offer.version;

  switch (install.state) {
    case 'downloading':
      return {
        text:
          install.percent === null
            ? `Downloading Dibs ${version}…`
            : `Downloading Dibs ${version}… ${install.percent}%`,
        actions: [],
        disabled: [],
        tone: 'info',
      };
    case 'installing':
      return { text: `Installing Dibs ${version}…`, actions: [], disabled: [], tone: 'info' };
    case 'restarting':
      return { text: `Restarting into Dibs ${version}…`, actions: [], disabled: [], tone: 'info' };
    case 'failed': {
      // Later on a failure banner hides it (§1.1 — it used to be drawn before this was asked).
      // Pressing Restart again clears `dismissed` in Rust, so a retry's failure still shows.
      if (status.dismissed) return null;
      if (install.failure === 'relaunch') {
        // The version on disk, not the offer: a check after the failure can find a newer one.
        return {
          text: `Dibs ${status.installed ?? version} is installed, but Dibs couldn't restart itself. Quit Dibs and open it again to finish.`,
          actions: ['later'],
          disabled: [],
          tone: 'error',
        };
      }
      const consequence = install.intact
        ? ` Nothing was changed — ${status.currentVersion} is still installed.`
        : ` Dibs may be missing from its folder; reinstall with the command in the README. Your clipboard history is untouched.`;
      const actions: readonly BannerAction[] = status.installBlocker === null ? ['retry', 'later'] : ['later'];
      return {
        text: `Dibs ${version} couldn't be installed: ${installFailureText(install.failure)}.${consequence}`,
        actions,
        disabled: waitingOnCheck(status, actions),
        tone: 'error',
      };
    }
    case 'idle':
      break;
  }

  if (status.dismissed) return null;
  if (status.installBlocker !== null) {
    return {
      text: `Dibs ${version} is available. ${blockerText(status.installBlocker, status.currentVersion)}`,
      actions: ['later'],
      disabled: [],
      tone: 'info',
    };
  }
  const actions: readonly BannerAction[] = ['install', 'later'];
  return {
    text: status.checking
      ? `Dibs ${version} is available. Checking for anything newer first…`
      : `Dibs ${version} is available.`,
    actions,
    disabled: waitingOnCheck(status, actions),
    tone: 'info',
  };
}

/**
 * About's "Restart to update": drawn only when pressing it can work, and disabled — not hidden —
 * while a check runs, so it does not jump about. Hidden after a relaunch failure: that update is
 * already on disk, and the button would download it a second time (`installedLine` says what to
 * do instead).
 */
export function restartAction(status: UpdateStatus): 'enabled' | 'disabled' | 'hidden' {
  if (status.available === null || status.installBlocker !== null) return 'hidden';
  const install = status.install;
  const pressable = install.state === 'idle' || (install.state === 'failed' && install.failure !== 'relaunch');
  if (!pressable) return 'hidden';
  return status.checking ? 'disabled' : 'enabled';
}

/**
 * About's line for an update that is installed but not yet running, or `null`. Names
 * `installed` — what is on disk — and never the offer, which a later check can replace.
 */
export function installedLine(status: UpdateStatus): string | null {
  const install = status.install;
  if (install.state !== 'failed' || install.failure !== 'relaunch') return null;
  const version = status.installed ?? status.available?.version;
  if (version === undefined) return null;
  return `Dibs ${version} is installed. Quit Dibs and open it again to finish.`;
}

/** The button labels, in one place so About and the banner say the same thing. */
export const ACTION_LABEL: Readonly<Record<BannerAction, string>> = {
  install: 'Restart to update',
  retry: 'Try again',
  later: 'Later',
};
