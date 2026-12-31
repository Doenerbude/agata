//! Tasks and start events (plan section 2.8 rules 12-13, ADR-0023, ADR-0025).
//!
//! Errors never abort a task: every problem is reported, and the element is
//! then compiled as a plain task so that its flows still resolve. The result
//! is an error either way, so that placeholder is never exposed.

use roxmltree::{Attribute, Node};

use super::content::{
    EXPRESSION_ATTRS, check_attributes, check_names, expression_text, is_bpmn, is_foreign,
    reject_child, reject_text,
};
use super::extensions::{self, ASYNC_ATTRS};
use super::process::{Context, NewExpression, add_expression};
use super::{Sink, check_identifier};
use crate::diagnostics::{Code, Severity, quote};
use crate::expr::{
    Dialect, ExprId, Owner, can_be_expression, classify_value, language_dialect, split_list,
    split_owner_list,
};
use crate::ext::{
    VendorNs, audit_attributes, audit_attributes_of, has_external_type, vendor_attribute,
};
use crate::model::{
    Behavior, Binding, BusinessRule, CompiledProcess, DecisionRefDef, ElementIdx, ExternalTaskDef,
    FormDef, MapDecisionResult, StartEventDef, TopicOrigin, UserTaskDef,
};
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

/// Those of [`SERVICE_ATTRS`] that are an implementation.
const IMPLEMENTATION_ATTRS: &[&str] = &["type", "class", "delegateExpression", "expression"];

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

/// What a value field holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Content {
    /// A literal is an identifier and must not have unsafe characters.
    Identifier,
    /// Any characters are allowed.
    FreeText,
}

/// Compiles one element, or the value fields of a process; shared with
/// `extensions.rs`.
pub(super) struct Tc<'a, 'i, 'c, 'l> {
    pub(super) node: Node<'a, 'i>,
    /// Where the vendor attributes are: the node, or at a message event its definition.
    attrs: Node<'a, 'i>,
    pub(super) owner: Owner,
    pub(super) ctx: &'c mut Context<'l>,
    pub(super) sink: &'c mut Sink,
    pub(super) process: &'c mut CompiledProcess,
    pub(super) ok: bool,
}

impl<'a, 'i, 'c, 'l> Tc<'a, 'i, 'c, 'l> {
    pub(super) fn new(
        node: Node<'a, 'i>,
        owner: Owner,
        ctx: &'c mut Context<'l>,
        sink: &'c mut Sink,
        process: &'c mut CompiledProcess,
    ) -> Self {
        Self {
            node,
            attrs: node,
            owner,
            ctx,
            sink,
            process,
            ok: true,
        }
    }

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

    /// Adds an expression of this element or process, enforcing `max_expressions`.
    fn push_expr(&mut self, dialect: Dialect, source: &str, offset: usize) -> Option<ExprId> {
        let at = self.at();
        let id = add_expression(
            self.ctx,
            self.sink,
            self.process,
            NewExpression {
                owner: self.owner,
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
    pub(super) fn value(&mut self, name: &str) -> Option<ExprId> {
        let (attr, vendor) = vendor_attribute(self.attrs, name)?;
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
        let (attr, _) = vendor_attribute(self.attrs, name)?;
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
        let (attr, _) = vendor_attribute(self.attrs, name)?;
        (!attr.value().trim().is_empty()).then_some(attr)
    }

    /// Reports vendor attributes outside `known`. Extension children are
    /// classified by `extensions::compile`.
    fn audit(&mut self, known: &[&[&str]]) {
        let known: Vec<&str> = known.iter().flat_map(|k| k.iter().copied()).collect();
        audit_attributes(self.node, &known, &[], self.sink);
    }

    /// `camunda:type`, `class`, `delegateExpression` or `expression`
    /// (rule 12, ADR-0025). `None` if none is set or the choice is invalid.
    fn external_task(&mut self, others: usize) -> Option<ExternalTaskDef> {
        let mut found: Vec<(&str, Attribute<'a, 'i>)> = Vec::new();
        for &name in IMPLEMENTATION_ATTRS {
            if let Some(attr) = self.present(name) {
                found.push((name, attr));
            }
        }
        if let Some(&("type", attr)) = found.first()
            && !has_external_type(self.attrs)
        {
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
        if found.len() + others > 1 {
            self.error(
                Code::InvalidAttribute,
                "the task has more than one implementation".into(),
            );
            return None;
        }
        let Some(&(name, attr)) = found.first() else {
            if others == 0 {
                let decision = if is_bpmn(self.node, "businessRuleTask") {
                    " or decisionRef"
                } else {
                    ""
                };
                self.error(
                    Code::ServiceTaskWithoutImplementation,
                    format!(
                        "no implementation (camunda:type=\"external\" with camunda:topic, class, delegateExpression or expression{decision})"
                    ),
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
        let (attr, _) = vendor_attribute(self.attrs, name)?;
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

    /// Counts one more entry of a candidate list and says whether to keep it.
    /// The entry over `max_list_items` reports the error at `at`, its source.
    fn admit(&mut self, list: &mut CandidateList, at: usize) -> bool {
        let max = self.ctx.limits.max_list_items;
        if list.count > max {
            return false;
        }
        list.count += 1;
        if list.count > max {
            let message = format!("the task has more than {max} {}", list.name);
            self.error_at(Code::ValueTooLong, message, at);
        }
        list.count <= max
    }

    fn list_attr(&mut self, name: &str, list: &mut CandidateList) {
        let Some((attr, vendor)) = vendor_attribute(self.node, name) else {
            return;
        };
        let name = format!("attribute '{name}'");
        let base = attr.range_value().start;
        for (item, at) in split_list(attr.value()) {
            if !self.admit(list, base) {
                break;
            }
            let id = self.classify(Content::Identifier, &name, item, base + at, Some(vendor));
            list.ids.extend(id);
        }
    }

    /// The text of the `formalExpression` below a `humanPerformer` or
    /// `potentialOwner`, with the offset where it starts. Other content that
    /// BPMN does not allow there is an error.
    fn performer_text(&mut self, performer: Node<'a, 'i>) -> (String, usize) {
        const SKIPPED: &[&str] = &[
            "documentation",
            "extensionElements",
            "resourceRef",
            "resourceParameterBinding",
            "expression",
        ];
        const READ: &[&str] = &["resourceAssignmentExpression", "formalExpression"];

        let id = self.node.attribute("id");
        let mut expression: Option<Node<'a, 'i>> = None;
        let mut parents = vec![performer];
        let mut next = 0;
        while let Some(&node) = parents.get(next) {
            next += 1;
            reject_text(self.sink, id, node);
            for child in node.children().filter(|n| n.is_element()) {
                if is_bpmn(child, "formalExpression") {
                    if let Some(first) = expression {
                        self.sink.error_related(
                            Code::UnsupportedElement,
                            "a performer has more than one <formalExpression>".into(),
                            id,
                            child.range().start,
                            first.range().start,
                        );
                    }
                    expression.get_or_insert(child);
                } else if node == performer && is_bpmn(child, "resourceAssignmentExpression") {
                    parents.push(child);
                } else if !SKIPPED.iter().any(|name| is_bpmn(child, name))
                    && !is_foreign(child, READ)
                {
                    reject_child(self.sink, id, child);
                }
            }
        }
        let (text, start) = expression
            .map(|node| self.formal_expression(node, "a performer"))
            .unwrap_or_default();
        if text.is_empty() {
            let name = performer.tag_name().name();
            self.warning(
                Code::UnsupportedElement,
                format!("<{name}> has no <formalExpression> with text and is ignored"),
                performer.range().start,
            );
        }
        (text, start.unwrap_or_else(|| performer.range().start))
    }

    /// The text of a formal expression in `place`. Its `language` must fit the text,
    /// which marks FEEL with `=` like other value fields.
    pub(super) fn formal_expression(
        &mut self,
        node: Node<'a, 'i>,
        place: &str,
    ) -> (String, Option<usize>) {
        let id = self.node.attribute("id");
        check_attributes(self.sink, id, node, EXPRESSION_ATTRS, &[]);
        let (text, start) = expression_text(self.sink, id, node);
        if let Some(language) = node.attribute("language").filter(|_| !text.is_empty()) {
            let feel = text.starts_with('=') || text.contains("(=");
            let message = match language_dialect(language) {
                Some(Dialect::Feel) if !feel => format!("FEEL in {place} starts with '='"),
                Some(Dialect::Juel) if feel => "the text is FEEL, but the language is JUEL".into(),
                Some(_) => return (text, start),
                None => format!("the language '{}' is not supported", quote(language)),
            };
            let at = node.range().start;
            self.error_at(Code::UnsupportedExpressionLanguage, message, at);
        }
        (text, start)
    }

    /// The name of a user task, if it is more than text (ADR-0073).
    fn name(&mut self) -> Option<ExprId> {
        let attr = self.node.attribute_node("name")?;
        if !can_be_expression(attr.value()) {
            return None;
        }
        let max = self.ctx.limits.max_expr_len;
        if attr.value().len() > max {
            let message = format!(
                "the name of the task stays as it is written: it is longer than {max} bytes"
            );
            self.warning(Code::ValueTooLong, message, attr.range_value().start);
            return None;
        }
        self.classify(
            Content::FreeText,
            "attribute 'name'",
            attr.value(),
            attr.range_value().start,
            // The attribute belongs to BPMN, but `=` means the same there as in one of
            // Camunda 7: a literal.
            Some(VendorNs::Camunda),
        )
    }

    fn user_task(&mut self) -> UserTaskDef {
        let mut users = CandidateList::new("candidate users");
        let mut groups = CandidateList::new("candidate groups");
        let mut def = UserTaskDef {
            name: self.name(),
            assignee: self.value("assignee"),
            candidate_users: Vec::new(),
            candidate_groups: Vec::new(),
            due_date: self.value("dueDate"),
            follow_up_date: self.value("followUpDate"),
            priority: self.value("priority"),
            form: self.form(),
        };
        self.list_attr("candidateUsers", &mut users);
        self.list_attr("candidateGroups", &mut groups);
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
                let (text, base) = self.performer_text(child);
                def.assignee =
                    self.classify(Content::Identifier, "humanPerformer", &text, base, None);
            } else if is_bpmn(child, "potentialOwner") {
                let max = self.ctx.limits.max_list_items;
                if users.count > max && groups.count > max {
                    continue;
                }
                let (text, base) = self.performer_text(child);
                for (item, at) in split_owner_list(&text) {
                    let (is_user, inner) = owner_item(item);
                    let list = if is_user { &mut users } else { &mut groups };
                    if !self.admit(list, base) {
                        // The other list may still have room.
                        if users.count > max && groups.count > max {
                            break;
                        }
                        continue;
                    }
                    let Some((inner, shift)) = inner else {
                        self.error_at(
                            Code::InvalidAttribute,
                            format!("potentialOwner item '{}' does not end in ')'", quote(item)),
                            base + at,
                        );
                        continue;
                    };
                    if let Some(id) = self.classify(
                        Content::Identifier,
                        "potentialOwner",
                        inner,
                        base + at + shift,
                        None,
                    ) {
                        list.ids.push(id);
                    }
                }
            }
        }
        def.candidate_users = users.ids;
        def.candidate_groups = groups.ids;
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

/// The candidate users or groups of one user task, over all sources (ADR-0049).
struct CandidateList {
    /// Used in messages.
    name: &'static str,
    /// Entries seen; stops one above `max_list_items`.
    count: usize,
    ids: Vec<ExprId>,
}

impl CandidateList {
    fn new(name: &'static str) -> Self {
        Self {
            name,
            count: 0,
            ids: Vec::new(),
        }
    }
}

/// One `potentialOwner` item: is it a user, and the user or group with its
/// offset in the item. `user(x)` is a user; `group(x)` and a plain item are
/// groups. The value is `None` for `user(=…` or `group(=…` without the closing
/// `)`: that FEEL is incomplete.
fn owner_item(item: &str) -> (bool, Option<(&str, usize)>) {
    for (prefix, users) in [("user(", true), ("group(", false)] {
        if let Some(rest) = item.strip_prefix(prefix) {
            if let Some(inner) = rest.strip_suffix(')') {
                return (users, Some((inner, prefix.len())));
            }
            if rest.trim_start().starts_with('=') {
                return (users, None);
            }
        }
    }
    (false, Some((item, 0)))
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

/// The external task of a message throw or message end event, `None` if it has
/// no implementation and passes through, or if it has errors, which are
/// reported then. As Camunda 7 (`isServiceTaskLike`), it looks for the
/// implementation at the definition; `messageRef` is not read.
pub(super) fn compile_message_event<'a, 'i>(
    node: Node<'a, 'i>,
    definition: Node<'a, 'i>,
    idx: ElementIdx,
    ctx: &mut Context<'_>,
    sink: &mut Sink,
    process: &mut CompiledProcess,
) -> Option<ExternalTaskDef> {
    let id = node.attribute("id");
    check_names(
        sink,
        id,
        definition,
        &["id", "messageRef", "operationRef"],
        Severity::Error,
    );
    reject_text(sink, id, definition);
    let connector = extensions::message_definition(sink, id, definition);
    let implemented = IMPLEMENTATION_ATTRS
        .iter()
        .any(|name| vendor_attribute(definition, name).is_some());
    let at_event = "is read only at the messageEventDefinition";
    warn_service_attributes(sink, id, node, at_event);
    audit_attributes(node, &[ASYNC_ATTRS, SERVICE_ATTRS].concat(), &[], sink);
    audit_attributes_of(definition, id, SERVICE_ATTRS, &[], sink);
    if !implemented {
        let alone = "is ignored without an implementation, such as camunda:type=\"external\"";
        warn_service_attributes(sink, id, definition, alone);
        return None;
    }
    let mut tc = Tc::new(node, Owner::Element(idx), ctx, sink, process);
    tc.attrs = definition;
    tc.warn_result_variable();
    let task = tc.external_task(0);
    task.filter(|_| tc.ok && !connector)
}

/// Warns about each of [`SERVICE_ATTRS`] at `node`, where it has no effect.
fn warn_service_attributes(sink: &mut Sink, id: Option<&str>, node: Node<'_, '_>, why: &str) {
    for name in SERVICE_ATTRS {
        if let Some((attr, _)) = vendor_attribute(node, name) {
            let message = format!("attribute '{name}' {why}");
            sink.warning(Code::IgnoredExtension, message, id, attr.range().start);
        }
    }
}

/// `camunda:taskPriority` or `camunda:jobPriority` of a process (ADR-0062, ADR-0075).
pub(super) fn process_priority(
    name: &str,
    node: Node<'_, '_>,
    ctx: &mut Context<'_>,
    sink: &mut Sink,
    process: &mut CompiledProcess,
) -> Option<ExprId> {
    let mut tc = Tc::new(node, Owner::Process, ctx, sink, process);
    tc.value(name)
}

pub(super) fn compile_start_event(
    node: Node<'_, '_>,
    idx: ElementIdx,
    ctx: &mut Context<'_>,
    sink: &mut Sink,
    process: &mut CompiledProcess,
) -> StartEventDef {
    let mut tc = Tc::new(node, Owner::Element(idx), ctx, sink, process);
    tc.audit(&[ASYNC_ATTRS, FORM_ATTRS, &["initiator"]]);
    StartEventDef {
        initiator: tc.literal("initiator"),
        form: tc.form(),
        timer: None,
    }
}

pub(super) fn compile_task(
    local: &str,
    node: Node<'_, '_>,
    idx: ElementIdx,
    ctx: &mut Context<'_>,
    sink: &mut Sink,
    process: &mut CompiledProcess,
) -> Behavior {
    let mut tc = Tc::new(node, Owner::Element(idx), ctx, sink, process);
    let behavior = match local {
        "serviceTask" | "sendTask" => {
            tc.audit(&[ASYNC_ATTRS, SERVICE_ATTRS]);
            tc.warn_result_variable();
            let behavior = match local {
                "sendTask" => Behavior::SendTask,
                _ => Behavior::ServiceTask,
            };
            tc.external_task(0).map(behavior)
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
