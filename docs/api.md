# REST API

The API is at `/api/v1`. [openapi.json](openapi.json) describes every route with its fields; the rules behind it are in [ADR-0068](adr/0068-rest-api-conventions.md). So far you can deploy models, start, read and cancel a process instance, read and complete a user task, write workers for external tasks, start a job or an external task again that has failed, list all of these, and read process definitions with their XML.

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

## Time zone of dates

A due or follow-up date in a model can have no offset, such as `2026-12-24T10:00:00`, or be a duration, such as `P3D`. The setting `time_zone` (`AGATA_TIME_ZONE`) says in which zone these are, and also `now()` and `today()` in expressions: a name such as `Europe/Berlin`, or `UTC`, which is the default. With an unknown name, the server does not start. The zone data is part of the program, so it does not depend on the computer or the image.

**A process definition keeps the zone of its deployment.** A change of the setting applies to what is deployed afterwards: deploy a model again to give it the new zone. Running instances and the dates of existing tasks do not change. The node that takes a deployment decides, so give all nodes the same setting.

The API itself always returns `dueAt` and `followUpAt` in UTC.

## The web UI

The server has the UI at `/`, if it was built before the server ([CONTRIBUTING.md](https://github.com/Doenerbude/agata/blob/dev/CONTRIBUTING.md)); the image from `deploy/Dockerfile` has it. The same rules for `Host` and `Origin` apply, so behind a proxy with TLS, the address of the website belongs into `allowed_origins`. Paths below `/api`, `/health` and `/engine-rest` are never pages of the UI. A program that asks for an address that is not there gets `404 no-such-route`, and only a browser that asks for HTML gets the UI. The answers of the server allow a browser to load only files of the server itself, and no page of another website can show it in a frame (ADR-0008).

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

## A worker

A worker is a program that does the external tasks of a process, in any language. It fetches tasks of its topics, does the work and reports the result. This one does the three tasks of [examples/shipping.bpmn](examples/shipping.bpmn). It needs Bash, `curl` and `jq`:

```bash
api=http://localhost:8080/api/v1

jq -n --rawfile xml docs/examples/shipping.bpmn \
  '{name: "shipping", files: [{name: "shipping.bpmn", content: $xml}]}' |
  curl -s "$api/deployments" --json @- > /dev/null
curl -s "$api/process-instances" --json \
  '{"definitionKey": "shipping", "variables": {"goods": {"value": "books"}}}'

# Every running worker needs an ID of its own
worker="$(hostname)-$$"
while true; do
  # Waits up to 30 seconds for a task, and has one minute for it
  answer=$(curl -s "$api/external-tasks/fetch-and-lock" --json '{
    "workerId": "'"$worker"'", "waitTimeout": 30000, "topics": [
      {"topic": "reserve", "lockDuration": 60000, "variables": ["goods"]},
      {"topic": "pack", "lockDuration": 60000, "variables": ["goods"]},
      {"topic": "send", "lockDuration": 60000, "variables": ["goods"]}]}') || { sleep 5; continue; }
  task=$(jq -r '.tasks[0].id // empty' <<< "$answer")
  if [ -z "$task" ]; then
    # No task in time, or an error such as `busy`: then take a break
    jq -e .tasks <<< "$answer" > /dev/null || sleep 5
    continue
  fi

  jq -r '.tasks[0] | "\(.topic): \(.variables.goods.value)"' <<< "$answer"

  curl -s "$api/external-tasks/$task/complete" --json \
    '{"workerId": "'"$worker"'", "variables": {"lastWorker": {"value": "'"$worker"'"}}}'
done
```

- **Fetch:** the highest priority comes first, then the oldest task. `maxTasks` is 1 by default and at most 100. Ask only for the `variables` you need, and only for as many tasks as you can do within `lockDuration`. If the tasks are short, several at once are much faster than one after another.
- **Long polling:** with `waitTimeout`, a request without a task waits up to 60 seconds and answers as soon as there is one. This is faster and cheaper than asking again and again. An empty list means that the time is over: ask again. The answer can come a few seconds after `waitTimeout`, or up to 20 if the database is slow. Set the time limit of your HTTP client higher than both together; otherwise tasks can be locked for a worker that does not listen any more.
- **Variables:** a task sees the variables of its process. Its own ones, such as its input parameters, hide those of the same name.
- **Complete:** `variables` go to the process. `localVariables` are only for the conditions and output parameters of the task. If the process cannot go on, the answer is `422 execution-failed`, and the task is still yours.
- **Failure:** `POST …/failure` with `retries` says how often the task can be tried again, and `retryTimeout` in how many milliseconds. `errorMessage` and `errorDetails` are kept with the task and cut after 1 KiB and 64 KiB. **With `retries: 0`, no worker gets the task any more** until somebody [sets its retries](#what-has-failed). Without a `retryTimeout`, everybody can have the task at once, and `lockExpiresAt` is `null`.
- **More time:** `POST …/extend-lock` sets a new `lockDuration` from now. It has to come before the lock expires.
- **Give back:** `POST …/unlock` frees a task at once. It needs no `workerId`, so it also helps with a worker that is gone. **It does not change the retries:** a task with 0 retries still waits after the answer `200`, as its `retries` show.

**A task can be done twice.** If a worker takes longer than its lock, another one gets the task. So a repeated task must do no harm, for example by using the `id` of the task as a key in the other system. The first worker can still complete the task as long as nobody else has fetched it; after that, it gets `409 task-not-locked`. A lock also stays until it expires if the connection breaks while the answer is on its way.

## Jobs

Behind an async boundary (`camunda:asyncBefore`, `camunda:asyncAfter`), a job goes on with the process: the server runs it by itself, and tries it again if it fails. A process instance shows its jobs under `waiting`:

```json
{
  "id": "019b…",
  "elementId": "Check",
  "elementType": "exclusiveGateway",
  "waitsFor": "job",
  "job": {
    "kind": "async",
    "retries": 0,
    "nextAttemptAt": null,
    "error": { "code": "execution-failed", "message": "…" }
  }
}
```

- `retries` counts the attempts that are left. With 0, the job has failed, and nobody runs it. `nextAttemptAt` is `null` then, and also while the job runs.
- `priority` comes from `camunda:jobPriority` of the element, or else of the process, or else it is 0. Jobs with a higher number run first, but about every tenth job is the one that has waited longest, so that all of them run. This turn does not look at process definitions, so a job of a low priority waits longer the more jobs are due. The priority can be an expression, which is evaluated when the job is created. Use values in it that the process controls, because it decides about the order of all processes. Everybody who may list jobs sees the priority.
- By default, a job has 3 attempts, with a pause of 10 seconds and one of a minute. The setting `default_retry_cycle` (`AGATA_DEFAULT_RETRY_CYCLE`) of the server changes that, with the same forms as a model, but no expression; a value that cannot be read stops the start. A job keeps the cycle that it was created with, so set the same on every node. A model can say something else with `camunda:failedJobRetryTimeCycle`, which wins: `R5/PT10M` means 5 attempts with pauses of 10 minutes, and `PT1M,PT1H` 3 attempts with these two pauses.
- `error` is the one of the last attempt that failed: `execution-failed` or `instance-too-large`, as below; `instance-too-slow`: loading the process instance took too long, and its variables are large; `node-cannot-run`: no server has been able to run this process, because of its version or limits; `lease-lost`: the servers that ran the job were gone or too slow, four times in a row; `schedule-damaged`: the data of a schedule cannot be read, and a new deployment of the process begins a new one. The damaged job goes away then, unless it does not say to which process it belongs; `internal-error`: the details are in the log of the server.
- With `busy` or `database`, no attempt has failed. The job could not run several times in a row, because the process instance or the server was busy, or because the database did not answer. It is tried again by itself, after at most a minute.

**A timer** (an intermediate catch event with `timeDate` or `timeDuration`) is a job, too. Its element has `"waitsFor": "timer"`, and its `job` the `kind` `timer` and `dueAt`, when it fires:

```json
{ "kind": "timer", "dueAt": "2026-12-31T08:00:00Z", "retries": 3, "nextAttemptAt": "2026-12-31T08:00:00Z" }
```

- The time is computed once, when the process arrives at the timer, with the time zone of the process definition. A time in the past fires at once.
- A timer never fires before `dueAt` by the clock of the database, but later if all servers are busy or down. The server that runs the process computes the end of a duration with its own clock. So keep the clocks of all servers and of the database in sync, for example with NTP: if that of a server is 5 seconds behind, `PT1M` ends after 55 seconds.
- A timer right after a timer, as in a loop and with no async boundary between them, waits at least one second. If `dueAt` is less than a second away, `nextAttemptAt` is later, and `dueAt` stays as it was computed. After an attempt that failed, `nextAttemptAt` changes and `dueAt` stays.
- New retries do not fire a timer of tomorrow. A timer that has failed is tried again at once.

**Sending a message** is the work of a worker: a send task, and a message throw or end event with `camunda:type="external"` or a Java delegate, are external tasks like any service task. Their `elementType` is `sendTask`, `intermediateThrowEvent` or `endEvent`, and an instance with such an end event ends only after a worker has completed it. Agata sends nothing itself. How processes receive messages is [below](#messages).

**A timer at the border of a task** (a boundary event with `timeDate`, `timeDuration` or `timeCycle`) waits beside its user task or external task. Under `waiting`, it is an element of its own, and `attachedTo` is the `id` of the task:

```json
{ "id": "…", "elementId": "Deadline", "elementType": "boundaryEvent", "waitsFor": "timer", "attachedTo": "…", "job": { "kind": "timer", "dueAt": "2026-12-31T08:00:00Z", "retries": 3, "nextAttemptAt": "2026-12-31T08:00:00Z" } }
```

- It begins to wait when the task begins, and its expression sees the input parameters of the task. When the task is completed or canceled, it is gone.
- **An event that interrupts** (the default) cancels the task, without its output parameters, and the process goes on behind the event. Whoever completes the task afterwards gets `404 no-such-task`; a worker is not told before. If both happen at the same moment, one of them wins.
- **An event with `cancelActivity="false"`** leaves the task alone and begins a path beside it. With a `timeCycle` such as `R/P1D`, it does so again and again as long as the task waits. Repetitions that were missed while all servers were down come once.
- If the path behind the event fails until no attempts are left, the task can still be completed. The timer goes on after [new retries](#what-has-failed).
- The history has an entry for the event only when it has fired.
- An event that waits counts towards the 100 elements that `waiting` shows. If there are more, `moreWaiting` is `true`.

**A process that starts by itself** has a timer at its start event:

| In the model | Starts |
|---|---|
| `<timeDate>2027-01-31T09:00:00</timeDate>` | once, at this time |
| `<timeDuration>PT10M</timeDuration>` | once, 10 minutes after the deployment |
| `<timeCycle>R/PT1H</timeCycle>` | every hour, first an hour after the deployment |
| `<timeCycle>R4/2027-01-31T09:00:00/P1M</timeCycle>` | at this time and 4 more times, at the end of each month |
| `<timeCycle>0 0 9 * * MON-FRI</timeCycle>` | on working days at 9:00: cron with seconds first |

- Only the latest version of a process has a schedule. A deployment of a new version replaces it, also if nothing has changed: `R/PT1H` counts again from there. A new version without a timer ends it, which is the way to stop a schedule.
- The timer is evaluated at the deployment, without variables. Mistakes are errors there, and a schedule that never starts anything is a warning. Two starts are planned at least one second apart.
- `GET /process-definitions/{id}` shows the next time as `nextStartAt`. `POST /process-instances` starts such a process at any time, too, and does not change its schedule.
- After an outage, the process starts once, and then at its next time. The starts that were missed count in `R4`, but do not run.
- `PUT /jobs/{id}/retries` with 0 for the job of the next start pauses the whole schedule, and new retries continue it.
- A start that fails does not stop the schedule. It is a failed job of the kind `timer_start` in `GET /jobs?failed=true`, whose `processInstanceId` is `null`, because there is no instance yet. [New retries](#what-has-failed) try it again. The 10 latest failed starts are kept, and `removedStarts` of the definition counts the ones that were removed. A new version removes them, too, and also starts that still wait.

`GET /jobs?failed=true` lists the failed jobs of all process instances. The next section says how to start one again.

## Messages

A message catch event, a receive task and a message boundary event wait until somebody sends them the message with their name:

```sh
curl -s "$api/messages" --json '{
  "name": "payment received",
  "businessKey": "order-17",
  "variables": {"amount": {"value": 1500}}
}'
# {"result": "received", "processInstanceId": "019b…", "state": "active", "stuck": false}
```

- **Who receives it:** whatever waits for a message with this `name` and fits everything else that the request gives. Exactly one gets it, and its process goes on before the answer comes.
  - `businessKey` and `processInstanceId` are those of the process instance.
  - `correlationVariables` are equal to variables of the process instance.
  - `localCorrelationVariables` are equal to what the waiting element sees in its own scope, such as the input parameters of its task. Variables of the process instance do not count here.
- **Equal** means: the same type and value. `1` and `1.0` are the same number, `"1"` is a text. `null` finds only a variable that is there and is `null`. Objects are equal if their fields are also in the same order. Values of the types `date`, `datetime` and `decimal` are compared as the text that was sent: `…Z` does not find `…+00:00`, and `1.50` not `1.5`.
- **Nobody or several:** `404 no-receiver` and `409 several-receivers`. Nothing has changed then. Agata does not keep a message for later: if its receiver can come after it, send it again after a moment.
- **Variables:** `variables` go to the process, as from a task. `localVariables` are only for the conditions and output parameters of the element that receives the message, and are gone afterwards.
- **If the process cannot go on,** the answer is `422 execution-failed`, and the element still waits.
- **Repeating:** with an [`Idempotency-Key`](#repeating-a-request-safely), the same request has its effect once. Without one, the second message can find another receiver, such as the next step that waits for the same name.
- **Too many candidates:** `422 too-many-candidates` means that more than 10,000 process instances wait for the name and share every value that the request gives. Give one that few have: the business key, the ID, or a variable. A search begins with one of the first 10 `correlationVariables` in the order of their names that have at most 256 bytes, with two more for each number in them. The others and local ones only narrow down what something else has found.
- **Many messages at once:** on each server, the searches of one client address and its lists run one after another. A message waits up to 10 seconds for its turn, and then it is `503 busy`. Senders behind one proxy are one client.

An element that waits has `"waitsFor": "message"` and its `messageName` under `waiting`. A boundary event also has `attachedTo`, the `id` of its task; if it does not interrupt the task, each message starts another path. A [process definition](#process-definitions) shows in `messages` how many elements wait for its messages.

## What has failed

Nobody goes on with a job or an external task that has 0 retries. These lists find them, the newest first:

```sh
curl -s "$api/jobs?failed=true" | jq '.items[] | {id, processInstanceId, elementId, error}'
curl -s "$api/external-tasks?failed=true" | jq '.items[] | {id, topic, elementId, errorMessage}'

# The process instances that have at least one of both
curl -s "$api/process-instances?failed=true" | jq '.items[] | {id, businessKey}'
```

Once the cause is gone, give the job or the task new retries, from 0 to 10,000:

```sh
curl -s -X PUT "$api/jobs/$job/retries" --json '{"retries": 3}'
curl -s -X PUT "$api/external-tasks/$task/retries" --json '{"retries": 3}'
```

A job runs at once. An external task goes to the next worker that asks for its topic, also to one that is waiting already. If the task still has a lock, or a pause after its failure, that goes on, as `lockExpiresAt` in the answer shows; `unlock` ends it.

`GET /process-instances?stuck=true` finds instances that wait for something that cannot come: only parallel joins are left, and no path can reach them any more. Read one of them to see its `missingFlows`. The model has to change, so all you can do with such an instance is to cancel it.

## Lists

| `GET` | Filters |
|---|---|
| `/process-instances` | `state` (`active`, `completed` or `terminated`) and one of `definitionKey`, `definitionId` and `businessKey`, together or alone. Or only `failed=true`, or only `stuck=true` |
| `/user-tasks` | one of `processInstanceId`, `assignee` and `unassigned=true`, which means neither an assignee nor candidates |
| `/external-tasks` | `failed=true`, also with `processInstanceId` or `topic`. Or only `processInstanceId` |
| `/jobs` | `failed=true` and `processInstanceId`, together or alone |
| `/process-definitions` | `key`: all versions of one process. Or `latest=true`: the latest version of each process |

```sh
# The orders that are running, 20 at a time
curl -s "$api/process-instances?definitionKey=order&state=active&limit=20" | jq

# The next 20: the same filters, and the `next` of the answer
curl -s "$api/process-instances?definitionKey=order&state=active&limit=20&after=$next" | jq
```

- **Order:** as they were created (process definitions differ, see below), the newest first, or the oldest first with `order=asc`. With several servers, this is as exact as their clocks: of two entries that different servers have created at nearly the same time, the later one can come first. But the order is always the same.
- **Pages:** `limit` is 50 by default and at most 100. As long as there can be more, the answer has a `next`: send it as `after`, with the same filters and the same `order`. **Only a missing `next` means the end:** a page can have fewer entries than `limit`, for example if its tasks have very many candidates.
- **Names of user tasks:** a `name` of more than 1 KiB is cut in the list and ends with `…`. It is `null` if the server could not read the model in time, and usually there when you read the page again. The task itself has the whole name. Evaluated names are never longer than that.
- **While you read,** entries come and go. None comes twice, and none is left out that was there and fitted the filter all the time. With the newest first, you usually do not see what is created after your first page.
- **`400 invalid-cursor`:** `after` is not from this list with these filters and this order, or it is from another version of Agata, or the process definition that it names is gone (with `key` or `latest`). Begin again with the first page. A cursor does not expire.
- **`400 filters-not-supported`:** these filters do not go together. Agata offers only what it can answer quickly, also with millions of process instances. The error names what works. `definitionKey` looks at each version of the process, so it takes longer the more versions there are; `definitionId` looks at one.
- `businessKey`, `assignee` and `topic` compare the whole text, with upper and lower case.
- No list has variables. An instance in a list does not say what it waits for; read the instance itself.

## Process definitions

Each deployment of a process creates a definition: the next version of its `key`.

```sh
# The latest version of every process
curl -s "$api/process-definitions?latest=true" | jq

# All versions of one process, the newest first
curl -s "$api/process-definitions?key=order" | jq

# The file from which a version was deployed
curl -s "$api/process-definitions/$definition/xml" -o order.bpmn
```

- **Order:** all definitions come as they were deployed, and with `key` by version, the newest first. With `latest=true`, they come by key, from the first to the last; `order=desc` begins with the last. So each process comes once, also if somebody deploys a new version while you read.
- `startable` says whether the server that answers can start it. It cannot if a newer version of Agata has stored the process in a form that this one does not know, or if the process belongs to a tenant, which this version of Agata does not support. A tenant's definition also has no `name` and no `versionTag`, and its XML is `503 node-cannot-run`. A damaged definition is only found when it is started.
- `messages`, only for a single definition, has the names of the messages that its elements receive, at most 20, or `moreMessages` is `true`. `waiting` is how many wait for the name in **all** processes, counted up to 1,000; with `moreWaiting`, there are more. Names that are expressions are not there. It is `null` if the server cannot read the definition.
- A `name` or `versionTag` of more than 1 KiB is cut and ends with `…`. The XML has all of it.
- `/xml` returns the file byte for byte, with all processes in it. It is a download (`application/octet-stream`) with the name of the file, always ending with `.bpmn` and without special characters, so a browser never shows it as a page. A script reads it as any other answer.
- One client reads one list or file at a time; others wait for their turn.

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
- The `name` of a user task has the values that its expressions had when the task was created. If one of them failed, it is the text of the model, such as `Approve ${orderId}`.
- It is `null` if the model has none, if its expression gave no value (then `notSet` has `name`), or if this server cannot use the definition, for example because a newer version has stored it. For the same reason, a join can lack its `missingFlows`.
- `notSet` of a user task lists fields of the answer, such as `dueAt`, whose expression in the model gave no value.

## Repeating a request safely

If a connection breaks, a client cannot know whether its request has worked. With the header `Idempotency-Key`, it can send the same request again: the server does the work once and repeats the first answer, also if the task or the process instance is gone by then.

```sh
key=$(uuidgen)   # a new one for each thing that should happen
curl -s "$api/process-instances" -H "Idempotency-Key: $key" --json '{"definitionKey": "order"}'
curl -s "$api/process-instances" -H "Idempotency-Key: $key" --json '{"definitionKey": "order"}'   # the same instance
```

- **Where:** `POST` to `/deployments`, `/process-instances`, `/messages`, `/user-tasks/{id}/complete` and `/external-tasks/{id}/complete`. All other requests refuse the header with `400 idempotency-key-not-supported`, and nothing happens.
- **The key** has 1 to 255 visible ASCII characters and is valid for 24 hours. Take a random one, such as a UUID. Until there is a sign-in, all clients share their keys. Do not put personal data into it, because it is stored.
- **The same request** has the same method, the same address with its query, and the same body, byte for byte. With anything else, a used key is `422 idempotency-key-reused`.
- **A failed request does not use up its key.** Correct it, or try again, with the same key. This also holds for `503 unknown-result`: send the same request with the same key, and you need not look before. Keep the key for every other `503`, too: it says that this request has changed nothing, but not whether an earlier one with the key has worked.
- **During an upgrade,** nodes of an older version refuse the header with `400 idempotency-key-not-supported`. Nothing has happened then, so try again.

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
| 400 | `malformed-request`, `invalid-cursor`, `filters-not-supported`, `invalid-variable`, `invalid-business-key`, `invalid-message-name`, `invalid-deployment`, `invalid-idempotency-key`, `idempotency-key-not-supported` |
| 403 | `host-not-allowed`, `origin-not-allowed` |
| 404 | `no-such-definition`, `no-such-instance`, `no-such-task`, `no-such-job`, `no-such-route`. `no-receiver`: nobody waits for the message |
| 405 | `method-not-allowed` |
| 408 | `request-timeout`: the body came too slowly |
| 409 | `task-not-locked`: another worker has the task, or nobody. `lock-expired`: too late to extend the lock, but the task can still be completed. `several-receivers`: more than one waits for the message |
| 413 | `request-too-large` |
| 415 | `not-json`: the `Content-Type` is not `application/json`, or the body is compressed |
| 422 | `invalid-model` with `diagnostics`, `execution-failed`, `instance-too-large`, `too-many-candidates`, `idempotency-key-reused`. Nothing has changed |
| 500 | `internal-error`: the details are in the log of the server |
| 503 | `busy`, `shutting-down`, `database-unavailable`, `node-cannot-run`: this request has changed nothing, try again after the seconds in `Retry-After`, with the same [`Idempotency-Key`](#repeating-a-request-safely) if it has one, because an earlier attempt may have worked. `too-many-long-polls`: there is no task now, and no place to wait for one. `unknown-result`: the change may have happened, so look before you repeat it, or repeat it with its `Idempotency-Key`; there is no `Retry-After` |

With `execution-failed`, `cause` says what went wrong, and `elementId` where:

| `cause` | Meaning |
|---|---|
| `condition` | the condition of a sequence flow gave neither `true` nor `false` |
| `no-matching-flow` | no condition of a gateway was `true`, and there is no default flow |
| `mapping` | an input or output parameter cannot be set |
| `task-field` | a field of a task, such as the assignee or the due date, or the name of a message cannot be used |
| `variable` | a variable cannot be stored |
| `too-many-variables` | all variables of the process instance together are too large |
| `too-many-waiting` | too many elements of the process instance would wait at once |
| `too-many-elements` | too many elements ran without waiting, for example in a loop |
| `too-much-written` | the request would write too much data |
| `not-supported` | this version cannot run a part of the model |

New codes, causes, states and fields can come at any time, so accept what you do not know.

## Limits

They are fixed for now, except for the connections to the database: `max_connections` (`AGATA_MAX_CONNECTIONS`) is 20 by default, **and each node has one more** to hear of the tasks and jobs of other nodes. So PostgreSQL needs 21 for each node. With fewer than 16, some kinds of requests share a connection and wait for each other. A client is one IPv4 address or one IPv6 network (`/64`), so all programs behind one proxy or on one computer are one client and share its part, also its turn for lists.

| Limit | All clients | One client |
|---|---|---|
| Connections | 512 | 256 |
| Requests that wait for an external task | 256 | 128 |
| Requests that look for external tasks at the same moment; others wait | 32 | 8 |
| Changes of locks (`failure`, `extend-lock`, `unlock`) and of the retries of tasks and jobs at the same moment; others wait | 512 | 4 |
| Lists and files of definitions that are read at the same moment; others wait | 512 | 1 |
| Memory for requests and their variables, until their work is done | 32 MiB | 24 MiB |
| Memory for reading and for answers, until they are received | 64 MiB | 48 MiB |

If there is no room for an answer within 10 seconds, reading is `503 busy`. The answer of a change needs no room, so whatever has happened is reported. A page of variables ends before it needs more than the part of one client. A single variable that needs more is read alone, once your other answers are received.

A waiting request needs a connection, but nothing else that other requests need. At most half of the connections can wait, so completing tasks and all other requests always have some. Fetching has at most 100 topics with 100 names of variables each, and 16 MiB for the answer. All topics and names of variables together can have 32 KiB, in which each one counts with its bytes in UTF-8 and 32 more. Tasks that do not fit are not locked, but there is always one; a value that is too large for it is left out, with `"omitted": "too-large"`. A lock and a pause last at most 365 days.

The name of a message has at most 256 bytes, and a message at most 100 correlation variables, both kinds together. A request has at most 16 MiB, one for `fetch-and-lock` or `extend-lock` 256 KiB, one for `retries` 1 KiB, and a deployment at most 100 files with 1,000 executable processes. Its headers have to arrive within 30 seconds, and its body, and an answer on its way to the client, may take 30 seconds and one more for every 64 KiB.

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
| Requests that wait for external tasks | 16 |
| Connections | 32, and up to 1 for each answer of a deployment until it is received |

With two cores, that is about 650 MiB. Plan 1 GiB, and 64 MiB more for each further core. In normal use, the server needs far less.

## Upgrades

Nodes of two consecutive minor versions work together on one database, so you can update one node after the other.

- **The first new node changes the tables** when it starts, or `agata migrate` of the new version does it before. Older nodes go on.
- **Older nodes can also start again** after that, for example on another machine. They change no tables and log one warning: `a newer version of Agata has migrated the database`. Versions from before this rule stop with `was previously applied but is missing` instead, so do not restart them during an upgrade. With `auto_migrate = false`, a node checks nothing and logs no warning.
- **If a node stops** with `was previously applied but is missing` or `is older than the latest applied migration`, another line of versions has changed the database. Use a version that has all migrations of both.
- **Deploy models with new elements only when all nodes are new.** A node leaves alone what needs a later version, and answers `503 node-cannot-run`.
- **A large table `variable`** takes long to get its new index `variable_value`, and commands wait meanwhile; after 30 seconds they fail. Make it before the upgrade, while the old version runs:

  ```sql
  CREATE INDEX CONCURRENTLY IF NOT EXISTS variable_value
      ON variable (jsonb_hash_extended(value, hashtextextended(name, 0)))
      WHERE scope_id = process_instance_id AND json_size <= 256;
  SELECT indisvalid FROM pg_index WHERE indexrelid = 'variable_value'::regclass;
  ```

  If the last statement says `f`, making it has failed: `DROP INDEX variable_value` and do it again. The upgrade does not notice this.
- **After a new major version of PostgreSQL,** build this index again before the nodes start: `REINDEX INDEX variable_value`. Messages find process instances by their variables with it, and it uses a function whose results PostgreSQL does not promise to keep.
- **Rolling back** means starting the version before again. The tables stay as they are, because migrations only move forward. Instances, jobs and external tasks that need the new version wait until a node of it runs again.
- **Do not skip a minor version, and do not go back by more than one.** A later version can remove what an older one needs. A node does not find this out: it starts with the same warning, and its requests can fail.
