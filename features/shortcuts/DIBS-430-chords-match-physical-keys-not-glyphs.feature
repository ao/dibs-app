# DIBS-430 criterion 9 — the one chord in `src/` matched on the glyph a key produces rather than on
# the key's position, and the browser-tier proof of it.
#
# Spec: ../../../dibs-spec/30-capabilities/shortcuts/DIBS-430-chords-match-physical-keys-not-glyphs.md
#
# ╔══════════════════════════════════════════════════════════════════════════════════════════════╗
# ║ WHY THIS FILE EXISTS WHEN THE BRIEF SAID AN INPUT-SOURCE SWITCH IS OUT OF REACH OF A BROWSER ║
# ╚══════════════════════════════════════════════════════════════════════════════════════════════╝
#
# Switching the machine's active input source needs a real HIToolbox and is native-tier; that part of
# the claim holds and `40-validation/native-tier.md` §2.3 carries it. But the *behaviour* a layout
# switch was going to be used to observe here is narrower than the switch, and it is reachable:
# whether a chord is matched on the key's **position** or on the **glyph** that key happens to
# produce. CDP's `Input.dispatchKeyEvent` takes `key` and `code` as independent parameters, so a
# keystroke whose position is `Comma` and whose character is `w` — which is what Dvorak puts at that
# position — can be put in front of the document without changing anything about the machine.
#
# What that does NOT reach, stated so the reference is not read as more than it is: nothing here
# changes the active input source, so no criterion about `TISCopyCurrentKeyboardInputSource`, about
# the menu-bar indicator, about the panel following a switch (`DIBS-397`), or about a dead key's
# composition is touched. The step's own doc comment in `features/_support/steps.ts` says the same
# thing beside the code.
#
# ## The defect, re-derived rather than copied
#
# DIBS-430 criterion 9 cites `src/surfaces/clipboard/ClipboardSurface.tsx:2206`. At app `fc0acf3` the
# site is `:2371`:
#
#     if (event.key === ',' && event.metaKey && !event.altKey && !event.ctrlKey) {
#
# — the one character chord in `src/` matched on `event.key`. Four lines below it, ⌘Q is matched on
# `event.code === 'KeyQ'` with the file's own rule written out beside it: *"`code`, per this file's ⌥
# rule: on macOS ⌥-chords compose, and `key` would not be `'q'`"* (`:2377-2378`). And
# `src/surfaces/clipboard/accelerator.ts:74` already maps the accelerator token `comma` to `'Comma'`,
# so the positional spelling exists and this one site does not use it. The cited `:2206` still
# resolves to a real, on-topic line — it is inside the comment block about which chords the overlay
# suspends — which is why no gate sees the drift. Reported; `30-capabilities/shortcuts/` is outside
# this stream's lease.
#
# ## Why `page.keyboard.press` cannot carry any of this
#
# Playwright derives `key` and `code` together from one layout table, so a press always arrives as
# the pair a US keyboard would produce — which is exactly the pair that makes the defect invisible.
# The app's own vitest coverage has the same problem and the spec says so: *"`opens Settings from ⌘,
# through that same implementation` passes today by supplying `key: ','` **and** `code: 'Comma'`
# together, so it cannot distinguish the two readings."* A test that cannot distinguish the two
# readings is a test that passes under both, which is why this criterion had no proof.
#
# ## ONE FEATURE FILE PER CAPABILITY, AND THERE ARE NOW TWO FOR DIBS-430
#
# `40-validation/strategy.md` §7.2 is one file per capability, and
# `features/search-normalisation/DIBS-430-a-composition-owns-the-bare-keys.feature` already names this
# id. Three facts, reported rather than resolved:
#
#   1. **DIBS-430's own `## Scenarios` section proposes this second file by path** —
#      `features/shortcuts/DIBS-430-chords-match-physical-keys-not-glyphs.feature`, *"for criterion
#      9"* — so the spec and §7.2 disagree with each other and have since before this change.
#   2. **The collision is transitional and the other file says so.** That file's header asks for all
#      three of its scenarios to be re-pointed at `DIBS-M54` once that spec is **committed**, which was
#      its stated condition. `DIBS-M54` is committed (spec `66a82ea`,
#      `30-capabilities/dibs-only/DIBS-M54-the-fold-is-declared-once.md`). Once the re-point happens
#      this file is the only `DIBS-430` one and §7.2 holds again.
#   3. **The runner does not enforce §7.2.** `validate()` checks the filename *shape* and never that
#      an id owns one file, so nothing would have caught a permanent collision either. That is the
#      gap worth closing, and it is the same class as the gap the other file already records: nothing
#      in either repository checks that a `.feature` names a capability whose spec exists.
#
# ## What to break to make each scenario go red
#
#   Control — change the chord's modifier, unbind it, or break
#     `Input.dispatchKeyEvent`'s reach. The last of those is caught by the step rather than by the
#     scenario: the step asserts the document saw the key, with the code and the key and the
#     modifiers it was asked for, before it returns.
#   Scenario 2 (red today) — it goes green when `:2371` becomes `event.code === 'Comma'`; it goes red
#     again if that is reverted, and it cannot be satisfied by a looser match, because scenario 3
#     requires the *other* position to stop working in the same change.
#   Scenario 3 (red today) — it goes green with the same one-line change. If someone "fixes" the
#     chord by matching `event.key === ',' || event.code === 'Comma'`, scenario 2 passes and this one
#     stays red, which is the point of having both.
#
# ## No capture block
#
# The observable is whether a pane is in the document. A screenshot of a settings pane cannot
# distinguish "opened by the chord under test" from "opened at all", which is
# `40-validation/screenshot-policy.md` §8's class of image that proves a state without proving its
# cause.

@domain:shortcuts
Feature: A chord is the key under the finger, not the character it prints

  ⌘, is the fallback route to the Settings window and the only character chord in the front end. On
  a layout where the physical comma position prints something else, it stops working — and the key
  that *does* print a comma starts working in its place, which is a chord firing on a key nobody
  bound. Both halves are one line of one file.

  @DIBS-430
  Rule: ⌘ plus the comma position opens Settings, and ⌘ plus any other position does not

    Background:
      Given the dev:web harness is serving the 999 clips from "src/fixtures/clips.json"
      And "clipboard.historySize" is 0
      And "appearance.showFooter" is true
      And the window is 860 by 800 pixels in the light theme
      And the panel is in "clips" mode
      And the first unfiltered page has settled
      # `.dibs-hub-settingspane` is the hub's own wrapper around `SettingsSurface`
      # (`src/surfaces/clipboard/ClipboardSurface.tsx:3241-3244`), unmounted rather than hidden when
      # closed — the comment there says why, and it is what makes an absence assertion meaningful
      # here rather than a claim about CSS.
      And ".dibs-hub-settingspane" is absent from the document

    # THE CONTROL, and it is a scenario of its own rather than a step inside the one below, for a
    # mechanical reason: ⌘, is suspended while Settings is up (`modalOpen` includes
    # `settingsPane !== null`), so a control that opened the pane would have to close it again before
    # the scenario under test could press anything — and a `@fails-today` scenario stops at its first
    # failing step, so a control placed after the failure would never run at all. One page per
    # scenario makes the pair the honest shape.
    #
    # It is a real control and not a smoke test. "⌘ plus the comma position does not open Settings"
    # is satisfied by a chord nobody implemented, by a keymap that is not listening, by a panel that
    # cannot open Settings at all, and by a CDP command Chromium ignored. This scenario rules out the
    # first three; the step's own assertion that the document saw the key rules out the fourth.
    Scenario: the comma position printing a comma opens Settings [DIBS-430 #9]
      When I press the physical key "Comma" on a layout where it types "," with "Meta" held
      Then ".dibs-hub-settingspane" is in the document
      And ".dibs-hub-settingspane .dibs-set-title" reads exactly "Settings"

    # Criterion 9 as written. `w` is what Dvorak puts at the position QWERTY calls `Comma` — a
    # published layout fact rather than a measurement of this machine, and the scenario does not
    # depend on which character it is: any character that is not `,` falsifies a `key`-based match
    # and satisfies a `code`-based one, so the string is an example and not a constant the assertion
    # rests on.
    @fails-today
    Scenario: the comma position printing something else still opens Settings [DIBS-430 #9]
      When I press the physical key "Comma" on a layout where it types "w" with "Meta" held
      Then ".dibs-hub-settingspane" is in the document
      And ".dibs-hub-settingspane .dibs-set-title" reads exactly "Settings"

    # Criterion 9's unnamed converse, and the worse half of the defect.
    #
    # The criterion says the chord stops working. It does not say what starts working instead: on
    # Dvorak the key that prints `,` is the position QWERTY calls `KeyW`, so today ⌘ plus that
    # position opens Settings — a chord firing on a key the user never bound, in a window whose
    # keymap also claims ⌘W-adjacent positions. "A feature stopped working" is a complaint; "a chord
    # I did not press ran" is the one that loses work.
    #
    # Tagged `@fails-today` because the absence asserted below is false today, and it is the
    # assertion that keeps the fix from being `event.key === ',' || event.code === 'Comma'`, which
    # would satisfy the scenario above and leave this one red.
    @fails-today
    Scenario: a position that is not the comma key does not open Settings, whatever it prints [DIBS-430 #9]
      When I press the physical key "KeyW" on a layout where it types "," with "Meta" held
      Then ".dibs-hub-settingspane" is absent from the document
