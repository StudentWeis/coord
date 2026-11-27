# Post-Integration Verification

Archiving a managed session as `completed` means its commits were integrated into the target branch—it does not prove combined verification on the merged tree. Always tie post-integration verification to the exact integrated commit rather than a moving target worktree.

## Verify an Exact Integrated Commit Snapshot

Read `record.workspace.integrated_commit` from `coord finish --json` as `COMMIT` (retries returning an already archived record preserve this exact commit hash).

Pick a fresh, non-existent path outside the repository (`VERIFY_DIR`) and create a detached worktree:

```sh
git worktree add --detach "$VERIFY_DIR" "$COMMIT"
git -C "$VERIFY_DIR" rev-parse HEAD
```

Confirm `HEAD` equals `COMMIT`, then run the project's test/check suite inside `VERIFY_DIR`. Treat `VERIFY_DIR` as a read-only verification checkout—never develop or integrate from it. If a check mutates tracked files, register a `coord` write lease for `VERIFY_DIR` first; external shared resources (ports, databases, daemons) still require coordination.

Re-check `HEAD` and `git status --porcelain` when finished. If checks modified tracked files, separate formatting diffs from genuine test results rather than reporting `COMMIT` as clean. Remove the temporary checkout from outside `VERIFY_DIR` once finished:

```sh
git worktree remove "$VERIFY_DIR"
```

If removal fails because artifacts remain, keep the directory and report its path rather than forcing `--force`.

## When Verification Must Run in the Target Worktree

If the test suite depends on machine-bound state inside the primary worktree (for example prebuilt caches or fixed paths), register a whole-repository write lease (`--scope .`) in the target worktree and wait until full permission is granted before running checks. Confirm `HEAD` still equals `COMMIT` and the tree is clean before starting; if `HEAD` has already advanced, fall back to a detached snapshot or report that exact-commit verification was superseded—never `reset` or discard newer commits. Finish the verification lease when done.
