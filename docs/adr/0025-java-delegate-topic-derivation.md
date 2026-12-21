# ADR-0025: Deriving the external-task topic for migrated Java delegates

- **Status:** Proposed
- **Date:** 2026-12-21
- **Source:** Plan `docs/plans/m1-bpmn-parser.md`; ADR-0010 (refines it, does not supersede it); architecture §3.6; NFR-14

## Context

ADR-0010 says that `camunda:class`, `camunda:delegateExpression` and `camunda:expression` on service tasks (and business rule tasks) become external tasks under policy `as-external-task`, "with the class name as the topic". It does not say what the topic is for `delegateExpression` and `expression`, which have no class name.

## Decision

`agata-model` takes a `JavaDelegatePolicy` (`AsExternalTask` by default, or `Reject`) in `ParseOptions`. Under `AsExternalTask`, the topic is a **literal** (it is never evaluated):

| Source | Example | Topic |
|---|---|---|
| `camunda:class` | `com.acme.ChargeCard` | `com.acme.ChargeCard` (trimmed) |
| `camunda:delegateExpression`, simple bean form `${name}` or `#{name}` | `${chargeCardDelegate}` | `chargeCardDelegate` |
| `camunda:delegateExpression`, any other form | `${beans.get('x')}` | the raw attribute text, trimmed |
| `camunda:expression` | `${svc.charge(order)}` | the raw attribute text, trimmed |

Each converted task gets a **warning** `java-delegate-as-external-task` with the derived topic. The task records where the topic came from (`TopicOrigin::{External, JavaClass, DelegateExpression, Expression}`), so `migrate check` and the UI can show it. Under `Reject`, each one is an **error** `java-delegate-rejected`. `camunda:field` children produce the warning `ignored-extension`.

## Consequences

- An existing Java delegate can be wrapped by a generic worker that subscribes to its class name or bean name.
- Raw-expression topics are unusual strings (with `${`, dots and parentheses), but they are deterministic and unique enough to subscribe to.
- A changed rule would change topics of deployed models. Because definitions are immutable, this would only affect new deployments.

## Alternatives considered

- **Reject `delegateExpression`/`expression` and convert only `class`**: stricter, but blocks many Spring-based Camunda models.
- **Evaluate the delegate expression at runtime to pick a topic**: this needs JUEL method semantics (ADR-0011) and makes topics unpredictable for workers.
- **Use one fixed topic (such as `java-delegate`) with the class as a variable**: this hides the routing from the fetch-and-lock filter, so every worker would receive every task.
