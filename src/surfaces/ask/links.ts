/**
 * The links Dibs writes and reads back: a clip, a Dibs note, or a file attached to a question.
 *
 * One home for their spelling in the web view; Rust's is `crate::links` (`src-tauri/src/links.rs`),
 * and `src-tauri/tests/links.rs` holds the two to each other, line for line. Rust reads the links
 * the composer writes — a turn's sources and the hide's sweep find a clip by its link — so a prefix
 * spelled one way here and another there is a hidden clip's link the sweep cannot find, or a
 * citation that draws as a blocked link.
 *
 * Each is followed by the clip's or the note's id, or by the file's absolute path, whose leading `/`
 * is the link's.
 */

export const CLIP_LINK = 'dibs://clip/';
export const NOTE_LINK = 'dibs://note/';
export const FILE_LINK = 'dibs://file';
