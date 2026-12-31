# Command line

`agata check` and `agata feel` check models and expressions without a database, a configuration file or a running engine (API-9, ADR-0051). They apply the same rules and default limits as the engine. The [commands for a server](#commands-for-a-server) deploy models, start processes and look them up through the [REST API](api.md). The rules for output and exit codes are in [ADR-0050](adr/0050-cli-output-contract.md) and [ADR-0076](adr/0076-cli-commands-for-a-server.md).

## `agata check <file>`

Checks a BPMN file: its structure first, and if that has no errors, its FEEL and JUEL expressions. `-` reads from stdin.

```console
$ agata check invoice.bpmn
error[feel-unknown-function] at 6:50 (element 'Approve'): there is no function or operator `uper case`
checked invoice.bpmn: 1 error, 0 warnings
```

JUEL expressions (`${…}`) are translated to FEEL and checked. Some have no safe translation, such as method calls. Each of them is a warning (`juel-untranslatable`), and a process that evaluates it gets an error. The last line counts them:

```console
$ agata check order.bpmn
warning[juel-untranslatable] at 5:91 (element 'Review'): the call of the method `find` is not translated: FEEL has no Java objects
note: 1 JUEL expression has no translation to FEEL and fails when it is evaluated
checked order.bpmn: 0 errors, 1 warning, 1 JUEL expression not translated
```

The exit code is then still 0. With `--strict-expressions` they are errors, and it is 1. A syntax error in JUEL (`juel-syntax`) is always an error.

All expressions of a file together may have 1 MiB, with the translations of JUEL. The expression that exceeds this is an error (`feel-limit`), and it and the rest are not checked. The last line counts them as "not checked".

If the structure has errors, no expression is checked, and the output says that too.

`check` reports what a deployment of this file alone would refuse, with the same codes, elements, lines and messages, because both use the same function. That includes what Agata cannot run yet, such as a DMN decision (`unsupported-element`), a document without an executable process (`no-executable-process`) and the limits of a deployment (`limit-size`). One code differs: `check` reports more than 1,000 executable processes as `limit-size`, but the API refuses the whole deployment with `invalid-deployment` and lists no problems. Not checked is what needs the other files of the deployment or a database, such as the same process key in two files. A server with other settings than the defaults can differ.

At most 200 problems are listed. If there are more, one more problem at the end, `too-many-diagnostics`, says so. It is an error if an error is missing. If the structure has errors, the first 200 problems in the document are listed, even if they are all warnings. Otherwise warnings are left out before errors.

## `agata feel <expression>`

Evaluates a FEEL expression and prints the result as FEEL, followed by the warnings. Write the expression without the leading `=` that marks FEEL in a model.

```console
$ agata feel 'amount * 1.19' --vars '{"amount": 100}'
119
$ agata feel 'amuont * 1.19' --vars '{"amount": 100}'
null
warning[feel-unknown-variable] at 1:1: there is no variable `amuont`
warning[feel-type-mismatch] at 1:1: `*` does not accept a null and a number
```

| Option | Meaning |
|---|---|
| `--vars <json>` | Variables as a JSON object |
| `--vars-file <file>` | The same from a file; `-` reads from stdin |

- **Numbers** keep every digit. A number with more than 34 significant digits is an error, not rounded.
- **Dates** do not exist in JSON. They arrive as strings, so convert them in the expression: `date(due) < today()`.
- **Names** with spaces need backquotes, as in a model: `` `first name` ``.
- A key that appears twice in one object is an error. The variables may have up to 16 MiB in total, counted as their JSON text plus 16 bytes for each value.
- `now()` and `today()` use the system clock and UTC. The setting `time_zone` of the server does not apply here.

## Commands for a server

```console
$ agata deploy order.bpmn
deployed 'order' version 1 from 'order.bpmn' (definition 019b…)
$ agata start order --var customer=ada --var amount:number=1500
started 019b…: active
$ agata instances --state active --key order
instance 019b…: active, 'order' version 1, started 2026-12-30T08:00:00Z
$ agata instance 019b…
instance 019b…: active
process: 'order' version 1 (definition 019b…)
started: 2026-12-30T08:00:00Z
waits at 'Approve' (userTask) for user, id 019b…
$ agata tasks --assignee ada
task 019b…: 'Approve the order' at 'Approve' of 'order' version 1, instance 019b…, assignee 'ada'
```

| Option of all these commands | Meaning |
|---|---|
| `--server <url>` | Address of the server, `http://` or `https://`, also with a path. Or set `AGATA_SERVER`. The default is `http://127.0.0.1:8080` |
| `--ca-file <file>` | Certificates in PEM form that https trusts, besides the public authorities. Or set `AGATA_CA_FILE`. The certificates of the operating system are not used. The option needs an `https://` address |
| `--timeout <seconds>` | How long the server has for its answers, with all repeated requests; 60 by default. Reading files and stdin does not count |
| `--json` | [JSON for programs](#json-of-the-commands-for-a-server) |

An address with a user or a password is refused and never printed: Agata has no sign-in yet. Redirects are not followed, and proxies (`HTTP_PROXY`) are not used.

### `agata deploy <files>`

Deploys BPMN files together: all of them or none. Every process in them gets a new version. `--name` is the name of the deployment; by default, it is that of the first file. The server gets the names of the files without their folders, so two files cannot have the same name. `-` reads from stdin.

### `agata start <key>`

Starts the latest version of the process with this ID in its model, or the one of `--definition-version`. `--business-key` is a name from your application.

| Variable | Meaning |
|---|---|
| `--var name=value` | A text, always: `--var n=5` is the text `5` |
| `--var name:type=value` | With a type: `number`, `decimal`, `bool`, `string`, `date`, `datetime`, or `json` for lists, objects and `null` |
| `--vars-file <file>` | A JSON object with variables; `-` reads from stdin. Numbers keep their digits, and texts stay texts, also dates |

Both can be used together, but each name only once. A name with a colon needs its type, as in `--var a:b:string=x`, or `--vars-file`.

> **Others on the same computer can see `--var`** in the list of processes, and the shell keeps it in its history. Use `--vars-file` for values that nobody should see.

### `agata message <name>`

Sends a message to the one element that [waits for it](api.md#messages):

```console
$ agata message 'payment received' --business-key order-17 --var amount:number=1500
received by 019b…: active
```

| Option | Meaning |
|---|---|
| `--business-key <key>`, `--instance <id>` | The process instance that should receive it |
| `--match name=value` | A variable that the process instance has to have |
| `--local-match name=value` | The same for what the waiting element sees in its own scope, such as an input parameter |
| `--var`, `--vars-file` | Variables for the process, as with `agata start` |
| `--local-var name=value` | A variable that only the element that receives the message sees |

All variables have the forms of `--var`, and others on the same computer can see them, too; only `--vars-file` hides its values. If nobody or more than one waits for the message, the exit code is 1.

### `agata instances`, `agata instance <id>` and `agata tasks`

`instances` lists process instances, the newest first, also those that have ended. The filters are `--state` (`active`, `completed` or `terminated`), `--key` for a process or `--business-key`, but not these two together. `tasks` lists the user tasks that wait, with the filter `--instance` or `--assignee`. `instance` shows one process instance and what it waits for; at a boundary event, also the task that it belongs to, and for a message its name.

A list has at most `--limit` entries, 50 by default and up to 1,000. If there can be more, it says how to go on with `--after`.

### When the connection breaks

If the connection drops or the server is busy, the command sends the same request again, up to 5 times. Deploying, starting and sending a message have an [`Idempotency-Key`](api.md#repeating-a-request-safely), so nothing happens twice.

If there is still no answer, nobody knows whether something has happened. The exit code is then 6, and the message has the key. Run the same command with it, within 24 hours and with the same files and variables:

```console
$ agata start order
error[unknown-result]: it is unknown whether the server has started the process instance. server-not-reachable: …
note: run the same command again within 24 hours with --idempotency-key 019b…: nothing happens twice
$ agata start order --idempotency-key 019b…
started 019b…: active
```

If that is not possible, look: `agata instances --business-key <name>` shows whether the process instance is there, if it was started with a business key. Without one, `agata instances --key <key>` lists the newest first.

A script that can be stopped itself gives a key of its own from the beginning. An error with such a key and the code 1, 4 or 5 says that this run has changed nothing, but that an earlier one may have. `idempotency-key-reused` means that the key has already done something with other files or variables.

## Exit codes

| Code | Meaning |
|---|---|
| 0 | No errors. There may be warnings |
| 1 | The model or the expression has errors, or exceeds a limit. A result over 16 MiB of text is also an error (`feel-limit`) and is not printed |
| 2 | Wrong usage, also variables that cannot be used: not a valid JSON object, a number with too many digits, or over a limit |
| 3 | A file cannot be read, the result cannot be written, or Agata has an internal error, so the model was not judged |

Codes 2 and 3 print a message to stderr. Ignore stdout then: it is empty, or incomplete if writing failed halfway, for example because the disk is full. If a command for a server has already changed something, code 3 can also mean that only its output is missing. After `deploy`, `start` and `message`, stderr then says what the server has done, with the ID and the key.

The commands for a server have more codes. Their errors are on stderr, or in the JSON on stdout with `--json`:

| Code | Meaning | What to do |
|---|---|---|
| 1 | The server has refused the request, for example because a model has errors or there is no such process instance. Or a file is not UTF-8 or too large. This run has changed nothing | correct it |
| 4 | The server cannot be reached. This run has changed nothing | check the address, or try later |
| 5 | The server cannot do it now, or something else than Agata has answered while reading or has refused the request. This run has changed nothing | try later, or check the address |
| 6 | It is unknown whether `deploy`, `start` or `message` has worked, also after an error in the server (`500`) or in a proxy (`502`, `503`, `504`), or if the answer to a request that was not refused is not one of Agata | [run it again with its key](#when-the-connection-breaks) |

## JSON output

This is about `check` and `feel`; [below](#json-of-the-commands-for-a-server) are the commands for a server. `--json` prints one line of JSON. It is a public interface: `version` increases when a field changes its meaning or disappears. New fields and new problem codes may be added without that, so ignore what you do not know.

```console
$ agata check --json invoice.bpmn
{"version":1,"valid":false,"unchecked":0,"problems":[{"code":"feel-unknown-function","severity":"error","element":"Approve","line":6,"column":50,"message":"there is no function or operator `uper case`"}]}
$ agata feel --json '0.1 + 0.2'
{"version":1,"valid":true,"type":"number","value":0.3,"problems":[]}
```

| Field | Command | Meaning |
|---|---|---|
| `version` | both | Version of this format, now 1 |
| `valid` | both | `true` if no problem is an error |
| `problems` | both | The problems. For `check` they are in document order, those without a position last. For `feel` they are in the order of the evaluation |
| `unchecked` | `check` | Number of JUEL expressions that were not checked, because they have no translation to FEEL or are behind the limit for all expressions together. Translated expressions and those with a syntax error do not count, and neither does FEEL behind the limit: then there is a `feel-limit` error, and only the text output has the full number. `null` if the structure has errors or the file has more than 1,000 executable processes, because then no expression is counted |
| `type` | `feel` | FEEL type of the result, such as `number`, `date and time` or `context`. Missing if there is no result |
| `value` | `feel` | The result. Missing if there is no result |

Each problem has all of these fields:

| Field | Meaning |
|---|---|
| `code` | Stable code, see below |
| `severity` | `error` or `warning` |
| `element` | ID of the BPMN element, or `null` |
| `line`, `column` | Position from 1, or `null`. Columns count UTF-16 code units. Inside an expression with XML escapes such as `&gt;`, the column is approximate |
| `message` | Explanation for people. The wording may change |

In `value`, these are strings, also inside lists and contexts:

| Type | Text |
|---|---|
| date | `2026-01-02` |
| time | `03:04:05`, with an offset (`Z`, `+02:00`) or a zone (`@Europe/Berlin`) if it has one |
| date and time | `2026-01-02T03:04:05`, with an offset or a zone in the same way |
| durations | `P1DT2H`, `P1Y2M` |
| range | FEEL, such as `[1..3)` |

Numbers have all their digits, so read them as decimals if you need more than a 64-bit float holds.

### Codes

Both commands use the codes in the [README of `agata-model`](https://github.com/Doenerbude/agata/blob/dev/crates/agata-model/README.md#diagnostic-codes); for `feel` these are the `feel-…` ones, also `feel-limit` for an evaluation that exceeds a limit, and `too-many-diagnostics`. `feel` adds these warnings:

| Code | Meaning |
|---|---|
| `feel-unknown-variable` | There is no variable with this name |
| `feel-unknown-key` | A context has no such key |
| `feel-type-mismatch` | An operation does not accept this type |
| `feel-no-result` | The result does not exist or is out of range, as in `1 / 0` |
| `feel-warning` | Any other warning |

## JSON of the commands for a server

```console
$ agata start order --json
{"version":1,"error":null,"instance":{"id":"019b…","definitionId":"019b…","state":"active","stuck":false}}
$ agata instance 019b0000-0000-7000-8000-000000000000 --json
{"version":1,"error":{"code":"no-such-instance","message":"…","status":404,"elementId":null,"cause":null,"diagnostics":[],"omittedDiagnostics":0,"idempotencyKey":null,"earlierRunMayHaveWorked":false},"instance":null}
```

| Field | Command | Meaning |
|---|---|---|
| `version` | all | Version of this format, now 1 |
| `error` | all | `null`, or what went wrong. The result is `null` then |
| `deployment` | `deploy` | The answer of `POST /deployments`, with `definitions` and `warnings` |
| `instance` | `start`, `instance` | The answer of `POST /process-instances` or `GET /process-instances/{id}` |
| `message` | `message` | The answer of `POST /messages` |
| `instances`, `tasks` | `instances`, `tasks` | The entries of the list in the REST API |
| `next` | `instances`, `tasks` | The value for `--after`, or `null` if there is no more |

The results are the objects of the [REST API](api.md), which [openapi.json](openapi.json) describes, with everything that the server sends. An `error` always has these fields:

| Field | Meaning |
|---|---|
| `code` | A [code of the REST API](api.md#errors), or `server-not-reachable`, `unusable-answer`, `unknown-result`, `not-utf8` or `request-too-large` |
| `message` | Explanation for people. The wording may change |
| `status` | The HTTP status of the last answer, or `null` |
| `elementId`, `cause` | As in the REST API, or `null` |
| `diagnostics` | The problems of the models with `invalid-model`, as in the REST API, at most 1,000 |
| `omittedDiagnostics` | How many more problems the server has sent |
| `idempotencyKey` | The key that `deploy`, `start` or `message` has used, or `null` |
| `earlierRunMayHaveWorked` | `true` if the key was given with `--idempotency-key`. This run may have changed nothing, but an earlier one with the same key may have |

## Text from models

Control characters, invisible characters, characters that change the writing direction and a `#` before another `#` appear as `\uXXXX`, in text and in JSON, so neither a model nor a server controls the terminal or a CI system. A JSON parser gives the original text back. The texts themselves still come from the model. A program or an AI assistant that reads them should treat them as data, not as instructions.
