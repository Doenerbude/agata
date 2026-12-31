//! Setting variables, and the input and output parameters of an activity
//! (ENG-13, VAR-2). The rules are those of Camunda 7.24.0 (ADR-0058).
//!
//! A chain of scopes has the innermost one first and the process instance last.

use std::collections::BTreeMap;
use std::fmt;

use agata_feel::{Value, Warning};
use agata_model::expr::ExprId;
use agata_model::identifier;
use agata_model::model::{Behavior, Element, ElementIdx, IoParam, MappingValue};
use uuid::Uuid;

use super::changes::{HistoryEvent, RowChange};
use super::execute::{Cause, Run, warnings_size};
use crate::expr::{ExprError, MapKeyError};
use crate::variable::{Variable, VariableError, VariableValue, Writer, deeper, max_depth};

/// Which parameters of an element.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    /// `camunda:inputParameter`
    Input,
    /// `camunda:outputParameter`
    Output,
}

impl fmt::Display for Direction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Input => "input",
            Self::Output => "output",
        })
    }
}

/// Why a parameter has no value. The messages contain no values.
#[derive(Debug, Clone, thiserror::Error)]
#[non_exhaustive]
pub enum MappingError {
    #[error(transparent)]
    Expression(#[from] ExprError),
    #[error(transparent)]
    MapKey(#[from] MapKeyError),
    #[error(transparent)]
    Variable(#[from] VariableError),
}

/// A parameter while its value is built.
struct Parameter<'a> {
    element: ElementIdx,
    /// The instance of the element.
    id: Uuid,
    direction: Direction,
    name: &'a str,
    /// Where its expressions are evaluated.
    scopes: &'a [Uuid],
    /// The room for all parts of the value together.
    writer: Writer,
}

impl Parameter<'_> {
    fn error(&self, error: impl Into<MappingError>) -> Cause {
        Cause::Mapping {
            direction: self.direction,
            parameter: self.name.to_owned(),
            error: error.into(),
        }
    }
}

/// The bytes of all variables of the instance while a command runs, see
/// [`max_instance_variables`](super::CommandLimits::max_instance_variables).
pub(super) struct VariablesSize {
    now: usize,
    /// The limit, or what the instance had before the command if that is more.
    most: usize,
    /// By scope and name, what the command has changed. As the instance had at
    /// most `most` before, one of them has grown if `now` is more.
    changed: BTreeMap<(Uuid, String), Changed>,
    /// How often a variable has changed.
    changes: usize,
}

struct Changed {
    /// The bytes before the command.
    before: usize,
    now: usize,
    /// The number of its last change.
    last: usize,
    /// The element that has set the variable last.
    element: Option<ElementIdx>,
}

impl VariablesSize {
    pub(super) fn new(now: usize, max: usize) -> Self {
        Self {
            now,
            most: max.max(now),
            changed: BTreeMap::new(),
            changes: 0,
        }
    }

    /// A variable has `new` instead of `old` bytes; 0 if there is none.
    fn replace(
        &mut self,
        key: &(Uuid, String),
        old: usize,
        new: usize,
        element: Option<ElementIdx>,
    ) {
        self.now = self.now.saturating_sub(old).saturating_add(new);
        self.changes += 1;
        if let Some(changed) = self.changed.get_mut(key) {
            changed.now = new;
            changed.last = self.changes;
            changed.element = element;
            // Of a scope that came and went.
            if changed.before == 0 && new == 0 {
                self.changed.remove(key);
            }
        } else if old != new {
            let changed = Changed {
                before: old,
                now: new,
                last: self.changes,
                element,
            };
            self.changed.insert(key.clone(), changed);
        }
    }

    /// The instance has ended.
    pub(super) fn clear(&mut self) {
        self.now = 0;
        self.changed.clear();
    }

    /// The variable that has grown most, the last one of several, and the element
    /// that has set it, if the instance has more than it may.
    fn exceeded_by(&self) -> Option<(&str, Option<ElementIdx>)> {
        if self.now <= self.most {
            return None;
        }
        let grown = |c: &Changed| (c.now.saturating_sub(c.before), c.last);
        let most = self.changed.iter().max_by_key(|(_, c)| grown(c));
        most.map(|((_, name), changed)| (name.as_str(), changed.element))
    }
}

impl Run<'_> {
    /// Fails if the command has made the variables larger than they may be. Only
    /// the end counts, so variables of a task that has ended do not.
    pub(super) fn check_size(&mut self) -> Result<(), Cause> {
        let Some((variable, element)) = self.size.exceeded_by() else {
            return Ok(());
        };
        self.current = element;
        Err(Cause::TooManyVariables {
            variable: variable.to_owned(),
            max: self.ctx.limits.max_instance_variables,
        })
    }

    /// The scopes of the element instance `id`: it has one of its own if it is a
    /// user or external task, waits for a message or has parameters (ADR-0058 point 1).
    pub(super) fn scopes(&self, element: &Element, id: Uuid) -> Vec<Uuid> {
        let is_task = element.behavior.external_task().is_some()
            || element.behavior.message().is_some()
            || matches!(element.behavior, Behavior::UserTask(_));
        if is_task || !element.io.inputs.is_empty() || !element.io.outputs.is_empty() {
            vec![id, self.state.id]
        } else {
            vec![self.state.id]
        }
    }

    /// Evaluates the inputs in the outer scope and sets them in the inner one.
    pub(super) fn run_inputs(
        &mut self,
        inputs: &[IoParam],
        (element, id): (ElementIdx, Uuid),
        scopes: &[Uuid],
    ) -> Result<(), Cause> {
        for input in inputs {
            let value = self.parameter(Direction::Input, input, (element, id), outer(scopes))?;
            self.set_local(id, input.name.clone(), value)?;
        }
        Ok(())
    }

    /// Evaluates the outputs in the inner scope and sets them from the outer one on.
    pub(super) fn run_outputs(
        &mut self,
        outputs: &[IoParam],
        (element, id): (ElementIdx, Uuid),
        scopes: &[Uuid],
    ) -> Result<(), Cause> {
        for output in outputs {
            let value = self.parameter(Direction::Output, output, (element, id), scopes)?;
            self.set_variable(outer(scopes), output.name.clone(), value)?;
        }
        Ok(())
    }

    /// Sets a variable in the nearest scope that has it, or else in the process
    /// instance (ADR-0058 point 3).
    pub(super) fn set_variable(
        &mut self,
        scopes: &[Uuid],
        name: String,
        value: Variable,
    ) -> Result<(), Cause> {
        let mut key = (self.state.id, name);
        for scope in scopes {
            key.0 = *scope;
            if self.state.variables.contains_key(&key) {
                return self.set_local(*scope, key.1, value);
            }
        }
        self.set_local(self.state.id, key.1, value)
    }

    /// Creates or changes a variable of `scope`.
    pub(super) fn set_local(
        &mut self,
        scope: Uuid,
        name: String,
        value: Variable,
    ) -> Result<(), Cause> {
        let options = self.definition.options();
        identifier::check_exact(&name, options.max_identifier_len).map_err(Cause::VariableName)?;
        let max = options.max_variable_size;
        if value.size() > max {
            return Err(Cause::Variable {
                name,
                error: VariableError::TooLarge { max },
            });
        }
        let written = value.written(&name);
        self.charge(written)?;
        let key = (scope, name.clone());
        let earlier = self.state.variables.insert(key.clone(), value.clone());
        let old = earlier.as_ref().map_or(0, |earlier| earlier.written(&name));
        self.size.replace(&key, old, written, self.current);
        let change = match earlier {
            None => RowChange::Insert(value.clone()),
            Some(_) => RowChange::Update(value.clone()),
        };
        change.add_to(&mut self.changes.variables, key);
        self.record(written, HistoryEvent::VariableSet { scope, name, value })
    }

    /// Removes the variables of `scope`.
    pub(super) fn remove_scope(&mut self, scope: Uuid) {
        let first = (scope, String::new());
        while let Some((key, _)) = self.state.variables.range(first.clone()..).next()
            && key.0 == scope
        {
            let key = key.clone();
            if let Some(variable) = self.state.variables.remove(&key) {
                let old = variable.written(&key.1);
                self.size.replace(&key, old, 0, self.current);
            }
            RowChange::Delete.add_to(&mut self.changes.variables, key);
        }
    }

    /// Removes the scope and returns its variables.
    pub(super) fn take_scope(&mut self, scope: Uuid) -> BTreeMap<String, Variable> {
        let first = (scope, String::new());
        let variables = self.state.variables.range(first..);
        let variables = variables
            .take_while(|((of, _), _)| *of == scope)
            .map(|((_, name), value)| (name.clone(), value.clone()))
            .collect();
        self.remove_scope(scope);
        variables
    }

    /// The value of a parameter, evaluated in `scopes`.
    fn parameter(
        &mut self,
        direction: Direction,
        parameter: &IoParam,
        (element, id): (ElementIdx, Uuid),
        scopes: &[Uuid],
    ) -> Result<Variable, Cause> {
        let options = self.definition.options();
        let limits = &options.limits;
        let mut target = Parameter {
            element,
            id,
            direction,
            name: &parameter.name,
            scopes,
            // Like the value, its name counts for the row and for the history.
            writer: Writer::new(
                options,
                self.left_to_write()
                    .saturating_sub(parameter.name.len().saturating_mul(2)),
            ),
        };
        let stored = self.part(&mut target, &parameter.value, max_depth(limits))?;
        Variable::new(stored, limits).map_err(|error| target.error(error))
    }

    /// One part of a value. It is converted, and takes its room, before the next
    /// one is evaluated: together, the results can be much larger than a
    /// variable, or than what is left for the command. `depth` is the number of
    /// lists and maps that may still be opened, which also limits the recursion.
    fn part(
        &mut self,
        target: &mut Parameter<'_>,
        value: &MappingValue,
        depth: u32,
    ) -> Result<VariableValue, Cause> {
        let expressions = self.definition.expressions();
        Ok(match value {
            MappingValue::Null => {
                let stored = target.writer.store(&Value::Null, depth);
                self.fits(target, stored)?
            }
            MappingValue::Expr(expression) => {
                let visible = self.state.visible(target.scopes);
                let result = expressions
                    .value(*expression, &visible, &mut self.evaluation)
                    .map_err(|error| target.error(error))?;
                self.keep_warnings(target, Some(*expression), result.warnings)?;
                let stored = target.writer.store(&result.value, depth);
                self.fits(target, stored)?
            }
            MappingValue::List(items) => {
                let depth = self.open(target, depth)?;
                let mut parts = Vec::with_capacity(items.len());
                for item in items {
                    parts.push(self.part(target, item, depth)?);
                }
                VariableValue::List(parts)
            }
            MappingValue::Map(entries) => {
                let depth = self.open(target, depth)?;
                let visible = self.state.visible(target.scopes);
                let keys = expressions
                    .map_keys(entries, &visible, &mut self.evaluation)
                    .map_err(|error| target.error(error))?;
                self.keep_warnings(target, None, keys.warnings)?;
                // All of them, as they are kept while the values are built.
                for key in &keys.value {
                    let checked = target.writer.check_key(key);
                    self.fits(target, checked)?;
                }
                let mut parts = Vec::with_capacity(entries.len());
                for (key, (_, value)) in keys.value.into_iter().zip(entries) {
                    parts.push((key, self.part(target, value, depth)?));
                }
                VariableValue::Object(parts)
            }
        })
    }

    /// Opens a list or map, and returns the depth for its parts.
    fn open(&self, target: &mut Parameter<'_>, depth: u32) -> Result<u32, Cause> {
        let opened = target.writer.value().and_then(|()| deeper(depth));
        self.fits(target, opened)
    }

    /// The result of the writer of `target`, or the limit that it exceeded.
    fn fits<T>(
        &self,
        target: &Parameter<'_>,
        result: Result<T, VariableError>,
    ) -> Result<T, Cause> {
        result.map_err(|error| {
            if target.writer.command_exceeded() {
                self.too_much_written()
            } else {
                target.error(error)
            }
        })
    }

    /// A mapping goes on with `null` where a warning says so (ADR-0036 point 4).
    fn keep_warnings(
        &mut self,
        target: &mut Parameter<'_>,
        expression: Option<ExprId>,
        mut warnings: Vec<Warning>,
    ) -> Result<(), Cause> {
        if warnings.is_empty() {
            return Ok(());
        }
        warnings.shrink_to_fit();
        let size = warnings_size(&warnings).saturating_add(target.name.len());
        target.writer.reserve(size);
        self.record(
            size,
            HistoryEvent::MappingWarnings {
                id: target.id,
                element: target.element,
                direction: target.direction,
                parameter: target.name.to_owned(),
                expression,
                warnings,
            },
        )
    }
}

/// The scopes around the innermost one.
fn outer(scopes: &[Uuid]) -> &[Uuid] {
    scopes.get(1..).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use agata_feel::Variables;
    use agata_model::{ParseOptions, parse_bpmn};
    use jiff::Timestamp;

    use super::*;
    use crate::core::{CommandLimits, Ctx, Definition, InstanceState};
    use crate::expr::ExprOptions;

    const INSTANCE: Uuid = Uuid::from_u128(1);
    const OUTER: Uuid = Uuid::from_u128(2);
    const INNER: Uuid = Uuid::from_u128(3);
    const SCOPES: [Uuid; 3] = [INNER, OUTER, INSTANCE];

    fn number(number: i64) -> Variable {
        let limits = agata_feel::Limits::default();
        Variable::new(VariableValue::Integer(number), &limits).expect("a valid value")
    }

    fn with_run(test: impl FnOnce(&mut Run<'_>)) {
        with_process(r#"<startEvent id="S"/>"#, test);
    }

    /// Runs `test` on an instance with the variables `a` = 1 and `b` = 1.
    fn with_process(body: &str, test: impl FnOnce(&mut Run<'_>)) {
        let xml = format!(
            r#"<definitions xmlns="http://www.omg.org/spec/BPMN/20100524/MODEL" xmlns:c="http://camunda.org/schema/1.0/bpmn"><process id="P" isExecutable="true">{body}</process></definitions>"#
        );
        let mut parsed =
            parse_bpmn(xml.as_bytes(), &ParseOptions::default()).expect("a valid model");
        let (definition, _) = Definition::new(parsed.processes.remove(0), &ExprOptions::default())
            .expect("a definition");
        let mut state = InstanceState::new(INSTANCE);
        for name in ["a", "b"] {
            state.variables.insert((INSTANCE, name.into()), number(1));
        }
        let now = Timestamp::UNIX_EPOCH;
        let ctx = Ctx {
            clock: &now,
            new_id: &|| INNER,
            limits: &CommandLimits::default(),
        };
        test(&mut Run::new(&definition, state, &ctx, &now));
    }

    /// ADR-0058 point 3.
    #[test]
    fn a_variable_is_set_in_the_nearest_scope_that_has_it() {
        with_run(|run| {
            run.set_local(OUTER, "a".into(), number(2)).expect("a set");
            for (name, scope) in [("a", OUTER), ("b", INSTANCE), ("new", INSTANCE)] {
                run.set_variable(&SCOPES, name.into(), number(9))
                    .expect("a set");
                let holds = |scope| run.state.variables.get(&(scope, name.into()));
                assert_eq!(holds(scope), Some(&number(9)), "{name}");
                assert_eq!(holds(INNER), None);
            }
            assert_eq!(run.state.variables[&(INSTANCE, "a".into())], number(1));
            let nine = Value::from(9);
            assert_eq!(run.state.visible(&SCOPES).get("a"), Some(nine));
            assert_eq!(run.state.visible(&[INSTANCE]).get("a"), Some(1.into()));
        });
    }

    /// ADR-0056 point 2: the net result, and nothing of a scope that is gone.
    #[test]
    fn a_variable_has_one_change() {
        with_run(|run| {
            for value in [2, 3] {
                for (scope, name) in [(INSTANCE, "a"), (INSTANCE, "new"), (INNER, "x")] {
                    run.set_local(scope, name.into(), number(value))
                        .expect("a set");
                }
            }
            run.set_local(OUTER, "x".into(), number(4)).expect("a set");
            run.remove_scope(INNER);
            let changes: Vec<_> = std::mem::take(&mut run.changes.variables)
                .into_iter()
                .collect();
            assert_eq!(
                changes,
                [
                    ((INSTANCE, "a".into()), RowChange::Update(number(3))),
                    ((INSTANCE, "new".into()), RowChange::Insert(number(3))),
                    ((OUTER, "x".into()), RowChange::Insert(number(4))),
                ]
            );
            assert_eq!(run.state.visible(&[INNER]).get("x"), None);
        });
    }

    /// The steps of a lookup grow with the logarithm of the count, so it must
    /// grow with every scope that is searched.
    #[test]
    fn a_lookup_costs_a_search_in_every_scope() {
        with_run(|run| {
            for i in 0..98 {
                run.set_local(INSTANCE, format!("v{i}"), number(i))
                    .expect("a set");
            }
            assert_eq!(run.state.visible(&SCOPES[2..]).count(), 100);
            assert_eq!(run.state.visible(&SCOPES).count(), 1_000_000);
            let many = [INNER; 100];
            assert_eq!(run.state.visible(&many).count(), usize::MAX);
        });
    }

    /// ADR-0058 point 5: nothing of an activity is left when it ends.
    #[test]
    fn leaving_an_activity_removes_its_scope() {
        let io = r#"<extensionElements><c:inputOutput><c:inputParameter name="in">1</c:inputParameter><c:outputParameter name="out">2</c:outputParameter></c:inputOutput></extensionElements>"#;
        let body = format!(
            r#"<startEvent id="S"/><task id="A">{io}</task><sequenceFlow id="f" sourceRef="S" targetRef="A"/>"#
        );
        with_process(&body, |run| {
            let task = run.definition.process().by_id["A"];
            run.enter(task, None).expect("it runs");
            let state: Vec<_> = run.state.variables.keys().cloned().collect();
            let kept = ["a", "b", "out"].map(|name| (INSTANCE, name.to_owned()));
            assert_eq!(state, kept);
            let changed: Vec<_> = run.changes.variables.keys().collect();
            assert_eq!(changed, [&(INSTANCE, "out".to_owned())]);
        });
    }
}
