use crate::engine::{ListOptions, list_command};
use crate::error::{CoordinationError, Result};
use crate::git::{find_repo, git_output, git_run, is_ancestor, resolve_state_dir};
use crate::i18n::{Lang, LangSetting};
use crate::integrations::{
    AgentProfileConfig, TerminalConfig, format_cleanup_command, format_inspect_command,
};
use crate::model::record::WorkspacePhase;
use crate::path_util::{
    canonicalize_clean, expand_tilde, home_dir, is_absolute_any_platform, resolve_clean_or_lexical,
};
use crate::store::{CorruptEntry, StateStore, atomic_write_json};
use crate::time_util::{format_time, parse_time, utc_now};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};

pub(crate) const REGISTRY_SCHEMA_VERSION: u32 = 1;
pub(crate) const PREFERENCES_SCHEMA_VERSION: u32 = 1;
pub(crate) const DEFAULT_SCAN_DEPTH: usize = 2;

const SKIP_SCAN_DIRS: &[&str] = &[
    ".git",
    ".hg",
    ".svn",
    ".venv",
    "venv",
    "node_modules",
    "__pycache__",
    "target",
    "dist",
    "build",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct Project {
    pub name: String,
    pub repo_root: PathBuf,
    pub state_dir: PathBuf,
    pub pinned: bool,
    pub last_seen_at: String,
    pub sources: Vec<String>,
    pub exists: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct CoordConfig {
    pub scan_roots: Vec<PathBuf>,
    pub scan_depth: usize,
    pub language: Option<LangSetting>,
    pub projects: Vec<ConfigProjectEntry>,
    pub agents: BTreeMap<String, AgentProfileConfig>,
    pub terminal: TerminalConfig,
    pub config_path: PathBuf,
}

/// Local user UI preferences stored in `preferences.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UserPreferences {
    /// Saved dashboard language override, if any.
    pub language: Option<Lang>,
}

#[derive(Debug, Clone)]
pub(crate) struct ConfigProjectEntry {
    pub path: PathBuf,
    pub name: Option<String>,
    pub pinned: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct RegistryEntry {
    pub state_dir: String,
    pub repo_root: String,
    pub name: String,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub last_seen_at: String,
}

/// Inspection summary for a leftover managed Git worktree under `coord-worktrees/`.
#[derive(Debug, Clone, Serialize)]
pub struct ResidualWorktree {
    /// Session ID associated with the worktree.
    pub session_id: String,
    /// Directory basename inside `coord-worktrees/`.
    pub worktree_id: String,
    /// Canonical worktree filesystem path.
    pub worktree: String,
    /// Git branch name checked out in the worktree.
    pub branch: String,
    /// Parent project display name.
    pub project: String,
    /// Parent repository root path.
    pub repo_root: String,
    /// Parent repository `.agent-coordination` directory path.
    pub state_dir: String,
    /// Machine-readable classification (`reclaimable`, `dirty`, `unmerged`, or `orphan`).
    pub status: String,
    /// Human-readable English status label.
    pub status_label: String,
    /// Whether the worktree has uncommitted or untracked changes.
    pub dirty: bool,
    /// Whether the worktree tip is merged into the target branch, when determinable.
    pub merged: Option<bool>,
    /// Original task description from the archived history record, if available.
    pub task: String,
    /// Final archived session result, if available.
    pub result: String,
    /// Archive finish timestamp, if available.
    pub finished_at: String,
    /// Recorded integration merge commit OID, if available.
    pub integrated_commit: Option<String>,
    /// Integration target repository worktree path.
    pub target_worktree: String,
    /// Integration target branch name, if known.
    pub target_branch: Option<String>,
    /// Non-forced cleanup shell command when the worktree is reclaimable.
    pub cleanup_command: Option<String>,
    /// Shell command to enter and inspect the residual worktree.
    pub inspect_command: String,
}

/// Aggregated status counts and metadata for one discovered project.
#[derive(Debug, Clone, Serialize)]
pub struct ProjectSummary {
    /// Disambiguated project display name.
    pub name: String,
    /// Repository root directory path.
    pub repo_root: String,
    /// Shared `.agent-coordination` ledger directory path.
    pub state_dir: String,
    /// Whether the project is pinned in the global registry or config.
    pub pinned: bool,
    /// Most recent timestamp when the project was observed.
    pub last_seen_at: String,
    /// Discovery sources (`current`, `registry`, `config`, `scan`).
    pub sources: Vec<String>,
    /// Whether the repository or ledger directory currently exists on disk.
    pub exists: bool,
    /// Total active leases in the project.
    pub active_count: usize,
    /// Active non-expired leases in `working` status.
    pub working_count: usize,
    /// Active non-expired leases in `blocked` status.
    pub blocked_count: usize,
    /// Active leases whose lease timestamp has expired.
    pub expired_count: usize,
    /// Corrupt ledger files in `active/`.
    pub active_corrupt_count: usize,
    /// Corrupt ledger files in `history/`.
    pub history_corrupt_count: usize,
    /// Total archived history records, when loaded.
    pub history_total: Option<usize>,
    /// Count of leftover managed worktrees under `coord-worktrees/`.
    pub residual_worktree_count: usize,
    /// Per-project inspection error message, or empty when healthy.
    pub error: String,
    /// Whether this project corresponds to the caller's current repository.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_current: Option<bool>,
}

#[derive(Debug, Clone)]
pub(crate) struct ProjectSnapshot {
    pub summary: ProjectSummary,
    pub sessions: Vec<Value>,
    pub history: Vec<Value>,
    pub history_total: usize,
    pub history_matched: Option<usize>,
    pub corrupt: Vec<CorruptEntry>,
    pub residual_worktrees: Vec<ResidualWorktree>,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct ReclaimedWorktree {
    pub session_id: String,
    pub project: String,
    pub worktree: String,
    pub branch: String,
    pub branch_deleted: bool,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct SkippedWorktree {
    pub session_id: String,
    pub project: String,
    pub worktree: String,
    pub branch: String,
    pub status: String,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct WorktreePruneError {
    pub session_id: String,
    pub project: String,
    pub worktree: String,
    pub error: String,
}

fn path_exists_io(path: &Path) -> std::io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err),
    }
}

pub(crate) fn registry_path() -> PathBuf {
    if let Ok(explicit) = std::env::var("COORD_REGISTRY")
        && !explicit.is_empty()
    {
        return resolve_clean_or_lexical(&expand_tilde(&explicit));
    }
    if let Ok(state_home) = std::env::var("XDG_STATE_HOME")
        && !state_home.is_empty()
    {
        return expand_tilde(&state_home)
            .join("coord")
            .join("registry.json");
    }
    #[cfg(windows)]
    if let Ok(local_app_data) = std::env::var("LOCALAPPDATA")
        && !local_app_data.is_empty()
    {
        return PathBuf::from(local_app_data)
            .join("coord")
            .join("registry.json");
    }
    let base = home_dir().unwrap_or_else(|| PathBuf::from("."));
    base.join(".local/state/coord/registry.json")
}

pub(crate) fn config_path() -> PathBuf {
    if let Ok(explicit) = std::env::var("COORD_CONFIG")
        && !explicit.is_empty()
    {
        return resolve_clean_or_lexical(&expand_tilde(&explicit));
    }
    if let Ok(config_home) = std::env::var("XDG_CONFIG_HOME")
        && !config_home.is_empty()
    {
        return expand_tilde(&config_home).join("coord").join("config.toml");
    }
    #[cfg(windows)]
    if let Ok(app_data) = std::env::var("APPDATA")
        && !app_data.is_empty()
    {
        return PathBuf::from(app_data).join("coord").join("config.toml");
    }
    let base = home_dir().unwrap_or_else(|| PathBuf::from("."));
    base.join(".config/coord/config.toml")
}

pub(crate) fn preferences_path() -> PathBuf {
    if let Ok(explicit) = std::env::var("COORD_PREFERENCES")
        && !explicit.is_empty()
    {
        return resolve_clean_or_lexical(&expand_tilde(&explicit));
    }
    if let Ok(explicit_reg) = std::env::var("COORD_REGISTRY")
        && !explicit_reg.is_empty()
    {
        return resolve_clean_or_lexical(&expand_tilde(&explicit_reg))
            .with_file_name("preferences.json");
    }
    if let Ok(state_home) = std::env::var("XDG_STATE_HOME")
        && !state_home.is_empty()
    {
        return expand_tilde(&state_home)
            .join("coord")
            .join("preferences.json");
    }
    #[cfg(windows)]
    if let Ok(local_app_data) = std::env::var("LOCALAPPDATA")
        && !local_app_data.is_empty()
    {
        return PathBuf::from(local_app_data)
            .join("coord")
            .join("preferences.json");
    }
    let base = home_dir().unwrap_or_else(|| PathBuf::from("."));
    base.join(".local/state/coord/preferences.json")
}

fn validate_preferences_payload(payload: &Value) -> Result<UserPreferences> {
    let Some(obj) = payload.as_object() else {
        return Err(CoordinationError::new("preferences root must be an object"));
    };
    if obj.get("schema_version").and_then(Value::as_u64)
        != Some(u64::from(PREFERENCES_SCHEMA_VERSION))
    {
        return Err(CoordinationError::new(
            "unsupported preferences schema_version",
        ));
    }
    let language = match obj.get("language") {
        None | Some(Value::Null) => None,
        Some(Value::String(raw)) => match Lang::parse(raw) {
            Some(lang) => Some(lang),
            None => {
                return Err(CoordinationError::new(format!(
                    "unsupported language preference: {raw}"
                )));
            }
        },
        Some(_) => {
            return Err(CoordinationError::new(
                "language preference must be a string",
            ));
        }
    };
    Ok(UserPreferences { language })
}

/// Loads local UI preferences from `path` (or the default preferences path), returning any read/parse warning.
#[must_use]
pub fn load_preferences(path: Option<&Path>) -> (UserPreferences, Option<String>) {
    let owned;
    let target = if let Some(p) = path {
        p
    } else {
        owned = preferences_path();
        &owned
    };
    let raw = match fs::read_to_string(target) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return (UserPreferences::default(), None);
        }
        Err(err) => {
            return (
                UserPreferences::default(),
                Some(format!(
                    "cannot read local preferences ({}): {err}",
                    target.display()
                )),
            );
        }
    };
    match serde_json::from_str::<Value>(&raw)
        .map_err(|e| CoordinationError::new(e.to_string()))
        .and_then(|v| validate_preferences_payload(&v))
    {
        Ok(prefs) => (prefs, None),
        Err(err) => (
            UserPreferences::default(),
            Some(format!(
                "corrupt local preferences ({}): {}",
                target.display(),
                err.message
            )),
        ),
    }
}

/// Persists `lang` to local `preferences.json` at `path` (or the default preferences path).
///
/// # Errors
///
/// Returns an error if the preferences file cannot be locked, read, or atomically updated.
pub fn save_language_preference(lang: Lang, path: Option<&Path>) -> Result<()> {
    let owned;
    let target = if let Some(p) = path {
        p
    } else {
        owned = preferences_path();
        &owned
    };
    with_registry_lock(target, || {
        let mut obj = match fs::read_to_string(target) {
            Ok(raw) => match serde_json::from_str::<Value>(&raw) {
                Ok(Value::Object(map))
                    if map.get("schema_version").and_then(Value::as_u64)
                        == Some(u64::from(PREFERENCES_SCHEMA_VERSION)) =>
                {
                    map
                }
                _ => serde_json::Map::new(),
            },
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => serde_json::Map::new(),
            Err(err) => return Err(CoordinationError::new(err.to_string())),
        };
        obj.insert(
            "schema_version".to_string(),
            json!(PREFERENCES_SCHEMA_VERSION),
        );
        obj.insert("language".to_string(), json!(lang.as_str()));
        atomic_write_json(target, &Value::Object(obj))
    })
}

fn expand_resolved(raw: &str) -> PathBuf {
    resolve_clean_or_lexical(&expand_tilde(raw))
}

fn apply_config_projects(
    config: &mut CoordConfig,
    projects_val: &toml::Value,
    path: &Path,
) -> Option<String> {
    let Some(arr) = projects_val.as_array() else {
        return Some(format!(
            "config key projects must be an array of tables ({})",
            path.display()
        ));
    };
    let mut warning = None;
    for entry in arr {
        let Some(tbl) = entry.as_table() else {
            warning = Some(format!(
                "config key projects contains an invalid entry ({})",
                path.display()
            ));
            continue;
        };
        let Some(raw_path) = tbl.get("path").and_then(toml::Value::as_str) else {
            warning = Some(format!(
                "config key projects contains an invalid entry ({})",
                path.display()
            ));
            continue;
        };
        let pinned = tbl
            .get("pinned")
            .and_then(toml::Value::as_bool)
            .unwrap_or(true);
        let name = tbl
            .get("name")
            .and_then(toml::Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        config.projects.push(ConfigProjectEntry {
            path: expand_resolved(raw_path),
            name,
            pinned,
        });
    }
    warning
}

fn apply_config_table(
    config: &mut CoordConfig,
    table: &toml::Table,
    path: &Path,
    env_roots_set: bool,
) -> Option<String> {
    let mut warning: Option<String> = None;

    if !env_roots_set && let Some(roots_val) = table.get("scan_roots") {
        if let Some(arr) = roots_val.as_array()
            && arr.iter().all(toml::Value::is_str)
        {
            config.scan_roots = arr
                .iter()
                .filter_map(toml::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(expand_resolved)
                .collect();
        } else {
            warning = Some(format!(
                "config key scan_roots must be a list of strings ({})",
                path.display()
            ));
        }
    }

    if let Some(depth_val) = table.get("scan_depth") {
        if let Some(d) = depth_val.as_integer()
            && (0..=6).contains(&d)
            && let Ok(depth) = usize::try_from(d)
        {
            config.scan_depth = depth;
        } else {
            warning = Some(format!(
                "config key scan_depth must be an integer between 0 and 6 ({})",
                path.display()
            ));
        }
    }

    if let Some(lang_val) = table.get("language") {
        if let Some(raw) = lang_val.as_str()
            && let Some(parsed) = LangSetting::parse(raw)
        {
            config.language = Some(parsed);
        } else {
            warning = Some(format!(
                "config key language must be \"auto\", \"en\", or \"zh\" ({})",
                path.display()
            ));
        }
    }

    if let Some(projects_val) = table.get("projects")
        && let Some(w) = apply_config_projects(config, projects_val, path)
    {
        warning = Some(w);
    }

    if let Some(agents_val) = table.get("agents") {
        if let Ok(parsed_agents) = agents_val
            .clone()
            .try_into::<BTreeMap<String, AgentProfileConfig>>()
        {
            config.agents = parsed_agents;
        } else {
            warning = Some(format!(
                "config key agents has invalid structure ({})",
                path.display()
            ));
        }
    }

    if let Some(term_val) = table.get("terminal") {
        if let Ok(parsed_term) = term_val.clone().try_into::<TerminalConfig>() {
            config.terminal = parsed_term;
        } else {
            warning = Some(format!(
                "config key terminal has invalid structure ({})",
                path.display()
            ));
        }
    }

    warning
}

pub(crate) fn load_config() -> (CoordConfig, Option<String>) {
    let path = config_path();
    let env_roots = std::env::var_os("COORD_SCAN_ROOTS");
    let default_roots: Vec<PathBuf> = env_roots.as_ref().map_or_else(
        || {
            home_dir().map_or_else(Vec::new, |home| {
                let projects_dir = home.join("Projects");
                if projects_dir.is_dir() {
                    vec![canonicalize_clean(&projects_dir).unwrap_or(projects_dir)]
                } else {
                    Vec::new()
                }
            })
        },
        |raw_env| {
            std::env::split_paths(raw_env)
                .filter(|p| !p.as_os_str().is_empty())
                .map(|p| expand_resolved(&p.to_string_lossy()))
                .collect()
        },
    );

    let mut config = CoordConfig {
        scan_roots: default_roots,
        scan_depth: DEFAULT_SCAN_DEPTH,
        language: None,
        projects: Vec::new(),
        agents: BTreeMap::new(),
        terminal: TerminalConfig::default(),
        config_path: path.clone(),
    };

    let raw_text = match fs::read_to_string(&path) {
        Ok(t) => t,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return (config, None);
        }
        Err(err) => {
            return (
                config,
                Some(format!("failed to read config ({}): {err}", path.display())),
            );
        }
    };
    let parsed: toml::Value = match toml::from_str(&raw_text) {
        Ok(v) => v,
        Err(err) => {
            return (
                config,
                Some(format!(
                    "failed to parse config ({}): {err}",
                    path.display()
                )),
            );
        }
    };
    let Some(table) = parsed.as_table() else {
        return (
            config,
            Some(format!("config root must be a table ({})", path.display())),
        );
    };

    let warning = apply_config_table(&mut config, table, &path, env_roots.is_some());
    (config, warning)
}

fn validate_registry_payload(payload: &Value) -> Result<Vec<RegistryEntry>> {
    let Some(obj) = payload.as_object() else {
        return Err(CoordinationError::new("registry root must be an object"));
    };
    if obj.get("schema_version").and_then(Value::as_u64) != Some(u64::from(REGISTRY_SCHEMA_VERSION))
    {
        return Err(CoordinationError::new(
            "unsupported registry schema_version",
        ));
    }
    let Some(items) = obj.get("projects").and_then(Value::as_array) else {
        return Err(CoordinationError::new("registry projects must be a list"));
    };
    let mut validated = Vec::new();
    let mut seen = BTreeSet::new();
    for item in items {
        let Some(map) = item.as_object() else {
            return Err(CoordinationError::new(
                "registry project entry must be an object",
            ));
        };
        let Some(state_dir) = map.get("state_dir").and_then(Value::as_str) else {
            return Err(CoordinationError::new("registry project has invalid paths"));
        };
        let Some(repo_root) = map.get("repo_root").and_then(Value::as_str) else {
            return Err(CoordinationError::new("registry project has invalid paths"));
        };
        if !is_absolute_any_platform(state_dir) || !is_absolute_any_platform(repo_root) {
            return Err(CoordinationError::new("registry project has invalid paths"));
        }
        let resolved_state = resolve_clean_or_lexical(Path::new(state_dir));
        let key = resolved_state.to_string_lossy().into_owned();
        if !seen.insert(key.clone()) {
            continue;
        }
        let resolved_repo = resolve_clean_or_lexical(Path::new(repo_root));
        let fallback_name = resolved_repo
            .file_name()
            .map_or_else(|| key.clone(), |n| n.to_string_lossy().into_owned());
        let name = map
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map_or(fallback_name, ToOwned::to_owned);
        let pinned = map.get("pinned").and_then(Value::as_bool).unwrap_or(false);
        let last_seen_at = map
            .get("last_seen_at")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        validated.push(RegistryEntry {
            state_dir: key,
            repo_root: resolved_repo.to_string_lossy().into_owned(),
            name,
            pinned,
            last_seen_at,
        });
    }
    Ok(validated)
}

pub(crate) fn load_registry(path: Option<&Path>) -> (Vec<RegistryEntry>, Option<String>) {
    let owned;
    let target = if let Some(p) = path {
        p
    } else {
        owned = registry_path();
        &owned
    };
    let raw = match fs::read_to_string(target) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return (Vec::new(), None),
        Err(err) => {
            return (
                Vec::new(),
                Some(format!(
                    "cannot read global project registry ({}): {err}",
                    target.display()
                )),
            );
        }
    };
    match serde_json::from_str::<Value>(&raw)
        .map_err(|e| CoordinationError::new(e.to_string()))
        .and_then(|v| validate_registry_payload(&v))
    {
        Ok(entries) => (entries, None),
        Err(err) => (
            Vec::new(),
            Some(format!(
                "corrupt global project registry ({}): {}",
                target.display(),
                err.message
            )),
        ),
    }
}

fn load_registry_strict(target: &Path) -> Result<Vec<RegistryEntry>> {
    let raw = match fs::read_to_string(target) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => {
            return Err(CoordinationError::new(format!(
                "cannot read project registry {}: {e}",
                target.display()
            )));
        }
    };
    let payload: Value = serde_json::from_str(&raw).map_err(|e| {
        CoordinationError::new(format!(
            "cannot read project registry {}: {e}",
            target.display()
        ))
    })?;
    validate_registry_payload(&payload).map_err(|e| {
        CoordinationError::new(format!(
            "cannot read project registry {}: {}",
            target.display(),
            e.message
        ))
    })
}

fn with_registry_lock<T, F>(target: &Path, action: F) -> Result<T>
where
    F: FnOnce() -> Result<T>,
{
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }
    let stem = target.file_stem().map_or_else(
        || "registry".to_string(),
        |s| s.to_string_lossy().into_owned(),
    );
    let lock_path = target.with_file_name(format!("{stem}.lock"));
    let handle = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(lock_path)?;
    handle.lock()?;
    let res = action();
    let _ = handle.unlock();
    res
}

fn save_registry_unlocked(target: &Path, entries: &mut [RegistryEntry]) -> Result<()> {
    entries.sort_by(|a, b| (!a.pinned, &a.state_dir).cmp(&(!b.pinned, &b.state_dir)));
    atomic_write_json(
        target,
        &json!({
            "schema_version": REGISTRY_SCHEMA_VERSION,
            "projects": entries,
        }),
    )
}

pub(crate) fn maybe_register_project(repo_root: &Path, state_dir: &Path) {
    let target = registry_path();
    let now = format_time(utc_now());
    let resolved_state = resolve_clean_or_lexical(state_dir)
        .to_string_lossy()
        .into_owned();
    let resolved_repo_path = resolve_clean_or_lexical(repo_root);
    let fallback_name = resolved_repo_path.file_name().map_or_else(
        || resolved_state.clone(),
        |n| n.to_string_lossy().into_owned(),
    );
    let resolved_repo = resolved_repo_path.to_string_lossy().into_owned();

    let _ = with_registry_lock(&target, || {
        let mut entries = load_registry_strict(&target)?;
        if let Some(existing) = entries.iter_mut().find(|e| e.state_dir == resolved_state) {
            existing.repo_root = resolved_repo;
            existing.last_seen_at = now;
            if existing.name.is_empty() {
                existing.name = fallback_name;
            }
        } else {
            entries.push(RegistryEntry {
                state_dir: resolved_state,
                repo_root: resolved_repo,
                name: fallback_name,
                pinned: false,
                last_seen_at: now,
            });
        }
        save_registry_unlocked(&target, &mut entries)
    });
}

fn resolve_project_target(raw_path: &Path) -> Result<(PathBuf, PathBuf)> {
    let expanded = expand_tilde(&raw_path.to_string_lossy());
    let resolved = resolve_clean_or_lexical(&expanded);
    if resolved.file_name().and_then(|n| n.to_str()) == Some(".agent-coordination")
        && resolved.is_dir()
        && let Some(parent) = resolved.parent()
    {
        return Ok((resolve_clean_or_lexical(parent), resolved));
    }
    if resolved.is_dir() {
        match find_repo(&resolved).and_then(|repo| resolve_state_dir(&repo, None)) {
            Ok(state_dir) => {
                let clean_state = resolve_clean_or_lexical(&state_dir);
                let repo_root = clean_state
                    .parent()
                    .map(resolve_clean_or_lexical)
                    .unwrap_or(resolved);
                return Ok((repo_root, clean_state));
            }
            Err(err) => {
                let ledger = resolved.join(".agent-coordination");
                if ledger.is_dir() {
                    return Ok((resolved, resolve_clean_or_lexical(&ledger)));
                }
                return Err(err);
            }
        }
    }
    Err(CoordinationError::new(format!(
        "project path does not exist: {}",
        raw_path.display()
    )))
}

pub(crate) fn register_project(
    path: &Path,
    name: Option<&str>,
    pinned: Option<bool>,
) -> Result<Value> {
    if let Some(n) = name
        && n.trim().is_empty()
    {
        return Err(CoordinationError::new("project name cannot be empty"));
    }
    let (repo_root, state_dir) = resolve_project_target(path)?;
    let target = registry_path();
    let now = format_time(utc_now());
    let resolved_state = state_dir.to_string_lossy().into_owned();
    let resolved_repo = repo_root.to_string_lossy().into_owned();
    let default_name = repo_root.file_name().map_or_else(
        || resolved_repo.clone(),
        |n| n.to_string_lossy().into_owned(),
    );

    let record = with_registry_lock(&target, || {
        let mut entries = load_registry_strict(&target)?;
        let out = if let Some(existing) = entries.iter_mut().find(|e| e.state_dir == resolved_state)
        {
            existing.repo_root = resolved_repo;
            existing.last_seen_at = now;
            if let Some(n) = name {
                existing.name = n.trim().to_string();
            }
            if let Some(p) = pinned {
                existing.pinned = p;
            }
            existing.clone()
        } else {
            let created = RegistryEntry {
                state_dir: resolved_state,
                repo_root: resolved_repo,
                name: name.map_or(default_name, |n| n.trim().to_string()),
                pinned: pinned.unwrap_or(true),
                last_seen_at: now,
            };
            entries.push(created.clone());
            created
        };
        save_registry_unlocked(&target, &mut entries)?;
        Ok(out)
    })?;

    Ok(json!({
        "project": record,
        "registry_path": target.to_string_lossy(),
    }))
}

fn match_registry_entry<'a>(
    entries: &'a [RegistryEntry],
    query: &str,
) -> Result<&'a RegistryEntry> {
    let expanded = expand_tilde(query);
    let candidate_path = if expanded.is_absolute()
        || query.contains(std::path::MAIN_SEPARATOR)
        || query.contains('/')
        || expanded.exists()
    {
        Some(resolve_clean_or_lexical(&expanded))
    } else {
        None
    };

    let mut matches: Vec<&RegistryEntry> = Vec::new();
    if let Some(ref cand) = candidate_path {
        let cand_str = cand.to_string_lossy();
        let cand_ledger = cand
            .join(".agent-coordination")
            .to_string_lossy()
            .into_owned();
        for item in entries {
            if item.repo_root == cand_str
                || item.state_dir == cand_str
                || item.state_dir == cand_ledger
            {
                matches.push(item);
            }
        }
        if matches.is_empty()
            && let Ok(repo) = find_repo(cand)
            && let Ok(sd) = resolve_state_dir(&repo, None)
        {
            let sd_str = resolve_clean_or_lexical(&sd).to_string_lossy().into_owned();
            matches = entries.iter().filter(|e| e.state_dir == sd_str).collect();
        }
    }
    if matches.is_empty() {
        matches = entries.iter().filter(|e| e.name == query).collect();
    }
    if matches.is_empty() {
        return Err(CoordinationError::new(format!(
            "project not found in registry: {query}"
        )));
    }
    if matches.len() > 1 {
        let paths = matches
            .iter()
            .map(|e| e.repo_root.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        return Err(CoordinationError::new(format!(
            "project name '{query}' is ambiguous; specify a path ({paths})"
        )));
    }
    Ok(matches[0])
}

pub(crate) fn remove_project(query: &str) -> Result<Value> {
    let target = registry_path();
    let removed = with_registry_lock(&target, || {
        let entries = load_registry_strict(&target)?;
        let matched = match_registry_entry(&entries, query)?.clone();
        let mut remaining: Vec<RegistryEntry> = entries
            .into_iter()
            .filter(|e| e.state_dir != matched.state_dir)
            .collect();
        save_registry_unlocked(&target, &mut remaining)?;
        Ok(matched)
    })?;
    Ok(json!({
        "removed": removed,
        "registry_path": target.to_string_lossy(),
    }))
}

pub(crate) fn set_project_pinned(query: &str, pinned: bool) -> Result<Value> {
    let target = registry_path();
    let updated = with_registry_lock(&target, || {
        let mut entries = load_registry_strict(&target)?;
        let result = match match_registry_entry(&entries, query).cloned() {
            Ok(matched) => {
                let Some(item) = entries
                    .iter_mut()
                    .find(|e| e.state_dir == matched.state_dir)
                else {
                    return Err(CoordinationError::new("project not found in registry"));
                };
                item.pinned = pinned;
                item.clone()
            }
            Err(err) => {
                if !pinned {
                    return Err(err);
                }
                let (repo_root, state_dir) = resolve_project_target(Path::new(query))?;
                let created = RegistryEntry {
                    state_dir: state_dir.to_string_lossy().into_owned(),
                    repo_root: repo_root.to_string_lossy().into_owned(),
                    name: repo_root
                        .file_name()
                        .map_or_else(|| query.to_string(), |n| n.to_string_lossy().into_owned()),
                    pinned: true,
                    last_seen_at: format_time(utc_now()),
                };
                entries.push(created.clone());
                created
            }
        };
        save_registry_unlocked(&target, &mut entries)?;
        Ok(result)
    })?;
    Ok(json!({
        "project": updated,
        "registry_path": target.to_string_lossy(),
    }))
}

pub(crate) fn prune_projects(include_pinned: bool) -> Result<Value> {
    let target = registry_path();
    let (pruned, remaining_count) = with_registry_lock(&target, || {
        let entries = load_registry_strict(&target)?;
        let mut kept = Vec::new();
        let mut pruned = Vec::new();
        for item in entries {
            let repo_missing = matches!(path_exists_io(Path::new(&item.repo_root)), Ok(false));
            let state_missing = matches!(path_exists_io(Path::new(&item.state_dir)), Ok(false));
            if repo_missing && state_missing && (include_pinned || !item.pinned) {
                pruned.push(item);
            } else {
                kept.push(item);
            }
        }
        if !pruned.is_empty() {
            save_registry_unlocked(&target, &mut kept)?;
        }
        Ok((pruned, kept.len()))
    })?;
    Ok(json!({
        "pruned": pruned,
        "remaining": remaining_count,
        "registry_path": target.to_string_lossy(),
    }))
}

fn scan_root_walk(dir: &Path, depth: usize, max_depth: usize, out: &mut Vec<(PathBuf, PathBuf)>) {
    let Ok(read_dir) = fs::read_dir(dir) else {
        return;
    };
    let entries: Vec<fs::DirEntry> = read_dir.filter_map(std::result::Result::ok).collect();
    if entries
        .iter()
        .any(|e| e.file_name() == ".agent-coordination")
    {
        let ledger = dir.join(".agent-coordination");
        if ledger.is_dir() {
            let repo = canonicalize_clean(dir).unwrap_or_else(|_| dir.to_path_buf());
            let state = canonicalize_clean(&ledger).unwrap_or(ledger);
            out.push((repo, state));
            return;
        }
    }
    if depth >= max_depth {
        return;
    }
    for entry in entries {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if name_str.starts_with('.') || SKIP_SCAN_DIRS.contains(&name_str) {
            continue;
        }
        if let Ok(ft) = entry.file_type()
            && ft.is_dir()
        {
            scan_root_walk(&entry.path(), depth + 1, max_depth, out);
        }
    }
}

fn scan_root(root: &Path, max_depth: usize) -> Vec<(PathBuf, PathBuf)> {
    let mut found = Vec::new();
    if !root.is_dir() {
        return found;
    }
    scan_root_walk(root, 0, max_depth, &mut found);
    found
}

struct MergedCandidate {
    state_dir: PathBuf,
    repo_root: PathBuf,
    name: String,
    pinned: bool,
    last_seen_at: String,
    sources: BTreeSet<String>,
    exists: bool,
}

fn disambiguate_names(raw: Vec<MergedCandidate>) -> Vec<Project> {
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for item in &raw {
        *counts.entry(item.name.clone()).or_insert(0) += 1;
    }
    let mut projects: Vec<Project> = raw
        .into_iter()
        .map(|item| {
            let mut name = item.name;
            if counts.get(&name).copied().unwrap_or(0) > 1
                && let Some(parent_name) = item
                    .repo_root
                    .parent()
                    .and_then(|p| p.file_name())
                    .and_then(|n| n.to_str())
                && !parent_name.is_empty()
            {
                name = format!("{parent_name}/{name}");
            }
            Project {
                name,
                repo_root: item.repo_root,
                state_dir: item.state_dir,
                pinned: item.pinned,
                last_seen_at: item.last_seen_at,
                sources: item.sources.into_iter().collect(),
                exists: item.exists,
            }
        })
        .collect();

    let mut second_counts: BTreeMap<String, usize> = BTreeMap::new();
    for proj in &projects {
        *second_counts.entry(proj.name.clone()).or_insert(0) += 1;
    }
    if second_counts.values().any(|&c| c > 1) {
        for proj in &mut projects {
            if second_counts.get(&proj.name).copied().unwrap_or(0) > 1 {
                let comps: Vec<String> = proj
                    .repo_root
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy().into_owned())
                    .collect();
                let start = comps.len().saturating_sub(3);
                proj.name = comps[start..].join("/");
            }
        }
    }
    projects
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal candidate merger consolidates fields from registry, config, scan, and cwd"
)]
fn upsert_discovered_project(
    merged: &mut BTreeMap<String, MergedCandidate>,
    repo_root: &Path,
    state_dir: &Path,
    source: &str,
    name: Option<String>,
    pinned: bool,
    last_seen_at: String,
    prefer_name: bool,
) {
    let resolved_state = resolve_clean_or_lexical(state_dir);
    let resolved_repo = resolve_clean_or_lexical(repo_root);
    let key = resolved_state.to_string_lossy().into_owned();
    // Treat permission-blocked paths as present rather than missing so per-project errors surface.
    let exists = !matches!(path_exists_io(&resolved_repo), Ok(false))
        || !matches!(path_exists_io(&resolved_state), Ok(false));
    if let Some(existing) = merged.get_mut(&key) {
        existing.sources.insert(source.to_string());
        existing.pinned = existing.pinned || pinned;
        existing.exists = existing.exists || exists;
        if !last_seen_at.is_empty() && last_seen_at > existing.last_seen_at {
            existing.last_seen_at = last_seen_at;
        }
        if let Some(n) = name.filter(|s| !s.is_empty())
            && (prefer_name || existing.name.is_empty())
        {
            existing.name = n;
        }
    } else {
        let fallback_name = name.filter(|s| !s.is_empty()).unwrap_or_else(|| {
            resolved_repo
                .file_name()
                .map_or_else(|| key.clone(), |n| n.to_string_lossy().into_owned())
        });
        let mut sources = BTreeSet::new();
        sources.insert(source.to_string());
        merged.insert(
            key,
            MergedCandidate {
                state_dir: resolved_state,
                repo_root: resolved_repo,
                name: fallback_name,
                pinned,
                last_seen_at,
                sources,
                exists,
            },
        );
    }
}

pub(crate) fn discover_projects(
    current_repo: Option<&Path>,
    current_state_dir: Option<&Path>,
    scan_roots_override: Option<&[PathBuf]>,
    include_missing: bool,
) -> (Vec<Project>, Vec<String>) {
    let mut warnings = Vec::new();
    let (config, config_warning) = load_config();
    if let Some(w) = config_warning {
        warnings.push(w);
    }
    let (reg_entries, reg_warning) = load_registry(None);
    if let Some(w) = reg_warning {
        warnings.push(w);
    }

    let mut merged: BTreeMap<String, MergedCandidate> = BTreeMap::new();

    for entry in reg_entries {
        upsert_discovered_project(
            &mut merged,
            Path::new(&entry.repo_root),
            Path::new(&entry.state_dir),
            "registry",
            Some(entry.name),
            entry.pinned,
            entry.last_seen_at,
            true,
        );
    }

    for entry in config.projects {
        let (repo_root, state_dir) = match resolve_project_target(&entry.path) {
            Ok(pair) => pair,
            Err(_) => (entry.path.clone(), entry.path.join(".agent-coordination")),
        };
        let has_custom_name = entry.name.is_some();
        upsert_discovered_project(
            &mut merged,
            &repo_root,
            &state_dir,
            "config",
            entry.name,
            entry.pinned,
            String::new(),
            has_custom_name,
        );
    }

    let roots = scan_roots_override.unwrap_or(&config.scan_roots);
    for root in roots {
        for (repo_root, state_dir) in scan_root(root, config.scan_depth) {
            upsert_discovered_project(
                &mut merged,
                &repo_root,
                &state_dir,
                "scan",
                None,
                false,
                String::new(),
                false,
            );
        }
    }

    if let Some(curr_state) = current_state_dir {
        let resolved_state = resolve_clean_or_lexical(curr_state);
        let resolved_repo = current_repo
            .map(resolve_clean_or_lexical)
            .or_else(|| resolved_state.parent().map(resolve_clean_or_lexical))
            .unwrap_or_else(|| resolved_state.clone());
        upsert_discovered_project(
            &mut merged,
            &resolved_repo,
            &resolved_state,
            "current",
            None,
            false,
            String::new(),
            false,
        );
    }

    let items: Vec<MergedCandidate> = merged
        .into_values()
        .filter(|item| {
            include_missing || item.exists || item.pinned || item.sources.contains("current")
        })
        .collect();

    let mut projects = disambiguate_names(items);
    projects.sort_by(|a, b| {
        let a_curr = !a.sources.iter().any(|s| s == "current");
        let b_curr = !b.sources.iter().any(|s| s == "current");
        (
            a_curr,
            !a.pinned,
            a.name.to_lowercase(),
            a.state_dir.to_string_lossy(),
        )
            .cmp(&(
                b_curr,
                !b.pinned,
                b.name.to_lowercase(),
                b.state_dir.to_string_lossy(),
            ))
    });
    (projects, warnings)
}

pub(crate) fn worktrees_dir(repo_root: &Path) -> Option<PathBuf> {
    if !repo_root.is_dir() {
        return None;
    }
    let git_entry = repo_root.join(".git");
    if git_entry.is_dir() {
        let candidate = git_entry.join("coord-worktrees");
        return candidate.is_dir().then_some(candidate);
    }
    if git_entry.is_file() {
        let common = git_output(
            repo_root,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        );
        if !common.is_empty() {
            let candidate = PathBuf::from(common).join("coord-worktrees");
            return candidate.is_dir().then_some(candidate);
        }
    }
    None
}

fn check_worktree_git_state(
    resolved_entry: &Path,
    target_repo: &Path,
    target_branch: Option<&str>,
    integrated_commit: Option<&str>,
) -> (bool, Option<bool>) {
    let dirty = !git_output(
        resolved_entry,
        &["status", "--porcelain", "--untracked-files=all"],
    )
    .is_empty();
    let head = git_output(resolved_entry, &["rev-parse", "HEAD"]);
    if head.is_empty() {
        return (dirty, None);
    }
    let target_ref = target_branch.unwrap_or("HEAD");
    let mut merged = integrated_commit.and_then(|ic| {
        match (
            is_ancestor(target_repo, &head, ic),
            is_ancestor(target_repo, ic, target_ref),
        ) {
            (Ok(a), Ok(b)) => Some(a && b),
            _ => None,
        }
    });
    if merged.is_none() {
        merged = Some(is_ancestor(target_repo, &head, target_ref).unwrap_or(false));
    }
    (dirty, merged)
}

fn inspect_single_residual_worktree(
    project: &Project,
    entry: &Path,
    by_worktree: &BTreeMap<String, crate::model::record::HistoryRecord>,
    by_session_id: &BTreeMap<String, crate::model::record::HistoryRecord>,
) -> ResidualWorktree {
    let entry_name = entry
        .file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    let resolved_entry = canonicalize_clean(entry).unwrap_or_else(|_| entry.to_path_buf());
    let resolved_str = resolved_entry.to_string_lossy().into_owned();

    let record = by_worktree
        .get(&resolved_str)
        .or_else(|| by_session_id.get(&entry_name));
    let workspace = record.and_then(|r| r.workspace.as_ref());

    let target_repo = workspace
        .map(|ws| PathBuf::from(&ws.target_worktree))
        .filter(|p| p.is_dir())
        .map_or_else(
            || project.repo_root.clone(),
            |p| canonicalize_clean(&p).unwrap_or(p),
        );

    let target_branch = workspace.map(|ws| ws.target_branch.clone()).or_else(|| {
        let curr = git_output(&target_repo, &["branch", "--show-current"]);
        (!curr.is_empty()).then_some(curr)
    });

    let is_git_wt = git_output(&resolved_entry, &["rev-parse", "--is-inside-work-tree"]) == "true";
    let sym_branch = git_output(&resolved_entry, &["symbolic-ref", "--short", "HEAD"]);
    let branch = if !sym_branch.is_empty() {
        sym_branch
    } else if let Some(br) = record.and_then(|r| r.branch.clone()) {
        br
    } else {
        format!("coord/{entry_name}")
    };

    let integrated_commit = workspace.and_then(|ws| match &ws.phase {
        WorkspacePhase::Integrated {
            integrated_commit, ..
        } => Some(integrated_commit.clone()),
        _ => None,
    });

    let (dirty, merged) = if is_git_wt {
        check_worktree_git_state(
            &resolved_entry,
            &target_repo,
            target_branch.as_deref(),
            integrated_commit.as_deref(),
        )
    } else {
        (false, None)
    };

    let (status, status_label) = if !is_git_wt {
        ("orphan", "Orphaned directory")
    } else if dirty {
        ("dirty", "Uncommitted changes")
    } else if record.is_none() {
        ("orphan", "No history record")
    } else if merged == Some(true) {
        ("reclaimable", "Reclaimable")
    } else {
        ("unmerged", "Unmerged commits")
    };

    let cleanup_command = if status == "reclaimable" {
        let branch_exists = !git_output(
            &target_repo,
            &["rev-parse", "--verify", &format!("refs/heads/{branch}")],
        )
        .is_empty();
        Some(format_cleanup_command(
            &target_repo,
            &resolved_entry,
            branch_exists.then_some(branch.as_str()),
        ))
    } else {
        None
    };

    ResidualWorktree {
        session_id: record.map_or_else(|| entry_name.clone(), |r| r.session_id.clone()),
        worktree_id: entry_name,
        worktree: resolved_str,
        branch,
        project: project.name.clone(),
        repo_root: project.repo_root.to_string_lossy().into_owned(),
        state_dir: project.state_dir.to_string_lossy().into_owned(),
        status: status.to_string(),
        status_label: status_label.to_string(),
        dirty,
        merged,
        task: record.map_or_else(String::new, |r| r.task.clone()),
        result: record.map_or_else(String::new, |r| r.result.as_str().to_string()),
        finished_at: record.map_or_else(String::new, |r| r.finished_at.clone()),
        integrated_commit,
        target_worktree: target_repo.to_string_lossy().into_owned(),
        target_branch,
        cleanup_command,
        inspect_command: format_inspect_command(&resolved_entry),
    }
}

pub(crate) fn inspect_residual_worktrees(
    project: &Project,
    active_sessions: &[Value],
    store: Option<&StateStore>,
) -> Vec<ResidualWorktree> {
    let Some(wt_root) = worktrees_dir(&project.repo_root) else {
        return Vec::new();
    };
    let Ok(read_dir) = fs::read_dir(&wt_root) else {
        return Vec::new();
    };
    let mut entries: Vec<PathBuf> = read_dir
        .filter_map(|e| e.ok().map(|entry| entry.path()))
        .filter(|p| p.is_dir())
        .collect();
    entries.sort_by(|a, b| a.file_name().cmp(&b.file_name()));
    if entries.is_empty() {
        return Vec::new();
    }

    let mut active_ids = BTreeSet::new();
    let mut active_paths = BTreeSet::new();
    for session in active_sessions {
        if let Some(id) = session.get("session_id").and_then(Value::as_str) {
            active_ids.insert(id.to_string());
        }
        if let Some(wt) = session.get("worktree").and_then(Value::as_str) {
            let resolved = canonicalize_clean(Path::new(wt))
                .map_or_else(|_| wt.to_string(), |p| p.to_string_lossy().into_owned());
            active_paths.insert(resolved);
        }
    }

    let candidates: Vec<PathBuf> = entries
        .into_iter()
        .filter(|entry| {
            let name = entry
                .file_name()
                .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
            let resolved = canonicalize_clean(entry)
                .unwrap_or_else(|_| entry.clone())
                .to_string_lossy()
                .into_owned();
            !active_ids.contains(&name) && !active_paths.contains(&resolved)
        })
        .collect();

    if candidates.is_empty() {
        return Vec::new();
    }

    let owned_store;
    let ledger = if let Some(s) = store {
        s
    } else if let Ok(s) = StateStore::new(project.state_dir.clone(), false) {
        owned_store = s;
        &owned_store
    } else {
        return Vec::new();
    };
    let (mut history_records, _) = ledger.load_history().unwrap_or_default();
    history_records.sort_by(|a, b| {
        let ta = parse_time(&a.finished_at).ok();
        let tb = parse_time(&b.finished_at).ok();
        (ta, &a.session_id).cmp(&(tb, &b.session_id))
    });

    let mut by_worktree = BTreeMap::new();
    let mut by_session_id = BTreeMap::new();
    for record in history_records {
        by_session_id.insert(record.session_id.clone(), record.clone());
        let wt_key = canonicalize_clean(Path::new(&record.worktree)).map_or_else(
            |_| record.worktree.clone(),
            |p| p.to_string_lossy().into_owned(),
        );
        by_worktree.insert(wt_key, record);
    }

    candidates
        .iter()
        .map(|entry| inspect_single_residual_worktree(project, entry, &by_worktree, &by_session_id))
        .collect()
}

fn decorate_record(mut record: Value, project: &Project) -> Value {
    if let Some(obj) = record.as_object_mut() {
        obj.insert("project".to_string(), json!(project.name));
        obj.insert(
            "repo_root".to_string(),
            json!(project.repo_root.to_string_lossy()),
        );
        obj.insert(
            "state_dir".to_string(),
            json!(project.state_dir.to_string_lossy()),
        );
    }
    record
}

pub(crate) fn list_project_snapshot(
    project: &Project,
    history_limit: Option<usize>,
    result_filter: Option<&str>,
    agent_filter: Option<&str>,
    grep_filter: Option<&str>,
    include_worktrees: bool,
) -> ProjectSnapshot {
    list_project_snapshot_opts(
        project,
        history_limit,
        result_filter,
        agent_filter,
        grep_filter,
        include_worktrees,
        false,
    )
}

fn empty_project_snapshot(mut summary: ProjectSummary, error: String) -> ProjectSnapshot {
    summary.error = error;
    ProjectSnapshot {
        summary,
        sessions: Vec::new(),
        history: Vec::new(),
        history_total: 0,
        history_matched: None,
        corrupt: Vec::new(),
        residual_worktrees: Vec::new(),
    }
}

fn populate_summary_counts(
    summary: &mut ProjectSummary,
    sessions: &[Value],
    corrupt: &[CorruptEntry],
    residuals: &[ResidualWorktree],
    raw: &Value,
) -> (usize, Option<usize>) {
    summary.active_count = sessions.len();
    summary.expired_count = sessions
        .iter()
        .filter(|s| s.get("expired").and_then(Value::as_bool) == Some(true))
        .count();
    summary.blocked_count = sessions
        .iter()
        .filter(|s| {
            s.get("expired").and_then(Value::as_bool) != Some(true)
                && s.get("status").and_then(Value::as_str) == Some("blocked")
        })
        .count();
    summary.working_count = sessions
        .iter()
        .filter(|s| {
            s.get("expired").and_then(Value::as_bool) != Some(true)
                && s.get("status").and_then(Value::as_str) == Some("working")
        })
        .count();
    summary.active_corrupt_count = corrupt
        .iter()
        .filter(|c| c.location.as_deref() != Some("history"))
        .count();
    summary.history_corrupt_count = corrupt
        .iter()
        .filter(|c| c.location.as_deref() == Some("history"))
        .count();
    summary.history_total = raw
        .get("history_total")
        .and_then(Value::as_u64)
        .and_then(|n| usize::try_from(n).ok());
    summary.residual_worktree_count = residuals.len();

    let history_total = summary.history_total.unwrap_or(0);
    let history_matched = raw
        .get("history_matched")
        .and_then(Value::as_u64)
        .and_then(|n| usize::try_from(n).ok());
    (history_total, history_matched)
}

pub(crate) fn list_project_snapshot_opts(
    project: &Project,
    history_limit: Option<usize>,
    result_filter: Option<&str>,
    agent_filter: Option<&str>,
    grep_filter: Option<&str>,
    include_worktrees: bool,
    scan_all_corrupt: bool,
) -> ProjectSnapshot {
    let mut summary = ProjectSummary {
        name: project.name.clone(),
        repo_root: project.repo_root.to_string_lossy().into_owned(),
        state_dir: project.state_dir.to_string_lossy().into_owned(),
        pinned: project.pinned,
        last_seen_at: project.last_seen_at.clone(),
        sources: project.sources.clone(),
        exists: project.exists,
        active_count: 0,
        working_count: 0,
        blocked_count: 0,
        expired_count: 0,
        active_corrupt_count: 0,
        history_corrupt_count: 0,
        history_total: None,
        residual_worktree_count: 0,
        error: String::new(),
        is_current: None,
    };

    if !project.exists {
        return empty_project_snapshot(summary, "directory does not exist".to_string());
    }

    let store = match StateStore::new(project.state_dir.clone(), false) {
        Ok(s) => s,
        Err(err) => return empty_project_snapshot(summary, err.message),
    };

    let raw = match list_command(
        &store,
        &ListOptions {
            history_limit,
            result_filter: result_filter.map(ToOwned::to_owned),
            agent_filter: agent_filter.map(ToOwned::to_owned),
            grep_filter: grep_filter.map(ToOwned::to_owned),
            repo: None,
            include_worktrees: false,
            scan_all_corrupt,
        },
    ) {
        Ok(v) => v,
        Err(err) => return empty_project_snapshot(summary, err.message),
    };

    let raw_sessions = raw
        .get("sessions")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let sessions: Vec<Value> = raw_sessions
        .iter()
        .cloned()
        .map(|item| decorate_record(item, project))
        .collect();
    let history: Vec<Value> = if history_limit.is_some() {
        raw.get("history")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .map(|item| decorate_record(item, project))
            .collect()
    } else {
        Vec::new()
    };

    let raw_corrupt: Vec<CorruptEntry> = raw
        .get("corrupt")
        .cloned()
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default();
    let corrupt: Vec<CorruptEntry> = raw_corrupt
        .into_iter()
        .map(|mut item| {
            if item.location.is_none() {
                item.location = Some("active".to_string());
            }
            item.project = Some(project.name.clone());
            item.repo_root = Some(project.repo_root.to_string_lossy().into_owned());
            item.state_dir = Some(project.state_dir.to_string_lossy().into_owned());
            item
        })
        .collect();

    let residuals = if include_worktrees {
        inspect_residual_worktrees(project, &raw_sessions, Some(&store))
    } else {
        Vec::new()
    };

    let (history_total, history_matched) =
        populate_summary_counts(&mut summary, &sessions, &corrupt, &residuals, &raw);

    ProjectSnapshot {
        summary,
        sessions,
        history,
        history_total,
        history_matched,
        corrupt,
        residual_worktrees: residuals,
    }
}

pub(crate) fn collect_project_snapshots(
    projects: &[Project],
    history_limit: Option<usize>,
    result_filter: Option<&str>,
    agent_filter: Option<&str>,
    grep_filter: Option<&str>,
    include_worktrees: bool,
    scan_all_corrupt: bool,
) -> Vec<ProjectSnapshot> {
    if projects.len() <= 1 {
        return projects
            .iter()
            .map(|p| {
                list_project_snapshot_opts(
                    p,
                    history_limit,
                    result_filter,
                    agent_filter,
                    grep_filter,
                    include_worktrees,
                    scan_all_corrupt,
                )
            })
            .collect();
    }
    let workers = projects.len().min(4);
    let chunk_size = projects.len().div_ceil(workers);
    std::thread::scope(|s| {
        let handles: Vec<_> = projects
            .chunks(chunk_size)
            .map(|chunk| {
                s.spawn(move || {
                    chunk
                        .iter()
                        .map(|p| {
                            list_project_snapshot_opts(
                                p,
                                history_limit,
                                result_filter,
                                agent_filter,
                                grep_filter,
                                include_worktrees,
                                scan_all_corrupt,
                            )
                        })
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        let mut out = Vec::with_capacity(projects.len());
        for handle in handles {
            if let Ok(part) = handle.join() {
                out.extend(part);
            }
        }
        out
    })
}

pub(crate) fn execute_reclaim_worktree(
    wt: &ResidualWorktree,
    dry_run: bool,
    cwd: Option<&Path>,
) -> std::result::Result<(Option<ReclaimedWorktree>, Option<SkippedWorktree>), WorktreePruneError> {
    if wt.status != "reclaimable" {
        return Ok((
            None,
            Some(SkippedWorktree {
                session_id: wt.session_id.clone(),
                project: wt.project.clone(),
                worktree: wt.worktree.clone(),
                branch: wt.branch.clone(),
                status: wt.status.clone(),
                reason: wt.status_label.clone(),
            }),
        ));
    }

    let wt_path =
        canonicalize_clean(Path::new(&wt.worktree)).unwrap_or_else(|_| PathBuf::from(&wt.worktree));
    if cwd.is_some_and(|c| c.starts_with(&wt_path)) {
        return Ok((
            None,
            Some(SkippedWorktree {
                session_id: wt.session_id.clone(),
                project: wt.project.clone(),
                worktree: wt.worktree.clone(),
                branch: wt.branch.clone(),
                status: wt.status.clone(),
                reason: "current working directory is inside worktree".to_string(),
            }),
        ));
    }

    let target_repo = Path::new(&wt.target_worktree);
    let branch_exists = !git_output(
        target_repo,
        &[
            "rev-parse",
            "--verify",
            &format!("refs/heads/{}", wt.branch),
        ],
    )
    .is_empty();

    if dry_run {
        return Ok((
            Some(ReclaimedWorktree {
                session_id: wt.session_id.clone(),
                project: wt.project.clone(),
                worktree: wt.worktree.clone(),
                branch: wt.branch.clone(),
                branch_deleted: branch_exists,
            }),
            None,
        ));
    }

    if let Err(err) = git_run(target_repo, &["worktree", "remove", &wt.worktree], None) {
        return Err(WorktreePruneError {
            session_id: wt.session_id.clone(),
            project: wt.project.clone(),
            worktree: wt.worktree.clone(),
            error: err.message,
        });
    }
    let branch_deleted = if branch_exists {
        git_run(target_repo, &["branch", "-d", &wt.branch], None).is_ok()
    } else {
        false
    };
    Ok((
        Some(ReclaimedWorktree {
            session_id: wt.session_id.clone(),
            project: wt.project.clone(),
            worktree: wt.worktree.clone(),
            branch: wt.branch.clone(),
            branch_deleted,
        }),
        None,
    ))
}

pub(crate) fn prune_residual_list(
    residuals: &[ResidualWorktree],
    dry_run: bool,
) -> (
    Vec<ReclaimedWorktree>,
    Vec<SkippedWorktree>,
    Vec<WorktreePruneError>,
) {
    let cwd = std::env::current_dir()
        .ok()
        .map(|d| canonicalize_clean(&d).unwrap_or(d));
    let mut reclaimed = Vec::new();
    let mut skipped = Vec::new();
    let mut errors = Vec::new();
    for wt in residuals {
        match execute_reclaim_worktree(wt, dry_run, cwd.as_deref()) {
            Ok((Some(rec), _)) => reclaimed.push(rec),
            Ok((None, Some(skip))) => skipped.push(skip),
            Ok((None, None)) => {}
            Err(err) => errors.push(err),
        }
    }
    (reclaimed, skipped, errors)
}

pub(crate) fn reclaim_worktrees_locked(
    residuals: &[ResidualWorktree],
    dry_run: bool,
) -> (
    Vec<ReclaimedWorktree>,
    Vec<SkippedWorktree>,
    Vec<WorktreePruneError>,
) {
    if dry_run || !residuals.iter().any(|w| w.status == "reclaimable") {
        return prune_residual_list(residuals, dry_run);
    }

    let cwd = std::env::current_dir()
        .ok()
        .map(|d| canonicalize_clean(&d).unwrap_or(d));
    let mut groups: BTreeMap<String, Vec<&ResidualWorktree>> = BTreeMap::new();
    for wt in residuals {
        groups.entry(wt.state_dir.clone()).or_default().push(wt);
    }

    let mut reclaimed = Vec::new();
    let mut skipped = Vec::new();
    let mut errors = Vec::new();

    for (state_dir, items) in groups {
        let mut run_group = |active_worktrees: &BTreeSet<String>| {
            for wt in &items {
                let wt_clean = canonicalize_clean(Path::new(&wt.worktree))
                    .unwrap_or_else(|_| PathBuf::from(&wt.worktree))
                    .to_string_lossy()
                    .into_owned();
                if active_worktrees.contains(&wt_clean) || active_worktrees.contains(&wt.worktree) {
                    skipped.push(SkippedWorktree {
                        session_id: wt.session_id.clone(),
                        project: wt.project.clone(),
                        worktree: wt.worktree.clone(),
                        branch: wt.branch.clone(),
                        status: "active".to_string(),
                        reason: "adopted by an active session".to_string(),
                    });
                    continue;
                }
                match execute_reclaim_worktree(wt, false, cwd.as_deref()) {
                    Ok((Some(rec), _)) => reclaimed.push(rec),
                    Ok((None, Some(skip))) => skipped.push(skip),
                    Ok((None, None)) => {}
                    Err(err) => errors.push(err),
                }
            }
        };

        let sd_path = Path::new(&state_dir);
        if !state_dir.is_empty() && sd_path.is_dir() {
            match StateStore::new(sd_path.to_path_buf(), false).and_then(|store| {
                store.with_lock(false, || {
                    let (active, _) = store.load_active(None)?;
                    let active_wts: BTreeSet<String> = active
                        .into_iter()
                        .map(|r| {
                            canonicalize_clean(Path::new(&r.worktree))
                                .unwrap_or_else(|_| PathBuf::from(&r.worktree))
                                .to_string_lossy()
                                .into_owned()
                        })
                        .collect();
                    run_group(&active_wts);
                    Ok(())
                })
            }) {
                Ok(()) => {}
                Err(err) => {
                    for wt in items {
                        errors.push(WorktreePruneError {
                            session_id: wt.session_id.clone(),
                            project: wt.project.clone(),
                            worktree: wt.worktree.clone(),
                            error: err.message.clone(),
                        });
                    }
                }
            }
        } else {
            run_group(&BTreeSet::new());
        }
    }

    (reclaimed, skipped, errors)
}

pub(crate) fn list_all_command(
    projects: &[Project],
    history_limit: Option<usize>,
    result_filter: Option<&str>,
    agent_filter: Option<&str>,
    grep_filter: Option<&str>,
    include_worktrees: bool,
    warnings: &[String],
) -> Value {
    list_all_command_opts(
        projects,
        history_limit,
        result_filter,
        agent_filter,
        grep_filter,
        include_worktrees,
        false,
        warnings,
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "multi-project listing mirrors CLI filter and projection options"
)]
pub(crate) fn list_all_command_opts(
    projects: &[Project],
    history_limit: Option<usize>,
    result_filter: Option<&str>,
    agent_filter: Option<&str>,
    grep_filter: Option<&str>,
    include_worktrees: bool,
    scan_all_corrupt: bool,
    warnings: &[String],
) -> Value {
    let mut summaries = Vec::new();
    let mut sessions = Vec::new();
    let mut history = Vec::new();
    let mut corrupt = Vec::new();
    let mut residuals = Vec::new();
    let mut history_total = 0usize;
    let mut history_matched = 0usize;
    let has_filters = result_filter.is_some() || agent_filter.is_some() || grep_filter.is_some();

    let snapshots = collect_project_snapshots(
        projects,
        history_limit,
        result_filter,
        agent_filter,
        grep_filter,
        include_worktrees,
        scan_all_corrupt,
    );
    for snap in snapshots {
        summaries.push(snap.summary);
        sessions.extend(snap.sessions);
        corrupt.extend(snap.corrupt);
        residuals.extend(snap.residual_worktrees);
        if history_limit.is_some() {
            history.extend(snap.history);
            history_total += snap.history_total;
            if let Some(m) = snap.history_matched {
                history_matched += m;
            }
        }
    }

    sessions.sort_by(|a, b| {
        let ta = a
            .get("started_at")
            .and_then(|v| v.as_str())
            .and_then(|s| parse_time(s).ok());
        let tb = b
            .get("started_at")
            .and_then(|v| v.as_str())
            .and_then(|s| parse_time(s).ok());
        let pa = a
            .get("project")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_lowercase();
        let pb = b
            .get("project")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_lowercase();
        let ida = a.get("session_id").and_then(|v| v.as_str()).unwrap_or("");
        let idb = b.get("session_id").and_then(|v| v.as_str()).unwrap_or("");
        (ta, pa, ida).cmp(&(tb, pb, idb))
    });

    let mut out = json!({
        "projects": summaries,
        "sessions": sessions,
        "corrupt": corrupt,
        "residual_worktrees": residuals,
        "warnings": warnings,
    });

    if let Some(limit) = history_limit {
        history.sort_by(|a, b| {
            let ta = a
                .get("finished_at")
                .and_then(|v| v.as_str())
                .and_then(|s| parse_time(s).ok());
            let tb = b
                .get("finished_at")
                .and_then(|v| v.as_str())
                .and_then(|s| parse_time(s).ok());
            let ida = a.get("session_id").and_then(|v| v.as_str()).unwrap_or("");
            let idb = b.get("session_id").and_then(|v| v.as_str()).unwrap_or("");
            (tb, idb).cmp(&(ta, ida))
        });
        if limit > 0 && history.len() > limit {
            history.truncate(limit);
        }
        if let Some(obj) = out.as_object_mut() {
            obj.insert("history".to_string(), json!(history));
            obj.insert("history_total".to_string(), json!(history_total));
            if has_filters {
                obj.insert("history_matched".to_string(), json!(history_matched));
            }
        }
    }

    out
}
