/**
 * Turning a `StackState` into words and numbers.
 *
 * Presentation, kept out of the component for the usual reason: "2 of 3 pasted"
 * is a sentence with an off-by-one in it, and an off-by-one in a sentence is
 * invisible in a screenshot review and obvious in an assertion.
 *
 * The state machine itself lives in `src-tauri/src/stacks.rs`. Nothing here
 * decides a transition — if you find yourself wanting to, the rule belongs in
 * Rust, where it is already tested.
 */
import type { ActionResult, StackEffect, StackPhase, StackState, ToastVariant } from './types';

export interface StackView {
  readonly phase: StackPhase;
  /** Ids `⌘⇧V` has not pasted yet, in the order it will. */
  readonly pending: readonly string[];
  /** Ids already pasted this drain. Kept so the bar can grey them out. */
  readonly drained: readonly string[];
  readonly pendingCount: number;
  readonly drainedCount: number;
  /** The id the next `⌘⇧V` will paste, or `null`. */
  readonly nextId: string | null;
  /** Whether the stack bar should be on screen at all. */
  readonly visible: boolean;
  /** One short line: `'3 marked'`, `'1 of 3 pasted'`. */
  readonly label: string;
}

const IDLE_VIEW: StackView = {
  phase: 'idle',
  pending: [],
  drained: [],
  pendingCount: 0,
  drainedCount: 0,
  nextId: null,
  visible: false,
  label: '',
};

export function stackView(state: StackState): StackView {
  switch (state.phase) {
    case 'idle':
      return IDLE_VIEW;

    case 'marking': {
      const pending = state.items;
      return {
        phase: 'marking',
        pending,
        drained: [],
        pendingCount: pending.length,
        drainedCount: 0,
        nextId: pending[0] ?? null,
        visible: true,
        label: `${pending.length} marked`,
      };
    }

    case 'draining': {
      const drained = state.items.slice(0, state.next);
      const pending = state.items.slice(state.next);
      return {
        phase: 'draining',
        pending,
        drained,
        pendingCount: pending.length,
        drainedCount: drained.length,
        nextId: pending[0] ?? null,
        visible: true,
        // Counts pasted rather than remaining: the user is watching a queue
        // empty, and "1 of 3" answers "where am I" without arithmetic.
        label: `${drained.length} of ${state.items.length} pasted`,
      };
    }
  }
}

/**
 * The 1-based badge a row draws, or `null` for a clip that is not pending.
 *
 * Pending only, deliberately: an already-pasted clip keeping its number would
 * imply it is still queued, and the number the user cares about is "how many
 * more ⌘⇧V until this one".
 */
export function stackBadge(state: StackState, clipId: string): number | null {
  const view = stackView(state);
  const at = view.pending.indexOf(clipId);
  return at === -1 ? null : at + 1;
}

export interface EffectMessageOptions {
  /**
   * `behavior.pasteAutomatically`. When off, running an action or draining a
   * stack only writes the clipboard, and saying "Pasted" would be a lie the user
   * discovers by looking at an unchanged text field.
   */
  readonly pastes: boolean;
  /** Formatted accelerator for the drain key, e.g. `'⌘⇧V'`. */
  readonly nextLabel: string;
}

export interface ToastMessage {
  readonly message: string;
  readonly variant: ToastVariant;
}

/**
 * What to tell the user about a stack event, or `null` when the honest answer is
 * nothing.
 *
 * `nothing` returns `null` rather than an apologetic toast: `⌘⇧V` with no stack
 * is a key press for a feature the user has not started using yet, and a toast
 * explaining that would fire on every stray keystroke.
 */
export function describeEffect(effect: StackEffect, options: EffectMessageOptions): ToastMessage | null {
  const verb = options.pastes ? 'Pasted' : 'Copied';

  switch (effect.type) {
    case 'nothing':
      return null;

    case 'marked':
      return { message: `Marked — ${plural(effect.position, 'item')} in the stack.`, variant: 'info' };

    case 'unmarked':
      return { message: 'Unmarked.', variant: 'info' };

    case 'paste':
      return {
        message:
          effect.remaining > 0
            ? `${verb}. ${effect.remaining} to go — ${options.nextLabel} for the next.`
            : `${verb} the last item. Stack empty.`,
        variant: 'info',
      };

    case 'join':
      return { message: `${verb} ${plural(effect.ids.length, 'item')} joined.`, variant: 'info' };

    case 'cleared':
      // Nothing was marked, so nothing was lost — saying so would be noise.
      return effect.was === 0
        ? null
        : { message: `Stack cleared — ${plural(effect.was, 'item')} dropped.`, variant: 'info' };
  }
}

/**
 * What to tell the user about an action's result.
 *
 * `ActionResult` is a frozen contract (§5.2) and Rust is its source of truth:
 * `replaceClip`, `newClip`, `toast`, `close`, `none`, and **no `pushList`** — the
 * TypeScript sketch in the spec shows one, the Rust enum does not have it, and
 * this switch is exhaustive over the generated type so adding one upstream would
 * be a compile error here rather than a silently ignored result.
 */
export function describeResult(result: ActionResult, _title: string): ToastMessage | null {
  switch (result.type) {
    case 'replaceClip':
    case 'newClip':
      // `run_action` normally converts both to a four-way delivery toast in Rust. Keep the frozen
      // wire variants truthful if another caller returns one directly.
      return { message: 'Copied and kept in your history.', variant: 'info' };
    case 'toast':
      // The action wrote its own message; do not editorialise it.
      return { message: result.message, variant: result.variant };
    case 'reveal':
    // A view is about to open, and the view *is* the feedback. A toast over a
    // full-size image would be an interruption announcing the thing you can see.
    case 'close':
    case 'none':
      return null;
  }
}

function plural(n: number, noun: string): string {
  return `${n} ${noun}${n === 1 ? '' : 's'}`;
}
