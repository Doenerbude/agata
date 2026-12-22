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
    /// 1-based column of `offset` in UTF-16 code units (approximate like
    /// `offset`). Positions inside `source` are also approximate for line
    /// breaks and `&#10;` in attributes: a parser turns the former into
    /// spaces and the latter into a line break the document does not have. With CRLF line breaks, list items on later lines
    /// of a `potentialOwner` are one byte short per preceding line.
    pub column: u32,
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

/// Splits a candidate list on commas outside `${…}`/`#{…}`: trimmed non-empty
/// items with their byte offsets.
pub(crate) fn split_list(text: &str, max_items: usize) -> Result<Vec<(&str, usize)>, Code> {
    let mut items = Vec::new();
    let mut depth = 0_usize;
    let mut start = 0;
    let bytes = text.as_bytes();
    let mut push = |from: usize, to: usize| -> Result<(), Code> {
        let raw = &text[from..to];
        let item = raw.trim();
        if item.is_empty() {
            return Ok(());
        }
        if items.len() >= max_items {
            return Err(Code::ValueTooLong);
        }
        items.push((item, from + (raw.len() - raw.trim_start().len())));
        Ok(())
    };
    for (i, &b) in bytes.iter().enumerate() {
        match b {
            b'{' if depth > 0 || (i > 0 && matches!(bytes[i - 1], b'$' | b'#')) => depth += 1,
            b'}' if depth > 0 => depth -= 1,
            b',' if depth == 0 => {
                push(start, i)?;
                start = i + 1;
            }
            _ => {}
        }
    }
    push(start, text.len())?;
    Ok(items)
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

    /// ADR-0023: the second line of defense behind the pre-scan.
    #[test]
    fn classify_rejects_merged_source_over_max_expr_len() {
        let long = "x".repeat(11);
        assert_eq!(classify_value(&long, None, 10), Err(Code::ValueTooLong));
        assert!(classify_value(&long[..10], None, 10).is_ok());
        assert_eq!(classify_condition(&long, None, 10), Err(Code::ValueTooLong));
    }
}
