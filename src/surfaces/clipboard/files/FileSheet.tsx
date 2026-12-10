/**
 * The second step of a file verb, as a sheet over the panel (`PanelSheet`, which holds the keys
 * and traps focus): *Paste as…*'s forms, *Rename…*'s field, *Open with…*'s applications, and the
 * question before a cloud file is downloaded.
 *
 * Every choice here is a request Rust checks again (`files_op`): the forms and the applications
 * are the ones Rust listed for this file, and a rename's name is refused there if it is taken,
 * holds a `/`, or names a note in the vault.
 */
import { useCallback, useEffect, useRef, useState, type KeyboardEvent } from 'react';
import type { FileHit } from '@dibs/api';
import type { AppChoice } from '@dibs/api/generated/AppChoice';
import type { ActionResult } from '@dibs/api/generated/ActionResult';
import type { PasteChoice } from '@dibs/api/generated/PasteChoice';
import { PanelSheet } from '../PanelSheet';
import { refreshFiles } from '../useFiles';
import * as ipc from './filesIpc';
import type { FileMode, FileSheetState } from './useFileMode';

export interface FileSheetProps {
  readonly sheet: FileSheetState;
  readonly files: FileMode;
  readonly notify: (message: string, variant?: 'info' | 'error') => void;
  /** Hide the panel after a paste or an app opened. */
  readonly close: () => void;
}

function message(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}

/** A list of choices: ↑ ↓ move, ↵ chooses — focus stays on the buttons, as `PanelSheet` wants. */
function Choices<T>({
  items,
  label,
  render,
  onChoose,
}: {
  readonly items: readonly T[];
  readonly label: string;
  readonly render: (item: T) => { readonly title: string; readonly detail: string };
  readonly onChoose: (item: T) => void;
}) {
  const list = useRef<HTMLDivElement>(null);
  useEffect(() => {
    list.current?.querySelector<HTMLButtonElement>('button')?.focus();
  }, [items]);
  const onKeyDown = useCallback((event: KeyboardEvent<HTMLDivElement>) => {
    if (event.key !== 'ArrowDown' && event.key !== 'ArrowUp') return;
    event.preventDefault();
    const buttons = [...(list.current?.querySelectorAll<HTMLButtonElement>('button') ?? [])];
    const at = buttons.indexOf(document.activeElement as HTMLButtonElement);
    const next = event.key === 'ArrowDown' ? Math.min(at + 1, buttons.length - 1) : Math.max(at - 1, 0);
    buttons[next]?.focus();
  }, []);
  return (
    <div className="dibs-files-choices" role="group" aria-label={label} ref={list} onKeyDown={onKeyDown}>
      {items.map((item, index) => {
        const { title, detail } = render(item);
        return (
          <button key={`${title}-${index}`} type="button" className="dibs-files-choice" onClick={() => onChoose(item)}>
            <span className="dibs-files-choice-title">{title}</span>
            <span className="dibs-files-choice-detail">{detail}</span>
          </button>
        );
      })}
    </div>
  );
}

function PasteAsSheet({ file, files, notify, onDone }: { readonly file: FileHit } & Omit<FileSheetProps, 'sheet' | 'close'> & { readonly onDone: () => void }) {
  const [forms, setForms] = useState<readonly PasteChoice[] | null>(null);
  const { closeSheet } = files;
  useEffect(() => {
    let live = true;
    ipc.pasteForms(file.path).then(
      (result) => {
        if (live && result.kind === 'forms') setForms(result.forms);
      },
      (err: unknown) => {
        notify(`Could not paste that: ${message(err)}`, 'error');
        closeSheet();
      },
    );
    return () => {
      live = false;
    };
  }, [closeSheet, file.path, notify]);
  if (forms === null) return <p className="dibs-hub-sheet-body">Reading {file.name}…</p>;
  return (
    <Choices
      items={forms}
      label="Paste as"
      render={(form) => ({ title: form.label, detail: form.preview })}
      onChoose={(form) => {
        ipc.pasteAs(file.path, form.form).then(onDone, (err: unknown) => notify(`Paste failed: ${message(err)}`, 'error'));
      }}
    />
  );
}

function OpenWithSheet({ file, files, notify, onDone }: { readonly file: FileHit } & Omit<FileSheetProps, 'sheet' | 'close'> & { readonly onDone: () => void }) {
  const [apps, setApps] = useState<readonly AppChoice[] | null>(null);
  const { closeSheet } = files;
  useEffect(() => {
    let live = true;
    ipc.openWithApps(file.path).then(
      (result) => {
        if (live && result.kind === 'apps') setApps(result.apps);
      },
      (err: unknown) => {
        notify(`Could not list the apps: ${message(err)}`, 'error');
        closeSheet();
      },
    );
    return () => {
      live = false;
    };
  }, [closeSheet, file.path, notify]);
  if (apps === null) return <p className="dibs-hub-sheet-body">Asking macOS which apps open {file.name}…</p>;
  if (apps.length === 0) return <p className="dibs-hub-sheet-body">No app on this Mac says it opens {file.name}.</p>;
  return (
    <Choices
      items={apps}
      label="Open with"
      render={(app) => ({ title: app.name, detail: app.default ? 'the one a double-click uses' : '' })}
      onChoose={(app) => {
        ipc.openWith(file.path, app.path).then(onDone, (err: unknown) => notify(`Could not open it: ${message(err)}`, 'error'));
      }}
    />
  );
}

/** `Q3 report.pdf` → select `Q3 report`, as Finder does, so typing replaces the name and keeps `.pdf`. */
function stemEnd(name: string, isDir: boolean): number {
  const dot = name.lastIndexOf('.');
  return isDir || dot <= 0 ? name.length : dot;
}

function RenameSheet({ file, files, notify }: { readonly file: FileHit } & Omit<FileSheetProps, 'sheet' | 'close'>) {
  const [name, setName] = useState(file.name);
  const input = useRef<HTMLInputElement>(null);
  useEffect(() => {
    input.current?.focus();
    input.current?.setSelectionRange(0, stemEnd(file.name, file.isDir));
  }, [file.isDir, file.name]);
  const submit = () => {
    ipc.rename(file.path, name).then(
      (result) => {
        files.closeSheet();
        files.settle(result);
        // The field follows the file to its new name, so its row is what the list shows.
        const field = file.field ?? file.path;
        const at = field.replace(/\/$/u, '').lastIndexOf('/');
        if (at >= 0) files.navigate(`${field.slice(0, at + 1)}${name.trim()}${file.isDir ? '/' : ''}`);
      },
      (err: unknown) => notify(message(err), 'error'),
    );
  };
  return (
    <form
      className="dibs-files-rename"
      onSubmit={(event) => {
        event.preventDefault();
        submit();
      }}
    >
      <input
        ref={input}
        className="dibs-files-rename-input"
        aria-label={`New name for ${file.name}`}
        value={name}
        onChange={(event) => setName(event.target.value)}
      />
      <div className="dibs-hub-sheet-buttons">
        <button type="button" className="dibs-hub-sheet-btn" onClick={files.closeSheet}>
          Cancel
        </button>
        <button type="submit" className="dibs-hub-sheet-btn" data-default>
          Rename
        </button>
      </div>
    </form>
  );
}

/** What a verb run after a download came back with, said. */
function said(result: ActionResult, notify: FileSheetProps['notify']): void {
  switch (result.type) {
    case 'newClip':
      notify('Copied and kept in your history.');
      return;
    case 'toast':
      notify(result.message, result.variant === 'error' ? 'error' : 'info');
      return;
    default:
      return;
  }
}

function DownloadSheet({ file, verb, files, notify }: { readonly file: FileHit; readonly verb: string } & Omit<FileSheetProps, 'sheet' | 'close'>) {
  const where = file.cloud ?? 'the cloud';
  const go = () => {
    files.closeSheet();
    ipc.runDownloading(file.path, verb).then(
      (result) => {
        if (result.kind === 'action') said(result.result, notify);
        files.downloaded(verb, file);
        // A duplicate or a zip made beside it: its folder is read again.
        refreshFiles();
      },
      (err: unknown) => notify(message(err), 'error'),
    );
  };
  return (
    <>
      <p className="dibs-hub-sheet-body">
        {file.isDir
          ? `${file.name} holds files that are in ${where} and not on this Mac. This downloads them — Dibs never does that unless you say so.`
          : `${file.name} is in ${where} and not on this Mac. Reading it downloads it — Dibs never does that unless you say so.`}
      </p>
      <div className="dibs-hub-sheet-buttons">
        <button type="button" className="dibs-hub-sheet-btn" onClick={files.closeSheet} data-default>
          Cancel
        </button>
        <button type="button" className="dibs-hub-sheet-btn" onClick={go}>
          Download it
        </button>
      </div>
    </>
  );
}

const TITLES: Record<FileSheetState['kind'], (file: FileHit) => string> = {
  pasteAs: (file) => `Paste ${file.name} as…`,
  rename: (file) => `Rename ${file.name}`,
  openWith: (file) => `Open ${file.name} with…`,
  download: (file) => `Download ${file.name}?`,
};

export function FileSheet({ sheet, files, notify, close }: FileSheetProps) {
  const done = useCallback(() => {
    files.closeSheet();
    close();
  }, [close, files]);
  return (
    <PanelSheet title={TITLES[sheet.kind](sheet.file)} onDismiss={files.closeSheet}>
      {sheet.kind === 'pasteAs' && <PasteAsSheet file={sheet.file} files={files} notify={notify} onDone={done} />}
      {sheet.kind === 'openWith' && <OpenWithSheet file={sheet.file} files={files} notify={notify} onDone={done} />}
      {sheet.kind === 'rename' && <RenameSheet file={sheet.file} files={files} notify={notify} />}
      {sheet.kind === 'download' && <DownloadSheet file={sheet.file} verb={sheet.verb} files={files} notify={notify} />}
    </PanelSheet>
  );
}

/** The chip while *Move to…* or *Copy to…* is browsing: what goes where, and the keys. */
export function DestinationChip({ files }: { readonly files: FileMode }) {
  const going = files.destination;
  if (going === null) return null;
  return (
    <div className="dibs-files-destination" role="status">
      <span className="dibs-files-destination-what">
        {going.copy ? 'Copy' : 'Move'} <strong>{going.source.name}</strong> to…
      </span>
      <span className="dibs-files-destination-keys">
        <kbd>→</kbd> into a folder · <kbd>↵</kbd> puts it in the folder the field names · <kbd>⎋</kbd> cancel
      </span>
    </div>
  );
}
