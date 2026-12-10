/**
 * Where your Macs meet — the provider picker (stream FX-P's item 6; the owner's ruling 4: iCloud
 * Drive, Dropbox, Google Drive, OneDrive, Box, Syncthing, Resilio, a NAS and a drive all work
 * equally well).
 *
 * Shown when this Mac sets sync up — "Show recovery code" with no key yet, which is adding a second
 * Mac — and when the backup switch is turned on. It offers the cloud folders this Mac has, by name,
 * iCloud Drive first where it is on (Rust's `providers::choices`), and "Other folder…" for
 * Syncthing, Resilio Sync, a NAS or a drive. Whatever is chosen is CHECKED before anything is made
 * (`sync_check_folder`): Rust says what will happen there — who carries it, how files are put in
 * place, what the volume does — or why it cannot be, and Continue stays off until a folder passes.
 */
import { useEffect, useState } from 'react';
import { syncCheckFolder, syncChooseFolder, syncFolderChoices } from './syncIpc';
import { folderName } from './syncText';
import type { SyncFolderCheck, SyncFolderChoice } from './types';

/** The services whose folders are in `~/Library/CloudStorage`: macOS asks before Dibs uses one. */
const FILE_PROVIDERS: ReadonlyArray<SyncFolderChoice['provider']['kind']> = ['dropbox', 'googleDrive', 'oneDrive', 'sharePoint', 'box', 'fileProvider'];

export interface SyncFolderPickerProps {
  /** Adding a Mac, or keeping the backup copy: what the sentence at the top says. */
  readonly purpose: 'addMac' | 'backup';
  /** The chosen folder: `null` for iCloud Drive's default. */
  readonly onChosen: (path: string | null) => void;
  readonly onCancel: () => void;
}

export function SyncFolderPicker({ purpose, onChosen, onCancel }: SyncFolderPickerProps) {
  const [choices, setChoices] = useState<SyncFolderChoice[] | null>(null);
  const [selected, setSelected] = useState<string | null>(null);
  const [other, setOther] = useState<string | null>(null);
  const [check, setCheck] = useState<SyncFolderCheck | null>(null);
  const [error, setError] = useState<string | null>(null);
  // One Continue: a second press while the first is answered does nothing (double activation).
  const [going, setGoing] = useState(false);
  // One folder dialog at a time: a second press while it is open asks for nothing more.
  const [asking, setAsking] = useState(false);

  useEffect(() => {
    let live = true;
    syncFolderChoices()
      .then((found) => {
        if (!live) return;
        setChoices(found);
        const start = found.find((c) => c.current) ?? found[0];
        if (start) setSelected(start.path);
      })
      .catch((e: unknown) => live && setError(String(e)));
    return () => {
      live = false;
    };
  }, []);

  // Every choice is checked: what happens there, or why not.
  useEffect(() => {
    if (selected === null) return;
    let live = true;
    setCheck(null);
    setError(null);
    syncCheckFolder(selected)
      .then((c) => live && setCheck(c))
      .catch((e: unknown) => live && setError(String(e)));
    return () => {
      live = false;
    };
  }, [selected]);

  const chooseOther = () => {
    if (asking) return;
    setAsking(true);
    syncChooseFolder()
      .finally(() => setAsking(false))
      .then((path) => {
        if (path === null) return;
        setOther(path);
        setSelected(path);
      })
      .catch((e: unknown) => setError(String(e)));
  };

  const chosenDefault = choices?.find((c) => c.path === selected)?.isDefault === true;
  const go = () => {
    if (going || check === null || selected === null) return;
    setGoing(true);
    const choice = choices?.find((c) => c.path === selected);
    if (choice === undefined || choice.isDefault || !FILE_PROVIDERS.includes(choice.provider.kind)) {
      onChosen(chosenDefault ? null : selected);
      return;
    }
    // A cloud service's folder is chosen in macOS's own window, opened on it: choosing it there is
    // how macOS lets Dibs use that service's files (providers.md R35; the re-check's #4).
    const parent = selected.slice(0, selected.lastIndexOf('/'));
    syncChooseFolder(parent)
      .then((path) => {
        if (path === null) {
          setGoing(false);
          return;
        }
        // Another folder single-clicked in the window (P10): checked first, like any other.
        if (path !== parent) {
          setOther(path);
          setSelected(path);
          setGoing(false);
          return;
        }
        onChosen(selected);
      })
      .catch((e: unknown) => {
        setGoing(false);
        setError(String(e));
      });
  };

  return (
    <div className="dibs-sync-picker" role="group" aria-label="Where your Macs meet">
      <p className="dibs-set-hint">
        {purpose === 'addMac'
          ? 'Choose where your Macs meet: a folder your other Mac can sync through too. Everything is encrypted on this Mac before it is written there.'
          : 'Choose where the encrypted copy of this Mac’s history is kept.'}
      </p>
      {choices !== null && (
        <ul className="dibs-sync-choices">
          {choices.map((c) => (
            <li key={c.path}>
              <label>
                <input type="radio" name="dibs-sync-folder" checked={selected === c.path} onChange={() => setSelected(c.path)} />{' '}
                {c.provider.name}
              </label>
            </li>
          ))}
          {other !== null && (
            <li>
              <label title={other}>
                <input type="radio" name="dibs-sync-folder" checked={selected === other} onChange={() => setSelected(other)} />{' '}
                {folderName(other)}
              </label>
            </li>
          )}
        </ul>
      )}
      <p className="dibs-set-hint">
        <button type="button" className="dibs-set-cancel" disabled={asking || going} onClick={chooseOther}>
          Other folder…
        </button>{' '}
        For Syncthing, Resilio Sync, a NAS or a drive.
      </p>
      {check !== null && (
        <ul className="dibs-sync-check" aria-label="What happens there">
          {check.sentences.map((s) => (
            <li key={s}>{s}</li>
          ))}
        </ul>
      )}
      {error !== null && (
        <p className="dibs-set-error" role="alert">
          {error}
        </p>
      )}
      <p className="dibs-set-hint">
        <button type="button" className="dibs-set-cancel" onClick={onCancel}>
          Cancel
        </button>{' '}
        <button type="button" className="dibs-set-cancel" data-default disabled={check === null || error !== null || going} onClick={go}>
          Continue
        </button>
      </p>
    </div>
  );
}
