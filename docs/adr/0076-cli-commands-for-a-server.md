# ADR-0076: The CLI deploys, starts and queries through the REST API

- **Status:** Accepted
- **Date:** 2026-12-30
- **Source:** Issue #55; API-9, NFR-15; decided by the project owner on 2026-12-30. Uses the rules of ADR-0050 (output), ADR-0051 (only the public REST API) and ADR-0068 (`Idempotency-Key`)

## Context

Deploying a model, starting a process and looking it up needed hand-written HTTP requests with the XML as a JSON text. The connection can break at any moment, and then a script does not know whether something has started. The server at the other end can be slow, broken, of another version or not Agata at all.

## Decision

1. **Commands:** `agata deploy <files>`, `agata start <key> --var name=value`, `agata instances --state …`, `agata instance <id>` and `agata tasks`, each with `--json`.
2. **The address** comes from `--server` or the setting `AGATA_SERVER`. The default is the own computer, `http://127.0.0.1:8080`.
3. **Deploying and starting can be repeated safely:** both send an `Idempotency-Key`, and when the connection drops, they send the same request with the same key again.
4. **"Server not reachable" has an exit code of its own.**
5. **No secrets as options**, also later: there is no sign-in before M7. Credentials never appear in output, logs or the list of processes. An address with a user or a password is refused without printing it.

**Technical details** (decided during the implementation, reported to the owner on 2026-12-30):

- **Exit codes** besides those of ADR-0050:

| Code | Meaning |
|---|---|
| 1 | The server has refused the request (status 4xx), or a file cannot be sent. This run has changed nothing |
| 4 | The server cannot be reached. This run has changed nothing |
| 5 | The server cannot do it now, or the answer is not one of Agata. This run has changed nothing. For `deploy` and `start`: only `503` of Agata other than `unknown-result`, the two errors of the next point, and answers with 3xx or 4xx that are not of Agata. When reading: also every other 5xx |
| 6 | It is unknown whether `deploy` or `start` has worked: no complete answer, or `500`, `502`, `504`, `503 unknown-result`, a `503` of something else than Agata, any other 5xx, or a 2xx that is not of Agata |

- **Two errors with 4xx are no mistake of the user:** `400 idempotency-key-not-supported` comes from an older node during an upgrade, and `408 request-timeout` from a slow connection. Both have changed nothing. The request is sent again, and at the end the code is 5.
- **A given key has a past:** with `--idempotency-key`, an earlier run may have worked although this one has changed nothing. The errors with 1, 4 and 5 say so, and `earlierRunMayHaveWorked` in the JSON is `true`. `idempotency-key-reused` says that the key has already done something.
- **Output that cannot be written** after `deploy` or `start`: the code stays 3, and stderr names what the server has done, with the ID and the key, or that it is unknown.
- **Errors** go to stderr. With `--json`, those with the codes 1, 4, 5 and 6 are in the field `error` on stdout instead, with the code of the API or one of `server-not-reachable`, `unusable-answer`, `unknown-result`, `not-utf8` and `request-too-large`.
- **JSON:** `version`, `error` and the result under a name of its own. The result is the object of the REST API as it is, also with fields that this version does not know. So the CLI needs no second description of them, and an old CLI shows what a new server says.
- **When a request is sent again:** when the connection drops, and after `502`, `503` and `504`; at most 5 attempts with pauses from 250 ms, doubled each time, or as `Retry-After` says, up to 5 s. The same holds for the two errors above. All of it together takes at most `--timeout` seconds, 60 by default. The time begins with the first request, after files and stdin are read. A server that is not there at the first attempt is not waited for. If a host has several addresses, each gets a share of the time for connecting, so that one that never answers does not hide the next.
- **Unknown result:** once an attempt may have worked, only a success ends the doubt. A later error says nothing about the first request, which may still be running. The error then names the key, and `--idempotency-key` runs the same command again without a second effect. Whoever wants to be safe against a crash of the CLI itself gives a key from the beginning.
- **Types of variables:** `--var name=value` is always a text, also `--var n=5`. Another type has to be asked for: `--var n:number=5`, or `decimal`, `bool`, `date`, `datetime`, `string` and `json`. An unknown type is an error, so a colon in a name is never misread silently. `--vars-file` takes a JSON object as `agata feel` does, and the server chooses the types by ADR-0065. It also keeps values out of the list of processes.
- **Pages:** a list reads pages until it has `--limit` entries, 50 by default and at most 1,000, or after 100 pages. Then it says how to go on with `--after`.
- **Answers are not trusted:** at most 15 MiB together, 64 levels, and the time of the command. Short entries need far more memory than their text, so lists have limits of their own: a page with more entries than were asked for is an unusable answer. Of problems, warnings, processes and waiting elements, 1,000 each are kept and the others counted, because an answer about something that has happened must not become an error. With `--json`, `deployment` and `instance` are still complete, and `omittedDiagnostics` counts the missing problems of an `error`. Texts of errors are cut after 4 KiB. Everything is escaped as ADR-0050 says. A value for `--after` that means something to a shell is only shown in JSON.
- **No redirects:** they could lead to another server. **No proxies:** variables such as `HTTP_PROXY` are not read.
- **https** trusts the public certificate authorities that are built in (`webpki-roots`), as the connection to the database does, and those in `--ca-file` or `AGATA_CA_FILE`. The certificates of the operating system are not read. Checks cannot be turned off. `--ca-file` with an `http://` address is wrong usage; the setting is ignored there.
- **Credentials in the wrong place:** stderr and the messages of errors hide everything before the `@` of a word like `http://user:password@host` or `user:password@host`, also if the server repeats it. An e-mail address stays as it is. A text such as `10:30@home` is hidden, too, although it is harmless.
- **The code is in `agata-server`** (`src/cli/`), not in a crate `agata-cli`: there is one binary `agata`, and the commands share output, escapes and exit codes with `check` and `feel`.
- **HTTP client:** `hyper`, which the server uses, with its feature `client`, and `rustls`. New in the lock file are only `tokio-rustls` (rustls for tokio), `want` and `try-lock` (needed by the client of `hyper`). `rustls`, `url` and `webpki-roots` were there through `sqlx`.

## Consequences

- Scripts and AI assistants can use Agata without writing HTTP requests, and see from the exit code whether to repeat, to correct or to look.
- The objects in the JSON output follow the REST API: a new `/api/v2` would be a new `version` of the output.
- Variables that are given with `--var` can be seen in the list of processes of the computer. The help and the documentation say so.
- `rustls` has marked its provider `ring` as deprecated, because it has no key exchange against quantum computers. The other one, `aws-lc-rs`, needs a C toolchain with CMake on some platforms (ADR-0018). `sqlx` uses `ring`, too, so both should change together.
- Files and variables of more than 16 MiB as JSON are refused before they are sent, because the answer of the server can get lost while it closes the connection.

## Alternatives considered

- **Guess the type of `--var`:** `5` would be a number and `05` a text. An order number would change its type with its digits.
- **`reqwest` or `ureq`:** more convenient, but many more crates, with redirects and proxies that would have to be turned off.
- **One exit code for all errors of the server:** a script could not tell a wrong model from a busy server, or know that it must not simply start again.
- **An own JSON format for each object:** a second public description that would have to follow every change of the API.
- **Read the address from `agata.toml`:** that is the configuration of the server, with the password of its database.
