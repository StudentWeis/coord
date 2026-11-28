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
