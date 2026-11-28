use serde_json::Value;
use std::fs;
use std::process::Command;
use tempfile::TempDir;

#[test]
fn skill_install_status_symlink_guard_uninstall_and_completions() {
    let tmp = TempDir::new().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap_or_else(|_| tmp.path().to_path_buf());
    let home = root.join("home");
    fs::create_dir_all(&home).unwrap();

    let coord = |args: &[&str]| -> std::process::Output {
        Command::new(env!("CARGO_BIN_EXE_coord"))
            .env("HOME", &home)
            .env("USERPROFILE", &home)
            .args(args)
            .output()
            .unwrap()
    };

    // 1. Default global install into ~/.agents/skills/coord
    let inst = coord(&["skill", "install", "--json"]);
    assert!(inst.status.success());
    let inst_json: Value = serde_json::from_slice(&inst.stdout).unwrap();
    assert_eq!(inst_json["skill_action"], "installed");

    let target = home.join(".agents/skills/coord");
    assert!(target.join("SKILL.md").is_file());
    assert!(target.join("references/commands.md").is_file());
    assert!(target.join("references/recovery.md").is_file());

    // 2. Status reports up_to_date = true, then detects local tampering
    let st = coord(&["skill", "status", "--json"]);
    let st_json: Value = serde_json::from_slice(&st.stdout).unwrap();
    assert_eq!(st_json["installed"], true);
    assert_eq!(st_json["up_to_date"], true);

    fs::write(target.join("SKILL.md"), "modified locally\n").unwrap();
    let st_dirty = coord(&["skill", "status", "--json"]);
    let st_dirty_json: Value = serde_json::from_slice(&st_dirty.stdout).unwrap();
    assert_eq!(st_dirty_json["up_to_date"], false);
    assert_eq!(
        st_dirty_json["modified_files"],
        serde_json::json!(["SKILL.md"])
    );

    // 3. Uninstall removes managed files cleanly
    let uninst = coord(&["skill", "uninstall", "--json"]);
    assert!(uninst.status.success());
    assert!(!target.exists());

    // 4. Symlink safety: never write through a symlink without --force, and replace the symlink
    // itself (without mutating external target) when --force is passed!
    #[cfg(unix)]
    {
        let external = root.join("external_source");
        fs::create_dir_all(&external).unwrap();
        fs::write(external.join("SKILL.md"), "EXTERNAL_ORIGINAL\n").unwrap();
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&external, &target).unwrap();

        let refused = coord(&["skill", "install", "--json"]);
        assert!(!refused.status.success());
        assert_eq!(
            fs::read_to_string(external.join("SKILL.md")).unwrap(),
            "EXTERNAL_ORIGINAL\n"
        );

        let forced = coord(&["skill", "install", "--force", "--json"]);
        assert!(forced.status.success());
        assert!(
            !fs::symlink_metadata(&target)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(
            fs::read_to_string(external.join("SKILL.md")).unwrap(),
            "EXTERNAL_ORIGINAL\n",
            "--force must unlink symlink rather than overwriting symlink target"
        );
    }

    // 5. Shell completions smoke check
    let comp = coord(&["completions", "zsh"]);
    assert!(comp.status.success());
    let text = String::from_utf8_lossy(&comp.stdout);
    assert!(text.contains("#compdef coord"));
}
