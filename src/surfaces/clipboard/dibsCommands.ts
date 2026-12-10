/**
 * The Dibs chip (`>`, `@cmd`): Dibs's own commands — a Settings pane, About, Clear, Quit, and
 * the switches the field itself depends on. The Mac's own verbs ("Restart", "Left Half") are the
 * `system.*` rows the launcher already lists, and the chip shows them beside these.
 *
 * A static table, so adding a command is one row; what each does is the surface's
 * (`ClipboardSurface.runDibsCommand`), because each is a piece of the hub's own state.
 */
import { SECTION_ORDER } from '../settings/schema';
import { EXTRA_PANES } from '../settings/panes';
import { STICKY_COMMANDS } from '../stickies/stickyCommands';

export interface DibsCommand {
  /**
   * `settings:<Pane>`, `about`, `clear`, `quit`, `ai:on`, `ai:off`, `tabs:on`, `tabs:off`,
   * `shell:on`, `shell:off`, `sticky:new`, `stickies:toggle`.
   */
  readonly id: string;
  readonly title: string;
  readonly keywords: readonly string[];
  readonly glyph: string;
}

export interface DibsCommandState {
  readonly aiEnabled: boolean;
  /** `ui.showTabs`: the tab strip over the field. */
  readonly tabsShown: boolean;
  /** `shell.enabled`: `!` runs commands. On only through macOS's own dialog (`shell_enable`). */
  readonly shellEnabled: boolean;
  /**
   * `stickies.enabled`, on unless `false`. Off, neither sticky row is offered: New sticky would make
   * one, and Show or hide goes with the menu bar item and the chord it stands beside.
   */
  readonly stickiesEnabled?: boolean;
}

export function dibsCommands({ aiEnabled, tabsShown, shellEnabled, stickiesEnabled }: DibsCommandState): DibsCommand[] {
  const panes: DibsCommand[] = [...EXTRA_PANES, ...SECTION_ORDER].map((pane) => ({
    id: `settings:${pane}`,
    title: `Settings › ${pane}`,
    keywords: ['settings', 'preferences', 'prefs', pane.toLowerCase()],
    glyph: '⚙',
  }));
  return [
    ...panes,
    { id: 'about', title: 'About Dibs', keywords: ['about', 'version', 'build'], glyph: 'ⓘ' },
    { id: 'clear', title: 'Clear history…', keywords: ['clear', 'erase', 'history', 'delete'], glyph: '⌫' },
    aiEnabled
      ? { id: 'ai:off', title: 'Turn Ask AI off', keywords: ['ask', 'ai', 'off', 'disable'], glyph: '✦' }
      : { id: 'ai:on', title: 'Turn Ask AI on', keywords: ['ask', 'ai', 'on', 'enable'], glyph: '✦' },
    tabsShown
      ? { id: 'tabs:off', title: 'Hide the tab strip', keywords: ['tabs', 'strip', 'hide'], glyph: '▭' }
      : { id: 'tabs:on', title: 'Show the tab strip', keywords: ['tabs', 'strip', 'show'], glyph: '▭' },
    shellEnabled
      ? { id: 'shell:off', title: 'Turn shell commands off', keywords: ['shell', 'commands', 'terminal', 'off'], glyph: '!' }
      : { id: 'shell:on', title: 'Turn shell commands on', keywords: ['shell', 'commands', 'terminal', 'on'], glyph: '!' },
    // `sticky:new` and `stickies:toggle` (`stickies/stickyCommands.ts`), while Stickies are on.
    ...(stickiesEnabled !== false ? STICKY_COMMANDS : []),
    { id: 'quit', title: 'Quit Dibs', keywords: ['quit', 'exit', 'close'], glyph: '⏻' },
  ];
}

/**
 * The commands `search` names, best first: a title that starts with it, then a word of the title
 * or a keyword that does, then a title that contains it. Every command when `search` is empty.
 */
export function matchDibs(commands: readonly DibsCommand[], search: string): DibsCommand[] {
  const q = search.trim().toLowerCase();
  if (q === '') return [...commands];
  const score = (c: DibsCommand): number => {
    const title = c.title.toLowerCase();
    if (title.startsWith(q)) return 0;
    const words = [...title.split(/[\s›…]+/), ...c.keywords];
    if (words.some((w) => w.startsWith(q))) return 1;
    if (title.includes(q)) return 2;
    return -1;
  };
  return commands
    .map((c) => ({ c, s: score(c) }))
    .filter((x) => x.s >= 0)
    .sort((a, b) => a.s - b.s)
    .map((x) => x.c);
}
