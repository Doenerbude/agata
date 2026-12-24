//! The differences that are there on purpose. `docs/migration-from-camunda-7.md`
//! explains each one, in the section that the entry names.
//!
//! No run with Camunda 7 has confirmed the values of Camunda 7 yet: they come from
//! its source, see the ADRs of each section.

use super::result::{Expected, NOTHING};

const JOIN: &str = "A parallel join waits for every path";
const TEXT: &str = "Text is not converted in conditions";
const ZERO: &str = "Dividing by zero is an error";
const METHODS: &str = "Java methods in expressions";
const DECIMALS: &str = "Calculations use decimal numbers";
const NUMBERS: &str = "Whole numbers in text have no decimal point";
const NAMES: &str = "Names of user tasks are plain text";
const PRIORITY: &str = "An external task can have no priority";

pub const EXPECTED: &[Expected] = &[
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
