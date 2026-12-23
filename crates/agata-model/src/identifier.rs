//! The rule for identifiers: topics, assignees, candidates, references, keys
//! and tenants (NFR-15, ADR-0036 point 5).
//!
//! The parser applies it to literals. The engine applies it to the values of
//! expressions, which the parser cannot know.

use crate::diagnostics::is_unsafe_char;

/// Why a text is not an identifier. The messages do not contain the text.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum IdentifierError {
    #[error("the identifier is empty")]
    Empty,
    #[error("the identifier is longer than {max} bytes")]
    TooLong { max: usize },
    #[error("the identifier has control or invisible characters")]
    UnsafeCharacter,
}

/// The first character of `value` that no identifier may have: control,
/// invisible and bidirectional formatting ones, and line separators.
pub fn unsafe_char(value: &str) -> Option<char> {
    value.chars().find(|c| is_unsafe_char(*c))
}

/// `value` as an identifier: without surrounding whitespace, not empty, at
/// most `max_len` bytes and without [`unsafe_char`]s.
///
/// # Errors
///
/// An [`IdentifierError`] for the first of these rules that is broken.
pub fn check(value: &str, max_len: usize) -> Result<&str, IdentifierError> {
    let value = value.trim();
    check_exact(value, max_len)?;
    Ok(value)
}

/// Like [`check`], but for a text whose surrounding whitespace is part of it,
/// such as a map key: it counts towards the length and must be safe too.
///
/// # Errors
///
/// An [`IdentifierError`] for the first of these rules that is broken.
pub fn check_exact(value: &str, max_len: usize) -> Result<(), IdentifierError> {
    // First, so that a long text is not read.
    if value.len() > max_len {
        Err(IdentifierError::TooLong { max: max_len })
    } else if value.trim().is_empty() {
        Err(IdentifierError::Empty)
    } else if unsafe_char(value).is_some() {
        Err(IdentifierError::UnsafeCharacter)
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_identifier_is_trimmed() {
        assert_eq!(check("  ab c \n", 4), Ok("ab c"));
    }

    #[test]
    fn empty_and_long_and_invisible_texts_are_rejected() {
        assert_eq!(check(" \t ", 4), Err(IdentifierError::Empty));
        assert_eq!(check("abcde", 4), Err(IdentifierError::TooLong { max: 4 }));
        // The limit is in bytes.
        assert_eq!(check("ééé", 4), Err(IdentifierError::TooLong { max: 4 }));
        for text in ["a\u{202E}b", "a\u{0}", "a\nb", "a\u{200B}"] {
            assert_eq!(check(text, 9), Err(IdentifierError::UnsafeCharacter));
        }
    }
}
