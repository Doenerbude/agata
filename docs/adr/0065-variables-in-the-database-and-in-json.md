# ADR-0065: How variables are stored and how clients see them

- **Status:** Accepted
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
2. The decoder has a depth limit of its own that follows `max_value_depth`, and reads numbers exactly. `-0.0` is stored as 0, because `jsonb` has no negative zero. U+0000 is refused before the database sees it, also in keys and in every other text, such as worker IDs, error messages and file names.

   **Note (2026-12-23, #109; decided during the implementation, reported to the owner on 2026-12-23):** the depth limit of the decoder does not follow `max_value_depth`, because stored data must not depend on the settings of a node. Every node reads 256 levels. A higher `max_value_depth` is refused at a deployment; for a deployed process it counts as 256. That limit applies only to new values. A command can keep, replace and remove a deeper variable, and cancel its instance; only an expression that reads it fails.
3. **Clients** send and get `{"name": {"type": "…", "value": …}}`, a shape that Camunda 7 clients know. `value` is plain JSON; `decimal`, `date` and `datetime` are text. This is the only public form and is independent of the stored one.
4. `type` may be left out in requests. Numbers are then converted by ADR-0034 without rounding, and a text stays a text: dates are not guessed. A value that does not fit its type, and a repeated key, are errors.
5. **Numbers:** whether a result is a `number` or a `decimal`, and so a JSON number or a text, depends on its value. OpenAPI says so. With `numbers=text`, clients get every number as text, also nested ones.
6. If a `json` value has decimals or dates inside, they become text, and the answer says so with `"converted": true`.
7. **All variables of an instance** together have a limit, `max_instance_variables`, 32 MiB by default, counted as bytes written in ADR-0059. A command that ends above it fails, unless the instance was already above it and has not grown. `Cancel` always works.

   **Note (2026-12-24, #112; confirmed by the owner on 2026-12-23):** the memory setting of a node (ADR-0064 point 6) limits an instance earlier, by default to about 6 MiB of plain text. The 32 MiB need a setting of 320 MiB.

## Consequences

- Values without dates, decimals and objects look in SQL as they look in JSON.
- A worker that reads a nested date and writes it back turns it into text. `converted` warns it. A public form that keeps nested types can be added later.
- `number` can have whole numbers above 2^53, which JavaScript rounds unless it asks for `numbers=text`.

## Alternatives considered

- **A tag on every value:** uniform, but several times larger for lists of numbers.
- **Plain JSON in the database:** loses types and the order of keys (ADR-0048).
- **Decimals as JSON numbers, as `agata feel` prints them:** exact in the text, but most workers would round amounts without noticing.
- **Offer the stored form in the API, too:** nothing is lost, but it could never be changed again.
- **Every number as text by default:** never surprising, but inconvenient for every simple client.
