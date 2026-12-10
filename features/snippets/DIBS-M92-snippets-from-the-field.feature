# DIBS-M92 — snippets from the one field: `;` typed first makes the Snippets chip, a name pastes its
# snippet filled in by Rust, `;name text` answers its question, and `;sig` pasted is a search.
#
# Over the browser harness's snippets (`src/ipc/mockSnippets.ts`: `;sig`, `;greet {input:Name}`,
# `;today {date}` and a hidden `;pw`). The grammar's truth is `src-tauri/src/snippets/`, its corpora
# and its fuzz target; these hold the field. The id is the next free dibs-only one after DIBS-M91,
# claimed in stream BS's hand-back for `dibs-spec/00-meta/ID-REGISTER.tsv`; it is the in-field
# half of the `snippets` domain (DIBS-204–DIBS-223), whose system-wide expansion is a later design.

@domain:snippets
Feature: Snippets pasted by name from the one field

  `;` is a snippet's one door. Typed first into the empty field it makes the Snippets chip; the
  name pastes the snippet, and what follows the name answers its first question. Rust fills the
  snippet in and pastes it: the field sends an id and the answers, never the text.

  @DIBS-M92
  Rule: `;` makes the chip only when it is typed

    Background:
      Given the dev:web harness is serving the 999 clips from "src/fixtures/clips.json"
      And the window is 860 by 800 pixels in the light theme
      And the panel is in "all" mode

    Scenario: `;` typed first makes the Snippets chip and lists the snippets [DIBS-M92 #1]
      When I press ";"
      Then ".dibs-hub-scopechip[data-scope=snippets]" is in the document
      And the listbox labelled "Everything Dibs has kept" contains at least 5 options

    Scenario: `;sig` arriving whole is a search, and makes no chip [DIBS-M92 #2]
      When I type ";sig" into the field labelled "Search everything"
      Then ".dibs-hub-scopechip" is absent from the document

  @DIBS-M92
  Rule: ↵ pastes, filled in by Rust

    Background:
      Given the dev:web harness is serving the 999 clips from "src/fixtures/clips.json"
      And the window is 860 by 800 pixels in the light theme
      And the panel is in "all" mode

    Scenario: a snippet's name pastes it [DIBS-M92 #3]
      Given the recorded IPC calls have been cleared
      When I press ";"
      And I type "sig" into the field labelled "Search everything"
      And I press "Enter"
      Then exactly 1 "snippet_paste" call recorded since the recorder was cleared

    Scenario: the text after a name answers the snippet's question [DIBS-M92 #4]
      Given the recorded IPC calls have been cleared
      When I press ";"
      And I type "greet Sam" into the field labelled "Search everything"
      Then "[data-type=snippet]" contains the text "Sam"
      When I press "Enter"
      Then exactly 1 "snippet_paste" call recorded since the recorder was cleared

    Scenario: a hidden snippet's row draws its name and none of its text [DIBS-M92 #5]
      When I press ";"
      And I type "pw" into the field labelled "Search everything"
      Then "[data-type=snippet]" contains the text "hidden"
      And "body" contains no substring "battery staple"
