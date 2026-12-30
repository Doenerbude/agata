//! `agata start`: a new process instance with variables (ENG-1, VAR-1).

use std::path::PathBuf;

use agata_engine::expr::ExprOptions;
use serde::ser::SerializeMap;
use serde::{Deserialize, Serialize, Serializer};

use super::answer::Object;
use super::server::{KeyArgs, Lines, Printed, Server, ServerArgs, Stop, done, report};
use super::variables::{NewVariable, of_file, of_option};
use super::{Failure, Report, read, to_json};

#[derive(clap::Args)]
pub struct StartArgs {
    /// ID of the process in its model
    key: String,
    /// Variable, which is a text. With `name:type=value`, it has another type: string,
    /// number, decimal, bool, date, datetime or json. Others on this computer can see it in
    /// the list of processes, so use --vars-file for secrets
    #[arg(long = "var", value_name = "NAME=VALUE")]
    vars: Vec<String>,
    /// File with more variables as a JSON object, or `-` for stdin
    #[arg(long, value_name = "FILE")]
    vars_file: Option<PathBuf>,
    /// Name from your application, such as the number of an order
    #[arg(long, value_name = "NAME")]
    business_key: Option<String>,
    /// Version of the process [default: the latest one]
    #[arg(long, value_name = "NUMBER", value_parser = clap::value_parser!(i32).range(1..))]
    definition_version: Option<i32>,
    #[command(flatten)]
    idempotency: KeyArgs,
    #[command(flatten)]
    server: ServerArgs,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Request<'a> {
    definition_key: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    definition_version: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    business_key: Option<&'a str>,
    #[serde(serialize_with = "in_order")]
    variables: Vec<(String, NewVariable)>,
}

/// The same command always sends the same bytes: a repeated request needs that.
fn in_order<S: Serializer>(
    variables: &[(String, NewVariable)],
    serializer: S,
) -> Result<S::Ok, S::Error> {
    let mut map = serializer.serialize_map(Some(variables.len()))?;
    for (name, variable) in variables {
        map.serialize_entry(name, variable)?;
    }
    map.end()
}

#[derive(Deserialize)]
struct Started {
    id: String,
    #[serde(default)]
    state: String,
    #[serde(default)]
    stuck: bool,
}

pub(super) fn run(args: &StartArgs) -> Result<Report, Failure> {
    let result = args.idempotency.explain(start(args));
    report(result, "instance", false, args.server.json)
}

fn start(args: &StartArgs) -> Result<Report, Stop> {
    let key = args.idempotency.get()?;
    let server = Server::new(&args.server)?;
    let request = Request {
        definition_key: &args.key,
        definition_version: args.definition_version,
        business_key: args.business_key.as_deref(),
        variables: variables(args)?,
    };
    let body = serde_json::to_string(&request).map_err(|e| Failure::Internal(e.to_string()))?;
    let what = "started the process instance";
    let started: Object<Started> = server.create("/process-instances", key.clone(), body, what)?;
    let mut report = to_report(args, &started)?;
    report.unwritten = done(what, &started.value.id, &key);
    Ok(report)
}

fn to_report(args: &StartArgs, started: &Object<Started>) -> Result<Report, Stop> {
    if args.server.json {
        let text = to_json(&Printed {
            name: "instance",
            value: Some(&started.raw),
            next: None,
            error: None,
        })?;
        return Ok(Report::new(text, true));
    }
    let Started { id, state, stuck } = &started.value;
    let mut lines = Lines::default();
    lines.push(&format!("started {id}: {state}"))?;
    if *stuck {
        lines.push(super::query::STUCK)?;
    }
    Ok(lines.done())
}

fn variables(args: &StartArgs) -> Result<Vec<(String, NewVariable)>, Failure> {
    let mut variables = match &args.vars_file {
        Some(path) => {
            let max = ExprOptions::default().max_variable_size;
            let json = read(path, max)?;
            if json.len() > max {
                let message = format!("the variables are larger than {max} bytes");
                return Err(Failure::Usage(message));
            }
            of_file(&json)?
        }
        None => Vec::new(),
    };
    let mut names: std::collections::HashSet<String> =
        variables.iter().map(|(name, _)| name.clone()).collect();
    for var in &args.vars {
        let (name, variable) = of_option(var)?;
        if !names.insert(name.clone()) {
            let message = format!("there are two variables with the name '{name}'");
            return Err(Failure::Usage(message));
        }
        variables.push((name, variable));
    }
    Ok(variables)
}
