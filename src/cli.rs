use crate::i18n::LangSetting;
use crate::model::record::{
    ActiveStatus, DEFAULT_HISTORY_LIMIT, DEFAULT_LEASE_MINUTES, FinishResult,
};
use clap::{ArgGroup, Args, Parser, Subcommand, ValueEnum};
use clap_complete::Shell;

#[derive(Debug, Parser)]
#[command(
    name = "coord",
    version,
    about = "Advisory coordination ledger, Git worktree integrator, and TUI dashboard for concurrent coding agents"
)]
pub(crate) struct Cli {
    /// Repository path; defaults to the current directory
    #[arg(long, global = true)]
    pub repo: Option<String>,

    /// Coordination state directory; overrides `AGENT_COORDINATION_DIR`
    #[arg(long, global = true)]
    pub state_dir: Option<String>,

    #[command(subcommand)]
    pub command: Commands,
}

#[derive(Debug, Clone, Args)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "clap CLI argument group models independent boolean display flags"
)]
pub(crate) struct HistoryFilterArgs {
    /// Filter history by final result
    #[arg(long, value_enum)]
    pub result: Option<ResultChoice>,

    /// Filter history by agent name
    #[arg(long)]
    pub agent: Option<String>,

    /// Filter history by keyword in task, summary, branch, or scopes
    #[arg(long)]
    pub grep: Option<String>,

    /// Show summary and scopes under each history entry in TTY output
    #[arg(short = 'v', long)]
    pub verbose: bool,

    /// Show full session IDs in TTY history output
    #[arg(long)]
    pub wide: bool,

    /// List every corrupt history file instead of summarizing in TTY output
    #[arg(long)]
    pub show_corrupt: bool,

    /// Force timeline formatting even when output is not a TTY
    #[arg(long)]
    pub pretty: bool,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub(crate) enum ResultChoice {
    Completed,
    Abandoned,
    Superseded,
}

impl ResultChoice {
    pub(crate) const fn into_finish_result(self) -> FinishResult {
        match self {
            Self::Completed => FinishResult::Completed,
            Self::Abandoned => FinishResult::Abandoned,
            Self::Superseded => FinishResult::Superseded,
        }
    }

    pub(crate) const fn as_str(self) -> &'static str {
        self.into_finish_result().as_str()
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub(crate) enum StatusChoice {
    Blocked,
    Working,
}

impl StatusChoice {
    pub(crate) const fn into_active_status(self) -> ActiveStatus {
        match self {
            Self::Blocked => ActiveStatus::Blocked,
            Self::Working => ActiveStatus::Working,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub(crate) enum WorktreeModeChoice {
    Current,
    New,
}

impl WorktreeModeChoice {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Current => "current",
            Self::New => "new",
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub(crate) enum CorruptLocationChoice {
    Active,
    History,
}

impl CorruptLocationChoice {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::History => "history",
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub(crate) enum LangChoice {
    Auto,
    En,
    Zh,
}

impl LangChoice {
    pub(crate) const fn into_lang_setting(self) -> LangSetting {
        match self {
            Self::Auto => LangSetting::Auto,
            Self::En => LangSetting::En,
            Self::Zh => LangSetting::Zh,
        }
    }

    pub(crate) const fn as_str(self) -> &'static str {
        self.into_lang_setting().as_str()
    }
}

#[derive(Debug, Subcommand)]
pub(crate) enum Commands {
    /// List active sessions (and optional repository state or archived history)
    List {
        /// Emit machine-readable JSON
        #[arg(long)]
        json: bool,

        /// List sessions across all discovered projects
        #[arg(long)]
        all: bool,

        /// Include residual managed worktrees for the current repository
        #[arg(long)]
        worktrees: bool,

        /// Include the 10 most recent archived sessions
        #[arg(long)]
        history: bool,

        /// Include up to N archived sessions; 0 includes all (implies --history)
        #[arg(long, allow_hyphen_values = true)]
        history_limit: Option<i64>,

        #[command(flatten)]
        display: HistoryFilterArgs,
    },

    /// Show archived sessions
    History {
        /// Emit machine-readable JSON
        #[arg(long)]
        json: bool,

        /// Show up to N archived sessions; 0 shows all
        #[arg(short = 'n', long, default_value_t = DEFAULT_HISTORY_LIMIT as i64, allow_hyphen_values = true)]
        limit: i64,

        /// Show all archived sessions (equivalent to --limit 0)
        #[arg(long)]
        all: bool,

        #[command(flatten)]
        display: HistoryFilterArgs,
    },

    /// Inspect or prune residual managed worktrees
    Worktrees {
        /// Operate across all discovered projects
        #[arg(long, global = true)]
        all: bool,

        /// Emit machine-readable JSON
        #[arg(long, global = true)]
        json: bool,

        #[command(subcommand)]
        action: Option<WorktreesAction>,
    },

    /// Manage discovered and pinned projects for global views
    Projects {
        /// Emit machine-readable JSON
        #[arg(long, global = true)]
        json: bool,

        #[command(subcommand)]
        action: Option<ProjectsAction>,
    },

    /// Open the interactive multi-project TUI dashboard
    Dashboard {
        /// Start in the all-projects overview
        #[arg(long)]
        all: bool,

        /// Lock dashboard to the current repository only
        #[arg(long)]
        single: bool,

        /// Dashboard UI language (auto, en, or zh)
        #[arg(long, value_enum)]
        lang: Option<LangChoice>,
    },

    /// Recover interrupted archives and abandon expired sessions
    Cleanup {
        /// Emit machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Move corrupt active or history ledger files into corrupt/ for inspection
    Quarantine {
        /// Limit quarantine to active or history records
        #[arg(long, value_enum)]
        location: Option<CorruptLocationChoice>,

        /// Relative file path within --location to quarantine
        #[arg(long)]
        file: Option<String>,

        /// Emit machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Register a new write coordination session
    Start {
        #[arg(long)]
        task: String,

        #[arg(long = "scope")]
        scopes: Vec<String>,

        #[arg(long)]
        note: Option<String>,

        /// Agent name; defaults to `AGENT_NAME`, configured markers, detected harness, or unknown
        #[arg(long)]
        agent: Option<String>,

        /// Native agent conversation ID; overrides `AGENT_SESSION_ID` and harness detection
        #[arg(long)]
        agent_session_id: Option<String>,

        /// Coordination task ID, not the agent conversation ID
        #[arg(long)]
        session_id: Option<String>,

        /// Create an isolated worktree from HEAD; completed finish integrates it
        #[arg(long, value_enum, default_value_t = WorktreeModeChoice::Current)]
        worktree: WorktreeModeChoice,

        /// Adopt an unfinished archived managed worktree under a new session ID
        #[arg(long)]
        resume_from: Option<String>,

        #[arg(long, default_value_t = DEFAULT_LEASE_MINUTES as i64, allow_hyphen_values = true)]
        lease_minutes: i64,

        /// Emit machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Update task, write scopes, note, or status
    Update {
        #[arg(long)]
        id: String,

        #[arg(long)]
        task: Option<String>,

        /// Replace all write scopes (cannot be combined with --add-scope/--remove-scope)
        #[arg(long = "scope")]
        scopes: Option<Vec<String>>,

        /// Add one or more write scopes to the existing scopes
        #[arg(long = "add-scope")]
        add_scopes: Option<Vec<String>>,

        /// Remove one or more write scopes from the existing scopes
        #[arg(long = "remove-scope")]
        remove_scopes: Option<Vec<String>>,

        #[arg(long)]
        note: Option<String>,

        #[arg(long, value_enum)]
        status: Option<StatusChoice>,

        /// Emit machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Renew a session lease
    Heartbeat {
        #[arg(long)]
        id: String,

        #[arg(long)]
        note: Option<String>,

        /// Emit machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Block until a session's blocking conflicts clear, then mark it working
    Wait {
        #[arg(long)]
        id: String,

        /// Also wait for an unoccupied, clean integration target worktree
        #[arg(long)]
        integration: bool,

        /// Maximum duration in minutes before timeout
        #[arg(long, default_value_t = 1440.0, allow_hyphen_values = true)]
        timeout_minutes: f64,

        /// Seconds between conflict re-checks
        #[arg(long, default_value_t = 15.0, allow_hyphen_values = true)]
        poll_seconds: f64,

        /// Emit machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Archive a finished session (integrates managed worktrees when result is completed)
    Finish {
        #[arg(long)]
        id: String,

        #[arg(long, value_enum)]
        result: ResultChoice,

        #[arg(long)]
        summary: Option<String>,

        /// Emit machine-readable JSON
        #[arg(long)]
        json: bool,
    },

    /// Install, inspect, or remove the bundled coord Agent Skill
    Skill {
        /// Emit machine-readable JSON
        #[arg(long, global = true)]
        json: bool,

        #[command(subcommand)]
        action: SkillAction,
    },

    /// Generate shell completion scripts
    Completions {
        #[arg(value_enum)]
        shell: Shell,
    },
}

#[derive(Debug, Subcommand)]
pub(crate) enum WorktreesAction {
    /// List residual managed worktrees and safe cleanup commands
    List,
    /// Safely remove merged, clean (reclaimable) managed worktrees and their session branches
    Prune {
        /// Preview reclaimable worktrees without removing directories or branches
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(Debug, Subcommand)]
pub(crate) enum ProjectsAction {
    /// List discovered and registered projects
    List {
        /// Include missing registered projects
        #[arg(long)]
        all: bool,
    },
    /// Register a project directory (defaults to current directory)
    Add {
        #[arg(default_value = ".")]
        path: String,

        /// Custom display name
        #[arg(long)]
        name: Option<String>,

        /// Register without pinning to the top of the project list
        #[arg(long)]
        no_pin: bool,
    },
    /// Remove a project from the global registry
    Remove {
        /// Project path or registered name
        target: String,
    },
    /// Pin a project (registers if needed)
    Pin {
        /// Project path or registered name
        target: String,
    },
    /// Unpin a registered project
    Unpin {
        /// Project path or registered name
        target: String,
    },
    /// Remove missing directories from the global registry
    Prune {
        /// Also remove missing pinned projects
        #[arg(long)]
        include_pinned: bool,
    },
}

#[derive(Debug, Clone, Args)]
#[command(group(ArgGroup::new("skill_target").args(["project", "claude", "dir"])))]
pub(crate) struct SkillTargetArgs {
    /// Target `<repo>/.agents/skills/coord` in the current Git repository
    #[arg(long)]
    pub project: bool,

    /// Target ~/.claude/skills/coord
    #[arg(long)]
    pub claude: bool,

    /// Custom target skill directory path
    #[arg(long)]
    pub dir: Option<String>,
}

#[derive(Debug, Subcommand)]
pub(crate) enum SkillAction {
    /// Install or update the bundled coord skill (defaults to ~/.agents/skills/coord)
    Install {
        #[command(flatten)]
        target: SkillTargetArgs,

        /// Replace an existing symlink target if present
        #[arg(long)]
        force: bool,
    },
    /// Check installed skill version and file integrity
    Status {
        #[command(flatten)]
        target: SkillTargetArgs,
    },
    /// Uninstall the bundled coord skill
    Uninstall {
        #[command(flatten)]
        target: SkillTargetArgs,

        /// Remove the entire target directory even if extra files exist
        #[arg(long)]
        force: bool,
    },
}

impl Commands {
    pub(crate) const fn wants_json(&self) -> bool {
        match self {
            Self::List { json, .. }
            | Self::History { json, .. }
            | Self::Worktrees { json, .. }
            | Self::Projects { json, .. }
            | Self::Cleanup { json }
            | Self::Quarantine { json, .. }
            | Self::Start { json, .. }
            | Self::Update { json, .. }
            | Self::Heartbeat { json, .. }
            | Self::Wait { json, .. }
            | Self::Finish { json, .. }
            | Self::Skill { json, .. } => *json,
            Self::Dashboard { .. } | Self::Completions { .. } => false,
        }
    }
}
