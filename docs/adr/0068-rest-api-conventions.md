# ADR-0068: Conventions of the REST API

- **Status:** Accepted
- **Date:** 2026-12-23
- **Source:** Plan `docs/plans/m4-store-and-api.md` (issue #103); API-1 to API-4, NFR-15; ADR-0024, ADR-0050

## Context

`/api/v1` is a public interface from its first endpoint on. The CLI (#55), MCP (#56), the UI and the SDKs depend on it.

## Decision

1. **JSON only**, also for deployments: the XML is a text in the request. Requests with a body need `Content-Type: application/json`. Field names are in `camelCase`, times in UTC with `Z`.
2. **Errors** are problem details (RFC 9457) with a stable `code` that is never renamed. Where they exist, they name `elementId`, `cause` and, for models, the `diagnostics` of ADR-0024. They never contain values of variables.

| Status | Meaning |
|---|---|
| 400 | the request is malformed |
| 401, 403 | not signed in (from M7 on); not allowed, also a foreign `Host` or `Origin` (ADR-0069) |
| 404 | no such object, or it has ended |
| 409 | it exists, but not in the needed state, such as a lock of another worker |
| 413, 415 | too large; not JSON |
| 422 | the model or its execution has an error; nothing has changed |
| 500 | a mistake in Agata; the details are only in the log |
| 503 | busy or not reachable; try again (`Retry-After`). The code `unknown-result` says that the change may have happened |

   **Note (2026-12-24, #114; decided during the implementation, reported to the owner on 2026-12-24):** there are two more statuses for errors of HTTP itself, `405 method-not-allowed` and `408 request-timeout`. Creating something answers 201, and every other change 200. The codes are in `docs/api.md`. Texts of the database and of damaged rows are never sent, only written to the log. `unknown-result` has no `Retry-After`, because the client has to look before it tries again. After a change is stored, its answer never fails with `busy`.

   **Note (2026-12-24, #114; decided during the implementation, reported to the owner on 2026-12-24), IDs in answers:** `id` is the object that the path names or that the request has created. Every other object is named, so completing a task returns `processInstanceId`. This also holds for lists, external tasks and jobs. Fields that name other fields, such as `notSet`, use the names of the API.
3. **Lists** return `{"items": […], "next": "…"}`, sorted by creation, newest first or with `order=asc`. `next` is an opaque text for `after`; it is missing on the last page. `limit` is 50 by default and at most 100. There are no total counts.
   **Note (2026-12-24, #114; decided during the implementation, reported to the owner on 2026-12-24):** the variables of an instance are not such a list. They are an object by name, as in requests, sorted by name, with `next` and `after`; `limit` is 100. An answer with values ends before 16 MiB of written bytes, and a value that does not fit even alone is replaced by `"omitted": "too-large"`.
   **Note (2026-12-25, #117; decided during the implementation, reported to the owner on 2026-12-25), order and cursor:**
   - The order is that of the IDs. They are UUIDv7, so this is the order of creation, to the millisecond and as exact as the clocks of the nodes. So an entry that was created after the first page can still come on a later one. An ID exists once and never changes, so pages neither repeat nor lose an entry, also if many have the same time, and the primary keys already have this order.
   - A cursor has a version, a hash of the list, the order and the filters, and the last ID. It never expires. One that does not fit is `400 invalid-cursor`, whatever is wrong with it. The hash finds mistakes and protects nothing: with a cursor of their own, clients only begin at another place of the same list.
   - A page can have fewer entries than `limit`, although there are more: only a missing `next` means the end. Rows that are damaged are left out and named in the log, and the candidates of the tasks of a page have a limit together. Names of user tasks come from the model: a list cuts them after 1 KiB, waits at most 2 seconds for the models that are not in memory, and shows `null` for the others.

   **Note (2026-12-25, #117; decided during the implementation, reported to the owner on 2026-12-25), filters:**
   - A list offers only filters that an index answers, so what a page reads does not grow with the tables, however few entries fit. Every other combination is `400 filters-not-supported`, which names those that work. A filter can come later, but hardly go again.
   - `failed`, `stuck` and `unassigned` can only be `true`: no index finds what is *not* so.
   - Not offered, although a UI may want them: external tasks of a topic that have not failed, and user tasks by definition. Each needs one more index that every new task has to fill, and the first one also every lock. User tasks by candidate need another form of storage, because an index on a list has no order; they come with the Tasks UI (M6).
   - Process instances of a `definitionKey` are read for each version. The statement first looks at the next instance of each version, and then only at those versions that can be on the page. So this filter alone reads more for a process with more versions. A column for the key would avoid this, but nodes of the version before would write rows without it during an upgrade.

   **Note (2026-12-25, #117; decided during the implementation, reported to the owner on 2026-12-25), running and ended instances:** one list has both. They are in two tables (ADR-0070), so one statement reads each of them up to `limit` and merges both. The row in `process_instance` decides whether an instance runs. An instance that ends between two pages keeps its place.

   **Note (2026-12-26, #120; decided during the implementation, reported to the owner on 2026-12-26), process definitions:**
   - The list without filters is in the order of the IDs, as the other lists. The versions of one `key` are in the order of their numbers. With `latest=true`, there is one entry for each process, in the order of the keys, `asc` by default. The unique index on key and version answers both, so there is no new index.
   - The latest versions are not in the order of the IDs, because a process gets another ID there with each version. With the newest first, a process that is deployed again between two pages would move in front of the reader's place, and the reader would never see it. A key does not change, so each process that is there all the time comes exactly once, with the version that is the latest when its page is read.
   - The cursor keeps its form, with the ID of the last entry. Its row says at which version or key the next page begins. If a definition can be deleted one day, a cursor that ends at it is `400 invalid-cursor`.
   - Names and version tags are cut after 1 KiB, also when one definition is read, because the XML has all of them.
   - `startable` is about the node that answers: it knows the stored format, and the definition belongs to no tenant. It does not load the definition, so it does not tell whether it is damaged. A definition of a tenant is listed without its name and version tag, and its XML is refused in the same way as its start.
   - A download waits for room in memory without its turn, so its client can read lists meanwhile.
   - The XML is the one answer that is not JSON: the bytes of the file, as `application/octet-stream` with `Content-Disposition: attachment`. The name is cleaned and always ends with `.bpmn`.
4. **Open enumerations:** states, kinds, types, causes and codes can get new values at any time, and so can objects get new fields (ADR-0050). Clients must accept what they do not know. Removing something needs `/api/v2`.
5. **Idempotency:** `POST` for deployments, starting an instance and completing a task accept `Idempotency-Key`, 1 to 255 visible ASCII characters.
   - A key belongs to a principal, before M7 always `anonymous`, and is valid for 24 h.
   - Compared is the SHA-256 of the method, the path with its query, and the exact bytes of the body. The same key with another hash is `422 idempotency-key-reused`.
   - The key is read before the command. Key, status and answer are written as the last statement of its transaction, with `ON CONFLICT (principal, key) DO UPDATE … WHERE expires_at < now()`. If that changes no row, another request was faster: roll back and return its answer.
   - If a task is gone, the key is read again before `404`.
   - Failed requests are not stored. After `unknown-result`, a client sends the same request with the same key. Without a key, it has to look before it repeats, or a deployment can create a second version.
   - Until this is built, a request with the header is refused, not carried out without protection.
   - **Note (2026-12-24, #114; decided during the implementation, reported to the owner on 2026-12-24):** it is refused with `400 idempotency-key-not-supported`, on every route.
   - **Note (2026-12-29, #119; decided during the implementation, reported to the owner on 2026-12-30):**
     - "Completing a task" is both: a user task and an external task. Every other request still refuses the header with `400 idempotency-key-not-supported`, also a `GET`, because a client that sends a key relies on it.
     - A key of another form, or two of them, is `400 invalid-idempotency-key`. Quotation marks belong to the key.
     - An answer is stored as text, byte for byte. A repeated answer has the same status and body, and nothing says that it is a repeated one.
     - The body is read before the key is looked up. So a request that is malformed is `400`, also with a key that was used.
     - Requests with the same key at the same moment all do the work, but only the first one stores it. The others wait for its end at their last statement, or at the lock of the instance, and return its answer. They can also be `503 busy`, as every request.
     - If the faster request has expired when its answer is read, the answer is `503 busy`, and trying again starts anew.
     - Keys expire by the clock of the database, as leases do.
     - The key is stored as it is, and of the request only the hash. The form of the hash cannot change without refusing repeated requests for 24 hours.
     - Who waits for a request with the same key waits at most 5 s at the last statement, and is `503 busy` then. This limit is only for that statement.
     - Apart from `unknown-result`, a `503` says only that this request has changed nothing. An earlier one with the key may have worked, so a client repeats it with the same key.
     - A stored answer of more than 64 KiB needs room in memory before it is read, as other answers do. Without room in time, it is `503 busy`, and trying again returns the answer.
     - An answer of more than 16 MiB is not stored: the request is `500 internal-error`, changes nothing, and the log has the length and the limit. With the default limits, no answer comes near it.
     - One client looks for at most 8 stored answers at once, and all together for 64. The others wait, as for lists. The change itself does not count.
     - Expired keys are deleted by every node, with the default `poll_interval` once a minute, with a shorter one more often, and never less often. A batch has 1,000 keys. If the database needs longer than 1 s for it, the next one has a tenth, down to a single key, which gets 10 s. After 100 batches in time, they are larger again. So long answers cannot stop the deletion, and other work in the background waits only briefly.
     - **Rolling upgrade:** nodes of the version before refuse the header and change nothing, so a client can get `400 idempotency-key-not-supported` until the last node is new. They never use the table, whose columns change.
     - **With a sign-in (M7),** the principal comes from the caller, and nobody can have the name `anonymous`.
6. **OpenAPI** is generated from the code with `utoipa`. The file is committed, and a test compares them, so every change of the API is visible in review.

## Consequences

- A browser asks for permission before another website can send such requests, because they are JSON (ADR-0069).
- Two JSON bodies that mean the same but are written differently count as different requests.
- Deploying with `curl` needs the XML as a JSON text; the CLI makes this easy.
- `/engine-rest` keeps the formats of Camunda and does not follow these rules.
- `utoipa` is a new dependency that the architecture already names.

## Alternatives considered

- **File upload with `multipart/form-data`:** convenient in `curl`, but a second format with its own limits, and other websites can send it without asking.
- **Pages by number:** entries appear twice or get lost while others are added.
- **Store the key first:** the second request would wait or fail while the first one runs, and a crash could leave a key without an answer.
- **Total counts and sorting by any field:** expensive for large tables. They can come with the UI that needs them.
