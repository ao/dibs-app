/**
 * Settings › Obsidian: which vault, what is indexed, and the verbs that are not preferences —
 * choose the folder, rebuild or erase the index, copy Dibs's notes into the vault.
 *
 * Not a schema entry, for `ReclaimRow`'s reason: a status to read and verbs to run. The
 * schema's own rows above it are `vault.enabled`, `vault.path` and `vault.notesAsFiles`.
 *
 * What it says is what is so. The index is a copy of the vault's text; the row says how many
 * notes it holds and where it is, and "Erase index" deletes it, like "Erase everything now".
 */
import { useCallback, useEffect, useState } from 'react';
import { onEvent } from '../../ipc/client';
import { DestructiveConfirmButton } from '../../ui/DestructiveConfirmation';
import {
  VAULT_CHANGED_EVENT,
  vaultChooseFolder,
  vaultEraseIndex,
  vaultNotesMigrate,
  vaultRebuild,
  vaultStatus,
  type MigrationReport,
  type VaultStatus,
} from '../clipboard/vaultIpc';
import { afterSettingWrites } from './settingsIpc';

export interface VaultSettingsRowProps {
  readonly values: Readonly<Record<string, unknown>>;
  readonly onSet: (key: string, value: unknown) => void;
}

/** The status in one sentence. */
export function vaultSentence(status: VaultStatus): string {
  const n = (count: number, one: string, many: string) => `${count.toLocaleString()} ${count === 1 ? one : many}`;
  const withMessage = (sentence: string) => (status.message === null ? sentence : `${sentence} ${status.message}`);
  switch (status.state) {
    case 'off':
      return 'Obsidian is off: Dibs does not read your vault.';
    case 'none':
      return status.message ?? 'No Obsidian vault was found. Open one in Obsidian, or choose its folder.';
    case 'erased':
      return withMessage('The index was erased. Rebuild it to search your vault again.');
    case 'error':
      return `The vault could not be indexed: ${status.message ?? 'unknown error'}`;
    case 'indexing':
      return withMessage(`Indexing ${status.name ?? 'your vault'}…`);
    default: {
      const parts = [`${status.name ?? 'Vault'}: ${n(status.notes, 'note', 'notes')} indexed`];
      if (status.conflicts > 0) parts.push(`${n(status.conflicts, 'sync conflict copy', 'sync conflict copies')} not shown as notes`);
      if (status.tooLarge > 0) parts.push(`${n(status.tooLarge, 'note', 'notes')} over 1 MB skipped`);
      if (status.dataless > 0) parts.push(`${n(status.dataless, 'note', 'notes')} in iCloud and not on this Mac, not downloaded to read`);
      const where = status.source === 'auto' ? ' (the vault Obsidian opened last)' : '';
      const warning = status.message === null ? '' : ` ${status.message}`;
      return `${parts.join('; ')}${where}.${warning}`;
    }
  }
}

/** What a copy of Dibs's notes would do, by what happens to each. */
export function copySentence(plan: MigrationReport): string {
  const count = (state: string) => plan.files.filter((f) => f.state === state).length;
  const total = plan.files.length;
  const one = total === 1;
  const parts = [
    `Copy ${count('new')} of ${total} Dibs ${one ? 'note' : 'notes'} to the “Dibs” folder in your vault, ${one ? 'as' : 'each as'} its title.md holding exactly what you wrote?`,
  ];
  // Each clause in the singular for one note, as the import report's are (transferCopy.ts).
  const clause = (state: string, single: string, many: string) => {
    const n = count(state);
    if (n > 0) parts.push(`${n} ${n === 1 ? single : many}`);
  };
  clause('copied', 'is there already.', 'are there already.');
  clause('changed', 'changed in Dibs since it was copied, and is not rewritten.', 'changed in Dibs since they were copied, and are not rewritten.');
  clause(
    'taken',
    'has a name another file already has, and is skipped — nothing is overwritten or numbered.',
    'have a name another file already has, and are skipped — nothing is overwritten or numbered.',
  );
  clause('missing', 'was deleted from the vault after copying, and is not made again.', 'were deleted from the vault after copying, and are not made again.');
  clause(
    'not_downloaded',
    'is in the cloud and not on this Mac, so Dibs did not download or compare it.',
    'are in the cloud and not on this Mac, so Dibs did not download or compare them.',
  );
  clause('templater', 'holds <%, which Templater would run, and is skipped.', 'hold <%, which Templater would run, and are skipped.');
  parts.push(one ? 'Your note stays in Dibs as well.' : 'Your notes stay in Dibs as well.');
  return parts.join(' ');
}

/** What a copy did: "Copied 1 note to the vault." */
export function copiedSentence(written: number): string {
  return `Copied ${written} ${written === 1 ? 'note' : 'notes'} to the vault.`;
}

/** Today's note, as configured, in one sentence. */
export function dailySentence(status: VaultStatus): string | null {
  const d = status.daily;
  if (d === null) return null;
  if (d.problem !== null) return `Today's note: ${d.problem}`;
  const where = d.path ?? `${d.folder}/${d.format}.md`;
  const how = d.exists
    ? 'exists'
    : d.usesTemplater
      ? 'does not exist yet; Obsidian creates it from its Templater template when you first add to it'
      : 'does not exist yet; Dibs creates it from its template when you first add to it';
  return `Today's note is ${where} (${d.source}), and ${how}.`;
}

export function VaultSettingsRow({ values, onSet }: VaultSettingsRowProps) {
  const [status, setStatus] = useState<VaultStatus | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [confirmErase, setConfirmErase] = useState(false);
  const [plan, setPlan] = useState<MigrationReport | null>(null);
  const [copied, setCopied] = useState<MigrationReport | null>(null);

  useEffect(() => {
    let live = true;
    vaultStatus()
      .then((s) => live && setStatus(s))
      .catch((e: unknown) => live && setError(String(e)));
    let off: (() => void) | null = null;
    void onEvent(VAULT_CHANGED_EVENT, (payload) => live && setStatus(payload as VaultStatus)).then((unlisten) => {
      if (live) off = unlisten;
      else unlisten();
    });
    return () => {
      live = false;
      off?.();
    };
  }, []);

  // `vault.path` and `vault.enabled` change which vault there is; ask again — once the write that
  // changed them has landed (`settingsIpc.ts`). The value on screen is optimistic and the write runs
  // off the main thread, so asking at once was answered for the old path (final hunt 040 #9).
  const path = values['vault.path'];
  const enabled = values['vault.enabled'];
  useEffect(() => {
    let live = true;
    afterSettingWrites()
      .then(() => vaultStatus())
      .then((s) => live && setStatus(s))
      .catch(() => {});
    return () => {
      live = false;
    };
  }, [path, enabled]);

  const choose = useCallback(() => {
    vaultChooseFolder()
      .then((folder) => {
        if (folder !== null) onSet('vault.path', folder);
      })
      .catch((e: unknown) => setError(String(e)));
  }, [onSet]);

  const run = (p: Promise<VaultStatus>) => {
    p.then((s) => {
      setStatus(s);
      setError(null);
    }).catch((e: unknown) => setError(String(e)));
  };

  const notesAsFiles = values['vault.notesAsFiles'] === true;
  const hasVault = status !== null && status.root !== null && status.enabled;

  return (
    <div className="dibs-set-row" data-kind="vaultStatus">
      <div className="dibs-set-labelcell">
        <span className="dibs-set-label">Vault</span>
      </div>
      <div className="dibs-set-controlcell">
        <button type="button" className="dibs-set-cancel" onClick={choose}>
          Choose folder…
        </button>
        {hasVault && status.state !== 'erased' && (
          <button type="button" className="dibs-set-cancel" onClick={() => run(vaultRebuild())}>
            Rebuild index
          </button>
        )}
        {status?.state === 'erased' && (
          <button type="button" className="dibs-set-cancel" onClick={() => run(vaultRebuild())}>
            Rebuild index
          </button>
        )}
        {hasVault && status.state !== 'erased' && !confirmErase && (
          <button type="button" className="dibs-set-erase" onClick={() => setConfirmErase(true)}>
            Erase index
          </button>
        )}
        {confirmErase && (
          <>
            <button type="button" className="dibs-set-cancel" onClick={() => setConfirmErase(false)}>
              Cancel
            </button>
            <DestructiveConfirmButton
              type="button"
              className="dibs-set-erase"
              onConfirm={() => {
                setConfirmErase(false);
                run(vaultEraseIndex());
              }}
            >
              Erase
            </DestructiveConfirmButton>
          </>
        )}
        {hasVault && notesAsFiles && plan === null && (
          <button
            type="button"
            className="dibs-set-cancel"
            onClick={() =>
              vaultNotesMigrate(false)
                .then(setPlan)
                .catch((e: unknown) => setError(String(e)))
            }
          >
            Copy notes to the vault…
          </button>
        )}
        {plan !== null && (
          <>
            <button type="button" className="dibs-set-cancel" onClick={() => setPlan(null)}>
              Cancel
            </button>
            <button
              type="button"
              className="dibs-set-cancel"
              data-confirm
              onClick={() =>
                vaultNotesMigrate(true)
                  .then((done) => {
                    setPlan(null);
                    setCopied(done);
                  })
                  .catch((e: unknown) => setError(String(e)))
              }
            >
              Copy {plan.files.filter((f) => f.state === 'new').length} notes
            </button>
          </>
        )}
      </div>
      <div className="dibs-set-detailcell">
        {status !== null && (
          <p className="dibs-set-hint" role="status">
            {vaultSentence(status)}
            {status.root !== null && status.state !== 'off' && ` ${status.root}`}
          </p>
        )}
        {status !== null && dailySentence(status) !== null && <p className="dibs-set-hint">{dailySentence(status)}</p>}
        {confirmErase && (
          <p className="dibs-set-warning" role="alert">
            Delete Dibs's index of your vault? Your notes are not touched — only Dibs's copy of
            their text. Vault notes stop appearing in the field until the index is rebuilt.
          </p>
        )}
        {plan !== null && (
          <p className="dibs-set-warning" role="alert">
            {copySentence(plan)}
          </p>
        )}
        {status?.otherVault != null && (
          <p className="dibs-set-hint">
            <button type="button" className="dibs-set-cancel" onClick={() => onSet('vault.path', status.otherVault)}>
              Use {status.otherVault.split('/').pop()}
            </button>
          </p>
        )}
        {copied !== null && (
          <p className="dibs-set-hint" role="status">
            {copiedSentence(copied.written)}
          </p>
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
