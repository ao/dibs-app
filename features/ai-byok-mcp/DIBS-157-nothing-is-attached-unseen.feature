# DIBS-157 — nothing reaches a model without being shown to the user first.
#
# Spec: ../../../dibs-spec/30-capabilities/ai-byok-mcp/DIBS-157-nothing-is-attached-unseen.md
#
# The 0.3.0 half of it, the owner's rule for the one field: "nothing is sent until ↵". ⌘↵ on a row
# whose own search is in the field — nothing typed on a clip, `saf` on Safari — attaches the row as
# a chip on a card and sends NOTHING; the question, typed after, goes on ↵ with the chip, and the
# chip's text is in that one message. The judgement between "attach" and "send" is
# `src/surfaces/clipboard/askOrAttach.ts`, held by its own corpus in vitest; these scenarios hold
# the window in a browser, on the wire the app itself writes.
#
# Why the wire is trustworthy here, which it was not: in `dev:web` Ask's commands are answered by
# `src/surfaces/ask/devBackend.ts`, not `src/ipc/mock.ts`, and only the latter wrote the recorder —
# so "no `ask_send` was recorded" was true whatever the panel did. The dev backend now records into
# the same recorder (`__recordDevCall`), and each scenario proves it with a positive count of the
# same command after its negative one.
#
# The clip: with nothing typed All shows what was kept, and the first kept clip in
# `src/fixtures/clips.json` — pinned, newest first-copied — is `no-reply@notifications.example.org`.
# The chip's text is what `ask_attachment` reads for it, which in the harness is that clip's text.

@domain:ai-byok-mcp
Feature: Nothing reaches a model without being shown first

  A row taken along with a question is on the card, named and counted, before anything leaves —
  and ⌘↵ on a row the user has only just found takes it along without sending anything at all,
  so a search box's contents are never a question by accident.

  @DIBS-157
  Rule: ⌘↵ on a row's own search attaches it and sends nothing; ↵ with a question sends it with the chip

    # The premise is the row under the cursor, asserted by its text: the kept clip with nothing
    # typed (auto-retrying, so it also waits for the first page to land).
    Background:
      Given the panel is in "all" mode
      And Ask AI is switched on in the harness
      And "[role='listbox'][aria-label='Everything Dibs has kept'] [role='option'][aria-selected='true']" contains the text "no-reply@notifications.example.org"

    Scenario: nothing typed, on a clip — a chip, and nothing sent until the question [DIBS-157 #1]
      Given the recorded IPC calls have been cleared
      When I press "Cmd+Enter" in the panel
      Then ".dibs-hub-fieldcard[data-stage='composing']" is in the document
      And ".dibs-hub-fieldcard-chip[data-kind='clip'] .dibs-hub-fieldcard-chipsource" reads exactly "no-reply@notifications.example.org"
      And no "ask_send" call was recorded since the recorder was cleared
      When I type "who sends these?" into the field labelled "Search everything"
      And 60 ms of debounce has elapsed and the fetch has settled
      Then ".dibs-hub-fieldcard[data-stage='composing']" is in the document
      And no "ask_send" call was recorded since the recorder was cleared
      When I press "Enter" in the panel
      Then exactly 1 "ask_send" call recorded since the recorder was cleared
      And the last "ask_send" call's last message contains "who sends these?"
      And the last "ask_send" call's last message contains "no-reply@notifications.example.org"

    Scenario: `saf` on Safari — the application attached, and nothing sent until the question [DIBS-157 #1]
      When I type "saf" into the field labelled "Search everything"
      And 60 ms of debounce has elapsed and the fetch has settled
      Then "[role='listbox'][aria-label='Everything Dibs has kept'] [role='option'][aria-selected='true']" contains the text "Safari"
      Given the recorded IPC calls have been cleared
      When I press "Cmd+Enter" in the panel
      Then ".dibs-hub-fieldcard[data-stage='composing']" is in the document
      And ".dibs-hub-fieldcard-chip[data-kind='app'] .dibs-hub-fieldcard-chipsource" reads exactly "Safari"
      And no "ask_send" call was recorded since the recorder was cleared
      When I type "how do I clear its cache?" into the field labelled "Search everything"
      And 60 ms of debounce has elapsed and the fetch has settled
      And I press "Enter" in the panel
      Then exactly 1 "ask_send" call recorded since the recorder was cleared
      And the last "ask_send" call's last message contains "how do I clear its cache?"
      And the last "ask_send" call's last message contains "Application: Safari"
