# ADR-0011: FEEL as the single expression language

- **Status:** Accepted (confirmed by project owner 2026-12-21)
- **Date:** 2026-12-21
- **Source:** Architecture §3.5, requirements ENG-12, ENG-21

## Context

Camunda uses JUEL for BPMN expressions and FEEL for DMN. Two expression languages double the implementation effort. JUEL depends on Java method calls.

## Decision

FEEL (DMN 1.3 level) is the only expression language, used for conditions, I/O mappings, timers and decisions. It lives in its own crate (`agata-feel`), or the existing DSNTK implementation is used after an evaluation. JUEL in migrated models is translated to FEEL at deployment for common patterns; everything else causes a warning, or an error in strict mode (ENG-21).

## Consequences

- One language for users and one implementation.
- JUEL expressions that call Java methods cannot be translated.

## Alternatives considered

Supporting JUEL natively (a Java-centric language). JavaScript as the expression language (no standard; slower).
