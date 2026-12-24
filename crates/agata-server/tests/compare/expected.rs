//! The differences that are there on purpose, or that are not decided yet.
//! `docs/migration-from-camunda-7.md` explains each one, in the section that the
//! entry names. A run with Camunda 7.24.0 has confirmed all of them (#125).

use super::result::{Expected, NOTHING};

const JOIN: &str = "A parallel join waits for every path";
const HISTORY: &str = "A parallel join is one entry in the history";
const OUTPUTS: &str = "A canceled task does not set its output parameters";
const FIELDS: &str = "A task field must not be blank or missing";
const TOPIC: &str = "An external task needs a topic";
const TEXT: &str = "Text is not converted in conditions";
const ZERO: &str = "Dividing by zero is an error";
const METHODS: &str = "Java methods in expressions";
const DECIMALS: &str = "Calculations use decimal numbers";
const NUMBERS: &str = "Whole numbers in text have no decimal point";
const NAMES: &str = "Names of user tasks are plain text";
const PRIORITY: &str = "An external task can have no priority";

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
    entry(
        "user-assignee-missing-key",
        "start",
        "ok",
        "refused",
        FIELDS,
    ),
    entry(
        "user-assignee-missing-position",
        "start",
        "ok",
        "refused",
        FIELDS,
    ),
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
    entry(
        "user-name",
        "task U: name",
        "Approve 7",
        "Approve ${a}",
        NAMES,
    ),
    entry("external-priority-null", "start", "refused", "ok", PRIORITY),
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
