# ADR-0068: Conventions of the REST API

- **Status:** Proposed
- **Date:** 2026-12-23
- **Source:** Plan `docs/plans/m4-store-and-api.md` (issue #103); API-1 to API-4, NFR-15; ADR-0024, ADR-0050

## Context

`/api/v1` is a public interface from its first endpoint on. The CLI (#55), MCP (#56), the UI and the SDKs depend on it.

## Decision

1. **JSON only**, also for deployments: the XML is a text in the request. Requests that change something need `Content-Type: application/json`. Field names are in `camelCase`, times in UTC with `Z`.
2. **Errors** are problem details (RFC 9457) with a stable `code` that is never renamed. Where they exist, they name `elementId`, `cause` and, for models, the `diagnostics` of ADR-0024. They never contain values of variables.

| Status | Meaning |
|---|---|
| 400 | the request is malformed |
| 404 | no such object, or it has ended |
| 409 | it exists, but not in the needed state, such as a lock of another worker |
| 413 | too large |
| 422 | the model or its execution has an error; nothing has changed |
| 503 | busy or not reachable; try again (`Retry-After`) |

3. **Lists** return `{"items": […], "next": "…"}`, newest first. `next` is passed as `after`; it is missing on the last page. `limit` is 50 by default and at most 100. There are no total counts.
4. **Idempotency:** starting an instance and completing a task accept `Idempotency-Key`. The key is stored in the transaction of the command, for 24 h and per principal. The same key with the same request returns the first answer, with another request `422`. Failed requests are not stored.
5. **OpenAPI** is generated from the code with `utoipa`. The file is committed, and a test compares them, so every change of the API is visible in review.
6. New fields can come at any time, as in ADR-0050. Removing one needs `/api/v2`.

## Consequences

- A browser asks for permission before another website can send such requests, because they are JSON (ADR-0069).
- Deploying with `curl` needs the XML as a JSON text; the CLI makes this easy.
- `/engine-rest` keeps the formats of Camunda and does not follow these rules.
- `utoipa` is a new dependency, named in the architecture before.

## Alternatives considered

- **File upload with `multipart/form-data`:** convenient in `curl`, but a second format with its own limits, and other websites can send it without asking.
- **Pages by number:** entries appear twice or get lost while others are added.
- **Total counts:** expensive for large tables. An own endpoint can come with the UI.
