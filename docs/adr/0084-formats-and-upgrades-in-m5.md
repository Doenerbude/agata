# ADR-0084: New elements raise the stored format step by step, and external tasks carry it

- **Status:** Accepted (confirmed by the project owner 2026-12-30)
- **Date:** 2026-12-30
- **Source:** Plan `docs/plans/m5-events-and-scopes.md` (issue #194); NFR-5, DEP-6; applies ADR-0063, refines ADR-0064

## Context

During a rolling upgrade, nodes of two versions work on one database. ADR-0063 protects definitions and jobs by their format. External tasks have none: a node fetches them without loading the definition. From M5 on, a task can see variables of scopes that an older node does not know.

## Decision

1. **One format for each feature** that stores something new in a definition, from 5 on. A definition without new elements keeps its format, so older nodes go on with it.
2. **An instance can need a higher format than its definition.** A called process often has an old definition without anything new, but its end has to be reported to its caller. So `process_instance` gets `required_format`, from the first feature of M5 on. `NULL` means that of the definition. A called instance gets the highest of three: the format of its own definition, that of its caller's definition, and the `required_format` of its caller. **The format of an instance** is the higher one of its `required_format` and the `compiled_format` of its definition.
3. **Every node checks it when it locks an instance.** The statement that locks returns `greatest(required_format, process_definition.compiled_format)`. If the node does not know this format, it loads nothing, and answers `503` or puts the job back. This also holds for `Cancel`: it ends an instance without its definition (ADR-0064) only if the node knows the format and the definition cannot be loaded for another reason. Otherwise an older node would end a caller without `call_cancel` jobs and leave its called processes behind.
4. **Jobs and external tasks carry the format of the instance that writes them.** `external_task` gets `compiled_format` for this. A node takes only jobs and tasks whose format and kind it knows. `NULL` at a task means one of the formats before M5.
5. **Models with new elements are deployed when all nodes have the new version.** Nodes from before M5 do not check points 3 and 4, do not know the timers of an earlier version when they deploy, and do not cancel called processes. The release notes and the migration guide say so.
6. **Schema:** new columns can be `NULL` or have a default, so the statements of older nodes keep working. `event_subscription` can change freely, because no version has written it.
7. **Running instances never change their definition,** and a definition never changes its behavior with a later feature. What a feature cannot do yet is refused at the deployment, and accepted later only in a new deployment (ADR-0063).

**Decided during the implementation, reported to the owner on 2026-12-30** (#196):

- **The answer is `503 node-cannot-run`** for every command on an instance with a higher format. A job goes back without losing an attempt.
- **Setting retries, more time, giving back and reporting a failure** get the same answer if the format of the task or job, or the kind of the job, is not known. They change nothing.
- **Timers have the format 5.** `required_format` stays `NULL` until a process can call another one.
- **No index has the format of external tasks.** Fetching reads the tasks by their topic and leaves out those with a higher format one by one. Only during an upgrade can there be any, so an index needs a measurement first.

**Decided during the implementation, reported to the owner on 2026-12-30** (#219):

- **A node of the version before can also start during an upgrade,** not only go on, and so an upgrade can be rolled back without changing the database (ADR-0017). What needs a later format then waits for a node that knows it.

**Decided during the implementation, reported to the owner on 2026-12-30** (#197):

- **Timer start events have the format 6.** A node that knows only format 5 takes no job of the kind `timer_start`, and shows such a definition as not startable. During an upgrade, its list of failed instances can have failed starts, as instances that cannot be read; the instances do not exist, and the list of a node with the new version does not have them.

**Decided during the implementation, reported to the owner on 2026-12-31** (#200):

- **Send tasks, and message throw and end events with an implementation, have the format 8.** Older nodes cannot read them. A throw or end event without an implementation is stored as a none event and keeps its format. No migration is needed.

**Decided during the implementation, reported to the owner on 2026-12-31** (#201):

- **Elements that receive a message have the format 9.** A node that knows only format 8 leaves their instances alone, and a search on it cannot be asked for: it does not have the request. Three migrations: an index on the empty table `event_subscription`, an index on `variable`, and the removal of an index that nothing used.

**Decided during the implementation, reported to the owner on 2026-12-31** (#199):

- **Boundary events with a timer have the format 7.** A node that knows only format 6 leaves their instances, jobs and tasks alone. No migration is needed: the columns came with the formats 5 and 6 and with ADR-0081.

## Consequences

- From the first release of M5 on, later upgrades protect instances, jobs and external tasks without a rule for people.
- During an upgrade, an instance with a newer format can only be canceled through a node that knows it.
- Every format stays readable, and each gets a committed sample.
- Point 5 is a rule that nothing enforces for the first upgrade.

## Alternatives considered

- **Rows of instances without a format,** because new elements only exist in new definitions: true for everything except called processes.
- **One format for all of M5:** nodes would claim to read elements that they cannot run yet.
- **Let nodes report their versions and refuse deployments meanwhile:** nodes from before M5 do not report anything. It can be added for later upgrades.
