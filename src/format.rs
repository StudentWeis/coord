use crate::model::scope::scope_contains;
use crate::time_util::{format_duration, local_day_and_time, utc_now};
use serde_json::{Value, json};
use std::io::IsTerminal;

fn ansi(text: &str, code: &str, enabled: bool) -> String {
    if enabled {
        format!("\x1b[{code}m{text}\x1b[0m")
    } else {
        text.to_string()
    }
}

fn str_field<'a>(obj: &'a Value, key: &str) -> &'a str {
    obj.get(key).and_then(|v| v.as_str()).unwrap_or("")
}

fn vec_str_field(obj: &Value, key: &str) -> Vec<String> {
    obj.get(key)
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|i| i.as_str().map(ToOwned::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

fn collapse_whitespace(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn print_pretty_history(
    result: &Value,
    verbose: bool,
    wide: bool,
    show_corrupt: bool,
    color_enabled: bool,
) {
    let history = result
        .get("history")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let total = result
        .get("history_total")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let header = if let Some(matched) = result.get("history_matched").and_then(|v| v.as_u64()) {
        format!(
            "HISTORY ({}/{matched} matched, {total} total)",
            history.len()
        )
    } else {
        format!("HISTORY ({}/{total})", history.len())
    };
    println!("{}", ansi(&header, "1", color_enabled));

    if history.is_empty() {
        println!(
            "{}",
            ansi("  No matching history records.", "2", color_enabled)
        );
    } else {
        let now = utc_now();
        let mut current_day: Option<String> = None;
        for record in &history {
            let finished_at = str_field(record, "finished_at");
            let (day_label, hh_mm) = local_day_and_time(finished_at, now);
            if current_day.as_deref() != Some(day_label.as_str()) {
                println!();
                println!("{}", ansi(&day_label, "1", color_enabled));
                current_day = Some(day_label);
            }
            let duration = format_duration(str_field(record, "started_at"), finished_at, true);
            let res = str_field(record, "result");
            let (icon, color_code) = match res {
                "completed" => ("✓", "32"),
                "abandoned" => ("⊘", "33"),
                "superseded" => ("↻", "36"),
                _ => ("·", "0"),
            };
            let badge = ansi(&format!("{icon} {res:<10}"), color_code, color_enabled);
            let agent = {
                let a = str_field(record, "agent");
                if a.is_empty() { "unknown" } else { a }
            };
            let native = str_field(record, "agent_session_id");
            let actor = if !native.is_empty() {
                let native_display: String = if wide {
                    native.to_string()
                } else {
                    native.chars().take(8).collect()
                };
                format!("{agent}·{native_display}")
            } else {
                agent.to_string()
            };
            let actor_width = if wide { 45 } else { 18 };
            let actor_col = format!("{actor:<actor_width$}");
            let full_sid = str_field(record, "session_id");
            let sid = if wide || full_sid.len() <= 8 {
                full_sid
            } else {
                &full_sid[full_sid.len() - 8..]
            };
            let project_name = str_field(record, "project");
            let project_prefix = if !project_name.is_empty() {
                ansi(&format!("[{project_name}] "), "36", color_enabled)
            } else {
                String::new()
            };
            let task = collapse_whitespace(str_field(record, "task"));
            let time_col = ansi(&format!("{hh_mm} {duration:>5}"), "2", color_enabled);
            let sid_col = ansi(&format!("({sid})"), "2", color_enabled);
            println!(
                "  {time_col}  {badge}  {}  {project_prefix}{task}  {sid_col}",
                ansi(&actor_col, "2", color_enabled)
            );
            if verbose {
                let branch = str_field(record, "branch");
                if !branch.is_empty() && branch != "main" && branch != "master" {
                    println!(
                        "{}",
                        ansi(&format!("      branch: {branch}"), "2", color_enabled)
                    );
                }
                let summary = collapse_whitespace(str_field(record, "summary"));
                if !summary.is_empty() {
                    println!(
                        "{}",
                        ansi(&format!("      summary: {summary}"), "2", color_enabled)
                    );
                } else {
                    let note = collapse_whitespace(str_field(record, "note"));
                    if !note.is_empty() {
                        println!(
                            "{}",
                            ansi(&format!("      note: {note}"), "2", color_enabled)
                        );
                    }
                }
                let held = vec_str_field(record, "held_scopes");
                let scopes = if !held.is_empty() {
                    held
                } else {
                    vec_str_field(record, "write_scopes")
                };
                if !scopes.is_empty() {
                    let mut preview = scopes
                        .iter()
                        .take(4)
                        .cloned()
                        .collect::<Vec<_>>()
                        .join(", ");
                    if scopes.len() > 4 {
                        preview.push_str(&format!(" (+{} more)", scopes.len() - 4));
                    }
                    println!(
                        "{}",
                        ansi(&format!("      scopes: {preview}"), "2", color_enabled)
                    );
                }
            }
        }
    }

    let corrupt = result
        .get("corrupt")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let active_corrupt: Vec<&Value> = corrupt
        .iter()
        .filter(|c| str_field(c, "location") != "history")
        .collect();
    let history_corrupt: Vec<&Value> = corrupt
        .iter()
        .filter(|c| str_field(c, "location") == "history")
        .collect();

    for c in active_corrupt {
        let proj = str_field(c, "project");
        let proj_prefix = if proj.is_empty() {
            String::new()
        } else {
            format!("{proj}\t")
        };
        let loc = str_field(c, "location");
        let loc_prefix = if loc.is_empty() {
            String::new()
        } else {
            format!("{loc}/")
        };
        println!(
            "CORRUPT\t{proj_prefix}{loc_prefix}{}\t{}",
            str_field(c, "file"),
            str_field(c, "error")
        );
    }

    if !history_corrupt.is_empty() {
        if show_corrupt {
            for c in history_corrupt {
                let proj = str_field(c, "project");
                let proj_prefix = if proj.is_empty() {
                    String::new()
                } else {
                    format!("{proj}\t")
                };
                println!(
                    "CORRUPT\t{proj_prefix}history/{}\t{}",
                    str_field(c, "file"),
                    str_field(c, "error")
                );
            }
        } else {
            println!();
            println!(
                "{}",
                ansi(
                    &format!(
                        "⚠ {} corrupt history record(s) (pass --show-corrupt or --json to inspect)",
                        history_corrupt.len()
                    ),
                    "33",
                    color_enabled,
                )
            );
        }
    }
}

fn print_projects_result(result: &Value) {
    if let Some(removed) = result.get("removed") {
        println!(
            "Removed project {} ({}).",
            str_field(removed, "name"),
            str_field(removed, "repo_root")
        );
        return;
    }
    if let Some(pruned) = result.get("pruned").and_then(|v| v.as_array()) {
        if pruned.is_empty() {
            println!("No missing projects to prune.");
        } else {
            println!("Pruned {} missing projects:", pruned.len());
            for item in pruned {
                println!(
                    "- {}: {}",
                    str_field(item, "name"),
                    str_field(item, "repo_root")
                );
            }
        }
        return;
    }
    if let Some(item) = result.get("project") {
        let pin_state = if item.get("pinned").and_then(|v| v.as_bool()) == Some(true) {
            "pinned"
        } else {
            "unpinned"
        };
        println!(
            "{}\t{pin_state}\t{}\t{}",
            str_field(item, "name"),
            str_field(item, "repo_root"),
            str_field(item, "state_dir")
        );
        return;
    }
    let projects = result
        .get("projects")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    if projects.is_empty() {
        println!("No discovered projects.");
    } else {
        println!("NAME\tPINNED\tACTIVE\tWORKTREES\tSOURCES\tREPO");
        for item in &projects {
            let pin_col = if item.get("pinned").and_then(|v| v.as_bool()) == Some(true) {
                "yes"
            } else {
                "no"
            };
            let err = str_field(item, "error");
            let active_col = if !err.is_empty() {
                format!("error:{err}")
            } else {
                item.get("active_count")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0)
                    .to_string()
            };
            let wt_col = item
                .get("residual_worktree_count")
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            let sources_col = vec_str_field(item, "sources").join(",");
            println!(
                "{}\t{pin_col}\t{active_col}\t{wt_col}\t{sources_col}\t{}",
                str_field(item, "name"),
                str_field(item, "repo_root")
            );
        }
    }
    for w in vec_str_field(result, "warnings") {
        println!("WARNING\t{w}");
    }
}

fn print_skill_result(result: &Value) {
    let action = str_field(result, "skill_action");
    let target = str_field(result, "target_dir");
    match action {
        "installed" => {
            println!(
                "Installed coord skill v{} to {target}",
                str_field(result, "version")
            );
        }
        "uninstalled" => {
            println!("Uninstalled coord skill from {target}");
        }
        "not-installed" => {
            println!("coord skill is not installed at {target}");
        }
        _ => {
            let installed = result.get("installed").and_then(|v| v.as_bool()) == Some(true);
            let up_to_date = result.get("up_to_date").and_then(|v| v.as_bool()) == Some(true);
            let state = if !installed {
                "missing"
            } else if up_to_date {
                "up-to-date"
            } else {
                "outdated"
            };
            println!(
                "{state}\t{target}\tbinary=v{}\tinstalled={}",
                str_field(result, "binary_version"),
                result
                    .get("installed_version")
                    .and_then(|v| v.as_str())
                    .unwrap_or("-")
            );
        }
    }
}

pub struct DisplayFlags {
    pub as_json: bool,
    pub include_active: bool,
    pub verbose: bool,
    pub wide: bool,
    pub show_corrupt: bool,
    pub pretty: Option<bool>,
}

impl Default for DisplayFlags {
    fn default() -> Self {
        Self {
            as_json: false,
            include_active: true,
            verbose: false,
            wide: false,
            show_corrupt: false,
            pretty: None,
        }
    }
}

pub fn print_result(mut result: Value, flags: &DisplayFlags) {
    if flags.as_json {
        if let Some(record) = result.get("record") {
            let status = str_field(record, "status");
            if status == "working" || status == "blocked" {
                let wt = str_field(record, "worktree");
                let ignore_case =
                    !wt.is_empty() && crate::path_util::ignores_case(std::path::Path::new(wt));
                let write_scopes = vec_str_field(record, "write_scopes");
                let held_scopes = vec_str_field(record, "held_scopes");
                let pending: Vec<String> = write_scopes
                    .into_iter()
                    .filter(|scope| {
                        !held_scopes
                            .iter()
                            .any(|held| scope_contains(held, scope, ignore_case))
                    })
                    .collect();
                if let Some(obj) = result.as_object_mut() {
                    obj.insert("pending_scopes".to_string(), json!(pending));
                }
            }
        }
        if let Ok(text) = serde_json::to_string_pretty(&result) {
            println!("{text}");
        }
        return;
    }

    if result.get("skill_action").is_some() {
        print_skill_result(&result);
        return;
    }

    if let Some(record) = result.get("record")
        && record.is_object()
    {
        println!("session_id={}", str_field(record, "session_id"));
        let agent = str_field(record, "agent");
        println!("agent={}", if agent.is_empty() { "unknown" } else { agent });
        println!("agent_session_id={}", str_field(record, "agent_session_id"));
        println!("status={}", str_field(record, "status"));
        println!("worktree={}", str_field(record, "worktree"));
        println!("branch={}", str_field(record, "branch"));
        if let Some(ws) = record.get("workspace") {
            println!("workspace_state={}", str_field(ws, "state"));
        }
        println!("scopes={}", vec_str_field(record, "write_scopes").join(","));
        println!(
            "held_scopes={}",
            vec_str_field(record, "held_scopes").join(",")
        );
        if let Some(archived_to) = result.get("archived_to").and_then(|v| v.as_str()) {
            println!("archived_to={archived_to}");
        }
        if let Some(conflicts) = result.get("conflicts").and_then(|v| v.as_array())
            && !conflicts.is_empty()
        {
            println!("conflicts:");
            for c in conflicts {
                let peer = c
                    .get("session_id")
                    .and_then(|v| v.as_str())
                    .or_else(|| c.get("file").and_then(|v| v.as_str()))
                    .unwrap_or("unknown");
                let sev = {
                    let s = str_field(c, "severity");
                    if s.is_empty() { "warning" } else { s }
                };
                let reason = {
                    let r = str_field(c, "reason");
                    if r.is_empty() { "unknown" } else { r }
                };
                println!("- {sev}: {reason} ({peer})");
            }
        }
        return;
    }

    if let Some(archived) = result.get("archived").and_then(|v| v.as_array()) {
        println!(
            "Archived or recovered {} coordination sessions.",
            archived.len()
        );
        for item in archived {
            println!(
                "- {}: {}",
                str_field(item, "session_id"),
                str_field(item, "archived_to")
            );
        }
        if let Some(corrupt) = result.get("corrupt").and_then(|v| v.as_array()) {
            for c in corrupt {
                let loc = str_field(c, "location");
                let loc_prefix = if loc.is_empty() {
                    String::new()
                } else {
                    format!("{loc}/")
                };
                println!(
                    "CORRUPT\t{loc_prefix}{}\t{}",
                    str_field(c, "file"),
                    str_field(c, "error")
                );
            }
        }
        return;
    }

    if let Some(moved) = result.get("quarantined").and_then(|v| v.as_array()) {
        if moved.is_empty() {
            println!("No corrupt ledger records to quarantine.");
        }
        for item in moved {
            println!(
                "QUARANTINED\t{}/{}\t{}",
                str_field(item, "location"),
                str_field(item, "file"),
                str_field(item, "quarantined_to")
            );
        }
        if let Some(corrupt) = result.get("corrupt").and_then(|v| v.as_array()) {
            for c in corrupt {
                let loc = str_field(c, "location");
                let loc_prefix = if loc.is_empty() {
                    String::new()
                } else {
                    format!("{loc}/")
                };
                println!(
                    "CORRUPT\t{loc_prefix}{}\t{}",
                    str_field(c, "file"),
                    str_field(c, "error")
                );
            }
        }
        return;
    }

    if let Some(reclaimed) = result.get("reclaimed").and_then(|v| v.as_array()) {
        let dry_run = result.get("dry_run").and_then(|v| v.as_bool()) == Some(true);
        if reclaimed.is_empty() {
            println!("No reclaimable managed worktrees.");
        } else if dry_run {
            println!(
                "Would reclaim {} managed worktree(s) (--dry-run):",
                reclaimed.len()
            );
            for item in reclaimed {
                println!(
                    "- {}\t{}\t{}",
                    str_field(item, "project"),
                    str_field(item, "branch"),
                    str_field(item, "worktree")
                );
            }
        } else {
            println!("Reclaimed {} managed worktree(s):", reclaimed.len());
            for item in reclaimed {
                println!(
                    "- {}\t{}\t{}",
                    str_field(item, "project"),
                    str_field(item, "branch"),
                    str_field(item, "worktree")
                );
            }
        }
        if let Some(skipped) = result.get("skipped").and_then(|v| v.as_array()) {
            for item in skipped {
                println!(
                    "SKIPPED\t{}\t{}\t{}",
                    str_field(item, "status"),
                    str_field(item, "worktree"),
                    str_field(item, "reason")
                );
            }
        }
        if let Some(errors) = result.get("errors").and_then(|v| v.as_array()) {
            for item in errors {
                println!(
                    "ERROR\t{}\t{}",
                    str_field(item, "worktree"),
                    str_field(item, "error")
                );
            }
        }
        for w in vec_str_field(&result, "warnings") {
            println!("WARNING\t{w}");
        }
        return;
    }

    if result.get("residual_worktrees").is_some() && result.get("sessions").is_none() {
        let multi = result.get("projects").is_some();
        let items = result
            .get("residual_worktrees")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        if items.is_empty() {
            println!("No residual managed worktrees.");
        } else {
            if multi {
                println!("PROJECT\tSTATUS\tBRANCH\tWORKTREE\tCLEANUP");
            } else {
                println!("STATUS\tBRANCH\tWORKTREE\tCLEANUP");
            }
            for wt in &items {
                let prefix = if multi {
                    format!("{}\t", str_field(wt, "project"))
                } else {
                    String::new()
                };
                let cleanup = {
                    let c = str_field(wt, "cleanup_command");
                    if c.is_empty() { "-" } else { c }
                };
                println!(
                    "{prefix}{}\t{}\t{}\t{cleanup}",
                    str_field(wt, "status"),
                    str_field(wt, "branch"),
                    str_field(wt, "worktree")
                );
            }
        }
        for w in vec_str_field(&result, "warnings") {
            println!("WARNING\t{w}");
        }
        return;
    }

    if result.get("removed").is_some()
        || result.get("pruned").is_some()
        || result.get("project").is_some()
        || (result.get("projects").is_some() && result.get("sessions").is_none())
    {
        print_projects_result(&result);
        return;
    }

    let multi_project = result.get("projects").is_some();
    let sessions = result
        .get("sessions")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();

    if flags.include_active {
        if sessions.is_empty() {
            if multi_project {
                let count = result
                    .get("projects")
                    .and_then(|v| v.as_array())
                    .map_or(0, Vec::len);
                println!("No active coordination sessions across {count} projects.");
            } else {
                println!("No active coordination sessions.");
            }
        } else {
            if multi_project {
                println!(
                    "PROJECT\tSESSION\tAGENT\tAGENT_SESSION\tSTATUS\tHELD_SCOPES\tWORKTREE\tTASK"
                );
            } else {
                println!("SESSION\tAGENT\tAGENT_SESSION\tSTATUS\tHELD_SCOPES\tWORKTREE\tTASK");
            }
            for s in &sessions {
                let scopes = vec_str_field(s, "held_scopes").join(",");
                let raw_status = str_field(s, "status");
                let status = if s.get("expired").and_then(|v| v.as_bool()) == Some(true) {
                    format!("{raw_status} (expired)")
                } else {
                    raw_status.to_string()
                };
                let task = str_field(s, "task").replace(['\t', '\n', '\r'], " ");
                let prefix = if multi_project {
                    format!("{}\t", str_field(s, "project"))
                } else {
                    String::new()
                };
                let agent = {
                    let a = str_field(s, "agent");
                    if a.is_empty() { "unknown" } else { a }
                };
                println!(
                    "{prefix}{}\t{agent}\t{}\t{status}\t{scopes}\t{}\t{task}",
                    str_field(s, "session_id"),
                    str_field(s, "agent_session_id"),
                    str_field(s, "worktree")
                );
            }
        }
    }

    let stdout_tty = std::io::stdout().is_terminal();
    let use_pretty = flags.pretty.unwrap_or(stdout_tty);
    if result.get("history").is_some() && use_pretty {
        let color_enabled = stdout_tty && std::env::var_os("NO_COLOR").is_none();
        if flags.include_active && !sessions.is_empty() {
            println!();
        }
        print_pretty_history(
            &result,
            flags.verbose,
            flags.wide,
            flags.show_corrupt,
            color_enabled,
        );
        if let Some(wts) = result.get("residual_worktrees").and_then(|v| v.as_array()) {
            for wt in wts {
                println!(
                    "WORKTREE\t{}\t{}\t{}\t{}",
                    str_field(wt, "project"),
                    str_field(wt, "status"),
                    str_field(wt, "branch"),
                    str_field(wt, "worktree")
                );
            }
        }
        for w in vec_str_field(&result, "warnings") {
            println!("WARNING\t{w}");
        }
        return;
    }

    if let Some(history) = result.get("history").and_then(|v| v.as_array()) {
        let total = result
            .get("history_total")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        println!("HISTORY ({}/{total})", history.len());
        if multi_project {
            println!("PROJECT\tSESSION\tAGENT\tAGENT_SESSION\tRESULT\tFINISHED_AT\tTASK");
        } else {
            println!("SESSION\tAGENT\tAGENT_SESSION\tRESULT\tFINISHED_AT\tTASK");
        }
        for rec in history {
            let task = collapse_whitespace(str_field(rec, "task"));
            let prefix = if multi_project {
                format!("{}\t", str_field(rec, "project"))
            } else {
                String::new()
            };
            let agent = {
                let a = str_field(rec, "agent");
                if a.is_empty() { "unknown" } else { a }
            };
            println!(
                "{prefix}{}\t{agent}\t{}\t{}\t{}\t{task}",
                str_field(rec, "session_id"),
                str_field(rec, "agent_session_id"),
                str_field(rec, "result"),
                str_field(rec, "finished_at")
            );
        }
    }

    if let Some(corrupt) = result.get("corrupt").and_then(|v| v.as_array()) {
        for c in corrupt {
            let proj = str_field(c, "project");
            let proj_prefix = if proj.is_empty() {
                String::new()
            } else {
                format!("{proj}\t")
            };
            let loc = str_field(c, "location");
            let loc_prefix = if loc.is_empty() {
                String::new()
            } else {
                format!("{loc}/")
            };
            println!(
                "CORRUPT\t{proj_prefix}{loc_prefix}{}\t{}",
                str_field(c, "file"),
                str_field(c, "error")
            );
        }
    }
    if let Some(wts) = result.get("residual_worktrees").and_then(|v| v.as_array()) {
        for wt in wts {
            println!(
                "WORKTREE\t{}\t{}\t{}\t{}",
                str_field(wt, "project"),
                str_field(wt, "status"),
                str_field(wt, "branch"),
                str_field(wt, "worktree")
            );
        }
    }
    for w in vec_str_field(&result, "warnings") {
        println!("WARNING\t{w}");
    }
}
