# Changelog

All notable changes to Agata are listed here, in the format of [Keep a Changelog](https://keepachangelog.com/en/1.1.0/). Changes before this file existed are in the git history.

## [Unreleased]

### Added

- FEEL expressions support dates, times and durations: `@"…"` literals, `date`, `time`, `date and time`, `duration`, `years and months duration`, `now` and `today`, with comparison, arithmetic and properties such as `.year` (#9).

### Changed

- A user task whose candidate users or candidate groups exceed `max_list_items` across its `candidateUsers`/`candidateGroups` attributes and `potentialOwner` elements is rejected at deployment with `value-too-long`, instead of failing when the candidates are evaluated (#30).
- `jiff` replaces the unmaintained `chrono`; the exception in `deny.toml` is gone (#9).
- Development: `/pipeline <issue>` runs every issue through five fixed stages and replaces `/design`, `/feature`, `/fix`, `/review` and `/release`; `CLAUDE.md` is restructured (#21).
