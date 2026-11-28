use crate::error::{CoordinationError, Result};
use crate::git::find_repo;
use crate::path_util::{expand_tilde, home_dir, resolve_clean_or_lexical};
use crate::store::atomic_write_text;
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};

pub(crate) const SKILL_VERSION: &str = env!("CARGO_PKG_VERSION");
const VERSION_MARKER: &str = ".coord-skill-version";

struct EmbeddedFile {
    rel_path: &'static str,
    content: &'static str,
}

const EMBEDDED_SKILL_FILES: &[EmbeddedFile] = &[
    EmbeddedFile {
        rel_path: "SKILL.md",
        content: include_str!("../skills/coord/SKILL.md"),
    },
    EmbeddedFile {
        rel_path: "references/commands.md",
        content: include_str!("../skills/coord/references/commands.md"),
    },
    EmbeddedFile {
        rel_path: "references/identity.md",
        content: include_str!("../skills/coord/references/identity.md"),
    },
    EmbeddedFile {
        rel_path: "references/recovery.md",
        content: include_str!("../skills/coord/references/recovery.md"),
    },
    EmbeddedFile {
        rel_path: "references/verification.md",
        content: include_str!("../skills/coord/references/verification.md"),
    },
];

#[derive(Debug, Clone)]
pub(crate) enum SkillTarget {
    GlobalAgents,
    Project,
    Claude,
    Custom(String),
}

pub(crate) fn resolve_skill_target(
    target: &SkillTarget,
    explicit_repo: Option<&str>,
) -> Result<PathBuf> {
    match target {
        SkillTarget::Custom(raw) => {
            if raw.trim().is_empty() {
                return Err(CoordinationError::new("skill target path cannot be empty"));
            }
            Ok(resolve_clean_or_lexical(&expand_tilde(raw)))
        }
        SkillTarget::Project => {
            let start = match explicit_repo {
                Some(r) => resolve_clean_or_lexical(&expand_tilde(r)),
                None => std::env::current_dir()?,
            };
            let repo = find_repo(&start)?;
            Ok(repo.join(".agents").join("skills").join("coord"))
        }
        SkillTarget::Claude => {
            let home = home_dir()
                .ok_or_else(|| CoordinationError::new("cannot determine home directory"))?;
            Ok(home.join(".claude").join("skills").join("coord"))
        }
        SkillTarget::GlobalAgents => {
            let home = home_dir()
                .ok_or_else(|| CoordinationError::new("cannot determine home directory"))?;
            Ok(home.join(".agents").join("skills").join("coord"))
        }
    }
}

fn is_symlink_entry(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink())
}

fn remove_symlink_entry(path: &Path) -> Result<()> {
    #[cfg(windows)]
    {
        if fs::remove_dir(path).is_ok() {
            return Ok(());
        }
    }
    fs::remove_file(path)?;
    Ok(())
}

pub(crate) fn install_skill(target_dir: &Path, force: bool) -> Result<Value> {
    if is_symlink_entry(target_dir) {
        if !force {
            return Err(CoordinationError::new(format!(
                "skill target is a symlink ({}); pass --force to replace the symlink with embedded files",
                target_dir.display()
            )));
        }
        remove_symlink_entry(target_dir)?;
    }

    fs::create_dir_all(target_dir)?;
    let mut written = Vec::with_capacity(EMBEDDED_SKILL_FILES.len());
    for file in EMBEDDED_SKILL_FILES {
        let dest = target_dir.join(file.rel_path);
        atomic_write_text(&dest, file.content)?;
        written.push(file.rel_path);
    }
    atomic_write_text(
        &target_dir.join(VERSION_MARKER),
        &format!("{SKILL_VERSION}\n"),
    )?;

    Ok(json!({
        "skill_action": "installed",
        "target_dir": target_dir.to_string_lossy(),
        "version": SKILL_VERSION,
        "files": written,
    }))
}

pub(crate) fn skill_status(target_dir: &Path) -> Value {
    let is_symlink = is_symlink_entry(target_dir);
    let exists = target_dir.exists() || is_symlink;
    if !exists {
        return json!({
            "skill_action": "status",
            "target_dir": target_dir.to_string_lossy(),
            "installed": false,
            "is_symlink": false,
            "installed_version": null,
            "binary_version": SKILL_VERSION,
            "up_to_date": false,
            "missing_files": EMBEDDED_SKILL_FILES.iter().map(|f| f.rel_path).collect::<Vec<_>>(),
            "modified_files": Vec::<&str>::new(),
        });
    }

    let installed_version = fs::read_to_string(target_dir.join(VERSION_MARKER))
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let mut missing_files = Vec::new();
    let mut modified_files = Vec::new();
    for file in EMBEDDED_SKILL_FILES {
        let path = target_dir.join(file.rel_path);
        match fs::read_to_string(&path) {
            Ok(actual) => {
                // Normalize CRLF in case Git checked out the target on Windows.
                if actual.replace("\r\n", "\n") != file.content {
                    modified_files.push(file.rel_path);
                }
            }
            Err(_) => missing_files.push(file.rel_path),
        }
    }

    let up_to_date = missing_files.is_empty() && modified_files.is_empty();
    json!({
        "skill_action": "status",
        "target_dir": target_dir.to_string_lossy(),
        "installed": target_dir.join("SKILL.md").is_file(),
        "is_symlink": is_symlink,
        "installed_version": installed_version,
        "binary_version": SKILL_VERSION,
        "up_to_date": up_to_date,
        "missing_files": missing_files,
        "modified_files": modified_files,
    })
}

pub(crate) fn uninstall_skill(target_dir: &Path, force: bool) -> Result<Value> {
    if is_symlink_entry(target_dir) {
        remove_symlink_entry(target_dir)?;
        return Ok(json!({
            "skill_action": "uninstalled",
            "target_dir": target_dir.to_string_lossy(),
            "removed_symlink": true,
        }));
    }
    if !target_dir.exists() {
        return Ok(json!({
            "skill_action": "not-installed",
            "target_dir": target_dir.to_string_lossy(),
            "removed_symlink": false,
        }));
    }
    if force {
        fs::remove_dir_all(target_dir)?;
    } else {
        for file in EMBEDDED_SKILL_FILES {
            let path = target_dir.join(file.rel_path);
            let _ = fs::remove_file(path);
        }
        let _ = fs::remove_file(target_dir.join(VERSION_MARKER));
        let _ = fs::remove_dir(target_dir.join("references"));
        let _ = fs::remove_dir(target_dir);
    }
    Ok(json!({
        "skill_action": "uninstalled",
        "target_dir": target_dir.to_string_lossy(),
        "removed_symlink": false,
    }))
}
