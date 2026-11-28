use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use serde_json::json;
use std::collections::BTreeMap;

use agent_coord::registry::{ProjectSummary, ResidualWorktree};
use agent_coord::store::CorruptEntry;
use agent_coord::tui::app::{CachedProjectData, DashboardApp, PaneFocus};
use agent_coord::tui::view;

fn buffer_text(terminal: &Terminal<TestBackend>) -> String {
    let buf = terminal.backend().buffer();
    let mut lines = Vec::new();
    for y in 0..buf.area.height {
        let mut line = String::new();
        for x in 0..buf.area.width {
            line.push_str(buf[(x, y)].symbol());
        }
        lines.push(line.trim_end().to_string());
    }
    lines.join("\n")
}

fn sample_app() -> DashboardApp {
    let mut app = DashboardApp::new(None, true, None, None);
    app.loaded = true;
    app.updated = "12:00:00".to_string();

    let state_a = "/repos/alpha/.agent-coordination".to_string();
    app.projects = vec![ProjectSummary {
        name: "alpha".to_string(),
        repo_root: "/repos/alpha".to_string(),
        state_dir: state_a.clone(),
        pinned: true,
        last_seen_at: "2026-11-27T12:00:00+00:00".to_string(),
        sources: vec!["registry".to_string()],
        exists: true,
        active_count: 1,
        working_count: 1,
        blocked_count: 0,
        expired_count: 0,
        active_corrupt_count: 1,
        history_corrupt_count: 0,
        history_total: Some(1),
        residual_worktree_count: 1,
        error: String::new(),
        is_current: Some(true),
    }];

    let mut cache = BTreeMap::new();
    cache.insert(
        state_a.clone(),
        CachedProjectData {
            sessions: vec![json!({
                "session_id": "20261127T120000-11223344",
                "agent": "codex",
                "agent_session_id": "thread-abc",
                "task": "Refactor authentication middleware",
                "status": "working",
                "write_scopes": ["src/auth/mod.rs", "src/auth/token.rs", "tests/auth"],
                "held_scopes": ["src/auth/mod.rs", "tests/auth"],
                "worktree": "/repos/alpha",
                "branch": "main",
                "started_at": "2026-11-27T11:50:00+00:00",
                "updated_at": "2026-11-27T11:55:00+00:00",
                "heartbeat_at": "2026-11-27T11:55:00+00:00",
                "lease_expires_at": "2026-11-27T13:55:00+00:00",
                "note": "Running integration checks",
                "blocked_by": [],
                "expired": false,
                "project": "alpha",
                "repo_root": "/repos/alpha",
                "state_dir": state_a,
            })],
            history: vec![json!({
                "session_id": "20261127T100000-deadbeef",
                "agent": "claude",
                "agent_session_id": "conv-1",
                "task": "Add rate limiter",
                "status": "finished",
                "result": "completed",
                "summary": "Merged cleanly",
                "write_scopes": ["src/rate_limit"],
                "held_scopes": ["src/rate_limit"],
                "worktree": "/repos/alpha",
                "branch": "coord/20261127T100000-deadbeef",
                "started_at": "2026-11-27T09:30:00+00:00",
                "finished_at": "2026-11-27T10:00:00+00:00",
                "project": "alpha",
                "repo_root": "/repos/alpha",
                "state_dir": "/repos/alpha/.agent-coordination",
            })],
            history_total: 1,
            history_loaded: true,
            corrupt: vec![CorruptEntry {
                location: Some("active".to_string()),
                file: "broken.json".to_string(),
                error: "invalid JSON".to_string(),
                project: Some("alpha".to_string()),
                repo_root: Some("/repos/alpha".to_string()),
                state_dir: Some("/repos/alpha/.agent-coordination".to_string()),
            }],
            residual_worktrees: vec![ResidualWorktree {
                session_id: "20261127T100000-deadbeef".to_string(),
                worktree_id: "20261127T100000-deadbeef".to_string(),
                worktree: "/repos/alpha/.git/coord-worktrees/20261127T100000-deadbeef".to_string(),
                branch: "coord/20261127T100000-deadbeef".to_string(),
                project: "alpha".to_string(),
                repo_root: "/repos/alpha".to_string(),
                state_dir: "/repos/alpha/.agent-coordination".to_string(),
                status: "reclaimable".to_string(),
                status_label: "Reclaimable".to_string(),
                dirty: false,
                merged: Some(true),
                task: "Add rate limiter".to_string(),
                result: "completed".to_string(),
                finished_at: "2026-11-27T10:00:00+00:00".to_string(),
                integrated_commit: None,
                target_worktree: "/repos/alpha".to_string(),
                target_branch: Some("main".to_string()),
                cleanup_command: Some("git worktree remove ...".to_string()),
                inspect_command: "cd -- ...".to_string(),
            }],
        },
    );
    app.project_cache = cache;
    app.apply_cached_view();
    app.select(0);
    app
}

#[test]
fn renders_wide_sidebar_narrow_strip_and_interactive_modals() {
    let mut app = sample_app();

    // 1. Wide layout (>= 96 cols) renders Projects sidebar, Sessions, Details & scope tree
    let mut wide_term = Terminal::new(TestBackend::new(120, 32)).unwrap();
    wide_term.draw(|f| view::draw(f, &mut app)).unwrap();
    let wide_screen = buffer_text(&wide_term);
    assert!(wide_screen.contains("Projects"));
    assert!(wide_screen.contains("Sessions · All"));
    assert!(wide_screen.contains("Refactor authentication middleware"));
    assert!(wide_screen.contains("Write Scopes"));
    assert!(wide_screen.contains("src/auth/"));

    // 2. Narrow layout (< 96 cols) collapses sidebar into top `Projects:` strip
    let mut narrow_term = Terminal::new(TestBackend::new(72, 24)).unwrap();
    narrow_term.draw(|f| view::draw(f, &mut app)).unwrap();
    let narrow_screen = buffer_text(&narrow_term);
    assert!(narrow_screen.contains("Projects:"));
    assert!(narrow_screen.contains("p Switch"));

    // 3. Too-small window guard
    let mut tiny_term = Terminal::new(TestBackend::new(30, 8)).unwrap();
    tiny_term.draw(|f| view::draw(f, &mut app)).unwrap();
    assert!(buffer_text(&tiny_term).contains("min 40x12"));

    // 4. Key navigation: switch to History ('l'), open worktrees ('w'), corrupt ('!'), picker ('p')
    assert!(app.handle_key(KeyEvent::new(KeyCode::Char('l'), KeyModifiers::NONE)));
    assert!(app.history_view);
    wide_term.draw(|f| view::draw(f, &mut app)).unwrap();
    assert!(buffer_text(&wide_term).contains("Add rate limiter"));

    assert!(app.handle_key(KeyEvent::new(KeyCode::Char('w'), KeyModifiers::NONE)));
    assert!(app.worktrees_open);
    wide_term.draw(|f| view::draw(f, &mut app)).unwrap();
    assert!(buffer_text(&wide_term).contains("Residual Worktrees (1)"));
    assert!(app.handle_key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE)));
    assert!(app.worktrees_confirm.is_some());
    wide_term.draw(|f| view::draw(f, &mut app)).unwrap();
    assert!(buffer_text(&wide_term).contains("Reclaim coord/20261127T100000-deadbeef"));
    assert!(app.handle_key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE)));
    assert!(app.worktrees_confirm.is_none());
    assert!(app.worktrees_open);
    assert!(app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)));
    assert!(!app.worktrees_open);

    assert!(app.handle_key(KeyEvent::new(KeyCode::Char('!'), KeyModifiers::NONE)));
    assert!(app.corrupt_open);
    wide_term.draw(|f| view::draw(f, &mut app)).unwrap();
    assert!(buffer_text(&wide_term).contains("Corrupt Ledger Records (1)"));
    assert!(app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)));

    assert!(app.handle_key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::NONE)));
    assert!(app.project_picker_open);
    wide_term.draw(|f| view::draw(f, &mut app)).unwrap();
    assert!(buffer_text(&wide_term).contains("Switch Project"));
    assert!(app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)));

    // Tab cycles focus across Projects -> List -> Detail when sidebar is visible
    app.focus = PaneFocus::List;
    assert!(app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE)));
    assert_eq!(app.focus, PaneFocus::Detail);
    assert!(app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE)));
    assert_eq!(app.focus, PaneFocus::Projects);
}
