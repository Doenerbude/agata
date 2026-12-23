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
| NFR-15 | limits per command | size limits for variables: M4 |

**Out of scope:** retries, failures and locks of external tasks (M4), BPMN errors (M5), incidents and history tables (M6).

## 2. Design

Code: the module `agata_engine::core`, without `sqlx`, `tokio` or a clock of its own.

```rust
pub struct Definition { /* CompiledProcess + CompiledExpressions, checked once */ }

pub struct InstanceState {
    pub id: Uuid,
    pub business_key: Option<String>,
    pub elements: BTreeMap<Uuid, ElementInstance>,   // waiting elements only
    pub variables: BTreeMap<(Uuid, String), VariableValue>, // (scope, name)
}

pub enum Command {
    Start { business_key, variables, start_user },
    CompleteExternalTask { element_instance, variables, local_variables },
    CompleteUserTask { element_instance, variables },
    ContinueAsync { element_instance },
    Cancel,
}

pub fn execute(definition: &Definition, state: InstanceState, command: Command, ctx: &Ctx)
    -> Result<Outcome, ExecutionError>;   // Outcome { state, effects }
```

- `Ctx` supplies the time, the IDs and the limits. Tests use a counter for the IDs.
- Paths to follow are kept in a list, not on the call stack, so a long process cannot overflow it.
- `ExecutionError` names the element and the cause (condition, mapping, no matching flow, limit, unknown element instance). It contains no values of variables.
- Conditions on the flows of an activity: every flow without a condition or with a true one is taken, otherwise the default flow; none at all is an error. A parallel gateway ignores conditions. Both as in Camunda 7 (`BpmnActivityBehavior`).
- An exclusive gateway takes the first matching flow in document order, then the default flow; none at all is an error (`ExclusiveGatewayActivityBehavior`).
- A path without an outgoing flow ends. The instance ends with its last path.
- Terminate end event and `Cancel` remove all waiting elements, and there is an effect for each.
- A business rule task with a DMN decision cannot be executed yet: creating the `Definition` fails and names the element.

## 3. Decisions

| ADR | Question | Proposal |
|---|---|---|
| [0056](../adr/0056-engine-core-execution.md) | What does a command store, and what happens after an error? | only waiting elements; all or nothing |
| [0057](../adr/0057-parallel-join-per-path.md) | When does a parallel join continue? | one token per incoming flow (BPMN), and a stuck instance is reported |
| [0058](../adr/0058-variable-scopes-and-mappings.md) | Where do the results of a task go? | as in Camunda 7 |
| [0059](../adr/0059-limits-per-command.md) | What stops an endless loop? | 10,000 elements and 5,000,000 FEEL steps per command |
| [0060](../adr/0060-unknown-variable-in-conditions.md) | What does a typo in a condition do? | an error, never a path |

## 4. Features

Each feature is one issue and one pull request. Order: 1 → 2 → 3 → 4 → 5 → 6. Only 5 and 6 can swap places.

### Feature 1: start, follow, end (ENG-1, ENG-2, ENG-3, NFR-15)

`Definition`, `InstanceState`, `Command::Start`, `Ctx`, effects; none start and end events, none and manual tasks, throw event, flows without conditions including several from one element; the limits for elements.

Tests:
- start → task → end gives the expected effects in order
- several flows leave one element: each path ends, then the instance
- a loop without a wait state ends at the limit and names the element
- 10,000 elements in a row do not overflow a 2 MiB stack
- the same input gives the same result twice
- a DMN decision is refused with its element

### Feature 2: conditions (ENG-4, ENG-12)

Exclusive gateway, conditional flows, default flows; ADR-0060; the shared FEEL steps of a command.

Tests:
- first match in document order, default flow, no match
- conditions that give `null`, text or an error; the default flow is not taken
- an unknown variable in `not(…)`, `!=` and `if`, for FEEL and JUEL; the same variable with the value `null`; the unknown variable after many other warnings
- many conditions share one limit

### Feature 3: variables and mappings (ENG-13, VAR-2)

Scopes, lookup, setting, inputs, outputs, lists and maps, the initiator.

Tests: one for each of the six rules of ADR-0058; an input that names an earlier input; an output that hides a process variable; a mapping that fails leaves the state unchanged.

### Feature 4: external and user tasks (ENG-5)

Wait states, `CompleteExternalTask`, `CompleteUserTask`; topic, priority, assignee, candidates, dates and form through the typed functions of `agata_engine::expr` (ADR-0047).

Tests:
- create, wait, complete, continue; the result of a worker with and without an input of the same name
- completing an unknown, finished or wrong kind of element instance
- a condition after the task fails: the task is still there
- an invalid topic, assignee or date

### Feature 5: parallel gateways, terminate, cancel (ENG-3, ENG-4)

Tests:
- split and join in every order of arrival; a gateway that joins and splits
- one flow delivers twice; the second round of a loop
- an exclusive split before a parallel join reports `Stuck`
- terminate and cancel with open tasks and waiting joins

### Feature 6: async boundaries and scenarios (ENG-10, NFR-10)

`asyncBefore`, `asyncAfter`, `ContinueAsync`; the fixture `order-m1a.bpmn` from start to end; random processes.

Tests:
- where inputs and outputs run compared with the boundary (check the source of Camunda 7 first)
- for random processes and command orders: applying the effects gives the new state, a finished instance has no elements or variables left, no panic

## 5. Risks

1. **Subprocesses and multi-instance (M5) need nested scopes.** `ElementInstance` has a `parent` from the start, and variables belong to a scope ID, so M5 adds levels instead of changing the shape.
2. **The effects are written before the store exists.** M4 may need more fields. Nothing is persisted or public before that, so changes are cheap.
3. **Compatibility is checked against the source of Camunda 7.24.0**, not against a running engine. Running the same scenarios in both is worth an issue of its own after M4.
