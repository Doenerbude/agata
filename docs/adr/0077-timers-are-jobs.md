# ADR-0077: Timers are jobs

- **Status:** Proposed
- **Date:** 2026-12-30
- **Source:** Plan `docs/plans/m5-events-and-scopes.md` (issue #194); ENG-2, ENG-6, ENG-7, ENG-20, JOB-1; extends ADR-0066 and ADR-0075, uses ADR-0047. Checked against the source of Camunda 7.24.0

## Context

Timers have to fire once, also after a crash and with several nodes. Jobs do that already (ADR-0066). Open are: how a timer is computed, what happens to repetitions that were missed, who starts a process at a time, and what "due" means when retries are set.

## Decision

1. **A timer is a job** of the kind `timer` or `timer_start`, due at the time that it fires. It has the attempts, pauses and priority of its element, like every job.
2. **When it is computed:** once, when its element starts to wait. It sees the variables of the element, inputs included (`PvmExecutionImpl`: inputs, then timers).
3. **Forms:** the text of a date or duration has the forms of ADR-0047 point 6, so `P1D` keeps the time of day and `PT24H` does not. A date in the past fires at once. An expression may also give a date and time, or in `timeDuration` a FEEL duration, whose day has 24 hours (ADR-0042).
4. **Cycles** are `R<n>/<duration>`, `R<n>/<start>/<duration>`, `R<n>/<duration>/<end>`, or cron. They are evaluated once, as by default in Camunda 7 (`TimerEntity.preExecute`). Repetition `k` is the start plus `k` durations, and not the last one plus one: a monthly timer from January 31 comes on February 28 and March 31.
5. **Missed repetitions:** after an outage, the timer fires once and then at the next time in the future. The missed ones count towards `n` (`DurationHelper.getDateAfterRepeat`).
6. **Cron** has the rules that Camunda 7.24 uses, those of Spring 5.3 (`CronTimer`): six fields that begin with seconds, Sunday is 0 or 7, also `L`, `W`, `#`, `?` and names such as `@daily`. Agata has a parser of its own. If the clocks go forward, a skipped time moves forward; if they go back, a time with a fixed hour fires once.
7. **Zone:** that of the definition (ADR-0063).
8. **Failure:** the next repetition of a timer start event is written when it has fired, or together with its first failed attempt, so one mistake does not end a schedule. Inside an instance, the next repetition is written only when the timer has fired: a failed one holds the cycle until somebody gives it new retries.
9. **Setting retries never fires a timer early.** The job keeps the planned time apart from the time of the next attempt. New retries make it due now, but not before the planned time.
10. **Timer start events** have a job without an instance. Only the latest version of a process has one: a deployment removes those of the earlier version in its transaction (`BpmnDeployer`). Before it starts an instance, the job checks that its version is still the latest one; if not, it only ends. The instance and the next repetition are written in one transaction, so every repetition starts at most one instance.
11. **Waking up:** a node sleeps until the next due time in the index, at most for `poll_interval`. Nobody has to send a message for a timer that is due later than that.
12. **No column says "is due".** ADR-0075 passes over jobs of the future by index. In a trial with 500,000 future timers of 5 priorities, a look read 39 pages of 8 KiB.

**Limits:** 256 bytes of text; a repetition comes after 1 s at the earliest, with a warning if the model wants less; a cron without a time in the next 50 years is an error.

## Consequences

- Jobs, their lists, retries and crash tests cover timers without a second mechanism.
- **Deviations from Camunda 7:** the end of the month in point 4; the least pause; a failed timer of an instance holds its cycle, where Camunda 7 writes the next one anyway (`TimerEntity`); a cron that never comes is an error, where Camunda 7 fires at once.
- A timer fires late if all nodes are busy or down, never early by the clock of the database.
- Models from versions of Camunda 7 with another cron library can mean other days of the week. The migration guide has to say so.
- After an outage many timers are due at once. The turns and the tenth job of ADR-0075 share the nodes among them.

## Alternatives considered

- **A table of its own for timers:** the same leases, attempts and lists once more.
- **Fire every missed repetition:** after a weekend, a timer with a pause of a minute would start thousands of instances.
- **The next time counts from the last one:** small delays would add up, and months would drift.
- **A library for cron:** the common ones for Rust are built on `chrono`, which ADR-0035 excludes, and it would have to follow the rules of point 6 exactly. The parser is small; the feature can look again.
