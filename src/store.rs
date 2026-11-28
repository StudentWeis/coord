use crate::error::{CoordinationError, Result};
use crate::model::id::validate_session_id;
use crate::model::record::{ActiveRecord, FinishResult, HistoryRecord};
use crate::time_util::{format_time, local_date_dir, utc_now};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeSet;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use tempfile::Builder;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CorruptEntry {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub location: Option<String>,
    pub file: String,
    pub error: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repo_root: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state_dir: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ArchivedItem {
    pub session_id: String,
    pub archived_to: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct CleanupReport {
    pub archived: Vec<ArchivedItem>,
    pub corrupt: Vec<CorruptEntry>,
    pub state_dir: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct QuarantinedItem {
    pub location: String,
    pub file: String,
    pub error: String,
    pub quarantined_to: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct QuarantineReport {
    pub quarantined: Vec<QuarantinedItem>,
    pub corrupt: Vec<CorruptEntry>,
    pub state_dir: String,
}

fn path_exists_checked(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(CoordinationError::new(format!(
            "cannot inspect ledger path {}: {err}",
            path.display()
        ))),
    }
}

pub fn atomic_write_text(path: &Path, content: &str) -> Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| CoordinationError::new(format!("path has no parent: {}", path.display())))?;
    fs::create_dir_all(parent)?;
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "coord".to_string());
    let mut temp = Builder::new()
        .prefix(&format!(".{name}."))
        .suffix(".tmp")
        .tempfile_in(parent)?;
    temp.write_all(content.as_bytes())?;
    temp.flush()?;
    temp.as_file().sync_all()?;
    temp.persist(path)
        .map_err(|e| CoordinationError::new(e.error.to_string()))?;
    Ok(())
}

pub fn atomic_write_json<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    // Convert via serde_json::Value so all object keys serialize in sorted BTreeMap order.
    let canonical = serde_json::to_value(value)
        .map_err(|e| CoordinationError::new(format!("cannot serialize JSON: {e}")))?;
    let mut content = serde_json::to_string_pretty(&canonical)
        .map_err(|e| CoordinationError::new(format!("cannot format JSON: {e}")))?;
    content.push('\n');
    atomic_write_text(path, &content)
}

#[derive(Debug, Clone)]
pub struct StateStore {
    pub root: PathBuf,
    pub active: PathBuf,
    pub history: PathBuf,
    pub corrupt: PathBuf,
    pub lock_file: PathBuf,
}

impl StateStore {
    pub fn new(root: PathBuf, create: bool) -> Result<Self> {
        let store = Self {
            active: root.join("active"),
            history: root.join("history"),
            corrupt: root.join("corrupt"),
            lock_file: root.join("coordination.lock"),
            root,
        };
        if create {
            store.ensure_initialized()?;
        }
        Ok(store)
    }

    pub fn ensure_initialized(&self) -> Result<()> {
        fs::create_dir_all(&self.active)?;
        fs::create_dir_all(&self.history)?;
        let gitignore = self.root.join(".gitignore");
        if !gitignore.exists() {
            atomic_write_text(&gitignore, "*\n")?;
        }
        Ok(())
    }

    pub fn with_lock<T, F>(&self, cleanup: bool, action: F) -> Result<T>
    where
        F: FnOnce() -> Result<T>,
    {
        self.ensure_initialized()?;
        let lock_handle = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&self.lock_file)?;
        lock_handle.lock()?;
        let outcome = (|| {
            if cleanup {
                let report = self.cleanup_expired(utc_now())?;
                let affected: Vec<&CorruptEntry> = report
                    .corrupt
                    .iter()
                    .filter(|item| item.location.as_deref() == Some("history"))
                    .collect();
                if !affected.is_empty() {
                    return Err(CoordinationError::with_code(
                        "corrupt-history-record",
                        "active sessions have damaged archives; inspect and quarantine them first",
                        Some(json!(affected)),
                    ));
                }
            }
            action()
        })();
        let _ = lock_handle.unlock();
        outcome
    }

    pub fn active_path(&self, session_id: &str) -> Result<PathBuf> {
        validate_session_id(session_id)?;
        Ok(self.active.join(format!("{session_id}.json")))
    }

    pub fn has_active(&self, session_id: &str) -> Result<bool> {
        path_exists_checked(&self.active_path(session_id)?)
    }

    pub fn load_active(
        &self,
        exclude_id: Option<&str>,
    ) -> Result<(Vec<ActiveRecord>, Vec<CorruptEntry>)> {
        let mut records = Vec::new();
        let mut corrupt = Vec::new();
        let read_dir = match fs::read_dir(&self.active) {
            Ok(rd) => rd,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Ok((records, corrupt));
            }
            Err(err) => {
                return Err(CoordinationError::new(format!(
                    "cannot read active ledger {}: {err}",
                    self.active.display()
                )));
            }
        };
        let mut paths: Vec<PathBuf> = Vec::new();
        for entry in read_dir {
            let path = entry?.path();
            if path.extension().and_then(|e| e.to_str()) == Some("json") {
                paths.push(path);
            }
        }
        paths.sort();
        for path in paths {
            let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            if Some(stem) == exclude_id {
                continue;
            }
            let file_name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let raw = match fs::read_to_string(&path) {
                Ok(text) => text,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
                Err(err) => {
                    corrupt.push(CorruptEntry {
                        location: None,
                        file: file_name,
                        error: err.to_string(),
                        project: None,
                        repo_root: None,
                        state_dir: None,
                    });
                    continue;
                }
            };
            match ActiveRecord::parse_and_validate(&raw, stem) {
                Ok(record) => records.push(record),
                Err(err) => corrupt.push(CorruptEntry {
                    location: None,
                    file: file_name,
                    error: err.message,
                    project: None,
                    repo_root: None,
                    state_dir: None,
                }),
            }
        }
        Ok((records, corrupt))
    }

    pub fn load_one(&self, session_id: &str) -> Result<ActiveRecord> {
        let validated = validate_session_id(session_id)?;
        let path = self.active.join(format!("{validated}.json"));
        let raw = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Err(CoordinationError::new(format!(
                    "active session not found: {validated}"
                )));
            }
            Err(err) => {
                return Err(CoordinationError::new(format!(
                    "cannot read active session {validated}: {err}"
                )));
            }
        };
        ActiveRecord::parse_and_validate(&raw, validated)
    }

    pub fn save_active(&self, record: &ActiveRecord) -> Result<PathBuf> {
        self.ensure_initialized()?;
        let path = self.active_path(&record.session_id)?;
        atomic_write_json(&path, record)?;
        Ok(path)
    }

    pub fn load_history(&self) -> Result<(Vec<HistoryRecord>, Vec<CorruptEntry>)> {
        let (records, _, corrupt) = self.load_history_limited(None, true)?;
        Ok((records, corrupt))
    }

    pub fn load_history_limited(
        &self,
        recent_limit: Option<usize>,
        scan_all_corrupt: bool,
    ) -> Result<(Vec<HistoryRecord>, usize, Vec<CorruptEntry>)> {
        let mut records = Vec::new();
        let mut corrupt = Vec::new();
        let read_dir = match fs::read_dir(&self.history) {
            Ok(rd) => rd,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Ok((records, 0, corrupt));
            }
            Err(err) => {
                return Err(CoordinationError::new(format!(
                    "cannot read history ledger {}: {err}",
                    self.history.display()
                )));
            }
        };
        let mut day_dirs: Vec<PathBuf> = Vec::new();
        for entry in read_dir {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                day_dirs.push(entry.path());
            }
        }
        // Traverse newest day directories first so bounded queries avoid reading ancient archives.
        day_dirs.sort_by(|a, b| b.cmp(a));
        let mut history_total = 0usize;
        let mut extra_days_loaded = 0usize;

        for day_dir in day_dirs {
            let Some(day_name) = day_dir.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let entries = match fs::read_dir(&day_dir) {
                Ok(iter) => iter,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
                Err(err) => {
                    return Err(CoordinationError::new(format!(
                        "cannot read history directory {}: {err}",
                        day_dir.display()
                    )));
                }
            };
            let mut files: Vec<PathBuf> = Vec::new();
            for entry in entries {
                let path = entry?.path();
                if path.extension().and_then(|e| e.to_str()) == Some("json") {
                    files.push(path);
                }
            }
            files.sort_by(|a, b| b.cmp(a));

            let count_only = !scan_all_corrupt
                && recent_limit.is_some_and(|limit| limit > 0 && records.len() >= limit)
                && extra_days_loaded >= 1;
            if count_only {
                history_total += files.len();
                continue;
            }

            for path in files {
                let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                    continue;
                };
                let file_name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let rel_file = format!("{day_name}/{file_name}");
                let raw = match fs::read_to_string(&path) {
                    Ok(text) => text,
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
                    Err(err) => {
                        corrupt.push(CorruptEntry {
                            location: None,
                            file: rel_file,
                            error: err.to_string(),
                            project: None,
                            repo_root: None,
                            state_dir: None,
                        });
                        continue;
                    }
                };
                match HistoryRecord::parse_and_validate(&raw, stem) {
                    Ok(rec) => {
                        history_total += 1;
                        records.push(rec);
                    }
                    Err(err) => corrupt.push(CorruptEntry {
                        location: None,
                        file: rel_file,
                        error: err.message,
                        project: None,
                        repo_root: None,
                        state_dir: None,
                    }),
                }
            }

            if recent_limit.is_some_and(|limit| limit > 0 && records.len() >= limit) {
                extra_days_loaded += 1;
            }
        }
        corrupt.sort_by(|a, b| a.file.cmp(&b.file));
        Ok((records, history_total, corrupt))
    }

    pub fn has_any_history_file(&self, session_id: &str) -> Result<bool> {
        let session_id = validate_session_id(session_id)?;
        let read_dir = match fs::read_dir(&self.history) {
            Ok(rd) => rd,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(err) => {
                return Err(CoordinationError::new(format!(
                    "cannot read history ledger {}: {err}",
                    self.history.display()
                )));
            }
        };
        let target_name = format!("{session_id}.json");
        for entry in read_dir {
            let entry = entry?;
            if entry.file_type()?.is_dir() && path_exists_checked(&entry.path().join(&target_name))?
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub fn find_history(&self, session_id: &str) -> Result<Option<(PathBuf, HistoryRecord)>> {
        let session_id = validate_session_id(session_id)?;
        let read_dir = match fs::read_dir(&self.history) {
            Ok(rd) => rd,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(err) => {
                return Err(CoordinationError::new(format!(
                    "cannot read history ledger {}: {err}",
                    self.history.display()
                )));
            }
        };
        let target_name = format!("{session_id}.json");
        let mut matches = Vec::new();
        for entry in read_dir {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                let candidate = entry.path().join(&target_name);
                if path_exists_checked(&candidate)? {
                    matches.push(candidate);
                }
            }
        }
        matches.sort();
        if matches.is_empty() {
            return Ok(None);
        }
        if matches.len() > 1 {
            return Err(CoordinationError::new(format!(
                "multiple history records exist: {session_id}"
            )));
        }
        let destination = matches.into_iter().next().unwrap();
        let rel_file = destination
            .strip_prefix(&self.history)
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_else(|_| target_name);
        let raw = fs::read_to_string(&destination).map_err(|err| {
            let msg = err.to_string();
            CoordinationError::with_code(
                "corrupt-history-record",
                format!("cannot read history record {rel_file}: {msg}"),
                Some(json!({
                    "location": "history",
                    "file": rel_file,
                    "error": msg,
                })),
            )
        })?;
        match HistoryRecord::parse_and_validate(&raw, session_id) {
            Ok(archived) => Ok(Some((destination, archived))),
            Err(err) => Err(CoordinationError::with_code(
                "corrupt-history-record",
                format!("cannot read history record {rel_file}: {}", err.message),
                Some(json!({
                    "location": "history",
                    "file": rel_file,
                    "error": err.message,
                })),
            )),
        }
    }

    pub fn archive(
        &self,
        candidate: HistoryRecord,
        now: DateTime<Utc>,
    ) -> Result<(PathBuf, HistoryRecord)> {
        self.ensure_initialized()?;
        let session_id = validate_session_id(&candidate.session_id)?.to_string();
        if let Some((destination, archived)) = self.find_history(&session_id)? {
            if !archived.matches_retry(&candidate) {
                return Err(CoordinationError::new(format!(
                    "history record conflicts: {}",
                    destination.display()
                )));
            }
            let active_path = self.active.join(format!("{session_id}.json"));
            let _ = fs::remove_file(active_path);
            return Ok((destination, archived));
        }
        let day_dir = self.history.join(local_date_dir(now));
        fs::create_dir_all(&day_dir)?;
        let destination = day_dir.join(format!("{session_id}.json"));
        if destination.exists() {
            return Err(CoordinationError::new(format!(
                "history record already exists: {}",
                destination.display()
            )));
        }
        atomic_write_json(&destination, &candidate)?;
        let active_path = self.active.join(format!("{session_id}.json"));
        fs::remove_file(active_path)?;
        Ok((destination, candidate))
    }

    pub fn cleanup_expired(&self, now: DateTime<Utc>) -> Result<CleanupReport> {
        let mut archived = Vec::new();
        let (records, mut corrupt) = self.load_active(None)?;
        for record in records {
            match self.find_history(&record.session_id) {
                Ok(Some((destination, history))) => {
                    if !record.matches_archived_core(&history) {
                        return Err(CoordinationError::new(format!(
                            "history record conflicts: {}",
                            destination.display()
                        )));
                    }
                    fs::remove_file(self.active.join(format!("{}.json", record.session_id)))?;
                    archived.push(ArchivedItem {
                        session_id: record.session_id,
                        archived_to: destination.to_string_lossy().into_owned(),
                    });
                    continue;
                }
                Ok(None) => {}
                Err(err) if err.code == "corrupt-history-record" => {
                    if let Some(details) = err.details
                        && let Ok(entry) = serde_json::from_value::<CorruptEntry>(details)
                    {
                        corrupt.push(entry);
                    }
                    continue;
                }
                Err(err) => return Err(err),
            }
            if !record.is_stale(now)? {
                continue;
            }
            let session_id = record.session_id.clone();
            let finished = record.into_finished(
                FinishResult::Abandoned,
                "Expired lease archived by cleanup.".to_string(),
                now,
            );
            let (destination, _) = self.archive(finished, now)?;
            archived.push(ArchivedItem {
                session_id,
                archived_to: destination.to_string_lossy().into_owned(),
            });
        }
        Ok(CleanupReport {
            archived,
            corrupt,
            state_dir: self.root.to_string_lossy().into_owned(),
        })
    }

    fn unique_corrupt_path(
        &self,
        location: &str,
        rel_file: &str,
        now: DateTime<Utc>,
    ) -> Result<PathBuf> {
        let base = self.corrupt.join(location).join(rel_file);
        let meta_for = |p: &Path| -> PathBuf {
            let fname = p
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            p.with_file_name(format!("{fname}.meta.json"))
        };
        if !base.exists() && !meta_for(&base).exists() {
            return Ok(base);
        }
        let stamp = now.format("%Y%m%dT%H%M%SZ").to_string();
        let stem = base
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "corrupt".to_string());
        let ext = base
            .extension()
            .map(|e| format!(".{}", e.to_string_lossy()))
            .unwrap_or_default();
        for counter in 0..1000 {
            let suffix = if counter == 0 {
                format!(".{stamp}")
            } else {
                format!(".{stamp}-{counter}")
            };
            let candidate = base.with_file_name(format!("{stem}{suffix}{ext}"));
            if !candidate.exists() && !meta_for(&candidate).exists() {
                return Ok(candidate);
            }
        }
        Err(CoordinationError::new(format!(
            "cannot allocate quarantine path for {location}/{rel_file}"
        )))
    }

    pub fn quarantine_corrupt(
        &self,
        location: Option<&str>,
        file: Option<&str>,
    ) -> Result<QuarantineReport> {
        if let Some(loc) = location
            && loc != "active"
            && loc != "history"
        {
            return Err(CoordinationError::new(format!(
                "invalid corrupt location: {loc}"
            )));
        }
        if file.is_some() && location.is_none() {
            return Err(CoordinationError::new("--file requires --location"));
        }
        let now = utc_now();
        self.with_lock(false, || {
            let (_, active_corrupt) = self.load_active(None)?;
            let (_, history_corrupt) = self.load_history()?;
            let all_corrupt: Vec<(&str, CorruptEntry)> = active_corrupt
                .into_iter()
                .map(|c| ("active", c))
                .chain(history_corrupt.into_iter().map(|c| ("history", c)))
                .collect();

            let mut candidates: Vec<(&str, CorruptEntry)> = all_corrupt
                .iter()
                .filter(|(loc, _)| location.is_none_or(|l| *loc == l))
                .filter(|(_, item)| file.is_none_or(|f| item.file == f))
                .cloned()
                .collect();

            if let (Some(loc), Some(f)) = (location, file)
                && candidates.is_empty()
            {
                return Err(CoordinationError::new(format!(
                    "corrupt record not found: {loc}/{f}"
                )));
            }

            let mut quarantined = Vec::new();
            let mut moved_keys: BTreeSet<(String, String)> = BTreeSet::new();
            for (loc, item) in candidates.drain(..) {
                let src = if loc == "active" {
                    self.active.join(&item.file)
                } else {
                    self.history.join(&item.file)
                };
                let dest = self.unique_corrupt_path(loc, &item.file, now)?;
                if let Some(parent) = dest.parent() {
                    fs::create_dir_all(parent)?;
                }
                fs::rename(&src, &dest)?;
                let dest_fname = dest
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let meta_path = dest.with_file_name(format!("{dest_fname}.meta.json"));
                atomic_write_json(
                    &meta_path,
                    &json!({
                        "location": loc,
                        "file": item.file,
                        "error": item.error,
                        "quarantined_at": format_time(now),
                    }),
                )?;
                moved_keys.insert((loc.to_string(), item.file.clone()));
                quarantined.push(QuarantinedItem {
                    location: loc.to_string(),
                    file: item.file,
                    error: item.error,
                    quarantined_to: dest.to_string_lossy().into_owned(),
                });
            }

            let remaining: Vec<CorruptEntry> = all_corrupt
                .into_iter()
                .filter(|(loc, item)| {
                    !moved_keys.contains(&((*loc).to_string(), item.file.clone()))
                })
                .map(|(loc, mut item)| {
                    item.location = Some(loc.to_string());
                    item
                })
                .collect();

            Ok(QuarantineReport {
                quarantined,
                corrupt: remaining,
                state_dir: self.root.to_string_lossy().into_owned(),
            })
        })
    }
}
