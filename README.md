# 🐦‍⬛ Dibs
> Call dibs on everything you copy.

**Everything you copy, kept.** Double-tap ⌘ to find it, and to reach everything else on your Mac.

Dibs keeps everything you copy, and launches everything else, a double-tap of ⌘ away. Free. No account
required. Your history is kept up to 2 GiB by default; Settings › Storage changes that.

Dibs is **one hub window** over a shared Rust core. It is not four apps sharing
a frame: `⌘1`–`⌘4` narrow one list, `⌘5` is Ask, and `→` or `⌘K` opens the verbs
that can act on the selected row.

| Mode | Chord | What it narrows to |
|---|---|---|
| **All** | `⌘1` | Everything you have kept, and everything you type finds — one mixed, sectioned list |
| **Clips** | `⌘2` | Clipboard history only. A feature-parity replacement for [Maccy](https://maccy.app) |
| **Launcher** | `⌘3` | Applications and commands |
| **Notes** | `⌘4` | Text you wrote, with a debounced autosaving editor. `⌥⌘S` makes a note a **sticky**: its own small window, on top and on every Space, reopened where you left it at the next launch. On a clip, → or `⌘K` has **Make a note** (opens it here) and **Make a sticky** — never on a hidden clip; the clip stays in the history. On an image, **Copy text from image**, **Make a note from image text** and **Make a sticky from image text** read its words with the Mac's own Vision, as written, even with *Search the text in images* off; nothing they read is kept with the image, only in the clip or the note you made |
| **Ask** | `⌘5` | Not a filter: a conversation with an AI — Apple's on-device model on this Mac, or your own key. After a divider in the strip |

`src/surfaces/clipboard/modes.ts` is the single source of truth for that list and
its chords: the tabs, the row hints and the digit at which `⌘<digit>` starts
pasting the Nth clip instead of switching mode are all derived from one array, so
adding or reordering a mode is that one edit.

**Ask is the fifth tab, `⌘5`.** It is also `ai.ask`, a verb in the `→` list, so
you can ask about a clip from its row. `⌥Space` opens the hub straight into it,
`⌘⇧A` still works from inside the window, and the strip stays on screen while
Ask is open — the tab you came from is one chord away. Numeric paste starts at
`⌘6`.

**Ask is on where Apple's on-device model can answer — and off everywhere else.**
*Turn on Ask AI* (`ai.enabled`) ships off; on a Mac where Apple's model can answer
(Apple silicon, macOS 26, Apple Intelligence on), and you have not chosen another
provider, Dibs turns it on by itself, once, answered by that model — so nothing you
ask leaves the Mac — and says so once, while it is still true. It never turns Ask on over
a switch you set or a provider you chose or set up (a key stored, Bedrock's profile or an
OpenAI-compatible endpoint of your own); if you turned Ask on before the model was ready and
set up no other provider, the model takes over when it is. Dibs looks again at launch,
when you switch Ask on, and while Apple Intelligence is off or the model is downloading.
Everywhere else Ask's tab, *Settings → Ask* and the tour's first card, under its Ask AI
switch, say what is in the way, in one sentence: Apple Intelligence off (with a button that opens its settings),
the model downloading, or a Mac it cannot run on — and the other ways to an answer:
your own API key, a model of your own on this Mac, or none.

While Ask is off nothing else is drawn or bound — no verb, no `⌥Space`, no tray item —
and no AI provider is contacted, because `ai::build` constructs none while the switch is
off, and no stored API key is read from the Keychain. (Sync is not this switch's: with sync
on, the history still goes to your sync folder.) Once Ask is on, a provider with no key yet
asks for one right in the tab, and *Settings → Ask* lists every provider with whether its
key is saved — add, replace or remove one there, and choose the provider and model Ask
uses. Adding a key never moves your questions off the Mac: a provider on this Mac that
cannot answer yet is waited for, not replaced by one that has a key, unless you choose that
one.

**What Ask keeps.** With Ask on, each question, what you attached to it and its answer are kept on
this Mac, never synced, so ⌘Y in Ask can find and resume them, while *Settings → Ask → Keep
conversation history* is on. It is on as shipped. Hiding a clip takes its text out of every kept conversation, and Erase
everything now erases them all; Clear, and Clear history when Dibs quits, keep them.

**⌘↵ asks — or attaches, and sends nothing.** With a question in the field (it ends in
`?`, or starts with a question word — *what*, *how*, *is*, *could* — a verb's name —
*summarise*, *translate*, *rewrite* — or a request — *explain*, *write*, *please*, *can you*,
*tell me*), ⌘↵ asks it in a card above the list, taking the row
under the cursor along if you moved to it or it is plainly what you asked about. With
anything else in the field — nothing, `saf` on Safari, "convert to json" on a clip — ⌘↵
attaches the row to the card as a chip instead and sends nothing: what you typed stays,
selected, as the question, so ↵ asks it about the row, or typing replaces a search that found
it (a path is cleared). Up to five chips, ⌫ in an empty field takes the last off, ⎋ drops
them. Every chip is read again when ↵ asks — a clip hidden since it was attached is left out,
and its chip says so. A hidden clip is never attached, and the footer says which ⌘↵ will do. A file
in iCloud Drive or OneDrive that is not on this Mac is attached unread — its chip says so — and
downloaded only when ↵ asks the question; dropping the chip downloads nothing.

**Ask never searches the Obsidian vault by itself.** A hosted model has no vault-search tool,
and Apple's on-device model performs no vault pre-search. Ask reads an Obsidian note only after
you attach or choose that note with `@vault`, a vault row's field card, or a one-key verb. Local
vault search in the hub and field is unchanged. A chosen note is sent only with that question;
follow-ups and reopened conversations do not read or send it again. The transcript keeps the
provider gate's result instead: `sent (N characters)` or `not sent (reason)`.

**The Selection row.** With Ask on, what is selected in the app in front when you open
Dibs is the first row of All — *Selected in Safari*, with its length — read once per
opening and gone when the panel hides. *Settings → Ask → Read what is selected in the app in
front* turns the read off, and none is made while capture is paused. It never takes the
cursor: ↵ on a panel just opened still pastes the newest clip; ↑ reaches it, and ↵ there
attaches it to a question, keeping anything you typed as that question.

**⌘⇧R rewrites, ⌘⇧S summarises, ⌘⇧T translates** the row under the cursor — a clip, a
note, an Obsidian note, the selection — or, with no row, what you typed. The result streams
into the card, which says who made it and whether only the start of a long text was used;
↵ pastes it and ⌘C keeps it as a new clip — an answer the model stopped at the most it may
write is said to be cut short, on every provider, and ↵ does not paste it. A hidden clip is
refused before anything is sent, and so is a row with no text of its own. Rewrite and
summarise need Ask on; translation runs on this Mac with Apple's Translation on macOS 26
when the languages are downloaded — Ask off or not — points to System Settings when one is
not, and otherwise, with Ask on, says why and offers Ask's model: ↵ is the yes, and nothing
is sent before it (Apple's on-device model, on this Mac too, is used without asking). The `?`
sheet lists all three.

**The field answers.** Type `100 divided by 12`, `70 F to C`, `3pm PST in Dubai` or
`days until christmas` and the first row of All is the answer, with what it assumed underneath
(`PST read as Pacific time (PDT on that day)`); ↵ pastes it and ⌘C copies it. The grammars in
`src-tauri/src/answers/` work offline and refuse anything that reads as a search (`PST file`,
`weather app`, a phone number). Currency (`100 USD to AED`) and weather (`weather in new york`)
need the network, so they wait for *Live answers* (`answers.live`, Settings → Search, off by
default): on, Dibs fetches the day's whole rate table from Frankfurter at most once a day, and
a forecast from Open-Meteo for a bundled city's rounded coordinates at most every 15 minutes —
never what you typed. City data is GeoNames' (CC BY 4.0).

**One meaning per sigil in the field.** No prefix searches everything. `!` typed as the first
key makes a chip and the field runs shell commands (below); `?` asks AI; `=` forces the answer
row; `~` and `/` list files by path or Spotlight name above the results (↵ opens, ⌘R reveals,
⌘↵ attaches the file to a question, ⌘C copies the path); `>` lists Dibs's own commands — Settings panes, About, Quit, the two
switches — and the Mac's; `@cmd`, `@notes`, `@apps`, `@clips` and `@vault` narrow All to one kind,
but only with that word, so `@acme.com` is still a search. `#` and `:` are reserved and search as
typed (`#ff0000`). The router is `src/surfaces/clipboard/prefix.ts`, with its corpora.

**Shell commands, off until you turn them on** (`shell.enabled`, Settings → Shell — macOS asks
first, in a dialog of its own). Type `!`,
then a command, and ↵: it runs in your login shell's environment in the folder on the right of the
field — Finder's front window, your terminal's folder, or the last one (`!cd` moves it) — and the
output streams beside the list; ↵ again pastes it, ⌘C copies it, `|` pipes it into the next
command, ⌘R runs it again, ⌘T opens it in your terminal. `!` alone lists what you ran, pinned
first; `!!` puts the last command back in the field. A command that was pasted, came from a clip
or from AI, spans lines, hides characters, or reads as destructive or as a ClickFix lure
(`curl … | sh`, `osascript`, `xattr -d com.apple.quarantine`) needs a second ↵ and says why in red;
so does one Dibs cannot read in full (inline `python -c` code, a computed program name, long
padding), and anything it would run that is not in the field — a clip piped into `sh`, the
clipboard — is shown whole before that ↵. A saved command's `{clipboard}` reaches it as `$1`, never
as part of the command. ↵ on a file row that would run (an app, a script) shows it in Finder;
`sudo`, `ssh`, editors and REPLs open in your terminal, because stdin is `/dev/null` and Dibs
never types a password. Commands run with Dibs's privacy permissions. Their history is
`commands.db` beside your clips — plain text, readable only by you, secrets taken out, output kept
30 days, never synced, erased by Erase everything; ⌥S runs one without keeping it. Hiding a clip
takes out what every command it was given printed — piped in, as `{clipboard}`, or through a `|` from
such a command — and keeps a sentence saying so (commands run before 0.5.0 did not record which clip
they were given, so theirs stays until its 30 days are up). The core is `src-tauri/src/shell/`.

**Amazon Bedrock signs in the way the AWS CLI does.** Name a profile in its row
of *Settings → Ask* — `default` unless you change it — and access keys,
`credential_process`, `aws sso login` and `role_arn` all work, with nothing
pasted; or add a Bedrock API key there, which is used instead whenever one is
stored. Dibs reads `~/.aws/config` and `~/.aws/credentials` only for Bedrock:
while it is the provider you use, or while *Settings → Ask*, where its row is,
is open — never just because Ask AI is on, and never while it is off. With
Settings open it reads their section names, to say whether the profile exists;
it signs in with the profile — which can run the profile's
`credential_process`, refresh its SSO session, and puts Bedrock calls in that
account's CloudTrail — only once Amazon Bedrock is the provider you use. Every
request Dibs itself makes to AWS, the SSO and STS calls included, leaves
through the same one HTTP client as every other provider's.

The Raycast-style `⌘K` action panel is an overlay inside the hub, not a fourth
window, so a clip is no longer inert: it is something you can *act on*.

**Obsidian writes never rewrite a note another editor may have open.** The actions can append to
today's note, append to the end of a note you choose, or create a new note. On a local volume,
`O_APPEND` keeps an append from overwriting bytes another writer already saved. SMB and NFS do not
offer that same guarantee across clients because each client may use a cached end position. Settings
says: “This vault is on a volume macOS does not mark as local. Some such filesystems, including SMB
and NFS, can place an append at a cached end while another computer saves. Dibs does not lock notes.
If more than one computer can edit this vault, use only one at a time.” Dibs deliberately does not
insert under a heading: an editor can keep the old file descriptor
across any pathname swap, and POSIX has no compare-and-swap for file contents, so a middle rewrite
can delete a concurrent save. That capability can return through an Obsidian plugin, where the editor
owns the change.

## Why

Maccy has the nouns. Raycast has the verbs. Neither can say *"take this thing I
copied and do something with it."*

Maccy's issue tracker even has a label — `shortcuts`, "Can be implemented with
Shortucts" [sic] — used to close requests for exactly that: rewrite text on
paste, trim whitespace, diff the last two clips, convert timestamps, strip URL
tracking parameters. Users keep asking for verbs. That gap is why Dibs exists.

## Install

The releases live in `ao/dibs-homebrew-tap`.

```sh
curl -fsSL https://github.com/ao/dibs-homebrew-tap/releases/latest/download/install.sh | bash
# or
brew tap ataiva/dibs https://github.com/ao/dibs-homebrew-tap && brew trust --tap ataiva/dibs && brew install --cask dibs
```

`brew install --cask ataiva/dibs/dibs` is the same install, spelled out, should a `dibs`
ever appear in Homebrew's own catalogue.

Then let it paste: System Settings → Privacy & Security → Accessibility → switch on Dibs.

The first time it opens, the Tour starts with **Turn on what you use**: the clipboard history is
always on, up to its size cap, and launching applications, Ask AI, files (`/` and `~`) and Stickies
are a switch each — the same switches as in Settings → General and Settings → Ask. Nothing changes
until you press one. Off, each goes everywhere: no apps in the field, `/` and `~` searched as text,
no menu bar item, `>` row or `⌥⌘S` that would make a sticky (the stickies already open stay).

Dibs is signed with its own certificate rather than a paid Apple Developer ID, and is not
notarised. That is why it installs by script or cask and not "download the DMG": a browser marks
the download as quarantined, and Gatekeeper refuses it. The installer verifies the download's
checksum and signature before it touches anything. **After the first install, every update arrives
inside Dibs** — a banner when one exists, or About → Check for updates; Settings → General turns
the automatic check off. [`docs/distribution.md`](docs/distribution.md) has the three routes, what
the updater sends, how a release is cut, and the two keys that must never be lost.

**Check a download** before you trust it: the [trust page](https://ataiva.com/products/dibs/trust/)
shows how to check its `SHA256SUMS`, its signature (`codesign -dv`) and the certificate's
fingerprint, which [Transparency](#transparency) also gives.

## Switching from Maccy, Clipy or Flycut

Settings → Storage → **Import from Maccy** (or Clipy 1.3 and later, or Flycut) brings that app's
history in: each clip with its own dates, copy count and pin, and nothing in the other app changed.
It goes through the same privacy checks as a copy, and the result says how many did not come and
why. Some of those checks go by the app a copy came from, and Clipy does not record it: a password
Clipy kept from a password manager that marks nothing, such as Apple's Passwords, comes in like any
text, and so does a copy from an app you ignore. For Flycut, the same is true of a copy from an app
since moved or removed. It does not run while capture is paused, since nothing new is recorded then.
Running it again brings only what is not in Dibs now: a clip you deleted comes back once it has
left Deleted items, and a hidden clip you deleted comes back at once, and not hidden, since Dibs
keeps no trace of it. It never moves or unhides anything already in Dibs, and deletes nothing
but a clip in Deleted items whose days are up, as the hourly purge would. **Undo this import** puts what it
added in the delete window, where ⌘Z brings it back. With sync on, what it brings goes to your other
Macs too, except a clip deleted or erased on any of your Macs, which stays deleted on the others;
and Undo this import takes off them only the clips this import brought them. Flycut saves its
history when it quits, so quit Flycut first. Clipy 1.2 and older keep a database Dibs cannot
read: update Clipy, open it once, then import.

**Export…**, beside it, writes every clip, note and snippet to a new folder of ordinary files —
text as `.txt`, pictures as they were copied, notes as `.md` — with an `index.json` of when and
where each was copied. The files are not encrypted. Hidden clips and hidden snippets are left out.

## Default hotkeys

Every way in is a schema entry with a shipped default, never a literal in a
component — change any of them under Settings → Hotkeys (Ask's row appears there
once Ask AI is on):

| Setting | Default | Opens |
|---|---|---|
| `hotkey.surface.clipboard` | `⌃⌘V` (`src-tauri/src/settings/schema.rs`) | The hub |
| `hotkey.doubleTapCommand` | on | The hub, when either ⌘ is tapped twice quickly (needs Accessibility) |
| `hotkey.surface.ask` | none | The hub, in Ask — registered only while Ask AI is on; Ask is also ⌘5 in the hub |
| `hotkey.stickies.toggle` | none | Shows or hides every sticky — or, with none yet, makes one, like the stickies item in the menu bar; registered only while Stickies are on |

**Why these, from 0.1.5.** The defaults were Maccy's, ⌘⇧C and ⌥Space, until each chord was
checked against the vendors' own shortcut lists. ⌘⇧C is Maccy's (so with Maccy running Dibs
is refused it), Finder's Computer window, Slack's code format and VS Code's new terminal.
⌥Space is Alfred's, Raycast's and ChatGPT's default, and types the non-breaking space French
needs. ⌃⌘V clashes least among chords that are comfortable to press — it costs Paste Special in
Word, PowerPoint and Excel, and Terminal's "Paste escaped text" — and V is already paste.
Tapping ⌘ twice is the comfortable way in; the chord is the one that always works, including
in password fields, where macOS hides key presses from every observer. A chord you set
yourself is kept.

Hotkey registration is **first-come-first-served** — whichever app asked the OS
first keeps the chord. The refusal reaches a **banner** naming the chord, the
platform's own message and the setting to change; it is not left in the log. Quit
the other app, or rebind.

## Transparency

Every network call Dibs makes, what it refuses to record, what it cannot tell is a secret, and what
never leaves your Mac: [docs/privacy.md](docs/privacy.md). The page is generated from the tables in
`src-tauri/src/privacy/`, and a test fails if it is out of date.

Your data lives in `~/Library/Application Support/com.ataiva.dibs`.

Releases are signed with Dibs's own certificate, *Dibs Signing*, SHA-1
`BE2DFD508EA2A77E14D90CFB75B23F9D42ABCE7F`, and are not notarised. Updates are also signed with a
minisign key, `F017E87B326B7C90`, whose public half is in `src-tauri/tauri.conf.json`. How to check a
download yourself: <https://ataiva.com/products/dibs/trust/>.

The release-blocking privacy suite is `src-tauri/tests/privacy.rs`.

## Numbers

Memory with the web views, launch to capturing, and keystroke to paint — at 100,000 clips and with
an empty history, each as a median and p95 over at least ten launches, rendered from one measured
file in `docs/numbers/`. How they are taken, and how to take them again:
[docs/numbers.md](docs/numbers.md).

<!-- numbers:begin -->
Not yet measured.
<!-- numbers:end -->

## Stack

Tauri 2 · Rust core · React 19 + TypeScript · SQLite + FTS5 · macOS only (13+): the core is kept portable, but no other OS is built, tested or supported

## Build from source

```sh
npm install
npm run dev:web      # the UI in a browser, with fixture clips: no Rust, no permissions
npm run tauri dev    # the real app
```

The toolchain is in [`AGENTS.md`](AGENTS.md) §5; signed builds, the gates and everything else are in
[CONTRIBUTING.md](CONTRIBUTING.md).

## Principles

1. **Rust owns all state and every call into macOS.** A webview is a view.
   Extensions never touch the OS.
2. **Privacy by construction.** Password-manager clips are unreadable, not merely
   unshown — the pasteboard *type list* is checked before any bytes are read.
   There is a release-blocking regression suite for this.
3. **Local-first.** No accounts, no server, no telemetry, no subscription. Your
   keys live in the Keychain and are never handed to a webview.
4. **Nothing leaves implicitly.** Context sent to an AI provider is always
   visible and always removable before you send it.
5. **Never break the user's muscle memory.** Notably: Dibs will not grab your
   system `⌘V`.

## Licence

GPL-3.0-or-later; see [LICENSE](LICENSE). Copyright © 2026 Ataiva. The source is at
<https://github.com/ao/dibs-app>. Security: [SECURITY.md](SECURITY.md).
Contributing: [CONTRIBUTING.md](CONTRIBUTING.md). Third-party notices:
[THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
