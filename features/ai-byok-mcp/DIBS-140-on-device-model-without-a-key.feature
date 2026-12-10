# DIBS-140 — an answer with no key, no account and no network: Apple's on-device model.
#
# Spec: ../../../dibs-spec/30-capabilities/ai-byok-mcp/DIBS-140-on-device-model-without-a-key.md
#
# What tier 1 can hold of it: the two screens the owner named for first run and every launch — the
# tour's first-run card, under its Ask AI switch (0.5.0, S-FIRST: it was the tour's Ask step until
# the card drew the switch beside it, and two copies made "the button" two buttons) — and Settings ›
# Ask — say how Apple's model stands on this Mac, in Rust's own words
# (`ask_on_device_status`), in each state a Mac can be in; and where switching Apple Intelligence on
# is the fix, they offer the button that opens System Settings there. The words below are the
# contract's default copy, which `src/ipc/mock.ts` answers with, so a screen that rewrote them — or
# drew a stale headline after the state moved — fails here.
#
# What it cannot hold: that the model answers. No browser runs FoundationModels; that half is the
# stream's Rust tests and the owner's signed build. Each state is reached through the harness's own
# `__setOnDeviceState`, which announces the change (`ai:on-device-changed`) as Rust does, so the
# screens are shown redrawing from the event as well as reading on mount.
#
# Settings › Ask draws the provider block only while Ask AI is on (`ai.defaultProvider` requires
# `ai.enabled` in the schema), and the state is drawn at its top then; with Ask off — the first-run
# case on a Mac with Apple Intelligence off, which is the owner's own — Settings draws the same
# state in the Ask section itself, once. `available` turns Ask on by itself, as Rust does.

@domain:ai-byok-mcp
Feature: Apple's on-device model answers with no key, no account and no network

  Ask is on by itself wherever Apple's model can answer, and everywhere else it says what is in the
  way: Apple Intelligence switched off, the model still downloading, or a Mac it cannot run on. The
  tour's first-run card, under its Ask AI switch, and Settings › Ask both say it, in one voice,
  because both are where a new user looks to find out whether Ask works.

  @DIBS-140
  Rule: the tour's first-run card says, under Ask AI, how Apple's model stands on this Mac

    Background:
      Given the settings surface is open

    Scenario: available — Ask is on, answered on this Mac [DIBS-140 #1]
      Given the on-device model is "available" in the harness
      When I open the "Tour" section of Settings
      Then ".dibs-tour-choices .dibs-ondevice[data-state='available']" is in the document
      And ".dibs-tour-choices .dibs-ondevice-title" reads exactly "Ask is on, answered on this Mac"
      And ".dibs-tour-choices .dibs-ondevice-detail" reads exactly "Apple's on-device model answers your questions. Nothing you ask leaves this Mac."
      And ".dibs-tour-choices .dibs-ondevice-action" is absent from the document

    # The button is the claim: it is the one fix, and pressing it opens System Settings at Apple
    # Intelligence & Siri — asserted on the wire, since a browser has no System Settings to open.
    Scenario: Apple Intelligence off — how to turn it on, and the button that opens it [DIBS-140 #2]
      Given the on-device model is "appleIntelligenceOff" in the harness
      When I open the "Tour" section of Settings
      Then ".dibs-tour-choices .dibs-ondevice[data-state='appleIntelligenceOff']" is in the document
      And ".dibs-tour-choices .dibs-ondevice-title" reads exactly "Apple Intelligence is off"
      And ".dibs-tour-choices .dibs-ondevice-detail" reads exactly "Turn it on in System Settings › Apple Intelligence & Siri and Ask turns on by itself, answered on this Mac. Or add an API key, or use a local model."
      Given the recorded IPC calls have been cleared
      When I click the button that reads "Open Apple Intelligence settings"
      Then exactly 1 "ask_open_settings_pane" call recorded since the recorder was cleared
      And the last "ask_open_settings_pane" call carries "pane" = "appleIntelligence"

    Scenario: downloading — Ask turns on when it is ready, and the other ways meanwhile [DIBS-140 #3]
      Given the on-device model is "downloading" in the harness
      When I open the "Tour" section of Settings
      Then ".dibs-tour-choices .dibs-ondevice[data-state='downloading']" is in the document
      And ".dibs-tour-choices .dibs-ondevice-title" reads exactly "Apple's model is downloading"
      And ".dibs-tour-choices .dibs-ondevice-detail" reads exactly "Ask turns on by itself when it's ready. Meanwhile you can add an API key, or use a local model."
      And ".dibs-tour-choices .dibs-ondevice-way" matches exactly 3 elements
      And ".dibs-tour-choices .dibs-ondevice-action" is absent from the document

    Scenario: a Mac the model cannot run on — add a key, use a local model, or skip [DIBS-140 #4]
      Given the on-device model is "deviceNotEligible" in the harness
      When I open the "Tour" section of Settings
      Then ".dibs-tour-choices .dibs-ondevice[data-state='unsupported']" is in the document
      And ".dibs-tour-choices .dibs-ondevice-title" reads exactly "Apple's on-device model can't run on this Mac"
      And ".dibs-tour-choices .dibs-ondevice-detail" reads exactly "It needs Apple silicon and Apple Intelligence. Ask can use your own API key, or a local model with Ollama — or skip it."
      And ".dibs-tour-choices .dibs-ondevice-way[data-way='key']" is in the document
      And ".dibs-tour-choices .dibs-ondevice-way[data-way='local']" is in the document
      And ".dibs-tour-choices .dibs-ondevice-way[data-way='skip']" is in the document

    Scenario: macOS older than 26 — the same ways out, and the reason named [DIBS-140 #4]
      Given the on-device model is "osTooOld" in the harness
      When I open the "Tour" section of Settings
      Then ".dibs-tour-choices .dibs-ondevice[data-reason='osTooOld']" is in the document
      And ".dibs-tour-choices .dibs-ondevice-title" reads exactly "Apple's on-device model needs macOS 26"
      And ".dibs-tour-choices .dibs-ondevice-detail" reads exactly "Ask can use your own API key, or a local model with Ollama — or skip it."
      And ".dibs-tour-choices .dibs-ondevice-way" matches exactly 3 elements

  @DIBS-140
  Rule: Settings › Ask says the same, at the top of the provider list

    Background:
      Given the settings surface is open

    Scenario: available — Ask is on by itself, answered on this Mac [DIBS-140 #1]
      Given the on-device model is "available" in the harness
      When I open the "Ask" section of Settings
      Then ".dibs-set-providers .dibs-ondevice[data-state='available']" is in the document
      And ".dibs-set-providers .dibs-ondevice-title" reads exactly "Ask is on, answered on this Mac"
      And ".dibs-set-providers .dibs-ondevice-detail" reads exactly "Apple's on-device model answers your questions. Nothing you ask leaves this Mac."

    # The owner's Mac as it is: Apple Intelligence off, so Ask was never turned on by itself and the
    # provider list is behind the switch. The state is still there, once, with its button.
    Scenario: Apple Intelligence off and Ask off — Settings › Ask still says so, once [DIBS-140 #2]
      Given the on-device model is "appleIntelligenceOff" in the harness
      When I open the "Ask" section of Settings
      Then ".dibs-ondevice[data-variant='settings']" matches exactly 1 element
      And ".dibs-ondevice[data-variant='settings'][data-state='appleIntelligenceOff'] .dibs-ondevice-title" reads exactly "Apple Intelligence is off"
      And ".dibs-set-providers" is absent from the document
      Given the recorded IPC calls have been cleared
      When I click the button that reads "Open Apple Intelligence settings"
      Then exactly 1 "ask_open_settings_pane" call recorded since the recorder was cleared

    Scenario: Apple Intelligence off — the button opens System Settings at Apple Intelligence [DIBS-140 #2]
      Given Ask AI is switched on in the harness
      And the on-device model is "appleIntelligenceOff" in the harness
      When I open the "Ask" section of Settings
      Then ".dibs-ondevice[data-variant='settings']" matches exactly 1 element
      And ".dibs-set-providers .dibs-ondevice[data-state='appleIntelligenceOff']" is in the document
      And ".dibs-set-providers .dibs-ondevice-title" reads exactly "Apple Intelligence is off"
      Given the recorded IPC calls have been cleared
      When I click the button that reads "Open Apple Intelligence settings"
      Then exactly 1 "ask_open_settings_pane" call recorded since the recorder was cleared
      And the last "ask_open_settings_pane" call carries "pane" = "appleIntelligence"

    Scenario: downloading — Ask waits for it, and says so [DIBS-140 #3]
      Given Ask AI is switched on in the harness
      And the on-device model is "downloading" in the harness
      When I open the "Ask" section of Settings
      Then ".dibs-set-providers .dibs-ondevice[data-state='downloading']" is in the document
      And ".dibs-set-providers .dibs-ondevice-title" reads exactly "Apple's model is downloading"
      And ".dibs-set-providers .dibs-ondevice-way" matches exactly 3 elements

    Scenario: a Mac the model cannot run on — the ways out [DIBS-140 #4]
      Given Ask AI is switched on in the harness
      And the on-device model is "deviceNotEligible" in the harness
      When I open the "Ask" section of Settings
      Then ".dibs-set-providers .dibs-ondevice[data-state='unsupported']" is in the document
      And ".dibs-set-providers .dibs-ondevice-title" reads exactly "Apple's on-device model can't run on this Mac"
      And ".dibs-set-providers .dibs-ondevice-way" matches exactly 3 elements
