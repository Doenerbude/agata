# Changelog

All notable changes to Agata are listed here, in the format of [Keep a Changelog](https://keepachangelog.com/en/1.1.0/). Changes before this file existed are in the git history.

## [Unreleased]

### Added

- `agata check <file>` reports the problems of a BPMN model and its FEEL expressions, and `agata feel <expression>` evaluates an expression with variables from JSON. Both work without a database and a running engine, print JSON with stable codes with `--json`, and have separate exit codes for errors, wrong usage and unreadable files. JUEL expressions are counted but not checked yet. See [docs/cli.md](docs/cli.md) and ADR-0050 (#54).
- FEEL supports the context functions `get value`, `get entries`, `context`, `context put` (also with a path of keys) and `context merge`, the date functions `day of year`, `day of week`, `month of year` and `week of year` (ISO 8601), `is`, and the range functions `before`, `after`, `meets`, `met by`, `overlaps`, `overlaps before`, `overlaps after`, `finishes`, `finished by`, `includes`, `during`, `starts`, `started by` and `coincides`. Keys and copied entries count towards the step and size limits. The function `range`, which reads a range from text, is not supported (#41).
- FEEL supports filters by position (`orders[1]`, `orders[-1]`) and by condition (`orders[total > 100].id`, `numbers[item > 2]`), also on a single value, and `instance of` for the built-in types, including `list<…>`, `context<…>`, `range<…>` and `function<…>`. Every element counts towards the step limit. Types defined by a DMN model are not supported yet and are rejected at deployment (#40).
- FEEL supports the list functions `list contains`, `count`, `min`, `max`, `sum`, `mean`, `median`, `mode`, `stddev`, `product`, `all`, `any`, `sublist`, `append`, `concatenate`, `insert before`, `remove`, `list replace`, `reverse`, `index of`, `union`, `distinct values` and `flatten`. Sums and averages are exact and rounded once, and every function counts towards the step and size limits. `list replace` with a function argument is not supported (#39).
- The README says why Agata exists, what it will not do, and when another engine fits better (#45).
- FEEL supports `for` (also with `partial`), `some` and `every` over lists and over ranges of whole numbers and dates (#38).
- FEEL supports `matches`, `replace` and `split` with the regular expression syntax of XPath and the flags `s`, `m`, `i` and `x`. Back-references and Unicode blocks such as `\p{IsBasicLatin}` are not supported and give `null` with a warning, as does other syntax that XPath does not have. A pattern that is too large or nested too deeply is an error, and compiling, searching and the size of results count towards the limits (#37).
- FEEL supports the number functions `number`, `decimal`, `floor`, `ceiling`, `round up`, `round down`, `round half up`, `round half down`, `abs`, `modulo`, `sqrt`, `log`, `exp`, `odd` and `even`, and `**` accepts fractional exponents. Results have 34 digits; a result that does not exist is `null` with a warning (#36).
- Access for AI assistants is part of the requirements: a CLI and an MCP endpoint, with their order and safety rules in ADR-0051 (#53).
- FEEL supports the string functions `string`, `string length`, `substring`, `substring before`, `substring after`, `upper case`, `lower case`, `contains`, `starts with`, `ends with` and `string join`. Positions and lengths count characters, not bytes, and every function counts towards the step and size limits. `string` writes lists, contexts and ranges as FEEL literals (#35).
- FEEL built-in functions accept named arguments, such as `date(year: 2026, month: 1, day: 2)`. Unknown, missing, repeated and mixed arguments are rejected at deployment, and a misspelled or missing function name with spaces, such as `string lenght(x)`, is reported as an unknown function with its position (#34).
- The engine can convert between expression results and process variables, and evaluate the source of a mapping, which may also be `null`. Numbers keep every digit, lists and contexts keep the type of every entry, and times and durations become ISO 8601 text. A date and time with a zone name is stored with its offset, without the name (ADR-0048). What cannot be stored, such as a range, an offset over 14 hours or a value beyond the depth limit or the size limit of 16 MiB, is an error. Mappings and variable storage will use this from M3 and M4 on (#27).
- The engine can turn expression results into identifiers (topic, assignee, candidates, references, keys, tenant), priorities and due or follow-up dates. Evaluated identifiers pass the same check as literal ones, a result of the wrong type is an error, the candidates of one field share their limits, and a date without an offset is in the configured default zone. Dates must lie between year 1 and the end of the timestamp range (ADR-0047). Tasks will use this from M3 on (#26).
- The engine can evaluate gateway conditions. They are strict: only `true` and `false` are accepted, anything else is an error that carries the FEEL warnings. `now()` and `today()` follow the engine's clock and a configurable time zone, UTC by default (#25).
- Names in FEEL messages are escaped and shortened, comparing contexts counts towards the step limit, `if` with a `null` condition adds a warning, and dropped warnings are marked by a final one (#25).
- The FEEL expressions of a process model can be compiled, and all their mistakes are reported together with element ID, line and column (`feel-syntax`, `feel-unknown-function`, `feel-wrong-arguments`, `feel-unsupported`, `feel-limit`). Deployment will use this from M4 on; JUEL is not translated yet. The size of the FEEL sources of a process, the work to resolve names and the number of reported errors are limited (ADR-0046). The position where an expression starts is found behind CDATA markers, comments and CRLF line breaks; list items on later lines of a `potentialOwner` can still be off with CRLF (#24).
- `LICENSE.md` with the Apache 2.0 text, a security policy in `SECURITY.md`, and a section for new contributors in `CONTRIBUTING.md` (#33).
- FEEL expressions support dates, times and durations: `@"…"` literals, `date`, `time`, `date and time`, `duration`, `years and months duration`, `now` and `today`, with comparison, arithmetic and properties such as `.year` (#9).

### Changed

- The planned translation of JUEL to FEEL is checked against the source of Camunda 7 and Operaton. ADR-0039 is corrected, `docs/plans/juel-table.md` lists the evidence and the results of both languages, and ADR-0053 lets `null` behave as in Camunda 7 in expressions from JUEL and makes every other operation without a result an error (#71).
- The step limit of FEEL is measured: at the default of 1,000,000 steps, none of almost 600 measured cases took more than about 0.75 s in a release build. The prices follow the measured cost: `+`, `-` and `*` of numbers cost one step more, `**` 6 instead of 4 per bit of a whole exponent, and `/`, which is faster now, 10 instead of 30. Finding a key or a variable costs the same everywhere, by the size of the context; `get value`, comparing contexts and the functions that copy contexts become cheaper. Results and defaults do not change (#42).
- An empty `AGATA_CONFIG` counts as not set, and the help no longer shows the value of the variable (#54).
- Charge `/` 30 more steps, `odd` and `even` 10, long names and context keys by their length, and name lookups by the scopes they search, towards the step limit, because loops repeat them (#38).
- Development: `/autorun` chooses Opus or Sonnet per issue by its complexity (#62, ADR-0052).
- Charge powers by their size towards the step limit (#36).
- Bound the work of parsing numbers: the cost of reading a long number now grows with its length only (#36).
- The README says what works today and what is planned, and its quick start describes each step and the expected result (#44).
- Comparing FEEL contexts counts key comparisons exactly towards the step limit (#35).
- `jiff` replaces the unmaintained `chrono`; the exception in `deny.toml` is gone (#9).
- Development: `/pipeline <issue>` runs every issue through five fixed stages and replaces `/design`, `/feature`, `/fix`, `/review` and `/release`; `CLAUDE.md` is restructured (#21).

### Fixed

- A FEEL expression with commas, such as `=["a","b"]`, is no longer cut apart in `candidateUsers`, `candidateGroups` and `potentialOwner` (#29).
- The limit of 256 candidate users and 256 candidate groups now applies to each of them per task over all sources (`camunda:candidateUsers`/`Groups` and every `potentialOwner`), so too many candidates fail at deployment. A model with more than 256 spread over several sources parsed before and is now rejected (#30, ADR-0049).
