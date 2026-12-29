# ADR-0073: Expressions in the names of user tasks

- **Status:** Accepted (points 1 and 2 decided by the project owner on 2026-12-25; the others decided during the implementation, reported to the owner on 2026-12-29)
- **Date:** 2026-12-29
- **Source:** Issue #99; ENG-5, ENG-12, DEP-5, API-2. Replaces point 2 of ADR-0062 for names. Compared with Camunda 7.24.0

## Context

Camunda 7 evaluates expressions in the name of a user task, such as `Approve ${orderId}`, and people find their tasks by it. Agata showed the text of the model. ADR-0062 asked for rules for errors and limits first.

## Decision

1. **Expressions in the `name` of a user task are evaluated when the task is created.**
2. **A name never stops a process.** If it fails, the task keeps the name as it is written in the model, and there is a warning.
3. **Which names:** those with a leading `=` (FEEL) or with `${` or `#{` (JUEL), as in value fields (ADR-0023). FEEL gives the warning `ambiguous-feel-prefix`, because Camunda 7 shows such a name as it is. All other names cost nothing.
4. **At deployment:**
   - If the text after a leading `=` is no valid FEEL, such as in `=== Review ===` or `=> Approve`, the name is plain text, with a warning that says so, also with `strict_expressions`. The same holds for a name in FEEL or JUEL that is above a limit for one expression. Such a definition has no expression in the name and keeps its format (point 11).
   - A syntax error in JUEL is an error, because Camunda 7 refuses such a model, too (confirmed by the comparison).
   - JUEL without a translation is a warning, or an error with `strict_expressions`. Without the option, the task has the name of the model.
   - The limit for all expressions of a deployment together stays an error: nothing after it is checked.
5. **Once:** after the inputs of the task, in its scope, and behind an `asyncBefore`. Later changes of variables do not change the name, as in Camunda 7.
6. **Result:** a value that is no text is written as by the function `string`. `null` or a blank text means that the task has no name: `name` is in `not_set` (ADR-0061), and the UI shows the ID of the element. `null` that comes from a mistake is a failure, with the rules of ADR-0061 point 3.
7. **Length:** at most 1 KiB, as in the lists. A longer name is cut and ends with `…`. All characters are allowed, as in names of the model, but a NUL becomes a space, because PostgreSQL cannot store it.
8. **Limits:** the names of one command have their own steps, a tenth of `max_command_steps`, and may write a sixteenth of `max_written`, both in addition to these limits. When this is used up, further names fail as in point 2. The limits for one expression apply as well.
9. **The warning** is in the history (`hist_warning`, source `field`, name `name`), as for other fields. Its first message says why the name of the model is used, followed by the warnings of the expression. It has no values. Warnings about names share the limit of 1,000 stored warnings per command with all others (ADR-0070).
10. **Storage:** `user_task.name`, a column that existed but was never written, has the evaluated name. `NULL` means the name of the model, or none if `not_set` has `name`. No migration is needed.
11. **Stored definitions** with such a name have format 3 (ADR-0063). All others keep their format. A definition that was deployed before keeps its name as text until it is deployed again.

Not part of this:
- `documentation` of a user task. Agata neither keeps nor shows it, so there is nothing to evaluate yet.
- Names of other elements. They are not evaluated in Agata.

## Consequences

- Models with such names show people the same as in Camunda 7.
- **Rolling upgrade:** rows of older nodes have no name of their own and show the name of the model, as before. An older node cannot use a definition of format 3: it answers `503`, leaves its jobs to others, and shows its tasks without a name. So deploy such models after all nodes are updated.
- A list needs no definition for tasks with an evaluated name.
- **Deviation:** in Camunda 7, a name that fails stops the process, and so does a result that is no text, such as `${amount}` with a number.
- **Deviation:** Camunda 7 keeps a blank name. In a list, nobody can tell such tasks apart.
- **Deviation:** a name that starts with `=` and is valid FEEL by chance, such as `= 5`, shows its result and not its text. Deployment warns with `ambiguous-feel-prefix`. The name `="= 5"` shows `= 5`.
- **Not covered by point 2:** names need memory while a command is written, and count towards the memory that one command may take. A command that is only just below this limit without its names can be above it with them, and then fails. With the default limits, names add at most 4 MiB of text to a command.
- Names can have personal data from now on. `Debug` output hides them.

## Alternatives considered

- **Take the steps of names from the budget of the command:** a costly name would then stop the process at the next condition, against point 2.
- **No limit for names of their own:** work without a limit for each task.
- **The text of the model for `null`:** people would read `${title}`, and could not tell it from a mistake.
- **The text of the model if the name is too long:** its beginning says more.
- **Evaluate the name when somebody reads the task:** it would change with the variables, and cost work for each entry of a list.
- **Evaluate names of definitions that were deployed before:** an update must not change deployed processes (ADR-0063).
- **Refuse a model whose name starts with `=` but is no FEEL,** as for other fields: such names work in Camunda 7, and headings such as `=== Review ===` are meant for people.
