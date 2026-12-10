# DIBS-M42 #3, read from the other side: not "does the row say which of how many it is" but
# "does anything say which row is live".
#
# Spec: ../../../dibs-spec/30-capabilities/dibs-only/DIBS-M42-every-row-has-an-accessible-identity.md
#
# WHY THESE SCENARIOS CITE DIBS-M42 #3 AND WHAT THAT REFERENCE DOES NOT COVER.
# DIBS-M42 is `partial`, and E-05's Decision 1 names the reason: "nothing announces which row is
# live". The capability's seven criteria cover the row's *identity* — role, aria-selected,
# aria-posinset, aria-setsize — and #3 is the one that reads a row's attributes off a clip-list
# component, so it is the nearest criterion whose own subject these scenarios are about. None of
# the seven mentions `aria-activedescendant`, `role="combobox"`, `aria-controls` or
# `aria-expanded`, so the wiring below is asserted here against no criterion of its own. The
# criterion it wants is DIBS-M54's, which E-05's T-05.2 writes in a later wave; DIBS-M54 is
# `claimed` in 00-meta/ID-REGISTER.tsv and has no file on disk, so naming it here would cite a
# capability that does not exist. Re-point all three scenarios at DIBS-M54 when it lands — and add
# DIBS-M42 an eighth criterion, or move this file, depending on which spec ends up owning the
# combobox relationship.
#
# WHY "THE ONE role=listbox" IS NOT A PREMISE ANY SCENARIO HERE CAN USE. In Clips scope with the
# shipped fixture there are **two**: PinnedSection renders one and VirtualList renders the other.
# DIBS-M42 criterion 1 asserts there is exactly 1 — and all three of its citations are to
# UnifiedList, which is the **All** scope's single sectioned list. The number holds there and does
# not hold in Clips. T-05.4's criterion 2 inherits the same assumption. Both are reported rather
# than worked around; scenario 1 below picks a query with no pinned matches, which is the one
# Clips state in which "the one listbox" is literally true, and says so in its own premise.

@domain:ime-and-focus
Feature: The command field says which row is live

  The search field holds DOM focus from the moment the panel opens until it closes. So the list
  is never focused — it is addressed: `role="combobox"` on the field, `aria-controls` naming the
  listbox, `aria-activedescendant` naming the one option carrying `aria-selected="true"`. These
  scenarios read that wiring, including the two states where part of it is correctly absent and
  the one state where it is absent and should not be.

  @DIBS-M42
  Rule: the field names the listbox it controls and the option that is live

    Background:
      Given the dev:web harness is serving the 999 clips from "src/fixtures/clips.json"
      And "clipboard.historySize" is 0
      And "appearance.showFooter" is true
      And the window is 860 by 800 pixels in the light theme
      And the panel is in "clips" mode
      And the first unfiltered page has settled

    # The query and the mode are `[DIBS-066 #1]`'s, reused deliberately: that scenario already
    # establishes — and the fixture contract already records — that this SHA reaches exactly one
    # clip and that none of the six pinned clips is among them. That gives this scenario the one
    # Clips state with a single `role="listbox"` and a live row inside it, so every assertion
    # below is about the wiring rather than about which of two lists the selection happens to be
    # in. `dibs-hub-cliplist-opt-0` is spelled out rather than derived because `aria-activedescendant`
    # takes an IDREF and a literal is the only thing a scenario can compare against; the two
    # steps that name it are a pair, and it is the pair that is the assertion — one says the field
    # points at that id, the other says that id is the selected option. Either alone passes
    # against a dangling pointer.
    Scenario: the field addresses the one history row rather than focusing it [DIBS-M42 #3]
      Given the search mode is "exact"
      When I type "e3085f63" into the field labelled "Search clipboard history"
      And 60 ms of debounce has elapsed and the fetch has settled
      Then the listbox labelled "Clipboard history" contains exactly 1 option
      And no element labelled "Pinned clips" is in the document
      And "input[aria-label='Search clipboard history'][role='combobox']" is in the document
      And "input[aria-label='Search clipboard history'][aria-autocomplete='list']" is in the document
      And "input[aria-label='Search clipboard history'][aria-expanded='true']" is in the document
      And "input[aria-label='Search clipboard history'][aria-controls='dibs-hub-cliplist']" is in the document
      # `aria-controls` resolving is a separate claim from `aria-controls` being present, and it is
      # the one that fails silently: an IDREF naming nothing reads to a screen reader as a combobox
      # with no popup.
      And "#dibs-hub-cliplist[role='listbox'][aria-label='Clipboard history']" is in the document
      And "input[aria-label='Search clipboard history'][aria-activedescendant='dibs-hub-cliplist-opt-0']" is in the document
      And "#dibs-hub-cliplist-opt-0[role='option'][aria-selected='true']" is in the document
      # "Exactly one" is the step's own contract — it asserts a count of 1 — and the combobox
      # pattern is strict about it: two live options is two answers to "which row does ↵ act on".
      And "#dibs-hub-cliplist [role='option'][aria-selected='true']" is in the document

    # The state where half the wiring is correctly absent, which is the half a cheap
    # implementation gets wrong by hardcoding `aria-expanded="true"`. No rows means no popup, so
    # there is nothing to control and nothing to be active — but the field must *stay* a
    # combobox, because a role that appears and disappears as the user types is a role change
    # under a screen reader mid-interaction.
    Scenario: a query that matches nothing collapses the popup and keeps the role [DIBS-M42 #3]
      Given the search mode is "exact"
      When I type "zzqqxxnomatchzzqqxx" into the field labelled "Search clipboard history"
      And 60 ms of debounce has elapsed and the fetch has settled
      Then no listbox labelled "Clipboard history" is in the document
      And "input[aria-label='Search clipboard history'][role='combobox']" is in the document
      And "input[aria-label='Search clipboard history'][aria-expanded='false']" is in the document
      And "input[aria-label='Search clipboard history'][aria-controls]" is absent from the document
      And "input[aria-label='Search clipboard history'][aria-activedescendant]" is absent from the document

    # @fails-today, and this is the gap rather than a stale tag. `PinnedSection` renders its own
    # `role="listbox"` with its own options and takes no `id`, so the six pinned rows have no ids
    # for `aria-activedescendant` to name. With the shipped fixture the selection *starts* on a
    # pinned row, so this is the panel's opening state: a VoiceOver user arrowing through the
    # pinned section hears nothing about which row is live until the selection crosses into the
    # history list.
    #
    # The fix is one `id` prop on src/surfaces/clipboard/PinnedSection.tsx, mirroring
    # VirtualList's — the file is outside the paths this change was allowed to write, which is why
    # the hole is recorded as a red scenario instead of closed. When it is closed, this scenario
    # passes, which FAILS the run (strategy.md §7.8) and forces DIBS-M42 off `partial` in the same
    # change.
    #
    # The first three steps are the control and they come first on purpose. "The field names no
    # live row" is also satisfied by a panel with no selection at all and by a pinned section that
    # was never drawn, so the run has to show that there are six pinned rows, that one of them is
    # the selected one, and that the history list holds no selection — before the absence below is
    # evidence about ids rather than about the fixture.
    @fails-today
    Scenario: the field names the live row when that row is one of the six pinned ones [DIBS-M42 #3]
      Then ".dibs-hub-pins-count" reads exactly "6"
      And "section.dibs-hub-pins [role='option'][aria-selected='true']" is in the document
      And "#dibs-hub-cliplist [role='option'][aria-selected='true']" is absent from the document
      And "input[aria-label='Search clipboard history'][aria-activedescendant]" is in the document

    # T-05.4 criterion 3's Tier 1 half. The first scenario above reads the wiring at rest; this one
    # reads it while the selection moves, which is the state it exists for — an `aria-selected`
    # attribute that is correct in one frame and an `aria-activedescendant` that does not follow it
    # is a failure no static assertion can see.
    #
    # THE ARITHMETIC, because the criterion says 3 and the last step says 4. Criterion 3 asks for
    # three ArrowDowns and three distinct ids. The id the field names *before* the first press is
    # recorded as well, which makes four — and recording it is what turns "three distinct values"
    # into "the live row moved three times". Three distinct ids are also produced by a selection
    # that cycles among three rows in any order, and by one that ends where it started; four
    # recorded values that are distinct and strictly increasing in DOM order are not.
    #
    # Two things are asserted per press rather than only at the end, and both are the point.
    # `changed because of that key` catches a build whose attribute goes stale for a press and
    # recovers before the last step reads it. And `is recorded` is not a passive reader: it
    # asserts, as it records, that the id it saw resolves to an option carrying
    # `aria-selected="true"` — because three distinct ids that resolve to nothing, or to rows the
    # selection never visited, pass a distinctness check while telling a screen reader to announce
    # a row the user is not on, which is worse than emitting no attribute at all.
    #
    # The composition is scaffolding and not the subject, exactly as in DIBS-419's file: both of
    # this harness's key-press steps are composition-scoped, so the scenario opens one, commits it,
    # and presses with none active. Composing `SELECT` rather than typing it also supplies the
    # query, which is the premise this scenario needs: in exact mode it matches none of the six
    # pinned clips, so the pinned section is not drawn and the selection starts on a history row
    # that has an id. `at least 4` is a floor because three presses need four rows and not a
    # particular total — writing the fixture's current count here would make adding one clip to
    # src/fixtures/clips.json break a test about `aria-activedescendant`
    # (40-validation/fixture-contract.md §5.4).
    Scenario: three ArrowDowns name three further rows, in the order the options are drawn [DIBS-M42 #3]
      Given the search mode is "exact"
      When I compose "SELECT" through an input method into the field labelled "Search clipboard history"
      And the composition commits
      And 60 ms of debounce has elapsed and the fetch has settled
      Then the listbox labelled "Clipboard history" contains at least 4 options
      And no element labelled "Pinned clips" is in the document
      And the live option the field names is recorded

      When I press "ArrowDown" now that the composition has committed
      Then document.activeElement is the input labelled "Search clipboard history"
      And the live option the field names changed because of that key
      And the live option the field names is recorded
      When I press "ArrowDown" now that the composition has committed
      Then document.activeElement is the input labelled "Search clipboard history"
      And the live option the field names changed because of that key
      And the live option the field names is recorded
      When I press "ArrowDown" now that the composition has committed
      Then document.activeElement is the input labelled "Search clipboard history"
      And the live option the field names changed because of that key
      And the live option the field names is recorded

      Then the 4 recorded live option ids are distinct and in the order the options are drawn
