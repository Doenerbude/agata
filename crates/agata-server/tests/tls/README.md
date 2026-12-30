# Certificates for tests

Only `tests/cli_server.rs` uses these files. Nothing else trusts them.

- `ca.pem`: a certificate authority made for the tests. Its key does not exist any more, so nobody can sign another certificate with it.
- `server.pem` and `server.key`: a certificate of this authority for `127.0.0.1`, and its key. The key is public on purpose and protects nothing.
