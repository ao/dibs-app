# DIBS-130 — a note that matches a word outranks a note that is merely recent
#
# Spec:  ../../../dibs-spec/30-capabilities/notes/DIBS-130-notes-ranked-by-relevance.md
# Draft: ../../../dibs-spec/40-validation/proof/clipboard-search.feature  (this file's source)
#
# FIVE OF THE SIX SCENARIOS NOW RUN. The sixth is blocked on the clock, not on a fixture.
#
# Every scenario here used to carry the pending-fixture tag, because there was no notes fixture at
# all and the mock started `let notes: Note[] = []`. src/fixtures/notes.json now exists, declared in
# 40-validation/fixture-contract.md §6.1-6.4 (the four rows below) and §6.5-6.6 (the two
# NOTE-RANK-TIE-* rows, reached only through `__seedNotes` at src/ipc/mock.ts:561-573). The mock
# imports it and deep-clones per reset (src/ipc/mock.ts:528-542, and __resetMock at :161).
#
# `listNotes` still does not sort, and that is the point (src/ipc/mock.ts:609-647). Ordering is a
# write-time property of the list the mock holds, so the *file's row order is the answer the
# harness gives* — which is why the file is written in production's own order,
# `pinned DESC, updated_at DESC, id DESC`, and not in the order the scenarios below assert. Two
# guards keep it that way:
#
#   1. the Background step re-derives that ORDER BY from the file and fails if the file has been
#      re-sorted (features/_support/steps.ts, `the dev:web harness is serving these note fixtures`);
#   2. [DIBS-130 #1] and #2 carry @fails-today, so a fixture handed to them in the answer's order
#      turns this file RED rather than green — strategy.md §7.8.
#
# What the scenarios say about the app is unchanged from the draft: the capability is `partial`.
# Both branches of store::notes::list order by `n.pinned DESC, n.updated_at DESC, n.id DESC`
# (src-tauri/src/store/notes.rs:175 and :191) and `rg -n 'bm25' src-tauri/src/` → no matches, so
# the two @fails-today scenarios are the specification of the fix. Measured on this schema in
# SQLite 3.51.0: bm25(notes_fts, 10.0, 1.0) is -1.937e-6 for the runbook and -9.514e-7 for the
# shopping list — bm25 is NEGATIVE and more relevant is more negative, so the ORDER BY term is
# ASC. A DESC written from the intuition that higher is better inverts the list and passes
# nothing.
#
# [DIBS-130 #4] is NOT @fails-today, and the draft was wrong to tag it. Criterion 4 is "equal
# relevance falls back to the more recently edited note", and shipped code already orders by
# `n.updated_at DESC` with no relevance term at all — so the observable is the same before and
# after the fix, and there is no failure for @fails-today to assert. Tagging it would make this
# file red for a scenario that is right today. Recorded here because the draft's header claims
# "every scenario in this Rule is @fails-today", which was never true of #3 or #5 either.

@domain:notes
Feature: Ranking a notes search by relevance

  A note is findable by any word in it, and the note that uses the word most is drawn above the
  note that was merely edited most recently. A pin still leads.

  @DIBS-130
  Rule: relevance orders a note search, and a pin still leads

    Background:
      Given the dev:web harness is serving these note fixtures
        | id                | title          | body contains "deploy" | updatedAt                | pinned |
        | NOTE-RANK-RUNBOOK | Deploy runbook | 3 times                | 2026-09-01T00:00:00.000Z | false  |
        | NOTE-RANK-SHOPPING| Shopping       | 1 time                 | 2026-09-21T00:00:00.000Z | false  |
        | NOTE-RANK-STANDUP | Standup        | 0 times                | 2026-09-22T00:00:00.000Z | false  |
        | NOTE-RANK-SCRATCH | Pinned scratch | 1 time                 | 2026-08-01T00:00:00.000Z | true   |
      And the window is 860 by 800 pixels in the light theme
      And the panel is in "notes" mode, reached with "Cmd+4"
      # Notes mode lists the Obsidian vault's notes after the app's own (0.2.0, `vaultRows.ts`).
      # These scenarios are about ranking the app's own notes, so the vault is emptied once the page
      # is up; without this the demo vault's seven notes join every count (11, not 4).
      And the Obsidian vault has no notes

    @fails-today
    Scenario: the note that uses the word three times outranks the one edited yesterday [DIBS-130 #1]
      Given "NOTE-RANK-SCRATCH" is absent from the fixture set
      When I type "deploy" into the field labelled "Search notes"
      And 60 ms of debounce has elapsed and the fetch has settled
      Then the listbox labelled "Notes" contains exactly 2 options
      And the 1st option's ".dibs-hub-notetitle" reads exactly "Deploy runbook"
      And the 2nd option's ".dibs-hub-notetitle" reads exactly "Shopping"

    # Fails on the order, not on the count: the fixture is in production's order, so the harness
    # answers "Shopping", "Deploy runbook" — which is exactly what the spec records as today's
    # behaviour. It goes green when `bm25(notes_fts, 10.0, 1.0) ASC` becomes the second ORDER BY
    # term in store/notes.rs's match branch, and the capability moves off `partial` in the same
    # change.

    @fails-today
    Scenario: a pin still leads, and relevance orders what follows it [DIBS-130 #2]
      When I type "deploy" into the field labelled "Search notes"
      And 60 ms of debounce has elapsed and the fetch has settled
      Then the listbox labelled "Notes" contains exactly 3 options
      And the ".dibs-hub-notetitle" values in order are "Pinned scratch", "Deploy runbook", "Shopping"
      And the 1st option carries aria-posinset "1" and aria-setsize "3"

    # "Pinned scratch" is both the least relevant of the three and the oldest, so it can only be
    # first because `n.pinned DESC` stayed the outermost term. Today the harness answers
    # "Pinned scratch", "Shopping", "Deploy runbook" — the pin already leads, and the two that
    # follow it are in recency order rather than relevance order.

    Scenario: an empty query keeps ordering notes by recency [DIBS-130 #3]
      When I read the notes list with the search field empty
      Then the listbox labelled "Notes" contains exactly 4 options
      And the ".dibs-hub-notetitle" values in order are "Pinned scratch", "Standup", "Shopping",
        "Deploy runbook"

    # Not @fails-today: this is the behaviour that must NOT change. The empty branch keeps its
    # recency order, and this scenario is the regression net that says so before the match branch
    # is touched. It is also the one scenario whose assertion and the fixture's declared order
    # coincide — deliberately, because asserting today's order is the whole of its job.

    Scenario: equal relevance falls back to the more recently edited note [DIBS-130 #4]
      Given two further note fixtures "NOTE-RANK-TIE-OLD" and "NOTE-RANK-TIE-NEW" whose bodies
        each contain "deploy" exactly once, whose titles are both "Tie", and whose updatedAt
        values are "2026-09-10T12:00:00.000Z" and "2026-09-10T12:00:01.000Z"
      And "NOTE-RANK-RUNBOOK", "NOTE-RANK-SHOPPING", "NOTE-RANK-STANDUP" and "NOTE-RANK-SCRATCH"
        are absent from the fixture set
      When I type "deploy" into the field labelled "Search notes"
      And 60 ms of debounce has elapsed and the fetch has settled
      Then the listbox labelled "Notes" contains exactly 2 options
      And the 1st option's id is "NOTE-RANK-TIE-NEW"
      And repeating this search 5 times yields that same order every time

    # The two titles are both "Tie" on purpose, so the title cannot discriminate and only the
    # tiebreak can satisfy the assertion. Nothing in the DOM carries a note id — VirtualList hands
    # it to React as `key` (src/surfaces/clipboard/VirtualList.tsx:129) and a key is not an
    # attribute — so the step names the row by the preview it renders, after asserting that
    # preview identifies it across the whole declared file. A `data-key` on the row would make it
    # direct; that file is outside this stream's paths.

    Scenario: an OR in the query is three words, not an operator [DIBS-130 #5]
      When I type "deploy OR milk" into the field labelled "Search notes"
      And 60 ms of debounce has elapsed and the fetch has settled
      Then no listbox labelled "Notes" is in the document
      And ".dibs-empty" is in the document
      And ".dibs-empty .dibs-hub-error" is absent from the document

    # The count is what discriminates. Quoted as a phrase, which is what store/notes.rs builds,
    # `"deploy OR milk"` matches 0 of the four fixtures; unquoted, `deploy OR milk` matches 3. So
    # 0 options is the assertion that the quoting is in place, and the absence of .dibs-hub-error is
    # the assertion that a user who typed an operator by accident is not shown "your search is
    # invalid". NOT "AND": the word `and` appears in NOTE-RANK-SHOPPING's body, so quoted `"AND"`
    # legitimately matches 1 note — asserted on the Rust side by
    # a_search_for_fts_syntax_matches_literally (src-tauri/src/store/notes.rs:368).

    @pending-harness
    Scenario: a burst of six characters costs one request, not six [DIBS-130 #7]
      # NEEDS: page.clock.install() and a clock-driven settle(), for the burst step. Measured:
      # no input driver available here can put two consecutive value changes 20 ms apart — CDP
      # keystrokes 15-88 ms, in-page dispatch 16-51 ms — so a scenario whose premise is that gap
      # asserts the harness's render cost rather than the app's debounce. The three measurements
      # and the control experiment are at features/_support/steps.ts, beside the blocked step.
      # The fixture is NO LONGER a blocker: src/fixtures/notes.json exists and the recorder does
      # too (mockCalls, src/ipc/mock.ts:95-97).
      Given the recorded IPC calls have been cleared
      When I type the 6 characters "deploy" with no pause longer than 20 ms between them
      And 60 ms of debounce has elapsed and the fetch has settled
      Then exactly 1 "list_notes" call carries query "deploy"
      And no "list_notes" call carries any of "d", "de", "dep", "depl", "deplo"
