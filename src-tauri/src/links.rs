//! The links Dibs writes and reads back: a clip, a Dibs note, or a file attached to a question.
//!
//! One home for their spelling on this side of the IPC; `src/surfaces/ask/links.ts` is the web
//! view's, and `tests/links.rs` holds the two to each other. Every writer and every reader goes
//! through these, because the readers are privacy sweeps — hiding a clip finds the threads that
//! cite it by its link (`store::conversations::redact_clip_on`), and a turn's sources are the clips
//! its links name (`sync::derived::cited_clips`) — and a spelling one writer used and one sweep did
//! not know would carry a hidden clip's text past it.
//!
//! They are resolved inside the app only. No URL scheme is registered in `Info.plist`, so macOS
//! never hands one to Dibs, and the web view turns them into citation chips rather than handing
//! them to `open_url` (`src/surfaces/ask/citations.ts`).
//!
//! 0.5.0 wrote another scheme (`bridge_0_5_0::OLD_LINK_SCHEME`); migration 13 rewrote every stored
//! link Dibs made to this one (`store::migrations`), except inside a clip's own text, which is
//! never rewritten. So one reader still knows two until the bridge is deleted: the provider gate,
//! which also reads the old clip links a 0.5.0 answer kept as a clip carries
//! (`bridge_0_5_0::clips_cited_in_0_5_0_links`). Every other reader reads only these, and an old
//! link draws as text.

/// A clip, followed by its id.
pub const CLIP: &str = "dibs://clip/";

/// A Dibs note, followed by its id.
pub const NOTE: &str = "dibs://note/";

/// A file attached to a question, followed by its absolute path — whose leading `/` is the link's.
pub const FILE: &str = "dibs://file";

/// The link to the clip `id`.
pub fn clip(id: &str) -> String {
    format!("{CLIP}{id}")
}

/// The link to the Dibs note `id`.
pub fn note(id: &str) -> String {
    format!("{NOTE}{id}")
}
