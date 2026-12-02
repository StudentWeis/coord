---
name: coord
description: Coordinate concurrent Git repository tasks across agents—inspect active leases, claim write scopes, isolate in managed worktrees, and integrate safely. Run a read-only check before investigating too.
---

# Repository Coordination

Workflow: **inspect state → register & verify grant → work & validate → finish or integrate**. Run repository coordination commands inside the target repository. See [Command & Output Reference](references/commands.md) for environment requirements, global multi-project views, history queries, dashboard shortcuts, and JSON output fields.

## 1. Inspect State and Choose a Workspace

Start by running `coord list --json` to inspect the current workspace snapshot (`repo_state`) and active leases; run `git status --short --branch` only when you need the exact dirty file list. `coord list` is strictly read-only: it never initializes a ledger or auto-archives expired leases (expired active records appear with `"expired": true`). Read-only tasks do not register or finish a lease: if target paths overlap another session's `held_scopes` or `repo_state.dirty` is `true`, distinguish in-flight edits from the committed baseline in your analysis. If inspection is blocked by sandbox restrictions, report the limitation and continue read-only—never assume no other sessions exist.

- **Default to the current worktree.** When a task can proceed independently despite overlapping scopes, or needs an isolated branch or clean test baseline, state the reason briefly and pass `--worktree new` autonomously—do not prompt the user every time, and do not create a worktree merely to split commits.
- **Do not use a new worktree to bypass an unfinished dependency.** Wait or coordinate instead. Managed worktrees branch from current `HEAD` without carrying uncommitted changes; never copy a dirty tree, and never run `stash`, `reset`, `clean`, or move someone else's edits.
- **Worktrees do not isolate external state** (installed binaries, databases, running servers, ports); coordinate those explicitly. Choose the workspace before writing; if isolating mid-task, review and preserve existing edits first.

## 2. Register and Verify Granted Scopes

Register before editing or committing; pass `--worktree new` from the target worktree when isolating:

```sh
coord start --task "Implement feature" --scope src/feature --scope tests/feature --json
```

Record `record.session_id` as `ID`. Perform all subsequent reads, edits, tests, and commits inside the returned `worktree` on the returned `branch`; when using `--worktree new`, do not proceed until workspace creation succeeds, and do not assume a single shell `cd` persists across separate tool invocations. Identity fields are for traceability only—read [Agent Identity & Session IDs](references/identity.md) before passing explicit identity flags, running an unrecognized harness, Qoder, or nested subagents.

- **Write only with an active lease and strictly within `held_scopes`.** A `blocked` session may still retain previously granted subpaths; an empty `held_scopes` list means zero write permission. Refuse to write when `corrupt` is non-empty—command exit code `0` alone does not mean all requested scopes were granted.
- **Scopes are minimal repository-relative POSIX path prefixes** (`src/api` covers `src/api/...`); globs and `..` are rejected. Use `.` only for whole-tree changes or full-worktree verification locks. Overlapping write scopes in the same worktree block; overlaps across separate worktrees emit a warning.
- **Linked worktrees share the primary worktree's `.agent-coordination` ledger.** When overriding via `AGENT_COORDINATION_DIR` or `--state-dir`, every participant must point to the exact same absolute path—never switch ledgers to dodge conflicts. Only `coord` may mutate ledger files; never alter another session or overwrite another agent's or the user's changes (including unregistered edits).

## 3. Work, Renew Leases, and Validate

- **Adjust scopes before touching new paths** via `coord update --id ID --add-scope path --json` or `--remove-scope path` (incremental updates cannot be mixed with full replacement `--scope path`). Re-verify `status`, `held_scopes`, `pending_scopes`, and `worktree` after every `start`, `update`, `heartbeat`, or `wait`.
- **Record milestones, handoffs, or wait reasons** with `coord update --id ID --note "progress or blocker" --json`; update `--task` only if the goal changes, not for step-by-step commentary. Active statuses are `working` (granted) and `blocked` (held back by conflicts or explicit pause). Default lease is 120 minutes (`--lease-minutes` at `start`); renew before expiry with `coord heartbeat --id ID --json`, including during long builds or waits.
- **Run project checks before committing.** Multiple ready tasks may share a commit when appropriate; in a shared worktree, a single actor coordinates staging, hooks, and `git commit` while others avoid mutating the Git index. Pause committing if readiness is unclear—never unstage, bulk-stage (`git add -A`), switch branches, or touch another participant's intermediate files. Scope leases are advisory and do not lock `.git/index` against external tools.

## 4. Finish or Integrate

In a shared worktree, run checks and commit only as requested by the user—`coord finish` does not auto-commit. Managed worktrees (`--worktree new`) authorize creating local commits on the session branch for integration; review your diff against `held_scopes`, pass project checks, commit to the session branch, and run:

```sh
coord finish --id ID --result completed --summary "Changes made and checks passed" --json
```

Managed mode fast-forwards the recorded target branch without creating a merge commit. If `finish` returns `integration-not-fast-forward`, the session stays active. Follow [Blocked Integration](references/recovery.md#blocked-integration) to rebase in the managed worktree, rerun checks, and retry. Both source and target worktrees must be clean, on their expected branches, free of in-progress Git operations (`merge`, `rebase`, `cherry-pick`, `revert`), and the target worktree must have no other active sessions holding scopes—even non-overlapping ones—because integration advances `HEAD` and shifts the test baseline. Integration runs serially under the shared ledger lock, without pushing to remotes.

Managed sessions archive as `completed` only after integration succeeds; integration alone does not prove combined post-merge verification. Follow [Post-Integration Verification](references/verification.md) to verify `record.workspace.integrated_commit`, reporting branch checks and integrated checks separately. Open a new session referencing the prior ID if follow-up fixes are needed.

When encountering scope conflicts, busy integration targets, interruptions, or expired leases, read [Waiting, Recovery & Worktree Reclamation](references/recovery.md) first—do not blindly convert every error into `coord wait`. Never mark incomplete or blocked work `completed`; use `abandoned` or `superseded` and report where preserved work lives. Ask the user only for priority trade-offs, semantic merge conflicts, or missing external prerequisites. Inspect leftover managed worktrees via `coord worktrees --json` (or reclaim merged clean ones via `coord worktrees prune --json`).
