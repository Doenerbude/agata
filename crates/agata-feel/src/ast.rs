//! The syntax tree. Its height is bounded by `Limits::max_nesting`; operator
//! and path chains are flat, so they add no height (ADR-0037).

use std::sync::Arc;

use crate::builtins::Function;
use crate::number::Number;
use crate::types::Type;
use crate::value::Value;

/// Byte range in the source.
pub(crate) type Span = std::ops::Range<u32>;

#[derive(Debug, Clone)]
pub(crate) struct Node {
    pub(crate) kind: NodeKind,
    pub(crate) span: Span,
}

/// Bytes of a block on the heap, with the bookkeeping of a common allocator on
/// 64-bit systems.
fn block(bytes: usize) -> usize {
    if bytes == 0 {
        return 0;
    }
    bytes.saturating_add(8).next_multiple_of(16).max(32)
}

/// A shared text, with its two counters.
fn text(text: &str) -> usize {
    block(2 * size_of::<usize>() + text.len())
}

fn boxed<T>(content: usize) -> usize {
    block(size_of::<T>()) + content
}

/// A vector without unused capacity.
fn items<T>(items: &[T], heap: impl Fn(&T) -> usize) -> usize {
    block(size_of_val(items)) + items.iter().map(heap).sum::<usize>()
}

impl Node {
    /// About how many bytes the node has on the heap. Recursive, as the height
    /// of the tree is limited.
    pub(crate) fn heap(&self) -> usize {
        let node = Self::heap;
        match &self.kind {
            NodeKind::Literal(value) => match value {
                Value::String(string) => text(string),
                // Its digits. No literal has more than 34.
                Value::Number(_) => block(2 * size_of::<u64>()),
                Value::Null
                | Value::Boolean(_)
                | Value::Date(_)
                | Value::Time(_)
                | Value::DateTime(_)
                | Value::DaysTimeDuration(_)
                | Value::YearsMonthsDuration(_) => 0,
                // The parser makes none of them.
                Value::List(_) | Value::Context(_) | Value::Range(_) => {
                    usize::try_from(value.weight()).unwrap_or(usize::MAX)
                }
            },
            NodeKind::Variable(name) => text(name),
            NodeKind::Call(_, nodes)
            | NodeKind::List(nodes)
            | NodeKind::And(nodes)
            | NodeKind::Or(nodes) => items(nodes, node),
            NodeKind::Path(base, selectors) => {
                boxed::<Self>(base.heap())
                    + items(selectors, |selector| match selector {
                        Selector::Key(key) => text(key),
                        Selector::Filter(filter) => boxed::<Self>(filter.heap()),
                    })
            }
            NodeKind::InstanceOf(value, of) => boxed::<Self>(value.heap()) + type_heap(of),
            NodeKind::Context(entries) => items(entries, |(key, value)| text(key) + value.heap()),
            NodeKind::Range(range) => {
                let bound = |bound: &BoundNode| match bound {
                    BoundNode::Unbounded => 0,
                    BoundNode::Included(node) | BoundNode::Excluded(node) => node.heap(),
                };
                boxed::<RangeNode>(bound(&range.start) + bound(&range.end))
            }
            NodeKind::Negate(value) | NodeKind::Not(value) => boxed::<Self>(value.heap()),
            NodeKind::Arithmetic(first, rest) => {
                boxed::<Self>(first.heap()) + items(rest, |(_, node)| node.heap())
            }
            NodeKind::Compare(_, sides) => boxed::<(Self, Self)>(sides.0.heap() + sides.1.heap()),
            NodeKind::Between(parts) | NodeKind::If(parts) => {
                let (a, b, c) = &**parts;
                boxed::<(Self, Self, Self)>(a.heap() + b.heap() + c.heap())
            }
            NodeKind::In(value, tests) => {
                boxed::<Self>(value.heap())
                    + items(tests, |test| match test {
                        Test::Compare(_, node) | Test::Matches(node) => node.heap(),
                    })
            }
            NodeKind::For(over) | NodeKind::Quantified { over, .. } => {
                let iterations = items(&over.iterations, |iteration| {
                    text(&iteration.name)
                        + match &iteration.domain {
                            Domain::Of(node) => node.heap(),
                            Domain::Between(ends) => {
                                boxed::<(Self, Self)>(ends.0.heap() + ends.1.heap())
                            }
                        }
                });
                boxed::<Loop>(iterations + over.body.heap())
            }
        }
    }
}

fn type_heap(of: &Type) -> usize {
    match of {
        Type::Any | Type::Simple(_) | Type::Null | Type::Function => 0,
        Type::List(part) | Type::Range(part) => part
            .as_ref()
            .map_or(0, |part| boxed::<Type>(type_heap(part))),
        Type::Context(entries) => entries.as_ref().map_or(0, |entries| {
            items(entries, |(key, part)| text(key) + type_heap(part))
        }),
    }
}

#[derive(Debug, Clone)]
pub(crate) enum NodeKind {
    Literal(Value),
    Variable(Arc<str>),
    Call(&'static Function, Vec<Node>),
    /// `a.b[1].c`: a base and at least one selector, left to right.
    Path(Box<Node>, Vec<Selector>),
    InstanceOf(Box<Node>, Type),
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
    For(Box<Loop>),
    /// `some` or, with `every`, `every`; the body is the condition.
    Quantified {
        every: bool,
        over: Box<Loop>,
    },
}

impl NodeKind {
    /// Gives back unused capacity: a compiled expression is kept.
    pub(crate) fn shrink(&mut self) {
        match self {
            Self::Call(_, nodes) | Self::List(nodes) | Self::And(nodes) | Self::Or(nodes) => {
                nodes.shrink_to_fit();
            }
            Self::Path(_, selectors) => selectors.shrink_to_fit(),
            Self::Context(entries) => entries.shrink_to_fit(),
            Self::Arithmetic(_, rest) => rest.shrink_to_fit(),
            Self::In(_, tests) => tests.shrink_to_fit(),
            Self::For(over) | Self::Quantified { over, .. } => over.iterations.shrink_to_fit(),
            _ => {}
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) enum Selector {
    /// `.key`
    Key(Arc<str>),
    /// `[position]` or `[condition]`
    Filter(Box<Node>),
}

/// The iterations of a loop, outermost first, and what is evaluated in each
/// round. The names differ from each other.
#[derive(Debug, Clone)]
pub(crate) struct Loop {
    pub(crate) iterations: Vec<Iteration>,
    pub(crate) body: Node,
    /// Whether the body of a `for` sees the results as `partial`: not if a
    /// variable has this name.
    pub(crate) shows_partial: bool,
}

/// `name in domain`.
#[derive(Debug, Clone)]
pub(crate) struct Iteration {
    pub(crate) name: Arc<str>,
    pub(crate) domain: Domain,
}

#[derive(Debug, Clone)]
pub(crate) enum Domain {
    /// A list or a range.
    Of(Node),
    /// `a..b` without brackets.
    Between(Box<(Node, Node)>),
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

impl CompareOp {
    pub(crate) fn symbol(self) -> &'static str {
        match self {
            Self::Eq => "=",
            Self::Ne => "!=",
            Self::Lt => "<",
            Self::Le => "<=",
            Self::Gt => ">",
            Self::Ge => ">=",
        }
    }
}

impl From<Number> for NodeKind {
    fn from(n: Number) -> Self {
        Self::Literal(n.into())
    }
}
