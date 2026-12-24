# REST API

The API is at `/api/v1`. [openapi.json](openapi.json) describes every route with its fields; the rules behind it are in [ADR-0068](adr/0068-rest-api-conventions.md). So far you can deploy models, start, read and cancel a process instance, and read and complete a user task. Lists, external tasks and jobs come next.

## Who can use it

**There is no sign-in yet.** Everybody who reaches the server can deploy, start and cancel processes and read all variables. The server therefore listens only on `127.0.0.1:8080`, for programs on the same computer.

| Setting | Environment | Purpose |
|---|---|---|
| `bind` | `AGATA_BIND` | the address and port |
| `allow_unauthenticated` | `AGATA_ALLOW_UNAUTHENTICATED` | needed for any address that other computers can reach. Set it only in a network in which you trust everybody |
| `allowed_hosts` | `AGATA_ALLOWED_HOSTS`, such as `["agata.internal"]` | names of the server in URLs, besides `localhost` and IP addresses |
| `allowed_origins` | `AGATA_ALLOWED_ORIGINS`, such as `["https://app.example.com"]` | other websites that can use the API in a browser |

> **Warning: a reverse proxy or a tunnel on the same computer** (nginx, Caddy, ngrok, `ssh -R`) opens the server to everybody who reaches the proxy. The server cannot notice this and needs no permission for it, because the requests come from its own computer. Until Agata has a sign-in, the proxy has to check who asks.

In a container, the server has to listen on all addresses, so `docker run` needs `AGATA_BIND=0.0.0.0:8080` and `AGATA_ALLOW_UNAUTHENTICATED=true`. Publish the port only for your computer: `-p 127.0.0.1:8080:8080`. The Compose file does all of this.

## A first process

[examples/order.bpmn](examples/order.bpmn) asks for an approval if an order has an amount above 1,000. The commands need `curl` and `jq`, and run in the main folder of the repository.

```sh
api=http://localhost:8080/api/v1

# Deploy: the model is a text in the JSON
jq -n --rawfile xml docs/examples/order.bpmn \
  '{name: "first try", files: [{name: "order.bpmn", content: $xml}]}' |
  curl -s "$api/deployments" --json @-

# Start an instance
id=$(curl -s "$api/process-instances" --json \
  '{"definitionKey": "order", "variables": {"amount": {"value": 1500}}}' | jq -r .id)

# What does it wait for? For the user task "Approve"
curl -s "$api/process-instances/$id" | jq
task=$(curl -s "$api/process-instances/$id" | jq -r '.waiting[0].id')

# Complete the task, and the process ends
curl -s "$api/user-tasks/$task/complete" --json '{"variables": {"approved": {"value": true}}}'

# The final variables
curl -s "$api/process-instances/$id/variables?values=true" | jq
```

`--json` needs curl 7.82; with an older one, use `-H 'Content-Type: application/json' -d …`.

## Variables

A variable is `{"type": …, "value": …}`. The type can be left out in requests: a number stays exact, and a text stays a text. Dates need their type: `{"type": "date", "value": "2026-12-24"}`.

- Without `values=true`, the answer has only types and sizes.
- With `numbers=text`, every number is a text. JavaScript needs this for whole numbers above 2^53.
- One answer has at most 100 variables and 16 MiB. If there are more, it has a `next`: send it as `after`. A value that is too large even alone is left out, with `"omitted": "too-large"`.
- `"omitted": "unreadable"` stands for a stored value that is damaged. The log of the server names it.
- All variables of one answer are of the same moment.
- Only the variables of the instance are shown, not those that belong to a single task.

## Answers

- `id` is always the object that the path names or that the request has created. Every other object has a name: completing a task returns the `processInstanceId`.
- The `name` of a user task is `null` if the model has none, or if this server cannot use the definition, for example because a newer version has stored it. For the same reason, a join can lack its `missingFlows`.
- `notSet` of a user task lists fields of the answer, such as `dueAt`, whose expression in the model gave no value.

## Errors

Errors are [problem details](https://www.rfc-editor.org/rfc/rfc9457) with a stable `code`. They never contain values of variables.

```json
{
  "status": 422,
  "code": "execution-failed",
  "title": "Unprocessable Entity",
  "detail": "…",
  "elementId": "Large",
  "cause": "condition"
}
```

| Status | `code` |
|---|---|
| 400 | `malformed-request`, `invalid-variable`, `invalid-business-key`, `invalid-deployment`, `idempotency-key-not-supported` |
| 403 | `host-not-allowed`, `origin-not-allowed` |
| 404 | `no-such-definition`, `no-such-instance`, `no-such-task`, `no-such-route` |
| 405 | `method-not-allowed` |
| 408 | `request-timeout`: the body came too slowly |
| 413 | `request-too-large` |
| 415 | `not-json`: the `Content-Type` is not `application/json`, or the body is compressed |
| 422 | `invalid-model` with `diagnostics`, `execution-failed`, `instance-too-large`. Nothing has changed |
| 500 | `internal-error`: the details are in the log of the server |
| 503 | `busy`, `shutting-down`, `database-unavailable`, `node-cannot-run`: nothing has changed, try again after the seconds in `Retry-After`. `unknown-result`: the change may have happened, so look before you repeat it; there is no `Retry-After` |

With `execution-failed`, `cause` says what went wrong, and `elementId` where:

| `cause` | Meaning |
|---|---|
| `condition` | the condition of a sequence flow gave neither `true` nor `false` |
| `no-matching-flow` | no condition of a gateway was `true`, and there is no default flow |
| `mapping` | an input or output parameter cannot be set |
| `task-field` | a field of a task, such as the assignee or the due date, cannot be used |
| `variable` | a variable cannot be stored |
| `too-many-variables` | all variables of the process instance together are too large |
| `too-many-waiting` | too many elements of the process instance would wait at once |
| `too-many-elements` | too many elements ran without waiting, for example in a loop |
| `too-much-written` | the request would write too much data |
| `not-supported` | this version cannot run a part of the model |

New codes, causes, states and fields can come at any time, so accept what you do not know.

## Limits

They are fixed for now. A client is one IPv4 address or one IPv6 network (`/64`), so all programs behind one proxy are one client.

| Limit | All clients | One client |
|---|---|---|
| Connections | 512 | 256 |
| Memory for requests and their variables, until their work is done | 32 MiB | 24 MiB |
| Memory for reading and for answers, until they are received | 64 MiB | 48 MiB |

If there is no room for an answer within 10 seconds, reading is `503 busy`. The answer of a change needs no room, so whatever has happened is reported. A page of variables ends before it needs more than the part of one client. A single variable that needs more is read alone, once your other answers are received.

A request has at most 16 MiB, and a deployment at most 100 files with 1,000 executable processes. Its headers have to arrive within 30 seconds, and its body, and an answer on its way to the client, may take 30 seconds and one more for every 64 KiB.

A browser also has to come from the right website: a request with a foreign `Origin`, or one that the browser marks with `Sec-Fetch-Site: cross-site`, is `403 origin-not-allowed`. Links to the server still work.

### Memory of the server

The limits are for the whole server, so they add up to about the most memory that it needs:

| For | MiB |
|---|---|
| Requests, and the text of those that are being parsed | 49 |
| Answers | 64, or up to 128 while a single large variable is read |
| Loading and writing process instances | 163 |
| Computing | 64 for each core, at least 128 |
| Process definitions that are kept | 64 |
| A deployment, one at a time | 64 |
| Connections | 32, and up to 1 for each answer of a deployment until it is received |

With two cores, that is about 630 MiB. Plan 1 GiB, and 64 MiB more for each further core. In normal use, the server needs far less.
