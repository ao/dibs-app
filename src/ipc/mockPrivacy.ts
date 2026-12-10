/**
 * Settings › Privacy's facts in the browser harness: `privacy::facts`, as the generated fixture
 * (`src/fixtures/privacy-facts.json`, written by `export_privacy_facts_fixture`), so the harness
 * states exactly what Rust states and cannot drift from it.
 */
import type { PrivacyFacts } from '@dibs/api';
import facts from '../fixtures/privacy-facts.json';
import { CLIP_LINK } from '../surfaces/ask/links';

/** `privacy_facts`. A copy, so a test that edits it leaves the next one the fixture. */
export function mockPrivacyFacts(): PrivacyFacts {
  return structuredClone(facts) as PrivacyFacts;
}

/** The password manager `bundleId` names, as `capture::secrecy::password_manager` matches: trimmed, case-insensitive. */
export function passwordManagerNamed(bundleId: string | null): string | null {
  const id = bundleId?.trim().toLowerCase();
  if (!id) return null;
  return facts.passwordManagers.find((m) => m.bundleId.toLowerCase() === id)?.name ?? null;
}

/** Every password manager's bundle id: the mock keeps their clips from the verbs that make a synced item, as Rust does. */
export function passwordManagerIds(): string[] {
  return facts.passwordManagers.map((m) => m.bundleId);
}

/** `ai::selection`'s refusals of a saved command's `{selection}`, word for word. */
export const COMMAND_SELECTION_WHILE_PAUSED = 'Dibs does not read a selection while capture is paused.';
export const COMMAND_SELECTION_IN_A_SECURE_FIELD =
  'Dibs does not read a selection in a password field, or while secure keyboard entry is on.';
export const COMMAND_SELECTION_IN_DIBS = 'Dibs does not read a selection in its own windows.';
/**
 * The app's own bundle identifier (`tauri.conf.json`'s, from 0.5.1), whose windows no selection
 * is read from.
 */
export const OWN_BUNDLE_ID = 'com.ataiva.dibs';
/** `command_refused_in`: by the app's name, else its bundle id. */
export function commandSelectionRefusedIn(appName: string | null, bundleId: string | null): string {
  return `Dibs does not read a selection in ${appName?.trim() || bundleId?.trim() || 'that app'}.`;
}

/** Rust's `vault::commands::UNCERTAIN_TO_VAULT`, word for word. */
export const UNCERTAIN_TO_VAULT =
  'This clip came from a password manager or was marked private by its app, or was made from such a clip, so it is never written to your vault, which Ask can read.';

/** Rust's `UNCERTAIN_TO_AI`, word for word. */
export const UNCERTAIN_TO_AI =
  'This clip came from a password manager or was marked private by its app, or was made from such a clip, so it is never sent to an AI provider.';

/**
 * `capture::secrecy::clip_is_uncertain`, for the harness's own clips: from a password manager,
 * marked concealed by its app, or made from either. The harness refuses to send one to a model, as
 * Rust does (AGENTS.md §1.5).
 */
export function uncertainInMock(clip: { source: { bundleId: string | null }; meta: unknown }): boolean {
  const meta = (clip.meta ?? {}) as { markedConcealed?: unknown; derivedFromUncertain?: unknown; derivedFromApps?: unknown };
  if (meta.markedConcealed === true || meta.derivedFromUncertain === true) return true;
  if (passwordManagerNamed(clip.source.bundleId) !== null) return true;
  const from = Array.isArray(meta.derivedFromApps) ? meta.derivedFromApps : [];
  return from.some((id) => typeof id === 'string' && passwordManagerNamed(id) !== null);
}

/** `links.ts`'s clip prefix, as a pattern. */
const CLIP = CLIP_LINK.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');

/** The clips a question handed over ("Ask AI about this"), as `without_handed_clip_links` finds them. */
export function handedClipIds(content: string): string[] {
  const found = [
    ...content.matchAll(new RegExp(`^Context[^\\n]*\\(${CLIP}([A-Za-z0-9-]+)\\):$`, 'gm')),
    ...content.matchAll(new RegExp(`^\\(Quoted above[^\\n]*${CLIP}([A-Za-z0-9-]+)\\)$`, 'gm')),
  ];
  return found.map((m) => m[1]!);
}

/** The clips a question's @-chips attached, as `ipc::commands::attached_clip` reads their headers. */
export function attachedClipIds(content: string): string[] {
  return [...content.matchAll(new RegExp(`^Attached clip “[^\\n]*? \\(${CLIP}([A-Za-z0-9-]+)[,)][^\\n]*:$`, 'gm'))].map((m) => m[1]!);
}
