use crate::error::{CoordinationError, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use unicode_normalization::UnicodeNormalization;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ScopeOverlap {
    pub ours: String,
    pub theirs: String,
}

pub(crate) fn normalize_scope(raw_scope: &str) -> Result<String> {
    let normalized_input: String = raw_scope.trim().nfc().collect();
    let candidate = normalized_input.as_str();
    if candidate.is_empty() {
        return Err(CoordinationError::new("scope cannot be empty"));
    }
    if candidate
        .chars()
        .any(|c| matches!(c, '*' | '?' | '[' | ']'))
    {
        return Err(CoordinationError::new(format!(
            "scope must be a path prefix, not a glob: {raw_scope}"
        )));
    }
    let bytes = candidate.as_bytes();
    let has_drive_prefix = bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
    if candidate.starts_with('/') || candidate.starts_with('\\') || has_drive_prefix {
        return Err(CoordinationError::new(format!(
            "scope must stay within the repository: {raw_scope}"
        )));
    }
    let mut parts = Vec::new();
    for part in candidate.split(['/', '\\']) {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            return Err(CoordinationError::new(format!(
                "scope must stay within the repository: {raw_scope}"
            )));
        }
        parts.push(part);
    }
    if parts.is_empty() {
        Ok(".".to_string())
    } else {
        Ok(parts.join("/"))
    }
}

fn fold_scope(scope: &str) -> String {
    scope.nfc().collect::<String>().to_lowercase()
}

pub(crate) fn scope_contains(parent: &str, child: &str, ignore_case: bool) -> bool {
    if parent == "." {
        return true;
    }
    if ignore_case {
        let p = fold_scope(parent);
        let c = fold_scope(child);
        return p == c || c.starts_with(&format!("{p}/"));
    }
    parent == child || child.starts_with(&format!("{parent}/"))
}

pub(crate) fn normalize_scopes<S: AsRef<str>>(
    raw_scopes: &[S],
    ignore_case: bool,
) -> Result<Vec<String>> {
    let mut unique = BTreeSet::new();
    for raw in raw_scopes {
        unique.insert(normalize_scope(raw.as_ref())?);
    }
    let mut ordered: Vec<String> = unique.into_iter().collect();
    // Visit parents first even when their spelling sorts after a child's.
    ordered.sort_by(|a, b| {
        (a != ".", a.matches('/').count(), a.as_str()).cmp(&(
            b != ".",
            b.matches('/').count(),
            b.as_str(),
        ))
    });
    let mut minimal: Vec<String> = Vec::new();
    for scope in ordered {
        if minimal
            .iter()
            .any(|existing| scope_contains(existing, &scope, ignore_case))
        {
            continue;
        }
        minimal.push(scope);
    }
    minimal.sort();
    Ok(minimal)
}

pub(crate) fn scopes_overlap(
    left: &[String],
    right: &[String],
    ignore_case: bool,
) -> Vec<ScopeOverlap> {
    let mut overlaps = Vec::new();
    for l in left {
        for r in right {
            if scope_contains(l, r, ignore_case) || scope_contains(r, l, ignore_case) {
                overlaps.push(ScopeOverlap {
                    ours: l.clone(),
                    theirs: r.clone(),
                });
            }
        }
    }
    overlaps
}

pub(crate) fn apply_scope_updates(
    current: &[String],
    replace: Option<&[String]>,
    add: Option<&[String]>,
    remove: Option<&[String]>,
    ignore_case: bool,
) -> Result<Vec<String>> {
    if replace.is_some() && (add.is_some() || remove.is_some()) {
        return Err(CoordinationError::new(
            "--scope cannot be combined with --add-scope or --remove-scope",
        ));
    }
    if let Some(replacement) = replace {
        let scopes = normalize_scopes(replacement, ignore_case)?;
        if scopes.is_empty() {
            return Err(CoordinationError::new(
                "write sessions require at least one --scope",
            ));
        }
        return Ok(scopes);
    }
    let mut updated: Vec<String> = current.to_vec();
    if let Some(removals) = remove {
        for target in normalize_scopes(removals, ignore_case)? {
            let has_match = updated
                .iter()
                .any(|scope| scope_contains(&target, scope, ignore_case));
            if has_match {
                updated.retain(|scope| !scope_contains(&target, scope, ignore_case));
                continue;
            }
            if let Some(broader) = updated
                .iter()
                .find(|scope| scope_contains(scope, &target, ignore_case))
            {
                return Err(CoordinationError::new(format!(
                    "cannot remove sub-scope '{target}' from broader scope '{broader}'; replace scopes with --scope or remove '{broader}' and add narrower scopes"
                )));
            }
            return Err(CoordinationError::new(format!(
                "scope not present: {target}"
            )));
        }
    }
    if let Some(additions) = add {
        updated.extend_from_slice(additions);
    }
    let scopes = normalize_scopes(&updated, ignore_case)?;
    if scopes.is_empty() {
        return Err(CoordinationError::new(
            "write sessions require at least one scope",
        ));
    }
    Ok(scopes)
}
