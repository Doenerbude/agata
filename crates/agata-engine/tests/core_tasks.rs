//! External tasks and user tasks (ENG-5; ADR-0047, ADR-0056, ADR-0058 to
//! ADR-0060).

mod common;

use std::collections::BTreeMap;

use agata_engine::core::{
    Cause, Command, CommandLimits, Definition, ExecutionError, ExternalTaskRow, Field, Form,
    FormBinding, HistoryEvent, InstanceState, Kind, Outcome, RowChange, Start, UserTaskRow,
};
use agata_engine::expr::{ExprError, ExprOptions};
use agata_engine::variable::{Variable, VariableError, VariableValue};
use agata_feel::{Warning, WarningKind};
use common::{INSTANCE, definition, flows, parse, parse_process, run, run_with, steps};
use uuid::Uuid;

const S: &str = r#"<bpmn:startEvent id="S"/>"#;
const NONE: &[(&str, i64)] = &[];

fn number(value: i64) -> Variable {
    variable(VariableValue::Integer(value))
}

fn variable(value: VariableValue) -> Variable {
    Variable::new(value, &agata_feel::Limits::default()).expect("a valid value")
}

fn numbers(values: &[(&str, i64)]) -> BTreeMap<String, Variable> {
    values
        .iter()
        .map(|(name, value)| ((*name).to_owned(), number(*value)))
        .collect()
}

/// Input parameters, and outputs with `>` before them, such as `x: = 1`.
fn io(parameters: &[&str]) -> String {
    let parameters: String = parameters
        .iter()
        .map(|parameter| {
            let (tag, parameter) = match parameter.strip_prefix('>') {
                Some(output) => ("outputParameter", output),
                None => ("inputParameter", *parameter),
            };
            let (name, value) = parameter.split_once(": ").expect("a name and a value");
            format!(r#"<camunda:{tag} name="{name}">{value}</camunda:{tag}>"#)
        })
        .collect();
    format!(
        "<bpmn:extensionElements><camunda:inputOutput>{parameters}</camunda:inputOutput></bpmn:extensionElements>"
    )
}

fn service(id: &str, topic: &str, parameters: &[&str]) -> String {
    let io = io(parameters);
    format!(
        r#"<bpmn:serviceTask id="{id}" camunda:type="external" camunda:topic="{topic}">{io}</bpmn:serviceTask>"#
    )
}

fn user(id: &str, attributes: &str) -> String {
    format!(r#"<bpmn:userTask id="{id}" {attributes}/>"#)
}

fn flow(id: &str, from: &str, to: &str, condition: &str) -> String {
    format!(
        r#"<bpmn:sequenceFlow id="{id}" sourceRef="{from}" targetRef="{to}"><bpmn:conditionExpression>{condition}</bpmn:conditionExpression></bpmn:sequenceFlow>"#
    )
}

fn try_start(definition: &Definition, limits: &CommandLimits) -> Result<Outcome, ExecutionError> {
    let start = Start {
        variables: numbers(&[("n", 5)]),
        ..Start::default()
    };
    let state = InstanceState::new(INSTANCE);
    run_with(definition, state, Command::Start(start), limits)
}

fn start(definition: &Definition) -> Outcome {
    try_start(definition, &CommandLimits::default()).expect("the process starts")
}

/// The only waiting instance of the element.
fn waiting(definition: &Definition, state: &InstanceState, element: &str) -> Uuid {
    let element = definition.process().by_id[element];
    let mut found = state.elements.iter().filter(|(_, e)| e.element == element);
    let (id, _) = found.next().expect("a waiting element");
    assert!(found.next().is_none(), "it waits more than once");
    *id
}

fn external(id: Uuid, variables: &[(&str, i64)], local: &[(&str, i64)]) -> Command {
    Command::CompleteExternalTask {
        element_instance: id,
        variables: numbers(variables),
        local_variables: numbers(local),
    }
}

fn user_done(id: Uuid, variables: &[(&str, i64)]) -> Command {
    Command::CompleteUserTask {
        element_instance: id,
        variables: numbers(variables),
    }
}

/// The variables of the process instance; there must be no others.
fn process_variables(state: &InstanceState) -> String {
    let variables: Vec<_> = state
        .variables
        .iter()
        .map(|((scope, name), value)| {
            assert_eq!(*scope, INSTANCE, "{name}");
            match &**value.stored() {
                VariableValue::Integer(value) => format!("{name}={value}"),
                other => panic!("{other:?}"),
            }
        })
        .collect();
    variables.join(" ")
}

/// The only new row.
fn new_row<T: std::fmt::Debug>(rows: &BTreeMap<Uuid, RowChange<T>>) -> &T {
    let new: Vec<_> = rows
        .values()
        .filter_map(|change| match change {
            RowChange::Insert(row) => Some(row),
            _ => None,
        })
        .collect();
    let [row] = new[..] else {
        panic!("not one new task: {rows:?}");
    };
    row
}

fn external_row(outcome: &Outcome) -> &ExternalTaskRow {
    new_row(&outcome.changes.external_tasks)
}

fn user_row(outcome: &Outcome) -> &UserTaskRow {
    new_row(&outcome.changes.user_tasks)
}

/// ADR-0056 points 1 and 2.
#[test]
fn an_external_task_waits_and_goes_on() {
    let body = format!("{S}{}{}", service("A", "mail", &[]), flows("S>A A>B")) + &user("B", "");
    let definition = definition(&body);
    let first = start(&definition);
    assert_eq!(steps(&definition, &first), "start n= +S -S +A !A");
    let id = waiting(&definition, &first.state, "A");
    assert_eq!(first.state.elements[&id].kind, Kind::ExternalTask);
    let row = ExternalTaskRow {
        topic: "mail".into(),
        priority: 0,
        not_set: Vec::new(),
    };
    assert_eq!(external_row(&first), &row);
    assert!(
        first
            .history
            .contains(&HistoryEvent::ExternalTaskCreated { id, task: row })
    );

    let second = run(&definition, first.state, external(id, &[("r", 1)], NONE)).expect("goes on");
    assert_eq!(steps(&definition, &second), "r= - +B !B");
    assert_eq!(second.changes.instance, None);
    assert_eq!(second.changes.external_tasks[&id], RowChange::Delete);
    assert_eq!(process_variables(&second.state), "n=5 r=1");

    let id = waiting(&definition, &second.state, "B");
    assert_eq!(second.state.elements[&id].kind, Kind::UserTask);
    let third = run(&definition, second.state, user_done(id, &[("n", 6)])).expect("ends");
    assert_eq!(steps(&definition, &third), "n= - end");
    assert_eq!(third.state, InstanceState::new(INSTANCE));
    assert_eq!(third.changes.instance, Some(RowChange::Delete));
    assert_eq!(third.changes.variables.len(), 2);
}

/// A service task with a Java delegate and a business rule task with a topic
/// are external tasks, too (ADR-0025).
#[test]
fn every_external_implementation_is_an_external_task() {
    for (element, topic, priority) in [
        (
            r#"<bpmn:businessRuleTask id="A" camunda:type="external" camunda:topic="rules" camunda:taskPriority="= n"/>"#,
            "rules",
            5,
        ),
        (
            r#"<bpmn:serviceTask id="A" camunda:class="com.acme.Charge" camunda:taskPriority="-7"/>"#,
            "com.acme.Charge",
            -7,
        ),
    ] {
        let definition = definition(&format!("{S}{element}{}", flows("S>A")));
        let outcome = start(&definition);
        let row = external_row(&outcome);
        assert_eq!((row.topic.as_str(), row.priority), (topic, priority));
    }
}

/// ADR-0058 point 4: an input of the same name keeps the result inside.
#[test]
fn a_result_changes_the_nearest_variable() {
    for (inputs, after) in [
        (&[][..], "n=9 new=2"),
        (&["n: = 1"][..], "n=5 new=2"),
        (&["other: = 1"][..], "n=9 new=2"),
        (&["n: = 1", ">out: = n + new"][..], "n=5 new=2 out=11"),
    ] {
        let body = format!("{S}{}{}", service("A", "t", inputs), flows("S>A A>B")) + &user("B", "");
        let definition = definition(&body);
        let state = start(&definition).state;
        let id = waiting(&definition, &state, "A");
        let command = external(id, &[("n", 9), ("new", 2)], NONE);
        let outcome = run(&definition, state, command).expect("it goes on");
        assert_eq!(process_variables(&outcome.state), after, "{inputs:?}");
    }
}

/// The same for a user task, also without parameters (ADR-0058 point 1).
#[test]
fn a_user_task_has_the_same_scopes() {
    let task = |io: &str| format!(r#"<bpmn:userTask id="A">{io}</bpmn:userTask>"#);
    for (task, after) in [(task(""), "n=9"), (task(&io(&["n: = 1"])), "n=5")] {
        let definition = definition(&format!("{S}{task}{}{}", user("B", ""), flows("S>A A>B")));
        let state = start(&definition).state;
        let id = waiting(&definition, &state, "A");
        let outcome = run(&definition, state, user_done(id, &[("n", 9)])).expect("it goes on");
        assert_eq!(process_variables(&outcome.state), after);
    }
}

/// ADR-0058 points 4 and 5. The result is set before the local variables
/// (`ExternalTaskEntity.ensureVariablesSet`, 7.24.0), so it does not change one
/// of the same name.
#[test]
fn a_condition_reads_the_local_variables_of_the_worker() {
    let body = format!(
        "{S}{}{}{}{}{}{}",
        service("A", "t", &[]),
        user("B", ""),
        user("C", ""),
        flows("S>A"),
        flow("b", "A", "B", "= code = 1"),
        flow("c", "A", "C", "= code = 2"),
    );
    let definition = definition(&body);
    let state = start(&definition).state;
    let id = waiting(&definition, &state, "A");
    let command = external(id, &[("code", 2)], &[("code", 1), ("secret", 3)]);
    let outcome = run(&definition, state, command).expect("it goes on");
    assert_eq!(steps(&definition, &outcome), "code= code= secret= - +B !B");
    assert_eq!(process_variables(&outcome.state), "code=2 n=5");
}

/// ADR-0058 points 4 and 6.
#[test]
fn an_output_reads_a_local_variable_of_the_worker() {
    let task = service("A", "t", &[">o: = l"]);
    let body = format!("{S}{task}{}{}", user("B", ""), flows("S>A A>B"));
    let definition = definition(&body);
    let state = start(&definition).state;
    let id = waiting(&definition, &state, "A");
    let outcome = run(&definition, state, external(id, NONE, &[("l", 3)])).expect("it goes on");
    assert_eq!(process_variables(&outcome.state), "n=5 o=3");
}

/// ADR-0058 point 2: the fields see the inner scope.
#[test]
fn the_fields_of_a_task_see_its_inputs() {
    let body = format!(
        "{S}{}{}",
        service("A", "${kind}-mail", &["kind: = &quot;fast&quot;"]),
        flows("S>A"),
    );
    let outcome = start(&definition(&body));
    assert_eq!(external_row(&outcome).topic, "fast-mail");

    let io = io(&["who: = &quot;ann&quot;"]);
    let body = format!(
        r#"{S}<bpmn:userTask id="A" camunda:assignee="= who">{io}</bpmn:userTask>{}"#,
        flows("S>A"),
    );
    let outcome = start(&definition(&body));
    assert_eq!(user_row(&outcome).assignee.as_deref(), Some("ann"));
}

/// UT-1: the row has everything that the store needs.
#[test]
fn a_user_task_has_all_its_fields() {
    let task = user(
        "A",
        r#"camunda:assignee="ann" camunda:candidateUsers="bob, eve" camunda:candidateGroups="= [&quot;a,b&quot;]" camunda:dueDate="2026-02-01T08:00:00" camunda:followUpDate="= date(&quot;2026-01-31&quot;)" camunda:priority="= n + 1" camunda:formKey="= &quot;order&quot;""#,
    );
    let outcome = start(&definition(&format!("{S}{task}{}", flows("S>A"))));
    let row = user_row(&outcome);
    assert_eq!(row.assignee.as_deref(), Some("ann"));
    assert_eq!(row.candidate_users, ["bob", "eve"]);
    assert_eq!(row.candidate_groups, ["a,b"]);
    let date = |text: &str| Some(text.parse().expect("a timestamp"));
    assert_eq!(row.due_at, date("2026-02-01T08:00:00Z"));
    assert_eq!(row.follow_up_at, date("2026-01-31T00:00:00Z"));
    assert_eq!(row.priority, 6);
    assert_eq!(row.form, Some(Form::Key("order".into())));
}

/// The fields can be personal data. Of a form, only its kind is shown.
#[test]
fn debug_does_not_show_the_fields_of_a_task() {
    let version = r#"camunda:formRef="secret" camunda:formRefBinding="version" camunda:formRefVersion="4711""#;
    let people = r#"name="= &quot;secret&quot;" camunda:assignee="secret" camunda:candidateUsers="secret" camunda:candidateGroups="secret""#;
    for (task, kind) in [
        (service("A", "secret", &[]), "ExternalTaskRow"),
        (
            user("A", &format!(r#"{people} camunda:formKey="secret""#)),
            "Key",
        ),
        (user("A", r#"camunda:formRef="secret""#), "Ref(Latest)"),
        (user("A", version), "Ref(Version)"),
    ] {
        let outcome = start(&definition(&format!("{S}{task}{}", flows("S>A"))));
        let shown = format!("{outcome:?}");
        assert!(shown.contains(kind), "{kind}: {shown}");
        for hidden in ["secret", "4711"] {
            assert!(!shown.contains(hidden), "{hidden}: {shown}");
        }
    }
    let tag = FormBinding::VersionTag("secret".into());
    assert_eq!(format!("{tag:?}"), "VersionTag");
}

/// The default priority is that of Camunda 7 (`TaskEntity.priority`, 7.24.0).
#[test]
fn a_user_task_needs_no_fields() {
    let outcome = start(&definition(&format!(
        "{S}{}{}",
        user("A", ""),
        flows("S>A")
    )));
    let expected = UserTaskRow {
        name: None,
        assignee: None,
        candidate_users: Vec::new(),
        candidate_groups: Vec::new(),
        due_at: None,
        follow_up_at: None,
        priority: 50,
        form: None,
        not_set: Vec::new(),
    };
    assert_eq!(user_row(&outcome), &expected);
}

#[test]
fn a_form_reference_keeps_its_binding() {
    for (attributes, binding) in [
        ("", FormBinding::Latest),
        (
            r#"camunda:formRefBinding="deployment""#,
            FormBinding::Deployment,
        ),
        (
            r#"camunda:formRefBinding="version" camunda:formRefVersion="${n}""#,
            FormBinding::Version(5),
        ),
        (
            r#"camunda:formRefBinding="version" camunda:formRefVersion="3""#,
            FormBinding::Version(3),
        ),
    ] {
        let task = user("A", &format!(r#"camunda:formRef="order" {attributes}"#));
        let outcome = start(&definition(&format!("{S}{task}{}", flows("S>A"))));
        let id = "order".into();
        assert_eq!(user_row(&outcome).form, Some(Form::Ref { id, binding }));
    }
}

/// ADR-0047: the error names the element and the field, but no value.
#[test]
fn a_field_that_cannot_be_used_ends_the_command() {
    let external = |topic: &str| service("A", topic, &[]);
    for (task, field, message) in [
        (external("= n"), Field::Topic, "expected a string, but got number"),
        (external("= missing"), Field::Topic, "expected a string, but got null"),
        (
            external("${missing}"),
            Field::Topic,
            "the expression reads a variable that does not exist",
        ),
        (
            external("= &quot; &quot;"),
            Field::Topic,
            "the identifier is empty",
        ),
        (
            r#"<bpmn:serviceTask id="A" camunda:type="external" camunda:topic="t" camunda:taskPriority="= 1.5"/>"#.into(),
            Field::Priority,
            "the priority is not a whole number from -2147483648 to 2147483647",
        ),
        (
            user("A", r#"camunda:assignee="= &quot;secret&#10;name&quot;""#),
            Field::Assignee,
            "the identifier has control or invisible characters",
        ),
        (
            user("A", r#"camunda:candidateUsers="= n""#),
            Field::CandidateUsers,
            "expected a string or a list of strings, but got number",
        ),
        (
            user("A", r#"camunda:candidateGroups="= [&quot;secret&quot;, n]""#),
            Field::CandidateGroups,
            "expected a string or a list of strings, but got number",
        ),
        (
            user("A", r#"camunda:dueDate="secret""#),
            Field::DueDate,
            "",
        ),
        (
            user("A", r#"camunda:followUpDate="= n""#),
            Field::FollowUpDate,
            "expected a date and time, but got number",
        ),
        (
            user("A", r#"camunda:priority="= true""#),
            Field::Priority,
            "expected a number, but got boolean",
        ),
        (
            user("A", r#"camunda:formKey="= n""#),
            Field::FormKey,
            "expected a string, but got number",
        ),
        (
            user("A", r#"camunda:formRef="= n""#),
            Field::FormRef,
            "expected a string, but got number",
        ),
        (
            user(
                "A",
                r#"camunda:formRef="f" camunda:formRefBinding="version" camunda:formRefVersion="0""#,
            ),
            Field::FormVersion,
            "the version is not a whole number from 1 to 2147483647",
        ),
    ] {
        let definition = definition(&format!("{S}{task}{}", flows("S>A")));
        let error = try_start(&definition, &CommandLimits::default()).expect_err(&task);
        let Cause::Field { field: found, .. } = &error.cause else {
            panic!("{task}: {error}");
        };
        assert_eq!(*found, field, "{task}");
        let text = error.to_string();
        assert!(
            text.starts_with(&format!("element 'A': the {field} cannot be used: {message}")),
            "{text}"
        );
        assert!(!text.contains("secret"), "{text}");
    }
}

/// Every field that may be `null`: a task `A` with `value` in it, and the field.
fn nullable(value: &str) -> Vec<(String, Field)> {
    let of_user = |attribute: &str, field| (user("A", &format!(r#"{attribute}="{value}""#)), field);
    let external = format!(
        r#"<bpmn:serviceTask id="A" camunda:type="external" camunda:topic="t" camunda:taskPriority="{value}"/>"#
    );
    vec![
        of_user("camunda:assignee", Field::Assignee),
        of_user("camunda:priority", Field::Priority),
        of_user("camunda:dueDate", Field::DueDate),
        of_user("camunda:followUpDate", Field::FollowUpDate),
        of_user("camunda:formKey", Field::FormKey),
        // The version is not evaluated without a form.
        of_user(
            r#"camunda:formRefBinding="version" camunda:formRefVersion="= missing" camunda:formRef"#,
            Field::FormRef,
        ),
        (external, Field::Priority),
    ]
}

/// Starts a process with the task `A`, the number `n`, the empty `list`, the
/// variable `none`, which is `null`, and `order`, which has only the key `secret`.
fn start_with_null(process: &str) -> Result<Outcome, ExecutionError> {
    let mut variables = numbers(&[("n", 5)]);
    variables.insert("none".into(), variable(VariableValue::Null));
    variables.insert("list".into(), variable(VariableValue::List(Vec::new())));
    let secret = ("secret".to_owned(), VariableValue::String("s3cret".into()));
    variables.insert(
        "order".into(),
        variable(VariableValue::Object(vec![secret])),
    );
    let start = Start {
        variables,
        ..Start::default()
    };
    let definition = definition(process);
    run(
        &definition,
        InstanceState::new(INSTANCE),
        Command::Start(start),
    )
}

/// The fields with warnings in the history, and the warnings.
fn field_warnings(outcome: &Outcome) -> Vec<(Field, &[Warning])> {
    let events = outcome.history.iter();
    events
        .filter_map(|event| match event {
            HistoryEvent::FieldWarnings {
                field, warnings, ..
            } => Some((*field, &warnings[..])),
            _ => None,
        })
        .collect()
}

/// The error of the only field of the task that fails, and which one it is.
fn field_error(process: &str) -> (Field, ExprError) {
    let error = start_with_null(process).expect_err(process);
    assert_eq!(error.element.as_deref(), Some("A"));
    match error.cause {
        Cause::Field { field, error } => (field, error),
        other => panic!("{process}: {other:?}"),
    }
}

/// ADR-0061, as in Camunda 7.24.0 (`TaskDecorator`,
/// `TaskEntity.initializeFormKey`). Only a `null` priority of an external task
/// is an error there (`DefaultPriorityProvider`).
#[test]
fn a_field_that_is_null_is_not_set() {
    let nothing = |field| UserTaskRow {
        name: None,
        assignee: None,
        candidate_users: Vec::new(),
        candidate_groups: Vec::new(),
        due_at: None,
        follow_up_at: None,
        priority: 50,
        form: None,
        not_set: vec![field],
    };
    for value in [
        "= null",
        "= none",
        "= if none = null then null else none",
        "${null}",
        "${none}",
        "${none.name}",
        "${empty none ? null : none}",
    ] {
        for (task, field) in nullable(value) {
            let outcome = start_with_null(&format!("{S}{task}{}", flows("S>A")))
                .unwrap_or_else(|error| panic!("{task}: {error}"));
            if task.contains("serviceTask") {
                let row = external_row(&outcome);
                assert_eq!(
                    (row.priority, &row.not_set[..]),
                    (0, &[field][..]),
                    "{task}"
                );
            } else {
                assert_eq!(user_row(&outcome), &nothing(field), "{task}");
            }
            assert_eq!(fields_not_set(&outcome), [field], "{task}");
            assert_eq!(field_warnings(&outcome), [], "{task}");
        }
    }
}

/// ADR-0061 point 3: in JUEL, a missing key or position is `null` as in Camunda
/// 7.24.0. The warning is the sign of a typo.
#[test]
fn a_juel_field_with_a_missing_key_is_not_set_and_warns() {
    for value in [
        "${order.assignee}",
        "${order[&apos;assignee&apos;]}",
        "${order.a.b}",
        "${order.x == null ? order.y : order.x}",
        "${list[0]}",
        "${list[0].name}",
    ] {
        for (task, field) in nullable(value) {
            let outcome = start_with_null(&format!("{S}{task}{}", flows("S>A")))
                .unwrap_or_else(|error| panic!("{task}: {error}"));
            if task.contains("serviceTask") {
                let row = external_row(&outcome);
                assert_eq!((row.priority, &row.not_set[..]), (0, &[field][..]));
            } else {
                assert_eq!(user_row(&outcome).not_set, [field], "{task}");
            }
            assert_eq!(fields_not_set(&outcome), [field], "{task}");
            let [(warned, warnings)] = field_warnings(&outcome)[..] else {
                panic!("{task}: not one event with warnings");
            };
            assert_eq!(warned, field, "{task}");
            assert!(!warnings.is_empty(), "{task}");
            for warning in warnings {
                assert_eq!(warning.kind, WarningKind::UnknownKey, "{task}");
                assert!(!warning.message.contains("s3cret"), "{task}");
            }
        }
    }
}

/// Only a result that is `null` is "not set".
#[test]
fn a_missing_key_inside_a_juel_calculation_is_null() {
    for (value, expected) in [
        ("${order.vip ? &apos;a&apos; : &apos;b&apos;}", "b"),
        ("${order.x == null ? &apos;ann&apos; : order.x}", "ann"),
    ] {
        let task = user("A", &format!(r#"camunda:assignee="{value}""#));
        let outcome = start_with_null(&format!("{S}{task}{}", flows("S>A"))).expect(value);
        let row = user_row(&outcome);
        assert_eq!(row.assignee.as_deref(), Some(expected), "{value}");
        assert_eq!(row.not_set, [], "{value}");
    }
    let task = user("A", r#"camunda:priority="${order.days + 1}""#);
    let outcome = start_with_null(&format!("{S}{task}{}", flows("S>A"))).expect("a priority");
    assert_eq!(user_row(&outcome).priority, 1);
}

/// A second mistake next to a missing key is still a mistake: JUEL fails there by
/// itself. Only `many` reaches the rule for warnings, as too many may hide a mistake.
#[test]
fn a_missing_key_does_not_excuse_another_mistake() {
    let many = format!("${{{} ? n : order.x}}", vec!["order.x"; 101].join(" || "));
    for value in [
        "${order.x == null ? missing : n}",
        "${order.x == null ? n / 0 : n}",
        "${order.x == null ? n.name : n}",
        "${order.secret > n ? n : order.x}",
        many.as_str(),
    ] {
        for (task, field) in nullable(value) {
            let (found, error) = field_error(&format!("{S}{task}{}", flows("S>A")));
            assert_eq!(found, field, "{task}");
            assert!(
                matches!(
                    &error,
                    ExprError::UnknownVariable(_)
                        | ExprError::Failed(_)
                        | ExprError::WrongType { found: "null", .. }
                ),
                "{task}: {error:?}"
            );
        }
    }
}

/// The fields that the history names as not set.
fn fields_not_set(outcome: &Outcome) -> Vec<Field> {
    let not_set = |event: &HistoryEvent| match event {
        HistoryEvent::FieldNotSet { field, .. } => Some(*field),
        _ => None,
    };
    outcome.history.iter().filter_map(not_set).collect()
}

/// ADR-0061: without a trace, the task would look like one without the fields.
#[test]
fn every_field_that_is_not_set_is_in_the_row_and_the_history() {
    let task = user(
        "A",
        r#"camunda:formKey="= null" camunda:candidateGroups="= []" camunda:candidateUsers="= [], ann" camunda:assignee="= null" camunda:priority="3" camunda:dueDate="= null""#,
    );
    let definition = definition(&format!("{S}{task}{}", flows("S>A")));
    let outcome = start(&definition);
    assert_eq!(
        steps(&definition, &outcome),
        "start n= +S -S +A ~due date ~assignee ~candidate groups ~form key !A"
    );
    let row = user_row(&outcome);
    assert_eq!(row.not_set, fields_not_set(&outcome));
    assert_eq!(row.candidate_users, ["ann"]);
}

/// The input is an error in JUEL. In FEEL it is `null` with a warning
/// (ADR-0036 point 4), and the field that reads it is not set.
#[test]
fn a_failed_input_leaves_two_traces() {
    let io = io(&["who: = 1 / 0"]);
    let task = format!(r#"<bpmn:userTask id="A" camunda:assignee="= who">{io}</bpmn:userTask>"#);
    let definition = definition(&format!("{S}{task}{}", flows("S>A")));
    let outcome = start(&definition);
    assert_eq!(
        steps(&definition, &outcome),
        "start n= +S -S +A ?who who= ~assignee !A"
    );
    assert_eq!(user_row(&outcome).assignee, None);
}

/// ADR-0061: a typo is not "not set".
#[test]
fn an_unknown_variable_in_a_field_that_may_be_null_is_an_error() {
    for value in [
        "= missing",
        "${missing}",
        "= if missing then &quot;a&quot; else null",
    ] {
        for (task, field) in nullable(value) {
            let (found, error) = field_error(&format!("{S}{task}{}", flows("S>A")));
            assert_eq!(found, field, "{task}");
            assert!(
                matches!(&error, ExprError::UnknownVariable(_)),
                "{task}: {error:?}"
            );
        }
    }
}

/// ADR-0061: a calculation without a result is not "not set" either.
#[test]
fn a_failed_calculation_in_a_field_that_may_be_null_is_an_error() {
    for value in [
        "= 1 / 0",
        "= n + &quot;a&quot;",
        "= date(&quot;soon&quot;)",
        "= {a: 1}.b",
        "= order.assignee",
        "= order.a.b",
        "= list[1]",
        "= none + 1",
        "= none.name",
        // Perhaps a missing key (ADR-0060 point 3), but still a warning.
        "= [{a: 1}][missing = 1][1]",
        "${n / 0}",
        "${n > &apos;a&apos;}",
    ] {
        for (task, field) in nullable(value) {
            let (found, error) = field_error(&format!("{S}{task}{}", flows("S>A")));
            assert_eq!(found, field, "{task}");
            assert!(
                matches!(
                    &error,
                    ExprError::WrongType { found: "null", .. } | ExprError::Failed(_)
                ),
                "{task}: {error:?}"
            );
            assert!(!error.warnings().is_empty(), "{task}");
        }
    }
}

/// Camunda 7.24.0 keeps a blank assignee or form as it is, and fails for a blank
/// date or priority.
#[test]
fn a_blank_text_is_an_error() {
    for value in ["= &quot;&quot;", "= &quot; &quot;", "${&apos; &apos;}"] {
        for (task, field) in nullable(value) {
            let (found, error) = field_error(&format!("{S}{task}{}", flows("S>A")));
            assert_eq!(found, field, "{task}");
            assert!(
                matches!(
                    &error,
                    ExprError::Identifier { .. }
                        | ExprError::InvalidPriority { .. }
                        | ExprError::InvalidDate { .. }
                ),
                "{task}: {error:?}"
            );
        }
    }
}

/// In Camunda 7.24.0 too, except for the topic: it creates a task that no worker
/// can fetch.
#[test]
fn topics_candidates_and_versions_must_not_be_null() {
    let version =
        r#"camunda:formRef="f" camunda:formRefBinding="version" camunda:formRefVersion="= none""#;
    for (task, field) in [
        (service("A", "= none", &[]), Field::Topic),
        (
            user("A", r#"camunda:candidateUsers="= none""#),
            Field::CandidateUsers,
        ),
        (
            user("A", r#"camunda:candidateGroups="${none}""#),
            Field::CandidateGroups,
        ),
        (user("A", version), Field::FormVersion),
        // Also with a missing key in JUEL.
        (service("A", "${order.x}", &[]), Field::Topic),
        (
            user("A", r#"camunda:candidateUsers="${order.x}""#),
            Field::CandidateUsers,
        ),
        (
            user("A", &version.replace("= none", "${order.x}")),
            Field::FormVersion,
        ),
    ] {
        let (found, error) = field_error(&format!("{S}{task}{}", flows("S>A")));
        assert_eq!(found, field, "{task}");
        assert!(
            matches!(&error, ExprError::WrongType { found: "null", .. }),
            "{task}: {error:?}"
        );
    }
}

/// Starts a process that has a `camunda:taskPriority` and the task `A`.
fn start_with_priority(priority: &str, task: &str) -> Result<Outcome, ExecutionError> {
    let attribute = format!(r#"camunda:taskPriority="{priority}""#);
    let process = parse_process(&attribute, &format!("{S}{task}{}", flows("S>A")));
    let (definition, found) =
        Definition::new(process, &ExprOptions::default()).expect("an executable process");
    assert_eq!(found, []);
    try_start(&definition, &CommandLimits::default())
}

/// ADR-0062, as in Camunda 7.24.0 (`DefaultPriorityProvider.determinePriority`),
/// except for `null`: there, it is an error on the task, without a look at the
/// process, and on the process too.
#[test]
fn the_priority_of_the_process_is_that_of_its_external_tasks() {
    let task = |attribute: &str| {
        format!(
            r#"<bpmn:serviceTask id="A" camunda:type="external" camunda:topic="t" {attribute}>{}</bpmn:serviceTask>"#,
            io(&["inner: = n * 2"])
        )
    };
    let own = |value: &str| task(&format!(r#"camunda:taskPriority="{value}""#));
    for (process, task, expected, not_set) in [
        ("7", task(""), 7, &[][..]),
        ("= n + 1", task(""), 6, &[][..]),
        ("${n}", task(""), 5, &[][..]),
        // It sees the inputs of the task.
        ("= inner", task(""), 10, &[][..]),
        ("${inner}", task(""), 10, &[][..]),
        ("7", own("3"), 3, &[][..]),
        ("7", own("= null"), 7, &[Field::Priority][..]),
        ("${n}", own("${null}"), 5, &[Field::Priority][..]),
        ("= null", task(""), 0, &[Field::ProcessPriority][..]),
        (
            "${null}",
            own("= null"),
            0,
            &[Field::Priority, Field::ProcessPriority][..],
        ),
        // It is not evaluated if the task has a priority.
        ("= missing", own("3"), 3, &[][..]),
    ] {
        let outcome = start_with_priority(process, &task)
            .unwrap_or_else(|error| panic!("{process}, {task}: {error}"));
        let row = external_row(&outcome);
        assert_eq!(row.priority, expected, "{process}, {task}");
        assert_eq!(row.not_set, not_set, "{process}, {task}");
        assert_eq!(fields_not_set(&outcome), not_set, "{process}, {task}");
    }
}

#[test]
fn a_mistake_in_the_priority_of_the_process_names_it() {
    for (priority, message) in [
        (
            "= missing",
            "the expression reads a variable that does not exist",
        ),
        (
            "${missing}",
            "the expression reads a variable that does not exist",
        ),
        ("= 1 / 0", "expected a number, but got null"),
        (
            "${n / 0}",
            "an operation of the JUEL expression has no result",
        ),
        (
            "high",
            "the priority is not a whole number from -2147483648 to 2147483647",
        ),
    ] {
        let error = start_with_priority(priority, &service("A", "t", &[])).expect_err(priority);
        assert!(matches!(
            error.cause,
            Cause::Field {
                field: Field::ProcessPriority,
                ..
            }
        ));
        assert_eq!(
            error.to_string(),
            format!("element 'A': the priority of the process cannot be used: {message}")
        );
    }
}

/// As in Camunda 7.24.0 (`TaskDecorator`).
#[test]
fn a_user_task_does_not_use_the_priority_of_the_process() {
    for priority in ["7", "= missing"] {
        let outcome = start_with_priority(priority, &user("A", "")).expect("the process starts");
        assert_eq!(user_row(&outcome).priority, 50);
    }
}

/// ADR-0036 point 4: the only sign of a typo in a field that has a value.
#[test]
fn the_warnings_of_fields_are_in_the_history() {
    let task = user(
        "A",
        r#"camunda:assignee="= if typo = 1 then &quot;a&quot; else &quot;b&quot;" camunda:candidateUsers="= [&quot;c&quot;, if typo = 1 then &quot;a&quot; else &quot;b&quot;]""#,
    );
    let definition = definition(&format!("{S}{task}{}", flows("S>A")));
    let outcome = start(&definition);
    assert_eq!(
        steps(&definition, &outcome),
        "start n= +S -S +A ?assignee ?candidate users !A"
    );
    let warned = outcome.history.iter().any(|event| {
        matches!(event, HistoryEvent::FieldWarnings { warnings, .. } if !warnings.is_empty())
    });
    assert!(warned);
}

/// The two paths of an instance with an external task `A` and a user task `B`.
/// The new user task `A` with this `name`, and the messages about it. It has the
/// variables of [`start_with_null`] and the input `x`, which is 7.
fn named(name: &str) -> (UserTaskRow, Vec<String>) {
    let io = io(&["x: = n + 2"]);
    let task = format!(r#"<bpmn:userTask id="A" name="{name}">{io}</bpmn:userTask>"#);
    let outcome = start_with_null(&format!("{S}{task}{}", flows("S>A"))).expect(name);
    let messages = field_warnings(&outcome)
        .into_iter()
        .flat_map(|(field, warnings)| {
            assert_eq!(field, Field::Name, "{name}");
            warnings.iter().map(|w| w.message.clone())
        });
    let messages = messages.collect();
    let row = user_row(&outcome).clone();
    let expected: Vec<_> = row.not_set.clone();
    assert_eq!(fields_not_set(&outcome), expected, "{name}");
    (row, messages)
}

/// ADR-0073.
#[test]
fn the_name_of_a_user_task_is_evaluated() {
    for (name, expected) in [
        ("Approve ${n}", "Approve 5"),
        // The input of the task.
        ("#{x} of #{n}", "7 of 5"),
        ("${order.secret}", "s3cret"),
        (r"\${n} is ${n}", "${n} is 5"),
        ("Approve ${none}", "Approve "),
        ("=&quot;Approve &quot; + string(x)", "Approve 7"),
        // Everything else is a text as in the function `string`.
        ("${n}", "5"),
        ("= x > 5", "true"),
        ("= @&quot;2026-02-01&quot;", "2026-02-01"),
        ("= [1, &quot;a&quot;]", r#"[1, "a"]"#),
        // It is for people: every character is possible, but not in PostgreSQL.
        ("= &quot;a\\nb&quot;", "a\nb"),
        ("= &quot;a\\u0000b&quot;", "a b"),
    ] {
        let (row, messages) = named(name);
        assert_eq!(row.name.as_deref(), Some(expected), "{name}");
        assert_eq!((row.not_set, messages), (vec![], vec![]), "{name}");
    }
}

/// The task has the name of the model, which is not copied.
#[test]
fn a_plain_name_is_not_evaluated() {
    for name in ["Approve", "", " ", "=", "5 $ {n}"] {
        let (row, messages) = named(name);
        assert_eq!((row.name, row.not_set), (None, vec![]), "{name}");
        assert!(messages.is_empty(), "{name}");
    }
    // Only user tasks.
    let task =
        r#"<bpmn:serviceTask id="A" name="= missing" camunda:type="external" camunda:topic="t"/>"#;
    let outcome = start_with_null(&format!("{S}{task}{}", flows("S>A"))).expect("it waits");
    assert!(field_warnings(&outcome).is_empty());
}

#[test]
fn a_name_without_a_value_is_not_set() {
    for name in [
        "${none}",
        "= none",
        "= if n = 5 then null else order",
        "= &quot; &quot;",
        "${none == null ? '' : 'a'}",
    ] {
        let (row, messages) = named(name);
        assert_eq!(row.name, None, "{name}");
        assert_eq!(row.not_set, [Field::Name], "{name}");
        assert!(messages.is_empty(), "{name}: {messages:?}");
    }
    // As for the other fields: a missing key in JUEL, with its warning.
    let (row, messages) = named("${order.missing}");
    assert_eq!((row.name, row.not_set), (None, vec![Field::Name]));
    assert_eq!(messages.len(), 1);
}

#[test]
fn a_name_that_fails_is_that_of_the_model_and_warns() {
    for (name, problem) in [
        ("Approve ${missing}", "a variable that does not exist"),
        ("= missing", "a variable that does not exist"),
        ("= order.missing", "expected a string, but got null"),
        ("= 1 / 0", "expected a string, but got null"),
        ("${n / 0}", "an operation of the JUEL expression"),
        ("${task.name}", "no translation to FEEL"),
        (
            "= count(for i in 1..100000000 return i)",
            "too many evaluation steps",
        ),
    ] {
        let (row, messages) = named(name);
        assert_eq!((row.name, row.not_set), (None, vec![]), "{name}");
        let first = messages.first().expect(name);
        assert!(
            first.starts_with("the task has the name of the model: "),
            "{first}"
        );
        assert!(first.contains(problem), "{name}: {first}");
        let all = messages.join(" ");
        assert!(!all.contains("s3cret"), "{all}");
    }
}

#[test]
fn a_long_name_is_cut() {
    let max = agata_engine::expr::MAX_NAME_LEN;
    for (count, expected) in [
        (max, "x".repeat(max)),
        (max + 1, format!("{}…", "x".repeat(max - 3))),
        (100_000, format!("{}…", "x".repeat(max - 3))),
    ] {
        let name = format!("= string join(for i in 1..{count} return &quot;x&quot;)");
        let (row, _) = named(&name);
        assert_eq!(row.name, Some(expected), "{count}");
    }
}

/// Names have steps and bytes of their own: what they use, the process does not miss.
#[test]
fn names_cannot_stop_a_process() {
    let costly = r#"name="= count(for i in 1..2000 return i)""#;
    let body = |name: &str| {
        let task = |id| user(id, &format!(r#"{name} camunda:assignee="= string(n + 1)""#));
        let all = flows("S>A S>B S>C");
        let body = format!("{S}{}{}{}{all}", task("A"), task("B"), task("C"));
        let options = ExprOptions {
            max_command_steps: 60_000,
            ..ExprOptions::default()
        };
        Definition::new(parse(&body), &options).expect("valid").0
    };
    let names = |definition: &Definition, limits: &CommandLimits| -> Vec<Option<String>> {
        let outcome = try_start(definition, limits).expect("names do not count");
        let rows = outcome.changes.user_tasks.values();
        let names = rows.map(|row| match row {
            RowChange::Insert(row) => {
                assert_eq!(row.assignee.as_deref(), Some("6"));
                row.name.clone()
            }
            other => panic!("{other:?}"),
        });
        let names: Vec<_> = names.collect();
        let failed = field_warnings(&outcome).len();
        assert_eq!(failed, names.iter().filter(|name| name.is_none()).count());
        names
    };
    // The steps of the names end before the third one.
    let found = names(&body(costly), &CommandLimits::default());
    let evaluated = found.iter().flatten().count();
    assert!(found[0].is_some(), "{found:?}");
    assert!((1..3).contains(&evaluated), "{found:?}");

    // The least bytes that the process needs without names are enough with them.
    let fits = |max_written: usize| CommandLimits {
        max_written,
        ..CommandLimits::default()
    };
    let plain = body("");
    let least = (1..100_000)
        .find(|bytes| try_start(&plain, &fits(*bytes)).is_ok())
        .expect("it fits");
    let long = body(r#"name="= string join(for i in 1..100 return &quot;x&quot;)""#);
    let found = names(&long, &fits(least));
    assert!(found.contains(&None), "{found:?}");
}

/// Variables that change later do not change it.
#[test]
fn a_name_is_evaluated_once() {
    let body = format!(
        "{S}{}{}{}",
        user("A", r#"name="${n}""#),
        user("B", r#"name="${n}""#),
        flows("S>A S>B")
    );
    let definition = definition(&body);
    let state = start(&definition).state;
    let id = waiting(&definition, &state, "A");
    let outcome = run(&definition, state, user_done(id, &[("n", 9)])).expect("it goes on");
    let changes: Vec<_> = outcome.changes.user_tasks.values().collect();
    assert!(matches!(changes[..], [RowChange::Delete]), "{changes:?}");
}

fn two_paths() -> (Definition, InstanceState) {
    let body = format!(
        "{S}{}{}{}",
        service("A", "t", &[]),
        user("B", ""),
        flows("S>A S>B")
    );
    let definition = definition(&body);
    let state = start(&definition).state;
    assert_eq!(state.elements.len(), 2);
    (definition, state)
}

#[test]
fn the_instance_ends_with_its_last_path() {
    let (definition, state) = two_paths();
    let (a, b) = (
        waiting(&definition, &state, "A"),
        waiting(&definition, &state, "B"),
    );
    for commands in [
        [external(a, NONE, NONE), user_done(b, NONE)],
        [user_done(b, NONE), external(a, NONE, NONE)],
    ] {
        let [first, second] = commands;
        let outcome = run(&definition, state.clone(), first).expect("one path ends");
        assert_eq!(steps(&definition, &outcome), "-");
        assert!(outcome.state.is_running());
        let outcome = run(&definition, outcome.state, second).expect("the last path ends");
        assert_eq!(steps(&definition, &outcome), "- end");
        assert_eq!(outcome.state, InstanceState::new(INSTANCE));
    }
}

#[test]
fn only_a_waiting_task_of_the_right_kind_can_be_completed() {
    let (definition, state) = two_paths();
    let (a, b) = (
        waiting(&definition, &state, "A"),
        waiting(&definition, &state, "B"),
    );
    let fails = |state: &InstanceState, command| {
        run(&definition, state.clone(), command).expect_err("it cannot be completed")
    };
    for command in [external(b, NONE, NONE), user_done(a, NONE)] {
        let error = fails(&state, command);
        assert!(matches!(error.cause, Cause::WrongKind { .. }), "{error}");
        assert!(error.element.is_some());
    }
    let done = run(&definition, state.clone(), external(a, NONE, NONE)).expect("it goes on");
    let unknown = Uuid::from_u128(99);
    for (state, command) in [
        (&state, external(unknown, NONE, NONE)),
        (&state, user_done(unknown, NONE)),
        (&state, external(INSTANCE, NONE, NONE)),
        (&done.state, external(a, NONE, NONE)),
    ] {
        let error = fails(state, command);
        assert!(
            matches!(error.cause, Cause::NoSuchElementInstance(_)),
            "{error}"
        );
        assert_eq!(error.element, None);
    }
}

/// So that only a running instance can end.
#[test]
fn only_a_running_instance_has_tasks_to_complete() {
    let definition = definition(S);
    let ended = start(&definition).state;
    let id = Uuid::from_u128(1);
    for state in [InstanceState::new(INSTANCE), ended] {
        for command in [external(id, NONE, NONE), user_done(id, NONE)] {
            let error = run(&definition, state.clone(), command).expect_err("not running");
            assert!(matches!(error.cause, Cause::NotRunning), "{error}");
        }
    }
}

/// A state of another process ends with an error, not with a panic.
#[test]
fn a_task_of_another_process_is_not_completed() {
    let (_, state) = two_paths();
    let other = definition(S);
    for id in state.elements.keys() {
        for command in [external(*id, NONE, NONE), user_done(*id, NONE)] {
            let error = run(&other, state.clone(), command).expect_err("another process");
            assert!(
                matches!(
                    error.cause,
                    Cause::NoSuchElementInstance(_) | Cause::WrongKind { .. }
                ),
                "{error}"
            );
        }
    }
}

/// ADR-0056 point 3: the task is still there and can be completed again.
#[test]
fn a_condition_that_fails_keeps_the_task() {
    let body = format!(
        "{S}{}{}{}{}",
        service("A", "t", &["n: = 1", ">out: = ok"]),
        user("B", ""),
        flows("S>A"),
        flow("b", "A", "B", "= ok = 1"),
    );
    let definition = definition(&body);
    let state = start(&definition).state;
    let id = waiting(&definition, &state, "A");
    for (result, unknown) in [(&[("other", 1), ("n", 7)][..], true), (&[("ok", 2)], false)] {
        let error = run(
            &definition,
            state.clone(),
            external(id, result, &[("l", 1)]),
        )
        .expect_err("no flow");
        assert_eq!(error.element.as_deref(), Some("A"));
        let is_unknown = matches!(
            error.cause,
            Cause::Condition {
                error: ExprError::UnknownVariable(_),
                ..
            }
        );
        assert_eq!(is_unknown, unknown, "{error}");
    }
    let outcome = run(&definition, state, external(id, &[("ok", 1)], NONE)).expect("goes on");
    assert_eq!(process_variables(&outcome.state), "n=5 ok=1 out=1");
}

/// ADR-0056 point 2, for a state that an earlier command left: only the net
/// change of each variable.
#[test]
fn variables_of_an_earlier_command_have_one_change() {
    let body = format!(
        "{S}{}{}{}",
        service("A", "t", &["old: = 1", ">n: = n + 1"]),
        service("B", "t", &["mine: = 2"]),
        flows("S>A A>B")
    );
    let definition = definition(&body);
    let first = start(&definition);
    let a = waiting(&definition, &first.state, "A");
    assert_eq!(
        first.changes.variables[&(a, "old".into())],
        RowChange::Insert(number(1))
    );
    // `old` is changed and then removed, `gone` is created and removed.
    let command = external(a, &[("n", 7), ("old", 3), ("new", 4)], &[("gone", 5)]);
    let second = run(&definition, first.state, command).expect("it goes on");
    let b = waiting(&definition, &second.state, "B");
    let changes: Vec<_> = second.changes.variables.into_iter().collect();
    let mut expected = vec![
        ((a, "old".to_owned()), RowChange::Delete),
        ((b, "mine".to_owned()), RowChange::Insert(number(2))),
        ((INSTANCE, "n".to_owned()), RowChange::Update(number(8))),
        ((INSTANCE, "new".to_owned()), RowChange::Insert(number(4))),
    ];
    expected.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(changes, expected);
}

/// A loop creates a new task each time.
#[test]
fn a_loop_through_a_task_waits_again() {
    let body = format!("{S}{}{}", service("A", "t", &["x: = n"]), flows("S>A A>A"));
    let definition = definition(&body);
    let mut state = start(&definition).state;
    for n in 0..3 {
        let id = waiting(&definition, &state, "A");
        let outcome = run(&definition, state, external(id, &[("n", n)], NONE)).expect("goes on");
        assert_eq!(outcome.changes.elements.len(), 2);
        state = outcome.state;
        assert_eq!(state.variables.len(), 2);
    }
}

/// NFR-15: a result is as untrusted as a start variable.
#[test]
fn results_are_checked() {
    let options = ExprOptions {
        max_variable_size: 100,
        ..ExprOptions::default()
    };
    let body = format!(
        "{S}{}{}{}",
        service("A", "t", &[]),
        user("B", ""),
        flows("S>A S>B")
    );
    let (definition, _) = Definition::new(parse(&body), &options).expect("a definition");
    let state = start(&definition).state;
    let (a, b) = (
        waiting(&definition, &state, "A"),
        waiting(&definition, &state, "B"),
    );
    let long = variable(VariableValue::String("x".repeat(101).into()));
    let bad: [(&str, Variable); 4] = [
        ("", number(1)),
        ("a\nb", number(1)),
        (&"n".repeat(1025), number(1)),
        ("x", long),
    ];
    for (name, value) in bad {
        let variables: BTreeMap<_, _> = [(name.to_owned(), value)].into();
        for command in [
            Command::CompleteExternalTask {
                element_instance: a,
                variables: variables.clone(),
                local_variables: BTreeMap::new(),
            },
            Command::CompleteExternalTask {
                element_instance: a,
                variables: BTreeMap::new(),
                local_variables: variables.clone(),
            },
            Command::CompleteUserTask {
                element_instance: b,
                variables,
            },
        ] {
            let error = run(&definition, state.clone(), command).expect_err("a bad result");
            let fits = match &error.cause {
                Cause::VariableName(_) => name != "x",
                Cause::Variable { error, .. } => {
                    name == "x" && matches!(error, VariableError::TooLarge { max: 100 })
                }
                _ => false,
            };
            assert!(fits, "{error}");
        }
    }
    // They count towards the bytes written, too: twice each, and the end.
    let bytes = 64 + 2 * (2 * (1 + 64));
    for (max_written, fits) in [(bytes, true), (bytes - 1, false)] {
        let limits = CommandLimits {
            max_written,
            ..CommandLimits::default()
        };
        let command = external(a, &[("r", 1)], &[("l", 1)]);
        let result = run_with(&definition, state.clone(), command, &limits);
        assert_eq!(result.is_ok(), fits, "{max_written}");
    }
}

fn many(count: usize, attributes: &str) -> Definition {
    let tasks: String = (0..count)
        .map(|i| user(&format!("T{i}"), attributes))
        .collect();
    let pairs: Vec<_> = (0..count).map(|i| format!("S>T{i}")).collect();
    definition(&format!("{S}{tasks}{}", flows(&pairs.join(" "))))
}

/// ADR-0059: the state holds at most so many waiting elements.
#[test]
fn the_waiting_elements_are_limited() {
    let limits = CommandLimits {
        max_waiting: 3,
        ..CommandLimits::default()
    };
    let full = many(3, "");
    let state = try_start(&full, &limits).expect("just enough").state;
    // One goes and none comes.
    let id = waiting(&full, &state, "T1");
    run_with(&full, state, user_done(id, NONE), &limits).expect("it goes on");

    let error = try_start(&many(4, ""), &limits).expect_err("too many");
    assert_eq!(error.element.as_deref(), Some("T3"));
    assert!(
        matches!(error.cause, Cause::TooManyWaiting { max: 3 }),
        "{error}"
    );
    assert_eq!(CommandLimits::default().max_waiting, 10_000);

    // A task that is completed makes room for the first task after it. Its
    // fields are not evaluated if there is none for the second.
    let body = format!(
        "{S}{}{}{}{}",
        user("A", ""),
        user("B", ""),
        user("C", r#"camunda:assignee="= n""#),
        flows("S>A A>B A>C")
    );
    let limits = CommandLimits {
        max_waiting: 1,
        ..CommandLimits::default()
    };
    let definition = definition(&body);
    let state = try_start(&definition, &limits).expect("one waits").state;
    let id = waiting(&definition, &state, "A");
    let error = run_with(&definition, state, user_done(id, NONE), &limits).expect_err("too many");
    assert_eq!(error.element.as_deref(), Some("C"));
    assert!(matches!(error.cause, Cause::TooManyWaiting { max: 1 }));
}

/// ADR-0059: the rows, the events, and every text and candidate of both.
#[test]
fn the_fields_of_tasks_count_as_bytes_written() {
    // The row and the event of the instance, `n`, the start event, and for the
    // task its start, its element, its row and its event.
    let empty = 8 * 64 + 2 * (1 + 64);
    let long = "x".repeat(100);
    for (task, texts) in [
        (user("A", ""), 0),
        (service("A", "t", &[]), 64),
        (service("A", &long, &[]), 100),
        (
            user("A", r#"camunda:priority="1" camunda:dueDate="2026-02-01""#),
            0,
        ),
        (
            user(
                "A",
                &format!(
                    r#"camunda:assignee="{long}" camunda:candidateUsers="a,b,{long}" camunda:candidateGroups="= [&quot;c&quot;]""#
                ),
            ),
            100 + 64 + 64 + 100 + 64,
        ),
        (user("A", &format!(r#"camunda:formKey="{long}""#)), 100),
        (user("A", r#"camunda:formRef="f""#), 64),
        // One event for each of the two fields.
        (
            user("A", r#"camunda:assignee="= null" camunda:dueDate="= null""#),
            64,
        ),
    ] {
        let definition = definition(&format!("{S}{task}{}", flows("S>A")));
        let bytes = empty + 2 * texts;
        for (max_written, fits) in [(bytes, true), (bytes - 1, false)] {
            let limits = CommandLimits {
                max_written,
                ..CommandLimits::default()
            };
            let result = try_start(&definition, &limits);
            assert_eq!(result.is_ok(), fits, "{task} {max_written}");
            if let Err(error) = result {
                assert!(
                    matches!(error.cause, Cause::TooMuchWritten { .. }),
                    "{error}"
                );
            }
        }
    }
}

/// The candidates of all tasks together stay below the limit, and a field that
/// is too much ends the command before the next one is evaluated.
#[test]
fn many_tasks_with_many_candidates_end_at_the_limit() {
    let candidates = r#"camunda:candidateUsers="= for i in 1..256 return string(i)""#;
    let limits = CommandLimits {
        max_written: 1024 * 1024,
        ..CommandLimits::default()
    };
    let error = try_start(&many(100, candidates), &limits).expect_err("too much");
    assert!(
        matches!(error.cause, Cause::TooMuchWritten { .. }),
        "{error}"
    );
    // 32 KiB for the candidates of a task, and its 5 entries.
    let expected = 1024 * 1024 / (2 * 256 * 64 + 5 * 64);
    assert_eq!(error.element, Some(format!("T{expected}")));

    let next = format!(r#"{candidates} camunda:candidateGroups="= n""#);
    let limits = CommandLimits {
        max_written: 20_000,
        ..CommandLimits::default()
    };
    let error = try_start(&many(1, &next), &limits).expect_err("too much");
    assert!(
        matches!(error.cause, Cause::TooMuchWritten { .. }),
        "{error}"
    );
}

/// The task before one that cannot be created can be completed again.
#[test]
fn a_rejected_command_can_be_repeated() {
    let body = format!(
        "{S}{}{}{}",
        user("A", ""),
        user("B", r#"camunda:dueDate="= due""#),
        flows("S>A A>B")
    );
    let definition = definition(&body);
    let state = start(&definition).state;
    let id = waiting(&definition, &state, "A");
    let error = run(&definition, state.clone(), user_done(id, NONE)).expect_err("no date");
    assert_eq!(error.element.as_deref(), Some("B"));
    let due = VariableValue::Date("2026-02-01".into());
    let command = Command::CompleteUserTask {
        element_instance: id,
        variables: [("due".to_owned(), variable(due))].into(),
    };
    let outcome = run(&definition, state, command).expect("it goes on");
    assert!(user_row(&outcome).due_at.is_some());
}
