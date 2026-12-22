//! Translates a regular expression of XPath and XQuery (F&O §7.6, XML Schema
//! part 2 appendix F) into the syntax of the `regex` crate. What the two do
//! not share is rewritten or refused, so that nothing changes its meaning.
//!
//! Nothing here recurses: groups and classes are counted and limited.

use std::fmt::Write;

use super::{Call, Failure, Flags, no_value};
use crate::limits::LimitExceeded;

/// How deeply groups, and classes subtracted from classes, may be nested.
const MAX_DEPTH: usize = 32;

/// How many characters, ranges and escapes one class in brackets may have,
/// with those of the classes subtracted from it.
const MAX_CLASS_ITEMS: usize = 10_000;

/// With the flag `i`, a class that has to find the other cases of nearly every
/// character costs as much as this many Unicode classes: one for every 65536
/// characters.
const ALL_CHARACTERS: usize = 17;

/// `\s`: XML Schema has only these four.
const SPACE: &str = r"\x{9}\x{A}\x{D}\x{20}";
/// `\w`: everything but punctuation, separators and other characters.
const NOT_WORD: &str = r"\p{P}\p{Z}\p{C}";
/// `\i`: NameStartChar of XML 1.0.
const NAME_START: &str = r":A-Z_a-z\x{C0}-\x{D6}\x{D8}-\x{F6}\x{F8}-\x{2FF}\x{370}-\x{37D}\x{37F}-\x{1FFF}\x{200C}-\x{200D}\x{2070}-\x{218F}\x{2C00}-\x{2FEF}\x{3001}-\x{D7FF}\x{F900}-\x{FDCF}\x{FDF0}-\x{FFFD}\x{10000}-\x{EFFFF}";
/// What `\c`, NameChar, adds to it.
const NAME_REST: &str = r"\-.0-9\x{B7}\x{300}-\x{36F}\x{203F}-\x{2040}";

const CATEGORIES: &str = "L Lu Ll Lt Lm Lo M Mn Mc Me N Nd Nl No P Pc Pd Ps Pe Pi Pf Po \
                          Z Zs Zl Zp S Sm Sc Sk So C Cc Cf Co Cn";

#[derive(Debug)]
pub(super) struct Translated {
    pub(super) regex: String,
    /// The number of capturing groups of the source.
    pub(super) groups: usize,
    /// The number of characters, classes and groups with every bounded
    /// repetition written out.
    pub(super) size: usize,
    /// The number of Unicode classes, with repetitions written out too.
    pub(super) classes: usize,
    /// The work to find the other cases of large sets of characters, in
    /// Unicode classes. It is done once, however often a class is repeated.
    pub(super) folds: usize,
    /// Whether there is a `^` at the start of the pattern or of one of its
    /// alternatives, outside groups.
    pub(super) leading_caret: bool,
    /// Whether there is a `$`, or a `^` anywhere else.
    pub(super) other_anchor: bool,
}

/// The size of a part of a pattern, with repetitions written out.
#[derive(Clone, Copy, Default)]
struct Size {
    atoms: usize,
    /// How many of them are Unicode classes.
    classes: usize,
}

impl Size {
    fn plus(self, other: Self) -> Self {
        Self {
            atoms: self.atoms.saturating_add(other.atoms),
            classes: self.classes.saturating_add(other.classes),
        }
    }

    fn times(self, n: usize) -> Self {
        Self {
            atoms: self.atoms.saturating_mul(n),
            classes: self.classes.saturating_mul(n),
        }
    }
}

/// The size of a group so far, and of its last atom if that can be repeated.
#[derive(Default)]
struct Group {
    size: Size,
    last: Size,
}

impl Group {
    fn add(&mut self, atom: Size) {
        self.size = self.size.plus(self.last);
        self.last = atom;
    }

    fn total(&self) -> Size {
        self.size.plus(self.last)
    }
}

/// The characters of a pattern. Looking ahead takes constant time.
struct Source {
    chars: Vec<char>,
    next: usize,
}

impl Source {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.next).copied()
    }

    /// The character after the one that `peek` gives.
    fn peek_second(&self) -> Option<char> {
        self.chars.get(self.next + 1).copied()
    }

    fn next(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.next += 1;
        Some(c)
    }

    fn next_if(&mut self, accept: impl FnOnce(char) -> bool) -> Option<char> {
        self.peek().filter(|&c| accept(c))?;
        self.next()
    }

    fn eat(&mut self, c: char) -> bool {
        self.next_if(|next| next == c).is_some()
    }
}

/// The items of one level of a class in brackets.
#[derive(Default)]
struct Items {
    text: String,
    count: usize,
    /// Whether with the flag `i` it has a negated or wide escape.
    wide: bool,
}

struct Translator<'a, 'c> {
    call: &'a mut Call<'c>,
    source: Source,
    ignore_case: bool,
    dot_all: bool,
    /// The Unicode classes read so far.
    classes: usize,
    out: Translated,
}

/// What follows a backslash.
enum Escape {
    Char(char),
    /// A class as the inside of brackets, negated or not.
    Class {
        items: String,
        negated: bool,
        /// Whether the flag `i` could change which characters it has.
        cased: bool,
    },
}

/// Translates, capturing only the groups numbered in `captured`, which is
/// sorted.
pub(super) fn translate(
    source: &str,
    flags: Flags,
    captured: &[usize],
    call: &mut Call<'_>,
) -> Result<Translated, Failure> {
    let chars = if flags.free_spacing {
        without_space(source)
    } else {
        source.chars().collect()
    };
    let mut translator = Translator {
        call,
        source: Source { chars, next: 0 },
        ignore_case: flags.ignore_case,
        dot_all: flags.dot_all,
        classes: 0,
        out: Translated {
            regex: String::new(),
            groups: 0,
            size: 0,
            classes: 0,
            folds: 0,
            leading_caret: false,
            other_anchor: false,
        },
    };
    translator.run(captured)?;
    Ok(translator.out)
}

/// The flag `x`: white space is removed, except inside classes.
fn without_space(source: &str) -> Vec<char> {
    let mut depth = 0usize;
    let mut escaped = false;
    let keep = |c: &char| {
        if depth == 0 && matches!(c, '\t' | '\n' | '\r' | ' ') {
            return false;
        }
        match c {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            '[' => depth += 1,
            ']' => depth = depth.saturating_sub(1),
            _ => {}
        }
        true
    };
    source.chars().filter(keep).collect()
}

fn invalid() -> Failure {
    no_value("cannot read this pattern")
}

/// Writes a character so that it has no special meaning.
fn literal(out: &mut String, c: char) {
    // Writing to a string cannot fail.
    let _ = write!(out, r"\x{{{:X}}}", u32::from(c));
}

impl Translator<'_, '_> {
    fn run(&mut self, captured: &[usize]) -> Result<(), Failure> {
        let mut outer = Vec::new();
        let mut group = Group::default();
        // Whether a quantifier may follow.
        let mut atom = false;
        // Whether this is the start of the pattern or of an alternative of it.
        let mut start = true;
        while let Some(c) = self.source.next() {
            let leading = std::mem::replace(&mut start, c == '|' && outer.is_empty());
            match c {
                '(' => {
                    let capturing = !self.source.eat('?');
                    if !capturing && !self.source.eat(':') {
                        return Err(invalid());
                    }
                    if capturing {
                        self.out.groups += 1;
                    }
                    let kept = capturing && captured.binary_search(&self.out.groups).is_ok();
                    self.out.regex.push_str(if kept { "(" } else { "(?:" });
                    if outer.len() == MAX_DEPTH {
                        return Err(LimitExceeded::RegexSize.into());
                    }
                    outer.push(std::mem::take(&mut group));
                    atom = false;
                }
                ')' => {
                    let own = Size {
                        atoms: 1,
                        classes: 0,
                    };
                    let size = group.total().plus(own);
                    group = outer.pop().ok_or_else(invalid)?;
                    group.add(size);
                    self.out.regex.push(c);
                    atom = true;
                }
                '|' | '^' | '$' => {
                    self.out.leading_caret |= c == '^' && leading;
                    self.out.other_anchor |= c == '$' || c == '^' && !leading;
                    group.add(Size {
                        atoms: 1,
                        classes: 0,
                    });
                    self.out.regex.push(c);
                    atom = false;
                }
                '?' | '*' | '+' | '{' => {
                    if !atom {
                        return Err(invalid());
                    }
                    self.out.regex.push(c);
                    if c == '{' {
                        let times = self.bounds()?;
                        group.last = group.last.times(times.max(1));
                    }
                    if self.source.eat('?') {
                        self.out.regex.push('?');
                    }
                    atom = false;
                }
                '}' | ']' => return Err(invalid()),
                _ => {
                    let before = self.classes;
                    let mut atoms = 1;
                    // Category escapes ignore the flag `i`, and the other
                    // escapes and `.` have both cases of each character or
                    // neither. Finding that out again takes long.
                    let (open, close) = if self.ignore_case {
                        ("(?-i:", ")")
                    } else {
                        ("", "")
                    };
                    match c {
                        // Without the flag `s`, neither line break of XML.
                        '.' if self.dot_all => self.out.regex.push(c),
                        '.' => {
                            let out = &mut self.out.regex;
                            let _ = write!(out, r"{open}[^\x{{A}}\x{{D}}]{close}");
                        }
                        '[' => atoms = self.class()?,
                        '\\' => match self.escape()? {
                            Escape::Char(c) => literal(&mut self.out.regex, c),
                            Escape::Class { items, negated, .. } => {
                                let not = if negated { "^" } else { "" };
                                let out = &mut self.out.regex;
                                let _ = write!(out, "{open}[{not}{items}]{close}");
                            }
                        },
                        c => literal(&mut self.out.regex, c),
                    }
                    group.add(Size {
                        atoms,
                        classes: self.classes - before,
                    });
                    atom = true;
                }
            }
        }
        if !outer.is_empty() {
            return Err(invalid());
        }
        let total = group.total();
        self.out.size = total.atoms;
        self.out.classes = total.classes;
        Ok(())
    }

    /// The rest of `{n}`, `{n,}` or `{n,m}`, and the number of copies.
    fn bounds(&mut self) -> Result<usize, Failure> {
        let min = self.number()?.ok_or_else(invalid)?;
        let mut max = None;
        let comma = self.source.eat(',');
        if comma {
            max = self.number()?;
        }
        if !self.source.eat('}') || max.is_some_and(|max| max < min) {
            return Err(invalid());
        }
        let _ = write!(self.out.regex, "{min}");
        if comma {
            self.out.regex.push(',');
        }
        if let Some(max) = max {
            let _ = write!(self.out.regex, "{max}");
        }
        self.out.regex.push('}');
        Ok(max.unwrap_or(min) as usize)
    }

    fn number(&mut self) -> Result<Option<u32>, Failure> {
        let mut number = None;
        while let Some(digit) = self.source.next_if(|c| c.is_ascii_digit()) {
            let digit = u32::from(digit) - u32::from('0');
            number = Some(
                number
                    .unwrap_or(0u32)
                    .checked_mul(10)
                    .and_then(|n| n.checked_add(digit))
                    .ok_or(LimitExceeded::RegexSize)?,
            );
        }
        Ok(number)
    }

    /// The rest of a class in brackets, with the classes that are subtracted
    /// from it: `[a-z-[aeiou]]`. Returns the number of items.
    fn class(&mut self) -> Result<usize, Failure> {
        let mut levels = Vec::new();
        let mut count = 0;
        loop {
            let negated = self.source.eat('^');
            let (items, subtracts) = self.items(MAX_CLASS_ITEMS - count)?;
            count += items.count;
            levels.push((negated, items));
            if !subtracts {
                break;
            }
            if levels.len() > MAX_DEPTH {
                return Err(LimitExceeded::RegexSize.into());
            }
        }
        // A subtracted class ends its class.
        for _ in 1..levels.len() {
            if !self.source.eat(']') {
                return Err(invalid());
            }
        }
        // With the flag `i`, each level around a large set of characters
        // looks for their other cases again.
        let large = |(negated, items): &(bool, Items)| items.wide || *negated && levels.len() > 1;
        if self.ignore_case && levels.iter().any(large) {
            self.out.folds += ALL_CHARACTERS * levels.len();
        }
        let last = levels.len() - 1;
        for (i, (negated, items)) in levels.iter().enumerate() {
            let open = if *negated { "[^" } else { "[" };
            let text = &items.text;
            if i < last {
                let _ = write!(self.out.regex, "[{open}{text}]--");
            } else {
                let _ = write!(self.out.regex, "{open}{text}]");
            }
        }
        self.out.regex.extend(std::iter::repeat_n(']', last));
        Ok(count)
    }

    /// At most `room` characters, ranges and escapes of a class up to its
    /// `]`, or up to the `-[` of a subtraction, which is then told.
    fn items(&mut self, room: usize) -> Result<(Items, bool), Failure> {
        let mut items = Items::default();
        loop {
            let c = self.source.next().ok_or_else(invalid)?;
            match c {
                ']' if items.count > 0 => return Ok((items, false)),
                '-' if items.count > 0 && self.source.eat('[') => return Ok((items, true)),
                _ => {}
            }
            if items.count == room {
                return Err(LimitExceeded::RegexSize.into());
            }
            items.count += 1;
            let start = match c {
                // Otherwise `-` is a character only at the start or the end.
                '-' if items.count == 1 || self.source.peek() == Some(']') => {
                    literal(&mut items.text, c);
                    continue;
                }
                '[' | ']' | '-' => return Err(invalid()),
                '\\' => match self.escape()? {
                    Escape::Char(c) => c,
                    Escape::Class {
                        items: class,
                        negated,
                        cased,
                    } => {
                        if cased && self.ignore_case {
                            return Err(no_value(
                                "cannot combine the flag `i` with this class in brackets",
                            ));
                        }
                        // `\S`, `\D`, `\w` and `\W`: all but a few, or the
                        // many characters that are not in words.
                        if self.ignore_case && (negated || class == NOT_WORD) {
                            items.wide = true;
                            self.out.folds += ALL_CHARACTERS;
                        }
                        if negated {
                            let _ = write!(items.text, "[^{class}]");
                        } else {
                            items.text.push_str(&class);
                        }
                        continue;
                    }
                },
                c => c,
            };
            literal(&mut items.text, start);
            // A `-` before `]` or `[` does not make a range.
            if self.source.peek() != Some('-')
                || matches!(self.source.peek_second(), None | Some(']' | '['))
            {
                continue;
            }
            self.source.next();
            let end = match self.source.next() {
                Some('\\') => match self.escape()? {
                    Escape::Char(c) => c,
                    Escape::Class { .. } => return Err(invalid()),
                },
                Some('-') | None => return Err(invalid()),
                Some(c) => c,
            };
            if end < start {
                return Err(invalid());
            }
            items.text.push('-');
            literal(&mut items.text, end);
            // Finding the other cases of a wide range takes milliseconds: it
            // counts like one class for every 65536 characters.
            let width = u32::from(end) - u32::from(start);
            if self.ignore_case && width > 256 {
                items.wide = true;
                self.out.folds += (width >> 16) as usize + 1;
            }
        }
    }

    /// Reads an escape. The text of a class is much longer than its escape, so
    /// it is paid for here, before it is collected.
    fn escape(&mut self) -> Result<Escape, Failure> {
        let escape = self.read_escape()?;
        if let Escape::Class { items, .. } = &escape {
            self.call.pay(items.len())?;
        }
        Ok(escape)
    }

    fn read_escape(&mut self) -> Result<Escape, Failure> {
        let c = self.source.next().ok_or_else(invalid)?;
        let negated = c.is_ascii_uppercase();
        let class = |items: String, cased| Escape::Class {
            items,
            negated,
            cased,
        };
        Ok(match c {
            'n' => Escape::Char('\n'),
            'r' => Escape::Char('\r'),
            't' => Escape::Char('\t'),
            '\\' | '|' | '.' | '?' | '*' | '+' | '{' | '}' | '(' | ')' | '[' | ']' | '-' | '^'
            | '$' => Escape::Char(c),
            's' | 'S' => class(SPACE.to_owned(), false),
            'd' | 'D' => {
                self.classes += 1;
                class(r"\p{Nd}".to_owned(), false)
            }
            'w' | 'W' => {
                self.classes += 1;
                // `\w` is the one that is negated here.
                Escape::Class {
                    items: NOT_WORD.to_owned(),
                    negated: !negated,
                    cased: false,
                }
            }
            'i' | 'I' => {
                self.classes += 1;
                class(NAME_START.to_owned(), true)
            }
            'c' | 'C' => {
                self.classes += 1;
                class(format!("{NAME_START}{NAME_REST}"), true)
            }
            'p' | 'P' => {
                self.classes += 1;
                class(self.category()?, true)
            }
            '1'..='9' => return Err(no_value("does not support back-references")),
            _ => return Err(invalid()),
        })
    }

    /// The `{…}` of `\p`. Blocks such as `IsGreek` are not supported.
    fn category(&mut self) -> Result<String, Failure> {
        if self.source.next() != Some('{') {
            return Err(invalid());
        }
        let mut name = String::new();
        loop {
            match self.source.next() {
                Some('}') => break,
                Some(c) if c.is_ascii_alphanumeric() || c == '-' => name.push(c),
                _ => return Err(invalid()),
            }
            if name.len() > 2 && name.starts_with("Is") {
                return Err(no_value("does not support Unicode blocks"));
            }
        }
        if !CATEGORIES.split_whitespace().any(|known| known == name) {
            return Err(invalid());
        }
        Ok(format!(r"\p{{{name}}}"))
    }
}
