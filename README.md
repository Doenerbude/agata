# Agata

An open-source BPMN 2.0 / DMN 1.3 workflow engine written in Rust, with PostgreSQL as its only dependency and a modern React UI. It is an alternative to Camunda 7 and Operaton, and existing Camunda 7 models and external-task workers keep working.

> Status: **M0 (skeleton) and M1a (BPMN parser in `agata-model`) are done; M2 (FEEL expressions in `agata-feel`) is in progress.** Nothing executes processes yet. See `docs/03-architecture.md` §12 for the milestones.

## Docs

- [01 – Operaton analysis](docs/01-operaton-analysis.md)
- [02 – Requirements](docs/02-requirements.md)
- [03 – Architecture](docs/03-architecture.md)
- [04 – Design system](docs/04-design-system.md)
- [Architecture Decision Records](docs/adr/README.md)

## Layout

```
crates/agata-model     BPMN/DMN model (pure, no I/O)
crates/agata-feel      FEEL expressions (pure, no I/O)
crates/agata-store-pg  PostgreSQL connection + embedded migrations
crates/agata-engine    engine library (embeddable)
crates/agata-server    `agata` binary: REST API, UI hosting
migrations/            SQL schema
web/                   React + TypeScript + Vite UI
deploy/                Dockerfile, docker-compose
```

## Development

Requirements: Rust ≥ 1.85, Node ≥ 22, Docker (for PostgreSQL).

```sh
docker compose -f deploy/docker-compose.yml up -d postgres   # PostgreSQL on :5432
cargo run --bin agata                                         # engine on :8080 (migrates automatically)
cd web && npm install && npm run dev                          # UI on :5173
```

Configuration: copy `agata.example.toml` to `agata.toml`, or set `AGATA_*` environment variables (e.g. `AGATA_DATABASE_URL`).

Endpoints so far: `GET /health/live`, `GET /health/ready`, `GET /api/v1/info`.

Run everything in Docker: `docker compose -f deploy/docker-compose.yml --profile full up --build`.

## Contributing

New contributors are welcome: start with [CONTRIBUTING.md](CONTRIBUTING.md). Report vulnerabilities in private, as described in [SECURITY.md](SECURITY.md).

## License

[Apache-2.0](LICENSE.md)
