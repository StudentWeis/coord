# coord

Cross-platform advisory coordination ledger, managed Git worktree integrator, and multi-project TUI dashboard for concurrent coding agents (`macOS`, `Linux`, and `Windows`).

## Entry Points

- Toolchain & dependencies: Rust `>= 1.100` (pinned to `1.100.0` via `rust-toolchain.toml`), Git `>= 2.38` (requires `git merge-tree --write-tree`). Dependencies are pinned in `Cargo.lock`.
- Source & tests: implementation in `src/`, embedded agent skill in `skills/coord/`, integration and TUI snapshot tests in `tests/`.
- Local verification: read-only checks via `make check`, formatting via `make fmt`, test suite via `make test`.
- Documentation: user overview in `README.md`, agent coordination protocol in `skills/coord/SKILL.md` and `skills/coord/references/`.

## Working Constraints

- Read relevant source, tests, and skill documentation before editing; scope changes strictly to the request and preserve unrelated edits.
- Keep `skills/coord/` in sync with CLI flags, JSON output contracts, and error codes; the directory is embedded into the `coord` binary at compile time and shipped in release archives.
- Keep checks and formatting separate. Review diffs after running `make fmt`; never auto-stage files.
- Update `Cargo.toml` and `Cargo.lock` together when changing dependencies; keep all dependencies pure Rust so cross-platform builds do not require system C libraries.
- Run `make check` and `make test` before delivery, and report verified behavior alongside any environment limits.
- Follow [contribution-flow](.agents/skills/contribution-flow/SKILL.md) for branches, commits, PRs, pre-merge squash-rebase, and merge authorization.

## Project Boundaries

- **Ledger compatibility**: `.agent-coordination/` uses Schema v1 (`active/`, `history/YYYY-MM-DD/`, `corrupt/`, `coordination.lock`). Read-only commands (`list`, `history`, `worktrees list`, `worktrees prune --dry-run`, `projects list`, `dashboard`) must never initialize `.agent-coordination/`, acquire write locks, or mutate files.
- **Cross-platform paths & locks**: normalize host filesystem paths with `dunce` so Windows never leaks `\\?\` verbatim prefixes into Git commands or ledger JSON; Repository scopes (`write_scopes`, `held_scopes`) are always `/` separated relative POSIX prefixes. Always lock `coordination.lock` / `registry.lock` rather than target JSON files, and update JSON atomically via temp file + sync + rename.
- **Git safety**: invoke host `git` directly after stripping repository-local `GIT_*` variables (`git rev-parse --local-env-vars`). Never run destructive Git commands (`reset --hard`, `clean`, `checkout -f`, forced `worktree remove --force`, or `branch -D`), and perform merge checks in the Git object store (`merge-tree --write-tree`) before touching any target worktree.
