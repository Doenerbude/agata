# Checklist for developers and reviewers

Most findings of earlier reviews were of these kinds. The developer goes through the list before the last commit and names in the report what does not apply. The reviewer checks it first.

**Limits**
- Does every limit count everything that grows, also over many commands, and not only within one?
- Is work charged or limited before it is done and before memory is used? Does any work grow with the square of the input?
- What happens to data that already exists when somebody lowers a limit? It can still be loaded, and an instance can always be canceled.

**Start, crash and several nodes**
- The database is not ready yet, answers slowly, or goes away in the middle.
- A node freezes or dies between two steps: what does it keep locked, and for how long?
- Two nodes with different versions or settings work on the same data.

**Damaged or hostile data**
- Stored data is checked like input: errors, no panics. One damaged row does not block other instances.
- Error messages and logs have no values and no secrets; names are quoted and shortened.

**Formats that stay** (database, API, files)
- Can it grow without breaking old readers? What must never change, and which test guards that?

**Tests**
- Was each new test red first? Can it pass without testing anything (early return, filter, any error accepted)?
- Do random tests really reach the hard cases? Count them.
- Is each claim in the changelog, the plan and the ADRs tested or marked as not tested?

**Better than Camunda 7, not a copy of it** (P8)
- Do existing models or workers depend on this behavior? Then keep it. Otherwise: is there a better way, and does the document say why?
