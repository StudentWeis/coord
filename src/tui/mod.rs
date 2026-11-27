pub mod app;
pub mod view;

use crate::error::{CoordinationError, Result};
use crate::store::StateStore;
use app::DashboardApp;
use crossterm::event::{self, DisableMouseCapture, EnableMouseCapture, Event, KeyEventKind};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use std::io::{self, IsTerminal};
use std::path::PathBuf;
use std::time::{Duration, Instant};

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

pub fn run_dashboard(
    state_dir: Option<PathBuf>,
    global_mode: bool,
    current_repo: Option<PathBuf>,
    initial_state_dir: Option<PathBuf>,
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

    let _guard = TerminalGuard::enter().map_err(|e| {
        CoordinationError::new(format!("cannot initialize terminal dashboard: {e}"))
    })?;
    let backend = CrosstermBackend::new(io::stdout());
    let mut terminal = Terminal::new(backend)
        .map_err(|e| CoordinationError::new(format!("cannot create terminal backend: {e}")))?;

    let mut app = DashboardApp::new(store, global_mode, current_repo, initial_state_dir);

    loop {
        app.poll();
        let now = Instant::now();
        if app.pending.is_none() && app.stop_target.is_none() && now >= app.next_refresh {
            app.refresh();
        }

        terminal
            .draw(|frame| view::draw(frame, &mut app))
            .map_err(|e| CoordinationError::new(format!("dashboard draw failed: {e}")))?;

        if event::poll(Duration::from_millis(120))
            .map_err(|e| CoordinationError::new(format!("dashboard input poll failed: {e}")))?
        {
            match event::read()
                .map_err(|e| CoordinationError::new(format!("dashboard input read failed: {e}")))?
            {
                Event::Key(key) if key.kind == KeyEventKind::Press => {
                    if !app.handle_key(key) {
                        break;
                    }
                }
                Event::Mouse(mouse) => {
                    if !app.handle_mouse(mouse) {
                        break;
                    }
                }
                Event::Resize(_, _) => {
                    let _ = terminal.clear();
                }
                _ => {}
            }
        }
    }

    Ok(())
}
