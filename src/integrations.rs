use crate::error::Result;
use crate::model::id::{validate_agent_name, validate_agent_session_id};
use base64::Engine;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[derive(Debug, Clone, Default, Deserialize)]
pub struct AgentProfileConfig {
    #[serde(default)]
    pub env_markers: Vec<String>,
    #[serde(default)]
    pub session_env: Option<String>,
    #[serde(default)]
    pub resume_argv: Option<Vec<String>>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TerminalConfig {
    #[serde(default = "default_provider")]
    pub provider: String,
    #[serde(default)]
    pub open_shell_argv: Vec<String>,
    #[serde(default)]
    pub open_command_argv: Vec<String>,
}

fn default_provider() -> String {
    "auto".to_string()
}

impl Default for TerminalConfig {
    fn default() -> Self {
        Self {
            provider: default_provider(),
            open_shell_argv: Vec::new(),
            open_command_argv: Vec::new(),
        }
    }
}

struct BuiltinAgent {
    name: &'static str,
    markers: &'static [&'static str],
    session_env: &'static str,
    resume_argv: &'static [&'static str],
}

const BUILTIN_AGENTS: &[BuiltinAgent] = &[
    BuiltinAgent {
        name: "pi",
        markers: &["PI_SESSION_ID", "PI_CODING_AGENT"],
        session_env: "PI_SESSION_ID",
        resume_argv: &["pi", "--session"],
    },
    BuiltinAgent {
        name: "codex",
        markers: &["CODEX_THREAD_ID"],
        session_env: "CODEX_THREAD_ID",
        resume_argv: &["codex", "resume"],
    },
    BuiltinAgent {
        name: "qoder",
        markers: &["QODER_SESSION_ID"],
        session_env: "QODER_SESSION_ID",
        resume_argv: &["qodercli", "--resume"],
    },
    BuiltinAgent {
        name: "agy",
        markers: &["ANTIGRAVITY_CONVERSATION_ID", "ANTIGRAVITY_AGENT"],
        session_env: "ANTIGRAVITY_CONVERSATION_ID",
        resume_argv: &["agy", "--resume"],
    },
    BuiltinAgent {
        name: "claude",
        markers: &["CLAUDE_SESSION_ID", "CLAUDECODE", "CLAUDE_CODE_ENTRYPOINT"],
        session_env: "CLAUDE_SESSION_ID",
        resume_argv: &["claude", "--resume"],
    },
];

fn non_empty_env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

pub fn resolve_agent_identity(
    explicit_agent: Option<&str>,
    explicit_session_id: Option<&str>,
    custom_agents: &BTreeMap<String, AgentProfileConfig>,
) -> Result<(String, Option<String>)> {
    let agent = if let Some(a) = explicit_agent.filter(|s| !s.is_empty()) {
        a.to_string()
    } else if let Some(a) = non_empty_env("AGENT_NAME") {
        a
    } else if let Some((name, _)) = custom_agents
        .iter()
        .find(|(_, cfg)| cfg.env_markers.iter().any(|m| non_empty_env(m).is_some()))
    {
        name.clone()
    } else if let Some(builtin) = BUILTIN_AGENTS
        .iter()
        .find(|b| b.markers.iter().any(|m| non_empty_env(m).is_some()))
    {
        builtin.name.to_string()
    } else {
        "unknown".to_string()
    };

    validate_agent_name(&agent)?;

    let native_id = if let Some(explicit) = explicit_session_id {
        validate_agent_session_id(explicit)?;
        Some(explicit.to_string())
    } else if let Some(env_id) = non_empty_env("AGENT_SESSION_ID") {
        validate_agent_session_id(&env_id)?;
        Some(env_id)
    } else if let Some(custom_env) = custom_agents
        .get(&agent)
        .and_then(|cfg| cfg.session_env.as_deref())
        .and_then(non_empty_env)
    {
        validate_agent_session_id(&custom_env)?;
        Some(custom_env)
    } else if let Some(builtin) = BUILTIN_AGENTS.iter().find(|b| b.name == agent) {
        if let Some(val) = non_empty_env(builtin.session_env) {
            validate_agent_session_id(&val)?;
            Some(val)
        } else {
            None
        }
    } else {
        None
    };

    Ok((agent, native_id))
}

pub fn resume_argv(
    agent: &str,
    agent_session_id: Option<&str>,
    custom_agents: &BTreeMap<String, AgentProfileConfig>,
) -> std::result::Result<Vec<String>, String> {
    let prefix: Vec<String> = if let Some(custom) = custom_agents
        .get(agent)
        .and_then(|cfg| cfg.resume_argv.as_ref())
        .filter(|v| !v.is_empty())
    {
        custom.clone()
    } else if let Some(builtin) = BUILTIN_AGENTS.iter().find(|b| b.name == agent) {
        builtin
            .resume_argv
            .iter()
            .map(|s| (*s).to_string())
            .collect()
    } else {
        return Err(format!(
            "resume command is not configured for agent '{agent}'"
        ));
    };

    let Some(identifier) = agent_session_id.filter(|s| !s.is_empty()) else {
        return Err("no native agent_session_id recorded for this session".to_string());
    };
    if identifier.starts_with('-')
        || identifier
            .chars()
            .any(|c| c.is_whitespace() || c.is_control())
    {
        return Err("invalid native agent_session_id".to_string());
    }
    let mut out = prefix;
    out.push(identifier.to_string());
    Ok(out)
}

pub fn quote_posix(arg: &str) -> String {
    if arg.is_empty() {
        return "''".to_string();
    }
    let safe = arg.bytes().all(|b| {
        b.is_ascii_alphanumeric()
            || matches!(
                b,
                b'%' | b'+' | b',' | b'-' | b'.' | b'/' | b':' | b'=' | b'@' | b'_'
            )
    });
    if safe {
        arg.to_string()
    } else {
        format!("'{}'", arg.replace('\'', "'\"'\"'"))
    }
}

pub fn quote_powershell(arg: &str) -> String {
    if arg.is_empty() {
        return "''".to_string();
    }
    let safe = arg.bytes().all(|b| {
        b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'/' | b':' | b'_' | b'\\')
    });
    if safe {
        arg.to_string()
    } else {
        format!("'{}'", arg.replace('\'', "''"))
    }
}

pub fn format_resume_command_for(worktree: &str, argv: &[String], windows: bool) -> String {
    if windows {
        let joined = argv
            .iter()
            .map(|a| quote_powershell(a))
            .collect::<Vec<_>>()
            .join(" ");
        format!(
            "Set-Location -LiteralPath {} ; {}",
            quote_powershell(worktree),
            joined
        )
    } else {
        let joined = argv
            .iter()
            .map(|a| quote_posix(a))
            .collect::<Vec<_>>()
            .join(" ");
        format!("cd -- {} && {}", quote_posix(worktree), joined)
    }
}

pub fn format_resume_command(worktree: &str, argv: &[String]) -> String {
    format_resume_command_for(worktree, argv, cfg!(windows))
}

pub fn format_inspect_command(worktree: &Path) -> String {
    let wt = worktree.to_string_lossy();
    if cfg!(windows) {
        format!("Set-Location -LiteralPath {}", quote_powershell(&wt))
    } else {
        format!("cd -- {}", quote_posix(&wt))
    }
}

pub fn format_cleanup_command(target_repo: &Path, worktree: &Path, branch: Option<&str>) -> String {
    let repo_str = target_repo.to_string_lossy();
    let wt_str = worktree.to_string_lossy();
    if cfg!(windows) {
        let remove = format!(
            "git -C {} worktree remove {}",
            quote_powershell(&repo_str),
            quote_powershell(&wt_str)
        );
        if let Some(br) = branch {
            format!(
                "{remove} ; if ($LASTEXITCODE -eq 0) {{ git -C {} branch -d {} }}",
                quote_powershell(&repo_str),
                quote_powershell(br)
            )
        } else {
            remove
        }
    } else {
        let remove = format!(
            "git -C {} worktree remove {}",
            quote_posix(&repo_str),
            quote_posix(&wt_str)
        );
        if let Some(br) = branch {
            format!(
                "{remove} && git -C {} branch -d {}",
                quote_posix(&repo_str),
                quote_posix(br)
            )
        } else {
            remove
        }
    }
}

pub fn which_binary(name: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    #[cfg(windows)]
    let exts: Vec<String> = std::env::var("PATHEXT")
        .unwrap_or_else(|_| ".EXE;.CMD;.BAT".to_string())
        .split(';')
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .collect();

    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
        #[cfg(windows)]
        for ext in &exts {
            let with_ext = dir.join(format!("{name}{ext}"));
            if with_ext.is_file() {
                return Some(with_ext);
            }
        }
    }
    None
}

pub fn find_rex_binary() -> Option<PathBuf> {
    if let Some(explicit) = non_empty_env("COORD_REX_BIN").or_else(|| non_empty_env("WEI_REX_BIN"))
    {
        return Some(PathBuf::from(explicit));
    }
    if let Some(dir) = non_empty_env("REX_BIN_DIR") {
        let candidate = Path::new(&dir).join(if cfg!(windows) { "rex.exe" } else { "rex" });
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    which_binary("rex")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedTerminalProvider {
    Rex(PathBuf),
    Tmux(PathBuf),
    Custom {
        open_shell_argv: Vec<String>,
        open_command_argv: Vec<String>,
    },
}

impl ResolvedTerminalProvider {
    pub fn display_name(&self) -> &'static str {
        match self {
            Self::Rex(_) => "Rex",
            Self::Tmux(_) => "tmux",
            Self::Custom { .. } => "terminal",
        }
    }
}

pub fn detect_terminal_provider(config: &TerminalConfig) -> Option<ResolvedTerminalProvider> {
    match config.provider.as_str() {
        "none" => None,
        "rex" => {
            if non_empty_env("REX_BLOCK").is_some() {
                find_rex_binary().map(ResolvedTerminalProvider::Rex)
            } else {
                None
            }
        }
        "tmux" => {
            if non_empty_env("TMUX").is_some() {
                which_binary("tmux").map(ResolvedTerminalProvider::Tmux)
            } else {
                None
            }
        }
        "custom" => {
            if !config.open_shell_argv.is_empty() || !config.open_command_argv.is_empty() {
                Some(ResolvedTerminalProvider::Custom {
                    open_shell_argv: config.open_shell_argv.clone(),
                    open_command_argv: config.open_command_argv.clone(),
                })
            } else {
                None
            }
        }
        _ => {
            // "auto"
            if non_empty_env("REX_BLOCK").is_some()
                && let Some(bin) = find_rex_binary()
            {
                return Some(ResolvedTerminalProvider::Rex(bin));
            }
            if non_empty_env("TMUX").is_some()
                && let Some(bin) = which_binary("tmux")
            {
                return Some(ResolvedTerminalProvider::Tmux(bin));
            }
            None
        }
    }
}

pub fn open_in_terminal(
    config: &TerminalConfig,
    worktree: &str,
    label: &str,
    argv: Option<&[String]>,
) -> std::result::Result<(String, &'static str), String> {
    let target = Path::new(worktree);
    if !target.is_dir() {
        return Err(format!("worktree directory does not exist: {worktree}"));
    }
    let Some(provider) = detect_terminal_provider(config) else {
        return Err(
            "no active terminal integration detected (Rex, tmux, or [terminal] config); press c to copy command"
                .to_string(),
        );
    };
    let provider_name = provider.display_name();
    let (program, args): (PathBuf, Vec<String>) = match provider {
        ResolvedTerminalProvider::Rex(bin) => {
            if let Some(cmd_argv) = argv {
                let mut a = vec![
                    "run".to_string(),
                    "-c".to_string(),
                    worktree.to_string(),
                    "--label".to_string(),
                    label.to_string(),
                    "--interactive".to_string(),
                    "--keep-open".to_string(),
                    "--".to_string(),
                ];
                a.extend(cmd_argv.iter().cloned());
                (bin, a)
            } else {
                (
                    bin,
                    vec![
                        "run".to_string(),
                        "-c".to_string(),
                        worktree.to_string(),
                        "--label".to_string(),
                        label.to_string(),
                    ],
                )
            }
        }
        ResolvedTerminalProvider::Tmux(bin) => {
            let mut a = vec![
                "new-window".to_string(),
                "-c".to_string(),
                worktree.to_string(),
                "-n".to_string(),
                label.to_string(),
            ];
            if let Some(cmd_argv) = argv {
                a.push("--".to_string());
                a.extend(cmd_argv.iter().cloned());
            }
            (bin, a)
        }
        ResolvedTerminalProvider::Custom {
            open_shell_argv,
            open_command_argv,
        } => {
            let template = if argv.is_some() {
                &open_command_argv
            } else {
                &open_shell_argv
            };
            if template.is_empty() {
                return Err("custom [terminal] template is empty".to_string());
            }
            let mut expanded = Vec::new();
            for token in template {
                if token == "{cmd...}" {
                    if let Some(cmd_argv) = argv {
                        expanded.extend(cmd_argv.iter().cloned());
                    }
                } else {
                    expanded.push(
                        token
                            .replace("{worktree}", worktree)
                            .replace("{label}", label),
                    );
                }
            }
            let Some((first, rest)) = expanded.split_first() else {
                return Err("custom [terminal] command produced empty argv".to_string());
            };
            (PathBuf::from(first), rest.to_vec())
        }
    };

    let output = Command::new(&program)
        .args(&args)
        .env_remove(crate::osc7577::OSC7577_TOKEN_ENV)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("{provider_name} launch failed: {e}"))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let detail = if !stderr.is_empty() {
            stderr
        } else if !stdout.is_empty() {
            stdout
        } else {
            format!("exit code {}", output.status.code().unwrap_or(1))
        };
        return Err(format!("{provider_name} open failed: {detail}"));
    }
    Ok((label.to_string(), provider_name))
}

fn try_run_clipboard_cmd(program: &str, args: &[&str], text: &str) -> bool {
    let Ok(mut child) = Command::new(program)
        .args(args)
        .env_remove(crate::osc7577::OSC7577_TOKEN_ENV)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    if let Some(mut stdin) = child.stdin.take()
        && stdin.write_all(text.as_bytes()).is_err()
    {
        return false;
    }
    child.wait().is_ok_and(|s| s.success())
}

pub fn copy_text_local(text: &str) -> bool {
    if cfg!(target_os = "macos") {
        try_run_clipboard_cmd("pbcopy", &[], text)
    } else if cfg!(windows) {
        try_run_clipboard_cmd(
            "powershell.exe",
            &[
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "Set-Clipboard -Value ([Console]::In.ReadToEnd())",
            ],
            text,
        ) || try_run_clipboard_cmd("clip.exe", &[], text)
    } else {
        if non_empty_env("WAYLAND_DISPLAY").is_some()
            && which_binary("wl-copy").is_some()
            && try_run_clipboard_cmd("wl-copy", &[], text)
        {
            return true;
        }
        if non_empty_env("DISPLAY").is_some() {
            if which_binary("xclip").is_some()
                && try_run_clipboard_cmd("xclip", &["-selection", "clipboard"], text)
            {
                return true;
            }
            if which_binary("xsel").is_some()
                && try_run_clipboard_cmd("xsel", &["--clipboard", "--input"], text)
            {
                return true;
            }
        }
        false
    }
}

pub fn format_osc52_sequence(text: &str) -> String {
    let encoded = base64::engine::general_purpose::STANDARD.encode(text.as_bytes());
    if non_empty_env("TMUX").is_some() {
        format!("\x1bPtmux;\x1b\x1b]52;c;{encoded}\x07\x1b\\")
    } else {
        format!("\x1b]52;c;{encoded}\x07")
    }
}

pub fn copy_text(text: &str) -> std::result::Result<(), String> {
    if copy_text_local(text) {
        return Ok(());
    }

    // OSC 52 fallback for remote SSH / headless terminals.
    if std::io::stdout().is_terminal() {
        let sequence = format_osc52_sequence(text);
        let mut stdout = std::io::stdout().lock();
        if stdout.write_all(sequence.as_bytes()).is_ok() && stdout.flush().is_ok() {
            return Ok(());
        }
    }

    Err(
        "clipboard unavailable: install pbcopy/wl-copy/xclip/xsel or run in an OSC 52 terminal"
            .to_string(),
    )
}
