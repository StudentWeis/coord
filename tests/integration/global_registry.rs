use crate::TestResult;
use serde_json::Value;
use std::fs;
use std::path::Path;
use std::process::Command;
use tempfile::TempDir;

fn init_repo(path: &Path) -> TestResult {
    fs::create_dir_all(path)?;
    for args in [
        &["init", "-b", "main"][..],
        &["config", "user.name", "Test"],
        &["config", "user.email", "test@example.com"],
    ] {
        let out = Command::new("git").current_dir(path).args(args).output()?;
        assert!(out.status.success());
    }
    fs::write(path.join("file.txt"), "hello\n")?;
    let add = Command::new("git")
        .current_dir(path)
        .args(["add", "."])
        .output()?;
    assert!(add.status.success());
    let commit = Command::new("git")
        .current_dir(path)
        .args(["commit", "-m", "init"])
        .output()?;
    assert!(commit.status.success());
    Ok(())
}

fn run_coord_json(cwd: &Path, home: &Path, scan: &Path, args: &[&str]) -> TestResult<Value> {
    let out = Command::new(env!("CARGO_BIN_EXE_coord"))
        .current_dir(cwd)
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env("COORD_CONFIG", home.join("config.toml"))
        .env("COORD_REGISTRY", home.join("registry.json"))
        .env("COORD_SCAN_ROOTS", scan)
        .env("COORD_TZ", "+00:00")
        .args(args)
        .output()?;
    assert!(
        out.status.success(),
        "coord {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(serde_json::from_slice(&out.stdout)?)
}

#[test]
fn global_discovery_disambiguates_duplicate_names_and_runs_outside_git() -> TestResult {
    let tmp = TempDir::new()?;
    let root = dunce::canonicalize(tmp.path()).unwrap_or_else(|_| tmp.path().to_path_buf());
    let home = root.join("home");
    let scan = root.join("scan");
    let non_git_cwd = root.join("outside");
    fs::create_dir_all(&home)?;
    fs::create_dir_all(&non_git_cwd)?;

    let repo_a = scan.join("team-a").join("service");
    let repo_b = scan.join("team-b").join("service");
    init_repo(&repo_a)?;
    init_repo(&repo_b)?;

    // Start a session in repo_a (auto-registers repo_a) and initialize repo_b via start+finish.
    run_coord_json(
        &repo_a,
        &home,
        &scan,
        &[
            "start",
            "--session-id",
            "sa-1",
            "--task",
            "Work in team A",
            "--scope",
            "src",
            "--json",
        ],
    )?;
    run_coord_json(
        &repo_b,
        &home,
        &scan,
        &[
            "start",
            "--session-id",
            "sb-1",
            "--task",
            "Work in team B",
            "--scope",
            "docs",
            "--json",
        ],
    )?;
    run_coord_json(
        &repo_b,
        &home,
        &scan,
        &[
            "finish",
            "--id",
            "sb-1",
            "--result",
            "completed",
            "--summary",
            "Done B",
            "--json",
        ],
    )?;

    // Run `coord list --all --history --json` from outside any Git repository!
    let global = run_coord_json(
        &non_git_cwd,
        &home,
        &scan,
        &["list", "--all", "--history", "--json"],
    )?;
    let projects: Vec<String> = global["projects"]
        .as_array()
        .ok_or("projects array")?
        .iter()
        .filter_map(|p| p["name"].as_str().map(ToOwned::to_owned))
        .collect();
    assert!(projects.contains(&"team-a/service".to_string()));
    assert!(projects.contains(&"team-b/service".to_string()));
    assert_eq!(
        global["sessions"].as_array().ok_or("sessions array")?.len(),
        1
    );
    assert_eq!(global["sessions"][0]["project"], "team-a/service");
    assert_eq!(global["history_total"], 1);
    assert_eq!(global["history"][0]["project"], "team-b/service");

    // Pin, unpin, and prune missing project entries.
    let pinned = run_coord_json(
        &non_git_cwd,
        &home,
        &scan,
        &["projects", "pin", &repo_a.to_string_lossy(), "--json"],
    )?;
    assert_eq!(pinned["project"]["pinned"], true);

    fs::remove_dir_all(&repo_b)?;
    let pruned = run_coord_json(&non_git_cwd, &home, &scan, &["projects", "prune", "--json"])?;
    let pruned_list = pruned["pruned"].as_array().ok_or("pruned array")?;
    assert_eq!(pruned_list.len(), 1);
    assert!(repo_a.exists());
    Ok(())
}

#[cfg(unix)]
#[test]
fn unreadable_registry_emits_warning_and_prune_preserves_permission_blocked_repos() -> TestResult {
    use std::os::unix::fs::PermissionsExt;

    let tmp = TempDir::new()?;
    let root = dunce::canonicalize(tmp.path()).unwrap_or_else(|_| tmp.path().to_path_buf());
    let home = root.join("home");
    let blocked_parent = root.join("restricted");
    let hidden_repo = blocked_parent.join("secret-repo");
    let outside = root.join("outside");
    let empty_scan = root.join("empty-scan");
    fs::create_dir_all(&home)?;
    fs::create_dir_all(&outside)?;
    init_repo(&hidden_repo)?;

    let registry_file = home.join("registry.json");
    run_coord_json(
        &outside,
        &home,
        &empty_scan,
        &["projects", "add", &hidden_repo.to_string_lossy(), "--json"],
    )?;

    // 1. Permission-blocked parent must NOT cause `projects prune --include-pinned` to delete the entry.
    fs::set_permissions(&blocked_parent, fs::Permissions::from_mode(0o000))?;
    if fs::symlink_metadata(&hidden_repo).is_err() {
        let pruned = run_coord_json(
            &outside,
            &home,
            &empty_scan,
            &["projects", "prune", "--include-pinned", "--json"],
        )?;
        assert_eq!(pruned["pruned"], serde_json::json!([]));
        assert_eq!(pruned["remaining"], 1);
    }
    fs::set_permissions(&blocked_parent, fs::Permissions::from_mode(0o755))?;

    // 2. Unreadable registry.json must emit a clear read warning rather than silently pretending empty.
    fs::set_permissions(&registry_file, fs::Permissions::from_mode(0o000))?;
    if fs::read_to_string(&registry_file).is_err() {
        let listed = run_coord_json(
            &outside,
            &home,
            &empty_scan,
            &["projects", "list", "--json"],
        )?;
        let warnings = listed["warnings"].as_array().ok_or("warnings array")?;
        assert!(warnings.iter().any(|w| {
            w.as_str()
                .unwrap_or("")
                .contains("cannot read global project registry")
        }));
    }
    fs::set_permissions(&registry_file, fs::Permissions::from_mode(0o644))?;
    Ok(())
}

#[test]
fn config_language_validation_and_dashboard_lang_flag() -> TestResult {
    let tmp = TempDir::new()?;
    let root = dunce::canonicalize(tmp.path()).unwrap_or_else(|_| tmp.path().to_path_buf());
    let home = root.join("home");
    let outside = root.join("outside");
    let empty_scan = root.join("empty-scan");
    fs::create_dir_all(&home)?;
    fs::create_dir_all(&outside)?;

    let cfg_path = home.join("config.toml");

    fs::write(&cfg_path, "language = \"zh\"\n")?;
    let ok = run_coord_json(
        &outside,
        &home,
        &empty_scan,
        &["projects", "list", "--json"],
    )?;
    assert_eq!(ok["warnings"], serde_json::json!([]));

    fs::write(&cfg_path, "language = \"fr\"\n")?;
    let bad = run_coord_json(
        &outside,
        &home,
        &empty_scan,
        &["projects", "list", "--json"],
    )?;
    assert!(
        bad["warnings"]
            .as_array()
            .ok_or("warnings array")?
            .iter()
            .any(|w| {
                w.as_str()
                    .unwrap_or("")
                    .contains("config key language must be")
            })
    );

    // Verify `coord dashboard --help` advertises `--lang`
    let help = Command::new(env!("CARGO_BIN_EXE_coord"))
        .args(["dashboard", "--help"])
        .output()?;
    assert!(help.status.success());
    let help_text = String::from_utf8_lossy(&help.stdout);
    assert!(help_text.contains("--lang"));
    Ok(())
}
