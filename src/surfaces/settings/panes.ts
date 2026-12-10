/**
 * The two screens in Settings that are not lists of preferences.
 *
 * Everything else in this surface is a loop over `get_settings_schema` — appending a
 * preference in `schema.rs` makes it appear here with no edit to any component. Tour
 * and Permissions cannot be that, because neither is a *value*: one is a sequence of
 * things to try, and the other is a live report about the operating system with two
 * buttons that leave the app.
 *
 * They still belong in this surface rather than in windows of their own. Both answer
 * "why isn't this working", which is what a person opens Settings to find out.
 *
 * ## Why they are first in the sidebar
 *
 * Tour, then Permissions, then the schema's own sections. On a first run those are
 * the two that matter and no preference does: without Accessibility, Dibs can copy
 * but cannot paste for you, which presents as a broken app rather than as a missing
 * switch. The Tour ends by handing you to Permissions, so they read in order.
 */

/** The non-schema panes, in sidebar order. */
export const EXTRA_PANES = ['Tour', 'Permissions'] as const;

export type ExtraPane = (typeof EXTRA_PANES)[number];

/**
 * The `pane` value Rust sends in `surface:shown`, lowercased.
 *
 * Rust says `"tour"`; the sidebar says `"Tour"`. One mapping, here, rather than a
 * `toLowerCase()` at each call site — the section names are user-visible copy and are
 * allowed to change without breaking the wire.
 */
export function paneFromRequest(pane: string | null | undefined): ExtraPane | null {
  if (typeof pane !== 'string') return null;
  const wanted = pane.trim().toLowerCase();
  return EXTRA_PANES.find((candidate) => candidate.toLowerCase() === wanted) ?? null;
}

export function isExtraPane(section: string | null): section is ExtraPane {
  return section !== null && (EXTRA_PANES as readonly string[]).includes(section);
}
