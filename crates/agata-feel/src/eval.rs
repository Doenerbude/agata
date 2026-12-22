//! Tree-walking evaluator. Type errors give `null` and a warning; only
//! exceeded limits stop the evaluation (ADR-0036, ADR-0037).

use std::cmp::Ordering;
use std::collections::HashMap;
use std::ops::{ControlFlow, Range as Span};
use std::sync::Arc;

use crate::ast::{ArithmeticOp, BoundNode, CompareOp, Domain, Loop, Node, NodeKind, Test};
use crate::builtins::{Call, Failure, Function, SERIES_STEPS};
use crate::limits::{self, LimitExceeded, Limits};
use crate::loops::Cursor;
use crate::number::Number;
use crate::quote::quote_name;
use crate::temporal::{self, Now};
use crate::value::{BASE_WEIGHT, Bound, Context, List, Range, Value};

/// Warnings kept per evaluation. Further ones are dropped, and one of the kind
/// [`WarningKind::Truncated`] follows the kept ones.
pub const MAX_WARNINGS: usize = 32;

/// Gives an expression its variables.
pub trait Variables {
    /// The value of `name`, or `None` if there is no such variable.
    ///
    /// This must be cheap: a reference costs one step, whatever the size of
    /// the value.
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
    /// What `now()` and `today()` see. It is given here, so it cannot change
    /// during an evaluation.
    pub now: &'a Now,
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
    /// Not a mistake of its own: there were more warnings than are kept.
    Truncated,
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
            partial: "partial".into(),
            warnings: Vec::new(),
        };
        let value = evaluator.eval(&self.root)?;
        Ok(Evaluated {
            value,
            warnings: evaluator.warnings,
        })
    }
}

/// Bytes of a name or key that one step pays for hashing and comparing. Loops
/// repeat this work without limit, so long names are not free.
const NAME_BYTES_PER_STEP: usize = 64;

/// Steps of `/`, which costs far more than the other operators: the quotient
/// is computed to 100 digits.
const QUOTIENT_STEPS: usize = 30;

/// Steps of a power, paid before the work. A whole exponent takes one
/// multiplication or two for each of its bits, and a negative one also a
/// division; any other power costs as much as `log` and `exp` together.
fn power_steps(exponent: &Number) -> usize {
    match exponent.to_i64() {
        Some(n) => {
            let quotient = if n < 0 { QUOTIENT_STEPS } else { 0 };
            quotient + 4 * (i64::BITS - n.unsigned_abs().leading_zeros()) as usize
        }
        None => 2 * SERIES_STEPS,
    }
}

struct Evaluator<'a> {
    cx: EvalContext<'a>,
    steps_left: u64,
    /// Entries of the contexts being built and variables of the loops being
    /// run, innermost last.
    scopes: Vec<HashMap<Arc<str>, Value>>,
    /// The name under which a `for` body sees the results so far.
    partial: Arc<str>,
    warnings: Vec<Warning>,
}

type Eval<T = Value> = Result<T, LimitExceeded>;

impl Evaluator<'_> {
    fn pay(&mut self, steps: usize) -> Eval<()> {
        limits::pay(&mut self.steps_left, steps)
    }

    fn pay_name(&mut self, name: &str) -> Eval<()> {
        self.pay(name.len() / NAME_BYTES_PER_STEP)
    }

    /// Adds a warning. The message is only built if it is kept.
    fn warn(&mut self, node: &Node, kind: WarningKind, message: impl FnOnce() -> String) {
        let (kind, message) = match self.warnings.len().cmp(&MAX_WARNINGS) {
            Ordering::Less => (kind, message()),
            Ordering::Equal => (WarningKind::Truncated, "there are more warnings".to_owned()),
            Ordering::Greater => return,
        };
        self.warnings.push(Warning {
            kind,
            span: node.span.start as usize..node.span.end as usize,
            message,
        });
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

    /// Counts a part of a value under construction, so that it is not first
    /// collected in full and then rejected.
    fn add_weight(&self, total: &mut u64, weight: u64) -> Eval<()> {
        *total = total.saturating_add(weight);
        if *total > self.cx.limits.max_value_weight {
            return Err(LimitExceeded::ValueWeight);
        }
        Ok(())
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
                self.call(node, function, &arguments)
            }
            NodeKind::Path(base, keys) => {
                let mut value = self.eval(base)?;
                for key in keys {
                    value = self.path(node, &value, key)?;
                }
                Ok(value)
            }
            NodeKind::List(items) => {
                let mut weight = 0;
                let mut values = Vec::with_capacity(items.len());
                for item in items {
                    let value = self.eval(item)?;
                    self.add_weight(&mut weight, value.weight())?;
                    values.push(value);
                }
                self.built(List::new(values))
            }
            NodeKind::Context(entries) => {
                self.scopes.push(HashMap::new());
                let mut weight = 0;
                let mut values = Vec::with_capacity(entries.len());
                for (key, entry) in entries {
                    self.pay_name(key)?;
                    let value = self.eval(entry)?;
                    self.add_weight(&mut weight, value.weight())?;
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
                other => match temporal::negate(&other) {
                    Some(Ok(value)) => self.built(value),
                    Some(Err(_)) => Ok(self.null(node, WarningKind::NoResult, || {
                        "`-` has no result in the supported range".to_owned()
                    })),
                    None => Ok(self.null(node, WarningKind::TypeMismatch, || {
                        format!("cannot negate a {}", other.type_name())
                    })),
                },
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
                Ok(truth(self.compare(node, *op, &left, &right)?.ok()))
            }
            NodeKind::Between(parts) => {
                let value = self.eval(&parts.0)?;
                let low = self.eval(&parts.1)?;
                let high = self.eval(&parts.2)?;
                let above = self.compare(node, CompareOp::Ge, &value, &low)?.ok();
                let below = self.compare(node, CompareOp::Le, &value, &high)?.ok();
                Ok(truth(and(above, below)))
            }
            NodeKind::In(value, tests) => {
                let value = self.eval(value)?;
                let mut result = Some(false);
                for test in tests {
                    let matched = match test {
                        Test::Compare(op, operand) => {
                            let operand = self.eval(operand)?;
                            self.compare(node, *op, &value, &operand)?.ok()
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
                if condition == Value::Null {
                    self.warn(&parts.0, WarningKind::TypeMismatch, || {
                        "`if` got null instead of a boolean and takes `else`".to_owned()
                    });
                }
                match self.boolean(&parts.0, &condition) {
                    Some(true) => self.eval(&parts.1),
                    _ => self.eval(&parts.2),
                }
            }
            NodeKind::For(over) => self.for_loop(node, over),
            NodeKind::Quantified { every, over } => self.quantified(node, over, !every),
        }
    }

    fn for_loop(&mut self, node: &Node, over: &Loop) -> Eval {
        let mut results = List::new([]);
        let complete = self.each_round(node, over, |this| {
            let name = this.partial.clone();
            if over.shows_partial {
                this.bind(name.clone(), results.clone().into());
            }
            let value = this.eval(&over.body)?;
            if over.shows_partial {
                this.unbind(&name);
            }
            // The body may have kept the results, as in `return partial`.
            // Then they are copied, which costs steps.
            if results.is_shared() {
                this.pay(results.items().len())?;
            }
            results.push(value);
            // While it grows, not only when it is complete.
            this.built(results.clone())?;
            Ok(ControlFlow::Continue(()))
        })?;
        Ok(match complete {
            true => results.into(),
            false => Value::Null,
        })
    }

    /// `some` (`decisive` = true) and `every` (`decisive` = false): `or` and
    /// `and` over all rounds.
    fn quantified(&mut self, node: &Node, over: &Loop, decisive: bool) -> Eval {
        let mut result = Some(!decisive);
        let complete = self.each_round(node, over, |this| {
            let value = this.eval(&over.body)?;
            Ok(match this.boolean(&over.body, &value) {
                Some(b) if b == decisive => {
                    result = Some(decisive);
                    ControlFlow::Break(())
                }
                Some(_) => ControlFlow::Continue(()),
                None => {
                    result = None;
                    ControlFlow::Continue(())
                }
            })
        })?;
        Ok(truth(result.filter(|_| complete)))
    }

    /// Runs `body` with the variables bound to every combination of the values
    /// of their domains, the last one changing fastest. `false` if a domain
    /// cannot be iterated. No recursion: an expression may have thousands of
    /// variables.
    fn each_round(
        &mut self,
        node: &Node,
        over: &Loop,
        mut body: impl FnMut(&mut Self) -> Eval<ControlFlow<()>>,
    ) -> Eval<bool> {
        self.scopes.push(HashMap::new());
        let mut cursors = Vec::new();
        let mut complete = true;
        let mut next_domain = over.iterations.first();
        loop {
            if let Some(iteration) = next_domain.take() {
                let Some(cursor) = self.cursor(node, &iteration.domain)? else {
                    complete = false;
                    break;
                };
                cursors.push(cursor);
            }
            let Some(level) = cursors.len().checked_sub(1) else {
                break;
            };
            let name = &over.iterations[level].name;
            let Some(value) = cursors[level].next() else {
                // Its domain must not see this variable when it starts again.
                self.pay_name(name)?;
                self.unbind(name);
                cursors.pop();
                continue;
            };
            self.pay(1)?;
            self.pay_name(name)?;
            self.bind(name.clone(), value);
            next_domain = over.iterations.get(level + 1);
            if next_domain.is_none() && body(self)?.is_break() {
                break;
            }
        }
        self.scopes.pop();
        Ok(complete)
    }

    fn bind(&mut self, name: Arc<str>, value: Value) {
        if let Some(scope) = self.scopes.last_mut() {
            scope.insert(name, value);
        }
    }

    fn unbind(&mut self, name: &str) {
        if let Some(scope) = self.scopes.last_mut() {
            scope.remove(name);
        }
    }

    /// The values of a domain, or `None` with a warning.
    fn cursor(&mut self, node: &Node, domain: &Domain) -> Eval<Option<Cursor>> {
        let cursor = match domain {
            Domain::Of(list) => Cursor::over(&self.eval(list)?),
            Domain::Between(ends) => {
                let start = self.eval(&ends.0)?;
                let end = self.eval(&ends.1)?;
                Cursor::between(&start, &end, false, false)
            }
        };
        if cursor.is_none() {
            self.warn(node, WarningKind::TypeMismatch, || {
                "a loop needs a list, or a range of whole numbers or of dates; a range value must not run downwards"
                    .to_owned()
            });
        }
        Ok(cursor)
    }

    fn call(&mut self, node: &Node, function: &Function, arguments: &[Value]) -> Eval {
        let mut call = Call {
            now: self.cx.now,
            limits: self.cx.limits,
            steps_left: &mut self.steps_left,
        };
        match function.apply(arguments, &mut call) {
            // `string` of a string is that string: nothing is built, and
            // a large input alone does not count (ADR-0037).
            Ok(Value::String(value)) if matches!(arguments, [Value::String(a)] if Arc::ptr_eq(a, &value)) => {
                Ok(Value::String(value))
            }
            Ok(value) => self.built(value),
            Err(Failure::Null(why)) => Ok(self.null(node, why.kind, || why.message(function))),
            Err(Failure::Limit(limit)) => Err(limit),
        }
    }

    /// Looks `name` up in the scopes, innermost first. Each scope that is
    /// searched hashes the name again; the first one is part of the step of
    /// the reference.
    fn local(&mut self, name: &str) -> Eval<Option<Value>> {
        self.pay_name(name)?;
        for searched in 0..self.scopes.len() {
            if searched > 0 {
                self.pay(1)?;
                self.pay_name(name)?;
            }
            let scope = &self.scopes[self.scopes.len() - 1 - searched];
            if let Some(value) = scope.get(name) {
                return Ok(Some(value.clone()));
            }
        }
        Ok(None)
    }

    fn variable(&mut self, node: &Node, name: &str) -> Eval {
        if let Some(value) = self.local(name)? {
            return Ok(value);
        }
        let Some(value) = self.cx.variables.get(name) else {
            return Ok(self.null(node, WarningKind::UnknownVariable, || {
                format!("there is no variable `{}`", quote_name(name))
            }));
        };
        self.check_depth(&value)?;
        Ok(value)
    }

    /// `list.key` collects the key from every element, also in nested lists.
    /// `weight` is that of the whole result so far.
    fn path_of_list(&mut self, node: &Node, list: &List, key: &str, weight: &mut u64) -> Eval {
        self.add_weight(weight, BASE_WEIGHT)?;
        let mut values = Vec::new();
        for item in list.items() {
            values.push(if let Value::List(inner) = item {
                self.pay(1)?;
                self.path_of_list(node, inner, key, weight)?
            } else {
                let value = self.path(node, item, key)?;
                self.add_weight(weight, value.weight())?;
                value
            });
        }
        self.built(List::new(values))
    }

    fn path(&mut self, node: &Node, value: &Value, key: &str) -> Eval {
        self.pay(1)?;
        self.pay_name(key)?;
        match value {
            Value::Context(context) => Ok(match context.get(key) {
                Some(value) => value.clone(),
                None => self.null(node, WarningKind::UnknownKey, || {
                    format!("the context has no key `{}`", quote_name(key))
                }),
            }),
            Value::List(list) => self.path_of_list(node, list, key, &mut 0),
            other => match temporal::property(other, key) {
                Some(Ok(value)) => self.built(value),
                Some(Err(temporal::NoProperty::Key)) => {
                    Ok(self.null(node, WarningKind::UnknownKey, || {
                        format!(
                            "a {} has no property `{}`",
                            other.type_name(),
                            quote_name(key)
                        )
                    }))
                }
                Some(Err(temporal::NoProperty::Offset)) => {
                    Ok(self.null(node, WarningKind::NoResult, || {
                        "the offset of a time in this zone depends on the date".to_owned()
                    }))
                }
                None => Ok(self.null(node, WarningKind::TypeMismatch, || {
                    format!("a {} has no key `{}`", other.type_name(), quote_name(key))
                })),
            },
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
                matches!(v, Value::Number(_) | Value::String(_)) || temporal::order(v, v).is_some(),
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
        if let (Some(a), Some(b)) = (start.value(), end.value())
            && let Some(Err(advice)) = temporal::order(a, b)
        {
            return Ok(self.null(node, WarningKind::TypeMismatch, || {
                format!("the bounds of a range cannot be compared: {advice}")
            }));
        }
        self.built(Value::Range(Arc::new(Range::new(start, end))))
    }

    fn arithmetic(&mut self, node: &Node, op: ArithmeticOp, a: &Value, b: &Value) -> Eval {
        use ArithmeticOp::{Add, Div, Mul, Pow, Sub};
        // Paid whatever the types: durations divide too.
        if op == Div {
            self.pay(QUOTIENT_STEPS)?;
        }
        match (a, b) {
            (Value::Number(a), Value::Number(b)) => {
                if op == Pow {
                    self.pay(power_steps(b))?;
                }
                let result = match op {
                    Add => a.checked_add(b),
                    Sub => a.checked_sub(b),
                    Mul => a.checked_mul(b),
                    Div => a.checked_div(b),
                    Pow => a.checked_pow(b),
                };
                Ok(match result {
                    Some(n) => n.into(),
                    None => self.no_result(node, op),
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
            _ => match temporal::arithmetic(op, a, b) {
                Some(Ok(value)) => self.built(value),
                Some(Err(temporal::Failure::NoResult)) => Ok(self.no_result(node, op)),
                Some(Err(temporal::Failure::Undecided(advice))) => {
                    Ok(self.null(node, WarningKind::TypeMismatch, || {
                        format!("{}: {advice}", not_accepted(op, a, b))
                    }))
                }
                None => Ok(self.null(node, WarningKind::TypeMismatch, || not_accepted(op, a, b))),
            },
        }
    }

    fn no_result(&mut self, node: &Node, op: ArithmeticOp) -> Value {
        self.null(node, WarningKind::NoResult, || {
            format!("{} has no result in the supported range", describe(op))
        })
    }

    /// Compares, and warns if there is no answer.
    fn compare(&mut self, node: &Node, op: CompareOp, a: &Value, b: &Value) -> Eval<Answer> {
        let answer = match op {
            CompareOp::Eq => self.equal(a, b)?,
            CompareOp::Ne => self.equal(a, b)?.map(|e| !e),
            CompareOp::Lt => self.order(a, b)?.map(Ordering::is_lt),
            CompareOp::Le => self.order(a, b)?.map(Ordering::is_le),
            CompareOp::Gt => self.order(a, b)?.map(Ordering::is_gt),
            CompareOp::Ge => self.order(a, b)?.map(Ordering::is_ge),
        };
        if let Err(why) = answer {
            self.warn_incomparable(node, a, b, why);
        }
        Ok(answer)
    }

    fn warn_incomparable(&mut self, node: &Node, a: &Value, b: &Value, why: NoAnswer) {
        self.warn(node, WarningKind::TypeMismatch, || {
            let types = format!(
                "cannot compare a {} with a {}",
                a.type_name(),
                b.type_name()
            );
            match why {
                NoAnswer::Types => types,
                NoAnswer::Undecided(advice) => format!("{types}: {advice}"),
            }
        });
    }

    /// Equality (DMN 1.3 table 42): `null` equals only `null`; other values
    /// of different types are not comparable.
    fn equal(&mut self, a: &Value, b: &Value) -> Eval<Answer> {
        self.pay(1)?;
        Ok(match (a, b) {
            (Value::Null, Value::Null) => Ok(true),
            (Value::Null, _) | (_, Value::Null) => Ok(false),
            (Value::Boolean(a), Value::Boolean(b)) => Ok(a == b),
            (Value::Number(a), Value::Number(b)) => Ok(a == b),
            (Value::String(a), Value::String(b)) => {
                self.pay(a.len().min(b.len()))?;
                Ok(a == b)
            }
            (Value::List(a), Value::List(b)) => {
                if a.items().len() != b.items().len() {
                    return Ok(Ok(false));
                }
                let mut result = Ok(true);
                for (a, b) in a.items().iter().zip(b.items()) {
                    result = both(result, self.equal(a, b)?);
                    if result == Ok(false) {
                        break;
                    }
                }
                result
            }
            (Value::Context(a), Value::Context(b)) => {
                if a.entries().len() != b.entries().len() {
                    return Ok(Ok(false));
                }
                let mut result = Ok(true);
                // A lookup compares the key with up to this many keys of `b`.
                let comparisons = b.entries().len().next_power_of_two().ilog2() as usize + 1;
                for (key, a) in a.entries() {
                    self.pay(key.len().saturating_mul(comparisons))?;
                    let equal = match b.get(key) {
                        Some(b) => self.equal(a, b)?,
                        None => Ok(false),
                    };
                    result = both(result, equal);
                    if result == Ok(false) {
                        break;
                    }
                }
                result
            }
            (Value::Range(a), Value::Range(b)) => {
                let start = self.equal_bounds(a.start(), b.start())?;
                let end = self.equal_bounds(a.end(), b.end())?;
                both(start, end)
            }
            _ => match temporal::order(a, b) {
                Some(order) => order.map(Ordering::is_eq).map_err(NoAnswer::Undecided),
                None => Err(NoAnswer::Types),
            },
        })
    }

    fn equal_bounds(&mut self, a: &Bound, b: &Bound) -> Eval<Answer> {
        match (a, b) {
            (Bound::Unbounded, Bound::Unbounded) => Ok(Ok(true)),
            (Bound::Included(a), Bound::Included(b)) | (Bound::Excluded(a), Bound::Excluded(b)) => {
                self.equal(a, b)
            }
            _ => Ok(Ok(false)),
        }
    }

    fn order(&mut self, a: &Value, b: &Value) -> Eval<Answer<Ordering>> {
        self.pay(1)?;
        Ok(match (a, b) {
            (Value::Number(a), Value::Number(b)) => Ok(a.cmp(b)),
            (Value::String(a), Value::String(b)) => {
                self.pay(a.len().min(b.len()))?;
                Ok(a.cmp(b))
            }
            _ => match temporal::order(a, b) {
                Some(order) => order.map_err(NoAnswer::Undecided),
                None => Err(NoAnswer::Types),
            },
        })
    }

    /// `value in test`: equal, inside a range, or one of a list of these.
    fn matches(&mut self, node: &Node, value: &Value, test: &Value) -> Eval<Option<bool>> {
        match test {
            Value::Range(range) => Ok(self.contains(node, range, value)?.ok()),
            Value::List(list) => {
                // An element of another type is not a match (TCK 0072), but
                // one that cannot be decided leaves the result open.
                let mut open = false;
                let warned = self.warnings.len();
                // The first such comparison that has not warned yet.
                let mut unwarned = None;
                if matches!(value, Value::List(_)) {
                    match self.equal(value, test)? {
                        Ok(true) => return Ok(Some(true)),
                        Err(why @ NoAnswer::Undecided(_)) => unwarned = Some((test, why)),
                        _ => {}
                    }
                }
                for item in list.items() {
                    let answer = match item {
                        Value::Range(range) if !matches!(value, Value::Range(_)) => {
                            let answer = self.contains(node, range, value)?;
                            open |= matches!(answer, Err(NoAnswer::Undecided(_)));
                            answer
                        }
                        item => {
                            let answer = self.equal(value, item)?;
                            if let Err(why @ NoAnswer::Undecided(_)) = answer {
                                unwarned.get_or_insert((item, why));
                            }
                            answer
                        }
                    };
                    if answer == Ok(true) {
                        // The match settles what the elements before it left open.
                        self.warnings.truncate(warned);
                        return Ok(Some(true));
                    }
                }
                if let Some((other, why)) = unwarned {
                    self.warn_incomparable(node, value, other, why);
                    open = true;
                }
                Ok((!open).then_some(false))
            }
            _ => Ok(self.compare(node, CompareOp::Eq, value, test)?.ok()),
        }
    }

    fn contains(&mut self, node: &Node, range: &Range, value: &Value) -> Eval<Answer> {
        let above = match range.start() {
            Bound::Unbounded => Ok(true),
            Bound::Included(start) => self.compare(node, CompareOp::Ge, value, start)?,
            Bound::Excluded(start) => self.compare(node, CompareOp::Gt, value, start)?,
        };
        let below = match range.end() {
            Bound::Unbounded => Ok(true),
            Bound::Included(end) => self.compare(node, CompareOp::Le, value, end)?,
            Bound::Excluded(end) => self.compare(node, CompareOp::Lt, value, end)?,
        };
        Ok(both(above, below))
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

/// The result of a comparison, or why there is none.
type Answer<T = bool> = Result<T, NoAnswer>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NoAnswer {
    /// The types cannot be compared.
    Types,
    /// Two temporal values of one type cannot be compared; holds what to do.
    Undecided(&'static str),
}

/// `and` for answers. Of two reasons it keeps the one with advice.
fn both(a: Answer, b: Answer) -> Answer {
    match (a, b) {
        (Ok(false), _) | (_, Ok(false)) => Ok(false),
        (Ok(true), Ok(true)) => Ok(true),
        (Err(why @ NoAnswer::Undecided(_)), _) => Err(why),
        (_, Err(why)) | (Err(why), _) => Err(why),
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

fn not_accepted(op: ArithmeticOp, a: &Value, b: &Value) -> String {
    format!(
        "{} does not accept a {} and a {}",
        describe(op),
        a.type_name(),
        b.type_name()
    )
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
