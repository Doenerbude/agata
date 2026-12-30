# M5: events and scopes – design and feature split

## 1. Goal & scope

Processes can wait for a time or a message, react to deadlines and expected errors, and contain other processes. This covers what most models of Camunda 7 use beyond tasks and gateways. M5 includes the parser part M1b ([m1-deferred.md](m1-deferred.md)): each feature brings parser, stored form, core, database, API, UI and documentation together, so nothing can be deployed that only half works.

| Req | M5 | Later |
|---|---|---|
| ENG-2 | timer and message start events | signal |
| ENG-3 | error end event; message end event as in Camunda 7 | escalation, signal |
| ENG-5 | receive task, send task as an external task | script: with `agata-script`; DMN decision: #20 |
| ENG-6 | timer and message catch; message throw as an external task | signal, link, escalation, compensation, conditional |
| ENG-7 | timer, message, error, interrupting or not | signal, escalation |
| ENG-8 | embedded subprocess, call activity; event subprocess (S, O5) | transaction |
| ENG-9 | multi-instance with a collected result | – |
| ENG-4 | event-based gateway (S, O5) | inclusive |
| ENG-16 | correlation by business key; business key of a called process | – |
| ENG-20 | ISO 8601 dates, durations, cycles, cron, time zone | business calendars |
| VAR-2 | variables of subprocesses and repetitions | – |
| JOB-1 | timers, and jobs between instances | batches |
| EXT-3 | BPMN errors of workers | – |
| MSG-1, MSG-5 | one receiver or all; idempotency keys | MSG-2 (buffer), MSG-3, MSG-4 |
| API-4 | keys for messages and BPMN errors | – |

**Out of scope:** incidents, the full history and claiming (M6); sign-in, tenants and `/engine-rest` (M7); suspending; moving a due date or firing a timer by hand; changing variables from outside.

**Why these later:** a signal needs a fan-out like `all` and few models use it. Escalation and compensation need scopes first, and are S or C. An inclusive join needs the reachability analysis of ADR-0022, which shares nothing with events. All four stay errors at the deployment, with a hint.

## 2. Design

### 2.1 One idea for everything that waits

**Everything that waits, and every open scope, is a row in `element_instance`.** What makes it go on has the same ID: an external task, a user task, a job, or a subscription. That is the rule of M4 for tasks and async boundaries. So a command finds and deletes everything by the ID of the element.

| `kind` | New for | Belongs to it |
|---|---|---|
| `timer` | catch event, boundary event, event-based gateway | a job |
| `message` | catch event, receive task, boundary event, event-based gateway | a subscription |
| `scope` | embedded subprocess, event subprocess | rows with it as `parent_id` |
| `call` | call activity | the ID of the called instance |
| `multi_instance` | the body | rows with it as `parent_id`, each with its number |

- **Core:** `Kind` gets these variants, and `ElementInstance` gets `attached_to` for boundary events. New commands: `FireTimer`, `ReceiveMessage`, `ThrowError`, `CallEnded`. `Start` can name a start event.
- **Changes:** `subscriptions` is a new table in `Changes`. `JobRow` gets a kind, the planned time and the cycle. Two lists are new: called instances to start, and called instances to cancel. The shell writes both as jobs.
- **Canceling a part** is one function of the core for all cases: it takes a scope or an activity, removes the rows below and attached to it, drops the paths that have not started there, and names every canceled element in the history. Terminate, `Cancel`, interrupting events and completion conditions use it.

### 2.2 Order inside an activity

As in Camunda 7 (`PvmExecutionImpl`), with ADR-0058 point 5:

1. async boundary before
2. scope, inputs, then the boundary events begin to wait
3. the activity itself; for multi-instance once per repetition, with the inputs inside of it
4. result, conditions, outputs; the boundary events and the scope go
5. async boundary after, then the flows

**Deviation:** Camunda 7 evaluates the name of a message before the inputs (`ExecutionEntity.initialize`), Agata after them, like the time of a timer. It matters only if an input hides a variable that the name uses.

### 2.3 Who wins

| At the same time | Result |
|---|---|
| a timer and the completion of its activity | the first one that locks the instance. The timer then finds no row and ends without an attempt, or the worker gets `404` |
| two messages for one event | the second one searches again, then `404` or another receiver |
| a worker holds a task that is canceled | extending its lock and completing give `404`; its result is lost |
| a called process ends while its caller is canceled | its `call_end` job finds nothing and ends |
| a call starts while its caller is canceled | the cancel waits for the start, then cancels the new instance (ADR-0082). Tried with two sessions on PostgreSQL 17 |
| a deployment and a timer start event | the start checks for a newer version; an instance of the earlier version can still start just before |

### 2.4 Database

New migrations, one table each, all columns with a default or `NULL` (ADR-0084).

| Table | Change |
|---|---|
| `element_instance` | `attached_to`, `called_instance_id`; `loop_counter` exists |
| `job` | `planned_at` for timers, `repeat_from` (start of a cycle), `called_instance_id`; `repeat` and `payload` exist. For schedules, an index on `definition_id` where there is no instance |
| `event_subscription` | the ID is that of the element instance, or a new one for start events; indexes for waiting instances (`name`, `id`) and for start events (`name`, unique); `definition_key` |
| `external_task` | `compiled_format`, `scopes` (the IDs around the task, from the inside), `error_code` |
| `process_instance` | `call_depth`, `caught_errors`; the columns for parent and root exist |
| `hist_element_instance` | `loop_counter`, `is_body`, `called_instance_id` |
| `hist_process_instance` | an index on `parent_instance_id` |

- **The statement of a command** (`write_statement`) has 32 shapes. Subscriptions share the flag of the jobs, so there are no more. It already deletes elements while the instance goes on, and writes `canceled` for those of a list. It has to change in three places: the root of an instance is no longer always itself; a job that another transaction may have ended does not count as a missing row; a changed job (the next repetition) is a deletion and a new row, because a row cannot be deleted and inserted with one ID in one statement.
- **Ending an instance** also writes a `call_cancel` job for each `called_instance_id` that it still has, in SQL, so it works without the definition.
- **Acquiring jobs** leaves out jobs without an instance today and takes one job per instance. Schedules (`timer_start`) have no instance, and a `call_start` counts for the called instance, so that many calls start in parallel.
- **Fetching** external tasks reads the variables of the IDs in `scopes`, and the innermost one wins.

**Measured** for this plan (PostgreSQL 17, generic plans, sequential scans off):

| Statement | Pages of 8 KiB |
|---|---|
| message by name and business key, 100,000 instances wait for the name | 8 |
| message by name and one variable, 10,000 wait / 100,000 wait | 50,000 / 500,000 |
| due jobs among 500,000 timers of the future with 5 priorities | 39 |
| the next due time | 4 |

Hence the limit of 10,000 in ADR-0078 and no column for "is due" (ADR-0077).

### 2.5 API, CLI and UI

| Under `/api/v1` | Purpose |
|---|---|
| `POST /messages` | `name`, `businessKey`, `processInstanceId`, `correlationVariables`, `variables`, `localVariables`; later `all`. The answer has `result` (`received`, `started`) and `processInstanceId` |
| `POST /external-tasks/{id}/bpmn-error` | `workerId`, `errorCode`, `errorMessage`, `variables`; the answer has `caught` |
| `GET /process-instances/{id}` | under `waiting`: timers with `dueAt`, messages with their name, calls with the ID of the instance, open scopes; for all of them `scopeId` and `attachedTo`. `parentInstanceId`, `rootInstanceId` |
| `GET /process-instances` | the filter `parentInstanceId` |
| `GET /process-definitions/{id}` | the next start of a timer and the names of its messages |
| `GET /jobs` | `kind` and `dueAt` of timers |

- Both `POST` accept `Idempotency-Key`. New values and fields are allowed by ADR-0068 point 4.
- **CLI:** `agata message <name>` with `--business-key`, `--match name=value` and `--var name=value`.
- **UI:** what waits is marked in the diagram, also at the border of an activity and inside of a collapsed subprocess; the time of a timer; links between caller and called process; "3 of 10" at multi-instance. By the design system Agate (`04-design-system.md`).
- **Starting by hand:** a process whose only start event is a timer or message can also be started by key, as in Camunda 7 (`BpmnParse.selectInitial`). With several start events and no none start event, the start has to name one.

### 2.6 Limits

| Limit | Default | Exceeded |
|---|---|---|
| Rows that wait, now with boundary events | `max_waiting`, 10,000 | the command fails |
| Elements of one command, with each repetition of multi-instance | `max_elements`, 10,000 | the command fails |
| Depth of subprocesses in a model | 32 | error at the deployment |
| Calls inside each other | 50 | the `call_start` job fails |
| Text of a timer; least pause of a cycle | 256 bytes; 1 s | error; 1 s with a warning |
| Candidates of a message without key; receivers of `all` | 10,000 | `422` |
| Codes that the callers of a process catch, together | 1,000 | the `call_start` job fails |
| Error code; error message | as an ID; 1 KiB | `400`; cut, with a mark |
| Variables in a job between instances | as for one instance | the command fails |

**Endless loops:** one that never waits ends at `max_elements`. One that waits for a timer runs on, as one with `asyncBefore` does today, at most once per second in a cycle. A cycle that starts paths which never end stops at `max_waiting`. A process that calls itself stops at the depth. The number of instances of a tree has no limit (section 7).

## 3. Decisions

All are `Proposed`.

| ADR | Question | Decision |
|---|---|---|
| [0077](../adr/0077-timers-are-jobs.md) | How do timers work? | as jobs; missed repetitions fire once; retries never fire early |
| [0078](../adr/0078-message-correlation.md) | Who gets a message? | exactly one receiver, or an error |
| [0079](../adr/0079-boundary-events-and-canceled-activities.md) | How do boundary events wait, and what is left of a canceled activity? | a row beside the activity; no outputs |
| [0080](../adr/0080-bpmn-errors.md) | What if nobody catches a BPMN error? | an end event ends its path with a warning; the task of a worker stays as failed |
| [0081](../adr/0081-nested-scopes.md) | What is a subprocess? | an open scope; joins, terminate and "stuck" count per scope |
| [0082](../adr/0082-call-activities.md) | How do two instances work together? | three kinds of jobs; nothing is left over after a cancel |
| [0083](../adr/0083-multi-instance.md) | How do repetitions run? | a body with one scope each; counters of Camunda 7; results can be collected |
| [0084](../adr/0084-formats-and-upgrades-in-m5.md) | What do older nodes do? | a format for each feature; external tasks carry it |

## 4. Decisions for the owner

| # | Question and options | Recommendation and consequence |
|---|---|---|
| O1 | A worker reports an expected error, such as "card refused", but the model says nowhere what to do then. **(a)** This path ends silently, as in Camunda 7. **(b)** The task stays as failed and is listed under "Problems". | **(b)**, only for workers. With (a), an order can look completed although nobody has paid. Old workers need no change. An error end event that nobody catches still ends its path, now with a warning, because many models use it that way. |
| O2 | A message comes, but nobody waits for it. **(a)** The sender gets an error, as in Camunda 7. **(b)** Agata keeps it for a while. | **(a)** now, (b) later as an option of the request. The sender knows at once that something is wrong. Keeping messages needs rules for how long and for whom, and can be added without breaking anything. |
| O3 | A deadline interrupts a task. Should Agata still calculate the output variables of this task, as Camunda 7 does? | **No**, the same as you decided for canceled tasks (#144). They would be calculated from half of the data, and an error in them would stop the deadline itself. Models that rely on it have to set the variable elsewhere; the migration guide says so. |
| O4 | May somebody cancel a called process alone, without its caller? **(a)** Yes; the caller then loses this path, as in Camunda 7. **(b)** No; only the whole order, from the top. | **(b).** With (a), the caller can end without having decided anything. (b) can be relaxed later, (a) could hardly be taken back. The message says which process to cancel. |
| O5 | Two elements that are planned for later (S) fit in cheaply: "wait for whichever comes first" (event-based gateway) and event subprocesses. Take them into M5? | **Yes, as the last features.** Both are common in models of Camunda 7 and use only what M5 builds anyway. If time is short, they can be left out without a gap. |
| O6 | Parallel repetitions overwrite each other's results in Camunda 7. Agata can collect them in a list, with two new attributes in the model: `agata:outputCollection` and `agata:outputElement`. Are the names right? | **Yes.** They are like those of Camunda 8, so people find them. Names in models stay forever. Existing models do not change. |

## 5. Features

Each is one issue and one pull request, and brings its own stored format with a sample, its cases in `scripts/compare-camunda.sh`, the changed sections of the migration guide, and the random processes of M3 with its elements. The bullets are the tests that it has to pass.

**Order:** 1, then 2 and 3 in any order; 4 needs 3; 5 needs 2 and 4; 6 needs 3; 7 needs 3 and 6; 8 needs 7; 9 needs 8; 10 needs 7, and calls in it need 8; 11 needs 4; 12 needs 7; 13 needs 4; 14 is last. What a later feature adds to an earlier one is refused at the deployment until then.

### Feature 1: timer catch events (ENG-6, ENG-20, ADR-0077, ADR-0084)
`timeDate` and `timeDuration`; the job kind `timer`; sleeping until the next one; `compiled_format` for external tasks.
- date, duration and expression, also from a variable; in the past; every form of ADR-0047; a mistake is an error with its element, at the deployment for literals
- `P1D` and `PT24H` across both changes of the clocks, with the zone of the definition
- it fires once with two nodes, after a killed node, and when `NOTIFY` is off
- new retries for a timer of tomorrow do not fire it; for a failed one they do at once
- 100,000 timers of the future with 25 priorities: due jobs are found by index, and other jobs are not slower
- a node of format 4 leaves the timer and the instance alone; a task with a higher format is not fetched

### Feature 2: timer start events (ENG-2, ENG-20, ADR-0077)
Cycles and cron, and jobs without an instance. Useful alone: processes on a schedule.
- `R3/PT1H`, `R/PT1H`, a start date, an end date, a start date in the future; January 31 plus months; the least pause
- cron: a table of expressions with the next five times, computed with the library of Camunda 7; `L`, `W`, `#`, names; February 30; both changes of the clocks
- after an outage of five periods: one start, then the next regular one
- a new version takes over the schedule; two nodes during a deployment; the new version without a timer ends it
- a start that fails does not stop the schedule; one repetition never starts two instances
- none and timer start together, or two timers: refused, as in Camunda 7

### Feature 3: boundary timers (ENG-7, ADR-0079)
On user tasks and external tasks; interrupting or not; cycles. Deadlines and reminders work from here on.
- the timer and the completion at the same time, 1,000 times: exactly one path goes on
- several events on one activity; two that are due at once; a reminder every day until the task is done
- the canceled task is gone for its worker, and none of its rows is left; outputs do not run; its inputs can set the time
- async before and after, on the activity and on the event
- the instance goes on after a part was canceled: changes, state and history agree (random processes)
- a cycle on an interrupting event fires once, with a warning at the deployment

### Feature 4: messages (ENG-6, ENG-7, MSG-1, MSG-5, API-4, ADR-0078)
Catch event, receive task, boundary message; `POST /messages`, CLI.
- by business key, variables, ID and all together; none; several; a variable of a scope does not count, one of the instance does
- two equal messages at once, two different ones for one receiver, a message during a completion
- the variables of the receiver change between searching and locking: the search begins again
- types: `1`, `1.0` and `"1"`; `null`; a JSON value
- local variables; an input with the same name; an expression as the name, `null` and blank
- not interrupting: each message starts a path
- more candidates than the limit; the plan reads by index only; the same key twice
- send task, message throw and message end with `camunda:type="external"` or a Java delegate are external tasks. Throw and end without one pass through; a send task without one is an error, as in Camunda 7 (`parseSendTask`)

### Feature 5: message start events (ENG-2, ENG-16)
- a waiting instance comes before a start; with an instance ID, nothing starts
- only the latest version; two processes with one name are refused, also when they are deployed at the same time
- the business key of the message becomes that of the instance; a repeated key starts one instance
- several start events; starting by key with a single message start event

### Feature 6: BPMN errors at tasks (ENG-3, ENG-7, EXT-3, #145, ADR-0080)
Error boundary event, the request of the worker, `camunda:errorEventDefinition`, error end event.
- code before catch-all, in any order of the model; `errorCodeVariable`, `errorMessageVariable`; an error reference that does not exist is its own code
- nobody catches it: for a worker, a definition and an end event; new retries afterwards
- a wrong worker, an expired lock, the same request twice with and without a key
- definitions on completion and on failure; one that cannot be evaluated; `externalTask` in FEEL and JUEL
- models that #145 refuses can be deployed

### Feature 7: embedded subprocesses (ENG-8, VAR-2, ADR-0081)
- nested up to the limit; the end of the last path; no start event, two, a flow across the border
- variables: an input hides one of the process, a result without an existing variable goes to the process, outputs
- a worker sees the variables of all scopes, the innermost one first, also in a fetch of named variables
- terminate inside ends only the subprocess; a join in each of two scopes; a loop around a subprocess
- stuck: inside while a task waits outside; not with an interrupting timer
- every boundary event of features 3, 4 and 6 at a subprocess, with tasks, timers and joins inside; an error end event inside
- `Cancel` of 10,000 rows in nested scopes reads by index
- UI: a way into a collapsed subprocess of its own, because the module of bpmn-js for it is left out on purpose (ADR-0008); names with markup are shown as text

### Feature 8: call activities (ENG-8, ENG-16, ADR-0082)
Start, mappings, end, cancel, history, links. An error event at a call activity is refused until feature 9.
- all four bindings, also as expressions; a process that does not exist, deployed later: new retries start it
- `camunda:in` and `out`: `all`, source, expression, `local`, `businessKey`; a mistake in each; the largest variables
- cancel before, during and after the start, by `Cancel`, by a timer and by terminate, 1,000 times with killed nodes: no called instance is left over
- a called process that ends at once; three levels; the depth limit; a caller that is gone
- only the root can be canceled; a called instance without a caller can be
- 100 calls of one instance start in parallel; all their ends arrive
- `variableMappingClass`, `caseRef` and a tenant are refused

### Feature 9: errors out of a called process (ENG-7, INC-1)
- caught at the call activity, in a subprocess around it, and two levels up; `out` mappings arrive as well
- nobody catches it: rules of ADR-0080 in the called process, and the caller goes on after an end event
- the caller is canceled while the error is under way

### Feature 10: multi-instance (ENG-9, ADR-0083)
Sequential and parallel, for tasks, subprocesses and call activities.
- number, collection, both, none; 0 and 1; not a list; a list that shrinks while a sequential body runs
- the counters at every step equal to those of Camunda 7; the completion condition reads them, the element and the result
- the condition is true while others wait: they are canceled, with their jobs and called processes
- async at the body and at the repetition; retries of one repetition; boundary events at the body
- the collected list: order, canceled ones, an error in the expression
- more repetitions than the limits: the error names the number, and nothing is stored

### Feature 11: event-based gateway (ENG-4, if O5 is yes)
- the first one wins, the others are gone; a timer against a message, two messages
- only catch events and receive tasks behind it, with one incoming flow each; parallel ones are refused

### Feature 12: event subprocesses (ENG-8, if O5 is yes)
Start events for timer, message and error, interrupting or not, in a process and in a subprocess.
- an error inside the event subprocess is not caught by itself (`isReThrowingErrorEventSubprocess`)
- it interrupts the scope, but the scope ends normally afterwards; several at once
- an instance is not over while one of them runs; waiting for its start event does not keep an instance open

### Feature 13: a message to all receivers (MSG-1)
- 1,000 receivers with two nodes: each gets it once; one that fails does not stop the others
- a receiver that is gone; starting a process as well; the limit; a repeated key

### Feature 14: crash test, measurements, comparison
- the crash test of M4 with timers, messages, calls and multi-instance: every instance ends, and none is left without its caller
- measured with one and two nodes: the rates of M4 again, 10,000 timers due at once, messages per second by key and by variable, 1,000 called processes of one caller
- a real order process with all elements of M5 in both engines

**Stopping points:** after 3 there are schedules, deadlines and reminders; after 6 most integration processes run; after 10 the M part is complete.

## 6. Deviations

- **M1's notes:** cron has the rules of Spring 5.3 and not those of Quartz: `CronTimer` of 7.24.0 uses `CronType.SPRING53`, six fields without a year. A send task without an implementation is an error in Camunda 7.24.0, not a step that does nothing. A receive task without a message waits for a call of the Java API there; Agata refuses it, because nothing could continue it.
- **Architecture §6** finds a receiver by a correlation key; ADR-0078 uses the business key and variables. **§3.1** lists `TriggerTimer`, `CorrelateMessage` and `ChildCompleted`; the names become those of section 2.1. Both are marked there as proposed.
- **ENG-4 and ENG-8** have the event-based gateway and event subprocesses as S; O5 would take them into M5.
- **Differences to Camunda 7** that users notice go into the migration guide with their feature: outputs of canceled activities, uncaught errors of workers, a start of a called process that fails later than its caller, canceling a called process, the end of the month in cycles, the least pause, a message to all in several transactions.

## 7. Risks and weakest points

1. **Canceling a part of an instance** (feature 3) touches the core, the statement and the history at once, and everything after it builds on it. The random processes have to cover it before feature 4 begins.
2. **Large instances get slower.** Every command loads all rows and variables of its instance. Parallel multi-instance makes such instances common. Feature 14 measures it; loading less is a change of its own.
3. **One busy caller.** The ends of its calls change it one after another. Two nodes hand it back and forth with pauses.
4. **The number of instances of one tree** is not limited, only the depth. A process that calls itself several times fills the database. This needs a decision when limits per process come (JOB-7).
5. **The first upgrade to M5** depends on people: nodes from before do not check the format of external tasks (ADR-0084 point 4). An operator who sets the retries of a timer on such a node fires it early.
6. **Cron** is more work than it looks, because existing schedules must keep their meaning. The table of feature 2 comes from the original library.
7. **Messages by variables** are as slow as the number of instances that wait for the same name.

**What later work needs.** *M6:* failed `call_start` and `call_end` jobs and uncaught errors are sources of incidents, `root_instance_id` leads to the root cause, and retention goes by the root. No feature reads the history to go on, so every history level stays possible. *M7:* a message and a timer start have no user; the permission to send a message is checked against its receiver; `/engine-rest/message` and `bpmnError` map to the same services. *ENG-17, ENG-19:* rows know their scope, and what a called instance has stored about its caller has to be changed by a job. *Signals:* the fan-out of feature 13.

## 8. What is checked and what is not

**Read in the sources of Camunda 7.24.0** (the classes that this plan and the ADRs name): forms and cycles of timers, schedules of new versions, correlation, order of inputs and events, search for errors, call activities and their cancel, multi-instance, rules of the parser.

**Not checked, so assumptions until the comparison runs them:**
- what the cron library does when the clocks change, and cron in Camunda 7 before 7.24
- how often a repeated message reaches an event that does not interrupt: read (`EventSubscriptionEntity` is not deleted), but not run
- which elements are common in real models: experience, not counted

**Tried on PostgreSQL 17 only:** the statements of section 2.4 on simplified tables, and the cancel during a start. PostgreSQL 15 and the real statements follow with their features.
