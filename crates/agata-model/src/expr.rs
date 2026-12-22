//! Expressions are stored as source text tagged with a dialect (ADR-0023).
//! M1 neither parses nor evaluates them.

use serde::{Deserialize, Serialize};

use crate::diagnostics::Code;
use crate::ext::VendorNs;
use crate::model::{ElementIdx, FlowIdx};

/// Index into [`crate::model::CompiledProcess::expressions`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ExprId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Dialect {
    Literal,
    Feel,
    Juel,
}

/// What an expression belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Owner {
    Process,
    Element(ElementIdx),
    Flow(FlowIdx),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Expression {
    pub dialect: Dialect,
    /// The source without a leading `=`.
    pub source: String,
    pub owner: Owner,
    /// Byte offset in the document where `source` starts (approximate for
    /// values with XML escapes).
    pub offset: u32,
    pub line: u32,
}

/// A classified value: `source` starts `skip` bytes into the input text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Classified<'a> {
    pub(crate) dialect: Dialect,
    pub(crate) source: &'a str,
    pub(crate) skip: usize,
    /// A `=` prefix in a `camunda:`/`operaton:` attribute: FEEL in Agata,
    /// a literal in Camunda 7 (`ambiguous-feel-prefix`).
    pub(crate) ambiguous_feel_prefix: bool,
}

/// Classifies a value field: `=` first, then `${`/`#{`, else literal. An
/// empty value is absent (`None`).
pub(crate) fn classify_value<'a>(
    text: &'a str,
    vendor: Option<VendorNs>,
    max_len: usize,
) -> Result<Option<Classified<'a>>, Code> {
    if text.len() > max_len {
        return Err(Code::ValueTooLong);
    }
    let trimmed = text.trim_start();
    if trimmed.trim_end().is_empty() {
        return Ok(None);
    }
    let lead = text.len() - trimmed.len();
    if let Some(rest) = trimmed.strip_prefix('=') {
        if rest.trim().is_empty() {
            return Ok(None);
        }
        return Ok(Some(Classified {
            dialect: Dialect::Feel,
            source: rest,
            skip: lead + 1,
            ambiguous_feel_prefix: matches!(vendor, Some(VendorNs::Camunda | VendorNs::Operaton)),
        }));
    }
    let dialect = if text.contains("${") || text.contains("#{") {
        Dialect::Juel
    } else {
        Dialect::Literal
    };
    Ok(Some(Classified {
        dialect,
        source: text,
        skip: 0,
        ambiguous_feel_prefix: false,
    }))
}

/// Classifies a `conditionExpression` body: (dialect, source, skip).
pub(crate) fn classify_condition<'a>(
    text: &'a str,
    language: Option<&str>,
    max_len: usize,
) -> Result<(Dialect, &'a str, usize), Code> {
    if text.len() > max_len {
        return Err(Code::ValueTooLong);
    }
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err(Code::InvalidAttribute);
    }
    let lead = text.len() - text.trim_start().len();
    let feel = |trimmed: &'a str, lead: usize| match trimmed.strip_prefix('=') {
        Some(rest) if rest.trim().is_empty() => Err(Code::InvalidAttribute),
        Some(rest) => Ok((Dialect::Feel, rest, lead + 1)),
        None => Ok((Dialect::Feel, trimmed, lead)),
    };
    if let Some(language) = language {
        return match language.to_ascii_lowercase().as_str() {
            "feel"
            | "https://www.omg.org/spec/feel/20140401"
            | "http://www.omg.org/spec/feel/20140401" => feel(trimmed, lead),
            "juel" => Ok((Dialect::Juel, trimmed, lead)),
            _ => Err(Code::UnsupportedExpressionLanguage),
        };
    }
    let wrapped =
        (trimmed.starts_with("${") || trimmed.starts_with("#{")) && trimmed.ends_with('}');
    if wrapped {
        Ok((Dialect::Juel, trimmed, lead))
    } else {
        feel(trimmed, lead)
    }
}

/// Splits a candidate list on commas: trimmed non-empty items with their byte
/// offsets. An item starting with `=` is split only outside FEEL brackets,
/// quotes and comments, any other item outside `${…}`/`#{…}` (ADR-0023).
pub(crate) fn split_list(text: &str, max_items: usize) -> Result<Vec<(&str, usize)>, Code> {
    let mut items = Vec::new();
    let mut start = 0;
    loop {
        let rest = &text[start..];
        let len = if rest.trim_start().starts_with('=') {
            feel_item_len(rest)
        } else {
            item_len(rest)
        };
        let raw = &rest[..len];
        let item = raw.trim();
        if !item.is_empty() {
            if items.len() >= max_items {
                return Err(Code::ValueTooLong);
            }
            items.push((item, start + (raw.len() - raw.trim_start().len())));
        }
        if len == rest.len() {
            return Ok(items);
        }
        start += len + 1;
    }
}

/// Bytes before the first comma outside `${…}`/`#{…}`.
fn item_len(text: &str) -> usize {
    let bytes = text.as_bytes();
    let mut depth = 0_usize;
    for (i, &b) in bytes.iter().enumerate() {
        match b {
            b'{' if depth > 0 || (i > 0 && matches!(bytes[i - 1], b'$' | b'#')) => depth += 1,
            b'}' if depth > 0 => depth -= 1,
            b',' if depth == 0 => return i,
            _ => {}
        }
    }
    text.len()
}

/// Bytes before the first comma that separates FEEL expressions. This only
/// finds the end of the item; the FEEL compiler reports syntax errors.
fn feel_item_len(text: &str) -> usize {
    let bytes = text.as_bytes();
    let mut depth = 0_usize;
    // The depth at which `..` was read: there, `[` closes the range.
    let mut range = None;
    let mut i = 0;
    while i < bytes.len() {
        let next = bytes.get(i + 1).copied();
        match bytes[i] {
            quote @ (b'"' | b'`') => {
                i += 1;
                while i < bytes.len() && bytes[i] != quote {
                    i += if quote == b'"' && bytes[i] == b'\\' {
                        2
                    } else {
                        1
                    };
                }
            }
            b'/' if next == Some(b'/') => {
                while i < bytes.len() && !matches!(bytes[i], b'\n' | b'\r') {
                    i += 1;
                }
            }
            b'/' if next == Some(b'*') => match text[i + 2..].find("*/") {
                Some(end) => i += end + 3,
                None => break,
            },
            b'.' if next == Some(b'.') => {
                range = Some(depth);
                i += 1;
            }
            b'[' if range == Some(depth) => {
                depth = depth.saturating_sub(1);
                range = None;
            }
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => {
                if range == Some(depth) {
                    range = None;
                }
                depth = depth.saturating_sub(1);
            }
            b',' if depth == 0 => return i,
            _ => {}
        }
        i += 1;
    }
    text.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAX: usize = 64 * 1024;

    fn value(text: &str) -> Option<Classified<'_>> {
        classify_value(text, None, MAX).unwrap()
    }

    /// Review R-minor-2: a lone `=` is an empty source, so it is absent.
    #[test]
    fn lone_equals_sign_is_empty() {
        assert_eq!(value("="), None);
        assert_eq!(value("  =  "), None);
        assert_eq!(
            classify_condition("=", None, MAX),
            Err(Code::InvalidAttribute)
        );
        assert_eq!(
            classify_condition(" = ", Some("feel"), MAX),
            Err(Code::InvalidAttribute)
        );
    }

    /// ENG-12, ADR-0023: plain text is a literal.
    #[test]
    fn value_plain_text_is_literal() {
        let c = value("alice").unwrap();
        assert_eq!(
            (c.dialect, c.source, c.skip),
            (Dialect::Literal, "alice", 0)
        );
        assert!(!c.ambiguous_feel_prefix);
        assert_eq!(value("{x}").unwrap().dialect, Dialect::Literal);
    }

    #[test]
    fn empty_value_is_absent() {
        assert_eq!(value(""), None);
        assert_eq!(value("  \n"), None);
    }

    /// ADR-0023 rule 2: `${` and `#{`, also inside composite text.
    #[test]
    fn value_juel_and_composite() {
        for text in ["${user}", "#{user}", "Order ${id} done", r"x \${y} #{z}"] {
            let c = value(text).unwrap();
            assert_eq!((c.dialect, c.source, c.skip), (Dialect::Juel, text, 0));
        }
    }

    /// ADR-0023 rule 1: `=` is checked before `${`.
    #[test]
    fn value_equals_prefix_is_feel_and_wins_over_dollar_brace() {
        let c = value(r#"="a ${b}""#).unwrap();
        assert_eq!(c.dialect, Dialect::Feel);
        assert_eq!(c.source, r#""a ${b}""#);
    }

    #[test]
    fn value_feel_offset_points_after_equals() {
        let c = value("  = x + 1").unwrap();
        assert_eq!((c.dialect, c.source, c.skip), (Dialect::Feel, " x + 1", 3));
    }

    /// ADR-0023 rule 1: a warning only for `camunda:`/`operaton:` attributes.
    #[test]
    fn equals_prefix_in_camunda_or_operaton_attribute_warns() {
        let warns = |v| {
            classify_value("=x", v, MAX)
                .unwrap()
                .unwrap()
                .ambiguous_feel_prefix
        };
        assert!(warns(Some(VendorNs::Camunda)));
        assert!(warns(Some(VendorNs::Operaton)));
        assert!(!warns(Some(VendorNs::Agata)));
        assert!(!warns(None));
        // Not FEEL: no warning.
        let c = classify_value("x", Some(VendorNs::Camunda), MAX)
            .unwrap()
            .unwrap();
        assert!(!c.ambiguous_feel_prefix);
    }

    fn condition<'a>(
        text: &'a str,
        language: Option<&str>,
    ) -> Result<(Dialect, &'a str, usize), Code> {
        classify_condition(text, language, MAX)
    }

    /// ADR-0023 condition rule 3.
    #[test]
    fn condition_full_wrap_is_juel_otherwise_feel() {
        assert_eq!(condition(" ${a} ", None), Ok((Dialect::Juel, "${a}", 1)));
        assert_eq!(condition("#{a}", None), Ok((Dialect::Juel, "#{a}", 0)));
        assert_eq!(condition("a > 1", None), Ok((Dialect::Feel, "a > 1", 0)));
        assert_eq!(
            condition(r#""x ${y}" = z"#, None),
            Ok((Dialect::Feel, r#""x ${y}" = z"#, 0))
        );
        assert_eq!(condition("=a > 1", None), Ok((Dialect::Feel, "a > 1", 1)));
        assert_eq!(condition("  ", None), Err(Code::InvalidAttribute));
    }

    /// ADR-0023 condition rule 2.
    #[test]
    fn condition_language_attribute() {
        let feel = Ok((Dialect::Feel, "a", 0));
        assert_eq!(condition("a", Some("feel")), feel);
        assert_eq!(condition("a", Some("FEEL")), feel);
        assert_eq!(
            condition("a", Some("https://www.omg.org/spec/FEEL/20140401")),
            feel
        );
        assert_eq!(
            condition("a", Some("http://www.omg.org/spec/FEEL/20140401")),
            feel
        );
        assert_eq!(
            condition("${a}", Some("juel")),
            Ok((Dialect::Juel, "${a}", 0))
        );
        for lang in ["javascript", "groovy", ""] {
            assert_eq!(
                condition("a", Some(lang)),
                Err(Code::UnsupportedExpressionLanguage)
            );
        }
    }

    /// ADR-0023 lists.
    #[test]
    fn split_list_respects_braces_and_caps_items() {
        let items = split_list("a, ${f(x, y)} ,#{g(1,2)},, b ", 10).unwrap();
        assert_eq!(
            items,
            [("a", 0), ("${f(x, y)}", 3), ("#{g(1,2)}", 15), ("b", 27)]
        );
        // Nested braces inside an expression.
        let items = split_list("${ {a:1}.a }, c", 10).unwrap();
        assert_eq!(items, [("${ {a:1}.a }", 0), ("c", 14)]);
        assert_eq!(split_list("", 10).unwrap(), []);
        assert_eq!(split_list("a,b,c", 3).unwrap().len(), 3);
        assert_eq!(split_list("a,b,c,d", 3), Err(Code::ValueTooLong));
    }

    fn split(text: &str) -> Vec<&str> {
        let items = split_list(text, 10).unwrap();
        for &(item, at) in &items {
            assert_eq!(&text[at..at + item.len()], item);
        }
        items.into_iter().map(|(item, _)| item).collect()
    }

    /// ADR-0023 lists: commas inside FEEL do not split.
    #[test]
    fn split_list_keeps_commas_inside_a_feel_item() {
        for text in [
            r#"=["a","b"]"#,
            r#"=if x then "a" else f(b, c)"#,
            "={a: 1, b: [2, 3]}.b",
            r#"="a,b""#,
            r#"="a\",b""#,
            r#"="[(" + string join(x, ",")"#,
            "=`a,b`",
            "=a /* b, c */",
            "=a // b, c",
            r#"= ["ü,", "}"]"#,
        ] {
            assert_eq!(split(text), [text], "{text}");
        }
        assert_eq!(
            split(r#" =f(a, b) , c,=[1, 2]"#),
            ["=f(a, b)", "c", "=[1, 2]"]
        );
        assert_eq!(split("=a // b, c\n+ d, e"), ["=a // b, c\n+ d", "e"]);
    }

    /// Only items starting with `=` are read as FEEL.
    #[test]
    fn split_list_splits_other_items_as_before() {
        assert_eq!(split("=a,=b"), ["=a", "=b"]);
        assert_eq!(split("a,b"), ["a", "b"]);
        assert_eq!(split("${f(a, b)},c"), ["${f(a, b)}", "c"]);
        assert_eq!(split("user(x), group(y)"), ["user(x)", "group(y)"]);
        assert_eq!(split("f(a, b)"), ["f(a", "b)"]);
        assert_eq!(split(r#""a,b""#), [r#""a"#, r#"b""#]);
        assert_eq!(split("a=[1,2]"), ["a=[1", "2]"]);
    }

    /// FEEL ranges may use `[` as a closing and `]` as an opening bracket.
    #[test]
    fn split_list_reads_feel_ranges() {
        for range in ["[1..5]", "[1..5)", "(1..5]", "[1..5[", "]1..5[", "]1..5]"] {
            let item = format!("=x in {range}");
            assert_eq!(split(&format!("{item}, b")), [item.as_str(), "b"]);
        }
        assert_eq!(split("=[[1..f(a, b)[, c], d"), ["=[[1..f(a, b)[, c]", "d"]);
    }

    /// NFR-15: unbalanced input gives one item, or items that FEEL rejects.
    #[test]
    fn split_list_survives_unbalanced_feel() {
        for text in [
            "=[a, b",
            "=f(a, b",
            "={a: 1, b",
            r#"="a, b"#,
            r#"="a, b\"#,
            "=`a, b",
            "=a /* b, c",
        ] {
            assert_eq!(split(text), [text], "{text}");
        }
        assert_eq!(split("=a), b"), ["=a)", "b"]);
        let deep = format!("={}", "[,".repeat(100_000));
        assert_eq!(split_list(&deep, 1).unwrap().len(), 1);
        assert_eq!(
            split_list(&"=a,".repeat(100_000), 3),
            Err(Code::ValueTooLong)
        );
    }

    /// ADR-0023: the second line of defense behind the pre-scan.
    #[test]
    fn classify_rejects_merged_source_over_max_expr_len() {
        let long = "x".repeat(11);
        assert_eq!(classify_value(&long, None, 10), Err(Code::ValueTooLong));
        assert!(classify_value(&long[..10], None, 10).is_ok());
        assert_eq!(classify_condition(&long, None, 10), Err(Code::ValueTooLong));
    }
}
