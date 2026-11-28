use crate::TestResult;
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
    fn new() -> TestResult<Self> {
        let tmp = TempDir::new()?;
        let root = dunce::canonicalize(tmp.path()).unwrap_or_else(|_| tmp.path().to_path_buf());
        let home = root.join("home");
        let repo = root.join("repo");
        fs::create_dir_all(&home)?;
        fs::create_dir_all(&repo)?;

        Self::git(&repo, &["init", "-b", "main"])?;
        Self::git(&repo, &["config", "user.name", "Test User"])?;
        Self::git(&repo, &["config", "user.email", "test@example.com"])?;
        fs::write(repo.join("README.md"), "init\n")?;
        Self::git(&repo, &["add", "README.md"])?;
        Self::git(&repo, &["commit", "-m", "initial"])?;

        Ok(Self {
            _tmp: tmp,
            home,
            repo,
        })
    }

    fn git(cwd: &Path, args: &[&str]) -> TestResult {
        let out = Command::new("git").current_dir(cwd).args(args).output()?;
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        Ok(())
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

    fn run_ok(&self, args: &[&str]) -> TestResult<Value> {
        let out = self.coord_cmd().args(args).output()?;
        assert!(
            out.status.success(),
            "coord {args:?} failed: stdout={}, stderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        Ok(serde_json::from_slice(&out.stdout)?)
    }

    fn run_err(&self, args: &[&str]) -> TestResult<Value> {
        let out = self.coord_cmd().args(args).output()?;
        assert!(
            !out.status.success(),
            "expected coord {args:?} to fail, got stdout={}",
            String::from_utf8_lossy(&out.stdout)
        );
        Ok(serde_json::from_slice(&out.stderr)?)
    }
}

#[test]
fn readonly_list_never_initializes_ledger_and_reports_repo_state() -> TestResult {
    let env = TestEnv::new()?;
    let ledger = env.repo.join(".agent-coordination");
    assert!(!ledger.exists());

    let clean = env.run_ok(&["list", "--json"])?;
    assert!(
        !ledger.exists(),
        "coord list must not create .agent-coordination"
    );
    assert_eq!(clean["repo_state"]["branch"], "main");
    assert_eq!(clean["repo_state"]["dirty"], false);
    assert_eq!(clean["sessions"], serde_json::json!([]));

    fs::write(env.repo.join("untracked.txt"), "dirty\n")?;
    let dirty = env.run_ok(&["list", "--json"])?;
    assert_eq!(dirty["repo_state"]["dirty"], true);
    assert!(!ledger.exists());
    Ok(())
}

#[test]
fn partial_scope_grants_incremental_updates_and_manual_vs_conflict_block() -> TestResult {
    let env = TestEnv::new()?;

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
    ])?;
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
    ])?;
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
    ])?;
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
    ])?;
    assert_eq!(fin["record"]["result"], "completed");
    assert!(fin.get("pending_scopes").is_none());

    let hb = env.run_ok(&["heartbeat", "--id", "s2", "--json"])?;
    assert_eq!(hb["record"]["status"], "working");
    assert_eq!(
        hb["record"]["held_scopes"],
        serde_json::json!(["src/auth/login.rs", "tests/auth"])
    );
    assert_eq!(hb["pending_scopes"], serde_json::json!([]));

    // Explicit manual --status blocked stays blocked across heartbeat until --status working.
    let paused = env.run_ok(&["update", "--id", "s2", "--status", "blocked", "--json"])?;
    assert_eq!(paused["record"]["status"], "blocked");
    let hb_paused = env.run_ok(&["heartbeat", "--id", "s2", "--json"])?;
    assert_eq!(hb_paused["record"]["status"], "blocked");
    let resumed = env.run_ok(&["update", "--id", "s2", "--status", "working", "--json"])?;
    assert_eq!(resumed["record"]["status"], "working");
    Ok(())
}

#[test]
fn detects_live_scope_wait_cycle_and_preserves_held_scopes() -> TestResult {
    let env = TestEnv::new()?;

    env.run_ok(&[
        "start",
        "--session-id",
        "a",
        "--task",
        "Task A",
        "--scope",
        "src/a",
        "--json",
    ])?;
    env.run_ok(&[
        "start",
        "--session-id",
        "b",
        "--task",
        "Task B",
        "--scope",
        "src/b",
        "--json",
    ])?;

    // A expands to src/b (blocked by B, retains src/a); B expands to src/a (blocked by A, retains src/b).
    let a_up = env.run_ok(&["update", "--id", "a", "--add-scope", "src/b", "--json"])?;
    assert_eq!(a_up["record"]["held_scopes"], serde_json::json!(["src/a"]));
    let b_up = env.run_ok(&["update", "--id", "b", "--add-scope", "src/a", "--json"])?;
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
    ])?;
    assert_eq!(err["error"]["code"], "scope-wait-cycle");
    assert_eq!(
        err["error"]["details"]
            .as_array()
            .ok_or("error details array")?
            .len(),
        2
    );

    // Held scopes are still intact after cycle abort.
    let listed = env.run_ok(&["list", "--json"])?;
    let sessions = listed["sessions"].as_array().ok_or("sessions array")?;
    assert_eq!(sessions[0]["held_scopes"], serde_json::json!(["src/a"]));
    assert_eq!(sessions[1]["held_scopes"], serde_json::json!(["src/b"]));
    Ok(())
}

#[test]
fn corrupt_records_block_grants_until_quarantined_and_preserve_evidence() -> TestResult {
    let env = TestEnv::new()?;
    env.run_ok(&[
        "start",
        "--session-id",
        "good",
        "--task",
        "Good session",
        "--scope",
        "src/good",
        "--json",
    ])?;

    let bad_path = env.repo.join(".agent-coordination/active/bad.json");
    fs::write(&bad_path, "{broken json")?;

    let blocked = env.run_ok(&[
        "start",
        "--session-id",
        "blocked-by-corrupt",
        "--task",
        "New task",
        "--scope",
        "docs",
        "--json",
    ])?;
    assert_eq!(blocked["record"]["status"], "blocked");
    assert_eq!(blocked["record"]["held_scopes"], serde_json::json!([]));

    let q = env.run_ok(&[
        "quarantine",
        "--location",
        "active",
        "--file",
        "bad.json",
        "--json",
    ])?;
    assert_eq!(
        q["quarantined"]
            .as_array()
            .ok_or("quarantined array")?
            .len(),
        1
    );
    assert!(!bad_path.exists());
    let moved_to = PathBuf::from(
        q["quarantined"][0]["quarantined_to"]
            .as_str()
            .ok_or("quarantined_to string")?,
    );
    assert!(moved_to.exists());
    assert!(moved_to.with_file_name("bad.json.meta.json").exists());

    let unblocked = env.run_ok(&["heartbeat", "--id", "blocked-by-corrupt", "--json"])?;
    assert_eq!(unblocked["record"]["status"], "working");
    assert_eq!(
        unblocked["record"]["held_scopes"],
        serde_json::json!(["docs"])
    );
    Ok(())
}

#[test]
fn custom_agent_config_and_cross_platform_resume_command_formatting() -> TestResult {
    let env = TestEnv::new()?;
    fs::write(
        env.home.join("config.toml"),
        r#"
[agents.aider]
env_markers = ["AIDER_SESSION_ID"]
session_env = "AIDER_SESSION_ID"
resume_argv = ["aider", "--restore"]
"#,
    )?;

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
        .output()?;
    assert!(out.status.success());
    let parsed: Value = serde_json::from_slice(&out.stdout)?;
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
    Ok(())
}

fn seed_older_multiday_history(env: &TestEnv) -> TestResult {
    let history_root = env.repo.join(".agent-coordination/history");
    let day_mid = history_root.join("2020-01-02");
    let day_old = history_root.join("2020-01-01");
    fs::create_dir_all(&day_mid)?;
    fs::create_dir_all(&day_old)?;

    // Copy u1's valid history JSON as a template for `h-old` in 2020-01-02.
    let latest_list = env.run_ok(&["history", "-n", "1", "--json"])?;
    let mut old_rec = latest_list["history"][0].clone();
    old_rec["session_id"] = serde_json::json!("h-old");
    old_rec["started_at"] = serde_json::json!("2020-01-02T01:00:00+00:00");
    old_rec["updated_at"] = serde_json::json!("2020-01-02T01:05:00+00:00");
    old_rec["heartbeat_at"] = serde_json::json!("2020-01-02T01:05:00+00:00");
    old_rec["finished_at"] = serde_json::json!("2020-01-02T01:10:00+00:00");
    fs::write(
        day_mid.join("h-old.json"),
        serde_json::to_string_pretty(&old_rec)?,
    )?;
    fs::write(day_old.join("bad-old.json"), "{not json")?;
    Ok(())
}

#[test]
fn unicode_nfc_scope_conflict_and_bounded_multiday_history_loading() -> TestResult {
    let env = TestEnv::new()?;

    // NFD vs NFC normalization must canonicalize to identical scope prefixes and detect overlap.
    let decomposed = env.run_ok(&[
        "start",
        "--session-id",
        "u1",
        "--task",
        "Edit cafe docs (NFD)",
        "--scope",
        "docs/cafe\u{0301}",
        "--json",
    ])?;
    assert_eq!(
        decomposed["record"]["write_scopes"],
        serde_json::json!(["docs/caf\u{00e9}"])
    );

    let precomposed = env.run_ok(&[
        "start",
        "--session-id",
        "u2",
        "--task",
        "Edit cafe guide (NFC)",
        "--scope",
        "docs/caf\u{00e9}/guide.md",
        "--json",
    ])?;
    assert_eq!(precomposed["record"]["status"], "blocked");
    assert_eq!(
        precomposed["record"]["blocked_by"],
        serde_json::json!(["u1"])
    );

    env.run_ok(&[
        "finish",
        "--id",
        "u2",
        "--result",
        "abandoned",
        "--summary",
        " yielded",
        "--json",
    ])?;
    env.run_ok(&[
        "finish",
        "--id",
        "u1",
        "--result",
        "completed",
        "--summary",
        "done",
        "--json",
    ])?;

    seed_older_multiday_history(&env)?;

    // Bounded history read (limit=1, without --show-corrupt) stops parsing after newest day dir
    // while still counting remaining .json files across older day dirs.
    let bounded = env.run_ok(&["list", "--history-limit", "1", "--json"])?;
    assert_eq!(
        bounded["history"].as_array().ok_or("history array")?.len(),
        1
    );
    let newest_id = bounded["history"][0]["session_id"]
        .as_str()
        .ok_or("session_id string")?;
    assert!(
        matches!(newest_id, "u1" | "u2"),
        "expected newest session from today's dir, got {newest_id}"
    );
    assert_eq!(bounded["history_total"], 4);
    assert_eq!(bounded["corrupt"], serde_json::json!([]));

    // Passing --show-corrupt scans all history dirs so older corrupt archives are surfaced.
    let full_corrupt = env.run_ok(&["list", "--history-limit", "1", "--show-corrupt", "--json"])?;
    assert_eq!(
        full_corrupt["corrupt"]
            .as_array()
            .ok_or("full corrupt array")?
            .len(),
        1
    );
    assert_eq!(
        full_corrupt["corrupt"][0]["file"],
        "2020-01-01/bad-old.json"
    );
    Ok(())
}

#[cfg(unix)]
#[test]
fn permission_denied_ledger_fails_closed_instead_of_returning_empty() -> TestResult {
    use std::os::unix::fs::PermissionsExt;

    let env = TestEnv::new()?;
    env.run_ok(&[
        "start",
        "--session-id",
        "perm-1",
        "--task",
        "Active lease",
        "--scope",
        "src",
        "--json",
    ])?;

    let active_dir = env.repo.join(".agent-coordination/active");
    fs::set_permissions(&active_dir, fs::Permissions::from_mode(0o000))?;

    // Skip assertion if running as root where mode 000 remains readable.
    if fs::read_dir(&active_dir).is_err() {
        let err = env.run_err(&["list", "--json"])?;
        assert!(
            err["error"]["message"]
                .as_str()
                .ok_or("error message")?
                .contains("cannot read active ledger")
        );
    }

    fs::set_permissions(&active_dir, fs::Permissions::from_mode(0o755))?;
    Ok(())
}
