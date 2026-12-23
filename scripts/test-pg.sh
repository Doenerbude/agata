#!/usr/bin/env bash
# Runs the tests that need PostgreSQL (`pg_*.rs`), in the database that
# AGATA_TEST_DATABASE_URL names. Fails if no such test has run.
# Arguments go to the tests, for example a filter: scripts/test-pg.sh migration
set -euo pipefail

cd "$(dirname "$0")/.."
: "${AGATA_TEST_DATABASE_URL:?set it to a PostgreSQL database that is only for tests (CONTRIBUTING.md)}"

output=$(mktemp)
trap 'rm -f "$output"' EXIT
CARGO_TERM_COLOR=never cargo test --workspace --locked --no-fail-fast --test 'pg_*' -- --ignored "$@" 2>&1 |
    tee "$output"

passed=$(awk '/^test result: / { for (i = 2; i <= NF; i++) if ($i == "passed;") sum += $(i - 1) }
    END { print sum + 0 }' "$output")
if [ "$passed" -eq 0 ]; then
    echo "error: no database test has run" >&2
    exit 1
fi
echo "$passed database tests passed"
