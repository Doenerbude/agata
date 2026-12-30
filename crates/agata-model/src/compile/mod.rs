//! Compiles a parsed XML tree into [`CompiledProcess`]es (ADR-0022, ADR-0024).
//!
//! The compiler records byte offsets only; one batch position lookup at the
//! end fills every line and column (ADR-0021).

mod content;
mod events;
mod extensions;
mod flows;
mod nodes;
mod process;
mod tasks;
mod unread;
mod validate;

use std::collections::{BinaryHeap, HashSet};
use std::ops::Range;

use crate::ParsedBpmn;
use crate::diagnostics::{Code, Collector, Diagnostic, ParseError, Severity, quote};
use crate::identifier;
use crate::model::CompiledProcess;
use crate::options::ParseOptions;
use crate::xml::positions;
use process::is_ncname;

/// A diagnostic whose position is still a byte offset.
struct Pending {
    diagnostic: Diagnostic,
    offset: u32,
    /// Offset of a related element; its line is appended to the message.
    related: Option<u32>,
}

/// A [`Pending`] ordered by document position, then by emission order.
struct Keyed {
    key: (u32, u64),
    pending: Pending,
}

impl PartialEq for Keyed {
    fn eq(&self, other: &Self) -> bool {
        self.key == other.key
    }
}
impl Eq for Keyed {}
impl PartialOrd for Keyed {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for Keyed {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.key.cmp(&other.key)
    }
}

/// Collects diagnostics during compilation. It keeps at most `max`
/// diagnostics, the first ones in document order (a max-heap evicts the last),
/// so memory stays bounded however many diagnostics the input provokes.
pub(crate) struct Sink {
    max: usize,
    max_id_len: usize,
    seq: u64,
    items: BinaryHeap<Keyed>,
    /// Worst severity among the evicted diagnostics.
    dropped: Option<Severity>,
    /// Offsets of the elements that were reported as unsupported; the size of
    /// the document bounds them.
    unsupported: HashSet<u32>,
    /// Offsets of the `extensionElements` whose content was read or reported.
    read: HashSet<u32>,
}

impl Sink {
    fn new(max: usize, max_id_len: usize) -> Self {
        Self {
            max,
            max_id_len,
            seq: 0,
            items: BinaryHeap::new(),
            dropped: None,
            unsupported: HashSet::new(),
            read: HashSet::new(),
        }
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.items.len()
    }

    /// The kept diagnostics in document order, and the worst evicted severity.
    fn finish(self) -> (Vec<Pending>, Option<Severity>) {
        let items = self.items.into_sorted_vec();
        (items.into_iter().map(|k| k.pending).collect(), self.dropped)
    }

    /// Whether the element at `offset` was reported as unsupported.
    fn is_unsupported(&self, offset: usize) -> bool {
        self.unsupported.contains(&to_u32(offset))
    }

    /// Remembers that somebody has read or reported what is in `container`.
    fn set_read(&mut self, container: roxmltree::Node<'_, '_>) {
        self.read.insert(to_u32(container.range().start));
    }

    fn is_read(&self, container: roxmltree::Node<'_, '_>) -> bool {
        self.read.contains(&to_u32(container.range().start))
    }

    fn evict(&mut self, severity: Severity) {
        self.dropped = match (self.dropped, severity) {
            (Some(Severity::Error), _) | (_, Severity::Error) => Some(Severity::Error),
            _ => Some(Severity::Warning),
        };
    }

    /// Whether the sink is full and a new diagnostic at `offset` comes after
    /// all kept ones. If so, it is counted as dropped and need not be built.
    fn drop_if_full(&mut self, severity: Severity, offset: usize) -> bool {
        // A later emission at the same offset also sorts last.
        let drop = self.items.len() >= self.max
            && self
                .items
                .peek()
                .is_none_or(|last| to_u32(offset) >= last.key.0);
        if drop {
            self.evict(severity);
        }
        drop
    }

    pub(crate) fn error(
        &mut self,
        code: Code,
        message: String,
        element_id: Option<&str>,
        offset: usize,
    ) {
        self.push(Severity::Error, code, message, element_id, offset, None);
    }

    pub(crate) fn warning(
        &mut self,
        code: Code,
        message: String,
        element_id: Option<&str>,
        offset: usize,
    ) {
        self.push(Severity::Warning, code, message, element_id, offset, None);
    }

    /// Like [`Sink::error`], and names the line of the `related` element.
    pub(crate) fn error_related(
        &mut self,
        code: Code,
        message: String,
        element_id: Option<&str>,
        offset: usize,
        related: usize,
    ) {
        self.push(
            Severity::Error,
            code,
            message,
            element_id,
            offset,
            Some(related),
        );
    }

    fn push(
        &mut self,
        severity: Severity,
        code: Code,
        message: String,
        element_id: Option<&str>,
        offset: usize,
        related: Option<usize>,
    ) {
        if code == Code::UnsupportedElement {
            self.unsupported.insert(to_u32(offset));
        }
        if self.drop_if_full(severity, offset) {
            return;
        }
        if self.items.len() >= self.max
            && let Some(evicted) = self.items.pop()
        {
            self.evict(evicted.pending.diagnostic.severity);
        }
        let key = (to_u32(offset), self.seq);
        self.seq += 1;
        // IDs that passed validation are kept as they are.
        let element_id = element_id.map(|id| {
            if id.len() <= self.max_id_len && is_ncname(id) {
                id.to_owned()
            } else {
                quote(id)
            }
        });
        self.items.push(Keyed {
            key,
            pending: Pending {
                diagnostic: Diagnostic {
                    severity,
                    code,
                    message,
                    element_id,
                    line: None,
                    column: None,
                },
                offset: key.0,
                related: related.map(to_u32),
            },
        });
    }
}

/// Reports `invalid-attribute` if `value` has a character that
/// [`identifier::unsafe_char`] rejects. Returns whether it is safe.
fn check_identifier(
    sink: &mut Sink,
    element_id: Option<&str>,
    field: &str,
    value: &str,
    at: usize,
) -> bool {
    let Some(bad) = identifier::unsafe_char(value) else {
        return true;
    };
    // Do not format a message that the full sink would drop.
    if !sink.drop_if_full(Severity::Error, at) {
        let message = format!(
            "{field} has control or invisible characters (U+{:04X}): '{}'",
            u32::from(bad),
            quote(value)
        );
        sink.error(Code::InvalidAttribute, message, element_id, at);
    }
    false
}

pub(crate) fn to_u32(offset: usize) -> u32 {
    u32::try_from(offset).unwrap_or(u32::MAX)
}

/// Where a resolved line goes.
enum Slot {
    Diagnostic(usize),
    Related(usize),
    Process(usize),
    Element(usize, usize),
    Flow(usize, usize),
    Expression(usize, usize),
}

/// The merged text of `node`, trimmed as Camunda 7 does it (`String.trim` in
/// Java, in `BpmnParseUtil.parseParamValueProvider` and
/// `BpmnParse.parseConditionExpression`): line breaks around `${x}` would
/// otherwise turn its value into text. Camunda 7 leaves the text of a
/// `humanPerformer` and a retry cycle as it is, but white space around a name or
/// a cycle has no use, so all element texts follow one rule here (ADR-0054).
///
/// With it comes the offset to which a position inside that text is added, so
/// that its first non-blank character is where the document has it. `None` if
/// the node has no text.
fn text_of(node: roxmltree::Node<'_, '_>) -> (String, Option<usize>) {
    let mut text = String::new();
    // Where the text node with the first non-blank character starts.
    let mut start = None;
    let mut found = false;
    for t in node.children().filter(|n| n.is_text()) {
        // Only this piece: comments can split a text into thousands of them.
        let piece = t.text().unwrap_or_default();
        if !found {
            start = Some(t.range().start);
            found = !piece.trim().is_empty();
        }
        text.push_str(piece);
    }
    let text = text.trim_matches(|c| c <= ' ').to_owned();
    let blank = text.len() - text.trim_start().len();
    let start = start.map(|start| {
        let range = start..node.range().end;
        content_start(node.document().input_text(), range).saturating_sub(blank)
    });
    (text, start)
}

/// The offset of the first non-blank character of the text in `range` of the
/// raw document, past CDATA markers, comments and instructions. Inside a CDATA
/// section everything but whitespace is text.
fn content_start(input: &str, range: Range<usize>) -> usize {
    let input = input.get(..range.end).unwrap_or(input);
    let mut at = range.start;
    let mut in_cdata = false;
    loop {
        let rest = input.get(at..).unwrap_or_default();
        let trimmed = rest.trim_start();
        at += rest.len() - trimmed.len();
        let past = |end: &str| trimmed.find(end).map(|i| i + end.len());
        let length = if in_cdata {
            trimmed.starts_with("]]>").then(|| {
                in_cdata = false;
                "]]>".len()
            })
        } else if trimmed.starts_with("<![CDATA[") {
            in_cdata = true;
            Some("<![CDATA[".len())
        } else if trimmed.starts_with("<!--") {
            past("-->")
        } else if trimmed.starts_with("<?") {
            past("?>")
        } else {
            None
        };
        match length {
            Some(length) => at += length,
            None => return at,
        }
    }
}

/// Compiles every executable process of `doc`.
pub(crate) fn compile(
    doc: &roxmltree::Document<'_>,
    opts: &ParseOptions,
) -> Result<ParsedBpmn, ParseError> {
    let mut sink = Sink::new(opts.limits.max_diagnostics, opts.limits.max_id_len);
    let mut processes = process::compile_document(doc, opts, &mut sink);
    let (mut items, dropped) = sink.finish();

    let mut offsets = Vec::new();
    let mut slots = Vec::new();
    for (i, p) in items.iter().enumerate() {
        offsets.push(p.offset);
        slots.push(Slot::Diagnostic(i));
        if let Some(r) = p.related {
            offsets.push(r);
            slots.push(Slot::Related(i));
        }
    }
    for (pi, p) in processes.iter().enumerate() {
        offsets.push(p.offset);
        slots.push(Slot::Process(pi));
        for (ei, e) in p.process.elements.iter().enumerate() {
            offsets.push(e.offset);
            slots.push(Slot::Element(pi, ei));
        }
        for (fi, f) in p.process.flows.iter().enumerate() {
            offsets.push(f.offset);
            slots.push(Slot::Flow(pi, fi));
        }
        for (xi, x) in p.process.expressions.iter().enumerate() {
            offsets.push(x.offset);
            slots.push(Slot::Expression(pi, xi));
        }
    }
    let resolved = positions::resolve(doc.input_text(), &offsets);

    let mut related_lines = vec![None; items.len()];
    let mut collector = Collector::new(opts.limits.max_diagnostics);
    for (slot, at) in slots.iter().zip(&resolved) {
        match *slot {
            Slot::Diagnostic(i) => {
                let d = &mut items[i].diagnostic;
                d.line = Some(at.line);
                d.column = Some(at.column);
            }
            Slot::Related(i) => related_lines[i] = Some(at.line),
            Slot::Process(pi) => processes[pi].process.line = at.line,
            Slot::Element(pi, ei) => processes[pi].process.elements[ei].line = at.line,
            Slot::Flow(pi, fi) => processes[pi].process.flows[fi].line = at.line,
            Slot::Expression(pi, xi) => {
                let x = &mut processes[pi].process.expressions[xi];
                x.line = at.line;
                x.column = at.column;
            }
        }
    }
    for (p, related) in items.into_iter().zip(related_lines) {
        let mut d = p.diagnostic;
        if let Some(line) = related {
            d.message = format!("{} (first defined at line {line})", d.message);
        }
        collector.push(d);
    }
    if let Some(severity) = dropped {
        // The collector is full, so this only adds the overflow marker.
        collector.push(Diagnostic {
            severity,
            code: Code::TooManyDiagnostics,
            message: String::new(),
            element_id: None,
            line: None,
            column: None,
        });
    }

    if collector.has_errors() {
        return Err(ParseError {
            diagnostics: collector.into_diagnostics(),
        });
    }
    Ok(ParsedBpmn {
        processes: processes.into_iter().map(|p| p.process).collect(),
        warnings: collector.into_diagnostics(),
    })
}

/// A compiled process with the offset of its start tag.
pub(crate) struct Compiled {
    pub(crate) process: CompiledProcess,
    pub(crate) offset: u32,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Nothing behind the end of the node decides where its text starts.
    #[test]
    fn content_start_stays_inside_the_node() {
        let input = " <!-- a --> <?b ?> x";
        assert_eq!(content_start(input, 0..input.len()), 19);
        // The terminators are outside the range.
        assert_eq!(content_start(input, 0..8), 1);
        assert_eq!(content_start(input, 12..16), 12);
        assert_eq!(content_start("<![CDATA[ <!-- a --> x", 0..22), 10);
        assert_eq!(content_start("<![CDATA[ ]]> <!-- a --> x", 0..26), 25);
    }

    /// Review R2 S-MEDIUM-1: the sink keeps the first `max` diagnostics in
    /// document order and remembers the worst evicted severity.
    #[test]
    fn sink_is_bounded_and_keeps_the_first_in_document_order() {
        let mut sink = Sink::new(3, 255);
        for offset in (0..100).rev() {
            let severity = if offset == 50 {
                Severity::Error
            } else {
                Severity::Warning
            };
            sink.push(
                severity,
                Code::Unreachable,
                String::new(),
                None,
                offset,
                None,
            );
            assert!(sink.len() <= 3);
        }
        let (items, dropped) = sink.finish();
        let offsets: Vec<u32> = items.iter().map(|p| p.offset).collect();
        assert_eq!(offsets, [0, 1, 2]);
        assert_eq!(dropped, Some(Severity::Error));
    }

    /// NFR-15: a full sink drops an unsafe-literal error, but still counts it
    /// as an error; an earlier one in document order is still kept.
    #[test]
    fn check_identifier_keeps_the_sink_semantics_when_full() {
        let mut sink = Sink::new(1, 255);
        sink.warning(Code::Unreachable, String::new(), None, 10);
        assert!(!check_identifier(&mut sink, None, "f", "a\u{AD}", 10));
        assert!(!check_identifier(&mut sink, None, "f", "a\u{AD}", 20));
        assert_eq!(sink.dropped, Some(Severity::Error));
        assert!(check_identifier(&mut sink, None, "f", "a", 0));
        assert!(!check_identifier(&mut sink, None, "f", "b\u{9B}", 5));
        let (items, dropped) = sink.finish();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].offset, 5);
        assert!(items[0].diagnostic.message.contains("U+009B"));
        assert_eq!(dropped, Some(Severity::Error));
    }
}
