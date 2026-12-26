//! Runs the DMN TCK cases that need no DMN engine (ADR-0038 point 4).
//!
//! ```sh
//! scripts/fetch-dmn-tck.sh
//! cargo test -p agata-feel --test tck -- --ignored --nocapture
//! ```
//!
//! Cases that fail must be listed in `tck-expected-failures.txt`, and listed
//! cases must fail. `TCK_UPDATE=1` rewrites the list and keeps the reasons.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::Arc;

use agata_feel::{
    CompileErrorKind, Context, Date, DateTime, DaysTimeDuration, DefaultZone, EvalContext, Limits,
    List, Names, Now, Number, Time, Value, YearsMonthsDuration, compile,
};
use roxmltree::{Document, Node};

/// A fixed time: the start of 1970 UTC.
fn epoch() -> Now {
    Now::new(0, 0, &"Z".parse::<DefaultZone>().unwrap()).unwrap()
}

type Failures = BTreeMap<String, BTreeSet<String>>;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn is(node: &Node<'_, '_>, name: &str) -> bool {
    node.is_element() && node.tag_name().name() == name
}

fn child<'a, 'i>(node: Node<'a, 'i>, name: &str) -> Option<Node<'a, 'i>> {
    node.children().find(|n| is(n, name))
}

#[test]
#[ignore = "needs scripts/fetch-dmn-tck.sh"]
fn dmn_tck_literal_expressions() {
    let cases = root().join("target/dmn-tck/TestCases");
    let mut models = Vec::new();
    for level in ["compliance-level-2", "compliance-level-3"] {
        let dir = fs::read_dir(cases.join(level)).expect("run scripts/fetch-dmn-tck.sh first");
        models.extend(dir.map(|e| e.unwrap().path()).filter(|p| p.is_dir()));
    }
    models.sort();

    let (mut total, mut skipped) = (0, 0);
    let mut failures = Failures::new();
    let mut details = BTreeMap::new();
    for dir in models {
        let name = dir.file_name().unwrap().to_str().unwrap().to_owned();
        let read = |ext: &str| -> Vec<String> {
            let mut paths: Vec<_> = fs::read_dir(&dir)
                .unwrap()
                .map(|e| e.unwrap().path())
                .collect();
            paths.sort();
            paths.retain(|p| p.extension().is_some_and(|e| e == ext));
            paths
                .iter()
                .map(|p| fs::read_to_string(p).unwrap())
                .collect()
        };
        let sources = read("dmn");
        let models: Vec<_> = sources.iter().map(|s| parse_xml(s)).collect();
        let supported = models.len() == 1 && only_literal_expressions(&models[0]);
        for tests in read("xml") {
            let tests = parse_xml(&tests);
            for case in tests.descendants().filter(|n| is(n, "testCase")) {
                if !supported {
                    skipped += 1;
                    continue;
                }
                total += 1;
                let id = case.attribute("id").unwrap().to_owned();
                if let Err(why) = run_case(&models[0], case) {
                    details.insert(format!("{name}/{id}"), why);
                    failures.entry(name.clone()).or_default().insert(id);
                }
            }
        }
    }
    let failed: usize = failures.values().map(BTreeSet::len).sum();
    println!(
        "TCK: {} of {total} pass, {skipped} need a DMN engine",
        total - failed
    );
    assert!(total > 3_000, "the TCK is incomplete: {total} cases");

    let list = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/tck-expected-failures.txt");
    let text = fs::read_to_string(&list).unwrap_or_default();
    if std::env::var_os("TCK_UPDATE").is_some() {
        fs::write(&list, render(&failures, &text)).unwrap();
    }
    let expected = read_list(&text);
    let ids = |f: &Failures| -> BTreeSet<String> {
        f.iter()
            .flat_map(|(dir, ids)| ids.iter().map(move |id| format!("{dir}/{id}")))
            .collect()
    };
    let (actual, expected) = (ids(&failures), ids(&expected));
    let new: Vec<_> = actual
        .difference(&expected)
        .map(|id| format!("{id}: {}", details[id]))
        .collect();
    let fixed: Vec<_> = expected.difference(&actual).collect();
    assert!(
        new.is_empty() && fixed.is_empty(),
        "unexpected failures: {new:#?}\nno longer failing, remove from the list: {fixed:#?}"
    );
}

fn parse_xml(text: &str) -> Document<'_> {
    Document::parse(text.trim_start_matches('\u{feff}')).unwrap()
}

/// Lines: `model: id id id  # reason`.
fn read_list(text: &str) -> Failures {
    text.lines()
        .map(|l| l.split('#').next().unwrap_or_default())
        .filter_map(|l| l.split_once(':'))
        .map(|(dir, ids)| {
            (
                dir.trim().to_owned(),
                ids.split_whitespace().map(str::to_owned).collect(),
            )
        })
        .collect()
}

fn render(failures: &Failures, old: &str) -> String {
    let reasons: HashMap<_, _> = old
        .lines()
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| Some((l.split_once(':')?.0, l.split_once('#')?.1.trim())))
        .collect();
    let mut text = "# DMN TCK cases that are known to fail (ADR-0038). See tck.rs.\n".to_owned();
    for (dir, ids) in failures {
        let ids: Vec<_> = ids.iter().map(String::as_str).collect();
        text += &format!("{dir}: {}", ids.join(" "));
        text += &format!("  # {}\n", reasons.get(dir.as_str()).unwrap_or(&"TODO"));
    }
    text
}

fn only_literal_expressions(model: &Document<'_>) -> bool {
    const OTHER: &[&str] = &[
        "decisionTable",
        "businessKnowledgeModel",
        "decisionService",
        "import",
        "context",
        "invocation",
        "relation",
        "list",
        "functionDefinition",
        "conditional",
        "filter",
        "for",
        "some",
        "every",
    ];
    !model
        .descendants()
        .any(|n| n.is_element() && OTHER.contains(&n.tag_name().name()))
}

fn run_case(model: &Document<'_>, case: Node<'_, '_>) -> Result<(), String> {
    let mut run = Run {
        model,
        values: HashMap::new(),
    };
    for input in case.children().filter(|n| is(n, "inputNode")) {
        let name = input.attribute("name").unwrap().to_owned();
        run.values.insert(name, value(input)?);
    }
    for result in case.children().filter(|n| is(n, "resultNode")) {
        let actual = run.decision(result.attribute("name").unwrap())?;
        let expected = child(result, "expected").ok_or("no expected value")?;
        let expected = value(expected)?;
        if !close(&actual, &expected) {
            return Err(format!("got {actual:?}, expected {expected:?}"));
        }
    }
    Ok(())
}

struct Run<'a, 'i> {
    model: &'a Document<'i>,
    values: HashMap<String, Value>,
}

impl Run<'_, '_> {
    fn decision(&mut self, name: &str) -> Result<Value, String> {
        if let Some(value) = self.values.get(name) {
            return Ok(value.clone());
        }
        let node = self
            .model
            .descendants()
            .find(|n| is(n, "decision") && n.attribute("name") == Some(name))
            .ok_or_else(|| format!("no decision {name}"))?;
        let mut variables: Vec<(Arc<str>, Value)> = Vec::new();
        for requirement in node.children().filter(|n| is(n, "informationRequirement")) {
            let target = requirement
                .children()
                .find(Node::is_element)
                .ok_or("no target")?;
            let id = target
                .attribute("href")
                .unwrap_or_default()
                .trim_start_matches('#');
            let required = self
                .model
                .descendants()
                .find(|n| n.attribute("id") == Some(id))
                .and_then(|n| Some((n, n.attribute("name")?)));
            let (required, name) = required.ok_or("unresolved requirement")?;
            let value = if is(&required, "decision") {
                self.decision(name)?
            } else {
                self.values.get(name).cloned().unwrap_or(Value::Null)
            };
            variables.push((name.into(), value));
        }
        let source = child(node, "literalExpression")
            .and_then(|e| child(e, "text"))
            .and_then(|t| t.text())
            .ok_or("no literal expression")?;
        let names = Names::new(variables.iter().map(|(n, _)| &**n));
        let limits = Limits::default();
        let value = match compile(source, &names, &limits) {
            Ok(expr) => {
                let cx = EvalContext {
                    variables: &Context::new(variables),
                    limits: &limits,
                    now: &epoch(),
                };
                expr.evaluate(&cx)
                    .map_err(|e| format!("{source}: {e}"))?
                    .value
            }
            // Agata rejects these at deployment, where the TCK expects null.
            Err(e) if e.kind == CompileErrorKind::WrongArguments => Value::Null,
            Err(e) => return Err(format!("{source}: {e}")),
        };
        self.values.insert(name.to_owned(), value.clone());
        Ok(value)
    }
}

/// Reads `<value>`, `<list>` or `<component>` children.
fn value(node: Node<'_, '_>) -> Result<Value, String> {
    const XSI: &str = "http://www.w3.org/2001/XMLSchema-instance";
    if let Some(list) = child(node, "list") {
        if list.attribute((XSI, "nil")) == Some("true") {
            return Ok(Value::Null);
        }
        let items: Result<Vec<_>, _> = list
            .children()
            .filter(|n| is(n, "item"))
            .map(value)
            .collect();
        return Ok(List::new(items?).into());
    }
    let components: Vec<_> = node.children().filter(|n| is(n, "component")).collect();
    if !components.is_empty() {
        let entries: Result<Vec<_>, String> = components
            .into_iter()
            .map(|c| Ok((c.attribute("name").unwrap().into(), value(c)?)))
            .collect();
        return Ok(Context::new(entries?).into());
    }
    let Some(value) = child(node, "value") else {
        return Ok(Value::Null);
    };
    if value.attribute((XSI, "nil")) == Some("true") {
        return Ok(Value::Null);
    }
    let text = value.text().unwrap_or_default();
    let kind = value.attribute((XSI, "type")).unwrap_or("xsd:string");
    match kind.rsplit(':').next().unwrap() {
        "string" => Ok(text.into()),
        "boolean" => Ok((text.trim() == "true").into()),
        "decimal" | "double" | "integer" => {
            let number: Number = text
                .trim()
                .parse()
                .map_err(|_| format!("bad number {text}"))?;
            Ok(number.into())
        }
        "date" => temporal::<Date>(text),
        "time" => temporal::<Time>(text),
        "dateTime" => temporal::<DateTime>(text),
        "duration" => {
            temporal::<DaysTimeDuration>(text).or_else(|_| temporal::<YearsMonthsDuration>(text))
        }
        other => Err(format!("type {other} is not supported")),
    }
}

fn temporal<T: FromStr + Into<Value>>(text: &str) -> Result<Value, String> {
    let value: T = text
        .trim()
        .parse()
        .map_err(|_| format!("bad temporal value {text}"))?;
    Ok(value.into())
}

/// Equal, with numbers compared to 8 decimal places: the TCK writes
/// irrational results with few digits.
fn close(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(a), Value::Number(b)) => {
            let tolerance: Number = "0.00000001".parse().unwrap();
            a.checked_sub(b)
                .is_some_and(|d| d < tolerance && -&d < tolerance)
        }
        (Value::List(a), Value::List(b)) => {
            a.items().len() == b.items().len()
                && a.items().iter().zip(b.items()).all(|(a, b)| close(a, b))
        }
        (Value::Context(a), Value::Context(b)) => {
            a.entries().len() == b.entries().len()
                && a.entries()
                    .iter()
                    .all(|(k, a)| b.get(k).is_some_and(|b| close(a, b)))
        }
        _ => a == b,
    }
}
