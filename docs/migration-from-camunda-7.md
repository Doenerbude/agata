# Moving from Camunda 7

Agata runs process models and external-task workers in the way of Camunda 7. This page lists where a model that works in Camunda 7.24.0 behaves differently in Agata, why, and what you can do. It grows with Agata.

> **State of this page.** The behavior of Camunda 7 described here was read in its source code. A comparison that runs the same processes in both engines exists (see [below](#how-the-list-is-checked)), but has not been run against Camunda 7 yet, so there can be differences that are not listed. The behavior of Agata is tested.

`agata check` finds elements and expressions of a model that Agata does not support yet, see [cli.md](cli.md). Agata does not have the REST API of Camunda 7 yet, so workers use [its own](api.md).

## Differences

### A parallel join waits for every path

**Camunda 7** counts: a join with three incoming flows continues after three tokens, also if two of them came over the same flow. **Agata** waits until each flow has delivered one, as BPMN defines it.

*Why:* otherwise the process can continue while a parallel path, such as an approval, is not finished.

*What to do:* look for joins behind a loop, or behind paths that come together without a join of their own. If the process relied on the count, it now waits at the join; the instance shows which flows are missing. Join the paths with a parallel gateway first. ([ADR-0057](adr/0057-parallel-join-per-path.md))

### Text is not converted in conditions

**Camunda 7** converts text: `${amount > 1}` works if `amount` is the text `"5"`, and `${ok == true}` if `ok` is the text `"true"`. In **Agata** this is an error, and the process does not go on.

*Why:* the conversion hides a wrong type until a text cannot be converted. An error at the condition says where it is.

*What to do:* send numbers and booleans with their type. ([ADR-0053](adr/0053-juel-mode-for-null.md))

### Dividing by zero is an error

**Camunda 7** calculates with infinity, so `${amount / 0 > 1}` is true. In **Agata** it is an error.

*Why:* a path that depends on a division by zero is hardly ever meant.

*What to do:* check the divisor first: `${count != 0 && amount / count > 1}`. ([ADR-0053](adr/0053-juel-mode-for-null.md))

### Java methods in expressions

**Camunda 7** can call methods and beans, such as `${name.startsWith('x')}`. **Agata** has no Java. Deployment warns with `juel-untranslatable`, and evaluating the expression is an error.

*Why:* Agata runs without Java, and does not guess what a method does.

*What to do:* write the expression in FEEL, with a leading `=`: `=starts with(name, "x")`. For a bean, use an external task. ([ADR-0039](adr/0039-juel-to-feel-translation.md))

### Calculations use decimal numbers

**Camunda 7** calculates with binary floating-point numbers: `${0.1 + 0.2 == 0.3}` is false, and `${price * 1.1 > 110}` is true for a price of 100. **Agata** uses decimal numbers with 34 digits, so the first is true and the second is false.

*Why:* these are the results that people expect, above all for money.

*What to do:* check conditions that compare a calculated number with a limit. A result that has no end in decimals is still rounded: `1 / 3 * 3` is not 1. ([ADR-0034](adr/0034-feel-numbers-decimal128.md), [ADR-0053](adr/0053-juel-mode-for-null.md))

### Whole numbers in text have no decimal point

`Order ${number}` with a `Double` of 5 is `Order 5.0` in **Camunda 7** and `Order 5` in **Agata**. Deployment warns with `juel-text-format`.

*Why:* Agata has one kind of number, in which 5 and 5.0 are equal.

*What to do:* check texts that other systems read, such as keys built from numbers. Dates in text look different, too. ([ADR-0039](adr/0039-juel-to-feel-translation.md))

### Names of user tasks are plain text

**Camunda 7** evaluates expressions in the name of a user task. **Agata** shows `Approve ${orderId}` as it is written in the model.

*Why:* this is not final. Evaluating names needs rules for errors and limits first, so that a name cannot stop a process.

*What to do:* use a fixed name, and show the variable next to it. ([ADR-0062](adr/0062-process-task-priority-and-names.md))

### An external task can have no priority

If the priority of an external task is an expression that gives `null`, **Camunda 7** reports an error. **Agata** uses the priority of the process, or 0.

*Why:* user tasks treat an empty priority as "not set" in both engines, so both kinds of tasks follow one rule.

*What to do:* nothing. ([ADR-0061](adr/0061-null-in-task-fields.md), [ADR-0062](adr/0062-process-task-priority-and-names.md))

## How the list is checked

`scripts/compare-camunda.sh` runs the same small processes in Camunda 7.24.0 and in Agata, with the same variables and the same work, over their REST APIs. It compares which elements ran and how they ended, the variables, the state of the instance, what users and workers get, and which requests are refused. It fails if there is a difference that this page does not explain, and also if an explained one no longer occurs.

It needs Docker, a PostgreSQL database only for tests, and an image with Camunda 7.24.0 that serves `/engine-rest` on port 8080. Camunda no longer publishes one, so you have to name yours:

```sh
export AGATA_TEST_DATABASE_URL=postgres://agata:agata@localhost:5432/agata_test
AGATA_COMPARE_IMAGE=<your image> scripts/compare-camunda.sh
```

"Camunda" belongs to its owner. Agata is an independent project.
