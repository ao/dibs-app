/**
 * The scope chip: which kind of thing the field is searching, at its left, with an icon and a
 * label — Clips, Apps, Notes, Ask, Vault or Dibs (`prefix.ts`).
 *
 * It replaced the tab strip as the thing that says where you are (`ModeTabs` is behind
 * `ui.showTabs` now). The strip said it by highlighting one of five buttons; the chip says it
 * inside the field the keystrokes go to, which is where the eye already is, and it is absent in
 * All — the field with no chip *is* everything.
 *
 * A button, but out of the ⇥ order like the tabs were (⇥ is `hotkey.stack.mark`): a click drops
 * the chip, as ⌘1 and Esc in the empty field do.
 */
import { CHIP_LABELS, type ChipScope } from './prefix';

export interface ScopeChipProps {
  readonly scope: ChipScope;
  /** Drop the chip: back to All, keeping the text. */
  readonly onClear: () => void;
  /** Another word for the label — the Shell chip says "Name" while a command is being named. */
  readonly label?: string;
}

export function ScopeChip({ scope, onClear, label: override }: ScopeChipProps) {
  const label = override ?? CHIP_LABELS[scope];
  // The Shell chip is not a search of one kind but a place that runs things, so it says so.
  const title =
    scope === 'shell'
      ? 'Shell — Backspace leaves it as a plain !, Esc in the empty field searches everything'
      : `Searching ${label} only — ⌘1, or Esc in the empty field, searches everything`;
  return (
    <button
      type="button"
      className="dibs-hub-scopechip"
      data-scope={scope}
      tabIndex={-1}
      title={title}
      aria-label={scope === 'shell' ? `${label}: commands run from here. Search everything instead` : `Searching ${label} only. Search everything instead`}
      // The field keeps the keyboard; the click only drops the chip.
      onMouseDown={(event) => event.preventDefault()}
      onClick={onClear}
    >
      <ScopeIcon scope={scope} />
      <span className="dibs-hub-scopelabel">{label}</span>
    </button>
  );
}

/** A 12-point line icon per scope, in `currentColor` so both themes draw it. */
export function ScopeIcon({ scope }: { readonly scope: ChipScope }) {
  return (
    <svg className="dibs-hub-scopeicon" viewBox="0 0 12 12" width="12" height="12" aria-hidden>
      {ICONS[scope]}
    </svg>
  );
}

const stroke = { fill: 'none', stroke: 'currentColor', strokeWidth: 1.2, strokeLinecap: 'round', strokeLinejoin: 'round' } as const;

const ICONS: Readonly<Record<ChipScope, React.ReactNode>> = {
  // A clipboard.
  clips: (
    <>
      <rect x="2.5" y="2" width="7" height="9" rx="1" {...stroke} />
      <path d="M4.5 2V1.4h3V2" {...stroke} />
    </>
  ),
  // A grid of four.
  apps: (
    <>
      <rect x="1.5" y="1.5" width="3.5" height="3.5" rx="0.8" {...stroke} />
      <rect x="7" y="1.5" width="3.5" height="3.5" rx="0.8" {...stroke} />
      <rect x="1.5" y="7" width="3.5" height="3.5" rx="0.8" {...stroke} />
      <rect x="7" y="7" width="3.5" height="3.5" rx="0.8" {...stroke} />
    </>
  ),
  // A page with lines.
  notes: (
    <>
      <path d="M3 1.5h4.5L9.5 3.5v7H3z" {...stroke} />
      <path d="M4.5 5.5h3.5M4.5 7.5h3.5" {...stroke} />
    </>
  ),
  // A spark.
  ask: <path d="M6 1.2 7 5l3.8 1L7 7 6 10.8 5 7 1.2 6 5 5z" {...stroke} />,
  // A crystal, for Obsidian.
  vault: <path d="M6 1 9.8 4.2 8.4 10.5H3.6L2.2 4.2zM6 1 4.8 10.5M6 1l1.2 9.5M2.2 4.2h7.6" {...stroke} />,
  // A list of commands.
  dibs: (
    <>
      <path d="M2 3h1M2 6h1M2 9h1" {...stroke} />
      <path d="M4.8 3h5.2M4.8 6h5.2M4.8 9h5.2" {...stroke} />
    </>
  ),
  // A prompt in a window.
  shell: (
    <>
      <rect x="1.2" y="1.8" width="9.6" height="8.4" rx="1.2" {...stroke} />
      <path d="M3.4 4.6 5 6 3.4 7.4M6 7.6h2.4" {...stroke} />
    </>
  ),
  // Two stacked tiles, for Apple's Shortcuts.
  shortcuts: (
    <>
      <rect x="1.5" y="3.8" width="6.5" height="6.5" rx="1.6" {...stroke} />
      <path d="M4 1.7h5a1.6 1.6 0 0 1 1.6 1.6v5" {...stroke} />
    </>
  ),
  // A calendar page.
  calendar: (
    <>
      <rect x="1.5" y="2.2" width="9" height="8.3" rx="1.2" {...stroke} />
      <path d="M1.5 4.8h9M4 1.2v2M8 1.2v2" {...stroke} />
    </>
  ),
  // A board: a frame of tiles (`boards/`).
  boards: (
    <>
      <rect x="1.5" y="1.5" width="9" height="9" rx="1.2" {...stroke} />
      <path d="M1.5 5h9M5 5v5.5" {...stroke} />
    </>
  ),
  // A semicolon in a box — the snippets' door (`snippets/`).
  snippets: (
    <>
      <rect x="1.5" y="1.5" width="9" height="9" rx="1.6" {...stroke} />
      <path d="M6 4.1v.2M6.2 7.2c0 .9-.4 1.6-1 1.9" {...stroke} />
    </>
  ),
  // A gear: System Settings (`@settings`).
  settings: (
    <>
      <circle cx="6" cy="6" r="1.8" {...stroke} />
      <path d="M6 1.2v1.6M6 9.2v1.6M1.2 6h1.6M9.2 6h1.6M2.6 2.6l1.1 1.1M8.3 8.3l1.1 1.1M2.6 9.4l1.1-1.1M8.3 3.7l1.1-1.1" {...stroke} />
    </>
  ),
};
