//! The stored form of a definition (ADR-0063; DEP-2, DEP-6, NFR-5).
//!
//! The files in `fixtures/format-1` to `format-9` are what older nodes have written.
//! They must never change: what is stored has to stay readable. `complete` and `order`
//! are older than format 2 and have async boundaries, which no node could deploy then.
//! Such a definition has format 2 now, with the same bytes.

mod common;

use std::path::Path;

use agata_engine::Clock;
use agata_engine::clock::ManualClock;
use agata_engine::core::{
    Cause, Command, CommandLimits, Ctx, DecodeError, Definition, DefinitionError, DueCycle,
    EncodeError, InstanceState, Kind, MAX_STORED_LEN, MAX_STORED_SOURCE, Repeat, STORED_FORMAT,
    Start, execute,
};
use agata_engine::expr::{CompiledExpression, Evaluation, ExprError, ExprOptions};
use agata_engine::variable::{Variable, VariableValue};
use agata_feel::{Context, Value as Feel};
use agata_model::expr::{Dialect, ExprId, Expression, Owner};
use agata_model::model::{
    Async, Behavior, Binding, BusinessRule, Element, ElementIdx, EndResult, ExternalTaskDef,
    FlowIdx, FormDef, GatewayKind, IoMapping, IoParam, MapKey, MappingValue, SequenceFlow,
    StartEventDef, TopicOrigin, UserTaskDef,
};
use agata_model::{Code, CompiledProcess, ParseOptions, parse_bpmn};
use common::{INSTANCE, definition, flows, parse, parse_process};
use proptest::prelude::*;
use serde_json::{Value, json};
use uuid::Uuid;

const COMPLETE: &[u8] = include_bytes!("fixtures/format-1/complete.json");
const ORDER: &[u8] = include_bytes!("fixtures/format-1/order.json");
const SMALL: &[u8] = include_bytes!("fixtures/format-1/small.json");
const BOUNDARIES: &[u8] = include_bytes!("fixtures/format-2/boundaries.json");
const NAMES: &[u8] = include_bytes!("fixtures/format-3/names.json");
const PRIORITIES: &[u8] = include_bytes!("fixtures/format-4/priorities.json");
const TIMERS: &[u8] = include_bytes!("fixtures/format-5/timers.json");
const START_TIMER: &[u8] = include_bytes!("fixtures/format-6/start-timer.json");
const BOUNDARY_TIMERS: &[u8] = include_bytes!("fixtures/format-7/boundary-timers.json");
const MESSAGES: &[u8] = include_bytes!("fixtures/format-8/messages.json");
const RECEIVERS: &[u8] = include_bytes!("fixtures/format-9/receivers.json");
/// Stored while `errorEventDefinition` on an external task was only ignored.
const ERROR_DEFINITION: &[u8] = include_bytes!("fixtures/format-1/error-definition.json");

fn options(zone: &str) -> ExprOptions {
    ExprOptions {
        default_zone: zone.parse().expect("a zone"),
        ..ExprOptions::default()
    }
}

fn encode(definition: &Definition) -> Vec<u8> {
    let stored = definition.encode().expect("it can be stored");
    let elements = definition.process().elements.iter();
    let of_process = definition.process().job_priority.map(|_| 4);
    let needed = elements.map(|e| match &e.behavior {
        behavior if behavior.message().is_some() => 9,
        Behavior::SendTask(_)
        | Behavior::MessageThrowEvent(_)
        | Behavior::EndEvent(EndResult::Message(_)) => 8,
        Behavior::BoundaryEvent(_) => 7,
        Behavior::StartEvent(start) if start.timer.is_some() => 6,
        Behavior::IntermediateCatchEvent(_) => 5,
        _ if e.job_priority.is_some() => 4,
        Behavior::UserTask(task) if task.name.is_some() => 3,
        _ if e.asynchrony.before || e.asynchrony.after => 2,
        _ => 1,
    });
    assert_eq!(
        Some(stored.format),
        needed.chain(of_process).max(),
        "a higher format shuts out older nodes"
    );
    stored.json
}

fn decode(json: &[u8]) -> Result<Definition, DecodeError> {
    Definition::decode(STORED_FORMAT, json, &ExprOptions::default())
        .map(|(definition, _)| definition)
}

/// What the stored form keeps of an expression.
fn translations(definition: &Definition) -> Vec<Option<String>> {
    let text = |expression: &CompiledExpression| match expression {
        CompiledExpression::Juel { feel, .. } => Some(feel.clone()),
        _ => None,
    };
    definition.expressions().iter().map(text).collect()
}

/// Stores the definition, loads it and compares both.
fn check_round_trip(definition: &Definition) {
    let json = encode(definition);
    let (loaded, diagnostics) =
        Definition::decode(STORED_FORMAT, &json, &ExprOptions::default()).expect("it can be read");
    assert_eq!(loaded.process(), definition.process());
    assert_eq!(translations(&loaded), translations(definition));
    assert_eq!(
        loaded.options().default_zone,
        definition.options().default_zone
    );
    assert_eq!(diagnostics, []);
    assert!(encode(&loaded) == json, "other bytes the second time");
}

/// The sample with one change.
fn changed(sample: &[u8], change: impl FnOnce(&mut Value)) -> Vec<u8> {
    let mut json = serde_json::from_slice(sample).expect("JSON");
    change(&mut json);
    serde_json::to_vec(&json).expect("JSON")
}

/// [`changed`] writes the fields in another order.
fn assert_same_json(one: &[u8], other: &[u8]) {
    let parse = |json| serde_json::from_slice::<Value>(json).expect("JSON");
    assert_eq!(parse(one), parse(other));
}

/// The sample with `value` at the place, which must exist.
fn with(sample: &[u8], place: &str, value: Value) -> Vec<u8> {
    changed(sample, |json| {
        *json.pointer_mut(place).unwrap_or_else(|| panic!("{place}")) = value;
    })
}

fn refused(json: &[u8]) -> String {
    match decode(json) {
        Err(error) => error.to_string(),
        Ok(_) => panic!("accepted: {}", String::from_utf8_lossy(json)),
    }
}

fn evaluate(definition: &Definition, id: ExprId) -> Result<Feel, ExprError> {
    let clock = ManualClock::new("2026-01-15T23:30:00Z".parse().expect("a timestamp"));
    let mut evaluation = Evaluation::new(&clock, definition.options());
    let result = definition
        .expressions()
        .value(id, &Context::new([]), &mut evaluation);
    result.map(|evaluated| evaluated.value)
}

fn start(definition: &Definition) -> Result<(), Cause> {
    drive(definition, 0).map(|_| ())
}

/// Starts an instance and goes on `steps` times with something that waits.
/// Returns how often that was possible.
fn drive(definition: &Definition, steps: usize) -> Result<usize, Cause> {
    let next = std::cell::Cell::new(0);
    let new_id = || {
        next.set(next.get() + 1);
        Uuid::from_u128(next.get())
    };
    let clock = ManualClock::new("2026-01-15T12:00:00Z".parse().expect("a timestamp"));
    let limits = CommandLimits {
        max_elements: 100,
        ..CommandLimits::default()
    };
    let ctx = Ctx {
        clock: &clock,
        new_id: &new_id,
        limits: &limits,
    };
    let run = |state, command| {
        let result = execute(definition, state, command, &ctx);
        result.map(|outcome| outcome.state).map_err(|e| e.cause)
    };
    // What the samples read.
    let text = |text: &str| Feel::from(text);
    let variables: std::collections::BTreeMap<_, _> = [
        ("reviewer", text("alice")),
        ("users", text("bob")),
        ("dueDate", text("2026-01-20T12:00:00Z")),
        ("customerId", text("c-1")),
        ("fallback", text("invoice")),
        ("paymentId", text("p-1")),
        ("key", text("k2")),
        ("user", text("carol")),
        ("approved", Feel::from(true)),
        ("amount", Feel::from(2_000)),
        ("a", Feel::from(1)),
        (
            "order",
            Feel::Context(Context::new([("amount".into(), Feel::from(1))])),
        ),
    ]
    .into_iter()
    .map(|(name, value)| {
        let limits = agata_feel::Limits::default();
        let value = VariableValue::from_value(&value, &ExprOptions::default()).expect("a value");
        let variable = Variable::new(value, &limits).expect("a variable");
        (name.to_owned(), variable)
    })
    .collect();
    let start = Command::Start(Start {
        business_key: None,
        variables: variables.clone(),
        start_user: None,
    });
    let last_repetition = DueCycle {
        repeat: Repeat {
            cycle: "R1/PT1S".to_owned(),
            from: clock.now(),
        },
        planned_at: clock.now() + jiff::SignedDuration::from_secs(1),
        retry_cycle: Default::default(),
        priority: 0,
    };
    let mut state = run(InstanceState::new(INSTANCE), start)?;
    for step in 0..steps {
        let mut commands = state.elements.iter().filter_map(|(id, waiting)| {
            let element_instance = *id;
            Some(match waiting.kind {
                Kind::ExternalTask => Command::CompleteExternalTask {
                    element_instance,
                    variables: variables.clone(),
                    local_variables: variables.clone(),
                },
                Kind::UserTask => Command::CompleteUserTask {
                    element_instance,
                    variables: variables.clone(),
                },
                Kind::AsyncBefore { .. } | Kind::AsyncAfter { .. } => {
                    Command::ContinueAsync { element_instance }
                }
                Kind::Timer => Command::FireTimer {
                    element_instance,
                    due: Some(last_repetition.clone()),
                },
                Kind::Message => Command::ReceiveMessage {
                    element_instance,
                    variables: variables.clone(),
                    local_variables: variables.clone(),
                },
                Kind::Join { .. } => return None,
            })
        });
        let Some(command) = commands.next_back() else {
            return Ok(step);
        };
        state = run(state, command)?;
    }
    Ok(steps)
}

// ---- A process with everything that can be stored ----

struct Builder(CompiledProcess);

impl Builder {
    fn expression(&mut self, owner: Owner, dialect: Dialect, source: &str) -> ExprId {
        let number = u32::try_from(self.0.expressions.len()).expect("few");
        self.0.expressions.push(Expression {
            dialect,
            source: source.to_owned(),
            owner,
            offset: 1_000 + number,
            line: 100 + number,
            column: 10 + number,
        });
        ExprId(number)
    }

    /// An element with the behavior that `make` returns for its owner.
    fn element(
        &mut self,
        id: &str,
        make: impl FnOnce(&mut Self, Owner) -> Behavior,
    ) -> &mut Element {
        let idx = ElementIdx(u32::try_from(self.0.elements.len()).expect("few"));
        let behavior = make(self, Owner::Element(idx));
        self.0.elements.push(Element {
            id: id.to_owned(),
            name: None,
            parent: None,
            behavior,
            incoming: Vec::new(),
            outgoing: Vec::new(),
            default_flow: None,
            asynchrony: Async::default(),
            retry_time_cycle: None,
            job_priority: None,
            io: IoMapping::default(),
            properties: Vec::new(),
            offset: 200 + idx.0,
            line: 20 + idx.0,
        });
        self.0.root.push(idx);
        self.0.by_id.insert(id.to_owned(), idx);
        self.0.elements.last_mut().expect("just added")
    }

    fn flow(&mut self, source: u32, target: u32, condition: Option<(Dialect, &str)>) {
        let idx = FlowIdx(u32::try_from(self.0.flows.len()).expect("few"));
        let id = format!("f{}", idx.0);
        let condition =
            condition.map(|(dialect, text)| self.expression(Owner::Flow(idx), dialect, text));
        self.0.elements[source as usize].outgoing.push(idx);
        self.0.elements[target as usize].incoming.push(idx);
        self.0.flow_by_id.insert(id.clone(), idx);
        self.0.flows.push(SequenceFlow {
            id,
            name: (idx.0 == 1).then(|| "large".to_owned()),
            source: ElementIdx(source),
            target: ElementIdx(target),
            condition,
            offset: 500 + idx.0,
            line: 50 + idx.0,
        });
    }
}

/// Every field has a value that differs from its neighbors, so swapped names are
/// found, too. Not from the parser, which may change.
fn complete() -> CompiledProcess {
    use Dialect::{Feel, Juel, Literal};

    let mut b = Builder(CompiledProcess {
        key: "complete".into(),
        name: Some("Everything – \"stored\"".into()),
        version_tag: Some("v1".into()),
        history_ttl_days: Some(30),
        startable_in_tasklist: false,
        task_priority: None,
        job_priority: None,
        elements: Vec::new(),
        flows: Vec::new(),
        expressions: Vec::new(),
        root: Vec::new(),
        by_id: [].into(),
        flow_by_id: [].into(),
        line: 7,
    });
    b.0.task_priority = Some(b.expression(Owner::Process, Literal, "50"));
    b.element("Start", |b, owner| {
        Behavior::StartEvent(StartEventDef {
            initiator: Some("starter".into()),
            form: Some(FormDef::Key(b.expression(owner, Literal, "embedded:start"))),
            timer: None,
        })
    });
    let task = b.element("Check", |b, owner| {
        Behavior::UserTask(UserTaskDef {
            // Its own sample has it, because it needs format 3.
            name: None,
            assignee: Some(b.expression(owner, Juel, "${reviewer}")),
            candidate_users: vec![
                b.expression(owner, Literal, "u1"),
                b.expression(owner, Feel, " users"),
            ],
            candidate_groups: vec![b.expression(owner, Literal, "g1")],
            due_date: Some(b.expression(owner, Feel, "now() + duration(\"P1D\")")),
            follow_up_date: Some(b.expression(owner, Literal, "2026-01-20T12:00:00Z")),
            priority: Some(b.expression(owner, Literal, "7")),
            form: Some(FormDef::Ref {
                form_id: b.expression(owner, Literal, "form-latest"),
                binding: Binding::Latest,
            }),
        })
    });
    task.name = Some("Check the order".into());
    task.default_flow = Some(FlowIdx(2));
    task.asynchrony = Async {
        before: true,
        after: false,
        exclusive: false,
    };
    task.properties = vec![("a".into(), "1".into()), ("b".into(), String::new())];
    let owner = Owner::Element(ElementIdx(1));
    let retries = b.expression(owner, Literal, "R3/PT10M");
    let nested = MappingValue::Map(vec![
        (
            MapKey::Literal("k".into()),
            MappingValue::Expr(b.expression(owner, Feel, "a + 1")),
        ),
        (
            MapKey::Expr(b.expression(owner, Juel, "${key}")),
            MappingValue::List(vec![MappingValue::Null, MappingValue::List(Vec::new())]),
        ),
    ]);
    let untranslated = b.expression(owner, Juel, "${bean.call()}");
    let task = &mut b.0.elements[1];
    task.retry_time_cycle = Some(retries);
    task.io = IoMapping {
        inputs: vec![IoParam {
            name: "in".into(),
            value: nested,
        }],
        outputs: vec![IoParam {
            name: "out".into(),
            value: MappingValue::Expr(untranslated),
        }],
    };
    let origins = [
        ("External", TopicOrigin::External),
        ("Class", TopicOrigin::JavaClass),
        ("Delegate", TopicOrigin::DelegateExpression),
        ("Expression", TopicOrigin::Expression),
    ];
    for (id, origin) in origins {
        let task = b.element(id, |b, owner| {
            Behavior::ServiceTask(ExternalTaskDef {
                topic: b.expression(owner, Literal, id),
                origin,
                priority: None,
            })
        });
        task.asynchrony.after = true;
    }
    b.element("Rule", |b, owner| {
        Behavior::BusinessRuleTask(BusinessRule::External(ExternalTaskDef {
            topic: b.expression(owner, Literal, "rules"),
            origin: TopicOrigin::External,
            priority: Some(b.expression(owner, Literal, "9")),
        }))
    });
    type MakeBinding = fn(ExprId) -> Binding;
    let bindings: [(&str, MakeBinding); 3] = [
        ("Deployed", |_| Binding::Deployment),
        ("Version", Binding::Version),
        ("Tag", Binding::VersionTag),
    ];
    for (id, binding) in bindings {
        b.element(id, |b, owner| {
            Behavior::UserTask(UserTaskDef {
                form: Some(FormDef::Ref {
                    form_id: b.expression(owner, Literal, "form"),
                    binding: binding(b.expression(owner, Literal, "3")),
                }),
                ..UserTaskDef::default()
            })
        });
    }
    let simple = [
        ("Exclusive", Behavior::Gateway(GatewayKind::Exclusive)),
        ("Parallel", Behavior::Gateway(GatewayKind::Parallel)),
        ("Throw", Behavior::IntermediateThrowEvent),
        ("Manual", Behavior::ManualTask),
        ("Task", Behavior::Task),
        ("End", Behavior::EndEvent(EndResult::None)),
        ("Terminate", Behavior::EndEvent(EndResult::Terminate)),
    ];
    for (id, behavior) in simple {
        b.element(id, |_, _| behavior);
    }
    b.flow(0, 1, None);
    b.flow(1, 2, Some((Juel, "${amount < 1000}")));
    b.flow(1, 16, None);
    b.flow(1, 15, Some((Feel, "amount >= 1000")));
    b.0
}

/// The fixture with an external task instead of the DMN decision.
fn order() -> CompiledProcess {
    fixture("camunda7/order-m1a.bpmn").remove(0)
}

fn boundaries() -> CompiledProcess {
    parse(&format!(
        r#"<bpmn:startEvent id="S" camunda:asyncBefore="true"/>
        <bpmn:task id="T" camunda:asyncBefore="true" camunda:asyncAfter="true" camunda:exclusive="false">
        <bpmn:extensionElements><camunda:failedJobRetryTimeCycle>R5/PT1M</camunda:failedJobRetryTimeCycle></bpmn:extensionElements>
        </bpmn:task><bpmn:endEvent id="E" camunda:asyncAfter="true"/>{}"#,
        flows("S>T T>E")
    ))
}

fn names() -> CompiledProcess {
    parse(&format!(
        r#"<bpmn:startEvent id="S"/><bpmn:userTask id="J" name="Approve ${{order}}"/>
        <bpmn:userTask id="F" name="= order"/><bpmn:userTask id="N" name="${{task.name}}"/>
        <bpmn:endEvent id="E"/>{}"#,
        flows("S>J J>F F>N N>E")
    ))
}

fn priorities() -> CompiledProcess {
    let body = format!(
        r#"<bpmn:startEvent id="S"/><bpmn:task id="T" camunda:asyncBefore="true" camunda:jobPriority="${{n}}"/>
        <bpmn:endEvent id="E" camunda:asyncBefore="true"/>{}"#,
        flows("S>T T>E")
    );
    parse_process(r#"camunda:jobPriority="-5""#, &body)
}

fn timers() -> CompiledProcess {
    let timer = |id: &str, tag: &str, time: &str| {
        format!(
            r#"<bpmn:intermediateCatchEvent id="{id}"><bpmn:timerEventDefinition><bpmn:{tag}>{time}</bpmn:{tag}></bpmn:timerEventDefinition></bpmn:intermediateCatchEvent>"#
        )
    };
    parse(&format!(
        r#"<bpmn:startEvent id="S"/>{}{}{}<bpmn:endEvent id="E"/>{}"#,
        timer("Date", "timeDate", "${dueDate}"),
        timer("Duration", "timeDuration", "P1DT2H"),
        timer("Feel", "timeDuration", "= duration(\"PT5M\")"),
        flows("S>Date Date>Duration Duration>Feel Feel>E")
    ))
}

fn start_timer() -> CompiledProcess {
    parse(&format!(
        r#"<bpmn:startEvent id="S" camunda:initiator="who"><bpmn:timerEventDefinition><bpmn:timeCycle>0 0 9 * * MON-FRI</bpmn:timeCycle></bpmn:timerEventDefinition></bpmn:startEvent><bpmn:endEvent id="E"/>{}"#,
        flows("S>E")
    ))
}

/// Each element that sends a message once, and both events without an
/// implementation, which are stored as the none events.
fn messages() -> CompiledProcess {
    let external = r#"camunda:type="external" camunda:topic="mail""#;
    let throw = |id: &str, attributes: &str| {
        format!(
            r#"<bpmn:intermediateThrowEvent id="{id}"><bpmn:messageEventDefinition {attributes}/></bpmn:intermediateThrowEvent>"#
        )
    };
    parse(&format!(
        r#"<bpmn:startEvent id="S"/><bpmn:sendTask id="Send" {external} camunda:taskPriority="7"/>{}{}<bpmn:endEvent id="E"><bpmn:messageEventDefinition camunda:class="a.Mail"/></bpmn:endEvent>{}"#,
        throw("Throw", external),
        throw("None", ""),
        flows("S>Send Send>Throw Throw>None None>E")
    ))
}

/// Everything that waits for a message, and an event at a task that does.
fn receivers() -> CompiledProcess {
    let definition = |id: u8| format!(r#"<bpmn:messageEventDefinition messageRef="M{id}"/>"#);
    parse(&format!(
        r#"<bpmn:message id="M1" name="paid"/><bpmn:message id="M2" name="shipped-${{order}}"/><bpmn:message id="M3" name="= &quot;stop&quot;"/>
<bpmn:startEvent id="S"/><bpmn:intermediateCatchEvent id="Catch">{}</bpmn:intermediateCatchEvent><bpmn:receiveTask id="Receive" messageRef="M2"/>
<bpmn:boundaryEvent id="Stop" attachedToRef="Receive">{}</bpmn:boundaryEvent><bpmn:boundaryEvent id="Note" attachedToRef="Receive" cancelActivity="false">{}</bpmn:boundaryEvent><bpmn:endEvent id="E"/>{}"#,
        definition(1),
        definition(3),
        definition(1),
        flows("S>Catch Catch>Receive Receive>E")
    ))
}

/// Each kind of time once, at a user task and an external task.
fn boundary_timers() -> CompiledProcess {
    let event = |id: &str, attributes: &str, tag: &str, time: &str| {
        format!(
            r#"<bpmn:boundaryEvent id="{id}" {attributes}><bpmn:timerEventDefinition><bpmn:{tag}>{time}</bpmn:{tag}></bpmn:timerEventDefinition></bpmn:boundaryEvent>"#
        )
    };
    let at_a = r#"attachedToRef="A""#;
    let beside = r#"attachedToRef="A" cancelActivity="false" camunda:asyncBefore="true""#;
    let events = [
        event("Late", at_a, "timeDate", "${dueDate}"),
        event("Remind", beside, "timeCycle", "R/P1D"),
        event("Slow", r#"attachedToRef="B""#, "timeDuration", "PT1H"),
    ];
    parse(&format!(
        r#"<bpmn:startEvent id="S"/><bpmn:userTask id="A"/><bpmn:serviceTask id="B" camunda:type="external" camunda:topic="t"/>{}<bpmn:endEvent id="E"/>{}"#,
        events.concat(),
        flows("S>A A>B B>E Late>B Slow>E")
    ))
}

fn small() -> CompiledProcess {
    parse(&format!(
        r#"<bpmn:startEvent id="S"/><bpmn:userTask id="T" camunda:assignee="${{user}}"/><bpmn:endEvent id="E"/>{}"#,
        flows("S>T T>E")
    ))
}

/// The processes of a fixture of the parser. A DMN decision, which cannot be
/// deployed yet, becomes an external task.
fn fixture(name: &str) -> Vec<CompiledProcess> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../agata-model/tests/fixtures");
    let xml = std::fs::read(path.join(name)).expect("a fixture");
    let parsed = parse_bpmn(&xml, &ParseOptions::default());
    let mut processes = parsed.map(|parsed| parsed.processes).unwrap_or_default();
    let elements = processes.iter_mut().flat_map(|p| &mut p.elements);
    for element in elements {
        if let Behavior::BusinessRuleTask(rule) = &mut element.behavior
            && let BusinessRule::Decision(decision) = rule
        {
            *rule = BusinessRule::External(ExternalTaskDef {
                topic: decision.decision,
                origin: TopicOrigin::External,
                priority: None,
            });
        }
    }
    processes
}

// ---- Tests ----

/// If this fails, nodes cannot read what others have stored. Do not change the
/// files: give the new form a higher format, and go on reading this one.
///
/// `order` and `small` are compared with what the parser makes. If it changes on
/// purpose, only their expected process may change here.
///
/// No sample has a `parent`: nothing makes one before there are scopes (M5), and
/// they need a higher format.
#[test]
fn the_samples_do_not_change() {
    let samples = [
        ("complete", COMPLETE, complete(), "Europe/Berlin"),
        ("order", ORDER, order(), "Z"),
        ("small", SMALL, small(), "Z"),
        ("boundaries", BOUNDARIES, boundaries(), "Z"),
        ("names", NAMES, names(), "Z"),
        ("priorities", PRIORITIES, priorities(), "Z"),
        ("timers", TIMERS, timers(), "Europe/Berlin"),
        ("start-timer", START_TIMER, start_timer(), "Europe/Berlin"),
        (
            "boundary-timers",
            BOUNDARY_TIMERS,
            boundary_timers(),
            "Europe/Berlin",
        ),
        ("messages", MESSAGES, messages(), "Z"),
        ("receivers", RECEIVERS, receivers(), "Z"),
    ];
    for (name, sample, process, zone) in samples {
        let loaded = decode(sample).unwrap_or_else(|e| panic!("{name}: {e}"));
        let json = encode(&loaded);
        assert!(json == sample, "{name}: {}", String::from_utf8_lossy(&json));
        assert_eq!(loaded.process(), &process, "{name}");

        let (deployed, _) = Definition::new(process, &options(zone)).expect("valid");
        assert!(encode(&deployed) == sample, "{name}");
        assert_eq!(loaded.options().default_zone, options(zone).default_zone);
        assert_eq!(translations(&loaded), translations(&deployed), "{name}");
    }
    let loaded = decode(COMPLETE).expect("it can be read");
    let texts: Vec<_> = translations(&loaded).into_iter().flatten().collect();
    assert_eq!(texts, ["reviewer", "key", "amount < 1000"]);
}

#[test]
fn every_fixture_stays_the_same() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../agata-model/tests/fixtures");
    let mut found = Vec::new();
    for folder in std::fs::read_dir(path).expect("fixtures") {
        let folder = folder.expect("a folder").path();
        for file in std::fs::read_dir(folder).expect("a folder") {
            let file = file.expect("a file");
            let processes = fixture(file.path().to_str().expect("UTF-8"));
            let name = file.file_name().into_string().expect("UTF-8");
            found.push((name, processes.len()));
            for process in processes {
                let key = process.key.clone();
                let result = Definition::new(process, &ExprOptions::default());
                let (definition, _) = result.unwrap_or_else(|e| panic!("{key}: {e}"));
                check_round_trip(&definition);
            }
        }
    }
    found.sort();
    let found: Vec<_> = found.iter().map(|(name, n)| (name.as_str(), *n)).collect();
    // A new fixture belongs into this list; 0 if the parser refuses it.
    let expected = [
        ("billion-laughs.bpmn", 0),
        ("default-namespace.bpmn", 1),
        ("feel.bpmn", 1),
        ("java-delegates.bpmn", 1),
        ("kitchen-sink.bpmn", 0),
        ("modeler-root-namespaces.bpmn", 1),
        ("order-m1a.bpmn", 1),
        ("xxe.bpmn", 0),
        ("zeebe-service-task.bpmn", 0),
    ];
    assert_eq!(found, expected);
    for process in [
        order(),
        small(),
        complete(),
        boundaries(),
        names(),
        priorities(),
        timers(),
    ] {
        check_round_trip(&Definition::new(process, &options("+05:30")).unwrap().0);
    }
}

/// DEP-2, #145: such a model is refused at the deployment now. What is stored
/// is not parsed again, so it loads and its instances go on.
#[test]
fn a_definition_with_an_ignored_error_definition_still_runs() {
    let loaded = decode(ERROR_DEFINITION).expect("it can be read");
    assert!(encode(&loaded) == ERROR_DEFINITION);
    // Only the external task waits, and the instance ends after it.
    assert_eq!(drive(&loaded, 2).expect("it runs"), 1);
}

/// 32 levels, the most that the parser takes, in the form with the most nesting
/// in JSON: maps whose keys are expressions.
#[test]
fn the_deepest_mapping_can_be_stored() {
    let document = |levels: usize| {
        format!(
            r#"<bpmn:definitions xmlns:bpmn="http://www.omg.org/spec/BPMN/20100524/MODEL" xmlns:camunda="http://camunda.org/schema/1.0/bpmn"><bpmn:process id="P" isExecutable="true"><bpmn:startEvent id="S"/><bpmn:task id="T"><bpmn:extensionElements><camunda:inputOutput><camunda:inputParameter name="x">{}= 1{}</camunda:inputParameter></camunda:inputOutput></bpmn:extensionElements></bpmn:task></bpmn:process></bpmn:definitions>"#,
            r#"<camunda:map><camunda:entry key="= k">"#.repeat(levels),
            "</camunda:entry></camunda:map>".repeat(levels),
        )
    };
    let mut options = ParseOptions::default();
    options.limits.max_depth = 200;
    let error = parse_bpmn(document(33).as_bytes(), &options).unwrap_err();
    assert!(error.diagnostics.iter().any(|d| d.code == Code::LimitDepth));

    let mut parsed = parse_bpmn(document(32).as_bytes(), &options).expect("a valid model");
    let process = parsed.processes.remove(0);
    let (definition, _) = Definition::new(process, &ExprOptions::default()).expect("valid");
    check_round_trip(&definition);
}

/// Nothing stops a program from building such a process, but no node could read
/// it.
#[test]
fn what_cannot_be_read_is_not_stored() {
    let mut process = small();
    let mut value = MappingValue::Null;
    for _ in 0..100 {
        value = MappingValue::List(vec![value]);
    }
    process.elements[1].io.inputs.push(IoParam {
        name: "x".into(),
        value,
    });
    let (definition, _) = Definition::new(process, &ExprOptions::default()).expect("valid");
    let error = definition.encode().unwrap_err();
    assert!(matches!(error, EncodeError::Unreadable(_)), "{error:?}");

    let mut process = small();
    process.by_id.insert("T".into(), ElementIdx(0));
    let (definition, _) = Definition::new(process, &ExprOptions::default()).expect("valid");
    let error = definition.encode().unwrap_err();
    assert!(matches!(error, EncodeError::Inconsistent), "{error:?}");
}

#[test]
fn only_known_formats_are_read() {
    assert_eq!(STORED_FORMAT, 9);
    for format in [i16::MIN, -1, 0, 10, i16::MAX] {
        // The format is checked first: nothing is known about these bytes.
        let error = Definition::decode(format, b"?", &ExprOptions::default()).unwrap_err();
        assert!(
            matches!(error, DecodeError::Format { format: found } if found == format),
            "{error:?}"
        );
    }
}

/// A row says the format that its document needs, so older nodes can trust it.
#[test]
fn a_format_that_is_too_low_is_an_error() {
    let read = |format, json| Definition::decode(format, json, &ExprOptions::default());
    let error = read(1, BOUNDARIES).unwrap_err();
    assert!(matches!(error, DecodeError::Damaged(_)), "{error:?}");
    assert!(read(2, BOUNDARIES).is_ok());
    assert!(read(1, SMALL).is_ok());
    let error = read(2, NAMES).unwrap_err();
    assert!(matches!(error, DecodeError::Damaged(_)), "{error:?}");
    assert!(read(3, NAMES).is_ok());
    let error = read(3, PRIORITIES).unwrap_err();
    assert!(matches!(error, DecodeError::Damaged(_)), "{error:?}");
    assert!(read(4, PRIORITIES).is_ok());
    let error = read(4, TIMERS).unwrap_err();
    assert!(matches!(error, DecodeError::Damaged(_)), "{error:?}");
    assert!(read(5, TIMERS).is_ok());
    let error = read(5, START_TIMER).unwrap_err();
    assert!(matches!(error, DecodeError::Damaged(_)), "{error:?}");
    assert!(read(6, START_TIMER).is_ok());
    let error = read(6, BOUNDARY_TIMERS).unwrap_err();
    assert!(matches!(error, DecodeError::Damaged(_)), "{error:?}");
    assert!(read(7, BOUNDARY_TIMERS).is_ok());
    let error = read(7, MESSAGES).unwrap_err();
    assert!(matches!(error, DecodeError::Damaged(_)), "{error:?}");
    assert!(read(8, MESSAGES).is_ok());
}

/// ADR-0073 point 4: such a name is only text, so the definition is stored as before.
#[test]
fn a_name_that_is_no_feel_stays_text() {
    let deep = format!("= {}1{}", "(".repeat(300), ")".repeat(300));
    let deep_juel = format!("${{{}1{}}}", "(".repeat(300), ")".repeat(300));
    for name in [
        "=== Review ===",
        "=&gt; Approve",
        "= (",
        "= foo(1)",
        &deep,
        &deep_juel,
    ] {
        for strict_expressions in [false, true] {
            let process = parse(&format!(
                r#"<bpmn:startEvent id="S"/><bpmn:userTask id="T" name="{name}" camunda:assignee="= user"/>{}"#,
                flows("S>T")
            ));
            let options = ExprOptions {
                strict_expressions,
                ..options("Z")
            };
            let text = name.replace("&gt;", ">");
            let (definition, found) = Definition::new(process, &options).expect(name);
            let warning = found.last().expect("a warning");
            assert_eq!(found.len(), 1, "{found:?}");
            assert_eq!(warning.severity, agata_model::Severity::Warning);
            assert_eq!(warning.element_id.as_deref(), Some("T"));
            assert!(
                warning
                    .message
                    .starts_with("the name of the task stays as it is written: "),
                "{warning:?}"
            );

            // Format 1, see `encode`.
            check_round_trip(&definition);
            let loaded = decode(&encode(&definition)).expect("it can be read");
            for definition in [&definition, &loaded] {
                let task = &definition.process().elements[1];
                assert_eq!(task.name.as_deref(), Some(&*text));
                let Behavior::UserTask(def) = &task.behavior else {
                    panic!("{task:?}");
                };
                assert_eq!(def.name, None, "{name}");
                assert!(def.assignee.is_some());
            }
        }
    }
}

/// ADR-0073 point 4: Camunda 7 refuses broken JUEL, too.
#[test]
fn a_name_in_juel_is_checked_like_other_fields() {
    let deploy = |name: &str, strict_expressions| {
        let process = parse(&format!(
            r#"<bpmn:startEvent id="S"/><bpmn:userTask id="T" name="{name}"/>{}"#,
            flows("S>T")
        ));
        let options = ExprOptions {
            strict_expressions,
            ..options("Z")
        };
        Definition::new(process, &options)
    };
    let code = |name, strict| match deploy(name, strict) {
        Err(DefinitionError::Expressions(found)) => found[0].code.as_str(),
        other => panic!("{name}: {other:?}"),
    };
    for name in ["Pay ${a", "Pay ${}", "Pay ${a a}", "${a} #{a}"] {
        for strict in [false, true] {
            assert_eq!(code(name, strict), "juel-syntax", "{name}");
        }
    }
    assert_eq!(code("${task.name}", true), "juel-untranslatable");
    let (definition, found) = deploy("${task.name}", false).expect("only a warning");
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].code.as_str(), "juel-untranslatable");
    encode(&definition);
}

/// The limit for all expressions together still ends the deployment, because nothing after
/// it is checked.
#[test]
fn a_name_does_not_hide_the_end_of_the_budget() {
    let process = parse(&format!(
        r#"<bpmn:startEvent id="S"/><bpmn:userTask id="T" name="= 1 + 1 + 1" camunda:assignee="= user"/>{}"#,
        flows("S>T")
    ));
    let options = ExprOptions {
        max_total_source: 8,
        ..options("Z")
    };
    let result = Definition::new(process, &options);
    assert!(
        matches!(result, Err(DefinitionError::Expressions(_))),
        "{result:?}"
    );
}

/// ADR-0073: what was stored before keeps its name as text until it is deployed again.
#[test]
fn a_name_that_was_stored_as_text_stays_text() {
    let name = "Approve ${order}";
    let old = changed(SMALL, |json| {
        json["process"]["elements"][1]["name"] = name.into();
    });
    let (definition, diagnostics) =
        Definition::decode(1, &old, &ExprOptions::default()).expect("it can be read");
    assert_eq!(diagnostics, []);
    let task = &definition.process().elements[1];
    assert_eq!(task.name.as_deref(), Some(name));
    let Behavior::UserTask(def) = &task.behavior else {
        panic!("{task:?}");
    };
    assert_eq!(def.name, None);
    assert_same_json(&encode(&definition), &old);
}

#[test]
fn a_document_that_is_too_long_is_not_read() {
    let json = vec![b' '; MAX_STORED_LEN + 1];
    let error = decode(&json).unwrap_err();
    assert!(matches!(error, DecodeError::TooLarge { .. }), "{error:?}");
}

/// Also in every nested object: another node may know a field that this one
/// would lose without notice.
#[test]
fn an_unknown_field_is_an_error_everywhere() {
    fn objects(value: &Value, place: &str, found: &mut Vec<String>) {
        match value {
            Value::Object(fields) => {
                found.push(place.to_owned());
                for (name, value) in fields {
                    objects(value, &format!("{place}/{name}"), found);
                }
            }
            Value::Array(items) => {
                for (i, value) in items.iter().enumerate() {
                    objects(value, &format!("{place}/{i}"), found);
                }
            }
            _ => {}
        }
    }
    let mut places = Vec::new();
    objects(&serde_json::from_slice(COMPLETE).unwrap(), "", &mut places);
    assert!(places.len() > 80, "{}", places.len());
    for place in places {
        let json = changed(COMPLETE, |json| {
            json.pointer_mut(&place).unwrap()["new"] = json!(1);
        });
        let error = decode(&json);
        assert!(matches!(error, Err(DecodeError::Json { .. })), "{place}");
    }
}

#[test]
fn cut_bytes_are_an_error() {
    for sample in [COMPLETE, SMALL] {
        for len in 0..sample.len() {
            assert!(decode(&sample[..len]).is_err(), "the first {len} bytes");
        }
    }
    assert!(decode(&[SMALL, b"{}"].concat()).is_err());
}

#[test]
fn a_wrong_index_is_an_error() {
    let places = [
        "/process/taskPriority",
        "/process/elements/0/behavior/startEvent/form/key",
        "/process/elements/1/behavior/userTask/assignee",
        "/process/elements/1/behavior/userTask/candidateUsers/1",
        "/process/elements/1/behavior/userTask/candidateGroups/0",
        "/process/elements/1/behavior/userTask/dueDate",
        "/process/elements/1/behavior/userTask/followUpDate",
        "/process/elements/1/behavior/userTask/priority",
        "/process/elements/1/behavior/userTask/form/ref/formId",
        "/process/elements/1/retryTimeCycle",
        "/process/elements/1/io/inputs/0/value/map/0/1/expr",
        "/process/elements/1/io/inputs/0/value/map/1/0/expr",
        "/process/elements/1/io/outputs/0/value/expr",
        "/process/elements/1/defaultFlow",
        "/process/elements/2/behavior/serviceTask/topic",
        "/process/elements/6/behavior/businessRuleTask/external/topic",
        "/process/elements/6/behavior/businessRuleTask/external/priority",
        "/process/elements/8/behavior/userTask/form/ref/binding/version",
        "/process/elements/9/behavior/userTask/form/ref/binding/versionTag",
        "/process/flows/1/condition",
        "/process/flows/1/source",
        "/process/flows/1/target",
        "/process/expressions/1/owner/element",
    ];
    for place in places {
        for index in [json!(1_000), json!(u32::MAX), json!(-1), json!(1.5)] {
            refused(&with(COMPLETE, place, index));
        }
    }
    let name = "/process/elements/1/behavior/userTask/name";
    for index in [json!(1_000), json!(-1), json!(1)] {
        refused(&with(NAMES, name, index));
    }
    for place in ["/process/jobPriority", "/process/elements/1/jobPriority"] {
        // The last one is that of the other place.
        let other = if place.contains("elements") { 0 } else { 1 };
        for index in [json!(1_000), json!(-1), json!(other)] {
            refused(&with(PRIORITIES, place, index));
        }
    }
    // They exist, but belong to another element or flow.
    for (place, index) in [
        ("/process/elements/1/behavior/userTask/assignee", 0),
        ("/process/flows/1/condition", 0),
        ("/process/elements/1/defaultFlow", 0),
        ("/process/expressions/1/owner/element", 3),
    ] {
        refused(&with(COMPLETE, place, json!(index)));
    }
}

/// Else the core would look up the wrong activity.
#[test]
fn an_event_belongs_to_an_activity_in_its_scope() {
    let sample: Value = serde_json::from_slice(BOUNDARY_TIMERS).expect("JSON");
    let ids = sample["process"]["elements"].as_array().expect("elements");
    let place = ids.iter().position(|e| e["id"] == "Late").expect("Late");
    let place = format!("/process/elements/{place}/behavior/boundaryEvent/attachedTo");
    let is_activity = |id: &Value| id == "A" || id == "B";
    for (index, element) in ids.iter().enumerate() {
        let json = with(BOUNDARY_TIMERS, &place, json!(index));
        if is_activity(&element["id"]) {
            assert!(decode(&json).is_ok(), "{element}");
        } else {
            refused(&json);
        }
    }
    for index in [json!(1_000), json!(u32::MAX), json!(-1)] {
        refused(&with(BOUNDARY_TIMERS, &place, index));
    }
    // A flow into an event.
    refused(&changed(BOUNDARY_TIMERS, |json| {
        let late = ids.iter().position(|e| e["id"] == "Late");
        json["process"]["flows"][0]["target"] = json!(late);
    }));
}

/// Older nodes cannot read the new variants, so each of them needs format 8.
#[test]
fn what_sends_a_message_needs_format_8() {
    let external = r#"camunda:type="external" camunda:topic="mail""#;
    for element in [
        format!(r#"<bpmn:sendTask id="M" {external}/>"#),
        format!(
            r#"<bpmn:intermediateThrowEvent id="M"><bpmn:messageEventDefinition {external}/></bpmn:intermediateThrowEvent>"#
        ),
        format!(
            r#"<bpmn:endEvent id="M"><bpmn:messageEventDefinition {external}/></bpmn:endEvent>"#
        ),
    ] {
        let body = format!(r#"<bpmn:startEvent id="S"/>{element}{}"#, flows("S>M"));
        let stored = definition(&body).encode().expect("it can be stored");
        assert_eq!(stored.format, 8, "{element}");
        let error = Definition::decode(7, &stored.json, &options("UTC"));
        assert!(matches!(error, Err(DecodeError::Damaged(_))), "{error:?}");
    }
}

/// Older nodes would leave their instances waiting for ever, so each of them needs format 9.
#[test]
fn what_waits_for_a_message_needs_format_9() {
    let definition_of = r#"<bpmn:messageEventDefinition messageRef="Msg"/>"#;
    for (elements, flow) in [
        (
            r#"<bpmn:receiveTask id="M" messageRef="Msg"/>"#.to_owned(),
            "S>M",
        ),
        (
            format!(
                r#"<bpmn:intermediateCatchEvent id="M">{definition_of}</bpmn:intermediateCatchEvent>"#
            ),
            "S>M",
        ),
        (
            format!(
                r#"<bpmn:userTask id="T"/><bpmn:boundaryEvent id="M" attachedToRef="T">{definition_of}</bpmn:boundaryEvent>"#
            ),
            "S>T",
        ),
    ] {
        let message = r#"<bpmn:message id="Msg" name="paid"/>"#;
        let body = format!(
            r#"{message}<bpmn:startEvent id="S"/>{elements}{}"#,
            flows(flow)
        );
        let stored = definition(&body).encode().expect("it can be stored");
        assert_eq!(stored.format, 9, "{elements}");
        let error = Definition::decode(8, &stored.json, &options("UTC"));
        assert!(matches!(error, Err(DecodeError::Damaged(_))), "{error:?}");
    }
}

/// Otherwise a node without support for them would take their instances one day,
/// because the format would not tell it apart.
#[test]
fn what_the_core_cannot_run_needs_a_higher_format() {
    let place = "/process/elements/10/behavior/gateway";
    for (name, kind) in [
        ("inclusive", GatewayKind::Inclusive),
        ("eventBased", GatewayKind::EventBased),
    ] {
        let error = decode(&with(COMPLETE, place, json!(name))).unwrap_err();
        assert!(matches!(error, DecodeError::NotStorable(_)), "{error:?}");
        assert!(error.to_string().contains("'Exclusive'"), "{error}");

        let mut process = complete();
        process.elements[10].behavior = Behavior::Gateway(kind);
        let (definition, _) = Definition::new(process, &ExprOptions::default()).expect("valid");
        let error = definition.encode().unwrap_err();
        assert!(matches!(error, EncodeError::Unreadable(_)), "{error:?}");
        assert!(error.to_string().contains("'Exclusive'"), "{error}");
    }

    let json = changed(COMPLETE, |json| {
        json["process"]["elements"][1]["parent"] = json!(0);
    });
    let error = decode(&json).unwrap_err();
    assert!(matches!(error, DecodeError::NotStorable(_)), "{error:?}");
    assert!(error.to_string().contains("'Check'"), "{error}");
    let mut process = complete();
    process.elements[1].parent = Some(ElementIdx(0));
    let (definition, _) = Definition::new(process, &ExprOptions::default()).expect("valid");
    assert!(matches!(
        definition.encode(),
        Err(EncodeError::Unreadable(_))
    ));

    // Their names in the format are not decided before #20.
    let json = changed(COMPLETE, |json| {
        let behavior = &mut json["process"]["elements"][6]["behavior"]["businessRuleTask"];
        let topic = behavior["external"]["topic"].take();
        *behavior = json!({"decision": {"decision": topic, "binding": "latest"}});
    });
    let error = decode(&json).unwrap_err();
    assert!(matches!(error, DecodeError::NotStorable(_)), "{error:?}");
    assert!(error.to_string().contains("DMN decision"), "{error}");
}

#[test]
fn an_id_that_exists_twice_is_an_error() {
    for (place, id) in [
        ("/process/elements/2/id", "Start"),
        ("/process/flows/1/id", "f0"),
        ("/process/flows/1/id", "Start"),
        ("/process/elements/2/id", "complete"),
    ] {
        let error = refused(&with(COMPLETE, place, json!(id)));
        assert!(error.contains(&format!("'{id}'")), "{error}");
    }
    let twice = String::from_utf8_lossy(SMALL).replacen("{", r#"{"timeZone":"Z","#, 1);
    assert!(refused(twice.as_bytes()).contains("duplicate field"));
}

#[test]
fn other_mistakes_are_errors() {
    type Is = fn(&DecodeError) -> bool;
    let time_zone: Is = |e| matches!(e, DecodeError::TimeZone(_));
    let json_error: Is = |e| matches!(e, DecodeError::Json { .. });
    let damaged: Is = |e| matches!(e, DecodeError::Damaged(_));
    let no_start: Is = |e| {
        matches!(
            e,
            DecodeError::Definition(DefinitionError::StartEvent { .. })
        )
    };
    for (place, value, is_expected) in [
        ("/timeZone", json!("Europe/Nowhere"), time_zone),
        ("/timeZone", json!(""), time_zone),
        (
            "/process/elements/1/behavior",
            json!("callActivity"),
            json_error,
        ),
        (
            "/process/elements/10/behavior",
            json!({"startEvent": null}),
            json_error,
        ),
        ("/process/elements", json!([]), damaged),
        // Two start events, and none.
        (
            "/process/elements/10/behavior",
            json!({"startEvent": {}}),
            no_start,
        ),
        (
            "/process/elements/0/behavior",
            json!({"endEvent": "none"}),
            no_start,
        ),
        // Only JUEL has a translation.
        ("/process/expressions/2/dialect", json!("feel"), damaged),
    ] {
        let error = decode(&with(COMPLETE, place, value.clone()));
        let fits = error.as_ref().is_err_and(is_expected);
        assert!(fits, "{place} {value}: {error:?}");
    }
}

/// The bytes can come from anywhere, and errors go to logs and clients.
#[test]
fn errors_are_short_and_escaped() {
    let long = format!("a\u{202e}\n{}", "b".repeat(100_000));
    let unknown = changed(SMALL, |json| json["process"][&long] = json!(1));
    let variant = with(SMALL, "/process/elements/1/behavior", json!(long));
    let twice = changed(SMALL, |json| {
        json["process"]["elements"][0]["id"] = json!(long);
        json["process"]["elements"][1]["id"] = json!(long);
    });
    let no_start = changed(SMALL, |json| {
        json["process"]["key"] = json!(long);
        json["process"]["elements"][0]["behavior"] = json!("task");
    });
    let zone = with(SMALL, "/timeZone", json!(long));
    for json in [unknown, variant, twice, no_start, zone] {
        let error = decode(&json).unwrap_err();
        let mut next: Option<&dyn std::error::Error> = Some(&error);
        while let Some(error) = next {
            let text = error.to_string();
            assert!(text.len() < 500, "{} bytes", text.len());
            assert!(!text.contains(['\u{202e}', '\n']), "{text:?}");
            next = error.source();
        }
    }
    // It still says what is wrong and where.
    let error = refused(&with(SMALL, "/process/line", json!("x")));
    assert!(error.contains("expected u32"), "{error}");
    assert!(error.contains("line 1 column"), "{error}");
}

#[test]
fn the_stored_translation_is_used() {
    // The translator makes `user` of it.
    let place = "/process/expressions/0/translation";
    let json = with(SMALL, place, json!("\"stored\""));
    let loaded = decode(&json).expect("it can be read");
    let value = evaluate(&loaded, ExprId(0)).expect("a result");
    assert_eq!(value, Feel::from("stored"));
    assert_eq!(translations(&loaded), [Some("\"stored\"".to_owned())]);
    assert_same_json(&encode(&loaded), &json);

    // It follows the rules of JUEL: in FEEL, this would be `null`.
    let json = with(SMALL, place, json!("1 + \"a\""));
    let result = evaluate(&decode(&json).unwrap(), ExprId(0));
    assert!(matches!(result, Err(ExprError::Failed(_))), "{result:?}");

    // One without a translation gets none, although there could be one now.
    // That was a warning at the deployment, whatever this node would say.
    let json = changed(SMALL, |json| {
        let expression = &mut json["process"]["expressions"][0];
        expression.as_object_mut().unwrap().remove("translation");
    });
    let strict = ExprOptions {
        strict_expressions: true,
        ..ExprOptions::default()
    };
    let (loaded, diagnostics) =
        Definition::decode(STORED_FORMAT, &json, &strict).expect("it can be read");
    assert_eq!(diagnostics, []);
    let result = evaluate(&loaded, ExprId(0));
    assert!(matches!(result, Err(ExprError::NotTranslated)));
    assert_same_json(&encode(&loaded), &json);
}

#[test]
fn the_time_zone_of_the_deployment_is_used() {
    let process = parse(
        r#"<bpmn:startEvent id="S"/><bpmn:userTask id="T" camunda:assignee="= string(today())"/>"#,
    );
    for (zone, day) in [
        ("Z", "2026-01-15"),
        ("+05:30", "2026-01-16"),
        ("Europe/Berlin", "2026-01-16"),
    ] {
        let (definition, _) = Definition::new(process.clone(), &options(zone)).expect("valid");
        let json = encode(&definition);
        for node in ["Z", "-10:00", "Asia/Tokyo"] {
            let (loaded, _) =
                Definition::decode(STORED_FORMAT, &json, &options(node)).expect("readable");
            let value = evaluate(&loaded, ExprId(0)).expect("a result");
            assert_eq!(value, Feel::from(day), "{zone} on {node}");
            assert_eq!(loaded.options().default_zone, options(zone).default_zone);
        }
    }
}

/// The other limits come from the node that loads the definition.
#[test]
fn an_expression_that_no_longer_compiles_fails_when_it_is_evaluated() {
    let model = definition(&format!(
        r#"<bpmn:startEvent id="S"/><bpmn:exclusiveGateway id="G" default="f1"/><bpmn:userTask id="A" camunda:assignee="${{user}}"/><bpmn:userTask id="B" camunda:assignee="= &quot;b&quot;"/>{}<bpmn:sequenceFlow id="f2" sourceRef="G" targetRef="A"><bpmn:conditionExpression>= CONDITION</bpmn:conditionExpression></bpmn:sequenceFlow>"#,
        flows("S>G G>B")
    ).replace("CONDITION", "false"));
    let json = encode(&model);
    // What this version cannot compile, in FEEL and in a translation.
    let broken = |index: usize, field: &str| {
        let place = format!("/process/expressions/{index}/{field}");
        with(&json, &place, json!("no longer +"))
    };

    // Nothing evaluates the assignee of `A`.
    let load =
        |json: &[u8]| Definition::decode(STORED_FORMAT, json, &ExprOptions::default()).unwrap();
    let (loaded, diagnostics) = load(&broken(0, "translation"));
    let found: Vec<_> = diagnostics
        .iter()
        .map(|d| (d.code, d.element_id.as_deref()))
        .collect();
    assert_eq!(found, [(Code::FeelSyntax, Some("A"))]);
    assert!(start(&loaded).is_ok());
    let result = evaluate(&loaded, ExprId(0));
    assert!(matches!(result, Err(ExprError::NotCompiled)));
    // Its translation is not known any more.
    assert!(matches!(loaded.encode(), Err(EncodeError::NotCompiled)));

    let (loaded, diagnostics) = load(&broken(2, "source"));
    assert_eq!(diagnostics.len(), 1);
    let result = start(&loaded);
    assert!(
        matches!(
            &result,
            Err(Cause::Condition {
                error: ExprError::NotCompiled,
                ..
            })
        ),
        "{result:?}"
    );

    // The deployment refuses it.
    let process = loaded.process().clone();
    let error = Definition::new(process, &ExprOptions::default()).unwrap_err();
    assert!(matches!(error, DefinitionError::Expressions(_)));
}

/// All of them were accepted at the deployment, so a node with a smaller total
/// must not run some and refuse others.
#[test]
fn only_the_limits_of_one_expression_count_when_it_is_loaded() {
    let small_total = ExprOptions {
        max_total_source: 1,
        ..ExprOptions::default()
    };
    let (loaded, diagnostics) =
        Definition::decode(STORED_FORMAT, COMPLETE, &small_total).expect("readable");
    assert_eq!(diagnostics, []);
    assert_eq!(encode(&loaded), COMPLETE);
    let error = Definition::new(complete(), &small_total).unwrap_err();
    assert!(matches!(error, DefinitionError::Expressions(_)));

    let mut short = ExprOptions::default();
    short.limits.max_source_len = 3;
    let (loaded, diagnostics) = Definition::decode(STORED_FORMAT, SMALL, &short).expect("readable");
    let found: Vec<_> = diagnostics
        .iter()
        .map(|d| (d.code, d.element_id.as_deref()))
        .collect();
    assert_eq!(found, [(Code::FeelLimit, Some("T"))]);
    let result = evaluate(&loaded, ExprId(0));
    assert!(matches!(result, Err(ExprError::NotCompiled)), "{result:?}");
    assert!(matches!(loaded.encode(), Err(EncodeError::NotCompiled)));
}

/// The same limit on every node, whatever its settings are.
#[test]
fn the_text_of_all_expressions_has_a_fixed_limit() {
    // Literals do not count. FEEL counts once, JUEL with its translation.
    let task = |n: usize, size: usize| {
        let value = "a".repeat(size);
        format!(r#"<bpmn:userTask id="T{n}" camunda:assignee="={value}"/>"#)
    };
    let model = |sizes: &[usize]| {
        let tasks: String = sizes.iter().enumerate().map(|(n, s)| task(n, *s)).collect();
        parse(&format!(r#"<bpmn:startEvent id="S"/>{tasks}"#))
    };
    let options = ExprOptions {
        max_total_source: MAX_STORED_SOURCE,
        ..ExprOptions::default()
    };
    let new = |sizes: &[usize]| Definition::new(model(sizes), &options);
    let most = [64 * 1024 - 2; MAX_STORED_SOURCE / (64 * 1024)];
    // The `=` is not part of the source.
    let rest = MAX_STORED_SOURCE - most.iter().sum::<usize>();
    let mut full = most.to_vec();
    full.push(rest);
    let json = encode(&new(&full).expect("just fits").0);
    let small = ExprOptions {
        max_total_source: 1,
        ..ExprOptions::default()
    };
    assert!(Definition::decode(STORED_FORMAT, &json, &small).is_ok());
    let last = format!("\"{}\"", "a".repeat(rest));
    let longer = format!("\"{}\"", "a".repeat(rest + 1));
    let text = String::from_utf8(json).expect("text");
    assert_eq!(text.matches(&last).count(), 1);
    let error = Definition::decode(
        STORED_FORMAT,
        text.replace(&last, &longer).as_bytes(),
        &options,
    );
    assert!(matches!(error, Err(DecodeError::TooMuchSource)));

    let options = ExprOptions {
        max_total_source: MAX_STORED_SOURCE + 1,
        ..options
    };
    let error = Definition::new(model(&[1]), &options).unwrap_err();
    assert_eq!(
        error,
        DefinitionError::MaxTotalSource(MAX_STORED_SOURCE + 1)
    );
}

/// For the size of the cache (ADR-0063 point 6). `cargo test --release -p
/// agata-engine --test stored_definition -- --ignored --nocapture`.
#[test]
#[ignore = "a measurement"]
fn size_and_time_of_a_normal_and_a_large_model() {
    let mut body = r#"<bpmn:startEvent id="S"/>"#.to_owned();
    let mut last = "S".to_owned();
    for i in 0..1_000 {
        let next = format!("Activity_{i}");
        body += &format!(
            r#"<bpmn:userTask id="{next}" name="Check part {i}" camunda:assignee="${{reviewer}}"><bpmn:extensionElements><camunda:inputOutput><camunda:inputParameter name="amount">${{order.amount}}</camunda:inputParameter></camunda:inputOutput></bpmn:extensionElements></bpmn:userTask><bpmn:sequenceFlow id="Flow_{i}" sourceRef="{last}" targetRef="{next}"/>"#
        );
        last = next;
    }
    for (name, process) in [("order", order()), ("1,000 tasks", parse(&body))] {
        let (definition, _) = Definition::new(process, &ExprOptions::default()).expect("valid");
        let json = encode(&definition);
        let time = |run: &dyn Fn()| {
            let start = std::time::Instant::now();
            (0..100).for_each(|_| run());
            start.elapsed() / 100
        };
        let write = time(&|| drop(encode(&definition)));
        let read = time(&|| drop(decode(&json)));
        println!(
            "{name}: {} bytes, encode {write:?}, decode {read:?}",
            json.len()
        );
    }
}

/// Changes the number at `at`, counted over the whole document.
fn change_number(value: &mut Value, at: &mut usize, new: u32) {
    match value {
        Value::Number(_) => {
            if *at == 0 {
                *value = json!(new);
            }
            *at = at.wrapping_sub(1);
        }
        Value::Array(items) => items.iter_mut().for_each(|v| change_number(v, at, new)),
        Value::Object(fields) => fields.values_mut().for_each(|v| change_number(v, at, new)),
        _ => {}
    }
}

/// Otherwise the tests below would reach less than they seem to.
#[test]
fn the_undamaged_samples_run_to_their_end() {
    assert_eq!(drive(&decode(ORDER).unwrap(), 20).unwrap(), 4);
    assert_eq!(drive(&decode(SMALL).unwrap(), 20).unwrap(), 1);
    assert_eq!(drive(&decode(TIMERS).unwrap(), 20).unwrap(), 3);
    assert_eq!(drive(&decode(BOUNDARY_TIMERS).unwrap(), 20).unwrap(), 4);
}

proptest! {
    #![proptest_config(ProptestConfig { failure_persistence: None, ..ProptestConfig::with_cases(500) })]

    /// Whatever happens to the bytes, loading and starting must not panic.
    #[test]
    fn damaged_bytes_do_no_harm(
        at in any::<prop::sample::Index>(),
        len in 0..4_usize,
        new in prop::collection::vec(prop::sample::select(br#"0123456789"{}[],:-ean\"#.to_vec()), 0..4),
    ) {
        for sample in [
            COMPLETE,
            ORDER,
            SMALL,
            NAMES,
            PRIORITIES,
            TIMERS,
            BOUNDARY_TIMERS,
        ] {
            let mut json = sample.to_vec();
            let at = at.index(json.len());
            let end = (at + len).min(json.len());
            json.splice(at..end, new.iter().copied());
            if let Ok(definition) = decode(&json) {
                let _ = drive(&definition, 20);
            }
        }
    }

    #[test]
    fn a_changed_number_does_no_harm(at in 0..400_usize, new in 0..40_u32) {
        for sample in [
            COMPLETE,
            ORDER,
            SMALL,
            NAMES,
            PRIORITIES,
            TIMERS,
            BOUNDARY_TIMERS,
        ] {
            let json = changed(sample, |json| change_number(json, &mut { at }, new));
            if let Ok(definition) = decode(&json) {
                let _ = drive(&definition, 20);
            }
        }
    }
}
