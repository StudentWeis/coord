use crate::error::{CoordinationError, Result};
use crate::model::id::{
    is_valid_git_oid, validate_agent_name, validate_agent_session_id, validate_session_id,
};
use crate::model::scope::{normalize_scopes, scope_contains};
use crate::path_util::{ignores_case, is_absolute_any_platform};
use crate::time_util::{format_time, parse_time};
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use std::path::Path;

pub const SCHEMA_VERSION: u32 = 1;
pub const DEFAULT_LEASE_MINUTES: u32 = 120;
pub const DEFAULT_HISTORY_LIMIT: usize = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ActiveStatus {
    Working,
    Blocked,
}

impl ActiveStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Working => "working",
            Self::Blocked => "blocked",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FinishResult {
    Completed,
    Abandoned,
    Superseded,
}

impl FinishResult {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Abandoned => "abandoned",
            Self::Superseded => "superseded",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingIntegration {
    pub source_commit: String,
    pub target_base: String,
    pub integrated_commit: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkspacePhase {
    Preparing,
    Ready {
        pending_integration: Option<PendingIntegration>,
    },
    Integrated {
        source_commit: Option<String>,
        integrated_commit: String,
    },
}

impl WorkspacePhase {
    pub fn state_name(&self) -> &'static str {
        match self {
            Self::Preparing => "preparing",
            Self::Ready { .. } => "ready",
            Self::Integrated { .. } => "integrated",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagedWorkspace {
    pub target_worktree: String,
    pub target_branch: String,
    pub base_commit: String,
    pub phase: WorkspacePhase,
}

#[derive(Serialize, Deserialize)]
struct WireWorkspace {
    target_worktree: String,
    target_branch: String,
    base_commit: String,
    state: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pending_integration: Option<PendingIntegration>,
    #[serde(skip_serializing_if = "Option::is_none")]
    source_commit: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    integrated_commit: Option<String>,
}

impl Serialize for ManagedWorkspace {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        let (state, pending_integration, source_commit, integrated_commit) = match &self.phase {
            WorkspacePhase::Preparing => ("preparing".to_string(), None, None, None),
            WorkspacePhase::Ready {
                pending_integration,
            } => ("ready".to_string(), pending_integration.clone(), None, None),
            WorkspacePhase::Integrated {
                source_commit,
                integrated_commit,
            } => (
                "integrated".to_string(),
                None,
                source_commit.clone(),
                Some(integrated_commit.clone()),
            ),
        };
        WireWorkspace {
            target_worktree: self.target_worktree.clone(),
            target_branch: self.target_branch.clone(),
            base_commit: self.base_commit.clone(),
            state,
            pending_integration,
            source_commit,
            integrated_commit,
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for ManagedWorkspace {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        let wire = WireWorkspace::deserialize(deserializer)?;
        if wire.target_worktree.is_empty()
            || !is_absolute_any_platform(&wire.target_worktree)
            || wire.target_branch.is_empty()
            || wire.base_commit.is_empty()
        {
            return Err(serde::de::Error::custom("record has invalid workspace"));
        }
        if let Some(ref sc) = wire.source_commit
            && sc.is_empty()
        {
            return Err(serde::de::Error::custom("record has invalid workspace"));
        }
        let phase = match wire.state.as_str() {
            "preparing" => {
                if wire.pending_integration.is_some() {
                    return Err(serde::de::Error::custom(
                        "record has invalid pending integration",
                    ));
                }
                WorkspacePhase::Preparing
            }
            "ready" => {
                if let Some(ref p) = wire.pending_integration
                    && (!is_valid_git_oid(&p.source_commit)
                        || !is_valid_git_oid(&p.target_base)
                        || !is_valid_git_oid(&p.integrated_commit))
                {
                    return Err(serde::de::Error::custom(
                        "record has invalid pending integration",
                    ));
                }
                WorkspacePhase::Ready {
                    pending_integration: wire.pending_integration,
                }
            }
            "integrated" => {
                if wire.pending_integration.is_some() {
                    return Err(serde::de::Error::custom(
                        "record has invalid pending integration",
                    ));
                }
                let Some(ic) = wire.integrated_commit.filter(|s| !s.is_empty()) else {
                    return Err(serde::de::Error::custom("record has invalid workspace"));
                };
                WorkspacePhase::Integrated {
                    source_commit: wire.source_commit,
                    integrated_commit: ic,
                }
            }
            _ => return Err(serde::de::Error::custom("record has invalid workspace")),
        };
        Ok(Self {
            target_worktree: wire.target_worktree,
            target_branch: wire.target_branch,
            base_commit: wire.base_commit,
            phase,
        })
    }
}

fn default_agent() -> String {
    "unknown".to_string()
}

fn default_lease_minutes() -> u32 {
    DEFAULT_LEASE_MINUTES
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveRecord {
    pub schema_version: u32,
    pub session_id: String,
    #[serde(default = "default_agent")]
    pub agent: String,
    #[serde(default)]
    pub agent_session_id: Option<String>,
    pub task: String,
    pub status: ActiveStatus,
    pub write_scopes: Vec<String>,
    pub held_scopes: Vec<String>,
    pub worktree: String,
    #[serde(default)]
    pub branch: Option<String>,
    pub started_at: String,
    pub updated_at: String,
    pub heartbeat_at: String,
    #[serde(default = "default_lease_minutes")]
    pub lease_minutes: u32,
    pub lease_expires_at: String,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub blocked_by: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resumed_from: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace: Option<ManagedWorkspace>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryRecord {
    pub schema_version: u32,
    pub session_id: String,
    #[serde(default = "default_agent")]
    pub agent: String,
    #[serde(default)]
    pub agent_session_id: Option<String>,
    pub task: String,
    pub status: String,
    pub result: FinishResult,
    #[serde(default)]
    pub summary: String,
    pub write_scopes: Vec<String>,
    #[serde(default)]
    pub held_scopes: Vec<String>,
    pub worktree: String,
    #[serde(default)]
    pub branch: Option<String>,
    pub started_at: String,
    pub updated_at: String,
    pub heartbeat_at: String,
    pub finished_at: String,
    #[serde(default = "default_lease_minutes")]
    pub lease_minutes: u32,
    pub lease_expires_at: String,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub blocked_by: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resumed_from: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace: Option<ManagedWorkspace>,
}

struct CommonRecordFields<'a> {
    schema_version: u32,
    session_id: &'a str,
    expected_id: &'a str,
    agent: &'a str,
    agent_session_id: Option<&'a str>,
    task: &'a str,
    write_scopes: &'a [String],
    held_scopes: &'a [String],
    worktree: &'a str,
    branch: Option<&'a str>,
    started_at: &'a str,
    updated_at: &'a str,
    heartbeat_at: &'a str,
    lease_minutes: u32,
    lease_expires_at: &'a str,
    blocked_by: &'a [String],
    resumed_from: Option<&'a str>,
    workspace: Option<&'a ManagedWorkspace>,
}

fn validate_common_fields(f: &CommonRecordFields<'_>) -> Result<()> {
    if f.schema_version != SCHEMA_VERSION {
        return Err(CoordinationError::new("unsupported schema_version"));
    }
    if f.session_id != f.expected_id {
        return Err(CoordinationError::new("session_id does not match filename"));
    }
    validate_session_id(f.expected_id)?;
    validate_agent_name(f.agent)?;
    if let Some(native) = f.agent_session_id {
        validate_agent_session_id(native)?;
    }
    if f.task.trim().is_empty() {
        return Err(CoordinationError::new("record has invalid task"));
    }
    if f.worktree.is_empty() || !is_absolute_any_platform(f.worktree) {
        return Err(CoordinationError::new("record has invalid worktree"));
    }
    if f.workspace.is_some() && f.branch.is_none() {
        return Err(CoordinationError::new("record has invalid workspace"));
    }
    if !(1..=1440).contains(&f.lease_minutes) {
        return Err(CoordinationError::new("record has invalid lease_minutes"));
    }
    for id in f.blocked_by {
        validate_session_id(id)?;
    }
    if let Some(prev) = f.resumed_from {
        validate_session_id(prev)?;
    }
    if f.write_scopes.is_empty() {
        return Err(CoordinationError::new("record has invalid write_scopes"));
    }
    let normalized = normalize_scopes(f.write_scopes, false)?;
    if normalized != f.write_scopes {
        return Err(CoordinationError::new("record scopes are not normalized"));
    }
    let normalized_held = normalize_scopes(f.held_scopes, false)?;
    if normalized_held != f.held_scopes
        || f.held_scopes
            .iter()
            .any(|item| !normalized.iter().any(|s| scope_contains(s, item, false)))
    {
        return Err(CoordinationError::new("record has invalid held_scopes"));
    }
    parse_time(f.started_at)?;
    parse_time(f.updated_at)?;
    parse_time(f.heartbeat_at)?;
    parse_time(f.lease_expires_at)?;
    Ok(())
}

impl ActiveRecord {
    pub fn parse_and_validate(raw: &str, expected_id: &str) -> Result<Self> {
        let record: Self = serde_json::from_str(raw)
            .map_err(|e| CoordinationError::new(format!("invalid active record: {e}")))?;
        validate_common_fields(&CommonRecordFields {
            schema_version: record.schema_version,
            session_id: &record.session_id,
            expected_id,
            agent: &record.agent,
            agent_session_id: record.agent_session_id.as_deref(),
            task: &record.task,
            write_scopes: &record.write_scopes,
            held_scopes: &record.held_scopes,
            worktree: &record.worktree,
            branch: record.branch.as_deref(),
            started_at: &record.started_at,
            updated_at: &record.updated_at,
            heartbeat_at: &record.heartbeat_at,
            lease_minutes: record.lease_minutes,
            lease_expires_at: &record.lease_expires_at,
            blocked_by: &record.blocked_by,
            resumed_from: record.resumed_from.as_deref(),
            workspace: record.workspace.as_ref(),
        })?;
        Ok(record)
    }

    pub fn is_stale(&self, now: DateTime<Utc>) -> Result<bool> {
        Ok(now >= parse_time(&self.lease_expires_at)?)
    }

    pub fn renew_lease(&mut self, now: DateTime<Utc>) -> Result<()> {
        if !(1..=1440).contains(&self.lease_minutes) {
            return Err(CoordinationError::new("record has invalid lease_minutes"));
        }
        let formatted = format_time(now);
        let expires = format_time(now + Duration::minutes(i64::from(self.lease_minutes)));
        self.heartbeat_at = formatted.clone();
        self.updated_at = formatted;
        self.lease_expires_at = expires;
        Ok(())
    }

    pub fn ignore_case(&self) -> bool {
        let wt = Path::new(&self.worktree);
        if !wt.exists()
            && let Some(ref ws) = self.workspace
        {
            return ignores_case(Path::new(&ws.target_worktree));
        }
        ignores_case(wt)
    }

    pub fn pending_scopes(&self) -> Vec<String> {
        let ignore_case = self.ignore_case();
        self.write_scopes
            .iter()
            .filter(|scope| {
                !self
                    .held_scopes
                    .iter()
                    .any(|held| scope_contains(held, scope, ignore_case))
            })
            .cloned()
            .collect()
    }

    pub fn into_finished(
        self,
        result: FinishResult,
        summary: String,
        now: DateTime<Utc>,
    ) -> HistoryRecord {
        let ts = format_time(now);
        HistoryRecord {
            schema_version: self.schema_version,
            session_id: self.session_id,
            agent: self.agent,
            agent_session_id: self.agent_session_id,
            task: self.task,
            status: "finished".to_string(),
            result,
            summary,
            write_scopes: self.write_scopes,
            held_scopes: self.held_scopes,
            worktree: self.worktree,
            branch: self.branch,
            started_at: self.started_at,
            updated_at: ts.clone(),
            heartbeat_at: self.heartbeat_at,
            finished_at: ts,
            lease_minutes: self.lease_minutes,
            lease_expires_at: self.lease_expires_at,
            note: self.note,
            blocked_by: Vec::new(),
            resumed_from: self.resumed_from,
            workspace: self.workspace,
        }
    }

    pub fn matches_archived_core(&self, history: &HistoryRecord) -> bool {
        self.schema_version == history.schema_version
            && self.session_id == history.session_id
            && self.agent == history.agent
            && self.agent_session_id == history.agent_session_id
            && self.task == history.task
            && self.write_scopes == history.write_scopes
            && self.held_scopes == history.held_scopes
            && self.worktree == history.worktree
            && self.branch == history.branch
            && self.started_at == history.started_at
            && self.heartbeat_at == history.heartbeat_at
            && self.lease_minutes == history.lease_minutes
            && self.lease_expires_at == history.lease_expires_at
            && self.note == history.note
            && self.resumed_from == history.resumed_from
            && self.workspace == history.workspace
    }
}

impl HistoryRecord {
    pub fn parse_and_validate(raw: &str, expected_id: &str) -> Result<Self> {
        let record: Self = serde_json::from_str(raw)
            .map_err(|e| CoordinationError::new(format!("invalid history record: {e}")))?;
        if record.status != "finished" {
            return Err(CoordinationError::new("record has invalid status"));
        }
        validate_common_fields(&CommonRecordFields {
            schema_version: record.schema_version,
            session_id: &record.session_id,
            expected_id,
            agent: &record.agent,
            agent_session_id: record.agent_session_id.as_deref(),
            task: &record.task,
            write_scopes: &record.write_scopes,
            held_scopes: &record.held_scopes,
            worktree: &record.worktree,
            branch: record.branch.as_deref(),
            started_at: &record.started_at,
            updated_at: &record.updated_at,
            heartbeat_at: &record.heartbeat_at,
            lease_minutes: record.lease_minutes,
            lease_expires_at: &record.lease_expires_at,
            blocked_by: &record.blocked_by,
            resumed_from: record.resumed_from.as_deref(),
            workspace: record.workspace.as_ref(),
        })?;
        parse_time(&record.finished_at)?;
        Ok(record)
    }

    pub fn matches_retry(&self, candidate: &Self) -> bool {
        self.schema_version == candidate.schema_version
            && self.session_id == candidate.session_id
            && self.agent == candidate.agent
            && self.agent_session_id == candidate.agent_session_id
            && self.task == candidate.task
            && self.status == candidate.status
            && self.result == candidate.result
            && self.summary == candidate.summary
            && self.write_scopes == candidate.write_scopes
            && self.held_scopes == candidate.held_scopes
            && self.worktree == candidate.worktree
            && self.branch == candidate.branch
            && self.started_at == candidate.started_at
            && self.heartbeat_at == candidate.heartbeat_at
            && self.lease_minutes == candidate.lease_minutes
            && self.lease_expires_at == candidate.lease_expires_at
            && self.note == candidate.note
            && self.blocked_by == candidate.blocked_by
            && self.resumed_from == candidate.resumed_from
            && self.workspace == candidate.workspace
    }
}
