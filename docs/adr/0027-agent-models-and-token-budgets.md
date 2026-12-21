# ADR-0027: Model, effort and token budgets per agent

- **Status:** Accepted. The resume and `/clear` rules in point 4 are superseded by ADR-0029 (Proposed)
- **Date:** 2026-12-21
- **Source:** Project owner, 2026-12-21 (token saving)

## Context

The first `/feature` run (M1) showed where the tokens go. Each agent run for planning or challenge cost about 100–170k tokens. The main drivers were: every agent read long documents in full, every role used the most expensive model, and the main session kept growing across the whole run.

## Decision

1. **Model and effort per agent** (in each agent's frontmatter):

   | Model / effort | Agents | Why |
   |---|---|---|
   | Opus, high | planner, devils-advocate, bpmn-expert, security-scanner | judgment-heavy roles |
   | Opus, medium | postgres-expert | |
   | Sonnet, high | code-reviewer | |
   | Sonnet, medium | tdd-developer, qa-engineer | they work from an explicit plan and test list |
   | Sonnet, low | docs-writer | |

2. **Input budget** for every agent: read only the sections, steps and IDs named in the brief (Grep plus offset/limit). Do not re-read whole documents or files the agent just wrote.
3. **Plan budget:**
   - a plan has at most about 250 lines, and each test is one line;
   - challenge resolutions go into `docs/plans/<slug>.challenge.md`;
   - each step names the sections and tests it needs, so the tdd-developer reads only its own step.
4. **Orchestration** (`.claude/pipeline/stages.md`):
   - briefs give exact references;
   - follow-up rounds resume the same agent, or start a fresh one above about 150k tokens of context;
   - experts get concrete questions only;
   - command output is filtered;
   - after FINAL, the user is advised to `/clear` and resume from the state file.

The output budget ("as much as needed, as little as possible") stays as it is.

## Consequences

- Lower cost per run. Implementation, QA and docs are the largest share by volume, and they move to cheaper models.
- Risk: Sonnet may miss subtle issues in review and QA. Mitigation: the devils-advocate and the security-scanner stay on Opus. If reviews miss real bugs, raise code-reviewer to Opus (a new ADR).
- Agents depend more on good briefs. A poor brief now costs quality instead of tokens.

## Alternatives considered

- **Opus everywhere**: best quality, highest cost.
- **Haiku for docs**: cheaper, but too much risk of doc/code mismatches.
- **Fewer agents**: this would lose the separate contexts that make review and challenge independent.
