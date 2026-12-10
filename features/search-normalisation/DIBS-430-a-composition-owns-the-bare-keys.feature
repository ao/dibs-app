# DIBS-430 #2, asserted at the surface rather than at the function
#
# Spec: ../../../dibs-spec/30-capabilities/shortcuts/DIBS-430-chords-match-physical-keys-not-glyphs.md
#
# DIBS-430 criterion 2 states the rule these three scenarios exercise — "a composition owns the
# bare keys, and a chord with ⌘ ⌥ or ⌃ held is still ours", which the code has since narrowed to
# "… with ⌘ or ⌥ held is still ours — and so is one with ⌃, unless the input method took it"
# (src/ui/ime.ts:28-29) — and states it as [unit], against
# `isImeKeystroke` in isolation. What no criterion anywhere states today is the same rule's
# consequence in the panel: that an open composition keeps DOM focus in the field, that the bare
# keys move neither the list nor what the field *announces* while it is open, and what the query
# pipeline does in the meantime.
#
# WHY THIS FILE CITES DIBS-430 AND NOT THE CAPABILITY IT BELONGS TO. The capability these
# scenarios are really about — "the fold is declared once and applied at one boundary" — is
# DIBS-M54, which E-05's T-05.2 writes. DIBS-430 #2 is the nearest criterion whose own words these
# scenarios are about. Re-point all three at DIBS-M54 once it has landed.
#
# THE HARNESS NO LONGER STOPS THAT, AND THE NOTE THAT USED TO SAY IT DID WAS STALE.
# features/_support/runner.ts:42-44 now builds both patterns from
# ID = String.raw`DIBS-(?:M\d{2}|\d{3})`, so an M-series id can own a feature file and name a
# scenario — features/ime-and-focus/DIBS-M42-the-field-names-the-live-row.feature is one, and it
# runs.
#
# SO THE ONLY THING STOPPING THE RE-POINT IS WHETHER THE SPEC EXISTS, AND THAT IS CHANGING AS
# THIS IS WRITTEN — WHICH IS WHY THE NUMBER BELOW IS STAMPED INSTEAD OF STATED.
# At spec repo a72a7c3, `find 30-capabilities -name 'DIBS-M54*' | wc -l` reported 0, against 10
# for the same probe on DIBS-M4*, so the zero was about the id and not about the probe. At spec
# repo d8aac7b, about an hour later, the same probe reports 1: a sibling stream has
# 30-capabilities/dibs-only/DIBS-M54-the-fold-is-declared-once.md on disk at 485 lines and
# UNTRACKED, so it is written but not yet committed. Re-run the probe rather than trusting either
# number, and treat "committed" and not "on disk" as the condition for re-pointing: an untracked
# file is one `git checkout` from being absent again.
#
# And note what does NOT guard this either way: nothing in either repo checks that a cited
# capability exists. capchk (40-validation/tools/capchk/check.mjs) does run the real gherkin
# parser, but over the `### capture:` blocks it transcribes out of spec .md files — it never
# opens anything under features/, so no file in this directory is in its corpus. runner.ts does
# read this file, and validates the *shape* of an id without ever looking for it on disk. So a
# feature file naming a capability that does not exist passes every gate in either repo. The rule
# against doing it IS written down — 40-validation/strategy.md:317-321, "A `.feature` may only name
# a capability whose spec exists", which names this file and this re-point by path — so the guard is
# a rule nothing enforces rather than an omission. That is the thing to fix if anyone wants one:
# the check belongs in runner.ts, which already has every id it would need to look up.
#
# 40-validation/strategy.md §7.2 and §7.3 agree about the M series, and say so explicitly: both
# spell the `DIBS-M##-<slug>.feature` filename and `[DIBS-M## #n]` scenario forms as permitted
# (40-validation/strategy.md:295 and 40-validation/strategy.md:301), and a ✱ note under §7.3
# (40-validation/strategy.md:305-315) records the defect and its fix in the past tense. An earlier
# version of this header cited those two sections as evidence that the M series was locked out;
# that was true when it was written and is not true now, so the citation is reversed rather than
# dropped.
#
# WHY THE FIRST SCENARIO'S NUMBERS ARE NOW THE CRITERION AND NO LONGER A MEASUREMENT.
# They used to be a recorded measurement of a build that handled no composition event at all:
# the field's value changed mid-composition, useClips' 60 ms debounce fired on it
# (DEBOUNCE_MS = 60, src/surfaces/clipboard/useClips.ts:62), and the pair came out
# (1 during, 0 after) — one request for a syllable the user had not finished asking for, and
# none at all once they had. T-05.4 criterion 5 is the requirement that the pair be
# (0 during, 1 after), and ClipboardSurface.tsx now implements it: the field's own value
# (`fieldText`) still follows every keystroke, because a controlled input cannot hold a
# composition otherwise, while `query` — which every fetch hook, the matcher, the three
# selection-reset effects and both empty states read — is held still until `compositionend`.
#
# So "if the number below changes, re-record it" no longer applies to this scenario and has been
# removed rather than left standing. A change to either number is now a regression in the gate,
# not a fact about the machine. The one number in this file that is still a measurement is in the
# scenario below it, and that scenario says so itself.

@domain:search-normalisation
Feature: A composition in the search field

  A user whose input method composes across several keystrokes types into the panel's one
  search field. Focus never leaves it, the arrow keys belong to the candidate window while a
  composition is open, and what the panel asks the store for in the meantime is written down.

  @DIBS-430
  Rule: the panel keeps focus and the bare keys while a composition is open

    Background:
      Given the dev:web harness is serving the 999 clips from "src/fixtures/clips.json"
      And "clipboard.historySize" is 0
      And "appearance.showFooter" is true
      And the window is 860 by 800 pixels in the light theme
      And the panel is in "clips" mode
      And the first unfiltered page has settled

    # `にほん` matches none of the 999 fixtures, and that is deliberate here: this scenario is
    # about the wire and about focus, so a composition that narrowed the list to something
    # interesting would invite assertions about rows that belong in the scenarios below.
    #
    # WHERE THE POSITIVE CONTROL IS, BECAUSE INVERTING THE PAIR MOVED IT.
    # While this scenario measured (1 during, 0 after) its control came first: one request
    # carrying `にほん` during the composition proved the recorder was recording, the watermark
    # was where it should be, and the composition had reached the field — and only then was the
    # 0 after it evidence of anything. The pair is now (0 during, 1 after), so the assertions
    # that could be satisfied by a harness doing nothing come first and the proof comes last.
    # Two independent things keep the two zeros from being vacuous:
    #
    #   1. The `I compose` step's own control, which runs before any assertion here.
    #      features/_support/steps.ts:1110-1116 requires the field to hold `にほん` after the
    #      three composition updates and fails with "Input.imeSetComposition did not reach the
    #      field, so nothing below is evidence about a composition" otherwise. So the zeros
    #      cannot mean "nothing was typed".
    #   2. The `1` at the end of this scenario — same recorder, same watermark, same query
    #      string, one step later. A broken recorder cannot produce it and neither can a
    #      composition that never arrived. A reader who checks only the zeros is checking the
    #      half that a sufficiently broken harness also passes.
    Scenario: an open composition issues no request, and committing it issues exactly one [DIBS-430 #2]
      Given the recorded IPC calls have been cleared
      When I compose "にほん" through an input method into the field labelled "Search clipboard history"
      And 60 ms of debounce has elapsed and the fetch has settled
      Then document.activeElement is the input labelled "Search clipboard history"
      And exactly 0 "list_clips" calls were recorded while the composition was open
      # Not implied by the 0 above, which is why both are here. That step counts every
      # list_clips call since the watermark; this one counts the ones carrying the composed
      # text. They come apart if the gate holds `query` still and something else on the panel
      # re-fetches from the field's value instead — which is exactly the shape a single
      # aggregate count hides.
      And exactly 0 "list_clips" call carries query "にほん"
      # The step that used to sit here — `every "list_clips" call recorded while the composition
      # was open carried a prefix of the composed text` — is deliberately gone rather than
      # re-recorded, and this comment is in its place so the deletion is not silent. It is
      # vacuous at zero and its own implementation refuses to pass vacuously:
      # features/_support/steps.ts:1407-1411 requires the call count to be greater than zero,
      # with the message "a zero here is the thing T-05.4 c.5 wants and this build does not do,
      # so it must not pass quietly". The build now does it. The claim the step carried — that
      # no request ever asks for a string the user has not composed — is carried by the zero
      # above instead: there are no requests to ask anything.
      When the recorded IPC calls have been cleared
      And the composition commits
      And 60 ms of debounce has elapsed and the fetch has settled
      # ONE, and it is the half of this criterion that is about the user rather than about the
      # wire. Suppressing requests while composing and stopping there yields (0, 0) — a panel
      # whose list never updates at all for anyone whose input method composes, who would type
      # a query and watch nothing happen. `onCompositionEnd` sets `query` from
      # `currentTarget.value` for precisely this reason: the `input` event that follows a commit
      # is suppressed by React's value tracker, because the field already held `にほん` while
      # the candidate window was open, so there is no other event left to hang the request on.
      # That suppression is why the old measurement here was 0.
      Then exactly 1 "list_clips" call carries query "にほん"

    # The composing text is `rgb` rather than kana, and the reason is the assertion and not the
    # keyboard. It used to be both halves of this scenario that needed it: before the composition
    # gate landed, a composition the fixture did not match emptied the list *while it was open*,
    # and "the selection did not move" over zero options is the vacuous pass strategy.md §7.5
    # exists to refuse. That half of the reason is now obsolete — `query` is held still while a
    # composition is open, so the list the first ↓ presses against is whatever was showing before
    # the composition started, never an empty one. Recorded as obsolete rather than deleted,
    # because the next reader will otherwise wonder why kana is good enough in the scenario above
    # and not here.
    #
    # The half that is still load-bearing is the LAST two steps. After the commit `query` catches
    # up and the list really is filtered by `rgb`, so there has to be a row below the selected one
    # for ↓ to move onto, or the control (strategy.md §7.6) cannot fire. `rgb` is matched by many
    # of the 999 in the shipped default mode (clipboard.searchMode is `fuzzy`, so a subsequence).
    # The count is deliberately NOT written here: any change to clips.json invalidates it
    # (40-validation/fixture-contract.md §5.4), so the scenario proves what it needs from the
    # relationship instead. And for anyone copying a number out of the fixture contract: the 21
    # there is `rgb94`'s subsequence count, not `rgb`'s, which is an order of magnitude larger.
    #
    # `rgb` is also what a Japanese input method in romaji mode holds in its composition buffer
    # before conversion, so this is a real composing string rather than a convenience.
    Scenario: ArrowDown during a composition belongs to the input method, not to the list [DIBS-430 #2]
      When I compose "rgb" through an input method into the field labelled "Search clipboard history"
      And 60 ms of debounce has elapsed and the fetch has settled
      And I press "ArrowDown" while the composition is open
      Then that key reached the document with isComposing "true"
      And the listbox selection is unchanged by that key
      And the value of the field labelled "Search clipboard history" is unchanged by that key
      And document.activeElement is the input labelled "Search clipboard history"
      When the composition commits
      And 60 ms of debounce has elapsed and the fetch has settled
      And I press "ArrowDown" now that the composition has committed
      Then that key reached the document with isComposing "false"
      And the listbox selection moved because of that key

    # T-05.4 criterion 4's Tier 1 half, which did not exist until `the live option the field names
    # is unchanged by that key` was registered. The two older `… unchanged by that key` steps say
    # the list did not move and the field's text did not change; this one says the *announcement*
    # did not change, which is the fact a VoiceOver user hears. A build that held the selection
    # still and re-emitted a different `aria-activedescendant` passes both of the others and
    # re-announces a row the user did not move to.
    #
    # WHY `SELECT` IN EXACT MODE IS THE PREMISE. The field only carries `aria-activedescendant`
    # while the live row is inside the history listbox: the six pinned rows have no ids, because
    # PinnedSection takes no `id` prop, and that is DIBS-M42's one open hole. `SELECT` in exact mode
    # matches none of the six pinned clips, so the pinned section is not drawn at all and the
    # selection starts on a history row that has an id. A floor rather than a count: the scenario
    # needs enough rows to have a live option, not a particular number, and writing the fixture's
    # current total here would make adding one clip to src/fixtures/clips.json break a test about
    # aria-activedescendant (40-validation/fixture-contract.md §5.4).
    #
    # AND THIS SCENARIO IS A CONTROL ON THE COMPOSITION GATE, not only on the keys. It was not
    # writable before the gate landed: composing kana used to drive `query`, which emptied the
    # list, which left no live option on either side of any key — and `I press … while the
    # composition is open` would have thrown on its own `selectionBeforeKey.length > 0` guard
    # before reaching an assertion. The `at least 4` repeated after the composition opens is that
    # fact stated as a step rather than left in this comment.
    #
    # THE CONTROL COMES FIRST HERE, AND THAT ORDERING IS FORCED. "The announcement did not change"
    # is also satisfied by a panel that cannot change it at all, by a field that never carried the
    # attribute, and by a key that never arrived — so the same key has to be shown changing it,
    # with no composition open (strategy.md §7.6). It cannot be shown at the end: committing a
    # composition of kana appended to `SELECT` leaves `query` as `SELECTにほん`, which matches none
    # of the 999, and a control over an empty list is the vacuous pass §7.5 refuses. So the
    # scenario composes `SELECT` itself, commits it, proves ↓ moves both the selection and the
    # announced id, and only then opens the composition under test.
    Scenario: the bare keys an input method owns change nothing the field announces [DIBS-430 #2]
      Given the search mode is "exact"
      When I compose "SELECT" through an input method into the field labelled "Search clipboard history"
      And the composition commits
      And 60 ms of debounce has elapsed and the fetch has settled
      Then the listbox labelled "Clipboard history" contains at least 4 options
      And no element labelled "Pinned clips" is in the document
      And "input[aria-label='Search clipboard history'][aria-activedescendant]" is in the document

      # The control.
      When I press "ArrowDown" now that the composition has committed
      Then that key reached the document with isComposing "false"
      And the listbox selection moved because of that key
      And the live option the field names changed because of that key

      When I compose "にほん" through an input method into the field labelled "Search clipboard history"
      And 60 ms of debounce has elapsed and the fetch has settled
      # The composition gate from the other side. `にほん` matches none of the 999, so if `query`
      # had followed the composition this list would be empty and every assertion below it would
      # be a claim about nothing.
      Then the listbox labelled "Clipboard history" contains at least 4 options

      When I press "ArrowDown" while the composition is open
      Then that key reached the document with isComposing "true"
      And the live option the field names is unchanged by that key
      And the listbox selection is unchanged by that key
      And the value of the field labelled "Search clipboard history" is unchanged by that key
      When I press "ArrowUp" while the composition is open
      Then that key reached the document with isComposing "true"
      And the live option the field names is unchanged by that key
      And the listbox selection is unchanged by that key
      And the value of the field labelled "Search clipboard history" is unchanged by that key
      When I press "Enter" while the composition is open
      Then that key reached the document with isComposing "true"
      And the live option the field names is unchanged by that key
      And the listbox selection is unchanged by that key
      And the value of the field labelled "Search clipboard history" is unchanged by that key
      When I press "Escape" while the composition is open
      Then that key reached the document with isComposing "true"
      And the live option the field names is unchanged by that key
      And the listbox selection is unchanged by that key
      And the value of the field labelled "Search clipboard history" is unchanged by that key
