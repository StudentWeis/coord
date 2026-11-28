use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use serde_json::json;
use std::collections::BTreeMap;
use std::fs;
use tempfile::TempDir;

use agent_coord::i18n::{
    Lang, LangSetting, LangSource, VERSION, detect_system_lang_from, resolve_dashboard_lang_from,
};
use agent_coord::registry::{
    ProjectSummary, ResidualWorktree, load_preferences, save_language_preference,
};
use agent_coord::store::CorruptEntry;
use agent_coord::tui::app::{CachedProjectData, DashboardApp, MouseAction, PaneFocus};
use agent_coord::tui::view;

fn buffer_text(terminal: &Terminal<TestBackend>) -> String {
    let buf = terminal.backend().buffer();
    let mut lines = Vec::new();
    for y in 0..buf.area.height {
        let mut line = String::new();
        let mut x = 0u16;
        while x < buf.area.width {
            let sym = buf[(x, y)].symbol();
            line.push_str(sym);
            let step = agent_coord::tui::app::text_width(sym).max(1) as u16;
            x = x.saturating_add(step);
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

#[test]
fn version_visibility_and_live_chinese_english_switching() {
    let mut app = sample_app();
    let ver_tag = format!("v{VERSION}");

    // 1. Wide layout (>= 80 cols) shows version in header without cluttering it with a language button
    let mut wide_term = Terminal::new(TestBackend::new(120, 32)).unwrap();
    wide_term.draw(|f| view::draw(f, &mut app)).unwrap();
    let wide_en = buffer_text(&wide_term);
    assert!(wide_en.contains(&format!("COORD {ver_tag}")));
    assert!(!wide_en.contains("L 中文"));
    assert!(!wide_en.contains("L EN"));

    // 2. Narrow layout (< 80 cols) hides version in header to save space, while help still shows it
    let mut narrow_term = Terminal::new(TestBackend::new(72, 24)).unwrap();
    narrow_term.draw(|f| view::draw(f, &mut app)).unwrap();
    let narrow_en = buffer_text(&narrow_term);
    assert!(narrow_en.contains("COORD ·"));
    assert!(!narrow_en.contains(&ver_tag));

    // 3. Help overlay renders two-column cheat sheet on wide screens and scrollable single-column on narrow screens
    assert!(app.handle_key(KeyEvent::new(KeyCode::Char('?'), KeyModifiers::NONE)));
    assert!(app.help_open);
    wide_term.draw(|f| view::draw(f, &mut app)).unwrap();
    let help_en = buffer_text(&wide_term);
    assert!(help_en.contains(&format!("Help · coord {ver_tag}")));
    assert!(help_en.contains("Navigation & Projects"));
    assert!(help_en.contains("Actions & Settings"));
    assert!(help_en.contains("[English]"));
    assert!(help_en.contains("[On]"));

    // Narrow help overlay keeps version title and supports scrolling
    let mut short_narrow_term = Terminal::new(TestBackend::new(72, 14)).unwrap();
    short_narrow_term.draw(|f| view::draw(f, &mut app)).unwrap();
    let narrow_help = buffer_text(&short_narrow_term);
    assert!(narrow_help.contains(&format!("Help · coord {ver_tag}")));
    assert!(app.handle_key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE)));
    assert_eq!(app.help_offset, 1);

    // Pressing 'm' and 'L' inside Help updates badges and switches to Chinese live
    assert!(app.handle_key(KeyEvent::new(KeyCode::Char('m'), KeyModifiers::NONE)));
    assert!(!app.motion);
    assert!(app.handle_key(KeyEvent::new(KeyCode::Char('L'), KeyModifiers::NONE)));
    assert_eq!(app.lang, Lang::Zh);
    wide_term.draw(|f| view::draw(f, &mut app)).unwrap();
    let help_zh = buffer_text(&wide_term);
    assert!(help_zh.contains(&format!("帮助 · coord {ver_tag}")));
    assert!(help_zh.contains("导航与项目"));
    assert!(help_zh.contains("操作与设置"));
    assert!(help_zh.contains("界面语言"));
    assert!(help_zh.contains("[中文]"));
    assert!(help_zh.contains("[关]"));

    // Clicking the 'L' row inside Help toggles back to English, then 'L' switches back to Chinese
    let lang_region = app
        .mouse_regions
        .iter()
        .find(|r| matches!(r.action, MouseAction::TriggerKey(KeyCode::Char('L'))))
        .expect("help language row mouse region")
        .clone();
    assert!(app.handle_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: lang_region.x,
        row: lang_region.y,
        modifiers: KeyModifiers::NONE,
    }));
    assert_eq!(app.lang, Lang::En);
    assert!(app.handle_key(KeyEvent::new(KeyCode::Char('L'), KeyModifiers::NONE)));
    assert_eq!(app.lang, Lang::Zh);
    assert!(app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)));

    // 4. Main dashboard, modals, and details render in Chinese (without header language button)
    wide_term.draw(|f| view::draw(f, &mut app)).unwrap();
    let wide_zh = buffer_text(&wide_term);
    assert!(wide_zh.contains(&format!("COORD {ver_tag}")));
    assert!(wide_zh.contains("[活跃 1]"));
    assert!(wide_zh.contains("历史 1"));
    assert!(wide_zh.contains("工作树 1"));
    assert!(!wide_zh.contains("L EN"));
    assert!(wide_zh.contains("? 帮助"));
    assert!(wide_zh.contains("q 退出"));
    assert!(wide_zh.contains("会话 · 全部"));
    assert!(wide_zh.contains("写入范围"));
    assert!(wide_zh.contains("工作区与时间"));
    assert!(wide_zh.contains("会话信息"));

    // Typing 'L' inside filter input appends literal 'L' instead of toggling language
    assert!(app.handle_key(KeyEvent::new(KeyCode::Char('/'), KeyModifiers::NONE)));
    assert!(app.handle_key(KeyEvent::new(KeyCode::Char('L'), KeyModifiers::NONE)));
    assert_eq!(app.lang, Lang::Zh);
    assert_eq!(app.filter_text, "L");
    assert!(app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)));

    // Modals in Chinese
    assert!(app.handle_key(KeyEvent::new(KeyCode::Char('w'), KeyModifiers::NONE)));
    wide_term.draw(|f| view::draw(f, &mut app)).unwrap();
    assert!(buffer_text(&wide_term).contains("残留工作树（1）"));
    assert!(buffer_text(&wide_term).contains("可回收"));
    assert!(app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)));

    assert!(app.handle_key(KeyEvent::new(KeyCode::Char('!'), KeyModifiers::NONE)));
    wide_term.draw(|f| view::draw(f, &mut app)).unwrap();
    assert!(buffer_text(&wide_term).contains("损坏的账本记录（1）"));
    assert!(app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)));

    assert!(app.handle_key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::NONE)));
    wide_term.draw(|f| view::draw(f, &mut app)).unwrap();
    assert!(buffer_text(&wide_term).contains("切换项目"));
    assert!(app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)));

    assert!(app.handle_key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE)));
    wide_term.draw(|f| view::draw(f, &mut app)).unwrap();
    assert!(buffer_text(&wide_term).contains("放弃活跃租约？"));
    assert!(app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)));
}

#[test]
fn language_resolution_precedence_and_local_preferences_persistence() {
    // System locale detection respects POSIX LC_ALL > LC_MESSAGES > LANG > LANGUAGE
    assert_eq!(
        detect_system_lang_from(Some("C"), None, Some("zh_CN.UTF-8"), None),
        Lang::En
    );
    assert_eq!(
        detect_system_lang_from(None, Some("zh_TW.UTF-8"), Some("en_US.UTF-8"), None),
        Lang::Zh
    );
    assert_eq!(
        detect_system_lang_from(None, None, None, Some("zh_CN:en_US")),
        Lang::Zh
    );

    // Resolution precedence: CLI > COORD_LANG > non-auto config > saved preference > system locale
    let from_cli = resolve_dashboard_lang_from(
        Some(LangSetting::En),
        Some("zh"),
        Some(LangSetting::Zh),
        Some(Lang::Zh),
        Lang::Zh,
    );
    assert_eq!(from_cli.lang, Lang::En);
    assert_eq!(from_cli.source, LangSource::CliFlag);

    let from_env = resolve_dashboard_lang_from(
        None,
        Some("zh-CN"),
        Some(LangSetting::En),
        Some(Lang::En),
        Lang::En,
    );
    assert_eq!(from_env.lang, Lang::Zh);
    assert_eq!(from_env.source, LangSource::EnvVar);

    let from_config = resolve_dashboard_lang_from(
        None,
        Some("invalid"),
        Some(LangSetting::Zh),
        Some(Lang::En),
        Lang::En,
    );
    assert_eq!(from_config.lang, Lang::Zh);
    assert_eq!(from_config.source, LangSource::Config);
    assert!(from_config.warning.is_some());

    // config.toml `language = "auto"` must allow saved local preferences to take effect
    let from_pref = resolve_dashboard_lang_from(
        None,
        None,
        Some(LangSetting::Auto),
        Some(Lang::Zh),
        Lang::En,
    );
    assert_eq!(from_pref.lang, Lang::Zh);
    assert_eq!(from_pref.source, LangSource::SavedPreference);

    let from_sys = resolve_dashboard_lang_from(None, None, None, None, Lang::Zh);
    assert_eq!(from_sys.lang, Lang::Zh);
    assert_eq!(from_sys.source, LangSource::SystemLocale);

    // Local preferences file is never created on read, persists atomically on toggle,
    // and is not mutated when language is overridden by CLI/env/config.
    let tmp = TempDir::new().unwrap();
    let pref_path = tmp.path().join("state").join("preferences.json");

    let (empty_prefs, warn) = load_preferences(Some(&pref_path));
    assert_eq!(empty_prefs.language, None);
    assert!(warn.is_none());
    assert!(!pref_path.exists());

    // Overridden session toggles in-memory only and does not write preferences.json
    let mut overridden_app = DashboardApp::with_language(
        None,
        true,
        None,
        None,
        Lang::En,
        Some(LangSource::Config),
        Some(pref_path.clone()),
        Vec::new(),
    );
    overridden_app.toggle_language();
    assert_eq!(overridden_app.lang, Lang::Zh);
    assert!(overridden_app.action_message.contains("config.toml"));
    assert!(!pref_path.exists());

    // Normal session persists toggle to preferences.json
    let mut app = DashboardApp::with_language(
        None,
        true,
        None,
        None,
        Lang::En,
        None,
        Some(pref_path.clone()),
        Vec::new(),
    );
    app.toggle_language();
    assert_eq!(app.lang, Lang::Zh);
    assert!(pref_path.exists());
    let (reloaded, warn2) = load_preferences(Some(&pref_path));
    assert!(warn2.is_none());
    assert_eq!(reloaded.language, Some(Lang::Zh));

    // Saving preserves valid schema and handles toggling back to English
    save_language_preference(Lang::En, Some(&pref_path)).unwrap();
    let (reloaded_en, _) = load_preferences(Some(&pref_path));
    assert_eq!(reloaded_en.language, Some(Lang::En));

    // Corrupt preferences file surfaces a warning rather than failing
    fs::write(&pref_path, "{corrupt json").unwrap();
    let (corrupt_prefs, corrupt_warn) = load_preferences(Some(&pref_path));
    assert_eq!(corrupt_prefs.language, None);
    assert!(corrupt_warn.is_some());
}

fn find_text_pos(screen: &str, needle: &str) -> Option<(usize, usize)> {
    for (row, line) in screen.lines().enumerate() {
        if let Some(byte_idx) = line.find(needle) {
            let col = agent_coord::tui::app::text_width(&line[..byte_idx]);
            return Some((row, col));
        }
    }
    None
}

#[test]
fn three_column_layout_sidebar_toggle_and_stable_stacked_height() {
    let mut app = sample_app();

    // 1. Ultra-wide (>= 150 cols) renders Projects, Sessions, and Details side-by-side on the same top row
    let mut ultrawide = Terminal::new(TestBackend::new(160, 32)).unwrap();
    ultrawide.draw(|f| view::draw(f, &mut app)).unwrap();
    let uw_screen = buffer_text(&ultrawide);
    let (proj_y, proj_x) = find_text_pos(&uw_screen, "Projects").expect("Projects pane");
    let (sess_y, sess_x) = find_text_pos(&uw_screen, "Sessions · All").expect("Sessions pane");
    let (det_y, det_x) = find_text_pos(&uw_screen, "Details").expect("Details pane");
    assert_eq!(proj_y, sess_y);
    assert_eq!(sess_y, det_y);
    assert!(proj_x < sess_x && sess_x < det_x);
    // Sidebar surfaces jump index, current marker, and residual worktree badge
    assert!(uw_screen.contains("1 ● * alpha"));
    assert!(uw_screen.contains("w1"));

    // 2. Medium-wide (120 cols) stacks Sessions over Details with fixed height regardless of row count,
    //    error banner, or inline filter editing
    let mut med = Terminal::new(TestBackend::new(120, 32)).unwrap();
    med.draw(|f| view::draw(f, &mut app)).unwrap();
    let screen_one = buffer_text(&med);
    let (det_y_one, _) = find_text_pos(&screen_one, "Details").expect("Details pane");

    // Trigger both an action error and '/' filter editing simultaneously:
    // Details must NOT jump, and the inline filter prompt must remain visible inside Sessions!
    app.action_error = "Copy failed: clipboard unavailable".to_string();
    assert!(app.handle_key(KeyEvent::new(KeyCode::Char('/'), KeyModifiers::NONE)));
    assert!(app.handle_key(KeyEvent::new(KeyCode::Char('z'), KeyModifiers::NONE)));
    assert!(app.handle_key(KeyEvent::new(KeyCode::Char('z'), KeyModifiers::NONE)));
    med.draw(|f| view::draw(f, &mut app)).unwrap();
    let screen_filtered = buffer_text(&med);
    let (det_y_filtered, _) = find_text_pos(&screen_filtered, "Details").expect("Details pane");
    assert_eq!(
        det_y_one, det_y_filtered,
        "Details pane must not jump when session count drops to 0 or error+filter are active"
    );
    assert!(
        screen_filtered.contains("/ zz_"),
        "Inline filter input must not be masked by action_error"
    );
    assert!(screen_filtered.contains("Copy failed: clipboard unavailable"));
    assert!(app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)));

    // 3. Pressing 'b' hides the sidebar, moves focus off Projects, and expands Sessions | Details side-by-side
    app.focus = PaneFocus::Projects;
    assert!(app.handle_key(KeyEvent::new(KeyCode::Char('b'), KeyModifiers::NONE)));
    assert!(app.sidebar_collapsed);
    assert_eq!(app.focus, PaneFocus::List);
    med.draw(|f| view::draw(f, &mut app)).unwrap();
    let screen_collapsed = buffer_text(&med);
    let (c_sess_y, c_sess_x) =
        find_text_pos(&screen_collapsed, "Sessions · All").expect("Sessions pane");
    let (c_det_y, c_det_x) = find_text_pos(&screen_collapsed, "Details").expect("Details pane");
    assert_eq!(
        c_sess_y, c_det_y,
        "Collapsing sidebar at 120 cols enables side-by-side panes"
    );
    assert!(c_sess_x < c_det_x);
}

#[test]
fn aligned_session_columns_stateful_scroll_rich_details_and_unified_modals() {
    let mut app = sample_app();

    // Add a blocked session plus multi-line note so we verify column alignment, waiting/ungranted scope tags,
    // and word-wrapped details with preserved newlines.
    let state_a = "/repos/alpha/.agent-coordination".to_string();
    let cache_entry = app.project_cache.get_mut(&state_a).unwrap();
    cache_entry.sessions[0]["note"] =
        json!("First paragraph line\nSecond paragraph with middleware");
    cache_entry.sessions.push(json!({
        "session_id": "20261127T120500-55667788",
        "agent": "claude",
        "agent_session_id": "conv-2",
        "task": "Blocked database migration",
        "status": "blocked",
        "write_scopes": ["src/db"],
        "held_scopes": [],
        "worktree": "/repos/alpha",
        "branch": "feat/db",
        "started_at": "2026-11-27T12:00:00+00:00",
        "updated_at": "2026-11-27T12:05:00+00:00",
        "heartbeat_at": "2026-11-27T12:05:00+00:00",
        "lease_expires_at": "2026-11-27T14:05:00+00:00",
        "note": "",
        "blocked_by": ["20261127T120000-11223344"],
        "expired": false,
        "project": "alpha",
        "repo_root": "/repos/alpha",
        "state_dir": state_a,
    }));
    // Also add 12 extra sessions to verify stateful scroll lookahead
    for i in 0..12 {
        cache_entry.sessions.push(json!({
            "session_id": format!("20261127T1210{i:02}-aaaa{i:04}"),
            "agent": "pi",
            "task": format!("Background worker {i}"),
            "status": "working",
            "write_scopes": ["src/bg"],
            "held_scopes": ["src/bg"],
            "worktree": "/repos/alpha",
            "branch": "main",
            "started_at": "2026-11-27T12:10:00+00:00",
            "heartbeat_at": "2026-11-27T12:10:00+00:00",
            "lease_expires_at": "2026-11-27T14:10:00+00:00",
            "expired": false,
            "project": "alpha",
            "repo_root": "/repos/alpha",
            "state_dir": "/repos/alpha/.agent-coordination",
        }));
    }
    cache_entry.history[0]["write_scopes"] = json!(["src/rate_limit", "src/unused"]);
    cache_entry.history[0]["held_scopes"] = json!(["src/rate_limit"]);
    cache_entry.corrupt.push(CorruptEntry {
        location: Some("history".to_string()),
        file: "2026-11-27/bad.json".to_string(),
        error: "unexpected EOF".to_string(),
        project: Some("alpha".to_string()),
        repo_root: Some("/repos/alpha".to_string()),
        state_dir: Some("/repos/alpha/.agent-coordination".to_string()),
    });
    app.apply_cached_view();
    app.select(0);

    let mut term = Terminal::new(TestBackend::new(120, 32)).unwrap();
    term.draw(|f| view::draw(f, &mut app)).unwrap();
    let screen = buffer_text(&term);

    // 1. Blocked and working tasks align to the exact same start column
    let (_, blocked_col) =
        find_text_pos(&screen, "Blocked database migration").expect("blocked task");
    let (_, working_col) =
        find_text_pos(&screen, "Refactor authentication middleware").expect("working task");
    assert_eq!(
        blocked_col, working_col,
        "Status column must have fixed width so task titles align vertically"
    );

    // 2. Details shows status summary, scope waiting tag, preserves newlines in notes,
    //    and lays out Workspace & Timing side-by-side with Session Metadata on wide details
    app.select(1); // select the working session with note & waiting scope
    term.draw(|f| view::draw(f, &mut app)).unwrap();
    let det_screen = buffer_text(&term);
    assert!(det_screen.contains("token.rs (waiting)"));
    assert!(det_screen.contains("First paragraph line"));
    assert!(det_screen.contains("Second paragraph with middleware"));
    let (ws_y, ws_x) = find_text_pos(&det_screen, "Workspace & Timing").expect("workspace heading");
    let (meta_y, meta_x) =
        find_text_pos(&det_screen, "Session Metadata").expect("metadata heading");
    assert_eq!(
        ws_y, meta_y,
        "Wide Details should render Workspace & Metadata side-by-side"
    );
    assert!(ws_x < meta_x);
    let (_, wt_val_col) = find_text_pos(&det_screen, "/repos/alpha").expect("worktree value");
    let (_, br_col) = find_text_pos(&det_screen, "Branch:    main").expect("branch field");
    let (_, hb_col) = find_text_pos(&det_screen, "Heartbeat: ").expect("heartbeat field");
    assert_eq!(br_col, hb_col);
    assert_eq!(wt_val_col, hb_col + 11);

    // History Details tags ungranted scopes distinctly from previously held scopes
    assert!(app.handle_key(KeyEvent::new(KeyCode::Char('l'), KeyModifiers::NONE)));
    term.draw(|f| view::draw(f, &mut app)).unwrap();
    let hist_screen = buffer_text(&term);
    assert!(hist_screen.contains("unused (ungranted)"));
    assert!(app.handle_key(KeyEvent::new(KeyCode::Char('h'), KeyModifiers::NONE)));

    // 3. Stateful scroll preserves offset when stepping up within the visible viewport
    for _ in 0..10 {
        app.handle_key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE));
        term.draw(|f| view::draw(f, &mut app)).unwrap();
    }
    let scroll_after_down = app.list_scroll;
    assert!(scroll_after_down > 0);
    app.handle_key(KeyEvent::new(KeyCode::Char('k'), KeyModifiers::NONE));
    term.draw(|f| view::draw(f, &mut app)).unwrap();
    assert_eq!(
        app.list_scroll, scroll_after_down,
        "Moving up by 1 within the viewport should not immediately scroll the list"
    );

    // 4. English two-column Help fits all entries without truncating "History filter / load all"
    assert!(app.handle_key(KeyEvent::new(KeyCode::Char('?'), KeyModifiers::NONE)));
    term.draw(|f| view::draw(f, &mut app)).unwrap();
    let help_screen = buffer_text(&term);
    assert!(help_screen.contains("History filter / load all"));
    assert!(help_screen.contains("Toggle project sidebar"));
    assert!(app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)));

    // 5. All modals overlay dimmed background (header COORD stays rendered behind the modal)
    //    and Corrupt modal supports mouse click selection
    assert!(app.handle_key(KeyEvent::new(KeyCode::Char('!'), KeyModifiers::NONE)));
    term.draw(|f| view::draw(f, &mut app)).unwrap();
    let corrupt_screen = buffer_text(&term);
    assert!(corrupt_screen.contains("COORD"));
    assert!(corrupt_screen.contains("Corrupt Ledger Records (2)"));
    let second_corrupt = app
        .mouse_regions
        .iter()
        .find(|r| matches!(r.action, MouseAction::SelectCorrupt(1)))
        .expect("corrupt modal mouse region for second item")
        .clone();
    assert!(app.handle_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: second_corrupt.x,
        row: second_corrupt.y,
        modifiers: KeyModifiers::NONE,
    }));
    assert_eq!(app.corrupt_selected, 1);
    assert!(app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)));

    // 6. Narrow projects strip shows +N overflow when many projects do not fit
    for i in 0..8 {
        app.projects.push(ProjectSummary {
            name: format!("long-project-name-{i}"),
            repo_root: format!("/repos/long-project-name-{i}"),
            state_dir: format!("/repos/long-project-name-{i}/.agent-coordination"),
            pinned: false,
            last_seen_at: String::new(),
            sources: vec!["scan".to_string()],
            exists: true,
            active_count: 0,
            working_count: 0,
            blocked_count: 0,
            expired_count: 0,
            active_corrupt_count: 0,
            history_corrupt_count: 0,
            history_total: Some(0),
            residual_worktree_count: 0,
            error: String::new(),
            is_current: None,
        });
    }
    let mut narrow = Terminal::new(TestBackend::new(64, 20)).unwrap();
    narrow.draw(|f| view::draw(f, &mut app)).unwrap();
    let narrow_screen = buffer_text(&narrow);
    assert!(narrow_screen.contains("Projects:"));
    assert!(narrow_screen.contains("+"));
}
