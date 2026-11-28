use serde_json::Value;
use std::fs;
use std::path::Path;
use std::process::Command;
use tempfile::TempDir;

fn init_repo(path: &Path) {
    fs::create_dir_all(path).unwrap();
    for args in [
        &["init", "-b", "main"][..],
        &["config", "user.name", "Test"],
        &["config", "user.email", "test@example.com"],
    ] {
        let out = Command::new("git")
            .current_dir(path)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success());
    }
    fs::write(path.join("file.txt"), "hello\n").unwrap();
    Command::new("git")
        .current_dir(path)
        .args(["add", "."])
        .output()
        .unwrap();
    Command::new("git")
        .current_dir(path)
        .args(["commit", "-m", "init"])
        .output()
        .unwrap();
}

#[test]
fn global_discovery_disambiguates_duplicate_names_and_runs_outside_git() {
    let tmp = TempDir::new().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap_or_else(|_| tmp.path().to_path_buf());
    let home = root.join("home");
    let scan = root.join("scan");
    let non_git_cwd = root.join("outside");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&non_git_cwd).unwrap();

    let repo_a = scan.join("team-a").join("service");
    let repo_b = scan.join("team-b").join("service");
    init_repo(&repo_a);
    init_repo(&repo_b);

    let run = |cwd: &Path, args: &[&str]| -> Value {
        let out = Command::new(env!("CARGO_BIN_EXE_coord"))
            .current_dir(cwd)
            .env("HOME", &home)
            .env("USERPROFILE", &home)
            .env("COORD_CONFIG", home.join("config.toml"))
            .env("COORD_REGISTRY", home.join("registry.json"))
            .env("COORD_SCAN_ROOTS", &scan)
            .env("COORD_TZ", "+00:00")
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "coord {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).unwrap()
    };

    // Start a session in repo_a (auto-registers repo_a) and initialize repo_b via start+finish.
    run(
        &repo_a,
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
    );
    run(
        &repo_b,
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
    );
    run(
        &repo_b,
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
    );

    // Run `coord list --all --history --json` from outside any Git repository!
    let global = run(&non_git_cwd, &["list", "--all", "--history", "--json"]);
    let projects: Vec<String> = global["projects"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["name"].as_str().unwrap().to_string())
        .collect();
    assert!(projects.contains(&"team-a/service".to_string()));
    assert!(projects.contains(&"team-b/service".to_string()));
    assert_eq!(global["sessions"].as_array().unwrap().len(), 1);
    assert_eq!(global["sessions"][0]["project"], "team-a/service");
    assert_eq!(global["history_total"], 1);
    assert_eq!(global["history"][0]["project"], "team-b/service");

    // Pin, unpin, and prune missing project entries.
    let pinned = run(
        &non_git_cwd,
        &["projects", "pin", &repo_a.to_string_lossy(), "--json"],
    );
    assert_eq!(pinned["project"]["pinned"], true);

    fs::remove_dir_all(&repo_b).unwrap();
    let pruned = run(&non_git_cwd, &["projects", "prune", "--json"]);
    let pruned_list = pruned["pruned"].as_array().unwrap();
    assert_eq!(pruned_list.len(), 1);
    assert!(repo_a.exists());
}

#[cfg(unix)]
#[test]
fn unreadable_registry_emits_warning_and_prune_preserves_permission_blocked_repos() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = TempDir::new().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap_or_else(|_| tmp.path().to_path_buf());
    let home = root.join("home");
    let blocked_parent = root.join("restricted");
    let hidden_repo = blocked_parent.join("secret-repo");
    let outside = root.join("outside");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&outside).unwrap();
    init_repo(&hidden_repo);

    let registry_file = home.join("registry.json");
    let run = |args: &[&str]| -> Value {
        let out = Command::new(env!("CARGO_BIN_EXE_coord"))
            .current_dir(&outside)
            .env("HOME", &home)
            .env("USERPROFILE", &home)
            .env("COORD_CONFIG", home.join("config.toml"))
            .env("COORD_REGISTRY", &registry_file)
            .env("COORD_SCAN_ROOTS", root.join("empty-scan"))
            .env("COORD_TZ", "+00:00")
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "coord {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).unwrap()
    };

    run(&["projects", "add", &hidden_repo.to_string_lossy(), "--json"]);

    // 1. Permission-blocked parent must NOT cause `projects prune --include-pinned` to delete the entry.
    fs::set_permissions(&blocked_parent, fs::Permissions::from_mode(0o000)).unwrap();
    if fs::symlink_metadata(&hidden_repo).is_err() {
        let pruned = run(&["projects", "prune", "--include-pinned", "--json"]);
        assert_eq!(pruned["pruned"].as_array().unwrap().len(), 0);
        assert_eq!(pruned["remaining"], 1);
    }
    fs::set_permissions(&blocked_parent, fs::Permissions::from_mode(0o755)).unwrap();

    // 2. Unreadable registry.json must emit a clear read warning rather than silently pretending empty.
    fs::set_permissions(&registry_file, fs::Permissions::from_mode(0o000)).unwrap();
    if fs::read_to_string(&registry_file).is_err() {
        let listed = run(&["projects", "list", "--json"]);
        let warnings = listed["warnings"].as_array().unwrap();
        assert!(warnings.iter().any(|w| {
            w.as_str()
                .unwrap_or("")
                .contains("cannot read global project registry")
        }));
    }
    fs::set_permissions(&registry_file, fs::Permissions::from_mode(0o644)).unwrap();
}

#[test]
fn config_language_validation_and_dashboard_lang_flag() {
    let tmp = TempDir::new().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap_or_else(|_| tmp.path().to_path_buf());
    let home = root.join("home");
    let outside = root.join("outside");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&outside).unwrap();

    let cfg_path = home.join("config.toml");
    let run_projects = || -> Value {
        let out = Command::new(env!("CARGO_BIN_EXE_coord"))
            .current_dir(&outside)
            .env("HOME", &home)
            .env("USERPROFILE", &home)
            .env("COORD_CONFIG", &cfg_path)
            .env("COORD_REGISTRY", home.join("registry.json"))
            .env("COORD_SCAN_ROOTS", root.join("empty-scan"))
            .args(["projects", "list", "--json"])
            .output()
            .unwrap();
        assert!(out.status.success());
        serde_json::from_slice(&out.stdout).unwrap()
    };

    fs::write(&cfg_path, "language = \"zh\"\n").unwrap();
    let ok = run_projects();
    assert!(ok["warnings"].as_array().unwrap().is_empty());

    fs::write(&cfg_path, "language = \"fr\"\n").unwrap();
    let bad = run_projects();
    assert!(bad["warnings"].as_array().unwrap().iter().any(|w| {
        w.as_str()
            .unwrap_or("")
            .contains("config key language must be")
    }));

    // Verify `coord dashboard --help` advertises `--lang`
    let help = Command::new(env!("CARGO_BIN_EXE_coord"))
        .args(["dashboard", "--help"])
        .output()
        .unwrap();
    assert!(help.status.success());
    let help_text = String::from_utf8_lossy(&help.stdout);
    assert!(help_text.contains("--lang"));
}
