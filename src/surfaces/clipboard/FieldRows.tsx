/**
 * The row bodies for what the field's prefixes and chips add to All: a file (`/`, `~`), one of
 * Dibs's own commands (the Dibs chip), a prefix row of the `?` (Help) sheet, a scope word `@` offers, and
 * the empty-scope line. Same shape as an application or command row — a glyph, a title, and one
 * muted fact — because to a user they are the same kind of thing: something to choose.
 */
import type { FileHit } from '@dibs/api';
import type { DibsCommand } from './dibsCommands';
import { CHIP_LABELS, emptyScopeLine, type ChipScope, type PrefixHelp, type ScopeWord } from './prefix';
import { ScopeIcon } from './ScopeChip';
import { visibleOneLine } from './shell/visible';

/**
 * A file row. Its name and path are drawn through `visibleOneLine`, so a bidi override or a
 * zero-width character in a file name (`invoice\u202Efdp.app` reading as `invoice.pdf`) is a mark
 * the user can see; and one that would run when opened says ↵ only shows it.
 */
export function FileRowBody({ file }: { readonly file: FileHit }) {
  const name = visibleOneLine(file.name);
  const display = visibleOneLine(file.display);
  return (
    <div className="dibs-hub-commandrow">
      <span className="dibs-row-kind" aria-hidden>
        {file.isDir && !file.reveals ? '▸' : '▫'}
      </span>
      <span className="dibs-hub-commandtitle" title={name}>
        {name}
      </span>
      <span className="dibs-hub-calcwhy" title={display}>
        {display}
        {file.source === 'spotlight' ? ' · Spotlight' : ''}
        {file.reveals ? ' · ↵ shows it in Finder' : ''}
      </span>
    </div>
  );
}

export function DibsRowBody({ command }: { readonly command: DibsCommand }) {
  return (
    <div className="dibs-hub-commandrow">
      <span className="dibs-row-kind" aria-hidden>
        {command.glyph}
      </span>
      <span className="dibs-hub-commandtitle">{command.title}</span>
    </div>
  );
}

/** A prefix row of the `?` (Help) sheet: the prefix as a key, what it does, and an example. */
export function PrefixHelpRowBody({ help }: { readonly help: PrefixHelp }) {
  return (
    <div className="dibs-hub-commandrow">
      <kbd className="dibs-hub-prefixkey">{help.prefix}</kbd>
      <span className="dibs-hub-commandtitle">{help.title}</span>
      <span className="dibs-hub-calcwhy">{help.detail}</span>
    </div>
  );
}

/** A scope word `@` could be: `@notes`, and what the chip it makes shows. */
export function ScopeRowBody({ scope }: { readonly scope: ScopeWord }) {
  return (
    <div className="dibs-hub-commandrow">
      <span className="dibs-row-kind" aria-hidden>
        <ScopeIcon scope={scope.scope} />
      </span>
      <span className="dibs-hub-commandtitle">@{scope.word}</span>
      <span className="dibs-hub-calcwhy">
        {CHIP_LABELS[scope.scope]} — {scope.hint}
      </span>
    </div>
  );
}

/** "Nothing in Notes for 'x' — search everything (⌘1)". */
export function ScopeEmptyRowBody({ empty }: { readonly empty: { readonly scope: ChipScope; readonly query: string; readonly note?: string } }) {
  const line = emptyScopeLine(empty.scope, empty.query, empty.note);
  return (
    <div className="dibs-hub-commandrow dibs-hub-scopeempty">
      <span className="dibs-hub-commandtitle">
        {line.lead} — <span className="dibs-hub-scopewiden">{line.action}</span>
      </span>
    </div>
  );
}

/**
 * The same line where a scope draws its own list — Clips, Apps, Notes — with "search everything
 * (⌘1)" as a button, which ↵ presses too (the scope's keymap).
 */
export function ScopeEmptyLine({
  scope,
  query,
  onWiden,
}: {
  readonly scope: ChipScope;
  readonly query: string;
  readonly onWiden: () => void;
}) {
  const line = emptyScopeLine(scope, query);
  return (
    <p className="dibs-hub-scopeempty">
      {line.lead} —{' '}
      <button
        type="button"
        className="dibs-hub-scopewiden"
        tabIndex={-1}
        onMouseDown={(event) => event.preventDefault()}
        onClick={onWiden}
      >
        {line.action}
      </button>
    </p>
  );
}
