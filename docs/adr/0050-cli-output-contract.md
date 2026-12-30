# ADR-0050: The output of the CLI is a contract

- **Status:** Accepted
- **Date:** 2026-12-22
- **Source:** Issue #54; ADR-0051 point 4; requirements API-9, NFR-15

## Context

Scripts, CI and AI assistants read the output of `agata check` and `agata feel`, and later commands (#55) will follow them. ADR-0051 asks for JSON with stable codes. It leaves open what the exit codes mean, how the format may change, and what happens to text that comes from a model.

## Decision

1. **Exit codes:** 0 no errors, 1 errors in the input that was checked, 2 wrong usage, 3 input that cannot be read or output that cannot be written. Codes 2 and 3 explain the failure on stderr, and stdout has to be ignored. Exceeding a limit is an error in the input (1), except for variables, which are part of the usage (2).

   **Note (2026-12-30, #178; decided during the implementation, reported to the owner on 2026-12-30):** 3 is also the code for a mistake in Agata itself, for example a compiled model that cannot be stored. The input was not judged then, so 1 would be wrong. The message on stderr starts with `error: internal error`.
   **Note (2026-12-30, #55, ADR-0076):** the commands for a server add 4 (server not reachable), 5 (the server cannot do it, or its answer is unusable) and 6 (unknown whether the change has happened). 1 also means that the server has refused the request. Their errors with the codes 1, 4, 5 and 6 are on stderr, or with `--json` in the field `error` on stdout.
2. **Version:** the JSON has a `version`. It increases when a field disappears or changes its meaning. New fields and new codes may come at any time, and readers ignore what they do not know. Codes are never renamed. The wording of messages and the text output are not part of the contract.
3. **`null` or missing:** a field that belongs to the command is always there, and `null` means that it is unknown or does not apply. Only `type` and `value` are missing when there is no result, because `null` is a FEEL value.
4. **Escapes:** control, invisible and bidirectional characters, and a `#` before another `#`, are written as `\uXXXX`, in text and in JSON. No line starts with text from outside. So the output controls neither a terminal nor a CI system.
5. **All or nothing:** the output is limited to 16 MiB before escapes. A longer result is a `feel-limit` error, and no part of it is printed. Only a write that fails halfway, for example on a full disk, can leave a part behind; the exit code is then 3.

## Consequences

- JSON parsers undo the escapes, so programs get the original text.
- The commands of #55 use the same rules. Their exit codes for failures of the engine or the network are in ADR-0076.
- A result of more than 16 MiB cannot be printed, even if the evaluation stays within its limits.

## Alternatives considered

- **Only 0 and 1 as exit codes:** a script could not tell a bad model from a wrong path.
- **Raw text in JSON:** valid, but a terminal or CI log that shows the JSON would interpret it.
- **Write results directly to stdout:** needs less memory, but a limit would leave half a result behind.
