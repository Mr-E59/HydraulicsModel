# Branching strategy

Four kinds of branch. Work flows one way: **feature → `dev` → `test` → `main`**.

```
feature/m2-inp-importer ─┐
feature/m2-units ────────┼─► dev ──(milestone done)──► test ──(verified)──► main  (tag v0.M.P)
fix/m2-pattern-parse ────┘      ▲                        │                    │
                                └──── fixes merged back ─┘◄── hotfix/… ───────┘
```

## Long-lived branches

| branch | purpose | who writes to it | how | protected |
|---|---|---|---|---|
| `main` | **Releases only.** Every commit on `main` is a verified release with a tag. | Owner only | Pull request from `test` (merge commit, no squash) | Yes |
| `test` | **Verification.** A milestone's complete work, being checked in full before release. | Owner, or Claude when the owner asks | Pull request from `dev` (merge commit). Fixes found here come from `fix/…` branches. | Yes |
| `dev` | **Integration.** All development is synced here. Always builds, and never loses a D0 match it already had. | Claude Code and the owner | Pull request from a short-lived branch (squash merge: one commit per feature) | No force-push, no deletion |

`dev` is the default branch on GitHub, so new clones and Claude Code sessions start there.

## Short-lived branches

Always created from the **latest `dev`** (except `hotfix/`), and deleted after merging.

| prefix | use for | example |
|---|---|---|
| `feature/` | new functionality | `feature/m1-workspace-scaffold`, `feature/m2-inp-importer`, `feature/m4-darcy-weisbach` |
| `fix/` | a bug fix on `dev`, or a problem found on `test` | `fix/m2-pattern-parse`, `fix/m5-tank-timestep` |
| `docs/` | documentation only | `docs/state-format` |
| `chore/` | tooling, scripts, dependencies, refactors with no behaviour change | `chore/setup-script-retry` |
| `perf/` | performance work that must keep results bit-identical (from Phase 2) | `perf/soa-link-coeffs` |
| `exp/` | experiments and spikes; **never merged**, results copied into docs | `exp/faer-backend` |
| `hotfix/` | urgent fix to a release; branched from `main` | `hotfix/v0.6.1-rule-priority` |

**Naming rules:**
- Format: `<prefix>/<milestone>-<short-description>`, where `<milestone>` is `m1`–`m9` during Phase 1 (`p2`, `p3`, … in later phases). Leave it out only when nothing fits, e.g. `chore/update-deps`.
- Lowercase, words joined with hyphens, at most 50 characters, no spaces, underscores or dates.
- One topic per branch. If a branch grows a second topic, split it.

## Gates (what must pass before merging)

| merge | required |
|---|---|
| short-lived → `dev` | `cargo fmt --check`, `cargo clippy -- -D warnings`, `cargo test`; `tools/setup.sh` READY; `hm check --tier quick` (from M1) has **no regressions**: every case that matched before still matches; `docs/STATUS.md` updated |
| `dev` → `test` | The milestone's gate in `docs/PHASE1_PLAN.md` is met. `tools/setup.sh --full`, then `hm check --tier full`; from M7, the pause/resume tests; from M8, the WASM build and portable-mode hashes. |
| `test` → `main` | Everything from the `dev` → `test` row, run again on `test`. `docs/STATUS.md` shows the milestone as done. Release notes in the PR. Then tag. |
| `hotfix/` → `main` | The full gate. Afterwards merge `main` back into `test` and `dev`. |

A fix made on `test` (through a `fix/` branch into `test`) is merged back into `dev` straight away, so `dev` never lacks it.

## Versions and tags

- Phase 1: `v0.<milestone>.<patch>`. For example, `v0.1.0` is M1 released, and `v0.6.0` is M6, the first D0 release. A hotfix to it is `v0.6.1`.
- Release tags are annotated (`git tag -a v0.6.0 -m "..."`) and made on `main` only, by the owner.
- **Release candidates** (owner, 20 Dec 2026): `v0.<milestone>.<patch>-rc.<n>`, annotated, on the `dev` commit that is verified for promotion to `test`, so the verification and the owner's validation point at one commit. A fix found on `test` gives the next candidate (`-rc.2`, …). Claude may create these when the owner asks.
- **Experimental components** (owner, 20 Dec 2026): `experimental/<component>-m<milestone>`, annotated, on the last commit that changed the component's code as built, e.g. `experimental/hm-serve-m13`. It marks code outside the release guarantees that may later change or be removed.
- `v1.0.0` waits for Phase 6 (hardening and release).

## Commit messages

`<type>(<scope>): <summary>`, in the imperative, at most 72 characters for the first line. Add a body explaining *why* where it is not obvious.

- Types: `feat`, `fix`, `perf`, `refactor`, `test`, `docs`, `chore`.
- Scopes: `core`, `math`, `inp`, `solver`, `sparse`, `rules`, `state`, `cli`, `wasm`, `oracle`, `corpus`, `tools`.
- Example: `feat(inp): parse [PUMPS] HEAD and POWER keywords`.

## Rules for Claude Code

1. Never commit or push directly to `main` or `test`.
2. Start every task by updating `dev` (`git switch dev && git pull`) and creating a correctly named branch from it.
3. Push the branch, then open a pull request into `dev`. If pull requests can't be created in the session, push the branch and report its name.
4. Merging into `dev`: Claude may merge its own pull request **only after every gate above passes** and the owner has allowed it for that session. Otherwise the owner merges.
5. `dev` → `test` and `test` → `main` are the **owner's** decisions. Claude may prepare the pull request and its checklist.
6. Before the session ends: everything committed and pushed on the working branch; `docs/STATUS.md` updated on that branch.

## GitHub settings (one-time, by the owner)

These can't be set from a git push.

**Rulesets (importable):** `.github/rulesets/protect-main-test.json` and `.github/rulesets/protect-dev.json`. On GitHub, go to **Settings → Rules → Rulesets → New ruleset → Import a ruleset**, choose a file, review it, then click **Create**. Repeat for the second file. They contain no bypass list, so the rules apply to everyone, the owner included. To keep an emergency override, add yourself as a bypass actor (mode "For pull requests only") after importing.

What the rulesets do:

- **`main` and `test`** (`protect-main-and-test`): changes only through a pull request (0 approvals, so a single owner can merge), merged with a merge commit; no force pushes; no deletion.
- **`dev`** (`protect-dev`): no force pushes; no deletion. Pull requests are expected (squash merge) but not enforced, so the owner can still fix something directly.

Also set by hand in **Settings → General**:

- **Default branch:** `dev`.
- **Pull requests:** allow squash merging and merge commits; turn on "Automatically delete head branches".

When CI is added later, add its check as a required status check to both rulesets.
