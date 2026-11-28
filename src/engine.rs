use crate::error::{CoordinationError, Result};
use crate::git::{
    git_common_dir, git_output, git_run, inspect_repo_state, is_ancestor, require_same_repository,
    require_worktree,
};
use crate::integrations::resolve_agent_identity;
use crate::model::id::{generate_session_id, validate_session_id};
use crate::model::record::{
    ActiveRecord, ActiveStatus, FinishResult, HistoryRecord, ManagedWorkspace, PendingIntegration,
    SCHEMA_VERSION, WorkspacePhase,
};
use crate::model::scope::{
    ScopeOverlap, apply_scope_updates, normalize_scopes, scope_contains, scopes_overlap,
};
use crate::path_util::{canonicalize_clean, ignores_case, same_path};
use crate::registry::{Project, inspect_residual_worktrees, load_config};
use crate::store::{CorruptEntry, StateStore};
use crate::time_util::{format_time, parse_time, utc_now};
use chrono::{DateTime, Duration, Utc};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration as StdDuration;

#[derive(Debug, Clone, Serialize)]
pub(crate) struct ConflictEntry {
    pub severity: String,
    pub reason: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub overlaps: Option<Vec<ScopeOverlap>>,
}

pub(crate) fn refresh_held_scopes(
    record: &mut ActiveRecord,
    previous: &[String],
    conflicts: &[ConflictEntry],
) -> Result<()> {
    let ignore_case = record.ignore_case();
    let mut retained = BTreeSet::new();
    for new_scope in &record.write_scopes {
        for old_scope in previous {
            if scope_contains(old_scope, new_scope, ignore_case) {
                retained.insert(new_scope.clone());
            } else if scope_contains(new_scope, old_scope, ignore_case) {
                // Keep the spelling of the requested prefix in the persisted grant.
                if new_scope == "." {
                    retained.insert(old_scope.clone());
                } else {
                    let new_parts: Vec<&str> = new_scope.split('/').collect();
                    let old_parts: Vec<&str> = old_scope.split('/').collect();
                    let mut combined = new_parts.clone();
                    if old_parts.len() > new_parts.len() {
                        combined.extend_from_slice(&old_parts[new_parts.len()..]);
                    }
                    retained.insert(combined.join("/"));
                }
            }
        }
    }

    let blocking: Vec<&ConflictEntry> = conflicts
        .iter()
        .filter(|c| c.severity == "blocking")
        .collect();

    if blocking.iter().any(|c| c.reason == "corrupt-active-record") {
        let retained_vec: Vec<String> = retained.into_iter().collect();
        record.held_scopes = normalize_scopes(&retained_vec, ignore_case)?;
        return Ok(());
    }

    let occupied: Vec<String> = blocking
        .iter()
        .filter_map(|c| c.overlaps.as_ref())
        .flatten()
        .map(|o| o.theirs.clone())
        .collect();

    let mut candidates = record.write_scopes.clone();
    candidates.extend(retained);
    let filtered: Vec<String> = candidates
        .into_iter()
        .filter(|scope| {
            scopes_overlap(std::slice::from_ref(scope), &occupied, ignore_case).is_empty()
        })
        .collect();
    record.held_scopes = normalize_scopes(&filtered, ignore_case)?;
    Ok(())
}

pub(crate) fn find_conflicts(
    candidate: &ActiveRecord,
    records: &[ActiveRecord],
    corrupt: &[CorruptEntry],
    now: DateTime<Utc>,
) -> Result<Vec<ConflictEntry>> {
    let mut conflicts = Vec::new();
    let root = Path::new(&candidate.worktree);
    let ignore_case = candidate.ignore_case();

    for bad in corrupt {
        conflicts.push(ConflictEntry {
            severity: "blocking".to_string(),
            reason: "corrupt-active-record".to_string(),
            session_id: None,
            task: None,
            status: None,
            file: Some(bad.file.clone()),
            error: Some(bad.error.clone()),
            overlaps: None,
        });
    }

    for other in records {
        let other_root = Path::new(&other.worktree);
        let separate = !same_path(root, other_root);
        let overlaps = scopes_overlap(
            &candidate.write_scopes,
            &other.held_scopes,
            ignore_case || (separate && other.ignore_case()),
        );
        if overlaps.is_empty() {
            continue;
        }
        let stale = other.is_stale(now)?;
        let (severity, reason) = if separate {
            (
                if stale { "stale" } else { "warning" },
                "cross-worktree-overlap",
            )
        } else {
            (
                if stale { "stale" } else { "blocking" },
                "write-write-overlap",
            )
        };
        conflicts.push(ConflictEntry {
            severity: severity.to_string(),
            reason: reason.to_string(),
            session_id: Some(other.session_id.clone()),
            task: Some(other.task.clone()),
            status: Some(other.status.as_str().to_string()),
            file: None,
            error: None,
            overlaps: Some(overlaps),
        });
    }

    Ok(conflicts)
}

pub(crate) fn blocking_ids(conflicts: &[ConflictEntry]) -> Vec<String> {
    let set: BTreeSet<String> = conflicts
        .iter()
        .filter(|c| c.severity == "blocking")
        .filter_map(|c| c.session_id.clone())
        .collect();
    set.into_iter().collect()
}

pub(crate) fn has_blocking_conflict(conflicts: &[ConflictEntry]) -> bool {
    conflicts.iter().any(|c| c.severity == "blocking")
}

fn visit_wait_cycle(
    session_id: &str,
    edges: &BTreeMap<String, Vec<ConflictEntry>>,
    visited: &mut BTreeSet<String>,
    path: &mut Vec<String>,
    trail: &mut Vec<Value>,
) -> Vec<Value> {
    if let Some(pos) = path.iter().position(|id| id == session_id) {
        return trail[pos..].to_vec();
    }
    if !visited.insert(session_id.to_string()) {
        return Vec::new();
    }
    if let Some(outgoing) = edges.get(session_id) {
        for edge in outgoing {
            let Some(ref target_id) = edge.session_id else {
                continue;
            };
            path.push(session_id.to_string());
            trail.push(json!({
                "session_id": session_id,
                "blocked_by": target_id,
                "overlaps": edge.overlaps.clone().unwrap_or_default(),
            }));
            let cycle = visit_wait_cycle(target_id, edges, visited, path, trail);
            path.pop();
            trail.pop();
            if !cycle.is_empty() {
                return cycle;
            }
        }
    }
    Vec::new()
}

pub(crate) fn scope_wait_cycle(
    record: &ActiveRecord,
    records: &[ActiveRecord],
    now: DateTime<Utc>,
) -> Result<Vec<Value>> {
    let mut all_records = Vec::with_capacity(records.len() + 1);
    all_records.push(record.clone());
    all_records.extend_from_slice(records);

    let mut edges: BTreeMap<String, Vec<ConflictEntry>> = BTreeMap::new();
    for item in &all_records {
        let peers: Vec<ActiveRecord> = all_records
            .iter()
            .filter(|other| other.session_id != item.session_id)
            .cloned()
            .collect();
        let item_conflicts = find_conflicts(item, &peers, &[], now)?
            .into_iter()
            .filter(|c| c.severity == "blocking" && c.session_id.is_some())
            .collect();
        edges.insert(item.session_id.clone(), item_conflicts);
    }

    let mut visited = BTreeSet::new();
    let mut path = Vec::new();
    let mut trail = Vec::new();
    Ok(visit_wait_cycle(
        &record.session_id,
        &edges,
        &mut visited,
        &mut path,
        &mut trail,
    ))
}

fn was_conflict_blocked(record: &ActiveRecord) -> bool {
    record.status == ActiveStatus::Blocked
        && (!record.blocked_by.is_empty()
            || record.held_scopes != record.write_scopes
            || record
                .workspace
                .as_ref()
                .is_some_and(|ws| ws.phase == WorkspacePhase::Preparing))
}

pub(crate) fn prepare_workspace(record: &mut ActiveRecord, store: &StateStore) -> Result<()> {
    let Some(ref ws) = record.workspace else {
        return Ok(());
    };
    let target = PathBuf::from(&ws.target_worktree);
    let base_commit = ws.base_commit.clone();
    let path = PathBuf::from(&record.worktree);
    let branch = record
        .branch
        .clone()
        .ok_or_else(|| CoordinationError::new("managed workspace lacks branch"))?;

    let setup_result: Result<()> = (|| {
        if path.exists() {
            require_worktree(&path, &branch)?;
            require_same_repository(&path, &target)?;
            let head = git_run(&path, &["rev-parse", "HEAD"], None)?;
            let status = git_run(&path, &["status", "--porcelain"], None)?;
            if head != base_commit || !status.is_empty() {
                return Err(CoordinationError::new(format!(
                    "existing worktree does not match pending session: {}",
                    path.display()
                )));
            }
        } else {
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
            }
            let tip = git_output(
                &target,
                &["rev-parse", "--verify", &format!("refs/heads/{branch}")],
            );
            if !tip.is_empty() && tip != base_commit {
                return Err(CoordinationError::new(format!(
                    "existing branch has unexpected commits: {branch}"
                )));
            }
            let path_str = path.to_string_lossy().into_owned();
            if tip.is_empty() {
                git_run(
                    &target,
                    &["worktree", "add", "-b", &branch, &path_str, &base_commit],
                    None,
                )?;
            } else {
                git_run(&target, &["worktree", "add", &path_str, &branch], None)?;
            }
        }
        if let Ok(canon) = canonicalize_clean(&path) {
            record.worktree = canon.to_string_lossy().into_owned();
        }
        if let Some(ref mut ws_mut) = record.workspace {
            ws_mut.phase = WorkspacePhase::Ready {
                pending_integration: None,
            };
        }
        record.renew_lease(utc_now())?;
        store.save_active(record)?;
        Ok(())
    })();

    setup_result.map_err(|err| {
        CoordinationError::with_code(
            "workspace-creation-incomplete",
            format!(
                "workspace creation incomplete; session_id={}; retry start with --session-id and the same task/scope: {}",
                record.session_id, err.message
            ),
            Some(json!({
                "session_id": record.session_id,
                "worktree": record.worktree,
            })),
        )
    })
}

fn resume_workspace(
    record: &mut ActiveRecord,
    previous_id: &str,
    repo: &Path,
    store: &StateStore,
) -> Result<()> {
    let previous_id = validate_session_id(previous_id)?;
    if store.has_active(previous_id)? {
        return Err(CoordinationError::new(
            "resume requires an archived session; active leases cannot be taken over",
        ));
    }
    let Some((_, old)) = store.find_history(previous_id)? else {
        return Err(CoordinationError::new(format!(
            "archived session not found: {previous_id}"
        )));
    };
    let Some(ref workspace) = old.workspace else {
        return Err(CoordinationError::new(
            "resume requires an unfinished managed worktree whose creation completed",
        ));
    };
    if old.result == FinishResult::Completed || workspace.phase == WorkspacePhase::Preparing {
        return Err(CoordinationError::new(
            "resume requires an unfinished managed worktree whose creation completed",
        ));
    }
    let (active, corrupt) = store.load_active(None)?;
    let (history, bad_history) = store.load_history()?;
    if !corrupt.is_empty() || !bad_history.is_empty() {
        return Err(CoordinationError::new(
            "cannot resume with corrupt coordination records",
        ));
    }
    if let Some(succ_id) = active
        .iter()
        .filter(|r| r.resumed_from.as_deref() == Some(previous_id))
        .map(|r| &r.session_id)
        .chain(
            history
                .iter()
                .filter(|r| r.resumed_from.as_deref() == Some(previous_id))
                .map(|r| &r.session_id),
        )
        .next()
    {
        return Err(CoordinationError::new(format!(
            "session already resumed as {succ_id}; inspect that session instead"
        )));
    }

    let source = PathBuf::from(&old.worktree);
    let target = PathBuf::from(&workspace.target_worktree);
    if !same_path(repo, &source) && !same_path(repo, &target) {
        return Err(CoordinationError::new(
            "resume must run from the recorded source or target worktree",
        ));
    }
    let old_branch = old
        .branch
        .as_deref()
        .ok_or_else(|| CoordinationError::new("archived workspace lacks branch"))?;
    for (p, br) in [
        (&source, old_branch),
        (&target, workspace.target_branch.as_str()),
    ] {
        require_worktree(p, br)?;
        git_run(
            p,
            &[
                "merge-base",
                "--is-ancestor",
                &workspace.base_commit,
                "HEAD",
            ],
            None,
        )?;
    }
    require_same_repository(&source, &target)?;
    if active
        .iter()
        .any(|r| same_path(Path::new(&r.worktree), &source) && !r.held_scopes.is_empty())
    {
        return Err(CoordinationError::new(
            "source worktree has active writers; coordinate before resuming",
        ));
    }

    record.worktree.clone_from(&old.worktree);
    record.branch.clone_from(&old.branch);
    record.resumed_from = Some(previous_id.to_string());
    record.workspace = Some(workspace.clone());
    Ok(())
}

pub(crate) fn integration_conflicts(
    record: &ActiveRecord,
    records: &[ActiveRecord],
) -> Result<Vec<ConflictEntry>> {
    let Some(ref workspace) = record.workspace else {
        return Err(CoordinationError::new(
            "integration requires a ready managed worktree",
        ));
    };
    if workspace.phase == WorkspacePhase::Preparing {
        return Err(CoordinationError::new(
            "integration requires a ready managed worktree",
        ));
    }
    let target = Path::new(&workspace.target_worktree);
    require_worktree(target, &workspace.target_branch)?;

    let mut conflicts: Vec<ConflictEntry> = records
        .iter()
        .filter(|other| {
            same_path(Path::new(&other.worktree), target) && !other.held_scopes.is_empty()
        })
        .map(|other| ConflictEntry {
            severity: "blocking".to_string(),
            reason: "integration-target-occupied".to_string(),
            session_id: Some(other.session_id.clone()),
            task: None,
            status: None,
            file: None,
            error: None,
            overlaps: Some(Vec::new()),
        })
        .collect();

    if !git_run(
        target,
        &["status", "--porcelain", "--untracked-files=all"],
        None,
    )?
    .is_empty()
    {
        conflicts.push(ConflictEntry {
            severity: "blocking".to_string(),
            reason: "integration-target-dirty".to_string(),
            session_id: None,
            task: None,
            status: None,
            file: None,
            error: None,
            overlaps: Some(Vec::new()),
        });
    }
    Ok(conflicts)
}

fn verify_clean_worktree(path: &Path, branch: &str, is_source: bool) -> Result<()> {
    require_worktree(path, branch)?;
    if !git_run(
        path,
        &["status", "--porcelain", "--untracked-files=all"],
        None,
    )?
    .is_empty()
    {
        return Err(CoordinationError::with_code(
            if is_source {
                "integration-source-dirty"
            } else {
                "integration-target-dirty"
            },
            format!(
                "coordinate ready changes or wait for a clean worktree: {}",
                path.display()
            ),
            None,
        ));
    }
    for marker in [
        "MERGE_HEAD",
        "CHERRY_PICK_HEAD",
        "REVERT_HEAD",
        "rebase-merge",
        "rebase-apply",
    ] {
        let marker_path = git_run(
            path,
            &["rev-parse", "--path-format=absolute", "--git-path", marker],
            None,
        )?;
        if Path::new(&marker_path).exists() {
            return Err(CoordinationError::new(format!(
                "Git operation in progress: {} ({marker})",
                path.display()
            )));
        }
    }
    Ok(())
}

fn verify_integrated_commit(
    target: &Path,
    tip: &str,
    target_tip: &str,
    source_commit: Option<&str>,
    integrated_commit: &str,
) -> Result<()> {
    let verified = git_run(
        target,
        &[
            "rev-parse",
            "--verify",
            &format!("{integrated_commit}^{{commit}}"),
        ],
        None,
    )?;
    if verified != integrated_commit {
        return Err(CoordinationError::new(
            "recorded integration is not a commit identity",
        ));
    }
    if let Some(sc) = source_commit
        && tip != sc
    {
        return Err(CoordinationError::new(
            "source commit changed after integration",
        ));
    }
    git_run(
        target,
        &["merge-base", "--is-ancestor", tip, integrated_commit],
        None,
    )?;
    git_run(
        target,
        &["merge-base", "--is-ancestor", integrated_commit, target_tip],
        None,
    )?;
    Ok(())
}

fn resolve_integration_plan(
    target: &Path,
    workspace: &ManagedWorkspace,
    tip: &str,
    target_tip: &str,
    existing_pending: Option<&PendingIntegration>,
) -> Result<(String, Option<String>)> {
    if let Some(pending) = existing_pending {
        if tip != pending.source_commit {
            return Err(CoordinationError::new(
                "source commit changed since integration was prepared",
            ));
        }
        git_run(
            target,
            &[
                "merge-base",
                "--is-ancestor",
                tip,
                &pending.integrated_commit,
            ],
            None,
        )?;
        git_run(
            target,
            &[
                "merge-base",
                "--is-ancestor",
                &pending.target_base,
                &pending.integrated_commit,
            ],
            None,
        )?;
        if !is_ancestor(target, &pending.integrated_commit, target_tip)?
            && target_tip != pending.target_base
        {
            return Err(CoordinationError::new(
                "target changed without the prepared integration commit",
            ));
        }
        Ok((
            pending.target_base.clone(),
            Some(pending.integrated_commit.clone()),
        ))
    } else if is_ancestor(target, tip, target_tip)? {
        if tip != workspace.base_commit {
            return Err(CoordinationError::with_code(
                "integration-snapshot-unknown",
                "target already contains the source, but no integration snapshot was recorded",
                None,
            ));
        }
        Ok((target_tip.to_string(), Some(target_tip.to_string())))
    } else {
        Ok((target_tip.to_string(), None))
    }
}

fn verify_held_scope_changes(
    source: &Path,
    target: &Path,
    target_base: &str,
    tip: &str,
    held_scopes: &[String],
) -> Result<()> {
    let contribution_base = git_run(source, &["merge-base", target_base, tip], None)?;
    let changed = git_run(
        source,
        &[
            "diff",
            "--no-renames",
            "--name-only",
            "-z",
            &contribution_base,
            tip,
        ],
        None,
    )?;
    let ignore_case = ignores_case(source) && ignores_case(target);
    let outside: Vec<&str> = changed
        .split('\0')
        .filter(|name| {
            !name.is_empty()
                && !held_scopes
                    .iter()
                    .any(|scope| scope_contains(scope, name, ignore_case))
        })
        .collect();
    if !outside.is_empty() {
        return Err(CoordinationError::new(format!(
            "committed changes outside held scope: {outside:?}"
        )));
    }
    Ok(())
}

fn create_integration_commit(
    target: &Path,
    target_tip: &str,
    tip: &str,
    source_branch: &str,
    task: &str,
) -> Result<String> {
    let tree_out = match git_run(
        target,
        &["merge-tree", "--write-tree", target_tip, tip],
        None,
    ) {
        Ok(out) => out,
        Err(err)
            if err.code == "git-error"
                && err
                    .details
                    .as_ref()
                    .and_then(|d| d.get("returncode"))
                    .and_then(Value::as_i64)
                    == Some(1) =>
        {
            return Err(CoordinationError::with_code(
                "merge-conflict",
                err.message,
                Some(json!({
                    "source_commit": tip,
                    "target_commit": target_tip,
                })),
            ));
        }
        Err(err) => return Err(err),
    };
    let tree = tree_out.lines().next().unwrap_or("").trim();
    let message = format!("Integrate {source_branch}: {task}\n");
    git_run(
        target,
        &["commit-tree", tree, "-p", target_tip, "-p", tip],
        Some(&message),
    )
}

fn verify_integration_preconditions(
    record: &ActiveRecord,
    workspace: &ManagedWorkspace,
    store: &StateStore,
) -> Result<(PathBuf, PathBuf, String)> {
    if workspace.phase == WorkspacePhase::Preparing {
        return Err(CoordinationError::with_code(
            "workspace-creation-incomplete",
            "workspace creation is incomplete; retry start first",
            Some(json!({ "session_id": record.session_id })),
        ));
    }
    let source = PathBuf::from(&record.worktree);
    let target = PathBuf::from(&workspace.target_worktree);
    let source_branch = record
        .branch
        .as_deref()
        .ok_or_else(|| CoordinationError::new("managed workspace lacks branch"))?
        .to_string();

    verify_clean_worktree(&source, &source_branch, true)?;
    verify_clean_worktree(&target, &workspace.target_branch, false)?;
    require_same_repository(&source, &target)?;

    let (records, corrupt) = store.load_active(Some(&record.session_id))?;
    if !corrupt.is_empty() {
        return Err(CoordinationError::new(
            "cannot integrate with corrupt active records",
        ));
    }
    let conflicts = integration_conflicts(record, &records)?;
    if !conflicts.is_empty() {
        return Err(CoordinationError::with_code(
            "integration-target-busy",
            "integration target is busy; use wait --integration",
            Some(json!(conflicts)),
        ));
    }
    Ok((source, target, source_branch))
}

fn fast_forward_integration_target(
    target: &Path,
    target_branch: &str,
    target_tip: &str,
    integrated_oid: &str,
    already_integrated: bool,
) -> Result<()> {
    if !already_integrated {
        if git_run(target, &["symbolic-ref", "--short", "HEAD"], None)? != target_branch {
            return Err(CoordinationError::new(
                "target branch changed during integration",
            ));
        }
        if git_run(target, &["rev-parse", "HEAD"], None)? != target_tip {
            return Err(CoordinationError::new(
                "target HEAD changed during integration; retry finish",
            ));
        }
        git_run(
            target,
            &[
                "merge",
                "--ff-only",
                "--no-overwrite-ignore",
                integrated_oid,
            ],
            None,
        )?;
    }
    git_run(
        target,
        &["merge-base", "--is-ancestor", integrated_oid, "HEAD"],
        None,
    )?;
    Ok(())
}

fn integrate_workspace(record: &mut ActiveRecord, store: &StateStore) -> Result<()> {
    let Some(workspace) = record.workspace.clone() else {
        return Ok(());
    };
    let (source, target, source_branch) =
        verify_integration_preconditions(record, &workspace, store)?;

    let tip = git_run(&source, &["rev-parse", "HEAD"], None)?;
    git_run(
        &source,
        &["merge-base", "--is-ancestor", &workspace.base_commit, &tip],
        None,
    )?;
    let target_tip = git_run(&target, &["rev-parse", "HEAD"], None)?;

    if let WorkspacePhase::Integrated {
        ref source_commit,
        ref integrated_commit,
    } = workspace.phase
    {
        return verify_integrated_commit(
            &target,
            &tip,
            &target_tip,
            source_commit.as_deref(),
            integrated_commit,
        );
    }

    let existing_pending = match &workspace.phase {
        WorkspacePhase::Ready {
            pending_integration,
        } => pending_integration.clone(),
        _ => None,
    };

    let (target_base, integrated) = resolve_integration_plan(
        &target,
        &workspace,
        &tip,
        &target_tip,
        existing_pending.as_ref(),
    )?;

    let already_integrated = match &integrated {
        Some(ic) => is_ancestor(&target, ic, &target_tip)?,
        None => false,
    };

    if !already_integrated {
        verify_held_scope_changes(&source, &target, &target_base, &tip, &record.held_scopes)?;
    }

    let integrated_oid = match integrated {
        Some(oid) => oid,
        None => {
            create_integration_commit(&target, &target_tip, &tip, &source_branch, &record.task)?
        }
    };

    if existing_pending.is_none() {
        if let Some(ref mut ws_mut) = record.workspace {
            ws_mut.phase = WorkspacePhase::Ready {
                pending_integration: Some(PendingIntegration {
                    source_commit: tip.clone(),
                    target_base,
                    integrated_commit: integrated_oid.clone(),
                }),
            };
        }
        store.save_active(record)?;
    }

    fast_forward_integration_target(
        &target,
        &workspace.target_branch,
        &target_tip,
        &integrated_oid,
        already_integrated,
    )?;

    if let Some(ref mut ws_mut) = record.workspace {
        ws_mut.phase = WorkspacePhase::Integrated {
            source_commit: Some(tip),
            integrated_commit: integrated_oid,
        };
    }
    store.save_active(record)?;
    Ok(())
}

pub(crate) struct StartParams {
    pub task: String,
    pub scopes: Vec<String>,
    pub note: Option<String>,
    pub agent: Option<String>,
    pub agent_session_id: Option<String>,
    pub session_id: Option<String>,
    pub worktree_mode: String,
    pub resume_from: Option<String>,
    pub lease_minutes: i64,
}

fn try_retry_preparing_session(
    session_id: &str,
    worktree_mode: &str,
    task: &str,
    scopes: &[String],
    repo: &Path,
    store: &StateStore,
) -> Result<Value> {
    let mut existing = store.load_one(session_id)?;
    let is_matching_retry = worktree_mode == "new"
        && existing.workspace.as_ref().is_some_and(|ws| {
            ws.phase == WorkspacePhase::Preparing && same_path(Path::new(&ws.target_worktree), repo)
        })
        && existing.task == task
        && existing.write_scopes == scopes;
    if !is_matching_retry {
        return Err(CoordinationError::new(format!(
            "active session already exists: {session_id}"
        )));
    }
    let (records, corrupt) = store.load_active(Some(session_id))?;
    let now_inner = utc_now();
    let conflicts = find_conflicts(&existing, &records, &corrupt, now_inner)?;
    if has_blocking_conflict(&conflicts) {
        return Err(CoordinationError::new(format!(
            "session {session_id} is blocked; resolve conflicts first"
        )));
    }
    existing.renew_lease(now_inner)?;
    existing.status = ActiveStatus::Working;
    let prev = existing.held_scopes.clone();
    refresh_held_scopes(&mut existing, &prev, &conflicts)?;
    prepare_workspace(&mut existing, store)?;
    Ok(json!({
        "record": existing,
        "conflicts": conflicts,
        "state_dir": store.root.to_string_lossy(),
    }))
}

fn attach_new_worktree_plan(
    record: &mut ActiveRecord,
    repo: &Path,
    branch: Option<String>,
) -> Result<()> {
    let Some(target_branch) = branch else {
        return Err(CoordinationError::new(
            "new worktrees require a named target branch",
        ));
    };
    let base_commit = git_run(repo, &["rev-parse", "HEAD"], None)?;
    let common = git_common_dir(repo)?;
    record.workspace = Some(ManagedWorkspace {
        target_worktree: repo.to_string_lossy().into_owned(),
        target_branch,
        base_commit,
        phase: WorkspacePhase::Preparing,
    });
    record.worktree = common
        .join("coord-worktrees")
        .join(&record.session_id)
        .to_string_lossy()
        .into_owned();
    record.branch = Some(format!("coord/{}", record.session_id));
    Ok(())
}

fn validate_start_inputs(
    params: &StartParams,
    repo: &Path,
    now: DateTime<Utc>,
) -> Result<(Vec<String>, u32, String, String)> {
    if params.resume_from.is_some() && params.worktree_mode != "current" {
        return Err(CoordinationError::new(
            "--resume-from cannot be combined with --worktree new",
        ));
    }
    let scopes = normalize_scopes(&params.scopes, ignores_case(repo))?;
    if scopes.is_empty() {
        return Err(CoordinationError::new(
            "write sessions require at least one --scope",
        ));
    }
    if !(1..=1440).contains(&params.lease_minutes) {
        return Err(CoordinationError::new(
            "--lease-minutes must be between 1 and 1440",
        ));
    }
    let lease_minutes = u32::try_from(params.lease_minutes)
        .map_err(|_| CoordinationError::new("--lease-minutes must be between 1 and 1440"))?;
    let session_id = match params.session_id {
        Some(ref id) => validate_session_id(id)?.to_string(),
        None => generate_session_id(now)?,
    };
    let task = params.task.trim().to_string();
    if task.is_empty() {
        return Err(CoordinationError::new("task cannot be empty"));
    }
    Ok((scopes, lease_minutes, session_id, task))
}

pub(crate) fn start_command(params: StartParams, repo: &Path, store: &StateStore) -> Result<Value> {
    let now = utc_now();
    let (scopes, lease_minutes, session_id, task) = validate_start_inputs(&params, repo, now)?;

    let branch = {
        let b = git_output(repo, &["branch", "--show-current"]);
        (!b.is_empty()).then_some(b)
    };
    let (config, _) = load_config();
    let (agent, native_id) = resolve_agent_identity(
        params.agent.as_deref(),
        params.agent_session_id.as_deref(),
        &config.agents,
    )?;

    let ts = format_time(now);
    let expires = format_time(now + Duration::minutes(i64::from(lease_minutes)));
    let mut record = ActiveRecord {
        schema_version: SCHEMA_VERSION,
        session_id: session_id.clone(),
        agent,
        agent_session_id: native_id,
        task,
        status: ActiveStatus::Working,
        write_scopes: scopes.clone(),
        held_scopes: Vec::new(),
        worktree: repo.to_string_lossy().into_owned(),
        branch: branch.clone(),
        started_at: ts.clone(),
        updated_at: ts.clone(),
        heartbeat_at: ts,
        lease_minutes,
        lease_expires_at: expires,
        note: params.note.unwrap_or_default(),
        blocked_by: Vec::new(),
        resumed_from: None,
        workspace: None,
    };

    if params.worktree_mode == "new" {
        attach_new_worktree_plan(&mut record, repo, branch)?;
    }

    store.with_lock(true, || {
        if store.has_active(&session_id)? {
            return try_retry_preparing_session(
                &session_id,
                &params.worktree_mode,
                &record.task,
                &scopes,
                repo,
                store,
            );
        }
        if store.has_any_history_file(&session_id)? {
            return Err(CoordinationError::new(format!(
                "session already archived: {session_id}"
            )));
        }
        if let Some(ref prev_id) = params.resume_from {
            resume_workspace(&mut record, prev_id, repo, store)?;
        }
        let (records, corrupt) = store.load_active(None)?;
        let now_inner = utc_now();
        record.renew_lease(now_inner)?;
        let conflicts = find_conflicts(&record, &records, &corrupt, now_inner)?;
        refresh_held_scopes(&mut record, &[], &conflicts)?;
        if has_blocking_conflict(&conflicts) {
            record.status = ActiveStatus::Blocked;
            record.blocked_by = blocking_ids(&conflicts);
        }
        store.save_active(&record)?;
        if params.worktree_mode == "new" && record.status != ActiveStatus::Blocked {
            prepare_workspace(&mut record, store)?;
        }
        Ok(json!({
            "record": record,
            "conflicts": conflicts,
            "state_dir": store.root.to_string_lossy(),
        }))
    })
}

pub(crate) struct UpdateParams {
    pub id: String,
    pub task: Option<String>,
    pub replace_scopes: Option<Vec<String>>,
    pub add_scopes: Option<Vec<String>>,
    pub remove_scopes: Option<Vec<String>>,
    pub note: Option<String>,
    pub status: Option<ActiveStatus>,
}

pub(crate) fn update_command(params: UpdateParams, store: &StateStore) -> Result<Value> {
    if params.replace_scopes.is_some()
        && (params.add_scopes.is_some() || params.remove_scopes.is_some())
    {
        return Err(CoordinationError::new(
            "--scope cannot be combined with --add-scope or --remove-scope",
        ));
    }
    store.with_lock(true, || {
        let mut record = store.load_one(&params.id)?;
        let previous = record.held_scopes.clone();
        let was_auto_blocked = was_conflict_blocked(&record);
        let scope_changed = params.replace_scopes.is_some()
            || params.add_scopes.is_some()
            || params.remove_scopes.is_some();
        if scope_changed {
            let ignore_case = record.ignore_case();
            record.write_scopes = apply_scope_updates(
                &record.write_scopes,
                params.replace_scopes.as_deref(),
                params.add_scopes.as_deref(),
                params.remove_scopes.as_deref(),
                ignore_case,
            )?;
        }
        if let Some(raw_task) = params.task {
            let trimmed = raw_task.trim().to_string();
            if trimmed.is_empty() {
                return Err(CoordinationError::new("task cannot be empty"));
            }
            record.task = trimmed;
        }
        if let Some(note) = params.note {
            record.note = note;
        }

        let (records, corrupt) = store.load_active(Some(&record.session_id))?;
        let now = utc_now();
        record.renew_lease(now)?;
        let conflicts = find_conflicts(&record, &records, &corrupt, now)?;
        let blocked = has_blocking_conflict(&conflicts);

        let desired_status = if let Some(s) = params.status {
            s
        } else if was_auto_blocked && !blocked {
            ActiveStatus::Working
        } else {
            record.status
        };

        if desired_status == ActiveStatus::Working && blocked {
            record.status = ActiveStatus::Blocked;
            refresh_held_scopes(&mut record, &previous, &conflicts)?;
        } else if desired_status == ActiveStatus::Blocked && !blocked && !was_auto_blocked {
            record.status = ActiveStatus::Blocked;
            refresh_held_scopes(&mut record, &previous, &conflicts)?;
            if !scope_changed {
                record.held_scopes = previous;
            }
        } else {
            record.status = desired_status;
            refresh_held_scopes(&mut record, &previous, &conflicts)?;
        }
        record.blocked_by = blocking_ids(&conflicts);

        if record.status == ActiveStatus::Working
            && record
                .workspace
                .as_ref()
                .is_some_and(|ws| ws.phase == WorkspacePhase::Preparing)
        {
            prepare_workspace(&mut record, store)?;
        } else {
            store.save_active(&record)?;
        }

        Ok(json!({
            "record": record,
            "conflicts": conflicts,
            "state_dir": store.root.to_string_lossy(),
        }))
    })
}

pub(crate) fn heartbeat_command(
    id: &str,
    note: Option<String>,
    store: &StateStore,
) -> Result<Value> {
    store.with_lock(true, || {
        let mut record = store.load_one(id)?;
        let previous = record.held_scopes.clone();
        let was_auto_blocked = was_conflict_blocked(&record);
        if let Some(n) = note {
            record.note = n;
        }
        let (records, corrupt) = store.load_active(Some(&record.session_id))?;
        let now = utc_now();
        record.renew_lease(now)?;
        let conflicts = find_conflicts(&record, &records, &corrupt, now)?;
        let blocked = has_blocking_conflict(&conflicts);

        if blocked {
            record.status = ActiveStatus::Blocked;
            refresh_held_scopes(&mut record, &previous, &conflicts)?;
        } else if was_auto_blocked {
            record.status = ActiveStatus::Working;
            refresh_held_scopes(&mut record, &previous, &conflicts)?;
        } else if record.status == ActiveStatus::Blocked {
            record.held_scopes = previous;
        } else {
            refresh_held_scopes(&mut record, &previous, &conflicts)?;
        }
        record.blocked_by = blocking_ids(&conflicts);

        if record.status == ActiveStatus::Working
            && record
                .workspace
                .as_ref()
                .is_some_and(|ws| ws.phase == WorkspacePhase::Preparing)
        {
            prepare_workspace(&mut record, store)?;
        } else {
            store.save_active(&record)?;
        }
        Ok(json!({
            "record": record,
            "conflicts": conflicts,
            "state_dir": store.root.to_string_lossy(),
        }))
    })
}

pub(crate) fn wait_command(
    id: &str,
    integration: bool,
    timeout_minutes: f64,
    poll_seconds: f64,
    store: &StateStore,
) -> Result<Value> {
    for (opt, val) in [
        ("--timeout-minutes", timeout_minutes),
        ("--poll-seconds", poll_seconds),
    ] {
        if !val.is_finite() || val <= 0.0 {
            return Err(CoordinationError::new(format!(
                "{opt} must be finite and greater than zero"
            )));
        }
    }
    let timeout_std = StdDuration::try_from_secs_f64(timeout_minutes * 60.0)
        .map_err(|_| CoordinationError::new("--timeout-minutes exceeds the supported duration"))?;
    let timeout_chrono = Duration::from_std(timeout_std)
        .map_err(|_| CoordinationError::new("--timeout-minutes exceeds the supported duration"))?;
    let Some(deadline) = utc_now().checked_add_signed(timeout_chrono) else {
        return Err(CoordinationError::new(
            "--timeout-minutes exceeds the supported duration",
        ));
    };

    loop {
        let (blocked, result, conflicts, lease_expires_at) = store.with_lock(true, || {
            let mut record = store.load_one(id)?;
            let previous = record.held_scopes.clone();
            let now = utc_now();
            record.renew_lease(now)?;
            let (records, corrupt) = store.load_active(Some(&record.session_id))?;
            let mut conflicts = find_conflicts(&record, &records, &corrupt, now)?;
            if integration {
                conflicts.extend(integration_conflicts(&record, &records)?);
            }
            let blocked = has_blocking_conflict(&conflicts);
            record.blocked_by = blocking_ids(&conflicts);
            if blocked {
                record.status = ActiveStatus::Blocked;
                record.held_scopes = previous;
                store.save_active(&record)?;
            } else {
                record.status = ActiveStatus::Working;
                refresh_held_scopes(&mut record, &previous, &conflicts)?;
                if record
                    .workspace
                    .as_ref()
                    .is_some_and(|ws| ws.phase == WorkspacePhase::Preparing)
                {
                    prepare_workspace(&mut record, store)?;
                } else {
                    store.save_active(&record)?;
                }
            }
            if blocked {
                let cycle = scope_wait_cycle(&record, &records, now)?;
                if !cycle.is_empty() {
                    return Err(CoordinationError::with_code(
                        "scope-wait-cycle",
                        "scope wait cycle detected; narrow scopes or coordinate execution order; held scopes are preserved",
                        Some(json!(cycle)),
                    ));
                }
            }
            let expires = record.lease_expires_at.clone();
            let payload = json!({
                "record": record,
                "conflicts": conflicts,
                "state_dir": store.root.to_string_lossy(),
            });
            Ok((blocked, payload, conflicts, expires))
        })?;

        if !blocked {
            return Ok(result);
        }
        let now = utc_now();
        if now >= deadline {
            let reasons: Vec<String> = conflicts
                .iter()
                .filter(|c| c.severity == "blocking")
                .map(|c| {
                    c.session_id
                        .clone()
                        .or_else(|| c.file.clone())
                        .unwrap_or_else(|| c.reason.clone())
                })
                .collect();
            return Err(CoordinationError::with_code(
                "wait-timeout",
                format!(
                    "still blocked by {} after {timeout_minutes} minutes",
                    reasons.join(", ")
                ),
                Some(json!(conflicts)),
            ));
        }

        let poll_dur = StdDuration::try_from_secs_f64(poll_seconds.min(60.0))
            .unwrap_or_else(|_| StdDuration::from_secs(60));
        let remaining_lease = (parse_time(&lease_expires_at)? - now)
            .to_std()
            .unwrap_or(StdDuration::ZERO)
            / 2;
        let remaining_deadline = (deadline - now).to_std().unwrap_or(StdDuration::ZERO);
        thread::sleep(poll_dur.min(remaining_lease).min(remaining_deadline));
    }
}

pub(crate) fn finish_command(
    id: &str,
    result: FinishResult,
    summary: Option<String>,
    store: &StateStore,
) -> Result<Value> {
    let now = utc_now();
    let summary_str = summary.unwrap_or_default();
    store.with_lock(true, || {
        let (destination, archived) = if let Some((dest, existing)) = store.find_history(id)? {
            if existing.result != result || existing.summary != summary_str {
                return Err(CoordinationError::new(format!(
                    "history record conflicts: {}",
                    dest.display()
                )));
            }
            (dest, existing)
        } else {
            let mut record = store.load_one(id)?;
            if result == FinishResult::Completed && record.workspace.is_some() {
                integrate_workspace(&mut record, store)?;
            }
            let finished = record.into_finished(result, summary_str, now);
            store.archive(finished, now)?
        };
        Ok(json!({
            "record": archived,
            "archived_to": destination.to_string_lossy(),
            "state_dir": store.root.to_string_lossy(),
        }))
    })
}

pub(crate) fn cleanup_command(store: &StateStore) -> Result<Value> {
    let report = store.with_lock(false, || store.cleanup_expired(utc_now()))?;
    Ok(json!(report))
}

fn matches_history_filters(
    record: &HistoryRecord,
    result_filter: Option<&str>,
    agent_filter: Option<&str>,
    grep_filter: Option<&str>,
) -> bool {
    if let Some(rf) = result_filter
        && record.result.as_str() != rf
    {
        return false;
    }
    if let Some(af) = agent_filter
        && !record.agent.eq_ignore_ascii_case(af)
    {
        return false;
    }
    if let Some(gf) = grep_filter {
        let needle = gf.to_lowercase();
        let mut haystack = format!(
            "{} {} {} {} {} {}",
            record.session_id,
            record.task,
            record.summary,
            record.note,
            record.agent,
            record.branch.as_deref().unwrap_or("")
        );
        for s in &record.write_scopes {
            haystack.push(' ');
            haystack.push_str(s);
        }
        for s in &record.held_scopes {
            haystack.push(' ');
            haystack.push_str(s);
        }
        if !haystack.to_lowercase().contains(&needle) {
            return false;
        }
    }
    true
}

pub(crate) struct ListOptions {
    pub history_limit: Option<usize>,
    pub result_filter: Option<String>,
    pub agent_filter: Option<String>,
    pub grep_filter: Option<String>,
    pub repo: Option<PathBuf>,
    pub include_worktrees: bool,
    pub scan_all_corrupt: bool,
}

fn attach_history_to_list(
    result: &mut Value,
    store: &StateStore,
    opts: &ListOptions,
    limit: usize,
    corrupt: Vec<CorruptEntry>,
    linked_history: Vec<CorruptEntry>,
) -> Result<()> {
    let has_filters =
        opts.result_filter.is_some() || opts.agent_filter.is_some() || opts.grep_filter.is_some();
    let (mut history, history_total, corrupt_history) =
        if has_filters || opts.scan_all_corrupt || limit == 0 {
            store.load_history_limited(None, true)?
        } else {
            store.load_history_limited(Some(limit), false)?
        };
    let mut dedup_hist_corrupt: BTreeMap<String, CorruptEntry> = BTreeMap::new();
    for item in corrupt_history.into_iter().chain(linked_history) {
        dedup_hist_corrupt.insert(item.file.clone(), item);
    }

    history.sort_by(|a, b| {
        let ta = parse_time(&a.finished_at).ok();
        let tb = parse_time(&b.finished_at).ok();
        (tb, &b.session_id).cmp(&(ta, &a.session_id))
    });

    if has_filters {
        history.retain(|item| {
            matches_history_filters(
                item,
                opts.result_filter.as_deref(),
                opts.agent_filter.as_deref(),
                opts.grep_filter.as_deref(),
            )
        });
    }
    let history_matched = history.len();
    if limit > 0 && history.len() > limit {
        history.truncate(limit);
    }

    let mut located_corrupt: Vec<CorruptEntry> = Vec::new();
    for mut item in corrupt {
        item.location = Some("active".to_string());
        located_corrupt.push(item);
    }
    for (_, mut item) in dedup_hist_corrupt {
        item.location = Some("history".to_string());
        located_corrupt.push(item);
    }

    if let Some(obj) = result.as_object_mut() {
        obj.insert("history".to_string(), json!(history));
        obj.insert("history_total".to_string(), json!(history_total));
        obj.insert("corrupt".to_string(), json!(located_corrupt));
        if has_filters {
            obj.insert("history_matched".to_string(), json!(history_matched));
        }
    }
    Ok(())
}

pub(crate) fn list_command(store: &StateStore, opts: &ListOptions) -> Result<Value> {
    let now = utc_now();
    let (raw_records, corrupt) = store.load_active(None)?;
    let mut records = Vec::new();
    let mut linked_history: Vec<CorruptEntry> = Vec::new();

    for record in raw_records {
        match store.find_history(&record.session_id) {
            Ok(Some((destination, archived))) => {
                if !record.matches_archived_core(&archived) {
                    return Err(CoordinationError::new(format!(
                        "history record conflicts: {}",
                        destination.display()
                    )));
                }
                // Hide duplicate active entry when matching archive already landed on disk.
            }
            Ok(None) => records.push(record),
            Err(err) if err.code == "corrupt-history-record" => {
                if let Some(details) = err.details
                    && let Ok(entry) = serde_json::from_value::<CorruptEntry>(details)
                {
                    linked_history.push(entry);
                }
                records.push(record);
            }
            Err(err) => return Err(err),
        }
    }

    records.sort_by(|a, b| {
        let ta = parse_time(&a.started_at).ok();
        let tb = parse_time(&b.started_at).ok();
        (ta, &a.session_id).cmp(&(tb, &b.session_id))
    });

    let mut decorated = Vec::with_capacity(records.len());
    for record in &records {
        let age = (now - parse_time(&record.heartbeat_at)?)
            .num_seconds()
            .max(0);
        let expired = record.is_stale(now)?;
        let mut val =
            serde_json::to_value(record).map_err(|e| CoordinationError::new(e.to_string()))?;
        if let Some(obj) = val.as_object_mut() {
            obj.insert("heartbeat_age_seconds".to_string(), json!(age));
            obj.insert("expired".to_string(), json!(expired));
        }
        decorated.push(val);
    }

    let mut combined_corrupt = corrupt.clone();
    combined_corrupt.extend(linked_history.clone());

    let mut result = json!({
        "sessions": decorated,
        "corrupt": combined_corrupt,
        "state_dir": store.root.to_string_lossy(),
    });

    if let Some(limit) = opts.history_limit {
        attach_history_to_list(&mut result, store, opts, limit, corrupt, linked_history)?;
    }

    if let Some(ref repo) = opts.repo
        && let Some(obj) = result.as_object_mut()
    {
        obj.insert("repo_state".to_string(), json!(inspect_repo_state(repo)));
        if opts.include_worktrees {
            let residuals = inspect_repo_worktrees(repo, store, &decorated);
            obj.insert("residual_worktrees".to_string(), json!(residuals));
        }
    }

    Ok(result)
}

pub(crate) fn inspect_repo_worktrees(
    repo: &Path,
    store: &StateStore,
    active_sessions: &[Value],
) -> Vec<crate::registry::ResidualWorktree> {
    let repo_root = if store.root.file_name().and_then(|n| n.to_str())
        == Some(".agent-coordination")
        && let Some(parent) = store.root.parent()
    {
        canonicalize_clean(parent).unwrap_or_else(|_| parent.to_path_buf())
    } else {
        canonicalize_clean(repo).unwrap_or_else(|_| repo.to_path_buf())
    };
    let name = repo_root
        .file_name()
        .map_or_else(|| "repo".to_string(), |n| n.to_string_lossy().into_owned());
    let project = Project {
        name,
        repo_root,
        state_dir: canonicalize_clean(&store.root).unwrap_or_else(|_| store.root.clone()),
        pinned: false,
        last_seen_at: String::new(),
        sources: Vec::new(),
        exists: true,
    };
    inspect_residual_worktrees(&project, active_sessions, Some(store))
}
