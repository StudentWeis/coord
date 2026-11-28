# coord

[![License](https://img.shields.io/badge/license-MIT%2FApache--2.0-blue)](LICENSE-MIT)
[![Release](https://img.shields.io/github/v/release/StudentWeis/coord)](https://github.com/StudentWeis/coord/releases)
[![Crates.io](https://img.shields.io/crates/v/agent-coord)](https://crates.io/crates/agent-coord)
[![Language](https://img.shields.io/badge/language-Rust-orange)](https://www.rust-lang.org/)

Cross-platform advisory coordination ledger, managed Git worktree integrator, and multi-project TUI dashboard for concurrent coding agents (`macOS`, `Linux`, and `Windows`).

When multiple AI coding agents (Claude Code, Codex, Pi, Antigravity, Qoder, or custom harnesses) work in the same Git repository—or across dozens of repositories on one machine—`coord` keeps them from trampling each other's files, Git index, and branches without forcing every small edit into a separate worktree.

## Features

- **Shared-worktree path-prefix leases**: Agents declare minimal repository-relative scopes (`--scope src/auth --scope tests/auth`). Overlapping writes in the same worktree block cleanly while non-overlapping paths proceed in parallel; partial grants (`held_scopes` vs `pending_scopes`) and live wait-cycle detection (`scope-wait-cycle`) prevent silent deadlocks.
- **Managed worktrees & conflict-safe integration**: Pass `--worktree new` when tasks overlap or require an isolated test baseline. `coord finish --result completed` verifies scope boundaries, runs `git merge-tree --write-tree` in the Git object store without touching your working tree on conflict, records a crash-recoverable snapshot, and fast-forwards the target branch under the shared ledger lock; reclaim merged clean worktrees later via `coord worktrees prune`.
- **Multi-project discovery & interactive TUI dashboard**: `coord dashboard` (`ratatui` + `crossterm`) aggregates active leases, archived history, corrupt ledger alerts, and residual worktrees across discovered repositories, with English/Chinese UI switching (`L`, `--lang`, `COORD_LANG`, or `language` in `config.toml`), version indicators in the header and `?` help view, one-key session resume command copy (`c`), OSC 7577 Program Resume reporting, and terminal multiplexer integration (`rex`, `tmux`, or custom `config.toml` openers).
- **Zero runtime dependencies & bundled Agent Skill**: Single static-friendly Rust binary with `skills/coord` embedded at compile time (`coord skill install`).

## Requirements

- **Git >= 2.38** (for object-store `git merge-tree --write-tree`)
- Operating systems: **macOS**, **Linux**, or **Windows** (`x86_64` and `aarch64`)

## Installation

Download pre-built binaries from [Releases](https://github.com/StudentWeis/coord/releases), or install via a package manager below.

### mise (Packslip: binary + Agent Skill)

```sh
mise use -g packslip:github.com/StudentWeis/coord@latest
```

### Homebrew

Install from the self-hosted [Homebrew tap](https://github.com/StudentWeis/homebrew-tap):

```sh
brew install studentweis/tap/coord
```

### cargo-binstall / crates.io

```sh
cargo binstall agent-coord
# or build from source:
cargo install agent-coord --locked
```

### Install the Agent Skill

If your package manager does not sync skills automatically, install the bundled skill directly from the binary or via the Vercel `skills` CLI:

```sh
# Built-in installer (writes to ~/.agents/skills/coord by default)
coord skill install

# Project-local or Claude Code global skill directory
coord skill install --project
coord skill install --claude

# Or via npx skills:
npx skills add StudentWeis/coord --skill coord --global
```

## Quick Start

```sh
# 1. Inspect current repository state and active leases (read-only)
coord list --json

# 2. Register a write lease in the current worktree (or add --worktree new)
coord start --task "Implement OAuth token refresh" --scope src/auth --scope tests/auth --json

# 3. Adjust scopes, post progress notes, or renew the lease
coord update --id <SESSION_ID> --add-scope docs/auth.md --note "awaiting fixture review" --json
coord heartbeat --id <SESSION_ID> --json

# 4. Archive when finished (integrates managed worktrees automatically on completed)
coord finish --id <SESSION_ID> --result completed --summary "Added refresh flow and unit tests" --json

# 5. Open the multi-project interactive dashboard
coord dashboard
```

See [`skills/coord/SKILL.md`](skills/coord/SKILL.md) and [`skills/coord/references/`](skills/coord/references/) for the complete coordination protocol, recovery workflows, error codes, and configuration reference.

## Configuration & State Paths

Each repository's primary worktree stores its authoritative ledger in `.agent-coordination/` (override with `--state-dir` or `AGENT_COORDINATION_DIR`). Global discovery combines registered projects, optional config, and shallow scan roots (`~/Projects` when present, or `COORD_SCAN_ROOTS`):

| Platform | Config (`COORD_CONFIG`) | Project Registry (`COORD_REGISTRY`) | Local Preferences (`COORD_PREFERENCES`) |
| --- | --- | --- | --- |
| macOS / Linux | `${XDG_CONFIG_HOME:-~/.config}/coord/config.toml` | `${XDG_STATE_HOME:-~/.local/state}/coord/registry.json` | `${XDG_STATE_HOME:-~/.local/state}/coord/preferences.json` |
| Windows | `%APPDATA%\coord\config.toml` | `%LOCALAPPDATA%\coord\registry.json` | `%LOCALAPPDATA%\coord\preferences.json` |

Example `config.toml`:

```toml
scan_roots = ["~/Projects", "~/Work"]
scan_depth = 2
# Dashboard UI language: "auto" (default: follows system locale) | "en" | "zh"
language = "auto"

[[projects]]
path = "~/dotfiles"
name = "dotfiles"
pinned = true

[agents.aider]
env_markers = ["AIDER_SESSION_ID"]
session_env = "AIDER_SESSION_ID"
resume_argv = ["aider", "--restore-chat-history"]

[terminal]
# "auto" (default: detects Rex, then tmux) | "rex" | "tmux" | "custom" | "none"
provider = "auto"
open_shell_argv = ["wezterm", "cli", "spawn", "--cwd", "{worktree}"]
open_command_argv = ["wezterm", "cli", "spawn", "--cwd", "{worktree}", "--", "{cmd...}"]
```

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT License](LICENSE-MIT) at your option.
