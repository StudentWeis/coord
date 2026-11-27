use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use tempfile::TempDir;

struct TestEnv {
    _tmp: TempDir,
    home: PathBuf,
    repo: PathBuf,
}

impl TestEnv {
    fn new() -> Self {
        let tmp = TempDir::new().expect("tempdir");
        let root = dunce::canonicalize(tmp.path()).unwrap_or_else(|_| tmp.path().to_path_buf());
        let home = root.join("home");
        let repo = root.join("repo");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&repo).unwrap();

        Self::git(&repo, &["init", "-b", "main"]);
        Self::git(&repo, &["config", "user.name", "Test User"]);
        Self::git(&repo, &["config", "user.email", "test@example.com"]);
        fs::write(repo.join("README.md"), "init\n").unwrap();
        Self::git(&repo, &["add", "README.md"]);
        Self::git(&repo, &["commit", "-m", "initial"]);

        Self {
            _tmp: tmp,
            home,
            repo,
        }
    }

    fn git(cwd: &Path, args: &[&str]) {
        let out = Command::new("git")
            .current_dir(cwd)
            .args(args)
            .output()
            .expect("git failed to spawn");
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    }

    fn coord_cmd(&self) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_coord"));
        cmd.current_dir(&self.repo)
            .env("HOME", &self.home)
            .env("USERPROFILE", &self.home)
            .env("COORD_CONFIG", self.home.join("config.toml"))
            .env("COORD_REGISTRY", self.home.join("registry.json"))
            .env("COORD_TZ", "+00:00")
            .env_remove("AGENT_COORDINATION_DIR")
            .env_remove("AGENT_NAME")
            .env_remove("AGENT_SESSION_ID")
            .env_remove("PI_SESSION_ID")
            .env_remove("PI_CODING_AGENT")
            .env_remove("CODEX_THREAD_ID")
            .env_remove("QODER_SESSION_ID")
            .env_remove("ANTIGRAVITY_CONVERSATION_ID")
            .env_remove("ANTIGRAVITY_AGENT")
            .env_remove("CLAUDE_SESSION_ID")
            .env_remove("CLAUDECODE")
            .env_remove("CLAUDE_CODE_ENTRYPOINT");
        cmd
    }

    fn run_ok(&self, args: &[&str]) -> Value {
        let out = self.coord_cmd().args(args).output().expect("coord spawn");
        assert!(
            out.status.success(),
            "coord {:?} failed: stdout={}, stderr={}",
            args,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).expect("valid json stdout")
    }

    fn run_err(&self, args: &[&str]) -> Value {
        let out = self.coord_cmd().args(args).output().expect("coord spawn");
        assert!(
            !out.status.success(),
            "expected coord {:?} to fail, got stdout={}",
            args,
            String::from_utf8_lossy(&out.stdout)
        );
        serde_json::from_slice(&out.stderr).expect("valid json error stderr")
    }
}

#[test]
fn readonly_list_never_initializes_ledger_and_reports_repo_state() {
    let env = TestEnv::new();
    let ledger = env.repo.join(".agent-coordination");
    assert!(!ledger.exists());

    let clean = env.run_ok(&["list", "--json"]);
    assert!(
        !ledger.exists(),
        "coord list must not create .agent-coordination"
    );
    assert_eq!(clean["repo_state"]["branch"], "main");
    assert_eq!(clean["repo_state"]["dirty"], false);
    assert_eq!(clean["sessions"].as_array().unwrap().len(), 0);

    fs::write(env.repo.join("untracked.txt"), "dirty\n").unwrap();
    let dirty = env.run_ok(&["list", "--json"]);
    assert_eq!(dirty["repo_state"]["dirty"], true);
    assert!(!ledger.exists());
}

#[test]
fn partial_scope_grants_incremental_updates_and_manual_vs_conflict_block() {
    let env = TestEnv::new();

    let s1 = env.run_ok(&[
        "start",
        "--session-id",
        "s1",
        "--task",
        "Edit auth",
        "--scope",
        "src/auth",
        "--agent",
        "codex",
        "--agent-session-id",
        "thread-1",
        "--json",
    ]);
    assert_eq!(s1["record"]["status"], "working");
    assert_eq!(s1["record"]["held_scopes"], serde_json::json!(["src/auth"]));
    assert_eq!(s1["pending_scopes"], serde_json::json!([]));

    // s2 requests overlapping src/auth AND non-overlapping tests/auth in the same worktree.
    let s2 = env.run_ok(&[
        "start",
        "--session-id",
        "s2",
        "--task",
        "Broad auth + tests",
        "--scope",
        "src/auth/login.rs",
        "--scope",
        "tests/auth",
        "--json",
    ]);
    assert_eq!(s2["record"]["status"], "blocked");
    assert_eq!(s2["record"]["blocked_by"], serde_json::json!(["s1"]));
    assert_eq!(
        s2["record"]["held_scopes"],
        serde_json::json!(["tests/auth"])
    );
    assert_eq!(
        s2["pending_scopes"],
        serde_json::json!(["src/auth/login.rs"])
    );

    // Reject carving a sub-scope out of a broader scope.
    let carve_err = env.run_err(&[
        "update",
        "--id",
        "s1",
        "--remove-scope",
        "src/auth/sub",
        "--json",
    ]);
    assert_eq!(carve_err["error"]["code"], "coordination-error");

    // Finish s1; heartbeat on conflict-blocked s2 automatically promotes s2 to working!
    let fin = env.run_ok(&[
        "finish",
        "--id",
        "s1",
        "--result",
        "completed",
        "--summary",
        "done",
        "--json",
    ]);
    assert_eq!(fin["record"]["result"], "completed");
    assert!(fin.get("pending_scopes").is_none());

    let hb = env.run_ok(&["heartbeat", "--id", "s2", "--json"]);
    assert_eq!(hb["record"]["status"], "working");
    assert_eq!(
        hb["record"]["held_scopes"],
        serde_json::json!(["src/auth/login.rs", "tests/auth"])
    );
    assert_eq!(hb["pending_scopes"], serde_json::json!([]));

    // Explicit manual --status blocked stays blocked across heartbeat until --status working.
    let paused = env.run_ok(&["update", "--id", "s2", "--status", "blocked", "--json"]);
    assert_eq!(paused["record"]["status"], "blocked");
    let hb_paused = env.run_ok(&["heartbeat", "--id", "s2", "--json"]);
    assert_eq!(hb_paused["record"]["status"], "blocked");
    let resumed = env.run_ok(&["update", "--id", "s2", "--status", "working", "--json"]);
    assert_eq!(resumed["record"]["status"], "working");
}

#[test]
fn detects_live_scope_wait_cycle_and_preserves_held_scopes() {
    let env = TestEnv::new();

    env.run_ok(&[
        "start",
        "--session-id",
        "a",
        "--task",
        "Task A",
        "--scope",
        "src/a",
        "--json",
    ]);
    env.run_ok(&[
        "start",
        "--session-id",
        "b",
        "--task",
        "Task B",
        "--scope",
        "src/b",
        "--json",
    ]);

    // A expands to src/b (blocked by B, retains src/a); B expands to src/a (blocked by A, retains src/b).
    let a_up = env.run_ok(&["update", "--id", "a", "--add-scope", "src/b", "--json"]);
    assert_eq!(a_up["record"]["held_scopes"], serde_json::json!(["src/a"]));
    let b_up = env.run_ok(&["update", "--id", "b", "--add-scope", "src/a", "--json"]);
    assert_eq!(b_up["record"]["held_scopes"], serde_json::json!(["src/b"]));

    let err = env.run_err(&[
        "wait",
        "--id",
        "a",
        "--timeout-minutes",
        "0.05",
        "--poll-seconds",
        "0.05",
        "--json",
    ]);
    assert_eq!(err["error"]["code"], "scope-wait-cycle");
    assert_eq!(err["error"]["details"].as_array().unwrap().len(), 2);

    // Held scopes are still intact after cycle abort.
    let listed = env.run_ok(&["list", "--json"]);
    let sessions = listed["sessions"].as_array().unwrap();
    assert_eq!(sessions[0]["held_scopes"], serde_json::json!(["src/a"]));
    assert_eq!(sessions[1]["held_scopes"], serde_json::json!(["src/b"]));
}

#[test]
fn corrupt_records_block_grants_until_quarantined_and_preserve_evidence() {
    let env = TestEnv::new();
    env.run_ok(&[
        "start",
        "--session-id",
        "good",
        "--task",
        "Good session",
        "--scope",
        "src/good",
        "--json",
    ]);

    let bad_path = env.repo.join(".agent-coordination/active/bad.json");
    fs::write(&bad_path, "{broken json").unwrap();

    let blocked = env.run_ok(&[
        "start",
        "--session-id",
        "blocked-by-corrupt",
        "--task",
        "New task",
        "--scope",
        "docs",
        "--json",
    ]);
    assert_eq!(blocked["record"]["status"], "blocked");
    assert_eq!(blocked["record"]["held_scopes"], serde_json::json!([]));

    let q = env.run_ok(&[
        "quarantine",
        "--location",
        "active",
        "--file",
        "bad.json",
        "--json",
    ]);
    assert_eq!(q["quarantined"].as_array().unwrap().len(), 1);
    assert!(!bad_path.exists());
    let moved_to = PathBuf::from(q["quarantined"][0]["quarantined_to"].as_str().unwrap());
    assert!(moved_to.exists());
    assert!(moved_to.with_file_name("bad.json.meta.json").exists());

    let unblocked = env.run_ok(&["heartbeat", "--id", "blocked-by-corrupt", "--json"]);
    assert_eq!(unblocked["record"]["status"], "working");
    assert_eq!(
        unblocked["record"]["held_scopes"],
        serde_json::json!(["docs"])
    );
}

#[test]
fn custom_agent_config_and_cross_platform_resume_command_formatting() {
    let env = TestEnv::new();
    fs::write(
        env.home.join("config.toml"),
        r#"
[agents.aider]
env_markers = ["AIDER_SESSION_ID"]
session_env = "AIDER_SESSION_ID"
resume_argv = ["aider", "--restore"]
"#,
    )
    .unwrap();

    let out = env
        .coord_cmd()
        .env("AIDER_SESSION_ID", "chat-42")
        .args([
            "start",
            "--task",
            "Custom agent test",
            "--scope",
            "src",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(out.status.success());
    let parsed: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(parsed["record"]["agent"], "aider");
    assert_eq!(parsed["record"]["agent_session_id"], "chat-42");

    // Verify both POSIX and PowerShell resume command quoting directly.
    let argv = vec![
        "aider".to_string(),
        "--restore".to_string(),
        "chat-42".to_string(),
    ];
    let posix = agent_coord::integrations::format_resume_command_for("/tmp/my repo", &argv, false);
    assert_eq!(posix, "cd -- '/tmp/my repo' && aider --restore chat-42");
    let pwsh =
        agent_coord::integrations::format_resume_command_for("C:\\Users\\dev's repo", &argv, true);
    assert_eq!(
        pwsh,
        "Set-Location -LiteralPath 'C:\\Users\\dev''s repo' ; aider --restore chat-42"
    );
}
