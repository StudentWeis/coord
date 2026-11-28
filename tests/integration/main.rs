//! Integration tests for the `coord` CLI, registry, skill installer, worktree flows, and TUI.

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

mod cli_contract;
mod global_registry;
mod skill_cli;
mod tui_snapshots;
mod worktree_flow;
