//! XML front end (ADR-0021): size, encoding, limit pre-scan, then roxmltree.
//!
//! Every failure is a single fatal [`Diagnostic`].

pub(crate) mod positions;
mod prescan;

use crate::diagnostics::{Code, Diagnostic, Severity};
use crate::options::Limits;

/// Checks and parses untrusted XML.
pub(crate) fn load<'a>(
    input: &'a [u8],
    limits: &Limits,
) -> Result<roxmltree::Document<'a>, Diagnostic> {
    if input.len() > limits.max_bytes {
        return Err(fatal(
            Code::LimitSize,
            format!(
                "the document has {} bytes; the limit is {}",
                input.len(),
                limits.max_bytes
            ),
            None,
        ));
    }
    let text = decode(input)?;
    prescan::prescan(text, limits)
        .map_err(|r| fatal(r.code, r.message, Some(position(text, r.offset))))?;
    let options = roxmltree::ParsingOptions {
        allow_dtd: false,
        nodes_limit: limits.max_nodes,
        ..roxmltree::ParsingOptions::default()
    };
    roxmltree::Document::parse_with_options(text, options).map_err(|e| tree_error(text, &e, limits))
}

/// Maps a roxmltree error. Its limit errors map to the limit codes (plan
/// risk 6); they carry no useful position.
fn tree_error(text: &str, e: &roxmltree::Error, limits: &Limits) -> Diagnostic {
    use roxmltree::Error as E;
    let (code, message) = match e {
        E::DtdDetected => (
            Code::XmlDtdForbidden,
            "a DOCTYPE (DTD) is not allowed".into(),
        ),
        E::NodesLimitReached => (
            Code::LimitNodes,
            format!("the document has more than {} XML nodes", limits.max_nodes),
        ),
        E::AttributesLimitReached => (
            Code::LimitAttributes,
            "the document has too many attributes".into(),
        ),
        E::NamespacesLimitReached => (
            Code::LimitNamespaces,
            "the document declares too many distinct namespaces".into(),
        ),
        _ => {
            let at = position(text, tree_offset(text, e.pos()));
            return fatal(
                Code::XmlMalformed,
                malformed(strip_position(&e.to_string())),
                Some(at),
            );
        }
    };
    fatal(code, message, None)
}

/// Converts roxmltree's position (rows split at `\n`, 1-based columns in
/// characters) to a byte offset.
fn tree_offset(text: &str, pos: roxmltree::TextPos) -> usize {
    let mut line_start = 0;
    for _ in 1..pos.row {
        match text[line_start..].find('\n') {
            Some(i) => line_start += i + 1,
            None => return text.len(),
        }
    }
    let skip = pos.col.saturating_sub(1) as usize;
    text[line_start..]
        .char_indices()
        .nth(skip)
        .map_or(text.len(), |(i, _)| line_start + i)
}

/// Drops roxmltree's own " at row:col" suffix, which counts characters
/// instead of UTF-16 units; the diagnostic carries the position.
fn strip_position(message: &str) -> &str {
    match message.rsplit_once(" at ") {
        Some((head, tail))
            if tail.split_once(':').is_some_and(|(r, c)| {
                !r.is_empty()
                    && !c.is_empty()
                    && r.bytes().all(|b| b.is_ascii_digit())
                    && c.bytes().all(|b| b.is_ascii_digit())
            }) =>
        {
            head
        }
        _ => message,
    }
}

/// "malformed XML: …", quoting at most [`MAX_QUOTE`] characters of the
/// parser's message (which may echo input).
pub(crate) fn malformed(detail: &str) -> String {
    format!("malformed XML: {}", excerpt(detail))
}

const MAX_QUOTE: usize = 120;

fn excerpt(s: &str) -> std::borrow::Cow<'_, str> {
    match s.char_indices().nth(MAX_QUOTE) {
        None => s.into(),
        Some((cut, _)) => format!("{}…", &s[..cut]).into(),
    }
}

const UTF8_BOM: &[u8] = b"\xEF\xBB\xBF";

/// Strips a UTF-8 BOM and checks that the rest is UTF-8.
fn decode(input: &[u8]) -> Result<&str, Diagnostic> {
    let bytes = input.strip_prefix(UTF8_BOM).unwrap_or(input);
    std::str::from_utf8(bytes).map_err(|e| {
        let valid = e.valid_up_to();
        // The prefix up to `valid` is UTF-8 by definition.
        let prefix = std::str::from_utf8(&bytes[..valid]).unwrap_or_default();
        let at = position(prefix, valid);
        fatal(
            Code::XmlEncoding,
            format!("the document is not valid UTF-8 (byte {valid}); only UTF-8 is supported"),
            Some(at),
        )
    })
}

fn position(text: &str, offset: usize) -> positions::LineCol {
    let offset = u32::try_from(offset).unwrap_or(u32::MAX);
    positions::resolve(text, &[offset])[0]
}

fn fatal(code: Code, message: String, position: Option<positions::LineCol>) -> Diagnostic {
    Diagnostic {
        severity: Severity::Error,
        code,
        message,
        element_id: None,
        line: position.map(|p| p.line),
        column: position.map(|p| p.column),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Plan risk 6: unreachable through the pre-scan at the defaults, so the
    /// mapping is checked directly.
    #[test]
    fn roxmltree_attribute_limit_maps_to_limit_attributes() {
        let d = tree_error(
            "<a/>",
            &roxmltree::Error::AttributesLimitReached,
            &Limits::default(),
        );
        assert_eq!(d.code, Code::LimitAttributes);
        assert_eq!((d.line, d.column), (None, None));
    }
}
