# ADR-0038: FEEL scope of M2, name resolution, and conformance through the DMN TCK

- **Status:** Accepted (confirmed by project owner 2026-12-22). Note: since M2 feature 2, a function name with spaces, such as `date and time`, is only recognized before `(` (point 1), so that `date and time` stays a conjunction of two variables
- **Date:** 2026-12-21
- **Source:** Plan `docs/plans/m2-feel.md`; requirements ENG-12, DMN-2

## Context

FEEL names may contain spaces and operator characters (`first name`, `a-b`). A parser can only read them correctly if it knows which names exist. BPMN expressions are compiled at deployment, when the variables are unknown. DMN models declare their names.

The DMN TCK (checked 2026-12-21) contains 3,523 test cases in 150 models. By our runner's count, 3,011 cases use only literal expressions and need no DMN engine.

## Decision

1. **Names.** `compile` takes a set of known names.
   - Known names are matched longest first; the DMN milestone fills the set.
   - For BPMN it is empty: a name is one identifier, and `a-b` is a subtraction.
   - Other variable names are written in backquotes: `` `first name` ``. This is an extension to the standard, known from Camunda 8.
   - Built-in names with spaces (`string length`, `date and time`) are always known.
2. **In M2:** all literals including `@"…"`, arithmetic, comparison, three-valued logic, `if`, `for`, `some`, `every`, `between`, `in`, ranges, filters, paths, lists, contexts, `instance of` for built-in types, named arguments, and the built-in functions for conversion, strings, numbers, lists, contexts, dates and ranges. This includes newer functions that BPMN users expect: `now`, `today`, `string join`, `context put`, `is`.
3. **With the DMN milestone:** unary tests, `function(…)` definitions, `sort` with a function argument, item definitions, boxed expressions. External Java and PMML functions are never supported.
4. **Conformance.** The TCK is **not copied** into this repository: its README names a Creative Commons share-alike license, while its license file is Apache 2.0. A script downloads one pinned commit, checks its hash and extracts the literal-expression cases. CI always runs them; locally the test is `#[ignore]`d until the script has run. Our repository holds only the list of expected failures (case IDs and our reasons). Each feature may only shrink the list of expected failures: a test that passes unexpectedly fails the build until the list is updated. At the end of M2 every remaining entry has a reason.

## Consequences

- Conformance is a number that CI checks. CI needs access to GitHub for the download, so it caches the pinned commit.
- Process variables with a hyphen need backquotes. The deployment cannot detect a forgotten one, but `a-b` then gives `null` with a warning.

## Alternatives considered

- **Copy the cases into the repository**: simpler and works offline, but the license is unclear for an Apache 2.0 project (ADR-0009).
- **Resolve names at run time**: the same expression could then parse differently per instance, and there would be no syntax errors at deployment.
- **Only a small subset (comparisons and logic)**: DMN needs the rest anyway, and users expect standard FEEL.
