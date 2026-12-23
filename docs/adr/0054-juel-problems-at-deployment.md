# ADR-0054: Which JUEL problems stop a deployment

- **Status:** Accepted
- **Date:** 2026-12-23
- **Source:** Issue #73; requirements ENG-21, DEP-5, NFR-15. Refines the paragraph "Diagnostics" of ADR-0039 and the limits of ADR-0046

## Context

ADR-0039 makes `juel-untranslatable` a warning, or an error with `strict_expressions`. It does not say what happens to expressions that are not JUEL at all, or that exceed a limit. ADR-0046 limits only FEEL sources and only errors, but translating JUEL also costs time and gives warnings.

## Decision

1. **No safe translation**, such as a method call: `juel-untranslatable`, a warning by default and an error with `ExprOptions::strict_expressions` (`agata check --strict-expressions`).
2. **A syntax error**, such as `${a +}`: a code of its own, `juel-syntax`, **always an error**. Camunda 7 parses expressions when it deploys a model and rejects the model too (`JuelExpressionManager.createExpression`, 7.24.0). The exception is a condition with `language="juel"`: Camunda 7 treats it as a script and finds the mistake only when the condition is first evaluated (`ScriptUtil.getScriptFormSource`, `SourceExecutableScript.evaluate`). There, Agata also rejects a model that runs in Camunda 7 as long as nothing reaches the broken condition.
3. **A limit** is exceeded: `feel-limit`, always an error, as for FEEL.
4. **Values in text**, such as `order-${id}`: `juel-text-format`, always a warning. A single `${price}` gives none: Agata never turns a number into an identifier (ADR-0047), so the difference between `5` and `5.0` ends in an error.
5. `max_total_source` counts JUEL sources and the FEEL texts made from them, together with FEEL. A FEEL text that is rejected, for example because it is too long, counts too. Expressions behind the limit are not checked, and evaluating them is an error of its own (`ExprError::Skipped`).
6. `max_diagnostics` counts warnings too. If there are more, errors are kept before warnings.
7. **White space around an expression** in the text of an element is removed, as Camunda 7 does for parameters and conditions. Agata also does this for `humanPerformer` and the retry cycle, where Camunda 7 keeps it: an expression on a line of its own gives the value itself, not a text with line breaks.

## Consequences

- A typo in a new model is found at deployment, also without strict mode.
- If the parser of Agata wrongly rejects JUEL that Camunda 7 accepts, the model cannot be deployed until the expression is changed.
- `juel-untranslatable` only means "valid JUEL, but no safe translation", so programs can tell a typo from work that a migration needs.

## Alternatives considered

- **A syntax error as a warning by default:** follows the letter of ADR-0039, but accepts a model that Camunda 7 rejects and fails only when a process gets there.
- **`juel-untranslatable` for syntax errors too:** one code less, but it would mean two things, and codes are never renamed (ADR-0050).
