/**
 * All's list under a prefix or one of All's own chips — what `prefix.ts`'s routes do to the list
 * `rows.ts` built, and then "Ask AI: …" slotted in by `fieldIntent.arrangeField`.
 *
 * - **`?` alone**: the Help sheet, and nothing else — a search for "?" finds nothing useful,
 *   and a question mark is not a question.
 * - **`@` and the start of a word**: the scope words it could be, above the results.
 * - **`/` and `~`**: the files first, under a "Files" header, then everything — never instead of
 *   the results. **`=`** needs nothing here: the answer section already leads (`rows.ts`), and the
 *   surface asks the answers router for what follows the `=`.
 * - **The Vault chip** (`@vault`): the vault's notes, by words and by meaning, up to the scope's
 *   own cap rather than All's five.
 * - **The Dibs chip** (`>`, `@cmd`): Dibs's commands, then the Mac's (`system.*`). With no
 *   match the normal results follow under the empty-scope line — never a dead end.
 *
 * - **The Shortcuts chip** (`@shortcuts`): the library, narrowed by the same prefix rules All
 *   uses (`src-tauri/src/shortcuts/matching.rs`), up to the scope's own cap.
 * - **The Calendar chip** (`@calendar`): the calendar row for what is typed; with nothing typed,
 *   today's and tomorrow's agenda and the next meeting, to choose from.
 * - **In All**, the calendar's row under the answer and the Shortcuts beside the commands
 *   (`shortcuts/sections.ts`'s `placeMiniApps`).
 *
 * - **The System Settings chip** (`@settings`): every pane in the sidebar's order, the panes and
 *   pages the text names, or — after → — one pane's pages (`settingsPanes/`).
 * - **In All**, a System Settings section beside the commands, which `rows.ts` places.
 *
 * - **The Boards chip** (`@boards`) and **the Snippets chip** (`;`): what `boards/` and `snippets/`
 *   built for the text — the boards or an open board's clips, the snippets `;` names — as they hand
 *   it in (`scoped`). Both are where a thing is chosen rather than searched for, so neither has the
 *   Ask row the other scopes keep last.
 * - **In All**, a Boards section after Notes when a board's name starts a word of the text
 *   (`boards/sections.ts`'s `placeBoards`).
 *
 * An empty scope says so, and how out: "Nothing in Vault for 'x' — search everything (⌘1)".
 * The Ask row stays last in all of them, as it is in All.
 */
import type { FileHit } from '@dibs/api';
import { arrangeField } from './fieldIntent';
import type { CommandEntry } from './launcherIpc';
import type { DibsCommand } from './dibsCommands';
import { prefixHelp, type FieldRoute } from './prefix';
import { vaultRow, type Row, type Section } from './rows';
import type { VaultHit } from './vaultIpc';
import type { AgendaPreview } from './agenda/agendaIpc';
import { agendaRowItem, agendaSection, placeMiniApps, shortcutRowItem, shortcutsSection } from './shortcuts/sections';
import { placeBoards } from './boards/sections';
import { paneRowItem } from './settingsPanes/sections';
import type { SettingsPaneRow } from './settingsPanes/settingsPanesIpc';
import type { ShortcutRow } from './shortcuts/shortcutsIpc';

export interface FieldSectionsInput {
  /** `buildSections`' answer for the query. */
  readonly built: readonly Section[];
  /** What the unscoped field means (`routeField`). Ignored under a chip. */
  readonly route: FieldRoute;
  /** All's own chip, if one is on. */
  readonly chip: 'vault' | 'dibs' | 'shortcuts' | 'calendar' | 'boards' | 'snippets' | 'settings' | null;
  /** The search, as `useClips` and the rest see it. */
  readonly query: string;
  /** `ai.enabled`. */
  readonly ai: boolean;
  /** `files.enabled`: whether the `?` sheet names `/` and `~`. On unless `false`. */
  readonly filesOn?: boolean;
  /** The file rows for `/…` and `~…`. */
  readonly files: readonly FileHit[];
  /** Dibs's commands the query names, best first (`matchDibs`). */
  readonly dibs: readonly DibsCommand[];
  /** The Mac's commands the launcher found for the query. */
  readonly commands: readonly CommandEntry[];
  /** The vault's notes for the query — the Vault chip's own list. */
  readonly vault: readonly VaultHit[];
  /** The vault's notes found by meaning that its words missed. */
  readonly meaningVault?: readonly VaultHit[];
  /** The Shortcuts the text names — All's rule, or `@shortcuts`' (`useShortcuts`). */
  readonly shortcuts?: readonly ShortcutRow[];
  /** The calendar's row for the text, or `null` (`useAgenda`). */
  readonly agenda?: AgendaPreview | null;
  /** `@calendar` with nothing typed: the rows to choose from (`useAgendaSuggestions`). */
  readonly agendaSuggestions?: readonly AgendaPreview[];
  /**
   * Why `@shortcuts` or `@calendar` is empty, when it is not that nothing matched — switched off,
   * never listed, a listing that failed (`shortcutsScopeNote`, `calendarScopeNote`).
   */
  readonly scopeNote?: string | null;
  /** Under `@boards` or `;`: the rows `boards/` or `snippets/` built for the text. */
  readonly scoped?: readonly Section[];
  /** All's Boards section for the text, or `null` (`boards/sections.ts`'s `boardsInAll`). */
  readonly boardsInAll?: Section | null;
  /** Under `@settings`: the panes, or the pages of the one → opened (`settingsPanes/`). */
  readonly settingsPanes?: readonly SettingsPaneRow[];
}

/** The sections to draw, in order, with the Ask row where the field's rules put it. */
export function fieldSections(input: FieldSectionsInput): readonly Section[] {
  const { built, route, chip, query, ai } = input;
  const withAsk = (sections: readonly Section[]) => arrangeField({ sections, query, ai }).sections;

  if (chip === 'vault') {
    const seen = new Set(input.vault.map((hit) => hit.path));
    const rows: Row[] = [
      ...input.vault.map(vaultRow),
      ...(input.meaningVault ?? []).filter((hit) => !seen.has(hit.path)).map(vaultRow),
    ];
    return withAsk(rows.length > 0 ? [{ id: 'vault', title: '', rows }] : [emptyScope('vault', query)]);
  }

  if (chip === 'shortcuts') {
    const rows: Row[] = (input.shortcuts ?? []).map(shortcutRowItem);
    return withAsk(rows.length > 0 ? [{ id: 'shortcuts', title: '', rows }] : [emptyScope('shortcuts', query, input.scopeNote)]);
  }

  // `@settings`: every pane, every match, or one pane's pages — and the empty line pointing at `>`
  // for Dibs's own settings (`settingsScopeNote`).
  if (chip === 'settings') {
    const rows: Row[] = (input.settingsPanes ?? []).map(paneRowItem);
    return withAsk(rows.length > 0 ? [{ id: 'sysPanes', title: '', rows }] : [emptyScope('settings', query, input.scopeNote)]);
  }

  if (chip === 'calendar') {
    const previews = input.agenda ? [input.agenda] : query.trim() === '' ? (input.agendaSuggestions ?? []) : [];
    const rows: Row[] = previews.map(agendaRowItem);
    return withAsk(rows.length > 0 ? [{ id: 'agenda', title: '', rows }] : [emptyScope('calendar', query, input.scopeNote)]);
  }

  // Pickers, not searches: a board, or a snippet, is chosen here — so no Ask row under either.
  if (chip === 'boards' || chip === 'snippets') return input.scoped ?? [];

  if (chip === 'dibs') {
    const mine: Row[] = input.dibs.map((command) => ({ type: 'dibs', id: command.id, dibs: command }));
    const theirs: Row[] = input.commands.map((command) => ({ type: 'command', id: command.id, command }));
    if (mine.length + theirs.length === 0) return withAsk([emptyScope('dibs', query), ...built]);
    return withAsk([
      ...(mine.length > 0 ? [{ id: 'dibs' as const, title: 'Dibs', rows: mine }] : []),
      ...(theirs.length > 0 ? [{ id: 'commands' as const, title: 'Commands', rows: theirs }] : []),
    ]);
  }

  // The calendar's row and the Shortcuts, where All keeps them (`placeMiniApps`). Not on the Help
  // sheet, which `placeMiniApps` leaves alone.
  const mini = (sections: readonly Section[]) =>
    placeBoards<Section>(
      placeMiniApps<Section>(sections, agendaSection(input.agenda ?? null), shortcutsSection(input.shortcuts ?? [])),
      input.boardsInAll ?? null,
    );

  switch (route.kind) {
    case 'help':
      return [
        {
          id: 'help',
          title: 'Help',
          rows: prefixHelp({ ai, files: input.filesOn }).map((help) => ({ type: 'prefixHelp', id: help.prefix, help })),
        },
      ];
    case 'scopes':
      return mini(withAsk([
        { id: 'scopes', title: 'Search one kind', rows: route.matches.map((scope) => ({ type: 'scope', id: scope.word, scope })) },
        ...built,
      ]));
    case 'files': {
      if (input.files.length === 0) return mini(withAsk(built));
      const rows: Row[] = input.files.map((file) => ({ type: 'file', id: file.path, file }));
      return mini(withAsk([{ id: 'files', title: 'Files', rows }, ...built]));
    }
    default:
      return mini(withAsk(built));
  }
}

/** The one row an empty scope shows: what was not found — or why nothing could be — and ↵ to search everything. */
export function emptyScope(scope: 'vault' | 'dibs' | 'shortcuts' | 'calendar' | 'settings', query: string, note?: string | null): Section {
  const empty = note ? { scope, query, note } : { scope, query };
  return { id: 'scopeEmpty', title: '', rows: [{ type: 'scopeEmpty', id: 'scope-empty', empty }] };
}
