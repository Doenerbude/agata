//! Extensions shared by all flow nodes: async flags, retries, properties and
//! I/O mappings (plan section 2.8 rule 14, ADR-0023, ADR-0024).

use std::collections::HashMap;
use std::collections::hash_map::Entry;

use roxmltree::{Children, Node};

use super::content::{expression_text, is_bpmn, is_foreign, reject_child};
use super::process::Context;
use super::tasks::{Content, Tc};
use super::{Sink, text_of};
use crate::diagnostics::{Code, quote};
use crate::expr::{Dialect, ExprId, Owner, classify_value};
use crate::ext::{VendorNs, audit_attributes, parse_bool, vendor_attribute};
use crate::model::{
    Async, Behavior, CompiledProcess, ElementIdx, IoMapping, IoParam, MapKey, MappingValue,
};

/// Vendor attributes read by [`compile`]; `async` is the legacy alias of
/// `asyncBefore`.
pub(super) const ASYNC_ATTRS: &[&str] = &[
    "async",
    "asyncBefore",
    "asyncAfter",
    "exclusive",
    "jobPriority",
];

/// Deepest nesting of `list` and `map` in one parameter. The model type is
/// recursive (drop, `Debug`, serde), so the depth must stay small.
const MAX_MAPPING_DEPTH: usize = 32;

/// The extensions of one flow node.
pub(super) struct Extensions {
    pub(super) asynchrony: Async,
    pub(super) retry_time_cycle: Option<ExprId>,
    pub(super) job_priority: Option<ExprId>,
    pub(super) io: IoMapping,
    pub(super) properties: Vec<(String, String)>,
}

/// Reads the extensions of `node`. `audited` is true for elements whose
/// attributes were already audited (tasks and start events).
pub(super) fn compile(
    node: Node<'_, '_>,
    idx: ElementIdx,
    behavior: &Behavior,
    audited: bool,
    ctx: &mut Context<'_>,
    sink: &mut Sink,
    process: &mut CompiledProcess,
) -> Extensions {
    if !audited {
        audit_attributes(node, ASYNC_ATTRS, &[], sink);
    }
    let mut tc = Tc::new(node, Owner::Element(idx), ctx, sink, process);
    let mut out = Extensions {
        asynchrony: tc.asynchrony(),
        retry_time_cycle: None,
        job_priority: tc.value("jobPriority"),
        io: IoMapping::default(),
        properties: Vec::new(),
    };
    let (inputs, outputs) = io_allowed(behavior);
    let (mut retry_seen, mut fox_seen) = (false, false);
    let containers: Vec<_> = node
        .children()
        .filter(|n| n.is_element() && n.tag_name().namespace() == Some(crate::ns::BPMN))
        .filter(|n| n.tag_name().name() == "extensionElements")
        .collect();
    containers.iter().for_each(|c| tc.sink.set_read(*c));
    // As in Camunda 7, the one of `fox:` wins, also if it is empty.
    let has_fox = containers
        .iter()
        .any(|c| c.children().any(is_fox_retry_cycle));
    for child in containers
        .iter()
        .flat_map(|c| c.children().filter(|n| n.is_element()))
    {
        let id = tc.node.attribute("id");
        if is_fox_retry_cycle(child) {
            tc.sink.set_read(child);
            if !std::mem::replace(&mut fox_seen, true) {
                out.retry_time_cycle = tc.retry_time_cycle(child, Some(VendorNs::Camunda));
            } else {
                tc.set_more_than_once(child);
            }
            continue;
        }
        if vendor_of(child).is_none() {
            if !is_foreign(child, &[]) {
                reject_child(tc.sink, id, child);
            }
            continue;
        }
        match child.tag_name().name() {
            "inputOutput" => tc.input_output(child, inputs, outputs, &mut out.io),
            "properties" => tc.properties(child, &mut out.properties),
            "failedJobRetryTimeCycle" => {
                if std::mem::replace(&mut retry_seen, true) {
                    tc.set_more_than_once(child);
                } else if has_fox {
                    tc.sink.warning(
                        Code::IgnoredExtension,
                        format!(
                            "<failedJobRetryTimeCycle> of {}: is ignored, \
                             the one of fox: applies",
                            vendor_of(child).map_or("", VendorNs::prefix)
                        ),
                        id,
                        child.range().start,
                    );
                } else {
                    out.retry_time_cycle = tc.retry_time_cycle(child, vendor_of(child));
                }
            }
            // It turns a failure of the task into a BPMN error, so ignoring it
            // would send the process another way (#145).
            "errorEventDefinition" if is_external_task(tc.node) => tc.sink.error(
                Code::UnsupportedElement,
                "<errorEventDefinition> is not supported (planned: M5)".into(),
                id,
                child.range().start,
            ),
            _ => report_extension(tc.sink, id, child),
        }
    }
    out
}

/// A task with `camunda:type="external"`, the only one on which Camunda 7 reads
/// error definitions.
fn is_external_task(node: Node<'_, '_>) -> bool {
    matches!(
        node.tag_name().name(),
        "serviceTask" | "sendTask" | "businessRuleTask"
    ) && vendor_attribute(node, "type").is_some_and(|(a, _)| a.value().trim() == "external")
}

/// Reads the children of a `messageEventDefinition` at a throw or end event.
/// Camunda 7 reads connectors and error definitions there, and nothing else:
/// whether it has a connector, which is an error as error definitions are.
pub(super) fn message_definition(
    sink: &mut Sink,
    id: Option<&str>,
    definition: Node<'_, '_>,
) -> bool {
    let mut connector = false;
    let external =
        vendor_attribute(definition, "type").is_some_and(|(a, _)| a.value().trim() == "external");
    for container in definition.children().filter(|n| n.is_element()) {
        if !is_bpmn(container, "extensionElements") {
            let skipped = is_bpmn(container, "documentation") || is_bpmn(container, "operationRef");
            if !skipped && !is_foreign(container, &[]) {
                reject_child(sink, id, container);
            }
            continue;
        }
        sink.set_read(container);
        for child in container.children().filter(|n| n.is_element()) {
            if vendor_of(child).is_none() {
                if !is_foreign(child, &[]) {
                    reject_child(sink, id, child);
                }
                continue;
            }
            let at = child.range().start;
            match child.tag_name().name() {
                name @ ("inputOutput" | "properties" | "failedJobRetryTimeCycle") => sink.warning(
                    Code::IgnoredExtension,
                    format!("<{name}> is read only at the event, not at its definition"),
                    id,
                    at,
                ),
                "errorEventDefinition" if external => sink.error(
                    Code::UnsupportedElement,
                    "<errorEventDefinition> is not supported (planned: M5)".into(),
                    id,
                    at,
                ),
                name => {
                    connector |= name == "connector";
                    report_extension(sink, id, child);
                }
            }
        }
    }
    connector
}

/// Reports what is in the `extensionElements` of a sequence flow or its
/// condition. The engine reads nothing there; `properties` are data for other
/// tools.
pub(super) fn report_unread(sink: &mut Sink, id: Option<&str>, container: Node<'_, '_>) {
    sink.set_read(container);
    for child in container.children().filter(|n| n.is_element()) {
        if vendor_of(child).is_none() {
            if !is_foreign(child, &[]) {
                reject_child(sink, id, child);
            }
        } else if child.tag_name().name() != "properties" {
            report_extension(sink, id, child);
        }
    }
}

/// Whether Agata or Camunda 7 knows a vendor element with this name.
pub(super) fn is_known_extension(name: &str) -> bool {
    matches!(
        name,
        "inputOutput"
            | "failedJobRetryTimeCycle"
            | "connector"
            | "script"
            | "formData"
            | "taskListener"
            | "executionListener"
            | "field"
            | "errorEventDefinition"
    )
}

/// Reports a vendor extension that is not read (ADR-0024 point 4).
fn report_extension(sink: &mut Sink, id: Option<&str>, node: Node<'_, '_>) {
    let name = quote(node.tag_name().name());
    let at = node.range().start;
    match node.tag_name().name() {
        "connector" | "script" => sink.error(
            Code::UnsupportedElement,
            format!("<{name}> is not supported"),
            id,
            at,
        ),
        "formData" | "taskListener" | "executionListener" | "field" | "errorEventDefinition" => {
            sink.warning(
                Code::IgnoredExtension,
                format!("<{name}> is not executed and is ignored"),
                id,
                at,
            );
        }
        _ => sink.warning(
            Code::UnknownExtension,
            format!("<{name}> is unknown and is ignored"),
            id,
            at,
        ),
    }
}

/// Which I/O parameters an element allows: (input, output).
fn io_allowed(behavior: &Behavior) -> (bool, bool) {
    match behavior {
        Behavior::StartEvent(_) | Behavior::BoundaryEvent(_) | Behavior::Gateway(_) => {
            (false, false)
        }
        Behavior::EndEvent(_) => (true, false),
        _ => (true, true),
    }
}

fn vendor_of(node: Node<'_, '_>) -> Option<VendorNs> {
    node.tag_name().namespace().and_then(VendorNs::from_uri)
}

/// The one element of the older namespace `fox:` that Camunda 7 reads.
pub(super) fn is_fox_retry_cycle(node: Node<'_, '_>) -> bool {
    node.tag_name().namespace() == Some(crate::ns::FOX)
        && node.tag_name().name() == "failedJobRetryTimeCycle"
}

/// An open `list` or `map` while its items are read.
struct Frame<'a, 'i> {
    children: Children<'a, 'i>,
    list: bool,
    items: Vec<MappingValue>,
    entries: Vec<(MapKey, MappingValue)>,
    /// The key of the entry being read, with its text in the document.
    key: Option<(&'a str, MapKey)>,
    /// Where `entries` has the key with a text.
    positions: HashMap<&'a str, usize>,
    /// Offset of the container, for diagnostics.
    at: usize,
}

impl<'a, 'i> Frame<'a, 'i> {
    fn new(container: Node<'a, 'i>, list: bool) -> Self {
        Self {
            children: container.children(),
            list,
            items: Vec::new(),
            entries: Vec::new(),
            key: None,
            positions: HashMap::new(),
            at: container.range().start,
        }
    }

    fn accept(&mut self, value: MappingValue) {
        if self.list {
            self.items.push(value);
        } else {
            let Some((text, key)) = self.key.take() else {
                return;
            };
            match self.positions.entry(text) {
                // The last entry wins. The expressions of the earlier one stay
                // in the table, so their problems are reported.
                Entry::Occupied(at) => self.entries[*at.get()] = (key, value),
                Entry::Vacant(at) => {
                    at.insert(self.entries.len());
                    self.entries.push((key, value));
                }
            }
        }
    }

    fn finish(self) -> MappingValue {
        if self.list {
            MappingValue::List(self.items)
        } else {
            MappingValue::Map(self.entries)
        }
    }

    fn next_child(&mut self) -> Option<Node<'a, 'i>> {
        self.children.find(|n| n.is_element())
    }
}

/// The next step of reading a value: a finished value or an opened container.
enum Step<'a, 'i> {
    Value(MappingValue),
    Open(Frame<'a, 'i>),
}

impl<'a, 'i> Tc<'a, 'i, '_, '_> {
    fn retry_time_cycle(&mut self, node: Node<'_, '_>, vendor: Option<VendorNs>) -> Option<ExprId> {
        let id = self.node.attribute("id");
        let (text, base) = expression_text(self.sink, id, node);
        let base = base.unwrap_or_else(|| node.range().start);
        self.classify(
            Content::FreeText,
            "failedJobRetryTimeCycle",
            &text,
            base,
            vendor,
        )
    }

    // Camunda 7 refuses the model too (`Element.elementNS`).
    fn set_more_than_once(&mut self, node: Node<'_, '_>) {
        self.error_at(
            Code::ConflictingExtension,
            "<failedJobRetryTimeCycle> is set more than once".into(),
            node.range().start,
        );
    }

    /// `asyncBefore`, `asyncAfter`, `exclusive` and the legacy `async`.
    fn asynchrony(&mut self) -> Async {
        let flag = |tc: &mut Self, name: &str| -> Option<bool> {
            let (attr, _) = vendor_attribute(tc.node, name)?;
            let parsed = parse_bool(attr.value(), true);
            if parsed.is_none() {
                tc.error_at(
                    Code::InvalidAttribute,
                    format!("attribute '{}' must be a boolean", quote(name)),
                    attr.range_value().start,
                );
            }
            parsed
        };
        let legacy = flag(self, "async").unwrap_or(false);
        Async {
            before: flag(self, "asyncBefore").unwrap_or(false) || legacy,
            after: flag(self, "asyncAfter").unwrap_or(false),
            exclusive: flag(self, "exclusive").unwrap_or(true),
        }
    }

    /// Warns about an unknown element in an extension, unless another tool
    /// wrote it.
    fn skipped(&mut self, node: Node<'a, 'i>) {
        if is_foreign(node, &[]) {
            return;
        }
        let name = quote(node.tag_name().name());
        let message = if vendor_of(node).is_some() {
            format!("<{name}> is unknown and is ignored")
        } else {
            format!("<{name}> lacks the vendor namespace, such as camunda:, and is ignored")
        };
        self.warning(Code::UnknownExtension, message, node.range().start);
    }

    /// `camunda:properties`: the properties in document order.
    fn properties(&mut self, node: Node<'a, 'i>, out: &mut Vec<(String, String)>) {
        for property in node.children().filter(|n| n.is_element()) {
            let at = property.range().start;
            if vendor_of(property).is_none() || property.tag_name().name() != "property" {
                self.skipped(property);
                continue;
            }
            let name = property
                .attribute("name")
                .map(str::trim)
                .unwrap_or_default();
            if name.is_empty() {
                self.error_at(Code::MissingAttribute, "a property needs a name".into(), at);
                continue;
            }
            if name.len() > self.ctx.limits.max_name_len {
                let max = self.ctx.limits.max_name_len;
                self.error_at(
                    Code::ValueTooLong,
                    format!("a property name is longer than {max} bytes"),
                    at,
                );
                continue;
            }
            self.check_identifier("a property name", name, at);
            let value = property.attribute("value").unwrap_or_default();
            out.push((name.to_owned(), value.to_owned()));
        }
    }

    /// `camunda:inputOutput` (rule 14). A kind the element does not allow is
    /// reported once and skipped.
    fn input_output(
        &mut self,
        node: Node<'a, 'i>,
        inputs: bool,
        outputs: bool,
        out: &mut IoMapping,
    ) {
        let mut reported = (false, false);
        for param in node.children().filter(|n| n.is_element()) {
            // Without the vendor namespace, Camunda 7 skips a parameter too.
            let name = param.tag_name().name();
            let known = if vendor_of(param).is_some() { name } else { "" };
            let (allowed, reported, kind) = match known {
                "inputParameter" => (inputs, &mut reported.0, "input"),
                "outputParameter" => (outputs, &mut reported.1, "output"),
                _ => {
                    self.skipped(param);
                    continue;
                }
            };
            if !allowed {
                if !*reported {
                    *reported = true;
                    self.error_at(
                        Code::InvalidIoMapping,
                        format!("this element does not allow {kind} parameters"),
                        param.range().start,
                    );
                }
                continue;
            }
            let Some(io) = self.io_param(param) else {
                continue;
            };
            if kind == "input" {
                out.inputs.push(io);
            } else {
                out.outputs.push(io);
            }
        }
    }

    fn io_param(&mut self, param: Node<'a, 'i>) -> Option<IoParam> {
        let at = param.range().start;
        let name = param.attribute("name").map(str::trim).unwrap_or_default();
        if name.is_empty() {
            self.error_at(
                Code::InvalidIoMapping,
                "a parameter needs a non-empty name".into(),
                at,
            );
            return None;
        }
        let max = self.ctx.limits.max_name_len;
        if name.len() > max {
            self.error_at(
                Code::ValueTooLong,
                format!("a parameter name is longer than {max} bytes"),
                at,
            );
            return None;
        }
        self.check_identifier("a parameter name", name, at);
        Some(IoParam {
            name: name.to_owned(),
            value: self.mapping_value(param),
        })
    }

    /// Reads the value of a parameter. Lists and maps are read with an
    /// explicit stack on the heap, so deep nesting cannot exhaust the thread
    /// stack; the pre-scan limit `max_depth` bounds the work.
    fn mapping_value(&mut self, param: Node<'a, 'i>) -> MappingValue {
        let mut stack: Vec<Frame<'a, 'i>> = Vec::new();
        let mut step = self.content(param);
        loop {
            match step {
                Step::Open(frame) if stack.len() >= MAX_MAPPING_DEPTH => {
                    self.error_at(
                        Code::LimitDepth,
                        format!("lists and maps are nested deeper than {MAX_MAPPING_DEPTH} levels"),
                        frame.at,
                    );
                    // Skip the subtree: the whole parameter is invalid.
                    if let Some(top) = stack.last_mut() {
                        top.accept(MappingValue::Null);
                    }
                }
                Step::Open(frame) => stack.push(frame),
                Step::Value(value) => match stack.last_mut() {
                    None => return value,
                    Some(top) => top.accept(value),
                },
            }
            step = loop {
                let Some(top) = stack.last_mut() else {
                    return MappingValue::Null;
                };
                if let Some(next) = self.next_step(top) {
                    break next;
                }
                let done = stack.pop().map_or(MappingValue::Null, Frame::finish);
                match stack.last_mut() {
                    None => return done,
                    Some(parent) => parent.accept(done),
                }
            };
        }
    }

    /// The next item of an open container, `None` when it is exhausted.
    fn next_step(&mut self, frame: &mut Frame<'a, 'i>) -> Option<Step<'a, 'i>> {
        loop {
            let child = frame.next_child()?;
            if frame.list {
                return Some(self.item(child));
            }
            let name = child.tag_name().name();
            if name != "entry" || vendor_of(child).is_none() {
                self.error_at(
                    Code::InvalidIoMapping,
                    format!("<{}> is not allowed in a map", quote(name)),
                    child.range().start,
                );
                continue;
            }
            let Some(key) = self.map_key(child, &frame.positions) else {
                continue;
            };
            frame.key = Some(key);
            return Some(self.content(child));
        }
    }

    /// The key of a map entry, a value field (ADR-0023), with its text. `None`
    /// if an error was reported. A text that `seen` has is a warning: it gives
    /// the same key again, also as an expression, and Camunda 7 compares the
    /// texts too, before it evaluates anything.
    fn map_key(
        &mut self,
        entry: Node<'a, 'i>,
        seen: &HashMap<&'a str, usize>,
    ) -> Option<(&'a str, MapKey)> {
        const FIELD: &str = "a map key";

        let (text, at) = entry
            .attribute_node("key")
            .map_or(("", entry.range().start), |attr| {
                (attr.value(), attr.range_value().start)
            });
        let vendor = vendor_of(entry);
        let key = match classify_value(text, vendor, self.ctx.limits.max_expr_len) {
            Ok(None) => {
                self.error_at(Code::InvalidIoMapping, "a map entry needs a key".into(), at);
                return None;
            }
            // Not `classify`, which trims a literal.
            Ok(Some(c)) if c.dialect == Dialect::Literal => {
                let max = self.ctx.limits.max_name_len;
                if text.len() > max {
                    self.error_at(
                        Code::ValueTooLong,
                        format!("{FIELD} is longer than {max} bytes"),
                        at,
                    );
                    return None;
                }
                self.check_identifier(FIELD, text, at);
                MapKey::Literal(text.to_owned())
            }
            _ => MapKey::Expr(self.classify(Content::Identifier, FIELD, text, at, vendor)?),
        };
        if seen.contains_key(text) {
            self.warning(
                Code::DuplicateMapKey,
                format!(
                    "a map has the key '{}' twice; the last entry is used",
                    quote(text)
                ),
                at,
            );
        }
        Some((text, key))
    }

    /// An item of a list: `value`, or a nested `list`, `map` or `script`.
    fn item(&mut self, item: Node<'a, 'i>) -> Step<'a, 'i> {
        match item.tag_name().name() {
            "value" if vendor_of(item).is_some() => self.content(item),
            _ => self.container(item),
        }
    }

    /// The content of a parameter, `value` or `entry`: text, or one nested
    /// `list`, `map` or `script`.
    fn content(&mut self, node: Node<'a, 'i>) -> Step<'a, 'i> {
        let mut nested = node.children().filter(|n| n.is_element());
        let Some(first) = nested.next() else {
            let (text, base) = text_of(node);
            let base = base.unwrap_or_else(|| node.range().start);
            let value = self
                .classify(
                    Content::FreeText,
                    "a parameter value",
                    &text,
                    base,
                    vendor_of(node),
                )
                .map_or(MappingValue::Null, MappingValue::Expr);
            return Step::Value(value);
        };
        if nested.next().is_some() {
            self.error_at(
                Code::InvalidIoMapping,
                "a value has more than one nested element".into(),
                node.range().start,
            );
        }
        if !text_of(node).0.trim().is_empty() {
            self.error_at(
                Code::InvalidIoMapping,
                "a value has both text and a nested element".into(),
                node.range().start,
            );
        }
        self.container(first)
    }

    /// Opens a `list` or `map`; anything else is an error.
    fn container(&mut self, node: Node<'a, 'i>) -> Step<'a, 'i> {
        let name = node.tag_name().name();
        // Every other element is an error, also one of another tool.
        let known = if vendor_of(node).is_some() { name } else { "" };
        if matches!(known, "list" | "map") {
            // Camunda 7 reads only the elements.
            let (text, at) = text_of(node);
            if !text.is_empty() {
                self.warning(
                    Code::InvalidIoMapping,
                    format!("text in <{name}> is ignored"),
                    at.unwrap_or_else(|| node.range().start),
                );
            }
        }
        match known {
            "list" => Step::Open(Frame::new(node, true)),
            "map" => Step::Open(Frame::new(node, false)),
            "script" => {
                self.error_at(
                    Code::UnsupportedElement,
                    "<script> is not supported".into(),
                    node.range().start,
                );
                Step::Value(MappingValue::Null)
            }
            _ => {
                self.error_at(
                    Code::InvalidIoMapping,
                    format!("<{}> is not allowed here", quote(name)),
                    node.range().start,
                );
                Step::Value(MappingValue::Null)
            }
        }
    }
}
