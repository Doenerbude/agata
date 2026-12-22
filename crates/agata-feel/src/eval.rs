//! Tree-walking evaluator. Type errors give `null` and a warning; only
//! exceeded limits stop the evaluation (ADR-0036, ADR-0037).

use std::cmp::Ordering;
use std::collections::HashMap;
use std::ops::Range as Span;
use std::sync::Arc;

use crate::ast::{ArithmeticOp, BoundNode, CompareOp, Node, NodeKind, Test};
use crate::builtins::Function;
use crate::limits::{LimitExceeded, Limits};
use crate::value::{Bound, Context, List, Range, Value};

/// Warnings kept per evaluation; further ones are dropped.
const MAX_WARNINGS: usize = 32;

/// Gives an expression its variables.
pub trait Variables {
    /// The value of `name`, or `None` if there is no such variable.
    fn get(&self, name: &str) -> Option<Value>;
}

impl Variables for Context {
    fn get(&self, name: &str) -> Option<Value> {
        Context::get(self, name).cloned()
    }
}

/// Everything an evaluation may depend on.
#[derive(Clone, Copy)]
pub struct EvalContext<'a> {
    pub variables: &'a dyn Variables,
    pub limits: &'a Limits,
}

/// A compiled expression. See [`crate::compile`].
#[derive(Debug, Clone)]
pub struct Expr {
    root: Node,
}

/// The result of an evaluation.
#[derive(Debug, Clone, PartialEq)]
pub struct Evaluated {
    pub value: Value,
    /// Why parts of the expression became `null`, in evaluation order.
    pub warnings: Vec<Warning>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Warning {
    pub kind: WarningKind,
    /// Byte range in the source.
    pub span: Span<usize>,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum WarningKind {
    /// No variable with this name.
    UnknownVariable,
    /// A path leads to a key that does not exist.
    UnknownKey,
    /// An operation does not accept this type.
    TypeMismatch,
    /// The result does not exist or is out of range, as in `1 / 0`.
    NoResult,
}

impl Expr {
    pub(crate) fn new(root: Node) -> Self {
        Self { root }
    }

    /// Evaluates the expression.
    pub fn evaluate(&self, cx: &EvalContext<'_>) -> Result<Evaluated, LimitExceeded> {
        let mut evaluator = Evaluator {
            cx: *cx,
            steps_left: cx.limits.max_steps,
            scopes: Vec::new(),
            warnings: Vec::new(),
        };
        let value = evaluator.eval(&self.root)?;
        Ok(Evaluated {
            value,
            warnings: evaluator.warnings,
        })
    }
}

struct Evaluator<'a> {
    cx: EvalContext<'a>,
    steps_left: u64,
    /// Entries of the contexts being built, innermost last.
    scopes: Vec<HashMap<Arc<str>, Value>>,
    warnings: Vec<Warning>,
}

type Eval<T = Value> = Result<T, LimitExceeded>;

impl Evaluator<'_> {
    fn pay(&mut self, steps: usize) -> Eval<()> {
        self.steps_left = self
            .steps_left
            .checked_sub(steps as u64)
            .ok_or(LimitExceeded::Steps)?;
        Ok(())
    }

    /// Adds a warning. The message is only built if it is kept.
    fn warn(&mut self, node: &Node, kind: WarningKind, message: impl FnOnce() -> String) {
        if self.warnings.len() < MAX_WARNINGS {
            self.warnings.push(Warning {
                kind,
                span: node.span.start as usize..node.span.end as usize,
                message: message(),
            });
        }
    }

    fn null(&mut self, node: &Node, kind: WarningKind, message: impl FnOnce() -> String) -> Value {
        self.warn(node, kind, message);
        Value::Null
    }

    /// Checks a value that the expression has built.
    fn built(&self, value: impl Into<Value>) -> Eval {
        let value = value.into();
        self.check_depth(&value)?;
        if value.weight() > self.cx.limits.max_value_weight {
            return Err(LimitExceeded::ValueWeight);
        }
        Ok(value)
    }

    fn check_depth(&self, value: &Value) -> Eval<()> {
        if value.depth() > self.cx.limits.max_value_depth {
            return Err(LimitExceeded::ValueDepth);
        }
        Ok(())
    }

    fn eval(&mut self, node: &Node) -> Eval {
        self.pay(1)?;
        match &node.kind {
            NodeKind::Literal(value) => Ok(value.clone()),
            NodeKind::Variable(name) => self.variable(node, name),
            NodeKind::Call(function, arguments) => {
                let arguments = arguments
                    .iter()
                    .map(|argument| self.eval(argument))
                    .collect::<Eval<Vec<_>>>()?;
                self.call(node, *function, &arguments)
            }
            NodeKind::Path(base, keys) => {
                let mut value = self.eval(base)?;
                for key in keys {
                    value = self.path(node, &value, key)?;
                }
                Ok(value)
            }
            NodeKind::List(items) => {
                let items = items
                    .iter()
                    .map(|item| self.eval(item))
                    .collect::<Eval<Vec<_>>>()?;
                self.built(List::new(items))
            }
            NodeKind::Context(entries) => {
                self.scopes.push(HashMap::new());
                let mut values = Vec::with_capacity(entries.len());
                for (key, entry) in entries {
                    let value = self.eval(entry)?;
                    if let Some(scope) = self.scopes.last_mut() {
                        scope.insert(key.clone(), value.clone());
                    }
                    values.push((key.clone(), value));
                }
                self.scopes.pop();
                self.built(Context::new(values))
            }
            NodeKind::Range(range) => {
                let start = self.bound(&range.start)?;
                let end = self.bound(&range.end)?;
                self.range(node, start, end)
            }
            NodeKind::Negate(operand) => match self.eval(operand)? {
                Value::Number(n) => Ok((-&n).into()),
                other => Ok(self.null(node, WarningKind::TypeMismatch, || {
                    format!("cannot negate a {}", other.type_name())
                })),
            },
            NodeKind::Arithmetic(first, rest) => {
                let mut value = self.eval(first)?;
                for (op, operand) in rest {
                    self.pay(1)?;
                    let operand = self.eval(operand)?;
                    value = self.arithmetic(node, *op, &value, &operand)?;
                }
                Ok(value)
            }
            NodeKind::Compare(op, sides) => {
                let left = self.eval(&sides.0)?;
                let right = self.eval(&sides.1)?;
                Ok(truth(self.compare(node, *op, &left, &right)?))
            }
            NodeKind::Between(parts) => {
                let value = self.eval(&parts.0)?;
                let low = self.eval(&parts.1)?;
                let high = self.eval(&parts.2)?;
                let above = self.compare(node, CompareOp::Ge, &value, &low)?;
                let below = self.compare(node, CompareOp::Le, &value, &high)?;
                Ok(truth(and(above, below)))
            }
            NodeKind::In(value, tests) => {
                let value = self.eval(value)?;
                let mut result = Some(false);
                for test in tests {
                    let matched = match test {
                        Test::Compare(op, operand) => {
                            let operand = self.eval(operand)?;
                            self.compare(node, *op, &value, &operand)?
                        }
                        Test::Matches(operand) => {
                            let operand = self.eval(operand)?;
                            self.matches(node, &value, &operand)?
                        }
                    };
                    result = or(result, matched);
                    if result == Some(true) {
                        break;
                    }
                }
                Ok(truth(result))
            }
            NodeKind::And(operands) => self.logic(operands, false),
            NodeKind::Or(operands) => self.logic(operands, true),
            NodeKind::Not(operand) => {
                let value = self.eval(operand)?;
                Ok(truth(self.boolean(operand, &value).map(|b| !b)))
            }
            NodeKind::If(parts) => {
                let condition = self.eval(&parts.0)?;
                match self.boolean(&parts.0, &condition) {
                    Some(true) => self.eval(&parts.1),
                    _ => self.eval(&parts.2),
                }
            }
        }
    }

    fn call(&mut self, node: &Node, function: Function, arguments: &[Value]) -> Eval {
        // Every function with a single string parses it, byte by byte.
        if let [Value::String(text)] = arguments {
            self.pay(text.len())?;
        }
        match function.apply(arguments) {
            Ok(value) => self.built(value),
            Err(failure) => Ok(self.null(node, failure.kind, || failure.message(function))),
        }
    }

    fn variable(&mut self, node: &Node, name: &str) -> Eval {
        if let Some(value) = self.scopes.iter().rev().find_map(|s| s.get(name)) {
            return Ok(value.clone());
        }
        let Some(value) = self.cx.variables.get(name) else {
            return Ok(self.null(node, WarningKind::UnknownVariable, || {
                format!("there is no variable `{name}`")
            }));
        };
        self.check_depth(&value)?;
        Ok(value)
    }

    fn path(&mut self, node: &Node, value: &Value, key: &str) -> Eval {
        self.pay(1)?;
        match value {
            Value::Context(context) => Ok(match context.get(key) {
                Some(value) => value.clone(),
                None => self.null(node, WarningKind::UnknownKey, || {
                    format!("the context has no key `{key}`")
                }),
            }),
            // `list.key` collects the key from every element.
            Value::List(list) => {
                let values = list
                    .items()
                    .iter()
                    .map(|item| self.path(node, item, key))
                    .collect::<Eval<Vec<_>>>()?;
                self.built(List::new(values))
            }
            other => Ok(self.null(node, WarningKind::TypeMismatch, || {
                format!("a {} has no key `{key}`", other.type_name())
            })),
        }
    }

    fn bound(&mut self, bound: &BoundNode) -> Eval<Bound> {
        Ok(match bound {
            BoundNode::Unbounded => Bound::Unbounded,
            BoundNode::Included(node) => Bound::Included(self.eval(node)?),
            BoundNode::Excluded(node) => Bound::Excluded(self.eval(node)?),
        })
    }

    fn range(&mut self, node: &Node, start: Bound, end: Bound) -> Eval {
        // `null` is allowed as a bound; everything else must be ordered.
        let kind = |bound: &Bound| match bound.value() {
            None | Some(Value::Null) => None,
            Some(v) => Some((
                v.type_name(),
                matches!(v, Value::Number(_) | Value::String(_)),
            )),
        };
        let valid = match (kind(&start), kind(&end)) {
            (Some(a), Some(b)) => a.1 && a == b,
            (Some(a), None) | (None, Some(a)) => a.1,
            (None, None) => true,
        };
        if !valid {
            return Ok(self.null(node, WarningKind::TypeMismatch, || {
                "the bounds of a range must have the same, ordered type".to_owned()
            }));
        }
        self.built(Value::Range(Arc::new(Range::new(start, end))))
    }

    fn arithmetic(&mut self, node: &Node, op: ArithmeticOp, a: &Value, b: &Value) -> Eval {
        use ArithmeticOp::{Add, Div, Mul, Pow, Sub};
        match (a, b) {
            (Value::Number(a), Value::Number(b)) => {
                let result = match op {
                    Add => a.checked_add(b),
                    Sub => a.checked_sub(b),
                    Mul => a.checked_mul(b),
                    Div => a.checked_div(b),
                    Pow => a.checked_pow(b),
                };
                Ok(match result {
                    Some(n) => n.into(),
                    None => self.null(node, WarningKind::NoResult, || {
                        format!("{} has no result in the supported range", describe(op))
                    }),
                })
            }
            (Value::String(a), Value::String(b)) if op == Add => {
                let len = a.len() + b.len();
                self.pay(len)?;
                if len as u64 > self.cx.limits.max_value_weight {
                    return Err(LimitExceeded::ValueWeight);
                }
                self.built(Value::String([&**a, &**b].concat().into()))
            }
            _ => Ok(self.null(node, WarningKind::TypeMismatch, || {
                format!(
                    "{} does not accept a {} and a {}",
                    describe(op),
                    a.type_name(),
                    b.type_name()
                )
            })),
        }
    }

    /// `None` stands for `null`.
    fn compare(&mut self, node: &Node, op: CompareOp, a: &Value, b: &Value) -> Eval<Option<bool>> {
        let result = match op {
            CompareOp::Eq => self.equal(a, b)?,
            CompareOp::Ne => self.equal(a, b)?.map(|e| !e),
            CompareOp::Lt => self.order(a, b)?.map(Ordering::is_lt),
            CompareOp::Le => self.order(a, b)?.map(Ordering::is_le),
            CompareOp::Gt => self.order(a, b)?.map(Ordering::is_gt),
            CompareOp::Ge => self.order(a, b)?.map(Ordering::is_ge),
        };
        if result.is_none() {
            self.warn(node, WarningKind::TypeMismatch, || {
                format!(
                    "cannot compare a {} with a {}",
                    a.type_name(),
                    b.type_name()
                )
            });
        }
        Ok(result)
    }

    /// Equality (DMN 1.3 table 42): `null` equals only `null`; other values
    /// of different types are not comparable.
    fn equal(&mut self, a: &Value, b: &Value) -> Eval<Option<bool>> {
        self.pay(1)?;
        Ok(match (a, b) {
            (Value::Null, Value::Null) => Some(true),
            (Value::Null, _) | (_, Value::Null) => Some(false),
            (Value::Boolean(a), Value::Boolean(b)) => Some(a == b),
            (Value::Number(a), Value::Number(b)) => Some(a == b),
            (Value::String(a), Value::String(b)) => {
                self.pay(a.len().min(b.len()))?;
                Some(a == b)
            }
            (Value::List(a), Value::List(b)) => {
                if a.items().len() != b.items().len() {
                    return Ok(Some(false));
                }
                let mut result = Some(true);
                for (a, b) in a.items().iter().zip(b.items()) {
                    result = and(result, self.equal(a, b)?);
                    if result == Some(false) {
                        break;
                    }
                }
                result
            }
            (Value::Context(a), Value::Context(b)) => {
                if a.entries().len() != b.entries().len() {
                    return Ok(Some(false));
                }
                let mut result = Some(true);
                for (key, a) in a.entries() {
                    let equal = match b.get(key) {
                        Some(b) => self.equal(a, b)?,
                        None => Some(false),
                    };
                    result = and(result, equal);
                    if result == Some(false) {
                        break;
                    }
                }
                result
            }
            (Value::Range(a), Value::Range(b)) => {
                let start = self.equal_bounds(a.start(), b.start())?;
                let end = self.equal_bounds(a.end(), b.end())?;
                and(start, end)
            }
            _ => None,
        })
    }

    fn equal_bounds(&mut self, a: &Bound, b: &Bound) -> Eval<Option<bool>> {
        match (a, b) {
            (Bound::Unbounded, Bound::Unbounded) => Ok(Some(true)),
            (Bound::Included(a), Bound::Included(b)) | (Bound::Excluded(a), Bound::Excluded(b)) => {
                self.equal(a, b)
            }
            _ => Ok(Some(false)),
        }
    }

    fn order(&mut self, a: &Value, b: &Value) -> Eval<Option<Ordering>> {
        self.pay(1)?;
        Ok(match (a, b) {
            (Value::Number(a), Value::Number(b)) => Some(a.cmp(b)),
            (Value::String(a), Value::String(b)) => {
                self.pay(a.len().min(b.len()))?;
                Some(a.cmp(b))
            }
            _ => None,
        })
    }

    /// `value in test`: equal, inside a range, or one of a list of these.
    fn matches(&mut self, node: &Node, value: &Value, test: &Value) -> Eval<Option<bool>> {
        match test {
            Value::Range(range) => self.contains(node, range, value),
            Value::List(list) => {
                if matches!(value, Value::List(_)) && self.equal(value, test)? == Some(true) {
                    return Ok(Some(true));
                }
                // An element of another type is not a match (TCK 0072).
                for item in list.items() {
                    let matched = match item {
                        Value::Range(range) if !matches!(value, Value::Range(_)) => {
                            self.contains(node, range, value)?
                        }
                        item => self.equal(value, item)?,
                    };
                    if matched == Some(true) {
                        return Ok(Some(true));
                    }
                }
                Ok(Some(false))
            }
            _ => self.compare(node, CompareOp::Eq, value, test),
        }
    }

    fn contains(&mut self, node: &Node, range: &Range, value: &Value) -> Eval<Option<bool>> {
        let above = match range.start() {
            Bound::Unbounded => Some(true),
            Bound::Included(start) => self.compare(node, CompareOp::Ge, value, start)?,
            Bound::Excluded(start) => self.compare(node, CompareOp::Gt, value, start)?,
        };
        let below = match range.end() {
            Bound::Unbounded => Some(true),
            Bound::Included(end) => self.compare(node, CompareOp::Le, value, end)?,
            Bound::Excluded(end) => self.compare(node, CompareOp::Lt, value, end)?,
        };
        Ok(and(above, below))
    }

    /// A value in a logical position. `null` is part of the ternary logic,
    /// other types count as `null` with a warning.
    fn boolean(&mut self, node: &Node, value: &Value) -> Option<bool> {
        match value {
            Value::Boolean(b) => Some(*b),
            Value::Null => None,
            other => {
                self.warn(node, WarningKind::TypeMismatch, || {
                    format!("expected a boolean, found a {}", other.type_name())
                });
                None
            }
        }
    }

    /// `and` (`decisive` = false) and `or` (`decisive` = true). A decisive
    /// operand settles the result; the rest is not evaluated.
    fn logic(&mut self, operands: &[Node], decisive: bool) -> Eval {
        let mut result = Some(!decisive);
        for operand in operands {
            let value = self.eval(operand)?;
            match self.boolean(operand, &value) {
                Some(b) if b == decisive => return Ok(decisive.into()),
                Some(_) => {}
                None => result = None,
            }
        }
        Ok(truth(result))
    }
}

fn truth(value: Option<bool>) -> Value {
    value.map_or(Value::Null, Value::Boolean)
}

fn and(a: Option<bool>, b: Option<bool>) -> Option<bool> {
    match (a, b) {
        (Some(false), _) | (_, Some(false)) => Some(false),
        (Some(true), Some(true)) => Some(true),
        _ => None,
    }
}

fn or(a: Option<bool>, b: Option<bool>) -> Option<bool> {
    and(a.map(|a| !a), b.map(|b| !b)).map(|r| !r)
}

fn describe(op: ArithmeticOp) -> &'static str {
    match op {
        ArithmeticOp::Add => "`+`",
        ArithmeticOp::Sub => "`-`",
        ArithmeticOp::Mul => "`*`",
        ArithmeticOp::Div => "`/`",
        ArithmeticOp::Pow => "`**`",
    }
}
