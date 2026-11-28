# Waiting, Recovery & Worktree Reclamation

See [SKILL.md](../SKILL.md) for normal coordination rules. Diagnose errors before retrying, and never overwrite uncommitted work belonging to the user or another session.

## Scope Conflicts and Waiting

When task dependencies allow independent execution and you have not modified files yet, finish the blocked session as `superseded` and start a new isolated session with `--worktree new`. Otherwise wait for blocking scopes to clear:

```sh
coord wait --id ID --timeout-minutes 480 --json
```

- Expanding scopes when blocked retains previously held subpaths; edit only within `held_scopes` while waiting, or narrow scopes via `coord update` to unblock immediately. Once conflicts clear, `wait`, `heartbeat`, or `update` (without an explicit `--status`) automatically transitions conflict-blocked sessions back to `working` and completes any `preparing` worktree setup. Sessions explicitly paused via `update --status blocked` stay `blocked` until `update --status working` is passed.
- `coord wait` recomputes live scope dependencies on every poll and aborts with `scope-wait-cycle` if a reachable cycle exists (`details` lists the cycle edges and overlapping paths while preserving `held_scopes`). Narrow scopes or coordinate execution order rather than restarting the same wait.
- Run `coord wait` using your agent harness's managed background command tool with an explicit timeout—never spawn unmanaged detached background loops. `wait` automatically renews the session lease while polling. Re-verify `record.held_scopes` after `wait` exits; timeouts (`wait-timeout`) grant no additional permissions.

## Blocked Integration

When `coord finish --result completed` reports `integration-target-busy` or `integration-target-dirty`, leave the target worktree untouched and wait:

```sh
coord wait --id ID --integration --timeout-minutes 480 --json
```

`wait --integration` renews the lease until the target worktree is both clean and free of active writers; it does not run integration itself. Once it returns `0`, re-run `coord finish --id ID --result completed --summary "..." --json`. If dirty files in the target belong to the user or unregistered edits, do not commit, stash, or clean them on the user's behalf—report the blocker if human action is needed.

When `finish` fails with `merge-conflict`, conflict detection happened purely in the Git object store (`git merge-tree --write-tree`), leaving both worktrees and indexes clean. Fetch/merge or rebase against the target branch's latest commit inside your own managed worktree (expanding `--add-scope` first if conflict resolution requires touching additional paths), re-run project checks, commit, and retry `finish`.

## Pauses and Interruptions

After a long pause, harness restart, or context compaction, run `coord list --json` before writing. Confirm your `ID` is still active on the expected `worktree` and `branch`, then run `coord heartbeat --id ID --json` and inspect the fresh output. If the lease has expired, follow the next section.

- **Interrupted worktree creation (`workspace-creation-incomplete`)**: Retry `coord start` with the exact same `--task`, `--scope`, and `--worktree new --session-id ID`. Recovery only adopts an existing directory/branch matching the persisted session identity and base commit—never delete a mismatched directory to force recreation.
- **Interrupted integration or archive**: Retry `coord finish` with the exact same `--id`, `--result`, and `--summary`. `coord` persists `pending_integration` (`source_commit`, `target_base`, `integrated_commit`) before advancing the target branch, so retries verify commit ancestry against the saved snapshot rather than blindly merging again. If the target already contains the source commit without a saved snapshot, `coord` stops with `integration-snapshot-unknown` for human inspection.

## Expired Leases (`--resume-from`)

Expired active sessions are archived as `abandoned` on `coord cleanup` or the next write operation and cannot be renewed under their old ID. Run `coord list --history-limit 0 --json` first to inspect remaining work, branches, and active leases. Plain shared-worktree tasks simply run a fresh `coord start`; unfinished managed worktrees must be adopted via `--resume-from`:

```sh
coord start --task "Resume feature" --scope src/feature --scope tests/feature --resume-from OLD_ID --json
```

- Must be invoked from either the recorded source or target worktree with all required scopes declared explicitly. Creates a new `session_id` and lease (`resumed_from: OLD_ID`), reusing the existing managed worktree, branch, `base_commit`, and integration target without moving or cleaning any uncommitted files.
- Requires `OLD_ID` to be archived (not `completed`) with `workspace.state != "preparing"`, clean ledger health, no active writers in the source worktree, and unbroken ancestry from `base_commit` on both source and target branches. If `OLD_ID` was already resumed by a newer session, inspect and resume the latest session in the chain instead.
- `--resume-from` cannot be combined with `--worktree new`.

## Worktree Reclamation

Successful integration intentionally leaves the `coord/<ID>` branch and `coord-worktrees/<ID>` directory in place for post-merge verification and auditability. To reclaim disk space later, inspect leftover worktrees via `coord worktrees --json` (preview with `coord worktrees prune --dry-run --json`) and run `coord worktrees prune [--all] --json` (or press `w` then `x`/`X` in `coord dashboard`), which runs non-forced `git worktree remove` and `git branch -d` strictly on `reclaimable` entries from outside the worktree being removed. Never use `--force` or `-D` without explicit user review.
