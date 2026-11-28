use crate::TestResult;
use serde_json::Value;
use std::fs;
use std::process::{Command, Output};
use tempfile::TempDir;

#[test]
fn skill_install_status_symlink_guard_uninstall_and_completions() -> TestResult {
    let tmp = TempDir::new()?;
    let root = dunce::canonicalize(tmp.path()).unwrap_or_else(|_| tmp.path().to_path_buf());
    let home = root.join("home");
    fs::create_dir_all(&home)?;

    let coord = |args: &[&str]| -> TestResult<Output> {
        Ok(Command::new(env!("CARGO_BIN_EXE_coord"))
            .env("HOME", &home)
            .env("USERPROFILE", &home)
            .args(args)
            .output()?)
    };

    // 1. Default global install into ~/.agents/skills/coord
    let inst = coord(&["skill", "install", "--json"])?;
    assert!(inst.status.success());
    let inst_json: Value = serde_json::from_slice(&inst.stdout)?;
    assert_eq!(inst_json["skill_action"], "installed");

    let target = home.join(".agents/skills/coord");
    assert!(target.join("SKILL.md").is_file());
    assert!(target.join("references/commands.md").is_file());
    assert!(target.join("references/recovery.md").is_file());

    // 2. Status reports up_to_date = true, then detects local tampering
    let st = coord(&["skill", "status", "--json"])?;
    let st_json: Value = serde_json::from_slice(&st.stdout)?;
    assert_eq!(st_json["installed"], true);
    assert_eq!(st_json["up_to_date"], true);

    fs::write(target.join("SKILL.md"), "modified locally\n")?;
    let st_dirty = coord(&["skill", "status", "--json"])?;
    let st_dirty_json: Value = serde_json::from_slice(&st_dirty.stdout)?;
    assert_eq!(st_dirty_json["up_to_date"], false);
    assert_eq!(
        st_dirty_json["modified_files"],
        serde_json::json!(["SKILL.md"])
    );

    // 3. Uninstall removes managed files cleanly
    let uninst = coord(&["skill", "uninstall", "--json"])?;
    assert!(uninst.status.success());
    assert!(!target.exists());

    // 4. Symlink safety: never write through a symlink without --force, and replace the symlink
    // itself (without mutating external target) when --force is passed!
    #[cfg(unix)]
    {
        let external = root.join("external_source");
        fs::create_dir_all(&external)?;
        fs::write(external.join("SKILL.md"), "EXTERNAL_ORIGINAL\n")?;
        let parent = target.parent().ok_or("target parent")?;
        fs::create_dir_all(parent)?;
        std::os::unix::fs::symlink(&external, &target)?;

        let refused = coord(&["skill", "install", "--json"])?;
        assert!(!refused.status.success());
        assert_eq!(
            fs::read_to_string(external.join("SKILL.md"))?,
            "EXTERNAL_ORIGINAL\n"
        );

        let forced = coord(&["skill", "install", "--force", "--json"])?;
        assert!(forced.status.success());
        assert!(!fs::symlink_metadata(&target)?.file_type().is_symlink());
        assert_eq!(
            fs::read_to_string(external.join("SKILL.md"))?,
            "EXTERNAL_ORIGINAL\n",
            "--force must unlink symlink rather than overwriting symlink target"
        );
    }

    // 5. Shell completions smoke check
    let comp = coord(&["completions", "zsh"])?;
    assert!(comp.status.success());
    let text = String::from_utf8_lossy(&comp.stdout);
    assert!(text.contains("#compdef coord"));
    Ok(())
}
