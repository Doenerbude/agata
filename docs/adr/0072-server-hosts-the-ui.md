# ADR-0072: The server hosts the web UI

- **Status:** Proposed
- **Date:** 2026-12-26
- **Source:** Issue #156; UI-1, NFR-7, NFR-8; ADR-0008, ADR-0069. Decided during the implementation, reported to the owner on 2026-12-26.

## Context

ADR-0008 embeds the built UI in the binary. The workspace must still build and test without Node.js, and the UI runs next to an API that has no sign-in yet, so the browser has to be protected.

## Decision

1. `crates/agata-server/build.rs` puts the files of `web/dist` into the binary, or none if it has not been built. Without them, the pages say how to get the UI.
2. Every path that has no route of the API answers with a file, or with `index.html`. Paths below `/api`, `/health`, `/engine-rest` and missing files below `/assets/` are `404 no-such-route`. Only `GET` and `HEAD` are allowed. Paths are compared as they come: nothing is decoded or resolved, and nothing is read from disk at run time.
3. Files below `assets/`, which have a hash in their names, may be cached for a year (`immutable`). All others, also `index.html`, are `no-cache`.
4. Every answer to a request that the server can read has a Content-Security-Policy that allows only files of the server itself, without inline scripts or styles and without frames, and `X-Content-Type-Options`, `X-Frame-Options`, `Referrer-Policy: same-origin` and `Cross-Origin-Resource-Policy: same-origin`. There is no `Strict-Transport-Security`, because the server speaks no TLS; a proxy with TLS adds it.
5. The rules for `Host` and `Origin` (ADR-0069) also apply to the UI.

## Consequences

- One binary and one image are enough.
- The UI must not use inline styles in HTML, `<style>` elements added by scripts, or `data:` URLs. Styles that scripts set through the DOM (React, the diagram of bpmn-js) work. A library that needs more has to be checked, and the policy changes only with this decision. The stylesheet of bpmn-js has a `data:` image, so showing diagrams may need `img-src data:`.
- A binary that was built before the UI has none. The UI is built first (CONTRIBUTING.md).
- There is no compression and no `ETag`: a browser loads files without a hash again each time.

## Alternatives considered

- **`rust-embed`:** more dependencies for what a short build script does.
- **Read the files from a folder at run time:** two things to deploy that can differ, and paths of requests would reach the file system.
- **`'unsafe-inline'` for styles:** not needed, and it would allow injected styles.
