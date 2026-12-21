# ADR-0008: React for the web frontend

- **Status:** Accepted
- **Date:** 2026-12-21
- **Source:** User decision D5, 2026-12-21

## Context

Agata needs one modern web app for operations, tasks, decisions and admin. It must embed the bpmn.io tools (bpmn-js, dmn-js, form-js).

## Decision

The frontend uses React + TypeScript + Vite, with TanStack Router and Query, Tailwind CSS and shadcn/ui. The API client is generated from the OpenAPI spec. In production the server embeds the built UI.

## Consequences

- The largest ecosystem and the most bpmn-js integration examples.
- A larger bundle than leaner frameworks; this is acceptable for an admin UI.

## Alternatives considered

SvelteKit, Solid (leaner, smaller ecosystem). Preact (what Operaton's new webapps use).
