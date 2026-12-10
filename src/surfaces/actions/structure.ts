/**
 * "Paste table as…" — the formats, and the views that name them.
 *
 * Rust owns everything that decides: whether a clip is a table (`actions::structure::detect`),
 * what it converts to, and the paste itself (`ipc::commands::paste_structure`, which converts
 * again from the clip rather than taking text from here). This module is only the vocabulary
 * the panel needs to draw the choice — and it is pure, so the choice is a table of assertions.
 *
 * ## The views
 *
 * The paste verbs answer `ActionResult::Reveal` with `structure` (the preview, on the last
 * format used) or `structure:<format>` (on that one). They are the panel's own views: it draws
 * the preview in place of its list rather than handing them to the host, because the preview
 * *is* the next step of the verb and ⎋ goes back to the verbs.
 */

export type StructureFormat = 'markdown' | 'csv' | 'tsv' | 'json' | 'jsonStrings' | 'aligned';

export interface StructureFormatInfo {
  readonly format: StructureFormat;
  /** The tab's label. Short: six of them share one row. */
  readonly label: string;
  /** The verb that copies the table in this format as a new clip — `structure.copy*`. */
  readonly copyVerb: string;
}

const MARKDOWN: StructureFormatInfo = { format: 'markdown', label: 'Markdown', copyVerb: 'structure.copyMarkdown' };

/**
 * The verb whose `applies_to` decides whether a clip is a table — what ⌥↵ asks Rust before it
 * opens the preview, so the chord respects the same judgement the → panel does.
 */
export const PASTE_AS_VERB = 'structure.pasteAs';

/** Every format, in the order Rust's `Format::ALL` offers them. */
export const STRUCTURE_FORMATS: readonly StructureFormatInfo[] = [
  MARKDOWN,
  { format: 'csv', label: 'CSV', copyVerb: 'structure.copyCsv' },
  { format: 'tsv', label: 'TSV', copyVerb: 'structure.copyTsv' },
  { format: 'json', label: 'JSON', copyVerb: 'structure.copyJson' },
  { format: 'jsonStrings', label: 'JSON (text)', copyVerb: 'structure.copyJsonStrings' },
  { format: 'aligned', label: 'Columns', copyVerb: 'structure.copyAligned' },
];

/**
 * The format a view opens on: `'markdown'` for `structure:markdown`, `null` for plain
 * `structure` (the caller's choice — the last one used), and `undefined` for a view that is
 * not this module's, which the panel hands on to its host.
 *
 * An unknown suffix is `null` rather than `undefined`: a backend one version ahead may name a
 * format this build cannot draw, and the preview opening on a format it *can* draw is a better
 * answer than the view vanishing.
 */
export function structureView(view: string): StructureFormat | null | undefined {
  if (view === 'structure') return null;
  if (!view.startsWith('structure:')) return undefined;
  const name = view.slice('structure:'.length);
  return STRUCTURE_FORMATS.find((f) => f.format === name)?.format ?? null;
}

/** The format `delta` steps from `format`, wrapping — what ← and → do. */
export function stepFormat(format: StructureFormat, delta: number): StructureFormat {
  const at = STRUCTURE_FORMATS.findIndex((f) => f.format === format);
  const n = STRUCTURE_FORMATS.length;
  return (STRUCTURE_FORMATS[(((at + delta) % n) + n) % n] ?? MARKDOWN).format;
}

export function formatInfo(format: StructureFormat): StructureFormatInfo {
  return STRUCTURE_FORMATS.find((f) => f.format === format) ?? MARKDOWN;
}

/** What Rust says the table was read from (`detect::Source::as_str`), as a phrase. */
const SOURCES: Readonly<Record<string, string>> = {
  tsv: 'tab-separated text',
  csv: 'CSV',
  semicolon: 'semicolon-separated text',
  markdown: 'a Markdown table',
  pipe: 'a bordered table',
  aligned: 'aligned columns',
  html: 'the copied web table',
  json: 'JSON',
  image: 'an image',
};

/** "12 rows × 3 columns, from CSV" — the shape line over the preview. */
export function describeShape(rows: number, columns: number, source: string): string {
  const plural = (n: number, noun: string) => `${n} ${noun}${n === 1 ? '' : 's'}`;
  const from = SOURCES[source];
  return `${plural(rows, 'row')} × ${plural(columns, 'column')}${from ? `, from ${from}` : ''}`;
}

/**
 * The format the plain `structure` view opens on: the one last pasted in this session, so a
 * user who pastes CSV every time is not walked past Markdown every time. Not persisted —
 * a preference would need a schema entry, and a session's habit is enough to save the step.
 */
let lastPasted: StructureFormat = 'markdown';

export function lastStructureFormat(): StructureFormat {
  return lastPasted;
}

export function rememberStructureFormat(format: StructureFormat): void {
  lastPasted = format;
}
