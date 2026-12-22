---
name: create-ticket
description: Turn an idea into a GitHub issue, after checking that it fits Agata's scope, asking what is unclear and arguing against it. Use when the user types /create-ticket or asks to file an issue for something new.
argument-hint: "<idea>"
disable-model-invocation: true
---

# /create-ticket

**Idea:** $ARGUMENTS

A ticket is cheap; building the wrong thing is not. Work through the steps in order and show the user the result of each in a few lines. This skill writes no code. A bug that is already understood needs only a short issue with the label `bug`: steps, expected, actual.

1. **Scope.** Search for duplicates: `gh issue list --state all --search "<keywords>" --limit 10`. Grep `docs/02-requirements.md` for a matching requirement ID and `docs/adr/README.md` for a decision that covers or excludes the idea (for example PostgreSQL only, ADR-0003, or the Camunda scope, ADR-0004). Say plainly whether the idea fits, extends the scope or contradicts an ADR.
2. **Questions.** Ask only what the code and docs cannot answer: who needs it, what "done" means, which constraints apply. Use AskUserQuestion for real either/or decisions.
3. **Devil's advocate.** Try to kill the idea in 3–5 lines. Is there a simpler way? What does it cost if we do not build it? Does it belong in the current milestone? If it does not survive, say so, suggest the alternative and stop.
4. **Create the issue** with `gh issue create`, using a label from `gh label list`:

```markdown
## Problem
<who has it, and why it matters>

## Scope
In: …
Out: …

## Requirements and ADRs
<IDs, or "none yet">

## Why it is worth it
<what survived step 3>

## Acceptance criteria
- [ ] …
```

One problem per issue (ADR-0041). The repository is public: no vulnerability details, secrets or personal data. Give the user the issue number and the next command: `/pipeline <issue>`.
