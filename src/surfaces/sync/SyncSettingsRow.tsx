/**
 * Settings › Sync: what the schema rows above it cannot say — where the folder is, which Macs are
 * in it, the recovery code, joining another Mac's sync, and the two verbs that end a synced copy.
 *
 * The schema's own rows are `sync.enabled`, `sync.maxBlobBytes`, `sync.excludeApps`,
 * `sync.settings` and `sync.backup`; this row sits under them, as `VaultSettingsRow` does under
 * Obsidian's. `sync.folder` has no row of its own: this one draws it and moves it, through Choose
 * folder… and Use iCloud Drive, which ask first (`settingBlock`'s `syncFolder`). Rust changes `sync.enabled` itself on a join, an erase or a retirement it reads, and
 * says so with `settings:changed` (upgrade-sync-ux #18), so the switch above follows.
 *
 * What needs care, and gets it:
 *
 * - **Ready is said as ready** (the owner's ruling 1): until another Mac joins, nothing from the
 *   history leaves this Mac, and the headline says so, with how to add one.
 * - **The recovery code** is the Nest's secret. It is fetched only when "Show recovery code" is
 *   pressed — which, on a Mac with no key yet, sets sync up — kept only in this component's state,
 *   and hidden again with one press. It cannot be selected, so ⌘C copies nothing; its Copy button
 *   writes it through Rust as Dibs's own, concealed write, which no clipboard history records
 *   (sync-security #9).
 * - **Erase synced data** and **A Mac was lost…** are destructive and ask first (AGENTS.md §1.2),
 *   saying what each does on EVERY Mac and what neither can reach. Both are offered whenever this
 *   Mac holds a key — with sync off too (upgrade-sync-ux #8), when the Keychain is read on asking.
 * - **A Nest this Mac cannot join** — its code lost — has a way out: "Start a new synced copy here".
 */
import { useCallback, useEffect, useState } from 'react';
import { onDibsEvent } from '../../ipc/events';
import { DestructiveConfirmButton } from '../../ui/DestructiveConfirmation';
import { isImeKeystroke } from '../../ui/ime';
import {
  syncCheckKey,
  syncChooseFolder,
  syncCopyRecoveryCode,
  syncDismissLeft,
  syncEraseSyncedData,
  syncForgetMac,
  syncJoin,
  syncLostMac,
  syncNow,
  syncPause,
  syncRecoveryCode,
  syncRemoveCopy,
  syncRetryErase,
  syncMoveFolder,
  syncSetFolder,
  syncStartHere,
  syncFollowKey,
  syncStatus,
  syncUploadSize,
} from './syncIpc';
import {
  ADD_A_MAC,
  COPY_KEPT_HINT,
  JOIN_HINT,
  NEW_CODE_SENTENCE,
  READY_SENTENCE,
  SAFE_MODE_VERBS,
  eraseSyncedDataText,
  inSafeMode,
  joinSizeText,
  COPY_MOVE_ASKS,
  moveCopyText,
  moveFolderText,
  publishingOf,
  removeCopyText,
  staleMacsText,
  forgetMacButton,
  folderName,
  forgetMacText,
  humanTime,
  isInformation,
  isReady,
  needsNewerMacos,
  keptHereText,
  lostMacText,
  problemText,
  realProblems,
  settingsHint,
  settingsSentence,
  type ShownProblem,
  whereOtherMacsFindIt,
  joinThroughName,
  syncThroughName,
  saysFindIt,
} from './syncText';
import type { SyncStatusView } from './types';
import { SyncFolderPicker } from './SyncFolderPicker';
import { joinFlight, retryEraseFlight, useFlight } from './flights';
import './sync.css';

export interface SyncSettingsRowProps {
  readonly values: Readonly<Record<string, unknown>>;
  readonly onSet: (key: string, value: unknown) => void;
}

type Confirming = 'erase' | 'lost' | 'removeCopy' | null;

/** A chosen folder as the move sheet names it: its own name and the folder it is in. */
function placeOf(path: string): string {
  const parts = path.split('/').filter((p) => p !== '');
  return parts.length >= 2 ? `“${parts[parts.length - 2]} › ${parts[parts.length - 1]}”` : `“${folderName(path)}”`;
}

export function SyncSettingsRow({ values }: SyncSettingsRowProps) {
  const [status, setStatus] = useState<SyncStatusView | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [code, setCode] = useState<string | null>(null);
  const [newCode, setNewCode] = useState(false);
  const [codeError, setCodeError] = useState<string | null>(null);
  // "Show recovery code" on a Mac with no key sets sync up — the key, the first seed and round —
  // which takes seconds on a large history (about 20 s at 10,000 clips, measured on the builder):
  // said while it runs, and not asked twice.
  const [asking, setAsking] = useState(false);
  const [copied, setCopied] = useState(false);
  const [joinCode, setJoinCode] = useState('');
  const [confirming, setConfirming] = useState<Confirming>(null);
  // The Mac whose files have all gone that "Forget that Mac…" is asking about.
  const [forgetting, setForgetting] = useState<string | null>(null);
  // The provider picker (FX-P item 6): setting sync up to add a Mac, or the backup switch.
  const [picking, setPicking] = useState<'addMac' | 'backup' | null>(null);
  // A move to another folder while other Macs sync with this one, waiting to be confirmed (L15).
  const [movingTo, setMovingTo] = useState<{ path: string | null; label: string } | null>(null);
  // A move while this Mac's copy is in the folder, waiting for Remove or Keep (the re-check's #3).
  const [movingCopy, setMovingCopy] = useState<{ path: string | null; label: string } | null>(null);
  // "Remove the copy", once pressed: not asked twice (double activation), and "Keep the copy" said.
  const [removing, setRemoving] = useState(false);
  const [copyKept, setCopyKept] = useState(false);
  // About how much of this Mac's history a join sends (L9): said before it starts.
  const [size, setSize] = useState<number | null>(null);

  useEffect(() => {
    let live = true;
    syncStatus()
      .then((s) => live && setStatus(s))
      .catch((e: unknown) => live && setError(String(e)));
    let off: (() => void) | null = null;
    void onDibsEvent('sync:status', (payload) => live && setStatus(payload)).then((unlisten) => {
      if (live) off = unlisten;
      else unlisten();
    });
    return () => {
      live = false;
      off?.();
    };
  }, []);

  // The backup switch turned on here, before a Mac joined: where its copy is kept is asked. Turned
  // off on a Mac alone that kept a copy, removing it is asked — yes by default (ruling 6).
  const backup = values['sync.backup'] === true;
  const [backupWas, setBackupWas] = useState(backup);
  if (backup !== backupWas) {
    setBackupWas(backup);
    const alone = !(status?.devices.some((d) => !d.thisMac) ?? false);
    if (backup && alone) setPicking('backup');
    const sent =
      status !== null && (publishingOf(status).copyInFolder === true || (publishingOf(status).allowed && publishingOf(status).reason === 'backup'));
    if (!backup && alone && sent && status?.hasKey === true) {
      setCopyKept(false);
      setConfirming('removeCopy');
    }
  }

  // Turning sync on or off, or moving the folder, changes the status; ask again.
  const enabled = values['sync.enabled'];
  const folder = values['sync.folder'];
  useEffect(() => {
    syncStatus().then(setStatus).catch(() => {});
    setCode(null);
  }, [enabled, folder]);

  // With sync off no start read the Keychain: ask once, here, so the verbs that need a key show.
  const unknownKey = status !== null && status.hasKey === null;
  useEffect(() => {
    if (unknownKey) syncCheckKey().then(setStatus).catch(() => {});
  }, [unknownKey]);

  // The size a join sends, read when the row opens and when sync is turned on: a hint, so a
  // refusal only leaves it unsaid.
  useEffect(() => {
    let live = true;
    syncUploadSize()
      .then((n) => live && setSize(n))
      .catch(() => {});
    return () => {
      live = false;
    };
  }, [enabled]);

  const run = (p: Promise<SyncStatusView>) => {
    p.then((s) => {
      setStatus(s);
      setError(null);
    }).catch((e: unknown) => setError(String(e)));
  };

  const showCode = (fresh = false) => {
    setAsking(true);
    syncRecoveryCode()
      .finally(() => setAsking(false))
      .then((c) => {
        setCode(c);
        setNewCode(fresh);
        setCodeError(null);
        setCopied(false);
        // A first code set sync up: what the status says has changed.
        syncStatus().then(setStatus).catch(() => {});
      })
      .catch((e: unknown) => setCodeError(String(e)));
  };

  // Rust stores the folder and says so (`settings:changed`): one start, not two. Where other Macs
  // sync with this one, the move is confirmed first, naming their folder (L15).
  const syncsWithOthers = status?.devices.some((d) => !d.thisMac) ?? false;
  // This Mac's copy is in the folder: kept by the backup, alone (ruling 6).
  const copyHere =
    status !== null && (publishingOf(status).copyInFolder === true || (publishingOf(status).allowed && publishingOf(status).reason === 'backup'));
  // A move: asked first where other Macs sync here, or where this Mac's copy is (Rust asks too, and
  // its refusal opens the question when the status had not said so yet).
  const moveTo = (path: string | null, label: string) => {
    if (syncsWithOthers) return setMovingTo({ path, label });
    if (copyHere) return setMovingCopy({ path, label });
    syncSetFolder(path)
      .then((s) => {
        setStatus(s);
        setError(null);
      })
      .catch((e: unknown) => {
        if (String(e).includes(COPY_MOVE_ASKS)) setMovingCopy({ path, label });
        else setError(String(e));
      });
  };
  const choose = useCallback(() => {
    syncChooseFolder()
      .then((chosen) => {
        if (chosen !== null) moveTo(chosen, placeOf(chosen));
      })
      .catch((e: unknown) => setError(String(e)));
  }, [syncsWithOthers, copyHere]);
  const useICloud = () => moveTo(null, 'iCloud Drive');
  const removeCopy = () => {
    if (removing) return;
    setRemoving(true);
    return syncRemoveCopy()
      .finally(() => setRemoving(false))
      .then((s) => {
        setStatus(s);
        setError(null);
        setConfirming(null);
      })
      .catch((e: unknown) => setError(String(e)));
  };

  // One join at a time (bug class 5): a second ↵, a held ↵, a double click — or a press after ⎋
  // closed this pane and it was opened again while Rust still joins — asks for nothing more. The
  // flight lives outside the pane (`flights.ts`, the re-check's #22), and so does its refusal.
  // `through`: join in the cloud folder a first try named (FX-P2 #2, `joinThroughName`).
  const joining = useFlight(joinFlight);
  const join = (through = false, folder?: string) => {
    if (joinCode.trim() === '') return;
    void joinFlight.run(() => syncJoin(joinCode, through, folder)).then((s) => {
      if (s === null) return;
      setStatus(s);
      setJoinCode('');
    });
  };
  // "Find it…" (FX-P2's P1, P2): macOS's folder window, then the join — or, for this Mac's own key,
  // the move — in the folder chosen there.
  const findIt = (then: (path: string) => void) => {
    syncChooseFolder()
      .then((path) => {
        if (path !== null) then(path);
      })
      .catch((e: unknown) => setError(String(e)));
  };
  // Try again, here as on the banner: the remedy says to choose it (the re-check's #22).
  const retrying = useFlight(retryEraseFlight);

  if (status === null) {
    return error === null ? null : (
      <div className="dibs-set-row" data-kind="syncStatus">
        <p className="dibs-set-error" role="status">
          Sync's status could not be read: {error}
        </p>
      </div>
    );
  }

  const kept = keptHereText(status.keptHere);
  const hint = settingsHint(status);
  const running = status.enabled && status.state !== 'off';
  const hasKey = status.hasKey === true;
  // A folder holding another copy, or a joined Mac's folder that never came (#11): this Mac may
  // start its own synced copy here.
  const neverCame = status.enabled && status.noticeKind === 'folderNeverArrived';
  const blocked = (status.enabled && status.noticeKind === 'anotherMac') || neverCame;
  const lostCode = blocked || (codeError !== null && /Start a new synced copy here/.test(codeError));
  const problems = status.problems as ShownProblem[];
  const real = realProblems(status);
  const waits = problems.filter(isInformation);
  // providers.md R7: on macOS 13 nothing here may set sync up. In the safe mode nothing may act on a
  // folder Dibs cannot name (L8).
  const tooOld = needsNewerMacos(status) || inSafeMode(status);
  const safeMode = inSafeMode(status);
  const stale = staleMacsText(status);

  return (
    <div className="dibs-set-row" data-kind="syncStatus">
      <div className="dibs-set-labelcell">
        <span className="dibs-set-label">Sync</span>
      </div>
      <div className="dibs-set-controlcell">
        {running && (
          <button type="button" className="dibs-set-cancel" onClick={() => run(syncNow())}>
            Sync now
          </button>
        )}
        {running && (
          <button type="button" className="dibs-set-cancel" onClick={() => run(syncPause(status.state !== 'paused'))}>
            {status.state === 'paused' ? 'Resume' : 'Pause'}
          </button>
        )}
        {!tooOld && (
          <button type="button" className="dibs-set-cancel" onClick={choose}>
            Choose folder…
          </button>
        )}
        {!tooOld && !status.folderIsICloud && status.folder !== null && (
          <button type="button" className="dibs-set-cancel" onClick={useICloud}>
            Use iCloud Drive
          </button>
        )}
        {status.enabled && status.noticeKind === 'keychain' && (
          <button type="button" className="dibs-set-cancel" onClick={() => run(syncNow())}>
            Try again
          </button>
        )}
      </div>
      <div className="dibs-set-detailcell">
        <p className="dibs-set-hint" role="status">
          {settingsSentence(status, values['sync.backup'] === true)}
          {/* The provider by name in the sentence, the folder by its name here, and the raw path
              one hover away (providers.md R3). */}
          {status.folder !== null && (
            <>
              {' '}
              · folder <span title={status.folder}>“{folderName(status.folder)}”</span>
            </>
          )}
        </p>
        {isReady(status) && (
          <p className="dibs-set-hint">
            {ADD_A_MAC} {whereOtherMacsFindIt(status.provider, status.folder)}
          </p>
        )}
        {safeMode && <p className="dibs-set-hint">{SAFE_MODE_VERBS}</p>}
        {hint !== null && <p className="dibs-set-hint">{hint}</p>}
        {movingTo !== null && (
          <div>
            <p className="dibs-set-warning" role="alert">
              {moveFolderText(status, movingTo.label)}
            </p>
            <p className="dibs-set-hint">
              <button type="button" className="dibs-set-cancel" data-default onClick={() => setMovingTo(null)}>
                Cancel
              </button>{' '}
              <DestructiveConfirmButton
                type="button"
                className="dibs-set-erase"
                onConfirm={() => {
                  const to = movingTo;
                  setMovingTo(null);
                  run(syncSetFolder(to.path, true));
                }}
              >
                Move this Mac
              </DestructiveConfirmButton>
            </p>
          </div>
        )}
        {movingCopy !== null && (
          <div>
            <p className="dibs-set-warning" role="alert">
              {moveCopyText(status, movingCopy.label)}
            </p>
            <p className="dibs-set-hint">
              <button type="button" className="dibs-set-cancel" onClick={() => setMovingCopy(null)}>
                Cancel
              </button>{' '}
              <button
                type="button"
                className="dibs-set-cancel"
                onClick={() => {
                  const to = movingCopy;
                  setMovingCopy(null);
                  run(syncMoveFolder(to.path, false));
                }}
              >
                Keep it and move
              </button>{' '}
              {/* Removing is the default, as when the backup is turned off (ruling 6). */}
              <DestructiveConfirmButton
                type="button"
                className="dibs-set-erase"
                data-default
                autoFocus
                onConfirm={() => {
                  const to = movingCopy;
                  setMovingCopy(null);
                  run(syncMoveFolder(to.path, true));
                }}
              >
                Remove it and move
              </DestructiveConfirmButton>
            </p>
          </div>
        )}
        {real.map((p) =>
          p.kind === 'vanished' && forgetting === p.device ? (
            <div key={JSON.stringify(p)}>
              <p className="dibs-set-warning" role="alert">
                {forgetMacText(p)}
              </p>
              <p className="dibs-set-hint">
                <button type="button" className="dibs-set-cancel" data-default onClick={() => setForgetting(null)}>
                  Cancel
                </button>{' '}
                <DestructiveConfirmButton
                  type="button"
                  className="dibs-set-erase"
                  onConfirm={() => {
                    setForgetting(null);
                    run(syncForgetMac(p.device));
                  }}
                >
                  {forgetMacButton(p)}
                </DestructiveConfirmButton>
              </p>
            </div>
          ) : (
            <p key={JSON.stringify(p)} className="dibs-set-warning" role="alert">
              {problemText(p, status.provider).sentence} {problemText(p, status.provider).remedy}
              {p.kind === 'vanished' && (
                <>
                  {' '}
                  <button type="button" className="dibs-set-erase" onClick={() => setForgetting(p.device)}>
                    Forget that Mac…
                  </button>
                </>
              )}
              {p.kind === 'leftFolder' && (
                <>
                  {' '}
                  <button type="button" className="dibs-set-cancel" onClick={() => run(syncDismissLeft(p.device))}>
                    OK
                  </button>
                </>
              )}
              {p.kind === 'eraseNotSent' && (
                <>
                  {' '}
                  <button
                    type="button"
                    className="dibs-set-cancel"
                    disabled={retrying.busy}
                    onClick={() =>
                      void retryEraseFlight.run(syncRetryErase).then((s) => {
                        if (s !== null) setStatus(s);
                      })
                    }
                  >
                    {retrying.busy ? 'Trying again…' : 'Try again'}
                  </button>
                  {retrying.error !== null && <span className="dibs-set-error"> {retrying.error}</span>}
                </>
              )}
            </p>
          ),
        )}
        {waits.map((p) => (
          <p key={JSON.stringify(p)} className="dibs-set-hint">
            {problemText(p, status.provider).sentence}
          </p>
        ))}
        {status.devices.length > 0 && (
          <ul className="dibs-sync-devices" aria-label="Macs in sync">
            {status.devices.map((d) => (
              <li key={d.deviceId}>
                {d.name}
                {d.thisMac ? ' (this Mac)' : ''} · Dibs {d.appVersion}
                {!d.thisMac && d.lastReadAt ? ` · last synced ${humanTime(d.lastReadAt)}` : ''}
              </li>
            ))}
          </ul>
        )}
        {stale !== null && <p className="dibs-set-hint">{stale}</p>}

        {!tooOld && (status.enabled || hasKey) && code === null && (
          <p className="dibs-set-hint">
            {status.keyStorage === 'iCloudKeychain' && hasKey
              ? 'Your other Macs signed in to the same Apple Account get the sync key through iCloud Keychain. '
              : hasKey
                ? 'To add another Mac, type this Mac’s recovery code there, under Join. '
                : // READY_SENTENCE once: not again here when the headline above already says it.
                  `Showing the code sets sync up on this Mac: Dibs saves a key in your login Keychain and makes a Dibs Sync folder, and macOS may ask you to allow either. ${settingsSentence(status, values['sync.backup'] === true).includes(READY_SENTENCE) ? '' : `${READY_SENTENCE} `}`}
            <button
              type="button"
              className="dibs-set-cancel"
              disabled={asking || picking !== null}
              onClick={() => (hasKey ? showCode(false) : setPicking('addMac'))}
            >
              {asking && !hasKey ? 'Setting up sync…' : 'Show recovery code'}
            </button>
          </p>
        )}
        {picking !== null && (
          <SyncFolderPicker
            purpose={picking}
            onCancel={() => setPicking(null)}
            onChosen={(path) => {
              const purpose = picking;
              syncSetFolder(path)
                .then((s) => {
                  setStatus(s);
                  setPicking(null);
                  // Adding a Mac: the code next, which sets sync up in the folder just chosen.
                  if (purpose === 'addMac') showCode(false);
                })
                .catch((e: unknown) => {
                  setPicking(null);
                  setError(String(e));
                });
            }}
          />
        )}
        {code !== null && (
          <p className="dibs-set-hint">
            {/* Never selectable, and ⌘C on it copies nothing: Copy is the one way out, and it is
                Dibs's own concealed write (`sync_copy_recovery_code`). */}
            <span
              className="dibs-sync-code"
              aria-label="Recovery code"
              onCopy={(e) => e.preventDefault()}
              onCut={(e) => e.preventDefault()}
              onContextMenu={(e) => e.preventDefault()}
            >
              {code}
            </span>{' '}
            <button
              type="button"
              className="dibs-set-cancel"
              onClick={() =>
                syncCopyRecoveryCode()
                  .then(() => setCopied(true))
                  .catch((e: unknown) => setCodeError(String(e)))
              }
            >
              Copy
            </button>{' '}
            <button
              type="button"
              className="dibs-set-cancel"
              onClick={() => {
                setCode(null);
                setNewCode(false);
              }}
            >
              Hide
            </button>
            <br />
            {newCode ? `${NEW_CODE_SENTENCE} ` : ''}
            Anyone with this code and access to the sync folder can read your synced history. Keep it like a password.{' '}
            {whereOtherMacsFindIt(status.provider, status.folder)}
            {copied && ' Copied — your clipboard history does not keep it.'}
          </p>
        )}
        {codeError !== null && (
          <p className="dibs-set-error" role="alert">
            {codeError}
          </p>
        )}
        {lostCode && (
          <p className="dibs-set-hint">
            <button
              type="button"
              className="dibs-set-cancel"
              onClick={() =>
                syncStartHere()
                  .then((s) => {
                    setStatus(s);
                    setCodeError(null);
                  })
                  .catch((e: unknown) => setError(String(e)))
              }
            >
              Start a new synced copy here
            </button>{' '}
            {neverCame
              ? 'Only if none of your other Macs syncs any more: this Mac makes the sync folder itself, and your other Macs join it with this Mac’s recovery code.'
              : 'Only if none of your Macs syncs through this folder any more, or its code is lost: this Mac starts its own synced copy beside the one already there, which it cannot read.'}
            {neverCame && (
              <>
                {' '}
                <button type="button" className="dibs-set-cancel" onClick={() => findIt((path) => run(syncFollowKey(path)))}>
                  Find it…
                </button>
              </>
            )}
          </p>
        )}
        {status.noticeKind === 'keyOpensElsewhere' && status.notice !== null && syncThroughName(status.notice) !== null && (
          <p className="dibs-set-hint">
            <button type="button" className="dibs-set-cancel" data-default onClick={() => run(syncFollowKey())}>
              Sync through {syncThroughName(status.notice)}
            </button>
          </p>
        )}

        {!tooOld && (
        <p className="dibs-set-hint">
          <label>
            Join another Mac’s sync:{' '}
            <input
              className="dibs-input"
              aria-label="Recovery code from your other Mac"
              placeholder="XXXX-XXXX-XXXX-XXXX-XXXX-XXXX-XXXX"
              value={joinCode}
              onChange={(e) => {
                setJoinCode(e.target.value);
                joinFlight.clearError();
              }}
              onKeyDown={(e) => {
                // ↵ joins, as the button does (the final hunt's item 16) — but not the ↵ that
                // accepts an input method's candidate, which is the input method's.
                if (e.key !== 'Enter' || isImeKeystroke(e.nativeEvent)) return;
                e.preventDefault();
                if (!e.repeat) join();
              }}
              spellCheck={false}
              autoComplete="off"
            />
          </label>{' '}
          <button type="button" className="dibs-set-cancel" disabled={joinCode.trim() === '' || joining.busy} onClick={() => join()}>
            {joining.busy ? 'Joining…' : 'Join'}
          </button>
          <br />
          {JOIN_HINT}
          {size !== null && !syncsWithOthers && (
            <>
              <br />
              {joinSizeText(size)}
            </>
          )}
        </p>
        )}
        {joining.error !== null && (
          <p className="dibs-set-error" role="alert">
            {joining.error}
            {joinThroughName(joining.error) !== null && (
              <>
                {' '}
                <button type="button" className="dibs-set-cancel" disabled={joining.busy} onClick={() => join(true)}>
                  Join through {joinThroughName(joining.error)}
                </button>
              </>
            )}
            {saysFindIt(joining.error) && (
              <>
                {' '}
                <button type="button" className="dibs-set-cancel" disabled={joining.busy} onClick={() => findIt((path) => join(false, path))}>
                  Find it…
                </button>
              </>
            )}
          </p>
        )}
        {kept !== null && <p className="dibs-set-hint">{kept}</p>}

        {hasKey && !safeMode && confirming === null && (
          <p className="dibs-set-hint">
            <button type="button" className="dibs-set-erase" onClick={() => setConfirming('erase')}>
              Erase synced data…
            </button>{' '}
            <button type="button" className="dibs-set-erase" onClick={() => setConfirming('lost')}>
              A Mac was lost…
            </button>
          </p>
        )}
        {confirming === 'removeCopy' && (
          <>
            <p className="dibs-set-warning" role="alert">
              {removeCopyText(status)}
            </p>
            <p className="dibs-set-hint">
              <button
                type="button"
                className="dibs-set-cancel"
                onClick={() => {
                  setConfirming(null);
                  setCopyKept(true);
                }}
              >
                Keep the copy
              </button>{' '}
              {/* Yes is the default (the orchestrator's ruling 6). */}
              <DestructiveConfirmButton
                type="button"
                className="dibs-set-erase"
                data-default
                autoFocus
                disabled={removing}
                onConfirm={removeCopy}
              >
                Remove the copy
              </DestructiveConfirmButton>
            </p>
          </>
        )}
        {copyKept && confirming === null && <p className="dibs-set-hint">{COPY_KEPT_HINT}</p>}
        {(confirming === 'erase' || confirming === 'lost') && (
          <>
            <p className="dibs-set-warning" role="alert">
              {confirming === 'erase' ? eraseSyncedDataText(status) : lostMacText(status)}
            </p>
            <p className="dibs-set-hint">
              <button type="button" className="dibs-set-cancel" data-default onClick={() => setConfirming(null)}>
                Cancel
              </button>{' '}
              {confirming === 'erase' ? (
                <DestructiveConfirmButton
                  type="button"
                  className="dibs-set-erase"
                  onConfirm={() => {
                    setConfirming(null);
                    setCode(null);
                    run(syncEraseSyncedData());
                  }}
                >
                  Erase synced data
                </DestructiveConfirmButton>
              ) : (
                <DestructiveConfirmButton
                  type="button"
                  className="dibs-set-erase"
                  onConfirm={() => {
                    setConfirming(null);
                    setCode(null);
                    syncLostMac()
                      .then((s) => {
                        setStatus(s);
                        setError(null);
                        showCode(true);
                      })
                      .catch((e: unknown) => setError(String(e)));
                  }}
                >
                  Retire the old code and start again
                </DestructiveConfirmButton>
              )}
            </p>
          </>
        )}
        {error !== null && (
          <p className="dibs-set-error" role="alert">
            {error}
          </p>
        )}
      </div>
    </div>
  );
}
