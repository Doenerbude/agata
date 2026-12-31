//! `agata instances`, `agata instance` and `agata tasks`: what a server has (API-2).

use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::value::RawValue;
use uuid::Uuid;

use super::answer::{AtMost, Object};
use super::server::{Lines, Printed, Server, ServerArgs, ServerError, Stop, add_up, report};
use super::{Failure, Report, to_json};

pub(super) const STUCK: &str =
    "note: it can never go on, because only joins wait that nothing can reach";

/// The most entries that a server puts on one page.
const PAGE: usize = 100;

/// A page can be empty although there are more, so entries alone do not end a list.
const MAX_PAGES: usize = 100;

/// The most elements of an instance that are shown, and the most missing flows of each. A
/// server sends fewer elements.
const MAX_WAITING: usize = 1000;

#[derive(clap::Args)]
struct ListArgs {
    /// Most entries that are read, up to 1000
    #[arg(long, value_name = "NUMBER", default_value_t = 50, value_parser = clap::value_parser!(u16).range(1..=1000))]
    limit: u16,
    /// Go on behind an earlier list, with its `next` and the same filters
    #[arg(long, value_name = "NEXT")]
    after: Option<String>,
    #[command(flatten)]
    server: ServerArgs,
}

#[derive(clap::Args)]
pub struct InstancesArgs {
    /// Only those in this state: active, completed or terminated
    #[arg(long)]
    state: Option<String>,
    /// Only those of this process: its ID in the model
    #[arg(long, conflicts_with = "business_key")]
    key: Option<String>,
    /// Only those with exactly this business key
    #[arg(long, value_name = "NAME")]
    business_key: Option<String>,
    #[command(flatten)]
    list: ListArgs,
}

#[derive(clap::Args)]
pub struct InstanceArgs {
    /// ID of the process instance
    id: Uuid,
    #[command(flatten)]
    server: ServerArgs,
}

#[derive(clap::Args)]
pub struct TasksArgs {
    /// Only those of this process instance
    #[arg(long, value_name = "ID", conflicts_with = "assignee")]
    instance: Option<Uuid>,
    /// Only those of this user, without those that the user could take
    #[arg(long, value_name = "USER")]
    assignee: Option<String>,
    #[command(flatten)]
    list: ListArgs,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Definition {
    id: String,
    key: String,
    version: i64,
}

impl Definition {
    fn to_text(&self) -> String {
        format!("'{}' version {}", self.key, self.version)
    }
}

/// An instance of a list, and with `waiting` one alone.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Instance {
    id: String,
    #[serde(default)]
    definition: Definition,
    #[serde(default)]
    state: String,
    #[serde(default)]
    started_at: String,
    ended_at: Option<String>,
    business_key: Option<String>,
    #[serde(default)]
    stuck: bool,
    #[serde(default)]
    waiting: AtMost<Waiting, MAX_WAITING>,
    #[serde(default)]
    more_waiting: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Waiting {
    id: String,
    #[serde(default)]
    element_id: String,
    #[serde(default)]
    element_type: String,
    #[serde(default)]
    waits_for: String,
    topic: Option<String>,
    message_name: Option<String>,
    /// The activity of a boundary event.
    attached_to: Option<String>,
    job: Option<Job>,
    missing_flows: Option<AtMost<String, MAX_WAITING>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Job {
    /// Of a timer.
    due_at: Option<String>,
    #[serde(default)]
    retries: i64,
    error: Option<JobError>,
}

#[derive(Deserialize)]
struct JobError {
    #[serde(default)]
    code: String,
    #[serde(default)]
    message: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Task {
    id: String,
    #[serde(default)]
    process_instance_id: String,
    #[serde(default)]
    definition: Definition,
    #[serde(default)]
    element_id: String,
    name: Option<String>,
    assignee: Option<String>,
    due_at: Option<String>,
}

#[derive(Deserialize)]
#[serde(bound = "T: DeserializeOwned")]
struct Page<T> {
    items: AtMost<Object<T>, PAGE>,
    next: Option<String>,
}

pub(super) fn instances(args: &InstancesArgs) -> Result<Report, Failure> {
    let filters = [
        ("state", args.state.clone()),
        ("definitionKey", args.key.clone()),
        ("businessKey", args.business_key.clone()),
    ];
    let to_text = |instance: &Instance| {
        let mut line = format!(
            "instance {}: {}, {}, started {}",
            instance.id,
            instance.state,
            instance.definition.to_text(),
            instance.started_at
        );
        if let Some(ended) = &instance.ended_at {
            line += &format!(", ended {ended}");
        }
        if let Some(key) = &instance.business_key {
            line += &format!(", business key '{key}'");
        }
        if instance.stuck {
            line += ", stuck";
        }
        line
    };
    let list = List {
        path: "/process-instances",
        name: "instances",
        nothing: "no process instances",
        to_text,
    };
    list.report(&args.list, filters)
}

pub(super) fn tasks(args: &TasksArgs) -> Result<Report, Failure> {
    let filters = [
        ("processInstanceId", args.instance.map(|id| id.to_string())),
        ("assignee", args.assignee.clone()),
    ];
    let to_text = |task: &Task| {
        let element = &task.element_id;
        let mut line = format!("task {}: ", task.id);
        if let Some(name) = &task.name {
            line += &format!("'{name}' at ");
        }
        line += &format!(
            "'{element}' of {}, instance {}",
            task.definition.to_text(),
            task.process_instance_id
        );
        if let Some(assignee) = &task.assignee {
            line += &format!(", assignee '{assignee}'");
        }
        if let Some(due) = &task.due_at {
            line += &format!(", due {due}");
        }
        line
    };
    let list = List {
        path: "/user-tasks",
        name: "tasks",
        nothing: "no user tasks",
        to_text,
    };
    list.report(&args.list, filters)
}

/// A list of the API. `F` writes an entry as a line.
struct List<F> {
    path: &'static str,
    /// The field in the JSON output.
    name: &'static str,
    nothing: &'static str,
    to_text: F,
}

impl<F> List<F> {
    fn report<T: DeserializeOwned, const N: usize>(
        &self,
        args: &ListArgs,
        filters: [(&'static str, Option<String>); N],
    ) -> Result<Report, Failure>
    where
        F: Fn(&T) -> String,
    {
        let filters = filters
            .into_iter()
            .filter_map(|(name, value)| Some((name, value?)));
        let result = self.read(args, filters.collect());
        report(result, self.name, true, args.server.json)
    }

    fn read<T: DeserializeOwned>(
        &self,
        args: &ListArgs,
        filters: Vec<(&'static str, String)>,
    ) -> Result<Report, Stop>
    where
        F: Fn(&T) -> String,
    {
        let server = Server::new(&args.server)?;
        let mut items: Vec<Object<T>> = Vec::new();
        let mut next = args.after.clone();
        let mut size = 0;
        for _ in 0..MAX_PAGES {
            let left = usize::from(args.limit)
                .saturating_sub(items.len())
                .min(PAGE);
            let mut query = filters.clone();
            query.push(("limit", left.to_string()));
            query.extend(next.take().map(|next| ("after", next)));
            let (page, bytes): (Page<T>, _) = server.get(self.path, &query)?;
            add_up(&mut size, bytes)?;
            if page.items.kept.len() + page.items.omitted > left {
                let why = "the answer has more entries than were asked for";
                return Err(ServerError::unusable(why));
            }
            items.extend(page.items.kept);
            next = page.next;
            if next.is_none() || items.len() >= args.limit.into() {
                break;
            }
        }
        if args.server.json {
            return json(self.name, &items, next.as_deref());
        }
        let mut lines = Lines::default();
        for item in &items {
            lines.push(&(self.to_text)(&item.value))?;
        }
        match &next {
            // People copy it into a shell.
            Some(next) if is_plain(next) => {
                lines.push(&format!(
                    "note: there can be more: go on with --after {next}"
                ))?;
            }
            Some(_) => lines.push("note: there can be more: --json has the value for --after")?,
            None if items.is_empty() => lines.push(self.nothing)?,
            None => {}
        }
        Ok(lines.done())
    }
}

/// Whether a text has no meaning in any shell, and is no option.
pub(super) fn is_plain(text: &str) -> bool {
    let is_plain = |c: char| c.is_ascii_alphanumeric() || "-_.=+/".contains(c);
    !text.starts_with('-') && !text.is_empty() && text.chars().all(is_plain)
}

fn json<T>(name: &'static str, items: &[Object<T>], next: Option<&str>) -> Result<Report, Stop> {
    let items: Vec<&RawValue> = items.iter().map(|item| &*item.raw).collect();
    let items =
        serde_json::value::to_raw_value(&items).map_err(|e| Failure::Internal(e.to_string()))?;
    let text = to_json(&Printed {
        name,
        value: Some(&items),
        next: Some(next),
        error: None,
    })?;
    Ok(Report::new(text, true))
}

pub(super) fn instance(args: &InstanceArgs) -> Result<Report, Failure> {
    report(read_instance(args), "instance", false, args.server.json)
}

fn read_instance(args: &InstanceArgs) -> Result<Report, Stop> {
    let server = Server::new(&args.server)?;
    let path = format!("/process-instances/{}", args.id);
    let (instance, _): (Object<Instance>, _) = server.get(&path, &[])?;
    if args.server.json {
        let text = to_json(&Printed {
            name: "instance",
            value: Some(&instance.raw),
            next: None,
            error: None,
        })?;
        return Ok(Report::new(text, true));
    }
    let instance = instance.value;
    let mut lines = Lines::default();
    lines.push(&format!("instance {}: {}", instance.id, instance.state))?;
    let definition = &instance.definition;
    lines.push(&format!(
        "process: {} (definition {})",
        definition.to_text(),
        definition.id
    ))?;
    if let Some(key) = &instance.business_key {
        lines.push(&format!("business key: '{key}'"))?;
    }
    lines.push(&format!("started: {}", instance.started_at))?;
    if let Some(ended) = &instance.ended_at {
        lines.push(&format!("ended: {ended}"))?;
    }
    for waiting in &instance.waiting.kept {
        let mut line = format!(
            "waits at '{}' ({}) for {}",
            waiting.element_id, waiting.element_type, waiting.waits_for
        );
        if let Some(topic) = &waiting.topic {
            line += &format!(", topic '{topic}'");
        }
        if let Some(name) = &waiting.message_name {
            line += &format!(" '{name}'");
        }
        if let Some(id) = &waiting.attached_to {
            // It can be missing if more elements wait than the server shows.
            let mut others = instance.waiting.kept.iter();
            if let Some(activity) = others.find(|other| other.id == *id) {
                line += &format!(", at '{}'", activity.element_id);
            }
        }
        if let Some(due) = waiting.job.as_ref().and_then(|job| job.due_at.as_ref()) {
            line += &format!(", due {due}");
        }
        if let Some(job) = &waiting.job {
            let retries = if job.retries == 1 { "retry" } else { "retries" };
            line += &format!(", {} {retries} left", job.retries);
        }
        lines.push(&format!("{line}, id {}", waiting.id))?;
        if let Some(error) = waiting.job.as_ref().and_then(|job| job.error.as_ref()) {
            lines.push(&format!("  error[{}]: {}", error.code, error.message))?;
        }
        if let Some(flows) = &waiting.missing_flows
            && !flows.kept.is_empty()
        {
            let mut line = format!("  missing: '{}'", flows.kept.join("', '"));
            if flows.omitted > 0 {
                line += &format!(" and {} more", flows.omitted);
            }
            lines.push(&line)?;
        }
    }
    if instance.more_waiting || instance.waiting.omitted > 0 {
        lines.push("note: more elements wait")?;
    }
    if instance.stuck {
        lines.push(STUCK)?;
    }
    Ok(lines.done())
}
