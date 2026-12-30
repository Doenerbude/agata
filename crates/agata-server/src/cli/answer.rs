//! JSON of a server, which is not trusted (NFR-15). Programs get it as it is, also with
//! fields that this version does not know. For people, a few fields are read.

use std::fmt;
use std::marker::PhantomData;

use serde::de::{DeserializeOwned, Error, IgnoredAny, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_json::value::RawValue;

/// The API nests much less.
const MAX_DEPTH: usize = 64;

/// An object of the API: its text without spaces, and what this version reads of it.
pub(super) struct Object<T> {
    pub raw: Box<RawValue>,
    pub value: T,
}

impl<'de, T: DeserializeOwned> Deserialize<'de> for Object<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = Box::<RawValue>::deserialize(deserializer)?;
        // At once, so an answer that is something else does not fill the memory.
        let value = serde_json::from_str(raw.get()).map_err(D::Error::custom)?;
        let raw = compact(raw.get()).ok_or_else(|| D::Error::custom("nested too deeply"))?;
        let raw = RawValue::from_string(raw).map_err(D::Error::custom)?;
        Ok(Self { raw, value })
    }
}

/// The first `N` entries of a list, and how many more there were. A short text can have
/// very many entries, which would need far more memory than the text.
pub(super) struct AtMost<T, const N: usize> {
    pub kept: Vec<T>,
    pub omitted: usize,
}

impl<T, const N: usize> Default for AtMost<T, N> {
    fn default() -> Self {
        Self {
            kept: Vec::new(),
            omitted: 0,
        }
    }
}

impl<'de, T: Deserialize<'de>, const N: usize> Deserialize<'de> for AtMost<T, N> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct List<T, const N: usize>(PhantomData<T>);
        impl<'de, T: Deserialize<'de>, const N: usize> Visitor<'de> for List<T, N> {
            type Value = AtMost<T, N>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a list")
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut list: A) -> Result<Self::Value, A::Error> {
                let mut result = AtMost::default();
                while result.kept.len() < N {
                    let Some(entry) = list.next_element()? else {
                        return Ok(result);
                    };
                    result.kept.push(entry);
                }
                while list.next_element::<IgnoredAny>()?.is_some() {
                    result.omitted += 1;
                }
                Ok(result)
            }
        }
        deserializer.deserialize_seq(List(PhantomData))
    }
}

/// Valid JSON without the spaces and line breaks between its values: the output is one
/// line, and a line break outside of a text has no escape. `None` if it is nested too
/// deeply for other programs.
fn compact(json: &str) -> Option<String> {
    let mut out = String::with_capacity(json.len());
    let (mut in_text, mut is_escaped, mut depth) = (false, false, 0);
    for c in json.chars() {
        if in_text {
            in_text = is_escaped || c != '"';
            is_escaped = c == '\\' && !is_escaped;
        } else {
            match c {
                ' ' | '\n' | '\r' | '\t' => continue,
                '"' => in_text = true,
                '[' | '{' => depth += 1,
                ']' | '}' => depth -= 1,
                _ => {}
            }
            if depth > MAX_DEPTH {
                return None;
            }
        }
        out.push(c);
    }
    Some(out)
}

/// A problem of a model, in the form of the API.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Diagnostic {
    #[serde(default)]
    file: String,
    #[serde(default)]
    severity: String,
    #[serde(default)]
    code: String,
    #[serde(default)]
    message: String,
    element_id: Option<String>,
    line: Option<u32>,
    column: Option<u32>,
}

impl Diagnostic {
    /// Like those of `agata check`, with the file. It begins with fixed text.
    pub fn to_text(&self) -> String {
        let severity = match &*self.severity {
            "error" => "error",
            "warning" => "warning",
            _ => "problem",
        };
        let mut line = format!("{severity}[{}]", self.code);
        match (self.line, self.column) {
            (Some(at), Some(column)) => line += &format!(" at {at}:{column}"),
            (Some(at), None) => line += &format!(" at {at}"),
            _ => {}
        }
        if let Some(element) = &self.element_id {
            line += &format!(" (element '{element}')");
        }
        line + &format!(" in '{}': {}", self.file, self.message)
    }
}

#[cfg(test)]
mod tests {
    use super::compact;

    #[test]
    fn only_spaces_between_values_go() {
        let json = "{ \"a \\\" b\\\\\" :\r\n\t[ 1.50, \" \" ] }";
        assert_eq!(
            compact(json).as_deref(),
            Some("{\"a \\\" b\\\\\":[1.50,\" \"]}")
        );
        assert!(compact(&("[".repeat(64) + &"]".repeat(64))).is_some());
        assert!(compact(&("[".repeat(65) + &"]".repeat(65))).is_none());
    }
}
