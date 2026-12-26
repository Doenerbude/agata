# ADR-0051: AI assistants use Agata through the CLI and MCP

- **Status:** Accepted
- **Date:** 2026-12-22
- **Source:** Project owner, 2026-12-22, issue #53; API-1, API-9, API-10

## Context

AI assistants should be able to work with Agata. Coding agents with a terminal can run commands. Assistants in a browser or desktop app cannot, but many of them support MCP (Model Context Protocol). Agata has no sign-in and no authorizations before M7.

## Decision

1. Agata offers **both** a CLI and an MCP endpoint in the server. Neither has rules of its own: the CLI uses the public REST API, and MCP uses the same services with the same checks. Commands that need no engine, such as checking a model, work locally.
2. The order is:
   1. `agata check` and `agata feel`, without an engine (#54). They come right after the FEEL functions of M2, ahead of the rest of the CLI, because the parser and FEEL already exist.
   2. CLI commands to deploy, start and query (#55), after M4.
   3. MCP tools that only read (#56), after M4. The endpoint is off by default.
   4. MCP tools that change something (#57), after M7.
3. An AI assistant acts **for a user** and has at most the rights of that user. Every action through MCP is in the operation log and marked as such.
4. CLI output for programs is JSON (`--json`) with stable codes.

## Consequences

- An assistant can write a model, check it and correct it before Agata runs processes.
- Texts from models and variables reach an AI assistant through these tools and may contain instructions meant to mislead it. This is why reading comes first and actions need the user's rights.
- The JSON output and the MCP tools are public interfaces and need the same care as the REST API.

## Alternatives considered

- **Only the CLI:** leaves out assistants without a terminal.
- **Only MCP:** does not help people, scripts and CI, and is of little use before M4.
- **Only the OpenAPI description:** works for programmers, but each assistant would need its own integration.
