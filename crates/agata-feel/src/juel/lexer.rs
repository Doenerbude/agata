//! Splits JUEL into text and tokens, as the scanner of Camunda 7 does.

use super::{Reason, Untranslated};

#[derive(Debug, Clone, PartialEq)]
pub(super) enum Token<'s> {
    Name(&'s str),
    Integer(&'s str),
    /// With digits on both sides of the point, if there is one.
    Float(String),
    String(String),
    /// An operator, a bracket or a keyword. The word operators are given as
    /// their symbols.
    Symbol(&'static str),
    End,
}

/// Longer symbols come before their prefixes.
const SYMBOLS: &[&str] = &[
    "==", "!=", "<=", ">=", "&&", "||", "+", "-", "*", "/", "%", "!", "<", ">", "?", ":", "(", ")",
    "[", "]", "}", ",", ".",
];

const KEYWORDS: &[(&str, &str)] = &[
    ("and", "&&"),
    ("or", "||"),
    ("not", "!"),
    ("eq", "=="),
    ("ne", "!="),
    ("lt", "<"),
    ("le", "<="),
    ("gt", ">"),
    ("ge", ">="),
    ("div", "/"),
    ("mod", "%"),
    ("empty", "empty"),
    ("null", "null"),
    ("true", "true"),
    ("false", "false"),
    ("instanceof", "instanceof"),
];

/// Close to `Character.isJavaIdentifierStart`. A character too many does no
/// harm: Camunda 7 rejects such an expression.
fn is_name_start(c: char) -> bool {
    c.is_alphabetic()
        || matches!(c, '_' | '$' | '\u{A2}'..='\u{A5}' | '\u{20A0}'..='\u{20CF}' | '\u{203F}' | '\u{2040}')
}

fn is_name_part(c: char) -> bool {
    is_name_start(c) || c.is_numeric() || matches!(c, '\u{300}'..='\u{36F}')
}

#[derive(Clone)]
pub(super) struct Lexer<'s> {
    source: &'s str,
    pos: usize,
}

type Lexed<T> = Result<T, Untranslated>;

impl<'s> Lexer<'s> {
    pub(super) fn new(source: &'s str) -> Self {
        Self { source, pos: 0 }
    }

    /// The offset after the last token.
    pub(super) fn position(&self) -> usize {
        self.pos
    }

    fn rest(&self) -> &'s str {
        &self.source[self.pos..]
    }

    fn error<T>(&self, start: usize, message: &str) -> Lexed<T> {
        Err(Untranslated::new(Reason::Syntax, start..self.pos, message))
    }

    /// The text up to the next `${` or `#{`, and which of the two follows.
    pub(super) fn text(&mut self) -> (String, Option<char>) {
        let mut text = String::new();
        let mut escaped = false;
        let mut chars = self.rest().char_indices().peekable();
        while let Some((at, c)) = chars.next() {
            let marker = matches!(c, '$' | '#') && matches!(chars.peek(), Some((_, '{')));
            if marker && !escaped {
                self.pos += at + 2;
                return (text, Some(c));
            }
            // Of several backslashes before a marker, the last one escapes it.
            if escaped && !marker {
                text.push('\\');
            }
            escaped = c == '\\';
            if !escaped {
                text.push(c);
            }
        }
        if escaped {
            text.push('\\');
        }
        self.pos = self.source.len();
        (text, None)
    }

    /// The next token inside `${…}`, and its offset.
    pub(super) fn next(&mut self) -> Lexed<(Token<'s>, usize)> {
        let rest = self.rest();
        self.pos += rest.len() - rest.trim_start().len();
        let start = self.pos;
        let rest = self.rest();
        let Some(first) = rest.chars().next() else {
            return Ok((Token::End, start));
        };
        let second_is_digit = rest.as_bytes().get(1).is_some_and(u8::is_ascii_digit);
        let token = if first.is_ascii_digit() || (first == '.' && second_is_digit) {
            self.number()
        } else if matches!(first, '"' | '\'') {
            self.string(first)?
        } else if is_name_start(first) {
            let len = rest.find(|c| !is_name_part(c)).unwrap_or(rest.len());
            self.pos += len;
            let word = &rest[..len];
            match KEYWORDS.iter().find(|(keyword, _)| *keyword == word) {
                Some((_, symbol)) => Token::Symbol(symbol),
                None => Token::Name(word),
            }
        } else if let Some(symbol) = SYMBOLS.iter().find(|s| rest.starts_with(**s)) {
            self.pos += symbol.len();
            Token::Symbol(symbol)
        } else {
            self.pos += first.len_utf8();
            return self.error(start, "unexpected character");
        };
        Ok((token, start))
    }

    fn digits(&mut self) -> &'s str {
        let rest = self.rest();
        let len = rest
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(rest.len());
        self.pos += len;
        &rest[..len]
    }

    /// Unlike FEEL, JUEL has numbers such as `5.` and `5.e3`.
    fn number(&mut self) -> Token<'s> {
        let whole = self.digits();
        let fraction = self.rest().starts_with('.').then(|| {
            self.pos += 1;
            self.digits()
        });
        let rest = self.rest();
        let mut exponent = "";
        if rest.starts_with(['e', 'E']) {
            let sign = usize::from(rest[1..].starts_with(['+', '-']));
            if rest[1 + sign..].starts_with(|c: char| c.is_ascii_digit()) {
                self.pos += 1 + sign;
                let digits = self.digits();
                exponent = &rest[..1 + sign + digits.len()];
            }
        }
        if fraction.is_none() && exponent.is_empty() {
            return Token::Integer(whole);
        }
        let or_zero = |digits: &'s str| if digits.is_empty() { "0" } else { digits };
        let whole = or_zero(whole);
        Token::Float(match fraction {
            Some(fraction) => format!("{whole}.{}{exponent}", or_zero(fraction)),
            None => format!("{whole}{exponent}"),
        })
    }

    /// Only `\\` and the escaped quote of the string itself are escapes.
    fn string(&mut self, quote: char) -> Lexed<Token<'s>> {
        let start = self.pos;
        self.pos += 1;
        let mut text = String::new();
        loop {
            let rest = self.rest();
            let Some(end) = rest.find([quote, '\\']) else {
                self.pos = self.source.len();
                return self.error(start, "string is not closed");
            };
            text.push_str(&rest[..end]);
            self.pos += end + 1;
            if rest[end..].starts_with(quote) {
                return Ok(Token::String(text));
            }
            let escape = self.pos - 1;
            match self.rest().chars().next() {
                Some(c) if c == '\\' || c == quote => {
                    text.push(c);
                    self.pos += 1;
                }
                Some(c) => {
                    self.pos += c.len_utf8();
                    return self.error(escape, "JUEL strings do not have this escape");
                }
                None => return self.error(start, "string is not closed"),
            }
        }
    }
}
