//! Splits the source into tokens on demand.

use std::sync::Arc;

use crate::ast::Span;
use crate::builtins::functions;
use crate::names::{Names, identifier_len};
use crate::types;

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Token {
    /// The digits as written, such as `1.5e3`.
    Number(String),
    String(Arc<str>),
    /// A keyword, an identifier or a known name with several parts.
    Name(Arc<str>),
    /// A name in backquotes: never a keyword.
    QuotedName(Arc<str>),
    Symbol(&'static str),
    End,
}

/// Longer symbols come before their prefixes.
const SYMBOLS: &[&str] = &[
    "**", "..", "<=", ">=", "!=", "+", "-", "*", "/", "=", "<", ">", "(", ")", "[", "]", "{", "}",
    ",", ":", ".", "@",
];

/// The built-in names with spaces (ADR-0038 point 1), and whether each is only
/// a name when `(` follows. Function names are: otherwise their words keep
/// their meaning, so that `date and time` can be a conjunction of two
/// variables.
fn spaced_names() -> impl Iterator<Item = (&'static str, bool)> {
    functions()
        .map(|f| (f.name, true))
        .filter(|(name, _)| name.contains(' '))
        .chain([("time offset", false)])
}

#[derive(Debug)]
pub(crate) struct LexError {
    pub(crate) span: Span,
    pub(crate) message: &'static str,
    /// A limit was exceeded; the source may be well formed.
    pub(crate) limit: bool,
}

pub(crate) struct Lexer<'s> {
    source: &'s str,
    pos: usize,
    /// What is left of `Limits::max_name_work`.
    name_work: u64,
}

impl<'s> Lexer<'s> {
    /// What is left of the work that [`Self::new`] allowed.
    pub(crate) fn name_work_left(&self) -> u64 {
        self.name_work
    }

    /// `source` must be shorter than 4 GiB.
    pub(crate) fn new(source: &'s str, name_work: u64) -> Self {
        Self {
            source,
            pos: 0,
            name_work,
        }
    }

    /// Takes `work` from the budget for resolving names.
    pub(crate) fn charge(&mut self, work: u64) -> Result<(), LexError> {
        let Some(left) = self.name_work.checked_sub(work) else {
            return Err(LexError {
                span: self.span_from(self.pos),
                message: "the expression needs too much work to resolve its names",
                limit: true,
            });
        };
        self.name_work = left;
        Ok(())
    }

    fn rest(&self) -> &'s str {
        &self.source[self.pos..]
    }

    fn span_from(&self, start: usize) -> Span {
        start as u32..self.pos as u32
    }

    fn error<T>(&self, start: usize, message: &'static str) -> Result<T, LexError> {
        Err(LexError {
            span: self.span_from(start),
            message,
            limit: false,
        })
    }

    /// Skips whitespace and comments.
    fn skip_blank(&mut self) -> Result<(), LexError> {
        loop {
            let rest = self.rest();
            let trimmed = rest.trim_start();
            self.pos += rest.len() - trimmed.len();
            if trimmed.starts_with("//") {
                self.pos += trimmed.find(['\n', '\r']).unwrap_or(trimmed.len());
            } else if let Some(comment) = trimmed.strip_prefix("/*") {
                let start = self.pos;
                match comment.find("*/") {
                    Some(end) => self.pos += end + 4,
                    None => {
                        self.pos = self.source.len();
                        return self.error(start, "comment is not closed");
                    }
                }
            } else {
                return Ok(());
            }
        }
    }

    /// The built-in name with spaces at `pos`, whose first identifier is
    /// `first`, and the number of source bytes it covers.
    ///
    /// A gap between words is read once for each name that reaches it, so the
    /// time stays linear in the length of the source.
    fn built_in(&self, first: &str) -> Option<(&'static str, usize)> {
        spaced_names().find_map(|(name, only_call)| {
            let (_, words) = name.split_once(' ').filter(|(word, _)| *word == first)?;
            let mut ahead = Lexer {
                source: self.source,
                pos: self.pos + first.len(),
                name_work: 0,
            };
            ahead.pos = ahead.words_follow(words)?;
            let len = ahead.pos - self.pos;
            if only_call {
                ahead.skip_blank().ok()?;
                if !ahead.rest().starts_with('(') {
                    return None;
                }
            }
            Some((name, len))
        })
    }

    pub(crate) fn next(&mut self, names: &Names) -> Result<(Token, Span), LexError> {
        self.skip_blank()?;
        let start = self.pos;
        let rest = self.rest();
        let Some(first) = rest.chars().next() else {
            return Ok((Token::End, self.span_from(start)));
        };
        let second_is_digit = rest.as_bytes().get(1).is_some_and(u8::is_ascii_digit);
        let token = if first.is_ascii_digit() || (first == '.' && second_is_digit) {
            self.number()
        } else if first == '"' {
            self.string()?
        } else if first == '`' {
            match rest[1..].find('`') {
                Some(0) => {
                    self.pos += 2;
                    return self.error(start, "empty name");
                }
                Some(end) => {
                    self.pos += end + 2;
                    Token::QuotedName(rest[1..=end].into())
                }
                None => {
                    self.pos = self.source.len();
                    return self.error(start, "name in backquotes is not closed");
                }
            }
        } else if let len @ 1.. = identifier_len(rest) {
            let identifier = &rest[..len];
            self.charge(names.match_work(identifier))?;
            let (name, len) = names
                .longest_match(identifier, rest)
                .into_iter()
                .chain(self.built_in(identifier))
                .max_by_key(|&(_, len)| len)
                .unwrap_or((identifier, len));
            self.pos += len;
            Token::Name(name.into())
        } else if let Some(symbol) = SYMBOLS.iter().find(|s| rest.starts_with(**s)) {
            self.pos += symbol.len();
            Token::Symbol(symbol)
        } else {
            self.pos += first.len_utf8();
            return self.error(start, "unexpected character");
        };
        Ok((token, self.span_from(start)))
    }

    fn number(&mut self) -> Token {
        let start = self.pos;
        self.digits();
        let bytes = self.rest().as_bytes();
        // `1..5` is a range, not `1.` followed by `.5`.
        if bytes.first() == Some(&b'.') && bytes.get(1).is_some_and(u8::is_ascii_digit) {
            self.pos += 1;
            self.digits();
        }
        let bytes = self.rest().as_bytes();
        if matches!(bytes.first(), Some(b'e' | b'E')) {
            let sign = usize::from(matches!(bytes.get(1), Some(b'+' | b'-')));
            if bytes.get(1 + sign).is_some_and(u8::is_ascii_digit) {
                self.pos += 1 + sign;
                self.digits();
            }
        }
        Token::Number(self.source[start..self.pos].to_owned())
    }

    fn digits(&mut self) {
        let rest = self.rest();
        self.pos += rest
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(rest.len());
    }

    fn string(&mut self) -> Result<Token, LexError> {
        let start = self.pos;
        self.pos += 1;
        let mut text = String::new();
        loop {
            let rest = self.rest();
            let Some(end) = rest.find(['"', '\\']) else {
                self.pos = self.source.len();
                return self.error(start, "string is not closed");
            };
            text.push_str(&rest[..end]);
            self.pos += end + 1;
            if rest.as_bytes()[end] == b'"' {
                return Ok(Token::String(text.into()));
            }
            self.escape(&mut text)?;
        }
    }

    /// Reads an escape; `pos` is after the backslash.
    fn escape(&mut self, text: &mut String) -> Result<(), LexError> {
        let start = self.pos - 1;
        let Some(c) = self.rest().chars().next() else {
            return self.error(start, "string is not closed");
        };
        self.pos += c.len_utf8();
        match c {
            'n' => text.push('\n'),
            'r' => text.push('\r'),
            't' => text.push('\t'),
            '"' | '\'' | '\\' => text.push(c),
            'u' | 'U' => {
                let mut code = self.hex(if c == 'u' { 4 } else { 6 });
                if let Some(high @ 0xD800..=0xDBFF) = code {
                    // A surrogate pair, written as two \u escapes.
                    code = None;
                    if self.rest().starts_with("\\u") {
                        self.pos += 2;
                        if let Some(low @ 0xDC00..=0xDFFF) = self.hex(4) {
                            code = Some(0x10000 + ((high - 0xD800) << 10) + (low - 0xDC00));
                        }
                    }
                }
                match code.and_then(char::from_u32) {
                    Some(c) => text.push(c),
                    None => return self.error(start, "invalid Unicode escape"),
                }
            }
            // Regular expressions are often written with single backslashes.
            _ => {
                text.push('\\');
                text.push(c);
            }
        }
        Ok(())
    }

    fn hex(&mut self, len: usize) -> Option<u32> {
        let digits = self.rest().get(..len)?;
        if !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        self.pos += len;
        u32::from_str_radix(digits, 16).ok()
    }

    /// The words from `from` on, joined by one space, and the offset after the
    /// last one, if `symbol` follows them. A word that `ends` accepts ends them.
    pub(crate) fn words_before(
        &self,
        from: usize,
        symbol: char,
        ends: fn(&str) -> bool,
    ) -> Option<(String, usize)> {
        let mut ahead = Lexer {
            source: self.source,
            pos: from,
            name_work: 0,
        };
        let mut words = Vec::new();
        let mut end = from;
        loop {
            // An unclosed comment is reported when the lexer gets there.
            ahead.skip_blank().ok()?;
            let rest = ahead.rest();
            let word = &rest[..identifier_len(rest)];
            if word.is_empty() || ends(word) {
                break;
            }
            words.push(word);
            ahead.pos += word.len();
            end = ahead.pos;
        }
        (!words.is_empty() && ahead.rest().starts_with(symbol)).then(|| (words.join(" "), end))
    }

    /// Reads the name of a named argument, up to its `:`. It may have several
    /// words, such as `start position`. Reads nothing if there is none.
    pub(crate) fn parameter_name(&mut self) -> Option<String> {
        let (name, end) = self.words_before(self.pos, ':', |_| false)?;
        self.pos = end;
        Some(name)
    }

    /// The offset after the last token.
    pub(crate) fn position(&self) -> u32 {
        self.pos as u32
    }

    /// Skips `symbol` if it comes next. Types are read without tokens: in
    /// `list<number>= x`, the `>` is no part of `>=`.
    pub(crate) fn eat(&mut self, symbol: &str) -> Result<bool, LexError> {
        self.skip_blank()?;
        let found = self.rest().starts_with(symbol);
        if found {
            self.pos += symbol.len();
        }
        Ok(found)
    }

    /// Reads the name of a type: the longest built-in name, which may have
    /// spaces, or else an identifier or several with dots. Empty if there is
    /// none.
    pub(crate) fn type_name(&mut self) -> Result<(&'s str, Span), LexError> {
        self.skip_blank()?;
        let start = self.pos;
        let len = identifier_len(self.rest());
        self.pos += len;
        for name in types::SIMPLE {
            if let Some((first, words)) = name.split_once(' ')
                && first == &self.source[start..self.pos]
                && let Some(end) = self.words_follow(words)
            {
                self.pos = end;
                return Ok((name, self.span_from(start)));
            }
        }
        while len > 0 && self.rest().starts_with('.') {
            self.pos += 1;
            self.pos += identifier_len(self.rest());
        }
        Ok((&self.source[start..self.pos], self.span_from(start)))
    }

    /// The offset after `words`, if they come next.
    fn words_follow(&self, words: &str) -> Option<usize> {
        let mut ahead = Lexer {
            source: self.source,
            pos: self.pos,
            name_work: 0,
        };
        for word in words.split(' ') {
            // An unclosed comment is reported when the lexer gets there.
            ahead.skip_blank().ok()?;
            let rest = ahead.rest();
            if &rest[..identifier_len(rest)] != word {
                return None;
            }
            ahead.pos += word.len();
        }
        Some(ahead.pos)
    }

    /// Reads a context key that is not a string: everything up to the `:`.
    /// It may contain spaces and operator characters.
    pub(crate) fn context_key(&mut self) -> Result<Option<(&'s str, Span)>, LexError> {
        self.skip_blank()?;
        let start = self.pos;
        let rest = self.rest();
        if identifier_len(rest) == 0 {
            return Ok(None);
        }
        let end = rest
            .find([':', ',', '{', '}', '(', ')', '[', ']', '"', '`'])
            .unwrap_or(rest.len());
        let key = rest[..end].trim_end();
        self.pos += key.len();
        Ok(Some((key, self.span_from(start))))
    }
}
