/**
 * What the on-device status draws besides Rust's own words — the decisions, without a DOM.
 *
 * The headline and the sentence under it are Rust's (`OnDeviceStatus.title`, `.detail`), drawn as
 * sent, so the tour, Settings › Ask and Ask's off card cannot drift into three versions of one
 * fact. What is decided here is only what the webview adds: the button that opens System
 * Settings, and the ways out when Apple's model cannot answer.
 *
 * ## The ways out
 *
 * The plan for 0.3.0 (owner, 2026-10-28): on a Mac where the model cannot run — Intel, macOS 13–25 —
 * or while it is still downloading, Ask offers the other ways to an answer: your own API key, a
 * model of your own on this Mac (Ollama), or nothing at all. They are drawn as where to go, not as
 * buttons: none of the three screens that show this can open Settings › Ask from inside itself
 * (the tour and the off card are drawn by hosts with their own doors), and a button that could
 * only refuse is §1.1's dead control.
 *
 * Not for Apple Intelligence switched off: there the way is the button, and the detail already
 * names the other two in one breath.
 */
import type { OnDeviceStatus } from './types';

export interface WayOut {
  readonly id: 'key' | 'local' | 'skip';
  readonly title: string;
  readonly where: string;
}

const WAYS_OUT: readonly WayOut[] = [
  { id: 'key', title: 'Add an API key', where: 'Settings › Ask — Anthropic, OpenAI, Google or Amazon Bedrock.' },
  { id: 'local', title: 'Use a model on this Mac', where: 'Run Ollama, then choose OpenAI-compatible in Settings › Ask.' },
  { id: 'skip', title: 'Or skip it', where: 'Everything else in Dibs works without Ask.' },
];

/** The ways out to draw under the status — see the module comment. */
export function waysOut(status: OnDeviceStatus): readonly WayOut[] {
  return status.state === 'unsupported' || status.state === 'downloading' ? WAYS_OUT : [];
}


/** The least a notice stays: more than twice a confirmation's 2.5 s, because it comes once. */
export const NOTICE_MIN_MS = 6_000;

/** A reading pace well under an average adult's, so the slow reader is the one it is timed for. */
const MS_PER_WORD = 350;

/**
 * How long the one-time "Ask is on now…" notice stays on screen. Rust hands it over once, ever,
 * so a toast that left on a confirmation's 2.5 s took three sentences away before most people had
 * read them — with no second chance. A floor, and a little more for each word over it.
 */
export function noticeDurationMs(message: string): number {
  const words = message.trim() === '' ? 0 : message.trim().split(/\s+/).length;
  return Math.max(NOTICE_MIN_MS, 1_500 + words * MS_PER_WORD);
}
