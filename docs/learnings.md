# Learnings

Non-obvious facts that cost time once. Search here before researching a problem: `grep -n -i <keyword> docs/learnings.md`. One entry = what happens, why, what to do, in at most 3 lines. Decisions belong in `docs/adr/`, not here.

## Tools and tests

- **`TCK_UPDATE=1` ends in a failed assertion** although it has rewritten `tck-expected-failures.txt`. Run the TCK test again without the variable to see the real result.
- **`cargo` is not found in Git Bash on Windows:** `export PATH="$HOME/.cargo/bin:$PATH"`.
- **The image `camunda/camunda-bpm-platform` is gone from Docker Hub** (404, December 2026), but `downloads.camunda.cloud` still has the distributions. `scripts/compare-camunda/Dockerfile` builds an image from "Camunda 7 Run"; Camunda publishes no SHA-256 for it (#125).
- **Camunda 7 cannot cancel an instance if an output parameter of a waiting task reads a variable that was never set.** Canceling evaluates the outputs. Use `DELETE /process-instance/{id}?skipIoMappings=true` to clean up (#125).
- **Killing a node in a test:** start the test binary itself again (`std::env::current_exe()`, `--ignored --exact <name>`) and hold the child with a lock on a table, taken by the test or by a trigger. So it dies at an exact step and not after some time. Its sessions stay in PostgreSQL until they notice, so the test ends them with `pg_terminate_backend`. See `pg_jobs.rs` of the server.

## PostgreSQL

- **Transactions with `NOTIFY` commit one after another**, across the whole server: 30 to 50 % fewer commits in a small measurement. Send it after the commit (ADR-0066). Channels belong to the database, not to a schema.
- **`topic = ANY($1) … ORDER BY priority DESC, created_at LIMIT n` sorts all matching rows** although `(topic, priority DESC, created_at)` is indexed (PostgreSQL 17). `unnest($1) CROSS JOIN LATERAL (… LIMIT n)` reads only `n` entries per topic.
- **One statement that locks a row (`FOR UPDATE`) and joins others can return the new row with old joined rows** if it had to wait: it sees the data from its start. Lock first, load in a second statement (`READ COMMITTED`).
- **`UNNEST` flattens arrays of arrays.** Pass `jsonb[]` for array columns and convert each row, with `ORDINALITY` if the order matters. **`jsonb` has no `-0.0`**, it becomes `0.0`.
- **`jsonb` writes numbers out:** `1e300` comes back with 301 digits and `1e16` looks like an integer, but `5.0` keeps its zero. Write a whole `f64` with `.0` if the reader has to tell it from an integer.
- **`CREATE SCHEMA IF NOT EXISTS` and `CREATE TABLE IF NOT EXISTS` fail if two sessions run them at once** (`duplicate key value violates unique constraint "pg_namespace_nspname_index"`). Take an advisory lock first.
- **Settings in the connection options (`-c name=value`) win over `ALTER DATABASE … SET` and `ALTER ROLE … SET`.** An unknown name ends the connection, such as `transaction_timeout` before PostgreSQL 17.
- **`EXPLAIN` does not show the plans of foreign keys** (`ON DELETE CASCADE`), which run once for each deleted row. `pg_stat_xact_user_tables` counts the sequential scans of the current transaction, also those. Its numbers can include earlier transactions of the same connection that are not reported yet, so compare before and after.
- **A server process that waits for a lock does not notice that its client is gone** (`client_connection_check_interval` is 0). Its transaction and its other locks stay until `statement_timeout` ends the statement.
- **`SELECT` alone is a valid statement.** A test that replaces `COMMIT` on the wire to make it fail needs a word that is no statement.
- **`ANALYZE` without tables locks every table of the database until its transaction ends**, also those in other schemas, and several statements in one `raw_sql` are one transaction. It can deadlock with the migration of another test. Name the tables.
- **The migration lock of sqlx is for the whole database, not for a schema.** A test that holds it and then waits for a migration, also in another schema, hangs together with all other tests.
- **A connection keeps bad plans.** A generic plan that was made while the tables were empty reads whole tables, and stays until the statistics change, also for the statements behind foreign keys. `SET LOCAL enable_seqscan = off` in the transaction prevents it. A test finds it with `seq_scan` in `pg_stat_user_tables`, after `pg_stat_force_next_flush()`.
- **A client that gives up does not end its statement.** If a command is dropped while PostgreSQL still works on it, the session keeps its row locks until the statement ends, at the latest by `statement_timeout`. Whoever then cleans up on another connection waits for the same row: set a `lock_timeout` there, and treat `55P03` as "still locked", not as an outage.
- **A statement may leave out some of its parameters, but only if their types are given.** `sqlx` sends the types of all bound values, so it works there. `PREPARE` without types fails with `could not determine data type of parameter`.
- **For an index on `(a, b)`, PostgreSQL 15 and 16 also consider a plan that uses `b = ANY(…)` only as a filter,** and choose it if they expect few rows for `a`. It then reads every row of `a`. From 17 on, the condition is always part of the index search (`skip_lower_saop` in `indxpath.c`; read in the sources, not tested on 15 or 16). Find such rows by an index that starts with `b`, and put the check of `a` in `coalesce(a = $1, false)` (#113).
- **In a generic plan, `x = ANY($1)` and `x <> ALL($1)` compare each row with the whole list,** unless an index finds the rows. PostgreSQL hashes only lists that are constant when it plans. `x IN (SELECT unnest($1::text[]))` and `NOT IN` are hashed; `EXPLAIN` shows `hashed SubPlan` (#113).
- **All parts of a statement with `WITH` see the rows as they were before it.** So one part can copy rows that a foreign key of another part deletes.
- **Compare two versions only in turns.** The same measurement had 65 fetches per second at one time and 154 at another, because the machine is shared. Runs of one version after those of the other could therefore not tell which is faster. Four rounds in turns had a spread of about 10 % (#115).
- **A sequence is not rolled back.** A trigger that counts with `nextval` can therefore fail the first three times and then work, which tests repeating a transaction.
- **An index on `(a, id)` can take the place of the primary key.** While a table is empty, both cost the same for `id = $1`, and PostgreSQL takes the newer one. A connection that keeps this plan later reads the whole index for each lookup. Make the index partial with `WHERE a IS NOT NULL`, also if `a` cannot be null: then only statements that compare `a` can use it. The same is true for a partial index on `(id)`: after an `ANALYZE` that found no matching rows, PostgreSQL takes it for a search by another column and sorts, so its condition needs `AND id IS NOT NULL` (#117).
- **`(a, b, id) < ($1, $2, $3) AND (a, b) >= ($1, $2)` reads all entries with this `a`** (PostgreSQL 17): a row comparison ends a search only by its first column. Write `a = $1 AND (b, id) < ($2, $3) AND b >= $2` with `ORDER BY a DESC, b DESC, id DESC` (#117).
- **A test of old plans needs `autovacuum_enabled = off` for every table of its statements,** also for small ones that never change: an automatic `ANALYZE` after 50 new rows makes all sessions forget these plans, and `with_old_plans` begins again (#117).
- **Old plans depend on more than the number of rows:** on what the rows were like, and on whether there was a `VACUUM` or only an `ANALYZE`. `with_old_plans` therefore compares the plans for many small tables, and fills the large ones only once for each different plan (#117).
- **`CREATE INDEX` and `DROP INDEX` for one table belong in two migrations.** The first keeps its lock until the end of the transaction, so a command that has read its row `FOR UPDATE` and now writes waits for the migration, and the migration for the command: `40P01` (#117).
- **An automatic `VACUUM` ends only for somebody who has waited for longer than `deadlock_timeout`** (1 s by default). With a `lock_timeout` of 1 s, a migration gives up before that, each time (#117).

## Libraries

- **axum: `axum::serve` has no time limit for headers and keeps large buffers for each connection.** Use `hyper` directly (`http/mod.rs`). `header_read_timeout` needs a `timer`, and also ends idle connections.
- **hyper: it drops the future of a handler when the client closes the connection.** Tasks, `spawn_blocking` closures and statements that have begun go on. Permits and connections belong into the work, not into the handler (`agata_engine::services`).
- **Vite: the short form of a proxy (`'/api': 'http://…'`) changes the `Host` header** (`changeOrigin: true`). Write an object with `changeOrigin: false` if the server compares `Host` and `Origin`.
- **bpmn-js: options `modules` replaces all modules of a viewer**, and `additionalModules` only adds some. The drilldown module is left out this way (`web/src/lib/viewer.ts`, #158). To choose one of several diagrams, parse with the service `moddle` and call `importDefinitions(definitions, diagram)`.
- **bpmn-js: the viewer also reports an empty selection before anybody has chosen anything.** Do not take that as a choice, or a first selection of your own is lost, depending on what loads first (`web/src/routes/instance.tsx`, #164).
- **`<dialog>`: nothing outside an open modal dialog can take the focus**, and `focus()` fails without an error. React can close the dialog some frames after the change, so wait until it is gone (`web/src/lib/focus.ts`, #164).
- **diagram-js: `scrollToElement` can move the diagram although the element is in view.** Compare with `canvas.viewbox()` first (#158).
- **sqlx: it logs unknown parameters of a database URL with their values.** `parse_url` in `agata-store-pg` keeps these messages back and logs only the names.
- **sqlx: a pool sends one more round trip when it gives out a connection and one when it gets it back** (`ping`). They count when round trips are counted; `test_before_acquire(false)` saves the first. Then the first statement can meet a connection that was lost, so a pool tests those that were idle for a while (`before_acquire`), and a transaction that cannot begin is tried again.
- **tracing: with exactly one subscriber that is only set for its thread, a message can be off for good.** If a thread without a subscriber is the first to log it, `tracing` remembers that nobody wants it. A test that reads its log then fails, depending on the other tests. A second `Dispatch` that stays alive prevents it (`Log::new` in `tests/pg_commands.rs`).
- **tokio: `timeout` and `timeout_at` poll the future first.** In a loop, one that is ready each time never runs into its deadline. Check the time yourself, or use `select!` with `biased` and the timer first (#115).
- **sqlx: `PgListener` does not notice a connection that has ended without a word**, and sqlx has no setting for TCP keepalives. Limit `try_recv` and send a statement now and then (`runtime/background.rs`, #115).
- **tokio: a test that fails while a `spawn_blocking` closure waits for something hangs forever**, because the runtime waits for the closure. Free it in a `Drop`.
- **sqlx: a dropped `Transaction` is rolled back only when its connection is used again or returns to the pool in the background.** Until then its locks stay, and `SKIP LOCKED` skips the row. Call `rollback().await`.
- **sqlx: while it receives one large value, its buffers take several times the size of the value.** Measure memory with an allocator that counts (`tests/pg_memory.rs`), not from the length of the value.
- **sqlx: a connection of a pool keeps its largest buffers.** `connect` calls `shrink_buffers()` in `after_release`; a pool built in another way has to do the same. A transaction that was dropped is rolled back only after that, so its unread rows can fill the buffers again.
- **PostgreSQL: a check that is not meant to find rows can still ruin a plan.** With `process_instance_id = $1` or `IS NOT DISTINCT FROM $1`, it estimates one row and compares every row of a large instance with the whole `UNNEST` list. In `coalesce(… = $1, false)` it estimates half of the table. Test with `plan_cache_mode = force_generic_plan` and the `loops` of `EXPLAIN ANALYZE`, for small and large tables.
- **PostgreSQL: a join can be turned around when a plan is made for an empty table.** `UPDATE t FROM list WHERE t.id = list.id` then reads all of `t` and compares each row with the list, also after the table has grown, because the connection keeps the plan. `WHERE t.id = ANY(ARRAY(SELECT id FROM list))` or a `LATERAL` subquery with `LIMIT 1` leaves only the lookup by ID.
- **PostgreSQL: creating or dropping a schema makes all sessions of the database forget their plans.** Each test has a schema of its own, so a test of an old plan can pass because of the tests next to it. `with_old_plans` in `tests/common` compares the costs before and after, and starts again if they differ.
- **jiff-sqlx: nanoseconds are cut off towards the year 2000**, so earlier times move forward by up to 1 µs. Bind `agata_store_pg::timestamptz(…)`, which always rounds down.
- **jiff: many constructors and operators panic outside their range**, for example `Span::months`, `SignedDuration::from_hours` and `+`. For input from outside, use the `try_*` and `checked_*` variants.
- **jiff: two `TimeZone` operations are slow in a loop.** Looking for transitions (`preceding`) and `==` between different zones read the zone data. Compute the first once, and compare the names before using `==`.
- **bigdecimal: `/` computes a quotient that does not end digit by digit to 100 digits**, which takes about 30 µs. Dividing scaled integers (`number/sum.rs`) gives the same 34 digits in about 3 µs.
- **regex: finding all matches can take quadratic time**, although one search is linear. **Compiling** a repeated Unicode class or a wide case-insensitive range takes milliseconds. Limits on untrusted patterns must count both.
- **roxmltree: `xmlns=""` gives the namespace `Some("")`**, not `None`. Compare with both when an element must have no namespace.

## Claude Code

- **A subagent resumed after more than 5 minutes writes its whole context to the cache again.** Start a fresh one instead (ADR-0029).
