# DIBS-M54 criteria 3 and 4 — the two `[web]` halves of "what each search mode matches is
# declared once, in a sentence a user can read".
#
# Spec: ../../../dibs-spec/30-capabilities/dibs-only/DIBS-M54-the-fold-is-declared-once.md
#
# THIS FILE AND ITS TWO SCENARIO NAMES WERE SPECIFIED BEFORE THEY WERE WRITTEN. DIBS-M54's
# `## Scenarios` table names `PROPOSED:features/dibs-only/DIBS-M54-the-fold-is-declared-once.feature`
# and both scenario names verbatim, tagged `@fails-today`. So this is the declaration being
# discharged rather than a new proof being invented, and the two names below are copied from that
# table rather than chosen — if one is reworded here the spec's row stops naming it.
#
# ## Both scenarios are @fails-today and the reason is one field
#
# `clipboard.searchMode` is `tooltip: None` (`src-tauri/src/settings/schema.rs:459`), reproduced in
# the harness's own schema fixture: `src/fixtures/settings-schema.json` carries
# `"key": "clipboard.searchMode"` with `"tooltip": null`, which is what `src/ipc/mock.ts`'s
# `get_settings_schema` arm serves (`src/ipc/mock.ts:1693-1694`). `SettingRow` computes
# `tooltipShown = def.tooltip !== null && (tooltipAlwaysOn || tipOpen)`
# (`src/surfaces/settings/SettingRow.tsx:66`) and gates the ⓘ button on the same
# `def.tooltip !== null` (`:99`). So today there is no paragraph to read **and no disclosure to
# open either**, and that is the single fact both scenarios fail on.
#
# WHERE EACH SCENARIO GOES RED, because a `@fails-today` scenario stops at its first failing step
# and a reader needs to know which one that is. Both fail at
# `When I click the button whose accessible name starts "About Search mode"`, whose step asserts
# `toHaveCount(1)` on `button[aria-label^="About Search mode"]` and finds 0
# (`features/_support/steps.ts`, `I click the button whose accessible name starts {string}`).
# Everything before that step passes today — the section, the row and its control all render — and
# everything after it is unreached until the tooltip exists. That ordering is deliberate: the steps
# that establish the premise come first, so when the fix lands the failure moves *forward* through
# the scenario rather than the whole thing flipping green at once.
#
# ## What to break to make each go red once it is green
#
# Scenario 1: delete any one of `exact`, `fuzzy`, `regex` or `mixed` from the tooltip string, or
# push the string past 240 characters, or empty it — the length step refuses an empty element
# explicitly, so a tooltip that rendered nothing cannot pass a cap. Scenario 2: reorder two of the
# four names inside the string. Neither is satisfiable by a correct-looking string: the order comes
# from `static MODES` read out of Rust at run time, so the scenario cannot be passed by writing the
# order the scenario expects into the scenario.
#
# ## THE ACCENT SENTENCE IS ASSERTED HERE, AND WHAT THIS TIER CAN AND CANNOT PROMISE ABOUT IT
#
# ⚠ **A GREEN SCENARIO 1 IS NOT EVIDENCE THE INTERLOCK HELD. DO NOT DROP ITS TAG ON THE STRENGTH OF
# ITS OWN PASS.** An earlier draft of this comment claimed the opposite — that the scenario going
# green *"is what forces the interlock to be checked"* — and that overclaimed §7.8 in a way worth
# correcting in place rather than deleting, because it is the tempting reading.
#
# Criterion 3's second clause requires the sentence `Type it without accents to find both
# spellings.`, and the criterion says in bold that the clause **may not ship before `T-05.3`**,
# because the clip path has no diacritic fold and the sentence would put *"a false promise into the
# haystack a user searches … which is worse than the silence it replaces, because silence does not
# answer a query"*. What is true, and the limit of it:
#
#   * This scenario is red today and fails at the ⓘ click, before the sentence is ever read. Verified
#     at app `fc0acf3` from the committed blob, not the working tree: `clipboard.searchMode` carries
#     `"tooltip": null` in `src/fixtures/settings-schema.json`, and
#     `git show fc0acf3:src/surfaces/settings/schema.ts | rg 'without accents'` exits 1.
#   * If the sentence ships, this step passes and the scenario passes, and §7.8 then makes the **run**
#     red. That is a PROMPT, not a check. It tells somebody to look at `DIBS-M54`; it cannot tell them
#     whether the fold landed, because the fold is a Rust fact about `src-tauri/src/store/` and no
#     browser assertion can reach it.
#   * **So the obvious resolution — drop the tag, the suite is green — is the one that certifies the
#     false promise.** The honest resolution is to check criterion 7 first. Criterion 7 is `[unit]`,
#     is `PROPOSED:src-tauri/tests/search_normalisation.rs` · *"the tooltip's accent sentence is
#     absent until the fold is present"*, and **it does not exist yet**. Until it does, nothing in
#     either repository can falsify a shipped sentence over an unshipped fold.
#
# **The accent clause is NOT split into a scenario of its own, and that is a decision against the
# obvious tidying.** Splitting it would let the scenario the spec names for criterion 3 go green the
# moment the tooltip renders four mode names — while criterion 3's second clause is deliberately
# unshipped — which is the inverse defect: a criterion's scenario green over a clause of that
# criterion that nobody has satisfied. Combined, the scenario stays red through the intermediate
# state, which is the accurate report, because criterion 3 is not satisfied there. It also keeps the
# one-scenario-per-criterion shape that `DIBS-M54`'s own `## Scenarios` table declares by name.
#
# ## Why the Settings surface is reached standalone and not through the hub
#
# `?surface=settings` mounts one React tree. The hub renders the same component as an overlay
# (`src/surfaces/clipboard/ClipboardSurface.tsx:3241-3244`) with the clipboard panel still mounted
# underneath, where `.dibs-root` resolves to two elements. Nothing below needs the hub, and the chord
# route to Settings is asserted separately in `features/shortcuts/`.
#
# ## No capture block, and the spec argues against one
#
# DIBS-M54's `## Screenshots` section is `none`, and its reasoning is the reason there is no
# `### capture:` here: the observable is the *order of four substrings inside a string*, and
# `40-validation/screenshot-policy.md` §8's fourth class is the image that cannot tell a correct
# string from a correct-looking one at 15px. A frame would also have to hover, and the only pointer
# position the capture parser accepts is `pointer parked at <x>,<y>`.

@domain:dibs-only
Feature: The search-mode row says what each mode does

  A user who cycles the chip reads `fuzzy`, `regex`, `mixed`, `exact` and is told nothing about
  what any of them does to their query. The sentence that answers that is a `SettingDef` tooltip on
  one row of the Settings surface, and these two scenarios read it: once for its content and its
  length, once for the order it names the four modes in.

  @DIBS-M54
  Rule: the four modes are named, explained and in the order the chip cycles

    Background:
      Given the settings surface is open
      And I open the "Search" section of Settings
      # The premise, and the control for everything below it. `clipboard.searchMode` has four
      # variants and `EnumField`'s cutoff is `MAX_SEGMENTS = 4`
      # (`src/surfaces/settings/controls/EnumField.tsx:14`, applied `:27`), so the control is the
      # segmented radiogroup rather than a select — and its id is
      # `set-${def.key.replace(/[^a-zA-Z0-9]+/g, '-')}` (`src/surfaces/settings/SettingRow.tsx:52`,
      # `:53`), which turns `clipboard.searchMode` into `set-clipboard-searchMode` and keeps the
      # capital. If the row is not on screen the ⓘ assertion below would fail for the wrong
      # reason — "no such button" reads identically whether the row is absent or the tooltip is.
      And "#set-clipboard-searchMode[role='radiogroup']" is in the document

    # ⚠ WHAT IS DELIBERATELY *NOT* IN THAT BACKGROUND, because the first draft of this file had it
    # and it was wrong in a way worth recording. Two further steps asserted that
    # `button[aria-label='About Search mode']` and `#set-clipboard-searchMode-tip` are **absent**,
    # as a statement of today's product. They were removed, because they pin the defect: a
    # `@fails-today` scenario has to be able to go *green* when the fix lands, and a Background
    # asserting the absence of the thing the fix adds would keep both scenarios red forever —
    # failing in the Background instead of at the step that is the subject — and the §7.8 drift
    # detector would never fire. An assertion about the current state belongs in a comment when the
    # current state is the thing being specified away.

    @fails-today
    Scenario: the search-mode row says what each mode does [DIBS-M54 #3]
      When I click the button whose accessible name starts "About Search mode"
      Then "#set-clipboard-searchMode-tip" is in the document
      And "#set-clipboard-searchMode-tip" contains the text "exact"
      And "#set-clipboard-searchMode-tip" contains the text "fuzzy"
      And "#set-clipboard-searchMode-tip" contains the text "regex"
      And "#set-clipboard-searchMode-tip" contains the text "mixed"
      # The clause `T-05.3` gates, and read the header before dropping this scenario's tag. This step
      # going green means the SENTENCE shipped. It does not mean the FOLD shipped, nothing at this
      # tier can mean that, and §7.8 firing is a prompt to look rather than a check that the
      # interlock held.
      And "#set-clipboard-searchMode-tip" contains the text "Type it without accents to find both spellings."
      # 240, from criterion 3. The step also refuses an empty element, so this is a cap on a
      # string that exists rather than a cap any absent tooltip would satisfy.
      And "#set-clipboard-searchMode-tip" is at most 240 characters long

    # Criterion 4, and it carries no claim about accents — so `T-05.3` does not gate it and this
    # scenario is `@fails-today` for exactly one reason: there is no text for the four offsets to be
    # taken in. DIBS-M54's criterion 4 records that an earlier draft of the spec called this
    # "satisfiable today" in one sentence while listing it among the failing four in another.
    #
    # A SEQUENCE AND NOT A SET, and the order is not written here. The step reads `static MODES`
    # out of `src-tauri/src/store/search.rs` by name at run time and requires the names to appear in
    # the text at strictly increasing offsets. Two consequences worth stating: a fifth mode added to
    # `MODES` makes this scenario require the fifth name in the tooltip, and the order cannot be
    # satisfied by writing the expected order into the scenario, because the scenario does not
    # contain it. The one number this would otherwise have hardcoded — the four names' line
    # numbers — is also avoided: `DIBS-M54` and `DIBS-M29` both cite `:188-191` for them and at app
    # `fc0acf3` they are `:189-192`, a one-line shift that still resolves to real, on-topic lines.
    @fails-today
    Scenario: the tooltip names the four modes in the order the chip cycles [DIBS-M54 #4]
      When I click the button whose accessible name starts "About Search mode"
      Then "#set-clipboard-searchMode-tip" is in the document
      And the mode names appear in "#set-clipboard-searchMode-tip" in the order static MODES declares them
