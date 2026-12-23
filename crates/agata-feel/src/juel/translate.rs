//! Writes a JUEL tree as FEEL text (the table of ADR-0039).

use super::parser::{Level, Node, Part, Selector};
use crate::names::identifier_len;
use crate::quote::is_unsafe_char;

/// The text is longer than allowed.
#[derive(Debug)]
pub(super) struct TooLong;

type Written = Result<(), TooLong>;

/// How tight FEEL binds an expression. An operand that binds weaker than its
/// place needs gets parentheses.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Binding {
    If,
    Or,
    And,
    /// `=`, `<` and `in`, which cannot be chained in FEEL.
    Comparison,
    Additive,
    Multiplicative,
    Negation,
    Value,
}

impl From<Level> for Binding {
    fn from(level: Level) -> Self {
        match level {
            Level::Or => Self::Or,
            Level::And => Self::And,
            Level::Equality | Level::Comparison => Self::Comparison,
            Level::Additive => Self::Additive,
            Level::Multiplicative => Self::Multiplicative,
        }
    }
}

impl Binding {
    fn of(node: &Node) -> Self {
        match node {
            Node::Choice(_) => Self::If,
            Node::Chain(level, ..) => (*level).into(),
            Node::Empty(_) => Self::Comparison,
            Node::Negate(_) => Self::Negation,
            _ => Self::Value,
        }
    }

    /// For the right side of an operator that is left-associative.
    fn tighter(self) -> Self {
        match self {
            Self::If => Self::Or,
            Self::Or => Self::And,
            Self::And => Self::Comparison,
            Self::Comparison => Self::Additive,
            Self::Additive => Self::Multiplicative,
            Self::Multiplicative => Self::Negation,
            Self::Negation | Self::Value => Self::Value,
        }
    }
}

/// FEEL text for `parts`, of at most `max` bytes.
pub(super) fn feel(parts: &[Part], max: usize) -> Result<String, TooLong> {
    let mut writer = Writer {
        out: String::new(),
        max,
    };
    match parts {
        [] => writer.string("")?,
        [Part::Text(text)] => writer.string(text)?,
        [Part::Value(node)] => writer.node(node, Binding::If)?,
        parts => writer.joined(parts)?,
    }
    Ok(writer.out)
}

struct Writer {
    out: String,
    max: usize,
}

impl Writer {
    fn push(&mut self, text: &str) -> Written {
        if self.out.len() + text.len() > self.max {
            return Err(TooLong);
        }
        self.out.push_str(text);
        Ok(())
    }

    /// `null` in the list counts as empty, as in JUEL.
    fn joined(&mut self, parts: &[Part]) -> Written {
        self.push("string join([")?;
        for (i, part) in parts.iter().enumerate() {
            if i > 0 {
                self.push(", ")?;
            }
            match part {
                Part::Text(text) => self.string(text)?,
                Part::Value(node) => {
                    self.push("string(")?;
                    self.node(node, Binding::If)?;
                    self.push(")")?;
                }
            }
        }
        self.push("])")
    }

    fn node(&mut self, node: &Node, place: Binding) -> Written {
        if Binding::of(node) < place {
            self.push("(")?;
            self.bare(node)?;
            return self.push(")");
        }
        self.bare(node)
    }

    fn bare(&mut self, node: &Node) -> Written {
        match node {
            Node::Null => self.push("null"),
            Node::Boolean(value) => self.push(if *value { "true" } else { "false" }),
            Node::Integer(n) => self.push(&n.to_string()),
            Node::Float(digits) => self.push(digits),
            Node::String(text) => self.string(text),
            Node::Variable(name) => self.name(name),
            Node::Now => self.push("now()"),
            Node::Path(base, selectors) => self.path(base, selectors),
            Node::Not(operand) => {
                self.push("not(")?;
                self.node(operand, Binding::If)?;
                self.push(")")
            }
            Node::Negate(operand) => {
                self.push("-")?;
                self.node(operand, Binding::Negation)
            }
            Node::Empty(operand) => {
                self.node(operand, Binding::Additive)?;
                self.push(" in [null, \"\", [], {}]")
            }
            Node::Chain(level, first, rest) => self.chain((*level).into(), first, rest),
            Node::Choice(parts) => {
                self.push("if ")?;
                self.node(&parts.0, Binding::If)?;
                self.push(" then ")?;
                self.node(&parts.1, Binding::If)?;
                self.push(" else ")?;
                self.node(&parts.2, Binding::If)
            }
        }
    }

    fn chain(&mut self, binding: Binding, first: &Node, rest: &[(&str, Node)]) -> Written {
        // FEEL has no `a = b = c`, so JUEL's becomes `(a = b) = c`.
        let single = binding == Binding::Comparison;
        if single {
            for _ in 1..rest.len() {
                self.push("(")?;
            }
        }
        self.node(first, if single { binding.tighter() } else { binding })?;
        for (i, (operator, operand)) in rest.iter().enumerate() {
            if single && i > 0 {
                self.push(")")?;
            }
            self.push(" ")?;
            self.push(match *operator {
                "||" => "or",
                "&&" => "and",
                "==" => "=",
                same => same,
            })?;
            self.push(" ")?;
            self.node(operand, binding.tighter())?;
        }
        Ok(())
    }

    fn path(&mut self, base: &Node, selectors: &[Selector]) -> Written {
        for selector in selectors {
            if matches!(selector, Selector::Text(_)) {
                self.push("get value(")?;
            }
        }
        if matches!(base, Node::Integer(_) | Node::Float(_)) {
            self.push("(")?;
            self.bare(base)?;
            self.push(")")?;
        } else {
            self.node(base, Binding::Value)?;
        }
        for selector in selectors {
            match selector {
                Selector::Key(key) => {
                    self.push(".")?;
                    self.name(key)?;
                }
                Selector::Text(key) => {
                    self.push(", ")?;
                    self.string(key)?;
                    self.push(")")?;
                }
                // JUEL counts from 0 and FEEL from 1.
                Selector::Index(index) => self.push(&format!("[{}]", index.saturating_add(1)))?,
            }
        }
        Ok(())
    }

    /// JUEL allows letters in names that need backquotes in FEEL, but no
    /// backquote itself.
    fn name(&mut self, name: &str) -> Written {
        if identifier_len(name) == name.len() {
            return self.push(name);
        }
        self.push("`")?;
        self.push(name)?;
        self.push("`")
    }

    fn string(&mut self, text: &str) -> Written {
        self.push("\"")?;
        let mut buffer = [0; 4];
        for c in text.chars() {
            match c {
                '"' => self.push("\\\"")?,
                '\\' => self.push("\\\\")?,
                '\n' => self.push("\\n")?,
                '\r' => self.push("\\r")?,
                '\t' => self.push("\\t")?,
                // They would be invisible where the text is shown.
                c if is_unsafe_char(c) && u32::from(c) > 0xFFFF => {
                    self.push(&format!("\\U{:06X}", u32::from(c)))?;
                }
                c if is_unsafe_char(c) => self.push(&format!("\\u{:04X}", u32::from(c)))?,
                c => self.push(c.encode_utf8(&mut buffer))?,
            }
        }
        self.push("\"")
    }
}
