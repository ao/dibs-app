//! Order keys: strings whose byte order is the order of a board list or of a board's clips.
//!
//! A fractional index rather than an integer position, because a position that has to be rewritten
//! for every item below the one that moved is a write per item for every move — and, once boards
//! sync (design §5), a published edit per item, so two Macs that each moved one clip would
//! rewrite each other's whole board. A key between two others is minted without touching either.
//!
//! The scheme is the published one (rocicorp/fractional-indexing, after Figma's), base 62:
//!
//! - A key is an **integer part** whose first character says how long it is (`a`–`z` are 2–27
//!   characters long and positive; `A`–`Z` 27–2 long and negative) and a **fraction**, which never
//!   ends in `0` so that there is always room between two keys.
//! - The digits are `0-9A-Za-z`, whose ASCII order is their value order, so `str`'s `Ord` *is* the
//!   order. No key is ever parsed to be compared.
//! - Appending after the last key and prepending before the first increment and decrement the
//!   integer part, so a board that only ever gains clips at the top (design §3.1) grows its keys
//!   with the logarithm of its length, not with the number of additions. A key between two keys
//!   is their midpoint, which grows by one character for every ~6 halvings of the same gap.
//!
//! Pure: no clock, no randomness, no I/O. `between` is total over valid input and reports invalid
//! input rather than panicking, because keys arrive from the database and — later — from another
//! Mac, and a damaged one must not take the process down.

/// The digits, in value order. ASCII order agrees, which is what makes a key's `Ord` its order.
const DIGITS: &[u8; 62] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";

/// The smallest integer part, which nothing may go below: `A` followed by 26 zeros.
const SMALLEST_INTEGER: &str = "A00000000000000000000000000";

/// The longest key a list keeps before it is given fresh keys ([`spread`]): long enough that
/// ordinary use never reaches it, short enough that a key stays a small column.
pub const MAX_KEY_LEN: usize = 48;

/// Why a key could not be minted.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum OrderError {
    /// A neighbour is not a key this scheme writes — damaged, or from a newer build.
    #[error("not an order key: {0:?}")]
    Invalid(String),
    /// The lower neighbour is not below the upper one — two Macs minted the same key, or the list
    /// was read out of order. The caller gives the list fresh keys ([`spread`]).
    #[error("{0:?} is not below {1:?}")]
    NotBelow(String, String),
    /// The integer part ran out. Unreachable by any sequence of real additions; reported anyway.
    #[error("no key is left at this end")]
    Exhausted,
}

fn digit_value(c: u8) -> Option<usize> {
    match c {
        b'0'..=b'9' => Some(usize::from(c - b'0')),
        b'A'..=b'Z' => Some(usize::from(c - b'A') + 10),
        b'a'..=b'z' => Some(usize::from(c - b'a') + 36),
        _ => None,
    }
}

/// How long the integer part that `head` starts is.
fn integer_len(head: u8) -> Option<usize> {
    match head {
        b'a'..=b'z' => Some(usize::from(head - b'a') + 2),
        b'A'..=b'Z' => Some(usize::from(b'Z' - head) + 2),
        _ => None,
    }
}

/// The integer part and the fraction, when `key` is well formed.
fn split(key: &str) -> Option<(&str, &str)> {
    let bytes = key.as_bytes();
    let len = integer_len(*bytes.first()?)?;
    if len > bytes.len() || !bytes[1..].iter().all(|b| digit_value(*b).is_some()) {
        return None;
    }
    Some(key.split_at(len))
}

/// Whether `key` is one this scheme writes: a valid head, its integer part whole, digits only, no
/// trailing zero in the fraction, and not the smallest integer part alone (nothing could go below
/// it).
pub fn is_valid(key: &str) -> bool {
    if key == SMALLEST_INTEGER {
        return false;
    }
    match split(key) {
        Some((_, fraction)) => !fraction.ends_with('0'),
        None => false,
    }
}

/// The midpoint of two fractions, `a` < `b` (`None` is 1), as digits. Neither may end in `0`.
fn midpoint(a: &str, b: Option<&str>) -> String {
    let (a, b) = (a.as_bytes(), b.map(str::as_bytes));
    let mut out = Vec::new();
    midpoint_into(a, b, &mut out);
    // Only ever ASCII digits from `DIGITS`.
    String::from_utf8(out).unwrap_or_default()
}

fn midpoint_into(mut a: &[u8], mut b: Option<&[u8]>, out: &mut Vec<u8>) {
    loop {
        if let Some(upper) = b {
            // The longest common prefix, `a` padded with zeros as it is read: `b` cannot end inside
            // it, because `a < b`.
            let mut n = 0;
            while n < upper.len() && a.get(n).copied().unwrap_or(b'0') == upper[n] {
                n += 1;
            }
            if n > 0 {
                out.extend_from_slice(&upper[..n]);
                a = a.get(n..).unwrap_or(&[]);
                b = Some(&upper[n..]);
                continue;
            }
        }
        let low = a.first().and_then(|c| digit_value(*c)).unwrap_or(0);
        let high = match b {
            Some(upper) => upper.first().and_then(|c| digit_value(*c)).unwrap_or(DIGITS.len()),
            None => DIGITS.len(),
        };
        // Saturating: valid neighbours always have `low < high` here, and a damaged pair must not
        // be able to underflow its way to a panic.
        if high.saturating_sub(low) > 1 {
            // Round half up, as the published scheme does, so two builds mint the same key.
            out.push(DIGITS[(low + high).div_ceil(2)]);
            return;
        }
        // Consecutive first digits.
        if let Some(upper) = b.filter(|upper| upper.len() > 1) {
            out.push(upper[0]);
            return;
        }
        out.push(DIGITS[low]);
        a = a.get(1..).unwrap_or(&[]);
        b = None;
    }
}

fn increment_integer(integer: &str) -> Option<String> {
    let bytes = integer.as_bytes();
    let head = bytes[0];
    let mut digits: Vec<u8> = bytes[1..].to_vec();
    let mut carry = true;
    for d in digits.iter_mut().rev() {
        if !carry {
            break;
        }
        let v = digit_value(*d)? + 1;
        if v == DIGITS.len() {
            *d = DIGITS[0];
        } else {
            *d = DIGITS[v];
            carry = false;
        }
    }
    if !carry {
        let mut out = vec![head];
        out.extend(digits);
        return String::from_utf8(out).ok();
    }
    match head {
        b'Z' => Some(format!("a{}", DIGITS[0] as char)),
        b'z' => None,
        _ => {
            let next = head + 1;
            if next > b'a' {
                digits.push(DIGITS[0]);
            } else {
                digits.pop();
            }
            let mut out = vec![next];
            out.extend(digits);
            String::from_utf8(out).ok()
        }
    }
}

fn decrement_integer(integer: &str) -> Option<String> {
    let bytes = integer.as_bytes();
    let head = bytes[0];
    let mut digits: Vec<u8> = bytes[1..].to_vec();
    let mut borrow = true;
    for d in digits.iter_mut().rev() {
        if !borrow {
            break;
        }
        let v = digit_value(*d)?;
        if v == 0 {
            *d = DIGITS[DIGITS.len() - 1];
        } else {
            *d = DIGITS[v - 1];
            borrow = false;
        }
    }
    if !borrow {
        let mut out = vec![head];
        out.extend(digits);
        return String::from_utf8(out).ok();
    }
    match head {
        b'a' => Some(format!("Z{}", DIGITS[DIGITS.len() - 1] as char)),
        b'A' => None,
        _ => {
            let next = head - 1;
            if next < b'Z' {
                digits.push(DIGITS[DIGITS.len() - 1]);
            } else {
                digits.pop();
            }
            let mut out = vec![next];
            out.extend(digits);
            String::from_utf8(out).ok()
        }
    }
}

/// A key strictly between `below` and `above`; `None` is the open end. `between(None, None)` is the
/// first key of an empty list.
pub fn between(below: Option<&str>, above: Option<&str>) -> Result<String, OrderError> {
    for key in [below, above].into_iter().flatten() {
        if !is_valid(key) {
            return Err(OrderError::Invalid(key.to_owned()));
        }
    }
    if let (Some(a), Some(b)) = (below, above) {
        if a >= b {
            return Err(OrderError::NotBelow(a.to_owned(), b.to_owned()));
        }
    }
    match (below, above) {
        (None, None) => Ok(format!("a{}", DIGITS[0] as char)),
        (None, Some(b)) => {
            let (int_b, frac_b) = split(b).ok_or_else(|| OrderError::Invalid(b.to_owned()))?;
            if int_b == SMALLEST_INTEGER {
                return Ok(format!("{int_b}{}", midpoint("", Some(frac_b))));
            }
            if int_b.len() < b.len() {
                // `b` has a fraction, so its integer part alone is below it.
                return Ok(int_b.to_owned());
            }
            decrement_integer(int_b).ok_or(OrderError::Exhausted)
        }
        (Some(a), None) => {
            let (int_a, frac_a) = split(a).ok_or_else(|| OrderError::Invalid(a.to_owned()))?;
            match increment_integer(int_a) {
                Some(next) => Ok(next),
                None => Ok(format!("{int_a}{}", midpoint(frac_a, None))),
            }
        }
        (Some(a), Some(b)) => {
            let (int_a, frac_a) = split(a).ok_or_else(|| OrderError::Invalid(a.to_owned()))?;
            let (int_b, frac_b) = split(b).ok_or_else(|| OrderError::Invalid(b.to_owned()))?;
            if int_a == int_b {
                return Ok(format!("{int_a}{}", midpoint(frac_a, Some(frac_b))));
            }
            let next = increment_integer(int_a).ok_or(OrderError::Exhausted)?;
            if next.as_str() < b {
                return Ok(next);
            }
            Ok(format!("{int_a}{}", midpoint(frac_a, None)))
        }
    }
}

/// `n` fresh keys in increasing order, for a list being given new ones: what a list does when a
/// key would pass [`MAX_KEY_LEN`] or two neighbours hold the same key.
pub fn spread(n: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::with_capacity(n);
    for _ in 0..n {
        // Appending is total until the integer part runs out, ~62^26 keys from here.
        let next = between(out.last().map(String::as_str), None).unwrap_or_else(|_| "z".repeat(MAX_KEY_LEN));
        out.push(next);
    }
    out
}

/// The key for an item placed between `below` and `above` — or `None` when the list needs fresh
/// keys first ([`spread`]): the neighbours are out of order or equal, one of them is damaged, or
/// the key would be longer than [`MAX_KEY_LEN`].
pub fn place(below: Option<&str>, above: Option<&str>) -> Option<String> {
    between(below, above).ok().filter(|key| key.len() <= MAX_KEY_LEN)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn an_empty_list_starts_at_a0_and_appends_and_prepends_by_the_integer_part() {
        let first = between(None, None).unwrap();
        assert_eq!(first, "a0");
        assert_eq!(between(Some("a0"), None).unwrap(), "a1");
        assert_eq!(between(None, Some("a0")).unwrap(), "Zz");
        assert_eq!(between(Some("az"), None).unwrap(), "b00");
        assert_eq!(between(None, Some("b00")).unwrap(), "az", "b00 less one is az, as az plus one is b00");
    }

    #[test]
    fn a_key_between_two_is_strictly_between_them() {
        for (a, b) in [("a0", "a1"), ("a0", "a0V"), ("a0V", "a1"), ("Zz", "a0"), ("a1", "a2"), ("a0G", "a0H")] {
            let key = between(Some(a), Some(b)).unwrap();
            assert!(a < key.as_str() && key.as_str() < b, "{a} < {key} < {b}");
            assert!(is_valid(&key), "{key}");
        }
    }

    #[test]
    fn neighbours_out_of_order_or_equal_are_refused_rather_than_minted_around() {
        assert_eq!(between(Some("a1"), Some("a1")), Err(OrderError::NotBelow("a1".into(), "a1".into())));
        assert_eq!(between(Some("a2"), Some("a1")), Err(OrderError::NotBelow("a2".into(), "a1".into())));
        assert_eq!(place(Some("a1"), Some("a1")), None);
    }

    #[test]
    fn a_damaged_key_is_reported_and_never_panics() {
        for bad in ["", "a", "0", "!", "a0 ", "é", "a00", "A00000000000000000000000000", "b0"] {
            assert!(!is_valid(bad), "{bad:?} read as valid");
            assert!(matches!(between(Some(bad), None), Err(OrderError::Invalid(_))), "{bad:?}");
            assert!(matches!(between(None, Some(bad)), Err(OrderError::Invalid(_))), "{bad:?}");
        }
    }

    #[test]
    fn spread_mints_increasing_valid_keys() {
        let keys = spread(500);
        assert_eq!(keys.len(), 500);
        assert!(keys.windows(2).all(|w| w[0] < w[1]));
        assert!(keys.iter().all(|k| is_valid(k) && k.len() <= MAX_KEY_LEN));
    }

    /// The pattern design §3.1 chose on purpose — every new clip at the top of its board — must
    /// not grow keys with the number of additions. 10,000 prepends stay short.
    #[test]
    fn ten_thousand_additions_at_the_top_stay_short_and_sorted() {
        let mut keys: Vec<String> = vec![between(None, None).unwrap()];
        for _ in 0..10_000 {
            let key = between(None, Some(&keys[0])).unwrap();
            assert!(key < keys[0]);
            keys.insert(0, key);
        }
        assert!(keys.windows(2).all(|w| w[0] < w[1]));
        let longest = keys.iter().map(String::len).max().unwrap();
        assert!(longest <= 4, "a prepend-only list reached {longest} characters");
    }

    #[test]
    fn ten_thousand_additions_at_the_bottom_stay_short_and_sorted() {
        let mut keys: Vec<String> = vec![between(None, None).unwrap()];
        for _ in 0..10_000 {
            let key = between(keys.last().map(String::as_str), None).unwrap();
            keys.push(key);
        }
        assert!(keys.windows(2).all(|w| w[0] < w[1]));
        assert!(keys.iter().map(String::len).max().unwrap() <= 4);
    }

    /// Insertion into one gap is where keys grow; [`place`] reports when one would pass the cap,
    /// which is the caller's cue to [`spread`] the list.
    #[test]
    fn repeated_insertion_into_one_gap_is_reported_once_it_would_pass_the_cap() {
        let (low, mut high) = (between(None, None).unwrap(), between(Some("a0"), None).unwrap());
        let mut minted = 0;
        while let Some(key) = place(Some(&low), Some(&high)) {
            assert!(low < key && key < high);
            high = key;
            minted += 1;
            assert!(minted < 10_000, "place never reported the cap");
        }
        assert!(minted > 100, "the cap was reached after only {minted} insertions");
    }

    /// A list of keys reached by a random walk of real operations — prepend, append, insert between
    /// neighbours — so every key in it is one the scheme writes.
    fn arb_keys() -> impl Strategy<Value = Vec<String>> {
        proptest::collection::vec((0u8..3, any::<u16>()), 1..60).prop_map(|ops| {
            let mut keys = vec![between(None, None).unwrap()];
            for (op, pick) in ops {
                let i = usize::from(pick) % keys.len();
                let key = match op {
                    0 => between(None, Some(&keys[0])),
                    1 => between(keys.last().map(String::as_str), None),
                    _ if i + 1 < keys.len() => between(Some(&keys[i]), Some(&keys[i + 1])),
                    _ => between(keys.last().map(String::as_str), None),
                }
                .unwrap();
                let at = keys.partition_point(|k| *k < key);
                keys.insert(at, key);
            }
            keys
        })
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(512))]

        #[test]
        fn a_random_walk_of_real_operations_keeps_every_key_valid_distinct_and_sorted(keys in arb_keys()) {
            prop_assert!(keys.windows(2).all(|w| w[0] < w[1]), "{:?}", keys);
            prop_assert!(keys.iter().all(|k| is_valid(k)), "{:?}", keys);
        }

        #[test]
        fn between_any_two_keys_of_a_list_is_strictly_between(keys in arb_keys(), i in any::<u16>(), j in any::<u16>()) {
            let (i, j) = (usize::from(i) % keys.len(), usize::from(j) % keys.len());
            prop_assume!(i != j);
            let (low, high) = (&keys[i.min(j)], &keys[i.max(j)]);
            let key = between(Some(low), Some(high)).unwrap();
            prop_assert!(low.as_str() < key.as_str() && key.as_str() < high.as_str(), "{} < {} < {}", low, key, high);
            prop_assert!(is_valid(&key));
        }

        #[test]
        fn arbitrary_text_never_panics_either_side(a in ".{0,12}", b in ".{0,12}") {
            let _ = between(Some(&a), Some(&b));
            let _ = between(Some(&a), None);
            let _ = between(None, Some(&b));
            let _ = is_valid(&a);
        }
    }
}
