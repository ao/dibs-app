/**
 * A Gherkin reader for exactly the subset this repo writes, and it refuses
 * everything else.
 *
 * Why not `@cucumber/cucumber`: that is a second *test runner* — its own CLI,
 * its own reporter, its own worker model — and the three things
 * `40-validation/strategy.md` §7 asks for are the three things its defaults get
 * wrong. §7.7 wants `@pending-harness`, `@pending-fixture` and `@fails-today`
 * reported separately from a pass; §7.8 wants `@fails-today` *asserted to fail*;
 * §7.13 wants an undefined step to be a hard error rather than a printed
 * snippet. Bending a runner away from all three costs more than 200 lines of
 * parser, and the parser cannot drift from the runner because it is the runner.
 *
 * The subset: `Feature`, `Rule`, `Background`, `Scenario`, the five step
 * keywords, tag lines, `|` tables, `#` comments and continuation lines. A
 * construct outside it (`Scenario Outline`, `Examples`, doc strings) throws at
 * parse time and names itself, because a feature file that half-parses is worse
 * than one that does not parse: the half that was dropped still reads as
 * covered.
 */
import { readFileSync } from 'node:fs';

export interface Step {
  /** `Given` | `When` | `Then`, after `And`/`But` have been resolved. */
  readonly keyword: 'Given' | 'When' | 'Then';
  /** The keyword as written, kept for the report so `And` still reads as `And`. */
  readonly written: string;
  readonly text: string;
  readonly table: readonly (readonly string[])[] | undefined;
  readonly line: number;
}

export interface Scenario {
  readonly name: string;
  /** Feature + Rule + Scenario tags, deduplicated. */
  readonly tags: readonly string[];
  /** The enclosing `Rule`'s `Background` steps, already prepended. */
  readonly steps: readonly Step[];
  /** Comment lines inside the scenario, used to enforce that a pending tag names its blocker. */
  readonly comments: readonly string[];
  readonly line: number;
  readonly rule: string | undefined;
}

/**
 * A declared capture, read from a `### capture:` comment block.
 *
 * Sixteen fields, listed in `captures.ts`. This comment used to say seventeen —
 * "the template's fifteen plus two" — which was wrong by one, because the
 * template's fifteen included a `textSize` the harness has never accepted and
 * that silently closes a block. `caret` is policy §9; `clock` is policy §3.11,
 * added there after this parser had been enforcing it for a while.
 */
export interface CaptureDecl {
  readonly name: string;
  readonly fields: ReadonlyMap<string, string>;
  readonly line: number;
}

export interface Feature {
  readonly path: string;
  readonly name: string;
  readonly tags: readonly string[];
  readonly scenarios: readonly Scenario[];
  readonly captures: ReadonlyMap<string, CaptureDecl>;
}

const KEYWORDS = ['Given', 'When', 'Then', 'And', 'But'] as const;
const SECTIONS = ['Feature:', 'Rule:', 'Background:', 'Scenario:'] as const;
const REFUSED = ['Scenario Outline:', 'Scenario Template:', 'Examples:', 'Example:', '"""', '```'] as const;

function stepKeyword(word: string): (typeof KEYWORDS)[number] | null {
  return (KEYWORDS as readonly string[]).includes(word) ? (word as (typeof KEYWORDS)[number]) : null;
}

function splitRow(line: string): string[] {
  // `| a | b |` → ['a','b']. Leading and trailing pipes only; no escaping,
  // because no fixture needs one and a half-supported escape is a trap.
  const inner = line.trim().replace(/^\|/, '').replace(/\|$/, '');
  return inner.split('|').map((cell) => cell.trim());
}

export function parseFeature(path: string): Feature {
  const lines = readFileSync(path, 'utf8').split('\n');

  let featureName = '';
  let featureTags: string[] = [];
  let pendingTags: string[] = [];

  let ruleName: string | undefined;
  let ruleTags: string[] = [];
  let background: Step[] = [];

  const scenarios: Scenario[] = [];
  const captures = new Map<string, CaptureDecl>();

  // Where the steps being read are going: the current Background, the current
  // Scenario, or nowhere.
  let sink: 'background' | 'scenario' | null = null;
  let current: { name: string; tags: string[]; steps: Step[]; comments: string[]; line: number } | null = null;
  let lastStep: Step | null = null;
  let lastKeyword: 'Given' | 'When' | 'Then' = 'Given';

  // The capture block being accumulated from `# ` comment lines.
  let capture: { name: string; fields: Map<string, string>; line: number } | null = null;

  const fail = (n: number, message: string): never => {
    throw new Error(`${path}:${n + 1} ${message}`);
  };

  const closeScenario = (): void => {
    if (current === null) return;
    scenarios.push({
      name: current.name,
      tags: [...new Set([...featureTags, ...ruleTags, ...current.tags])],
      steps: [...background, ...current.steps],
      comments: current.comments,
      line: current.line,
      rule: ruleName,
    });
    current = null;
  };

  lines.forEach((raw, n) => {
    const line = raw.trim();

    // ── comments, which is also where capture blocks live ──────────────────
    if (line.startsWith('#')) {
      const body = line.replace(/^#\s?/, '');
      const opens = /^###\s*capture:\s*(\S+)\s*$/.exec(body);
      if (opens !== null) {
        if (capture !== null) fail(n, `capture "${capture.name}" was never closed by a blank comment line`);
        capture = { name: opens[1]!, fields: new Map(), line: n + 1 };
        if (captures.has(capture.name)) fail(n, `capture "${capture.name}" is declared twice`);
        captures.set(capture.name, { name: capture.name, fields: capture.fields, line: capture.line });
        return;
      }
      if (capture !== null) {
        const field = /^\s{2,}([a-z][a-z-]*(?: [a-z]+)?):\s*(.*)$/.exec(body);
        if (field !== null) {
          capture.fields.set(field[1]!, field[2]!.trim());
          return;
        }
        // Anything else ends the block. A continuation of the previous field is
        // allowed so a long `not-proof-of` can wrap.
        const cont = /^\s{6,}(\S.*)$/.exec(body);
        const keys = [...capture.fields.keys()];
        const lastKey = keys[keys.length - 1];
        if (cont !== null && lastKey !== undefined) {
          capture.fields.set(lastKey, `${capture.fields.get(lastKey)!} ${cont[1]!.trim()}`);
          return;
        }
        capture = null;
      }
      if (current !== null) current.comments.push(body);
      return;
    }
    capture = null;

    if (line === '') return;

    for (const refused of REFUSED) {
      if (line.startsWith(refused)) {
        fail(n, `"${refused}" is outside the supported Gherkin subset (features/_support/gherkin.ts)`);
      }
    }

    // ── tags ───────────────────────────────────────────────────────────────
    if (line.startsWith('@')) {
      if (!/^(@[A-Za-z0-9:_-]+\s*)+$/.test(line)) fail(n, `malformed tag line: ${line}`);
      pendingTags.push(...line.split(/\s+/));
      return;
    }

    // ── sections ───────────────────────────────────────────────────────────
    if (line.startsWith('Feature:')) {
      closeScenario();
      featureName = line.slice('Feature:'.length).trim();
      featureTags = pendingTags;
      pendingTags = [];
      sink = null;
      return;
    }
    if (line.startsWith('Rule:')) {
      closeScenario();
      ruleName = line.slice('Rule:'.length).trim();
      ruleTags = pendingTags;
      pendingTags = [];
      // A new Rule drops the previous Rule's Background, which is what Gherkin
      // means and is also the only reading that keeps one file's two Rules from
      // silently sharing fixture state.
      background = [];
      sink = null;
      return;
    }
    if (line.startsWith('Background:')) {
      closeScenario();
      if (pendingTags.length > 0) fail(n, 'a Background cannot carry tags');
      background = [];
      sink = 'background';
      lastKeyword = 'Given';
      lastStep = null;
      return;
    }
    if (line.startsWith('Scenario:')) {
      closeScenario();
      current = {
        name: line.slice('Scenario:'.length).trim(),
        tags: pendingTags,
        steps: [],
        comments: [],
        line: n + 1,
      };
      pendingTags = [];
      sink = 'scenario';
      lastKeyword = 'Given';
      lastStep = null;
      return;
    }

    // ── tables ─────────────────────────────────────────────────────────────
    if (line.startsWith('|')) {
      if (lastStep === null) fail(n, 'a table with no step above it');
      const rows = [...(lastStep.table ?? []), splitRow(line)];
      const replaced: Step = { ...lastStep, table: rows };
      const target = sink === 'background' ? background : current!.steps;
      target[target.length - 1] = replaced;
      lastStep = replaced;
      return;
    }

    // ── steps, and their continuation lines ────────────────────────────────
    const word = line.split(/\s+/)[0]!;
    const keyword = stepKeyword(word);
    if (keyword === null) {
      // Free text directly under `Feature:` or `Rule:` is the description
      // Gherkin allows there, and it is where these files say what the
      // capability is for. Nothing reads it; dropping it is correct.
      if (sink === null) return;
      // A wrapped step. Only legal directly under one, and only when the line
      // was indented in the source — an unindented stray line is a typo, and
      // appending it silently is how a step grows an argument nobody wrote.
      if (lastStep === null || !/^\s/.test(raw)) {
        fail(n, `expected a step keyword, a section or a tag: ${line}`);
      }
      const joined: Step = { ...lastStep, text: `${lastStep!.text} ${line}` };
      const target = sink === 'background' ? background : current!.steps;
      target[target.length - 1] = joined;
      lastStep = joined;
      return;
    }
    if (sink === null) fail(n, 'a step outside a Background or a Scenario');
    const resolved = keyword === 'And' || keyword === 'But' ? lastKeyword : keyword;
    lastKeyword = resolved;
    const step: Step = {
      keyword: resolved,
      written: keyword,
      text: line.slice(word.length).trim(),
      table: undefined,
      line: n + 1,
    };
    (sink === 'background' ? background : current!.steps).push(step);
    lastStep = step;
  });

  closeScenario();
  if (featureName === '') throw new Error(`${path}: no Feature: line`);
  return { path, name: featureName, tags: featureTags, scenarios, captures };
}
