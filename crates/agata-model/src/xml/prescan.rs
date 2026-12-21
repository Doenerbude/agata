//! Linear limit pre-scan with the quick-xml tokenizer (ADR-0021).
//!
//! It only counts, conservatively, so that roxmltree never sees input that
//! would make it do superlinear work or allocate without bound. Every check
//! is O(1) per token, and the open-element stack never exceeds `max_depth`.

use quick_xml::Reader;
use quick_xml::events::{BytesDecl, BytesStart, Event};

use crate::diagnostics::{Code, quote};
use crate::options::Limits;

/// A pre-scan rejection at a byte offset of the decoded text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Rejection {
    pub(crate) code: Code,
    pub(crate) offset: usize,
    pub(crate) message: String,
}

pub(crate) fn prescan(text: &str, limits: &Limits) -> Result<(), Rejection> {
    let mut reader = Reader::from_str(text);
    reader.config_mut().check_end_names = true;
    let mut scan = Scan::new(limits);
    loop {
        let start = to_usize(reader.buffer_position());
        let event = match reader.read_event() {
            Ok(event) => event,
            Err(e) => {
                let offset = to_usize(reader.error_position());
                return Err(reject(
                    Code::XmlMalformed,
                    offset,
                    super::malformed(&e.to_string()),
                ));
            }
        };
        match event {
            Event::Start(e) => {
                scan.end_run();
                let decls = scan.element(start, &e)?;
                scan.open(decls);
            }
            Event::Empty(e) => {
                scan.end_run();
                scan.element(start, &e)?;
            }
            Event::End(_) => {
                scan.end_run();
                scan.close();
            }
            // roxmltree merges these into one text node, so they count as one
            // run. Comments are added too (conservative).
            Event::Text(t) => scan.text(start, t.len())?,
            Event::GeneralRef(t) => scan.text(start, t.len())?,
            Event::CData(t) => scan.text(start, t.len())?,
            Event::Comment(t) => scan.text(start, t.len())?,
            // A PI neither ends nor extends the run (conservative).
            Event::PI(t) if t.len() > limits.max_text_len => {
                let message = format!(
                    "a processing instruction is longer than {} bytes",
                    limits.max_text_len
                );
                return Err(reject(Code::LimitValueLength, start, message));
            }
            Event::DocType(_) => {
                let message = "a DOCTYPE (DTD) is not allowed".to_owned();
                return Err(reject(Code::XmlDtdForbidden, start, message));
            }
            Event::Eof => return Ok(()),
            Event::Decl(d) => check_encoding(&d, start)?,
            Event::PI(_) => {}
        }
    }
}

/// Only UTF-8 may be declared (the bytes are decoded as UTF-8 regardless).
fn check_encoding(decl: &BytesDecl<'_>, offset: usize) -> Result<(), Rejection> {
    let Some(Ok(enc)) = decl.encoding() else {
        return Ok(());
    };
    if enc.eq_ignore_ascii_case("utf-8") {
        return Ok(());
    }
    let message = format!(
        "the document declares encoding \"{}\"; only UTF-8 is supported",
        quote(&enc)
    );
    Err(reject(Code::XmlEncoding, offset, message))
}

/// Document-wide counters.
struct Scan<'l> {
    limits: &'l Limits,
    elements: u32,
    attributes: u32,
    /// Namespace declarations per open element; its length is the depth.
    ns_stack: Vec<u32>,
    /// Sum of `ns_stack`: bindings in scope, counting a redeclared prefix twice.
    ns_in_scope: u32,
    /// Raw length of the current text run (text, references, CDATA and
    /// comments between two tags), and where it started.
    run: usize,
    run_start: usize,
}

impl<'l> Scan<'l> {
    fn new(limits: &'l Limits) -> Self {
        Self {
            limits,
            elements: 0,
            attributes: 0,
            ns_stack: Vec::new(),
            ns_in_scope: 0,
            run: 0,
            run_start: 0,
        }
    }

    /// Checks one start or empty tag at `start` and returns its namespace
    /// declarations.
    fn element(&mut self, start: usize, e: &BytesStart<'_>) -> Result<u32, Rejection> {
        let l = self.limits;
        let fail = |code, message| Err(reject(code, start, message));
        // The open elements plus this one.
        if self.ns_stack.len() >= l.max_depth as usize {
            return fail(
                Code::LimitDepth,
                format!("elements are nested deeper than {} levels", l.max_depth),
            );
        }
        self.elements = self.elements.saturating_add(1);
        if self.elements > l.max_elements {
            return fail(
                Code::LimitElements,
                format!("the document has more than {} elements", l.max_elements),
            );
        }
        let mut on_element: u32 = 0;
        let mut decls: u32 = 0;
        // No duplicate check: that is the O(n²) work this pass protects against.
        for attr in e.attributes().with_checks(false) {
            let attr = match attr {
                Ok(attr) => attr,
                Err(err) => return fail(Code::XmlMalformed, super::malformed(&err.to_string())),
            };
            on_element = on_element.saturating_add(1);
            if on_element > l.max_attributes_per_element {
                return fail(
                    Code::LimitAttributes,
                    format!(
                        "an element has more than {} attributes",
                        l.max_attributes_per_element
                    ),
                );
            }
            self.attributes = self.attributes.saturating_add(1);
            if self.attributes > l.max_attributes {
                return fail(
                    Code::LimitAttributes,
                    format!("the document has more than {} attributes", l.max_attributes),
                );
            }
            if attr.value.len() > l.max_attr_value_len {
                return fail(
                    Code::LimitValueLength,
                    format!(
                        "an attribute value is longer than {} bytes",
                        l.max_attr_value_len
                    ),
                );
            }
            let key = attr.key.as_ref();
            if key == "xmlns" || key.starts_with("xmlns:") {
                if attr.value.len() > l.max_ns_uri_len {
                    return fail(
                        Code::LimitNamespaces,
                        format!("a namespace URI is longer than {} bytes", l.max_ns_uri_len),
                    );
                }
                decls = decls.saturating_add(1);
                if decls > l.max_ns_decls_per_element {
                    return fail(
                        Code::LimitNamespaces,
                        format!(
                            "an element declares more than {} namespaces",
                            l.max_ns_decls_per_element
                        ),
                    );
                }
                if self.ns_in_scope.saturating_add(decls) > l.max_ns_in_scope {
                    return fail(
                        Code::LimitNamespaces,
                        format!(
                            "more than {} namespace bindings are in scope",
                            l.max_ns_in_scope
                        ),
                    );
                }
            }
        }
        Ok(decls)
    }

    /// Adds a token at `start` to the current text run. Raw lengths are at
    /// least the decoded lengths, so this is conservative.
    fn text(&mut self, start: usize, len: usize) -> Result<(), Rejection> {
        if self.run == 0 {
            self.run_start = start;
        }
        self.run = self.run.saturating_add(len);
        if self.run > self.limits.max_text_len {
            let message = format!(
                "a text run is longer than {} bytes",
                self.limits.max_text_len
            );
            return Err(reject(Code::LimitValueLength, self.run_start, message));
        }
        Ok(())
    }

    fn end_run(&mut self) {
        self.run = 0;
    }

    fn open(&mut self, decls: u32) {
        self.ns_stack.push(decls);
        self.ns_in_scope = self.ns_in_scope.saturating_add(decls);
    }

    fn close(&mut self) {
        // quick-xml checks end names, so the stack is never empty here.
        let decls = self.ns_stack.pop().unwrap_or(0);
        self.ns_in_scope = self.ns_in_scope.saturating_sub(decls);
    }
}

fn reject(code: Code, offset: usize, message: String) -> Rejection {
    Rejection {
        code,
        offset,
        message,
    }
}

fn to_usize(offset: u64) -> usize {
    usize::try_from(offset).unwrap_or(usize::MAX)
}
