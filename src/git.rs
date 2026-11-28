use crate::error::{CoordinationError, Result};
use crate::path_util::{
    canonicalize_clean, expand_tilde, is_absolute_any_platform, resolve_clean_or_lexical, same_path,
};
use serde::Serialize;
use serde_json::json;
use std::collections::BTreeSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

#[derive(Debug, Clone, Serialize)]
pub(crate) struct RepoState {
    pub worktree: String,
    pub branch: Option<String>,
    pub head: Option<String>,
    pub dirty: bool,
}

fn git_local_variables() -> Result<&'static BTreeSet<String>> {
    static LOCAL_VARS: OnceLock<std::result::Result<BTreeSet<String>, String>> = OnceLock::new();
    let cached = LOCAL_VARS.get_or_init(|| {
        let null_device = if cfg!(windows) { "NUL" } else { "/dev/null" };
        let output = Command::new("git")
            .args(["rev-parse", "--local-env-vars"])
            .current_dir(std::env::temp_dir())
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", null_device)
            .output()
            .map_err(|e| format!("cannot invoke git: {e}"))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(format!(
                "cannot identify repository-local Git variables: {}",
                stderr.trim()
            ));
        }
        let mut vars: BTreeSet<String> = String::from_utf8_lossy(&output.stdout)
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(ToOwned::to_owned)
            .collect();
        vars.insert("GIT_NAMESPACE".to_string());
        vars.insert("GIT_QUARANTINE_PATH".to_string());
        Ok(vars)
    });
    match cached {
        Ok(vars) => Ok(vars),
        Err(msg) => Err(CoordinationError::new(msg.clone())),
    }
}

fn clean_git_command() -> Result<Command> {
    let local_vars = git_local_variables()?;
    let mut cmd = Command::new("git");
    for var in local_vars {
        cmd.env_remove(var);
    }
    cmd.env_remove(crate::osc7577::OSC7577_TOKEN_ENV);
    Ok(cmd)
}

pub(crate) fn git_output(repo: &Path, args: &[&str]) -> String {
    let Ok(mut cmd) = clean_git_command() else {
        return String::new();
    };
    cmd.arg("-C")
        .arg(repo)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let Ok(output) = cmd.output() else {
        return String::new();
    };
    if !output.status.success() {
        return String::new();
    }
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

pub(crate) fn git_run(repo: &Path, args: &[&str], input_text: Option<&str>) -> Result<String> {
    let mut cmd = clean_git_command()?;
    cmd.arg("-C").arg(repo).args(args);
    if input_text.is_some() {
        cmd.stdin(Stdio::piped());
    } else {
        cmd.stdin(Stdio::null());
    }
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd
        .spawn()
        .map_err(|e| CoordinationError::new(format!("cannot invoke git: {e}")))?;
    if let Some(input) = input_text
        && let Some(mut stdin) = child.stdin.take()
    {
        stdin.write_all(input.as_bytes())?;
    }
    let output = child.wait_with_output()?;
    if !output.status.success() {
        let code = output.status.code().unwrap_or(1);
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let detail = if stderr.is_empty() { stdout } else { stderr };
        return Err(CoordinationError::with_code(
            "git-error",
            format!(
                "git {} failed in {}: {}",
                args.join(" "),
                repo.display(),
                detail
            ),
            Some(json!({
                "arguments": args,
                "returncode": code,
            })),
        ));
    }
    let text = String::from_utf8_lossy(&output.stdout);
    Ok(text.trim_end_matches(['\r', '\n']).to_string())
}

pub(crate) fn find_repo(start: &Path) -> Result<PathBuf> {
    let root = git_output(start, &["rev-parse", "--show-toplevel"]);
    if root.is_empty() {
        return Err(CoordinationError::new(format!(
            "not inside a Git repository: {}",
            start.display()
        )));
    }
    let path = PathBuf::from(root);
    Ok(canonicalize_clean(&path).unwrap_or(path))
}

pub(crate) fn resolve_state_dir(repo: &Path, explicit: Option<&str>) -> Result<PathBuf> {
    let configured = explicit
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| {
            std::env::var("AGENT_COORDINATION_DIR")
                .ok()
                .filter(|s| !s.is_empty())
        });
    if let Some(raw) = configured {
        let expanded = expand_tilde(&raw);
        let joined = if expanded.is_absolute() {
            expanded
        } else {
            repo.join(expanded)
        };
        return Ok(resolve_clean_or_lexical(&joined));
    }
    let listing = git_run(repo, &["worktree", "list", "--porcelain", "-z"], None)?;
    let Some((first, _)) = listing.split_once('\0') else {
        return Err(CoordinationError::new(
            "cannot locate the primary worktree for the shared ledger",
        ));
    };
    let Some(raw_primary) = first.strip_prefix("worktree ") else {
        return Err(CoordinationError::new(
            "cannot locate the primary worktree for the shared ledger",
        ));
    };
    if !is_absolute_any_platform(raw_primary) {
        return Err(CoordinationError::new(
            "cannot locate the primary worktree for the shared ledger",
        ));
    }
    let primary = PathBuf::from(raw_primary);
    let clean_primary = canonicalize_clean(&primary).unwrap_or(primary);
    Ok(clean_primary.join(".agent-coordination"))
}

pub(crate) fn is_ancestor(repo: &Path, older: &str, newer: &str) -> Result<bool> {
    match git_run(repo, &["merge-base", "--is-ancestor", older, newer], None) {
        Ok(_) => Ok(true),
        Err(err)
            if err.code == "git-error"
                && err
                    .details
                    .as_ref()
                    .and_then(|d| d.get("returncode"))
                    .and_then(serde_json::Value::as_i64)
                    == Some(1) =>
        {
            Ok(false)
        }
        Err(err) => Err(err),
    }
}

pub(crate) fn require_worktree(path: &Path, branch: &str) -> Result<()> {
    let top = find_repo(path)?;
    if !same_path(&top, path) {
        return Err(CoordinationError::new(format!(
            "worktree or branch changed: {}",
            path.display()
        )));
    }
    let current = git_run(path, &["symbolic-ref", "--short", "HEAD"], None).map_err(|_| {
        CoordinationError::new(format!("worktree or branch changed: {}", path.display()))
    })?;
    if current != branch {
        return Err(CoordinationError::new(format!(
            "worktree or branch changed: {}",
            path.display()
        )));
    }
    Ok(())
}

pub(crate) fn git_common_dir(path: &Path) -> Result<PathBuf> {
    let raw = git_run(
        path,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        None,
    )?;
    Ok(resolve_clean_or_lexical(Path::new(&raw)))
}

pub(crate) fn require_same_repository(source: &Path, target: &Path) -> Result<()> {
    let left = git_common_dir(source)?;
    let right = git_common_dir(target)?;
    if !same_path(&left, &right) {
        return Err(CoordinationError::new(
            "source and target no longer share a Git repository",
        ));
    }
    Ok(())
}

pub(crate) fn inspect_repo_state(repo: &Path) -> RepoState {
    let mut branch = None;
    let mut head = None;
    let mut dirty = false;
    if let Ok(mut cmd) = clean_git_command() {
        cmd.args([
            "--no-optional-locks",
            "-C",
            &repo.to_string_lossy(),
            "status",
            "--porcelain=v2",
            "--branch",
            "--untracked-files=all",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
        if let Ok(output) = cmd.output()
            && output.status.success()
        {
            for line in String::from_utf8_lossy(&output.stdout).lines() {
                if let Some(oid) = line.strip_prefix("# branch.oid ") {
                    let oid = oid.trim();
                    if oid != "(initial)" {
                        head = Some(oid.to_string());
                    }
                } else if let Some(name) = line.strip_prefix("# branch.head ") {
                    let name = name.trim();
                    if name != "(detached)" {
                        branch = Some(name.to_string());
                    }
                } else if !line.is_empty() && !line.starts_with('#') {
                    dirty = true;
                }
            }
        }
    }
    RepoState {
        worktree: repo.to_string_lossy().into_owned(),
        branch,
        head,
        dirty,
    }
}
