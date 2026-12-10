//! Reading a source file as a census does: the code, without its test modules.
//!
//! Shared by `tests/architecture.rs` and `tests/network_calls.rs` (`#[path]`-included), because a
//! census that cut at the first `#[cfg(test)]` instead read none of the production code after it —
//! most of `sync/service.rs` and `ai/aws.rs`, whose first is a test-only field (S-PRIV review I1).

/// `src` with every `#[cfg(test)] mod … { … }` removed, by matching its braces — not by
/// cutting at the first `#[cfg(test)]`, which also dropped any production code after it.
pub fn without_test_modules(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    let mut rest = src;
    while let Some(at) = rest.find("#[cfg(test)]") {
        let after = &rest[at + "#[cfg(test)]".len()..];
        let trimmed = after.trim_start();
        let is_module = is_a_module(trimmed);
        let open = trimmed.find('{');
        let (true, Some(open)) = (is_module, open) else {
            out.push_str(&rest[..at + "#[cfg(test)]".len()]);
            rest = after;
            continue;
        };
        out.push_str(&rest[..at]);
        let body = &trimmed[open..];
        let end = matching_brace(body);
        rest = &body[end..];
    }
    out.push_str(rest);
    out
}

/// The byte just past the `}` that closes the `{` `body` starts with — skipping braces inside
/// string, raw-string and char literals and comments, which a test module is full of
/// (`"{\"text\":\"a \\\" }\"}"`): counted, they closed the module early and the rest of its tests
/// read as production code. A lifetime (`'a`) is not a char literal. The whole of `body` if none.
fn matching_brace(body: &str) -> usize {
    let b = body.as_bytes();
    let (mut i, mut depth) = (0usize, 0usize);
    while i < b.len() {
        match b[i] {
            b'/' if b.get(i + 1) == Some(&b'/') => {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            b'/' if b.get(i + 1) == Some(&b'*') => {
                i += 2;
                while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') {
                    i += 1;
                }
                i += 2;
                continue;
            }
            // `r"…"`, `r#"…"#` and `br#"…"#`: no escapes inside, so `\"` does not end one.
            b'r' if matches!(b.get(i + 1), Some(b'#') | Some(b'"')) && raw_prefix_starts_at(b, i) => {
                let mut j = i + 1;
                let mut hashes = 0;
                while b.get(j) == Some(&b'#') {
                    hashes += 1;
                    j += 1;
                }
                if b.get(j) == Some(&b'"') {
                    j += 1;
                    loop {
                        if j >= b.len() {
                            return b.len();
                        }
                        if b[j] == b'"' && b[j + 1..].iter().take(hashes).filter(|c| **c == b'#').count() == hashes {
                            j += 1 + hashes;
                            break;
                        }
                        j += 1;
                    }
                    i = j;
                    continue;
                }
            }
            b'"' => {
                i += 1;
                while i < b.len() && b[i] != b'"' {
                    i += if b[i] == b'\\' { 2 } else { 1 };
                }
                i += 1;
                continue;
            }
            b'\'' => {
                // `'{'`, `'\''`, `'\u{7b}'` are chars; `'a` in `&'a str` is a lifetime.
                // After an escape the closing quote is past the escaped character: `'\''` is a char
                // whose escaped `'` must not be taken for its end.
                let close = if b.get(i + 1) == Some(&b'\\') {
                    b.get(i + 3..).and_then(|rest| rest.iter().position(|c| *c == b'\'')).map(|p| i + 3 + p)
                } else if b.get(i + 2) == Some(&b'\'') {
                    Some(i + 2)
                } else {
                    None
                };
                if let Some(close) = close {
                    i = close + 1;
                    continue;
                }
            }
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return i + 1;
                }
            }
            _ => {}
        }
        i += 1;
    }
    b.len()
}

/// Whether `item` — what follows a `#[cfg(test)]` — declares a module: `mod`, `pub mod`, or a
/// restricted `pub(crate) mod` / `pub(super) mod` (eleven files have one).
fn is_a_module(item: &str) -> bool {
    let rest = match item.strip_prefix("pub") {
        Some(after) if after.starts_with('(') => after.split_once(')').map_or("", |(_, r)| r).trim_start(),
        Some(after) => after.trim_start(),
        None => item,
    };
    rest.starts_with("mod ")
}

fn is_ident(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_'
}

/// Whether the `r` at `i` begins a raw string's prefix (`r`, or the `r` of `br`) rather than ends
/// an identifier (`for r"` cannot occur; `bar"` is not code).
fn raw_prefix_starts_at(b: &[u8], i: usize) -> bool {
    match i {
        0 => true,
        _ if !is_ident(b[i - 1]) => true,
        _ => b[i - 1] == b'b' && (i < 2 || !is_ident(b[i - 2])),
    }
}

/// Rust identifiers and call punctuation from production source, with comments and literals
/// removed. A source census uses these tokens instead of line substrings so whitespace, UFCS and
/// multiline calls have the same shape and examples in comments cannot satisfy the control.
#[allow(dead_code)]
pub fn rust_tokens(src: &str) -> Vec<String> {
    let b = src.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < b.len() {
        if b[i] == b'/' && b.get(i + 1) == Some(&b'/') {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b[i] == b'/' && b.get(i + 1) == Some(&b'*') {
            i += 2;
            let mut depth = 1usize;
            while i + 1 < b.len() && depth > 0 {
                if b[i] == b'/' && b[i + 1] == b'*' {
                    depth += 1;
                    i += 2;
                } else if b[i] == b'*' && b[i + 1] == b'/' {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            continue;
        }
        // Raw strings, including byte raw strings. Their bodies may deliberately contain the
        // bypass spelling in a planted scanner test and must remain data, not code.
        let raw_at = if b[i] == b'r' && raw_prefix_starts_at(b, i) {
            Some(i)
        } else if b[i] == b'b' && b.get(i + 1) == Some(&b'r') {
            Some(i + 1)
        } else {
            None
        };
        if let Some(raw) = raw_at {
            let mut quote = raw + 1;
            while b.get(quote) == Some(&b'#') {
                quote += 1;
            }
            if b.get(quote) == Some(&b'"') {
                let hashes = quote - raw - 1;
                i = quote + 1;
                while i < b.len() {
                    if b[i] == b'"'
                        && b[i + 1..].iter().take(hashes).all(|c| *c == b'#')
                    {
                        i += 1 + hashes;
                        break;
                    }
                    i += 1;
                }
                continue;
            }
        }
        if b[i] == b'"' {
            i += 1;
            while i < b.len() && b[i] != b'"' {
                i += if b[i] == b'\\' { 2 } else { 1 };
            }
            i = (i + 1).min(b.len());
            continue;
        }
        if b[i] == b'\'' {
            let close = if b.get(i + 1) == Some(&b'\\') {
                b.get(i + 3..)
                    .and_then(|rest| rest.iter().position(|c| *c == b'\''))
                    .map(|p| i + 3 + p)
            } else if b.get(i + 2) == Some(&b'\'') {
                Some(i + 2)
            } else {
                None
            };
            if let Some(close) = close {
                i = close + 1;
                continue;
            }
        }
        if b[i].is_ascii_alphabetic() || b[i] == b'_' {
            let start = i;
            i += 1;
            while i < b.len() && is_ident(b[i]) {
                i += 1;
            }
            out.push(src[start..i].to_owned());
            continue;
        }
        if matches!(
            b[i],
            b'.' | b':' | b'(' | b')' | b'[' | b']' | b'{' | b'}' | b';' | b',' | b'!'
        ) {
            out.push((b[i] as char).to_string());
        }
        i += 1;
    }
    out
}

/// Calls to `name` as either a method (`value.name(`) or UFCS/associated call
/// (`Trait::name(`), independent of line breaks.
#[allow(dead_code)]
pub fn calls_named(tokens: &[String], name: &str) -> usize {
    tokens
        .iter()
        .enumerate()
        .filter(|(i, token)| {
            token.as_str() == name
                && tokens.get(i + 1).is_some_and(|next| next == "(")
                && (i.checked_sub(1).and_then(|at| tokens.get(at)).is_some_and(|before| before == ".")
                    || (i.checked_sub(1).and_then(|at| tokens.get(at)).is_some_and(|before| before == ":")
                        && i.checked_sub(2).and_then(|at| tokens.get(at)).is_some_and(|before| before == ":")))
        })
        .count()
}

fn is_macro_argument(tokens: &[String], index: usize) -> bool {
    let mut nested = 0usize;
    for at in (0..index).rev() {
        match tokens[at].as_str() {
            ")" | "]" | "}" => nested += 1,
            "(" | "[" | "{" if nested > 0 => nested -= 1,
            "(" | "[" | "{" => {
                return at.checked_sub(1).and_then(|before| tokens.get(before)).is_some_and(|token| token == "!");
            }
            _ => {}
        }
    }
    false
}

/// Every qualified reference to `name`, and the function that encloses it.
///
/// A reference is wider than a direct call: `<dyn Trait>::method` is counted when it is assigned
/// to an alias, even though the eventual `alias(...)` invocation no longer contains the protected
/// member's name. Comments, strings and test modules have already been removed by the caller.
#[allow(dead_code)]
pub fn qualified_references_named(
    tokens: &[String],
    name: &str,
) -> Vec<Option<String>> {
    let mut references = Vec::new();
    let mut depth = 0usize;
    let mut pending_function: Option<String> = None;
    let mut functions: Vec<(usize, String)> = Vec::new();

    for (index, token) in tokens.iter().enumerate() {
        if token == "fn" {
            pending_function = tokens.get(index + 1).cloned();
            continue;
        }
        match token.as_str() {
            "{" => {
                depth += 1;
                if let Some(function) = pending_function.take() {
                    functions.push((depth, function));
                }
            }
            ";" => pending_function = None,
            "}" => {
                if functions.last().is_some_and(|(start, _)| *start == depth) {
                    functions.pop();
                }
                depth = depth.saturating_sub(1);
            }
            _ => {}
        }

        let qualified = token == name
            && (index
                .checked_sub(1)
                .and_then(|at| tokens.get(at))
                .is_some_and(|before| before == ".")
                || (index
                    .checked_sub(1)
                    .and_then(|at| tokens.get(at))
                    .is_some_and(|before| before == ":")
                    && index
                        .checked_sub(2)
                        .and_then(|at| tokens.get(at))
                        .is_some_and(|before| before == ":"))
                || is_macro_argument(tokens, index));
        if qualified {
            references.push(functions.last().map(|(_, function)| function.clone()));
        }
    }

    references
}
