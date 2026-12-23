# ADR-0065: How variables are stored and how clients see them

- **Status:** Proposed
- **Date:** 2026-12-23
- **Source:** Plan `docs/plans/m4-store-and-api.md` (issue #103); VAR-1, NFR-15; ADR-0034, ADR-0048, ADR-0059

## Context

ADR-0048 keeps the type of every nested entry and asks M4 for an encoding and for the mapping to plain JSON. `jsonb` sorts the keys of objects, drops repeated ones and refuses U+0000. Many clients read numbers as 64-bit floats.

## Decision

1. **Stored form:** the column `type` has the type, `value` the content.

| Type | Stored as |
|---|---|
| `null`, `bool`, `string` | the JSON value |
| `number` | a JSON number |
| `decimal`, `date`, `datetime` | text |
| `json`, list | an array |
| `json`, object | `{"object": [["key", value], …]}` |

   Inside a `json` value, `decimal`, `date` and `datetime` are `{"decimal": "…"}` and so on. An object always has exactly one such key, so data can never look like a tag.
2. The decoder has a depth limit of its own that follows `max_value_depth`, and reads numbers exactly. U+0000 is refused before the database sees it, also in keys.
3. **Clients** send and get `{"name": {"type": "…", "value": …}}`, a shape that Camunda 7 clients know. `value` is plain JSON; `decimal`, `date` and `datetime` are text.
4. `type` may be left out in requests. Numbers are then converted by ADR-0034 without rounding, and a text stays a text: dates are not guessed. A value that does not fit its type, and a repeated key, are errors.
5. If a `json` value has decimals or dates inside, they become text in plain JSON, and the answer says so with `"converted": true`. With `values=typed`, clients get the stored form as `typedValue` and can send it back unchanged.
6. **All variables of an instance** together have a limit, `max_instance_variables`, 32 MiB by default, counted as bytes written in ADR-0059. A command that ends above it fails, unless the instance was already above it and has not grown. `Cancel` always works.

## Consequences

- Values without dates, decimals and objects look in SQL as they look in JSON.
- A worker that reads a nested date as plain JSON and writes it back turns it into text. `converted` warns it.
- `number` can have whole numbers above 2^53, which JavaScript rounds. The API documentation has to say so.

## Alternatives considered

- **A tag on every value:** uniform, but several times larger for lists of numbers.
- **Plain JSON in the database:** loses types and the order of keys (ADR-0048).
- **Decimals as JSON numbers, as `agata feel` prints them:** exact in the text, but most workers would round amounts without noticing.
- **Only the typed form in the API:** nothing is lost, but every simple worker would have to unpack objects.
