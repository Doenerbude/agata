//! Names that are not a single identifier (ADR-0038 point 1).

use std::cmp::Reverse;
use std::collections::BTreeMap;

/// The names an expression may use although they contain spaces or operator
/// characters, such as `first name` or `a-b`. Plain identifiers need no entry.
#[derive(Debug, Clone, Default)]
pub struct Names {
    /// First identifier → names starting with it.
    by_first: BTreeMap<String, Group>,
}

#[derive(Debug, Clone, Default)]
struct Group {
    /// Longest first.
    names: Vec<String>,
    /// Total length of `names`, what looking at all of them costs.
    bytes: u64,
}

impl Names {
    pub fn new<S: AsRef<str>>(names: impl IntoIterator<Item = S>) -> Self {
        let mut all = Self::default();
        for name in names {
            all.insert(name.as_ref());
        }
        all
    }

    /// Adds a name. Whitespace runs count as one space.
    pub fn insert(&mut self, name: &str) {
        self.add(name);
    }

    /// [`Self::insert`], returning the work this took.
    pub(crate) fn add(&mut self, name: &str) -> u64 {
        let name = normalize(name);
        let first = identifier_len(&name);
        if first == 0 || first == name.len() {
            return 0;
        }
        let group = self.by_first.entry(name[..first].to_owned()).or_default();
        let order = |n: &String| (Reverse(n.len()), n.as_str()).cmp(&(Reverse(name.len()), &name));
        if let Err(at) = group.names.binary_search_by(order) {
            group.bytes += name.len() as u64;
            group.names.insert(at, name);
        }
        group.bytes
    }

    /// The work of one [`Self::longest_match`] for `first`.
    pub(crate) fn match_work(&self, first: &str) -> u64 {
        self.by_first.get(first).map_or(0, |group| group.bytes)
    }

    /// The longest known name at the start of `text`, whose first identifier
    /// is `first`: the name and the number of source bytes it covers.
    pub(crate) fn longest_match(&self, first: &str, text: &str) -> Option<(&str, usize)> {
        self.by_first
            .get(first)?
            .names
            .iter()
            .find_map(|name| Some((name.as_str(), match_len(name, text)?)))
    }
}

/// Trims `text` and turns each run of whitespace into one space.
pub(crate) fn normalize(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn match_len(name: &str, text: &str) -> Option<usize> {
    let mut rest = text;
    for (i, part) in name.split(' ').enumerate() {
        if i > 0 {
            let trimmed = rest.trim_start();
            if trimmed.len() == rest.len() {
                return None;
            }
            rest = trimmed;
        }
        rest = rest.strip_prefix(part)?;
    }
    // `first names` does not contain the name `first name`.
    let ends_in_identifier = name.chars().next_back().is_some_and(is_name_part);
    if ends_in_identifier && rest.chars().next().is_some_and(is_name_part) {
        return None;
    }
    Some(text.len() - rest.len())
}

/// Length in bytes of the identifier at the start of `text`, 0 if none.
pub(crate) fn identifier_len(text: &str) -> usize {
    match text.chars().next() {
        Some(c) if is_name_start(c) => text.find(|c| !is_name_part(c)).unwrap_or(text.len()),
        _ => 0,
    }
}

/// DMN 1.3 §10.3.1.2, grammar rule 28 (name start char).
pub(crate) fn is_name_start(c: char) -> bool {
    matches!(c, '?' | 'A'..='Z' | '_' | 'a'..='z'
        | '\u{C0}'..='\u{D6}' | '\u{D8}'..='\u{F6}' | '\u{F8}'..='\u{2FF}'
        | '\u{370}'..='\u{37D}' | '\u{37F}'..='\u{1FFF}' | '\u{200C}'..='\u{200D}'
        | '\u{2070}'..='\u{218F}' | '\u{2C00}'..='\u{2FEF}' | '\u{3001}'..='\u{D7FF}'
        | '\u{F900}'..='\u{FDCF}' | '\u{FDF0}'..='\u{FFFD}' | '\u{10000}'..='\u{EFFFF}')
        && !c.is_whitespace()
}

/// Grammar rule 29 (name part char).
pub(crate) fn is_name_part(c: char) -> bool {
    is_name_start(c)
        || matches!(c, '0'..='9' | '\u{B7}' | '\u{300}'..='\u{36F}' | '\u{203F}'..='\u{2040}')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn longest_known_name_wins() {
        let names = Names::new(["first name", "first name upper", "a-b"]);
        let m = |first, text| names.longest_match(first, text);
        assert_eq!(m("first", "first  name = 1"), Some(("first name", 11)));
        assert_eq!(
            m("first", "first name upper"),
            Some(("first name upper", 16))
        );
        assert_eq!(m("first", "first names"), None);
        assert_eq!(m("first", "firstname"), None);
        assert_eq!(m("a", "a-b+1"), Some(("a-b", 3)));
    }

    #[test]
    fn plain_identifiers_are_not_stored() {
        assert!(Names::new(["abc", "", " x "]).by_first.is_empty());
    }
}
