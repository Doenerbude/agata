# ADR-0069: Without sign-in, the server only listens on this computer

- **Status:** Accepted
- **Date:** 2026-12-23
- **Source:** Plan `docs/plans/m4-store-and-api.md` (issue #103); NFR-7, IAM-3, ADO-3; ADR-0051

## Context

From M4 on, the API can deploy, start and cancel processes. Sign-in comes with M7. Until then, everybody who reaches the server may do everything.

## Decision

1. The default address is `127.0.0.1:8080`.
2. On any other address, the server only starts with `allow_unauthenticated = true` (`AGATA_ALLOW_UNAUTHENTICATED`). Otherwise it ends with an error that explains the choice. With it, every start logs a warning.
3. The `Host` header must be an IP address, `localhost`, or a name in `allowed_hosts`. This stops websites that let their own name point to this computer. Health checks are exempt.
4. A request with an `Origin` header must come from the server's own address or one in `allowed_origins`. There are no CORS headers for others.
   **Note (2026-12-24, #114; decided during the implementation, reported to the owner on 2026-12-24):** an origin is the server's own if it is `http://` and equals the `Host` header, because the server speaks no TLS. Behind a proxy with TLS, the website has to be in `allowed_origins`. Only those origins get CORS headers.
   **Note (2026-12-24, #114; decided during the implementation, reported to the owner on 2026-12-24):** browsers leave out `Origin` in some requests, for example for images, but say `Sec-Fetch-Site: cross-site`. Such a request is refused, too, unless somebody follows a link to the server (`GET` with `Sec-Fetch-Mode: navigate` and `Sec-Fetch-Dest: document`). All answers have `X-Content-Type-Options: nosniff`.
5. In Docker, the server has to listen on all addresses of the container. The Compose file therefore sets the permission, and publishes the ports of Agata and PostgreSQL only on `127.0.0.1`. The image itself does not set it.
6. For the UI in development on `:5173`, the Vite proxy keeps the `Host` header of the browser (`changeOrigin: false`). `Host` and `Origin` then fit each other, and no exception is needed.
7. With M7, sign-in replaces the permission; points 3 and 4 stay.

**Note (2026-12-24, #114; decided during the implementation, reported to the owner on 2026-12-24):** as nobody signs in, a client is its address: an IPv4 address or an IPv6 `/64` network. One client gets only a part of the connections and of the memory for requests and answers, and one that sends or receives too slowly loses its connection. The limits are in `docs/api.md`. `axum::serve` has no such settings, so the server uses `hyper` directly, which `axum` is built on.

## Consequences

- Nobody opens a server without sign-in by accident, also not with `docker run`.
- `docker run` needs one more setting, and other containers need `allowed_hosts`.
- Everybody with an account on the same computer can still use the API.
- **A reverse proxy or tunnel on the same computer opens the server to others without this permission**, because its requests come from this computer. The user guide and `agata.toml` have to say so: before M7, such a proxy must do its own sign-in.

## Alternatives considered

- **Only a warning in the log:** nobody reads it.
- **One fixed API key from M4 on:** protects more, but is a sign-in of its own that M7 would have to replace, and the UI would need a place for it.
- **Move sign-in ahead of M4:** nothing to protect yet, and it delays the first process that runs.
