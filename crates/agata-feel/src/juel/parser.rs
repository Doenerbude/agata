//! Recursive-descent parser with the grammar of Camunda 7 (`Parser.java` of its
//! JUEL). Its recursion is bounded by `Limits::max_nesting` (ADR-0037).
//!
//! It also finds everything that ADR-0039 does not translate, so each tree has
//! a FEEL text.

use std::ops::Range;

use super::lexer::{Lexer, Token};
use super::{Reason, Untranslated};
use crate::limits::Limits;
use crate::parser::RESERVED;
use crate::quote::{is_unsafe_char, quote_name};

/// A part of an expression source.
#[derive(Debug)]
pub(super) enum Part {
    Text(String),
    /// `${…}` or `#{…}`
    Value(Node),
}

/// Parentheses leave no trace. Operator and path chains are flat, so they add
/// no height.
#[derive(Debug)]
pub(super) enum Node {
    Null,
    Boolean(bool),
    Integer(i64),
    /// The digits, in a form that FEEL reads too.
    Float(String),
    String(String),
    Variable(String),
    /// `now()`
    Now,
    /// A base and at least one selector, left to right.
    Path(Box<Node>, Vec<Selector>),
    Not(Box<Node>),
    Negate(Box<Node>),
    Empty(Box<Node>),
    /// Operators of one precedence level, left to right.
    Chain(Level, Box<Node>, Vec<(&'static str, Node)>),
    Choice(Box<(Node, Node, Node)>),
}

#[derive(Debug)]
pub(super) enum Selector {
    /// `.key`
    Key(String),
    /// `['key']`
    Text(String),
    /// `[0]`, from 0
    Index(u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Level {
    Or,
    And,
    Equality,
    Comparison,
    Additive,
    Multiplicative,
}

impl Level {
    fn operators(self) -> &'static [&'static str] {
        match self {
            Self::Or => &["||"],
            Self::And => &["&&"],
            Self::Equality => &["==", "!="],
            Self::Comparison => &["<", "<=", ">", ">="],
            Self::Additive => &["+", "-"],
            Self::Multiplicative => &["*", "/", "%"],
        }
    }

    /// The level whose operators bind tighter.
    fn tighter(self) -> Option<Self> {
        Some(match self {
            Self::Or => Self::And,
            Self::And => Self::Equality,
            Self::Equality => Self::Comparison,
            Self::Comparison => Self::Additive,
            Self::Additive => Self::Multiplicative,
            Self::Multiplicative => return None,
        })
    }
}

impl Node {
    /// Whether `+` next to it can only add numbers (ADR-0039).
    fn is_numeric(&self) -> bool {
        matches!(
            self,
            Self::Integer(_)
                | Self::Float(_)
                | Self::Negate(_)
                | Self::Chain(Level::Additive | Level::Multiplicative, ..)
        )
    }
}

/// Names that Camunda 7 resolves before the variables.
const ENGINE_OBJECTS: &[&str] = &[
    "execution",
    "task",
    "externalTask",
    "caseExecution",
    "authenticatedUserId",
];

type Parsed<T = Node> = Result<T, Untranslated>;

pub(super) fn parse(source: &str, limits: &Limits) -> Parsed<Vec<Part>> {
    if source.len() > limits.max_source_len {
        let message = format!(
            "the expression is longer than {} bytes",
            limits.max_source_len
        );
        return Err(Untranslated::new(Reason::Limit, 0..source.len(), message));
    }
    let mut parser = Parser {
        lexer: Lexer::new(source),
        token: Token::End,
        start: 0,
        previous_end: 0,
        depth: 0,
        max_depth: limits.max_nesting,
    };
    let mut parts = Vec::new();
    let mut first_marker = None;
    loop {
        let (text, marker) = parser.lexer.text();
        if !text.is_empty() {
            parts.push(Part::Text(text));
        }
        let Some(marker) = marker else {
            return Ok(parts);
        };
        if *first_marker.get_or_insert(marker) != marker {
            let end = parser.lexer.position();
            let message = "an expression cannot mix `${` and `#{`";
            return Err(Untranslated::new(Reason::Syntax, end - 2..end, message));
        }
        parser.advance()?;
        parts.push(Part::Value(parser.expression()?));
        // The text goes on right after the `}`: nothing is read ahead.
        if !parser.at("}") {
            return Err(parser.unexpected("`}`"));
        }
    }
}

struct Parser<'s> {
    lexer: Lexer<'s>,
    /// The next token, not yet consumed.
    token: Token<'s>,
    start: usize,
    /// End of the last consumed token.
    previous_end: usize,
    depth: u32,
    max_depth: u32,
}

impl<'s> Parser<'s> {
    /// Consumes the current token and returns it.
    fn advance(&mut self) -> Parsed<Token<'s>> {
        self.previous_end = self.lexer.position();
        let (token, start) = self.lexer.next()?;
        self.start = start;
        Ok(std::mem::replace(&mut self.token, token))
    }

    fn at(&self, symbol: &str) -> bool {
        matches!(self.token, Token::Symbol(s) if s == symbol)
    }

    fn eat(&mut self, symbol: &str) -> Parsed<bool> {
        let found = self.at(symbol);
        if found {
            self.advance()?;
        }
        Ok(found)
    }

    fn expect(&mut self, symbol: &str) -> Parsed<()> {
        if self.eat(symbol)? {
            return Ok(());
        }
        Err(self.unexpected(&format!("`{symbol}`")))
    }

    /// The span of the current token.
    fn span(&self) -> Range<usize> {
        self.start..self.lexer.position()
    }

    fn unexpected(&self, expected: &str) -> Untranslated {
        let found = match self.token {
            Token::End => "the expression ends here".to_owned(),
            Token::Symbol(s) => format!("found `{s}`"),
            Token::Name(_) => "found a name".to_owned(),
            Token::Integer(_) | Token::Float(_) => "found a number".to_owned(),
            Token::String(_) => "found a string".to_owned(),
        };
        let message = format!("expected {expected}, but {found}");
        Untranslated::new(Reason::Syntax, self.span(), message)
    }

    /// Runs `parse` one level deeper.
    fn nested(&mut self, parse: impl FnOnce(&mut Self) -> Parsed) -> Parsed {
        if self.depth >= self.max_depth {
            let message = format!(
                "the expression is nested more than {} levels",
                self.max_depth
            );
            return Err(Untranslated::new(Reason::Limit, self.span(), message));
        }
        self.depth += 1;
        let result = parse(self);
        self.depth -= 1;
        result
    }

    fn expression(&mut self) -> Parsed {
        self.nested(|p| {
            let condition = p.chain(Level::Or)?;
            if !p.eat("?")? {
                return Ok(condition);
            }
            let then = p.expression()?;
            p.expect(":")?;
            let otherwise = p.expression()?;
            Ok(Node::Choice(Box::new((condition, then, otherwise))))
        })
    }

    fn operand(&mut self, level: Level) -> Parsed {
        match level.tighter() {
            Some(level) => self.chain(level),
            None => self.unary(),
        }
    }

    fn chain(&mut self, level: Level) -> Parsed {
        let first = self.operand(level)?;
        let mut rest = Vec::new();
        while let Token::Symbol(operator) = self.token
            && level.operators().contains(&operator)
        {
            let span = self.span();
            if operator == "%" {
                let message = "`%` and `mod` are not translated: the sign of the result differs for negative numbers";
                return Err(Untranslated::new(Reason::Remainder, span, message));
            }
            self.advance()?;
            let operand = self.operand(level)?;
            // From the second `+` on, the left side is a sum.
            let numeric = !rest.is_empty() || first.is_numeric() || operand.is_numeric();
            if operator == "+" && !numeric {
                let message = "`+` is translated only if one side is a number or a calculation, as in `a + 1`: in FEEL it would join two strings";
                return Err(Untranslated::new(Reason::Addition, span, message));
            }
            rest.push((operator, operand));
        }
        if rest.is_empty() {
            return Ok(first);
        }
        Ok(Node::Chain(level, Box::new(first), rest))
    }

    fn unary(&mut self) -> Parsed {
        let kind = match self.token {
            Token::Symbol("!") => Node::Not,
            Token::Symbol("-") => Node::Negate,
            Token::Symbol("empty") => Node::Empty,
            _ => return self.path(),
        };
        self.advance()?;
        Ok(kind(Box::new(self.nested(Self::unary)?)))
    }

    fn path(&mut self) -> Parsed {
        let base = self.primary()?;
        let mut selectors = Vec::new();
        loop {
            let start = self.start;
            if self.eat(".")? {
                let span = self.span();
                let Token::Name(name) = self.token else {
                    return Err(self.unexpected("a name"));
                };
                self.advance()?;
                if self.at("(") {
                    return Err(method_call(name, span));
                }
                selectors.push(Selector::Key(checked_name(name, span)?));
            } else if self.eat("[")? {
                selectors.push(self.index()?);
                if self.at("(") {
                    return Err(method_call("[…]", start..self.previous_end));
                }
            } else {
                break;
            }
        }
        if selectors.is_empty() {
            return Ok(base);
        }
        Ok(Node::Path(Box::new(base), selectors))
    }

    /// From after `[` to `]`.
    fn index(&mut self) -> Parsed<Selector> {
        let start = self.start;
        let index = self.expression()?;
        let span = start..self.previous_end;
        self.expect("]")?;
        match index {
            Node::String(key) => Ok(Selector::Text(key)),
            // A literal has no sign. Java keeps the lower 32 bits of a larger
            // position, so `a[4294967296]` would be the first element.
            Node::Integer(index) => match i32::try_from(index) {
                Ok(index) => Ok(Selector::Index(index.unsigned_abs())),
                Err(_) => {
                    let message = "JUEL has no position beyond 32 bits";
                    Err(Untranslated::new(Reason::Number, span, message))
                }
            },
            _ => {
                let message = "only a string or a whole number is translated in `[…]`: FEEL counts positions from 1";
                Err(Untranslated::new(Reason::ComputedIndex, span, message))
            }
        }
    }

    fn primary(&mut self) -> Parsed {
        let span = self.span();
        let node = match &mut self.token {
            Token::Name(name) => {
                let name = *name;
                return self.name(name, span);
            }
            Token::Symbol("(") => {
                self.advance()?;
                let inner = self.expression()?;
                self.expect(")")?;
                return Ok(inner);
            }
            Token::Symbol("null") => Node::Null,
            Token::Symbol("true") => Node::Boolean(true),
            Token::Symbol("false") => Node::Boolean(false),
            Token::String(text) => Node::String(std::mem::take(text)),
            Token::Integer(digits) => match digits.parse() {
                Ok(n) => Node::Integer(n),
                Err(_) => {
                    let message = "JUEL has no whole number beyond 64 bits";
                    return Err(Untranslated::new(Reason::Number, span, message));
                }
            },
            Token::Float(digits) => {
                if !fits_a_double(digits) {
                    let message = "JUEL reads this number as infinite or as 0";
                    return Err(Untranslated::new(Reason::Number, span, message));
                }
                Node::Float(std::mem::take(digits))
            }
            _ => return Err(self.unexpected("a value")),
        };
        self.advance()?;
        Ok(node)
    }

    /// A variable, or the call of a function.
    fn name(&mut self, name: &str, mut span: Range<usize>) -> Parsed {
        self.advance()?;
        let mut function = name.to_owned();
        if self.at(":")
            && let Some((local, end)) = self.function_after_colon()
        {
            // `prefix:name(`
            function = format!("{name}:{local}");
            span.end = end;
        } else if !self.at("(") {
            if ENGINE_OBJECTS.contains(&name) {
                let message = format!("`{name}` is an object of Camunda 7, not a variable");
                return Err(Untranslated::new(Reason::EngineObject, span, message));
            }
            return Ok(Node::Variable(checked_name(name, span)?));
        } else if name == "now" {
            self.advance()?;
            if self.eat(")")? {
                return Ok(Node::Now);
            }
        }
        let message = format!(
            "the function `{}` is not translated, only `now()` is",
            quote_name(&function)
        );
        Err(Untranslated::new(Reason::Function, span, message))
    }

    /// The name of a function whose prefix stands before the current `:`, and
    /// the end of that name. Reads nothing.
    fn function_after_colon(&self) -> Option<(&'s str, usize)> {
        let mut ahead = self.lexer.clone();
        let Ok((Token::Name(name), _)) = ahead.next() else {
            return None;
        };
        let end = ahead.position();
        matches!(ahead.next(), Ok((Token::Symbol("("), _))).then_some((name, end))
    }
}

fn method_call(name: &str, span: Range<usize>) -> Untranslated {
    let message = format!(
        "the call of the method `{}` is not translated: FEEL has no Java objects",
        quote_name(name)
    );
    Untranslated::new(Reason::MethodCall, span, message)
}

/// `name`, unless ADR-0039 does not translate it.
fn checked_name(name: &str, span: Range<usize>) -> Parsed<String> {
    let why = if RESERVED.contains(&name) {
        "is a keyword in FEEL"
    } else if name.contains('$') {
        "contains `$`"
    } else if name.contains(is_unsafe_char) {
        "contains an invisible character"
    } else {
        return Ok(name.to_owned());
    };
    let message = format!(
        "the name `{}` is not translated: it {why}",
        quote_name(name)
    );
    Err(Untranslated::new(Reason::Name, span, message))
}

fn fits_a_double(digits: &str) -> bool {
    let mantissa = digits.split(['e', 'E']).next().unwrap_or(digits);
    let is_zero = !mantissa.contains(|c: char| matches!(c, '1'..='9'));
    digits
        .parse::<f64>()
        .is_ok_and(|n| n.is_finite() && (n != 0.0 || is_zero))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The tree with all its parentheses.
    fn show(node: &Node) -> String {
        match node {
            Node::Path(base, selectors) => selectors.iter().fold(show(base), |base, s| match s {
                Selector::Key(key) => format!("{base}.{key}"),
                Selector::Text(key) => format!("{base}[{key:?}]"),
                Selector::Index(index) => format!("{base}[{index}]"),
            }),
            Node::Not(a) => format!("(! {})", show(a)),
            Node::Negate(a) => format!("(- {})", show(a)),
            Node::Empty(a) => format!("(empty {})", show(a)),
            Node::Chain(_, first, rest) => rest.iter().fold(show(first), |left, (op, right)| {
                format!("({left} {op} {})", show(right))
            }),
            Node::Choice(parts) => {
                let (a, b, c) = &**parts;
                format!("({} ? {} : {})", show(a), show(b), show(c))
            }
            Node::Null => "null".into(),
            Node::Boolean(b) => b.to_string(),
            Node::Integer(n) => n.to_string(),
            Node::Float(digits) => digits.clone(),
            Node::String(text) => format!("{text:?}"),
            Node::Variable(name) => name.clone(),
            Node::Now => "now()".into(),
        }
    }

    fn parts(source: &str) -> Vec<String> {
        parse(source, &Limits::default())
            .unwrap_or_else(|e| panic!("{source}: {e:?}"))
            .iter()
            .map(|part| match part {
                Part::Text(text) => format!("{text:?}"),
                Part::Value(node) => show(node),
            })
            .collect()
    }

    #[track_caller]
    fn tree(source: &str, expected: &str) {
        assert_eq!(parts(&format!("${{{source}}}")), [expected], "{source}");
    }

    #[test]
    fn precedence_and_associativity() {
        tree("a - 1 - b", "((a - 1) - b)");
        tree("a - (1 - b)", "(a - (1 - b))");
        tree("a - b * c / 2", "(a - ((b * c) / 2))");
        tree("!a == b", "((! a) == b)");
        tree("-a * b", "((- a) * b)");
        tree("empty a + 1", "((empty a) + 1)");
        tree("empty a.b[0]", "(empty a.b[0])");
        tree("!empty a", "(! (empty a))");
        tree("a == b == c", "((a == b) == c)");
        tree("a == b < c", "(a == (b < c))");
        tree("a < b < c", "((a < b) < c)");
        tree("a || b && c || d", "((a || (b && c)) || d)");
        tree("a ? b : c ? d : e", "(a ? b : (c ? d : e))");
        tree("a ? b ? 1 : 2 : 3", "(a ? (b ? 1 : 2) : 3)");
        tree("a || b ? c : d", "((a || b) ? c : d)");
    }

    #[test]
    fn words_are_operators() {
        tree("a and b or not c", "((a && b) || (! c))");
        tree("a eq b ne c", "((a == b) != c)");
        tree("a lt 1 and b le 2", "((a < 1) && (b <= 2))");
        tree("a gt 1 and b ge 2", "((a > 1) && (b >= 2))");
        tree("a div 2", "(a / 2)");
        tree("android", "android");
    }

    #[test]
    fn literals() {
        tree("null", "null");
        tree("true", "true");
        for (source, expected) in [
            ("007", "7"),
            ("9223372036854775807", "9223372036854775807"),
            ("5.", "5.0"),
            (".5", "0.5"),
            ("5.e3", "5.0e3"),
            ("5E-3", "5E-3"),
            ("0e999", "0e999"),
        ] {
            tree(source, expected);
        }
        tree(r#"'a"b\'c\\n'"#, r#""a\"b'c\\n""#);
        tree(r#""a'b\"}""#, r#""a'b\"}""#);
    }

    #[test]
    fn paths() {
        tree("a.b['c d'][0]", r#"a.b["c d"][0]"#);
        tree("a[(0)]", "a[0]");
        tree("(a ? b : c).d", "(a ? b : c).d");
        tree("a . b [ 0 ]", "a.b[0]");
        tree("now()", "now()");
        tree("now", "now");
        tree("a ? b:c", "(a ? b : c)");
    }

    #[test]
    fn text_around_expressions() {
        assert_eq!(parts(""), [""; 0]);
        assert_eq!(parts("Order ${id}!"), [r#""Order ""#, "id", r#""!""#]);
        assert_eq!(parts("#{a}#{b}"), ["a", "b"]);
        assert_eq!(parts("${'}'}"), [r#""}""#]);
        assert_eq!(parts(r"\${a} \#{b}"), [r#""${a} #{b}""#]);
        assert_eq!(parts(r"\\${a}"), [r#""\\${a}""#]);
        assert_eq!(parts(r"C:\a $5 \$5 #\"), [r#""C:\\a $5 \\$5 #\\""#]);
    }

    /// Each construct that is not translated, with its position.
    #[test]
    fn constructs_that_are_not_translated() {
        for (source, reason, part) in [
            ("${payments.charge(order)}", Reason::MethodCall, "charge"),
            ("${list['size']()}", Reason::MethodCall, "['size']"),
            ("${execution}", Reason::EngineObject, "execution"),
            ("${1 + task.id}", Reason::EngineObject, "task"),
            ("${externalTask.id}", Reason::EngineObject, "externalTask"),
            ("${caseExecution.id}", Reason::EngineObject, "caseExecution"),
            (
                "${authenticatedUserId}",
                Reason::EngineObject,
                "authenticatedUserId",
            ),
            ("${dateTime().x}", Reason::Function, "dateTime"),
            ("${currentUser()}", Reason::Function, "currentUser"),
            (
                "${currentUserGroups()}",
                Reason::Function,
                "currentUserGroups",
            ),
            ("${S(a)}", Reason::Function, "S"),
            ("${XML(a)}", Reason::Function, "XML"),
            ("${JSON(a)}", Reason::Function, "JSON"),
            ("${now(1)}", Reason::Function, "now"),
            ("${fn:trim(a)}", Reason::Function, "fn:trim"),
            // Camunda 7 reads a function with a prefix here too.
            ("${a ? b : now()}", Reason::Function, "b : now"),
            ("${a % 2}", Reason::Remainder, "%"),
            ("${a mod 2}", Reason::Remainder, "mod"),
            ("${list[i]}", Reason::ComputedIndex, "i"),
            ("${list[-1]}", Reason::ComputedIndex, "-1"),
            ("${list[(1 + 1)]}", Reason::ComputedIndex, "(1 + 1)"),
            ("${list[1.0]}", Reason::ComputedIndex, "1.0"),
            ("${function}", Reason::Name, "function"),
            ("${a.return}", Reason::Name, "return"),
            ("${a$b}", Reason::Name, "a$b"),
            ("${a + b}", Reason::Addition, "+"),
            ("${'1' + a}", Reason::Addition, "+"),
            ("${a + b + 1}", Reason::Addition, "+"),
            ("Ünï ${a + b}", Reason::Addition, "+"),
            (
                "${9223372036854775808}",
                Reason::Number,
                "9223372036854775808",
            ),
            ("${list[2147483648]}", Reason::Number, "2147483648"),
            ("${1e999}", Reason::Number, "1e999"),
            ("${1e-999}", Reason::Number, "1e-999"),
        ] {
            let e = parse(source, &Limits::default()).unwrap_err();
            assert_eq!((e.reason, &source[e.span.clone()]), (reason, part), "{e}");
        }
    }

    #[test]
    fn syntax_errors() {
        for (source, part) in [
            ("${}", "}"),
            ("${", ""),
            ("${a", ""),
            ("${a b}", "b"),
            ("${a = 1}", "="),
            ("${a & b}", "&"),
            ("${(a}", "}"),
            ("${a ? b}", "}"),
            ("${a.}", "}"),
            ("${a.empty}", "empty"),
            ("${a instanceof b}", "instanceof"),
            ("${'a}", "'a}"),
            (r"${'\n'}", r"\n"),
            (r#"${'\"'}"#, r#"\""#),
            ("${a} #{b}", "#{"),
            ("${a.b.}", "}"),
        ] {
            let e = parse(source, &Limits::default()).unwrap_err();
            assert_eq!(
                (e.reason, &source[e.span.clone()]),
                (Reason::Syntax, part),
                "{e}"
            );
        }
    }

    #[test]
    fn a_sum_needs_a_number() {
        for source in [
            "a + 1",
            "1.5 + a",
            "a + (b * c)",
            "-a + b",
            "a - b + c",
            "1 + a + b",
            "(a + 1) + b",
        ] {
            parts(&format!("${{{source}}}"));
        }
    }
}
