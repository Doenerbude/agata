//! The syntax tree. Its height is bounded by `Limits::max_nesting`; operator
//! and path chains are flat, so they add no height (ADR-0037).

use std::sync::Arc;

use crate::builtins::Function;
use crate::number::Number;
use crate::value::Value;

/// Byte range in the source.
pub(crate) type Span = std::ops::Range<u32>;

#[derive(Debug, Clone)]
pub(crate) struct Node {
    pub(crate) kind: NodeKind,
    pub(crate) span: Span,
}

#[derive(Debug, Clone)]
pub(crate) enum NodeKind {
    Literal(Value),
    Variable(Arc<str>),
    Call(&'static Function, Vec<Node>),
    /// `a.b.c`: a base and at least one key.
    Path(Box<Node>, Vec<Arc<str>>),
    List(Vec<Node>),
    Context(Vec<(Arc<str>, Node)>),
    Range(Box<RangeNode>),
    Negate(Box<Node>),
    /// `a + b - c`, operators of one precedence level, left to right.
    Arithmetic(Box<Node>, Vec<(ArithmeticOp, Node)>),
    Compare(CompareOp, Box<(Node, Node)>),
    Between(Box<(Node, Node, Node)>),
    In(Box<Node>, Vec<Test>),
    And(Vec<Node>),
    Or(Vec<Node>),
    Not(Box<Node>),
    If(Box<(Node, Node, Node)>),
}

impl NodeKind {
    /// Gives back unused capacity: a compiled expression is kept.
    pub(crate) fn shrink(&mut self) {
        match self {
            Self::Call(_, nodes) | Self::List(nodes) | Self::And(nodes) | Self::Or(nodes) => {
                nodes.shrink_to_fit();
            }
            Self::Path(_, keys) => keys.shrink_to_fit(),
            Self::Context(entries) => entries.shrink_to_fit(),
            Self::Arithmetic(_, rest) => rest.shrink_to_fit(),
            Self::In(_, tests) => tests.shrink_to_fit(),
            _ => {}
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct RangeNode {
    pub(crate) start: BoundNode,
    pub(crate) end: BoundNode,
}

#[derive(Debug, Clone)]
pub(crate) enum BoundNode {
    Unbounded,
    Included(Node),
    Excluded(Node),
}

/// One test on the right of `in`.
#[derive(Debug, Clone)]
pub(crate) enum Test {
    /// `< 10`
    Compare(CompareOp, Node),
    /// A value, a range, or a list of these.
    Matches(Node),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ArithmeticOp {
    Add,
    Sub,
    Mul,
    Div,
    Pow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CompareOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

impl From<Number> for NodeKind {
    fn from(n: Number) -> Self {
        Self::Literal(n.into())
    }
}
