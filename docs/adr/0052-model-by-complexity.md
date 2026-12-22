# ADR-0052: Unattended runs choose the model by complexity

- **Status:** Proposed
- **Date:** 2026-12-22
- **Source:** Project owner, 2026-12-22, issue #62; amends ADR-0027 and ADR-0044 for `/autorun`

## Context

`/autorun` started every developer agent on Sonnet. In the run of 2026-12-22, routine issues went well, but the FEEL number functions, patterns and loops (#36 to #38) each needed must-fix rounds after the review. Each round costs reviews and time. The usage limit rules out Opus for everything.

## Decision

The orchestrator chooses the model per issue, by its hardest part, before it starts the agent:

- **Opus 5.6** for untrusted input and limits, concurrency, SQL, locking and migrations, numeric algorithms, engine semantics, auth, and work without a pattern in the code to follow.
- **Sonnet 5.6** for everything else.
- If an issue on Sonnet still has a must-fix finding after the first review, a fresh Opus agent makes the fixes.

The brief and the report name the model. The agents in `.claude/agents/` keep the models of ADR-0027.

## Consequences

- Hard issues cost more per agent and should need fewer rounds. Whether that pays off has to be seen in the next runs.
- The choice is a judgment made from the issue text and can be wrong.

## Alternatives considered

- **Sonnet for everything:** cheaper per agent, but with the extra rounds seen above.
- **Opus for everything:** reaches the usage limit sooner, without a benefit for routine work.
