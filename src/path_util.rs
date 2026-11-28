use std::path::{Component, Path, PathBuf};

pub(crate) fn home_dir() -> Option<PathBuf> {
    if let Some(home) = std::env::var_os("HOME")
        && !home.is_empty()
    {
        return Some(PathBuf::from(home));
    }
    #[cfg(windows)]
    if let Some(profile) = std::env::var_os("USERPROFILE")
        && !profile.is_empty()
    {
        return Some(PathBuf::from(profile));
    }
    std::env::home_dir()
}

pub(crate) fn expand_tilde(raw: &str) -> PathBuf {
    if raw == "~"
        && let Some(home) = home_dir()
    {
        return home;
    }
    if let Some(rest) = raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\"))
        && let Some(home) = home_dir()
    {
        return home.join(rest);
    }
    PathBuf::from(raw)
}

pub(crate) fn canonicalize_clean(path: &Path) -> std::io::Result<PathBuf> {
    dunce::canonicalize(path)
}

pub(crate) fn resolve_clean_or_lexical(path: &Path) -> PathBuf {
    if let Ok(canon) = canonicalize_clean(path) {
        return canon;
    }
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else if let Ok(cwd) = std::env::current_dir() {
        let base = canonicalize_clean(&cwd).unwrap_or(cwd);
        base.join(path)
    } else {
        path.to_path_buf()
    };
    // Canonicalize existing ancestor if possible (resolves macOS /var -> /private/var for non-existent children).
    let mut missing: Vec<std::ffi::OsString> = Vec::new();
    let mut cursor = abs.as_path();
    while let Some(name) = cursor.file_name() {
        if let Ok(canon) = canonicalize_clean(cursor) {
            let mut rebuilt = canon;
            for part in missing.into_iter().rev() {
                rebuilt.push(part);
            }
            return lexical_clean(&rebuilt);
        }
        missing.push(name.to_os_string());
        match cursor.parent() {
            Some(parent) => cursor = parent,
            None => break,
        }
    }
    lexical_clean(&abs)
}

pub(crate) fn lexical_clean(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

pub(crate) fn is_absolute_any_platform(raw: &str) -> bool {
    if Path::new(raw).is_absolute() || raw.starts_with('/') {
        return true;
    }
    // Accept Windows drive paths even when inspecting cross-platform records on Unix.
    let bytes = raw.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
}

pub(crate) fn same_path(left: &Path, right: &Path) -> bool {
    if left == right {
        return true;
    }
    same_file::is_same_file(left, right).unwrap_or(false)
}

pub(crate) fn ignores_case(worktree: &Path) -> bool {
    same_path(&worktree.join(".git"), &worktree.join(".GIT"))
}

pub(crate) fn short_path(path: &str) -> String {
    let Some(home) = home_dir() else {
        return path.to_string();
    };
    let home_str = home.to_string_lossy();
    if path == home_str {
        return "~".to_string();
    }
    for sep in [std::path::MAIN_SEPARATOR, '/'] {
        let prefix = format!("{home_str}{sep}");
        if let Some(rest) = path.strip_prefix(&prefix) {
            return format!("~{sep}{rest}");
        }
    }
    path.to_string()
}
