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

## Note: the server hosts the UI (2026-12-26, #156)

Decided during the implementation, reported to the owner on 2026-12-26.

1. `crates/agata-server/build.rs` puts the files of `web/dist` into the binary, or none if it has not been built, so Rust still builds and tests without Node.js. A short build script does this without a new dependency. Without the files, the start page says how to get the UI.
2. A path without a route of the API is a file, or a page of the UI (`index.html`) if the browser asks for HTML. Programs with a wrong address get `404 no-such-route` instead of a page, and so does everybody below `/api`, `/health` and `/engine-rest` and for a missing file below `/assets/`. Only `GET` and `HEAD` are allowed. Paths are compared as they come: nothing is decoded or resolved, and nothing is read from disk at run time.
3. Files below `assets/`, which have a hash in their names, may be cached for a year (`immutable`). All other files are `no-cache`, and answers of the API are `no-store`.
4. Every answer to a request that the server can read has a Content-Security-Policy that allows only files of the server itself, without inline scripts or styles and without frames, and `X-Content-Type-Options`, `X-Frame-Options`, `Referrer-Policy`, `Cross-Origin-Resource-Policy` and `Cross-Origin-Opener-Policy`. There is no `Strict-Transport-Security`, because the server speaks no TLS; a proxy with TLS adds it. The rules for `Host` and `Origin` (ADR-0069) also apply to the UI.
5. So the UI must not use inline styles in HTML, `<style>` elements added by scripts, or `data:` URLs. Styles that scripts set through the DOM work, which React and the diagrams of bpmn-js do. The stylesheet of bpmn-js has a `data:` image, and the modeler of bpmn-js has inline styles in some icons: check this before using them.
6. There is no compression and no `ETag` yet.

## Note: the first pages (2026-12-26, #157)

Decided during the implementation.

1. The types of the API are generated from `docs/openapi.json` by a short script (`npm run types`) and committed; a test fails if they are old. The client itself is a few functions. The usual generators need the compiler API of older TypeScript versions.
2. The first pages use native elements instead of shadcn/ui, because nothing in them needs more. shadcn/ui stays the choice for controls that the browser does not have, such as menus.
3. Vitest runs the tests of the logic in CI. The main path was tried by hand in a browser; browser tests in CI are open.

## Note: diagrams (2026-12-26, #158)

Decided during the implementation.

1. bpmn-js is in a chunk of its own, which only the pages with a diagram load. The Content-Security-Policy stays as it is.
2. The module of bpmn-js for the way into subprocesses is left out: it builds HTML and links from names and IDs of the model, and `bpmn-js.css` has a `data:` image for it. Subprocesses need a replacement when the engine can run them.
3. A model is cleaned after parsing and before drawing: colors are removed, long names are cut, and coordinates that no screen can show are refused. The file itself does not change.
4. A large model is drawn only when somebody asks for it.
