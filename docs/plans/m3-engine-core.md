# M3: engine core – design and feature split

## 1. Goal & scope

The engine executes a process in memory: it starts an instance, follows the flows, waits at tasks, and goes on when a task is completed. There is no database, API or UI in M3; M4 stores what the core returns.

| Req | M3 | Later |
|---|---|---|
| ENG-1 | the token model, one result per command | storing it in a transaction: M4 |
| ENG-2 | none start | message, timer, signal: M5 |
| ENG-3 | none and terminate end | error: M5; the rest later |
| ENG-4 | exclusive, parallel | inclusive, event-based: later |
| ENG-5 | service (external), user, manual, none; business rule as an external task | receive: M5; DMN decisions: with the DMN milestone (#20); script, send: later |
| ENG-6 | none throw event (passes through) | M5 |
| ENG-10 | async before and after as wait states | the jobs behind them: M4 |
| ENG-13 | applying inputs and outputs | – |
| VAR-2 | scopes of the process and of activities | subprocess scopes: M5 |
| NFR-10 | repeatable scenarios with a fixed clock and fixed IDs | a public test harness, coverage reports |
| NFR-15 | limits per command | limit for all variables of an instance: M4 |

**Out of scope:** retries, failures and locks of external tasks (M4), BPMN errors (M5), incidents and history tables (M6).

## 2. Design

Code: the module `agata_engine::core`, without `sqlx`, `tokio` or a clock of its own.

```rust
pub struct Definition { /* CompiledProcess + CompiledExpressions, checked once */ }

pub struct InstanceState {
    pub id: Uuid,
    pub business_key: Option<String>,
    pub elements: BTreeMap<Uuid, ElementInstance>,      // waiting elements and open scopes
    pub variables: BTreeMap<(Uuid, String), Variable>,  // (scope, name)
}

pub struct ElementInstance { pub element: ElementIdx, pub parent: Option<Uuid>, pub kind: Kind }

pub enum Kind {
    AsyncBefore { arrived_by: Option<FlowIdx> },
    AsyncAfter { flow: Option<FlowIdx> },
    Join { arrivals: Vec<FlowIdx> },
    ExternalTask,
    UserTask,
    // Scope: with M5
}

pub enum Command {
    Start { business_key, variables, start_user },
    CompleteExternalTask { element_instance, variables, local_variables },
    CompleteUserTask { element_instance, variables },
    ContinueAsync { element_instance },
    Cancel,
}

pub fn execute(definition: &Definition, state: InstanceState, command: Command, ctx: &Ctx)
    -> Result<Outcome, ExecutionError>;   // Outcome { state, changes, history }
```

- `Ctx` supplies the time, the IDs and the limits. Tests use a counter for the IDs.
- Paths to follow are kept in a list, not on the call stack, so a long process cannot overflow it. Terminate and `Cancel` clear this list too.
- `ExecutionError` names the element and the cause (condition, mapping, no matching flow, limit, unknown element instance). It contains no values of variables.
- Conditions on the flows of an activity: the default flow is set aside first. Every other flow without a condition or with a true one is taken; if there is none, the default flow; if there is no default flow either, it is an error (`BpmnActivityBehavior`). A parallel gateway ignores conditions.
- An exclusive gateway takes the first matching flow in document order, then the default flow; none at all is an error (`ExclusiveGatewayActivityBehavior`).
- A path without an outgoing flow ends. The instance ends with its last path.
- Terminate end event and `Cancel` remove all waiting elements; changes and history name each of them.
- A business rule task with a DMN decision cannot be executed yet: creating the `Definition` fails and names the element.

## 3. Decisions

| ADR | Question | Decision |
|---|---|---|
| [0056](../adr/0056-engine-core-execution.md) | What does a command store, and what happens after an error? | waiting elements and open scopes; all or nothing |
| [0057](../adr/0057-parallel-join-per-path.md) | When does a parallel join continue? | one token per incoming flow (BPMN), and a stuck instance is reported |
| [0058](../adr/0058-variable-scopes-and-mappings.md) | Where do the results of a task go? | as in Camunda 7, also in the order: result, conditions, outputs |
| [0059](../adr/0059-limits-per-command.md) | What stops an endless loop? | 10,000 elements, 5,000,000 FEEL steps and 64 MiB of written variables per command |
| [0060](../adr/0060-unknown-variable-in-conditions.md) | What does a typo in a condition do? | for an unknown variable an error, never a path |

## 4. Features

Each feature is one issue and one pull request. Order: 1 to 8. Feature 1 does not depend on the others and can start at once.

### Feature 1: FEEL support for commands (ENG-12, NFR-15)

In `agata-feel` and `agata_engine::expr`: one step budget for several evaluations; a reliable report of unknown variables (ADR-0060); reading a large variable without copying it.

Tests:
- an unknown variable in `not(…)`, `!=` and `if`, for FEEL and JUEL; after many other warnings; in a part that is skipped
- the same variable with the value `null`; filters over contexts, `null`, numbers and an empty list; nested filters; `some` and `every`
- the keys of a map (`map_keys`) share the budget too; then their own limit can go
- many expressions share one budget; the measured worst cases stay as they are

Built in #81:
- `Evaluation` (clock and `StepBudget`) is passed to every function of `agata_engine::expr`; `Ctx` creates one per command from `max_command_steps`. `LimitExceeded::Budget` is the error of the command, `Steps` that of one expression. Literals take no evaluation steps; they count as bytes written (feature 4). Converting a text to an identifier, priority, date or key takes one step per 64 bytes, also for the split at commas.
- `condition` fails with `ExprError::UnknownVariable`. What is not found is described at `Evaluated::unknown_variable`: keys in paths, and names in a filter that looks at a context, at `null` or at an empty list.
- `Variable` holds the stored form and its FEEL value. It is converted, and checked, when it is created.
- The number of keys of a map that are expressions has no limit of its own: the budget limits the work. All keys of a map together are at most `max_variable_size` long.

Measured (2026-12-23, release build, 2 cores): 1,000 reads of a variable of 16 MiB take about 0.6 ms in total, while converting it once takes 2 ms (one text) or 130 ms (150,000 small entries). 45,000 keys of 1 KiB, each an expression, take 0.45 s and 225,000 steps. 5,000,000 of the smallest evaluations use up the budget in 1.0 s. No case of `bench worst all` takes more than 0.6 s. Converting texts takes at most about 0.4 µs per step (a full list of candidates), so 1.8 s for the whole budget.

### Feature 2: start, follow, end (ENG-1, ENG-2, ENG-3, NFR-15)

`Definition`, the types of section 2, `Command::Start`, `Ctx`, changes and history; none start and end events, none and manual tasks, throw event, flows without conditions including several from one element; the limit for elements.

Tests:
- start → task → end gives the expected history in order and no rows
- several flows leave one element: each path ends, then the instance
- a loop without a wait state ends at the limit and names the element
- 10,000 elements in a row do not overflow a 2 MiB stack
- the same input gives the same result twice
- a DMN decision is refused with its element

Built in #82:
- `Command::Start` takes the state `InstanceState::new(id)`; the caller chooses the ID of the instance. When the instance ends, the state is the same as before the start, and `HistoryEvent::InstanceEnded` is the last step.
- An ended instance looks like one that has not started, so the ID of an instance is never used again after `HistoryEvent::InstanceEnded`.
- `Definition::new(process, &ExprOptions)` compiles the expressions itself and keeps the options, so neither can belong to another process. It returns the warnings, or all diagnostics with the error. The limits for a whole document (ADR-0046) are checked by `compile_processes` at the deployment (M4); each process of a document that passes also passes alone.
- The business key and the start user are checked like the names of variables. An empty or blank business key is kept, as in Camunda 7; one with a line break or an invisible character is an error, unlike there. `Debug` shows neither.
- `Changes` holds at most one change per row, by the ID of the element instance and by scope and name. An instance that starts and ends in one command changes no row.
- The clock is read once per command. That time is `Outcome::at` and the clock of the one `Evaluation`.
- An element chooses its flows when it is left. Paths that have not started are kept as one list per element, borrowed from the model if all flows are chosen. Otherwise a loop over an element with thousands of flows would fill the memory below the limit for elements. Feature 3 returns the chosen flows from `choose_flows` as a list of their own; all these lists together hold at most 10,000 flows.
- Bytes written: every row and every step counts at least 64 bytes. A variable counts twice, for its row and for its history. Deleting counts nothing.
- What a later feature brings is `Cause::NotSupported`, when the path reaches it.

### Feature 3: conditions (ENG-4, ENG-12)

Exclusive gateway, conditional flows, default flows.

Tests:
- first match in document order, default flow, no match; a default flow without a condition next to true ones
- conditions that give `null`, text or an error, or read an unknown variable; the default flow is not taken

Built in #83:
- `choose_flows` evaluates the conditions when an element is left, before `ElementEnded` and before any flow is followed. An activity or event evaluates all of them, an exclusive gateway those up to the first match, so a mistake behind it does not show, as in Camunda 7.
- `Cause::Condition` names the flow and carries the `ExprError`, also when the budget of the command is used up. `Cause::NoMatchingFlow` is the error without a match and a default flow. Start events and throw events follow the same rules as activities.
- An exclusive gateway without a default flow takes a flow without a condition where it stands in document order, as in Camunda 7. Conditions after it are never evaluated, and the warning of the parser says so.
- `HistoryEvent::ConditionWarnings` keeps the warnings of a condition that has a result, true or false. Each warning counts 64 bytes and its message. M4 needs a place for them in the history.
- `InstanceState::visible` is the only place that looks up variables for expressions. Feature 4 extends it to scopes.
- The flow of a gateway, a default flow, and all flows of an element are borrowed from the model. If an activity or event chooses only some of its flows, they are a list of their own that counts towards the limit of 10,000 waiting flows.

### Feature 4: variables and mappings (ENG-13, VAR-2)

Scopes, lookup, setting, inputs, outputs, lists and maps, the initiator; the limit for bytes written.

Tests:
- the rules 1 to 3, 5 and 6 of ADR-0058 for activities that do not wait
- a condition reads a variable that an output of the same activity changes: it sees the old value, a gateway afterwards the new one
- an input that names an earlier input; an output that hides a process variable
- a mapping that fails leaves the state unchanged
- a loop that copies a large variable ends at the limit, also with literal values

Built in #84:
- A chain of scopes has the innermost one first and the process instance last. `InstanceState::visible` takes it. The outer scope of an element is the rest of its chain. An element has a scope of its own only if it has parameters; feature 5 adds every user and external task (`Run::scopes`).
- `Visible::count` is the number of all variables to the power of the number of scopes, because the price of a lookup is its logarithm.
- `core/variables.rs` converts and charges every part of a list or map before it evaluates the next one. All parts share `max_variable_size`. What is left for the command limits them, too, and all keys of a map count before its first value is evaluated. A finished value counts towards the bytes written, twice, before the next parameter.
- Towards the bytes written, every value and every key in a variable counts at least 64 bytes (note in ADR-0059). `max_variable_size` still counts as in ADR-0048.
- `Cause::Mapping` names the direction and the parameter. `HistoryEvent::MappingWarnings` keeps the warnings, one event for each expression and one for the keys of a map. M4 needs a place for them, as for those of conditions.
- Parameters with the same name run one after the other, as in Camunda 7. Each one is in the history, and the last one wins.
- The initiator is set before the start variables, so a start variable of the same name wins, and it is `null` without a start user (`ExecutionEntity.initialize`, `PvmExecutionImpl.start`, 7.24.0).

### Feature 5: external and user tasks (ENG-5)

Wait states, `CompleteExternalTask`, `CompleteUserTask`; topic, priority, assignee, candidates, dates and form through the typed functions of `agata_engine::expr` (ADR-0047).

Tests:
- create, wait, complete, continue; the result of a worker with and without an input of the same name
- a condition after the task reads a local variable of the worker; it is gone afterwards
- a topic that uses an input of its task
- completing an unknown, finished or wrong kind of element instance
- every command but `Start` fails with `Cause::NotRunning` for an instance that has not started or has ended, so that only a running instance can end
- a condition after the task fails: the task is still there
- an invalid topic, assignee or date
- the limits for waiting elements and for bytes written, with many tasks that have many candidates

Built in #85:
- **State:** the element and its `Kind`, nothing else, as no command reads a field of a task again. **Changes:** `external_tasks` and `user_tasks`, by element instance, have a row with every evaluated field and one that deletes it. What the model has (name, properties) and what only the store knows (lock, claim) is not in them. **History:** `ExternalTaskCreated` and `UserTaskCreated` have the same fields; `ElementEnded` completes the task.
- Service tasks and business rule tasks with an external implementation or a Java delegate are external tasks.
- Order on entering: scope, inputs, the check of `max_waiting`, then the fields. External task: priority, topic (`ExternalTaskActivityBehavior`). User task: due date, follow-up date, priority, assignee, candidate users, candidate groups (`TaskDecorator`), then the form.
- Camunda 7 evaluates the form when somebody reads the task (`TaskEntity.initializeFormKey`). Here it is evaluated with the other fields, because the row has it: a mistake in it shows when the task is created. Whether the form exists is not checked. Its version goes through `CompiledExpressions::version`, which is `priority` from 1 on.
- Without a priority, an external task has the one of its process (`camunda:taskPriority`, ADR-0062) or 0, and a user task 50, as in Camunda 7 (`DefaultPriorityProvider`, `TaskDecorator`). **Deviation:** a `null` priority of an external task or of the process is an error there; here the next one is used.
- An assignee, priority, date or form that evaluates to `null` is not set. If the `null` comes from an unknown variable or a failed calculation, the command ends with an error that names the field (ADR-0061, #96).
- A field that the model has, but that is not set, is in `HistoryEvent::FieldNotSet` and in `not_set` of the row, and so are candidates that are an empty list. M4 has to store both; otherwise the task looks like one without the field in the model.
- **Deviation from Camunda 7** *(names: until #99, ADR-0073)*: the `name` and `documentation` of a user task are not evaluated. Camunda 7 evaluates expressions in both (`TaskDecorator`; ADR-0062).
- The result of a worker is set before its local variables (`ExternalTaskEntity.ensureVariablesSet`), so it never changes a local variable of the same name.
- `Cause::Field` names the field. `HistoryEvent::FieldWarnings` keeps the warnings; M4 needs a place for them, as for those of conditions and mappings.
- `Cause::NoSuchElementInstance` for an ID that never existed or has gone on, `Cause::WrongKind` for another kind of element, `Cause::NotRunning` for an instance that has not started or has ended.
- Bytes written: 64 each for the element, the row of the task and its event. Every text and candidate counts at least 64, twice, before the next field is evaluated. The candidates of one field are limited by `max_list_items`.
- The room of a parameter is counted in whole bytes, so many warnings are no longer rounded up one by one.

### Feature 6: async boundaries (ENG-10)

`asyncBefore`, `asyncAfter`, `ContinueAsync`.

Tests:
- before: inputs run only after the boundary; every token waits on its own
- after: two of three flows are chosen, each waits on its own, no condition is evaluated again
- an activity without outgoing flows

Built in #86:
- Both boundaries work on every element that the core can execute, also on start, end and throw events and exclusive gateways. With `asyncBefore` on the start event, the instance and its variables are there, and it waits.
- **IDs:** a boundary has an ID of its own, before and after the element. The element gets its ID when it is entered, as in Camunda 7.24.0 (`PvmExecutionImpl.enterActivityInstance`, called by `PvmAtomicOperationActivityInstanceStart`). After an element, there can be several boundaries, so none of them could keep its ID.
- **History:** `ElementStarted` comes after the boundary before the element, `ElementEnded` before the one after it (`PvmAtomicOperationTransitionNotifyListenerEnd`). The boundary itself is only in the `Changes`.
- **Limits:** an element counts towards `max_elements` once, in the command that enters it. A boundary counts towards `max_waiting` and as one row of 64 bytes.
- An element that cannot be executed yet fails when the path arrives, not behind its boundary.
- `ContinueAsync` has the errors of the task commands. If anything fails, the boundary still waits.
- For feature 7: `AsyncBefore` keeps `arrived_by`, but `Run::enter` does not take it yet. A parallel join needs it.
- For M4: every new `AsyncBefore` or `AsyncAfter` row in `Changes::elements` needs a job, and its deletion ends the job. `exclusive` and the retry cycle are in the model, at the element of the row; `camunda:jobPriority` is not, the parser only reports it. `element_instance` needs columns for the flow and for the kind of boundary (before or after).

### Feature 7: parallel gateways, terminate, cancel (ENG-3, ENG-4)

Tests:
- split and join in every order of arrival; a gateway that joins and splits; two joins in a row; a join with `asyncBefore`
- one flow delivers twice; the second round of a loop
- an exclusive split before a parallel join reports `Stuck`; not while a task or an async boundary is open
- terminate and cancel with open tasks, waiting joins, and paths that have not started yet

Built in #87:
- **Joins** (`core/joins.rs`): a parallel gateway with more than one incoming flow is a join. It has one `Kind::Join` row for each round that is not complete, so a join can have several rows. A token goes to the first round without its flow. An earlier round therefore has all flows of a later one, and the order of the rounds needs no field of its own: the round with the most arrivals is the first.
- **History:** a join starts with the first token of a round and ends with the last one, with the ID of its row. **Deviation:** Camunda 7 has one activity instance for each token.
- **Limits:** a round counts once towards `max_elements`. Towards `max_waiting`, every token that waits at a join counts, like a task or a boundary. The token that completes a round needs no room; the ones before it do, also if the same command completes the round. Each token counts as one row written. The row is copied once per command, and then counts with all its tokens.
- **`Outcome::stuck`** is set when nothing but joins waits. It has each join once, with the flows that its first round needs. It is a result and not an error, so the command counts and its state is stored. Only `Cancel` can follow.
- `Cause::DamagedJoin`: the arrivals in the state do not fit the process or each other. `ContinueAsync` checks the flow of an `asyncBefore` boundary, too. An instance with such a state can still be canceled.
- **Terminate and `Cancel`** remove everything that waits, with its variables. `HistoryEvent::ElementCanceled` names tasks and joins, `BoundaryCanceled` async boundaries, whose ID no other step has. The outputs of canceled tasks do not run (ADR-0058); Camunda 7 runs them unless `skipOutputMappingOnCanceledActivities` is set (`PvmAtomicOperationDeleteCascadeFireActivityEnd`).
- A terminate end event cancels everything else before it starts, and before its `asyncBefore` boundary, as in Camunda 7 (`BpmnParse`, `PvmAtomicOperationsTransitionInterruptFlowScope`). Until M5 brings subprocesses, that is the whole instance.
- The steps of a cancellation, and `InstanceEnded` in the same command, do not count towards the bytes written, so that every instance can be canceled, also above a lowered limit (note in ADR-0059).
- For M4: `element_instance.join_arrivals` has a place for the flows. It stores the BPMN IDs as text, while the core counts an index of 4 bytes for each: M4 has to decide whether to count the length of the IDs or to store something smaller. `ElementCanceled` ends the history row of the element, `BoundaryCanceled` has none; both delete the row in `Changes::elements`, and with a boundary its job. For M6: `Outcome::stuck` becomes the incident.

### Feature 8: scenarios and random processes (NFR-10)

The fixture `order-m1a.bpmn` from start to end; random processes with random orders of commands.

Tests:
- applying the changes gives the new state; a finished instance has no elements or variables left; no panic
- the time for a three-step process is measured and written down (NFR-1)

Built in #88:
- **Scenario** (`tests/core_scenarios.rs`): the fixture with one difference. `Activity_Shipping` is an external task, because its DMN decision cannot be executed yet. Every way through the process is tested, the parallel tasks in both orders.
- **Random processes** (`tests/core_random.rs`): any graph of the elements that the core executes, and structured processes with some flows and terminate end events more. They have loops, joins at any place, boundaries (also at the start event), conditions and mappings. Every command is tried, also with unknown and used IDs, under small random limits.
- **Replay:** the default run has 1,000 cases for each test and always the same ones. `PROPTEST_CASES` and `PROPTEST_RNG_SEED` set others. A failure prints both and the smallest case that fails, which can become a normal test. Another test counts what the cases reach, such as loops, completed joins and terminate with open tasks, and fails if that is too little; if a check fails there, it prints the case as it is.
- **Checked after every command:**
  - the changes fit a model of the tables and lead to the new state; the same input gives the same result; a limit that is not exceeded changes nothing
  - every element that starts ends once or is canceled once; no ID is used twice; the history alone gives the same open elements and variables as the state
  - only `Cancel` and a terminate end event cancel, and then every task, waiting join and boundary once
  - no path is lost or made up, until a terminate end event drops some: the number of paths on a flow is exact if its source always takes it, or if its target shows it (a join, or a single incoming flow). Where a choice leads to an element with several incoming flows, only sums are known: they are exact if only exclusive gateways choose there, and otherwise have a lower and an upper bound
  - the rounds of a join follow ADR-0057; `stuck` is set exactly when only joins wait, and names the missing flows
  - a limit is reported only if the same command with more room needs more than the limit, by an upper estimate of its need; without that comparison (another error follows, or a loop) the error is accepted, but never in a process without loops under the normal limits of the test
  - `Cancel` always works on a running instance, also with all limits at 0; an ended instance has no rows
- A structured process, whose splits and joins fit and which has no loops, always ends when its work is done.
- **Not checked at random:** which condition holds, and the order of parallel paths. The tests of features 2 and 3 do that.

Measured (2026-12-23, release build, one core of an AMD EPYC 7502): a process with three external tasks takes 16 to 18 µs for its four commands, so about 56,000 to 63,000 instances per second. This is only the part of NFR-1 that is in the core. Nothing is stored or sent, so the target of 1,000 instances per second can be checked only with the store (M4).

## 5. Risks

1. **Subprocesses and multi-instance (M5) need nested scopes.** `ElementInstance` has a `parent` from the start, variables belong to a scope ID, and `Kind` gets an entry for open scopes, so M5 adds levels instead of changing the shape.
2. **Changes and history are designed before the store exists.** M4 may need more fields. Nothing is persisted or public before that, so changes are cheap. Known already: `element_instance` has no column for the flow of an async boundary.
3. **Compatibility is checked against the source of Camunda 7.24.0**, not against a running engine. Running the same scenarios in both is worth an issue of its own after M4.
