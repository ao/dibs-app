/**
 * Test doubles for the ⌘K panel.
 *
 * Not a `*.test.ts` file, so vitest does not collect it. It builds the fixtures
 * the pure tests rank and the component tests render — deliberately tiny sets, so
 * what a test is asserting stays visible instead of being buried in a registry of
 * twenty-odd real actions.
 *
 * The IPC boundary is stubbed with `vi.mock` in the component test rather than
 * reimplemented here: `src/ipc/mock.ts` stays the harness for `npm run dev:web`,
 * and a second behavioural fake is a second thing to keep true.
 */
import type { ActionDescriptor, ActionUsage, Clip, ClipKind } from './types';

let seq = 0;

/** An `ActionDescriptor` with plausible defaults. */
export function makeAction(partial: Partial<ActionDescriptor> = {}): ActionDescriptor {
  seq += 1;
  return {
    id: partial.id ?? `test.action${seq}`,
    title: partial.title ?? `Action ${seq}`,
    subtitle: partial.subtitle ?? null,
    icon: partial.icon ?? null,
    kind: partial.kind ?? 'clip',
    needs: partial.needs ?? null,
    appliesToKinds: partial.appliesToKinds ?? null,
    keywords: partial.keywords ?? null,
    // `false` rather than `null`, so a fixture that does not mention it is explicitly
    // harmless: the confirmation step is easy to test into existence by accident and
    // hard to notice the absence of.
    destructive: partial.destructive ?? false,
  };
}

/**
 * A `Clip` with realistic defaults.
 *
 * Duplicated from `clipboard/testing.ts` on purpose: importing another stream's
 * test helper would make this surface's tests fail when theirs changed shape,
 * and only two fields matter here — `kind` (which drives applicability) and
 * `previewText` (which the noun chip shows).
 */
export function makeClip(partial: Partial<Clip> = {}): Clip {
  seq += 1;
  const text = partial.previewText ?? `clip ${seq}`;
  return {
    id: partial.id ?? `clip-${seq}`,
    kind: partial.kind ?? 'text',
    hash: partial.hash ?? `hash-${seq}`,
    previewText: text,
    flavors: partial.flavors ?? [
      // `byteSize` is `bigint` in the generated contract but arrives from JSON as
      // a number; the cast keeps the fixture honest about what the wire does.
      { uti: 'public.utf8-plain-text', byteSize: text.length as unknown as bigint, inline: true },
    ],
    source: partial.source ?? { bundleId: 'com.apple.Terminal', appName: 'Terminal' },
    firstCopiedAt: partial.firstCopiedAt ?? '2026-09-10T10:00:00.000Z',
    lastCopiedAt: partial.lastCopiedAt ?? '2026-09-14T10:00:00.000Z',
    copyCount: partial.copyCount ?? 1,
    pinned: partial.pinned ?? false,
    pinAlias: partial.pinAlias ?? null,
    meta: partial.meta ?? {},
  };
}

/** A usage record, `daysAgo` before `now`. */
export function makeUsage(
  actionId: string,
  clipKind: ClipKind | null,
  uses: number,
  daysAgo: number,
  now: number,
): ActionUsage {
  return {
    actionId,
    clipKind,
    uses,
    lastUsedAt: new Date(now - daysAgo * 86_400_000).toISOString(),
  };
}

/** A fixed instant, so decay maths in a test is arithmetic rather than a clock. */
export const NOW = Date.parse('2026-09-15T12:00:00.000Z');
