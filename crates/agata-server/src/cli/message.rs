//! `agata message`: a message for the one that waits for it (MSG-1, ADR-0078).

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::answer::Object;
use super::server::{KeyArgs, Lines, Printed, Server, ServerArgs, Stop, done, report};
use super::variables::{NewVariable, in_order, of_options};
use super::{Failure, Report, to_json};

#[derive(clap::Args)]
pub struct MessageArgs {
    /// Name of the message in the model
    name: String,
    /// Business key of the process instance
    #[arg(long, value_name = "NAME")]
    business_key: Option<String>,
    /// ID of the process instance
    #[arg(long, value_name = "ID")]
    instance: Option<String>,
    /// Value that a variable of the process instance has to have. As in --var, it is a text or
    /// has the form `name:type=value`, and others on this computer can see it
    #[arg(long = "match", value_name = "NAME=VALUE")]
    matches: Vec<String>,
    /// The same for a variable of the element that waits, such as an input parameter.
    /// Others on this computer can see it
    #[arg(long = "local-match", value_name = "NAME=VALUE")]
    local_matches: Vec<String>,
    /// Variable for the process instance, which is a text. With `name:type=value`, it has
    /// another type: string, number, decimal, bool, date, datetime or json. Others on this
    /// computer can see it in the list of processes, so use --vars-file for secrets
    #[arg(long = "var", value_name = "NAME=VALUE")]
    vars: Vec<String>,
    /// File with more variables as a JSON object, or `-` for stdin
    #[arg(long, value_name = "FILE")]
    vars_file: Option<PathBuf>,
    /// Variable that only the element that receives the message sees. Others on this computer
    /// can see it in the list of processes
    #[arg(long = "local-var", value_name = "NAME=VALUE")]
    local_vars: Vec<String>,
    #[command(flatten)]
    idempotency: KeyArgs,
    #[command(flatten)]
    server: ServerArgs,
}

type Variables = Vec<(String, NewVariable)>;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Request<'a> {
    name: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    business_key: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    process_instance_id: Option<&'a str>,
    #[serde(serialize_with = "in_order", skip_serializing_if = "Vec::is_empty")]
    correlation_variables: Variables,
    #[serde(serialize_with = "in_order", skip_serializing_if = "Vec::is_empty")]
    local_correlation_variables: Variables,
    #[serde(serialize_with = "in_order", skip_serializing_if = "Vec::is_empty")]
    variables: Variables,
    #[serde(serialize_with = "in_order", skip_serializing_if = "Vec::is_empty")]
    local_variables: Variables,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Sent {
    #[serde(default)]
    result: String,
    process_instance_id: String,
    #[serde(default)]
    state: String,
    #[serde(default)]
    stuck: bool,
}

pub(super) fn run(args: &MessageArgs) -> Result<Report, Failure> {
    let result = args.idempotency.explain(send(args));
    report(result, "message", false, args.server.json)
}

fn send(args: &MessageArgs) -> Result<Report, Stop> {
    let key = args.idempotency.get()?;
    let server = Server::new(&args.server)?;
    let request = Request {
        name: &args.name,
        business_key: args.business_key.as_deref(),
        process_instance_id: args.instance.as_deref(),
        correlation_variables: of_options("--match", &args.matches, None)?,
        local_correlation_variables: of_options("--local-match", &args.local_matches, None)?,
        variables: of_options("--var", &args.vars, args.vars_file.as_deref())?,
        local_variables: of_options("--local-var", &args.local_vars, None)?,
    };
    let body = serde_json::to_string(&request).map_err(|e| Failure::Internal(e.to_string()))?;
    let what = "given the message to the process instance";
    let sent: Object<Sent> = server.change("/messages", key.clone(), body, what)?;
    let mut report = to_report(args, &sent)?;
    report.unwritten = done(what, &sent.value.process_instance_id, &key);
    Ok(report)
}

fn to_report(args: &MessageArgs, sent: &Object<Sent>) -> Result<Report, Stop> {
    if args.server.json {
        let text = to_json(&Printed {
            name: "message",
            value: Some(&sent.raw),
            next: None,
            error: None,
        })?;
        return Ok(Report::new(text, true));
    }
    let Sent {
        result,
        process_instance_id: id,
        state,
        stuck,
    } = &sent.value;
    let mut lines = Lines::default();
    lines.push(&format!("{result} by {id}: {state}"))?;
    if *stuck {
        lines.push(super::query::STUCK)?;
    }
    Ok(lines.done())
}
