# ADR-0057: A parallel join waits for one token on each incoming flow

- **Status:** Proposed
- **Date:** 2026-12-23
- **Source:** Plan `docs/plans/m3-engine-core.md` (issue #19); ENG-4; ADR-0004

## Context

BPMN lets a parallel gateway continue once **each** incoming flow has delivered a token. Camunda 7 only counts: it continues once as many tokens have arrived as there are incoming flows, whichever way they came (`ParallelGatewayActivityBehavior.execute`, 7.24.0). The two differ when one flow delivers twice, for example after a loop. Camunda 7 then continues although another path is not finished.

A second problem is common: an exclusive gateway splits and a parallel gateway joins. The join then waits forever, and Camunda 7 says nothing.

## Decision

1. A parallel join needs one token on each incoming flow, as BPMN defines it. Further tokens on the same flow wait for the next round.
2. If nothing but waiting joins is left in an instance, nothing can ever move it. The core reports this as `Stuck`, naming the joins and the missing flows. It becomes an incident in M6. With subprocesses (M5), the same rule applies to each scope.

## Consequences

- A model that relies on counting behaves differently from Camunda 7. It waits instead of going on too early. Once nothing else is active, `Stuck` makes that visible; until then it is not reported.
- `migrate check` can later warn about joins that are reachable from a loop.
- The table `element_instance` already stores the arrived flows; no migration is needed.

## Alternatives considered

- **Count as Camunda 7 does:** no difference for migrated models, but approvals that run in parallel could be skipped without a sign.
- **An option per process:** two behaviors to test and explain, for a rare case.
