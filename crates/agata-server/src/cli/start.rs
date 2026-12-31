//! `agata start`: a new process instance with variables (ENG-1, VAR-1).

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::answer::Object;
use super::server::{KeyArgs, Lines, Printed, Server, ServerArgs, Stop, done, report};
use super::variables::{NewVariable, in_order, of_options};
use super::{Failure, Report, to_json};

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
        variables: of_options("--var", &args.vars, args.vars_file.as_deref())?,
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
