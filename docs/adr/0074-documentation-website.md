# ADR-0074: GitHub Pages for the documentation

- **Status:** Accepted
- **Date:** 2026-12-29
- **Source:** Project owner, 2026-12-29 (prepare a wiki or GitHub Pages)

## Context

The documentation is in `docs/`, for users and for contributors. It has no start page, and readers find it only through the repository.

## Decision

GitHub Pages publishes the folder `docs/` of the branch `dev`. `docs/index.md` is the start page. GitHub builds the site with its built-in Jekyll, so there is no workflow and no new tool.

## Consequences

- There is one source. A change of the documentation goes through a pull request with the code, as before.
- The website describes `dev`, not the last release. This is to be decided again with the first release that others use.
- Everything in `docs/` is on the website, also plans and ADRs. It is public in the repository already.
- Links to files outside `docs/` must be full URLs.

## Alternatives considered

- **The wiki of GitHub:** a repository of its own, without pull requests and CI. It would be a second copy that gets outdated.
- **mdBook or Docusaurus:** a better navigation and search, but one more tool and workflow. Possible later with the same files.
