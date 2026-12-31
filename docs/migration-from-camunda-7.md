# Moving from Camunda 7

Agata runs process models and external-task workers in the way of Camunda 7. This page lists where a model that works in Camunda 7.24.0 behaves differently in Agata, why, and what you can do. It grows with Agata.

> **State of this page.** A comparison that runs the same processes in Camunda 7.24.0 and in Agata has confirmed at least one case of every section below. Statements about Camunda 7 that it has not confirmed are marked with *not compared*. It covers only what its small processes do, so there can be other differences, see [below](#how-the-list-is-checked).

`agata check` finds elements and expressions of a model that Agata does not support yet, see [cli.md](cli.md). Agata does not have the REST API of Camunda 7 yet, so workers use [its own](api.md).

## Differences

### A parallel join waits for every path

**Camunda 7** counts: a join with three incoming flows continues after three tokens, also if two of them came over the same flow. **Agata** waits until each flow has delivered one, as BPMN defines it.

*Why:* otherwise the process can continue while a parallel path, such as an approval, is not finished.

*What to do:* look for joins behind a loop, or behind paths that come together without a join of their own. If the process relied on the count, it now waits at the join; the instance shows which flows are missing. Join the paths with a parallel gateway first. ([ADR-0057](adr/0057-parallel-join-per-path.md))

### A parallel join is one entry in the history

**Camunda 7** writes one entry into the history for each path that arrives at a parallel join. **Agata** writes one for each time that the join continues. If a flow delivers twice, the second path has an entry of its own, because it waits for the next round.

*Why:* the history shows how often the process went on there, not how many paths came in, which the model already says.

*What to do:* nothing, unless a report counts the entries of joins. ([ADR-0070](adr/0070-history-before-m6.md))

### A canceled task does not set its output parameters

If an instance is canceled, or a terminate end event or a boundary event ends a task that still waits, **Camunda 7** evaluates the output parameters of that task and sets the variables. If such an output reads a variable that the worker would have set, the instance cannot be canceled, or the event cannot fire, in this way. **Agata** does not evaluate the outputs, and ends the task.

This is the default of Camunda 7. Its REST API can skip the outputs for one instance (`skipIoMappings`), and then both engines do the same. The setting `skipOutputMappingOnCanceledActivities` does so for the whole engine (*not compared*).

*Why:* the task has not been done, so its outputs would work with half of the data. With a boundary event, an output that fails would also stop the timer that should help.

*What to do:* do not rely on variables that only such an output sets. `agata check` warns if a task has output parameters and a boundary event that ends it. ([ADR-0058](adr/0058-variable-scopes-and-mappings.md), [ADR-0079](adr/0079-boundary-events-and-canceled-activities.md))

### A task field must not be blank

In both engines, an assignee, priority, date or form key that is `null` is not set. This includes a missing key or position in JUEL, such as `${order.assignee}` or `${people[0]}`; **Agata** also lists the field in `notSet` of the task and writes a warning to the history. So look there if a task has no assignee because of a typo in a key. If you rewrite such an expression in FEEL (`= order.assignee`), a missing key is an error, because there it is often a typo.

They differ for **a blank text**: **Camunda 7** keeps it as the assignee, the form key or the name of a candidate user or group. In **Agata**, it is an error. A blank priority or date is an error in both. An empty list of candidates in the model, such as `camunda:candidateGroups=""`, names nobody in both. **Agata** treats the other attributes in the same way if they are empty in the model, while Camunda 7 reads them as a blank text (*not compared*).

*Why:* a task with an empty assignee is easily missed by everybody.

*What to do:* send `null` instead of a blank text. In FEEL, also set optional keys to `null` instead of leaving them out. Candidates must not be `null` in either engine. ([ADR-0061](adr/0061-null-in-task-fields.md))

### An external task needs a topic

If the topic of an external task is an expression that gives `null`, **Camunda 7** creates a task without a topic. **Agata** reports an error.

*Why:* no worker could fetch such a task by its topic, so the process would wait without a sign.

*What to do:* make sure that the variable of the topic is set. ([ADR-0061](adr/0061-null-in-task-fields.md))

### Text is not converted in conditions and calculations

**Camunda 7** converts text: `${amount > 1}` works if `amount` is the text `"5"`, `${ok == true}` if `ok` is the text `"true"`, and `${price * 2}` in an input parameter if `price` is the text `"21"`. In **Agata** this is an error, and the process does not go on.

This also concerns constants in the model. The value of `<camunda:inputParameter name="limit">100</camunda:inputParameter>` is a text in both engines, so `${amount > limit}` and `${limit == 100}` work only in Camunda 7.

*Why:* the conversion hides a wrong type until a text cannot be converted. An error at the condition says where it is.

*What to do:* send numbers and booleans with their type. Write a constant number as an expression: `${100}` instead of `100`. Both work in both engines. ([ADR-0053](adr/0053-juel-mode-for-null.md))

### Dividing by zero is an error

**Camunda 7** calculates with infinity, so `${amount / 0 > 1}` is true for a positive amount and false for a negative one. In **Agata** it is an error. A divisor that is `null` counts as 0 in both.

*Why:* a path that depends on a division by zero is hardly ever meant.

*What to do:* check the divisor first: `${count > 0 && amount / count > 1}`. This also works in both engines if `count` is `null`, but it is only right for a divisor that is never negative. `count != 0` is not enough, because it is true for `null`. ([ADR-0053](adr/0053-juel-mode-for-null.md))

### Java methods in expressions

**Camunda 7** can call methods and beans, such as `${name.startsWith('x')}`. **Agata** has no Java. Deployment warns with `juel-untranslatable`, and evaluating the expression is an error.

*Why:* Agata runs without Java, and does not guess what a method does.

*What to do:* write the expression in FEEL, with a leading `=`: `=starts with(name, "x")`. This works only in Agata: Camunda 7 reads it as a text. For a bean, use an external task. ([ADR-0039](adr/0039-juel-to-feel-translation.md))

### Expressions that Agata does not translate

Agata translates the expressions of Camunda 7 to FEEL. Some work in **Camunda 7**, but not in **Agata**, where deployment warns with `juel-untranslatable` and evaluating them is an error:

| Expression | Example | What to write instead |
|---|---|---|
| sum of variables without a number | `${net + tax > 100}` | `${0 + net + tax > 100}`, works in both |
| remainder | `${a % 2 == 1}` | `=modulo(a, 2) = 1`, if `a` is never negative |
| position in a variable | `${list[i] == 'y'}` | `=list[i + 1] = "y"`, because FEEL counts from 1 |
| the execution | `${execution.processBusinessKey == null}` | a variable that has the value |
| functions other than `now()` | `${dateTime() != null}` | `now()`, works in both |

*Why:* the meaning would not be certain. In FEEL, `+` also joins texts, and a remainder has another sign for negative numbers.

*What to do:* see the table. The entries with a leading `=` are FEEL and work only in Agata. When you move an expression to FEEL, think of `null`: `${a > 5}` is false if `a` is `null`, in both engines, but the condition `=a > 5` is an error in Agata. `=a != null and a > 5` is false. ([ADR-0039](adr/0039-juel-to-feel-translation.md), [ADR-0053](adr/0053-juel-mode-for-null.md))

### Reading JSON variables

For a variable of the type `Json`, **Camunda 7** needs the methods of its JSON library, such as `${order.prop('amount').numberValue() > 100}`; `${order.amount > 100}` is an error. In **Agata**, it is the other way round.

*Why:* Agata has one kind of structured value, and reads all of them with the same short form.

*What to do:* write `${order.amount}`. In Camunda 7, this works with a Java object, such as a map that is sent as JSON, so expressions for those need no change. ([ADR-0065](adr/0065-variables-in-the-database-and-in-json.md))

### Calculations use decimal numbers

**Camunda 7** calculates with binary floating-point numbers: `${0.1 + 0.2 == 0.3}` is false, and `${price * 1.1 > 110}` is true for a price of 100. **Agata** uses decimal numbers with 34 digits, so the first is true and the second is false.

*Why:* these are the results that people expect, above all for money.

*What to do:* check conditions that compare a calculated number with a limit. A result that has no end in decimals is still rounded: `1 / 3 * 3` is not 1. ([ADR-0034](adr/0034-feel-numbers-decimal128.md), [ADR-0053](adr/0053-juel-mode-for-null.md))

### Whole numbers in text have no decimal point

`Order ${number}` with a `Double` of 5 is `Order 5.0` in **Camunda 7** and `Order 5` in **Agata**. Deployment warns with `juel-text-format`.

*Why:* Agata has one kind of number, in which 5 and 5.0 are equal.

*What to do:* check texts that other systems read, such as keys built from numbers. ([ADR-0039](adr/0039-juel-to-feel-translation.md))

### Dates in text have another form

`On ${date}` is `On Thu Dec 24 11:00:00 CET 2026` in **Camunda 7**, if its Java runs in the time zone of Berlin, and `On 2026-12-24T10:00:00Z` in **Agata**. Deployment warns with `juel-text-format`.

*Why:* the ISO form does not depend on the settings of a server, and other programs can read it.

*What to do:* check texts that other systems or people read. ([ADR-0039](adr/0039-juel-to-feel-translation.md))

### Dates of user tasks

- **Without an offset:** `2026-12-24T10:00:00` or `2026-12-24` as the due or follow-up date is in the time zone of the Java that runs **Camunda 7**. In **Agata**, it is in the zone of the setting `time_zone`, which is UTC by default.
- **Durations** such as `P3D`, `PT2H` or `P1M-3D` count from the creation of the task in both engines. `P1D` keeps the time of day when the clocks change, and `PT24H` does not. `P` without a number is "now" in **Camunda 7** (*not compared*) and an error in **Agata**. From February 29, `P1Y1M` leads to March 28 in **Camunda 7** and to March 29 in **Agata** (*not compared*).
- **Other forms:** both read offsets such as `+0100` and `+01`, and times without seconds. **Camunda 7** also reads weeks (`2026-W27`), months (`2026-12`) and hours (`2026-12-24T10`); the last two are *not compared*. In **Agata**, these are errors when the task starts, and deployment does not warn yet.
- **A time that does not exist,** because the clocks go forward, is an error in **Camunda 7**. **Agata** moves it forward, so 02:30 becomes 03:30.

*Why:* a date should not change its meaning with the computer that runs the process, so the zone is a setting. The forms that Agata does not read are rare, and easily a mistake.

*What to do:* **before you deploy your models,** set `time_zone = "Europe/Berlin"` in `agata.toml`, or `AGATA_TIME_ZONE`, to the zone of your Camunda 7 server, on every node. A process definition keeps the zone of its deployment. If you change the setting later, deploy the models again; instances that already run, and the dates of their tasks, stay as they are. Dates with an offset or `Z` do not need the setting. Write a day instead of a week or month. ([ADR-0047](adr/0047-typed-targets.md))

### A name of a user task never stops the process

Both engines fill in the expressions in the name of a user task, such as `Approve ${orderId}`, once, when the task is created. They differ if that does not work:

- **A name that fails,** for example because a variable does not exist, stops the process in **Camunda 7**. In **Agata**, the task has the name as it is written in the model, and the history has a warning with the reason. The same happens if Agata cannot translate the expression.
- **A result that is no text,** such as `${amount}` with a number, stops the process in **Camunda 7** as well. **Agata** writes it as text.
- **A blank name** is kept in **Camunda 7**. In **Agata**, the task then has no name, as in both engines if the result is `null`; `notSet` has `name`, and the web UI shows the ID of the element.
- **A name of more than 1 KiB** is cut in **Agata** and ends with `…`.
- **A name that starts with `=`** is shown as it is in **Camunda 7**. In **Agata**, it is FEEL if it is valid as such: `= a + 1` shows the result. Any other, such as `=== Review ===`, is shown as it is. Deployment warns in both cases.

*Why:* a name is there for people. A mistake in it is no reason to stop the work.

*What to do:* if deployment warns with `ambiguous-feel-prefix` about a name that is meant as text, rename it, or write it as a FEEL text: `="= 5"` shows `= 5`. If a task shows `${…}`, look for the mistake in its name. Processes that an earlier version of Agata has deployed show the text of the model until you deploy them again. ([ADR-0073](adr/0073-expressions-in-task-names.md))

### The documentation of a user task is not shown

**Camunda 7** gives the `documentation` of a user task to the people who work on it, as its description, and evaluates expressions in it. **Agata** does not show it.

*Why:* this is not final. Agata does not keep the documentation yet.

*What to do:* put what people need to know into a variable or into the form. ([ADR-0062](adr/0062-process-task-priority-and-names.md))

### Java delegates become external tasks

**Camunda 7** runs a service task with `camunda:expression`, `camunda:delegateExpression` or `camunda:class` itself, also a send task and a message throw or end event. **Agata** makes an external task of it that waits for a worker. The topic is the name of the class or of the bean, or the whole expression, such as `${a + 1}`. Deployment warns with `java-delegate-as-external-task`. `camunda:resultVariable` is ignored with the warning `ignored-extension`. The comparison covers only `camunda:expression`, because the other two need Java classes (*not compared*).

*Why:* Agata runs without Java. As an external task, the work can be done in any language.

*What to do:* if the task has a boundary event with a timer, see [timers at a task](#timers-at-a-task). Write a worker for the topic that sends the result as a variable with the name of the `resultVariable`. For a simple expression, an output parameter such as `<camunda:outputParameter name="b">${a + 1}</camunda:outputParameter>` on another task is enough. ([ADR-0025](adr/0025-java-delegate-topic-derivation.md))

### Listeners and form fields are ignored

**Agata** deploys models with the following, but ignores it. Deployment warns with `ignored-extension`.

- **Listeners** of executions and tasks. In **Camunda 7**, an execution listener with `${execution.setVariable('seen', true)}` sets the variable; in Agata, nobody does. Task listeners are *not compared*.
- **Form fields** (`camunda:formData`). People can complete the task in both engines. The fields themselves, with default values and checks, are *not compared*.

*Why:* Agata runs neither Java nor scripts. Forms are not supported yet.

*What to do:* look for the warning before you move a model. Replace a listener that sets variables with an output parameter, or with an input parameter if only this element needs the value. ([ADR-0024](adr/0024-unsupported-elements-and-extensions.md))

### Error definitions of external tasks are refused

**Camunda 7** raises a BPMN error if the expression of a `camunda:errorEventDefinition` is true when the worker completes the task, or reports a failure. If nothing catches the error, this path ends there (*not compared*). **Agata** does not deploy such a model: deployment and `agata check` report `unsupported-element`. Definitions that an earlier version of Agata has deployed, with a warning, stay and run as before: without the error.

*Why:* BPMN errors are not supported yet (planned: M5). If Agata ignored the definition, a failure would take another way than the model says.

*What to do:* remove the definition. Let the worker **complete** the task with a variable that says what happened, on every completion, and decide with an exclusive gateway after the task. Do not report a failure for it: that makes the task wait for a retry. ([ADR-0024](adr/0024-unsupported-elements-and-extensions.md))

### An external task can have no priority

If the priority of an external task is an expression that gives `null`, **Camunda 7** reports an error. **Agata** uses the priority of the process. If that one is `null` too, Camunda 7 reports an error as well, and Agata uses 0.

*Why:* user tasks treat a priority that is `null` as "not set" in both engines, so both kinds of tasks follow one rule.

*What to do:* nothing. ([ADR-0061](adr/0061-null-in-task-fields.md), [ADR-0062](adr/0062-process-task-priority-and-names.md))

### A failed job pauses before the next attempt

Behind an async boundary and at a timer, both engines try a job three times if the model does not say anything else. **Camunda 7** does so without a pause between the attempts. **Agata** waits 10 seconds and then a minute. The same applies if the expression of a retry cycle gives `null`.

*Why:* a short problem, such as a restart of another system, must not use up all attempts at once.

*What to do:* nothing, or set `camunda:failedJobRetryTimeCycle`. Cycles such as `R5/PT1H`, lists such as `PT1H,PT2H` and expressions mean the same in both engines. If you set `failedJobRetryTimeCycle` in the configuration of Camunda 7 for all processes, set the server setting `default_retry_cycle` (`AGATA_DEFAULT_RETRY_CYCLE`) to the same value, such as `R3/PT5M`. It takes the forms of an element but no expression, so a cycle that is an expression has to go into the elements. A job keeps the cycle that it was created with, so set it before the first start and to the same on every node; a library uses `CommandLimits::default_retry_cycle`. ([ADR-0066](adr/0066-job-execution.md), [REST API](api.md#jobs))

Also good to know about jobs:

- **When an expression counts.** Agata evaluates the cycle once, when the job is created. Camunda 7 does so for the number of attempts, but evaluates the pause again after each failure, and after the first one also the number of attempts (*not compared*). If a variable changes in between, Agata keeps the first cycle.
- **After the last attempt,** the job waits until somebody sets its retries, as in Camunda 7. Agata does not create an incident yet; that comes with milestone M6. Until then, `GET /api/v1/jobs?failed=true` lists the failed jobs and `GET /api/v1/external-tasks?failed=true` the failed external tasks, a process instance shows its failed jobs under `waiting`, with `retries: 0` and the error, and the log of the server names the first one of each process and kind of error. A failed job has no due date in Agata.
- **Setting the retries** makes the job due at once in Agata, but a timer not before its time. In Camunda 7, a failed job has a due date that is one pause ahead, also after its last attempt, and keeps it: with `R1/PT1H`, new retries start the job only after the rest of the hour, unless the request has a `dueDate` (*not compared*).
- **`camunda:exclusive="false"`** has no effect: Agata runs the jobs of one process instance one after another.
- **`camunda:jobPriority`** always counts: jobs with a higher number run first, in all processes. Camunda 7 needs the setting `jobExecutorAcquireByPriority` for that (*not compared*). In Agata, about every tenth job is the one that has waited longest, so that all of them run. An expression that gives `null` stands for the priority of the process, or else for 0. If the value is no whole number, the process does not go on to the async boundary or timer, and the error names the element. Remove priorities that had no effect so far and that you do not want. ([ADR-0075](adr/0075-job-priorities.md))

### A mistake in a retry cycle is an error

If `camunda:failedJobRetryTimeCycle` cannot be read, such as `R3/often`, **Camunda 7** ignores it and tries the job three times without a pause. In a list, it notices a mistake only when it gets there: with `PT1M,often`, it pauses for a minute first, and falls back to its default at the second failure (*not compared*). **Agata** refuses to deploy the model if the element has an async boundary or is a timer. Otherwise, the cycle has no effect, and the mistake is only a warning. If the cycle is an expression, the process does not go on to the async boundary or timer, and the error names the element.

An expression that reads a variable that does not exist, or any bean, is a mistake, too: Agata has no beans. So is one that gives an empty text (*not compared*). Only `null` stands for the default.

Agata reads two forms: `R<attempts>/<duration>`, and a list of durations with commas. It refuses these, also if Camunda 7 reads them (*not compared*):

| Refused | Write instead |
|---|---|
| a pause over 365 days | a pause of up to 365 days |
| more than 1,024 bytes | a shorter cycle |
| only commas, such as `,` | the number of attempts, such as `R1/PT5M` for a single one |
| a repetition in a list, such as `PT1M,R3/PT5M` | the pauses alone: `PT1M,PT5M`, which means 3 attempts. Camunda 7 ignores the number of such a repetition when it counts the attempts |
| a start or end date, such as `R3/2026-01-01T00:00:00Z/PT5M` | `R3/PT5M` |

*Why:* otherwise nobody notices the mistake until a job fails and is not tried again as planned.

*What to do:* correct the cycle; `agata check` finds it if it is no expression. ([ADR-0066](adr/0066-job-execution.md))

### A few retry cycles count differently

These cycles mean the same in both engines, so a model needs no change: `R0/PT5M` is one attempt, and commas at the end, as in `PT1M,PT5M,,`, are ignored. An empty entry elsewhere, as in `,PT5M` or `PT1M,,PT5M`, is one more attempt. `fox:failedJobRetryTimeCycle` (`http://www.camunda.com/fox`) is read, and wins over the one of `camunda:` if an element has both.

The differences:

| Cycle | **Camunda 7** | **Agata** |
|---|---|---|
| `R/PT5M`, without a number | 2,147,483,647 attempts | 10,000 attempts |
| `R10001/PT5M` or more | as written | 10,000 attempts |
| a number above 2,147,483,647 | the default (*not compared*) | 10,000 attempts |
| a pause under 1 second, such as `PT0S`, or an empty entry | no pause | 1 second |
| space after a comma at the end, such as `PT5M, ` | one more attempt | the space around a cycle does not count |
| the same after a repetition, such as `R5/PT5M, ` | 3 attempts, the number does not count (*not compared*) | 5 attempts |
| `R0/PT5M`, after its one attempt | the job is due at once | the job has no due date |

*Why:* a job that is tried without an end or without a pause keeps a node busy and fills the log.

*What to do:* nothing. Where Agata changes a number or a pause, the deployment and `agata check` warn of it. For the result of an expression, the warning is in the history of the instance. ([ADR-0066](adr/0066-job-execution.md))

### A mistake in a timer is found at the deployment

`timeDate` and `timeDuration` of an intermediate catch event work as in Camunda 7: a date, a duration such as `PT5H` or `P1D`, or an expression that gives one. A date in the past fires at once.

If the text cannot be read, such as `tomorrow`, **Camunda 7** deploys the model, and no process gets past the timer. **Agata** refuses to deploy it. It also refuses JUEL that it does not translate, such as `${dateTime().plusHours(24).toDate()}`, which works in Camunda 7. A variable with a wrong text, or one that is `null`, stops the process in front of the timer in both engines.

The zone, and the forms that Agata does not read, are those of the [dates of user tasks](#dates-of-user-tasks). In `timeDuration`, Agata takes only durations and expressions that give a duration or a date and time (*not compared*). A few more differences:

- **Intervals:** Camunda 7 also reads `<start>/PT1H`, `PT1H/<end>` and `R3/PT1H` in `timeDuration` (*not compared*). Agata refuses them at the deployment.
- **A minus in a duration,** such as `PT-5M`, is an error in `timeDuration` in both engines, and Agata finds it at the deployment. In `timeDate`, it is allowed.
- **Long durations:** in `timeDuration`, Camunda 7 turns weeks and days into months of the calendar, so `P5W` can be 1 month and 4 days. In Agata, it is always 35 days (*not compared*).
- **More than one time or event:** if an event has a timer and a message, or a timer has `timeDate` and `timeDuration`, Camunda 7 takes one of them and does not say so (*not compared*). Agata refuses to deploy the model.
- **A timer right after a timer,** as in a loop and with no async boundary between them, waits at least one second in Agata, also if its time has passed (*not compared*).
- **Moving a timer or firing it by hand** is not possible in Agata yet. Camunda 7 has `PUT /job/{id}/duedate`, `POST /job/{id}/duedate/recalculate`, `POST /job/{id}/execute` and a `dueDate` for new retries.

*Why:* a process that waits for the wrong time, or not at all, is noticed late.

*What to do:* run `agata check`, which finds both. Write a duration, such as `PT24H`, or a FEEL expression, such as `= now() + duration("PT24H")`. For `${dateTime().plusDays(days).toDate()}`, write `P${days}D`, which works in both engines; `agata check` warns that some numbers look different in text, which does not matter for whole numbers. **During an upgrade from a version without timers,** deploy models with timers only when all servers have the new version: older ones do not know that they must leave such processes alone. The same applies to timer start events and an upgrade from a version without them. `timeCycle` in an intermediate catch event is refused. ([ADR-0077](adr/0077-timers-are-jobs.md), [ADR-0084](adr/0084-formats-and-upgrades-in-m5.md), [ADR-0085](adr/0085-expressions-in-new-fields.md))

### Timers that start a process

`timeDate`, `timeDuration` and `timeCycle` of a start event work as in Camunda 7, with ISO 8601 cycles and cron. Only the latest version of a process has a schedule. Both engines refuse two timers, or a timer next to a start event without one, and expressions with variables.

If a cycle is already over at the deployment, such as `R3/2020-01-01T00:00:00Z/PT1H`, **Camunda 7** refuses the model. **Agata** deploys it with a warning, and the process does not start by itself. A few more differences; the times come from the classes of Camunda 7.24.0, not from this comparison:

- **The end of the month:** `R/2027-01-31T09:00:00/P1M` starts on January 31, February 28 and March 31 in Agata. In Camunda 7, the day stays at 28 after February. Other periods with months and days, such as `P1M14D`, can also differ by a day or so after some repetitions, because Camunda 7 counts from the time before and Agata from the start.
- **A cycle without repetitions:** `R0/PT5M` and `R-1/PT5M` start the process once at the deployment in Camunda 7. In Agata, `R0/PT5M` never does, with a warning, and `R-1/PT5M` is an error. Write a `timeDate` or start the process by hand.
- **Weeks in a cycle:** `R/P5W` is 1 month and 4 days in Camunda 7, and always 35 days in Agata.
- **The clocks go forward:** cron at 02:30 starts at 03:30 on that day in Agata. Camunda 7 leaves the day out. A cycle of days, such as `R/2026-03-01T02:30:00/P1D`, starts at 03:30 on that day in both; afterwards Agata goes back to 02:30, and Camunda 7 stays at another hour.
- **The clocks go back:** in Camunda 7, several minutes or several fixed hours, such as `0 */15 2 * * *` or `0 30 2,3 * * *`, come twice. In Agata, they come once.
- **Short pauses:** two starts are at least one second apart in Agata, with a warning if the model wants less.
- **Cron that never comes,** such as February 30, is an error in Agata, and so are forms whose times in Camunda 7 are a surprise, such as ranges of months that go down, and `|` or `||` between alternatives. With `31W`, Camunda 7 fails in a month without a 31st, and takes the 31st itself if it is a Sunday; Agata leaves such a month out, and takes the Friday before.
- **Days of the week as numbers** mean the same as in Camunda 7.24, where Sunday is 0 or 7. Up to Camunda 7.23, Sunday was 1. Agata warns about such numbers. It also warns about `L` alone, which was Saturday up to 7.23 and is Sunday now, and about a step behind a name, such as `MON/2`, which had no effect up to 7.23.
- **A start that fails** does not stop the schedule in either engine. Agata pauses between its attempts, and keeps at most 10 failed starts (*not compared*).
- **The same model again:** a new deployment always replaces the schedule in Agata, and `R/PT1H` counts again from there. Camunda 7 Run leaves out files that have not changed, so their schedules go on (*not compared*).

*Why:* a schedule has to go on for years without anybody looking at it.

*What to do:* run `agata check`, and write names such as `MON` instead of numbers. ([ADR-0077](adr/0077-timers-are-jobs.md))

### Timers at a task

Boundary events with a timer work as in Camunda 7 at user tasks and external tasks: with `timeDate`, `timeDuration` or `timeCycle`, with `cancelActivity` `true` or `false`, several at one task, and with async boundaries. Their time sees the input parameters of the task. In both engines, a cycle at an event that ends its task fires once, about which `agata check` warns; the history shows an event only when it has fired; and a worker is not told that its task is gone, but gets `404` when it completes the task or extends its lock.

These are different:

- **A path that fails behind a repeating event** stops the cycle in Agata: the next repetition is written together with the path, so both wait for the next attempt, and after the last one for [new retries](api.md#what-has-failed). In Camunda 7, the next repetition comes at its time, also if this one has failed. If each reminder should come whatever happens to the one before, set `camunda:asyncBefore="true"` at the event: then the next repetition is stored before the path begins.
- **A cycle that is over** when the task begins, such as `R3/2020-01-01T00:00:00Z/P1D`: in Camunda 7, the process does not get to the task, with the error `duedate is null`. In Agata, the task waits without this timer, and the history has a warning.
- **The times of a cycle** differ as at a [start event](#timers-that-start-a-process): the end of the month, weeks, changes of the clocks, `R0` and `R-1`, pauses under a second, forms of cron that Agata refuses, and days of the week as numbers. With `R0/PT5M`, it depends on the millisecond whether Camunda 7 fires once (*not compared*); Agata never does, and the history has a warning. For mistakes in the text, see [timers in general](#a-mistake-in-a-timer-is-found-at-the-deployment).
- **The next repetition** has the retry cycle of the one before in Agata. Camunda 7 evaluates an expression of the retry cycle again (*not compared*). Its setting `reevaluateTimeCycleWhenDue`, which is off by default and also evaluates the time again, does not exist in Agata.
- **A timer at a Java delegate or an expression** can fire now. In Camunda 7, such a service task or send task is done at once, so its timer never fires, unless the Java class waits by itself. In Agata, the task [waits for a worker](#java-delegates-become-external-tasks), and the timer runs meanwhile. Check deadlines that never had an effect.
- **An event at a `task` or `manualTask`** never fires in either engine, because these never wait. Camunda 7 still evaluates its time, so a mistake there or a cycle that is over stops the process. Agata does not, and `agata check` warns about the event.
- **An event at something that is not an activity,** such as a gateway, a catch event or a message throw event, or a sequence flow that leads to a boundary event: BPMN does not allow them, and Agata refuses to deploy the model. Camunda 7 deploys it. A timer at a message throw event that waits for a worker fires there, and a path that takes such a flow fails (*not compared*). To give a message a deadline, use a send task.
- **Completing a user task after its event has ended it** gets `404` in Agata and `500` in Camunda 7 (*not compared*).

Boundary events for messages are [described below](#receiving-messages). Those for errors, signals, escalations and conditions are not supported yet, and neither are events at subprocesses and call activities. Agata refuses to deploy them. **During an upgrade from a version without boundary events,** deploy models with them only when all servers have the new version.

*Why:* a deadline that was planned wrongly should not stop the work that it watches, and a reminder that has failed should not be lost.

*What to do:* run `agata check`, and look at the warnings. Look at the paths behind repeating events, about which it does not warn. ([ADR-0077](adr/0077-timers-are-jobs.md), [ADR-0079](adr/0079-boundary-events-and-canceled-activities.md))

### Sending messages

Send tasks, message throw events and message end events with `camunda:type="external"` work as in Camunda 7: they are external tasks; the implementation of an event is read at its `messageEventDefinition`; a throw or end event without one passes through; a send task without one is refused; and `messageRef` is not read, so neither engine sends anything by itself. Java delegates at them [become external tasks](#java-delegates-become-external-tasks): where Camunda 7 runs a `camunda:expression` itself, Agata waits for a worker. And `camunda:errorEventDefinition` is [refused](#error-definitions-of-external-tasks-are-refused).

- **Other implementations** are refused by Agata, at these elements and at service tasks and business rule tasks (*not compared*). A `camunda:connector` is an error, `unsupported-element`; Camunda 7 runs it with the connect plugin. `camunda:type="mail"` and `camunda:type="shell"` are errors, `invalid-attribute`; Camunda 7 sends the mail or runs the command itself. So are two implementations at one element, such as `camunda:type` and `camunda:class`; Camunda 7 takes the first one of `type`, `class`, `delegateExpression` and `expression`, and does not say so.
- **A definition of another kind beside the message** at one event, such as a signal, is refused by Agata. Camunda 7 takes one of them and does not say so. Both engines refuse two `messageEventDefinition` elements (*not compared*).
- **What neither engine reads,** such as input parameters or properties at the `messageEventDefinition`, or `camunda:type` at the event, gives a warning in Agata.
- **Extension properties** (`camunda:properties`) of external tasks do not get to the workers yet. In Camunda 7, a worker gets them with `includeExtensionProperties` (*not compared*).
- **The type in the history** has other names. In Camunda 7, the `activityType` is `sendTask`, `intermediateMessageThrowEvent` or `messageEndEvent`, and without an implementation `intermediateNoneThrowEvent` or `endEvent`. In Agata, the `elementType` is `sendTask`, `intermediateThrowEvent` or `endEvent`, with and without one (*not compared*). Change queries that filter by it.
- **During an upgrade from a version without them,** deploy such models only when all servers have the new version.

*Why:* Agata runs neither Java nor commands of the system, and a model that names two implementations should say which one is meant.

*What to do:* run `agata check`. Make an external task of each connector, mail and command, with `camunda:type="external"` and a topic, and write a worker for it. ([ADR-0010](adr/0010-external-tasks-as-primary-integration.md), [ADR-0024](adr/0024-unsupported-elements-and-extensions.md))

### Receiving messages

Message catch events, receive tasks and message boundary events receive messages as in Camunda 7: by the name of the message and by the business key, variables or ID of the process instance, and exactly one of them gets it. A name can be an expression, which is evaluated when the element is reached. The same message twice at one activity, itself or with its boundary events, is refused by both engines. Agata has its own request for it, [`POST /api/v1/messages`](api.md#messages):

| Camunda 7, `POST /message` | Agata, `POST /api/v1/messages` |
|---|---|
| `messageName` | `name` |
| `businessKey`, `processInstanceId` | the same |
| `correlationKeys` | `correlationVariables` |
| `localCorrelationKeys` | `localCorrelationVariables` |
| `processVariables`, `processVariablesLocal` | `variables`, `localVariables` |
| `all`, `processVariablesToTriggeredScope`, `tenantId` | not supported yet |

These are different:

- **Whether something receives the message:** in Agata, the answer is `404 no-receiver` if nothing waits for it and `409 several-receivers` if more than one does. In Camunda 7, it is `400` for both. If there are more than 10,000 for everything that the message names, Agata answers `422 too-many-candidates`; add the business key or the ID.
- **Numbers** are equal if their values are: `7` finds a variable with `7.0`. Camunda 7 also compares the Java types, so an `Integer` does not find a `Long` or a `Double` with the same value. In both engines, a number never finds a text, and `null` finds only a variable that is there and is `null`.
- **Dates and decimals** are compared as the text that was sent: `2026-01-02T00:00:00Z` does not find `2026-01-02T00:00:00+00:00`, and `1.50` not `1.5`. Camunda 7 compares a `Date` as a point in time (*not compared*). Send them in the form in which the process has them.
- **JSON values** can be compared in Agata; the order of the fields counts. Camunda 7 refuses them.
- **Correlation variables** are compared only with the variables of the process instance. Camunda 7 also finds a variable with this name anywhere in the instance, such as an input parameter of another task. For a value that only the waiting element or its task has, use `localCorrelationVariables`.
- **Local correlation variables** find what the waiting element sees in its own scope, such as input parameters of the task with the boundary event, but never the variables of the process instance, as in Camunda 7. Agata will also look in the scopes between them, such as a subprocess, when it supports these.
- **Variables of the message at a boundary event that interrupts:** Agata sets them outside of the task that has ended. Camunda 7 sets them from the task on, so a variable with the name of an input parameter of the task is lost with it.
- **Local variables of the message at a boundary event that does not interrupt** end with the event in Agata. Camunda 7 keeps them at the task, where the task and its output parameters see them. Use `variables` for what the task needs.
- **Local variables of the message at a boundary event** can decide which path follows it in Agata. In Camunda 7, the conditions behind an event that interrupts do not see them.
- **The name:** in Agata, `null`, a blank text and a number are errors when the element is reached. Camunda 7 waits for a message that nobody can send if the name is `null` or blank; for a number, it also gives an error.
- **When the name is evaluated:** in Agata, an expression in the name sees the input parameters of the element, because it is evaluated after them. Camunda 7 evaluates it before (*not compared*).
- **A receive task without a message** is refused by Agata, because nothing can end it. In Camunda 7, it waits for `signal` of the Java API or `POST /execution/{id}/signal`. Give it a message.
- **`instantiate`** at a receive task has no effect in either engine.
- **Message start events,** event-based gateways, and `all` are not supported yet. Agata refuses to deploy the elements.
- **During an upgrade from a version without them,** deploy such models only when all servers have the new version.

*Why:* a sender must be able to tell a message that nobody waits for, perhaps because it came too early, from one that fits several; a variable of some other task says nothing about the order that the message is for; and a comparison that depends on the Java type of the sender finds nothing for reasons that nobody sees.

*What to do:* run `agata check`. Change the clients that send messages: the address, the names of the fields, and the status that they expect. Repeat a message with an [`Idempotency-Key`](api.md#repeating-a-request-safely), so that a second message does not find another receiver. ([ADR-0078](adr/0078-message-correlation.md))

## How the list is checked

`scripts/compare-camunda.sh` runs the same small processes in Camunda 7.24.0 and in Agata, with the same variables and the same work, over their REST APIs. It compares which elements ran and how they ended, the variables, the state of the instance, what users and workers get, and which requests are refused. It fails if there is a difference that this page does not explain, and also if an explained one no longer occurs.

If only one engine refuses the start, the comparison checks what the other one does. Each failure that the cases are about is in a list, so a failure that both engines have by mistake counts as a problem.

Whole numbers, `Long` and `Double` count as the same if their value is the same, because Agata has one kind of number. JSON is compared as data, without the order of its keys. Both engines run in the time zone of Berlin, Agata with `time_zone`, so that the comparison shows where they use the one of the server.

It needs Docker and a PostgreSQL database only for tests:

```sh
export AGATA_TEST_DATABASE_URL=postgres://agata:agata@localhost:5432/agata_test
scripts/compare-camunda.sh
```

The first run downloads "Camunda 7 Run" from Camunda and builds an image from it, about 230 MB of downloads. The image, its base image `eclipse-temurin:17.0.21.1_2-jre-noble` and the build cache of Docker stay for the next run; `docker image rm` with the names removes the images. With `AGATA_COMPARE_IMAGE`, the script uses another image that serves `/engine-rest` of 7.24.0 on port 8080.

"Camunda" belongs to its owner. Agata is an independent project.
