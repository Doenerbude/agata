# ADR-0019: OIDC as the primary authentication

- **Status:** Accepted (confirmed by project owner 2026-12-21)
- **Date:** 2026-12-21
- **Source:** Requirements IAM-1…IAM-3, architecture §8

## Context

Camunda 7 uses its own user database or LDAP. Modern organizations use an identity provider such as Keycloak, Entra ID or Auth0.

## Decision

Users authenticate via OIDC/OAuth2 (JWT validated against the cached JWKS), and groups and tenants are mapped from token claims. Workers use API keys (stored as argon2 hashes) or client credentials. A built-in user store exists for development and small setups. LDAP sync is a later option (IAM-6).

## Consequences

- Enterprise-friendly, and Agata does not need password management in production.
- Local development needs either the built-in store or a dev IdP.

## Alternatives considered

A built-in user database as the primary store (security burden). LDAP first (legacy).
