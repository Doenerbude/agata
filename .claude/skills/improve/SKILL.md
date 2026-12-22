---
name: improve
description: Find out what is worth improving in Agata, either one idea from the user or a survey of one area, and turn the good candidates into tickets. Use when the user types /improve or asks what could be better.
argument-hint: "[idea or area, e.g. a crate name]"
disable-model-invocation: true
---

# /improve

**Idea or area:** $ARGUMENTS

For things that work but could work better. Wrong behavior gets an issue with the label `bug` and goes to `/pipeline <issue>`. This skill proposes; it changes no files.

**If the user names an idea:** check whether the problem is real and the proposed change is the right one. Then go on with the steps of `.claude/skills/create-ticket/SKILL.md`.

**If the user names an area, or nothing:** survey one area, not the whole repository. If none is given, ask which one. Look at concrete evidence, within the reading limits of `CLAUDE.md`:
- open minor items in `docs/plans/*.report.md` and `*.pipeline.md`
- workarounds in `docs/learnings.md`
- requirements in `docs/02-requirements.md` that are only partly covered
- `grep -rn "TODO\|FIXME\|#\[ignore" crates web/src | head -50`

Answer with at most 5 candidates, ranked. One line each: the problem, why it matters, the rough size. Do not pad the list.

For each candidate the user picks, go through the steps of `create-ticket`.
