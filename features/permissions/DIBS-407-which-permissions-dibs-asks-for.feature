# DIBS-407 — the Permissions pane, read in the four states `npm run dev:web` can reach and the one
# it cannot.
#
# Spec: ../../../dibs-spec/30-capabilities/permissions/DIBS-407-which-permissions-dibs-asks-for.md
#
# ╔══════════════════════════════════════════════════════════════════════════════════════════════╗
# ║ TWO OF THIS CAPABILITY'S `[fails-today]` TAGS ARE SPENT, AND THAT IS WHY TWO SCENARIOS BELOW ║
# ║ CARRY NO TAG. Re-measured at app `fc0acf3`, read from `git show fc0acf3:` rather than from a ║
# ║ working tree.                                                                                ║
# ╚══════════════════════════════════════════════════════════════════════════════════════════════╝
#
# **Criterion 1** is `[web] [fails-today]` on the premise that the pane renders **3** rows and that
# the fourth — `Paste-back` — "does not exist yet". It exists. `PermissionsPane.tsx:198-203` renders
# it **unconditionally**, between Accessibility and the pasteboard gate, with
# `state={PASTE_ROW_STATE[paste.kind]}` and a note from `pasteRowNote`. So the pane renders four rows
# on this machine's OS and three on an OS below 15.4, which is what criteria 1 and 3 ask for.
#
# **Criterion 9** is `[web] [fails-today]` on the premise that "the screen accounts for the second
# reason paste-back cannot work" is false because `PermissionsReport` has three fields and none is
# the layout. The premise is still true of `PermissionsReport` and the conclusion no longer follows:
# the pane does not widen that struct, it makes a **second round trip** to `paste_readiness`
# (`PermissionsPane.tsx:99-101`) and derives the verdict with `pasteStateFrom` — the same function
# the clipboard banner reads. The file states that as the decision rather than as a convenience
# (`:30-37`). So the layout *is* accounted for, by a mechanism criterion 9 did not consider.
#
# **Criterion 9 is nonetheless the one place in this file where a tag IS warranted, and it took two
# scenarios to say so.** *Accounting for* the layout shipped; the WORD the pill wears for it did not,
# and `CONTINUE.md`'s open queue plus `TKT-074` both call that word a defect. So criterion 9 is split:
# the untagged scenario asserts the part that shipped (the layout is named, and no permission will fix
# it), and a second `@fails-today` scenario asserts the part that has not (the pill reads neither
# `Granted` nor `Not granted`). A single scenario could not carry both, because an untagged step
# reading the pill as it is today would make this suite REQUIRE the defect. The long block above that
# scenario is the argument.
#
# Both spent tags are reported rather than edited: `30-capabilities/permissions/` is outside this
# stream's lease. Both have a ticket. What matters for this file is that a scenario asserting what the
# product already does must not be tagged `@fails-today`, because §7.8 makes such a scenario fail the
# run — so tagging from the spec's word rather than from a measurement would have handed back a red
# tier and called it a drift detector working. The converse is equally a defect and is the easier one
# to commit by accident: a scenario asserting what the product does WRONG must not be left untagged,
# because §7.8 has no mirror and nothing would ever complain.
#
# ## THE CITATIONS IN DIBS-407 ARE SYSTEMATICALLY STALE AND THE SPEC'S PROSE IS NOT
#
# Measured, because it changes how this file was written. DIBS-407 cites `PermissionsPane.tsx` at
# `:96`, `:128`, `:129`, `:153`, `:157-160`, `:190` and `:220-229`. At `fc0acf3` the pasteboard-gate
# conditional is `:205` (cited `:128`), `STATE_LABELS` is `:297-306` (cited `:220-229`), the state
# span is `:289` (cited `:190`), `openPane` is `:110-114` (cited `:69-73`) and the Login items note
# is `:234-237` (cited `:157-160`). Every one of those still resolves to a real line of a real file,
# which is why no gate sees it — `00-meta/check-specs.py` checks that a citation's path exists and
# its line is in range, and all of these are. This is lesson 19 in `CONTINUE.md` exactly: *"a line
# that still resolves to a real, on-topic, unchanged-looking sentence about something else."* So
# **every selector in this file was derived from the source by name**, never from a line in the spec.
#
# ## THE SAME PANE IS OWNED BY TWO CAPABILITIES, AND THE CLAUSE THESE SCENARIOS CLOSE IS NAMED BY
# ## THE OTHER ONE AS A GAP
#
# `DIBS-M39` — *"The permissions pane has five state words, and the one for a grant macOS will not
# report is not a tick"* — has seven `[web]` criteria over this same pane, and its criterion 2 is
# `DIBS-407` criterion 2 in different words. Its `## Scenarios` row for that criterion is explicit
# about what is missing: the existing vitest test *"holds the text half; the `data-state` and
# not-by-colour-alone clauses are `[needs-a-test]`"*, with a `PROPOSED` vitest named
# `states every row's grant in words as well as in colour`.
#
# **That is exactly the clause the scenarios below assert, and they assert it as a PAIR in a real
# browser rather than in jsdom** — the attribute the stylesheet colours and the text a screen reader
# reads, on the same row, in four of the five states. So the gap `DIBS-M39` names is closed at a
# higher tier than the one it proposed. Two consequences, both reported rather than resolved:
#
#   * **`DIBS-407` #2 and `DIBS-M39` #2 are one claim in two capabilities**, in two domains, with two
#     proposed proofs. §7.2 is one feature file per capability, so a second file for this pane under
#     `features/dibs-only/` would be the wrong answer; these scenarios cite the permissions-domain
#     owner, whose subject the pane is, and name `DIBS-M39` here instead.
#   * **`DIBS-M39` #1 — `Checking…` before the first answer — is already HELD**, by
#     `it('shows Checking… before the first answer rather than Not granted')`
#     (`src/surfaces/settings/PermissionsPane.test.tsx:153`; `DIBS-M39` cites `:108`, which at
#     `fc0acf3` is a comment inside a different test). The `@pending-fixture` scenario at the bottom
#     of this file is therefore not a coverage gap in the product; it is the record that **Tier 1
#     cannot reach a state vitest can**, because jsdom's `invoke` is a `vi.fn()` the test controls
#     and this harness's is the app's own module. That asymmetry is worth a skip with a reason rather
#     than a deletion.
#
# ## THE SECOND, INDEPENDENT LINE OF EVIDENCE THAT CRITERIA 1 AND 9 ARE SATISFIED
#
# The header above argues it from the component source. The app's own vitest suite argues it from the
# other side, in test names written for exactly these two facts:
#
#   * `it('is a fourth row that names the layout the grant cannot fix')`
#     (`src/surfaces/settings/PermissionsPane.test.tsx:213`) — the **fourth row** criterion 1 says
#     *"does not exist yet"*, and the **layout** criterion 9 says the screen does not account for.
#   * `it('stops the accessibility row promising what the layout vetoes')` (`:226`) and
#     `it('reports both reasons at once, and still offers one route to the pane')` (`:254`).
#
# Two independent sources agreeing is why the four scenarios below carry no `@fails-today` tag with
# any real risk: the behaviour they assert is already asserted in jsdom against the same components,
# and what these add is the real browser, the real stylesheet, the real surface router, and the
# `data-state`-plus-text pair that `DIBS-M39`'s own `## Scenarios` row calls `[needs-a-test]`.
#
# `DIBS-M39`'s citations into this file are stale in the same way `DIBS-407`'s are, and by a similar
# shift: it cites `:37` for `POLL_MS` (now `:62`), `:128` for the pasteboard-gate conditional (now
# `:205`), `:203-205` for the colour-blind sentence (now `:281`), `:222-223` for `STATE_LABELS`'
# `unknown` arm (now `:302`) and `:141-149` for *"no answer to read back"* (now `:209`). Every one
# resolves. None is checked.
#
# ## Why the pane is opened from the sidebar and not with ⌘,
#
# Criteria 1 and 3 say *"opened by pressing ⌘,"*. ⌘, is the hub's chord
# (`src/surfaces/clipboard/ClipboardSurface.tsx:2371`), not this surface's, so a standalone
# `?surface=settings` page has no chord to press, and the hub's overlay route mounts the clipboard
# panel underneath where every bare `.dibs-root` selector resolves twice. The sidebar reaches the same
# pane — `Permissions` is one of two `EXTRA_PANES` (`src/surfaces/settings/panes.ts:22`) — and the
# chord half is asserted in `features/shortcuts/DIBS-430-chords-match-physical-keys-not-glyphs.feature`,
# where it is the subject rather than the vehicle. Recorded rather than quietly substituted.
#
# ## The row ORDER is pinned and the criteria do not require it
#
# Every row is addressed as `.dibs-settings-card .dibs-perm-row:nth-child(N)` with its own title
# asserted at the same N. Two reasons, and the second is the one that makes it an assertion rather
# than a convenience. First: it is the only form available, because nothing in the row's markup
# carries the permission's identity — `PermissionRow` renders `data-state` and three class names and
# no id, and `data-state` is not unique (two rows read `granted` in the default state), so a row can
# only be named by what it says, which is §7.5. Second: the order is a claim the pane makes about
# itself — *"Directly below Accessibility, because it is the consequence of the row above"*
# (`src/surfaces/settings/PermissionsPane.tsx:180-183`) — and a Paste-back row that drifted away from
# the Accessibility row it explains would be a real regression no criterion currently names. The
# title-at-N assertion is what turns position into identity; a state read at N without it would be a
# claim about whichever row happened to be there.
#
# ## What to break to make each scenario go red
#
#   1 — delete the `Paste-back` `PermissionRow` (back to three rows), or hard-code
#       `pasteboardGated` false, or give the unobservable pasteboard row a `granted`/`missing` state
#       instead of `unknowable`.
#   2 — drop the `<span className="dibs-perm-state">{STATE_LABELS[state]}</span>`
#       (`:289`) and leave `data-state` to carry the verdict as colour alone. That is the exact
#       failure criterion 2 exists to prevent and it is one deleted span away.
#   3 — make `request_accessibility`'s absence stop reaching the row: return `granted: true`
#       regardless, or drop the `report?.accessibility !== true` guard on the button block (`:157`).
#   4 — collapse `paste_readiness` into `permissions_state`, or make `pasteRowNote`'s
#       `layoutHasNoV` arm stop naming `paste.layout`. Either makes the screen silent about the one
#       reason no permission fixes.
#
# The fifth is the inverse and is listed apart, because it is the only scenario here that is red
# TODAY: the `@fails-today` pill scenario goes GREEN when `TKT-074` lands a word that is neither
# `Granted` nor `Not granted`, at which point §7.8 fails the run until the tag is dropped. It is red
# now on purpose and there is nothing to break to achieve that.
#
# ## ⚠ THE ONE TIMING AXIS IN THIS FILE, NAMED BECAUSE `retries: 0` MEANS A FLAKE IS A MISSING AXIS
#
# **Every scenario here races a 2-second poller against a 120 ms quiet-window detector, and that is
# worth writing down even though the arithmetic says it is safe.** It is not disclosed anywhere else
# and `playwright.config.ts:46` is `retries: 0` with the comment *"A flake is a missing axis
# (screenshot-policy §10.3), not a retry"* — so an undisclosed axis here would be charged to this file
# the first time it bites.
#
# The mechanism, measured: `I open the "Permissions" section of Settings` ends in `World.settle()`
# (`features/_support/steps.ts`), and `settle()` reads the recorded-call count, waits `QUIET_MS` = 120,
# reads it again, and calls the wire quiet when the two agree — retrying under `expect.poll` with a
# **10 000 ms** budget (`features/_support/world.ts:58`, `:213-234`). Meanwhile `PermissionsPane` calls
# `permissions_state` **and** `paste_readiness` on mount and then every `POLL_MS` = 2000
# (`src/surfaces/settings/PermissionsPane.tsx:62`, `:104-108`). So a single 120 ms sample straddles a
# tick about 6% of the time (120/2000), and `settle()` simply samples again.
#
# **Why it is safe rather than lucky:** the budget is 10 s and the poller fires every 2 s, so there are
# roughly 1.9 s of quiet wire between consecutive ticks and `settle()` needs 120 ms of it. It cannot run
# out of windows; it can only be delayed. **What would make it unsafe, stated so the next person
# recognises it:** a poller faster than ~240 ms would leave no quiet window at all and `settle()` would
# fail with *"the wire never went quiet"* rather than flake — which is the better failure, and is why
# this is disclosed as an axis rather than worked around. **Not** fixed by widening `QUIET_MS` or the
# budget: both would hide the real failure (a wire that is genuinely never quiet) behind a longer wait.
# `world.ts` is shared harness and a change there reaches all eight feature files.
#
# ## The fifth `RowState`, and the only honest tag for it
#
# Criterion 2 says *"for all five values of `RowState`"*. Four are reachable here: `granted` and
# `optional` and `unknowable` in the shipped double, `missing` through
# `__setAccessibilityGranted(false)`. The fifth is `unknown`, whose label is `Checking…`
# (`:302`) and whose cause is *"before the first answer arrives"* — so reaching it means holding
# `permissions_state` unanswered, which no arm of `src/ipc/mock.ts` can do. That scenario is
# `@pending-fixture` with a `NEEDS:` naming what it waits on, rather than absent: criterion 2's
# coverage is four fifths and the suite should say which fifth is missing.

@domain:permissions
Feature: One screen lists every permission Dibs can need

  The Permissions pane is a live report about the operating system rather than a list of values. It
  has to say which permissions exist, which of them it cannot observe, which of its rows is not a
  permission at all, and it has to say each of those as text rather than as a colour — because this
  is the one screen where misreading the state sends somebody to change a setting that was already
  right.

  @DIBS-407
  # 0.3.0 (stream M) appended Calendars and Reminders after Login items — asked on first use, so
  # after the four rows about pasting — and every positional claim below still holds: they are
  # rows 5 and 6. Never asked, both read `Optional`, as Login items does, so the claims about the
  # Login items row name it by position (`:nth-child(4)`) rather than by its state. The count is
  # six; the capability's own text (`dibs-spec`, DIBS-407) still says four and needs the same
  # change, which this repository cannot make.
  Rule: the pane names four rows about pasting, then Calendars and Reminders, says where each stands in words, and says so for both reasons paste-back can fail

    Background:
      Given the settings surface is open

    # Criterion 1, UNTAGGED, and the header says why. The row count is the first assertion in the
    # scenario and it is deliberately first: `toHaveCount` auto-retries, and the pane renders three
    # rows before `permissions_state` answers and four after (`PermissionsPane.tsx:205`), so
    # `:nth-child(3)` resolves to exactly one element in both states and to a *different row* in
    # each. Every positional assertion below it is only unambiguous once the count has settled.
    #
    # `Ask macOS` and nothing else: criterion 1 excludes `Granted`, `Not granted` and `Unknown` by
    # name, and `reads exactly` covers all three exclusions at once. One of those exclusions is
    # vacuous and the spec says so — `Unknown` is not a string this pane can render, because
    # `STATE_LABELS` maps the `unknown` state to `Checking…` — and it is kept there deliberately, so
    # it is not re-stated as a step here.
    Scenario: four rows, and the one macOS gives no way to check says so [DIBS-407 #1]
      When I open the "Permissions" section of Settings
      Then ".dibs-perm-row" matches exactly 6 elements
      And ".dibs-settings-card .dibs-perm-row:nth-child(1) .dibs-perm-title" reads exactly "Accessibility"
      And ".dibs-settings-card .dibs-perm-row:nth-child(2) .dibs-perm-title" reads exactly "Paste-back"
      And ".dibs-settings-card .dibs-perm-row:nth-child(3) .dibs-perm-title" reads exactly "Paste from Other Apps"
      And ".dibs-settings-card .dibs-perm-row:nth-child(4) .dibs-perm-title" reads exactly "Login items"
      And ".dibs-settings-card .dibs-perm-row:nth-child(3) .dibs-perm-state" reads exactly "Ask macOS"
      # The row that asks rather than reports has no state to be granted, so it draws no state
      # attribute value shared with a permission that has one. Asserted as a count rather than on
      # the row, because the claim is that exactly one row in the pane is unobservable — a second
      # would mean some permission had been quietly reclassified as unknowable.
      And ".dibs-perm-row[data-state='unknowable']" matches exactly 1 element

    # Criterion 2, UNTAGGED. Three of the five `RowState` values, each asserted as a PAIR: the
    # `data-state` attribute, which is what the stylesheet colours, and the text inside
    # `.dibs-perm-state`, which is what a colour-blind user reads. The pair is the criterion. Reading
    # the text alone would pass against a pane that had stopped colouring anything, and reading the
    # attribute alone is the failure the criterion is about.
    #
    # `granted` is addressed positionally and the other two by attribute, and the asymmetry is
    # forced: two rows read `granted` in this state (Accessibility, and Paste-back as its
    # consequence), so `[data-state='granted'] .dibs-perm-state` is two elements and `reads exactly`
    # requires one. The count step above it is what makes "two" a claim rather than an accident.
    Scenario: every row says where it stands in words and not only in colour [DIBS-407 #2]
      When I open the "Permissions" section of Settings
      Then ".dibs-perm-row" matches exactly 6 elements
      And ".dibs-perm-row[data-state='granted']" matches exactly 2 elements
      And ".dibs-settings-card .dibs-perm-row:nth-child(1) .dibs-perm-title" reads exactly "Accessibility"
      And ".dibs-settings-card .dibs-perm-row:nth-child(1) .dibs-perm-state" reads exactly "Granted"
      And ".dibs-perm-row[data-state='unknowable'] .dibs-perm-state" reads exactly "Ask macOS"
      And ".dibs-settings-card .dibs-perm-row:nth-child(4) .dibs-perm-state" reads exactly "Optional"
      # And the row that is not a permission says it is not one, in the note rather than in the
      # state word — `Optional` alone would read as an optional permission.
      And ".dibs-settings-card .dibs-perm-row:nth-child(4) .dibs-perm-note" contains the text "Not a permission"

    # The fourth `RowState`, and the prompt that only exists while the grant is missing. UNTAGGED:
    # `__setAccessibilityGranted` is an existing export and `40-validation/fixture-contract.md` §3's
    # table already records it as the reason *"a criterion about the degraded path is still `web`"*.
    #
    # The grant is arranged BEFORE the section is opened, and that ordering is the whole reason this
    # scenario needs no wall-clock wait. `PermissionsPane` reads `permissions_state` on mount and
    # then every `POLL_MS` = 2000 (`:62`, `:104-108`); the pane is not mounted until the sidebar
    # click, so its first read already sees the arranged answer. Flipping the flag afterwards would
    # make the scenario wait on a poll, which is a sleep by another name.
    #
    # The button is the second half and not decoration. A pane that said `Not granted` and offered
    # nothing is the §1.1 failure in report shape: the primary control is the system *prompt*,
    # because the System Settings route ends at a `+` and a file picker, which is the step most
    # people abandon (`PermissionsPane.tsx:4-11`).
    Scenario: the grant absent reads "Not granted" in words, and offers the prompt [DIBS-407 #2]
      Given the Accessibility grant is absent in the harness
      When I open the "Permissions" section of Settings
      Then ".dibs-perm-row" matches exactly 6 elements
      And ".dibs-perm-row[data-state='missing']" matches exactly 2 elements
      And ".dibs-settings-card .dibs-perm-row:nth-child(1) .dibs-perm-title" reads exactly "Accessibility"
      And ".dibs-settings-card .dibs-perm-row:nth-child(1) .dibs-perm-state" reads exactly "Not granted"
      And "button.dibs-perm-primary" reads exactly "Allow Accessibility"
      # The consequence row names the row that fixes it rather than repeating its two buttons.
      And ".dibs-settings-card .dibs-perm-row:nth-child(2) .dibs-perm-title" reads exactly "Paste-back"
      And ".dibs-settings-card .dibs-perm-row:nth-child(2) .dibs-perm-state" reads exactly "Not granted"
      And ".dibs-settings-card .dibs-perm-row:nth-child(2) .dibs-perm-note" contains the text "Blocked by Accessibility above"
      # And it does not tell a user whose grant is missing that no permission will fix it — the two
      # reasons have two sentences and this is the control that they are not one sentence.
      And ".dibs-settings-card .dibs-perm-row:nth-child(2) .dibs-perm-note" contains no substring "granting one will not change it"

    # Criterion 9's subject, UNTAGGED, and the header says why its `[fails-today]` is spent.
    #
    # This scenario asserts the part of criterion 9 that is SETTLED and shipped: the screen accounts
    # for the layout, names it, and says no permission will fix it. The part that is NOT settled — the
    # word on the pill — is split out below under `@fails-today` and is asserted nowhere in this
    # scenario, because an untagged step reading `Not granted` would make the suite require a label
    # `CONTINUE.md` lists as an open defect.
    #
    # The layout NAME is asserted because naming it is the message. A user told "paste-back is off"
    # goes hunting for a grant; a user told which keyboard it is reaches for ⌘Space. The name
    # asserted is the one this scenario's own `Given` supplied, so the assertion is that the string
    # travelled rather than that a literal matches a literal.
    Scenario: a layout with no v is accounted for on the screen, and named [DIBS-407 #9]
      Given the keyboard layout in force is "Turkmen", which has no key that types v
      When I open the "Permissions" section of Settings
      Then ".dibs-perm-row" matches exactly 6 elements
      # The grant is still honestly reported — this row is about a permission and the permission is
      # granted — and it has lost the promise it cannot keep.
      And ".dibs-settings-card .dibs-perm-row:nth-child(1) .dibs-perm-title" reads exactly "Accessibility"
      And ".dibs-settings-card .dibs-perm-row:nth-child(1) .dibs-perm-state" reads exactly "Granted"
      And ".dibs-settings-card .dibs-perm-row:nth-child(1) .dibs-perm-note" contains the text "has no ⌘V to press"
      And ".dibs-settings-card .dibs-perm-row:nth-child(1) .dibs-perm-note" contains the text "See the Paste-back row"
      # The consequence row carries the reason, the layout's name, and the fact that no permission
      # will fix it.
      And ".dibs-settings-card .dibs-perm-row:nth-child(2) .dibs-perm-title" reads exactly "Paste-back"
      And ".dibs-settings-card .dibs-perm-row:nth-child(2) .dibs-perm-note" contains the text "Turkmen"
      And ".dibs-settings-card .dibs-perm-row:nth-child(2) .dibs-perm-note" contains the text "granting one will not change it"
      # The pill itself is NOT asserted here. It is the defect, it has its own `@fails-today`
      # scenario below, and an untagged step reading it would pin it green — see the block above.
      # No second button appears for the layout: two buttons for two reasons of which only one is a
      # permission is the confusion this row exists to remove (`:180-197`), and the grant is granted
      # here so the Accessibility row draws none either.
      And "button.dibs-perm-primary" is absent from the document

    # ╔════════════════════════════════════════════════════════════════════════════════════════════╗
    # ║ THE PILL ITSELF, AND IT IS THE ONE THING IN THIS FILE THAT MAY NOT BE ASSERTED UNTAGGED.   ║
    # ╚════════════════════════════════════════════════════════════════════════════════════════════╝
    #
    # `PASTE_ROW_STATE` maps `layoutHasNoV` to `missing` and `STATE_LABELS` maps `missing` to
    # `Not granted`, so the pill reads a refused-permission word for a condition in which **no
    # permission exists to grant and none would help**. That is not a question the product has left
    # open: `CONTINUE.md`'s *"Specified and unowned, app"* queue lists it — *"`PermissionsPane` shows a
    # red `Not granted` pill for a layout problem no grant can fix"* — and `TKT-074` now files it with
    # seven Done-when clauses.
    #
    # **An earlier draft of this file asserted `reads exactly "Not granted"` as an UNTAGGED step inside
    # the scenario above, and that was wrong.** A `.feature` scenario is not a note; it RUNS, and an
    # untagged step is the suite's statement of required behaviour. Had it landed, the suite would have
    # certified a label its own open queue calls a defect, and the day somebody fixed the pill this file
    # would have gone red and read as a regression. §7.8's machinery guards only the opposite direction
    # (a *passing* `@fails-today` fails the run); nothing in `runner.ts` `validate()` can see an untagged
    # scenario pinning a defect green. So the direction is reversed here, deliberately:
    #
    #   * `@fails-today` — red today, which is the honest report, and green the day `TKT-074` lands.
    #   * At that moment §7.8 makes the *run* red until the tag is dropped, so whoever fixes the pill is
    #     brought to this scenario by a failing suite rather than by remembering it exists. That is the
    #     whole reason the tag is preferred over recording the defect in prose.
    #
    # **What is asserted is what `TKT-074` can honestly promise, and not one word more.** Its *Notes*
    # section refuses to pick the replacement string — three documents and `DIBS-254` open question 4
    # have a claim on that choice, and Done-when 1 is the decision — so this scenario asserts the
    # NEGATIVE that every candidate word satisfies, which is Done-when 2 verbatim: *"the `Paste-back`
    # row's `.dibs-perm-state` text is neither `Granted` nor `Not granted`, and it is a non-empty
    # string"*. `Off`, `Unavailable` and a word naming the layout all pass this unchanged; a sixth
    # `RowState` (route a) and a label override on `PermissionRow` (route b) also both pass it, so the
    # scenario does not pre-empt a decision it has no standing to make.
    #
    # `is at most 40 characters long` is the non-emptiness half, and it is reused rather than added for
    # that property exactly: its own definition asserts `text.length > 0` first, with the comment *"a
    # cap is satisfied by an empty element, so … would pass"*. Without it, three `contains no
    # substring` steps would all pass against a pill that had stopped rendering anything — which is the
    # worse failure, because an empty pill is `DIBS-407` criterion 2's state-as-colour-alone. 40 is a
    # true cap on a pill: the longest of the five shipped labels is `Not granted` at 11.
    #
    # Two `contains no substring` steps and not one, because `Granted` is not a substring of
    # `Not granted` — the capital `G` makes them independent, and Done-when 2 excludes both. Dropping
    # the second would leave `Granted` passing, which is the opposite error and the worse one: it would
    # claim paste-back works.
    @fails-today
    Scenario: the layout veto stops wearing the word for a refused permission [DIBS-407 #9]
      Given the keyboard layout in force is "Turkmen", which has no key that types v
      When I open the "Permissions" section of Settings
      Then ".dibs-perm-row" matches exactly 6 elements
      And ".dibs-settings-card .dibs-perm-row:nth-child(2) .dibs-perm-title" reads exactly "Paste-back"
      # Non-empty first, for the reason the step's own definition gives.
      And ".dibs-settings-card .dibs-perm-row:nth-child(2) .dibs-perm-state" is at most 40 characters long
      And ".dibs-settings-card .dibs-perm-row:nth-child(2) .dibs-perm-state" contains no substring "Not granted"
      And ".dibs-settings-card .dibs-perm-row:nth-child(2) .dibs-perm-state" contains no substring "Granted"
      # `TKT-074` Done-when 3: the contradiction is the defect, so the honest row above is asserted in
      # the SAME render. Each clause alone is satisfied by a pane that is pessimistic about everything.
      And ".dibs-settings-card .dibs-perm-row:nth-child(1) .dibs-perm-state" reads exactly "Granted"
      # `TKT-074` Done-when 7: the note was already right and a new word on the pill is not a licence
      # to rewrite it. This is also the control that a fix did not simply blank the row.
      And ".dibs-settings-card .dibs-perm-row:nth-child(2) .dibs-perm-note" contains the text "granting one will not change it"

    # Criterion 2's fifth `RowState`. `@pending-fixture` because reaching `unknown` means holding a
    # command unanswered, and no arm of `src/ipc/mock.ts` can be made to stall — it is the same gap
    # as the one that makes criterion 4 unreachable, one state along.
    @pending-fixture
    Scenario: the Accessibility row says it is still checking before the first answer [DIBS-407 #2]
      # NEEDS: a never-resolving mode on 40-validation/fixture-contract.md §6.11's __failCommand.
      # §6.11 declares FAILURE and not DELAY, so this waits on a second mode nothing in the fixture
      # contract declares yet. Reported to the orchestrator; fixture-contract.md is a shared file
      # and this stream may not write the declaration itself.
      Given the harness leaves every "permissions_state" call unanswered
      When I open the "Permissions" section of Settings
      Then ".dibs-settings-card .dibs-perm-row:nth-child(1) .dibs-perm-title" reads exactly "Accessibility"
      # Not "Not granted", which would flash a red refusal over a permission the user has in fact
      # allowed — which the pane names as the one thing it must not do.
      And ".dibs-settings-card .dibs-perm-row:nth-child(1) .dibs-perm-state" reads exactly "Checking…"

    # Criterion 4. `@pending-fixture` for the reason §3's own table gives: no arm of the mock can be
    # made to fail, which is why every error banner in the product is unreachable in `dev:web`. This
    # is the criterion `40-validation/README.md` means by *"a fourth thing looks like a limit and is
    # a gap"* — write it `[web]` and tag the scenario, do not route it to `native`.
    @pending-fixture
    Scenario: a permission state that could not be read says so in the backend's own words [DIBS-407 #4]
      # NEEDS: 40-validation/fixture-contract.md §6.11's __failCommand, so permissions_state can be
      # made to reject with a named message. Measured absent at app fc0acf3:
      # `rg -o '__failCommand' src/ipc/mock.ts` returns nothing and exits 1, against 2 for
      # `rg -c '__setAccessibilityGranted'` over the same file.
      Given the harness fails every "permissions_state" call with "no backend"
      When I open the "Permissions" section of Settings
      # `role="alert"`, because "Not granted" and "this build cannot check" look identical otherwise
      # and only one of them is fixed in System Settings.
      Then "p.dibs-perm-error[role='alert']" is in the document
      And "p.dibs-perm-error[role='alert']" contains the text "Could not read the permission state"
      And "p.dibs-perm-error[role='alert']" contains the text "no backend"
