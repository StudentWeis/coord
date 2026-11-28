use crate::TestResult;
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use tempfile::TempDir;

struct RepoEnv {
    _tmp: TempDir,
    home: PathBuf,
    repo: PathBuf,
}

impl RepoEnv {
    fn new() -> TestResult<Self> {
        let tmp = TempDir::new()?;
        let root = dunce::canonicalize(tmp.path()).unwrap_or_else(|_| tmp.path().to_path_buf());
        let home = root.join("home");
        let repo = root.join("repo");
        fs::create_dir_all(&home)?;
        fs::create_dir_all(&repo)?;

        Self::git(&repo, &["init", "-b", "main"])?;
        Self::git(&repo, &["config", "user.name", "Test"])?;
        Self::git(&repo, &["config", "user.email", "test@example.com"])?;
        fs::create_dir_all(repo.join("src"))?;
        fs::write(repo.join("src/lib.rs"), "pub fn base() -> i32 { 1 }\n")?;
        Self::git(&repo, &["add", "."])?;
        Self::git(&repo, &["commit", "-m", "initial"])?;

        Ok(Self {
            _tmp: tmp,
            home,
            repo,
        })
    }

    fn git(cwd: &Path, args: &[&str]) -> TestResult<String> {
        let out = Command::new("git").current_dir(cwd).args(args).output()?;
        assert!(
            out.status.success(),
            "git {args:?} failed in {}: {}",
            cwd.display(),
            String::from_utf8_lossy(&out.stderr)
        );
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    }

    fn coord_in(&self, cwd: &Path, args: &[&str]) -> TestResult<Output> {
        Ok(Command::new(env!("CARGO_BIN_EXE_coord"))
            .current_dir(cwd)
            .env("HOME", &self.home)
            .env("USERPROFILE", &self.home)
            .env("COORD_CONFIG", self.home.join("config.toml"))
            .env("COORD_REGISTRY", self.home.join("registry.json"))
            .env("COORD_TZ", "+00:00")
            .env_remove("AGENT_COORDINATION_DIR")
            .args(args)
            .output()?)
    }

    fn ok_in(&self, cwd: &Path, args: &[&str]) -> TestResult<Value> {
        let out = self.coord_in(cwd, args)?;
        assert!(
            out.status.success(),
            "coord {args:?} failed: stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
        Ok(serde_json::from_slice(&out.stdout)?)
    }

    fn err_in(&self, cwd: &Path, args: &[&str]) -> TestResult<Value> {
        let out = self.coord_in(cwd, args)?;
        assert!(!out.status.success(), "expected failure for {args:?}");
        Ok(serde_json::from_slice(&out.stderr)?)
    }
}

#[test]
fn managed_worktree_integrates_diverged_branches_and_reports_reclaimable() -> TestResult {
    let env = RepoEnv::new()?;

    let started = env.ok_in(
        &env.repo,
        &[
            "start",
            "--session-id",
            "wt-1",
            "--task",
            "Add feature module",
            "--scope",
            "src/feature.rs",
            "--worktree",
            "new",
            "--json",
        ],
    )?;
    assert_eq!(started["record"]["workspace"]["state"], "ready");
    assert_eq!(started["record"]["branch"], "coord/wt-1");
    let wt_path = PathBuf::from(
        started["record"]["worktree"]
            .as_str()
            .ok_or("worktree path")?,
    );
    assert!(wt_path.is_dir());

    // Advance main independently so integration performs a real two-parent merge-tree!
    fs::write(env.repo.join("README.md"), "main progress\n")?;
    RepoEnv::git(&env.repo, &["add", "README.md"])?;
    RepoEnv::git(&env.repo, &["commit", "-m", "main advance"])?;

    // Commit inside scope on managed worktree.
    fs::write(
        wt_path.join("src/feature.rs"),
        "pub fn feat() -> i32 { 2 }\n",
    )?;
    RepoEnv::git(&wt_path, &["add", "src/feature.rs"])?;
    RepoEnv::git(&wt_path, &["commit", "-m", "add feature"])?;

    let finished = env.ok_in(
        &wt_path,
        &[
            "finish",
            "--id",
            "wt-1",
            "--result",
            "completed",
            "--summary",
            "Implemented feature",
            "--json",
        ],
    )?;
    assert_eq!(finished["record"]["workspace"]["state"], "integrated");
    let integrated_commit = finished["record"]["workspace"]["integrated_commit"]
        .as_str()
        .ok_or("integrated_commit")?
        .to_string();
    let main_head = RepoEnv::git(&env.repo, &["rev-parse", "HEAD"])?;
    assert_eq!(main_head, integrated_commit);
    assert!(env.repo.join("src/feature.rs").is_file());

    // Retrying finish with the exact same arguments is idempotent and returns the same snapshot.
    let retry = env.ok_in(
        &env.repo,
        &[
            "finish",
            "--id",
            "wt-1",
            "--result",
            "completed",
            "--summary",
            "Implemented feature",
            "--json",
        ],
    )?;
    assert_eq!(
        retry["record"]["workspace"]["integrated_commit"],
        integrated_commit
    );

    // Residual worktree is now classified as reclaimable with a non-forced cleanup command.
    let wts = env.ok_in(&env.repo, &["worktrees", "--json"])?;
    let residuals = wts["residual_worktrees"]
        .as_array()
        .ok_or("residual_worktrees array")?;
    assert_eq!(residuals.len(), 1);
    assert_eq!(residuals[0]["status"], "reclaimable");
    let cleanup_cmd = residuals[0]["cleanup_command"]
        .as_str()
        .ok_or("cleanup_command")?;
    assert!(cleanup_cmd.contains("worktree remove"));
    assert!(!cleanup_cmd.contains("--force"));
    Ok(())
}

#[test]
fn rejects_out_of_scope_commits_and_detects_merge_conflicts_without_dirtying_target() -> TestResult
{
    let env = RepoEnv::new()?;

    // 1. Out-of-scope commit check
    let s_out = env.ok_in(
        &env.repo,
        &[
            "start",
            "--session-id",
            "wt-scope",
            "--task",
            "Scoped edit",
            "--scope",
            "docs",
            "--worktree",
            "new",
            "--json",
        ],
    )?;
    let wt_scope = PathBuf::from(s_out["record"]["worktree"].as_str().ok_or("wt_scope")?);
    fs::write(wt_scope.join("src/lib.rs"), "// unauthorized\n")?;
    RepoEnv::git(&wt_scope, &["add", "src/lib.rs"])?;
    RepoEnv::git(&wt_scope, &["commit", "-m", "touch outside scope"])?;

    let scope_err = env.err_in(
        &wt_scope,
        &[
            "finish",
            "--id",
            "wt-scope",
            "--result",
            "completed",
            "--json",
        ],
    )?;
    assert!(
        scope_err["error"]["message"]
            .as_str()
            .ok_or("scope_err message")?
            .contains("committed changes outside held scope")
    );
    env.ok_in(
        &wt_scope,
        &[
            "finish",
            "--id",
            "wt-scope",
            "--result",
            "abandoned",
            "--json",
        ],
    )?;

    // 2. Object-store merge conflict check
    let s_conf = env.ok_in(
        &env.repo,
        &[
            "start",
            "--session-id",
            "wt-conflict",
            "--task",
            "Conflicting edit",
            "--scope",
            "src/lib.rs",
            "--worktree",
            "new",
            "--json",
        ],
    )?;
    let wt_conf = PathBuf::from(s_conf["record"]["worktree"].as_str().ok_or("wt_conf")?);
    fs::write(wt_conf.join("src/lib.rs"), "pub fn base() -> i32 { 100 }\n")?;
    RepoEnv::git(&wt_conf, &["add", "src/lib.rs"])?;
    RepoEnv::git(&wt_conf, &["commit", "-m", "branch edit"])?;

    // Conflicting commit on main
    fs::write(
        env.repo.join("src/lib.rs"),
        "pub fn base() -> i32 { 999 }\n",
    )?;
    RepoEnv::git(&env.repo, &["add", "src/lib.rs"])?;
    RepoEnv::git(&env.repo, &["commit", "-m", "main conflicting edit"])?;

    let conflict_err = env.err_in(
        &wt_conf,
        &[
            "finish",
            "--id",
            "wt-conflict",
            "--result",
            "completed",
            "--json",
        ],
    )?;
    assert_eq!(conflict_err["error"]["code"], "merge-conflict");
    // Target worktree must remain completely clean with no MERGE_HEAD!
    assert_eq!(RepoEnv::git(&env.repo, &["status", "--porcelain"])?, "");
    assert!(!env.repo.join(".git/MERGE_HEAD").exists());
    Ok(())
}

#[test]
fn resume_from_adopts_abandoned_worktree_and_prevents_double_resume() -> TestResult {
    let env = RepoEnv::new()?;

    let orig = env.ok_in(
        &env.repo,
        &[
            "start",
            "--session-id",
            "old-wt",
            "--task",
            "Initial attempt",
            "--scope",
            "src",
            "--worktree",
            "new",
            "--json",
        ],
    )?;
    let wt_path = PathBuf::from(orig["record"]["worktree"].as_str().ok_or("orig wt")?);
    fs::write(wt_path.join("src/wip.rs"), "// uncommitted work\n")?;

    env.ok_in(
        &wt_path,
        &[
            "finish",
            "--id",
            "old-wt",
            "--result",
            "abandoned",
            "--json",
        ],
    )?;

    let resumed = env.ok_in(
        &env.repo,
        &[
            "start",
            "--session-id",
            "new-wt",
            "--task",
            "Resumed attempt",
            "--scope",
            "src",
            "--resume-from",
            "old-wt",
            "--json",
        ],
    )?;
    assert_eq!(resumed["record"]["resumed_from"], "old-wt");
    assert_eq!(resumed["record"]["branch"], "coord/old-wt");
    assert!(
        wt_path.join("src/wip.rs").is_file(),
        "uncommitted work must be preserved untouched"
    );

    // Attempting to resume old-wt again must fail and point to new-wt.
    let dup = env.err_in(
        &env.repo,
        &[
            "start",
            "--session-id",
            "third-wt",
            "--task",
            "Duplicate resume",
            "--scope",
            "src",
            "--resume-from",
            "old-wt",
            "--json",
        ],
    )?;
    assert!(
        dup["error"]["message"]
            .as_str()
            .ok_or("dup message")?
            .contains("already resumed as new-wt")
    );
    Ok(())
}

fn seed_prune_worktrees(env: &RepoEnv) -> TestResult<(PathBuf, PathBuf, PathBuf)> {
    // 1. Merged and clean worktree -> reclaimable
    let s_clean = env.ok_in(
        &env.repo,
        &[
            "start",
            "--session-id",
            "wt-clean",
            "--task",
            "Clean integrated worktree",
            "--scope",
            "src/clean.rs",
            "--worktree",
            "new",
            "--json",
        ],
    )?;
    let wt_clean = PathBuf::from(s_clean["record"]["worktree"].as_str().ok_or("wt_clean")?);
    fs::write(wt_clean.join("src/clean.rs"), "pub fn clean() {}\n")?;
    RepoEnv::git(&wt_clean, &["add", "src/clean.rs"])?;
    RepoEnv::git(&wt_clean, &["commit", "-m", "clean work"])?;
    env.ok_in(
        &wt_clean,
        &[
            "finish",
            "--id",
            "wt-clean",
            "--result",
            "completed",
            "--summary",
            "Integrated",
            "--json",
        ],
    )?;

    // 2. Dirty abandoned worktree -> skipped
    let s_dirty = env.ok_in(
        &env.repo,
        &[
            "start",
            "--session-id",
            "wt-dirty",
            "--task",
            "Dirty abandoned worktree",
            "--scope",
            "src/dirty.rs",
            "--worktree",
            "new",
            "--json",
        ],
    )?;
    let wt_dirty = PathBuf::from(s_dirty["record"]["worktree"].as_str().ok_or("wt_dirty")?);
    fs::write(wt_dirty.join("src/dirty.rs"), "// dirty\n")?;
    env.ok_in(
        &wt_dirty,
        &[
            "finish",
            "--id",
            "wt-dirty",
            "--result",
            "abandoned",
            "--json",
        ],
    )?;

    // 3. Unmerged committed worktree -> skipped
    let s_unmerged = env.ok_in(
        &env.repo,
        &[
            "start",
            "--session-id",
            "wt-unmerged",
            "--task",
            "Unmerged worktree",
            "--scope",
            "src/unmerged.rs",
            "--worktree",
            "new",
            "--json",
        ],
    )?;
    let wt_unmerged = PathBuf::from(
        s_unmerged["record"]["worktree"]
            .as_str()
            .ok_or("wt_unmerged")?,
    );
    fs::write(wt_unmerged.join("src/unmerged.rs"), "pub fn wip() {}\n")?;
    RepoEnv::git(&wt_unmerged, &["add", "src/unmerged.rs"])?;
    RepoEnv::git(&wt_unmerged, &["commit", "-m", "unmerged commit"])?;
    env.ok_in(
        &wt_unmerged,
        &[
            "finish",
            "--id",
            "wt-unmerged",
            "--result",
            "abandoned",
            "--json",
        ],
    )?;

    Ok((wt_clean, wt_dirty, wt_unmerged))
}

#[test]
fn worktrees_prune_reclaims_merged_clean_and_skips_dirty_or_unmerged() -> TestResult {
    let env = RepoEnv::new()?;
    let (wt_clean, wt_dirty, wt_unmerged) = seed_prune_worktrees(&env)?;

    // Dry-run previews reclamation without removing any directory or branch.
    let preview = env.ok_in(&env.repo, &["worktrees", "prune", "--dry-run", "--json"])?;
    assert_eq!(preview["dry_run"], true);
    assert_eq!(
        preview["reclaimed"]
            .as_array()
            .ok_or("preview reclaimed")?
            .len(),
        1
    );
    assert_eq!(preview["reclaimed"][0]["session_id"], "wt-clean");
    assert_eq!(
        preview["skipped"]
            .as_array()
            .ok_or("preview skipped")?
            .len(),
        2
    );
    assert!(wt_clean.is_dir());

    // Actual prune removes only wt-clean and its merged branch, preserving dirty & unmerged worktrees.
    let pruned = env.ok_in(&env.repo, &["worktrees", "prune", "--json"])?;
    assert_eq!(pruned["dry_run"], false);
    assert_eq!(
        pruned["reclaimed"]
            .as_array()
            .ok_or("pruned reclaimed")?
            .len(),
        1
    );
    assert_eq!(pruned["reclaimed"][0]["session_id"], "wt-clean");
    assert_eq!(pruned["reclaimed"][0]["branch_deleted"], true);
    assert_eq!(
        pruned["skipped"].as_array().ok_or("pruned skipped")?.len(),
        2
    );

    assert!(!wt_clean.exists());
    assert!(wt_dirty.is_dir());
    assert!(wt_unmerged.is_dir());
    let branch_check = Command::new("git")
        .current_dir(&env.repo)
        .args(["rev-parse", "--verify", "refs/heads/coord/wt-clean"])
        .output()?;
    assert!(!branch_check.status.success());
    Ok(())
}
