//! Compiles a parsed XML tree into [`CompiledProcess`]es (ADR-0022, ADR-0024).
//!
//! The compiler records byte offsets only; one batch position lookup at the
//! end fills every line and column (ADR-0021).

mod extensions;
mod flows;
mod nodes;
mod process;
mod tasks;
mod validate;

use crate::ParsedBpmn;
use crate::diagnostics::{Code, Collector, Diagnostic, ParseError, Severity};
use crate::model::CompiledProcess;
use crate::options::ParseOptions;
use crate::xml::positions;

/// A diagnostic whose position is still a byte offset.
struct Pending {
    diagnostic: Diagnostic,
    offset: u32,
    /// Offset of a related element; its line is appended to the message.
    related: Option<u32>,
}

/// Collects diagnostics during compilation, capped at `max_diagnostics`.
pub(crate) struct Sink {
    max: usize,
    items: Vec<Pending>,
    /// Worst severity among the diagnostics dropped after the cap.
    dropped: Option<Severity>,
}

impl Sink {
    fn new(max: usize) -> Self {
        Self {
            max,
            items: Vec::new(),
            dropped: None,
        }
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
        if self.items.len() >= self.max {
            self.dropped = match (self.dropped, severity) {
                (Some(Severity::Error), _) | (_, Severity::Error) => Some(Severity::Error),
                _ => Some(Severity::Warning),
            };
            return;
        }
        self.items.push(Pending {
            diagnostic: Diagnostic {
                severity,
                code,
                message,
                element_id: element_id.map(str::to_owned),
                line: None,
                column: None,
            },
            offset: to_u32(offset),
            related: related.map(to_u32),
        });
    }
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

/// Compiles every executable process of `doc`.
pub(crate) fn compile(
    doc: &roxmltree::Document<'_>,
    opts: &ParseOptions,
) -> Result<ParsedBpmn, ParseError> {
    let mut sink = Sink::new(opts.limits.max_diagnostics);
    let mut processes = process::compile_document(doc, opts, &mut sink);

    // Document order: diagnostics sorted by offset (stable).
    sink.items.sort_by_key(|p| p.offset);

    let mut offsets = Vec::new();
    let mut slots = Vec::new();
    for (i, p) in sink.items.iter().enumerate() {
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

    let mut related_lines = vec![None; sink.items.len()];
    let mut collector = Collector::new(opts.limits.max_diagnostics);
    for (slot, at) in slots.iter().zip(&resolved) {
        match *slot {
            Slot::Diagnostic(i) => {
                let d = &mut sink.items[i].diagnostic;
                d.line = Some(at.line);
                d.column = Some(at.column);
            }
            Slot::Related(i) => related_lines[i] = Some(at.line),
            Slot::Process(pi) => processes[pi].process.line = at.line,
            Slot::Element(pi, ei) => processes[pi].process.elements[ei].line = at.line,
            Slot::Flow(pi, fi) => processes[pi].process.flows[fi].line = at.line,
            Slot::Expression(pi, xi) => processes[pi].process.expressions[xi].line = at.line,
        }
    }
    for (p, related) in sink.items.into_iter().zip(related_lines) {
        let mut d = p.diagnostic;
        if let Some(line) = related {
            d.message = format!("{} (first defined at line {line})", d.message);
        }
        collector.push(d);
    }
    if let Some(severity) = sink.dropped {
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
