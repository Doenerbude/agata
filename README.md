# Agata

Agata is an open-source workflow engine in Rust, in early development. The goal is an alternative to Camunda 7 and Operaton that runs BPMN 2.0 processes and DMN decisions, needs nothing but PostgreSQL, and comes with a modern web UI. Existing Camunda 7 models and external-task workers should keep working.

> **Agata cannot run processes yet** and is not ready for production.

## Status

| | |
|---|---|
| **Works today** | Reading and checking BPMN models, including Camunda 7 extensions. Evaluating FEEL expressions with numbers, text, lists, dates and durations. Both are Rust libraries for now. The server starts, migrates its database and shows its status in the UI |
| **In progress** | More of FEEL: loops, filters and built-in functions. Connecting expressions to process models |
| **Planned** | Running processes with gateways, user tasks and external tasks. A REST API to deploy and start them. Timers, messages and subprocesses. A UI for operations and tasks. Sign-in and the Camunda 7 API for external tasks |
| **Not scheduled yet** | DMN decision tables ([#20](https://github.com/Doenerbude/agata/issues/20)) |

Changes are listed in the [changelog](CHANGELOG.md), and the detailed roadmap is in the [architecture](docs/03-architecture.md) (§12).

## Quick start

You need Rust 1.85 or newer, Node.js 22 or newer, and Docker for PostgreSQL.

1. Start PostgreSQL (port 5432) and the engine (port 8080). The engine creates its tables by itself:

   ```sh
   docker compose -f deploy/docker-compose.yml up -d postgres
   cargo run --bin agata
   ```

   It is ready when it logs `agata listening`.

2. Start the UI in a **second terminal**:

   ```sh
   cd web
   npm install
   npm run dev
   ```

3. Open <http://localhost:5173>. The page shows the version and the node of the running engine.

The engine itself has no start page. It answers at `/health/live`, `/health/ready` and `/api/v1/info`, for example <http://localhost:8080/api/v1/info>.

**Engine in Docker:** `docker compose -f deploy/docker-compose.yml --profile full up --build` builds and starts the engine and PostgreSQL. The engine does not serve the UI yet, so start the UI as in step 2.

**Configuration:** copy `agata.example.toml` to `agata.toml`, or set environment variables such as `AGATA_DATABASE_URL`.

**Tests:** `cargo test --workspace --locked`. The other checks are in [CONTRIBUTING.md](CONTRIBUTING.md).

## Layout

```
crates/agata-model     BPMN model and parser (pure, no I/O)
crates/agata-feel      FEEL expressions (pure, no I/O)
crates/agata-store-pg  PostgreSQL connection + embedded migrations
crates/agata-engine    engine library (embeddable)
crates/agata-server    `agata` binary: HTTP server (REST API and UI hosting planned)
migrations/            SQL schema
web/                   React + TypeScript + Vite UI
deploy/                Dockerfile, docker-compose
```

## Docs

- [01 – Operaton analysis](docs/01-operaton-analysis.md)
- [02 – Requirements](docs/02-requirements.md)
- [03 – Architecture](docs/03-architecture.md)
- [04 – Design system](docs/04-design-system.md)
- [Architecture Decision Records](docs/adr/README.md)

## Contributing

New contributors are welcome: start with [CONTRIBUTING.md](CONTRIBUTING.md). Report vulnerabilities in private, as described in [SECURITY.md](SECURITY.md).

## License

[Apache-2.0](LICENSE.md)
