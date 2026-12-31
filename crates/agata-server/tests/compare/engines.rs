//! One adapter for each engine, and the program that sends a case through one.

use std::collections::{BTreeMap, HashMap};
use std::net::SocketAddr;

use jiff::{SignedDuration, Timestamp};
use serde_json::{Map, Value, json};
use sqlx::Row;

use super::cases::{Case, In, Next, Sent, Step, Vars};
use super::common::{self, Answer, Test, text, until};
use super::result::{
    NOTHING, Refusal, Refusals, Results, due, moment, number, sorted, text_or_nothing,
};

const LONG_LOCK: u64 = 600_000;
const SHORT_LOCK: u64 = 1_000;

type Done<T = ()> = Result<T, Refusal>;

/// A user task or an external task, with what a person or worker gets.
pub struct Task {
    pub id: String,
    pub element: String,
    pub fields: Vec<(String, String)>,
}

pub struct Wanted<'a> {
    pub worker: &'a str,
    pub topics: &'a [&'a str],
    pub variables: Option<&'a [&'a str]>,
    pub lock: u64,
}

pub struct Job {
    pub id: String,
    pub element: String,
    pub retries: i64,
    pub due: Option<Timestamp>,
}

fn hours_until(due: Timestamp) -> i64 {
    let pause = due.duration_since(Timestamp::now());
    (pause.as_mins() + 30).div_euclid(60)
}

impl Job {
    /// Nobody runs it now, nor in the next seconds: an empty entry of a retry cycle
    /// is a pause of 1 second in Agata and none in Camunda 7.
    fn rests(&self) -> bool {
        let soon = Timestamp::now() + SignedDuration::from_secs(5);
        self.retries == 0 || self.due.is_some_and(|due| due > soon)
    }

    /// The engines do not calculate the pause at the same time, so only hours count.
    /// After a short pause, the next attempt can come at any moment, so the number of
    /// those that are left does not count.
    fn text(&self) -> String {
        let left = self.retries;
        let pause = self.due.map(hours_until);
        match (left, pause) {
            (0, None) => "no attempts left".into(),
            (0, Some(pause)) => format!("no attempts left, due in {pause} h"),
            (_, None | Some(0)) => "attempts left, soon".into(),
            (_, Some(pause)) => format!("{left} attempts left, in {pause} h"),
        }
    }
}

/// What both REST APIs can do.
pub trait Api {
    async fn deploy(&self, name: &str, xml: &str) -> Done;
    async fn start(&self, key: &str, vars: Vars) -> Done<String>;
    async fn user_tasks(&self, instance: &str) -> Vec<Task>;
    async fn complete_user(&self, id: &str, vars: Vars) -> Done;
    async fn fetch(&self, wanted: &Wanted<'_>) -> Vec<Task>;
    async fn complete_external(&self, id: &str, worker: &str, vars: Vars, local: Vars) -> Done;
    async fn fail(&self, id: &str, worker: &str, retries: u32) -> Done;
    /// The elements that wait for a worker, with their topics.
    async fn topics(&self, instance: &str) -> Vec<(String, String)>;
    /// Camunda 7 can skip the output parameters of the tasks that still wait.
    async fn cancel(&self, instance: &str, skip_outputs: bool) -> Done;
    async fn message(&self, instance: &str, sent: &Sent) -> Done;
    /// `active`, `completed` or `terminated`.
    async fn state(&self, instance: &str) -> String;
    /// Each element that ran, with the state of each run.
    async fn elements(&self, instance: &str) -> Vec<(String, String)>;
    /// The jobs of async boundaries and timers.
    async fn jobs(&self, instance: &str) -> Vec<Job>;
    /// How often a timer has started this process, and when it does next.
    async fn starts(&self, key: &str) -> (u64, Option<Timestamp>);
    /// Sets the attempts that a job has left, and makes it due.
    async fn set_retries(&self, job: &str, retries: i64) -> Done;
    /// The variables of the process instance, not those of its tasks.
    async fn variables(&self, instance: &str) -> Vec<(String, String)>;
}

/// Runs all cases, one after another.
pub async fn run_all(
    api: &impl Api,
    cases: &[Case],
) -> (BTreeMap<&'static str, Results>, Refusals) {
    let mut all = BTreeMap::new();
    let mut refusals = Refusals::new();
    for case in cases {
        let mut run = Run {
            api,
            case,
            results: Results::new(),
            refusals: &mut refusals,
            seen: Vec::new(),
        };
        run.all_steps().await;
        let results = run.results;
        assert!(
            all.insert(case.name, results).is_none(),
            "{} is there twice",
            case.name
        );
    }
    (all, refusals)
}

/// One case in one engine.
struct Run<'a, A> {
    api: &'a A,
    case: &'a Case,
    results: Results,
    refusals: &'a mut Refusals,
    /// The user tasks so far: ID and element.
    seen: Vec<(String, String)>,
}

impl<A: Api> Run<'_, A> {
    /// Keeps whether something was done or refused.
    fn note<T>(&mut self, field: String, done: Done<T>) -> Option<T> {
        let (kind, value) = match done {
            Ok(value) => ("ok", Some(value)),
            Err(refusal) => {
                let kind = refusal.kind;
                self.refusals
                    .insert((self.case.name, field.clone()), refusal);
                (kind, None)
            }
        };
        self.results.insert(field, kind.to_owned());
        value
    }

    async fn all_steps(&mut self) {
        let (api, case) = (self.api, self.case);
        let deployed = api.deploy(case.name, &case.xml()).await;
        if self.note("deploy".into(), deployed).is_none() {
            return;
        }
        if let Some(next) = case.by_timer {
            return self.see_starts(next).await;
        }
        let started = api.start(case.name, case.vars).await;
        let Some(instance) = self.note("start".into(), started) else {
            return;
        };

        // The IDs of the tasks that workers have got, by element.
        let mut fetched: HashMap<String, String> = HashMap::new();
        self.see_jobs(0, &instance).await;
        self.see_tasks(0, &instance).await;
        for (at, step) in case.steps.iter().enumerate() {
            let at = at + 1;
            let external = |element: &str| {
                fetched
                    .get(element)
                    .unwrap_or_else(|| panic!("{}: nobody has {element}", case.name))
            };
            let (what, done) = match step {
                Step::User(element, vars) => {
                    let tasks = api.user_tasks(&instance).await;
                    let task = tasks.iter().find(|task| task.element == *element);
                    let done = match task {
                        Some(task) => api.complete_user(&task.id, vars).await,
                        None => Err(Refusal {
                            kind: "no such task",
                            cause: "not waiting".into(),
                            message: String::new(),
                        }),
                    };
                    (format!("user completes {element}"), done)
                }
                Step::Done(worker, element, vars, local) => {
                    let done = api
                        .complete_external(external(element), worker, vars, local)
                        .await;
                    (format!("{worker} completes {element}"), done)
                }
                Step::Failed(worker, element, retries) => {
                    let done = api.fail(external(element), worker, *retries).await;
                    (format!("{worker} fails {element}"), done)
                }
                Step::Again(element) => {
                    let jobs = api.jobs(&instance).await;
                    let job = jobs.iter().find(|job| job.element == *element);
                    let job = job.unwrap_or_else(|| panic!("{}: no job", case.name));
                    let done = api.set_retries(&job.id, job.retries).await;
                    if done.is_ok() {
                        // Until then, the due time of before could still be seen.
                        until("the job has failed again", async || {
                            let jobs = api.jobs(&instance).await;
                            jobs.iter().all(|now| now.retries < job.retries)
                        })
                        .await;
                    }
                    (format!("again {element}"), done)
                }
                Step::Message(sent) => {
                    let done = api.message(&instance, sent).await;
                    (format!("message {}", sent.name), done)
                }
                Step::Cancel => ("cancel".to_owned(), api.cancel(&instance, false).await),
                Step::CancelWithoutOutputs => {
                    ("cancel".to_owned(), api.cancel(&instance, true).await)
                }
                fetch => {
                    let (worker, tasks) = take(api, fetch).await;
                    let order: Vec<&str> = tasks.iter().map(|task| &*task.element).collect();
                    let order = if order.is_empty() {
                        NOTHING.into()
                    } else {
                        order.join(", ")
                    };
                    self.results.insert(format!("{at} {worker} gets"), order);
                    for task in tasks {
                        for (field, value) in task.fields {
                            self.results.insert(
                                format!("{at} {worker} gets {}: {field}", task.element),
                                value,
                            );
                        }
                        fetched.insert(task.element, task.id);
                    }
                    continue;
                }
            };
            self.note(format!("{at} {what}"), done);
            self.see_jobs(at, &instance).await;
            self.see_tasks(at, &instance).await;
        }
        self.see_end(&instance).await;
    }

    /// Waits until the next start by the timer is far away, or there is none.
    async fn see_starts(&mut self, next: Next) {
        let mut last = (u64::MAX, None);
        until("the starts rest", async || {
            let now = self.api.starts(self.case.name).await;
            let soon = Timestamp::now() + SignedDuration::from_secs(5);
            let rests = now == last && now.1.is_none_or(|due| due > soon);
            last = now;
            rests
        })
        .await;
        let (count, due) = last;
        let due = due.map_or(NOTHING.into(), |due| match next {
            Next::Moment => due.to_string(),
            Next::Hours => format!("in {} h", hours_until(due)),
        });
        self.results.insert("starts".into(), count.to_string());
        self.results.insert("next start".into(), due);
    }

    /// Waits until no job runs or is due, and keeps those that have failed.
    async fn see_jobs(&mut self, at: usize, instance: &str) {
        let has_job = |mark| self.case.nodes.contains(mark);
        if !has_job("camunda:async") && !has_job("timerEventDefinition") {
            return;
        }
        let mut jobs = Vec::new();
        until("the jobs rest", async || {
            jobs = self.api.jobs(instance).await;
            jobs.iter().all(Job::rests)
        })
        .await;
        let mut texts: BTreeMap<&str, Vec<String>> = BTreeMap::new();
        for job in &jobs {
            texts.entry(&job.element).or_default().push(job.text());
        }
        for (element, texts) in texts {
            let mut texts = texts;
            texts.sort();
            // Each job of an element counts, also if they are the same.
            self.results
                .insert(format!("{at} job {element}"), texts.join("; "));
        }
    }

    async fn see_end(&mut self, instance: &str) {
        let (api, results) = (self.api, &mut self.results);
        let state = api.state(instance).await;
        let mut runs: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (element, state) in api.elements(instance).await {
            runs.entry(element).or_default().push(state);
        }
        for (element, states) in runs {
            results.insert(format!("element {element}"), sorted(states));
        }
        for (name, value) in api.variables(instance).await {
            let is_it = |(other, value): &(&str, In)| *other == name && matches!(value, In::Soon);
            if self.case.vars.iter().any(is_it) {
                continue;
            }
            results.insert(format!("variable {name}"), value);
        }
        // A worker of a later case must not get the tasks of this one.
        if state == "active" {
            api.cancel(instance, true)
                .await
                .unwrap_or_else(|r| panic!("{}: {}", self.case.name, r.message));
        }
        results.insert("state".into(), state);
    }

    /// Keeps which user tasks wait after a step, what a person sees when one
    /// appears, and the topics of external tasks.
    async fn see_tasks(&mut self, at: usize, instance: &str) {
        let tasks = self.api.user_tasks(instance).await;
        if !tasks.is_empty() {
            let waiting = tasks.iter().map(|task| task.element.clone()).collect();
            self.results
                .insert(format!("{at} waiting user tasks"), sorted(waiting));
        }
        for task in tasks {
            if self.seen.iter().any(|(id, _)| *id == task.id) {
                continue;
            }
            let earlier = self.seen.iter().filter(|(_, e)| *e == task.element).count();
            let round = if earlier == 0 {
                String::new()
            } else {
                format!(" ({})", earlier + 1)
            };
            for (field, value) in task.fields {
                self.results
                    .insert(format!("task {}{round}: {field}", task.element), value);
            }
            self.seen.push((task.id, task.element));
        }
        for (element, topic) in self.api.topics(instance).await {
            self.results
                .entry(format!("external {element}: topic"))
                .or_insert(topic);
        }
    }
}

async fn take(api: &impl Api, step: &Step) -> (&'static str, Vec<Task>) {
    let one;
    let (worker, topics, variables, lock, wait) = match step {
        Step::Fetch(worker, topics) => (*worker, *topics, None, LONG_LOCK, false),
        Step::FetchOnly(worker, topic, names) => {
            one = [*topic];
            (*worker, &one[..], Some(*names), LONG_LOCK, false)
        }
        Step::FetchShortly(worker, topic) => {
            one = [*topic];
            (*worker, &one[..], None, SHORT_LOCK, false)
        }
        Step::FetchWhenFree(worker, topic) => {
            one = [*topic];
            (*worker, &one[..], None, LONG_LOCK, true)
        }
        _ => unreachable!("not a fetch"),
    };
    let wanted = Wanted {
        worker,
        topics,
        variables,
        lock,
    };
    let mut tasks = api.fetch(&wanted).await;
    if wait {
        until("a task is free", async || {
            if tasks.is_empty() {
                tasks = api.fetch(&wanted).await;
            }
            !tasks.is_empty()
        })
        .await;
    }
    (worker, tasks)
}

fn list(value: &Value) -> &[Value] {
    value
        .as_array()
        .unwrap_or_else(|| panic!("no list: {value}"))
}

fn fields(value: &Value) -> &Map<String, Value> {
    value
        .as_object()
        .unwrap_or_else(|| panic!("no object: {value}"))
}

fn due_or_nothing(value: &Value) -> String {
    let now = Timestamp::now();
    value.as_str().map_or(NOTHING.into(), |text| due(text, now))
}

fn optional_moment(value: &Value) -> Option<Timestamp> {
    let text = value.as_str()?;
    Some(moment(text).parse().expect("a moment"))
}

fn object(vars: Vars, to_json: impl Fn(In) -> Value) -> Value {
    vars.iter()
        .map(|&(name, value)| (name.to_owned(), to_json(value)))
        .collect::<Map<_, _>>()
        .into()
}

/// [`In::Soon`], without parts of a second.
fn soon() -> String {
    let seconds = Timestamp::now().as_second() + 4;
    let at = Timestamp::from_second(seconds).expect("a moment");
    at.to_string()
}

fn parsed(text: &str) -> Value {
    serde_json::from_str(text).unwrap_or_else(|error| panic!("no JSON: {text:?}: {error}"))
}

// ───────────────────────────── Agata ─────────────────────────────

impl In {
    fn to_agata(self) -> Value {
        match self {
            In::Null => json!({"type": "null", "value": null}),
            In::Bool(value) => json!({"value": value}),
            In::Text(value) => json!({"value": value}),
            In::Int(value) => json!({"value": value}),
            In::Long(value) => json!({"value": value}),
            In::Double(value) => json!({"value": value}),
            In::Soon => json!({"value": soon()}),
            In::Moment(value) => json!({"type": "datetime", "value": format!("{value}Z")}),
            In::Json(value) | In::Object(value) => json!({"type": "json", "value": parsed(value)}),
        }
    }

    fn to_camunda(self) -> Value {
        match self {
            In::Null => json!({"type": "Null", "value": null}),
            In::Bool(value) => json!({"type": "Boolean", "value": value}),
            In::Text(value) => json!({"type": "String", "value": value}),
            In::Int(value) => json!({"type": "Integer", "value": value}),
            In::Long(value) => json!({"type": "Long", "value": value}),
            In::Double(value) => json!({"type": "Double", "value": value}),
            In::Soon => json!({"type": "String", "value": soon()}),
            In::Moment(value) => json!({"type": "Date", "value": format!("{value}.000+0000")}),
            In::Json(value) => json!({"type": "Json", "value": value}),
            In::Object(value) => {
                let is_list = parsed(value).is_array();
                let class = if is_list {
                    "java.util.ArrayList"
                } else {
                    "java.util.LinkedHashMap"
                };
                json!({"type": "Object", "value": value, "valueInfo": {
                    "objectTypeName": class, "serializationDataFormat": "application/json"}})
            }
        }
    }
}

fn from_agata(variable: &Value) -> String {
    let value = &variable["value"];
    let plain = || {
        value
            .as_str()
            .map_or_else(|| value.to_string(), str::to_owned)
    };
    match variable["type"].as_str().expect("a type") {
        "null" => "null".into(),
        "number" | "decimal" => format!("number {}", number(&plain())),
        "datetime" => format!("date {}", moment(&plain())),
        "string" => format!("text {}", plain()),
        kind => format!("{kind} {}", plain()),
    }
}

fn agata_refusal(answer: &Answer) -> Refusal {
    let problem = answer.json();
    let kind = match problem["code"].as_str().expect("a code") {
        "execution-failed" | "invalid-model" => "refused",
        "task-not-locked" => "not locked",
        "no-such-task" => "no such task",
        "no-receiver" => "nobody waits",
        "several-receivers" => "several wait",
        other => panic!("{other} is no result of a case: {answer:?}"),
    };
    let part = |name: &str| problem[name].as_str();
    let cause = part("cause").or(part("code")).unwrap_or_default();
    let cause = match part("elementId") {
        Some(element) => format!("{cause} {element}"),
        None => cause.to_owned(),
    };
    let message = part("detail").unwrap_or_default().to_owned();
    Refusal {
        kind,
        cause,
        message,
    }
}

fn agata_done(answer: &Answer) -> Done<Value> {
    match answer.status {
        200 | 201 => Ok(answer.json()),
        _ => Err(agata_refusal(answer)),
    }
}

impl Api for Test {
    async fn deploy(&self, _: &str, xml: &str) -> Done {
        agata_done(&self.post("/deployments", &common::deployment(xml)).await).map(drop)
    }

    async fn start(&self, key: &str, vars: Vars) -> Done<String> {
        let body = json!({"definitionKey": key, "variables": object(vars, In::to_agata)});
        let started = agata_done(&self.post("/process-instances", &body).await)?;
        Ok(text(&started["id"]))
    }

    async fn user_tasks(&self, instance: &str) -> Vec<Task> {
        let mut tasks = Vec::new();
        for waiting in list(&self.instance(instance).await["waiting"]) {
            if waiting["waitsFor"] != "user" {
                continue;
            }
            let id = text(&waiting["id"]);
            let task = self.get(&format!("/user-tasks/{id}")).await.ok(200);
            let names = |field: &str| sorted(list(&task[field]).iter().map(text).collect());
            tasks.push(Task {
                id,
                element: text(&task["elementId"]),
                fields: vec![
                    ("name".into(), text_or_nothing(&task["name"])),
                    // Agata has no such field yet. If it gets another name, change it here.
                    (
                        "documentation".into(),
                        text_or_nothing(&task["documentation"]),
                    ),
                    ("assignee".into(), text_or_nothing(&task["assignee"])),
                    ("candidate users".into(), names("candidateUsers")),
                    ("candidate groups".into(), names("candidateGroups")),
                    ("priority".into(), text_or_nothing(&task["priority"])),
                    ("due".into(), due_or_nothing(&task["dueAt"])),
                    ("follow-up".into(), due_or_nothing(&task["followUpAt"])),
                    ("form".into(), text_or_nothing(&task["formKey"])),
                ],
            });
        }
        tasks
    }

    async fn complete_user(&self, id: &str, vars: Vars) -> Done {
        let body = json!({"variables": object(vars, In::to_agata)});
        agata_done(
            &self
                .post(&format!("/user-tasks/{id}/complete"), &body)
                .await,
        )
        .map(drop)
    }

    async fn fetch(&self, wanted: &Wanted<'_>) -> Vec<Task> {
        let topic = |topic: &&str| {
            let mut topic = json!({"topic": topic, "lockDuration": wanted.lock});
            if let Some(names) = wanted.variables {
                topic["variables"] = json!(names);
            }
            topic
        };
        let topics: Vec<Value> = wanted.topics.iter().map(topic).collect();
        let body = json!({"workerId": wanted.worker, "maxTasks": 10, "topics": topics});
        let answer = self
            .post("/external-tasks/fetch-and-lock", &body)
            .await
            .ok(200);
        list(&answer["tasks"])
            .iter()
            .map(|task| external_task(task, "elementId", from_agata))
            .collect()
    }

    async fn complete_external(&self, id: &str, worker: &str, vars: Vars, local: Vars) -> Done {
        let body = json!({
            "workerId": worker,
            "variables": object(vars, In::to_agata),
            "localVariables": object(local, In::to_agata),
        });
        agata_done(
            &self
                .post(&format!("/external-tasks/{id}/complete"), &body)
                .await,
        )
        .map(drop)
    }

    async fn fail(&self, id: &str, worker: &str, retries: u32) -> Done {
        let body = json!({"workerId": worker, "retries": retries, "errorMessage": "no"});
        agata_done(
            &self
                .post(&format!("/external-tasks/{id}/failure"), &body)
                .await,
        )
        .map(drop)
    }

    async fn topics(&self, instance: &str) -> Vec<(String, String)> {
        let instance = self.instance(instance).await;
        let waiting = list(&instance["waiting"]).iter();
        waiting
            .filter(|waiting| waiting["waitsFor"] == "worker")
            .map(|waiting| {
                let topic = text_or_nothing(&waiting["topic"]);
                (text(&waiting["elementId"]), topic)
            })
            .collect()
    }

    /// Agata never sets the output parameters.
    async fn cancel(&self, instance: &str, _: bool) -> Done {
        let path = format!("/process-instances/{instance}/cancel");
        agata_done(&self.post(&path, &json!({})).await).map(drop)
    }

    async fn message(&self, instance: &str, sent: &Sent) -> Done {
        let body = json!({
            "name": sent.name,
            "processInstanceId": instance,
            "correlationVariables": object(sent.find, In::to_agata),
            "localCorrelationVariables": object(sent.find_local, In::to_agata),
            "variables": object(sent.vars, In::to_agata),
            "localVariables": object(sent.local, In::to_agata),
        });
        agata_done(&self.post("/messages", &body).await).map(drop)
    }

    async fn state(&self, instance: &str) -> String {
        text(&self.instance(instance).await["state"])
    }

    /// From the table, because the API has no route for it yet.
    async fn elements(&self, instance: &str) -> Vec<(String, String)> {
        let rows = sqlx::query(
            "SELECT element_id, state FROM hist_element_instance WHERE process_instance_id = $1::text::uuid",
        )
        .bind(instance)
        .fetch_all(&self.pool)
        .await
        .expect("the history");
        rows.iter().map(|row| (row.get(0), row.get(1))).collect()
    }

    async fn jobs(&self, instance: &str) -> Vec<Job> {
        let instance = self.instance(instance).await;
        let waiting = list(&instance["waiting"]).iter();
        waiting
            .filter(|waiting| waiting["waitsFor"] == "job" || waiting["waitsFor"] == "timer")
            .map(|waiting| {
                let job = &waiting["job"];
                Job {
                    id: text(&waiting["id"]),
                    element: text(&waiting["elementId"]),
                    retries: job["retries"].as_i64().expect("a number"),
                    due: optional_moment(&job["nextAttemptAt"]),
                }
            })
            .collect()
    }

    async fn starts(&self, key: &str) -> (u64, Option<Timestamp>) {
        let path = format!("/process-definitions?key={key}");
        let found = self.get(&path).await.ok(200);
        let id = text(&list(&found["items"])[0]["id"]);
        let path = format!("/process-definitions/{id}");
        let definition = self.get(&path).await.ok(200);
        let path = format!("/process-instances?definitionId={id}");
        let instances = self.get(&path).await.ok(200);
        assert_eq!(instances["next"], Value::Null, "more than one page");
        let count = list(&instances["items"]).len() as u64;
        // The API does not show a start that runs now.
        let planned = sqlx::query(
            "SELECT 1 FROM job WHERE definition_id = $1::text::uuid AND process_instance_id IS NOT NULL AND due_at <= now()",
        )
        .bind(&id)
        .fetch_optional(&self.pool)
        .await
        .expect("the jobs");
        let next = optional_moment(&definition["nextStartAt"]);
        (count, planned.map(|_| Timestamp::now()).or(next))
    }

    async fn set_retries(&self, job: &str, retries: i64) -> Done {
        let path = format!("/api/v1/jobs/{job}/retries");
        let body = json!({"retries": retries}).to_string();
        let request = common::request("PUT", &path, "", &body);
        agata_done(&common::raw(self.address, request.as_bytes()).await).map(drop)
    }

    async fn variables(&self, instance: &str) -> Vec<(String, String)> {
        let path = format!("/process-instances/{instance}/variables?values=true");
        let answer = self.get(&path).await.ok(200);
        assert_eq!(answer["next"], Value::Null, "more than one page");
        let variables = fields(&answer["variables"]).iter();
        variables
            .map(|(name, value)| (name.clone(), from_agata(value)))
            .collect()
    }
}

/// The fields that a worker gets have the same names in both APIs.
fn external_task(task: &Value, element: &str, convert: fn(&Value) -> String) -> Task {
    let mut seen = vec![
        ("priority".to_owned(), text_or_nothing(&task["priority"])),
        ("retries".to_owned(), text_or_nothing(&task["retries"])),
    ];
    for (name, value) in fields(&task["variables"]) {
        seen.push((format!("variable {name}"), convert(value)));
    }
    Task {
        id: text(&task["id"]),
        element: text(&task[element]),
        fields: seen,
    }
}

// ─────────────────────────── Camunda 7 ───────────────────────────

/// Camunda 7 with its REST API at `/engine-rest`.
pub struct Camunda {
    address: SocketAddr,
}

/// The only version that the list of differences is about.
const VERSION: &str = "7.24.0";

fn from_camunda(variable: &Value) -> String {
    let value = &variable["value"];
    let plain = || {
        value
            .as_str()
            .map_or_else(|| value.to_string(), str::to_owned)
    };
    match variable["type"].as_str().expect("a type") {
        "Null" => "null".into(),
        _ if value.is_null() => "null".into(),
        "Boolean" => format!("bool {value}"),
        "String" => format!("text {}", plain()),
        "Date" => format!("date {}", moment(&plain())),
        "Short" | "Integer" | "Long" | "Double" => format!("number {}", number(&plain())),
        "Json" | "Object" => format!("json {}", parsed(&plain())),
        other => format!("{other} {}", plain()),
    }
}

impl Camunda {
    /// Checks the version. The engine has to answer already.
    pub async fn connect(address: SocketAddr) -> Self {
        let camunda = Self { address };
        let version = camunda.get("/version").await;
        assert_eq!(
            version["version"], VERSION,
            "the list of differences is about {VERSION}"
        );
        camunda
    }

    async fn send(&self, method: &str, path: &str, kind: &str, body: &str) -> Answer {
        // With HTTP/1.0, no answer comes in chunks.
        let request = format!(
            "{method} /engine-rest{path} HTTP/1.0\r\nHost: localhost\r\nAccept: application/json\r\nContent-Type: {kind}\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        common::raw(self.address, request.as_bytes()).await
    }

    async fn get(&self, path: &str) -> Value {
        let answer = self.send("GET", path, "application/json", "").await;
        assert_eq!(answer.status, 200, "{path}: {answer:?}");
        answer.json()
    }

    async fn post(&self, path: &str, body: &Value) -> Done<Answer> {
        Self::done(
            self.send("POST", path, "application/json", &body.to_string())
                .await,
        )
    }

    fn done(answer: Answer) -> Done<Answer> {
        if matches!(answer.status, 200 | 204) {
            return Ok(answer);
        }
        let message = text_or_nothing(&answer.json()["message"]);
        let kind = if message.contains("It is locked by worker") {
            "not locked"
        } else if message.contains("No process definition or execution matches") {
            "nobody waits"
        } else if message.contains("executions match the correlation keys") {
            "several wait"
        } else if answer.status == 404 || message.contains("Cannot find task") {
            "no such task"
        } else if message.contains("Could not parse BPMN process") {
            "refused"
        } else if message.contains("Cannot deserialize") || message.contains("not supported") {
            // A mistake of this program must not look like a result.
            panic!("Camunda 7 does not understand the request: {answer:?}")
        } else {
            "refused"
        };
        let cause = String::new();
        Err(Refusal {
            kind,
            cause,
            message,
        })
    }
}

impl Api for Camunda {
    async fn deploy(&self, name: &str, xml: &str) -> Done {
        const LINE: &str = "agata-compare-boundary";
        let body = format!(
            "--{LINE}\r\nContent-Disposition: form-data; name=\"deployment-name\"\r\n\r\n{name}\r\n\
             --{LINE}\r\nContent-Disposition: form-data; name=\"data\"; filename=\"{name}.bpmn\"\r\nContent-Type: text/xml\r\n\r\n{xml}\r\n--{LINE}--\r\n"
        );
        let kind = format!("multipart/form-data; boundary={LINE}");
        Self::done(self.send("POST", "/deployment/create", &kind, &body).await).map(drop)
    }

    async fn start(&self, key: &str, vars: Vars) -> Done<String> {
        let body = json!({"variables": object(vars, In::to_camunda)});
        let started = self
            .post(&format!("/process-definition/key/{key}/start"), &body)
            .await?;
        Ok(text(&started.json()["id"]))
    }

    async fn user_tasks(&self, instance: &str) -> Vec<Task> {
        let mut tasks = Vec::new();
        for task in list(
            &self
                .get(&format!("/task?processInstanceId={instance}"))
                .await,
        ) {
            let id = text(&task["id"]);
            let links = self.get(&format!("/task/{id}/identity-links")).await;
            let names = |field: &str| {
                let links = list(&links)
                    .iter()
                    .filter(|link| link["type"] == "candidate");
                sorted(
                    links
                        .filter_map(|link| link[field].as_str())
                        .map(str::to_owned)
                        .collect(),
                )
            };
            tasks.push(Task {
                element: text(&task["taskDefinitionKey"]),
                fields: vec![
                    ("name".into(), text_or_nothing(&task["name"])),
                    (
                        "documentation".into(),
                        text_or_nothing(&task["description"]),
                    ),
                    ("assignee".into(), text_or_nothing(&task["assignee"])),
                    ("candidate users".into(), names("userId")),
                    ("candidate groups".into(), names("groupId")),
                    ("priority".into(), text_or_nothing(&task["priority"])),
                    ("due".into(), due_or_nothing(&task["due"])),
                    ("follow-up".into(), due_or_nothing(&task["followUp"])),
                    ("form".into(), text_or_nothing(&task["formKey"])),
                ],
                id,
            });
        }
        tasks
    }

    async fn complete_user(&self, id: &str, vars: Vars) -> Done {
        let body = json!({"variables": object(vars, In::to_camunda)});
        self.post(&format!("/task/{id}/complete"), &body)
            .await
            .map(drop)
    }

    async fn fetch(&self, wanted: &Wanted<'_>) -> Vec<Task> {
        let topic = |topic: &&str| {
            let mut topic = json!({"topicName": topic, "lockDuration": wanted.lock});
            if let Some(names) = wanted.variables {
                topic["variables"] = json!(names);
            }
            topic
        };
        let topics: Vec<Value> = wanted.topics.iter().map(topic).collect();
        let body = json!({
            "workerId": wanted.worker, "maxTasks": 10, "usePriority": true, "topics": topics,
        });
        let answer = match self.post("/external-task/fetchAndLock", &body).await {
            Ok(answer) => answer.json(),
            Err(refusal) => panic!("no tasks: {}", refusal.message),
        };
        list(&answer)
            .iter()
            .map(|task| external_task(task, "activityId", from_camunda))
            .collect()
    }

    async fn complete_external(&self, id: &str, worker: &str, vars: Vars, local: Vars) -> Done {
        let body = json!({
            "workerId": worker,
            "variables": object(vars, In::to_camunda),
            "localVariables": object(local, In::to_camunda),
        });
        self.post(&format!("/external-task/{id}/complete"), &body)
            .await
            .map(drop)
    }

    async fn fail(&self, id: &str, worker: &str, retries: u32) -> Done {
        let body = json!({
            "workerId": worker, "retries": retries, "retryTimeout": 0, "errorMessage": "no",
        });
        self.post(&format!("/external-task/{id}/failure"), &body)
            .await
            .map(drop)
    }

    async fn topics(&self, instance: &str) -> Vec<(String, String)> {
        let tasks = self
            .get(&format!("/external-task?processInstanceId={instance}"))
            .await;
        list(&tasks)
            .iter()
            .map(|task| {
                let topic = text_or_nothing(&task["topicName"]);
                (text(&task["activityId"]), topic)
            })
            .collect()
    }

    async fn cancel(&self, instance: &str, skip_outputs: bool) -> Done {
        let path = format!("/process-instance/{instance}?skipIoMappings={skip_outputs}");
        Self::done(self.send("DELETE", &path, "application/json", "").await).map(drop)
    }

    async fn message(&self, instance: &str, sent: &Sent) -> Done {
        let body = json!({
            "messageName": sent.name,
            "processInstanceId": instance,
            "correlationKeys": object(sent.find, In::to_camunda),
            "localCorrelationKeys": object(sent.find_local, In::to_camunda),
            "processVariables": object(sent.vars, In::to_camunda),
            "processVariablesLocal": object(sent.local, In::to_camunda),
        });
        self.post("/message", &body).await.map(drop)
    }

    async fn state(&self, instance: &str) -> String {
        let found = self
            .get(&format!("/history/process-instance/{instance}"))
            .await;
        match &*text(&found["state"]) {
            "ACTIVE" => "active".into(),
            "COMPLETED" => "completed".into(),
            "EXTERNALLY_TERMINATED" => "terminated".into(),
            other => other.to_owned(),
        }
    }

    async fn elements(&self, instance: &str) -> Vec<(String, String)> {
        let path = format!("/history/activity-instance?processInstanceId={instance}");
        let state = |run: &Value| match (&run["canceled"], &run["endTime"]) {
            (Value::Bool(true), _) => "canceled",
            (_, Value::Null) => "active",
            _ => "completed",
        };
        let runs = self.get(&path).await;
        list(&runs)
            .iter()
            .map(|run| (text(&run["activityId"]), state(run).into()))
            .collect()
    }

    async fn jobs(&self, instance: &str) -> Vec<Job> {
        let mut jobs = Vec::new();
        let found = self
            .get(&format!("/job?processInstanceId={instance}"))
            .await;
        for job in list(&found) {
            let definition = text(&job["jobDefinitionId"]);
            let definition = self.get(&format!("/job-definition/{definition}")).await;
            jobs.push(Job {
                id: text(&job["id"]),
                element: text(&definition["activityId"]),
                retries: job["retries"].as_i64().expect("a number"),
                due: optional_moment(&job["dueDate"]),
            });
        }
        jobs
    }

    async fn starts(&self, key: &str) -> (u64, Option<Timestamp>) {
        // First the job: if it has gone, its instance is there.
        let jobs = self.get(&format!("/job?processDefinitionKey={key}")).await;
        let next = list(&jobs)
            .iter()
            .find_map(|job| optional_moment(&job["dueDate"]));
        let path = format!("/history/process-instance/count?processDefinitionKey={key}");
        let count = self.get(&path).await["count"].as_u64();
        (count.expect("a number"), next)
    }

    /// Here, the due time does not change with the attempts.
    async fn set_retries(&self, job: &str, retries: i64) -> Done {
        let kind = "application/json";
        let due = json!({"duedate": null}).to_string();
        let retries = json!({"retries": retries}).to_string();
        let path = format!("/job/{job}/retries");
        Self::done(self.send("PUT", &path, kind, &retries).await)?;
        let path = format!("/job/{job}/duedate");
        Self::done(self.send("PUT", &path, kind, &due).await).map(drop)
    }

    async fn variables(&self, instance: &str) -> Vec<(String, String)> {
        let path = format!(
            "/history/variable-instance?processInstanceId={instance}&deserializeValues=false"
        );
        let all = self.get(&path).await;
        // Those of tasks belong to the activity instance of the task.
        let own = list(&all)
            .iter()
            .filter(|v| v["activityInstanceId"] == instance);
        own.map(|v| (text(&v["name"]), from_camunda(v))).collect()
    }
}
