//! Service, user and business rule tasks and start events (plan step 6).

mod common;

use agata_model::expr::{Dialect, ExprId, Expression, Owner};
use agata_model::model::{
    Behavior, Binding, BusinessRule, CompiledProcess, DecisionRefDef, ExternalTaskDef, FormDef,
    MapDecisionResult, StartEventDef, TopicOrigin, UserTaskDef,
};
use agata_model::parse_bpmn;
use agata_model::{Code, JavaDelegatePolicy, ParseError, ParseOptions, ParsedBpmn, Severity};
use common::*;

/// A process `Start -> T -> End` where `T` is `<bpmn:{tag} id="T" {attrs}>{inner}</bpmn:{tag}>`.
fn task_xml(tag: &str, attrs: &str, inner: &str) -> String {
    process(&format!(
        r#"<bpmn:startEvent id="Start"/>
<bpmn:{tag} id="T" {attrs}>{inner}</bpmn:{tag}>
<bpmn:endEvent id="End"/>
<bpmn:sequenceFlow id="F1" sourceRef="Start" targetRef="T"/>
<bpmn:sequenceFlow id="F2" sourceRef="T" targetRef="End"/>"#
    ))
}

fn parse_task(tag: &str, attrs: &str, inner: &str) -> Result<ParsedBpmn, ParseError> {
    parse(task_xml(tag, attrs, inner))
}

fn ok_task(tag: &str, attrs: &str, inner: &str) -> (CompiledProcess, Vec<agata_model::Diagnostic>) {
    match parse_task(tag, attrs, inner) {
        Ok(mut p) => (p.processes.remove(0), p.warnings),
        Err(e) => panic!("{:#?}", e.diagnostics),
    }
}

fn behavior(p: &CompiledProcess, id: &str) -> Behavior {
    p.elements[p.by_id[id].0 as usize].behavior.clone()
}

fn expr(p: &CompiledProcess, id: ExprId) -> &Expression {
    &p.expressions[id.0 as usize]
}

fn external(p: &CompiledProcess) -> ExternalTaskDef {
    match behavior(p, "T") {
        Behavior::ServiceTask(d) => d,
        other => panic!("not a service task: {other:?}"),
    }
}

fn codes(ds: &[agata_model::Diagnostic]) -> Vec<Code> {
    ds.iter().map(|d| d.code).collect()
}

/// ENG-12, ADR-0023: `camunda:topic` is a value field.
#[test]
fn external_service_task_topic_is_value_field() {
    let attrs = |topic: &str, extra: &str| {
        format!(r#"camunda:type="external" camunda:topic="{topic}" {extra}"#)
    };
    let (p, w) = ok_task("serviceTask", &attrs("charge-card", ""), "");
    assert!(w.is_empty(), "{w:#?}");
    let d = external(&p);
    assert_eq!(d.origin, TopicOrigin::External);
    assert_eq!(d.priority, None);
    let e = expr(&p, d.topic);
    assert_eq!(
        (e.dialect, e.source.as_str()),
        (Dialect::Literal, "charge-card")
    );
    assert_eq!(e.owner, Owner::Element(p.by_id["T"]));
    assert!(e.line > 0);

    let (p, _) = ok_task("serviceTask", &attrs("t-${region}", ""), "");
    assert_eq!(expr(&p, external(&p).topic).dialect, Dialect::Juel);

    let (p, w) = ok_task(
        "serviceTask",
        &attrs("=region", "camunda:taskPriority=\"=p + 1\""),
        "",
    );
    let d = external(&p);
    let e = expr(&p, d.topic);
    assert_eq!((e.dialect, e.source.as_str()), (Dialect::Feel, "region"));
    assert_eq!(
        codes(&w),
        [Code::AmbiguousFeelPrefix, Code::AmbiguousFeelPrefix]
    );
    let prio = expr(&p, d.priority.unwrap());
    assert_eq!(
        (prio.dialect, prio.source.as_str()),
        (Dialect::Feel, "p + 1")
    );

    let (p, _) = ok_task("serviceTask", &attrs("t", "camunda:taskPriority=\"5\""), "");
    assert_eq!(expr(&p, external(&p).priority.unwrap()).source, "5");
}

/// ENG-12: a task needs exactly one implementation.
#[test]
fn external_type_without_topic_is_error() {
    let res = parse_task("serviceTask", r#"camunda:type="external""#, "");
    assert_diag(&res, Code::MissingAttribute, Some("T"));
    let res = parse_task(
        "serviceTask",
        r#"camunda:type="external" camunda:topic=" ""#,
        "",
    );
    assert_diag(&res, Code::MissingAttribute, Some("T"));
}

#[test]
fn two_implementations_is_error() {
    for attrs in [
        r#"camunda:type="external" camunda:topic="t" camunda:class="a.B""#,
        r#"camunda:class="a.B" camunda:expression="${x}""#,
        r#"camunda:delegateExpression="${x}" camunda:expression="${y}""#,
    ] {
        let res = parse_task("serviceTask", attrs, "");
        assert_diag(&res, Code::InvalidAttribute, Some("T"));
    }
    let res = parse_task(
        "businessRuleTask",
        r#"camunda:decisionRef="d" camunda:class="a.B""#,
        "",
    );
    assert_diag(&res, Code::InvalidAttribute, Some("T"));
    let res = parse_task("serviceTask", r#"camunda:type="mail""#, "");
    assert_diag(&res, Code::InvalidAttribute, Some("T"));
}

/// ADR-0025: the four rows of the topic table.
#[test]
fn java_delegates_as_external_tasks() {
    let cases = [
        (
            r#"camunda:class=" com.acme.ChargeCard ""#,
            TopicOrigin::JavaClass,
            "com.acme.ChargeCard",
        ),
        (
            r#"camunda:delegateExpression="${chargeCardDelegate}""#,
            TopicOrigin::DelegateExpression,
            "chargeCardDelegate",
        ),
        (
            r##"camunda:delegateExpression="#{ bean }""##,
            TopicOrigin::DelegateExpression,
            "bean",
        ),
        (
            r#"camunda:delegateExpression="${beans.get('x')}""#,
            TopicOrigin::DelegateExpression,
            "${beans.get('x')}",
        ),
        (
            r#"camunda:expression="${svc.charge(order)}""#,
            TopicOrigin::Expression,
            "${svc.charge(order)}",
        ),
    ];
    for (attrs, origin, topic) in cases {
        let (p, w) = ok_task("serviceTask", attrs, "");
        let d = external(&p);
        assert_eq!(d.origin, origin, "{attrs}");
        let e = expr(&p, d.topic);
        assert_eq!(
            (e.dialect, e.source.as_str()),
            (Dialect::Literal, topic),
            "{attrs}"
        );
        assert_eq!(codes(&w), [Code::JavaDelegateAsExternalTask], "{attrs}");
        assert!(w[0].message.contains(topic), "{}", w[0].message);
        assert_eq!(w[0].severity, Severity::Warning);
    }
    // Business rule tasks map the same way.
    let (p, w) = ok_task("businessRuleTask", r#"camunda:class="a.B""#, "");
    assert!(matches!(
        behavior(&p, "T"),
        Behavior::BusinessRuleTask(BusinessRule::External(ExternalTaskDef {
            origin: TopicOrigin::JavaClass,
            ..
        }))
    ));
    assert_eq!(codes(&w), [Code::JavaDelegateAsExternalTask]);
    // `camunda:field` is ignored.
    let field = r#"<bpmn:extensionElements><camunda:field name="x"><camunda:string>y</camunda:string></camunda:field></bpmn:extensionElements>"#;
    let (_, w) = ok_task("serviceTask", r#"camunda:class="a.B""#, field);
    assert_eq!(
        codes(&w),
        [Code::JavaDelegateAsExternalTask, Code::IgnoredExtension]
    );
}

/// ADR-0025: the `reject` policy.
#[test]
fn java_delegates_rejected_under_reject_policy() {
    let opts = ParseOptions {
        java_delegates: JavaDelegatePolicy::Reject,
        ..ParseOptions::default()
    };
    for attrs in [
        r#"camunda:class="a.B""#,
        r#"camunda:delegateExpression="${x}""#,
        r#"camunda:expression="${x}""#,
    ] {
        let res = parse_bpmn(task_xml("serviceTask", attrs, "").as_bytes(), &opts);
        assert_diag(&res, Code::JavaDelegateRejected, Some("T"));
    }
    // External tasks are unaffected.
    let res = parse_bpmn(
        task_xml(
            "serviceTask",
            r#"camunda:type="external" camunda:topic="t""#,
            "",
        )
        .as_bytes(),
        &opts,
    );
    assert!(res.is_ok());
}

/// Camunda 8 models have no Camunda 7 implementation.
#[test]
fn service_task_without_implementation_is_error() {
    let xml = include_bytes!("fixtures/camunda8/zeebe-service-task.bpmn");
    let res = parse(xml);
    let d = assert_diag(&res, Code::ServiceTaskWithoutImplementation, Some("Charge"));
    assert_eq!(d.line, Some(7));
    let res = parse_task("serviceTask", "", "");
    assert_diag(&res, Code::ServiceTaskWithoutImplementation, Some("T"));
}

#[test]
fn connector_rejected_and_result_variable_warns() {
    let connector = r#"<bpmn:extensionElements><camunda:connector><camunda:connectorId>http</camunda:connectorId></camunda:connector></bpmn:extensionElements>"#;
    let res = parse_task(
        "serviceTask",
        r#"camunda:type="external" camunda:topic="t""#,
        connector,
    );
    assert_diag(&res, Code::UnsupportedElement, Some("T"));

    let (_, w) = ok_task(
        "serviceTask",
        r#"camunda:type="external" camunda:topic="t" camunda:resultVariable="r""#,
        "",
    );
    assert_eq!(codes(&w), [Code::IgnoredExtension]);
}

const ERROR_DEFINITION: &str = r#"<bpmn:extensionElements>
<camunda:errorEventDefinition id="E" errorRef="Err" expression="${x}"/></bpmn:extensionElements>"#;

/// DEP-3, NFR-11, #145: BPMN errors are missing, so the model is refused.
#[test]
fn error_event_definition_on_an_external_task_is_an_error() {
    for (tag, namespace) in [
        ("serviceTask", "http://camunda.org/schema/1.0/bpmn"),
        ("serviceTask", "http://operaton.org/schema/1.0/bpmn"),
        ("serviceTask", "http://agata.dev/schema/1.0/bpmn"),
        ("businessRuleTask", "http://camunda.org/schema/1.0/bpmn"),
    ] {
        let inner = ERROR_DEFINITION.replace(
            "<camunda:errorEventDefinition",
            &format!(r#"<v:errorEventDefinition xmlns:v="{namespace}""#),
        );
        // The attributes of the task can have another of the three namespaces.
        for namespace in ["camunda.org", "operaton.org", "agata.dev"] {
            let attrs = format!(
                r#"xmlns:w="http://{namespace}/schema/1.0/bpmn" w:type="external" w:topic="t""#
            );
            let res = parse_task(tag, &attrs, &inner);
            assert_diag(&res, Code::UnsupportedElement, Some("T"));
        }
        let res = parse_task(tag, r#"camunda:type="external" camunda:topic="t""#, &inner);
        let d = assert_diag(&res, Code::UnsupportedElement, Some("T"));
        assert_eq!(d.severity, Severity::Error, "{tag} {namespace}");
        assert_eq!(
            d.message,
            "<errorEventDefinition> is not supported (planned: M5)"
        );
        let xml = task_xml(tag, r#"camunda:type="external" camunda:topic="t""#, &inner);
        let (line, text) = xml
            .lines()
            .enumerate()
            .find(|(_, l)| l.contains("<v:errorEventDefinition"))
            .expect("the element");
        let column = text.find("<v:").expect("its start") + 1;
        assert_eq!(d.line, u32::try_from(line + 1).ok());
        assert_eq!(d.column, u32::try_from(column).ok());
    }
}

/// Camunda 7 reads the element only on `camunda:type="external"`.
#[test]
fn error_event_definition_elsewhere_is_only_ignored() {
    for (tag, attrs) in [
        ("serviceTask", r#"camunda:class="a.B""#),
        ("serviceTask", r#"camunda:expression="${x}""#),
        ("userTask", ""),
    ] {
        let (_, w) = ok_task(tag, attrs, ERROR_DEFINITION);
        assert!(
            w.iter()
                .any(|d| d.code == Code::IgnoredExtension && d.message.contains("errorEvent")),
            "{tag} {attrs}: {w:#?}"
        );
    }
}

#[test]
fn error_event_definition_in_a_skipped_process_gives_nothing() {
    let xml = task_xml(
        "serviceTask",
        r#"camunda:type="external" camunda:topic="t""#,
        ERROR_DEFINITION,
    )
    .replace(r#"isExecutable="true""#, r#"isExecutable="false""#);
    let parsed = parse(xml).expect("the process is skipped");
    assert!(parsed.processes.is_empty());
    assert!(
        parsed
            .warnings
            .iter()
            .all(|d| !d.message.contains("errorEvent")),
        "{:#?}",
        parsed.warnings
    );
}

#[test]
fn overlong_topic_or_literal_assignee_is_value_too_long() {
    let long = "x".repeat(1025);
    let res = parse_task(
        "serviceTask",
        &format!(r#"camunda:type="external" camunda:topic="{long}""#),
        "",
    );
    assert_diag(&res, Code::ValueTooLong, Some("T"));
    let res = parse_task("serviceTask", &format!(r#"camunda:class="{long}""#), "");
    assert_diag(&res, Code::ValueTooLong, Some("T"));
    let res = parse_task("userTask", &format!(r#"camunda:assignee="{long}""#), "");
    assert_diag(&res, Code::ValueTooLong, Some("T"));
    let items = vec!["u"; 257].join(",");
    let res = parse_task(
        "userTask",
        &format!(r#"camunda:candidateUsers="{items}""#),
        "",
    );
    assert_diag(&res, Code::ValueTooLong, Some("T"));
    // A long expression is fine up to max_expr_len.
    let res = parse_task(
        "serviceTask",
        &format!(r#"camunda:type="external" camunda:topic="${{{long}}}""#),
        "",
    );
    assert!(res.is_ok());
}

fn decision(p: &CompiledProcess) -> DecisionRefDef {
    match behavior(p, "T") {
        Behavior::BusinessRuleTask(BusinessRule::Decision(d)) => d,
        other => panic!("not a decision task: {other:?}"),
    }
}

/// ENG-12, ADR-0023: `decisionRef` and its attributes.
#[test]
fn business_rule_task_decision_ref() {
    let (p, w) = ok_task(
        "businessRuleTask",
        r#"camunda:decisionRef="credit-check""#,
        "",
    );
    assert!(w.is_empty(), "{w:#?}");
    let d = decision(&p);
    assert_eq!(expr(&p, d.decision).source, "credit-check");
    assert_eq!(d.binding, Binding::Latest);
    assert_eq!(d.tenant_id, None);
    assert_eq!(d.result_variable, None);
    assert_eq!(d.map_result, MapDecisionResult::ResultList);

    let (p, _) = ok_task(
        "businessRuleTask",
        r#"camunda:decisionRef="${d}" camunda:decisionRefBinding="version" camunda:decisionRefVersion="3"
           camunda:decisionRefTenantId="t-1" camunda:resultVariable=" out " camunda:mapDecisionResult="singleEntry""#,
        "",
    );
    let d = decision(&p);
    assert_eq!(expr(&p, d.decision).dialect, Dialect::Juel);
    let Binding::Version(v) = d.binding else {
        panic!("{:?}", d.binding)
    };
    assert_eq!(expr(&p, v).source, "3");
    assert_eq!(expr(&p, d.tenant_id.unwrap()).source, "t-1");
    assert_eq!(d.result_variable.as_deref(), Some("out"));
    assert_eq!(d.map_result, MapDecisionResult::SingleEntry);

    for (binding, extra) in [
        ("deployment", ""),
        ("versionTag", r#"camunda:decisionRefVersionTag="v1""#),
    ] {
        let (p, _) = ok_task(
            "businessRuleTask",
            &format!(r#"camunda:decisionRef="d" camunda:decisionRefBinding="{binding}" {extra}"#),
            "",
        );
        let b = decision(&p).binding;
        match binding {
            "deployment" => assert_eq!(b, Binding::Deployment),
            _ => assert!(matches!(b, Binding::VersionTag(_)), "{b:?}"),
        }
    }
    for (name, v) in [
        ("single-entry", "mapDecisionResult"),
        ("sideways", "decisionRefBinding"),
    ] {
        let res = parse_task(
            "businessRuleTask",
            &format!(r#"camunda:decisionRef="d" camunda:{v}="{name}""#),
            "",
        );
        assert_diag(&res, Code::InvalidAttribute, Some("T"));
    }
    for binding in ["version", "versionTag"] {
        let res = parse_task(
            "businessRuleTask",
            &format!(r#"camunda:decisionRef="d" camunda:decisionRefBinding="{binding}""#),
            "",
        );
        assert_diag(&res, Code::MissingAttribute, Some("T"));
    }
}

#[test]
fn business_rule_task_external_or_delegate() {
    let (p, w) = ok_task(
        "businessRuleTask",
        r#"camunda:type="external" camunda:topic="score" camunda:resultVariable="r""#,
        "",
    );
    let Behavior::BusinessRuleTask(BusinessRule::External(d)) = behavior(&p, "T") else {
        panic!()
    };
    assert_eq!(d.origin, TopicOrigin::External);
    assert_eq!(codes(&w), [Code::IgnoredExtension]);
    let (p, _) = ok_task(
        "businessRuleTask",
        r#"camunda:delegateExpression="${rules}""#,
        "",
    );
    assert!(matches!(
        behavior(&p, "T"),
        Behavior::BusinessRuleTask(BusinessRule::External(_))
    ));
    let res = parse_task("businessRuleTask", "", "");
    assert_diag(&res, Code::ServiceTaskWithoutImplementation, Some("T"));
}

fn user(p: &CompiledProcess) -> UserTaskDef {
    match behavior(p, "T") {
        Behavior::UserTask(d) => d,
        other => panic!("not a user task: {other:?}"),
    }
}

fn sources(p: &CompiledProcess, ids: &[ExprId]) -> Vec<(Dialect, String)> {
    ids.iter()
        .map(|id| (expr(p, *id).dialect, expr(p, *id).source.clone()))
        .collect()
}

/// Rule 13, ADR-0023: assignment attributes are value fields, lists are split.
#[test]
fn user_task_assignment_fields() {
    let (p, w) = ok_task(
        "userTask",
        r#"camunda:assignee="${starter}" camunda:candidateUsers="kermit, ${f(a, b)} ,piggy"
           camunda:candidateGroups="mgmt,=g" camunda:dueDate="${due}" camunda:followUpDate="2030-01-01T00:00:00"
           camunda:priority="50""#,
        "",
    );
    // `=g` in a camunda: attribute is ambiguous.
    assert_eq!(codes(&w), [Code::AmbiguousFeelPrefix]);
    let d = user(&p);
    assert_eq!(expr(&p, d.assignee.unwrap()).dialect, Dialect::Juel);
    assert_eq!(
        sources(&p, &d.candidate_users),
        [
            (Dialect::Literal, "kermit".to_owned()),
            (Dialect::Juel, "${f(a, b)}".to_owned()),
            (Dialect::Literal, "piggy".to_owned())
        ]
    );
    assert_eq!(
        sources(&p, &d.candidate_groups),
        [
            (Dialect::Literal, "mgmt".to_owned()),
            (Dialect::Feel, "g".to_owned())
        ]
    );
    assert_eq!(expr(&p, d.due_date.unwrap()).source, "${due}");
    assert_eq!(
        expr(&p, d.follow_up_date.unwrap()).dialect,
        Dialect::Literal
    );
    assert_eq!(expr(&p, d.priority.unwrap()).source, "50");
    assert_eq!(d.form, None);

    let (p, _) = ok_task("userTask", "", "");
    assert_eq!(user(&p), UserTaskDef::default());
}

/// ADR-0073: only a name with an expression is one, and the text stays.
#[test]
fn the_name_of_a_user_task_can_have_expressions() {
    for (name, dialect, source) in [
        ("Approve ${orderId}", Dialect::Juel, "Approve ${orderId}"),
        ("#{title}", Dialect::Juel, "#{title}"),
        (r"\${title}", Dialect::Juel, r"\${title}"),
        (" = title", Dialect::Feel, " title"),
        // FEEL first, also if it has the text of JUEL.
        ("= '${title}'", Dialect::Feel, " '${title}'"),
    ] {
        let (p, w) = ok_task("userTask", &format!(r#"name="{name}""#), "");
        let found = expr(&p, user(&p).name.expect(name));
        assert_eq!((found.dialect, found.source.as_str()), (dialect, source));
        // Camunda 7 shows a name with `=` as it is.
        let expected: &[Code] = match dialect {
            Dialect::Feel => &[Code::AmbiguousFeelPrefix],
            _ => &[],
        };
        assert_eq!(codes(&w), expected, "{name}");
        let element = p.element(p.by_id["T"]);
        assert_eq!(element.name.as_deref(), Some(name));
    }
    let long = "x".repeat(60_000);
    for name in ["Approve", "", " ", "=", " = ", "5 $ {a}", "a = b", &long] {
        let (p, w) = ok_task("userTask", &format!(r#"name="{name}""#), "");
        assert_eq!(user(&p), UserTaskDef::default(), "{name}");
        assert_eq!(codes(&w), [], "{name}");
        assert!(p.expressions.is_empty(), "{name}");
    }
    let (p, _) = ok_task("task", r#"name="Approve ${orderId}""#, "");
    assert!(p.expressions.is_empty());
}

/// ADR-0073: it is no reason to refuse the model.
#[test]
fn a_name_that_is_too_long_for_an_expression_is_text() {
    let xml = r#"<bpmn:definitions xmlns:bpmn="http://www.omg.org/spec/BPMN/20100524/MODEL">
        <bpmn:process id="P" isExecutable="true"><bpmn:startEvent id="S"/>
        <bpmn:userTask id="T" name="Approve ${orderId}"/>
        <bpmn:sequenceFlow id="f" sourceRef="S" targetRef="T"/></bpmn:process></bpmn:definitions>"#;
    let mut options = agata_model::ParseOptions::default();
    options.limits.max_expr_len = 17;
    let parsed = agata_model::parse_bpmn(xml.as_bytes(), &options).expect("a warning");
    assert_eq!(codes(&parsed.warnings), [Code::ValueTooLong]);
    assert_eq!(user(&parsed.processes[0]), UserTaskDef::default());
}

fn performer(tag: &str, text: &str) -> String {
    format!(
        r#"<bpmn:{tag} id="R{tag}"><bpmn:resourceAssignmentExpression><bpmn:formalExpression>{text}</bpmn:formalExpression></bpmn:resourceAssignmentExpression></bpmn:{tag}>"#
    )
}

/// Rule 13: `humanPerformer` and `potentialOwner`.
#[test]
fn human_performer_and_potential_owner_map_to_assignment() {
    let inner = format!(
        "{}{}",
        performer("humanPerformer", "kermit"),
        performer("potentialOwner", "user(piggy), group(mgmt), ops, ${grp}")
    );
    let (p, w) = ok_task("userTask", "", &inner);
    assert!(w.is_empty(), "{w:#?}");
    let d = user(&p);
    assert_eq!(expr(&p, d.assignee.unwrap()).source, "kermit");
    assert_eq!(
        sources(&p, &d.candidate_users),
        [(Dialect::Literal, "piggy".to_owned())]
    );
    assert_eq!(
        sources(&p, &d.candidate_groups),
        [
            (Dialect::Literal, "mgmt".to_owned()),
            (Dialect::Literal, "ops".to_owned()),
            (Dialect::Juel, "${grp}".to_owned())
        ]
    );
}

/// The candidate errors of a task, each with its line.
fn too_long(res: &Result<ParsedBpmn, ParseError>) -> Vec<(String, Option<u32>)> {
    let e = res.as_ref().expect_err("parse must fail");
    e.diagnostics
        .iter()
        .map(|d| {
            assert_eq!(d.code, Code::ValueTooLong, "{d:#?}");
            assert_eq!(d.element_id.as_deref(), Some("T"));
            (d.message.clone(), d.line)
        })
        .collect()
}

fn items(item: &str, n: usize) -> String {
    vec![item; n].join(",")
}

/// A `potentialOwner` without an ID, so that a task can have several.
fn owner(text: &str) -> String {
    performer("potentialOwner", text).replace(r#" id="RpotentialOwner""#, "")
}

/// DEP-3, NFR-15, ADR-0049: one limit per field over all sources.
#[test]
fn candidate_limit_counts_all_sources_of_a_field() {
    let attrs = format!(r#"camunda:candidateUsers="{}""#, items("u", 200));
    let inner = format!("\n{}", owner(&items("user(x)", 100)));
    let res = parse_task("userTask", &attrs, "");
    assert!(res.is_ok());
    let res = parse_task("userTask", &attrs, &inner);
    let errors = too_long(&res);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].0, "the task has more than 256 candidate users");
    // The source over the limit is the potentialOwner on the next line.
    assert_eq!(errors[0].1, Some(6));
}

#[test]
fn exactly_max_list_items_over_several_sources_are_accepted() {
    let attrs = format!(
        r#"camunda:candidateUsers="{},," camunda:candidateGroups="{}""#,
        items("u", 100),
        items("g", 100)
    );
    let mixed = format!("{},{}", items("user(x)", 100), items("group(y)", 156));
    let inner = [
        owner(&format!(" , {mixed},, ")),
        owner(&items("user(z)", 56)),
    ]
    .concat();
    let (p, _) = ok_task("userTask", &attrs, &inner);
    let d = user(&p);
    assert_eq!(d.candidate_users.len(), 256);
    assert_eq!(d.candidate_groups.len(), 256);
}

#[test]
fn one_potential_owner_holds_max_users_and_max_groups() {
    let text = format!("{},{}", items("user(x)", 256), items("group(y)", 256));
    let (p, _) = ok_task("userTask", "", &owner(&text));
    let d = user(&p);
    assert_eq!(d.candidate_users.len(), 256);
    assert_eq!(d.candidate_groups.len(), 256);
}

#[test]
fn candidate_users_and_groups_are_counted_and_reported_separately() {
    let inner = owner(&items("user(x)", 100)).repeat(10) + &owner(&items("g", 257)).repeat(2);
    let res = parse_task("userTask", "", &inner);
    let messages: Vec<String> = too_long(&res).into_iter().map(|e| e.0).collect();
    assert_eq!(
        messages,
        [
            "the task has more than 256 candidate users",
            "the task has more than 256 candidate groups"
        ]
    );
}

/// Items that are not compiled still count, so they cannot pile up errors.
#[test]
fn incomplete_potential_owner_items_count_towards_the_limit() {
    let inner = owner(&items("user(x)", 256)) + &owner(&items("user(=a", 1));
    let res = parse_task("userTask", "", &inner);
    assert_eq!(too_long(&res).len(), 1);
}

#[test]
fn conflicting_assignment() {
    let two = format!(
        "{}{}",
        performer("humanPerformer", "a"),
        performer("humanPerformer", "b").replace("Rhuman", "R2human")
    );
    let res = parse_task("userTask", "", &two);
    assert_diag(&res, Code::ConflictingAssignment, Some("T"));
    let res = parse_task(
        "userTask",
        r#"camunda:assignee="x""#,
        &performer("humanPerformer", "a"),
    );
    assert_diag(&res, Code::ConflictingAssignment, Some("T"));
}

/// Rule 13: forms.
#[test]
fn form_key_and_form_ref_with_binding() {
    let (p, _) = ok_task("userTask", r#"camunda:formKey="app:forms/order.html""#, "");
    let Some(FormDef::Key(k)) = user(&p).form else {
        panic!()
    };
    assert_eq!(expr(&p, k).source, "app:forms/order.html");

    let (p, _) = ok_task("userTask", r#"camunda:formRef="order-form""#, "");
    let Some(FormDef::Ref { form_id, binding }) = user(&p).form else {
        panic!()
    };
    assert_eq!(expr(&p, form_id).source, "order-form");
    assert_eq!(binding, Binding::Latest);

    let (p, _) = ok_task(
        "userTask",
        r#"camunda:formRef="f" camunda:formRefBinding="version" camunda:formRefVersion="2""#,
        "",
    );
    let Some(FormDef::Ref {
        binding: Binding::Version(v),
        ..
    }) = user(&p).form
    else {
        panic!()
    };
    assert_eq!(expr(&p, v).source, "2");
    let (p, _) = ok_task(
        "userTask",
        r#"camunda:formRef="f" camunda:formRefBinding="deployment""#,
        "",
    );
    assert!(matches!(
        user(&p).form,
        Some(FormDef::Ref {
            binding: Binding::Deployment,
            ..
        })
    ));
    // Forms have no version-tag binding.
    let res = parse_task(
        "userTask",
        r#"camunda:formRef="f" camunda:formRefBinding="versionTag""#,
        "",
    );
    assert_diag(&res, Code::InvalidAttribute, Some("T"));
}

#[test]
fn form_ref_version_binding_requires_version() {
    let res = parse_task(
        "userTask",
        r#"camunda:formRef="f" camunda:formRefBinding="version""#,
        "",
    );
    assert_diag(&res, Code::MissingAttribute, Some("T"));
}

#[test]
fn form_key_and_form_ref_together_is_error() {
    let res = parse_task("userTask", r#"camunda:formKey="k" camunda:formRef="f""#, "");
    assert_diag(&res, Code::ConflictingFormDefinition, Some("T"));
}

#[test]
fn form_data_and_task_listener_warn() {
    let ext = r#"<bpmn:extensionElements>
        <camunda:formData><camunda:formField id="a" type="string"/></camunda:formData>
        <camunda:taskListener event="create" class="a.B"/>
        <camunda:executionListener event="start" class="a.B"/>
        <foreign:thing xmlns:foreign="urn:foreign"/>
    </bpmn:extensionElements>"#;
    let (_, w) = ok_task("userTask", "", ext);
    assert_eq!(codes(&w), [Code::IgnoredExtension; 3]);
    assert!(
        w.iter()
            .all(|d| d.severity == Severity::Warning && d.line.is_some())
    );
    let (_, w) = ok_task(
        "userTask",
        "",
        r#"<bpmn:extensionElements><camunda:mystery/></bpmn:extensionElements>"#,
    );
    assert_eq!(codes(&w), [Code::UnknownExtension]);
}

/// Rule 13: the start event keeps its initiator and form.
#[test]
fn start_event_initiator_and_form_are_stored() {
    let xml = process(
        r#"<bpmn:startEvent id="Start" camunda:initiator="starter" camunda:formRef="start-form" camunda:formRefBinding="deployment"/>
<bpmn:endEvent id="End"/>
<bpmn:sequenceFlow id="F1" sourceRef="Start" targetRef="End"/>"#,
    );
    let p = parse(xml).unwrap();
    let Behavior::StartEvent(StartEventDef {
        initiator,
        form,
        timer: None,
    }) = behavior(&p.processes[0], "Start")
    else {
        panic!()
    };
    assert_eq!(initiator.as_deref(), Some("starter"));
    assert!(matches!(
        form,
        Some(FormDef::Ref {
            binding: Binding::Deployment,
            ..
        })
    ));
    // Without them: nothing.
    let p = parse(minimal_process()).unwrap();
    assert_eq!(
        behavior(&p.processes[0], "Start"),
        Behavior::StartEvent(StartEventDef::default())
    );
    // A start form key and a form ref conflict.
    let xml = process(
        r#"<bpmn:startEvent id="Start" camunda:formKey="k" camunda:formRef="r"/>
<bpmn:endEvent id="End"/>
<bpmn:sequenceFlow id="F1" sourceRef="Start" targetRef="End"/>"#,
    );
    assert_diag(&parse(xml), Code::ConflictingFormDefinition, Some("Start"));
}

/// Review S-LOW-2: a derived topic with control or invisible characters is
/// rejected, not echoed.
#[test]
fn java_delegate_topic_with_control_or_bidi_characters_is_rejected() {
    for bad in ["a&#x9F;[31m.B", "a.&#x202E;B", "a&#x85;.B", "a&#x7F;.B"] {
        let attrs = format!(r#"camunda:class="{bad}""#);
        let res = parse(task_xml("serviceTask", &attrs, ""));
        let d = assert_diag(&res, Code::InvalidAttribute, Some("T"));
        assert!(
            !d.message.chars().any(|c| c.is_control() || c == '\u{202E}'),
            "{:?}",
            d.message
        );
    }
}

/// DEP-3, NFR-15: rejecting invisible characters must not hit non-ASCII letters
/// and combining marks in IDs and derived topics, nor emoji sequences (ZWJ,
/// U+FE0F) in names and I/O parameter values.
#[test]
fn non_ascii_ids_topics_and_emoji_text_are_kept() {
    for word in ["Prüfung", "Έλεγχος", "审核", "مراجعة", "e\u{300}"] {
        let xml = process(&format!(
            r#"<bpmn:startEvent id="S"/><bpmn:serviceTask id="{word}" camunda:class="de.{word}"/>"#
        ));
        let p = parse(xml).expect(word).processes.remove(0);
        let Behavior::ServiceTask(d) = behavior(&p, word) else {
            panic!("{word}: not a service task");
        };
        assert_eq!(expr(&p, d.topic).source, format!("de.{word}"));
    }

    let emoji = "\u{1F469}\u{200D}\u{1F4BB} \u{2764}\u{FE0F}";
    let (p, _) = ok_task(
        "serviceTask",
        &format!(r#"name="{emoji}" camunda:type="external" camunda:topic="t""#),
        &format!(
            r#"<bpmn:extensionElements><camunda:inputOutput><camunda:inputParameter name="a">{emoji}</camunda:inputParameter></camunda:inputOutput></bpmn:extensionElements>"#
        ),
    );
    let task = &p.elements[p.by_id["T"].0 as usize];
    assert_eq!(task.name.as_deref(), Some(emoji));
    let agata_model::model::MappingValue::Expr(value) = task.io.inputs[0].value else {
        panic!("not a text value: {:?}", task.io.inputs[0].value);
    };
    assert_eq!(expr(&p, value).source, emoji);
}

fn task_row(
    label: &'static str,
    tag: &'static str,
    field: &'static str,
    attrs: &'static str,
) -> UnsafeRow {
    let xml = move |v: &str| task_xml(tag, &attrs.replace("{}", v), "");
    (label, "T", field, Box::new(xml))
}

fn performer_row(label: &'static str, tag: &'static str, text: &'static str) -> UnsafeRow {
    let xml = move |v: &str| {
        let inner = format!(
            "<bpmn:{tag}><bpmn:resourceAssignmentExpression><bpmn:formalExpression>{}</bpmn:formalExpression></bpmn:resourceAssignmentExpression></bpmn:{tag}>",
            text.replace("{}", v)
        );
        task_xml("userTask", "", &inner)
    };
    (label, "T", tag, Box::new(xml))
}

/// DEP-3, NFR-15 (S-1): a literal topic with control or invisible characters is
/// rejected, without a `missing-attribute` cascade.
#[test]
fn literal_topic_with_unsafe_characters_is_rejected() {
    const ATTRS: &str = r#"camunda:type="external" camunda:topic="{}""#;
    assert_unsafe_literals_rejected(&[
        task_row("serviceTask topic", "serviceTask", "topic", ATTRS),
        task_row("businessRuleTask topic", "businessRuleTask", "topic", ATTRS),
    ]);
}

/// DEP-3, NFR-15 (S-2): the same for the other identifier-like attributes.
#[test]
fn literal_identifiers_with_unsafe_characters_are_rejected() {
    let initiator = |v: &str| {
        process(&format!(
            r#"<bpmn:startEvent id="Start" camunda:initiator="{v}"/>"#
        ))
    };
    let brt = "businessRuleTask";
    let user = "userTask";
    assert_unsafe_literals_rejected(&[
        task_row(
            "decisionRef",
            brt,
            "decisionRef",
            r#"camunda:decisionRef="{}""#,
        ),
        task_row(
            "decisionRefTenantId",
            brt,
            "decisionRefTenantId",
            r#"camunda:decisionRef="d" camunda:decisionRefTenantId="{}""#,
        ),
        task_row(
            "decisionRefVersionTag",
            brt,
            "decisionRefVersionTag",
            r#"camunda:decisionRef="d" camunda:decisionRefBinding="versionTag" camunda:decisionRefVersionTag="{}""#,
        ),
        task_row(
            "resultVariable",
            brt,
            "resultVariable",
            r#"camunda:decisionRef="d" camunda:resultVariable="{}""#,
        ),
        ("initiator", "Start", "initiator", Box::new(initiator)),
        task_row("dueDate", user, "dueDate", r#"camunda:dueDate="{}""#),
        task_row(
            "followUpDate",
            user,
            "followUpDate",
            r#"camunda:followUpDate="{}""#,
        ),
        task_row("priority", user, "priority", r#"camunda:priority="{}""#),
        task_row(
            "formRefVersion",
            user,
            "formRefVersion",
            r#"camunda:formRef="f" camunda:formRefBinding="version" camunda:formRefVersion="{}""#,
        ),
        task_row(
            "decisionRefVersion",
            brt,
            "decisionRefVersion",
            r#"camunda:decisionRef="d" camunda:decisionRefBinding="version" camunda:decisionRefVersion="{}""#,
        ),
        task_row(
            "taskPriority",
            "serviceTask",
            "taskPriority",
            r#"camunda:type="external" camunda:topic="t" camunda:taskPriority="{}""#,
        ),
        task_row("formKey", user, "formKey", r#"camunda:formKey="{}""#),
        task_row("formRef", user, "formRef", r#"camunda:formRef="{}""#),
        task_row("assignee", user, "assignee", r#"camunda:assignee="{}""#),
        task_row(
            "candidateUsers item",
            user,
            "candidateUsers",
            r#"camunda:candidateUsers="x, {}""#,
        ),
        task_row(
            "candidateGroups item",
            user,
            "candidateGroups",
            r#"camunda:candidateGroups="{},y""#,
        ),
        performer_row("humanPerformer", "humanPerformer", "{}"),
        performer_row("potentialOwner user()", "potentialOwner", "user({})"),
        performer_row(
            "potentialOwner group()",
            "potentialOwner",
            "group(g), group({})",
        ),
    ]);
}

/// ADR-0023: expression sources keep their line breaks.
#[test]
fn expressions_with_newlines_are_kept() {
    let (p, _) = ok_task(
        "serviceTask",
        r#"camunda:type="external" camunda:topic="${a&#10;}""#,
        "",
    );
    assert_eq!(expr(&p, external(&p).topic).source, "${a\n}");
    let (p, _) = ok_task("userTask", r#"camunda:assignee="=a&#10;+b""#, "");
    let Behavior::UserTask(user) = behavior(&p, "T") else {
        panic!("not a user task");
    };
    assert_eq!(expr(&p, user.assignee.unwrap()).source, "a\n+b");
}

/// DEP-3: values and names are free text, not identifiers.
#[test]
fn free_text_with_newlines_and_joiners_is_kept() {
    let text = "&#10;x&#10;y \u{1F469}\u{200D}\u{1F4BB} \u{2764}\u{FE0F}";
    let ext = format!(
        r#"<bpmn:extensionElements>
<camunda:inputOutput>
<camunda:inputParameter name="a">{text}</camunda:inputParameter>
<camunda:inputParameter name="l"><camunda:list><camunda:value>{text}</camunda:value></camunda:list></camunda:inputParameter>
<camunda:outputParameter name="m"><camunda:map><camunda:entry key="k">{text}</camunda:entry></camunda:map></camunda:outputParameter>
</camunda:inputOutput>
<camunda:properties><camunda:property name="p" value="{text}"/></camunda:properties>
<camunda:failedJobRetryTimeCycle>PT5M,&#10;PT10M</camunda:failedJobRetryTimeCycle>
</bpmn:extensionElements>"#
    );
    let xml = definitions(&format!(
        r#"<bpmn:process id="P" isExecutable="true" name="n&#x200D;m">
<bpmn:startEvent id="S"/>
<bpmn:serviceTask id="T" name="n&#x200D;m" camunda:type="external" camunda:topic="t">{ext}</bpmn:serviceTask>
</bpmn:process>"#
    ));
    let p = parse(xml).unwrap().processes.remove(0);
    assert_eq!(p.name.as_deref(), Some("n\u{200D}m"));
    let task = &p.elements[p.by_id["T"].0 as usize];
    assert_eq!(task.name.as_deref(), Some("n\u{200D}m"));
    assert_eq!(task.io.inputs.len(), 2);
    assert_eq!(task.io.outputs.len(), 1);
    assert!(task.properties[0].1.contains("x\ny \u{1F469}\u{200D}"));
    let cycle = expr(&p, task.retry_time_cycle.unwrap());
    assert_eq!(cycle.source, "PT5M,\nPT10M");
}

/// DEP-3: surrounding whitespace is trimmed before the check.
#[test]
fn surrounding_newlines_of_literals_are_trimmed() {
    let ext = r#"<bpmn:extensionElements>
<camunda:inputOutput><camunda:inputParameter name="&#10;i&#10;">1</camunda:inputParameter></camunda:inputOutput>
<camunda:properties><camunda:property name="&#10;p&#10;"/></camunda:properties>
</bpmn:extensionElements>"#;
    let (p, _) = ok_task(
        "serviceTask",
        r#"camunda:type="external" camunda:topic="&#10;t&#10;""#,
        ext,
    );
    assert_eq!(expr(&p, external(&p).topic).source, "t");
    let task = &p.elements[p.by_id["T"].0 as usize];
    assert_eq!(task.io.inputs[0].name, "i");
    assert_eq!(task.properties[0].0, "p");
    let (p, _) = ok_task(
        "businessRuleTask",
        r#"camunda:decisionRef="&#10;d&#10;" camunda:resultVariable="&#10;r&#10;""#,
        "",
    );
    let Behavior::BusinessRuleTask(BusinessRule::Decision(d)) = behavior(&p, "T") else {
        panic!("not a decision task");
    };
    assert_eq!(expr(&p, d.decision).source, "d");
    assert_eq!(d.result_variable.as_deref(), Some("r"));
}

/// DEP-3: the error points at the value, not at the start of a multi-line text.
#[test]
fn unsafe_literal_in_multi_line_performer_text_reports_its_line() {
    for (tag, text) in [
        ("humanPerformer", "\n\n  a&#x9B;b\n"),
        ("potentialOwner", "x,\n\n  user(a&#x9B;b)\n"),
    ] {
        let inner = format!(
            "<bpmn:{tag}><bpmn:resourceAssignmentExpression><bpmn:formalExpression>{text}</bpmn:formalExpression></bpmn:resourceAssignmentExpression></bpmn:{tag}>"
        );
        let xml = task_xml("userTask", "", &inner);
        let line = 1 + xml.lines().position(|l| l.contains("a&#x9B;b")).unwrap();
        let d = assert_diag(&parse(xml), Code::InvalidAttribute, Some("T"));
        assert_eq!(d.line, Some(line as u32), "{tag}");
    }
}

/// NFR-15: the message names the character even when the echo is cut off.
#[test]
fn unsafe_character_beyond_the_quoted_part_is_named() {
    let topic = format!("{}&#xAD;&#x9B;", "a".repeat(200));
    let res = parse_task(
        "serviceTask",
        &format!(r#"camunda:type="external" camunda:topic="{topic}""#),
        "",
    );
    let d = assert_diag(&res, Code::InvalidAttribute, Some("T"));
    assert!(
        d.message.contains("characters (U+00AD): '"),
        "{}",
        d.message
    );
}

/// ENG-12, ADR-0023: a FEEL list is one candidate expression.
#[test]
fn feel_candidate_list_is_one_expression() {
    let (p, _) = ok_task(
        "userTask",
        r#"camunda:candidateUsers='=["a","b"]' camunda:candidateGroups='=if x then "a" else f(b, c),g'"#,
        "",
    );
    let Behavior::UserTask(d) = behavior(&p, "T") else {
        panic!("not a user task");
    };
    let sources = |ids: &[ExprId]| -> Vec<(Dialect, String)> {
        ids.iter()
            .map(|&id| (expr(&p, id).dialect, expr(&p, id).source.clone()))
            .collect()
    };
    assert_eq!(
        sources(&d.candidate_users),
        [(Dialect::Feel, r#"["a","b"]"#.to_owned())]
    );
    assert_eq!(
        sources(&d.candidate_groups),
        [
            (Dialect::Feel, r#"if x then "a" else f(b, c)"#.to_owned()),
            (Dialect::Literal, "g".to_owned())
        ]
    );
}

/// ADR-0023: a FEEL expression in `user(…)` or `group(…)` is one item.
#[test]
fn potential_owner_keeps_wrapped_feel_together() {
    let owners = |text: &str| {
        let (p, _) = ok_task("userTask", "", &performer("potentialOwner", text));
        let d = user(&p);
        (
            sources(&p, &d.candidate_users),
            sources(&p, &d.candidate_groups),
        )
    };
    let feel = |s: &str| (Dialect::Feel, s.to_owned());
    let literal = |s: &str| (Dialect::Literal, s.to_owned());
    for wrapper in ["user(=", "user( = "] {
        let (users, groups) = owners(&format!(r#"{wrapper}f("a", admins, "b")), group(y)"#));
        assert_eq!(users.len(), 1, "{users:?}");
        assert_eq!(users[0].0, Dialect::Feel);
        assert_eq!(users[0].1.trim(), r#"f("a", admins, "b")"#);
        assert_eq!(groups, [literal("y")]);
    }
    assert_eq!(
        owners(r#"group(=["a", "b"]), user(x)"#),
        (vec![literal("x")], vec![feel(r#"["a", "b"]"#)])
    );
    assert_eq!(
        owners("=f(a, b), user(x)"),
        (vec![literal("x")], vec![feel("f(a, b)")])
    );
    assert_eq!(
        owners("user(x), group(y)"),
        (vec![literal("x")], vec![literal("y")])
    );
}

/// ADR-0023: an unclosed `user(=…` is an error, not a literal group.
#[test]
fn potential_owner_rejects_unclosed_feel_wrapper() {
    for text in [
        "user(=f(x in ]1..5], admins, y))",
        "user(=x in ]1..5], admins)",
        "user(=x in [1..5[), y",
        "user(=f(a, b), admins",
        "user(=f(a, b",
        "group( = f(a, b",
    ] {
        let res = parse_task("userTask", "", &performer("potentialOwner", text));
        let d = assert_diag(&res, Code::InvalidAttribute, Some("T"));
        assert!(d.line.is_some(), "{d:?}");
        assert!(d.message.contains("potentialOwner item '"), "{d:?}");
    }
    let (p, _) = ok_task("userTask", "", &performer("potentialOwner", "user(x"));
    let d = user(&p);
    assert!(d.candidate_users.is_empty());
    assert_eq!(
        sources(&p, &d.candidate_groups),
        [(Dialect::Literal, "user(x".to_owned())]
    );
}

/// DEP-3: a performer has one expression, and nothing in it is skipped.
#[test]
fn unexpected_content_of_a_performer_is_an_error() {
    const FE: &str = "<bpmn:formalExpression>a</bpmn:formalExpression>";
    let rae = |inner: &str| {
        format!("<bpmn:resourceAssignmentExpression>{inner}</bpmn:resourceAssignmentExpression>")
    };
    let second = r#"<bpmn:formalExpression id="FE2">b</bpmn:formalExpression>"#;
    for tag in ["humanPerformer", "potentialOwner"] {
        for (inner, at) in [
            (
                rae("<bpmn:formalExpression>a<b/></bpmn:formalExpression>"),
                "<b/>",
            ),
            (rae("<formalExpression>a</formalExpression>"), "<formalE"),
            (
                rae(r#"<x:formalExpression xmlns:x="urn:x">a</x:formalExpression>"#),
                "<x:formalE",
            ),
            (
                rae("<bpmn:formalExpresion>a</bpmn:formalExpresion>"),
                "<bpmn:formalE",
            ),
            (
                rae(&format!("{FE}{second}")),
                r#"<bpmn:formalExpression id="FE2""#,
            ),
            (
                format!("{}{}", rae(FE), rae(second)),
                r#"<bpmn:formalExpression id="FE2""#,
            ),
            (rae("kermit"), "kermit"),
            ("kermit".to_owned(), "kermit"),
            ("<resourceAssignmentExpression/>".to_owned(), "<resourceA"),
        ] {
            let xml = process(&format!(
                r#"<bpmn:startEvent id="S"/>
<bpmn:userTask id="T"><bpmn:{tag}>{inner}</bpmn:{tag}></bpmn:userTask>
<bpmn:sequenceFlow id="F" sourceRef="S" targetRef="T"/>"#
            ));
            assert_only_error_at(&xml, Code::UnsupportedElement, "T", at);
        }
        let (_, warnings) = ok_task(
            "userTask",
            "",
            &format!(
                r#"<bpmn:{tag}><bpmn:documentation>d</bpmn:documentation><bpmn:extensionElements><m:x xmlns:m="urn:m"/></bpmn:extensionElements>{}</bpmn:{tag}>"#,
                rae(&format!("<bpmn:documentation>d</bpmn:documentation>{FE}"))
            ),
        );
        assert!(warnings.is_empty(), "{warnings:#?}");
    }
}

/// DEP-3: valid BPMN that assigns nobody here, as in Camunda 7.
#[test]
fn performers_without_an_effect_warn() {
    let rae = |inner: &str| {
        format!("<bpmn:resourceAssignmentExpression>{inner}</bpmn:resourceAssignmentExpression>")
    };
    let none = "<bpmn:resourceRef>R</bpmn:resourceRef>";
    let some = rae("<bpmn:formalExpression>a</bpmn:formalExpression>");
    let old = rae("<bpmn:expression>a</bpmn:expression>");
    let empty = rae("<bpmn:formalExpression/>");
    for (task, tag, inner) in [
        ("userTask", "humanPerformer", none),
        ("userTask", "humanPerformer", &old),
        ("userTask", "potentialOwner", &old),
        ("userTask", "potentialOwner", &empty),
        ("userTask", "potentialOwner", ""),
        ("userTask", "performer", &some),
        ("userTask", "resourceRole", &some),
        ("manualTask", "humanPerformer", &some),
    ] {
        let (_, warnings) = ok_task(task, "", &format!("<bpmn:{tag}>{inner}</bpmn:{tag}>"));
        let got: Vec<_> = warnings
            .iter()
            .map(|d| (d.code, d.element_id.as_deref()))
            .collect();
        assert_eq!(
            got,
            [(Code::UnsupportedElement, Some("T"))],
            "{task} {tag} {inner}"
        );
    }
}

/// ADR-0023: the language of a performer is checked as that of a condition.
#[test]
fn the_language_of_a_performer_is_checked() {
    const FEEL: &str = "https://www.omg.org/spec/FEEL/20140401";
    let xml = |attribute: &str, text: &str| {
        process(&format!(
            r#"<bpmn:startEvent id="S"/>
<bpmn:userTask id="T"><bpmn:potentialOwner><bpmn:resourceAssignmentExpression><bpmn:formalExpression {attribute}>{text}</bpmn:formalExpression></bpmn:resourceAssignmentExpression></bpmn:potentialOwner></bpmn:userTask>
<bpmn:sequenceFlow id="F" sourceRef="S" targetRef="T"/>"#
        ))
    };
    let language = |l: &str| format!(r#"language="{l}""#);
    for (l, text) in [
        ("juel", "${a}"),
        ("JUEL", "a"),
        (FEEL, "=a"),
        ("feel", "user(=a), b"),
    ] {
        assert!(parse(xml(&language(l), text)).is_ok(), "{l} {text}");
    }
    for (l, text) in [("groovy", "a"), ("feel", "a"), ("juel", "=a")] {
        let res = parse(xml(&language(l), text));
        assert!(res.is_err());
        assert_diag(&res, Code::UnsupportedExpressionLanguage, Some("T"));
    }
    let res = parse(xml(r#"Language="juel""#, "a"));
    assert_diag(&res, Code::InvalidAttribute, Some("T"));
}
