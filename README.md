# Agata

Agata is an open-source workflow engine in Rust, in early development. The goal is an alternative to Camunda 7 and Operaton that runs BPMN 2.0 processes and DMN decisions, needs nothing but PostgreSQL, and comes with a modern web UI. Existing Camunda 7 models and external-task workers should keep working.

> **Agata cannot run processes yet** and is not ready for production.

## Status

| | |
|---|---|
| **Works today** | Reading and checking BPMN models, including Camunda 7 extensions. Evaluating FEEL expressions, including dates, loops, filters, text patterns, and functions for strings, numbers, lists, contexts and ranges. Translating the common JUEL expressions of Camunda 7 models to FEEL. Checking models and expressions from the [command line](docs/cli.md). A first [REST API](docs/api.md) deploys processes with exclusive and parallel gateways, user tasks, external tasks and async boundaries, runs them in PostgreSQL, tries failed jobs again, gives external tasks to workers in any language, lists instances, tasks and jobs, also those that need help, and returns the deployed processes with their XML. The [web UI](docs/api.md#the-web-ui) deploys models, starts, finds, reads and cancels process instances, completes user tasks, shows where an instance is in its BPMN diagram, and finds failed jobs and tasks and tries them again |
| **In progress** | The engine: tests with crashes and under load. Idempotency keys in the REST API |
| **Planned** | Timers, messages and subprocesses. Forms in the UI. Sign-in and the Camunda 7 API for external tasks |
| **Not scheduled yet** | DMN decision tables ([#20](https://github.com/Doenerbude/agata/issues/20)) |

Changes are listed in the [changelog](CHANGELOG.md), and the detailed roadmap is in the [architecture](docs/03-architecture.md) (§12).

## Why Agata?

Agata is for teams that move away from Camunda 7, whose Community Edition [reached its end of life in October 2025](https://forum.camunda.io/t/important-update-camunda-7-community-edition-end-of-life-announced/50921), and for new projects that want a small workflow engine. These are the goals behind it:

- **Small and quick to start:** one program without a Java runtime. The target is a start in under a second and less than 100 MB of memory when idle.
- **PostgreSQL is all it needs:** it stores the data, distributes the work and wakes up the servers. There is no message broker or search cluster to run.
- **Any language:** the code for a task runs in its own worker and talks to the engine over HTTP, whether it is written in Java, Python, TypeScript or something else.

**What Agata will not do:**

- **Run Java code inside the engine.** Java delegates become external tasks, and a worker runs them ([#60](https://github.com/Doenerbude/agata/issues/60)).
- **Support other databases.** This keeps it simple and lets it use what PostgreSQL does best.
- **Invent its own modeler or format.** Models are standard BPMN, for example from Camunda Modeler or bpmn.io.
- **Support CMMN**, the standard for case management.

**When something else fits better:** [Operaton](https://github.com/operaton/operaton) continues Camunda 7 as open source and works today. Choose it if you need an engine now, if your Java code has to run inside the engine, or if you use another database.

## Quick start

You need Rust 1.94 or newer, Node.js 22 or newer, and Docker for PostgreSQL.

1. Start PostgreSQL (port 5432, only reachable from your computer) and the engine (port 8080). The engine creates its tables by itself:

   ```sh
   docker compose -f deploy/docker-compose.yml up -d postgres
   cargo run --bin agata
   ```

   It is ready when it logs `agata listening`. If you use a PostgreSQL server of your own, give Agata a database of its own: other users of the same database could block its advisory locks.

2. Start the UI in a **second terminal**:

   ```sh
   cd web
   npm install
   npm run dev
   ```

3. Open <http://localhost:5173>. Under **Operate**, choose [order.bpmn](docs/examples/order.bpmn), deploy it and start it with a variable `amount` of 1500. Its task is then under **Tasks**.

**One binary with the UI:** build the UI first, then the server, and open <http://localhost:8080>:

```sh
cd web && npm ci && npm run build && cd ..
cargo run --bin agata
```

The engine answers at `/health/live`, `/health/ready` and under `/api/v1`, for example <http://localhost:8080/api/v1/info>. Without a built UI, its start page says how to get one.

**Run a first process:** [docs/api.md](docs/api.md#a-first-process) deploys an example, starts it and completes its user task with `curl`.

**Keep it on your computer:** there is no sign-in yet, so the server listens only on `127.0.0.1` and refuses other addresses without `allow_unauthenticated`. A reverse proxy or a tunnel on the same computer gets around that and opens the server to everybody who reaches it. See [who can use it](docs/api.md#who-can-use-it).

**Check a model** without PostgreSQL: `cargo run --bin agata -- check model.bpmn`, or an expression with `cargo run --bin agata -- feel '1 + 2'`. Options, exit codes and the JSON output are in [docs/cli.md](docs/cli.md).

**Engine in Docker:** `docker compose -f deploy/docker-compose.yml --profile full up --build` builds and starts the engine with its UI and PostgreSQL. Then open <http://localhost:8080>.

**Configuration:** copy `agata.example.toml` to `agata.toml`, or set environment variables such as `AGATA_DATABASE_URL`.

**Tests:** `cargo test --workspace --locked`. The other checks are in [CONTRIBUTING.md](CONTRIBUTING.md).

## Layout

```
crates/agata-model     BPMN model and parser (pure, no I/O)
crates/agata-feel      FEEL expressions (pure, no I/O)
crates/agata-store-pg  PostgreSQL connection + embedded migrations
crates/agata-engine    engine library (embeddable)
crates/agata-server    `agata` binary: HTTP server with the REST API and the UI, `check` and `feel`
migrations/            SQL schema
web/                   React + TypeScript + Vite UI
deploy/                Dockerfile, docker-compose
```

## Docs

- [01 – Operaton analysis](docs/01-operaton-analysis.md)
- [02 – Requirements](docs/02-requirements.md)
- [03 – Architecture](docs/03-architecture.md)
- [04 – Design system](docs/04-design-system.md)
- [REST API](docs/api.md)
- [Moving from Camunda 7](docs/migration-from-camunda-7.md)
- [Command line](docs/cli.md)
- [Architecture Decision Records](docs/adr/README.md)

## Contributing

New contributors are welcome: start with [CONTRIBUTING.md](CONTRIBUTING.md). Report vulnerabilities in private, as described in [SECURITY.md](SECURITY.md).

## License

Copyright (C) 2026 Alexander Weimer

Agata is free software under the [GNU Affero General Public License, version 3 only](LICENSE.md) (`AGPL-3.0-only`). It comes without any warranty.

In short: everyone can use, change and share Agata. If you pass it on, or let others use a version that you have changed over a network, you have to offer them its source code under the same license. We regard your process models, and workers and applications that only talk to the REST API, as your own works with your own license. The license text decides, not this summary.

**Additional permission** under section 7 of the AGPL: you may combine Agata with the bpmn.io libraries (bpmn-js, dmn-js and form-js) and pass on the result, although their license requires that the bpmn.io logo stays visible.

## Trademarks

Agata is an independent project. It is not connected to, sponsored by or endorsed by Camunda or Operaton. "Camunda", "Operaton" and other product names belong to their owners. They are used here only to say what Agata is compatible with or compared to.
