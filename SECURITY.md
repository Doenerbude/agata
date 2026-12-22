# Security policy

## Reporting a vulnerability

Please report vulnerabilities **in private**, not in an issue, a pull request or a comment:

1. Open the [Security tab](https://github.com/Doenerbude/agata/security) of this repository.
2. Choose **Report a vulnerability**.

Only the maintainers and you can see the report. Useful details are:

- the commit or version, and the affected part (for example the BPMN parser, FEEL or the REST API)
- the steps to reproduce it, if possible with a small model or expression
- what an attacker gains from it

Agata is maintained in spare time. We try to answer within a week, tell you whether we can confirm the problem, and agree with you on when to publish it. If you like, we name you in the advisory.

## Supported versions

There is no release yet. Fixes go into `dev`. This section will list the supported versions after the first release.

Agata is under development and not ready for production.

## What counts

BPMN and DMN models, expressions and process variables are untrusted input. A model or value that crashes Agata, uses unbounded time or memory, or reaches data it should not reach is a vulnerability.

Found a problem in a dependency? Please report it to that project. Tell us too if Agata is affected.
