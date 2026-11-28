use crate::registry::ResidualWorktree;
use crate::tui::app::{HistoryFilter, JobKind, PaneFocus};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Lang {
    #[default]
    En,
    Zh,
}

impl Lang {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::Zh => "zh",
        }
    }

    pub fn toggle(self) -> Self {
        match self {
            Self::En => Self::Zh,
            Self::Zh => Self::En,
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        let lower = raw.trim().to_ascii_lowercase();
        let base = lower.split(['.', '@']).next().unwrap_or("");
        if base == "en" || base == "english" || base.starts_with("en-") || base.starts_with("en_") {
            Some(Self::En)
        } else if base == "zh"
            || base == "chinese"
            || base.starts_with("zh-")
            || base.starts_with("zh_")
        {
            Some(Self::Zh)
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LangSetting {
    #[default]
    Auto,
    En,
    Zh,
}

impl LangSetting {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::En => "en",
            Self::Zh => "zh",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.eq_ignore_ascii_case("auto") {
            return Some(Self::Auto);
        }
        Lang::parse(trimmed).map(|lang| match lang {
            Lang::En => Self::En,
            Lang::Zh => Self::Zh,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LangSource {
    CliFlag,
    EnvVar,
    Config,
    SavedPreference,
    SystemLocale,
}

impl LangSource {
    pub fn is_override(self) -> bool {
        matches!(self, Self::CliFlag | Self::EnvVar | Self::Config)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedLang {
    pub lang: Lang,
    pub source: LangSource,
    pub warning: Option<String>,
}

fn locale_to_lang(raw: &str) -> Lang {
    let trimmed = raw.trim();
    let lower = trimmed.to_ascii_lowercase();
    let base = lower.split(['.', '@']).next().unwrap_or("");
    if base == "c" || base == "posix" {
        return Lang::En;
    }
    if base == "zh" || base.starts_with("zh_") || base.starts_with("zh-") {
        Lang::Zh
    } else {
        Lang::En
    }
}

pub fn detect_system_lang_from(
    lc_all: Option<&str>,
    lc_messages: Option<&str>,
    lang: Option<&str>,
    language: Option<&str>,
) -> Lang {
    for raw in [lc_all, lc_messages, lang] {
        if let Some(val) = raw.map(str::trim).filter(|s| !s.is_empty()) {
            return locale_to_lang(val);
        }
    }
    if let Some(list) = language.map(str::trim).filter(|s| !s.is_empty())
        && let Some(first) = list.split(':').find(|item| !item.trim().is_empty())
    {
        return locale_to_lang(first);
    }
    Lang::En
}

pub fn detect_system_lang() -> Lang {
    let lc_all = std::env::var("LC_ALL").ok();
    let lc_messages = std::env::var("LC_MESSAGES").ok();
    let lang = std::env::var("LANG").ok();
    let language = std::env::var("LANGUAGE").ok();
    detect_system_lang_from(
        lc_all.as_deref(),
        lc_messages.as_deref(),
        lang.as_deref(),
        language.as_deref(),
    )
}

pub fn resolve_dashboard_lang_from(
    cli_lang: Option<LangSetting>,
    env_lang: Option<&str>,
    config_lang: Option<LangSetting>,
    pref_lang: Option<Lang>,
    system_lang: Lang,
) -> ResolvedLang {
    if let Some(setting) = cli_lang {
        let lang = match setting {
            LangSetting::Auto => system_lang,
            LangSetting::En => Lang::En,
            LangSetting::Zh => Lang::Zh,
        };
        return ResolvedLang {
            lang,
            source: LangSource::CliFlag,
            warning: None,
        };
    }

    let mut warning = None;
    if let Some(raw) = env_lang.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(setting) = LangSetting::parse(raw) {
            let lang = match setting {
                LangSetting::Auto => system_lang,
                LangSetting::En => Lang::En,
                LangSetting::Zh => Lang::Zh,
            };
            return ResolvedLang {
                lang,
                source: LangSource::EnvVar,
                warning: None,
            };
        }
        warning = Some(format!(
            "ignoring invalid COORD_LANG '{raw}' (expected auto, en, or zh)"
        ));
    }

    match config_lang {
        Some(LangSetting::En) => {
            return ResolvedLang {
                lang: Lang::En,
                source: LangSource::Config,
                warning,
            };
        }
        Some(LangSetting::Zh) => {
            return ResolvedLang {
                lang: Lang::Zh,
                source: LangSource::Config,
                warning,
            };
        }
        Some(LangSetting::Auto) | None => {}
    }

    if let Some(lang) = pref_lang {
        return ResolvedLang {
            lang,
            source: LangSource::SavedPreference,
            warning,
        };
    }

    ResolvedLang {
        lang: system_lang,
        source: LangSource::SystemLocale,
        warning,
    }
}

pub fn resolve_dashboard_lang(
    cli_lang: Option<LangSetting>,
    config_lang: Option<LangSetting>,
    pref_lang: Option<Lang>,
) -> ResolvedLang {
    let env_lang = std::env::var("COORD_LANG").ok();
    resolve_dashboard_lang_from(
        cli_lang,
        env_lang.as_deref(),
        config_lang,
        pref_lang,
        detect_system_lang(),
    )
}

// --- TUI Localization Helpers ---

pub fn busy_text(kind: JobKind, lang: Lang) -> &'static str {
    match (lang, kind) {
        (Lang::En, JobKind::Refresh) => "Refreshing",
        (Lang::En, JobKind::Copy) => "Copying",
        (Lang::En, JobKind::Finish) => "Stopping",
        (Lang::En, JobKind::Quarantine) => "Quarantining",
        (Lang::En, JobKind::ReclaimWorktrees) => "Reclaiming",
        (Lang::En, JobKind::TerminalOpen) => "Opening",
        (Lang::Zh, JobKind::Refresh) => "刷新中",
        (Lang::Zh, JobKind::Copy) => "复制中",
        (Lang::Zh, JobKind::Finish) => "中止中",
        (Lang::Zh, JobKind::Quarantine) => "隔离中",
        (Lang::Zh, JobKind::ReclaimWorktrees) => "回收中",
        (Lang::Zh, JobKind::TerminalOpen) => "打开中",
    }
}

pub fn all_projects_label(lang: Lang) -> &'static str {
    match lang {
        Lang::En => "All",
        Lang::Zh => "全部",
    }
}

pub fn min_size_title(lang: Lang) -> &'static str {
    match lang {
        Lang::En => "COORD: min 40x12 cols/rows",
        Lang::Zh => "COORD：最小需要 40x12 行列",
    }
}

pub fn min_size_hint(lang: Lang) -> &'static str {
    match lang {
        Lang::En => "Resize window; q to quit",
        Lang::Zh => "请调大窗口；按 q 退出",
    }
}

pub fn header_brand(show_version: bool) -> String {
    if show_version {
        format!(" COORD v{VERSION} ·")
    } else {
        " COORD ·".to_string()
    }
}

pub fn header_active_tab(count: usize, selected: bool, lang: Lang) -> String {
    match (lang, selected) {
        (Lang::En, true) => format!("[Active {count}]"),
        (Lang::En, false) => format!("Active {count}"),
        (Lang::Zh, true) => format!("[活跃 {count}]"),
        (Lang::Zh, false) => format!("活跃 {count}"),
    }
}

pub fn header_history_badge(loaded: usize, total: Option<usize>, lang: Lang) -> String {
    let label = match lang {
        Lang::En => "History",
        Lang::Zh => "历史",
    };
    match total {
        None => label.to_string(),
        Some(t) if loaded < t => format!("{label} {loaded}/{t}"),
        Some(t) => format!("{label} {t}"),
    }
}

pub fn header_history_filter_tag(filter: HistoryFilter, lang: Lang) -> Option<&'static str> {
    match (lang, filter) {
        (_, HistoryFilter::All) => None,
        (Lang::En, HistoryFilter::Completed) => Some("completed"),
        (Lang::En, HistoryFilter::Unfinished) => Some("unfinished"),
        (Lang::Zh, HistoryFilter::Completed) => Some("已完成"),
        (Lang::Zh, HistoryFilter::Unfinished) => Some("未完成"),
    }
}

pub fn header_worktrees_label(count: usize, lang: Lang) -> String {
    match lang {
        Lang::En => format!("Worktrees {count}"),
        Lang::Zh => format!("工作树 {count}"),
    }
}

pub fn header_updated(updated: &str, lang: Lang) -> String {
    match lang {
        Lang::En => format!("Updated {updated}"),
        Lang::Zh => {
            let val = if updated == "pending" {
                "等待中"
            } else {
                updated
            };
            format!("更新 {val}")
        }
    }
}

pub fn header_help(lang: Lang) -> &'static str {
    match lang {
        Lang::En => "? Help",
        Lang::Zh => "? 帮助",
    }
}

pub fn header_quit(lang: Lang) -> &'static str {
    match lang {
        Lang::En => "q Quit",
        Lang::Zh => "q 退出",
    }
}

pub fn pane_projects_title(lang: Lang) -> &'static str {
    match lang {
        Lang::En => "Projects",
        Lang::Zh => "项目",
    }
}

pub fn pane_projects_hint(lang: Lang) -> &'static str {
    match lang {
        Lang::En => "[/] step · p search",
        Lang::Zh => "[/] 切换 · p 搜索",
    }
}

pub fn narrow_projects_prefix(lang: Lang) -> &'static str {
    match lang {
        Lang::En => "Projects: ",
        Lang::Zh => "项目：",
    }
}

pub fn narrow_projects_switch(lang: Lang) -> &'static str {
    match lang {
        Lang::En => "p Switch",
        Lang::Zh => "p 切换",
    }
}

pub fn pane_sessions_title(global_mode: bool, project_name: Option<&str>, lang: Lang) -> String {
    let base = match lang {
        Lang::En => "Sessions",
        Lang::Zh => "会话",
    };
    if global_mode {
        match project_name {
            Some(name) => format!("{base} · {name}"),
            None => format!("{base} · {}", all_projects_label(lang)),
        }
    } else {
        base.to_string()
    }
}

pub fn pane_sessions_hint(history_view: bool, lang: Lang) -> &'static str {
    match (lang, history_view) {
        (Lang::En, true) => "↑↓ select · / search · f filter",
        (Lang::En, false) => "↑↓ select · Tab detail",
        (Lang::Zh, true) => "↑↓ 选择 · / 搜索 · f 筛选",
        (Lang::Zh, false) => "↑↓ 选择 · Tab 详情",
    }
}

pub fn pane_details_title(lang: Lang) -> &'static str {
    match lang {
        Lang::En => "Details",
        Lang::Zh => "详情",
    }
}

pub fn pane_details_hint(terminal_available: bool, lang: Lang) -> &'static str {
    match (lang, terminal_available) {
        (Lang::En, true) => "↑↓ scroll · o/g open · c copy · Tab pane",
        (Lang::En, false) => "↑↓ scroll · c copy resume cmd · Tab pane",
        (Lang::Zh, true) => "↑↓ 滚动 · o/g 打开 · c 复制 · Tab 窗格",
        (Lang::Zh, false) => "↑↓ 滚动 · c 复制恢复命令 · Tab 窗格",
    }
}

pub fn footer_hints(
    focus: PaneFocus,
    global_mode: bool,
    sidebar_visible: bool,
    history_view: bool,
    terminal_available: bool,
    lang: Lang,
) -> &'static str {
    match (lang, focus) {
        (Lang::En, PaneFocus::Projects) => {
            "↑↓ project · Enter sessions · p search · b hide sidebar · ? help"
        }
        (Lang::Zh, PaneFocus::Projects) => "↑↓ 选项目 · Enter 进会话 · p 搜索 · b 隐藏栏 · ? 帮助",
        (Lang::En, PaneFocus::Detail) if terminal_available => {
            "↑↓/PgUpDn scroll · o/g open · c copy · Tab pane"
        }
        (Lang::En, PaneFocus::Detail) => "↑↓/PgUpDn scroll · c copy resume cmd · Tab pane",
        (Lang::Zh, PaneFocus::Detail) if terminal_available => {
            "↑↓/PgUpDn 滚动 · o/g 打开 · c 复制 · Tab 窗格"
        }
        (Lang::Zh, PaneFocus::Detail) => "↑↓/PgUpDn 滚动 · c 复制恢复命令 · Tab 窗格",
        (Lang::En, PaneFocus::List) if history_view && global_mode && sidebar_visible => {
            "↑↓ select · / search · f filter · a all · c copy · b sidebar · Tab detail"
        }
        (Lang::En, PaneFocus::List) if history_view && global_mode => {
            "↑↓ select · / search · f filter · p project · b sidebar · Tab detail"
        }
        (Lang::En, PaneFocus::List) if history_view => {
            "↑↓ select · / search · f filter · a all · c copy · Tab detail"
        }
        (Lang::En, PaneFocus::List) if global_mode && terminal_available => {
            "↑↓ select · / search · o/g open · c copy · x abandon · b sidebar · Tab detail"
        }
        (Lang::En, PaneFocus::List) if global_mode => {
            "↑↓ select · / search · c copy · x abandon · b sidebar · Tab detail"
        }
        (Lang::En, PaneFocus::List) if terminal_available => {
            "↑↓ select · / search · o/g open · c copy · x abandon · Tab detail"
        }
        (Lang::En, PaneFocus::List) => "↑↓ select · / search · c copy · x abandon · Tab detail",
        (Lang::Zh, PaneFocus::List) if history_view && global_mode && sidebar_visible => {
            "↑↓ 选择 · / 搜索 · f 筛选 · a 全部 · c 复制 · b 项目栏 · Tab 详情"
        }
        (Lang::Zh, PaneFocus::List) if history_view && global_mode => {
            "↑↓ 选择 · / 搜索 · f 筛选 · p 项目 · b 项目栏 · Tab 详情"
        }
        (Lang::Zh, PaneFocus::List) if history_view => {
            "↑↓ 选择 · / 搜索 · f 筛选 · a 全部 · c 复制 · Tab 详情"
        }
        (Lang::Zh, PaneFocus::List) if global_mode && terminal_available => {
            "↑↓ 选择 · / 搜索 · o/g 打开 · c 复制 · x 放弃 · b 项目栏 · Tab 详情"
        }
        (Lang::Zh, PaneFocus::List) if global_mode => {
            "↑↓ 选择 · / 搜索 · c 复制 · x 放弃 · b 项目栏 · Tab 详情"
        }
        (Lang::Zh, PaneFocus::List) if terminal_available => {
            "↑↓ 选择 · / 搜索 · o/g 打开 · c 复制 · x 放弃 · Tab 详情"
        }
        (Lang::Zh, PaneFocus::List) => "↑↓ 选择 · / 搜索 · c 复制 · x 放弃 · Tab 详情",
    }
}

pub fn filter_bar_hint(editing: bool, shown: usize, total: usize, lang: Lang) -> String {
    match (lang, editing) {
        (Lang::En, true) => format!("{shown}/{total} · Enter confirm · Esc clear"),
        (Lang::En, false) => format!("{shown}/{total} · / edit · Esc clear"),
        (Lang::Zh, true) => format!("{shown}/{total} · Enter 确认 · Esc 清除"),
        (Lang::Zh, false) => format!("{shown}/{total} · / 编辑 · Esc 清除"),
    }
}

pub fn msg_sidebar_toggled(collapsed: bool, lang: Lang) -> &'static str {
    match (lang, collapsed) {
        (Lang::En, true) => "Projects sidebar hidden (press b to show)",
        (Lang::En, false) => "Projects sidebar shown",
        (Lang::Zh, true) => "已隐藏项目栏（按 b 恢复）",
        (Lang::Zh, false) => "已显示项目栏",
    }
}

pub fn status_badge_text(status: &str, expired: bool, lang: Lang) -> String {
    if expired {
        return match lang {
            Lang::En => "expired".to_string(),
            Lang::Zh => "已过期".to_string(),
        };
    }
    match (lang, status) {
        (Lang::En, s) => s.to_string(),
        (Lang::Zh, "working") => "进行中".to_string(),
        (Lang::Zh, "blocked") => "阻塞".to_string(),
        (Lang::Zh, "completed") => "已完成".to_string(),
        (Lang::Zh, "abandoned") => "已放弃".to_string(),
        (Lang::Zh, "superseded") => "已替代".to_string(),
        (Lang::Zh, s) => s.to_string(),
    }
}

pub fn unknown_agent(lang: Lang) -> &'static str {
    match lang {
        Lang::En => "unknown",
        Lang::Zh => "未知",
    }
}

pub fn workspace_state_label(state: &str, lang: Lang) -> String {
    match (lang, state) {
        (Lang::Zh, "creating") => "创建中".to_string(),
        (Lang::Zh, "ready" | "active") => "就绪".to_string(),
        (Lang::Zh, "integrating") => "合并中".to_string(),
        (Lang::Zh, "integrated") => "已合并".to_string(),
        (Lang::Zh, "abandoned") => "已放弃".to_string(),
        (Lang::Zh, "superseded") => "已替代".to_string(),
        (_, other) => other.to_string(),
    }
}

pub fn worktree_status_label(wt: &ResidualWorktree, lang: Lang) -> String {
    match lang {
        Lang::En => wt.status_label.clone(),
        Lang::Zh => match wt.status.as_str() {
            "reclaimable" => "可回收".to_string(),
            "dirty" => "有未提交改动".to_string(),
            "unmerged" => "有未合并提交".to_string(),
            "orphan" => {
                if wt.status_label == "No history record" {
                    "无历史记录".to_string()
                } else {
                    "孤立目录".to_string()
                }
            }
            _ => wt.status_label.clone(),
        },
    }
}

pub fn empty_sessions_text(
    loaded: bool,
    has_error: bool,
    filtered: bool,
    lang: Lang,
) -> &'static str {
    match lang {
        Lang::En => {
            if !loaded && has_error {
                " Initial read failed; press r to retry"
            } else if !loaded {
                " Reading coordination ledger…"
            } else if filtered {
                " No matching sessions"
            } else {
                " No sessions"
            }
        }
        Lang::Zh => {
            if !loaded && has_error {
                " 首次读取失败；按 r 重试"
            } else if !loaded {
                " 正在读取协调账本…"
            } else if filtered {
                " 没有匹配的会话"
            } else {
                " 暂无会话"
            }
        }
    }
}

pub fn empty_details_text(loaded: bool, has_error: bool, lang: Lang) -> &'static str {
    match lang {
        Lang::En => {
            if !loaded && has_error {
                "Initial read failed; press r to retry"
            } else if !loaded {
                "Reading coordination ledger…"
            } else {
                "No session details"
            }
        }
        Lang::Zh => {
            if !loaded && has_error {
                "首次读取失败；按 r 重试"
            } else if !loaded {
                "正在读取协调账本…"
            } else {
                "暂无会话详情"
            }
        }
    }
}

pub fn scope_entire_repo(lang: Lang) -> &'static str {
    match lang {
        Lang::En => " (entire repository)",
        Lang::Zh => "（整个仓库）",
    }
}

pub fn scope_marker(lang: Lang) -> &'static str {
    match lang {
        Lang::En => " [scope]",
        Lang::Zh => " [范围]",
    }
}

pub fn scope_waiting_tag(lang: Lang) -> &'static str {
    match lang {
        Lang::En => " (waiting)",
        Lang::Zh => "（等待中）",
    }
}

pub fn scope_ungranted_tag(lang: Lang) -> &'static str {
    match lang {
        Lang::En => " (ungranted)",
        Lang::Zh => "（未授予）",
    }
}

pub fn detail_managed_badge(lang: Lang) -> &'static str {
    match lang {
        Lang::En => "[managed]",
        Lang::Zh => "[托管工作树]",
    }
}

pub fn detail_heading_blocked_by(lang: Lang) -> &'static str {
    match lang {
        Lang::En => "Blocked By",
        Lang::Zh => "阻塞来源",
    }
}

pub fn detail_waiting_on(task_name: &str, short_id: &str, lang: Lang) -> String {
    match lang {
        Lang::En => format!("Waiting on {task_name} ({short_id})"),
        Lang::Zh => format!("等待 {task_name} ({short_id})"),
    }
}

pub fn detail_heading_note(lang: Lang) -> &'static str {
    match lang {
        Lang::En => "Latest Note",
        Lang::Zh => "最新备注",
    }
}

pub fn detail_heading_summary(lang: Lang) -> &'static str {
    match lang {
        Lang::En => "Result Summary",
        Lang::Zh => "结果摘要",
    }
}

pub fn detail_heading_scopes(lang: Lang) -> &'static str {
    match lang {
        Lang::En => "Write Scopes",
        Lang::Zh => "写入范围",
    }
}

pub fn detail_none(lang: Lang) -> &'static str {
    match lang {
        Lang::En => "(none)",
        Lang::Zh => "（无）",
    }
}

pub fn detail_heading_workspace(lang: Lang) -> &'static str {
    match lang {
        Lang::En => "Workspace & Timing",
        Lang::Zh => "工作区与时间",
    }
}

pub fn detail_heading_metadata(lang: Lang) -> &'static str {
    match lang {
        Lang::En => "Session Metadata",
        Lang::Zh => "会话信息",
    }
}

pub fn detail_key_project(lang: Lang) -> &'static str {
    match lang {
        Lang::En => "Project:   ",
        Lang::Zh => "项目：    ",
    }
}

pub fn detail_key_worktree(lang: Lang) -> &'static str {
    match lang {
        Lang::En => "Worktree:  ",
        Lang::Zh => "工作树：  ",
    }
}

pub fn detail_key_branch(lang: Lang) -> &'static str {
    match lang {
        Lang::En => "Branch:    ",
        Lang::Zh => "分支：    ",
    }
}

pub fn detail_key_managed(lang: Lang) -> &'static str {
    match lang {
        Lang::En => "Managed:   ",
        Lang::Zh => "托管：    ",
    }
}

pub fn detail_key_merged(lang: Lang) -> &'static str {
    match lang {
        Lang::En => "Merged:    ",
        Lang::Zh => "合并提交：",
    }
}

pub fn detail_key_leftover(lang: Lang) -> &'static str {
    match lang {
        Lang::En => "Leftover:  ",
        Lang::Zh => "残留：    ",
    }
}

pub fn detail_key_resumed(lang: Lang) -> &'static str {
    match lang {
        Lang::En => "Resumed:   ",
        Lang::Zh => "续接自：  ",
    }
}

pub fn detail_key_heartbeat(lang: Lang) -> &'static str {
    match lang {
        Lang::En => "Heartbeat: ",
        Lang::Zh => "心跳：    ",
    }
}

pub fn detail_key_lease(lang: Lang) -> &'static str {
    match lang {
        Lang::En => "Lease:     ",
        Lang::Zh => "租约：    ",
    }
}

pub fn detail_key_session(lang: Lang) -> &'static str {
    match lang {
        Lang::En => "Session:   ",
        Lang::Zh => "会话 ID： ",
    }
}

pub fn detail_key_agent(lang: Lang) -> &'static str {
    match lang {
        Lang::En => "Agent:     ",
        Lang::Zh => "Agent：   ",
    }
}

pub fn detail_key_started(lang: Lang) -> &'static str {
    match lang {
        Lang::En => "Started:   ",
        Lang::Zh => "开始时间：",
    }
}

pub fn detail_key_finished(lang: Lang) -> &'static str {
    match lang {
        Lang::En => "Finished:  ",
        Lang::Zh => "结束时间：",
    }
}

pub fn detail_val_managed(state: &str, target_branch: &str, target_wt: &str, lang: Lang) -> String {
    let st = workspace_state_label(state, lang);
    format!("{st} → {target_branch} ({target_wt})")
}

pub fn detail_val_leftover(wt: &ResidualWorktree, lang: Lang) -> String {
    let lbl = worktree_status_label(wt, lang);
    match lang {
        Lang::En => format!("{lbl} (press w to inspect)"),
        Lang::Zh => format!("{lbl}（按 w 查看）"),
    }
}

pub fn detail_val_heartbeat(rel: &str, local_ts: &str, lang: Lang) -> String {
    match lang {
        Lang::En => format!("{rel} ({local_ts})"),
        Lang::Zh => format!("{rel}（{local_ts}）"),
    }
}

pub fn detail_val_lease(rel: &str, local_ts: &str, lang: Lang) -> String {
    match lang {
        Lang::En => format!("{rel} (until {local_ts})"),
        Lang::Zh => format!("{rel}（至 {local_ts}）"),
    }
}

pub fn detail_field_project(val: &str, lang: Lang) -> String {
    format!("{}{val}", detail_key_project(lang))
}

pub fn detail_field_worktree(val: &str, lang: Lang) -> String {
    format!("{}{val}", detail_key_worktree(lang))
}

pub fn detail_field_branch(val: &str, lang: Lang) -> String {
    format!("{}{val}", detail_key_branch(lang))
}

pub fn detail_field_managed(
    state: &str,
    target_branch: &str,
    target_wt: &str,
    lang: Lang,
) -> String {
    format!(
        "{}{}",
        detail_key_managed(lang),
        detail_val_managed(state, target_branch, target_wt, lang)
    )
}

pub fn detail_field_merged(val: &str, lang: Lang) -> String {
    format!("{}{val}", detail_key_merged(lang))
}

pub fn detail_field_leftover(wt: &ResidualWorktree, lang: Lang) -> String {
    format!(
        "{}{}",
        detail_key_leftover(lang),
        detail_val_leftover(wt, lang)
    )
}

pub fn detail_field_resumed(val: &str, lang: Lang) -> String {
    format!("{}{val}", detail_key_resumed(lang))
}

pub fn detail_field_heartbeat(rel: &str, raw: &str, lang: Lang) -> String {
    format!(
        "{}{}",
        detail_key_heartbeat(lang),
        detail_val_heartbeat(rel, raw, lang)
    )
}

pub fn detail_field_lease(rel: &str, raw: &str, lang: Lang) -> String {
    format!(
        "{}{}",
        detail_key_lease(lang),
        detail_val_lease(rel, raw, lang)
    )
}

pub fn detail_field_session(val: &str, lang: Lang) -> String {
    format!("{}{val}", detail_key_session(lang))
}

pub fn detail_field_agent(agent: &str, native: &str, lang: Lang) -> String {
    format!("{}{agent} / {native}", detail_key_agent(lang))
}

pub fn detail_field_started(val: &str, lang: Lang) -> String {
    format!("{}{val}", detail_key_started(lang))
}

pub fn detail_field_finished(val: &str, lang: Lang) -> String {
    format!("{}{val}", detail_key_finished(lang))
}

// --- Banners & Notices ---

pub fn notice_refresh_error(updated: &str, err: &str, lang: Lang) -> String {
    match lang {
        Lang::En => format!("Refresh error · showing {updated} snapshot | {err}"),
        Lang::Zh => format!("刷新出错 · 显示 {updated} 快照 | {err}"),
    }
}

pub fn notice_initial_load_failed(err: &str, lang: Lang) -> String {
    match lang {
        Lang::En => format!("Initial load failed | {err}"),
        Lang::Zh => format!("首次加载失败 | {err}"),
    }
}

pub fn notice_corrupt_active(count: usize, file: &str, lang: Lang) -> String {
    match lang {
        Lang::En => {
            format!("Corrupt active ledger ({count}): {file} (press ! to inspect/quarantine)")
        }
        Lang::Zh => format!("活跃账本损坏（{count}）：{file}（按 ! 查看/隔离）"),
    }
}

pub fn notice_corrupt_history(count: usize, file: &str, lang: Lang) -> String {
    match lang {
        Lang::En => {
            format!("Corrupt history ledger ({count}): {file} (press ! to inspect/quarantine/mute)")
        }
        Lang::Zh => format!("历史账本损坏（{count}）：{file}（按 ! 查看/隔离/静默）"),
    }
}

pub fn notice_filter_editing(text: &str, lang: Lang) -> String {
    match lang {
        Lang::En => format!("Filter: {text}_  (Enter confirm · Esc clear)"),
        Lang::Zh => format!("筛选：{text}_  （Enter 确认 · Esc 清除）"),
    }
}

pub fn notice_filter_active(text: &str, lang: Lang) -> String {
    match lang {
        Lang::En => format!("Filter: {text}  (/ edit · Esc clear)"),
        Lang::Zh => format!("筛选：{text}  （/ 编辑 · Esc 清除）"),
    }
}

// --- Modals ---

pub fn stop_modal_title(lang: Lang) -> &'static str {
    match lang {
        Lang::En => "Abandon Active Lease?",
        Lang::Zh => "放弃活跃租约？",
    }
}

pub fn stop_modal_project(proj: &str, lang: Lang) -> String {
    match lang {
        Lang::En => format!("Project: {proj}"),
        Lang::Zh => format!("项目：{proj}"),
    }
}

pub fn stop_modal_desc_1(lang: Lang) -> &'static str {
    match lang {
        Lang::En => "Releases coordination scopes and archives as abandoned.",
        Lang::Zh => "释放协调范围并将该会话归档为已放弃。",
    }
}

pub fn stop_modal_desc_2(lang: Lang) -> &'static str {
    match lang {
        Lang::En => "Does NOT terminate agent processes or delete worktrees/files.",
        Lang::Zh => "不会终止 Agent 进程，也不会删除工作树或文件。",
    }
}

pub fn stop_modal_keys(lang: Lang) -> &'static str {
    match lang {
        Lang::En => "Tab / ←→ choose · Enter confirm · y abandon · Esc cancel",
        Lang::Zh => "Tab / ←→ 选择 · Enter 确认 · y 放弃 · Esc 取消",
    }
}

pub fn stop_modal_cancel_btn(selected_confirm: bool, lang: Lang) -> &'static str {
    match (lang, selected_confirm) {
        (Lang::En, true) => " Cancel ",
        (Lang::En, false) => "[Cancel]",
        (Lang::Zh, true) => " 取消 ",
        (Lang::Zh, false) => "[取消]",
    }
}

pub fn stop_modal_confirm_btn(selected_confirm: bool, lang: Lang) -> &'static str {
    match (lang, selected_confirm) {
        (Lang::En, true) => "[Abandon]",
        (Lang::En, false) => " Abandon ",
        (Lang::Zh, true) => "[放弃]",
        (Lang::Zh, false) => " 放弃 ",
    }
}

pub fn picker_modal_title(lang: Lang) -> &'static str {
    match lang {
        Lang::En => "Switch Project",
        Lang::Zh => "切换项目",
    }
}

pub fn picker_search_line(query: &str, lang: Lang) -> String {
    match lang {
        Lang::En => format!("Search: {query}_"),
        Lang::Zh => format!("搜索：{query}_"),
    }
}

pub fn picker_projects_count(count: usize, lang: Lang) -> String {
    match lang {
        Lang::En => format!("  ({count} projects)"),
        Lang::Zh => format!("  （共 {count} 个项目）"),
    }
}

pub fn picker_empty(lang: Lang) -> &'static str {
    match lang {
        Lang::En => "No matching projects",
        Lang::Zh => "没有匹配的项目",
    }
}

pub fn picker_footer(lang: Lang) -> &'static str {
    match lang {
        Lang::En => "Type to filter · ↑↓ select · Enter switch · Esc close",
        Lang::Zh => "输入筛选 · ↑↓ 选择 · Enter 切换 · Esc 关闭",
    }
}

pub fn worktrees_modal_title(count: usize, lang: Lang) -> String {
    match lang {
        Lang::En => format!("Residual Worktrees ({count})"),
        Lang::Zh => format!("残留工作树（{count}）"),
    }
}

pub fn worktrees_confirm_all_label(count: usize, lang: Lang) -> String {
    match lang {
        Lang::En => format!("all {count} reclaimable worktree(s)"),
        Lang::Zh => format!("全部 {count} 个可回收工作树"),
    }
}

pub fn worktrees_confirm_prompt(label: &str, lang: Lang) -> String {
    match lang {
        Lang::En => format!(
            "Reclaim {label} (non-forced git worktree remove + branch -d)? y/Enter confirm · n/Esc cancel"
        ),
        Lang::Zh => format!(
            "回收 {label}（非强制 git worktree remove + branch -d）？y/Enter 确认 · n/Esc 取消"
        ),
    }
}

pub fn worktrees_safety_note(lang: Lang) -> &'static str {
    match lang {
        Lang::En => "Safety: x/X reclaims merged clean worktrees only (never --force or -D)",
        Lang::Zh => "安全提示：x/X 仅回收已合并且干净的工作树（绝不使用 --force 或 -D）",
    }
}

pub fn worktrees_footer(lang: Lang) -> &'static str {
    match lang {
        Lang::En => {
            "↑↓ select · x reclaim · X reclaim all · c copy cmd · o open shell · r refresh · Esc back"
        }
        Lang::Zh => "↑↓ 选择 · x 回收 · X 全部回收 · c 复制命令 · o 打开终端 · r 刷新 · Esc 返回",
    }
}

pub fn corrupt_modal_title(count: usize, lang: Lang) -> String {
    match lang {
        Lang::En => format!("Corrupt Ledger Records ({count})"),
        Lang::Zh => format!("损坏的账本记录（{count}）"),
    }
}

pub fn corrupt_loc_badge(is_history: bool, lang: Lang) -> &'static str {
    match (lang, is_history) {
        (Lang::En, true) => "[history]",
        (Lang::En, false) => "[active] ",
        (Lang::Zh, true) => "[历史]",
        (Lang::Zh, false) => "[活跃]",
    }
}

pub fn corrupt_muted_tag(lang: Lang) -> &'static str {
    match lang {
        Lang::En => " (muted)",
        Lang::Zh => "（已静默）",
    }
}

pub fn corrupt_confirm_all_label(count: usize, lang: Lang) -> String {
    match lang {
        Lang::En => format!("all {count} record(s)"),
        Lang::Zh => format!("全部 {count} 条记录"),
    }
}

pub fn corrupt_confirm_prompt(label: &str, lang: Lang) -> String {
    match lang {
        Lang::En => {
            format!("Move {label} to corrupt/? (preserves original file) y confirm · n/Esc cancel")
        }
        Lang::Zh => {
            format!("将 {label} 移至 corrupt/？（保留原文件）y 确认 · n/Esc 取消")
        }
    }
}

pub fn corrupt_info_note(lang: Lang) -> &'static str {
    match lang {
        Lang::En => {
            "Quarantined files move to .agent-coordination/corrupt/ with .meta.json diagnostics"
        }
        Lang::Zh => "隔离文件会移至 .agent-coordination/corrupt/ 并附带 .meta.json 诊断信息",
    }
}

pub fn corrupt_footer(lang: Lang) -> &'static str {
    match lang {
        Lang::En => {
            "↑↓ select · i mute/unmute · I mute history · x quarantine · X quarantine all · Esc back"
        }
        Lang::Zh => "↑↓ 选择 · i 静默/取消 · I 静默历史 · x 隔离 · X 全部隔离 · Esc 返回",
    }
}

// --- Help Overlay ---

#[derive(Debug, Clone)]
pub struct HelpEntry {
    pub key: &'static str,
    pub desc: &'static str,
    pub badge: Option<&'static str>,
    pub badge_active: bool,
    pub click_key: Option<char>,
}

#[derive(Debug, Clone)]
pub struct HelpSection {
    pub title: &'static str,
    pub entries: Vec<HelpEntry>,
}

pub fn help_modal_title(lang: Lang) -> String {
    match lang {
        Lang::En => format!("Help · coord v{VERSION}"),
        Lang::Zh => format!("帮助 · coord v{VERSION}"),
    }
}

pub fn help_sections(global_mode: bool, motion: bool, lang: Lang) -> (HelpSection, HelpSection) {
    let entry = |key: &'static str, desc: &'static str| HelpEntry {
        key,
        desc,
        badge: None,
        badge_active: false,
        click_key: None,
    };
    let toggle_entry =
        |key: &'static str, desc: &'static str, badge: &'static str, active: bool, ch: char| {
            HelpEntry {
                key,
                desc,
                badge: Some(badge),
                badge_active: active,
                click_key: Some(ch),
            }
        };

    match lang {
        Lang::En => {
            let mut left = vec![
                entry("j / k, ↑ / ↓", "Select / scroll detail"),
                entry("h / l", "Active / History view"),
                entry("Tab / S-Tab", "Cycle pane focus"),
            ];
            if global_mode {
                left.push(entry("[ / ] / 0-9", "Step / jump project"));
                left.push(entry("p", "Fuzzy project picker"));
                left.push(entry("b", "Toggle project sidebar"));
            }
            left.extend([
                entry("/", "Filter by keyword"),
                entry("f / a", "History filter / load all"),
                entry("Home / End", "First / last session"),
                entry("PgUp / PgDn", "Scroll detail 5 lines"),
            ]);
            let right = vec![
                entry("c", "Copy resume command"),
                entry("o / g", "Open shell / resume agent"),
                entry("w", "Residual worktrees"),
                entry("!", "Corrupt ledger records"),
                entry("x", "Abandon active lease"),
                entry("r", "Refresh now"),
                toggle_entry(
                    "m",
                    "Motion",
                    if motion { "[On]" } else { "[Off]" },
                    motion,
                    'm',
                ),
                toggle_entry("L", "Language", "[English]", true, 'L'),
                entry("q / Esc", "Quit / close overlay"),
            ];
            (
                HelpSection {
                    title: if global_mode {
                        "Navigation & Projects"
                    } else {
                        "Navigation"
                    },
                    entries: left,
                },
                HelpSection {
                    title: "Actions & Settings",
                    entries: right,
                },
            )
        }
        Lang::Zh => {
            let mut left = vec![
                entry("j / k, ↑ / ↓", "选择 / 滚动详情"),
                entry("h / l", "切换活跃 / 历史"),
                entry("Tab / S-Tab", "切换焦点窗格"),
            ];
            if global_mode {
                left.push(entry("[ / ] / 0-9", "切换 / 跳转项目"));
                left.push(entry("p", "模糊搜索项目"));
                left.push(entry("b", "折叠 / 展开项目栏"));
            }
            left.extend([
                entry("/", "关键词筛选"),
                entry("f / a", "历史筛选 / 加载全部"),
                entry("Home / End", "首条 / 末条会话"),
                entry("PgUp / PgDn", "详情翻页（5 行）"),
            ]);
            let right = vec![
                entry("c", "复制恢复命令"),
                entry("o / g", "打开终端 / 恢复 Agent"),
                entry("w", "残留工作树"),
                entry("!", "损坏账本记录"),
                entry("x", "放弃活跃租约"),
                entry("r", "立即刷新"),
                toggle_entry(
                    "m",
                    "动画效果",
                    if motion { "[开]" } else { "[关]" },
                    motion,
                    'm',
                ),
                toggle_entry("L", "界面语言", "[中文]", true, 'L'),
                entry("q / Esc", "退出 / 关闭浮层"),
            ];
            (
                HelpSection {
                    title: if global_mode {
                        "导航与项目"
                    } else {
                        "导航"
                    },
                    entries: left,
                },
                HelpSection {
                    title: "操作与设置",
                    entries: right,
                },
            )
        }
    }
}

pub fn help_mouse_note(lang: Lang) -> &'static str {
    match lang {
        Lang::En => "Mouse: click tabs, projects, rows, or L / m above; wheel scrolls",
        Lang::Zh => "鼠标：点击标签、项目、列表项或上方 L / m；滚轮滚动",
    }
}

pub fn help_footer_hint(scrollable: bool, lang: Lang) -> &'static str {
    match (lang, scrollable) {
        (Lang::En, false) => "L language · m motion · ? / Esc close",
        (Lang::En, true) => "↑↓ scroll · L language · m motion · ? / Esc close",
        (Lang::Zh, false) => "L 切换语言 · m 动画 · ? / Esc 关闭",
        (Lang::Zh, true) => "↑↓ 滚动 · L 切换语言 · m 动画 · ? / Esc 关闭",
    }
}

// --- Status Toasts & Action Messages ---

pub fn msg_project_unreadable(err: &str, lang: Lang) -> String {
    match lang {
        Lang::En => format!("Project unreadable: {err}"),
        Lang::Zh => format!("无法读取项目：{err}"),
    }
}

pub fn msg_refresh_failed(err: &str, lang: Lang) -> String {
    match lang {
        Lang::En => format!("Refresh failed (keeping previous data): {err}"),
        Lang::Zh => format!("刷新失败（保留上次数据）：{err}"),
    }
}

pub fn msg_action_failed(kind: JobKind, err: &str, lang: Lang) -> String {
    let action = busy_text(kind, lang);
    match lang {
        Lang::En => format!("{action} failed: {err}"),
        Lang::Zh => format!("{action}失败：{err}"),
    }
}

pub fn msg_copied(label: &str, lang: Lang) -> String {
    match lang {
        Lang::En => format!("✓ Copied: {label}"),
        Lang::Zh => format!("✓ 已复制：{label}"),
    }
}

pub fn msg_opened_terminal(provider: &str, label: &str, lang: Lang) -> String {
    match lang {
        Lang::En => format!("✓ Opened in {provider}: {label}"),
        Lang::Zh => format!("✓ 已在 {provider} 打开：{label}"),
    }
}

pub fn msg_quarantined(count: usize, lang: Lang) -> String {
    match lang {
        Lang::En => format!("✓ Quarantined {count} corrupt record(s) to corrupt/"),
        Lang::Zh => format!("✓ 已隔离 {count} 条损坏记录到 corrupt/"),
    }
}

pub fn msg_reclaimed(reclaimed: usize, skipped: usize, lang: Lang) -> String {
    match (lang, skipped > 0) {
        (Lang::En, true) => format!("✓ Reclaimed {reclaimed} worktree(s) ({skipped} skipped)"),
        (Lang::En, false) => format!("✓ Reclaimed {reclaimed} worktree(s)"),
        (Lang::Zh, true) => format!("✓ 已回收 {reclaimed} 个工作树（跳过 {skipped} 个）"),
        (Lang::Zh, false) => format!("✓ 已回收 {reclaimed} 个工作树"),
    }
}

pub fn msg_abandoned_lease(lang: Lang) -> &'static str {
    match lang {
        Lang::En => "✓ Abandoned coordination lease (agent process left untouched)",
        Lang::Zh => "✓ 已放弃协调租约（未终止 Agent 进程）",
    }
}

pub fn msg_loading_more_history(limit: usize, lang: Lang) -> String {
    match lang {
        Lang::En => format!("Loading latest {limit} history entries…"),
        Lang::Zh => format!("正在加载最近 {limit} 条历史记录…"),
    }
}

pub fn msg_wait_current_action(lang: Lang) -> &'static str {
    match lang {
        Lang::En => "Wait for the current action to finish",
        Lang::Zh => "请等待当前操作完成",
    }
}

pub fn msg_cannot_reclaim(branch: &str, status_label: &str, lang: Lang) -> String {
    match lang {
        Lang::En => {
            format!("Cannot reclaim {branch} ({status_label}) automatically; inspect first")
        }
        Lang::Zh => format!("无法自动回收 {branch}（{status_label}），请先手动检查"),
    }
}

pub fn msg_no_reclaimable_worktrees(lang: Lang) -> &'static str {
    match lang {
        Lang::En => "No reclaimable (merged and clean) worktrees to prune",
        Lang::Zh => "没有可回收（已合并且干净）的工作树",
    }
}

pub fn msg_restored_alert(fname: &str, lang: Lang) -> String {
    match lang {
        Lang::En => format!("Restored alert: {fname}"),
        Lang::Zh => format!("已恢复告警：{fname}"),
    }
}

pub fn msg_muted_alert(fname: &str, lang: Lang) -> String {
    match lang {
        Lang::En => format!("Muted alert for this session: {fname}"),
        Lang::Zh => format!("本次会话已静默告警：{fname}"),
    }
}

pub fn msg_muted_history_alerts(count: usize, lang: Lang) -> String {
    match lang {
        Lang::En => format!("Muted {count} corrupt history alert(s)"),
        Lang::Zh => format!("已静默 {count} 条损坏历史告警"),
    }
}

pub fn msg_no_corrupt_history_to_mute(lang: Lang) -> &'static str {
    match lang {
        Lang::En => "No corrupt history records to mute",
        Lang::Zh => "没有可静默的损坏历史记录",
    }
}

pub fn msg_writing_ledger(lang: Lang) -> &'static str {
    match lang {
        Lang::En => "Writing ledger; wait for operation to complete",
        Lang::Zh => "正在写入账本，请等待操作完成",
    }
}

pub fn msg_no_corrupt_records(lang: Lang) -> &'static str {
    match lang {
        Lang::En => "No corrupt ledger records",
        Lang::Zh => "没有损坏的账本记录",
    }
}

pub fn msg_no_residual_worktrees(lang: Lang) -> &'static str {
    match lang {
        Lang::En => "No residual managed worktrees",
        Lang::Zh => "没有残留的托管工作树",
    }
}

pub fn msg_motion_toggled(enabled: bool, lang: Lang) -> &'static str {
    match (lang, enabled) {
        (Lang::En, true) => "Motion enabled",
        (Lang::En, false) => "Motion disabled",
        (Lang::Zh, true) => "已开启动画",
        (Lang::Zh, false) => "已关闭动画",
    }
}

pub fn msg_copy_no_session(lang: Lang) -> &'static str {
    match lang {
        Lang::En => "Copy failed: no session selected",
        Lang::Zh => "复制失败：未选中会话",
    }
}

pub fn msg_copy_failed(err: &str, lang: Lang) -> String {
    match lang {
        Lang::En => format!("Copy failed: {err}"),
        Lang::Zh => format!("复制失败：{err}"),
    }
}

pub fn msg_open_no_session(lang: Lang) -> &'static str {
    match lang {
        Lang::En => "Open failed: no session selected",
        Lang::Zh => "打开失败：未选中会话",
    }
}

pub fn msg_resume_no_session(lang: Lang) -> &'static str {
    match lang {
        Lang::En => "Resume failed: no session selected",
        Lang::Zh => "恢复失败：未选中会话",
    }
}

pub fn msg_resume_failed(err: &str, lang: Lang) -> String {
    match lang {
        Lang::En => format!("Resume failed: {err}"),
        Lang::Zh => format!("恢复失败：{err}"),
    }
}

pub fn msg_history_filter(filter: HistoryFilter, lang: Lang) -> &'static str {
    match (lang, filter) {
        (Lang::En, HistoryFilter::All) => "Showing all history",
        (Lang::En, HistoryFilter::Completed) => "Showing completed only",
        (Lang::En, HistoryFilter::Unfinished) => "Showing unfinished (abandoned/superseded)",
        (Lang::Zh, HistoryFilter::All) => "显示全部历史",
        (Lang::Zh, HistoryFilter::Completed) => "仅显示已完成",
        (Lang::Zh, HistoryFilter::Unfinished) => "仅显示未完成（已放弃/已替代）",
    }
}

pub fn msg_already_full_history(lang: Lang) -> &'static str {
    match lang {
        Lang::En => "Already showing full history",
        Lang::Zh => "已显示全部历史",
    }
}

pub fn msg_loading_full_history(lang: Lang) -> &'static str {
    match lang {
        Lang::En => "Loading full history…",
        Lang::Zh => "正在加载全部历史…",
    }
}

pub fn msg_inspect_cmd(status_label: &str, cmd: &str, lang: Lang) -> String {
    match lang {
        Lang::En => format!("inspect ({status_label}): {cmd}"),
        Lang::Zh => format!("检查（{status_label}）：{cmd}"),
    }
}

pub fn msg_skipped_worktree(branch: &str, reason: &str, lang: Lang) -> String {
    match lang {
        Lang::En => format!("skipped {branch}: {reason}"),
        Lang::Zh => format!("已跳过 {branch}：{reason}"),
    }
}

pub fn msg_ledger_unknown(lang: Lang) -> &'static str {
    match lang {
        Lang::En => "cannot determine coordination ledger for target repository",
        Lang::Zh => "无法确定目标仓库的协调账本",
    }
}

pub fn msg_clipboard_unavailable(lang: Lang) -> &'static str {
    match lang {
        Lang::En => {
            "clipboard unavailable: install pbcopy/wl-copy/xclip/xsel or run in an OSC 52 terminal"
        }
        Lang::Zh => "剪贴板不可用：请安装 pbcopy/wl-copy/xclip/xsel 或在支持 OSC 52 的终端中运行",
    }
}

pub fn msg_lang_switched(
    lang: Lang,
    override_source: Option<LangSource>,
    save_failed: bool,
) -> &'static str {
    match (lang, override_source, save_failed) {
        (Lang::En, None, false) => "✓ Switched to English",
        (Lang::Zh, None, false) => "✓ 已切换为中文",
        (Lang::En, None, true) => "Switched to English (session only: failed to save preference)",
        (Lang::Zh, None, true) => "已切换为中文（仅本次生效：无法保存偏好）",
        (Lang::En, Some(LangSource::CliFlag), _) => {
            "Switched to English (session only; --lang is set)"
        }
        (Lang::Zh, Some(LangSource::CliFlag), _) => "已切换为中文（仅本次生效：已指定 --lang）",
        (Lang::En, Some(LangSource::EnvVar), _) => {
            "Switched to English (session only; COORD_LANG is set)"
        }
        (Lang::Zh, Some(LangSource::EnvVar), _) => "已切换为中文（仅本次生效：已设置 COORD_LANG）",
        (Lang::En, Some(LangSource::Config), _) => {
            "Switched to English (session only; config.toml sets language)"
        }
        (Lang::Zh, Some(LangSource::Config), _) => {
            "已切换为中文（仅本次生效：config.toml 已指定 language）"
        }
        (Lang::En, Some(_), _) => "✓ Switched to English",
        (Lang::Zh, Some(_), _) => "✓ 已切换为中文",
    }
}

pub fn localize_integration_error(err: &str, lang: Lang) -> String {
    if lang == Lang::En {
        return err.to_string();
    }
    if err == "no native agent_session_id recorded for this session" {
        return "该会话未记录原生 agent_session_id".to_string();
    }
    if err == "invalid native agent_session_id" {
        return "无效的原生 agent_session_id".to_string();
    }
    if let Some(rest) = err.strip_prefix("resume command is not configured for agent '")
        && let Some(agent) = rest.strip_suffix('\'')
    {
        return format!("未为 Agent '{agent}' 配置恢复命令");
    }
    if let Some(wt) = err.strip_prefix("worktree directory does not exist: ") {
        return format!("工作树目录不存在：{wt}");
    }
    if err.starts_with("no active terminal integration detected") {
        return "未检测到可用的终端集成（Rex、tmux 或 [terminal] 配置）；按 c 可复制命令"
            .to_string();
    }
    err.to_string()
}
