# ADR-0037: Resource limits for FEEL expressions

- **Status:** Accepted (confirmed by project owner 2026-12-22)
- **Date:** 2026-12-21
- **Source:** Plan `docs/plans/m2-feel.md`; requirement NFR-15; ADR-0021; `docs/plans/m1-deferred.md` §9a
- **Extended by:** [ADR-0046](0046-feel-compile-limits.md) (limits for compiling), [ADR-0048](0048-date-and-time-values-in-variables.md) (size of stored values)

## Context

Deployed expressions are untrusted. The input length limit bounds neither recursion nor work. Four attacks shape this decision:

- `((((…` exhausts the stack of a recursive parser.
- `1+1+1+…` builds a left-deep tree that exhausts the stack during evaluation, although nothing is nested.
- `for i in 1..1000000, j in 1..1000000 return 1` runs almost forever.
- `for i in 1..60 return if i = 1 then [1] else [partial[-1], partial[-1]]` doubles the result each round. Shared memory hides the size until the value is serialized or dropped.

## Decision

Limits are configurable. Exceeding one is an error, never `null`.

| Limit | Default | Applies to |
|---|---|---|
| `max_source_len` | 64 KiB | source text, checked first (the same as the model parser) |
| `max_nesting` | 64 | syntax tree height, checked in the parser |
| `max_steps` | 1,000,000 | evaluation steps; built-in functions pay for each element or character they touch |
| `max_value_depth` | 128 | nesting of any list or context, including input variables (the same as `serde_json`'s recursion limit) |
| `max_value_weight` | 4 MiB | logical size of a list, context or string **built by the expression**, counting shared parts every time. A large input variable alone does not count, so `order.id` works on a 10 MiB `order` |
| `max_regex_size` | 10 MiB (first 1 MiB, see the note of #37) | compiled regular expression |

- Operator and path chains are stored as flat nodes, so `1+1+1+…` does not add height.
- Lists and contexts are shared (`Arc`) and store their depth and weight when they are built.
- Ranges in `for` are iterated lazily.
- `matches`, `replace` and `split` use the `regex` crate, whose search time is linear in the input. They pay steps for pattern length × input length. Patterns with back-references are not supported and give `null` with a warning.

## Consequences

- Evaluation is deterministic: the same input hits the same limit on every machine.
- The defaults are estimates. Feature 3 measures the worst case and adjusts them. Target: at most 1 s in a release build when `max_steps` is reached.

## Alternatives considered

- **Wall-clock timeout**: not deterministic, needs a clock in the core, and cannot stop a running thread.
- **An iterative parser and evaluator without a depth limit**: more complex, and dropping deep values still recurses.
- **`regex-lite`**: smaller, but without the Unicode classes that FEEL patterns use.

## Note (2026-12-22, #37)

How the pattern functions apply the decision above:

- A pattern is charged by its real cost: its length with repetitions written out times the input length, and also for compiling it (more for Unicode classes and for case-insensitive large sets), for each captured group and for searching again after each match. The numbers are in `docs/plans/m2-feel.md`, "Feature 3".
- `max_regex_size` limits the compiled pattern and also its source. Groups and subtracted classes nest at most 32 deep, and one class has at most 10,000 items. Exceeding any of these is an error.
- The project owner raised the default of `max_regex_size` from 1 MiB to 10 MiB on 2026-12-22. With 1 MiB, common patterns such as `^[\w.-]{1,20}$` or a pattern for email addresses are rejected. Measured with 10 MiB in a release build: at most about 1 s within the step limit, and at most 43 MiB of memory while a pattern is evaluated (samples, not a proof). Installations with little memory can lower the limit.

## Note (2026-12-23, #42)

The defaults are measured, and none changed. On a virtual server with 2 cores, none of almost 600 measured cases took more than about 0.75 s at `max_steps` in a release build. These are samples, not a proof. To get there, the prices of the number operators follow their measured cost: `+`, `-` and `*` of two numbers cost one step more than other operators, `/` 10 more (30 before, because quotients are computed faster now) and `**` 6 for each bit of a whole exponent (4 before). Finding a key or a variable depends on the size of the context and costs the same everywhere: a step per 4 comparisons of the search, and in each comparison one per 64 bytes of the key. An expression close to the limit can therefore reach it earlier. Numbers and method: `docs/plans/m2-feel.md`, "Measured limits".

## Note (2026-12-23, #70)

Comparing two texts costs its step and one more per 64 bytes of the shorter text, as for names and keys, instead of one per byte. Two texts of different lengths are different without being read, so `=` costs only its step for them. The price of a byte was far above its measured cost, and it stopped `distinct values` at about 230 UUIDs; now it takes about 1,410. The measured cases stay below 1 s at `max_steps`. Functions that search or build texts still pay per byte.
