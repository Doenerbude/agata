---
name: decide
description: Record one technical decision as an ADR, either already made or worked out in a short interview. Use when the user types /decide. For decisions that need research or experts, use /design.
argument-hint: "<decision, question or issue number>"
disable-model-invocation: true
---

# /decide

**Decision:** $ARGUMENTS

1. **Check for overlap.** Grep the titles in `docs/adr/README.md` and read only the ADRs that match. If one covers the topic, say so and ask whether the new decision supersedes it. Never work around an accepted ADR.
2. **Already decided?** Go to step 4. **Still open?** Ask one question at a time: what has to be decided, why now, which options, which constraints. If the user has no options, propose 2–3 with one advantage and one drawback each, and recommend one.
3. **Challenge** the choice with one or two "have you considered …" questions, then accept the user's call.
4. **Write the ADR** from `docs/adr/template.md` with the next free number (check the index and the open pull requests), and add it to the index. The status is `Accepted` only if the user made or confirmed this decision, otherwise `Proposed`. Name a real drawback under Consequences. Update the status line of an ADR it supersedes.
5. **Show the file** and commit it: on the current work branch if the decision belongs to that work, otherwise on `design/<slug>` from `origin/dev` with its own issue (ADR-0041). Ask before pushing.
