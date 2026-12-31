//! When a process starts by itself (ENG-2, ADR-0077 points 4 to 9).
//!
//! The deployment evaluates the timer of the start event once, without variables, and
//! writes the first job. Each job that is due first hands the cycle on to the next one, and
//! then starts its instance.

use agata_feel::{Context, DefaultZone};
use agata_model::expr::ExprId;
use agata_model::{Code, Diagnostic, Severity};
use agata_store_pg::schedule::Due;
use jiff::Timestamp;

use crate::Clock;
use crate::core::{Definition, JOB_PRIORITY};
use crate::cycle::Cycle;
use crate::expr::{Evaluation, ExprError, Typed};
use crate::retry::RetryCycle;

/// A clock that stands still, so that everything in a deployment has the same time.
#[derive(Debug, Clone, Copy)]
pub(super) struct Moment(pub Timestamp);

impl Clock for Moment {
    fn now(&self) -> Timestamp {
        self.0
    }
}

/// What the first job of a schedule needs.
///
/// No `Debug`: the cycle can come from an expression.
pub(super) struct Schedule {
    pub first: Timestamp,
    /// The text of the cycle and the time from which it counts.
    pub cycle: Option<(String, Timestamp)>,
    pub zone: String,
    pub element: String,
    pub retry_cycle: RetryCycle,
    pub priority: i32,
}

/// Evaluates the timer of the start event, if it has one, and the settings of its jobs.
/// Mistakes are errors in `found`. Without a time in the future, there is only a warning.
pub(super) fn schedule(
    definition: &Definition,
    default_retry_cycle: &RetryCycle,
    evaluation: &mut Evaluation<'_>,
    found: &mut Vec<Diagnostic>,
) -> Option<Schedule> {
    let (process, expressions) = (definition.process(), definition.expressions());
    let start = process.element(definition.start());
    let nothing = Context::new([]);
    let timer = start.behavior.start_timer()?;
    let mut report = Report {
        definition,
        found,
        element: &start.id,
    };
    let times = expressions.start_timer(timer, evaluation);
    let times = report.checked("the timer", timer.expression(), times);
    // Without a result, it is 0, as in Camunda 7, and not that of the process.
    let own =
        start
            .job_priority
            .and_then(|id| match expressions.priority(id, &nothing, evaluation) {
                Ok(priority) => report
                    .checked("camunda:jobPriority", id, Ok(priority))
                    .flatten(),
                Err(error) => {
                    report.no_priority("the start event", id, &error);
                    Some(JOB_PRIORITY)
                }
            });
    let retry_cycle = start.retry_time_cycle.map(|id| {
        let cycle = expressions.retry_cycle(id, &nothing, evaluation);
        report.checked("camunda:failedJobRetryTimeCycle", id, cycle)
    });
    // That of the process can be meant for the jobs behind the start, which see variables.
    let priority = match (own, process.job_priority) {
        (Some(priority), _) => Some(priority),
        (None, None) => None,
        (None, Some(id)) => match expressions.priority(id, &nothing, evaluation) {
            Ok(Typed { value, .. }) => value,
            Err(error) => {
                report.no_priority("the process", id, &error);
                None
            }
        },
    };
    let times = times?;
    let retry_cycle = match retry_cycle {
        Some(cycle) => cycle?,
        None => None,
    };
    let Some(first) = times.first else {
        let text = "the timer never starts the process, because all of its times are over";
        report.add(Severity::Warning, timer.expression(), text.into());
        return None;
    };
    Some(Schedule {
        first,
        cycle: times.cycle.map(|text| (text, evaluation.clock.now())),
        zone: definition.options().default_zone.to_string(),
        element: start.id.clone(),
        retry_cycle: retry_cycle.unwrap_or_else(|| default_retry_cycle.clone()),
        priority: priority.unwrap_or(JOB_PRIORITY),
    })
}

struct Report<'a> {
    definition: &'a Definition,
    found: &'a mut Vec<Diagnostic>,
    element: &'a str,
}

impl Report<'_> {
    /// The value, or `None` after an error.
    fn checked<T>(
        &mut self,
        what: &str,
        id: ExprId,
        result: Result<Typed<T>, ExprError>,
    ) -> Option<T> {
        match result {
            Ok(Typed { value, warnings }) => {
                for warning in warnings {
                    let text = format!("{what} of the start event: {}", warning.message);
                    self.add(Severity::Warning, id, text);
                }
                Some(value)
            }
            Err(error) => {
                let hint = match &error {
                    ExprError::UnknownVariable(_) => {
                        ". A timer that starts a process sees no variables, because there is no instance yet"
                    }
                    _ => "",
                };
                let text = format!("{what} of the start event is not valid: {error}{hint}");
                self.add(Severity::Error, id, text);
                None
            }
        }
    }

    fn no_priority(&mut self, whose: &str, id: ExprId, error: &ExprError) {
        let text = format!(
            "the start by the timer has the priority {JOB_PRIORITY}, because camunda:jobPriority of {whose} has no result without variables: {error}"
        );
        self.add(Severity::Warning, id, text);
    }

    fn add(&mut self, severity: Severity, id: ExprId, message: String) {
        let expression = self.definition.process().get_expression(id);
        self.found.push(Diagnostic {
            severity,
            code: Code::InvalidAttribute,
            message,
            element_id: Some(self.element.to_owned()),
            line: expression.map(|e| e.line),
            column: expression.map(|e| e.column),
        });
    }
}

/// A job that has lost its cycle or its time, or has one that no version wrote.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the cycle of the job is damaged")]
pub(super) struct Damaged;

/// The next time of a cycle, from the row of its job alone. `None`: it is over.
pub(super) fn next_time(due: &Due) -> Result<Option<Timestamp>, Damaged> {
    let (Some(text), Some(from), Some(planned), Some(zone)) =
        (&due.cycle, due.cycle_from, due.planned_at, &due.zone)
    else {
        return Err(Damaged);
    };
    let zone: DefaultZone = zone.parse().map_err(|_| Damaged)?;
    let cycle = Cycle::read(text, from, &zone).map_err(|_| Damaged)?;
    Ok(cycle.next(planned, due.now))
}
