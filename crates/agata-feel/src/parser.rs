//! Recursive-descent parser (DMN 1.3 §10.3.1.2). Its recursion is bounded
//! by `Limits::max_nesting` (ADR-0037).

use std::collections::HashSet;
use std::ops::Range;
use std::sync::Arc;

use crate::ast::{
    ArithmeticOp, BoundNode, CompareOp, Domain, Iteration, Loop, Node, NodeKind, RangeNode,
    Selector, Span, Test,
};
use crate::builtins::{Function, NameError, Signature, order};
use crate::eval::Expr;
use crate::lexer::{LexError, Lexer, Token};
use crate::limits::Limits;
use crate::names::{Names, normalize};
use crate::quote::quote_name;
use crate::temporal::{self, Date, DateTime, TemporalError, Time};
use crate::types::{self, Entries, Type};
use crate::value::Value;

/// Why an expression was rejected, and where.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct CompileError {
    pub kind: CompileErrorKind,
    /// Byte range in the source.
    pub span: Range<usize>,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum CompileErrorKind {
    Syntax,
    /// A function that does not exist. Variables never hold functions.
    UnknownFunction,
    /// Wrong number of arguments.
    WrongArguments,
    /// The source is too long or nested too deeply.
    Limit,
    /// Valid FEEL that Agata does not support (yet).
    Unsupported,
}

/// Parses `source`. Names with spaces or operator characters must be listed
/// in `names` or written in backquotes (ADR-0038).
pub fn compile(source: &str, names: &Names, limits: &Limits) -> Result<Expr, CompileError> {
    compile_within(source, names, limits, &mut { u64::MAX })
}

/// [`compile`] with a budget for the work to resolve names that several
/// expressions share. [`Limits::max_name_work`] still applies to each of them.
/// The work is taken from `name_work`, also if the expression has a mistake.
pub fn compile_within(
    source: &str,
    names: &Names,
    limits: &Limits,
    name_work: &mut u64,
) -> Result<Expr, CompileError> {
    if source.len() > limits.max_source_len || u32::try_from(source.len()).is_err() {
        return Err(CompileError {
            kind: CompileErrorKind::Limit,
            span: 0..source.len(),
            message: format!(
                "the expression is longer than {} bytes",
                limits.max_source_len
            ),
        });
    }
    let allowed = limits.max_name_work.min(*name_work);
    let mut parser = Parser {
        lexer: Lexer::new(source, allowed),
        names: names.clone(),
        token: Token::End,
        span: 0..0,
        previous_end: 0,
        depth: 0,
        max_depth: limits.max_nesting,
        in_range_end: false,
    };
    let result = parser.whole();
    *name_work -= allowed - parser.lexer.name_work_left();
    result
}

/// Words that cannot be used as a variable name without backquotes.
pub(crate) const RESERVED: &[&str] = &[
    "if",
    "then",
    "else",
    "for",
    "in",
    "return",
    "some",
    "every",
    "satisfies",
    "and",
    "or",
    "between",
    "function",
    "external",
];

/// `not` has a node of its own, so it is no entry of the table of functions.
const NOT: &[Signature] = &[Signature::required(&["negand"])];

/// The arguments of a call as written.
enum Arguments {
    Positional(Vec<Node>),
    /// Each with the name of its parameter.
    Named(Vec<(String, Node)>),
    Mixed,
}

/// Whether `word` cannot be part of a function name that the user meant.
fn ends_function_name(word: &str) -> bool {
    word == "instance" || RESERVED.contains(&word)
}

struct Parser<'s> {
    lexer: Lexer<'s>,
    names: Names,
    /// The next token, not yet consumed.
    token: Token,
    span: Span,
    /// End of the last consumed token.
    previous_end: u32,
    depth: u32,
    max_depth: u32,
    /// Inside the end of a range, where `[` closes the range: `[1..5[`.
    in_range_end: bool,
}

type Parsed = Result<Node, CompileError>;

/// The value of an `@"…"` literal. The form of the text alone decides the
/// type, so that the error is the one of that type.
fn temporal_value(text: &str) -> Result<Value, TemporalError> {
    // A zone name may contain any letter.
    let head = text.split_once('@').map_or(text, |(head, _)| head);
    if head.starts_with('P') || head.starts_with("-P") {
        return temporal::duration(text);
    }
    Ok(if head.contains('T') {
        text.parse::<DateTime>()?.into()
    } else if head.contains(':') {
        text.parse::<Time>()?.into()
    } else {
        text.parse::<Date>()?.into()
    })
}

fn error(kind: CompileErrorKind, span: &Span, message: impl Into<String>) -> CompileError {
    CompileError {
        kind,
        span: span.start as usize..span.end as usize,
        message: message.into(),
    }
}

fn unknown(what: &str, name: &str, span: &Span) -> CompileError {
    let message = format!("there is no {what} `{}`", quote_name(name));
    error(CompileErrorKind::UnknownFunction, span, message)
}

impl From<LexError> for CompileError {
    fn from(e: LexError) -> Self {
        let kind = if e.limit {
            CompileErrorKind::Limit
        } else {
            CompileErrorKind::Syntax
        };
        error(kind, &e.span, e.message)
    }
}

impl Parser<'_> {
    /// The expression that is the whole source.
    fn whole(&mut self) -> Result<Expr, CompileError> {
        self.advance()?;
        let root = self.expression()?;
        if self.token != Token::End {
            return Err(self.unexpected("the end of the expression"));
        }
        Ok(Expr::new(root))
    }

    /// Consumes the current token and returns it.
    fn advance(&mut self) -> Result<Token, CompileError> {
        let (token, span) = self.lexer.next(&self.names)?;
        self.previous_end = self.span.end;
        self.span = span;
        Ok(std::mem::replace(&mut self.token, token))
    }

    fn at(&self, symbol: &str) -> bool {
        matches!(&self.token, Token::Symbol(s) if *s == symbol)
    }

    fn at_word(&self, word: &str) -> bool {
        matches!(&self.token, Token::Name(n) if **n == *word)
    }

    fn eat(&mut self, symbol: &str) -> Result<bool, CompileError> {
        let found = self.at(symbol);
        if found {
            self.advance()?;
        }
        Ok(found)
    }

    fn eat_word(&mut self, word: &str) -> Result<bool, CompileError> {
        let found = self.at_word(word);
        if found {
            self.advance()?;
        }
        Ok(found)
    }

    fn expect(&mut self, symbol: &str) -> Result<(), CompileError> {
        if self.eat(symbol)? {
            return Ok(());
        }
        Err(self.unexpected(&format!("`{symbol}`")))
    }

    fn expect_word(&mut self, word: &str) -> Result<(), CompileError> {
        if self.eat_word(word)? {
            return Ok(());
        }
        Err(self.unexpected(&format!("`{word}`")))
    }

    fn unexpected(&self, expected: &str) -> CompileError {
        let found = match &self.token {
            Token::End => "the expression ends here".to_owned(),
            Token::Symbol(s) => format!("found `{s}`"),
            Token::Name(_) | Token::QuotedName(_) => "found a name".to_owned(),
            Token::Number(_) => "found a number".to_owned(),
            Token::String(_) => "found a string".to_owned(),
        };
        let message = format!("expected {expected}, but {found}");
        error(CompileErrorKind::Syntax, &self.span, message)
    }

    fn unsupported(&self, what: &str) -> CompileError {
        let message = format!("{what} is not supported");
        error(CompileErrorKind::Unsupported, &self.span, message)
    }

    fn node(&self, start: u32, kind: impl Into<NodeKind>) -> Node {
        let mut kind = kind.into();
        kind.shrink();
        Node {
            kind,
            span: start..self.previous_end,
        }
    }

    /// Runs `parse` one level deeper.
    fn nested<T>(
        &mut self,
        parse: impl FnOnce(&mut Self) -> Result<T, CompileError>,
    ) -> Result<T, CompileError> {
        if self.depth >= self.max_depth {
            let message = format!(
                "the expression is nested more than {} levels",
                self.max_depth
            );
            return Err(error(CompileErrorKind::Limit, &self.span, message));
        }
        self.depth += 1;
        let result = parse(self);
        self.depth -= 1;
        result
    }

    /// Like [`Self::nested`], inside brackets: the end of an outer range
    /// cannot be reached here.
    fn bracketed<T>(
        &mut self,
        parse: impl FnOnce(&mut Self) -> Result<T, CompileError>,
    ) -> Result<T, CompileError> {
        let outer = std::mem::replace(&mut self.in_range_end, false);
        let result = self.nested(parse);
        self.in_range_end = outer;
        result
    }

    fn expression(&mut self) -> Parsed {
        self.nested(|p| {
            if p.at_word("if") {
                return p.if_expression();
            }
            if p.at_word("for") {
                return p.for_expression();
            }
            if p.at_word("some") {
                return p.quantified(false);
            }
            if p.at_word("every") {
                return p.quantified(true);
            }
            if p.at_word("function") {
                return Err(p.unsupported("a function definition"));
            }
            p.or()
        })
    }

    fn if_expression(&mut self) -> Parsed {
        let start = self.span.start;
        self.advance()?;
        let condition = self.expression()?;
        self.expect_word("then")?;
        let then = self.expression()?;
        self.expect_word("else")?;
        let otherwise = self.expression()?;
        Ok(self.node(start, NodeKind::If(Box::new((condition, then, otherwise)))))
    }

    fn for_expression(&mut self) -> Parsed {
        let start = self.span.start;
        self.advance()?;
        let over = self.loop_over("return")?;
        Ok(self.node(start, NodeKind::For(Box::new(over))))
    }

    fn quantified(&mut self, every: bool) -> Parsed {
        let start = self.span.start;
        self.advance()?;
        let over = Box::new(self.loop_over("satisfies")?);
        Ok(self.node(start, NodeKind::Quantified { every, over }))
    }

    /// `x in a, y in b..c`, then `word` and the body.
    fn loop_over(&mut self, word: &str) -> Result<Loop, CompileError> {
        let mut iterations: Vec<Iteration> = Vec::new();
        let mut names = HashSet::new();
        loop {
            let span = self.span.clone();
            let name = self.loop_variable()?;
            if !names.insert(name.clone()) {
                let message = format!("the name `{}` appears twice", quote_name(&name));
                return Err(error(CompileErrorKind::Syntax, &span, message));
            }
            self.expect_word("in")?;
            let first = self.expression()?;
            let domain = if self.eat("..")? {
                Domain::Between(Box::new((first, self.expression()?)))
            } else {
                Domain::Of(first)
            };
            iterations.push(Iteration { name, domain });
            if !self.eat(",")? {
                break;
            }
        }
        self.expect_word(word)?;
        let body = self.expression()?;
        Ok(Loop {
            iterations,
            body,
            shows_partial: !names.contains("partial"),
        })
    }

    /// The name before `in`. As a context key, it may have several words.
    fn loop_variable(&mut self) -> Result<Arc<str>, CompileError> {
        fn word(token: &Token) -> Option<&Arc<str>> {
            match token {
                Token::Name(name)
                    if !RESERVED.contains(&&**name)
                        && !matches!(&**name, "true" | "false" | "null") =>
                {
                    Some(name)
                }
                _ => None,
            }
        }
        if let Token::QuotedName(name) = &self.token {
            let name = name.clone();
            self.advance()?;
            return Ok(name);
        }
        let Some(first) = word(&self.token).cloned() else {
            return Err(self.unexpected("a name"));
        };
        self.advance()?;
        let mut name = String::from(&*first);
        while let Some(next) = word(&self.token) {
            name.push(' ');
            name.push_str(next);
            self.advance()?;
        }
        if name.len() == first.len() {
            return Ok(first);
        }
        // The domains of later variables and the body refer to it.
        let work = self.names.add(&name);
        self.lexer.charge(work)?;
        Ok(name.into())
    }

    fn or(&mut self) -> Parsed {
        self.logic("or", Self::and, NodeKind::Or)
    }

    fn and(&mut self) -> Parsed {
        self.logic("and", Self::comparison, NodeKind::And)
    }

    fn logic(
        &mut self,
        word: &str,
        operand: fn(&mut Self) -> Parsed,
        kind: fn(Vec<Node>) -> NodeKind,
    ) -> Parsed {
        let start = self.span.start;
        let first = operand(self)?;
        if !self.at_word(word) {
            return Ok(first);
        }
        let mut operands = vec![first];
        while self.eat_word(word)? {
            operands.push(operand(self)?);
        }
        Ok(self.node(start, kind(operands)))
    }

    fn compare_op(&self) -> Option<CompareOp> {
        let Token::Symbol(symbol) = &self.token else {
            return None;
        };
        Some(match *symbol {
            "=" => CompareOp::Eq,
            "!=" => CompareOp::Ne,
            "<" => CompareOp::Lt,
            "<=" => CompareOp::Le,
            ">" => CompareOp::Gt,
            ">=" => CompareOp::Ge,
            _ => return None,
        })
    }

    fn comparison(&mut self) -> Parsed {
        let start = self.span.start;
        let left = self.additive()?;
        let kind = if let Some(op) = self.compare_op() {
            self.advance()?;
            NodeKind::Compare(op, Box::new((left, self.additive()?)))
        } else if self.eat_word("between")? {
            let low = self.additive()?;
            self.expect_word("and")?;
            NodeKind::Between(Box::new((left, low, self.additive()?)))
        } else if self.eat_word("in")? {
            NodeKind::In(Box::new(left), self.tests()?)
        } else {
            return Ok(left);
        };
        Ok(self.node(start, kind))
    }

    /// The right side of `in`: one test, or several in parentheses.
    fn tests(&mut self) -> Result<Vec<Test>, CompileError> {
        if !self.at("(") {
            return Ok(vec![match self.compare_op() {
                Some(op) => {
                    self.advance()?;
                    Test::Compare(op, self.additive()?)
                }
                None => Test::Matches(self.additive()?),
            }]);
        }
        let start = self.span.start;
        self.advance()?;
        self.bracketed(|p| {
            let mut tests = Vec::new();
            loop {
                if let Some(op) = p.compare_op() {
                    p.advance()?;
                    tests.push(Test::Compare(op, p.expression()?));
                } else {
                    let first = p.expression()?;
                    // `x in (1..5]`: the parenthesis opened a range.
                    if tests.is_empty() && p.at("..") {
                        let range = p.range_end(start, BoundNode::Excluded(first))?;
                        return Ok(vec![Test::Matches(range)]);
                    }
                    tests.push(Test::Matches(first));
                }
                if !p.eat(",")? {
                    p.expect(")")?;
                    return Ok(tests);
                }
            }
        })
    }

    fn chain(
        &mut self,
        op: fn(&str) -> Option<ArithmeticOp>,
        operand: fn(&mut Self) -> Parsed,
    ) -> Parsed {
        let start = self.span.start;
        let first = operand(self)?;
        let mut rest = Vec::new();
        while let Token::Symbol(symbol) = &self.token {
            let Some(op) = op(symbol) else { break };
            self.advance()?;
            rest.push((op, operand(self)?));
        }
        if rest.is_empty() {
            return Ok(first);
        }
        Ok(self.node(start, NodeKind::Arithmetic(Box::new(first), rest)))
    }

    fn additive(&mut self) -> Parsed {
        let op = |s: &str| match s {
            "+" => Some(ArithmeticOp::Add),
            "-" => Some(ArithmeticOp::Sub),
            _ => None,
        };
        self.chain(op, Self::multiplicative)
    }

    fn multiplicative(&mut self) -> Parsed {
        let op = |s: &str| match s {
            "*" => Some(ArithmeticOp::Mul),
            "/" => Some(ArithmeticOp::Div),
            _ => None,
        };
        self.chain(op, Self::power)
    }

    /// `**` is left-associative and binds weaker than the minus sign, so
    /// `-3 ** 2` is 9 (TCK 0075).
    fn power(&mut self) -> Parsed {
        self.chain(|s| (s == "**").then_some(ArithmeticOp::Pow), Self::unary)
    }

    fn unary(&mut self) -> Parsed {
        if !self.at("-") {
            return self.postfix();
        }
        let start = self.span.start;
        self.advance()?;
        let operand = self.nested(Self::unary)?;
        Ok(self.node(start, NodeKind::Negate(Box::new(operand))))
    }

    fn postfix(&mut self) -> Parsed {
        let start = self.span.start;
        let mut node = self.primary()?;
        let mut selectors = Vec::new();
        loop {
            if self.eat(".")? {
                match self.advance_name()? {
                    Some(key) => selectors.push(Selector::Key(key)),
                    None => return Err(self.unexpected("a name")),
                }
            } else if !self.in_range_end && self.eat("[")? {
                let filter = self.bracketed(Self::expression)?;
                self.expect("]")?;
                selectors.push(Selector::Filter(Box::new(filter)));
            } else {
                break;
            }
        }
        if !selectors.is_empty() {
            node = self.node(start, NodeKind::Path(Box::new(node), selectors));
        }
        if self.at("(") {
            return Err(self.unsupported("calling a value as a function"));
        }
        if self.at_word("instance") {
            return self.instance_of(start, node);
        }
        Ok(node)
    }

    /// From `instance` to the end of the type.
    fn instance_of(&mut self, start: u32, value: Node) -> Parsed {
        self.advance()?;
        if !self.at_word("of") {
            return Err(self.unexpected("`of`"));
        }
        // The type is read without tokens: `of` stays the current one.
        let wanted = self.type_()?;
        self.span.end = self.lexer.position();
        self.advance()?;
        Ok(self.node(start, NodeKind::InstanceOf(Box::new(value), wanted)))
    }

    fn type_(&mut self) -> Result<Type, CompileError> {
        self.nested(|p| {
            let (name, span) = p.lexer.type_name()?;
            if let Some(name) = types::SIMPLE.iter().find(|simple| **simple == name) {
                return Ok(Type::Simple(name));
            }
            match name {
                "Any" => Ok(Type::Any),
                "Null" => Ok(Type::Null),
                "list" => Ok(Type::List(p.type_part()?)),
                "range" => Ok(Type::Range(p.type_part()?)),
                "context" => Ok(Type::Context(p.context_type()?)),
                "function" => p.function_type(),
                "" => Err(p.expected_in_type("the name of a type")),
                _ => {
                    let message = format!("there is no built-in type `{}`", quote_name(name));
                    Err(error(CompileErrorKind::Unsupported, &span, message))
                }
            }
        })
    }

    /// `<type>`, if it is there.
    fn type_part(&mut self) -> Result<Option<Box<Type>>, CompileError> {
        if !self.lexer.eat("<")? {
            return Ok(None);
        }
        let part = self.type_()?;
        self.expect_in_type(">")?;
        Ok(Some(Box::new(part)))
    }

    /// `<key: type, …>`, if it is there.
    fn context_type(&mut self) -> Result<Option<Entries>, CompileError> {
        if !self.lexer.eat("<")? {
            return Ok(None);
        }
        let mut entries = Vec::new();
        let mut keys = HashSet::new();
        loop {
            let (key, span): (Arc<str>, Span) = match self.lexer.context_key()? {
                Some((key, span)) => (normalize(key).into(), span),
                None => match self.lexer.next(&self.names)? {
                    (Token::String(key) | Token::QuotedName(key), span) => (key, span),
                    _ => return Err(self.expected_in_type("a key")),
                },
            };
            if !keys.insert(key.clone()) {
                let message = format!("the key `{}` appears twice", quote_name(&key));
                return Err(error(CompileErrorKind::Syntax, &span, message));
            }
            self.expect_in_type(":")?;
            entries.push((key, self.type_()?));
            if !self.lexer.eat(",")? {
                break;
            }
        }
        self.expect_in_type(">")?;
        entries.shrink_to_fit();
        Ok(Some(entries))
    }

    /// `<type, …> -> type`, if it is there. The parts are only checked.
    fn function_type(&mut self) -> Result<Type, CompileError> {
        if self.lexer.eat("<")? {
            if !self.lexer.eat(">")? {
                self.type_()?;
                while self.lexer.eat(",")? {
                    self.type_()?;
                }
                self.expect_in_type(">")?;
            }
            self.expect_in_type("->")?;
            self.type_()?;
        }
        Ok(Type::Function)
    }

    fn expect_in_type(&mut self, symbol: &str) -> Result<(), CompileError> {
        if self.lexer.eat(symbol)? {
            return Ok(());
        }
        Err(self.expected_in_type(&format!("`{symbol}`")))
    }

    fn expected_in_type(&self, expected: &str) -> CompileError {
        let at = self.lexer.position();
        let message = format!("expected {expected} in the type after `instance of`");
        error(CompileErrorKind::Syntax, &(at..at), message)
    }

    /// Consumes a name of any kind, including reserved words.
    fn advance_name(&mut self) -> Result<Option<Arc<str>>, CompileError> {
        let (Token::Name(name) | Token::QuotedName(name)) = &self.token else {
            return Ok(None);
        };
        let name = name.clone();
        self.advance()?;
        Ok(Some(name))
    }

    fn primary(&mut self) -> Parsed {
        let start = self.span.start;
        let span = self.span.clone();
        match self.token.clone() {
            Token::Number(text) => {
                let number: crate::Number = text.parse().map_err(|_| {
                    error(CompileErrorKind::Syntax, &span, "the number is too large")
                })?;
                self.advance()?;
                Ok(self.node(start, number))
            }
            Token::String(text) => {
                self.advance()?;
                Ok(self.node(start, NodeKind::Literal(Value::String(text))))
            }
            Token::QuotedName(name) => {
                self.advance()?;
                Ok(self.node(start, NodeKind::Variable(name)))
            }
            Token::Name(name) => self.name(&name, span),
            Token::Symbol("(") => {
                self.advance()?;
                self.bracketed(|p| p.parenthesized(start))
            }
            Token::Symbol("[") => {
                self.advance()?;
                self.bracketed(|p| p.list(start))
            }
            Token::Symbol("]") => {
                self.advance()?;
                self.bracketed(|p| {
                    let first = p.expression()?;
                    p.range_end(start, BoundNode::Excluded(first))
                })
            }
            Token::Symbol("{") => self.bracketed(|p| p.context(start)),
            Token::Symbol("@") => self.at_literal(start),
            _ => Err(self.unexpected("a value")),
        }
    }

    /// `@"…"`, at the `@`. It is checked here (ADR-0042 point 1).
    fn at_literal(&mut self, start: u32) -> Parsed {
        self.advance()?;
        let Token::String(text) = &self.token else {
            return Err(self.unexpected("a string"));
        };
        let value = temporal_value(text);
        self.advance()?;
        let value = value.map_err(|e| {
            let kind = match e {
                TemporalError::Invalid => CompileErrorKind::Syntax,
                TemporalError::OutOfRange => CompileErrorKind::Unsupported,
            };
            error(kind, &(start..self.previous_end), e.to_string())
        })?;
        Ok(self.node(start, NodeKind::Literal(value)))
    }

    fn name(&mut self, name: &Arc<str>, span: Span) -> Parsed {
        let literal = match &**name {
            "true" => Some(Value::Boolean(true)),
            "false" => Some(Value::Boolean(false)),
            "null" => Some(Value::Null),
            _ => None,
        };
        if literal.is_none() && RESERVED.contains(&&**name) {
            return Err(self.unexpected("a value"));
        }
        self.advance()?;
        self.spaced_call(span.start)?;
        if let Some(value) = literal {
            return Ok(self.node(span.start, NodeKind::Literal(value)));
        }
        if !self.at("(") {
            return Ok(self.node(span.start, NodeKind::Variable(name.clone())));
        }
        if **name == *"not" {
            let mut arguments = self.call_arguments(span.start, name, NOT)?;
            return match (arguments.pop(), arguments.is_empty()) {
                (Some(argument), true) => {
                    Ok(self.node(span.start, NodeKind::Not(Box::new(argument))))
                }
                _ => Err(self.wrong_arguments(span.start, "`not` takes exactly one argument")),
            };
        }
        let Some(function) = Function::find(name) else {
            return Err(unknown("function", name, &span));
        };
        let arguments = self.call_arguments(span.start, name, function.signatures)?;
        if !function.accepts(arguments.len()) {
            let count = arguments.len();
            let plural = if count == 1 { "" } else { "s" };
            let message = format!("`{name}` does not take {count} argument{plural}");
            return Err(self.wrong_arguments(span.start, message));
        }
        Ok(self.node(span.start, NodeKind::Call(function, arguments)))
    }

    /// Two names in a row are an error. If `(` follows the words, they are
    /// meant as a function name with spaces: says that it does not exist.
    fn spaced_call(&self, start: u32) -> Result<(), CompileError> {
        if !matches!(&self.token, Token::Name(next) if !ends_function_name(next)) {
            return Ok(());
        }
        let words = self
            .lexer
            .words_before(start as usize, '(', ends_function_name);
        match words {
            // The end is inside the source, whose length fits in `u32`.
            // The words may also hold a mistyped operator, as in `x nad (y)`.
            Some((name, end)) => Err(unknown("function or operator", &name, &(start..end as u32))),
            None => Ok(()),
        }
    }

    /// The arguments of the call of `name` that starts at `start`, in the
    /// order of its parameters.
    fn call_arguments(
        &mut self,
        start: u32,
        name: &str,
        signatures: &[Signature],
    ) -> Result<Vec<Node>, CompileError> {
        let named = match self.arguments()? {
            Arguments::Positional(arguments) => return Ok(arguments),
            Arguments::Named(named) => named,
            Arguments::Mixed => {
                let message = "named and positional arguments cannot be mixed";
                return Err(self.wrong_arguments(start, message));
            }
        };
        let (names, nodes): (Vec<_>, Vec<_>) = named.into_iter().unzip();
        let names: Vec<_> = names.iter().map(String::as_str).collect();
        let order = order(signatures, &names).map_err(|e| {
            let message = match e {
                NameError::Unknown(p) => {
                    format!("`{name}` has no parameter `{}`", quote_name(p))
                }
                NameError::Repeated(p) => {
                    format!("the parameter `{}` is given twice", quote_name(p))
                }
                NameError::Missing(p) => format!("`{name}` needs the parameter `{p}`"),
                NameError::Together => format!("`{name}` does not take these parameters together"),
            };
            self.wrong_arguments(start, message)
        })?;
        // `order` names each argument once.
        let mut nodes: Vec<_> = nodes.into_iter().map(Some).collect();
        Ok(order.into_iter().filter_map(|i| nodes[i].take()).collect())
    }

    /// The arguments of a call, from `(` to `)`.
    fn arguments(&mut self) -> Result<Arguments, CompileError> {
        self.bracketed(|p| {
            let mut positional = Vec::new();
            let mut named = Vec::new();
            // The current token is `(` or `,`.
            loop {
                let name = p.lexer.parameter_name();
                p.advance()?;
                if let Some(name) = name {
                    p.expect(":")?;
                    named.push((name, p.expression()?));
                } else if positional.is_empty() && named.is_empty() && p.at(")") {
                    break;
                } else {
                    positional.push(p.expression()?);
                }
                if !p.at(",") {
                    break;
                }
            }
            p.expect(")")?;
            Ok(match (positional.is_empty(), named.is_empty()) {
                (_, true) => Arguments::Positional(positional),
                (true, false) => Arguments::Named(named),
                (false, false) => Arguments::Mixed,
            })
        })
    }

    /// A call, from `start` to here, with arguments it does not take.
    fn wrong_arguments(&self, start: u32, message: impl Into<String>) -> CompileError {
        let span = start..self.previous_end;
        error(CompileErrorKind::WrongArguments, &span, message)
    }

    fn comma_list(&mut self, first: Option<Node>) -> Result<Vec<Node>, CompileError> {
        let mut items = vec![match first {
            Some(node) => node,
            None => self.expression()?,
        }];
        while self.eat(",")? {
            items.push(self.expression()?);
        }
        Ok(items)
    }

    /// After `(`: an expression, a range, or a one-sided range `(< 10)`.
    fn parenthesized(&mut self, start: u32) -> Parsed {
        if let Some(op) = self.compare_op() {
            self.advance()?;
            let value = self.expression()?;
            self.expect(")")?;
            let (start_bound, end) = match op {
                CompareOp::Lt => (BoundNode::Unbounded, BoundNode::Excluded(value)),
                CompareOp::Le => (BoundNode::Unbounded, BoundNode::Included(value)),
                CompareOp::Gt => (BoundNode::Excluded(value), BoundNode::Unbounded),
                CompareOp::Ge => (BoundNode::Included(value), BoundNode::Unbounded),
                CompareOp::Eq | CompareOp::Ne => {
                    let message = "only `<`, `<=`, `>` and `>=` form a range";
                    let span = start..self.previous_end;
                    return Err(error(CompileErrorKind::Syntax, &span, message));
                }
            };
            let range = RangeNode {
                start: start_bound,
                end,
            };
            return Ok(self.node(start, NodeKind::Range(Box::new(range))));
        }
        let inner = self.expression()?;
        if self.at("..") {
            return self.range_end(start, BoundNode::Excluded(inner));
        }
        self.expect(")")?;
        // Keeps the span of the parentheses, but adds no node.
        Ok(Node {
            span: start..self.previous_end,
            ..inner
        })
    }

    /// After `[`: a list or a range.
    fn list(&mut self, start: u32) -> Parsed {
        if self.eat("]")? {
            return Ok(self.node(start, NodeKind::List(Vec::new())));
        }
        let first = self.expression()?;
        if self.at("..") {
            return self.range_end(start, BoundNode::Included(first));
        }
        let items = self.comma_list(Some(first))?;
        self.expect("]")?;
        Ok(self.node(start, NodeKind::List(items)))
    }

    /// From `..` to the closing bracket.
    fn range_end(&mut self, start: u32, first: BoundNode) -> Parsed {
        self.expect("..")?;
        self.in_range_end = true;
        let last = self.expression()?;
        self.in_range_end = false;
        let end = if self.eat("]")? {
            BoundNode::Included(last)
        } else if self.eat(")")? {
            BoundNode::Excluded(last)
        } else if self.eat("[")? {
            // No range is followed by a value.
            let filter = match &self.token {
                Token::Number(_) | Token::String(_) | Token::QuotedName(_) => true,
                Token::Symbol(symbol) => matches!(*symbol, "{" | "@"),
                Token::Name(name) => !ends_function_name(name),
                Token::End => false,
            };
            if filter {
                let message = "`[` ends the range here; a filter at its end needs parentheses, as in `[1..(a[1])]`";
                return Err(error(CompileErrorKind::Syntax, &self.span, message));
            }
            BoundNode::Excluded(last)
        } else {
            return Err(self.unexpected("`]` or `)`"));
        };
        let range = RangeNode { start: first, end };
        Ok(self.node(start, NodeKind::Range(Box::new(range))))
    }

    /// At `{`, which is the current token: the lexer stands right after it.
    fn context(&mut self, start: u32) -> Parsed {
        let mut entries: Vec<(Arc<str>, Node)> = Vec::new();
        let mut keys = HashSet::new();
        loop {
            // The current token is `{` or `,`.
            let (key, span): (Arc<str>, Span) = match self.lexer.context_key()? {
                Some((text, span)) => {
                    let key = normalize(text);
                    // Later entries and paths can refer to this name.
                    let work = self.names.add(&key);
                    self.lexer.charge(work)?;
                    self.advance()?;
                    (key.into(), span)
                }
                None => {
                    self.advance()?;
                    let span = self.span.clone();
                    match self.token.clone() {
                        Token::Symbol("}") if entries.is_empty() => {
                            self.advance()?;
                            return Ok(self.node(start, NodeKind::Context(entries)));
                        }
                        Token::String(key) | Token::QuotedName(key) => {
                            self.advance()?;
                            (key, span)
                        }
                        _ => return Err(self.unexpected("a key")),
                    }
                }
            };
            if !keys.insert(key.clone()) {
                let message = format!("the key `{}` appears twice", quote_name(&key));
                return Err(error(CompileErrorKind::Syntax, &span, message));
            }
            self.expect(":")?;
            entries.push((key, self.expression()?));
            if !self.at(",") {
                self.expect("}")?;
                return Ok(self.node(start, NodeKind::Context(entries)));
            }
        }
    }
}
