# Command & Output Reference

## Environment & Invocation

Supported on **macOS**, **Linux**, and **Windows** (`x86_64` / `aarch64`), requiring **Git >= 2.38** (for `git merge-tree --write-tree`).

Global options `--repo <PATH>` and `--state-dir <PATH>` precede the subcommand. Every subcommand except interactive `dashboard` and `completions` supports `--json`. Do not rely on shell aliases.

By default, the shared ledger lives at `<primary-worktree>/.agent-coordination`. If the primary worktree cannot be resolved, `coord` fails closed rather than falling back to a linked worktree's local directory; sessions using an explicit `--state-dir` or `AGENT_COORDINATION_DIR` must keep using that exact path. Managed worktrees create branch `coord/<ID>` at `<git-common-dir>/coord-worktrees/<ID>`, keeping temporary worktrees out of your source tree. Resumed sessions inherit the recorded worktree and branch—always trust the returned JSON fields.

## Inspection, Project Discovery, Dashboard & Skill Management

- `coord list [--worktrees] [--json]`: Read-only snapshot of the current repository's workspace (`repo_state`: `worktree`, `branch`, `head`, `dirty` via `git --no-optional-locks status`) and active sessions. Never initializes `.agent-coordination`, acquires write locks, or auto-archives expired leases; unarchived expired leases carry `"expired": true` in JSON (`(expired)` in plain-text tables) until `coord cleanup` or the next write command (`start`, `update`, `heartbeat`, `wait`, `finish`). Pass `--worktrees` to include `residual_worktrees` for the current repository.
- `coord list --all [--history] [--json]`: Read-only cross-project query runnable from any directory (outside Git repositories too). Aggregates active leases, optional archived history, corrupt record warnings, and `residual_worktrees` across all discovered projects; inaccessible projects report per-project errors without failing the overall query.
- `coord list --history [--json]`: Includes active sessions plus the 10 most recent archived sessions (`--history-limit N` implies `--history`; `0` loads all), returning `history`, `history_total`, and located `corrupt` entries. Supports `--result`, `--agent`, and `--grep` filters (`history_matched` reported when filtered). Without `--json`, non-TTY stdout emits tab-separated tables while interactive terminals render a date-grouped timeline (use `-v`/`--verbose` for summaries/scopes, `--wide` for full IDs, `--show-corrupt` to expand corrupt history entries, `--pretty` to force timeline output).
- `coord history`: Read-only shortcut for archived history only (`-n`/`--limit N`, `--all`, `--result`, `--agent`, `--grep`, `-v`, `--wide`, `--show-corrupt`, `--pretty`, `--json`).
- `coord worktrees [--all] [--json]`: Read-only inspection of leftover managed worktrees (`coord-worktrees/<ID>`) in the current repository or across all discovered projects (`--all`), classifying each as `reclaimable` (merged and clean, with a non-forced `cleanup_command`), `dirty`, `unmerged`, or `orphan`. Never deletes worktrees or branches automatically.
- `coord projects [list|add|remove|pin|unpin|prune] [--json]`: Manage the global project index from any directory. Each repository's primary `.agent-coordination/` remains the single source of truth; the global registry (`$XDG_STATE_HOME/coord/registry.json` on macOS/Linux, `%LOCALAPPDATA%\coord\registry.json` on Windows, override via `COORD_REGISTRY`) stores lightweight pointers only. Repository write commands best-effort register the project (silently skipped if sandboxed or if `--state-dir` / `AGENT_COORDINATION_DIR` is set). Discovery merges the current repository, registry, optional config (`$XDG_CONFIG_HOME/coord/config.toml` on macOS/Linux, `%APPDATA%\coord\config.toml` on Windows, override via `COORD_CONFIG`, supporting `scan_roots`, `scan_depth`, `[[projects]]`, `[agents.*]`, `[terminal]`), and default shallow scan roots (`~/Projects` when present, override via `COORD_SCAN_ROOTS`), disambiguating duplicate directory names with parent path segments.
- `coord update`: Prefer incremental `--add-scope` / `--remove-scope` (may be combined; removals apply before additions). `--scope` replaces all write scopes and cannot be mixed with incremental flags. `--remove-scope` removes matching scopes or subpaths covered by them, but refuses to carve a hole out of a broader parent prefix or leave zero scopes.
- `coord quarantine [--location active|history] [--file <REL_PATH>] [--json]`: Moves unreadable or invalid ledger files into `.agent-coordination/corrupt/<location>/` alongside a `.meta.json` diagnostic sidecar without auto-archiving leases. If an active session's matching history file is corrupt, `list` and `cleanup` retain the active record until the corrupt history file is inspected and quarantined.
- `coord dashboard [--all] [--single]`: Opens the interactive multi-project TUI dashboard (2-second read-only refresh, terminal-native background).
  - Starts in multi-project mode by default (focused on the current repository when launched inside one, or on the `All` overview outside a repo or with `--all`); pass `--single` (or `--state-dir` / `AGENT_COORDINATION_DIR`) to lock to one repository.
  - Responsive layout: wide terminals (`>= 96` columns) show a persistent left `Projects` sidebar (attention/active/pinned sorted first) with stacked `Sessions` and `Details` panes on the right; narrow terminals collapse projects into a top strip.
  - Navigation: `[`/`]` steps projects, `0` selects `All`, `1`–`9` jumps to projects, `p` opens the fuzzy project picker; `h`/`l` switches Active vs History (lazy-loaded on demand, 30 entries initially, auto-loads more on scroll or full history when `/` or `f` filters are active, `a` loads all); `Tab` / `Shift+Tab` cycles pane focus; `/` filters by keyword, `f` cycles All / Completed / Unfinished in History; `j`/`k` or arrows navigate, `PgUp`/`PgDn` scrolls details.
  - Operations: `c` copies the native resume command for the selected agent (POSIX shell on Unix, PowerShell on Windows, with OSC 52 fallback); `o` opens a shell in the selected worktree and `g` resumes the agent conversation in a new tab/window via the configured terminal integration (`rex`, `tmux`, or custom `[terminal]` in `config.toml`); `w` inspects residual worktrees; `x` abandons a selected active lease after confirmation (releases coordination locks without killing processes or deleting files); `!` inspects, ignores, or quarantines corrupt ledger files; `?` toggles help, `r` refreshes, `m` toggles motion, `q` / `Esc` closes overlays or exits. Minimum terminal size: 40x12.
- `coord skill [install|status|uninstall] [--project | --claude | --dir <PATH>] [--force] [--json]`: Installs, checks, or removes the compile-time embedded `coord` skill (`~/.agents/skills/coord` by default, `<repo>/.agents/skills/coord` with `--project`, `~/.claude/skills/coord` with `--claude`).
- `coord completions <bash|zsh|fish|elvish|powershell>`: Emits shell completion scripts to stdout.

## JSON Output Contract

With `--json`, successful commands write pretty-printed, key-sorted JSON to stdout: single-session mutations return `record`, `conflicts`, and `state_dir`. Active session responses include top-level `pending_scopes` listing requested prefixes not yet fully covered by `held_scopes` (computed on read, not persisted).

`coord` tracks write leases only; `start` requires at least one `--scope`. Runtime coordination errors exit with code `1` and emit `{"error": {"code": "...", "message": "...", "details": ...}}` to stderr. CLI flag parsing errors exit non-zero via `clap`.

## Error Code Index

| `code` | Meaning | Recovery Reference |
| --- | --- | --- |
| `workspace-creation-incomplete` | Managed worktree setup was interrupted; `details` identifies `session_id` and `worktree` | [Pauses & Interruptions](recovery.md#pauses-and-interruptions) |
| `scope-wait-cycle` | Live scope dependencies form a wait cycle | [Scope Conflicts & Waiting](recovery.md#scope-conflicts-and-waiting) |
| `wait-timeout` | `coord wait` timed out before blockers cleared | [Scope Conflicts & Waiting](recovery.md#scope-conflicts-and-waiting) |
| `corrupt-history-record` | Matching history archive is unreadable or invalid | [Inspection & Quarantine](#inspection-project-discovery-dashboard--skill-management) |
| `integration-source-dirty` | Managed source worktree has uncommitted or untracked files | [Blocked Integration](recovery.md#blocked-integration) |
| `integration-target-dirty` | Integration target worktree has uncommitted or untracked files | [Blocked Integration](recovery.md#blocked-integration) |
| `integration-target-busy` | Integration target worktree has active writer sessions | [Blocked Integration](recovery.md#blocked-integration) |
| `merge-conflict` | Source and target commits conflict in `git merge-tree` | [Blocked Integration](recovery.md#blocked-integration) |
| `integration-snapshot-unknown` | Target already contains source commits without a recorded integration snapshot | [Pauses & Interruptions](recovery.md#pauses-and-interruptions) |
| `git-error` / `coordination-error` | Git failure or coordination invariant violation; inspect `message` and `details` before retrying | [Waiting, Recovery & Worktree Reclamation](recovery.md) |
