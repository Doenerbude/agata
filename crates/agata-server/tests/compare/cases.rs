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
    /// The text of the time in two seconds. It differs, so nobody compares it.
    Soon,
    /// A JSON variable of Camunda 7.
    Json(&'static str),
    /// A list or map of Java, sent as JSON.
    Object(&'static str),
}

pub type Vars = &'static [(&'static str, In)];

/// The variable of the cases with a broken name.
const A: Vars = &[("a", In::Int(7))];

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
    /// The failed job of this element gets as many attempts as it has left, and is due
    /// now. So it fails once more.
    Again(&'static str),
    /// Somebody sends a message to the instance.
    Message(Sent),
    Cancel,
    /// The same, but the output parameters of the tasks that wait do not count.
    CancelWithoutOutputs,
}

/// A message. The instance is always named, because those of other cases wait, too.
#[derive(Clone, Copy)]
pub struct Sent {
    pub name: &'static str,
    /// What the instance and what the element must have.
    pub find: Vars,
    pub find_local: Vars,
    pub vars: Vars,
    pub local: Vars,
}

const PAID: Sent = Sent {
    name: "paid",
    find: &[],
    find_local: &[],
    vars: &[],
    local: &[],
};

pub struct Case {
    pub name: &'static str,
    /// Attributes of the process.
    pub process: &'static str,
    /// Elements next to the process, such as errors.
    pub root: &'static str,
    pub nodes: String,
    pub vars: Vars,
    pub steps: Vec<Step>,
    /// A timer starts the process, and nobody else does.
    pub by_timer: Option<Next>,
}

/// How to compare when a timer starts its process next.
#[derive(Clone, Copy)]
pub enum Next {
    /// It is the same moment, whenever the case runs.
    Moment,
    /// It counts from the deployment.
    Hours,
}

impl Case {
    pub fn xml(&self) -> String {
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<bpmn:definitions xmlns:bpmn="http://www.omg.org/spec/BPMN/20100524/MODEL" xmlns:camunda="http://camunda.org/schema/1.0/bpmn" xmlns:fox="http://www.camunda.com/fox" targetNamespace="http://example.com/compare">
<bpmn:process id="{}" isExecutable="true" camunda:historyTimeToLive="1" {}>{}</bpmn:process>{}</bpmn:definitions>"#,
            self.name, self.process, self.nodes, self.root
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

/// Inputs and outputs such as `in a=${b}`.
fn mappings(mappings: &[&str]) -> String {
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
    if mappings.is_empty() {
        String::new()
    } else {
        extension(&format!(
            "<camunda:inputOutput>{mappings}</camunda:inputOutput>"
        ))
    }
}

fn extension(content: &str) -> String {
    format!("<bpmn:extensionElements>{content}</bpmn:extensionElements>")
}

/// A user task with content, such as extensions.
fn user_with(id: &str, attributes: &str, content: &str) -> String {
    format!(r#"<bpmn:userTask id="{id}" {attributes}>{content}</bpmn:userTask>"#)
}

/// An external task whose topic is its ID.
fn external(id: &str, attributes: &str, inputs_and_outputs: &[&str]) -> String {
    external_with(id, attributes, &mappings(inputs_and_outputs))
}

fn external_with(id: &str, attributes: &str, content: &str) -> String {
    format!(
        r#"<bpmn:serviceTask id="{id}" camunda:type="external" camunda:topic="{id}" {attributes}>{content}</bpmn:serviceTask>"#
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
        root: "",
        nodes,
        vars,
        steps,
        by_timer: None,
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

/// One node between start and end.
fn one_node(name: &'static str, id: &str, node: String, vars: Vars, steps: Vec<Step>) -> Case {
    let flows = format!("S>{id} {id}>E");
    case(name, model(&[node, ends("E")], &flows), vars, steps)
}

/// One user task `U` between start and end.
fn one_user(name: &'static str, attributes: &str, vars: Vars, steps: Vec<Step>) -> Case {
    let nodes = [user("U", attributes), ends("E")];
    case(name, model(&nodes, "S>U U>E"), vars, steps)
}

pub fn all() -> Vec<Case> {
    let mut cases = flows();
    cases.extend(conditions());
    cases.extend(calculations());
    cases.extend(user_tasks());
    cases.extend(task_fields());
    cases.extend(external_tasks());
    cases.extend(variables());
    cases.extend(java());
    cases.extend(async_boundaries());
    cases.extend(failing_boundaries());
    cases.extend(failing_jobs());
    cases.extend(timers());
    cases.extend(start_timers());
    cases.extend(boundary_timers());
    cases.extend(messages());
    cases.extend(receivers());
    cases
}

/// Receiving messages (`DefaultCorrelationHandler`, `BpmnParse.parseReceiveTask`,
/// `EventHandlerImpl`). The boundary event `B` leads to the user task `L`.
fn receivers() -> Vec<Case> {
    const BESIDE: &str = r#"cancelActivity="false""#;
    const A7: Vars = &[("a", In::Int(7))];
    const A9: Vars = &[("a", In::Int(9))];
    const X1: Vars = &[("x", In::Int(1))];
    const XT: Vars = &[("x", In::Text("one"))];
    const JSON: Vars = &[("a", In::Json(r#"{"k":1}"#))];
    const NULL: Vars = &[("a", In::Null)];
    let root = |name: &str| format!(r#"<bpmn:message id="M" name="{name}"/>"#);
    let receive = |id: &str, attributes: &str, content: &str| {
        format!(
            r#"<bpmn:receiveTask id="{id}" messageRef="M" {attributes}>{content}</bpmn:receiveTask>"#
        )
    };
    let catch = |attributes: &str, content: &str| {
        format!(
            r#"<bpmn:intermediateCatchEvent id="R" {attributes}>{content}<bpmn:messageEventDefinition messageRef="M"/></bpmn:intermediateCatchEvent>"#
        )
    };
    let boundary = |attributes: &str, content: &str| {
        format!(
            r#"<bpmn:boundaryEvent id="B" attachedToRef="U" {attributes}>{content}<bpmn:messageEventDefinition messageRef="M"/></bpmn:boundaryEvent>"#
        )
    };
    let named = |name, message: &str, node: String, vars, steps| Case {
        // The cases live as long as the program.
        root: String::leak(root(message)),
        ..case(name, model(&[node, ends("E")], "S>R R>E"), vars, steps)
    };
    let one = |name, node: String, steps| named(name, "paid", node, A7, steps);
    let at_user = |name, task: String, event: String, steps| Case {
        root: String::leak(root("paid")),
        ..case(
            name,
            model(
                &[task, event, user("L", ""), ends("E F")],
                "S>U U>E B>L L>F",
            ),
            A7,
            steps,
        )
    };
    let plain = || receive("R", "", "");
    let send = |sent: Sent| Step::Message(sent);
    let find = |find: Vars| Step::Message(Sent { find, ..PAID });
    let find_local = |find_local: Vars| Step::Message(Sent { find_local, ..PAID });
    let late = || Step::User("L", &[]);
    let with_input = || user_with("U", "", &mappings(&["in x=one"]));
    let timer = event("B", "R", "", "timeDuration", "PT1S");
    let two = [
        receive("R", "", ""),
        receive("Q", "", ""),
        parallel("G"),
        ends("E F"),
    ];
    let other = Sent {
        name: "other",
        ..PAID
    };
    vec![
        one(
            "receive-task",
            plain(),
            vec![send(other), send(Sent { vars: A9, ..PAID })],
        ),
        one(
            "receive-catch",
            catch("", ""),
            vec![send(Sent { vars: X1, ..PAID }), send(PAID)],
        ),
        one("receive-canceled", plain(), vec![Step::Cancel, send(PAID)]),
        one("receive-find", plain(), vec![find(A9), find(A7)]),
        one(
            "receive-find-missing",
            plain(),
            vec![find(X1), find(&[("x", In::Null)])],
        ),
        one(
            "receive-find-text",
            plain(),
            vec![find(&[("a", In::Text("7"))])],
        ),
        one(
            "receive-find-double",
            plain(),
            vec![find(&[("a", In::Double(7.0))])],
        ),
        one(
            "receive-find-long",
            plain(),
            vec![find(&[("a", In::Long(7))])],
        ),
        named("receive-find-null", "paid", plain(), NULL, vec![find(NULL)]),
        named("receive-find-json", "paid", plain(), JSON, vec![find(JSON)]),
        one("receive-find-local-global", plain(), vec![find_local(A7)]),
        one(
            "receive-local",
            catch("", &mappings(&["out y=${x}"])),
            vec![send(Sent { local: X1, ..PAID })],
        ),
        one(
            "receive-local-task",
            receive("R", "", &mappings(&["in x=5", "out y=${x}"])),
            vec![send(Sent { local: X1, ..PAID })],
        ),
        one(
            "receive-same-input",
            receive("R", "", &mappings(&["in a=5", "out y=${a}"])),
            vec![send(Sent { vars: A9, ..PAID })],
        ),
        one(
            "receive-async-after",
            catch(r#"camunda:asyncAfter="true""#, ""),
            vec![send(PAID)],
        ),
        Case {
            root: String::leak(root("paid")),
            ..case(
                "receive-timer",
                model(
                    &[plain(), timer, user("L", ""), ends("E F")],
                    "S>R R>E B>L L>F",
                ),
                &[],
                vec![send(PAID), late()],
            )
        },
        Case {
            root: String::leak(root("paid")),
            ..case(
                "receive-several",
                model(&two, "S>G G>R G>Q R>E Q>F"),
                &[],
                vec![send(PAID)],
            )
        },
        named(
            "receive-name",
            "paid-${a}",
            plain(),
            A7,
            vec![
                send(PAID),
                send(Sent {
                    name: "paid-7",
                    ..PAID
                }),
            ],
        ),
        named("receive-name-null", "${a}", plain(), NULL, vec![]),
        named("receive-name-number", "${a}", plain(), A7, vec![]),
        named(
            "receive-name-blank",
            "${a}",
            plain(),
            &[("a", In::Text(" "))],
            vec![],
        ),
        one(
            "receive-task-no-message",
            r#"<bpmn:receiveTask id="R"/>"#.into(),
            vec![send(PAID)],
        ),
        at_user(
            "receive-boundary",
            user("U", ""),
            boundary("", ""),
            vec![send(PAID), late()],
        ),
        at_user(
            "receive-boundary-in-time",
            user("U", ""),
            boundary("", ""),
            vec![Step::User("U", &[]), send(PAID)],
        ),
        at_user(
            "receive-boundary-beside",
            user("U", ""),
            boundary(BESIDE, ""),
            vec![send(PAID), send(PAID), late(), late(), Step::User("U", &[])],
        ),
        at_user(
            "receive-boundary-find-input",
            with_input(),
            boundary("", ""),
            vec![find(XT)],
        ),
        at_user(
            "receive-boundary-find-local",
            with_input(),
            boundary("", ""),
            vec![find_local(XT), late()],
        ),
        at_user(
            "receive-boundary-same-input",
            user_with("U", "", &mappings(&["in a=5"])),
            boundary("", ""),
            vec![send(Sent { vars: A9, ..PAID }), late()],
        ),
        at_user(
            "receive-boundary-beside-local",
            user_with("U", "", &mappings(&["out y=${x}"])),
            boundary(BESIDE, &mappings(&["out z=${x}"])),
            vec![
                send(Sent { local: X1, ..PAID }),
                late(),
                Step::User("U", &[]),
            ],
        ),
        Case {
            root: String::leak(root("paid")),
            ..case(
                "receive-boundary-local",
                model(
                    &[
                        user("U", ""),
                        boundary("", ""),
                        when("B>L", "${x == 1}"),
                        user("L", ""),
                        ends("E F"),
                    ],
                    "S>U U>E L>F",
                ),
                &[],
                vec![send(Sent { local: X1, ..PAID })],
            )
        },
        at_user(
            "receive-boundary-two",
            user("U", ""),
            boundary("", "") + &boundary(BESIDE, "").replace(r#"id="B""#, r#"id="C""#),
            vec![],
        ),
    ]
}

/// Sending messages: with an implementation, a worker does it (`parseSendTask`,
/// `parseIntermediateThrowEvent`, `parseEndEvents`).
fn messages() -> Vec<Case> {
    const NOTHING: Vars = &[];
    const WORKER: &str = r#"camunda:type="external" camunda:topic="X""#;
    let send = |attributes: &str, content: &str| {
        format!(r#"<bpmn:sendTask id="X" {attributes}>{content}</bpmn:sendTask>"#)
    };
    let event = |tag: &str, on_event: &str, on_definition: &str, content: &str| {
        format!(
            r#"<bpmn:{tag} id="X" {on_event}>{content}<bpmn:messageEventDefinition {on_definition}/></bpmn:{tag}>"#
        )
    };
    let throw = |on_definition: &str, content: &str| {
        event("intermediateThrowEvent", "", on_definition, content)
    };
    let end = |on_definition: &str| event("endEvent", "", on_definition, "");
    let work = |variables: Vars| {
        vec![
            Step::Fetch("w", &["X"]),
            Step::Done("w", "X", variables, NOTHING),
        ]
    };
    let between = |name, node: String, steps| {
        let nodes = [node, ends("E")];
        case(name, model(&nodes, "S>X X>E"), &[("a", In::Int(7))], steps)
    };
    let last =
        |name, node: String, steps| case(name, model(&[node], "S>X"), &[("a", In::Int(7))], steps);
    let mapped = mappings(&["in b=${a}", "out c=${b}"]);
    let mapped_end = |mapping: &[&str]| event("endEvent", "", WORKER, &mappings(mapping));
    const EXPRESSION: &str = r#"camunda:expression="${1 + 1}""#;
    const ASYNC: &str = r#"camunda:asyncBefore="true" camunda:asyncAfter="true""#;
    let signal = throw(WORKER, "").replace(
        "</bpmn:intermediateThrowEvent>",
        r#"<bpmn:signalEventDefinition signalRef="Signal"/></bpmn:intermediateThrowEvent>"#,
    );
    let deadline = self::event("B", "X", "", "timeDuration", "PT1S");
    vec![
        between("send-task", send(WORKER, ""), work(&[("d", In::Int(1))])),
        between("send-task-mapped", send(WORKER, &mapped), work(NOTHING)),
        between("send-task-none", send("", ""), vec![]),
        between("send-task-expression", send(EXPRESSION, ""), vec![]),
        case(
            "send-task-timer",
            model(
                &[send(WORKER, ""), deadline, user("L", ""), ends("E F")],
                "S>X X>E B>L L>F",
            ),
            NOTHING,
            vec![Step::User("L", NOTHING)],
        ),
        between(
            "message-throw",
            throw(WORKER, ""),
            work(&[("d", In::Int(1))]),
        ),
        between(
            "message-throw-mapped",
            throw(WORKER, &mapped),
            work(NOTHING),
        ),
        between("message-throw-none", throw("", ""), vec![]),
        between("message-throw-expression", throw(EXPRESSION, ""), vec![]),
        Case {
            root: r#"<bpmn:signal id="Signal" name="signal"/>"#,
            ..between("message-throw-signal", signal, vec![])
        },
        between(
            "message-throw-unknown-message",
            throw(r#"messageRef="Unknown""#, ""),
            vec![],
        ),
        between(
            "message-throw-no-topic",
            throw(r#"camunda:type="external""#, ""),
            vec![],
        ),
        between(
            "message-throw-empty-class",
            throw(r#"camunda:class="""#, ""),
            vec![],
        ),
        last("message-end", end(WORKER), work(&[("d", In::Int(1))])),
        last("message-end-cancel", end(WORKER), vec![Step::Cancel]),
        last("message-end-none", end(""), vec![]),
        last("message-end-expression", end(EXPRESSION), vec![]),
        last(
            "message-end-mapped",
            mapped_end(&["in b=${a}"]),
            work(NOTHING),
        ),
        last("message-end-outputs", mapped_end(&["out c=${a}"]), vec![]),
        last(
            "message-end-async",
            event("endEvent", ASYNC, WORKER, ""),
            work(NOTHING),
        ),
        last(
            "message-end-failure",
            end(WORKER),
            vec![
                Step::Fetch("w", &["X"]),
                Step::Failed("w", "X", 2),
                Step::Fetch("w", &["X"]),
                Step::Failed("w", "X", 0),
                Step::Fetch("w", &["X"]),
            ],
        ),
        case(
            "message-end-parallel",
            model(
                &[parallel("Fork"), end(WORKER), user("U", ""), ends("E")],
                "S>Fork Fork>X Fork>U U>E",
            ),
            NOTHING,
            vec![
                Step::User("U", NOTHING),
                Step::Fetch("w", &["X"]),
                Step::Done("w", "X", NOTHING, NOTHING),
            ],
        ),
        last(
            "message-end-on-event",
            event("endEvent", WORKER, "", ""),
            vec![],
        ),
    ]
}

/// A process that this timer at its start event `S` starts.
fn start_timer(name: &'static str, next: Next, tag: &str, text: &str) -> Case {
    let start = timer_at_start("S", tag, text);
    let flow = r#"<bpmn:sequenceFlow id="S-E" sourceRef="S" targetRef="E"/>"#;
    Case {
        by_timer: Some(next),
        ..case(name, start + &ends("E") + flow, &[], vec![])
    }
}

fn timer_at_start(id: &str, tag: &str, text: &str) -> String {
    format!(
        r#"<bpmn:startEvent id="{id}"><bpmn:timerEventDefinition><bpmn:{tag}><![CDATA[{text}]]></bpmn:{tag}></bpmn:timerEventDefinition></bpmn:startEvent>"#
    )
}

/// How often a timer starts its process at once, and when it does next (ADR-0077).
fn start_timers() -> Vec<Case> {
    const CYCLE: &str = "timeCycle";
    use Next::{Hours, Moment};
    let mut two = start_timer("start-timer-two", Hours, CYCLE, "R/PT5H");
    two.nodes += &timer_at_start("S2", CYCLE, "R/PT5H");
    two.nodes += r#"<bpmn:sequenceFlow id="S2-E" sourceRef="S2" targetRef="E"/>"#;
    let mut none = start_timer("start-timer-and-none", Hours, CYCLE, "R/PT5H");
    none.nodes +=
        r#"<bpmn:startEvent id="S2"/><bpmn:sequenceFlow id="S2-E" sourceRef="S2" targetRef="E"/>"#;
    vec![
        start_timer(
            "start-timer-date-past",
            Moment,
            "timeDate",
            "2020-01-01T00:00:00Z",
        ),
        start_timer(
            "start-timer-date",
            Moment,
            "timeDate",
            "2099-01-01T00:00:00Z",
        ),
        start_timer("start-timer-duration", Hours, "timeDuration", "PT1S"),
        start_timer("start-timer-cycle", Hours, CYCLE, "R/PT5H"),
        start_timer("start-timer-cycle-counted", Hours, CYCLE, "R3/PT5H"),
        start_timer("start-timer-cycle-once", Hours, CYCLE, "R1/PT1S"),
        start_timer(
            "start-timer-cycle-from",
            Moment,
            CYCLE,
            "R4/2099-01-01T00:00:00Z/PT5M",
        ),
        start_timer(
            "start-timer-cycle-over",
            Moment,
            CYCLE,
            "R3/2020-01-01T00:00:00Z/PT1H",
        ),
        start_timer("start-timer-cron", Moment, CYCLE, "0 30 3 1 6 ?"),
        start_timer("start-timer-cron-weekday", Moment, CYCLE, "0 30 3 ? 6 1#1"),
        start_timer("start-timer-expression", Hours, CYCLE, "${'R/PT5H'}"),
        start_timer("start-timer-wrong", Hours, CYCLE, "every day"),
        start_timer("start-timer-variable", Hours, CYCLE, "${every}"),
        two,
        none,
    ]
}

/// A timer `T` with this text, and then a user task `U`.
fn timer(name: &'static str, tag: &str, text: &str, vars: Vars, steps: Vec<Step>) -> Case {
    let timer = format!(
        r#"<bpmn:intermediateCatchEvent id="T"><bpmn:timerEventDefinition><bpmn:{tag}><![CDATA[{text}]]></bpmn:{tag}></bpmn:timerEventDefinition></bpmn:intermediateCatchEvent>"#
    );
    let nodes = [timer, user("U", ""), ends("E")];
    case(name, model(&nodes, "S>T T>U U>E"), vars, steps)
}

/// What is hours away waits, and what has passed or lasts a second goes on (ADR-0077).
fn timers() -> Vec<Case> {
    const DATE: &str = "timeDate";
    const DURATION: &str = "timeDuration";
    let done = || vec![Step::User("U", &[])];
    vec![
        timer("timer-date-past", DATE, "2020-01-01T00:00:00Z", &[], done()),
        timer(
            "timer-date-text",
            DATE,
            "${at}",
            &[("at", In::Text("2020-01-01T00:00:00Z"))],
            done(),
        ),
        timer(
            "timer-date-variable",
            DATE,
            "${at}",
            &[("at", In::Moment("2020-01-01T00:00:00"))],
            done(),
        ),
        timer("timer-date-duration", DATE, "PT5H", &[], vec![Step::Cancel]),
        timer("timer-duration", DURATION, "PT1S", &[], done()),
        timer("timer-hours", DURATION, "PT5H", &[], vec![Step::Cancel]),
        timer("timer-day", DURATION, "P1D", &[], vec![Step::Cancel]),
        timer(
            "timer-duration-text",
            DURATION,
            "${wait}",
            &[("wait", In::Text("PT5H"))],
            vec![Step::Cancel],
        ),
        timer(
            "timer-duration-around",
            DURATION,
            "P${days}D",
            &[("days", In::Int(3))],
            vec![Step::Cancel],
        ),
        timer("timer-duration-minus", DURATION, "PT-5M", &[], vec![]),
        timer("timer-wrong", DURATION, "tomorrow", &[], vec![]),
        timer(
            "timer-wrong-text",
            DURATION,
            "${wait}",
            &[("wait", In::Text("tomorrow"))],
            vec![],
        ),
        timer(
            "timer-method",
            DATE,
            "${dateTime().plusHours(24).toDate()}",
            &[],
            vec![],
        ),
        timer("timer-null", DATE, "${at}", &[("at", In::Null)], vec![]),
    ]
}

/// A boundary event with a timer at the element `at`.
fn event(id: &str, at: &str, attributes: &str, tag: &str, text: &str) -> String {
    format!(
        r#"<bpmn:boundaryEvent id="{id}" attachedToRef="{at}" {attributes}><bpmn:timerEventDefinition><bpmn:{tag}><![CDATA[{text}]]></bpmn:{tag}></bpmn:timerEventDefinition></bpmn:boundaryEvent>"#
    )
}

/// Timers at a task (ADR-0077, ADR-0079). The task leads to `E`, its events `B` and `C` to
/// the user task `L` and then to `F`. No case waits for a second repetition: which ones are
/// missed depends on when an engine looks. A retry cycle with an hour keeps a job that has
/// failed at rest.
fn boundary_timers() -> Vec<Case> {
    const DURATION: &str = "timeDuration";
    const CYCLE: &str = "timeCycle";
    const BESIDE: &str = r#"cancelActivity="false""#;
    let of = |name, task: String, id: &str, events: &[String], vars, steps| {
        let mut nodes = vec![task, user("L", ""), ends("E F")];
        nodes.extend_from_slice(events);
        let mut flows = format!("S>{id} {id}>E B>L L>F");
        if events.len() > 1 {
            flows += " C>L";
        }
        case(name, model(&nodes, &flows), vars, steps)
    };
    let at_user =
        |name, events: &[String], vars, steps| of(name, user("U", ""), "U", events, vars, steps);
    let b = |attributes: &str, tag: &str, text: &str| event("B", "U", attributes, tag, text);
    let late = || vec![Step::User("L", &[])];
    let both = || vec![Step::User("L", &[]), Step::User("U", &[])];
    let in_time = || vec![Step::User("U", &[])];
    let mapped: &[&str] = &["in a=${b}", "out c=${a}", "out d=done"];
    let hidden = ["in wait=PT5H"];
    let patient = |event: String| {
        let cycle =
            extension("<camunda:failedJobRetryTimeCycle>R2/PT1H</camunda:failedJobRetryTimeCycle>");
        let definition = "<bpmn:timerEventDefinition>";
        event.replace(definition, &format!("{cycle}{definition}"))
    };
    let ends_at = |name, node: String, event: String, flows| {
        case(name, model(&[node, event, ends("E F")], flows), &[], vec![])
    };
    let catch = r#"<bpmn:intermediateCatchEvent id="T"><bpmn:timerEventDefinition><bpmn:timeDuration>PT5H</bpmn:timeDuration></bpmn:timerEventDefinition></bpmn:intermediateCatchEvent>"#;
    vec![
        at_user(
            "boundary-interrupts",
            &[b("", DURATION, "PT1S")],
            &[],
            late(),
        ),
        at_user(
            "boundary-beside",
            &[b(BESIDE, DURATION, "PT1S")],
            &[],
            both(),
        ),
        at_user(
            "boundary-in-time",
            &[b("", DURATION, "PT5H")],
            &[],
            in_time(),
        ),
        at_user(
            "boundary-canceled",
            &[b("", DURATION, "PT5H")],
            &[],
            vec![Step::Cancel],
        ),
        at_user(
            "boundary-date-past",
            &[b("", "timeDate", "2020-01-01T00:00:00Z")],
            &[],
            late(),
        ),
        at_user(
            "boundary-two",
            &[
                b(BESIDE, DURATION, "PT1S"),
                event("C", "U", "", DURATION, "PT5H"),
            ],
            &[],
            both(),
        ),
        at_user(
            "boundary-cycle-endless",
            &[b(BESIDE, CYCLE, "R/PT5H")],
            &[],
            in_time(),
        ),
        at_user(
            "boundary-cycle-interrupts",
            &[b("", CYCLE, "R3/PT1S")],
            &[],
            late(),
        ),
        at_user(
            "boundary-cycle-over",
            &[b(BESIDE, CYCLE, "R3/2020-01-01T00:00:00Z/PT1H")],
            &[],
            vec![Step::Cancel],
        ),
        at_user(
            "boundary-variable",
            &[b("", DURATION, "${wait}")],
            &[("wait", In::Text("PT5H"))],
            in_time(),
        ),
        at_user(
            "boundary-wrong-text",
            &[b("", DURATION, "${wait}")],
            &[("wait", In::Text("soon"))],
            vec![],
        ),
        at_user(
            "boundary-async-before",
            &[b(r#"camunda:asyncBefore="true""#, DURATION, "PT1S")],
            &[],
            late(),
        ),
        at_user(
            "boundary-async-after",
            &[b(r#"camunda:asyncAfter="true""#, DURATION, "PT1S")],
            &[],
            late(),
        ),
        of(
            "boundary-at-async",
            user(
                "U",
                r#"camunda:asyncBefore="true" camunda:asyncAfter="true""#,
            ),
            "U",
            &[b("", DURATION, "PT5H")],
            &[],
            in_time(),
        ),
        of(
            "boundary-external",
            external("X", "", &[]),
            "X",
            &[event("B", "X", "", DURATION, "PT1S")],
            &[],
            late(),
        ),
        of(
            "boundary-outputs",
            external("X", "", mapped),
            "X",
            &[event("B", "X", "", DURATION, "PT1S")],
            &[("b", In::Int(7))],
            late(),
        ),
        of(
            "boundary-input",
            external("X", "", &hidden),
            "X",
            &[event("B", "X", "", DURATION, "${wait}")],
            &[],
            vec![Step::Cancel],
        ),
        of(
            "boundary-at-task",
            task("A"),
            "A",
            &[event("B", "A", "", DURATION, "PT1S")],
            &[],
            vec![],
        ),
        of(
            "boundary-at-task-missing",
            task("A"),
            "A",
            &[event("B", "A", "", DURATION, "${missing}")],
            &[],
            vec![],
        ),
        at_user(
            "boundary-cycle-fires",
            &[b(BESIDE, CYCLE, "R/${start}/PT5H")],
            &[("start", In::Soon)],
            both(),
        ),
        case(
            "boundary-cycle-fails",
            model(
                &[
                    user("U", ""),
                    patient(b(BESIDE, CYCLE, "R/${start}/PT5H")),
                    user("L", r#"camunda:assignee="${missing}""#),
                    ends("E F"),
                ],
                "S>U U>E B>L L>F",
            ),
            &[("start", In::Soon)],
            in_time(),
        ),
        ends_at(
            "boundary-output-fails",
            external("X", "", &["out c=${missing}"]),
            patient(event("B", "X", "", DURATION, "PT1S")),
            "S>X X>E B>F",
        ),
        ends_at(
            "boundary-java",
            r#"<bpmn:serviceTask id="X" camunda:expression="${1 + 1}"/>"#.into(),
            event("B", "X", "", DURATION, "PT1S"),
            "S>X X>E B>F",
        ),
        ends_at(
            "boundary-at-gateway",
            choice("G", None),
            event("B", "G", "", DURATION, "PT5H"),
            "S>G G>E B>F",
        ),
        ends_at(
            "boundary-at-catch-event",
            catch.into(),
            event("B", "T", "", DURATION, "PT5H"),
            "S>T T>E B>F",
        ),
        ends_at(
            "boundary-incoming",
            user("U", ""),
            event("B", "U", "", DURATION, "PT5H"),
            "S>U U>E U>B B>F",
        ),
    ]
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
        one_external(
            "cancel-outputs-skipped",
            "",
            &["out late=${kept}"],
            &[("kept", In::Text("yes"))],
            vec![Step::CancelWithoutOutputs],
        ),
        one_external(
            // The worker would have set `answer`.
            "cancel-outputs-unknown",
            "",
            &["out result=${answer}"],
            &[],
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

/// Conditions with calculations, functions and FEEL.
fn calculations() -> Vec<Case> {
    const HUNDRED: &str = r#"camunda:taskPriority="${amount > limit ? 10 : 1}""#;
    const THREE: &str = r#"camunda:taskPriority="${level == 3 ? 10 : 1}""#;
    const AMOUNT: Vars = &[("amount", In::Int(500))];
    const PARTS: Vars = &[("net", In::Int(60)), ("tax", In::Int(50))];
    const LIST: Vars = &[("list", In::Object(r#"["x","y"]"#)), ("i", In::Int(1))];
    const NO_COUNT: Vars = &[("amount", In::Int(5)), ("count", In::Null)];
    let one = |name, attributes, input: &'static str, vars| {
        let steps = vec![Step::Fetch("w1", &["X"])];
        one_external(name, attributes, &[input], vars, steps)
    };
    vec![
        one("constant-greater", HUNDRED, "in limit=100", AMOUNT),
        one(
            "constant-greater-number",
            HUNDRED,
            "in limit=${100}",
            AMOUNT,
        ),
        one(
            "text-in-calculation",
            "",
            "in total=${price * 2}",
            &[("price", In::Text("21"))],
        ),
        one("constant-equal", THREE, "in level=3", &[]),
        one("constant-equal-number", THREE, "in level=${3}", &[]),
        condition(
            "juel-divide-negative-by-zero",
            "${a / 0 > 1}",
            &[("a", In::Int(-5))],
        ),
        condition(
            "juel-divisor-not-zero",
            "${count != 0 && amount / count > 1}",
            NO_COUNT,
        ),
        condition(
            "juel-divisor-checked-null",
            "${count > 0 && amount / count > 1}",
            NO_COUNT,
        ),
        condition(
            "juel-divisor-checked-zero",
            "${count > 0 && amount / count > 1}",
            &[("amount", In::Int(5)), ("count", In::Int(0))],
        ),
        condition(
            "juel-divisor-checked",
            "${count > 0 && amount / count > 1}",
            &[("amount", In::Int(5)), ("count", In::Int(2))],
        ),
        condition("juel-sum", "${net + tax > 100}", PARTS),
        condition("juel-sum-checked", "${0 + net + tax > 100}", PARTS),
        condition("juel-remainder", "${a % 2 == 1}", &[("a", In::Int(5))]),
        condition("juel-list-variable", "${list[i] == 'y'}", LIST),
        condition(
            "juel-execution",
            "${execution.processBusinessKey == null}",
            &[],
        ),
        condition("juel-now", "${now() != null}", &[]),
        condition("juel-date-time", "${dateTime() != null}", &[]),
        // Camunda 7 has no FEEL in conditions.
        condition("feel-null-greater", "=a > 5", &[("a", In::Null)]),
        condition(
            "feel-null-checked",
            "=a != null and a > 5",
            &[("a", In::Null)],
        ),
        condition(
            "feel-starts-with",
            r#"=starts with(a, "x")"#,
            &[("a", In::Text("xy"))],
        ),
        condition("feel-remainder", "=modulo(a, 2) = 1", &[("a", In::Int(5))]),
        condition("feel-list-variable", "=list[i + 1] = \"y\"", LIST),
        condition(
            "json-method",
            "${order.prop('amount').numberValue() > 100}",
            &[("order", In::Json(r#"{"amount":500}"#))],
        ),
        condition(
            "json-path",
            "${order.amount > 100}",
            &[("order", In::Json(r#"{"amount":500}"#))],
        ),
        condition(
            "object-path",
            "${order.amount > 100}",
            &[("order", In::Object(r#"{"amount":500}"#))],
        ),
    ]
}

/// Texts, blanks and dates in the fields of user tasks.
fn task_fields() -> Vec<Case> {
    const BLANK: Vars = &[("a", In::Text(""))];
    const NO_KEY: Vars = &[("a", In::Object(r#"{"b":1}"#))];
    let one = |name, attributes, vars| one_user(name, attributes, vars, vec![]);
    let with = |name, content: &str| {
        let node = user_with("U", "", content);
        one_node(name, "U", node, &[("a", In::Int(7))], vec![])
    };
    vec![
        one(
            "user-form",
            r#"camunda:formKey="embedded:app:forms/approve.html""#,
            &[],
        ),
        one(
            "user-form-expression",
            r#"camunda:formKey="forms/${a}.html""#,
            &[("a", In::Text("approve"))],
        ),
        one("user-form-blank", r#"camunda:formKey="${a}""#, BLANK),
        one(
            "user-form-missing-key",
            r#"camunda:formKey="${a.x}""#,
            NO_KEY,
        ),
        one("user-priority-blank", r#"camunda:priority="${a}""#, BLANK),
        one(
            "user-priority-missing-key",
            r#"camunda:priority="${a.x}""#,
            NO_KEY,
        ),
        one("user-due-blank", r#"camunda:dueDate="${a}""#, BLANK),
        one(
            "user-due-missing-key",
            r#"camunda:dueDate="${a.x}""#,
            NO_KEY,
        ),
        one(
            "user-follow-up-missing-key",
            r#"camunda:followUpDate="${a.x}""#,
            NO_KEY,
        ),
        one(
            "user-users-blank",
            r#"camunda:candidateUsers="${a}""#,
            BLANK,
        ),
        one(
            "user-groups-blank",
            r#"camunda:candidateGroups="${a}""#,
            BLANK,
        ),
        one("user-groups-empty", r#"camunda:candidateGroups="""#, &[]),
        one(
            "user-assignee-of-task",
            r#"camunda:assignee="${task.taskDefinitionKey}""#,
            &[],
        ),
        one(
            "user-dates-local",
            r#"camunda:dueDate="2026-12-24T10:00:00" camunda:followUpDate="2026-07-01T10:00:00""#,
            &[],
        ),
        one("user-date-only", r#"camunda:dueDate="2026-12-24""#, &[]),
        one(
            "user-date-offset",
            r#"camunda:dueDate="2026-12-24T10:00:00+01:00""#,
            &[],
        ),
        one(
            "user-date-offset-without-colon",
            r#"camunda:dueDate="2026-12-24T10:00:00+0100""#,
            &[],
        ),
        one(
            "user-date-short",
            r#"camunda:dueDate="2026-12-24T10:00" camunda:followUpDate="2026-07-01T10:00+02""#,
            &[],
        ),
        one("user-date-week", r#"camunda:dueDate="2026-W27""#, &[]),
        // The clocks go forward at 02:00.
        one(
            "user-date-skipped",
            r#"camunda:dueDate="2026-03-29T02:30:00""#,
            &[],
        ),
        one("user-date-duration", r#"camunda:dueDate="P3D""#, &[]),
        // Only the days are compared; `typed_targets.rs` tests the time parts.
        one(
            "user-date-duration-parts",
            r#"camunda:dueDate="P1Y2M3W4DT5H6M7.5S" camunda:followUpDate="P1M-3Dt1h""#,
            &[],
        ),
        one("user-date-duration-empty", r#"camunda:dueDate="P""#, &[]),
        one("user-date-duration-no-time", r#"camunda:dueDate="PT""#, &[]),
        one("user-date-duration-sign", r#"camunda:dueDate="-P3D""#, &[]),
        one(
            "user-date-duration-fraction",
            r#"camunda:dueDate="P1.5D""#,
            &[],
        ),
        with(
            "user-documentation",
            "<bpmn:documentation>Check order ${a}</bpmn:documentation>",
        ),
        with(
            "user-documentation-plain",
            "<bpmn:documentation>Check the order</bpmn:documentation>",
        ),
        case(
            // The second round has other inputs than the first.
            "user-rework",
            model(
                &[
                    choice("Again", None),
                    user_with(
                        "U",
                        r#"camunda:assignee="${who}""#,
                        &mappings(&["in who=${reviewer}", "out last=${who}"]),
                    ),
                    choice("G", Some("G>E")),
                    when("G>Again", "${!ok}"),
                    ends("E"),
                ],
                "S>Again Again>U U>G G>E",
            ),
            &[("reviewer", In::Text("ann"))],
            vec![
                Step::User(
                    "U",
                    &[("ok", In::Bool(false)), ("reviewer", In::Text("bob"))],
                ),
                Step::User("U", &[("ok", In::Bool(true))]),
            ],
        ),
    ]
}

/// What needs Java or belongs to it: expressions as work, listeners, form data,
/// and errors that an expression finds.
fn java() -> Vec<Case> {
    vec![
        one_node(
            "java-expression",
            "X",
            r#"<bpmn:serviceTask id="X" camunda:expression="${a + 1}" camunda:resultVariable="b"/>"#
                .to_owned(),
            &[("a", In::Int(1))],
            vec![],
        ),
        one_node(
            "java-listener",
            "A",
            format!(
                r#"<bpmn:task id="A">{}</bpmn:task>"#,
                extension(
                    r#"<camunda:executionListener event="start" expression="${execution.setVariable('seen', true)}"/>"#
                )
            ),
            &[],
            vec![],
        ),
        one_node(
            "java-form-data",
            "U",
            user_with(
                "U",
                "",
                &extension(
                    r#"<camunda:formData><camunda:formField id="ok" label="OK" type="boolean" defaultValue="true"/></camunda:formData>"#,
                ),
            ),
            &[],
            vec![Step::User("U", &[("a", In::Int(1))])],
        ),
        Case {
            root: r#"<bpmn:error id="Rejected" errorCode="rejected"/>"#,
            ..one_node(
                "java-error-definition",
                "X",
                external_with(
                    "X",
                    "",
                    &extension(
                        r#"<camunda:errorEventDefinition id="Found" errorRef="Rejected" expression="${status == 'bad'}"/>"#,
                    ),
                ),
                &[],
                vec![
                    Step::Fetch("w1", &["X"]),
                    Step::Done("w1", "X", &[("status", In::Text("bad"))], &[]),
                ],
            )
        },
    ]
}

fn user_tasks() -> Vec<Case> {
    const FIELDS: &str = r#"name="Approve" camunda:assignee="${who}" camunda:candidateUsers="ann, ${other}" camunda:candidateGroups="${groups}" camunda:priority="${p}" camunda:dueDate="${due}" camunda:followUpDate="2026-12-20T08:00:00Z""#;
    const OPTIONAL: &str = r#"camunda:assignee="${who}" camunda:priority="${who}" camunda:dueDate="${who}" camunda:followUpDate="${who}" camunda:formKey="${who}""#;
    const NO_KEY: Vars = &[("a", In::Object(r#"{"b":1}"#))];
    let assignee = |name, value: &str| {
        let attribute = format!(r#"camunda:assignee="{value}""#);
        one_user(name, &attribute, NO_KEY, vec![])
    };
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
        assignee("user-assignee-missing-index", "${a['who']}"),
        assignee("user-assignee-missing-deep", "${a.x.y}"),
        assignee(
            "user-assignee-missing-checked",
            "${a.who == null ? 'ann' : a.who}",
        ),
        assignee(
            "user-assignee-missing-condition",
            "${a.vip ? 'ann' : 'bob'}",
        ),
        one_user(
            "user-priority-missing-calculation",
            r#"camunda:priority="${a.days + 1}""#,
            NO_KEY,
            vec![],
        ),
        one_user(
            "user-assignee-missing-json-key",
            r#"camunda:assignee="${a.who}""#,
            &[("a", In::Json(r#"{"b":1}"#))],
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
        one_user(
            "user-name-escaped",
            r#"name="Pay \${a}""#,
            &[("a", In::Int(7))],
            vec![],
        ),
        one_user(
            "user-name-null",
            r#"name="${a}""#,
            &[("a", In::Null)],
            vec![],
        ),
        one_user(
            "user-name-blank",
            r#"name="${a}""#,
            &[("a", In::Text(""))],
            vec![],
        ),
        one_user(
            "user-name-number",
            r#"name="${a}""#,
            &[("a", In::Int(7))],
            vec![],
        ),
        one_user("user-name-equals", r#"name="=== Review ===""#, &[], vec![]),
        one_user(
            "user-name-feel",
            r#"name="= a + 1""#,
            &[("a", In::Int(7))],
            vec![],
        ),
        one_user("user-name-open", r#"name="Pay ${a""#, A, vec![]),
        one_user("user-name-empty", r#"name="Pay ${}""#, A, vec![]),
        one_user("user-name-two-words", r#"name="Pay ${a a}""#, A, vec![]),
        one_user("user-name-operator", r#"name="Pay ${a +}""#, A, vec![]),
        one_user("user-name-mixed", r#"name="${a} #{a}""#, A, vec![]),
        one_user("user-name-unknown", r#"name="Pay ${missing}""#, &[], vec![]),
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
                Step::User("U", &[("approved", In::Bool(false)), ("lost", In::Int(1))]),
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
                Step::Done(
                    "w1",
                    "X",
                    &[("ok", In::Text("no")), ("lost", In::Int(1))],
                    NOTHING,
                ),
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
            "variables-date-in-text",
            &["out order=On ${a}"],
            &[("a", In::Moment("2026-12-24T10:00:00"))],
        ),
        values(
            "variables-overwritten",
            &["out a=text", "out b=${null}"],
            &[("a", In::Int(5)), ("b", In::Int(6))],
        ),
    ]
}

fn async_boundaries() -> Vec<Case> {
    const BEFORE: &str = r#"camunda:asyncBefore="true""#;
    const AFTER: &str = r#"camunda:asyncAfter="true""#;
    let before = |id: &str| format!(r#"<bpmn:task id="{id}" {BEFORE}/>"#);
    let both = |id: &str| format!(r#"<bpmn:task id="{id}" {BEFORE} {AFTER}/>"#);
    let start = |nodes: String| {
        let start = format!(r#"<bpmn:startEvent id="S" {BEFORE}/>"#);
        nodes.replacen(r#"<bpmn:startEvent id="S"/>"#, &start, 1)
    };
    vec![
        case(
            "async-chain",
            start(model(
                &[both("A"), user("U", AFTER), before("B"), ends("E")],
                "S>A A>U U>B B>E",
            )),
            &[],
            vec![Step::User("U", &[("x", In::Int(1))])],
        ),
        case(
            "async-parallel",
            model(
                &[
                    parallel("Fork"),
                    both("A"),
                    user("B", BEFORE),
                    both("C"),
                    format!(r#"<bpmn:parallelGateway id="Join" {AFTER}/>"#),
                    user("U", ""),
                ],
                "S>Fork Fork>A Fork>B Fork>C A>Join B>Join C>Join Join>U",
            ),
            &[],
            vec![Step::User("B", &[]), Step::User("U", &[])],
        ),
        // The conditions do not see the output, also not behind the boundary.
        case(
            "async-after-choice",
            model(
                &[
                    external("X", AFTER, &["in a=${x + 1}", "out x=${x + 10}"]),
                    user("Big", ""),
                    user("Small", ""),
                    when("X>Big", "${x > 10}"),
                    when("X>Small", "${x <= 10}"),
                ],
                "S>X",
            ),
            &[("x", In::Int(5))],
            vec![
                Step::Fetch("w1", &["X"]),
                Step::Done("w1", "X", &[], &[]),
                Step::User("Small", &[]),
            ],
        ),
    ]
}

/// Where the boundary is: what fails behind it does not undo what is in front of it. The
/// gateway `X` fails in both engines. A condition directly behind `asyncAfter` would
/// not do: both engines evaluate it in front of the boundary.
fn failing_boundaries() -> Vec<Case> {
    const HOUR: &str = "<camunda:failedJobRetryTimeCycle>PT1H</camunda:failedJobRetryTimeCycle>";
    const BEFORE: &str = r#"camunda:asyncBefore="true""#;
    const AFTER: &str = r#"camunda:asyncAfter="true""#;
    let hour = extension(HOUR);
    let fails = |attributes: &str| {
        [
            format!(r#"<bpmn:exclusiveGateway id="X" {attributes}>{hour}</bpmn:exclusiveGateway>"#),
            ends("E F"),
            when("X>E", "${missing > 1}"),
            when("X>F", "${missing < 1}"),
        ]
        .concat()
    };
    let paths = |join: String, fails: String, flows| {
        let nodes = [parallel("Fork"), task("A"), task("B"), join, fails];
        model(&nodes, flows)
    };
    let join = |attributes: &str| {
        let join = format!(
            r#"<bpmn:parallelGateway id="Join" {attributes}>{hour}</bpmn:parallelGateway>"#
        );
        let flows = "S>Fork Fork>A Fork>B A>Join B>Join Join>X";
        paths(join, fails(""), flows)
    };
    let start = model(&[fails("")], "S>X").replacen(
        r#"<bpmn:startEvent id="S"/>"#,
        &format!(r#"<bpmn:startEvent id="S" {BEFORE}>{hour}</bpmn:startEvent>"#),
        1,
    );
    vec![
        case(
            "job-after",
            model(&[user_with("U", AFTER, &hour), fails("")], "S>U U>X"),
            &[],
            vec![Step::User("U", &[("x", In::Int(1))])],
        ),
        case("job-before-start", start, &[], vec![]),
        // The path that comes first waits in the join, and the job of the second one fails.
        case("job-before-join", join(BEFORE), &[], vec![]),
        case("job-after-join", join(AFTER), &[], vec![]),
        // Two jobs of one element.
        case(
            "job-twice",
            paths(String::new(), fails(BEFORE), "S>Fork Fork>A Fork>B A>X B>X"),
            &[],
            vec![],
        ),
    ]
}

/// The retry cycle of the older namespace `fox:`, alone and next to the one of
/// `camunda:`.
fn fox_cycles() -> Vec<Case> {
    const FOX: &str = "<fox:failedJobRetryTimeCycle>R5/PT2H</fox:failedJobRetryTimeCycle>";
    const CAMUNDA: &str =
        "<camunda:failedJobRetryTimeCycle>R3/PT1H</camunda:failedJobRetryTimeCycle>";
    [
        ("job-cycle-fox", FOX.to_owned()),
        ("job-cycle-fox-wins", [CAMUNDA, FOX].concat()),
    ]
    .into_iter()
    .map(|(name, cycles)| {
        let cycles = extension(&cycles);
        let task = format!(r#"<bpmn:task id="A" camunda:asyncBefore="true">{cycles}</bpmn:task>"#);
        let nodes = [task, ends("E"), when("A>E", "${missing > 1}")];
        case(name, model(&nodes, "S>A"), &[], vec![])
    })
    .collect()
}

/// The job of `A` fails: the condition behind it cannot be used in either engine.
fn failing_jobs() -> Vec<Case> {
    let failing = |name, cycle: &str, vars, steps| {
        let cycle = match cycle {
            "" => String::new(),
            cycle => extension(&format!(
                "<camunda:failedJobRetryTimeCycle>{cycle}</camunda:failedJobRetryTimeCycle>"
            )),
        };
        let task = format!(r#"<bpmn:task id="A" camunda:asyncBefore="true">{cycle}</bpmn:task>"#);
        let nodes = [task, ends("E"), when("A>E", "${missing > 1}")];
        case(name, model(&nodes, "S>A"), vars, steps)
    };
    vec![
        failing("job-cycle", "R5/PT1H", &[], vec![]),
        failing("job-cycle-list", "PT1H,PT2H", &[], vec![]),
        failing("job-cycle-second", "PT1H,PT2H", &[], vec![Step::Again("A")]),
        failing("job-cycle-one-pause", "PT1H", &[], vec![]),
        failing("job-cycle-missing", "${cycle}", &[], vec![]),
        failing("job-cycle-once", "R1/PT1H", &[], vec![]),
        failing(
            "job-cycle-expression",
            "${cycle}",
            &[("cycle", In::Text("R4/PT3H"))],
            vec![],
        ),
        failing("job-cycle-default", "", &[], vec![]),
        failing("job-cycle-null", "${cycle}", &[("cycle", In::Null)], vec![]),
        failing(
            "job-cycle-wrong",
            "${cycle}",
            &[("cycle", In::Text("often"))],
            vec![],
        ),
        failing("job-cycle-wrong-literal", "R3/often", &[], vec![]),
        failing("job-cancel", "R5/PT1H", &[], vec![Step::Cancel]),
        failing("job-cycle-zero", "R0/PT1H", &[], vec![]),
        failing("job-cycle-comma", "PT1H,PT2H,,,", &[], vec![]),
        failing("job-cycle-comma-repeat", "R3/PT1H,", &[], vec![]),
        failing("job-cycle-comma-space", "PT1H, ", &[], vec![]),
        failing("job-cycle-comma-first", ",PT1H", &[], vec![]),
        failing(
            "job-cycle-empty-entry",
            "PT1H,,PT2H",
            &[],
            vec![Step::Again("A")],
        ),
        failing("job-cycle-short-pause", "PT0S,PT1H", &[], vec![]),
        failing("job-cycle-endless", "R/PT1H", &[], vec![]),
        failing("job-cycle-too-many", "R10001/PT1H", &[], vec![]),
        failing(
            "job-cycle-expression-comma",
            "${cycle}",
            &[("cycle", In::Text(",PT1H,"))],
            vec![],
        ),
        failing(
            "job-cycle-expression-endless",
            "${cycle}",
            &[("cycle", In::Text("R/PT1H"))],
            vec![],
        ),
    ]
    .into_iter()
    .chain(fox_cycles())
    .collect()
}
