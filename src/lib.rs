//! Advisory coordination ledger, managed Git worktree integrator, and multi-project TUI dashboard.

/// CLI dispatch and process entry point.
pub mod app;
/// Command-line argument definitions.
pub mod cli;
/// Coordination workflow commands and conflict resolution.
pub mod engine;
/// Coordination error and result types.
pub mod error;
/// Terminal and JSON output formatting.
pub mod format;
/// Git repository, branch, and worktree operations.
pub mod git;
/// Dashboard language detection, preference resolution, and localization helpers.
pub mod i18n;
/// Terminal launcher and session-resume command formatting helpers.
pub mod integrations;
/// Core coordination data models, identifiers, and scopes.
pub mod model;
/// OSC 7577 terminal program-resume sequence formatting.
pub mod osc7577;
/// Cross-platform path normalization and display helpers.
pub mod path_util;
/// Global project discovery, preferences persistence, and worktree summaries.
pub mod registry;
/// Embedded Agent Skill installation and status inspection.
pub mod skill;
/// Ledger filesystem storage and corrupt-record quarantine models.
pub mod store;
/// Timestamp parsing, formatting, and relative-time helpers.
pub mod time_util;
/// Interactive multi-project terminal dashboard state and rendering.
pub mod tui;

pub use app::run;
