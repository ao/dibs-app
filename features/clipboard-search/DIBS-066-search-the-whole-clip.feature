# DIBS-066 — every byte of a clip up to 128 KiB is searchable, in the mode the request names
#
# Spec:  ../../../dibs-spec/30-capabilities/clipboard-search/DIBS-066-search-the-whole-clip.md
# Draft: ../../../dibs-spec/40-validation/proof/clipboard-search.feature  (this file's source)
#
# Ported out of the draft on 2026-09-23 with three deliberate changes, each measured against the
# app at HEAD c4a3df2 rather than assumed:
#
#   1. **860 × 800, not 450 × 800.** The draft's Background pins 450, which
#      40-validation/screenshot-policy.md §3.2 rules out in the same suite: 450 is the list
#      column, the shipped window is 860 (src-tauri/tauri.conf.json:18-19), and 450 is below the
#      760px breakpoint at src/surfaces/clipboard/clipboard.css:648, so every count and every
#      pixel taken there is of a stacked layout the app never renders. The harness now refuses
#      any width under minWidth 420 outright (features/_support/steps.ts).
#   2. **[DIBS-066 #5] and [DIBS-066 #6] have lost their @pending-harness tags.** The draft asked
#      for "an IPC call recorder in dev:web … src/ipc/mock.ts records nothing". It records now:
#      `mockCalls()` at src/ipc/mock.ts:91-93, written before the artificial 8 ms delay (:1320).
#      It is a module export rather than a global, which is why it looked unreachable from a
#      browser tab — features/_support/world.ts `bridge()` reaches it without touching the mock,
#      and asserts it is holding the app's instance rather than a second copy.
#   3. **The textSize step moved below the mode step**, because it reads a computed custom
#      property and there is no document to read it from until the panel is open.
#
# The counts come from src/fixtures/clips.json (999 clips, mulberry32(42),
# scripts/generate-fixtures.mjs:43) and are invalidated by any change to it — see
# 40-validation/fixture-contract.md §5.4 for the blast radius:
#
#   "e3085f63"        exact substring of exactly   1 preview, 0 of them pinned
#   "rgb(34 197 94)"  exact substring of exactly  20 previews, 1 of them pinned (alias e)
#   "rgb94"           subsequence of exactly      21 previews; a literal RegExp matches 0
#   ""                lists all                  999

@domain:clipboard-search
Feature: Searching the whole clip, in the mode the request names

  A clip is findable by any word in it up to 128 KiB and by the name its owner gave it, in
  whichever of four readings of the query the panel is in.

  @DIBS-066
  Rule: the panel draws what the store narrowed

    Background:
      Given the dev:web harness is serving the 999 clips from "src/fixtures/clips.json"
      # 0, unlimited, is the default since the history was measured holding a million
      # clips. The fetch is then `MAX_FETCH` (5,000, useClips.ts), so the panel holds all
      # 999 rows the fixture has; every "of 999" below is the fixture's size, which the
      # 999 cap used to coincide with.
      And "clipboard.historySize" is 0
      And "appearance.showFooter" is true
      And "appearance.highlightMatches" is true
      And the window is 860 by 800 pixels in the light theme
      And the panel is in "clips" mode
      And "appearance.textSize" is 15 so "--dibs-row-height" is "36px"
      And the first unfiltered page has settled

    # The search mode is set by clicking the chip until its accessible name matches, because that
    # is the only route dev:web has — src/ipc/mock.ts has no pre-load settings hook and the
    # chip's write is optimistic, so the panel's own state flips on the click.

    # The crop's y was 102 until the tab strip went behind `ui.showTabs` (design G8, 2026-10-28):
    # the row is 29px higher with no strip, and the image inside the crop is the same.

    # ### capture: DIBS-066--one-hit-row
    #   route:        ?surface=clipboard&mode=clips — the route the user reaches (⌘2 in the
    #                 panel). screenshot-policy §3.1
    #   viewport:     860x800
    #   theme:        light
    #   dpr:          2
    #   media:        prefers-reduced-motion: reduce
    #   supports:     corner-shape: squircle = true
    #   state:        scroll 0, and the list is one row long so it cannot scroll; pointer parked
    #                 at 0,0, outside the list, because src/ui/List.tsx moves the selection on
    #                 mousemove; focus is the search field; elapsed 150 ms after a settled fetch
    #   caret:        cropped out
    #   clock:        2026-10-14T12:00:00.000Z
    #   crop:         0,73,460,44
    #   contains:     [role="listbox"][aria-label="Clipboard history"] [role="option"]
    #   pinned:       none
    #   computed:     --dibs-text: 15px
    #   must-not-pin: --dibs-row-height
    #   proves:       DIBS-066 #1 — the one matching row is drawn, and the matched substring is
    #                 marked inside it rather than the whole preview being highlighted
    #   human sees:   one 36px row whose text is a git SHA, with the first eight characters on a
    #                 tinted background and the rest unmarked, a date at the right
    #   not-proof-of: that the store searched the whole clip rather than only the 4 KiB preview —
    #                 in this fixture the preview IS the whole text (fixture-contract §4.6), so
    #                 the distinction DIBS-066 is about is invisible here and stays [unit] until
    #                 fixture-contract §6.7 lands; nor that the highlight is a <mark> element
    #                 rather than a styled <span>, which is what the DOM assertion below is for

    # ### capture: DIBS-066--one-hit-footer-ratio
    #   route:        ?surface=clipboard&mode=clips
    #   viewport:     860x800
    #   theme:        light
    #   dpr:          2
    #   media:        prefers-reduced-motion: reduce
    #   supports:     corner-shape: squircle = true
    #   state:        scroll 0; pointer parked at 0,0; focus is the search field, 640 px above
    #                 this crop; elapsed 150 ms after a settled fetch
    #   caret:        cropped out
    #   clock:        2026-10-14T12:00:00.000Z
    #   crop:         8,744,110,26
    #   contains:     .dibs-hub-count
    #   pinned:       none
    #   computed:     --dibs-text: 15px
    #   must-not-pin: --dibs-row-height
    #   proves:       DIBS-066 #1 — the footer states the ratio, so a narrowed list says what it
    #                 was narrowed from
    #   human sees:   the words "1 item of 999" in the footer's small type
    #   not-proof-of: that the 999 is the store's own count (`app_info`'s clipCount, which the
    #                 footer reads once the history outgrows a page) rather than the page's
    #                 length — the harness's store is the fixture, so the two are the same 999
    #                 here; nor the element's aria-live behaviour, which a pixel cannot see
    #                 (screenshot-policy §8) — a screen reader announcing nothing here would pass
    #                 this capture

    Scenario: a git SHA reaches exactly one clip and the footer says so [DIBS-066 #1]
      Given the search mode is "exact"
      When I type "e3085f63" into the field labelled "Search clipboard history"
      And 60 ms of debounce has elapsed and the fetch has settled
      Then the listbox labelled "Clipboard history" contains exactly 1 option
      And that option's text contains "e3085f63564d04e432f0312921196520a008c414"
      And that option carries aria-posinset "1" and aria-setsize "1"
      And ".dibs-hub-count" reads exactly "1 item of 999"
      And no element labelled "Pinned clips" is in the document
      And the capture "DIBS-066--one-hit-row" matches its baseline
      And the capture "DIBS-066--one-hit-footer-ratio" matches its baseline

    Scenario: a colour matched by twenty clips puts the pinned one in its own section [DIBS-066 #2]
      Given the search mode is "exact"
      When I type "rgb(34 197 94)" into the field labelled "Search clipboard history"
      And 60 ms of debounce has elapsed and the fetch has settled
      Then ".dibs-hub-count" reads exactly "20 items of 999"
      And the listbox labelled "Pinned clips" contains exactly 1 option
      And that option's text contains "rgb(34 197 94)"
      And ".dibs-hub-pins-count" reads exactly "1"

    Scenario: an empty query lists all 999 and draws no ratio [DIBS-066 #3]
      When I read the footer with the search field empty
      Then ".dibs-hub-count" reads exactly "999 items"
      And ".dibs-hub-count" contains no substring " of "
      And ".dibs-hub-pins-count" reads exactly "6"
      And the first option of "Pinned clips" carries aria-posinset "1"
      And the first option of "Clipboard history" carries aria-posinset "7"
      And that same option carries aria-setsize "999"

    # posinset 7 over setsize 999 is the load-bearing pair. It holds only if the two listboxes are
    # one navigable set of 999 whose 6 pinned rows are counted first (posinsetOffset={pinCount}).
    # "the first row is first" is true of every list and proves nothing.

    Scenario: cycling the mode chip changes the result count with no keystroke [DIBS-066 #4]
      Given the search mode is "fuzzy"
      When I type "rgb94" into the field labelled "Search clipboard history"
      And 60 ms of debounce has elapsed and the fetch has settled
      Then ".dibs-hub-count" reads exactly "21 items of 999"
      When I click the button whose accessible name starts "Search mode: "
      And 60 ms of debounce has elapsed and the fetch has settled
      Then that button's accessible name is "Search mode: regex"
      And ".dibs-hub-count" reads exactly "0 items of 999"
      When I click the button whose accessible name starts "Search mode: "
      And 60 ms of debounce has elapsed and the fetch has settled
      Then that button's accessible name is "Search mode: mixed"
      And ".dibs-hub-count" reads exactly "21 items of 999"
      When I click the button whose accessible name starts "Search mode: "
      And 60 ms of debounce has elapsed and the fetch has settled
      Then that button's accessible name is "Search mode: exact"
      And ".dibs-hub-count" reads exactly "0 items of 999"
      And no character was typed into the search field after the first "When"

    # 21 / 0 / 21 / 0 alternating is what makes this non-vacuous. A single count would pass
    # against a panel that ignored the chip entirely, because "21" is also fuzzy's answer.

    Scenario: every request names the mode the chip is displaying [DIBS-066 #5]
      Given the search mode is "fuzzy"
      When I click the button whose accessible name starts "Search mode: " 4 times, waiting
        60 ms of debounce and a settled fetch after each click
      Then for each of the 4 observations the "mode" argument of the most recent "list_clips"
        call equals the mode named in that button's aria-label
      And the set of modes observed across the 4 observations has exactly 4 members

    # Asserted against the chip's own label rather than against the string "fuzzy": a scenario
    # comparing the wire to a literal would pass against a backend that read the setting out of
    # band, which is the fixture default and therefore the same answer (strategy.md §7.6).

    @pending-harness
    Scenario: a burst of eight characters costs one request, not eight [DIBS-066 #6]
      # NEEDS: page.clock.install() and a clock-driven settle(), so the 60 ms debounce is DRIVEN
      # rather than raced. The draft tagged this @pending-harness for a missing call recorder; the
      # recorder exists and this scenario ran green unloaded, then failed at workers=2 with
      # `list_clips` carrying "e30" — because no input driver available here can put two value
      # changes 20 ms apart. Measured: CDP keystrokes 15-88 ms apart; in-page dispatch 16-51 ms,
      # the gap being the panel's own re-render of 999 rows. The control at 100 ms gaps emits all
      # eight prefixes, so the debounce is real and Tier 1 cannot time it. The three measurements
      # and the mechanism that would fix it are in features/_support/steps.ts.
      Given the search mode is "exact"
      And the recorded IPC calls have been cleared
      When I type the 8 characters "e3085f63" with no pause longer than 20 ms between them
      And 60 ms of debounce has elapsed and the fetch has settled
      Then exactly 1 "list_clips" call carries query "e3085f63"
      And no "list_clips" call carries any of "e", "e3", "e30", "e308", "e3085", "e3085f",
        "e3085f6"

    # This is the vacuous debounce test rewritten. The old one read the recorded calls before the
    # timer fired and therefore asserted that no query was sent — the opposite of the shipped
    # design — while passing. The prefix list is what makes the claim falsifiable: a panel with no
    # debounce sends all 8 and fails on the second Then, not the first.

    Scenario: a half-typed regular expression names the fault instead of emptying the list [DIBS-066 #7]
      Given the search mode is "regex"
      When I type "(unclosed" into the field labelled "Search clipboard history"
      And 60 ms of debounce has elapsed and the fetch has settled
      Then the button whose accessible name starts "Search mode: " carries data-invalid "true"
      And ".dibs-empty" contains the text "Incomplete regular expression"
      And ".dibs-empty .dibs-hub-meta" contains the text "Unterminated group"
      And no listbox labelled "Clipboard history" is in the document

    # "Unterminated group" is V8's wording and Playwright drives Chromium, so it is stable for
    # this harness and would need changing for any other engine. The message is the renderer's
    # own (search.ts -> ClipboardSurface.tsx), not Rust's: this pattern fails to compile in
    # JavaScript too, so it never reaches the store.

    Scenario: the match is marked once, in the row the store returned [DIBS-066 #8]
      Given the search mode is "exact"
      When I type "e3085f63" into the field labelled "Search clipboard history"
      And 60 ms of debounce has elapsed and the fetch has settled
      Then the single option in "Clipboard history" contains exactly 1 "mark" element
      And that "mark" element's text is exactly "e3085f63"
