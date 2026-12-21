# Contributing to Agata

## Git workflow

`main` is always releasable. Every change reaches it through a pull request.

1. **Branch** from an up-to-date `main`: `git fetch && git switch -c fix/<slug> --no-track origin/main`.

   | Prefix | Use |
   |---|---|
   | `feat/` | new behavior |
   | `fix/` | bugs and small changes |
   | `design/` | decisions and ADRs, no production code |
   | `chore/` | tooling, CI, dependencies |
   | `release/` | release preparation |

2. **Commit** in small, green steps. Use the imperative mood, and cite requirement IDs or ADRs where useful.
3. **Check locally** before pushing:

   ```sh
   cargo fmt --all --check
   cargo clippy --workspace --all-targets --locked -- -D warnings
   cargo test --workspace --locked
   cargo deny check && cargo audit          # if dependencies changed
   cd web && npm run lint && npm run build  # if web/ changed
   ```

4. **Open a pull request**: `git push -u origin HEAD && gh pr create`.
5. **Merge** when CI is green: `gh pr merge --merge --delete-branch`. Only merge commits are allowed, so the individual steps stay in the history.

If `main` moved in the meantime, run `git fetch && git merge origin/main` on your branch and push again.

**ADR numbers:** if two branches use the same number, the one merged later renumbers its ADR.

## Branch rules for `main`

- Changes only through pull requests, for administrators too. No approval is required, but review threads must be resolved.
- These checks must pass on a branch that is up to date with `main`: `Rust (ubuntu-latest)`, `Rust (windows-latest)`, `Supply chain`, `Web`.
- No force pushes and no deletion.

The rules are defined in `.github/rulesets/main.json`. GitHub does not read that file by itself. After changing it, an administrator applies it:

```sh
id=$(gh api repos/{owner}/{repo}/rulesets --jq '.[] | select(.name == "main") | .id')
gh api -X PUT "repos/{owner}/{repo}/rulesets/$id" --input .github/rulesets/main.json
```

If a CI job is renamed, update the ruleset too. Otherwise pull requests wait forever for the old name.
