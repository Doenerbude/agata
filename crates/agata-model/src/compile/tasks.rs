//! Tasks and start events (plan section 2.8 rules 12-13, ADR-0023, ADR-0025).
//!
//! Errors never abort a task: every problem is reported, and the element is
//! then compiled as a plain task so that its flows still resolve. The result
//! is an error either way, so that placeholder is never exposed.

use roxmltree::{Attribute, Node};

use super::extensions::ASYNC_ATTRS;
use super::process::{Context, NewExpression, add_expression};
use super::{Sink, check_identifier};
use crate::diagnostics::{Code, quote};
use crate::expr::{Dialect, ExprId, Owner, classify_value, split_list};
use crate::ext::{VendorNs, audit_attributes, vendor_attribute};
use crate::model::{
    Behavior, Binding, BusinessRule, CompiledProcess, DecisionRefDef, ElementIdx, ExternalTaskDef,
    FormDef, MapDecisionResult, StartEventDef, TopicOrigin, UserTaskDef,
};
use crate::ns;
use crate::options::JavaDelegatePolicy;

const SERVICE_ATTRS: &[&str] = &[
    "resultVariable",
    "type",
    "topic",
    "taskPriority",
    "class",
    "delegateExpression",
    "expression",
];

const DECISION_ATTRS: &[&str] = &[
    "decisionRef",
    "decisionRefBinding",
    "decisionRefVersion",
    "decisionRefVersionTag",
    "decisionRefTenantId",
    "mapDecisionResult",
];

const FORM_ATTRS: &[&str] = &["formKey", "formRef", "formRefBinding", "formRefVersion"];

const USER_ATTRS: &[&str] = &[
    "assignee",
    "candidateUsers",
    "candidateGroups",
    "dueDate",
    "followUpDate",
    "priority",
];

/// Everything that is not executed on a task or start event.
const IGNORED_ATTRS: &[&str] = &["jobPriority"];

/// What a value field holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Content {
    /// A literal is an identifier and must not have unsafe characters.
    Identifier,
    /// Any characters are allowed.
    FreeText,
}

/// Compiles one element; shared with `extensions.rs`.
pub(super) struct Tc<'a, 'i, 'c, 'l> {
    pub(super) node: Node<'a, 'i>,
    pub(super) idx: ElementIdx,
    pub(super) ctx: &'c mut Context<'l>,
    pub(super) sink: &'c mut Sink,
    pub(super) process: &'c mut CompiledProcess,
    pub(super) ok: bool,
}

impl<'a, 'i> Tc<'a, 'i, '_, '_> {
    pub(super) fn id(&self) -> &'a str {
        self.node.attribute("id").unwrap_or_default()
    }

    pub(super) fn at(&self) -> usize {
        self.node.range().start
    }

    fn error(&mut self, code: Code, message: String) {
        self.error_at(code, message, self.at());
    }

    pub(super) fn error_at(&mut self, code: Code, message: String, at: usize) {
        self.ok = false;
        self.sink.error(code, message, Some(self.id()), at);
    }

    pub(super) fn warning(&mut self, code: Code, message: String, at: usize) {
        self.sink.warning(code, message, Some(self.id()), at);
    }

    /// [`check_identifier`] for this element.
    pub(super) fn check_identifier(&mut self, field: &str, value: &str, at: usize) -> bool {
        let safe = check_identifier(self.sink, self.node.attribute("id"), field, value, at);
        self.ok &= safe;
        safe
    }

    /// Adds an expression owned by this element, enforcing `max_expressions`.
    fn push_expr(&mut self, dialect: Dialect, source: &str, offset: usize) -> Option<ExprId> {
        let at = self.at();
        let id = add_expression(
            self.ctx,
            self.sink,
            self.process,
            NewExpression {
                owner: Owner::Element(self.idx),
                element_id: self.node.attribute("id"),
                at,
                dialect,
                source,
                offset,
            },
        );
        if id.is_none() {
            self.ok = false;
        }
        id
    }

    /// Classifies `text` (starting at byte `base` of the document) as a value
    /// field (ADR-0023). `name` is only used in messages.
    pub(super) fn classify(
        &mut self,
        content: Content,
        name: &str,
        text: &str,
        base: usize,
        vendor: Option<VendorNs>,
    ) -> Option<ExprId> {
        let c = match classify_value(text, vendor, self.ctx.limits.max_expr_len) {
            Ok(None) => return None,
            Ok(Some(c)) => c,
            Err(code) => {
                let max = self.ctx.limits.max_expr_len;
                self.error_at(code, format!("{name} is longer than {max} bytes"), base);
                return None;
            }
        };
        if c.ambiguous_feel_prefix {
            self.warning(
                Code::AmbiguousFeelPrefix,
                format!("{name} starts with '=': FEEL in Agata, a literal in Camunda 7"),
                base,
            );
        }
        let (mut source, mut skip) = (c.source, c.skip);
        if c.dialect == Dialect::Literal {
            let lead = source.len() - source.trim_start().len();
            source = source.trim();
            skip += lead;
            let max = self.ctx.limits.max_name_len;
            if source.len() > max {
                self.error_at(
                    Code::ValueTooLong,
                    format!("{name} is longer than {max} bytes"),
                    base,
                );
                return None;
            }
            if content == Content::Identifier {
                // The error fails the document; compiling on avoids follow-up errors.
                self.check_identifier(name, source, base + skip);
            }
        }
        self.push_expr(c.dialect, source, base + skip)
    }

    /// A vendor attribute that is a value field (literal or expression).
    fn value(&mut self, name: &str) -> Option<ExprId> {
        let (attr, vendor) = vendor_attribute(self.node, name)?;
        self.classify(
            Content::Identifier,
            &format!("attribute '{name}'"),
            attr.value(),
            attr.range_value().start,
            Some(vendor),
        )
    }

    /// A vendor attribute that is never an expression (ADR-0023).
    fn literal(&mut self, name: &str) -> Option<String> {
        let (attr, _) = vendor_attribute(self.node, name)?;
        let value = attr.value().trim();
        if value.is_empty() {
            return None;
        }
        let max = self.ctx.limits.max_name_len;
        if value.len() > max {
            self.error_at(
                Code::ValueTooLong,
                format!("attribute '{name}' is longer than {max} bytes"),
                attr.range_value().start,
            );
            return None;
        }
        self.check_identifier(
            &format!("attribute '{name}'"),
            value,
            attr.range_value().start,
        );
        Some(value.to_owned())
    }

    /// The non-empty, trimmed value of a vendor attribute with its position.
    fn present(&self, name: &str) -> Option<Attribute<'a, 'i>> {
        let (attr, _) = vendor_attribute(self.node, name)?;
        (!attr.value().trim().is_empty()).then_some(attr)
    }

    /// Reports vendor attributes outside `known`. Extension children are
    /// classified by `extensions::compile`.
    fn audit(&mut self, known: &[&[&str]]) {
        let known: Vec<&str> = known.iter().flat_map(|k| k.iter().copied()).collect();
        audit_attributes(self.node, &known, IGNORED_ATTRS, self.sink);
    }

    /// `camunda:type`, `class`, `delegateExpression` or `expression`
    /// (rule 12, ADR-0025). `None` if none is set or the choice is invalid.
    fn external_task(&mut self, others: usize) -> Option<ExternalTaskDef> {
        let mut found: Vec<(&str, Attribute<'a, 'i>)> = Vec::new();
        for name in ["type", "class", "delegateExpression", "expression"] {
            if let Some(attr) = self.present(name) {
                found.push((name, attr));
            }
        }
        if let Some(&("type", attr)) = found.first() {
            if attr.value().trim() != "external" {
                let value = attr.value().trim().to_owned();
                self.error_at(
                    Code::InvalidAttribute,
                    format!(
                        "camunda:type '{}' is not supported; only 'external' is",
                        quote(&value)
                    ),
                    attr.range().start,
                );
                return None;
            }
        }
        if found.len() + others > 1 {
            self.error(
                Code::InvalidAttribute,
                "the task has more than one implementation".into(),
            );
            return None;
        }
        let Some(&(name, attr)) = found.first() else {
            if others == 0 {
                self.error(
                    Code::ServiceTaskWithoutImplementation,
                    "the task has no implementation (camunda:type=\"external\" with camunda:topic, class, delegateExpression, expression or decisionRef)"
                        .into(),
                );
            }
            return None;
        };
        let priority = self.value("taskPriority");
        let (topic, origin) = if name == "type" {
            let Some(topic) = self.value("topic") else {
                self.error(
                    Code::MissingAttribute,
                    "camunda:type=\"external\" needs a camunda:topic".into(),
                );
                return None;
            };
            (topic, TopicOrigin::External)
        } else {
            let (origin, topic) = delegate_topic(name, attr.value().trim());
            if self.ctx.java_delegates == JavaDelegatePolicy::Reject {
                self.error_at(
                    Code::JavaDelegateRejected,
                    format!("camunda:{name} is not supported under the 'reject' policy"),
                    attr.range().start,
                );
                return None;
            }
            let field = format!("the topic derived from camunda:{name}");
            if !self.check_identifier(&field, topic, attr.range().start) {
                return None;
            }
            let max = self.ctx.limits.max_name_len;
            if topic.len() > max {
                self.error_at(
                    Code::ValueTooLong,
                    format!("the derived topic is longer than {max} bytes"),
                    attr.range().start,
                );
                return None;
            }
            self.warning(
                Code::JavaDelegateAsExternalTask,
                format!(
                    "camunda:{name} becomes an external task with the topic '{}'",
                    quote(topic)
                ),
                attr.range().start,
            );
            let lead = attr.value().len() - attr.value().trim_start().len();
            let topic = self.push_expr(Dialect::Literal, topic, attr.range_value().start + lead)?;
            (topic, origin)
        };
        Some(ExternalTaskDef {
            topic,
            origin,
            priority,
        })
    }

    /// The enum attribute `name` (`None` if absent). An unknown value is an
    /// `invalid-attribute` error.
    fn choice(&mut self, name: &str, allowed: &[&'static str]) -> Option<&'static str> {
        let (attr, _) = vendor_attribute(self.node, name)?;
        let value = attr.value().trim();
        if value.is_empty() {
            return None;
        }
        let found = allowed.iter().find(|a| **a == value).copied();
        if found.is_none() {
            self.error_at(
                Code::InvalidAttribute,
                format!("attribute '{name}' must be one of {}", allowed.join(", ")),
                attr.range_value().start,
            );
        }
        found
    }

    /// A `*Binding` attribute with its version attributes (rule 13).
    fn binding(&mut self, binding: &str, version: &str, version_tag: Option<&str>) -> Binding {
        let allowed: &[&'static str] = if version_tag.is_some() {
            &["latest", "deployment", "version", "versionTag"]
        } else {
            &["latest", "deployment", "version"]
        };
        match self.choice(binding, allowed) {
            None | Some("latest") => Binding::Latest,
            Some("deployment") => Binding::Deployment,
            Some(kind) => {
                let attr = if kind == "version" {
                    version
                } else {
                    version_tag.unwrap_or(version)
                };
                match self.value(attr) {
                    Some(v) if kind == "version" => Binding::Version(v),
                    Some(v) => Binding::VersionTag(v),
                    None => {
                        self.error(
                            Code::MissingAttribute,
                            format!("{binding}=\"{kind}\" needs {attr}"),
                        );
                        Binding::Latest
                    }
                }
            }
        }
    }

    /// `formKey` or `formRef` with its binding (rule 13).
    fn form(&mut self) -> Option<FormDef> {
        let key = self.present("formKey").is_some();
        let form_ref = self.present("formRef").is_some();
        if key && form_ref {
            self.error(
                Code::ConflictingFormDefinition,
                "camunda:formKey and camunda:formRef are both set".into(),
            );
            return None;
        }
        if key {
            return self.value("formKey").map(FormDef::Key);
        }
        if form_ref {
            let form_id = self.value("formRef")?;
            let binding = self.binding("formRefBinding", "formRefVersion", None);
            return Some(FormDef::Ref { form_id, binding });
        }
        None
    }

    /// Splits `text` into list items and classifies each one.
    fn list(
        &mut self,
        name: &str,
        text: &str,
        base: usize,
        vendor: Option<VendorNs>,
    ) -> Vec<ExprId> {
        let items = match split_list(text, self.ctx.limits.max_list_items) {
            Ok(items) => items,
            Err(code) => {
                let max = self.ctx.limits.max_list_items;
                self.error_at(code, format!("{name} has more than {max} items"), base);
                return Vec::new();
            }
        };
        items
            .into_iter()
            .filter_map(|(item, at)| {
                self.classify(Content::Identifier, name, item, base + at, vendor)
            })
            .collect()
    }

    fn list_attr(&mut self, name: &str) -> Vec<ExprId> {
        let Some((attr, vendor)) = vendor_attribute(self.node, name) else {
            return Vec::new();
        };
        self.list(
            &format!("attribute '{name}'"),
            attr.value(),
            attr.range_value().start,
            Some(vendor),
        )
    }

    /// The text of the first `formalExpression` below a `humanPerformer` or
    /// `potentialOwner`, with the offset where it starts.
    fn performer_text(performer: Node<'a, 'i>) -> (String, usize) {
        let expression = performer
            .descendants()
            .find(|n| n.is_element() && is_bpmn(*n, "formalExpression"));
        let mut text = String::new();
        let mut start = None;
        for t in expression
            .iter()
            .flat_map(|e| e.children().filter(|n| n.is_text()))
        {
            start.get_or_insert(t.range().start);
            text.push_str(t.text().unwrap_or_default());
        }
        (text, start.unwrap_or_else(|| performer.range().start))
    }

    fn user_task(&mut self) -> UserTaskDef {
        let mut def = UserTaskDef {
            assignee: self.value("assignee"),
            candidate_users: self.list_attr("candidateUsers"),
            candidate_groups: self.list_attr("candidateGroups"),
            due_date: self.value("dueDate"),
            follow_up_date: self.value("followUpDate"),
            priority: self.value("priority"),
            form: self.form(),
        };
        let mut assignee_set = self.present("assignee").is_some();
        let children: Vec<Node<'a, 'i>> = self.node.children().filter(|n| n.is_element()).collect();
        for child in children {
            if is_bpmn(child, "humanPerformer") {
                if assignee_set {
                    self.error_at(
                        Code::ConflictingAssignment,
                        "the task has more than one assignee (humanPerformer or camunda:assignee)"
                            .into(),
                        child.range().start,
                    );
                    continue;
                }
                assignee_set = true;
                let (text, base) = Self::performer_text(child);
                def.assignee =
                    self.classify(Content::Identifier, "humanPerformer", &text, base, None);
            } else if is_bpmn(child, "potentialOwner") {
                let (text, base) = Self::performer_text(child);
                let items = match split_list(&text, self.ctx.limits.max_list_items) {
                    Ok(items) => items,
                    Err(code) => {
                        self.error_at(code, "potentialOwner has too many items".into(), base);
                        continue;
                    }
                };
                for (item, at) in items {
                    let (users, inner, shift) = owner_item(item);
                    if let Some(id) = self.classify(
                        Content::Identifier,
                        "potentialOwner",
                        inner,
                        base + at + shift,
                        None,
                    ) {
                        if users {
                            def.candidate_users.push(id);
                        } else {
                            def.candidate_groups.push(id);
                        }
                    }
                }
            }
        }
        // ADR-0024, NFR-15: the limit applies to each field as a whole, so the
        // attributes and `potentialOwner` elements are counted together here.
        let max = self.ctx.limits.max_list_items;
        for (field, count) in [
            ("candidate users", def.candidate_users.len()),
            ("candidate groups", def.candidate_groups.len()),
        ] {
            if count > max {
                self.error_at(
                    Code::ValueTooLong,
                    format!(
                        "{field} have more than {max} entries across candidate attributes and potentialOwner elements"
                    ),
                    self.node.range().start,
                );
            }
        }
        def
    }

    fn warn_result_variable(&mut self) {
        if let Some(attr) = self.present("resultVariable") {
            self.warning(
                Code::IgnoredExtension,
                "attribute 'resultVariable' is not used by external tasks and is ignored".into(),
                attr.range().start,
            );
        }
    }

    fn business_rule(&mut self) -> Option<BusinessRule> {
        let decision = self.present("decisionRef").is_some();
        if !decision {
            self.warn_result_variable();
            let task = self.external_task(0)?;
            return Some(BusinessRule::External(task));
        }
        // Reports a second implementation; `decisionRef` itself is one.
        self.external_task(1);
        let decision = self.value("decisionRef")?;
        let binding = self.binding(
            "decisionRefBinding",
            "decisionRefVersion",
            Some("decisionRefVersionTag"),
        );
        let tenant_id = self.value("decisionRefTenantId");
        let result_variable = self.literal("resultVariable");
        let map_result = match self.choice(
            "mapDecisionResult",
            &[
                "singleEntry",
                "singleResult",
                "collectEntries",
                "resultList",
            ],
        ) {
            Some("singleEntry") => MapDecisionResult::SingleEntry,
            Some("singleResult") => MapDecisionResult::SingleResult,
            Some("collectEntries") => MapDecisionResult::CollectEntries,
            _ => MapDecisionResult::ResultList,
        };
        Some(BusinessRule::Decision(DecisionRefDef {
            decision,
            binding,
            tenant_id,
            result_variable,
            map_result,
        }))
    }
}

/// One `potentialOwner` item: (is a user, the user or group, its offset in the
/// item). `user(x)` is a user; `group(x)` and a plain item are groups.
fn owner_item(item: &str) -> (bool, &str, usize) {
    for (prefix, users) in [("user(", true), ("group(", false)] {
        if let Some(inner) = item.strip_prefix(prefix).and_then(|i| i.strip_suffix(')')) {
            return (users, inner, prefix.len());
        }
    }
    (false, item, 0)
}

/// The topic of a Java delegate (ADR-0025).
fn delegate_topic<'t>(attribute: &str, value: &'t str) -> (TopicOrigin, &'t str) {
    match attribute {
        "class" => (TopicOrigin::JavaClass, value),
        "delegateExpression" => {
            let bean = value
                .strip_prefix("${")
                .or_else(|| value.strip_prefix("#{"))
                .and_then(|v| v.strip_suffix('}'))
                .map(str::trim)
                .filter(|v| {
                    !v.is_empty()
                        && v.bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'$')
                });
            (TopicOrigin::DelegateExpression, bean.unwrap_or(value))
        }
        _ => (TopicOrigin::Expression, value),
    }
}

fn is_bpmn(node: Node<'_, '_>, local: &str) -> bool {
    node.tag_name().namespace() == Some(ns::BPMN) && node.tag_name().name() == local
}

pub(super) fn compile_start_event(
    node: Node<'_, '_>,
    idx: ElementIdx,
    ctx: &mut Context<'_>,
    sink: &mut Sink,
    process: &mut CompiledProcess,
) -> Behavior {
    let mut tc = Tc {
        node,
        idx,
        ctx,
        sink,
        process,
        ok: true,
    };
    tc.audit(&[ASYNC_ATTRS, FORM_ATTRS, &["initiator"]]);
    Behavior::StartEvent(StartEventDef {
        initiator: tc.literal("initiator"),
        form: tc.form(),
    })
}

pub(super) fn compile_task(
    local: &str,
    node: Node<'_, '_>,
    idx: ElementIdx,
    ctx: &mut Context<'_>,
    sink: &mut Sink,
    process: &mut CompiledProcess,
) -> Behavior {
    let mut tc = Tc {
        node,
        idx,
        ctx,
        sink,
        process,
        ok: true,
    };
    let behavior = match local {
        "serviceTask" => {
            tc.audit(&[ASYNC_ATTRS, SERVICE_ATTRS]);
            tc.warn_result_variable();
            tc.external_task(0).map(Behavior::ServiceTask)
        }
        "userTask" => {
            tc.audit(&[ASYNC_ATTRS, FORM_ATTRS, USER_ATTRS]);
            Some(Behavior::UserTask(tc.user_task()))
        }
        "businessRuleTask" => {
            tc.audit(&[ASYNC_ATTRS, SERVICE_ATTRS, DECISION_ATTRS]);
            tc.business_rule().map(Behavior::BusinessRuleTask)
        }
        _ => None,
    };
    match behavior {
        Some(b) if tc.ok => b,
        _ => Behavior::Task,
    }
}
