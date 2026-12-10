//! How many terminal columns a string takes — so a column of `山田` lines up with a column
//! of `Ann`, and `🙂` does not push its row one character to the right.
//!
//! Through `unicode-width`, which is the Unicode East Asian Width property plus the emoji
//! presentation rules, generated from the Unicode data files. A hand-written range table
//! here would be right for the version of Unicode it was copied from and quietly wrong
//! after the next one; this is the table every Rust terminal tool shares.

use unicode_width::UnicodeWidthStr;

/// The display width of `text`, in columns: 2 for a CJK ideograph or a wide emoji, 0 for
/// a combining mark, 1 for most else.
pub fn display_width(text: &str) -> usize {
    UnicodeWidthStr::width(text)
}

/// `text` followed by spaces to make it `width` columns wide. Never truncates: a cell
/// wider than its column is a bug in whoever computed the column, and cutting user data
/// to hide it would be worse.
pub fn pad_end(out: &mut String, text: &str, width: usize) {
    out.push_str(text);
    let have = display_width(text);
    out.extend(std::iter::repeat_n(' ', width.saturating_sub(have)));
}

/// Spaces, then `text`, to make it `width` columns wide — for a column of numbers.
pub fn pad_start(out: &mut String, text: &str, width: usize) {
    let have = display_width(text);
    out.extend(std::iter::repeat_n(' ', width.saturating_sub(have)));
    out.push_str(text);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wide_and_narrow_text_measure_in_columns_not_characters() {
        assert_eq!(display_width("Ann"), 3);
        assert_eq!(display_width("山田"), 4, "two CJK ideographs are four columns");
        assert_eq!(display_width("한국어"), 6, "Hangul is wide");
        assert_eq!(display_width("ｶﾀｶﾅ"), 4, "halfwidth katakana is narrow");
        assert_eq!(display_width("🙂"), 2, "an emoji is two columns");
        assert_eq!(display_width("e\u{301}"), 1, "a combining accent takes no column");
        assert_eq!(display_width(""), 0);
    }

    #[test]
    fn padding_reaches_the_width_in_columns() {
        let mut out = String::new();
        pad_end(&mut out, "山田", 6);
        assert_eq!(out, "山田  ");
        let mut out = String::new();
        pad_start(&mut out, "42", 5);
        assert_eq!(out, "   42");
        let mut out = String::new();
        pad_end(&mut out, "toolong", 3);
        assert_eq!(out, "toolong", "never truncates");
    }
}
