/**
 * The updater's sentences, as a specification.
 *
 * Two rules carry most of the weight and each has a test that would fail without it:
 *
 * 1. **A failed automatic check never produces a banner.** Every check fails today — the
 *    releases repository does not exist, so the server answers 404 — and a banner for that
 *    would greet every tester on every launch with an error they cannot act on.
 * 2. **"Nothing was changed" is only said when Rust says the bundle is intact.**
 */
import type { UpdateStatus } from '@dibs/api';
import { describe, expect, it } from 'vitest';
import { bannerFor, checkFailureText, formatCheckedAt, installedLine, restartAction, statusLine } from './updateCopy';

const NOW = new Date(2026, 9, 13, 15, 0);
const TODAY_AT_NINE = new Date(2026, 9, 13, 9, 5).getTime();
const YESTERDAY = new Date(2026, 9, 12, 22, 40).getTime();
const LAST_WEEK = new Date(2026, 9, 6, 8, 0).getTime();

function status(overrides: Partial<UpdateStatus> = {}): UpdateStatus {
  return {
    currentVersion: '0.1.0',
    automatic: true,
    checking: false,
    lastCheck: null,
    available: null,
    install: { state: 'idle' },
    installed: null,
    installBlocker: null,
    dismissed: false,
    ...overrides,
  };
}

const OFFER = { version: '0.2.0', notes: null };

describe('the About line', () => {
  it('says what will happen before anything has been checked', () => {
    // "Shortly after it starts" is half the schedule, not a nicety: the first check runs 30 s
    // after every launch (`FIRST_CHECK_DELAY`), so a user who relaunches three times a day sees
    // three checks, and a line that said only "once a day" would be the setting misreporting
    // the one request Dibs makes on its own.
    expect(statusLine(status(), NOW)).toBe('Dibs checks for updates shortly after it starts and once a day.');
    expect(statusLine(status({ automatic: false }), NOW)).toBe('Automatic update checks are off.');
  });

  it('reports the 404 every check gets today as an answer, not as a dead network', () => {
    // The network worked; the server had nothing. Telling the user "couldn't reach" here
    // would send them to check their Wi-Fi.
    const line = statusLine(
      status({
        lastCheck: {
          atMs: TODAY_AT_NINE,
          result: { kind: 'failed', failure: 'noRelease', detail: 'Could not fetch a valid release JSON' },
        },
      }),
      NOW,
    );
    expect(line).toMatch(/^Last checked today at .+: the update server answered, but had no release to offer\.$/);
    expect(line).not.toMatch(/reach/);
  });

  it('distinguishes an unreachable server and says when automatic checks are off', () => {
    const line = statusLine(
      status({
        automatic: false,
        lastCheck: { atMs: YESTERDAY, result: { kind: 'failed', failure: 'unreachable', detail: 'dns' } },
      }),
      NOW,
    );
    expect(line).toMatch(/^Last checked yesterday at .+: couldn't reach the update server\. Automatic checks are off\.$/);
  });

  it('names the running version when it is current, and the offered one when it is not', () => {
    expect(
      statusLine(status({ lastCheck: { atMs: TODAY_AT_NINE, result: { kind: 'upToDate' } } }), NOW),
    ).toMatch(/^Dibs 0\.1\.0 is up to date — checked today at /);
    expect(
      statusLine(
        status({ available: OFFER, lastCheck: { atMs: TODAY_AT_NINE, result: { kind: 'found' } } }),
        NOW,
      ),
    ).toMatch(/^Dibs 0\.2\.0 is available — checked today at /);
  });

  it('says "checking" while a check is in flight, whatever came before', () => {
    expect(
      statusLine(status({ checking: true, lastCheck: { atMs: LAST_WEEK, result: { kind: 'upToDate' } } }), NOW),
    ).toBe('Checking for updates…');
  });
});

describe('when the last check ran', () => {
  it('is relative for today and yesterday, and dated before that', () => {
    expect(formatCheckedAt(TODAY_AT_NINE, NOW)).toMatch(/^today at /);
    expect(formatCheckedAt(YESTERDAY, NOW)).toMatch(/^yesterday at /);
    expect(formatCheckedAt(LAST_WEEK, NOW)).toMatch(/^on .+ at /);
  });
});

describe('the banner', () => {
  it('is never drawn for a failed check, of any kind', () => {
    // Rule 1 of the header, over every failure class Rust can report.
    for (const failure of ['unreachable', 'noRelease', 'badResponse', 'misconfigured'] as const) {
      expect(
        bannerFor(
          status({ lastCheck: { atMs: TODAY_AT_NINE, result: { kind: 'failed', failure, detail: 'x' } } }),
        ),
      ).toBeNull();
      // And every failure has words, so the About line is never `undefined`.
      expect(checkFailureText(failure).length).toBeGreaterThan(10);
    }
  });

  it('offers the update with the two choices the user controls', () => {
    // `disabled` is empty: nothing is running, so both choices can be pressed now.
    expect(bannerFor(status({ available: OFFER }))).toEqual({
      text: 'Dibs 0.2.0 is available.',
      actions: ['install', 'later'],
      disabled: [],
      tone: 'info',
    });
  });

  it('draws no Restart button for a copy that cannot replace itself, and says why', () => {
    // §1.1: a control that cannot work must not be drawn. This used to be "the `tauri dev`
    // case"; a debug binary is now a `developmentBuild` (tested below), so what is left here is
    // a bare release binary, where installing would rename its directory away — and the
    // sentence no longer calls it a development build, because it is not one.
    const banner = bannerFor(status({ available: OFFER, installBlocker: 'notABundle' }));
    expect(banner?.actions).toEqual(['later']);
    expect(banner?.text).toMatch(/outside an app bundle/);
  });

  it('goes away after Later, but not while an install the user started is running', () => {
    expect(bannerFor(status({ available: OFFER, dismissed: true }))).toBeNull();
    expect(
      bannerFor(status({ available: OFFER, dismissed: true, install: { state: 'downloading', percent: 40 } }))?.text,
    ).toBe('Downloading Dibs 0.2.0… 40%');
  });

  it('offers nothing to press while installing, so nothing can be pressed twice', () => {
    for (const install of [
      { state: 'downloading', percent: null },
      { state: 'installing' },
      { state: 'restarting' },
    ] as const) {
      expect(bannerFor(status({ available: OFFER, install }))?.actions).toEqual([]);
    }
  });

  it('says nothing was changed only when the bundle is still there', () => {
    // Rule 2 of the header.
    const intact = bannerFor(
      status({
        available: OFFER,
        install: { state: 'failed', failure: 'wrongSigner', detail: 'ad-hoc', intact: true },
      }),
    );
    expect(intact?.tone).toBe('error');
    expect(intact?.text).toMatch(/would have switched off paste-back/);
    expect(intact?.text).toMatch(/Nothing was changed — 0\.1\.0 is still installed\./);
    expect(intact?.actions).toEqual(['retry', 'later']);

    const gone = bannerFor(
      status({
        available: OFFER,
        install: { state: 'failed', failure: 'install', detail: 'rename', intact: false },
      }),
    );
    expect(gone?.text).not.toMatch(/Nothing was changed/);
    expect(gone?.text).toMatch(/Your clipboard history is untouched/);
  });

  it('says a download that was not the offered version was not used, and that nothing changed', () => {
    // `check_unpacked_version` refuses before the swap, so the old copy is intact and a retry is
    // honest: the next check may well offer a download that is the version it claims.
    const banner = bannerFor(
      status({
        available: OFFER,
        install: { state: 'failed', failure: 'wrongVersion', detail: '0.2.0 was offered, but the download holds Dibs 0.1.0', intact: true },
      }),
    );
    expect(banner?.text).toBe(
      "Dibs 0.2.0 couldn't be installed: the download isn't the version that was offered, or isn't newer than this one, so it was not used. Nothing was changed — 0.1.0 is still installed.",
    );
    expect(banner?.actions).toEqual(['retry', 'later']);
  });

  it('tells the user how to finish when the install landed but the relaunch did not', () => {
    const banner = bannerFor(
      status({
        available: OFFER,
        install: { state: 'failed', failure: 'relaunch', detail: 'spawn', intact: true },
      }),
    );
    expect(banner?.text).toBe(
      "Dibs 0.2.0 is installed, but Dibs couldn't restart itself. Quit Dibs and open it again to finish.",
    );
    // "Try again" would download it a second time for nothing; the fix is a relaunch.
    expect(banner?.actions).toEqual(['later']);
  });
});

describe('a development build', () => {
  it('says it does not check on its own, instead of promising a schedule it skips', () => {
    expect(statusLine(status({ installBlocker: 'developmentBuild' }), NOW)).toBe(
      "Development builds don't check for updates on their own.",
    );
  });

  it('reports what a manual check found and offers nothing to install', () => {
    const banner = bannerFor(status({ available: OFFER, installBlocker: 'developmentBuild' }));
    expect(banner?.actions).toEqual(['later']);
    expect(banner?.text).toMatch(/^Dibs 0\.2\.0 is available\. This is a development build/);
    expect(restartAction(status({ available: OFFER, installBlocker: 'developmentBuild' }))).toBe('hidden');
  });
});

describe('a copy on a read-only volume', () => {
  it('is told why and where to move it, with no Restart button', () => {
    const banner = bannerFor(status({ available: OFFER, installBlocker: 'readOnlyVolume' }));
    expect(banner?.actions).toEqual(['later']);
    expect(banner?.text).toMatch(/read-only disk/);
    expect(banner?.text).toMatch(/Applications/);
  });
});

describe('the previous version, running from the copy an update moved aside', () => {
  it('is told what it is and to reinstall, with no Restart that would install into that copy', () => {
    const banner = bannerFor(status({ available: OFFER, installBlocker: 'previousVersionCopy' }));
    expect(banner?.actions).toEqual(['later']);
    expect(banner?.text).toMatch(/previous version, running from a temporary copy because the update did not start/);
    // Named: reinstalling Dibs with no version would install the latest release, which is
    // the update that did not start.
    expect(banner?.text).toMatch(/Reinstall Dibs 0\.1\.0 .*DIBS_VERSION=0\.1\.0.* to put a working copy in Applications/);
    expect(banner?.text).toMatch(/or wait for a release that fixes the update\.$/);
  });
});

describe('a copy on another disk', () => {
  it('is told to move to Applications, with no Restart button that would always fail', () => {
    // The swap goes through the temporary folder on the startup disk (`updates::swap_in`), so a
    // copy on a writable external drive would fail cross-device after the whole download.
    const banner = bannerFor(status({ available: OFFER, installBlocker: 'otherVolume' }));
    expect(banner?.actions).toEqual(['later']);
    expect(banner?.text).toMatch(/Move Dibs to Applications to update\.$/);
  });

  it('tells a user who cannot write where Dibs is why there is no Restart button', () => {
    // Offered Restart, this copy downloaded the whole update and failed the first rename with
    // EACCES, every day. The blocker is decided at launch, so the button is never drawn.
    const banner = bannerFor(status({ available: OFFER, installBlocker: 'notWritable' }));
    expect(banner?.text).toMatch(/^Dibs 0\.2\.0 is available\. This account can't replace Dibs where it is/);
    // The setting by the name the README and install.sh document: a reader looking up another
    // name in the README finds nothing.
    expect(banner?.text).toMatch(/DIBS_INSTALL_DIR=~\/Applications\.$/);
    expect(banner?.actions).toEqual(['later']);
    expect(restartAction(status({ available: OFFER, installBlocker: 'notWritable' }))).toBe('hidden');
  });
});

describe('an install pressed while Dibs is already restarting', () => {
  it('says so, rather than reading as a failed download', () => {
    // `instance::is_handing_over`: another build is taking over, so nothing was fetched.
    const banner = bannerFor(
      status({
        available: OFFER,
        install: { state: 'failed', failure: 'alreadyRestarting', detail: 'x', intact: true },
      }),
    );
    expect(banner?.text).toMatch(/Dibs is already restarting into another build/);
    expect(banner?.text).toMatch(/Nothing was changed/);
  });
});

describe('Later on a failed install', () => {
  it('takes the failure banner down, whichever way the install failed', () => {
    // AGENTS.md §1.1: this banner's Later used to do nothing, because the failure was drawn
    // before `dismissed` was consulted.
    for (const install of [
      { state: 'failed', failure: 'download', detail: 'reset', intact: true },
      { state: 'failed', failure: 'relaunch', detail: 'spawn', intact: true },
    ] as const) {
      expect(bannerFor(status({ available: OFFER, install })), install.failure).not.toBeNull();
      expect(bannerFor(status({ available: OFFER, install, dismissed: true })), install.failure).toBeNull();
    }
  });
});

describe('while a check is running', () => {
  it('draws Restart disabled and says why, rather than a button that silently does nothing', () => {
    // Rust refuses an install while a check is in flight (`Updates::busy`); an enabled button
    // there was a control that did nothing.
    const banner = bannerFor(status({ available: OFFER, checking: true }));
    expect(banner?.actions).toEqual(['install', 'later']);
    expect(banner?.disabled).toEqual(['install']);
    expect(banner?.text).toMatch(/checking for anything newer/i);
    const failed = bannerFor(
      status({
        available: OFFER,
        checking: true,
        install: { state: 'failed', failure: 'download', detail: 'x', intact: true },
      }),
    );
    expect(failed?.disabled).toEqual(['retry']);
  });
});

describe("About's Restart to update", () => {
  it('is offered only when pressing it can work, and disabled while a check runs', () => {
    expect(restartAction(status())).toBe('hidden');
    expect(restartAction(status({ available: OFFER }))).toBe('enabled');
    expect(restartAction(status({ available: OFFER, checking: true }))).toBe('disabled');
    expect(restartAction(status({ available: OFFER, installBlocker: 'notABundle' }))).toBe('hidden');
    expect(restartAction(status({ available: OFFER, install: { state: 'downloading', percent: 3 } }))).toBe('hidden');
    expect(
      restartAction(status({ available: OFFER, install: { state: 'failed', failure: 'download', detail: 'x', intact: true } })),
    ).toBe('enabled');
  });

  it('is not offered after a relaunch failure, because the update is already on disk', () => {
    // Offering it would download the same version a second time; the fix is a relaunch.
    const relaunch = status({
      available: OFFER,
      install: { state: 'failed', failure: 'relaunch', detail: 'spawn', intact: true },
    });
    expect(restartAction(relaunch)).toBe('hidden');
    expect(installedLine(relaunch)).toBe('Dibs 0.2.0 is installed. Quit Dibs and open it again to finish.');
    expect(installedLine(status({ available: OFFER }))).toBeNull();
  });

  it('names the version on disk after a relaunch failure, even once a newer one is on offer', () => {
    // 0.2.0 was installed and the restart failed; a later check found 0.2.1. Both lines named
    // the offer, so About said "0.2.1 is installed" over a disk holding 0.2.0.
    const later = status({
      available: { version: '0.2.1', notes: null },
      installed: '0.2.0',
      install: { state: 'failed', failure: 'relaunch', detail: 'spawn', intact: true },
    });
    expect(installedLine(later)).toBe('Dibs 0.2.0 is installed. Quit Dibs and open it again to finish.');
    expect(bannerFor(later)?.text).toBe(
      "Dibs 0.2.0 is installed, but Dibs couldn't restart itself. Quit Dibs and open it again to finish.",
    );
    expect(restartAction(later)).toBe('hidden');
  });
});
