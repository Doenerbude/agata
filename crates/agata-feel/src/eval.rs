//! Tree-walking evaluator. Type errors give `null` and a warning; only
//! exceeded limits stop the evaluation (ADR-0036, ADR-0037). In JUEL mode,
//! `null` has other rules and a failed operation is an error (ADR-0053).

use std::cmp::Ordering;
use std::collections::HashMap;
use std::ops::{ControlFlow, Range as Span};
use std::sync::Arc;

use crate::ast::{
    ArithmeticOp, BoundNode, CompareOp, Domain, Loop, Node, NodeKind, Selector, Test,
};
use crate::builtins::{Call, Failure, Function, SERIES_STEPS};
use crate::juel::EvalError;
use crate::limits::{LimitExceeded, Limits};
use crate::loops::Cursor;
use crate::number::Number;
use crate::quote::quote_name;
use crate::steps::{Answer, NoAnswer, StepBudget, Steps, both};
use crate::temporal::{self, Now};
use crate::value::{BASE_WEIGHT, Bound, Context, List, Range, Value};

/// Warnings kept per evaluation. Further ones are dropped, and one of the kind
/// [`WarningKind::Truncated`] follows the kept ones.
pub const MAX_WARNINGS: usize = 32;

/// Gives an expression its variables.
pub trait Variables {
    /// The value of `name`, or `None` if there is no such variable.
    ///
    /// This must be cheap: the steps of a reference do not depend on the size
    /// of the value.
    fn get(&self, name: &str) -> Option<Value>;

    /// The number whose logarithm is the price of one [`Self::get`]: for a
    /// single map, how many variables it has. A chain of maps that are searched
    /// one after the other returns the product of their numbers. 0 only if the
    /// search does not depend on the number; a wrapper forwards the call.
    fn count(&self) -> usize;
}

impl Variables for Context {
    fn get(&self, name: &str) -> Option<Value> {
        Context::get(self, name).cloned()
    }

    fn count(&self) -> usize {
        self.entries().len()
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
    /// The first unknown variable that the evaluation read, also if its warning
    /// was dropped. A part that is skipped reads nothing.
    ///
    /// Not reported is a name that may be a missing key of an element: inside a
    /// filter, at any depth, that looks at a context or at `null`, or whose
    /// list is empty (ADR-0060 point 3). A key in a path, as in `order.totl`,
    /// is no variable. An expression from JUEL fails instead.
    pub unknown_variable: Option<Warning>,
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
    /// A path leads to a key that does not exist. In an expression from JUEL
    /// also a position, which is a key there.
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

    #[cfg(test)]
    pub(crate) fn root(&self) -> &Node {
        &self.root
    }

    /// About how many bytes the expression has on the heap, for a cache with a
    /// limit. It can be far more than the length of its text.
    pub fn heap_size(&self) -> usize {
        self.root.heap()
    }

    /// Evaluates the expression.
    ///
    /// # Errors
    ///
    /// Only if one of the [`Limits`] is exceeded.
    pub fn evaluate(&self, cx: &EvalContext<'_>) -> Result<Evaluated, LimitExceeded> {
        self.evaluate_within(cx, &mut StepBudget::new(cx.limits.max_steps))
    }

    /// [`Self::evaluate`] with a budget that several evaluations share. The
    /// steps that this one takes are charged also if it fails.
    ///
    /// # Errors
    ///
    /// Also [`LimitExceeded::Budget`], if the budget ends before
    /// [`Limits::max_steps`].
    pub fn evaluate_within(
        &self,
        cx: &EvalContext<'_>,
        budget: &mut StepBudget,
    ) -> Result<Evaluated, LimitExceeded> {
        match self.run(cx, Mode::Feel, budget) {
            Ok(result) => Ok(result),
            Err(EvalError::Limit(limit)) => Err(limit),
            // Only JUEL mode fails this way. In FEEL it is `null`.
            Err(EvalError::Failed(why)) => Ok(Evaluated {
                value: Value::Null,
                warnings: vec![*why],
                unknown_variable: None,
            }),
        }
    }

    pub(crate) fn run(
        &self,
        cx: &EvalContext<'_>,
        mode: Mode,
        budget: &mut StepBudget,
    ) -> Result<Evaluated, EvalError> {
        budget.run(cx.limits.max_steps, |steps| {
            let mut evaluator = Evaluator {
                cx: *cx,
                steps,
                scopes: Vec::new(),
                partial: "partial".into(),
                warnings: Vec::new(),
                unknown_variable: None,
                in_empty_list: false,
                juel: mode == Mode::Juel,
            };
            let value = evaluator.eval(&self.root)?;
            Ok(Evaluated {
                value,
                warnings: evaluator.warnings,
                unknown_variable: evaluator.unknown_variable,
            })
        })
    }
}

/// Whose rules an evaluation follows.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    Feel,
    /// ADR-0053. The steps are the same.
    Juel,
}

/// Steps of a sum, difference or product of two numbers besides those of the
/// operator: the digits are aligned, multiplied and rounded.
const NUMBER_STEPS: usize = 1;

/// Steps of `/`: the quotient is computed to 80 digits.
const QUOTIENT_STEPS: usize = 10;

/// Steps for each bit of a whole exponent.
const EXPONENT_BIT_STEPS: usize = 6;

/// Steps of a power, paid before the work. A whole exponent takes one
/// multiplication or two for each of its bits, and a negative one also a
/// division; any other power costs as much as `log` and `exp` together.
fn power_steps(exponent: &Number) -> usize {
    match exponent.to_i64() {
        Some(n) => {
            let quotient = if n < 0 { QUOTIENT_STEPS } else { 0 };
            quotient + EXPONENT_BIT_STEPS * (i64::BITS - n.unsigned_abs().leading_zeros()) as usize
        }
        None => 2 * SERIES_STEPS,
    }
}

struct Evaluator<'a> {
    cx: EvalContext<'a>,
    steps: &'a mut Steps,
    /// Innermost last.
    scopes: Vec<Scope>,
    /// The name under which a `for` body sees the results so far.
    partial: Arc<str>,
    warnings: Vec<Warning>,
    /// [`Evaluated::unknown_variable`]
    unknown_variable: Option<Warning>,
    /// Inside a filter over an empty list. A name may be a key that its
    /// elements would have, so warnings are neither built nor kept.
    in_empty_list: bool,
    /// [`Mode::Juel`]
    juel: bool,
}

/// Names that hide those of the scopes around them.
enum Scope {
    /// The entries of a context being built or the variables of a loop.
    Names(HashMap<Arc<str>, Value>),
    /// The element that a filter looks at: `item`, and the entries of a
    /// context, which also hide `item` (TCK 0069).
    Element(Value),
}

impl Scope {
    fn get(&self, name: &str) -> Option<&Value> {
        match self {
            Self::Names(names) => names.get(name),
            Self::Element(element) => {
                let entry = match element {
                    Value::Context(context) => context.get(name),
                    _ => None,
                };
                entry.or_else(|| (name == "item").then_some(element))
            }
        }
    }
}

fn warning(node: &Node, kind: WarningKind, message: String) -> Warning {
    Warning {
        kind,
        span: node.span.start as usize..node.span.end as usize,
        message,
    }
}

type Eval<T = Value> = Result<T, EvalError>;

impl Evaluator<'_> {
    fn pay(&mut self, steps: usize) -> Eval<()> {
        Ok(self.steps.pay(steps)?)
    }

    fn pay_name(&mut self, name: &str) -> Eval<()> {
        Ok(self.steps.pay_name(name)?)
    }

    /// Adds a warning. The message is only built if it is kept.
    fn warn(&mut self, node: &Node, kind: WarningKind, message: impl FnOnce() -> String) {
        if self.in_empty_list {
            return;
        }
        let (kind, message) = match self.warnings.len().cmp(&MAX_WARNINGS) {
            Ordering::Less => (kind, message()),
            Ordering::Equal => (WarningKind::Truncated, "there are more warnings".to_owned()),
            Ordering::Greater => return,
        };
        self.warnings.push(warning(node, kind, message));
    }

    /// An operation has no result: a warning, or an error in JUEL mode.
    fn fail(
        &mut self,
        node: &Node,
        kind: WarningKind,
        message: impl FnOnce() -> String,
    ) -> Eval<()> {
        if self.juel {
            return Err(EvalError::Failed(Box::new(warning(node, kind, message()))));
        }
        self.warn(node, kind, message);
        Ok(())
    }

    /// [`Self::fail`] for an operation that is `null` in FEEL.
    fn null(&mut self, node: &Node, kind: WarningKind, message: impl FnOnce() -> String) -> Eval {
        self.fail(node, kind, message)?;
        Ok(Value::Null)
    }

    /// A key or position that does not exist: `null` with a warning in JUEL
    /// mode too.
    fn absent(
        &mut self,
        node: &Node,
        kind: WarningKind,
        message: impl FnOnce() -> String,
    ) -> Value {
        self.warn(node, kind, message);
        Value::Null
    }

    /// In JUEL mode, the operator in front of a message that does not name it.
    fn operator(&self, name: &str) -> String {
        if self.juel {
            format!("`{name}`: ")
        } else {
            String::new()
        }
    }

    /// Checks a value that the expression has built.
    fn built(&self, value: impl Into<Value>) -> Eval {
        let value = value.into();
        self.check_depth(&value)?;
        if value.weight() > self.cx.limits.max_value_weight {
            return Err(LimitExceeded::ValueWeight.into());
        }
        Ok(value)
    }

    /// Counts a part of a value under construction, so that it is not first
    /// collected in full and then rejected.
    fn add_weight(&self, total: &mut u64, weight: u64) -> Eval<()> {
        *total = total.saturating_add(weight);
        if *total > self.cx.limits.max_value_weight {
            return Err(LimitExceeded::ValueWeight.into());
        }
        Ok(())
    }

    fn check_depth(&self, value: &Value) -> Eval<()> {
        if value.depth() > self.cx.limits.max_value_depth {
            return Err(LimitExceeded::ValueDepth.into());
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
            NodeKind::Path(base, selectors) => {
                let mut value = self.eval(base)?;
                for selector in selectors {
                    value = match selector {
                        Selector::Key(key) => self.path(node, &value, key)?,
                        Selector::Filter(filter) => self.filter(filter, &value)?,
                    };
                }
                Ok(value)
            }
            NodeKind::InstanceOf(value, wanted) => {
                let value = self.eval(value)?;
                Ok(wanted.holds(&value, self.steps)?.into())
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
                self.scopes.push(Scope::Names(HashMap::new()));
                let mut weight = 0;
                let mut values = Vec::with_capacity(entries.len());
                for (key, entry) in entries {
                    self.pay_name(key)?;
                    let value = self.eval(entry)?;
                    self.add_weight(&mut weight, value.weight())?;
                    self.bind(key.clone(), value.clone());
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
                Value::Null if self.juel => Ok(0.into()),
                other if self.juel => self.cannot_negate(node, &other),
                other => match temporal::negate(&other) {
                    Some(Ok(value)) => self.built(value),
                    Some(Err(_)) => self.null(node, WarningKind::NoResult, || {
                        "`-` has no result in the supported range".to_owned()
                    }),
                    None => self.cannot_negate(node, &other),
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
                Ok(truth(self.boolean(operand, "not", &value)?.map(|b| !b)))
            }
            NodeKind::If(parts) => {
                let condition = self.eval(&parts.0)?;
                if condition == Value::Null && !self.juel {
                    self.warn(&parts.0, WarningKind::TypeMismatch, || {
                        "`if` got null instead of a boolean and takes `else`".to_owned()
                    });
                }
                match self.boolean(&parts.0, "if", &condition)? {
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
            Ok(match this.boolean(&over.body, "satisfies", &value)? {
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
        self.scopes.push(Scope::Names(HashMap::new()));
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
        if let Some(Scope::Names(scope)) = self.scopes.last_mut() {
            scope.insert(name, value);
        }
    }

    fn unbind(&mut self, name: &str) {
        if let Some(Scope::Names(scope)) = self.scopes.last_mut() {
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
            self.fail(node, WarningKind::TypeMismatch, || {
                "a loop needs a list, or a range of whole numbers or of dates; a range value must not run downwards"
                    .to_owned()
            })?;
        }
        Ok(cursor)
    }

    fn call(&mut self, node: &Node, function: &Function, arguments: &[Value]) -> Eval {
        let mut call = Call {
            now: self.cx.now,
            limits: self.cx.limits,
            steps: self.steps,
            selects: false,
        };
        let result = function.apply(arguments, &mut call);
        let selects = call.selects;
        match result {
            Ok(value) if selects => Ok(value),
            // `string` of a string is that string: nothing is built, and
            // a large input alone does not count (ADR-0037).
            Ok(Value::String(value)) if matches!(arguments, [Value::String(a)] if Arc::ptr_eq(a, &value)) => {
                Ok(Value::String(value))
            }
            Ok(value) => self.built(value),
            // The two cases in which `get value` is null in JUEL too.
            Err(Failure::Null(_))
                if self.juel
                    && function.name == "get value"
                    && matches!(arguments, [Value::Null, _]) =>
            {
                Ok(Value::Null)
            }
            Err(Failure::Null(why)) if why.kind == WarningKind::UnknownKey => {
                Ok(self.absent(node, why.kind, || why.message(function)))
            }
            Err(Failure::Null(why)) => self.null(node, why.kind, || why.message(function)),
            Err(Failure::Limit(limit)) => Err(limit.into()),
        }
    }

    /// Looks `name` up in the scopes, innermost first. Each scope that is
    /// searched pays for the name again; the first one is part of the step of
    /// the reference.
    fn local(&mut self, name: &str) -> Eval<Option<Value>> {
        for (searched, scope) in self.scopes.iter().rev().enumerate() {
            if searched > 0 {
                self.steps.pay(1)?;
            }
            match scope {
                Scope::Element(Value::Context(context)) => {
                    self.steps.pay_lookup(name, context.entries().len())?;
                }
                _ => self.steps.pay_name(name)?,
            }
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
        self.steps.pay_lookup(name, self.cx.variables.count())?;
        let Some(value) = self.cx.variables.get(name) else {
            return self.unknown(node, name);
        };
        self.check_depth(&value)?;
        Ok(value)
    }

    /// A name that nothing defines: `null`, or an error in JUEL mode.
    fn unknown(&mut self, node: &Node, name: &str) -> Eval {
        let message = || format!("there is no variable `{}`", quote_name(name));
        let kind = WarningKind::UnknownVariable;
        if self.unknown_variable.is_none() && !self.may_be_a_key() {
            self.unknown_variable = Some(warning(node, kind, message()));
        }
        self.null(node, kind, message)
    }

    /// Whether an unknown name may be a missing key, because an enclosing
    /// filter looks at a context, at `null` or at no element (ADR-0060 point 3).
    fn may_be_a_key(&self) -> bool {
        let optional =
            |scope: &Scope| matches!(scope, Scope::Element(Value::Context(_) | Value::Null));
        self.in_empty_list || self.scopes.iter().any(optional)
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
        match value {
            Value::Context(context) => {
                self.steps.pay_lookup(key, context.entries().len())?;
                Ok(match context.get(key) {
                    Some(value) => value.clone(),
                    None => self.absent(node, WarningKind::UnknownKey, || {
                        format!("the context has no key `{}`", quote_name(key))
                    }),
                })
            }
            Value::Null if self.juel => Ok(Value::Null),
            other if self.juel => self.no_key(node, other, key),
            Value::List(list) => self.path_of_list(node, list, key, &mut 0),
            other => match temporal::property(other, key) {
                Some(Ok(value)) => self.built(value),
                Some(Err(temporal::NoProperty::Key)) => {
                    self.null(node, WarningKind::UnknownKey, || {
                        format!(
                            "a {} has no property `{}`",
                            other.type_name(),
                            quote_name(key)
                        )
                    })
                }
                Some(Err(temporal::NoProperty::Offset)) => {
                    self.null(node, WarningKind::NoResult, || {
                        "the offset of a time in this zone depends on the date".to_owned()
                    })
                }
                None => self.no_key(node, other, key),
            },
        }
    }

    fn no_key(&mut self, node: &Node, value: &Value, key: &str) -> Eval {
        self.null(node, WarningKind::TypeMismatch, || {
            format!("a {} has no key `{}`", value.type_name(), quote_name(key))
        })
    }

    fn cannot_negate(&mut self, node: &Node, value: &Value) -> Eval {
        self.null(node, WarningKind::TypeMismatch, || {
            format!("cannot negate a {}", value.type_name())
        })
    }

    /// `value[filter]`. The result for the first element tells whether the
    /// filter is a position or a condition.
    fn filter(&mut self, filter: &Node, value: &Value) -> Eval {
        self.pay(1)?;
        let list = match value {
            Value::List(list) => list.clone(),
            Value::Null if self.juel => return Ok(Value::Null),
            other if self.juel => {
                return self.null(filter, WarningKind::TypeMismatch, || {
                    format!("a position needs a list, found a {}", other.type_name())
                });
            }
            Value::Null => {
                return self.null(filter, WarningKind::TypeMismatch, || {
                    "a filter needs a list, found null".to_owned()
                });
            }
            single => List::new([single.clone()]),
        };
        if list.items().is_empty() {
            // Only a position has a meaning here.
            let outer = std::mem::replace(&mut self.in_empty_list, true);
            let result = self.eval(filter);
            self.in_empty_list = outer;
            return Ok(match result? {
                Value::Number(position) => self.at_position(filter, &list, &position),
                _ => list.into(),
            });
        }
        let mut weight = 0;
        let mut kept = Vec::new();
        for (i, item) in list.items().iter().enumerate() {
            self.pay(1)?;
            self.scopes.push(Scope::Element(item.clone()));
            let result = self.eval(filter)?;
            self.scopes.pop();
            match result {
                Value::Boolean(true) => {
                    self.add_weight(&mut weight, item.weight())?;
                    kept.push(item.clone());
                }
                Value::Boolean(false) | Value::Null => {}
                Value::Number(position) if i == 0 => {
                    return Ok(self.at_position(filter, &list, &position));
                }
                other => {
                    return self.null(filter, WarningKind::TypeMismatch, || {
                        format!(
                            "a filter needs a position or a condition for every element, found a {}",
                            other.type_name()
                        )
                    });
                }
            }
        }
        self.built(List::new(kept))
    }

    /// The element at `position`, from 1 or, if negative, from the end.
    fn at_position(&mut self, filter: &Node, list: &List, position: &Number) -> Value {
        let items = list.items();
        let index = position.to_i64().and_then(|position| {
            let distance = usize::try_from(position.unsigned_abs()).ok()?;
            if position < 0 {
                items.len().checked_sub(distance)
            } else {
                distance.checked_sub(1)
            }
        });
        if let Some(item) = index.and_then(|index| items.get(index)) {
            return item.clone();
        }
        // JUEL reads `list[0]` and `map['a']` in the same way.
        let kind = if self.juel {
            WarningKind::UnknownKey
        } else {
            WarningKind::NoResult
        };
        self.absent(filter, kind, || {
            "the list has no element at this position".to_owned()
        })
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
            return self.null(node, WarningKind::TypeMismatch, || {
                "the bounds of a range must have the same, ordered type".to_owned()
            });
        }
        if let (Some(a), Some(b)) = (start.value(), end.value())
            && let Some(Err(advice)) = temporal::order(a, b)
        {
            return self.null(node, WarningKind::TypeMismatch, || {
                format!("the bounds of a range cannot be compared: {advice}")
            });
        }
        self.built(Value::Range(Arc::new(Range::new(start, end))))
    }

    fn arithmetic(&mut self, node: &Node, op: ArithmeticOp, a: &Value, b: &Value) -> Eval {
        // Paid whatever the types: durations divide too.
        if op == ArithmeticOp::Div {
            self.pay(QUOTIENT_STEPS)?;
        }
        if self.juel {
            let zero = Value::from(0);
            return match (a, b) {
                (Value::Null, Value::Null) => Ok(zero),
                (Value::Null, Value::Number(b)) => self.calculate(node, op, &Number::zero(), b),
                (Value::Number(a), Value::Null) => self.calculate(node, op, a, &Number::zero()),
                (Value::Number(a), Value::Number(b)) => self.calculate(node, op, a, b),
                _ => self.null(node, WarningKind::TypeMismatch, || not_accepted(op, a, b)),
            };
        }
        match (a, b) {
            (Value::Number(a), Value::Number(b)) => self.calculate(node, op, a, b),
            (Value::String(a), Value::String(b)) if op == ArithmeticOp::Add => {
                let len = a.len() + b.len();
                self.pay(len)?;
                if len as u64 > self.cx.limits.max_value_weight {
                    return Err(LimitExceeded::ValueWeight.into());
                }
                self.built(Value::String([&**a, &**b].concat().into()))
            }
            _ => match temporal::arithmetic(op, a, b) {
                Some(Ok(value)) => self.built(value),
                Some(Err(temporal::Failure::NoResult)) => self.no_result(node, op),
                Some(Err(temporal::Failure::Undecided(advice))) => {
                    self.null(node, WarningKind::TypeMismatch, || {
                        format!("{}: {advice}", not_accepted(op, a, b))
                    })
                }
                None => self.null(node, WarningKind::TypeMismatch, || not_accepted(op, a, b)),
            },
        }
    }

    /// `a op b`. The steps of `/` are paid before.
    fn calculate(&mut self, node: &Node, op: ArithmeticOp, a: &Number, b: &Number) -> Eval {
        use ArithmeticOp::{Add, Div, Mul, Pow, Sub};
        match op {
            Add | Sub | Mul => self.pay(NUMBER_STEPS)?,
            Div => {}
            Pow => self.pay(power_steps(b))?,
        }
        let result = match op {
            Add => a.checked_add(b),
            Sub => a.checked_sub(b),
            Mul => a.checked_mul(b),
            Div => a.checked_div(b),
            Pow => a.checked_pow(b),
        };
        match result {
            Some(n) => Ok(n.into()),
            None => self.no_result(node, op),
        }
    }

    fn no_result(&mut self, node: &Node, op: ArithmeticOp) -> Eval {
        self.null(node, WarningKind::NoResult, || {
            format!("{} has no result in the supported range", describe(op))
        })
    }

    /// Compares, and warns or fails if there is no answer.
    fn compare(&mut self, node: &Node, op: CompareOp, a: &Value, b: &Value) -> Eval<Answer> {
        let nulls = matches!(a, Value::Null) || matches!(b, Value::Null);
        if self.juel && nulls && !matches!(op, CompareOp::Eq | CompareOp::Ne) {
            self.pay(1)?;
            let equal = matches!((a, b), (Value::Null, Value::Null));
            return Ok(Ok(equal && matches!(op, CompareOp::Le | CompareOp::Ge)));
        }
        let answer = match op {
            CompareOp::Eq => self.steps.equal(a, b)?,
            CompareOp::Ne => self.steps.equal(a, b)?.map(|e| !e),
            CompareOp::Lt => self.steps.order(a, b)?.map(Ordering::is_lt),
            CompareOp::Le => self.steps.order(a, b)?.map(Ordering::is_le),
            CompareOp::Gt => self.steps.order(a, b)?.map(Ordering::is_gt),
            CompareOp::Ge => self.steps.order(a, b)?.map(Ordering::is_ge),
        };
        if let Err(why) = answer {
            self.incomparable(node, op, a, b, why)?;
        }
        Ok(answer)
    }

    fn incomparable(
        &mut self,
        node: &Node,
        op: CompareOp,
        a: &Value,
        b: &Value,
        why: NoAnswer,
    ) -> Eval<()> {
        let operator = self.operator(op.symbol());
        self.fail(node, WarningKind::TypeMismatch, || {
            let types = format!(
                "{operator}cannot compare a {} with a {}",
                a.type_name(),
                b.type_name()
            );
            match why {
                NoAnswer::Types => types,
                NoAnswer::Undecided(advice) => format!("{types}: {advice}"),
            }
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
                    match self.steps.equal(value, test)? {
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
                            let answer = self.steps.equal(value, item)?;
                            if let Err(why @ NoAnswer::Undecided(_)) = answer {
                                unwarned.get_or_insert((item, why));
                            }
                            answer
                        }
                    };
                    if answer == Ok(true) {
                        // The match settles what the elements before it left open.
                        self.pay(self.warnings.len().saturating_sub(warned))?;
                        self.warnings.truncate(warned);
                        return Ok(Some(true));
                    }
                }
                if let Some((other, why)) = unwarned {
                    self.incomparable(node, CompareOp::Eq, value, other, why)?;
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

    /// A value in a logical position. `null` is part of the ternary logic, and
    /// other types count as `null` with a warning. In JUEL mode, `null` is
    /// `false` and other types are an error.
    fn boolean(&mut self, node: &Node, operator: &str, value: &Value) -> Eval<Option<bool>> {
        match value {
            Value::Boolean(b) => Ok(Some(*b)),
            Value::Null => Ok(self.juel.then_some(false)),
            other => {
                let operator = self.operator(operator);
                self.fail(node, WarningKind::TypeMismatch, || {
                    format!(
                        "{operator}expected a boolean, found a {}",
                        other.type_name()
                    )
                })?;
                Ok(None)
            }
        }
    }

    /// `and` (`decisive` = false) and `or` (`decisive` = true). A decisive
    /// operand settles the result; the rest is not evaluated. In JUEL mode, an
    /// operand that is no boolean is an error only if none settles the result.
    fn logic(&mut self, operands: &[Node], decisive: bool) -> Eval {
        let operator = if decisive { "or" } else { "and" };
        let mut open = None;
        let mut result = Some(!decisive);
        for operand in operands {
            let value = self.eval(operand)?;
            if self.juel && !matches!(value, Value::Boolean(_) | Value::Null) {
                open.get_or_insert((operand, value));
                continue;
            }
            match self.boolean(operand, operator, &value)? {
                Some(b) if b == decisive => return Ok(decisive.into()),
                Some(_) => {}
                None => result = None,
            }
        }
        if let Some((operand, value)) = open {
            self.boolean(operand, operator, &value)?;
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
