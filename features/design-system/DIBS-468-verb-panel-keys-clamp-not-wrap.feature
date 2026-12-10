# DIBS-468 #10, in a browser, with a real composition.
#
# Spec: ../../../dibs-spec/30-capabilities/design-system/DIBS-468-verb-panel-keys-clamp-not-wrap.md
#
# Criterion 10 says that with the verb panel open and a composition in progress, a keystroke
# carrying `isComposing: true` dispatches no intent — `stack_mark`, `run_action` and `onClose`
# each called 0 times — and records it as "Holds today (`src/surfaces/actions/ActionsPanel.tsx:267`)".
# That was false for ↓ and ↵, and criterion 11 of the same spec states why: `List` listens on
# `document` (`src/ui/List.tsx`), so the panel's own guard never saw the keys `List` acted on.
# `TKT-063` is the ticket. Roadmap step 14 is the plan.
#
# WHAT THIS FILE CAN AND CANNOT SHOW. The composition is driven through CDP
# `Input.imeSetComposition` (features/_support/steps.ts, `I compose … through an input method`),
# which is Chromium's own IME path, so the keys below really do arrive with `isComposing: true` —
# `that key reached the document with isComposing "true"` checks it every time. What Chromium
# cannot show is WebKit's ordering: on macOS WebKit runs the input method *before* the DOM
# keydown, so the ↵ that accepts a candidate arrives after `compositionend` with `isComposing`
# false and only `keyCode` 229 to say the input method took it. Playwright's WebKit build has no
# input-method API, and `playwright.config.ts` configures Chromium alone. That half is held in
# vitest (`src/ui/List.test.tsx`, `src/surfaces/actions/ActionsPanel.test.tsx`) and by the
# signed build, and this file is not evidence about it.
@domain:design-system
Feature: The verb panel's keys while an input method is composing
  The ⌘K verb panel has a filter field that keeps DOM focus and a list that is driven from the
  document. A user filtering the verbs in Japanese, Chinese or Korean types into that field
  with a candidate window open, and ↓ ↑ ↵ ⎋ are how they work the candidate window.

  @DIBS-468
  Rule: a composition in the verb panel's filter owns the bare keys

    Background:
      Given the dev:web harness is serving the 999 clips from "src/fixtures/clips.json"
      # 0, unlimited, is the default since s-forever (the history was measured holding a
      # million clips); this background still said 999, written on a branch that predates
      # that, and the step reads the generated schema, so it went red at the merge. Nothing
      # below depends on the cap — the verb list is the subject — so the premise is the
      # default, as the other features' backgrounds state it.
      And "clipboard.historySize" is 0
      And "appearance.showFooter" is true
      And the window is 860 by 800 pixels in the light theme
      And the panel is in "clips" mode
      And the first unfiltered page has settled

    # `co` rather than kana, for the reason DIBS-430's ArrowDown scenario gives for `rgb`: the
    # verb list has to hold more than one row while the composition is open, or "the selection
    # did not move" is a claim about a list that could not move (strategy.md §7.5). The filter
    # follows the field mid-composition, so a kana string would leave only the query verbs.
    # `co` is also what a romaji input method holds before conversion, so it is a real
    # composing string.
    #
    # THE CONTROL IS LAST, AND IT IS THE SAME KEY. After the commit the same ↓ on the same list
    # has to move the selection, or every "unchanged" above it is satisfied by a list that has
    # stopped listening (strategy.md §7.6).
    Scenario: ↓, ↵ and ⎋ during a composition belong to the input method, not to the verb list [DIBS-468 #10]
      When I open the verb panel on the selected row with "ArrowRight"
      And the recorded IPC calls have been cleared
      And I compose "co" through an input method into the field labelled "Search actions"
      And 60 ms of debounce has elapsed and the fetch has settled
      Then the listbox labelled "Actions" contains at least 2 options
      When I press "ArrowDown" while the composition is open
      Then that key reached the document with isComposing "true"
      And the listbox selection is unchanged by that key
      And the value of the field labelled "Search actions" is unchanged by that key
      When I press "Enter" while the composition is open
      Then that key reached the document with isComposing "true"
      And the listbox selection is unchanged by that key
      And exactly 0 "run_action" calls were recorded while the composition was open
      When I press "Escape" while the composition is open
      Then that key reached the document with isComposing "true"
      And "[role='listbox'][aria-label='Actions']" is in the document
      And document.activeElement is the input labelled "Search actions"
      When the composition commits
      And 60 ms of debounce has elapsed and the fetch has settled
      And I press "ArrowDown" now that the composition has committed
      Then that key reached the document with isComposing "false"
      And the listbox selection moved because of that key
