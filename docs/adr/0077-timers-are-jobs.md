# ADR-0077: Timers are jobs

- **Status:** Accepted (confirmed by the project owner 2026-12-30)
- **Date:** 2026-12-30
- **Source:** Plan `docs/plans/m5-events-and-scopes.md` (issue #194); ENG-2, ENG-6, ENG-7, ENG-20, JOB-1; extends ADR-0066 and ADR-0075, uses ADR-0047. Checked against the source of Camunda 7.24.0

## Context

Timers have to fire once, also after a crash and with several nodes. Jobs do that already (ADR-0066). Open are: how a timer is computed, what happens to repetitions that were missed, who starts a process at a time, and what "due" means when retries are set.

## Decision

1. **A timer is a job** of the kind `timer` or `timer_start`, due at the time that it fires. It has the attempts, pauses and priority of its element, like every job.
2. **When it is computed:** once, when its element starts to wait. It sees the variables of the element, inputs included (`PvmExecutionImpl`: inputs, then timers).
3. **Forms:** the text of a date or duration has the forms of ADR-0047 point 6, so `P1D` keeps the time of day and `PT24H` does not. A date in the past fires at once. An expression may also give a date and time, or in `timeDuration` a FEEL duration, whose day has 24 hours (ADR-0042).
4. **Cycles** are evaluated once, as by default in Camunda 7 (`TimerEntity.preExecute`), and have the times of Camunda 7 (`DurationHelper.getDateAfterRepeat`):

   | Form | Fires |
   |---|---|
   | `R<n>/<duration>` | `n` times, first after one duration |
   | `R<n>/<start>/<duration>` | `n` + 1 times, first at the start itself |
   | `R<n>/<duration>/<end>` | `n` + 1 times, counted back from the end, last at the end |
   | `R<n>/<start>/<end>` | `n` + 1 times, first at the start; the duration is the time from start to end |

   Without `<n>`, there is no last time. Repetition `k` is the start plus `k` durations, and not the last one plus one: a monthly timer from January 31 comes on February 28 and March 31. The next time is computed by estimate and correction, never step by step from the start.
5. **Missed repetitions** count towards `n`. After an outage, the timer fires once and then at the next time in the future. A new cycle begins with its next time in the future. If it has none, a catch event reports an error, a boundary event never fires, with a warning in the history, and a start event gives a warning at the deployment.
6. **Cron** has the rules that Camunda 7.24 uses, those of Spring 5.3 (`CronTimer`): six fields that begin with seconds, Sunday is 0 or 7, also `L`, `W`, `#`, `?` and names such as `@daily`. A seventh field for the year may only be `*`; models up to Camunda 7.23 can have it, and 7.24 refuses it. Numbers as days of the week give a warning at the deployment, because Sunday was 1 up to Camunda 7.23; names such as `MON` do not. Agata has a parser of its own. If the clocks go forward, a skipped time moves forward; if they go back, a time with a fixed hour fires once.
7. **Zone:** that of the definition (ADR-0063).
8. **Timer start events:** only the latest version of a process has a schedule. A deployment removes the jobs of the earlier versions in its transaction, as in Camunda 7 (`BpmnDeployer`). A due job works in two transactions:
   1. **Go on with the schedule:** write the job of the next repetition and take the cycle off this one. The job itself carries cycle and zone, so this works without loading the definition.
   2. **Start the instance** and delete the job.

   Both first check that the version is still the latest one; if not, the job only ends.

   So whatever happens to a start, the schedule goes on. As long as a job carries the cycle, neither lost leases nor a definition that no node can load use up its attempts. A unique index on definition and planned time is the guard against a second chain, also after new retries.
9. **Failed starts** stay as failed jobs, at most 10 for each schedule. Step 1 removes the oldest one above that and counts it in `process_definition.removed_starts`, because the job of the schedule ends with each repetition; the API shows the number. A deployment also removes the failed starts of the earlier versions, and the log says how many.
10. **Inside an instance,** the next repetition is written when the timer has fired. A failed one holds the cycle until somebody gives it new retries.
11. **Setting retries never fires a timer early.** The job keeps the planned time apart from the time of the next attempt. New retries make it due now, but not before the planned time.
12. **Every job names an instance:** the one that it changes, or the one that it will start, whose ID is chosen with the job. So acquiring needs no rule for jobs without an instance, and one repetition can start only one instance. The list of failed instances leaves out jobs that will start one, by their kind, because their instance does not exist; the list of jobs has them.

    *Changed during the implementation, reported to the owner on 2026-12-31 (#197):* an instance that a timer starts gets its ID when it starts, in each attempt a new one, like every other instance. Lists are in the order of the IDs and go on behind the last one that was read (ADR-0016, ADR-0068). An ID that is a month old would put the instance too far down, and whoever reads the list in parts would never see it. The job only has a random key in the column of the instance, for acquiring; no list and no log shows it. One repetition still starts only one instance, because the job is deleted in the transaction that stores the instance.
13. **Waking up:** a node sleeps until the next due time in the index, at most for `poll_interval`. Nobody has to send a message for a timer that is due later than that.
14. **No column says "is due".** ADR-0075 passes over jobs of the future by index, also with many timers and priorities.

**Limits:** 256 bytes of text; a repetition comes after 1 s at the earliest, with a warning if the model wants less; a cron without a time in the next 50 years is an error.

**Decided during the implementation, reported to the owner on 2026-12-30** (#196):

- **`timeDate` also takes a duration as text,** as in Camunda 7, and `timeDuration` only a duration. Camunda 7 also reads the interval forms of point 4 there, with a start, an end or a repetition; Agata refuses them. A number with a minus is an error in the text of a `timeDuration` in both engines, and allowed in a `timeDate`. FEEL dates are allowed in both, FEEL durations only in `timeDuration`. `null` is an error, because a process that waits for nothing or not at all is a mistake.
- **A literal is computed at the deployment for a fixed day,** so whether a model can be deployed does not depend on the day.
- **`job.planned_at` keeps the time of the timer,** and `due_at` is the time of the next attempt. A time in the past stays in `planned_at`, but the job is due from now on. Otherwise a timer of last year would pass all jobs that have really waited.
- **Priority and retry cycle of a timer see its inputs,** unlike those of an async boundary, which is in front of them.
- **A timer counts as an element that waits** in the limit for one instance.
- **The interval that decides about a message** (point 13) is that of the node that writes the timer, so set the same on every node.
- **A timer right after a timer waits at least one second,** as in cycles: if the command that fires a timer creates another one, its job is due after a second at the earliest. `planned_at` stays as it was computed. A first timer in the past fires at once.
- **Two clocks:** the node computes the end of a duration with its own clock, and `due_at` is compared with that of the database. So the clocks of the nodes and of the database have to be in sync; the difference between them is how much too early or too late a duration can end.
- **At least 20 ms between two looks** for jobs of the future, so that timers that are due one after another share a look.

**Decided during the implementation, reported to the owner on 2026-12-30** (#197):

- **A start timer is evaluated once, at the deployment,** and by `agata check`: without variables, at one moment for all timers of a deployment, which also share one budget of steps. What cannot be evaluated is an error there. So is a retry cycle of the start event that needs variables. A priority of the process that needs them is a warning, and the start has the priority 0.
- **A cycle that is already over is a warning,** and the process then has no schedule. Camunda 7 refuses such a deployment. A model has to stay deployable, also after the last date in it.
- **Cycles:** in the form with a start and an end, the time between them is split as in Camunda 7 (`DurationImpl(long)` of the JDK): into the years, months, days and hours that have passed since 1970 in UTC. So 31 days are a month, 365 days are a year, and one day keeps the time of day when the clocks change, but 30 days are 30 days. The time of each repetition is counted from the start (point 4) and not from the one before, so periods of months and days can differ from Camunda 7 by some days. A duration with a minus, of length zero or under a millisecond is an error. `R0/PT5M` never fires, which is a warning, and `R-1/PT5M` is an error; Camunda 7 starts the process once at the deployment for both, because its count ends only after the first time. Times are rounded down to microseconds, as the database keeps them.
- **Cron, stricter than the library of Camunda 7:** these are errors, because the library computes surprising times for them or none: ranges of days or months that go down, `L` or `W` in a list of days of the month, `5L` as a day of the month, `L-31`, `5#6`, two `?`, and numbers with a sign. With `31W`, a month without a 31st has no time; in Camunda 7, the computation fails there. If the 31st is a Sunday, Agata takes Friday the 29th, and Camunda 7 the Sunday. `|` and `||`, which the library also reads, are errors. When the clocks go forward, Camunda 7 leaves the skipped time out for that day; Agata fires at the moved time, as point 6 says. When they go back, Camunda 7 repeats minutes of a fixed hour, such as `*/15 2`; Agata does not.
- **More warnings for models up to Camunda 7.23:** `L` alone as the day of the week was Saturday and is Sunday since 7.24, and a step behind a name, such as `MON/2` or `JAN/3`, had no effect.
- **Step 1 uses the clock of the database,** and an error of the database in step 1 never uses up an attempt. If the cycle in the job is damaged, the job fails with `schedule-damaged`; the next deployment replaces it, unless the job has lost its definition, too.
- **At most 1,000 starts of a schedule can wait** for a server. Step 1 removes the oldest ones above that and counts them in `removed_starts`, too. Otherwise the table would grow as long as no node can load the definition.
- **A deployment by a node without start timers** leaves the schedule of the earlier version. Its next job sees that its version is not the latest one, and ends the schedule.
- **Failed starts are removed right after the last attempt of a start, too,** and not only in step 1, so the limit of 10 also holds for the end of a cycle. This is a transaction of its own, which locks the definition and then waits for no job, in the order of a deployment. If it does not work, the next step 1 or the next failure does it; after the end of a cycle, a few more than 10 can stay until the next deployment.
- **A start that has lost leases makes the ones that are planned after it suspects,** which run alone (ADR-0066), until a start of the schedule has ended by itself, with success or an error, while the next one was not running yet. Lost leases are counted for each job, and each repetition is a new one.
- **How to stop a schedule:** deploy a version without a timer. Without attempts (`retries` 0), the job that carries the cycle pauses the whole schedule, and new retries continue it. A setting that limits schedules is left for later.
- **Looking for the first time of a cycle takes 2,000 steps** from the budget that all timers of a deployment share.
- **A `camunda:jobPriority` of the start event without a result** is a warning, too, and the start has the priority 0, not that of the process, as in Camunda 7.
- **`timeCycle` stays refused at catch events,** where it could fire only once.

**Decided during the implementation, reported to the owner on 2026-12-31** (#199):

- **The next repetition at a boundary event is written in the transaction that fires the one before,** unlike that of a start event: if something behind the event fails, both wait for the next attempt. When no attempts are left, the cycle stops until somebody sets new retries, and the activity can still be completed.
- **The next repetition has a new ID** and takes the retry cycle and the priority of the one before. Nothing is evaluated again. It counts from the time at which the activity began.
- **A job that has lost too many leases is stopped** also if it has the cycle of a boundary event. Only the schedule of a start event always goes on.
- **A cycle at an interrupting event** fires once, at its first time, with a warning at the deployment.
- **What the text of a cycle should say in another way** is a warning at the deployment. The history has it only for a cycle that comes from an expression.
- **The deployment looks for the first time of each literal cycle at a boundary event,** which takes 2,000 steps, too. All files of a deployment share one budget for it, as large as that of a command and separate from that of the start timers. When it is used up, that is one error, and no more first times are looked for.

## Consequences

- Jobs, their lists, retries and crash tests cover timers without a second mechanism.
- **Deviations from Camunda 7:** the end of the month in point 4; the least pause; a failed timer of an instance holds its cycle, where Camunda 7 writes the next one anyway (`TimerEntity`); a cron that never comes is an error, where Camunda 7 fires at once.
- A timer fires late if all nodes are busy or down, never before its planned time by the clock of the database.
- Models from Camunda 7.23 and before can mean other days of the week. The warning of point 6 and the migration guide say so.
- A start that fails again and again is seen in the list of jobs, and the next ones are tried all the same.
- After an outage many timers are due at once. The turns and the tenth job of ADR-0075 share the nodes among them.

## Alternatives considered

- **Write the next repetition together with the first failed attempt:** some jobs stop without a failed attempt, for example after lost leases, and new retries would have a first attempt again.
- **Jobs without an instance for schedules:** every statement that takes one job of each instance would need an exception.
- **A table of its own for timers:** the same leases, attempts and lists once more.
- **Fire every missed repetition:** after a weekend, a timer with a pause of a minute would start thousands of instances.
- **The next time counts from the last one:** small delays would add up, and months would drift.
- **A library for cron:** the common ones for Rust are built on `chrono`, which ADR-0035 excludes, and it would have to follow the rules of point 6 exactly. The parser is small; the feature can look again.
