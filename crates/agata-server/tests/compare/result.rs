//! What both engines have in common: the neutral form of results, and their
//! comparison with the list of expected differences.

use std::collections::{BTreeMap, BTreeSet};

use jiff::Timestamp;
use serde_json::Value;

/// What one engine did in one case, such as `variable total` → `number 5`.
pub type Results = BTreeMap<String, String>;

/// For a field that an engine does not have.
pub const NOTHING: &str = "-";

/// A difference that is there on purpose.
pub struct Expected {
    pub case: &'static str,
    pub field: &'static str,
    pub camunda: &'static str,
    pub agata: &'static str,
    /// The heading in `docs/migration-from-camunda-7.md` that explains it.
    pub section: &'static str,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Engine {
    Camunda,
    Agata,
}

impl Engine {
    fn name(self) -> &'static str {
        match self {
            Engine::Camunda => "Camunda 7",
            Engine::Agata => "Agata",
        }
    }
}

/// Why an engine has not done something. Only the kind is the same in both.
pub struct Refusal {
    pub kind: &'static str,
    /// In Agata: the `cause` or `code` of the problem, and the element. Empty for
    /// Camunda 7, which has only texts.
    pub cause: String,
    pub message: String,
}

/// What an engine has refused, by case and field.
pub type Refusals = BTreeMap<(&'static str, String), Refusal>;

/// A failure that a case is about. All others are mistakes, also if both engines
/// have the same one.
pub struct Meant {
    pub case: &'static str,
    pub field: &'static str,
    pub kind: &'static str,
    pub by: By,
}

/// Who refuses, with the cause in Agata.
#[derive(Clone, Copy)]
pub enum By {
    Both(&'static str),
    Camunda,
    Agata(&'static str),
}

/// What one engine does although the results are not compared, because the other one
/// has refused the start.
pub struct Pin {
    pub case: &'static str,
    pub engine: Engine,
    pub field: &'static str,
    pub value: &'static str,
}

/// The failures that nobody means, and the meant ones that did not occur.
pub fn unmeant(engine: Engine, refusals: &Refusals, meant: &[Meant]) -> Vec<String> {
    let mut problems = Vec::new();
    let mut occurred = BTreeSet::new();
    let cause = |meant: &Meant| match (meant.by, engine) {
        (By::Both(cause) | By::Agata(cause), Engine::Agata) => Some(cause),
        (By::Both(_) | By::Camunda, Engine::Camunda) => Some(""),
        _ => None,
    };
    for ((case, field), refusal) in refusals {
        let is_meant = |m: &Meant| {
            (m.case, m.field, m.kind) == (*case, field.as_str(), refusal.kind)
                && cause(m) == Some(&*refusal.cause)
        };
        if let Some(at) = meant.iter().position(is_meant) {
            occurred.insert(at);
        } else {
            problems.push(format!(
                "{case}: {field}: {} has {:?} ({:?}: {}). The case does not mean this",
                engine.name(),
                refusal.kind,
                refusal.cause,
                refusal.message
            ));
        }
    }
    for (at, m) in meant.iter().enumerate() {
        if let Some(cause) = cause(m)
            && !occurred.contains(&at)
        {
            problems.push(format!(
                "{}: {}: the case means {:?} ({cause:?}) in {}, but this did not occur",
                m.case,
                m.field,
                m.kind,
                engine.name()
            ));
        }
    }
    problems
}

/// The pins that do not hold.
pub fn loose(engine: Engine, results: &BTreeMap<&str, Results>, pins: &[Pin]) -> Vec<String> {
    let value = |pin: &Pin| results.get(pin.case).and_then(|case| case.get(pin.field));
    pins.iter()
        .filter(|pin| pin.engine == engine && value(pin).is_none_or(|value| value != pin.value))
        .map(|pin| {
            format!(
                "{}: {}: {} has {:?}, but {:?} is pinned",
                pin.case,
                pin.field,
                engine.name(),
                value(pin),
                pin.value
            )
        })
        .collect()
}

/// Compares the results of all cases, and returns what is wrong: differences that
/// nobody expects, and expected ones that did not occur.
pub fn problems(
    camunda: &BTreeMap<&str, Results>,
    agata: &BTreeMap<&str, Results>,
    expected: &[Expected],
) -> Vec<String> {
    let mut problems = Vec::new();
    let mut occurred = BTreeSet::new();
    let none = Results::new();
    let cases: BTreeSet<&str> = camunda.keys().chain(agata.keys()).copied().collect();
    for case in cases {
        let left = camunda.get(case).unwrap_or(&none);
        let right = agata.get(case).unwrap_or(&none);
        let fields: BTreeSet<&String> = left.keys().chain(right.keys()).collect();
        // If only one engine refuses the model or the start, the other one alone goes
        // on, and everything after it differs.
        let refused = ["deploy", "start"]
            .into_iter()
            .find(|&field| left.get(field) != right.get(field));
        for field in fields {
            if refused.is_some_and(|refused| refused != field) {
                continue;
            }
            let of = |results: &Results| results.get(field).map_or(NOTHING, |v| v).to_owned();
            let (left, right) = (of(left), of(right));
            if left == right {
                continue;
            }
            let is_expected = |e: &Expected| {
                (e.case, e.field, e.camunda, e.agata) == (case, field.as_str(), &*left, &*right)
            };
            if let Some(at) = expected.iter().position(is_expected) {
                occurred.insert(at);
            } else {
                problems.push(format!(
                    "{case}: {field}: Camunda 7 has {left:?}, Agata has {right:?}. This is not expected"
                ));
            }
        }
    }
    for (at, e) in expected.iter().enumerate() {
        if !occurred.contains(&at) {
            problems.push(format!(
                "{}: {}: the list expects {:?} in Camunda 7 and {:?} in Agata, but this did not occur",
                e.case, e.field, e.camunda, e.agata
            ));
        }
    }
    problems
}

/// A number as short as possible, so that 5 and 5.0 are the same.
pub fn number(text: &str) -> String {
    let (sign, rest) = text
        .strip_prefix('-')
        .map_or(("", text), |rest| ("-", rest));
    let (digits, exponent) = rest.split_once(['e', 'E']).unwrap_or((rest, "0"));
    let exponent: i32 = exponent.parse().expect("an exponent");
    let (whole, fraction) = digits.split_once('.').unwrap_or((digits, ""));
    let digits = format!("{whole}{fraction}");
    // Where the point belongs among the digits.
    let point = i32::try_from(whole.len()).expect("a short number") + exponent;
    let (whole, fraction) = match usize::try_from(point) {
        Ok(point) if point >= digits.len() => (format!("{digits:0<point$}"), String::new()),
        Ok(point) => (digits[..point].to_owned(), digits[point..].to_owned()),
        Err(_) => {
            let zeros = "0".repeat(point.unsigned_abs() as usize);
            (String::new(), format!("{zeros}{digits}"))
        }
    };
    let whole = whole.trim_start_matches('0');
    let whole = if whole.is_empty() { "0" } else { whole };
    let fraction = fraction.trim_end_matches('0');
    match (whole, fraction) {
        ("0", "") => "0".to_owned(),
        (_, "") => format!("{sign}{whole}"),
        _ => format!("{sign}{whole}.{fraction}"),
    }
}

/// A moment in UTC, whichever way the engine writes it.
pub fn moment(text: &str) -> String {
    let moment: Timestamp = text
        .parse()
        .or_else(|_| Timestamp::strptime("%Y-%m-%dT%H:%M:%S%.f%z", text))
        .unwrap_or_else(|error| panic!("{text:?} is no moment: {error}"));
    moment.to_string()
}

/// A due date. If it is still to come, only the number of days counts, because the
/// engines do not calculate it at the same time. Cases about time zones use dates that
/// have passed.
pub fn due(text: &str, now: Timestamp) -> String {
    let at: Timestamp = moment(text).parse().expect("a moment");
    if at <= now {
        return at.to_string();
    }
    let hours = at.duration_since(now).as_hours();
    format!("in {} days", (hours + 12) / 24)
}

/// Optional texts of an answer.
pub fn text_or_nothing(value: &Value) -> String {
    match value {
        Value::Null => NOTHING.to_owned(),
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// Sorted, because the order means nothing. A blank name is not the same as none.
pub fn sorted(mut names: Vec<String>) -> String {
    for name in &mut names {
        if name.trim().is_empty() {
            *name = format!("{name:?}");
        }
    }
    names.sort();
    names.join(", ")
}
