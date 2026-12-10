# DIBS-419 #1 and #3 — the focus half of each, and only that half.
#
# Spec: ../../../dibs-spec/30-capabilities/shortcuts/DIBS-419-tab-is-spent-on-the-stack.md
#
# WHAT THIS FILE DOES NOT ASSERT, SO THE REFERENCE IS NOT READ AS MORE THAN IT IS.
# DIBS-419 #1 has two clauses: `stack_mark` is called exactly once with the selected clip's id,
# **and** the search field still holds focus. Only the second is here. The harness's one
# call-counting step filters on a `query` argument (`exactly {int} {string} call carries query
# {string}`) and `stack_mark` carries no `query`, so counting it needs a step phrasing that does
# not exist and `features/_support/steps.ts` is outside the paths this change was allowed to
# write. Same for #3's `stack_mark` is called **0** times in Launcher and Notes. The focus clause
# is the half #1 and #3 both call "the half that is easy to lose, because it is the browser's
# default behaviour that has to be actively cancelled", and it is the half this scenario holds.
#
# DIBS-419 #4 IS NOT ASSERTED HERE EITHER, AND IT IS THE ONE THIS CHANGE FIXED.
# #4 is `[fails-today]`: with `hotkey.stack.mark` rebound off its `Tab` default, plain ⇥ in Clips
# reached the `case 'Tab':` gate `if (!plainModifiers || !event.shiftKey) return;`, returned
# without `preventDefault`, and the browser's traversal moved focus off the field. That gate is now
# `if (!plainModifiers) return;` — what Apps, All and Notes have always done. Nothing below
# falsifies it, because at the shipped default the mark chord claims plain ⇥ before the `Tab` case
# is reached, so the change is invisible at defaults. Asserting #4 needs a step that rebinds a
# **string** setting; the harness has `{string} is {int}`, `{string} is true` and `{string} is
# false` and nothing for a string. Reported, not papered over.

@domain:ime-and-focus
Feature: One focus owner for the panel's lifetime

  Nine keys that move focus in a browser by default, pressed in turn, with the command field
  expected to still hold it after every one. Which field that is depends on the scope — the ⌘
  digits change the scope and therefore the field's accessible name — and that is the point:
  there is one command field per scope and it never hands focus to a list, a footer button or
  the document body.

  @DIBS-419
  Rule: no key moves DOM focus out of the panel's command field

    Background:
      Given the dev:web harness is serving the 999 clips from "src/fixtures/clips.json"
      And "clipboard.historySize" is 0
      And "appearance.showFooter" is true
      And the window is 860 by 800 pixels in the light theme
      And the panel is in "clips" mode
      And the first unfiltered page has settled

    # The composition is scaffolding, not the subject. Every step in this harness that presses a
    # key presses it through a composition — `I press {string} while the composition is open` and
    # `I press {string} now that the composition has committed` are the only two, and the second
    # requires the first to have happened. So the scenario opens a composition, commits it, and
    # then presses the nine keys with no composition active. `rgb` is used rather than kana
    # because a composition the fixture does not match empties the list, and a key that cannot
    # move a selection cannot demonstrate that it did not move focus either.
    #
    # The scope digits are the reason the expected label changes. ⌘1 is All, ⌘2 Clips, ⌘3 Apps,
    # ⌘4 Notes, and each scope names its own field (`Search everything`, `Search clipboard
    # history`, `Search applications`, `Search notes`). T-05.4 criterion 1 asks for the field
    # labelled `Search clipboard history` after all nine presses, which no implementation can
    # satisfy: pressing ⌘3 is what *changes* that label. The honest invariant is the one asserted
    # here — after every press, focus is on the command field of whatever scope is now showing —
    # and the criterion is reported.
    #
    # ⇥ is pressed three times, once in each of three scopes, because DIBS-419 #5 records that the
    # one ⇥ behaviour has four implementations and that is "exactly where one scope silently
    # starts doing less than its neighbour".
    Scenario: nine keys that move focus by default, and the command field still has it [DIBS-419 #1]
      When I compose "rgb" through an input method into the field labelled "Search clipboard history"
      And 60 ms of debounce has elapsed and the fetch has settled
      And the composition commits
      And 60 ms of debounce has elapsed and the fetch has settled
      Then document.activeElement is the input labelled "Search clipboard history"

      When I press "ArrowDown" now that the composition has committed
      Then document.activeElement is the input labelled "Search clipboard history"
      When I press "ArrowUp" now that the composition has committed
      Then document.activeElement is the input labelled "Search clipboard history"
      When I press "PageDown" now that the composition has committed
      Then document.activeElement is the input labelled "Search clipboard history"
      When I press "PageUp" now that the composition has committed
      Then document.activeElement is the input labelled "Search clipboard history"
      # Plain ⇥ in Clips at the shipped default: claimed by `hotkey.stack.mark`, which marks the
      # selected clip into the stack and cancels the key. The mark itself is #1's other clause and
      # is not assertable here — see the header.
      When I press "Tab" now that the composition has committed
      Then document.activeElement is the input labelled "Search clipboard history"

      # ⌘1 — All. The field is shared across scopes and renamed per scope, so the assertion
      # follows the name rather than pinning it.
      When I press "Meta+Digit1" now that the composition has committed
      Then document.activeElement is the input labelled "Search everything"
      # ⌘3 — Apps, and ⇥ again. DIBS-419 #3: marking nothing is right here, keeping focus is the
      # half that is easy to lose.
      When I press "Meta+Digit3" now that the composition has committed
      Then document.activeElement is the input labelled "Search applications"
      When I press "Tab" now that the composition has committed
      Then document.activeElement is the input labelled "Search applications"
      # ⌘4 — Notes, and ⇥ a third time.
      When I press "Meta+Digit4" now that the composition has committed
      Then document.activeElement is the input labelled "Search notes"
      When I press "Tab" now that the composition has committed
      Then document.activeElement is the input labelled "Search notes"
      # ⌘2 — back to Clips, which is also the control for the three presses above: if the digits
      # had not reached the scope keymap at all, every label assertion since ⌘1 would have been
      # about the same unchanged field.
      When I press "Meta+Digit2" now that the composition has committed
      Then document.activeElement is the input labelled "Search clipboard history"

    # The four keydowns happen in one browser task, before React can render an intermediate mode.
    # This is the stale-listener case: the final explicit chord must win and the shared field must
    # still own focus after the queued transitions settle.
    Scenario: rapid mode changes end in the last requested mode with one focus owner [DIBS-419 #3]
      When I dispatch the mode chords "Meta+Digit3,Meta+Digit4,Meta+Digit1,Meta+Digit2" in one browser task
      Then document.activeElement is the input labelled "Search clipboard history"

    # Auto-repeat is useful for cursor motion and harmful for actions. The initial Tab marks once;
    # the four repeat keydowns model a held key and must not toggle the same stack mark four times.
    Scenario: holding an action key claims the action once [DIBS-419 #1]
      Given the recorded IPC calls have been cleared
      When I hold "Tab" through 4 repeated keydowns
      Then exactly 1 "stack_mark" calls were recorded
      And document.activeElement is the input labelled "Search clipboard history"

    # Escape peels one layer. Closing the verb overlay must restore the command field rather than
    # leaving focus on the detached action filter or hiding the whole hub.
    Scenario: Escape closes the verb overlay and restores the command field [DIBS-419 #1]
      When I open the verb panel on the selected row with "ArrowRight"
      And I press "Escape" without waiting for another transition
      Then no listbox labelled "Actions" is in the document
      And document.activeElement is the input labelled "Search clipboard history"

    # Two fresh key presses differ from auto-repeat: both reach the keymap before the mock's first
    # paste has answered. Only the first may cross the IPC boundary while that activation is live.
    Scenario: a second Enter during an in-flight paste does not paste twice [DIBS-419 #1]
      Given the recorded IPC calls have been cleared
      When I dispatch two fresh Enter keydowns in one browser task
      Then exactly 1 "paste_clip" calls were recorded
