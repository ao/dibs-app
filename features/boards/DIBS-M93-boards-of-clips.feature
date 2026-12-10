# DIBS-M93 — boards: `@boards` and ⇥ make the Boards chip, a board is made from its name and opened,
# and a board's name is found in All.
#
# Over the browser harness's boards (`src/ipc/mockBoards.ts`), which keeps what Rust keeps: clips by
# hash, nothing deleted with a board. Eviction, the delete window and the hidden flag are Rust's
# (`src-tauri/src/store/boards.rs`). The id is claimed in stream BS's hand-back; it is the built form
# of DIBS-M78–DIBS-M82's groups, under the name the owner chose.

@domain:clipboard
Feature: Boards of clips, from the one field

  A board is clips put together under a name. `@boards` lists them; a name no board has offers to
  make one; a board opens to its clips, which every clip key works on.

  @DIBS-M93
  Rule: `@boards` lists the boards and makes them

    Background:
      Given the dev:web harness is serving the 999 clips from "src/fixtures/clips.json"
      And the window is 860 by 800 pixels in the light theme
      And the panel is in "all" mode

    Scenario: `@boa` and ⇥ make the Boards chip, which offers a new board [DIBS-M93 #1]
      When I type "@boa" into the field labelled "Search everything"
      And I press "Tab"
      Then ".dibs-hub-scopechip[data-scope=boards]" is in the document
      And "[data-type=board]" contains the text "New board"

    Scenario: a name no board has is made into one, and opened [DIBS-M93 #2]
      Given the recorded IPC calls have been cleared
      When I type "@boa" into the field labelled "Search everything"
      And I press "Tab"
      And I type "Acme" into the field labelled "Search everything"
      And I press "Enter"
      Then exactly 1 "board_create" call recorded since the recorder was cleared
      And ".dibs-hub-scopechip" contains the text "Boards › Acme"
      And "[data-type=board]" contains the text "Acme is empty"
