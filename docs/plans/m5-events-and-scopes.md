# M5: events and scopes – design and feature split

## 1. Goal & scope

Processes can wait for a time or a message, react to deadlines and expected errors, and contain other processes. This covers what most models of Camunda 7 use beyond tasks and gateways. M5 includes the parser part M1b ([m1-deferred.md](m1-deferred.md)): each feature brings parser, stored form, core, database, API, UI and documentation together, so nothing can be deployed that only half works.

| Req | M5 | Later |
|---|---|---|
| ENG-2 | timer and message start events | signal |
| ENG-3 | error end event; message end event as in Camunda 7 | escalation, signal |
| ENG-5 | receive task, send task as an external task | script: with `agata-script`; DMN decision: #20 |
| ENG-6 | timer and message catch; message throw as an external task; link | signal, escalation, compensation, conditional |
| ENG-7 | timer, message, error, interrupting or not | signal, escalation |
| ENG-8 | embedded subprocess, call activity; event subprocess last (S, O5) | transaction |
| ENG-9 | multi-instance with a collected result | – |
| ENG-4 | event-based gateway (S, O5) | inclusive |
| ENG-16 | correlation by business key; business key of a called process | – |
| ENG-20 | ISO 8601 dates, durations, cycles, cron, time zone | business calendars |
| VAR-2 | variables of subprocesses and repetitions | – |
| JOB-1 | timers, and jobs between instances | batches |
| EXT-3 | BPMN errors of workers | – |
| ENG-21, DEP-5 | `execution.processBusinessKey` and `externalTask` in JUEL | other method calls |
| MSG-1, MSG-5 | one receiver or all; idempotency keys | MSG-2 (buffer), MSG-3, MSG-4 |
| API-4 | keys for messages and BPMN errors | – |

**Out of scope:** incidents, the full history and claiming (M6); sign-in, tenants and `/engine-rest` (M7); suspending; moving a due date or firing a timer by hand; changing variables from outside.

**Why these later:** a signal needs a fan-out like `all` and few models use it. Escalation and compensation need scopes first, and are S or C. An inclusive join needs the reachability analysis of ADR-0022, which shares nothing with events. These four, conditional events and transactions stay errors at the deployment, with a hint. Link events are only a jump inside of one scope, so they come along cheaply.

## 2. Design

### 2.1 One idea for everything that waits

**Everything that waits, and every open scope, is a row in `element_instance`.** What makes it go on has the same ID: an external task, a user task, a job, or a subscription. That is the rule of M4 for tasks and async boundaries. So a command finds and deletes everything by the ID of the element. The jobs between instances are exceptions (ADR-0082): `call_start` has the ID of its call activity, but only `call_cancel` deletes it, so that a cancel never waits for a start; `call_cancel` has the ID of the called instance, and `call_end` a new one from `id::new_id()`. They find nothing and end if their target is gone.

| `kind` | New for | Belongs to it |
|---|---|---|
| `timer` | catch event, boundary event, event-based gateway | a job |
| `message` | catch event, receive task, boundary event, event-based gateway | a subscription |
| `scope` | embedded subprocess, event subprocess | rows with it as `parent_id` |
| `call` | call activity | the ID of the called instance |
| `multi_instance` | the body | rows with it as `parent_id`, each with its number |
| `result` | the kept result of a finished repetition | one variable, which only the end of the body reads |

- **Core:** `Kind` gets these variants, and `ElementInstance` gets `attached_to` for boundary events. New commands: `FireTimer`, `ReceiveMessage`, `ThrowError`, `CallEnded`. `Start` can name a start event.
- **Changes:** `subscriptions` is a new table in `Changes`. `JobRow` gets a kind, the planned time and the cycle. Two lists are new: called instances to start, and called instances to cancel. The shell writes both as jobs.
- **Every job names an instance:** the one that it changes, or the one that it will start (`timer_start`, `call_start`, and `message_start` for a message to all that starts a process). The ID is chosen with the job. So "one job per instance" holds for all jobs, and acquiring stays as it is. The list of failed instances leaves out these three kinds, because their instance does not exist; a failed `call_start` counts for its caller instead.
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
| two messages, nobody waits, a process starts with this name | two instances. An idempotency key prevents it |
| a worker holds a task that is canceled | extending its lock and completing give `404`; its result is lost |
| a called process ends while its caller is canceled | its `call_end` job finds nothing and ends. If the caller is already gone, there is no `call_end`, and `camunda:out` is not evaluated |
| a call starts while its caller is canceled | nobody waits. The `call_cancel` job tries again until the start has finished, then cancels the new instance (ADR-0082). Tried with two sessions on PostgreSQL 17 |
| a tree of calls grows while its root is canceled | new starts find the root gone and end; `call_cancel` jobs run before all others |
| a deployment and a timer start event | the start checks for a newer version; an instance of the earlier version can still start just before. The same holds for message start events |

### 2.4 Database

New migrations, one table each, all columns with a default or `NULL` (ADR-0084).

| Table | Change |
|---|---|
| `element_instance` | `attached_to` (foreign key with a partial index), `outer_key` for the elements that these keys refer to (feature 3), `called_instance_id`, a mark for a stuck scope; `loop_counter` exists. `parent_id` changes from `ON DELETE CASCADE` to `NO ACTION`, added as `NOT VALID` and then validated |
| `process_instance` | `required_format` (feature 1), `call_depth`, `caught_errors`, a mark that a part is stuck; the columns for parent and root exist. An index on `root_instance_id` for called instances |
| `job` | `planned_at` for timers, `repeat_from` (start of a cycle), `caller_instance_id` for `call_start` with a partial index for `retries <= 0`, `message_id` with a partial index; `repeat` and `payload` exist. A unique index on `definition_id` and `planned_at` for `timer_start`. The index for the list of failed instances leaves out the kinds that start an instance |
| `process_definition` | `removed_starts`, the number of failed starts that its schedule has removed (feature 2) |
| `event_subscription` | the ID is that of the element instance, or a new one for start events; `definition_key`; indexes for waiting instances (`name`, `id`) and for start events (`name`, unique). The unused `event_subscription_lookup` goes. Autovacuum as for `job`, also for `variable` |
| `variable` | an index on `name` and the hash of the value, for variables of the process with at most 256 bytes (ADR-0078) |
| `message_to_all` | new, feature 19: a message for many receivers, stored once; a periodic task deletes those without a job |
| `external_task` | `compiled_format`, `scopes` (the IDs around the task, from the inside), `error_code`, the variables of an error that nobody caught |
| `hist_element_instance` | `loop_counter`, `is_body`, `called_instance_id` |
| `hist_process_instance` | a partial index on `parent_instance_id`, where there is one |

- **The statement of a command** (`write_statement`) has 32 shapes. Subscriptions share the flag of the jobs, so there are no more. It already deletes elements while the instance goes on, and writes `canceled` for those of a list. It has to change in two places: the root of an instance is no longer always itself, which also holds for the statements that end an instance and write warnings; a changed job (the next repetition) is a deletion and a new row, because a row cannot be deleted and inserted with one ID in one statement.
- **Ending an instance** also writes a `call_cancel` job for each `called_instance_id` that it still has, in SQL, so it works without the definition. The job has the ID of the called instance and the format of the instance that ends.
- **Locking an instance** also returns `greatest(required_format, process_definition.compiled_format)`, in the same statement. A node that does not know this format loads nothing and leaves the instance alone, also for `Cancel` (ADR-0084).
- **Fetching** external tasks reads the variables of the IDs in `scopes`, and the innermost one wins.

**Measured** for this plan (PostgreSQL 17, generic plans, sequential scans off):

| Statement | Pages of 8 KiB |
|---|---|
| message by name and business key, 100,000 instances wait for the name | 8 |
| message by name and one variable, without an index: each waiting instance | about 5 |
| running instances of one tree, 10,000 of them | 10 |
| due jobs among 500,000 timers of the future with 5 priorities | 39 |
| the next due time | 4 |

Hence the index for values in ADR-0078, and no column for "is due" (ADR-0077).

### 2.5 API, CLI and UI

| Under `/api/v1` | Purpose |
|---|---|
| `POST /messages` | `name`, `businessKey`, `processInstanceId`, `correlationVariables`, `localCorrelationVariables`, `variables`, `localVariables`; later `all`. The answer has `result` (`received`, `started`) and `processInstanceId` |
| `POST /external-tasks/{id}/bpmn-error` | `workerId`, `errorCode`, `errorMessage`, `variables`; the answer has `caught`, and so has that of completing and of a failure if a definition threw an error |
| `GET /external-tasks/{id}` | for an error that nobody caught: its code, the variables that came with it, and whether the work was reported as done |
| `GET /process-instances/{id}` | under `waiting`: timers with `dueAt`, messages with their name, calls with the ID of the instance, open scopes; for all of them `scopeId` and `attachedTo`. A call whose start has failed shows it with its job. `parentInstanceId`, `rootInstanceId`. A stuck part apart from a stuck instance |
| `GET /process-instances` | the filter `parentInstanceId` |
| `GET /process-definitions/{id}` | the next start of a timer, the number of removed failed starts, and the names of its messages with how many wait |
| `GET /jobs` | `kind` and `dueAt` of timers; `processInstanceId` is `null` for a job that will start an instance, and `callerInstanceId` names the caller of a call. The jobs of an instance include the failed starts of its calls |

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
| Calls inside each other | `max_call_depth`, 50 | the `call_start` job fails |
| Running instances of one tree of calls | `max_tree_instances`, 10,000 | the `call_start` job fails; new retries later |
| Failed starts that a schedule keeps | 10 | the oldest one goes and is counted |
| Text of a timer; least pause of a cycle | 256 bytes; 1 s | error; 1 s with a warning |
| Rows that a search for a message begins with, waiting events or variables; receivers of `all` | `max_message_candidates`, 10,000 | the search begins with something else that the message gives; `422` if all have more |
| Name of a message | 256 bytes | error at the deployment, at run time or `400` |
| Codes that the callers of a process catch, together | 1,000 | the `call_start` job fails |
| Error code; error message | as an ID; 1 KiB | `400`; cut, with a mark |
| Variables in a job between instances | as for one instance | the command fails |

**Endless loops:** one that never waits ends at `max_elements`. One that waits for a timer runs on, as one with `asyncBefore` does today, at most once per second in a cycle. A cycle that starts paths which never end stops at `max_waiting`. A process that calls itself stops at the depth or at the limit of its tree.

## 3. Decisions

All are accepted (2026-12-30). ADR-0066 has a note, because points 8 and 11 of ADR-0077 change it.

| ADR | Question | Decision |
|---|---|---|
| [0077](../adr/0077-timers-are-jobs.md) | How do timers work? | as jobs; a schedule goes on whatever happens to one start; missed repetitions fire once |
| [0078](../adr/0078-message-correlation.md) | Who gets a message? | exactly one receiver, or an error; variables are found by index |
| [0079](../adr/0079-boundary-events-and-canceled-activities.md) | How do boundary events wait, and what is left of a canceled activity? | a row beside the activity; no outputs |
| [0080](../adr/0080-bpmn-errors.md) | What if nobody catches a BPMN error? | an end event ends its path with a warning; the task of a worker stays as failed, with its results |
| [0081](../adr/0081-nested-scopes.md) | What is a subprocess? | an open scope; joins, terminate and "stuck" count per scope |
| [0082](../adr/0082-call-activities.md) | How do two instances work together? | three kinds of jobs; nothing is left over after a cancel; a limit for each tree |
| [0083](../adr/0083-multi-instance.md) | How do repetitions run? | a body with one scope each; counters of Camunda 7; results can be collected |
| [0084](../adr/0084-formats-and-upgrades-in-m5.md) | What do older nodes do? | a format for each feature; instances, jobs and external tasks carry it |
| [0085](../adr/0085-expressions-in-new-fields.md) | What if JUEL in a new field has no translation? | error at the deployment; the usual texts of calls and error definitions are translated |

## 4. Decisions for the owner

The project owner agreed with all recommendations on 2026-12-30.

| # | Question and options | Recommendation and consequence |
|---|---|---|
| O1 | A worker reports an expected error, such as "card refused", but the model says nowhere what to do then. **(a)** This path ends silently, as in Camunda 7. **(b)** The task stays as failed and is listed under "Problems", with everything that the worker has sent. | **(b)**, only for workers. With (a), an order can look completed although nobody has paid. Old workers need no change. It also covers a worker that reports its work as done while a rule in the model turns that into an error: the task then says "reported as done", because trying again would do the work twice. An error end event that nobody catches still ends its path, now with a warning, because many models use it that way. |
| O2 | A message comes, but nobody waits for it. **(a)** The sender gets an error, as in Camunda 7. **(b)** Agata keeps it for a while. | **(a)** now, (b) later as an option of the request. The sender knows at once that something is wrong. Keeping messages needs rules for how long and for whom, and can be added without breaking anything. |
| O3 | Something interrupts a task or a subprocess: a deadline, a message, an error that the worker reports, or an error end event inside the subprocess. Should Agata still calculate its output variables, as Camunda 7 does? | **No**, the same as you decided for canceled tasks (#144). They would be calculated from half of the data, and a mistake in them would stop the deadline itself. What a worker sends together with an error is kept. Models that rely on the outputs get a warning at the deployment and have to set the variable elsewhere. |
| O4 | May somebody cancel a called process alone, without its caller? **(a)** Yes; the caller then loses this path, as in Camunda 7. **(b)** No; only the whole order, from the top. | **(b).** With (a), the caller can end without having decided anything. (b) can be relaxed later, (a) could hardly be taken back. **The price:** until single steps can be skipped by hand (ENG-17, later), one broken called process can only be removed by canceling the whole order. The message says which one. |
| O5 | Two elements were planned for later (S): **(a)** "wait for whichever comes first" (event-based gateway), and **(b)** event subprocesses, which react to an event anywhere in a process. Take them into M5? | **(a) yes, (b) last, after the measurements,** or in a later milestone. (a) uses only what M5 builds anyway. (b) touches errors, scopes and the end of a process again, so it should not hold up the rest. Until then, models with it are refused with a clear message. |
| O6 | Parallel repetitions overwrite each other's results in Camunda 7. Agata can collect them in a list, with two new attributes in the model: `agata:outputCollection` and `agata:outputElement`. Are the names right? | **Yes.** They are like those of Camunda 8, so people find them. Names in models stay forever. Existing models do not change. |
| O7 | How many processes may one order start through calls, all running at the same time? Camunda 7 has no limit. | **10,000, as a setting.** A mistake in a model, such as a process that calls itself, would otherwise fill the database and slow down everybody. Above it, the call is listed as failed and can be tried again when others have ended. Hardly any real order comes near it, and whoever does raises the number. |

## 5. Features

Each is one issue and one pull request, and brings its own stored format with a sample, its cases in `scripts/compare-camunda.sh`, the changed sections of the migration guide, and the random processes of M3 with its elements. The bullets are the tests that it has to pass.

**Order and dependencies.** What a later feature adds to an earlier one is refused at the deployment until then.

| # | Feature | Needs |
|---|---|---|
| 1 | timer catch events | – |
| 2 | timer start events | 1 |
| 3 | canceling a part of an instance | – |
| 4 | boundary timers | 2, 3 |
| 5 | sending messages as external tasks | 1 |
| 6 | receiving messages | 4 |
| 7 | message start events | 2, 6 |
| 8 | BPMN errors at tasks | 4 |
| 9 | embedded subprocesses | 4, 6, 8 |
| 10 | call activities | 9 |
| 11 | call activities: versions | 10 |
| 12 | call activities in the UI | 10 |
| 13 | errors out of a called process | 10 |
| 14 | sequential multi-instance | 9 |
| 15 | parallel multi-instance | 14 |
| 16 | collected results | 15 |
| 17 | multi-instance call activities | 10, 16 |
| 18 | event-based gateway and link events | 6, 9 |
| 19 | a message to all receivers | 7 |
| 20 | crash test, measurements, comparison | 1 to 19 |
| 21 | event subprocesses, last or in a later milestone (O5) | 6, 8, 9, 20 |

### Feature 1: timer catch events (ENG-6, ENG-20, ADR-0077, ADR-0084, ADR-0085)
**Done** (#196). For later features:
- Feature 10: a called instance has to write its `required_format` when it starts; a root instance writes `NULL`. `execution.processBusinessKey` (ADR-0085 point 2) comes with it, because no field of the features before needs it.
- Features 2 and 4: `create_job` in `core/tasks.rs` takes a kind and a time, and the statement that stores jobs has both.

`timeDate` and `timeDuration`; the job kind `timer`; sleeping until the next one; `required_format`, and `compiled_format` for external tasks.
- date, duration and expression, also from a variable; in the past; every form of ADR-0047; a mistake is an error with its element, at the deployment for literals
- `P1D` and `PT24H` across both changes of the clocks, with the zone of the definition
- it fires once with two nodes, after a killed node, and when `NOTIFY` is off
- new retries for a timer of tomorrow do not fire it; for a failed one they do at once
- 100,000 timers of the future with 25 priorities: due jobs are found by index, and other jobs are not slower
- a node of format 4 leaves the timer and the instance alone; a task or an instance with a higher format is not touched, also by `Cancel`
- `required_format` is `NULL` and the definition is too new: `Cancel` gets `503` and changes nothing; a definition of a known format that cannot be loaded can still be canceled
- JUEL without a translation is an error at the deployment, with a proposal

### Feature 2: timer start events (ENG-2, ENG-20, ADR-0077)
**Done** (#197). For later features:
- Feature 4: `agata_engine::cycle::Cycle` computes the times of a cycle at a boundary event, too. `timeCycle` at a catch event is still refused.
- Features 7 and 10: the index `job_failed_instance` leaves out `message_start` and `call_start` already.
- Features 7 and 10: a job that starts an instance only has a key in `process_instance_id`, and the instance gets its ID when it starts (ADR-0077 point 12, changed). A called process that has to be known before it starts needs a decision about its ID.

Cycles and cron, and jobs that start an instance. Useful alone: processes on a schedule.
- all four forms of a cycle with the times of Camunda 7: `R4/<start>/PT5M` starts 5 times, `R4/PT5M` 4 times; counted back from an end; a cycle that is over
- January 31 plus months; the least pause; a start many years ago with a short pause is computed at once
- cron: a table of expressions with the next five times, computed with the library of Camunda 7; `L`, `W`, `#`, names; `*` as the year, other seventh fields; the warning about numbers as weekdays; February 30; both changes of the clocks
- after an outage of five periods: one start, then the next regular one
- a new version takes over the schedule; two nodes during a deployment; the new version without a timer ends it
- the schedule goes on when a start fails, when a node is killed before, between and after the two steps, when leases are lost until the start stops, and when no node can load the definition for more than a day
- new retries for a failed start do not begin a second chain; one repetition never starts two instances; the eleventh failed start removes the oldest one, and the count is kept over the next repetitions; a deployment logs how many failed starts it has removed
- more failed starts than a page has places: the list of failed instances shows none of them, no damaged rows, and all instances that have really failed; the list of jobs shows the starts
- two schedules and normal jobs are acquired in one look; a schedule after a lost lease
- none and timer start together, or two timers: refused, as in Camunda 7

### Feature 3: canceling a part of an instance (ENG-7, ENG-8, ADR-0079, ADR-0081)
**Done** (#198). For later features:
- `Run::cancel_part` in `core/cancel.rs` takes an element or everything in a scope. Whoever removes an element that can have others in it or at it calls it first, or the command fails with `Cause::LeftBehind`. If an activity ends normally, that is one call for each event attached to it, and one for the scope of the activity if something can be left in it. A call with the activity itself would cancel it.
- Feature 4: a boundary event that has not fired has no entry in the history (ADR-0079 point 8), so its row needs no canceled step. Today every row gets one, because each one has started. `Cancel` with 10,000 elements has to be measured again with boundary events, because PostgreSQL checks the keys of activities that have them.
- No command can reach these cases yet, so features 4 and 9 have to test them: paths that have not started inside a canceled element, while paths of other scopes stay; a join whose round was canceled gets another path in the same command; a path that goes on after a canceled part keeps its scope.
- Feature 9: canceling the only element in a scope leaves the scope empty, and the caller has to end it. `cancel_part` looks at all elements of the instance, so many scopes that end in one command need an index that stays.
- Features 4, 6 and 8 call it with the activity, and then the path goes on from the event. Features 9, 14 and 15 call it with a scope.
- Whatever starts gets the scope of the path that leads to it (`Run::scope`). Feature 9 has to set it when a path goes into a subprocess, and to count joins, the end and `stuck` for each scope: they still look at the whole instance.
- An element has to be stored together with the first element in it or attached to it, or the database refuses the others (`outer_key`, ADR-0081).
- The random processes put elements into each other and attach them without a model that says so. Features 4 and 9 replace this by real models.

The function of the core, the statement and the history. Nothing new can be deployed; terminate end events and `Cancel` use it from here on.
- the instance goes on after a part was canceled: changes, state and history agree (random processes that cancel any element)
- tasks, jobs and variables of the canceled part are gone, and nothing else is; a forgotten child is an error
- terminate and `Cancel` behave as before, also with 10,000 rows; the migration runs while nodes of the last version work

### Feature 4: boundary timers (ENG-7, ADR-0079)
**Done** (#199). For later features:
- Features 6 and 8: `Behavior::BoundaryEvent` has a `BoundaryTrigger` for each kind of event. `core/events.rs` lets the events of an activity wait (`wait_at_events`) and goes on behind one (`fire_event`). A message that does not interrupt stays instead of writing a new row.
- Feature 9: `wait_at_events` is called only for user tasks and external tasks. A subprocess, a call activity and a receive task have to call it, too, and loading (`check` in `runtime/instance.rs`) accepts events only at the first two kinds.
- `leave` removes the waiting events with one look at all elements of the instance, only at an activity that has events. Many activities with events that end in one command need the index that feature 9 needs.
- The random processes have real boundary events now. They still put elements into each other without a model.
- The next migration can add an index on `element_instance (process_instance_id, id)`: the read of one instance sorts all of its elements to show the first 100. It can also give `element_instance` the autovacuum settings that `job`, `external_task` and `user_task` have.
- The history of an instance grows with each repetition of a cycle. A setting for the least pause of cycles belongs to the cleanup of the history (M6).
On user tasks and external tasks; interrupting or not; cycles. Deadlines and reminders work from here on.
- the timer and the completion at the same time, 1,000 times: exactly one path goes on
- several events on one activity; two that are due at once; a reminder every day until the task is done
- the canceled task is gone for its worker, and none of its rows is left; outputs do not run; its inputs can set the time
- async before and after, on the activity and on the event
- a cycle on an interrupting event fires once, with a warning at the deployment
- a warning at the deployment for an activity with outputs and an interrupting event

### Feature 5: sending messages as external tasks (ENG-3, ENG-5, ENG-6)
**Done** (#200). For later features:
- `Behavior::external_task` is the one place that says which elements a worker does. A new element that waits for a worker goes there.
- Send tasks are activities, so boundary events of features 6 and 8 work at them without more. The two events are not.
- Feature 6 reads the `bpmn:message` elements. Throw and end events keep ignoring `messageRef`, as Camunda 7 does.
- A message end event with a send of Agata's own (feature 19) would be a new variant with its own format.

Send task, message throw and message end. Can come at any time after feature 1, which gives external tasks their format.
- with `camunda:type="external"` or a Java delegate they are external tasks, with every field that a service task has
- throw and end without one pass through; a send task without one is an error, as in Camunda 7 (`parseSendTask`)

### Feature 6: receiving messages (ENG-6, ENG-7, MSG-1, MSG-5, API-4, ADR-0078)
**Done** (#201). For later features:
- Feature 7: rows of message start events have no `process_instance_id`. The index `event_subscription_name` leaves them out, so they need one of their own. `Services::send_message` ends with `NoReceiver` where a start comes next.
- Feature 9: the search follows `parent_id` from the element that waits, so local variables of a subprocess are found. Tests for this need nested scopes.
- Feature 19 and `all`: `max_message_candidates` is there, and `STILL_FITS` checks a receiver under the lock.
- The statements in `agata-store-pg/src/message.rs` force the order of their joins. `pg_message_plans.rs` checks them with 100,000 instances and with plans from when the tables were small; a new condition belongs into this test.

Catch event, receive task, boundary message; `POST /messages`, CLI.
- by business key, variables, ID and all together; none; several; `correlationVariables` do not see a variable of a scope, `localCorrelationVariables` do, and only those
- two equal messages at once, two different ones for one receiver, a message during a completion
- the variables of the receiver change between searching and locking: the search begins again
- types: `1`, `1.0` and `"1"`; `null`; a JSON value
- not interrupting: each message starts a path
- local variables at a catch event, a receive task and a boundary event; an input with the same name; an expression as the name, `null`, blank and too long
- 100,000 instances wait for one name: one is found by key and by variable, through the index; values over 256 bytes; an instance ID that does not fit starts nothing
- a rare and a common variable, in both orders; a common variable with few instances that wait for the name: both find their receiver; `422` only if the name and every value are common
- the same key twice; the cost of writing variables with the new index is measured

### Feature 7: message start events (ENG-2, ENG-16, ADR-0078)
A process can begin with a message.
- a waiting instance comes before a start; with an instance ID, nothing starts
- only the latest version; two processes with one name are refused, also when they are deployed at the same time
- the business key of the message becomes that of the instance; a repeated key starts one instance
- several start events; starting by key with a single message start event
- a deployment moves a name from one process to another; a start while a new version is deployed; two messages at once start two instances; local variables

### Feature 8: BPMN errors at tasks (ENG-3, ENG-7, EXT-3, #145, ADR-0080, ADR-0085)
Error boundary event, the request of the worker, `camunda:errorEventDefinition`, `camunda:errorMessage`, error end event.
- code before catch-all, in any order of the model; `errorCodeVariable`, `errorMessageVariable`; an error reference that does not exist is its own code
- nobody catches it: for a worker, a definition and an end event; new retries afterwards
- a wrong worker, an expired lock, the same request twice with and without a key
- definitions on completion and on failure; one that cannot be evaluated; `externalTask` in FEEL and JUEL
- models that #145 refuses can be deployed
- the variables of the worker: an input with the same name; nobody catches the error; the work was reported as done, and new retries afterwards
- the expressions of the Camunda manual with `getErrorDetails().contains(…)` and `getErrorMessage()`; the retries are those from before; the warning about a code that nothing catches

### Feature 9: embedded subprocesses (ENG-8, VAR-2, ADR-0081)
One new scope, and everything so far works inside and at it.
- nested up to the limit; the end of the last path; no start event, two, a flow across the border
- variables: an input hides one of the process, a result without an existing variable goes to the process, outputs
- a worker sees the variables of all scopes, the innermost one first, also in a fetch of named variables
- terminate inside ends only the subprocess; a join in each of two scopes; a loop around a subprocess
- stuck: inside while a task waits outside, shown as "a part cannot go on"; not with an interrupting timer
- every boundary event of features 4, 6 and 8 at a subprocess, with tasks, timers and joins inside; an error end event inside
- `Cancel` of 10,000 rows in nested scopes reads by index
- UI: a way into a collapsed subprocess of its own, because the module of bpmn-js for it is left out on purpose (ADR-0008); names with markup are shown as text
- the outputs of a subprocess that an error end event inside has ended do not run

### Feature 10: call activities (ENG-8, ENG-16, ADR-0082, ADR-0084, ADR-0085)
The latest version, mappings, end, cancel, limits, history, and the IDs in the API. An error event at a call activity or at any scope around it is refused until feature 13, so no definition changes its behavior then.
- a process that does not exist, deployed later: new retries start it. Until then the caller is in the list of failed instances, once and not as a damaged row, and the failed `call_start` is among its jobs and in its `waiting` entry
- `camunda:in` and `out`: `all`, source, expression, `local`; a mistake in each; the largest variables; `businessKey="#{execution.processBusinessKey}"` as the Camunda Modeler writes it
- cancel before, during and after the start, by `Cancel`, by a timer and by terminate, 1,000 times with killed nodes: no called instance is left over; `call_cancel` runs before, during and after its `call_start`, also when the start commits between its two steps
- a process that calls itself several times is canceled while it grows: it ends completely; without a cancel it stops at the limit of the tree
- the called process has an old definition: a node of an earlier format of M5 does not touch the instance, its jobs or its tasks
- a called process that ends at once; three levels; the depth limit
- the caller or its call activity is gone: the called process ends without a `call_end` job, also if its `camunda:out` has a mistake
- three levels, and the one in the middle has the lowest format: the innermost instance gets the highest one of all
- only the root can be canceled; a called instance for which no call activity waits can be, also while its caller goes on
- 100 calls of one instance start in parallel; all their ends arrive
- `variableMappingClass`, `caseRef`, a tenant, and until feature 11 every binding but `latest` are refused

### Feature 11: call activities: versions (ENG-8, ADR-0082)
`deployment`, `version` and `versionTag`.
- all four bindings, also as expressions; a version, a tag or a deployment without the process; two versions with one tag, as in Camunda 7

### Feature 12: call activities in the UI (ENG-8)
Until then, the lists show called processes as normal ones, with their IDs.
- links from the call activity to the called process and back, for running and ended ones; the path from the root; canceling a called process leads to its root

### Feature 13: errors out of a called process (ENG-7, INC-1, ADR-0080, ADR-0082)
`caught_errors`, with a format of its own.
- caught at the call activity, in a subprocess around it, and two levels up; `out` mappings arrive as well
- nobody catches it: rules of ADR-0080 in the called process, and the caller goes on after an end event
- the caller is canceled while the error is under way
- a new caller over an old process in the middle: the codes reach the innermost process; definitions of feature 10 behave as before

### Feature 14: sequential multi-instance (ENG-9, ADR-0083)
For tasks and subprocesses. The body with its counters, one repetition after another.
- number, collection, both, none; 0 and 1; not a list; a list that shrinks while the body runs
- the counters at every step equal to those of Camunda 7; the completion condition reads them, the element and the variables of the repetition, also after the last one
- async at the body and at the repetition; retries of one repetition; boundary events at the body
- a call activity that repeats, a parallel body and `agata:outputCollection` are refused until their features

### Feature 15: parallel multi-instance (ENG-9, ADR-0083)
All repetitions at once.
- the condition is true while others wait: they are canceled, with their tasks and jobs
- a message to one repetition by its element variable, at a receive task and in a subprocess
- more repetitions than the limits: the error names the number, and nothing is stored
- UI: "3 of 10"

### Feature 16: collected results (ENG-9, ADR-0083)
`agata:outputCollection` and `agata:outputElement`, sequential and parallel.
- the order of the collection; canceled ones; an error in the expression; `null` as a result
- neither the condition nor a worker sees results before the end; the body is canceled in between; the limit of kept results

### Feature 17: multi-instance call activities (ENG-8, ENG-9)
One called process for each repetition.
- `camunda:in` and `out` with `all`, parallel and sequential: the counters stay right
- the completion condition cancels called processes; more calls than the limit of the tree; collected results

### Feature 18: event-based gateway and link events (ENG-4, ENG-6)
Both are small.
- the first event wins, the others are gone; a timer against a message, two messages
- behind it catch events or receive tasks, but not message events and receive tasks together; one incoming flow each
- refused: `eventGatewayType="Parallel"`, and `asyncAfter` at the gateway as in Camunda 7 (`parseEventBasedGateway`)
- links: several throws to one catch; a name without a catch, or with two; across scopes; a loop of links ends at `max_elements`

### Feature 19: a message to all receivers (MSG-1, ADR-0078)
`all` in the request and in the CLI.
- 1,000 receivers with two nodes: each gets it once; one that fails does not stop the others
- a receiver that is gone; starting a process as well; the limit; a repeated key
- the largest variables for many receivers are stored once, and the periodic task deletes them after the last job: two nodes finish the last two jobs at once; an instance ends and takes its job with it; a failed job keeps its message

### Feature 20: crash test, measurements, comparison
No new behavior.
- the crash test of M4 with timers, messages, calls and multi-instance: every instance ends, and none is left without its caller
- measured with one and two nodes: the rates of M4 again, 10,000 timers due at once, messages per second by key and by variable, 1,000 called processes of one caller
- a real order process with all elements of M5 in both engines
- the test of feature 10 with a growing tree again, with several nodes

### Feature 21: event subprocesses (ENG-8, last, or in a later milestone: O5)
Start events for timer, message and error, interrupting or not, in a process and in a subprocess.
- an error inside the event subprocess is not caught by itself (`isReThrowingErrorEventSubprocess`)
- it interrupts the scope, but the scope ends normally afterwards; several at once
- an instance is not over while one of them runs; waiting for its start event does not keep an instance open
- the order of ADR-0080 point 1, also without a code before a boundary event with it; the boundary events of an interrupted subprocess keep waiting; the scope is not stuck; `processVariablesToTriggeredScope`

**Stopping points:** after 4 there are schedules, deadlines and reminders; after 8 most integration processes run; after 19 the M part is complete, because MSG-1 asks for one receiver or all.

## 6. Deviations

- **M1's notes:** cron has the rules of Spring 5.3 and not those of Quartz: `CronTimer` of 7.24.0 uses `CronType.SPRING53`, six fields without a year. A send task without an implementation is an error in Camunda 7.24.0, not a step that does nothing. A receive task without a message waits there for `signal`, also over REST; Agata refuses it, because a message says more clearly what is expected.
- **Architecture §6** finds a receiver by a correlation key; ADR-0078 uses the business key and variables. **§3.1** lists `TriggerTimer`, `CorrelateMessage` and `ChildCompleted`; the names become those of section 2.1. Both are marked there as planned.
- **ENG-4 and ENG-8** have the event-based gateway and event subprocesses as S; O5 would take them into M5.
- **Differences to Camunda 7** that users notice go into the migration guide with their feature. *W* also gives a warning, *E* an error at the deployment.
  - *Timers:* the end of the month in cycles; the least pause (*W*); a failed timer holds its cycle; numbers as weekdays in cron from before 7.24 (*W*); a cron that never comes (*E*).
  - *Messages:* an instance ID that does not fit never starts a process; `all` works in several transactions; the name is evaluated after the inputs; a receive task without a message (*E*).
  - *Boundary events and errors:* no outputs of canceled activities, for all four causes of O3 (*W*); an error of a worker that nobody catches (*W* for `errorEventDefinition`); variables of an error survive an input with the same name.
  - *Calls:* a process that cannot start fails later than its caller; the caller goes on in a later transaction, so a client does not see its next task at once; canceling a called process; the limit of a tree.
  - *Expressions:* JUEL without a translation in a new field (*E*), with what to write instead (ADR-0085).
  - *Event-based gateway:* receive tasks behind it are allowed, as in BPMN; events with more than one incoming flow are refused (*E*).
  - *Event subprocesses:* an interrupting one leaves the boundary events of its subprocess waiting, as in BPMN.
  - *Not in M5* (*E*): conditional events, transactions, and what section 1 names.

## 7. Risks and weakest points

1. **Canceling a part of an instance** (feature 3) touches the core, the statement and the history at once, and much after it builds on it. That is why it is a feature of its own, with random processes, before anything needs it.
2. **Large instances get slower.** Every command loads all rows and variables of its instance. Parallel multi-instance makes such instances common. Feature 20 measures it; loading less is a change of its own.
3. **One busy caller.** The ends of its calls change it one after another. Two nodes hand it back and forth with pauses.
4. **Canceling a large tree** takes one job for each instance. Nothing new starts in it after the root is gone, but the last instance ends some time after the answer.
5. **The first upgrade to M5** depends on people: nodes from before do not check the format of instances and external tasks (ADR-0084 point 5). An operator who sets the retries of a timer on such a node fires it early.
6. **Cron** is more work than it looks, because existing schedules must keep their meaning. The table of feature 2 comes from the original library.
7. **The index for messages** makes every write of a small process variable more expensive, also for processes without messages. If feature 6 measures too much, the search by variables keeps its limit without the index.
8. **21 features** are many formats and releases. The order lets each one be used alone, and the stopping points allow a pause.

**What later work needs.** *M6:* failed `call_start` and `call_end` jobs and uncaught errors are sources of incidents, `root_instance_id` leads to the root cause, and retention goes by the root. No feature reads the history to go on, so every history level stays possible. *M7:* a message and a timer start have no user; the permission to send a message is checked against its receiver; `/engine-rest/message` and `bpmnError` map to the same services. *ENG-17, ENG-19:* rows know their scope, and what a called instance has stored about its caller has to be changed by a job. *Signals:* the fan-out of feature 19.

## 8. What is checked and what is not

**Read in the sources of Camunda 7.24.0** (the classes that this plan and the ADRs name): forms and cycles of timers, schedules of new versions, correlation, order of inputs and events, search for errors, call activities and their cancel, multi-instance, rules of the parser. The form of the business key comes from the Camunda Modeler (`CallActivityProps.js`).

**Not checked, so assumptions until the comparison runs them:**
- cron in Camunda 7 before 7.24 beyond the update guide. What the library of 7.24.0 does when the clocks change was run for feature 2 (ADR-0077, #197)
- how often a repeated message reaches an event that does not interrupt: read (`EventSubscriptionEntity` is not deleted), but not run
- which elements are common in real models: experience, not counted

**Tried on PostgreSQL 17 only:** the statements of section 2.4 on simplified tables, and a `call_cancel` during a start. PostgreSQL 15 and the real statements follow with their features. The defaults of the limits are estimates.
