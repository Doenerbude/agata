//! The cases: a model, its variables, and what users and workers do. Nothing here
//! knows which engine runs it. All models are written for this comparison.

/// A variable as a client of Camunda 7 would send it.
#[derive(Clone, Copy)]
pub enum In {
    Null,
    Bool(bool),
    Text(&'static str),
    Int(i32),
    Long(i64),
    Double(f64),
    /// A moment in UTC, such as `2026-12-24T10:00:00`.
    Moment(&'static str),
    /// A JSON variable of Camunda 7.
    Json(&'static str),
    /// A list or map of Java, sent as JSON.
    Object(&'static str),
}

pub type Vars = &'static [(&'static str, In)];

pub enum Step {
    /// A user completes the task of this element.
    User(&'static str, Vars),
    /// A worker asks for tasks of these topics and keeps them.
    Fetch(&'static str, &'static [&'static str]),
    /// The same, but it names the variables that it wants.
    FetchOnly(&'static str, &'static str, &'static [&'static str]),
    /// The lock ends after one second.
    FetchShortly(&'static str, &'static str),
    /// Asks until there is a task.
    FetchWhenFree(&'static str, &'static str),
    /// A worker completes the task of this element, with variables and local ones.
    Done(&'static str, &'static str, Vars, Vars),
    /// A worker reports a failure and leaves so many retries.
    Failed(&'static str, &'static str, u32),
    Cancel,
}

pub struct Case {
    pub name: &'static str,
    /// Attributes of the process.
    pub process: &'static str,
    pub nodes: String,
    pub vars: Vars,
    pub steps: Vec<Step>,
}

impl Case {
    pub fn xml(&self) -> String {
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<bpmn:definitions xmlns:bpmn="http://www.omg.org/spec/BPMN/20100524/MODEL" xmlns:camunda="http://camunda.org/schema/1.0/bpmn" targetNamespace="http://example.com/compare">
<bpmn:process id="{}" isExecutable="true" camunda:historyTimeToLive="1" {}>{}</bpmn:process></bpmn:definitions>"#,
            self.name, self.process, self.nodes
        )
    }
}

/// Every case starts with `S`; `flows` are written as `S>A A>E`.
fn model(nodes: &[String], flows: &str) -> String {
    let flows = flows.split_whitespace().map(|flow| {
        let (from, to) = flow.split_once('>').expect("a flow");
        format!(r#"<bpmn:sequenceFlow id="{from}-{to}" sourceRef="{from}" targetRef="{to}"/>"#)
    });
    let start = r#"<bpmn:startEvent id="S"/>"#.to_owned();
    std::iter::once(start)
        .chain(nodes.iter().cloned())
        .chain(flows)
        .collect()
}

/// A sequence flow with a condition.
fn when(flow: &str, condition: &str) -> String {
    let (from, to) = flow.split_once('>').expect("a flow");
    format!(
        r#"<bpmn:sequenceFlow id="{from}-{to}" sourceRef="{from}" targetRef="{to}"><bpmn:conditionExpression><![CDATA[{condition}]]></bpmn:conditionExpression></bpmn:sequenceFlow>"#
    )
}

fn ends(ids: &str) -> String {
    let end = |id| format!(r#"<bpmn:endEvent id="{id}"/>"#);
    ids.split_whitespace().map(end).collect()
}

fn task(id: &str) -> String {
    format!(r#"<bpmn:task id="{id}"/>"#)
}

fn user(id: &str, attributes: &str) -> String {
    format!(r#"<bpmn:userTask id="{id}" {attributes}/>"#)
}

/// An external task whose topic is its ID, with inputs and outputs such as
/// `in a=${b}`.
fn external(id: &str, attributes: &str, mappings: &[&str]) -> String {
    let mappings: String = mappings
        .iter()
        .map(|mapping| {
            let (kind, rest) = mapping.split_once(' ').expect("in or out");
            let (name, value) = rest.split_once('=').expect("a value");
            let tag = if kind == "in" {
                "inputParameter"
            } else {
                "outputParameter"
            };
            format!(r#"<camunda:{tag} name="{name}"><![CDATA[{value}]]></camunda:{tag}>"#)
        })
        .collect();
    let mappings = if mappings.is_empty() {
        String::new()
    } else {
        format!(
            "<bpmn:extensionElements><camunda:inputOutput>{mappings}</camunda:inputOutput></bpmn:extensionElements>"
        )
    };
    format!(
        r#"<bpmn:serviceTask id="{id}" camunda:type="external" camunda:topic="{id}" {attributes}>{mappings}</bpmn:serviceTask>"#
    )
}

fn choice(id: &str, default: Option<&str>) -> String {
    let default = default.map(|flow| format!(r#"default="{}""#, flow.replace('>', "-")));
    format!(
        r#"<bpmn:exclusiveGateway id="{id}" {}/>"#,
        default.unwrap_or_default()
    )
}

fn parallel(id: &str) -> String {
    format!(r#"<bpmn:parallelGateway id="{id}"/>"#)
}

fn case(name: &'static str, nodes: String, vars: Vars, steps: Vec<Step>) -> Case {
    Case {
        name,
        process: "",
        nodes,
        vars,
        steps,
    }
}

/// A condition decides between `Yes` and `No`.
fn condition(name: &'static str, condition: &str, vars: Vars) -> Case {
    let nodes = [
        choice("G", Some("G>No")),
        when("G>Yes", condition),
        ends("Yes No"),
    ];
    case(name, model(&nodes, "S>G G>No"), vars, vec![])
}

/// The amounts decide between `Large`, `Medium` and no flow.
fn amount(name: &'static str, default: Option<&str>, vars: Vars) -> Case {
    let nodes = [
        choice("G", default),
        when("G>Large", "${amount > 1000}"),
        when("G>Medium", "${amount > 100}"),
        ends("Large Medium Small"),
    ];
    let small = if default.is_some() {
        "S>G G>Small"
    } else {
        "S>G"
    };
    case(name, model(&nodes, small), vars, vec![])
}

/// One external task `X` between start and end.
fn one_external(
    name: &'static str,
    attributes: &str,
    mappings: &[&str],
    vars: Vars,
    steps: Vec<Step>,
) -> Case {
    let nodes = [external("X", attributes, mappings), ends("E")];
    case(name, model(&nodes, "S>X X>E"), vars, steps)
}

/// One user task `U` between start and end.
fn one_user(name: &'static str, attributes: &str, vars: Vars, steps: Vec<Step>) -> Case {
    let nodes = [user("U", attributes), ends("E")];
    case(name, model(&nodes, "S>U U>E"), vars, steps)
}

pub fn all() -> Vec<Case> {
    let mut cases = flows();
    cases.extend(conditions());
    cases.extend(user_tasks());
    cases.extend(external_tasks());
    cases.extend(variables());
    cases
}

fn flows() -> Vec<Case> {
    let fork = |last: &[String], flows| {
        let mut nodes = vec![parallel("Fork"), parallel("Join"), ends("E")];
        nodes.extend_from_slice(last);
        model(&nodes, flows)
    };
    let both = "S>Fork Fork>A Fork>B A>Join B>Join Join>E";
    let users = [user("A", ""), user("B", "")];
    let terminate = r#"<bpmn:endEvent id="T"><bpmn:terminateEventDefinition/></bpmn:endEvent>"#;
    vec![
        case(
            "linear",
            model(&[task("A"), task("B"), ends("E")], "S>A A>B B>E"),
            &[],
            vec![],
        ),
        amount(
            "exclusive-first",
            Some("G>Small"),
            &[("amount", In::Int(5000))],
        ),
        amount(
            "exclusive-second",
            Some("G>Small"),
            &[("amount", In::Int(500))],
        ),
        amount(
            "exclusive-default",
            Some("G>Small"),
            &[("amount", In::Int(5))],
        ),
        amount("exclusive-no-match", None, &[("amount", In::Int(5))]),
        case(
            "task-no-match",
            model(&[task("A"), when("A>B", "${n > 1}"), ends("B")], "S>A"),
            &[("n", In::Int(0))],
            vec![],
        ),
        case(
            // `B` still waits when the instance ends.
            "terminate-outputs",
            model(
                &[
                    parallel("Fork"),
                    user("A", ""),
                    external("B", "", &["out late=${kept}"]),
                    terminate.into(),
                    ends("E"),
                ],
                "S>Fork Fork>A Fork>B A>T B>E",
            ),
            &[("kept", In::Text("yes"))],
            vec![Step::User("A", &[])],
        ),
        case(
            "cancel-outputs",
            model(
                &[external("B", "", &["out late=${kept}"]), ends("E")],
                "S>B B>E",
            ),
            &[("kept", In::Text("yes"))],
            vec![Step::Cancel],
        ),
        case(
            "exclusive-only-flow-has-condition",
            model(
                &[choice("G", None), when("G>E", "${true}"), ends("E")],
                "S>G",
            ),
            &[],
            vec![],
        ),
        case(
            "conditions-after-task",
            model(
                &[
                    task("A"),
                    when("A>B", "${n > 1}"),
                    when("A>C", "${n > 2}"),
                    when("A>D", "${n > 3}"),
                    ends("B C D"),
                ],
                "S>A",
            ),
            &[("n", In::Int(3))],
            vec![],
        ),
        case("parallel", fork(&[task("A"), task("B")], both), &[], vec![]),
        case(
            "parallel-waiting",
            fork(&users, both),
            &[],
            vec![
                Step::User("B", &[("b", In::Int(2))]),
                Step::User("A", &[("a", In::Int(1))]),
            ],
        ),
        case(
            "parallel-one-missing",
            fork(&users, both),
            &[],
            vec![Step::User("A", &[])],
        ),
        case(
            // `Merge` sends two tokens over one flow, while `C` still waits.
            "parallel-same-flow-twice",
            fork(
                &[task("A"), task("B"), user("C", ""), choice("Merge", None)],
                "S>Fork Fork>A Fork>B Fork>C A>Merge B>Merge Merge>Join C>Join Join>E",
            ),
            &[],
            vec![],
        ),
        case(
            "parallel-after-exclusive",
            model(
                &[
                    choice("G", Some("G>B")),
                    when("G>A", "${n > 1}"),
                    task("A"),
                    task("B"),
                    parallel("Join"),
                    ends("E"),
                ],
                "S>G G>B A>Join B>Join Join>E",
            ),
            &[("n", In::Int(3))],
            vec![],
        ),
        case(
            "terminate",
            model(
                &[
                    parallel("Fork"),
                    user("A", ""),
                    user("B", ""),
                    ends("E"),
                    terminate.into(),
                ],
                "S>Fork Fork>A Fork>B A>T B>E",
            ),
            &[("kept", In::Text("yes"))],
            vec![Step::User("A", &[("last", In::Bool(true))])],
        ),
        case(
            "cancel",
            fork(
                &[user("A", ""), external("B", "", &["in local=${kept}"])],
                both,
            ),
            &[("kept", In::Text("yes"))],
            vec![Step::Cancel],
        ),
    ]
}

fn conditions() -> Vec<Case> {
    const NULL: Vars = &[("a", In::Null)];
    vec![
        condition(
            "juel-compare",
            "${a >= 5 && a <= 5.0 && a != 6}",
            &[("a", In::Int(5))],
        ),
        condition(
            "juel-words",
            "${a gt 1 and not (a eq 7) or false}",
            &[("a", In::Int(5))],
        ),
        condition(
            "juel-text",
            "${a == 'x' && a < 'y'}",
            &[("a", In::Text("x"))],
        ),
        condition("juel-null-equal", "${a == null}", NULL),
        condition("juel-null-greater", "${a > 5}", NULL),
        condition("juel-null-not", "${!(a > 5)}", NULL),
        condition(
            "juel-null-or",
            "${a || b}",
            &[("a", In::Null), ("b", In::Bool(true))],
        ),
        condition("juel-null-sum", "${a + 1 == 1}", NULL),
        condition("juel-empty-null", "${empty a}", NULL),
        condition("juel-empty-text", "${empty a}", &[("a", In::Text(""))]),
        condition("juel-empty-list", "${empty a}", &[("a", In::Object("[]"))]),
        condition("juel-empty-filled", "${empty a}", &[("a", In::Text("x"))]),
        condition(
            "juel-or-skips-unknown",
            "${a || missing}",
            &[("a", In::Bool(true))],
        ),
        condition(
            "juel-choice",
            "${a ? false : true}",
            &[("a", In::Bool(false))],
        ),
        condition(
            "juel-map",
            "${a.b.c == 3}",
            &[("a", In::Object(r#"{"b":{"c":3}}"#))],
        ),
        condition(
            "juel-map-missing-key",
            "${a.x == null}",
            &[("a", In::Object(r#"{"b":1}"#))],
        ),
        condition(
            "juel-list",
            "${a[1] == 'y'}",
            &[("a", In::Object(r#"["x","y"]"#))],
        ),
        condition(
            "juel-dates",
            "${a < b}",
            &[
                ("a", In::Moment("2026-12-24T10:00:00")),
                ("b", In::Moment("2026-12-24T10:00:01")),
            ],
        ),
        condition(
            "juel-long",
            "${a > 9007199254740992}",
            &[("a", In::Long(9_007_199_254_740_993))],
        ),
        condition("condition-unknown-variable", "${missing == 1}", &[]),
        condition("condition-null", "${a}", NULL),
        condition("condition-text", "${a}", &[("a", In::Text("true"))]),
        condition("juel-text-as-number", "${a > 1}", &[("a", In::Text("5"))]),
        condition(
            "juel-text-as-boolean",
            "${a == true}",
            &[("a", In::Text("true"))],
        ),
        condition("juel-divide-by-zero", "${a / 0 > 1}", &[("a", In::Int(5))]),
        condition("juel-decimals", "${0.1 + 0.2 == 0.3}", &[]),
        condition(
            "juel-decimal-limit",
            "${a * 1.1 > 110}",
            &[("a", In::Int(100))],
        ),
        condition(
            "juel-method",
            "${a.startsWith('x')}",
            &[("a", In::Text("xy"))],
        ),
    ]
}

fn user_tasks() -> Vec<Case> {
    const FIELDS: &str = r#"name="Approve" camunda:assignee="${who}" camunda:candidateUsers="ann, ${other}" camunda:candidateGroups="${groups}" camunda:priority="${p}" camunda:dueDate="${due}" camunda:followUpDate="2026-12-20T08:00:00""#;
    const OPTIONAL: &str = r#"camunda:assignee="${who}" camunda:priority="${who}" camunda:dueDate="${who}" camunda:formKey="${who}""#;
    vec![
        one_user(
            "user-fields",
            FIELDS,
            &[
                ("who", In::Text("bob")),
                ("other", In::Text("cid")),
                ("groups", In::Text("sales, staff")),
                ("p", In::Int(70)),
                ("due", In::Moment("2026-12-24T10:00:00")),
            ],
            vec![Step::User(
                "U",
                &[("who", In::Text("eve")), ("ok", In::Bool(true))],
            )],
        ),
        one_user("user-fields-plain", "", &[], vec![]),
        one_user("user-fields-null", OPTIONAL, &[("who", In::Null)], vec![]),
        one_user(
            "user-assignee-unknown",
            r#"camunda:assignee="${missing}""#,
            &[],
            vec![],
        ),
        one_user(
            "user-assignee-blank",
            r#"camunda:assignee="${who}""#,
            &[("who", In::Text(""))],
            vec![],
        ),
        one_user(
            "user-assignee-missing-key",
            r#"camunda:assignee="${a.who}""#,
            &[("a", In::Object(r#"{"b":1}"#))],
            vec![],
        ),
        one_user(
            "user-assignee-missing-position",
            r#"camunda:assignee="${a[0]}""#,
            &[("a", In::Object("[]"))],
            vec![],
        ),
        one_user(
            "user-candidates-null",
            r#"camunda:candidateUsers="${who}""#,
            &[("who", In::Null)],
            vec![],
        ),
        one_user("user-due-invalid", r#"camunda:dueDate="soon""#, &[], vec![]),
        one_user(
            "user-name",
            r#"name="Approve ${a}""#,
            &[("a", In::Int(7))],
            vec![],
        ),
        case(
            "user-result-decides",
            model(
                &[
                    user("U", ""),
                    choice("G", Some("G>No")),
                    when("G>Yes", "${approved}"),
                    ends("Yes No"),
                ],
                "S>U U>G G>No",
            ),
            &[("approved", In::Bool(false))],
            vec![Step::User("U", &[("approved", In::Bool(true))])],
        ),
        case(
            // Nothing changes if the process cannot go on.
            "user-result-refused",
            model(
                &[
                    user("U", ""),
                    choice("G", None),
                    when("G>Yes", "${approved}"),
                    when("G>Never", "${false}"),
                    ends("Yes Never"),
                ],
                "S>U U>G",
            ),
            &[],
            vec![
                Step::User("U", &[("approved", In::Bool(false))]),
                Step::User("U", &[("approved", In::Bool(true))]),
            ],
        ),
    ]
}

fn external_tasks() -> Vec<Case> {
    const MAPPINGS: &[&str] = &[
        "in total=${price * 2}",
        "in fixed=text",
        "out result=${answer}",
        "out seen=${note}",
    ];
    const NOTHING: Vars = &[];
    const PRICE: Vars = &[("price", In::Int(21))];
    let take = |worker| Step::Fetch(worker, &["X"]);
    let done = |worker| Step::Done(worker, "X", NOTHING, NOTHING);
    let two = |a: &str, b: &str| {
        let nodes = [
            parallel("Fork"),
            external("A", a, &[]),
            external("B", b, &[]),
            ends("E F"),
        ];
        model(&nodes, "S>Fork Fork>A Fork>B A>E B>F")
    };
    let fetch_two = || vec![Step::Fetch("w1", &["A", "B"])];
    vec![
        one_external(
            "external-mappings",
            "",
            MAPPINGS,
            PRICE,
            vec![
                take("w1"),
                Step::Done(
                    "w1",
                    "X",
                    &[("answer", In::Int(42))],
                    &[("note", In::Text("n"))],
                ),
            ],
        ),
        one_external(
            // The input `a` hides the variable of the process from the result.
            "external-result-hits-input",
            "",
            &["in a=${a + 1}", "out b=${a}"],
            &[("a", In::Int(1))],
            vec![
                take("w1"),
                Step::Done("w1", "X", &[("a", In::Int(9))], NOTHING),
            ],
        ),
        case(
            "external-condition-sees-local",
            model(
                &[
                    external("X", "", &["out a=changed"]),
                    when("X>Old", "${a == 'old' && note == 'n'}"),
                    when("X>New", "${a == 'changed'}"),
                    ends("Old New"),
                ],
                "S>X",
            ),
            &[("a", In::Text("old"))],
            vec![
                take("w1"),
                Step::Done("w1", "X", NOTHING, &[("note", In::Text("n"))]),
            ],
        ),
        one_external(
            "external-only-some-variables",
            "",
            &["in own=1"],
            &[("a", In::Int(1)), ("b", In::Int(2))],
            vec![Step::FetchOnly("w1", "X", &["a", "own", "missing"])],
        ),
        case(
            "external-priority",
            two(
                r#"camunda:taskPriority="5""#,
                r#"camunda:taskPriority="${p}""#,
            ),
            &[("p", In::Int(50))],
            fetch_two(),
        ),
        Case {
            process: r#"camunda:taskPriority="30""#,
            ..case(
                "external-priority-of-process",
                two(r#"camunda:taskPriority="5""#, ""),
                &[],
                fetch_two(),
            )
        },
        one_external(
            "external-priority-null",
            r#"camunda:taskPriority="${p}""#,
            &[],
            &[("p", In::Null)],
            vec![take("w1")],
        ),
        Case {
            process: r#"camunda:taskPriority="${p}""#,
            ..one_external(
                "external-priority-of-process-null",
                "",
                &[],
                &[("p", In::Null)],
                vec![take("w1")],
            )
        },
        case(
            "external-topic-null",
            model(
                &[
                    r#"<bpmn:serviceTask id="X" camunda:type="external" camunda:topic="${t}"/>"#
                        .to_owned(),
                    ends("E"),
                ],
                "S>X X>E",
            ),
            &[("t", In::Null)],
            vec![],
        ),
        one_external(
            "external-failure",
            "",
            &[],
            NOTHING,
            vec![
                take("w1"),
                Step::Failed("w1", "X", 2),
                take("w2"),
                Step::Failed("w2", "X", 0),
                take("w3"),
                Step::Failed("w2", "X", 1),
                take("w3"),
                done("w3"),
            ],
        ),
        one_external(
            "external-lock-taken-over",
            "",
            &[],
            NOTHING,
            vec![
                Step::FetchShortly("w1", "X"),
                Step::FetchWhenFree("w2", "X"),
                done("w1"),
                Step::Failed("w1", "X", 1),
                done("w2"),
            ],
        ),
        one_external(
            "external-wrong-worker",
            "",
            &[],
            NOTHING,
            vec![take("w1"), take("w2"), done("w2"), done("w1"), done("w1")],
        ),
        case(
            "external-result-refused",
            model(
                &[external("X", "", &[]), when("X>E", "${ok}"), ends("E")],
                "S>X",
            ),
            NOTHING,
            vec![
                take("w1"),
                Step::Done("w1", "X", &[("ok", In::Text("no"))], NOTHING),
                Step::Done("w1", "X", &[("ok", In::Bool(true))], NOTHING),
            ],
        ),
        one_external(
            "external-input-unknown",
            "",
            &["in a=${missing}"],
            NOTHING,
            vec![take("w1")],
        ),
    ]
}

fn variables() -> Vec<Case> {
    const TYPES: Vars = &[
        ("nothing", In::Null),
        ("yes", In::Bool(true)),
        ("text", In::Text("Grüße \"q\" \\ \n €")),
        ("blank", In::Text("")),
        ("digits", In::Text("007")),
        ("int", In::Int(-5)),
        ("long", In::Long(9_007_199_254_740_993)),
        ("largest", In::Long(i64::MAX)),
        ("double", In::Double(2.5)),
        ("whole", In::Double(5.0)),
        ("tiny", In::Double(1.5e-9)),
        ("huge", In::Double(1e20)),
        ("moment", In::Moment("2026-12-24T10:00:00")),
    ];
    const NESTED: Vars = &[
        ("json", In::Json(r#"{"z":1,"a":[true,null,"x",2.5]}"#)),
        ("list", In::Object(r#"["b","a",3]"#)),
        ("map", In::Object(r#"{"k":{"n":[1,2]}}"#)),
        ("empty", In::Object("[]")),
    ];
    let values = |name, mappings: &'static [&'static str], vars| {
        one_external(
            name,
            "",
            mappings,
            vars,
            vec![Step::Fetch("w1", &["X"]), Step::Done("w1", "X", &[], &[])],
        )
    };
    vec![
        values("variables-types", &[], TYPES),
        values("variables-nested", &[], NESTED),
        values(
            "variables-arithmetic",
            &[
                "out sum=${a + 1}",
                "out part=${a / 2}",
                "out less=${-a}",
                "out exact=${b + 1}",
            ],
            &[("a", In::Int(5)), ("b", In::Long(9_007_199_254_740_993))],
        ),
        values(
            "variables-in-text",
            &[
                "out order=Order ${a}",
                "out none=[${b}]",
                "out both=${a}-${c}",
            ],
            &[("a", In::Int(5)), ("b", In::Null), ("c", In::Text("x"))],
        ),
        values(
            "variables-double-in-text",
            &["out order=Order ${a}"],
            &[("a", In::Double(5.0))],
        ),
        values(
            "variables-overwritten",
            &["out a=text", "out b=${null}"],
            &[("a", In::Int(5)), ("b", In::Int(6))],
        ),
    ]
}
