# Security

Dibs holds what you copy, and some of what you copy is secret. A hole in it is taken seriously.

## Supported versions

Only the latest release. Dibs updates itself (About → Check for updates), so a fix ships as a
new release rather than a patch to an old one.

## Reporting

Report privately, in either of two ways:

- **GitHub's private vulnerability reporting** on Dibs's repository,
  <https://github.com/ao/dibs-app>: the *Security* tab, then *Report a vulnerability*. Only the
  maintainer sees it.
- **Email** `info@ataiva.com`, the contact the Ataiva site publishes.

Please never open a public issue for a vulnerability: an issue is public the moment it is filed.

Say what you found, the version (About shows it, with the build), and how to reproduce it.

## In scope

- **The capture gate:** what Dibs reads from the pasteboard before deciding whether to record
  it (the type list is checked before any bytes are read), and hidden and secret clips — anything
  that lets one be recorded, shown, searched, synced, sent to an AI provider or logged.
- **The IPC boundary** between the web view and the Rust core, and the web view's
  Content Security Policy: a page or a clip that gets the web view to run code, or to reach a
  command it should not.
- **Keychain handling:** an AI provider's key leaving the Keychain, reaching the web view, a log or
  a file.
- **Sync:** its encryption, and the folder it writes to — a file planted in that folder that
  Dibs trusts, or a record readable without the key.
- **The updater:** its signature check and its code-requirement check — an update Dibs
  installs that was not signed by the release key and certificate below.
- **`install.sh`:** anything that makes it install something other than a release signed as below.
- **Shell commands' confirmation rules:** a command that runs without the confirmation the rules
  say it needs.
- **Anything that makes Dibs send data that [docs/privacy.md](docs/privacy.md) does not list.**

## Out of scope

- The website (ataiva.com) and its hosting.
- AI providers' own services: what a provider does with a request you chose to send it.
- What a shell command, Shortcut or script you run does. Dibs runs it with your permissions and
  its own privacy permissions, by design, as the README's *Shell commands* paragraph says.
- Attacks that need your unlocked account. The history is not encrypted at rest: anything running as
  you can read it, as [docs/privacy.md](docs/privacy.md) says.

## How releases are signed

- Releases are signed with Dibs's own certificate, *Dibs Signing*, SHA-1
  `BE2DFD508EA2A77E14D90CFB75B23F9D42ABCE7F`. They are not notarised.
- Updates are also signed with a minisign key, `F017E87B326B7C90`, whose public half is in
  `src-tauri/tauri.conf.json`.
- How to check a download yourself: <https://ataiva.com/products/dibs/trust/>.

## What happens next

A report is acknowledged as soon as possible, and fixed in a release. You are credited in the release
notes if you would like to be. There is no promised response time: Dibs is made by one person.
