/// Dashboard application state, key/mouse handlers, and detail builders.
pub mod app;
/// Ratatui rendering views for the multi-project dashboard.
pub mod view;

use crate::error::{CoordinationError, Result};
use crate::i18n::{LangSetting, resolve_dashboard_lang};
use crate::osc7577::{
    OSC7577_TOKEN_ENV, ProgramResumeSender, format_osc7577_clear, format_osc7577_resume,
};
use crate::path_util::canonicalize_clean;
use crate::registry::{load_config, load_preferences, preferences_path};
use crate::store::StateStore;
use app::DashboardApp;
use crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event, KeyEventKind, MouseButton, MouseEventKind,
};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use std::io::{self, IsTerminal, Write};
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

struct TerminalGuard;

impl TerminalGuard {
    fn enter() -> io::Result<Self> {
        enable_raw_mode()?;
        let mut stdout = io::stdout();
        execute!(stdout, EnterAlternateScreen, EnableMouseCapture)?;
        Ok(Self)
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let mut stdout = io::stdout();
        let _ = execute!(stdout, DisableMouseCapture, LeaveAlternateScreen);
    }
}

fn write_escape_sequence(seq: &str) {
    let mut stdout = io::stdout();
    let _ = stdout.write_all(seq.as_bytes());
    let _ = stdout.flush();
}

fn handle_terminal_event(
    app: &mut DashboardApp,
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    needs_draw: &mut bool,
) -> Result<bool> {
    if !event::poll(Duration::from_millis(120))
        .map_err(|e| CoordinationError::new(format!("dashboard input poll failed: {e}")))?
    {
        return Ok(true);
    }
    match event::read()
        .map_err(|e| CoordinationError::new(format!("dashboard input read failed: {e}")))?
    {
        Event::Key(key) if key.kind == KeyEventKind::Press => {
            if !app.handle_key(key) {
                return Ok(false);
            }
            *needs_draw = true;
        }
        Event::Mouse(mouse) => {
            let actionable = matches!(
                mouse.kind,
                MouseEventKind::Down(MouseButton::Left)
                    | MouseEventKind::ScrollUp
                    | MouseEventKind::ScrollDown
            );
            if !app.handle_mouse(mouse) {
                return Ok(false);
            }
            if actionable {
                *needs_draw = true;
            }
        }
        Event::Resize(_, _) => {
            let _ = terminal.clear();
            *needs_draw = true;
        }
        _ => {}
    }
    Ok(true)
}

pub(crate) fn run_dashboard(
    state_dir: Option<PathBuf>,
    global_mode: bool,
    current_repo: Option<PathBuf>,
    initial_state_dir: Option<PathBuf>,
    resume_argv: &[String],
    cli_lang: Option<LangSetting>,
) -> Result<()> {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return Err(CoordinationError::new(
            "coord dashboard requires an interactive terminal; for machine-readable output use `coord list --all --json` or `coord list --history --json`",
        ));
    }

    let store = match state_dir {
        Some(dir) => Some(StateStore::new(dir, false)?),
        None => None,
    };

    let osc7577_sender = std::env::var(OSC7577_TOKEN_ENV)
        .ok()
        .filter(|t| !t.is_empty())
        .map(|token| ProgramResumeSender {
            token,
            pid: std::process::id(),
            time: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_secs()),
        });

    let _guard = TerminalGuard::enter().map_err(|e| {
        CoordinationError::new(format!("cannot initialize terminal dashboard: {e}"))
    })?;

    if let Some(ref sender) = osc7577_sender {
        let cwd = std::env::current_dir().ok().map(|p| {
            canonicalize_clean(&p)
                .unwrap_or(p)
                .to_string_lossy()
                .into_owned()
        });
        if let Some(seq) = format_osc7577_resume(resume_argv, cwd.as_deref(), sender) {
            write_escape_sequence(&seq);
        }
    }

    let backend = CrosstermBackend::new(io::stdout());
    let mut terminal = Terminal::new(backend)
        .map_err(|e| CoordinationError::new(format!("cannot create terminal backend: {e}")))?;

    let (config, _config_warning) = load_config();
    let pref_path = preferences_path();
    let (prefs, pref_warning) = load_preferences(Some(&pref_path));
    let resolved_lang = resolve_dashboard_lang(cli_lang, config.language, prefs.language);
    let mut startup_warnings = Vec::new();
    if let Some(w) = resolved_lang.warning {
        startup_warnings.push(w);
    }
    if let Some(w) = pref_warning {
        startup_warnings.push(w);
    }

    let mut app = DashboardApp::with_language(
        store,
        global_mode,
        current_repo,
        initial_state_dir,
        resolved_lang.lang,
        resolved_lang
            .source
            .is_override()
            .then_some(resolved_lang.source),
        Some(pref_path),
        startup_warnings,
    );
    let mut needs_draw = true;
    let mut last_anim_frame = None;

    loop {
        if app.poll() {
            needs_draw = true;
        }
        let now = Instant::now();
        if app.pending.is_none() && app.stop_target.is_none() && now >= app.next_refresh {
            app.refresh();
        }

        if let Some(seq) = app.pending_osc52.take() {
            write_escape_sequence(&seq);
        }

        let current_anim_frame = app.animation_tick();
        if needs_draw || Some(current_anim_frame) != last_anim_frame {
            terminal
                .draw(|frame| view::draw(frame, &mut app))
                .map_err(|e| CoordinationError::new(format!("dashboard draw failed: {e}")))?;
            needs_draw = false;
            last_anim_frame = Some(current_anim_frame);
        }

        if !handle_terminal_event(&mut app, &mut terminal, &mut needs_draw)? {
            break;
        }
    }

    if let Some(ref sender) = osc7577_sender
        && let Some(seq) = format_osc7577_clear(sender)
    {
        write_escape_sequence(&seq);
    }

    Ok(())
}
