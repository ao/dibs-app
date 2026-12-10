/**
 * About Dibs, and the three things it has to be able to say about a build.
 *
 * The user rebuilt twice and said *"i dont see the new version running"*. The panel was
 * working the whole time; the number it showed was `0.1.0`, the Tauri package version,
 * which has been byte-identical in every build ever made. So this file is not about a
 * missing feature — it is about a line that was true and useless.
 *
 * ## What it asserts, and why each one is here
 *
 * 1. **The version line still renders unchanged.** It is the release's name and
 *    `ClipboardSurface.test.tsx` asserts the exact string `Version 0.1.0`. The build
 *    identity was added *under* it rather than in place of it.
 * 2. **The identity line is rendered verbatim.** It is composed in
 *    `ipc::commands::build_label` and nothing on this side formats a version. A test
 *    that rebuilt the expected string from parts would pass against a renderer that had
 *    invented a second format, which is the defect class this project finds most often.
 * 3. **Three failure states stay three.** The panel's own comment on its `catch` is the
 *    requirement: *"the version is the thing a user is asked for in a bug report, so
 *    'could not read it' has to be distinguishable from 'this app has no version'."*
 *    A build with no identity, a read that failed, and a build with an identity but no
 *    clock are three different bug reports.
 *
 * ## The one that nothing else would catch
 *
 * `renders the line with its separators intact` exists because **JSX strips a newline
 * between an expression and the text after it** while collapsing one between two text
 * segments into a space. `{info.buildLabel}` on one source line and `· built` on the
 * next renders `uncommitted· built`. This app has already shipped `press ⌘Vyourself`
 * from that exact mechanism, the user found it, and nothing lints it — so the assertion
 * is on the whole string including every space, not on the parts.
 */
import { fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { beforeEach, describe, expect, it } from 'vitest';

vi.mock('../../ipc/client', () => import('./testing'));
// `SOURCE_URL` is the public repository the owner named (spec §6.9; 2026-11-06). The real value is
// asserted below; the getter lets a test take it away without a second test file, since About
// still draws no link without one.
const legal = vi.hoisted(() => ({ sourceUrl: null as string | null }));
vi.mock('./legal', async (importOriginal) => {
  const actual = await importOriginal<typeof import('./legal')>();
  return {
    ...actual,
    get SOURCE_URL() {
      return legal.sourceUrl;
    },
  };
});

import { AboutPanel, buildIdentity } from './AboutPanel';
import { callsTo, fake, makeClip, resetFake } from './testing';

beforeEach(() => {
  resetFake();
  legal.sourceUrl = null;
});

async function openAbout(): Promise<HTMLElement> {
  render(<AboutPanel onDismiss={() => {}} />);
  const dialog = await screen.findByRole('dialog');
  // The panel renders its heading before `app_info` resolves, so every assertion below
  // would otherwise be able to run against the pre-fetch tree and pass by not finding
  // the thing it is about.
  await waitFor(() => expect(dialog.querySelector('.dibs-hub-about-build')).not.toBeNull());
  return dialog;
}

describe('the build identity in the About panel', () => {
  it('keeps the release version, which is what a release is called', async () => {
    const dialog = await openAbout();

    // Unchanged on purpose, and asserted here as well as in `ClipboardSurface.test.tsx`
    // because the temptation when adding the build line is to replace this one with it.
    // `0.1.0` is useless for telling two builds apart and is still the right answer to
    // "which version of Dibs is this".
    expect(await within(dialog).findByText('Version 0.1.0')).toBeInTheDocument();
  });

  it('renders the line with its separators intact', async () => {
    const dialog = await openAbout();

    // The whole string, spaces included. See the header: a newline in the JSX between
    // the label and the word `built` would render `uncommitted· built`, this assertion
    // is the only thing that sees it, and the app has shipped that defect before.
    expect(
      await within(dialog).findByText('build 00007 · abc1234 · uncommitted · built 2026-09-16 10:00'),
    ).toBeInTheDocument();
  });

  it('shows what the backend composed and does not reformat it', async () => {
    // A label in a shape this file did not choose — no padding, no dirty marker, a
    // different separator — survives untouched. If the renderer were parsing or
    // re-assembling the identity, this is where it would show.
    fake.appInfo = { ...fake.appInfo, buildLabel: 'build 1 (deadbee) RELEASE', builtAt: '' };
    const dialog = await openAbout();

    expect(await within(dialog).findByText('build 1 (deadbee) RELEASE')).toBeInTheDocument();
  });

  it('counts the store, not the page, alongside it', async () => {
    // Guards the thing the panel's header says the identity line sits above: the count
    // is `app_info`'s. Here only so that adding two fields to `AppInfo` cannot have
    // quietly changed which number arrives.
    fake.clips = [makeClip(), makeClip(), makeClip()];
    const dialog = await openAbout();

    expect(await within(dialog).findByText('3 clips kept.')).toBeInTheDocument();
  });

  it('says a build has no identity in words, not by drawing nothing', async () => {
    // `src/ipc/mock.ts` is this state today — the `dev:web` backend answers `app_info`
    // without the two new fields — so it is the harness's normal case, not a hypothetical.
    fake.appInfo = { ...fake.appInfo, buildLabel: '', builtAt: '' };
    const dialog = await openAbout();

    expect(await within(dialog).findByText('This build carries no build identity.')).toBeInTheDocument();
    // And explicitly not the other state's wording. This is the assertion the panel's
    // own comment asks for.
    expect(dialog).not.toHaveTextContent('Could not read the version');
  });

  it('says a failed read differently, and shows the backend its message', async () => {
    fake.failures.set('app_info', 'the store is locked');
    render(<AboutPanel onDismiss={() => {}} />);
    const dialog = await screen.findByRole('dialog');

    expect(await within(dialog).findByText('Could not read the version.')).toBeInTheDocument();
    expect(within(dialog).getByText('the store is locked')).toBeInTheDocument();

    // The other half of the distinction, in the other direction: a failed read must not
    // claim the build has no identity, because that would be a confident statement about
    // a build nothing could read.
    expect(dialog).not.toHaveTextContent('This build carries no build identity.');
    // And no version line at all, rather than a blank one.
    expect(dialog.querySelector('.dibs-hub-about-build')).toBeNull();
  });
});

/**
 * Where the log is, and the one control that gets a user to it.
 *
 * The log exists so a bug report can carry it, and a file under `~/Library/Logs` that the
 * reporter cannot find might as well not exist. So the panel names the path and offers a
 * Finder reveal — and **draws neither in a session with no log file**, because a Reveal that
 * reveals nothing is AGENTS.md §1.1's first rule, broken in the panel whose job is support.
 */
describe('the log file in the About panel', () => {
  it('names the log and reveals it in Finder when asked', async () => {
    const dialog = await openAbout();

    expect(within(dialog).getByText(fake.appInfo.logPath)).toBeInTheDocument();
    fireEvent.click(within(dialog).getByRole('button', { name: 'Reveal log in Finder' }));

    // No path on the wire: the webview asks for *the* log and Rust reveals the file it is
    // writing, so nothing here can point Finder anywhere else.
    await waitFor(() => expect(callsTo('reveal_log')).toHaveLength(1));
    expect(callsTo('reveal_log')[0]?.args).toEqual({});
  });

  it('draws no reveal control in a session with no log file', async () => {
    fake.appInfo = { ...fake.appInfo, logPath: '' };
    const dialog = await openAbout();

    expect(within(dialog).queryByRole('button', { name: 'Reveal log in Finder' })).toBeNull();
    expect(dialog).not.toHaveTextContent('The log is at');
  });

  it('says why when the log cannot be revealed', async () => {
    fake.failures.set('reveal_log', '/Users/test/Library/Logs/Dibs/dibs.log is not there any more');
    const dialog = await openAbout();

    fireEvent.click(within(dialog).getByRole('button', { name: 'Reveal log in Finder' }));

    expect(await within(dialog).findByText('Could not reveal the log.')).toBeInTheDocument();
    expect(
      within(dialog).getByText('/Users/test/Library/Logs/Dibs/dibs.log is not there any more'),
    ).toBeInTheDocument();
  });
});

/**
 * `buildIdentity` on its own, for the combinations the rendered panel cannot reach
 * without four more mounts.
 *
 * Exported and shared with `FooterActions`, so the long form has one author. These are
 * the rows of the table in its doc comment, as assertions.
 */
describe('the credits', () => {
  it('credit GeoNames with its licence, say the data is modified, and link the licence', async () => {
    // CC BY 4.0 asks for the licence to be named and linked and for changes to be indicated;
    // the bundled table is trimmed and its coordinates rounded (the re-check, 2026-10-27).
    render(<AboutPanel onDismiss={() => {}} />);
    const credit = await screen.findByText(/GeoNames/);
    expect(credit.textContent).toContain('CC BY 4.0');
    expect(credit.textContent).toContain('modified');
    expect(credit.textContent).toContain('without warranty');

    fireEvent.click(within(credit).getByRole('button', { name: 'CC BY 4.0' }));

    await waitFor(() =>
      expect(callsTo('open_url')[0]?.args).toEqual({ url: 'https://creativecommons.org/licenses/by/4.0/' }),
    );
  });
});

describe('the legal notices', () => {
  // GPLv3 §5(d): every interactive interface shows "Appropriate Legal Notices", which §0 defines
  // as a copyright notice, that there is no warranty, that licensees may convey the work under the
  // licence, and how to view it. About is Dibs's. The first notice said "open source, under the
  // GNU GPL" — a licence's name, not what it lets the user do — and so lacked the third (review m-2).
  it('About shows the copyright, that you may share and change Dibs under the GPL, and that there is no warranty', async () => {
    render(<AboutPanel onDismiss={() => {}} />);
    const note = await screen.findByText(/Copyright ©/);
    // The whole sentence, spaces included: JSX drops a newline between an expression and text.
    expect(note.textContent).toBe(
      'Copyright © 2026 Ataiva. Dibs is open source: you may share and change it under the GNU General Public License, version 3 or later. It comes with no warranty.',
    );
  });

  it("the licence link opens the GPL's text", async () => {
    render(<AboutPanel onDismiss={() => {}} />);
    const note = await screen.findByText(/Copyright ©/);
    fireEvent.click(within(note).getByRole('button', { name: 'GNU General Public License, version 3 or later' }));
    await waitFor(() => expect(callsTo('open_url')[0]?.args).toEqual({ url: 'https://www.gnu.org/licenses/gpl-3.0.html' }));
  });

  it('Source code opens the public repository, ao/dibs-app', async () => {
    // The real constant, not the mock: the owner named the repository (2026-11-06), and About's
    // link is the one place in the app that says where the source is.
    const real = (await vi.importActual<typeof import('./legal')>('./legal')).SOURCE_URL;
    expect(real).toBe('https://github.com/ao/dibs-app');
    legal.sourceUrl = real;
    render(<AboutPanel onDismiss={() => {}} />);
    const note = await screen.findByText(/Copyright ©/);
    fireEvent.click(within(note).getByRole('button', { name: 'Source code' }));
    await waitFor(() => expect(callsTo('open_url')[0]?.args).toEqual({ url: 'https://github.com/ao/dibs-app' }));
  });

  it('no source link is drawn without a repository to link', async () => {
    // A link to a repository that does not exist would be a control that does nothing (AGENTS.md §1.1).
    render(<AboutPanel onDismiss={() => {}} />);
    const note = await screen.findByText(/Copyright ©/);
    expect(within(note).queryByRole('button', { name: 'Source code' })).toBeNull();
  });

  it('the source link is drawn and opens the repository once it has one', async () => {
    legal.sourceUrl = 'https://example.com/source';
    render(<AboutPanel onDismiss={() => {}} />);
    const note = await screen.findByText(/Copyright ©/);
    expect(note.textContent).toMatch(/It comes with no warranty\. Source code$/);
    fireEvent.click(within(note).getByRole('button', { name: 'Source code' }));
    await waitFor(() => expect(callsTo('open_url')[0]?.args).toEqual({ url: 'https://example.com/source' }));
  });
});

describe('buildIdentity', () => {
  it('joins the label and the time with a separator and the word built', () => {
    expect(buildIdentity({ buildLabel: 'build 00042 · 9f3c1ab', builtAt: '2026-10-06 14:23' })).toBe(
      'build 00042 · 9f3c1ab · built 2026-10-06 14:23',
    );
  });

  it('drops the time rather than printing an empty one', () => {
    // `build.rs` returns an empty `DIBS_BUILT_AT` when `date` could not be read, and
    // `… · built ` with nothing after it is the kind of line that gets read aloud as a
    // bug in the app.
    expect(buildIdentity({ buildLabel: 'build 00042 · 9f3c1ab', builtAt: '' })).toBe(
      'build 00042 · 9f3c1ab',
    );
    expect(buildIdentity({ buildLabel: 'build 00042 · 9f3c1ab', builtAt: '   ' })).toBe(
      'build 00042 · 9f3c1ab',
    );
  });

  it('says there is no identity rather than returning an empty string', () => {
    // An empty return would render an empty paragraph, which on screen is
    // indistinguishable from the panel not having asked — the one outcome the panel's
    // comment rules out.
    expect(buildIdentity({ buildLabel: '', builtAt: '2026-10-06 14:23' })).toBe(
      'This build carries no build identity.',
    );
    // And the time is deliberately not reported in that case: a build time with no
    // build is a fact about this process, not about an identifiable build.
    expect(buildIdentity({ buildLabel: '  ', builtAt: '2026-10-06 14:23' })).not.toContain('14:23');
  });
});
