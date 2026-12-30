# Architecture Decision Records

One ADR for each significant decision (see [ADR-0001](0001-record-architecture-decisions.md)). New ADRs use [template.md](template.md).

| # | Title | Status |
|---|---|---|
| 0001 | [Record architecture decisions](0001-record-architecture-decisions.md) | Accepted |
| 0002 | [Rust as the implementation language](0002-rust-as-implementation-language.md) | Accepted |
| 0003 | [PostgreSQL as the only database](0003-postgresql-only.md) | Accepted |
| 0004 | [Scope of Camunda 7 / Operaton compatibility](0004-camunda-compatibility-scope.md) | Accepted |
| 0005 | [Target users: migrating Camunda 7 users and new projects](0005-target-users.md) | Accepted |
| 0006 | [Engine available as a library and as a server](0006-library-and-server.md) | Accepted |
| 0007 | [Sandboxed JavaScript for script tasks](0007-sandboxed-javascript-for-scripts.md) | Accepted |
| 0008 | [React for the web frontend](0008-react-frontend.md) | Accepted |
| 0009 | [Apache 2.0 license](0009-apache-2-license.md) | Superseded by 0071 |
| 0010 | [External tasks as the primary integration model](0010-external-tasks-as-primary-integration.md) | Accepted |
| 0011 | [FEEL as the single expression language](0011-feel-as-expression-language.md) | Accepted |
| 0012 | [Pure execution core with a transactional shell](0012-pure-core-transactional-shell.md) | Accepted |
| 0013 | [One transaction mutates one process instance](0013-one-instance-per-transaction.md) | Accepted |
| 0014 | [Job acquisition with SKIP LOCKED and LISTEN/NOTIFY](0014-job-acquisition-skip-locked-notify.md) | Accepted |
| 0015 | [History tables partitioned by removal time](0015-history-partitioned-by-removal-time.md) | Accepted |
| 0016 | [UUIDv7 for all identifiers](0016-uuidv7-identifiers.md) | Accepted |
| 0017 | [Dedicated PostgreSQL schema and automatic migrations](0017-dedicated-schema-auto-migrations.md) | Accepted |
| 0018 | [Optimize for adoption on every platform and stack](0018-adoption-everywhere.md) | Accepted |
| 0019 | [OIDC as the primary authentication](0019-oidc-primary-authentication.md) | Accepted |
| 0020 | [Agent-based development pipeline](0020-development-pipeline.md) | Superseded by 0026 |
| 0021 | [Hardened BPMN XML parsing: a quick-xml limit pre-scan, then roxmltree](0021-roxmltree-hardened-xml-parsing.md) | Accepted |
| 0022 | [Compiled process model: an arena per process with an expression table](0022-compiled-process-model-and-format.md) | Accepted |
| 0023 | [Expressions are stored as source text tagged with a dialect; FEEL uses an `=` prefix in value fields](0023-expression-dialect-tagging.md) | Accepted |
| 0024 | [Deployment policy for unsupported elements and vendor extensions, with stable diagnostic codes](0024-unsupported-elements-and-extensions.md) | Accepted |
| 0025 | [Deriving the external-task topic for migrated Java delegates](0025-java-delegate-topic-derivation.md) | Accepted |
| 0026 | [Split the development pipeline into five commands with shared stages](0026-split-development-pipelines.md) | Superseded by 0045 |
| 0027 | [Model, effort and token budgets per agent](0027-agent-models-and-token-budgets.md) | Accepted |
| 0028 | [Supply-chain checks with cargo-audit and cargo-deny](0028-supply-chain-checks.md) | Accepted |
| 0029 | [Short-lived agent contexts and session breaks](0029-short-lived-agent-contexts.md) | Accepted |
| 0030 | [GitHub Actions as the CI gate](0030-github-actions-ci.md) | Accepted |
| 0031 | [Pull requests into a protected main branch](0031-pull-requests-and-branch-rules.md) | Superseded by 0040 |
| 0032 | [Agate as the design system of the web UI](0032-agate-design-system.md) | Accepted |
| 0033 | [Agata implements FEEL itself instead of using DSNTK](0033-own-feel-implementation.md) | Accepted |
| 0034 | [FEEL numbers are 34-digit decimals on top of bigdecimal](0034-feel-numbers-decimal128.md) | Accepted |
| 0035 | [jiff replaces chrono for dates and times](0035-jiff-for-dates.md) | Accepted (narrowed by 0042) |
| 0036 | [FEEL errors: rejected at deployment, null with a warning at run time, strict conditions](0036-feel-error-semantics.md) | Accepted |
| 0037 | [Resource limits for FEEL expressions](0037-feel-resource-limits.md) | Accepted |
| 0038 | [FEEL scope of M2, name resolution, and conformance through the DMN TCK](0038-feel-scope-and-conformance.md) | Accepted |
| 0039 | [JUEL is translated to FEEL only where a difference cannot go unnoticed](0039-juel-to-feel-translation.md) | Accepted |
| 0040 | [Main for releases, dev for integration, feature and fix branches](0040-main-dev-branch-model.md) | Accepted |
| 0041 | [One problem, one ticket, one pull request](0041-one-ticket-per-change.md) | Accepted |
| 0042 | [Semantics of FEEL dates, times and durations, and deviations from DMN and the TCK](0042-feel-temporal-semantics.md) | Accepted |
| 0043 | [Small work runs in one session, and reading has a budget](0043-solo-mode-and-reading-budget.md) | Accepted |
| 0044 | [Unattended runs over several issues with one approval](0044-unattended-runs.md) | Accepted |
| 0045 | [One pipeline with five fixed stages](0045-one-pipeline-command.md) | Accepted |
| 0046 | [Limits for compiling FEEL](0046-feel-compile-limits.md) | Accepted |
| 0047 | [Converting expression results to identifiers, priorities and dates](0047-typed-targets.md) | Accepted |
| 0048 | [Date and time values in variables](0048-date-and-time-values-in-variables.md) | Accepted |
| 0049 | [`max_list_items` limits each candidate field over all its sources](0049-candidate-limit-per-field.md) | Accepted |
| 0050 | [The output of the CLI is a contract](0050-cli-output-contract.md) | Accepted |
| 0051 | [AI assistants use Agata through the CLI and MCP](0051-access-for-ai-assistants.md) | Accepted |
| 0052 | [Unattended runs choose the model by complexity](0052-model-by-complexity.md) | Accepted |
| 0053 | [In expressions from JUEL, `null` behaves as in Camunda 7](0053-juel-mode-for-null.md) | Accepted |
| 0054 | [Which JUEL problems stop a deployment](0054-juel-problems-at-deployment.md) | Accepted |
| 0056 | [How the engine core executes a command](0056-engine-core-execution.md) | Accepted |
| 0057 | [A parallel join waits for one token on each incoming flow](0057-parallel-join-per-path.md) | Accepted |
| 0058 | [Variable scopes and mappings work as in Camunda 7](0058-variable-scopes-and-mappings.md) | Accepted |
| 0059 | [Limits for one engine command](0059-limits-per-command.md) | Accepted |
| 0060 | [An unknown variable in a condition is an error](0060-unknown-variable-in-conditions.md) | Accepted |
| 0061 | [A task field that is `null` is not set](0061-null-in-task-fields.md) | Accepted |
| 0062 | [The task priority of a process is used, and names of tasks stay text](0062-process-task-priority-and-names.md) | Accepted |
| 0063 | [The compiled process is stored as versioned JSON and is authoritative](0063-stored-process-definitions.md) | Accepted |
| 0064 | [A command runs in one transaction and never waits for a lock](0064-command-shell.md) | Accepted |
| 0065 | [How variables are stored and how clients see them](0065-variables-in-the-database-and-in-json.md) | Accepted |
| 0066 | [Jobs: attempts, lost leases and waking up](0066-job-execution.md) | Accepted |
| 0067 | [External tasks follow the lock rules of Camunda 7](0067-external-task-broker.md) | Accepted |
| 0068 | [Conventions of the REST API](0068-rest-api-conventions.md) | Accepted |
| 0069 | [Without sign-in, the server only listens on this computer](0069-server-without-sign-in.md) | Accepted |
| 0070 | [M4 stores the history of instances, their final variables, elements and warnings](0070-history-before-m6.md) | Accepted |
| 0071 | [AGPL 3.0 license](0071-agpl-3-license.md) | Accepted |
| 0072 | [A lighter look for Agate with a sidebar and floating cards](0072-agate-floating-cards-and-sidebar.md) | Accepted |
| 0073 | [Expressions in the names of user tasks](0073-expressions-in-task-names.md) | Accepted |
| 0074 | [GitHub Pages for the documentation](0074-documentation-website.md) | Accepted |
| 0075 | [Jobs run in the order of their priority](0075-job-priorities.md) | Accepted |
| 0076 | [The CLI deploys, starts and queries through the REST API](0076-cli-commands-for-a-server.md) | Accepted |
| 0077 | [Timers are jobs](0077-timers-are-jobs.md) | Accepted |
| 0078 | [A message goes to exactly one receiver](0078-message-correlation.md) | Accepted |
| 0079 | [Boundary events wait beside their activity, and canceled activities set no outputs](0079-boundary-events-and-canceled-activities.md) | Accepted |
| 0080 | [BPMN errors: who catches them, and what happens if nobody does](0080-bpmn-errors.md) | Accepted |
| 0081 | [Subprocesses are open scopes in the same instance](0081-nested-scopes.md) | Accepted |
| 0082 | [Call activities start, end and cancel the called process through jobs](0082-call-activities.md) | Accepted |
| 0083 | [Multi-instance: a body with one scope for each repetition](0083-multi-instance.md) | Accepted |
| 0084 | [New elements raise the stored format step by step, and external tasks carry it](0084-formats-and-upgrades-in-m5.md) | Accepted |
| 0085 | [Expressions in the new fields of M5 are translated or refused at the deployment](0085-expressions-in-new-fields.md) | Accepted |

`Proposed` = written, not yet confirmed by the project owner. `Accepted` = confirmed.
