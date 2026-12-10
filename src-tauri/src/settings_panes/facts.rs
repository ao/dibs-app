//! What a pane's `Info.plist` says decides whether it is offered — never its id.
//!
//! A pane declares `representations`, each with a `predicate` such as `device.trackpad != YES`,
//! and a `hidden` one is how System Settings leaves out Trackpad on a Mac with none. Dibs
//! evaluates the same predicates on the facts it can read with public APIs and no prompt
//! ([`Facts`], `platform/macos/system_settings.rs`), and **a predicate it cannot evaluate is
//! unknown, never true or false** — so a pane hidden by one is hidden here (design §2.4: a row
//! that opens nothing is a control that silently does nothing).
//!
//! The grammar is the one every predicate on macOS 26.7.1 uses: `<key> == YES` or
//! `<key> != YES`. Anything else is unknown.

/// The facts about this Mac and this user that predicates name. `None` is "Dibs cannot tell",
/// which is not the same as "no".
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Facts {
    /// `powersource.battery`: an internal battery (IOKit's power sources).
    pub battery: Option<bool>,
    /// `device.trackpad`: a multitouch trackpad, built in or not (IOKit's registry, read only).
    pub trackpad: Option<bool>,
    /// `device.mouse`: a pointing device that is not a trackpad (IOKit's registry, read only).
    pub mouse: Option<bool>,
    /// `device.cddvd`: an optical drive. No reader yet (design §11, question 5), so unknown.
    pub cddvd: Option<bool>,
    /// `user.isguest`: the Guest account.
    pub guest: Option<bool>,
}

impl Facts {
    /// The value a predicate's key names, when it is one of these facts.
    fn named(&self, key: &str) -> Option<Option<bool>> {
        Some(match key {
            "powersource.battery" => self.battery,
            "device.trackpad" => self.trackpad,
            "device.mouse" => self.mouse,
            "device.cddvd" => self.cddvd,
            "user.isguest" => self.guest,
            _ => return None,
        })
    }
}

/// A predicate's value: `Some(true)`, `Some(false)`, or `None` for one Dibs cannot evaluate —
/// an unknown grammar, an unknown key, or a fact this Mac cannot read.
///
/// `preference` answers keys a representation names in its own `values_from_preferences` (the
/// plist says which domain to read), and is asked only for those.
pub fn evaluate(predicate: &str, facts: &Facts, preference: &dyn Fn(&str) -> Option<Option<bool>>) -> Option<bool> {
    let (key, negated) = parse(predicate)?;
    let value = match facts.named(key) {
        Some(value) => value,
        None => preference(key)?,
    }?;
    Some(value != negated)
}

/// `(key, negated)` for `<key> == YES` and `<key> != YES`; `None` for anything else.
fn parse(predicate: &str) -> Option<(&str, bool)> {
    let mut parts = predicate.split_whitespace();
    let key = parts.next()?;
    let op = parts.next()?;
    let value = parts.next()?;
    if parts.next().is_some() || !value.eq_ignore_ascii_case("YES") {
        return None;
    }
    let negated = match op {
        "==" => false,
        "!=" => true,
        _ => return None,
    };
    if key.is_empty() || !key.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_') {
        return None;
    }
    Some((key, negated))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn no_prefs(_: &str) -> Option<Option<bool>> {
        None
    }

    #[test]
    fn a_fact_answers_both_forms_of_its_predicate() {
        let facts = Facts { trackpad: Some(true), ..Facts::default() };
        assert_eq!(evaluate("device.trackpad == YES", &facts, &no_prefs), Some(true));
        assert_eq!(evaluate("device.trackpad != YES", &facts, &no_prefs), Some(false));
    }

    #[test]
    fn what_dibs_cannot_read_is_unknown_never_no() {
        let facts = Facts::default();
        assert_eq!(evaluate("device.cddvd != YES", &facts, &no_prefs), None);
        assert_eq!(evaluate("supports.systemAssistantExperience == YES", &facts, &no_prefs), None);
        assert_eq!(evaluate("device.touchID == NO", &facts, &no_prefs), None, "only YES is the grammar");
        assert_eq!(evaluate("a > b", &facts, &no_prefs), None);
        assert_eq!(evaluate("", &facts, &no_prefs), None);
    }

    #[test]
    fn a_preference_named_by_the_plist_answers_its_key() {
        let prefs = |key: &str| (key == "showGCPrefsPane").then_some(Some(true));
        assert_eq!(evaluate("showGCPrefsPane != YES", &Facts::default(), &prefs), Some(false));
        let unset = |key: &str| (key == "showGCPrefsPane").then_some(None);
        assert_eq!(evaluate("showGCPrefsPane == YES", &Facts::default(), &unset), None);
    }
}
