//! The differences that are there on purpose, or that are not decided yet.
//! `docs/migration-from-camunda-7.md` explains each one, in the section that the
//! entry names. A run with Camunda 7.24.0 has confirmed all of them (#125).

use super::result::{By, Engine, Expected, Meant, NOTHING, Pin};

const JOIN: &str = "A parallel join waits for every path";
const HISTORY: &str = "A parallel join is one entry in the history";
const OUTPUTS: &str = "A canceled task does not set its output parameters";
const FIELDS: &str = "A task field must not be blank";
const TOPIC: &str = "An external task needs a topic";
const TEXT: &str = "Text is not converted in conditions and calculations";
const ZERO: &str = "Dividing by zero is an error";
const METHODS: &str = "Java methods in expressions";
const EXPRESSIONS: &str = "Expressions that Agata does not translate";
const JSON: &str = "Reading JSON variables";
const DECIMALS: &str = "Calculations use decimal numbers";
const NUMBERS: &str = "Whole numbers in text have no decimal point";
const DATES_IN_TEXT: &str = "Dates in text have another form";
const DATES: &str = "Dates of user tasks";
const NAMES: &str = "A name of a user task never stops the process";
const DOCUMENTATION: &str = "The documentation of a user task is not shown";
const JAVA: &str = "Java delegates become external tasks";
const IGNORED: &str = "Listeners and form fields are ignored";
const ERRORS: &str = "Error definitions of external tasks are refused";
const PRIORITY: &str = "An external task can have no priority";
const PAUSES: &str = "A failed job pauses before the next attempt";
const CYCLES: &str = "A mistake in a retry cycle is an error";
const CHANGED: &str = "A few retry cycles count differently";

pub const EXPECTED: &[Expected] = &[
    entry(
        "parallel",
        "element Join",
        "completed, completed",
        "completed",
        HISTORY,
    ),
    entry(
        "parallel-waiting",
        "element Join",
        "completed, completed",
        "completed",
        HISTORY,
    ),
    entry(
        "terminate-outputs",
        "variable late",
        "text yes",
        NOTHING,
        OUTPUTS,
    ),
    entry(
        "cancel-outputs",
        "variable late",
        "text yes",
        NOTHING,
        OUTPUTS,
    ),
    entry("user-assignee-blank", "start", "ok", "refused", FIELDS),
    entry("external-topic-null", "start", "ok", "refused", TOPIC),
    entry(
        "external-priority-of-process-null",
        "start",
        "refused",
        "ok",
        PRIORITY,
    ),
    entry(
        "parallel-same-flow-twice",
        "element E",
        "completed",
        NOTHING,
        JOIN,
    ),
    entry(
        "parallel-same-flow-twice",
        "element Join",
        "completed, completed",
        "active, active",
        JOIN,
    ),
    entry("juel-text-as-number", "start", "ok", "refused", TEXT),
    entry("juel-text-as-boolean", "start", "ok", "refused", TEXT),
    entry("juel-divide-by-zero", "start", "ok", "refused", ZERO),
    entry("juel-method", "start", "ok", "refused", METHODS),
    entry(
        "juel-decimals",
        "element No",
        "completed",
        NOTHING,
        DECIMALS,
    ),
    entry(
        "juel-decimals",
        "element Yes",
        NOTHING,
        "completed",
        DECIMALS,
    ),
    entry(
        "juel-decimal-limit",
        "element Yes",
        "completed",
        NOTHING,
        DECIMALS,
    ),
    entry(
        "juel-decimal-limit",
        "element No",
        NOTHING,
        "completed",
        DECIMALS,
    ),
    entry(
        "variables-double-in-text",
        "variable order",
        "text Order 5.0",
        "text Order 5",
        NUMBERS,
    ),
    entry("user-name-feel", "task U: name", "= a + 1", "8", NAMES),
    entry("user-name-blank", "task U: name", "", NOTHING, NAMES),
    entry("user-name-number", "start", "refused", "ok", NAMES),
    entry("user-name-unknown", "start", "refused", "ok", NAMES),
    entry("external-priority-null", "start", "refused", "ok", PRIORITY),
    entry(
        "cancel-outputs-unknown",
        "1 cancel",
        "refused",
        "ok",
        OUTPUTS,
    ),
    entry(
        "cancel-outputs-unknown",
        "element X",
        "active",
        "canceled",
        OUTPUTS,
    ),
    entry(
        "cancel-outputs-unknown",
        "state",
        "active",
        "terminated",
        OUTPUTS,
    ),
    entry("user-form-blank", "start", "ok", "refused", FIELDS),
    entry("user-groups-blank", "start", "ok", "refused", FIELDS),
    entry("user-users-blank", "start", "ok", "refused", FIELDS),
    entry("constant-equal", "start", "ok", "refused", TEXT),
    entry("constant-greater", "start", "ok", "refused", TEXT),
    entry("text-in-calculation", "start", "ok", "refused", TEXT),
    entry(
        "juel-divide-negative-by-zero",
        "start",
        "ok",
        "refused",
        ZERO,
    ),
    entry("juel-divisor-not-zero", "start", "ok", "refused", ZERO),
    entry("feel-starts-with", "start", "refused", "ok", METHODS),
    entry("juel-date-time", "start", "ok", "refused", EXPRESSIONS),
    entry("juel-execution", "start", "ok", "refused", EXPRESSIONS),
    entry("juel-list-variable", "start", "ok", "refused", EXPRESSIONS),
    entry("juel-remainder", "start", "ok", "refused", EXPRESSIONS),
    entry("juel-sum", "start", "ok", "refused", EXPRESSIONS),
    entry("feel-null-checked", "start", "refused", "ok", EXPRESSIONS),
    entry("feel-list-variable", "start", "refused", "ok", EXPRESSIONS),
    entry("feel-remainder", "start", "refused", "ok", EXPRESSIONS),
    entry("json-method", "start", "ok", "refused", JSON),
    entry("json-path", "start", "refused", "ok", JSON),
    entry(
        "user-assignee-missing-json-key",
        "start",
        "refused",
        "ok",
        JSON,
    ),
    entry("user-date-duration-empty", "start", "ok", "refused", DATES),
    entry("user-date-skipped", "start", "refused", "ok", DATES),
    entry("user-date-week", "start", "ok", "refused", DATES),
    entry(
        "variables-date-in-text",
        "variable order",
        "text On Thu Dec 24 11:00:00 CET 2026",
        "text On 2026-12-24T10:00:00Z",
        DATES_IN_TEXT,
    ),
    entry(
        "user-documentation",
        "task U: documentation",
        "Check order 7",
        NOTHING,
        DOCUMENTATION,
    ),
    entry(
        "user-documentation-plain",
        "task U: documentation",
        "Check the order",
        NOTHING,
        DOCUMENTATION,
    ),
    entry("java-expression", "element E", "completed", NOTHING, JAVA),
    entry("java-expression", "element X", "completed", "active", JAVA),
    entry(
        "java-expression",
        "external X: topic",
        NOTHING,
        "${a + 1}",
        JAVA,
    ),
    entry("java-expression", "state", "completed", "active", JAVA),
    entry("java-expression", "variable b", "number 2", NOTHING, JAVA),
    entry(
        "java-listener",
        "variable seen",
        "bool true",
        NOTHING,
        IGNORED,
    ),
    entry("java-error-definition", "deploy", "ok", "refused", ERRORS),
    entry(
        "async-parallel",
        "element Join",
        "completed, completed, completed",
        "completed",
        HISTORY,
    ),
    entry(
        "job-after-join",
        "element Join",
        "completed, completed",
        "completed",
        HISTORY,
    ),
    entry(
        "job-cycle-default",
        "0 job A",
        "no attempts left",
        "attempts left, soon",
        PAUSES,
    ),
    entry(
        "job-cycle-null",
        "0 job A",
        "no attempts left",
        "attempts left, soon",
        PAUSES,
    ),
    entry(
        "job-cycle-once",
        "0 job A",
        "no attempts left, due in 1 h",
        "no attempts left",
        PAUSES,
    ),
    entry("job-cycle-missing", "start", "ok", "refused", CYCLES),
    entry("job-cycle-wrong", "start", "ok", "refused", CYCLES),
    entry("job-cycle-wrong-literal", "deploy", "ok", "refused", CYCLES),
    entry(
        "job-cycle-comma-space",
        "0 job A",
        "2 attempts left, in 1 h",
        "1 attempts left, in 1 h",
        CHANGED,
    ),
    entry(
        "job-cycle-endless",
        "0 job A",
        "2147483646 attempts left, in 1 h",
        "9999 attempts left, in 1 h",
        CHANGED,
    ),
    entry(
        "job-cycle-expression-endless",
        "0 job A",
        "2147483646 attempts left, in 1 h",
        "9999 attempts left, in 1 h",
        CHANGED,
    ),
    entry(
        "job-cycle-too-many",
        "0 job A",
        "10000 attempts left, in 1 h",
        "9999 attempts left, in 1 h",
        CHANGED,
    ),
    entry(
        "job-cycle-zero",
        "0 job A",
        "no attempts left, due in 0 h",
        "no attempts left",
        CHANGED,
    ),
];

/// The failures that the cases are about, by engine, with the cause in Agata.
pub const MEANT: &[Meant] = &[
    meant("cancel-outputs-unknown", "1 cancel", "refused", By::Camunda),
    meant(
        "condition-null",
        "start",
        "refused",
        By::Both("condition G"),
    ),
    meant(
        "condition-text",
        "start",
        "refused",
        By::Both("condition G"),
    ),
    meant(
        "condition-unknown-variable",
        "start",
        "refused",
        By::Both("condition G"),
    ),
    meant(
        "constant-equal",
        "start",
        "refused",
        By::Agata("task-field X"),
    ),
    meant(
        "constant-greater",
        "start",
        "refused",
        By::Agata("task-field X"),
    ),
    meant(
        "exclusive-no-match",
        "start",
        "refused",
        By::Both("no-matching-flow G"),
    ),
    meant(
        "exclusive-only-flow-has-condition",
        "deploy",
        "refused",
        By::Both("invalid-model"),
    ),
    meant(
        "external-input-unknown",
        "start",
        "refused",
        By::Both("mapping X"),
    ),
    meant(
        "external-lock-taken-over",
        "3 w1 completes X",
        "not locked",
        By::Both("task-not-locked"),
    ),
    meant(
        "external-lock-taken-over",
        "4 w1 fails X",
        "not locked",
        By::Both("task-not-locked"),
    ),
    meant("external-priority-null", "start", "refused", By::Camunda),
    meant(
        "user-name-empty",
        "deploy",
        "refused",
        By::Both("invalid-model"),
    ),
    meant(
        "user-name-mixed",
        "deploy",
        "refused",
        By::Both("invalid-model"),
    ),
    meant(
        "user-name-open",
        "deploy",
        "refused",
        By::Both("invalid-model"),
    ),
    meant(
        "user-name-operator",
        "deploy",
        "refused",
        By::Both("invalid-model"),
    ),
    meant(
        "user-name-two-words",
        "deploy",
        "refused",
        By::Both("invalid-model"),
    ),
    meant("user-name-number", "start", "refused", By::Camunda),
    meant("user-name-unknown", "start", "refused", By::Camunda),
    meant(
        "external-priority-of-process-null",
        "start",
        "refused",
        By::Camunda,
    ),
    meant(
        "external-result-refused",
        "2 w1 completes X",
        "refused",
        By::Both("condition X"),
    ),
    meant(
        "external-topic-null",
        "start",
        "refused",
        By::Agata("task-field X"),
    ),
    meant(
        "external-wrong-worker",
        "3 w2 completes X",
        "not locked",
        By::Both("task-not-locked"),
    ),
    meant(
        "external-wrong-worker",
        "5 w1 completes X",
        "no such task",
        By::Both("no-such-task"),
    ),
    meant("feel-list-variable", "start", "refused", By::Camunda),
    meant("feel-null-checked", "start", "refused", By::Camunda),
    meant(
        "feel-null-greater",
        "start",
        "refused",
        By::Both("condition G"),
    ),
    meant("feel-remainder", "start", "refused", By::Camunda),
    meant("feel-starts-with", "start", "refused", By::Camunda),
    meant("json-method", "start", "refused", By::Agata("condition G")),
    meant("json-path", "start", "refused", By::Camunda),
    meant(
        "user-assignee-missing-json-key",
        "start",
        "refused",
        By::Camunda,
    ),
    meant(
        "juel-date-time",
        "start",
        "refused",
        By::Agata("condition G"),
    ),
    meant(
        "juel-divide-by-zero",
        "start",
        "refused",
        By::Agata("condition G"),
    ),
    meant(
        "juel-divide-negative-by-zero",
        "start",
        "refused",
        By::Agata("condition G"),
    ),
    meant(
        "juel-divisor-not-zero",
        "start",
        "refused",
        By::Agata("condition G"),
    ),
    meant(
        "juel-execution",
        "start",
        "refused",
        By::Agata("condition G"),
    ),
    meant(
        "juel-list-variable",
        "start",
        "refused",
        By::Agata("condition G"),
    ),
    meant("juel-method", "start", "refused", By::Agata("condition G")),
    meant(
        "juel-remainder",
        "start",
        "refused",
        By::Agata("condition G"),
    ),
    meant("juel-sum", "start", "refused", By::Agata("condition G")),
    meant(
        "juel-text-as-boolean",
        "start",
        "refused",
        By::Agata("condition G"),
    ),
    meant(
        "juel-text-as-number",
        "start",
        "refused",
        By::Agata("condition G"),
    ),
    meant(
        "task-no-match",
        "start",
        "refused",
        By::Both("no-matching-flow A"),
    ),
    meant(
        "text-in-calculation",
        "start",
        "refused",
        By::Agata("mapping X"),
    ),
    meant(
        "user-assignee-blank",
        "start",
        "refused",
        By::Agata("task-field U"),
    ),
    meant(
        "user-assignee-of-task",
        "start",
        "refused",
        By::Both("task-field U"),
    ),
    meant(
        "user-assignee-unknown",
        "start",
        "refused",
        By::Both("task-field U"),
    ),
    meant(
        "user-candidates-null",
        "start",
        "refused",
        By::Both("task-field U"),
    ),
    meant(
        "user-date-duration-empty",
        "start",
        "refused",
        By::Agata("task-field U"),
    ),
    meant(
        "user-date-duration-fraction",
        "start",
        "refused",
        By::Both("task-field U"),
    ),
    meant(
        "user-date-duration-no-time",
        "start",
        "refused",
        By::Both("task-field U"),
    ),
    meant(
        "user-date-duration-sign",
        "start",
        "refused",
        By::Both("task-field U"),
    ),
    meant("user-date-skipped", "start", "refused", By::Camunda),
    meant(
        "user-date-week",
        "start",
        "refused",
        By::Agata("task-field U"),
    ),
    meant(
        "user-due-blank",
        "start",
        "refused",
        By::Both("task-field U"),
    ),
    meant(
        "user-due-invalid",
        "start",
        "refused",
        By::Both("task-field U"),
    ),
    meant(
        "user-form-blank",
        "start",
        "refused",
        By::Agata("task-field U"),
    ),
    meant(
        "user-groups-blank",
        "start",
        "refused",
        By::Agata("task-field U"),
    ),
    meant(
        "user-priority-blank",
        "start",
        "refused",
        By::Both("task-field U"),
    ),
    meant(
        "user-result-refused",
        "1 user completes U",
        "refused",
        By::Both("no-matching-flow G"),
    ),
    meant(
        "user-users-blank",
        "start",
        "refused",
        By::Agata("task-field U"),
    ),
    meant(
        "job-cycle-missing",
        "start",
        "refused",
        By::Agata("task-field A"),
    ),
    meant(
        "job-cycle-wrong",
        "start",
        "refused",
        By::Agata("task-field A"),
    ),
    meant(
        "job-cycle-wrong-literal",
        "deploy",
        "refused",
        By::Agata("invalid-model"),
    ),
    meant(
        "java-error-definition",
        "deploy",
        "refused",
        By::Agata("invalid-model"),
    ),
];

/// What the engine that goes on does if only the other one refuses the start.
pub const PINS: &[Pin] = &[
    pin(
        "user-name-equals",
        Engine::Agata,
        "task U: name",
        "=== Review ===",
    ),
    pin("user-name-number", Engine::Agata, "task U: name", "7"),
    pin(
        "user-name-unknown",
        Engine::Agata,
        "task U: name",
        "Pay ${missing}",
    ),
    pin("json-method", Engine::Camunda, "element Yes", "completed"),
    pin(
        "juel-date-time",
        Engine::Camunda,
        "element Yes",
        "completed",
    ),
    pin(
        "juel-divide-by-zero",
        Engine::Camunda,
        "element Yes",
        "completed",
    ),
    pin(
        "juel-divisor-not-zero",
        Engine::Camunda,
        "element Yes",
        "completed",
    ),
    pin(
        "juel-execution",
        Engine::Camunda,
        "element Yes",
        "completed",
    ),
    pin(
        "juel-list-variable",
        Engine::Camunda,
        "element Yes",
        "completed",
    ),
    pin("juel-method", Engine::Camunda, "element Yes", "completed"),
    pin(
        "juel-remainder",
        Engine::Camunda,
        "element Yes",
        "completed",
    ),
    pin("juel-sum", Engine::Camunda, "element Yes", "completed"),
    pin(
        "juel-text-as-boolean",
        Engine::Camunda,
        "element Yes",
        "completed",
    ),
    pin(
        "juel-text-as-number",
        Engine::Camunda,
        "element Yes",
        "completed",
    ),
    pin(
        "juel-divide-negative-by-zero",
        Engine::Camunda,
        "element No",
        "completed",
    ),
    pin(
        "feel-list-variable",
        Engine::Agata,
        "element Yes",
        "completed",
    ),
    pin("feel-remainder", Engine::Agata, "element Yes", "completed"),
    pin(
        "feel-starts-with",
        Engine::Agata,
        "element Yes",
        "completed",
    ),
    pin("json-path", Engine::Agata, "element Yes", "completed"),
    pin(
        "user-assignee-missing-json-key",
        Engine::Agata,
        "task U: assignee",
        NOTHING,
    ),
    pin(
        "constant-equal",
        Engine::Camunda,
        "1 w1 gets X: priority",
        "10",
    ),
    pin(
        "constant-greater",
        Engine::Camunda,
        "1 w1 gets X: priority",
        "10",
    ),
    pin(
        "constant-equal",
        Engine::Camunda,
        "1 w1 gets X: variable level",
        "text 3",
    ),
    pin(
        "constant-greater",
        Engine::Camunda,
        "1 w1 gets X: variable limit",
        "text 100",
    ),
    pin(
        "text-in-calculation",
        Engine::Camunda,
        "1 w1 gets X: variable total",
        "number 42",
    ),
    pin(
        "external-priority-null",
        Engine::Agata,
        "1 w1 gets X: priority",
        "0",
    ),
    pin(
        "external-priority-of-process-null",
        Engine::Agata,
        "1 w1 gets X: priority",
        "0",
    ),
    pin(
        "external-topic-null",
        Engine::Camunda,
        "external X: topic",
        NOTHING,
    ),
    pin(
        "external-topic-null",
        Engine::Camunda,
        "element X",
        "active",
    ),
    pin(
        "user-assignee-blank",
        Engine::Camunda,
        "task U: assignee",
        "",
    ),
    pin(
        "user-date-duration-empty",
        Engine::Camunda,
        "element U",
        "active",
    ),
    pin(
        "user-date-skipped",
        Engine::Agata,
        "task U: due",
        "2026-03-29T01:30:00Z",
    ),
    pin(
        "user-date-week",
        Engine::Camunda,
        "task U: due",
        "2026-06-28T22:00:00Z",
    ),
    pin("user-form-blank", Engine::Camunda, "task U: form", ""),
    pin(
        "user-groups-blank",
        Engine::Camunda,
        "task U: candidate groups",
        "\"\"",
    ),
    pin(
        "user-users-blank",
        Engine::Camunda,
        "task U: candidate users",
        "\"\"",
    ),
    pin(
        "feel-null-checked",
        Engine::Agata,
        "element No",
        "completed",
    ),
    // Camunda 7 ignores the cycle.
    pin(
        "job-cycle-missing",
        Engine::Camunda,
        "0 job A",
        "no attempts left",
    ),
    pin(
        "job-cycle-wrong",
        Engine::Camunda,
        "0 job A",
        "no attempts left",
    ),
    pin(
        "job-cycle-wrong-literal",
        Engine::Camunda,
        "0 job A",
        "no attempts left",
    ),
    pin(
        "java-error-definition",
        Engine::Camunda,
        "element X",
        "completed",
    ),
];

const fn entry(
    case: &'static str,
    field: &'static str,
    camunda: &'static str,
    agata: &'static str,
    section: &'static str,
) -> Expected {
    Expected {
        case,
        field,
        camunda,
        agata,
        section,
    }
}

const fn meant(case: &'static str, field: &'static str, kind: &'static str, by: By) -> Meant {
    Meant {
        case,
        field,
        kind,
        by,
    }
}

const fn pin(case: &'static str, engine: Engine, field: &'static str, value: &'static str) -> Pin {
    Pin {
        case,
        engine,
        field,
        value,
    }
}
