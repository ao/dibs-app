# What Dibs keeps out, what it can't tell, and every network call

Dibs keeps what you copy, on your Mac. This page says what it refuses to keep, what it cannot
tell is a password, what never leaves your Mac, and every connection it makes. Settings › Privacy
says the same, from the same tables.

The lists between `generated` markers are written from Dibs's own code
(`src-tauri/src/capture/secrecy.rs`, `capture/reach.rs`, `privacy/mod.rs` and `privacy/network.rs`),
and a test fails when this page and the code disagree. To rewrite them after changing a table, run
`cargo test --manifest-path src-tauri/Cargo.toml --lib write_privacy_page -- --ignored`.

## What Dibs refuses

Dibs reads the list of types on the clipboard before it reads a byte of what was copied, and
refuses a copy that an app marks as concealed, transient or sensitive — what password managers and
macOS mark copies that must not be retained with. It never reads one.

Some password managers mark nothing. Apple's Passwords app puts a password on the clipboard as plain
text and nothing else, so since Dibs 0.5.0 it also refuses every copy from these apps, marked
or not, while Settings › Privacy › *Never capture from password managers* is on (it is, as shipped).
That also refuses the usernames and notes you copy from them on purpose. Turned off, their copies
are recorded like any other — and still never sync.

<!-- generated:password-managers -->
- Passwords (`com.apple.Passwords`)
- Keychain Access (`com.apple.keychainaccess`)
- 1Password (`com.1password.1password`)
- 1Password 7 (`com.agilebits.onepassword7`)
- Bitwarden (`com.bitwarden.desktop`)
- KeePassXC (`org.keepassxc.keepassxc`)
- LastPass (`com.lastpass.LastPass`)
- Dashlane (`com.dashlane.Dashlane`)
<!-- /generated:password-managers -->

Before Dibs 0.5.0, the copies a password manager did not mark as concealed, such as every copy
from Apple's Passwords, were recorded like any copy, and synced if sync was on. They stay, like any
clip, until you delete them or Settings › Storage's limits make room. Deleting them here does not
reach a history that a copy from before 0.5.0 kept in its own folder: Dibs does not read that
folder or change it.

Your own lists in Settings › Privacy add to this: apps never to capture from (or the only ones to
capture from), and patterns of text never to keep.

## What Dibs can't tell is a password

On these routes a password reaches the clipboard looking like anything else, from an app that is
not a password manager, so Dibs records it:

<!-- generated:cannot-tell -->
- A password copied from the menu-bar icon of Passwords or from AutoFill: macOS reports the app you were signing in to.
- A password copied by a password manager's browser extension: the browser is the app in front, and the extension marks nothing.
- Text a dictation tool puts on the clipboard: macOS reports the app you were typing in.
- Text macOS copies to read aloud, from whichever app it was in.
<!-- /generated:cannot-tell -->

An import from Clipy is one more route. Clipy does not record which app a copy came from, and
Dibs refuses a password manager's unmarked copies by their app, so a password Clipy kept from
Apple's Passwords comes in as an ordinary clip: it syncs if sync is on, and Ask can read it. So does
a copy Clipy kept from an app you told Dibs never to capture from. The copies Clipy kept marked
as concealed are still refused, before a byte is read.

Dibs keeps what you copy in files on this Mac that only your user account can read. They are
not encrypted: anyone who can read your files can read them. To keep a clip out of search, Ask and
sync, hide it (Hide the selected item's contents, in Settings › Hotkeys). Once the hide commits,
new provider requests containing that clip are refused, and a request already using it is cancelled
as soon as Dibs can stop it. A new clip Dibs makes is inserted directly into the history, not
captured back from Dibs's pasteboard write. Source resolution and insertion happen together under
the secrecy-transition lock, and the command reports success only after the row exists. A hidden,
missing or unreadable source refuses the insert synchronously, with the real reason on the surface.
An uncertain but shown source, such as a concealed-type exception, makes the new row carry
`derivedFromUncertain` in its insertion transaction, so an expired registry entry or app handover
cannot make it ordinary. This decision uses declared source ids, never a byte comparison, so
selecting part of a hidden clip, trimming it or normalising it cannot make it ordinary. An Ask
answer whose exact sources can no longer be named stays on this Mac.

Every Dibs pasteboard write is now copy/paste delivery only. It declares the clip ids it came from,
is written one at a time as one pasteboard item, and carries ConcealedType when a source is hidden,
missing, unreadable or uncertain. Every write waits up to two seconds for an in-flight capture;
if Dibs is still saving that copy when the bound expires, the screen says to try again and Dibs
never overwrites the copy being saved. A copy or paste running on the main thread
waits only 250 milliseconds for the secrecy or write lock, so a long history update or another
clipboard write cannot stop typing and repainting. macOS gives pasteboard writers no compare-and-swap: if another
app copies in the few microseconds between Dibs clearing and publishing the pasteboard, the last
writer wins. Dibs detects
the final-count mismatch, refuses the mixed state as its own, and says “Another app copied at the
same moment; check your clipboard.”

Dibs marks every own pasteboard write with a private type and registers its exact final change
count only to suppress that copy or paste. When another clipboard manager replays the type, an
import carries it, or a new Dibs process has no matching in-process entry, the state is an ordinary
copy and passes through the same type-list privacy gate. A ConcealedType marker still refuses it
before any byte is read. A write with an explicit empty source set remains ordinary.

Hiding cannot recall bytes a provider already received or text already pasted into another app.
Existing Ask answer prose is not guaranteed to be rewritten; delete the conversation if you need to
remove it. As an extra, Dibs removes direct copies of the clip from kept Ask conversations and
replaces what each shell command it was given printed — piped in, as `{clipboard}`, or through a `|`
from such a command — with a sentence saying a hidden clip was there. Showing the clip again does
not bring those direct copies or command outputs back. A command run before Dibs 0.5.0 did not
record which clip it was given, so what it printed stays until its 30 days are up.

Ask keeps each question, the provider gate's record of each Obsidian note it sent or refused, and
its answer in the same files, never synced, so ⌘Y in Ask can find and resume them, while Settings ›
Ask › *Keep conversation history* is on. A vault note's text is not kept there and is not read or
sent again for a follow-up. It is
on as shipped. Erase everything now erases them all; Clear, and Clear history when Dibs quits, keep them.

## What never leaves this Mac

With sync on, these stay on this Mac:

<!-- generated:never-leaves -->
- A clip you hide before it syncs. Hidden after it synced, it shows only its name on your other Macs from then on.
- A copy an app marks as concealed or transient, or with Apple's com.apple.is-sensitive marker: Dibs does not record it at all.
- A copy from a password manager, recorded because Never capture from password managers is off.
- A copy its app marked private, such as one from a private browsing window, kept because the app is in Capture concealed content from these apps anyway.
- Clips from the apps in Never sync clips from these apps.
- A file you copied in Finder: it names a file on this Mac. Its path, copied as text, syncs.
- Anything made from one of these, such as a summary or a rewrite. None of them can become a note, a sticky or a snippet either, because those sync.
- The page a clip was copied from, and the words read from an image.
- Your Ask conversations and API keys, your command history in commands.db, places.db, semantic.db, the vault index, and where your stickies sit on screen.
- These settings: hotkeys, Ask and AI, the shell, Calendar and Reminders, Shortcuts, folders and paths, launch at login, the capture pause, and sync's own settings.
<!-- /generated:never-leaves -->

## What leaves this Mac

Dibs has no account and no server of its own, and sends no analytics or telemetry. It connects
to the internet only for the calls below, each with the switch that controls it.

<!-- generated:network -->
### Dibs's own connections

- **Update checks**: `github.com`, `release-assets.githubusercontent.com`, `objects.githubusercontent.com`
  - One request for the update file, with the updater's own name and version and nothing about you, this Mac or your clipboard. If GitHub's answer is not the update file, the same request once more, to learn why. An update is downloaded only when you press Restart to update, and its signature is checked before it is installed.
  - About 30 seconds after Dibs starts, then once a day, if the switch is on. Check for updates, in About, asks whenever you press it.
  - Switch: Settings › General › *Check for updates automatically*, on as shipped.
- **Live answers: exchange rates**: `api.frankfurter.dev`
  - One request for the day's whole exchange-rate table, the same for everyone. Never what you typed: every conversion is worked out on your Mac.
  - At most once a day, when you ask a currency question with live answers on.
  - Switch: Settings › Search › *Live answers: currency and weather*, off as shipped.
- **Live answers: weather**: `api.open-meteo.com`
  - The coordinates of the city you asked about, rounded to about a kilometre. Never what you typed: city names come from a list built into Dibs, so no place is looked up online.
  - When you ask about a city's weather with live answers on, at most every 15 minutes per city.
  - Switch: Settings › Search › *Live answers: currency and weather*, off as shipped.
- **Ask, with a provider on the internet**: `api.anthropic.com`, `api.openai.com`, `generativelanguage.googleapis.com`, `bedrock-runtime.<region>.amazonaws.com`, `bedrock.<region>.amazonaws.com`, `localhost`
  - Your question, the earlier messages in that conversation, anything you attached or asked it to work on, what its look-ups find in your Dibs history and notes, and an Obsidian note only after you explicitly attach or choose that note; a vault note is sent only with that question and is not read or sent again for a follow-up, today's date and time, your time zone and locale, and your About me text if you wrote one, with your own key or AWS profile. A clip currently hidden, from a password manager, or marked private by its app is refused. Once a hide commits, new requests never send that clip and a request already using it is cancelled as soon as Dibs can stop it. Earlier answers in the conversation may still be sent as conversation text; hiding cannot recall text already pasted or bytes a provider already received. To list its models, a request with the key you saved for it, if any, or your AWS profile, and nothing you copied. What the provider does with it is governed by its own terms.
  - With Ask on, Dibs lists the models you can choose when it starts, and again to refresh that list while you use Ask or Settings › Ask. For that list it asks every provider you saved a key for, Amazon Bedrock with your AWS profile once you choose it, and the OpenAI-compatible base URL in Settings › Ask, which as shipped points at a model server on this Mac. Your questions go only to the provider you chose: when you ask something or use a verb a model answers.
  - Switch: Ask, in Settings › Ask.
- **Ask with Amazon Bedrock: signing in**: `portal.sso.<region>.amazonaws.com`, `oidc.<region>.amazonaws.com`, `sts.<region>.amazonaws.com`
  - What signing in the way the AWS command line does needs, for the profile you named: AWS's own sign-in requests, recorded by AWS like any other. A credential_process your profile names runs on your Mac and connects where it was written to.
  - Only with Bedrock the provider you chose, when Ask needs fresh credentials.
  - Switch: Ask, in Settings › Ask.

### Not Dibs's own connections

- **Sync**
  - Your history, notes, boards, snippets and the settings that sync, encrypted on your Mac first, as files in the sync folder you chose. The service behind that folder copies them to your other Macs; Dibs connects to no server for sync.
  - Only once another of your Macs has joined, or you keep an encrypted copy in the folder.
  - Switch: Settings › Sync › *Sync across your Macs*, on as shipped.
- **Files in a cloud folder**
  - Listing a cloud folder can make its provider fetch the list, and a file whose contents are only in the cloud is downloaded by that provider, not by Dibs.
  - Only when you go into such a folder, and a download only after you say yes.
  - Switch: none; it happens only when you do it.
- **Links you open**
  - Whatever the page asks for: your browser opens it, not Dibs.
  - When you open a link from a clip, a note or an answer.
  - Switch: none; it happens only when you do it.
- **Shell commands and shortcuts you run**
  - Whatever the command or shortcut does: it can reach the internet as it could from Terminal or the Shortcuts app.
  - Only when you run one.
  - Switch: none; it happens only when you do it.
- **Ask, with Apple's on-device model**
  - Nothing leaves your Mac: the model runs on it, and Dibs uses only the on-device model, never Apple's server-based one.
  - With Ask on and Apple's on-device model the provider.
  - Switch: Ask, in Settings › Ask.
- **Translation**
  - Nothing: Apple's Translation framework translates on your Mac, for the languages you downloaded. Only when your Mac cannot translate a pair at all, and Ask is on, does it ask your Ask provider.
  - When you translate a clip, a note or the selection.
  - Switch: none of its own.
- **Dibs's window**
  - Nothing: the window loads nothing from the internet, only what is in the app.
  - Whenever Dibs is open.
  - Switch: none of its own.
- **A second copy of Dibs**
  - A socket in /tmp lets a second copy of Dibs hand over to the one already running. It never leaves your Mac.
  - When Dibs is opened while it is already running.
  - Switch: none of its own.
<!-- /generated:network -->

## The website

<!-- REL: check the live page source before the site says this. -->
ataiva.com counts visits with Cloudflare Web Analytics. Dibs itself sends nothing to the
website and has no analytics of its own.
