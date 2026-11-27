use clap::{CommandFactory, Parser};
use clap_complete::generate;
use serde_json::json;
use std::path::{Path, PathBuf};

use agent_coord::cli::{Cli, Commands, ProjectsAction, SkillAction, SkillTargetArgs};
use agent_coord::engine::{
    ListOptions, StartParams, UpdateParams, cleanup_command, finish_command, heartbeat_command,
    inspect_repo_worktrees, list_command, start_command, update_command, wait_command,
};
use agent_coord::error::{CoordinationError, Result};
use agent_coord::format::{DisplayFlags, print_result};
use agent_coord::git::{find_repo, resolve_state_dir};
use agent_coord::model::record::DEFAULT_HISTORY_LIMIT;
use agent_coord::path_util::{expand_tilde, resolve_clean_or_lexical};
use agent_coord::registry::{
    discover_projects, list_all_command, list_project_snapshot, load_config,
    maybe_register_project, prune_projects, register_project, registry_path, remove_project,
    set_project_pinned,
};
use agent_coord::skill::{
    SkillTarget, install_skill, resolve_skill_target, skill_status, uninstall_skill,
};
use agent_coord::store::StateStore;
use agent_coord::tui::run_dashboard;

fn try_current_repo(explicit_repo: Option<&str>) -> Result<(Option<PathBuf>, Option<PathBuf>)> {
    if let Some(raw) = explicit_repo {
        let start = resolve_clean_or_lexical(&expand_tilde(raw));
        let repo = find_repo(&start)?;
        let state_dir = resolve_state_dir(&repo, None)?;
        let clean_state = resolve_clean_or_lexical(&state_dir);
        let repo_root = clean_state
            .parent()
            .map(resolve_clean_or_lexical)
            .unwrap_or(repo);
        return Ok((Some(repo_root), Some(clean_state)));
    }
    let Ok(cwd) = std::env::current_dir() else {
        return Ok((None, None));
    };
    match find_repo(&cwd).and_then(|r| resolve_state_dir(&r, None)) {
        Ok(state_dir) => {
            let clean_state = resolve_clean_or_lexical(&state_dir);
            let repo_root = clean_state
                .parent()
                .map(resolve_clean_or_lexical)
                .unwrap_or(cwd);
            Ok((Some(repo_root), Some(clean_state)))
        }
        Err(_) => Ok((None, None)),
    }
}

fn parse_history_limit(flag_history: bool, raw_limit: Option<i64>) -> Result<Option<usize>> {
    if let Some(limit) = raw_limit {
        if limit < 0 {
            return Err(CoordinationError::new("--history-limit cannot be negative"));
        }
        return Ok(Some(limit as usize));
    }
    if flag_history {
        return Ok(Some(DEFAULT_HISTORY_LIMIT));
    }
    Ok(None)
}

fn to_skill_target(args: &SkillTargetArgs) -> SkillTarget {
    if let Some(ref d) = args.dir {
        SkillTarget::Custom(d.clone())
    } else if args.project {
        SkillTarget::Project
    } else if args.claude {
        SkillTarget::Claude
    } else {
        SkillTarget::GlobalAgents
    }
}

fn execute(cli: Cli) -> Result<()> {
    match cli.command {
        Commands::Completions { shell } => {
            let mut cmd = Cli::command();
            generate(shell, &mut cmd, "coord", &mut std::io::stdout());
            Ok(())
        }

        Commands::Skill { json, action } => {
            let result = match action {
                SkillAction::Install { target, force } => {
                    let dir = resolve_skill_target(&to_skill_target(&target), cli.repo.as_deref())?;
                    install_skill(&dir, force)?
                }
                SkillAction::Status { target } => {
                    let dir = resolve_skill_target(&to_skill_target(&target), cli.repo.as_deref())?;
                    skill_status(&dir)?
                }
                SkillAction::Uninstall { target, force } => {
                    let dir = resolve_skill_target(&to_skill_target(&target), cli.repo.as_deref())?;
                    uninstall_skill(&dir, force)?
                }
            };
            print_result(
                result,
                &DisplayFlags {
                    as_json: json,
                    ..DisplayFlags::default()
                },
            );
            Ok(())
        }

        Commands::Projects { json, action } => {
            let result = match action.unwrap_or(ProjectsAction::List { all: false }) {
                ProjectsAction::List { all } => {
                    let (current_repo, current_state_dir) = try_current_repo(cli.repo.as_deref())?;
                    let (projects, warnings) = discover_projects(
                        current_repo.as_deref(),
                        current_state_dir.as_deref(),
                        None,
                        all,
                    );
                    let (config, _) = load_config();
                    let summaries: Vec<_> = projects
                        .iter()
                        .map(|p| list_project_snapshot(p, None, None, None, None, true).summary)
                        .collect();
                    json!({
                        "projects": summaries,
                        "scan_roots": config.scan_roots.iter().map(|r| r.to_string_lossy()).collect::<Vec<_>>(),
                        "registry_path": registry_path().to_string_lossy(),
                        "config_path": config.config_path.to_string_lossy(),
                        "warnings": warnings,
                    })
                }
                ProjectsAction::Add { path, name, no_pin } => {
                    register_project(Path::new(&path), name.as_deref(), Some(!no_pin))?
                }
                ProjectsAction::Remove { target } => remove_project(&target)?,
                ProjectsAction::Pin { target } => set_project_pinned(&target, true)?,
                ProjectsAction::Unpin { target } => set_project_pinned(&target, false)?,
                ProjectsAction::Prune { include_pinned } => prune_projects(include_pinned)?,
            };
            print_result(
                result,
                &DisplayFlags {
                    as_json: json,
                    ..DisplayFlags::default()
                },
            );
            Ok(())
        }

        Commands::List {
            json,
            all: true,
            history,
            history_limit,
            display,
            ..
        } => {
            let limit = parse_history_limit(history, history_limit)?;
            let (current_repo, current_state_dir) = try_current_repo(cli.repo.as_deref())?;
            let (projects, warnings) = discover_projects(
                current_repo.as_deref(),
                current_state_dir.as_deref(),
                None,
                false,
            );
            let result = list_all_command(
                &projects,
                limit,
                display.result.map(|r| r.as_str()),
                display.agent.as_deref(),
                display.grep.as_deref(),
                true,
                &warnings,
            )?;
            print_result(
                result,
                &DisplayFlags {
                    as_json: json,
                    include_active: true,
                    verbose: display.verbose,
                    wide: display.wide,
                    show_corrupt: display.show_corrupt,
                    pretty: display.pretty.then_some(true),
                },
            );
            Ok(())
        }

        Commands::Worktrees { all: true, json } => {
            let (current_repo, current_state_dir) = try_current_repo(cli.repo.as_deref())?;
            let (projects, warnings) = discover_projects(
                current_repo.as_deref(),
                current_state_dir.as_deref(),
                None,
                false,
            );
            let aggregated = list_all_command(&projects, None, None, None, None, true, &warnings)?;
            let out = json!({
                "projects": aggregated["projects"],
                "residual_worktrees": aggregated["residual_worktrees"],
                "warnings": aggregated["warnings"],
            });
            print_result(
                out,
                &DisplayFlags {
                    as_json: json,
                    ..DisplayFlags::default()
                },
            );
            Ok(())
        }

        Commands::Dashboard { all, single } => {
            let explicit_state = cli.state_dir.as_ref().is_some_and(|s| !s.is_empty())
                || std::env::var("AGENT_COORDINATION_DIR")
                    .ok()
                    .is_some_and(|s| !s.is_empty());
            if single || explicit_state {
                let start = match cli.repo.as_deref() {
                    Some(r) => resolve_clean_or_lexical(&expand_tilde(r)),
                    None => std::env::current_dir()?,
                };
                let repo = find_repo(&start)?;
                let state_dir = resolve_state_dir(&repo, cli.state_dir.as_deref())?;
                return run_dashboard(Some(state_dir), false, Some(repo), None);
            }
            let (current_repo, current_state_dir) = try_current_repo(cli.repo.as_deref())?;
            let initial = if all { None } else { current_state_dir.clone() };
            run_dashboard(current_state_dir, true, current_repo, initial)
        }

        other => {
            let start = match cli.repo.as_deref() {
                Some(r) => resolve_clean_or_lexical(&expand_tilde(r)),
                None => std::env::current_dir()?,
            };
            let repo = find_repo(&start)?;
            let state_dir = resolve_state_dir(&repo, cli.state_dir.as_deref())?;
            let is_readonly = matches!(
                other,
                Commands::List { .. } | Commands::History { .. } | Commands::Worktrees { .. }
            );
            let store = StateStore::new(state_dir.clone(), !is_readonly)?;
            let is_mutation = matches!(
                other,
                Commands::Start { .. }
                    | Commands::Update { .. }
                    | Commands::Finish { .. }
                    | Commands::Cleanup { .. }
                    | Commands::Quarantine { .. }
            );

            let (result, flags) = match other {
                Commands::Start {
                    task,
                    scopes,
                    note,
                    agent,
                    agent_session_id,
                    session_id,
                    worktree,
                    resume_from,
                    lease_minutes,
                    json,
                } => (
                    start_command(
                        StartParams {
                            task,
                            scopes,
                            note,
                            agent,
                            agent_session_id,
                            session_id,
                            worktree_mode: worktree.as_str().to_string(),
                            resume_from,
                            lease_minutes,
                        },
                        &repo,
                        &store,
                    )?,
                    DisplayFlags {
                        as_json: json,
                        ..DisplayFlags::default()
                    },
                ),

                Commands::Update {
                    id,
                    task,
                    scopes,
                    add_scopes,
                    remove_scopes,
                    note,
                    status,
                    json,
                } => (
                    update_command(
                        UpdateParams {
                            id,
                            task,
                            replace_scopes: scopes,
                            add_scopes,
                            remove_scopes,
                            note,
                            status: status.map(|s| s.into_active_status()),
                        },
                        &store,
                    )?,
                    DisplayFlags {
                        as_json: json,
                        ..DisplayFlags::default()
                    },
                ),

                Commands::Heartbeat { id, note, json } => (
                    heartbeat_command(&id, note, &store)?,
                    DisplayFlags {
                        as_json: json,
                        ..DisplayFlags::default()
                    },
                ),

                Commands::Wait {
                    id,
                    integration,
                    timeout_minutes,
                    poll_seconds,
                    json,
                } => (
                    wait_command(&id, integration, timeout_minutes, poll_seconds, &store)?,
                    DisplayFlags {
                        as_json: json,
                        ..DisplayFlags::default()
                    },
                ),

                Commands::Finish {
                    id,
                    result,
                    summary,
                    json,
                } => (
                    finish_command(&id, result.into_finish_result(), summary, &store)?,
                    DisplayFlags {
                        as_json: json,
                        ..DisplayFlags::default()
                    },
                ),

                Commands::Cleanup { json } => (
                    cleanup_command(&store)?,
                    DisplayFlags {
                        as_json: json,
                        ..DisplayFlags::default()
                    },
                ),

                Commands::Quarantine {
                    location,
                    file,
                    json,
                } => {
                    let report =
                        store.quarantine_corrupt(location.map(|l| l.as_str()), file.as_deref())?;
                    (
                        json!(report),
                        DisplayFlags {
                            as_json: json,
                            ..DisplayFlags::default()
                        },
                    )
                }

                Commands::Worktrees { json, .. } => {
                    let raw = list_command(
                        &store,
                        &ListOptions {
                            history_limit: None,
                            result_filter: None,
                            agent_filter: None,
                            grep_filter: None,
                            repo: None,
                            include_worktrees: false,
                        },
                    )?;
                    let sessions = raw
                        .get("sessions")
                        .and_then(|v| v.as_array())
                        .cloned()
                        .unwrap_or_default();
                    let residuals = inspect_repo_worktrees(&repo, &store, &sessions);
                    (
                        json!({
                            "residual_worktrees": residuals,
                            "state_dir": store.root.to_string_lossy(),
                        }),
                        DisplayFlags {
                            as_json: json,
                            ..DisplayFlags::default()
                        },
                    )
                }

                Commands::History {
                    json,
                    limit,
                    all,
                    display,
                } => {
                    if !all && limit < 0 {
                        return Err(CoordinationError::new("--history-limit cannot be negative"));
                    }
                    let effective = if all { 0 } else { limit as usize };
                    let out = list_command(
                        &store,
                        &ListOptions {
                            history_limit: Some(effective),
                            result_filter: display.result.map(|r| r.as_str().to_string()),
                            agent_filter: display.agent,
                            grep_filter: display.grep,
                            repo: None,
                            include_worktrees: false,
                        },
                    )?;
                    (
                        out,
                        DisplayFlags {
                            as_json: json,
                            include_active: false,
                            verbose: display.verbose,
                            wide: display.wide,
                            show_corrupt: display.show_corrupt,
                            pretty: display.pretty.then_some(true),
                        },
                    )
                }

                Commands::List {
                    json,
                    worktrees,
                    history,
                    history_limit,
                    display,
                    ..
                } => {
                    let limit = parse_history_limit(history, history_limit)?;
                    let out = list_command(
                        &store,
                        &ListOptions {
                            history_limit: limit,
                            result_filter: display.result.map(|r| r.as_str().to_string()),
                            agent_filter: display.agent,
                            grep_filter: display.grep,
                            repo: Some(repo.clone()),
                            include_worktrees: worktrees,
                        },
                    )?;
                    (
                        out,
                        DisplayFlags {
                            as_json: json,
                            include_active: true,
                            verbose: display.verbose,
                            wide: display.wide,
                            show_corrupt: display.show_corrupt,
                            pretty: display.pretty.then_some(true),
                        },
                    )
                }

                _ => unreachable!(),
            };

            if is_mutation
                && cli.state_dir.is_none()
                && std::env::var_os("AGENT_COORDINATION_DIR").is_none_or(|v| v.is_empty())
                && let Some(parent) = state_dir.parent()
            {
                maybe_register_project(parent, &state_dir);
            }

            print_result(result, &flags);
            Ok(())
        }
    }
}

fn main() {
    let cli = Cli::parse();
    let wants_json = cli.command.wants_json();
    if let Err(err) = execute(cli) {
        if wants_json {
            let payload = json!({
                "error": {
                    "code": err.code,
                    "message": err.message,
                    "details": err.details,
                }
            });
            eprintln!("{}", serde_json::to_string(&payload).unwrap_or_default());
        } else {
            eprintln!("coordination error: {}", err.message);
        }
        std::process::exit(1);
    }
}
