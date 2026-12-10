/**
 * About Dibs.
 *
 * ## Literal, like the rest
 *
 * Everywhere in this app the vocabulary is deliberately literal — "pin", "history",
 * "search", "Preferences", "Clear", "Quit" — because a Maccy migrant has to recognise
 * every control on sight, and someone searching for "pin" must not have to learn a
 * metaphor first. Until 0.5.0 About was the one exception: "N clips collected", and a
 * line about the bird the app was then named after. Both lines went with that name (the R-2
 * lead's ruling), and the icon is now the D tile the owner chose (`src-tauri/src/tray_icon.rs`).
 * `clipCount` is still a sentence rather than a number in a grey box, and says "kept",
 * the word the README's opening line uses. Dibs's name is explained there instead: call dibs on
 * everything you copy.
 *
 * The build identity stays plain and selectable underneath, because the actual job
 * of this panel is that a user can read the version back in a bug report.
 *
 * ## Why there are now three lines there and not one
 *
 * `Version 0.1.0` is the release. It is also **identical in every build ever made**,
 * which is why the user could rebuild twice and say *"i dont see the new version
 * running"* — the panel was working and the number was useless. So `buildLabel` sits
 * under it, carrying the three facts that do move (a build number, the commit, and
 * whether that commit was the whole truth), and `builtAt` under that, because the time
 * is the one a human compares without having to decode anything.
 *
 * All four come from `app_info` in one round trip and are rendered **verbatim**.
 * Nothing here formats a version: the label is assembled in
 * `ipc::commands::build_label` and this file is a display surface for it. Two places
 * that can each spell a version is the defect, not the fix.
 *
 * And the three failure states stay three, per the note on the `catch` below: a build
 * with *no* identity says so in words, a read that *failed* says so differently and
 * carries the backend's message, and neither is silence.
 *
 * ## Why the log file is named here
 *
 * A bug report needs `~/Library/Logs/Dibs/dibs.log`, and a file nobody can find might as
 * well not exist. So the panel shows the path and offers *Reveal log in Finder* — only when
 * `logPath` is non-empty, because a session with no file log has nothing to reveal and a
 * control that cannot work must not be drawn (AGENTS.md §1.1). The webview never sends a path:
 * `reveal_log` reveals the file Rust is writing.
 *
 * ## Why the count comes from the backend
 *
 * `app_info` counts rows in the store. The panel's own `clips` array is a *page*
 * of the history — capped by `clipboard.historySize` and, in exact mode, already
 * filtered by whatever is in the search field — so a number taken from it would
 * quietly become "clips matching your current search", which is not what "clips
 * kept" says.
 */
import { useEffect, useState } from 'react';
import { appInfo, openUrl, revealLog, type AppInfo } from './appIpc';
import { COPYRIGHT, LICENCE_NAME, LICENCE_URL, SOURCE_URL } from './legal';
import { errorMessage } from './clipboardIpc';
import { pluralize } from './format';
import { PanelSheet } from './PanelSheet';
import { ACTION_LABEL, installedLine, restartAction, statusLine } from './updateCopy';
import { useUpdateStatus } from './useUpdateStatus';

export interface AboutPanelProps {
  readonly onDismiss: () => void;
}

/** The licence GeoNames' data is under, linked from the credit as the licence asks. */
const CC_BY_4 = 'https://creativecommons.org/licenses/by/4.0/';

export function AboutPanel({ onDismiss }: AboutPanelProps) {
  const sourceUrl = SOURCE_URL;
  const [info, setInfo] = useState<AppInfo | null>(null);
  const [error, setError] = useState<string | null>(null);
  const updates = useUpdateStatus();
  const [revealError, setRevealError] = useState<string | null>(null);

  useEffect(() => {
    let live = true;
    appInfo()
      .then((loaded) => {
        if (live) setInfo(loaded);
      })
      .catch((err: unknown) => {
        // Spec §10, and it matters here specifically: the version is the thing a
        // user is asked for in a bug report, so "could not read it" has to be
        // distinguishable from "this app has no version".
        if (live) setError(errorMessage(err));
      });
    return () => {
      live = false;
    };
  }, []);

  return (
    <PanelSheet title={info?.name ?? 'Dibs'} label="About Dibs" onDismiss={onDismiss}>
      {info !== null && (
        // Selectable, and verbatim from the bundle rather than from a constant in
        // this file: the number a user reads back has to be the number that was
        // built.
        <p className="dibs-hub-about-build">Version {info.version}</p>
      )}

      {info !== null && (
        /*
         * One text node, deliberately.
         *
         * Two `<p>`s would be two selections to copy into a bug report and a
         * paragraph's margin between them; a `<br/>` inside one would make the
         * element's text content run the two together with no separator at all.
         * And the whole string is built by `buildIdentity` rather than by JSX
         * interpolation because JSX **strips** a newline between an expression and
         * the text after it — `{info.buildLabel}` on one line and `· built` on the
         * next renders as `uncommitted· built`, a visible defect the user has
         * already found once here and that nothing lints.
         */
        <p className="dibs-hub-about-build">{buildIdentity(info)}</p>
      )}

      {error !== null && (
        <>
          <p className="dibs-hub-error">Could not read the version.</p>
          <p className="dibs-hub-meta">{error}</p>
        </>
      )}

      {info !== null && <p className="dibs-hub-about-count">{kept(info.clipCount)}</p>}

      <p className="dibs-hub-about-note">
        No accounts, no telemetry, no server of ours. The history is a file on this Mac.
      </p>

      {/*
        * Updates: the one quiet line a failed check is allowed (`updateCopy.ts`'s header), and
        * the disclosure that makes "no server of ours" still true — the update check goes to
        * GitHub, carries nothing about the user, and has a switch. (Live answers, off as shipped,
        * are the only other requests Dibs makes on its own; the credits below name them, and
        * their switch's tooltip says what each is sent.)
        * Absent entirely when the backend has no updater, rather than saying "unknown".
        */}
      {updates.status !== null && (
        <>
          <p className="dibs-hub-about-updates" aria-live="polite">
            {statusLine(updates.status, new Date())}
          </p>
          {installedLine(updates.status) !== null && (
            <p className="dibs-hub-about-updates">{installedLine(updates.status)}</p>
          )}
          {updates.status.automatic && (
            <p className="dibs-hub-about-note">
              Each check asks GitHub whether a newer version exists. Nothing about you is sent.
              Settings → General turns automatic checks off.
            </p>
          )}
        </>
      )}

      {/*
       * Credits for data Dibs ships or asks for. CC BY 4.0 asks for the source, the licence
       * named and linked, changes indicated and the disclaimer kept — the whole of
       * `src-tauri/src/answers/data/NOTICE`, said here because the bundle carries no file a user
       * would find. The two live-answer services are named so the About box says where an
       * answer's numbers come from. Strings, not JSX text across lines: JSX strips a newline
       * between an expression and the text after it (`buildIdentity`'s note).
       */}
      <p className="dibs-hub-about-note">
        {'City names, time zones and coordinates for answers: GeoNames (geonames.org), under '}
        <button type="button" className="dibs-hub-about-link" onClick={() => openUrl(CC_BY_4).catch(() => {})}>
          CC BY 4.0
        </button>
        {', modified — trimmed to cities of 50,000 or more, capitals and regional seats, with ' +
          'coordinates rounded — and provided as is, without warranty. Live answers, when on: ' +
          'exchange rates from Frankfurter, forecasts from Open-Meteo.'}
      </p>

      {/*
       * GPLv3 §5(d)'s "Appropriate Legal Notices": every interactive interface shows a copyright
       * notice, that there is no warranty, that the user may convey the work under the licence (§0's
       * definition; a licence's name alone does not say it), and how to view the licence. About is
       * Dibs's. The source link is drawn only while `SOURCE_URL` names a repository: a link to a
       * repository that does not exist is a control that does nothing (AGENTS.md §1.1).
       * Strings, not JSX text across lines, as above.
       */}
      <p className="dibs-hub-about-note">
        {`${COPYRIGHT}. Dibs is open source: you may share and change it under the `}
        <button type="button" className="dibs-hub-about-link" onClick={() => openUrl(LICENCE_URL).catch(() => {})}>
          {LICENCE_NAME}
        </button>
        {'. It comes with no warranty.'}
        {sourceUrl !== null && (
          <>
            {' '}
            <button type="button" className="dibs-hub-about-link" onClick={() => openUrl(sourceUrl).catch(() => {})}>
              Source code
            </button>
          </>
        )}
      </p>

      {/*
       * Where the log is, for a bug report. Only when there is one: `logPath` is empty in a
       * session with no file log, and a Reveal that reveals nothing is §1.1's first rule.
       * The path is shown as well as revealed, selectable, because "attach this file" is
       * easier to follow with its name in front of you. `typeof` because `src/ipc/mock.ts`
       * does not send the field.
       */}
      {info !== null && typeof info.logPath === 'string' && info.logPath !== '' && (
        <p className="dibs-hub-about-note">
          The log is at <span className="dibs-hub-about-build">{info.logPath}</span>
        </p>
      )}

      {revealError !== null && (
        <>
          <p className="dibs-hub-error">Could not reveal the log.</p>
          <p className="dibs-hub-meta">{revealError}</p>
        </>
      )}

      <div className="dibs-hub-sheet-buttons">
        {updates.status !== null && (
          <button
            type="button"
            className="dibs-hub-sheet-btn"
            onClick={updates.check}
            // Not while a check or an install is already running: a second request would be
            // ignored by Rust (`Updates::busy`), and a button that is ignored is §1.1's defect.
            disabled={
              updates.status.checking ||
              (updates.status.install.state !== 'idle' && updates.status.install.state !== 'failed')
            }
          >
            Check for updates
          </button>
        )}
        {updates.status !== null && restartAction(updates.status) !== 'hidden' && (
          // Disabled while a check runs (Rust refuses an install then); hidden whenever pressing
          // it could not work — including after a relaunch failure, when the update is already
          // installed and the line above says how to finish (`restartAction`).
          <button
            type="button"
            className="dibs-hub-sheet-btn"
            onClick={updates.install}
            disabled={restartAction(updates.status) === 'disabled'}
          >
            {ACTION_LABEL.install}
          </button>
        )}
        {info !== null && typeof info.logPath === 'string' && info.logPath !== '' && (
          <button
            type="button"
            className="dibs-hub-sheet-btn"
            onClick={() => {
              setRevealError(null);
              revealLog().catch((err: unknown) => setRevealError(errorMessage(err)));
            }}
          >
            Reveal log in Finder
          </button>
        )}
        <button type="button" className="dibs-hub-sheet-btn" data-default onClick={onDismiss}>
          Close
        </button>
      </div>
    </PanelSheet>
  );
}

/**
 * The build identity line, assembled from what the backend gave and nothing else.
 *
 * Exported so the footer's own test and this one assert against the same function
 * rather than against two transcriptions of the same format — and so there is one
 * place to look when a support call reads a line back.
 *
 * It **reformats neither value.** `buildLabel` is composed in
 * `ipc::commands::build_label` and `builtAt` is `date`'s output; all this does is join
 * them with a literal and decide what to say when one is missing.
 *
 * | state | line |
 * |---|---|
 * | both present | `build 00042 · 9f3c1ab · uncommitted · built 2026-10-06 14:23` |
 * | no clock | `build 00042 · 9f3c1ab` |
 * | no label | `This build carries no build identity.` |
 *
 * The last row is the one the panel's own `catch` note is about: *"could not read it"*
 * has to stay distinguishable from *"this app has no version"*, so a build that
 * genuinely has no identity says so in a sentence, while a failed read is the
 * `dibs-hub-error` paragraph below and carries the backend's message. A build with no
 * identity is not hypothetical — `src/ipc/mock.ts` is the `dev:web` backend and does
 * not answer with these fields yet.
 */
export function buildIdentity(info: Pick<AppInfo, 'buildLabel' | 'builtAt'>): string {
  const label = typeof info.buildLabel === 'string' ? info.buildLabel.trim() : '';
  const at = typeof info.builtAt === 'string' ? info.builtAt.trim() : '';
  if (label === '') return 'This build carries no build identity.';
  return at === '' ? label : `${label} · built ${at}`;
}

/**
 * The count, as a sentence.
 *
 * The empty case borrows the empty list's own wording ("Copy something and it
 * appears here") rather than inventing a second way of saying it — two different
 * sentences for one state is how an app starts sounding like several apps.
 */
function kept(count: number): string {
  if (count <= 0) return 'Nothing kept yet. Copy something and it appears here.';
  return `${pluralize(count, 'clip')} kept.`;
}
