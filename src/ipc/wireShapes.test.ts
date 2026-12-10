/**
 * Every double answers in the shape Rust sends.
 *
 * The answers below have no generated TypeScript type: `src/surfaces/ask/types.ts` declares
 * them by hand, and each double in this repo answers them by hand too. Nothing compared any of
 * it with Rust, so the three could agree with each other and not with the binary — and did,
 * twice. `get_conversation` answers `{ conversation, messages }` while the type and every double
 * but one said a flat `Conversation`, so a resumed thread's `id` was `undefined` in the app and
 * its next question forked a new conversation; a selection command answered a bare string while
 * they said an object, so the first real selection blanked the window. Every test passed.
 *
 * `src/fixtures/wire-shapes.json` is what Rust's answers *look like* — every object's keys,
 * every array's element, every scalar's type — written by `export_wire_shapes_fixture` in
 * `ipc/commands.rs` through the commands' own code paths. This holds each double to it: a
 * missing or extra key, a nesting difference or a string where Rust sends an object fails here,
 * by name. A `null` on either side passes, because an `Option` is allowed to be absent — which is
 * why each double is set up so that no command answers `null`, and one that does fails as
 * "nothing was checked" rather than passing.
 *
 * From 0.3.0 that includes Ask's three new answers: `ask_on_device_status`, `ask_selection` and
 * `ask_verb` (its `started: true` shape), whose casing (`appName`, `canOpenSettings`,
 * `sourceLabel`) is exactly the kind of drift a hand-written double hides.
 */
import { describe, expect, it } from 'vitest';
import shapes from '../fixtures/wire-shapes.json';
import { ASK_DEV_COMMANDS } from '../surfaces/ask/askIpc';
import { devInvoke } from '../surfaces/ask/devBackend';
import { ARCHIVED, ON_DEVICE_AI_OFF, PROMPTS, RECENTS, VERB_SUMMARY, askSelectionOf } from '../surfaces/ask/testing';
import { fake, invoke as clipboardDouble, makeClip, resetFake } from '../surfaces/clipboard/testing';
import { __resetMock, __setAskSelection, mockInvoke } from './mock';

type Shape = string | Shape[] | { [key: string]: Shape };

/** The commands whose answers are checked: the ones whose TypeScript type is hand-written. */
const COMMANDS = [
  'ask_on_device_status',
  'ask_selection',
  'ask_verb',
  'get_conversation',
  'list_conversations',
  'list_saved_prompts',
] as const;
type Command = (typeof COMMANDS)[number];

/** As `wire_shape` in Rust, so a double's answer reads in the fixture's vocabulary. */
function shapeOf(value: unknown): Shape {
  if (value === null || value === undefined) return 'null';
  if (Array.isArray(value)) {
    const merged = value.map(shapeOf).reduce<Shape | undefined>(
      (acc, next) => (acc === undefined ? next : merge(acc, next)),
      undefined,
    );
    return merged === undefined ? [] : [merged];
  }
  if (typeof value === 'object') {
    return Object.fromEntries(Object.entries(value).map(([key, field]) => [key, shapeOf(field)]));
  }
  return typeof value;
}

function merge(a: Shape, b: Shape): Shape {
  if (a === 'null') return b;
  if (b === 'null') return a;
  if (isObject(a) && isObject(b)) {
    const out: { [key: string]: Shape } = { ...a };
    for (const [key, shape] of Object.entries(b)) out[key] = key in out ? merge(out[key]!, shape) : shape;
    return out;
  }
  return a;
}

function isObject(shape: Shape): shape is { [key: string]: Shape } {
  return typeof shape === 'object' && !Array.isArray(shape);
}

/** Where `actual` differs from `expected`, as readable paths — empty when it conforms. */
function differences(actual: Shape, expected: Shape, path: string): string[] {
  if (expected === 'null' || actual === 'null') return [];
  if (Array.isArray(expected)) {
    if (!Array.isArray(actual)) return [`${path}: Rust sends an array, the double ${sent(actual)}`];
    if (expected.length === 0 || actual.length === 0) return [];
    return differences(actual[0]!, expected[0]!, `${path}[]`);
  }
  if (isObject(expected)) {
    if (!isObject(actual)) return [`${path}: Rust sends an object, the double ${sent(actual)}`];
    const found: string[] = [];
    for (const key of Object.keys(expected)) {
      if (!(key in actual)) found.push(`${path}.${key}: Rust sends it, the double does not`);
      else found.push(...differences(actual[key]!, expected[key]!, `${path}.${key}`));
    }
    for (const key of Object.keys(actual)) {
      if (!(key in expected)) found.push(`${path}.${key}: the double sends it, Rust does not`);
    }
    return found;
  }
  return actual === expected ? [] : [`${path}: Rust sends a ${expected}, the double ${sent(actual)}`];
}

/** What a double sent, for a message. */
function sent(shape: Shape): string {
  if (Array.isArray(shape)) return 'sends an array';
  if (isObject(shape)) return 'sends an object';
  return `sends a ${shape}`;
}

const RUST = shapes as unknown as Record<Command, Shape>;

/** A verb's arguments, as `useFieldAsk.runVerb` sends them, on a clip the double holds. */
function verbArgs(clipId: string): Record<string, unknown> {
  return {
    conversationId: 'conv-wire',
    turnId: 'turn-wire',
    verb: 'summarise',
    source: { kind: 'clip', id: clipId },
    provider: 'anthropic',
    model: 'claude-opus-5',
    target: null,
  };
}

/** Each double, asked for each command with whatever state it needs to answer with something. */
const DOUBLES: Record<string, () => Promise<Record<Command, unknown>>> = {
  /** `src/surfaces/clipboard/testing.ts`, which the hub's tests run against. */
  'the clipboard surface’s test double': async () => {
    resetFake();
    fake.settings = { 'ai.enabled': true };
    fake.selection = askSelectionOf('the selected words', 'Safari');
    fake.onDevice = ON_DEVICE_AI_OFF;
    fake.clips = [makeClip({ id: 'wire-clip', previewText: 'a paragraph to summarise' })];
    fake.conversations = [RECENTS[0]!];
    return {
      ask_on_device_status: await clipboardDouble('ask_on_device_status', { takeNotice: false }),
      ask_selection: await clipboardDouble('ask_selection', { fresh: true }),
      ask_verb: await clipboardDouble('ask_verb', verbArgs('wire-clip')),
      get_conversation: await clipboardDouble('get_conversation', { id: RECENTS[0]!.id }),
      list_conversations: await clipboardDouble('list_conversations', { query: '', limit: 20 }),
      list_saved_prompts: await clipboardDouble('list_saved_prompts'),
    };
  },
  /** `src/ipc/mock.ts`, the `npm run dev:web` backend. */
  'the browser mock': async () => {
    __resetMock();
    await mockInvoke('set_setting', { key: 'ai.enabled', value: true });
    __setAskSelection({ text: 'the selected words', appName: 'Safari' });
    const [clip] = await mockInvoke<{ id: string }[]>('list_clips', { query: '', mode: 'fuzzy', sort: 'firstCopiedAt', limit: 1 });
    const listed = await mockInvoke<{ id: string }[]>('list_conversations', { query: '', limit: 20 });
    const answered = {
      ask_on_device_status: await mockInvoke('ask_on_device_status', { takeNotice: false }),
      ask_selection: await mockInvoke('ask_selection', { fresh: true }),
      ask_verb: await mockInvoke('ask_verb', verbArgs(clip!.id)),
      get_conversation: await mockInvoke('get_conversation', { id: listed[0]!.id }),
      list_conversations: listed,
      list_saved_prompts: await mockInvoke('list_saved_prompts'),
    };
    // The verb streams on timers; nothing of it may land in a later test.
    __resetMock();
    return answered;
  },
  /**
   * What `dev:web` answers: the Ask dev backend for the commands `askIpc` routes to it
   * (`ASK_DEV_COMMANDS`), and `src/ipc/mock.ts` for the rest — the same split the app makes, so a
   * command moved to the dev backend without an answer of the right shape fails here.
   */
  'dev:web (the Ask dev backend, and the mock behind it)': async () => {
    __resetMock();
    await mockInvoke('set_setting', { key: 'ai.enabled', value: true });
    __setAskSelection({ text: 'the selected words', appName: 'Safari' });
    const devWeb = (cmd: string, args: Record<string, unknown> = {}) =>
      ASK_DEV_COMMANDS.has(cmd) ? devInvoke(cmd, args) : mockInvoke(cmd, args);
    const [clip] = await mockInvoke<{ id: string }[]>('list_clips', { query: '', mode: 'fuzzy', sort: 'firstCopiedAt', limit: 1 });
    const listed = (await devWeb('list_conversations', { query: '', limit: 20 })) as { id: string }[];
    const answered = {
      ask_on_device_status: await devWeb('ask_on_device_status', { takeNotice: false }),
      ask_selection: await devWeb('ask_selection', { fresh: true }),
      ask_verb: await devWeb('ask_verb', verbArgs(clip!.id)),
      get_conversation: await devWeb('get_conversation', { id: listed[0]!.id }),
      list_conversations: listed,
      list_saved_prompts: await devWeb('list_saved_prompts', {}),
    };
    __resetMock();
    return answered;
  },
  /** `src/surfaces/ask/testing.ts`, which `AskSurface.test.tsx`, `useAsk.test.ts` and `OnDeviceStatus.test.tsx` answer with. */
  'the Ask surface’s test fixtures': async () => ({
    ask_on_device_status: ON_DEVICE_AI_OFF,
    ask_selection: askSelectionOf('The selected paragraph.', 'Safari'),
    ask_verb: VERB_SUMMARY,
    get_conversation: ARCHIVED,
    list_conversations: RECENTS,
    list_saved_prompts: PROMPTS,
  }),
};

describe('the answers Ask reads, from every double', () => {
  it('has a shape from Rust for every command checked', () => {
    for (const command of COMMANDS) expect(RUST[command], command).toBeDefined();
  });

  for (const [name, answers] of Object.entries(DOUBLES)) {
    it(`come from ${name} in the shape Rust sends`, async () => {
      const answered = await answers();
      const found = COMMANDS.flatMap((command) => {
        // An answer of `null` would pass for anything: the setup above is wrong, not the double,
        // and saying so beats a vacuous pass.
        if (answered[command] === null || answered[command] === undefined) {
          return [`${command}: the double answered null, so nothing was checked`];
        }
        return differences(shapeOf(answered[command]), RUST[command], command);
      });
      expect(found).toEqual([]);
    });
  }
});
