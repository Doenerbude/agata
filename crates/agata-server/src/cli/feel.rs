//! `agata feel`: the result of one FEEL expression (ENG-12).

use std::io::Write;
use std::path::PathBuf;

use agata_engine::expr::{ExprOptions, compile_error_code, position, warning_code};
use agata_engine::feel::{
    Context, EvalContext, Evaluated, Names, Now, Value, Warning, WarningKind, compile,
};
use agata_engine::model::{Code, Severity};
use agata_engine::{Clock, SystemClock};
use serde::ser::Error;
use serde::{Serialize, Serializer};
use serde_json::value::RawValue;

use super::{
    Failure, JSON_VERSION, MAX_OUTPUT, Output, Problem, Report, TooLong, is_valid, read, to_json,
    to_line, variables,
};

#[derive(clap::Args)]
pub struct FeelArgs {
    /// FEEL expression, without the leading `=` of a model
    #[arg(allow_hyphen_values = true)]
    expression: String,
    /// Variables as a JSON object
    #[arg(long, value_name = "JSON", conflicts_with = "vars_file")]
    vars: Option<String>,
    /// File with the variables as a JSON object, or `-` for stdin
    #[arg(long, value_name = "FILE")]
    vars_file: Option<PathBuf>,
    /// Print JSON for programs
    #[arg(long)]
    json: bool,
}

#[derive(Serialize)]
struct Json<'a> {
    version: u32,
    valid: bool,
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    kind: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    value: Option<JsonValue<'a>>,
    problems: &'a [Problem],
}

pub(super) fn run(args: &FeelArgs) -> Result<Report, Failure> {
    let options = ExprOptions::default();
    let variables = match (&args.vars, &args.vars_file) {
        (Some(json), _) => variables::parse(json.as_bytes(), &options)?,
        (None, Some(path)) => variables::parse(&read(path, options.max_variable_size)?, &options)?,
        (None, None) => Context::new([]),
    };
    let (value, mut problems) = match evaluate(&args.expression, &variables, &options) {
        Ok(Evaluated {
            value, warnings, ..
        }) => {
            let warnings = warnings.into_iter();
            let problems = warnings.map(|w| warning(&args.expression, w)).collect();
            (Some(value), problems)
        }
        Err(problem) => (None, vec![problem]),
    };
    let text = match render(value.as_ref(), &problems, args.json) {
        Ok(text) => text,
        Err(TooLong) => {
            let message = format!("the result is longer than {MAX_OUTPUT} bytes");
            problems.push(failed(Code::FeelLimit.as_str(), message));
            render(None, &problems, args.json)?
        }
    };
    let valid = is_valid(&problems);
    Ok(Report::new(text, valid))
}

/// The whole output, or nothing if it is too long.
fn render(value: Option<&Value>, problems: &[Problem], json: bool) -> Result<String, TooLong> {
    if json {
        return to_json(&Json {
            version: JSON_VERSION,
            valid: is_valid(problems),
            kind: value.map(Value::type_name),
            value: value.map(JsonValue),
            problems,
        });
    }
    let mut text = value.map(to_line).transpose()?.unwrap_or_default();
    text.extend(problems.iter().map(Problem::to_text));
    Ok(text)
}

fn evaluate(
    source: &str,
    variables: &Context,
    options: &ExprOptions,
) -> Result<Evaluated, Problem> {
    // As in a model, a name is one identifier (ADR-0038 point 1).
    let expression = compile(source, &Names::default(), &options.limits).map_err(|error| {
        let code = compile_error_code(&error).as_str();
        at(
            source,
            error.span.start,
            code,
            Severity::Error,
            error.message,
        )
    })?;
    let instant = SystemClock.now();
    let now = Now::new(
        instant.as_second(),
        instant.subsec_nanosecond(),
        &options.default_zone,
    )
    .map_err(|error| failed(warning_code(WarningKind::NoResult), error.to_string()))?;
    let context = EvalContext {
        variables,
        limits: &options.limits,
        now: &now,
    };
    expression
        .evaluate(&context)
        .map_err(|limit| failed(Code::FeelLimit.as_str(), limit.to_string()))
}

fn warning(source: &str, warning: Warning) -> Problem {
    let code = warning_code(warning.kind);
    let start = warning.span.start;
    at(source, start, code, Severity::Warning, warning.message)
}

fn at(
    source: &str,
    start: usize,
    code: &'static str,
    severity: Severity,
    message: String,
) -> Problem {
    let (line, column) = position(source, (1, 1), start);
    Problem {
        code,
        severity,
        element: None,
        line: Some(line),
        column: Some(column),
        message,
    }
}

/// An error of the whole expression.
fn failed(code: &'static str, message: String) -> Problem {
    Problem {
        code,
        severity: Severity::Error,
        element: None,
        line: None,
        column: None,
        message,
    }
}

/// A FEEL value as JSON. The recursion is as deep as the value, which
/// `max_value_depth` limits.
struct JsonValue<'a>(&'a Value);

impl Serialize for JsonValue<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self.0 {
            Value::Null => serializer.serialize_unit(),
            Value::Boolean(value) => serializer.serialize_bool(*value),
            // Every digit, not an `f64`.
            Value::Number(number) => RawValue::from_string(number.to_string())
                .map_err(S::Error::custom)?
                .serialize(serializer),
            Value::String(text) => serializer.serialize_str(text),
            Value::List(list) => serializer.collect_seq(list.items().iter().map(JsonValue)),
            Value::Context(context) => {
                let entries = context.entries().iter();
                serializer.collect_map(entries.map(|(key, value)| (&**key, JsonValue(value))))
            }
            // A date, time or duration is its text, and a range is FEEL.
            other => {
                let mut output = Output::default();
                write!(output, "{other}").map_err(S::Error::custom)?;
                let feel = std::str::from_utf8(&output.0).map_err(S::Error::custom)?;
                let text = feel
                    .strip_prefix("@\"")
                    .and_then(|text| text.strip_suffix('"'));
                serializer.serialize_str(text.unwrap_or(feel))
            }
        }
    }
}
