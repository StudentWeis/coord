use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use tempfile::TempDir;

struct RepoEnv {
    _tmp: TempDir,
    home: PathBuf,
    repo: PathBuf,
}

impl RepoEnv {
    fn new() -> Self {
        let tmp = TempDir::new().unwrap();
        let root = dunce::canonicalize(tmp.path()).unwrap_or_else(|_| tmp.path().to_path_buf());
        let home = root.join("home");
        let repo = root.join("repo");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&repo).unwrap();

        Self::git(&repo, &["init", "-b", "main"]);
        Self::git(&repo, &["config", "user.name", "Test"]);
        Self::git(&repo, &["config", "user.email", "test@example.com"]);
        fs::create_dir_all(repo.join("src")).unwrap();
        fs::write(repo.join("src/lib.rs"), "pub fn base() -> i32 { 1 }\n").unwrap();
        Self::git(&repo, &["add", "."]);
        Self::git(&repo, &["commit", "-m", "initial"]);

        Self {
            _tmp: tmp,
            home,
            repo,
        }
    }

    fn git(cwd: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .current_dir(cwd)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {:?} failed in {}: {}",
            args,
            cwd.display(),
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    fn coord_in(&self, cwd: &Path, args: &[&str]) -> std::process::Output {
        Command::new(env!("CARGO_BIN_EXE_coord"))
            .current_dir(cwd)
            .env("HOME", &self.home)
            .env("USERPROFILE", &self.home)
            .env("COORD_CONFIG", self.home.join("config.toml"))
            .env("COORD_REGISTRY", self.home.join("registry.json"))
            .env("COORD_TZ", "+00:00")
            .env_remove("AGENT_COORDINATION_DIR")
            .args(args)
            .output()
            .unwrap()
    }

    fn ok_in(&self, cwd: &Path, args: &[&str]) -> Value {
        let out = self.coord_in(cwd, args);
        assert!(
            out.status.success(),
            "coord {:?} failed: stderr={}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).unwrap()
    }

    fn err_in(&self, cwd: &Path, args: &[&str]) -> Value {
        let out = self.coord_in(cwd, args);
        assert!(!out.status.success(), "expected failure for {:?}", args);
        serde_json::from_slice(&out.stderr).unwrap()
    }
}

#[test]
fn managed_worktree_integrates_diverged_branches_and_reports_reclaimable() {
    let env = RepoEnv::new();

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
    );
    assert_eq!(started["record"]["workspace"]["state"], "ready");
    assert_eq!(started["record"]["branch"], "coord/wt-1");
    let wt_path = PathBuf::from(started["record"]["worktree"].as_str().unwrap());
    assert!(wt_path.is_dir());

    // Advance main independently so integration performs a real two-parent merge-tree!
    fs::write(env.repo.join("README.md"), "main progress\n").unwrap();
    RepoEnv::git(&env.repo, &["add", "README.md"]);
    RepoEnv::git(&env.repo, &["commit", "-m", "main advance"]);

    // Commit inside scope on managed worktree.
    fs::write(
        wt_path.join("src/feature.rs"),
        "pub fn feat() -> i32 { 2 }\n",
    )
    .unwrap();
    RepoEnv::git(&wt_path, &["add", "src/feature.rs"]);
    RepoEnv::git(&wt_path, &["commit", "-m", "add feature"]);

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
    );
    assert_eq!(finished["record"]["workspace"]["state"], "integrated");
    let integrated_commit = finished["record"]["workspace"]["integrated_commit"]
        .as_str()
        .unwrap()
        .to_string();
    let main_head = RepoEnv::git(&env.repo, &["rev-parse", "HEAD"]);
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
    );
    assert_eq!(
        retry["record"]["workspace"]["integrated_commit"],
        integrated_commit
    );

    // Residual worktree is now classified as reclaimable with a non-forced cleanup command.
    let wts = env.ok_in(&env.repo, &["worktrees", "--json"]);
    let residuals = wts["residual_worktrees"].as_array().unwrap();
    assert_eq!(residuals.len(), 1);
    assert_eq!(residuals[0]["status"], "reclaimable");
    let cleanup_cmd = residuals[0]["cleanup_command"].as_str().unwrap();
    assert!(cleanup_cmd.contains("worktree remove"));
    assert!(!cleanup_cmd.contains("--force"));
}

#[test]
fn rejects_out_of_scope_commits_and_detects_merge_conflicts_without_dirtying_target() {
    let env = RepoEnv::new();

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
    );
    let wt_scope = PathBuf::from(s_out["record"]["worktree"].as_str().unwrap());
    fs::write(wt_scope.join("src/lib.rs"), "// unauthorized\n").unwrap();
    RepoEnv::git(&wt_scope, &["add", "src/lib.rs"]);
    RepoEnv::git(&wt_scope, &["commit", "-m", "touch outside scope"]);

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
    );
    assert!(
        scope_err["error"]["message"]
            .as_str()
            .unwrap()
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
    );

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
    );
    let wt_conf = PathBuf::from(s_conf["record"]["worktree"].as_str().unwrap());
    fs::write(wt_conf.join("src/lib.rs"), "pub fn base() -> i32 { 100 }\n").unwrap();
    RepoEnv::git(&wt_conf, &["add", "src/lib.rs"]);
    RepoEnv::git(&wt_conf, &["commit", "-m", "branch edit"]);

    // Conflicting commit on main
    fs::write(
        env.repo.join("src/lib.rs"),
        "pub fn base() -> i32 { 999 }\n",
    )
    .unwrap();
    RepoEnv::git(&env.repo, &["add", "src/lib.rs"]);
    RepoEnv::git(&env.repo, &["commit", "-m", "main conflicting edit"]);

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
    );
    assert_eq!(conflict_err["error"]["code"], "merge-conflict");
    // Target worktree must remain completely clean with no MERGE_HEAD!
    assert_eq!(RepoEnv::git(&env.repo, &["status", "--porcelain"]), "");
    assert!(!env.repo.join(".git/MERGE_HEAD").exists());
}

#[test]
fn resume_from_adopts_abandoned_worktree_and_prevents_double_resume() {
    let env = RepoEnv::new();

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
    );
    let wt_path = PathBuf::from(orig["record"]["worktree"].as_str().unwrap());
    fs::write(wt_path.join("src/wip.rs"), "// uncommitted work\n").unwrap();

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
    );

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
    );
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
    );
    assert!(
        dup["error"]["message"]
            .as_str()
            .unwrap()
            .contains("already resumed as new-wt")
    );
}
