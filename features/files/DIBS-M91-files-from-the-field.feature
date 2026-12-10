# DIBS-M91 — files from the field: `~` lists places, `~onedrive` finds one, `~/s/di/rea` reads as
# fuzzy segments, → goes into a folder and ⌘↑ ⌘[ ⌘] move about, ⌘K offers the file's own verbs, a
# cloud placeholder is asked about before it is read, and Move to… is browsed in the field.
#
# Over the browser harness's file system (`src/ipc/mockFiles.ts`), which refuses what Rust refuses
# (`src-tauri/src/files/`). The id is the next free dibs-only one; it is claimed for this file in
# the hand-back, to be added to `dibs-spec/00-meta/ID-REGISTER.tsv`.

@domain:files
Feature: Files, places and file verbs from the one field

  `~` and `/` in the field are files: the places a person goes, a path completed as it is typed,
  and every verb a file has, without leaving the keyboard. The field is always the real path; the
  rows show the names people use.

  @DIBS-M91
  Rule: places and paths are found as they are typed

    Background:
      Given the dev:web harness is serving the 999 clips from "src/fixtures/clips.json"
      And the window is 860 by 800 pixels in the light theme
      And the panel is in "all" mode

    Scenario: a tilde alone lists the places, cloud folders by the names people use [DIBS-M91 #1]
      When I type "~" into the field labelled "Search everything"
      And the file rows have arrived
      Then the file rows begin with "Home", "Desktop", "Documents", "Downloads", "OneDrive (contoso.com)" and "iCloud Drive"

    Scenario: a place is found by its name [DIBS-M91 #2]
      When I type "~onedr" into the field labelled "Search everything"
      And the file rows have arrived
      Then the file rows begin with "OneDrive (contoso.com)"

    Scenario: a path whose folders are not there is read as fuzzy segments [DIBS-M91 #3]
      When I type "~/s/di/rea" into the field labelled "Search everything"
      And the file rows have arrived
      Then the file rows begin with "README.md"

  @DIBS-M91
  Rule: the keys move through folders, and the field is always the real path

    Background:
      Given the dev:web harness is serving the 999 clips from "src/fixtures/clips.json"
      And the window is 860 by 800 pixels in the light theme
      And the panel is in "all" mode

    Scenario: → goes into a folder, ⌘↑ goes up and ⌘[ goes back [DIBS-M91 #4]
      When I type "~/src/" into the field labelled "Search everything"
      And the file rows have arrived
      Then the file rows begin with "dibs" and "mail"
      When I press "ArrowRight"
      Then the field labelled "Search everything" holds "~/src/dibs/"
      And the file rows begin with "docs", "Cargo.toml" and "README.md"
      When I press "Meta+ArrowUp"
      Then the field labelled "Search everything" holds "~/src/"
      And the file rows begin with "dibs"
      When I press "Meta+BracketLeft"
      Then the field labelled "Search everything" holds "~/src/dibs/"

    Scenario: ⌘K on a file offers that file's verbs and no clip's [DIBS-M91 #5]
      When I type "~/Documents/Q3" into the field labelled "Search everything"
      And the file rows have arrived
      Then the file rows begin with "Q3 report.pdf"
      When I open the verb panel on the selected row with "ControlOrMeta+k"
      Then the listbox labelled "Actions" has an option containing "Copy text from PDF"
      And the listbox labelled "Actions" has an option containing "Quick Look"
      And the listbox labelled "Actions" has no option containing "Eject"
      And the listbox labelled "Actions" has no option containing "Pretty-print JSON"
      And a "list_actions" call carries "filePath" "/Users/me/Documents/Q3 report.pdf"

  @DIBS-M91
  Rule: nothing in the cloud is read without asking, and nothing is overwritten

    Background:
      Given the dev:web harness is serving the 999 clips from "src/fixtures/clips.json"
      And the window is 860 by 800 pixels in the light theme
      And the panel is in "all" mode

    Scenario: Quick Look on a file that is only in OneDrive asks before downloading it [DIBS-M91 #6]
      When I type "~/Library/CloudStorage/OneDrive-contoso.com/Customers/Q3" into the field labelled "Search everything"
      And the file rows have arrived
      Then the file rows begin with "Q3 forecast.xlsx"
      When I press "ControlOrMeta+y"
      Then a dialog named "Download Q3 forecast.xlsx?" is open
      And no "files_op" call carries "op.op" "quickLook"

    Scenario: Move to… is browsed in the field and ↵ on a folder puts it there [DIBS-M91 #7]
      When I type "~/Downloads/invoice" into the field labelled "Search everything"
      And the file rows have arrived
      Then the file rows begin with "invoice.pdf"
      When I open the verb panel on the selected row with "ControlOrMeta+k"
      And I type "move to" into the field labelled "Search actions"
      And I press "Enter"
      Then ".dibs-files-destination" contains the status "invoice.pdf"
      And the field labelled "Search everything" holds "~/Downloads/"
      When I press "Meta+ArrowUp"
      Then the field labelled "Search everything" holds "~/"
      When I type "~/Docu" into the field labelled "Search everything"
      And the file rows have arrived
      Then the file rows begin with "Documents"
      When I press "Enter"
      Then the last "files_op" call carries "op.into" "/Users/me/Documents"
      And the last "files_op" call carries "op.op" "transfer"
