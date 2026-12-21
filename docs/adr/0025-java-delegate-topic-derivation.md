# ADR-0025: Deriving the external-task topic for migrated Java delegates

- **Status:** Accepted (confirmed by project owner 2026-12-21)
- **Date:** 2026-12-21 (revised after challenge round 1)
- **Source:** Plan `docs/plans/m1-bpmn-parser.md` (M1a); ADR-0010 (refines it, does not supersede it); architecture §3.6; NFR-14

## Context

ADR-0010 turns `camunda:class`, `camunda:delegateExpression` and `camunda:expression` on service and business rule tasks into external tasks under the policy `as-external-task`, "with the class name as the topic". It does not say what the topic is when there is no class name.

## Decision

`ParseOptions::java_delegates` is `AsExternalTask` (the default) or `Reject`. Under `AsExternalTask`, the topic is stored as an expression with dialect **`Literal`**, so it is never evaluated, even if it contains `${`. (A normal `camunda:topic` is a value field, and Camunda 7 evaluates it as an expression; ADR-0023.)

| Source | Example | Topic (literal) |
|---|---|---|
| `camunda:class` | `com.acme.ChargeCard` | `com.acme.ChargeCard` (trimmed) |
| `delegateExpression`, simple bean form `${name}` or `#{name}` | `${chargeCardDelegate}` | `chargeCardDelegate` |
| `delegateExpression`, any other form | `${beans.get('x')}` | the raw attribute text, trimmed |
| `camunda:expression` | `${svc.charge(order)}` | the raw attribute text, trimmed |

Each converted task gets the warning `java-delegate-as-external-task`, which names the topic. `TopicOrigin::{External, JavaClass, DelegateExpression, Expression}` records where the topic came from. Under `Reject`, each one is an error `java-delegate-rejected`. `camunda:field` → `ignored-extension`. A derived topic longer than `max_name_len` → `value-too-long`.

## Consequences

- An existing Java delegate can be wrapped by a generic worker that subscribes to its class name or bean name.
- Raw-expression topics are unusual strings, but they are deterministic.
- **Stability:** workers subscribe to these topics, so changing this rule is a breaking change for deployed definitions *if* M4 decides that the stored XML, recompiled by the current parser, is authoritative (ADR-0022 point 5a). The M4 ADR has to keep deployed topics stable, either by treating the compiled bytes as authoritative or by versioning this rule.

## Alternatives considered

- **Reject `delegateExpression` and `expression`; convert only `class`**: this blocks many Spring-based C7 models.
- **Evaluate the delegate expression at runtime**: this needs JUEL method semantics (ADR-0011) and makes topics unpredictable.
- **One fixed topic, with the class name passed as a variable**: this hides routing from fetch-and-lock, so every worker receives every task.
