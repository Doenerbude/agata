# ADR-0071: AGPL 3.0 license

- **Status:** Proposed
- **Date:** 2026-12-26
- **Source:** Decision of the project owner, 2026-12-26; NFR-13, D6. Supersedes ADR-0009

## Context

ADR-0009 chose Apache 2.0 and accepted that anybody can offer a closed version of Agata. The owner now prefers that improvements to Agata stay open, also when somebody offers a changed version only as a service. All code so far belongs to the owner, and there is no release yet, so the change is easy now and gets harder with every contribution.

## Decision

1. All code and documents of Agata are licensed under the **GNU Affero General Public License, version 3 only** (`AGPL-3.0-only`). "Only" keeps the choice of a later version with the owner.
2. **Additional permission** under section 7 of the AGPL: Agata may be combined with the bpmn.io libraries (bpmn-js, dmn-js, form-js) and passed on together with them, although their license requires a visible logo. The text is in the README.
3. Dependencies must be compatible with the AGPL 3.0. The allow list in `deny.toml` still has only permissive licenses; the AGPL is allowed for the crates of Agata alone.
4. Client libraries and SDKs, once they exist, are to get a permissive license, so that applications of any license can talk to Agata (P7).

## Consequences

- Whoever passes on Agata, or lets others use a **changed** version over a network, has to offer them its source code under the AGPL.
- Running an unchanged Agata is free for everyone, also in companies.
- We regard process models, and workers and applications that only talk to the REST API, as separate works that keep their own license.
- A program that embeds the engine as a library (ADR-0006) and is passed on has to be available under the AGPL as a whole. This makes the library less attractive for closed products.
- Some companies do not allow AGPL software. This costs adoption (P7) and is accepted.
- Versions published before this change stay available under Apache 2.0.
- Contributions come in under the AGPL. Offering Agata under another license as well would then need the consent of every contributor, or a contributor agreement. This is open.

## Alternatives considered

- **Apache 2.0** (ADR-0009): the widest adoption, but closed forks and services are allowed.
- **MPL 2.0:** changed files stay open when they are passed on, but not when they are only offered as a service.
- **BSL and similar:** forbid competing services, but are not open source.
- **AGPL-3.0-or-later:** others could also use Agata under later versions, whose text is unknown today.
