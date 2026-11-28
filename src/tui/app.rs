use crate::engine::{ListOptions, finish_command, list_command};
use crate::i18n::{self, Lang, LangSource};
use crate::integrations::{
    copy_text_local, detect_terminal_provider, format_osc52_sequence, format_resume_command,
    open_in_terminal, resume_argv,
};
use crate::model::record::FinishResult;
use crate::model::scope::scope_contains;
use crate::path_util::{canonicalize_clean, ignores_case, short_path};
use crate::registry::{
    ProjectSummary, ResidualWorktree, collect_project_snapshots, discover_projects,
    inspect_residual_worktrees, list_project_snapshot, load_config, reclaim_worktrees_locked,
    save_language_preference, worktrees_dir,
};
use crate::store::{CorruptEntry, QuarantineReport, StateStore};
use crate::time_util::{
    format_duration_for, format_time, local_day_and_time_for, parse_time, relative_time_for,
    utc_now,
};
use chrono::Local;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use unicode_width::UnicodeWidthChar;

pub const REFRESH_INTERVAL: Duration = Duration::from_secs(2);
pub const LOADING_DELAY: Duration = Duration::from_millis(200);
pub const MESSAGE_DURATION: Duration = Duration::from_secs(3);
pub const HIGHLIGHT_DURATION: Duration = Duration::from_millis(1200);
pub const SIDEBAR_MIN_WIDTH: u16 = 96;
pub const THREE_COL_MIN_WIDTH: u16 = 150;
pub const SINGLE_TWO_COL_MIN_WIDTH: u16 = 110;
pub const SPINNER: &[char] = &['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaneFocus {
    Projects,
    List,
    Detail,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HistoryFilter {
    All,
    Completed,
    Unfinished,
}

#[derive(Debug, Clone)]
pub struct StyledLine {
    pub text: String,
    pub style: &'static str,
}

impl StyledLine {
    pub fn plain(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            style: "",
        }
    }

    pub fn styled(text: impl Into<String>, style: &'static str) -> Self {
        Self {
            text: text.into(),
            style,
        }
    }
}

#[derive(Debug, Clone)]
pub struct StyledSpan {
    pub text: String,
    pub style: &'static str,
}

impl StyledSpan {
    pub fn plain(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            style: "",
        }
    }

    pub fn styled(text: impl Into<String>, style: &'static str) -> Self {
        Self {
            text: text.into(),
            style,
        }
    }
}

#[derive(Debug, Clone)]
pub struct DetailLine {
    pub spans: Vec<StyledSpan>,
    pub hang_indent: usize,
}

impl DetailLine {
    pub fn blank() -> Self {
        Self {
            spans: Vec::new(),
            hang_indent: 0,
        }
    }

    pub fn plain(text: impl Into<String>) -> Self {
        Self {
            spans: vec![StyledSpan::plain(text)],
            hang_indent: 0,
        }
    }

    pub fn styled(text: impl Into<String>, style: &'static str) -> Self {
        Self {
            spans: vec![StyledSpan::styled(text, style)],
            hang_indent: 0,
        }
    }

    pub fn kv(key: &'static str, value: impl Into<String>, value_style: &'static str) -> Self {
        Self {
            spans: vec![
                StyledSpan::styled(key, "muted"),
                StyledSpan::styled(value, value_style),
            ],
            hang_indent: text_width(key),
        }
    }

    pub fn spans(spans: Vec<StyledSpan>) -> Self {
        Self {
            spans,
            hang_indent: 0,
        }
    }
}

#[derive(Debug, Clone)]
pub struct DetailDocument {
    pub main_lines: Vec<DetailLine>,
    pub workspace_lines: Vec<DetailLine>,
    pub metadata_lines: Vec<DetailLine>,
}

#[derive(Debug, Clone)]
pub struct CachedProjectData {
    pub sessions: Vec<Value>,
    pub history: Vec<Value>,
    pub history_total: usize,
    pub history_loaded: bool,
    pub corrupt: Vec<CorruptEntry>,
    pub residual_worktrees: Vec<ResidualWorktree>,
}

#[derive(Debug)]
pub enum JobPayload {
    SingleRefresh {
        raw: Value,
        residual_worktrees: Vec<ResidualWorktree>,
    },
    GlobalRefresh {
        projects: Vec<ProjectSummary>,
        cache: BTreeMap<String, CachedProjectData>,
        warnings: Vec<String>,
    },
    Copied {
        label: String,
        osc52: Option<String>,
    },
    OpenedTerminal {
        label: String,
        provider: &'static str,
    },
    Quarantined(usize),
    Reclaimed {
        reclaimed: usize,
        skipped: usize,
    },
    Finished,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobKind {
    Refresh,
    Copy,
    Finish,
    Quarantine,
    ReclaimWorktrees,
    TerminalOpen,
}

impl JobKind {
    pub fn busy_text(self) -> &'static str {
        self.busy_text_for(Lang::En)
    }

    pub fn busy_text_for(self, lang: Lang) -> &'static str {
        i18n::busy_text(self, lang)
    }
}

pub struct PendingJob {
    pub kind: JobKind,
    pub rx: Receiver<std::result::Result<JobPayload, String>>,
    pub started: Instant,
}

#[derive(Debug, Clone)]
pub enum MouseAction {
    FocusPane(PaneFocus),
    SelectSession(usize),
    SelectProject(Option<String>),
    PickerProject(Option<String>),
    SelectWorktree(usize),
    SelectCorrupt(usize),
    ScrollPicker,
    ScrollWorktrees,
    ScrollCorrupt,
    ScrollHelp,
    TriggerKey(KeyCode),
}

#[derive(Debug, Clone)]
pub struct MouseRegion {
    pub x: u16,
    pub y: u16,
    pub right: u16,
    pub bottom: u16,
    pub action: MouseAction,
}

#[derive(Debug, Clone)]
pub enum CorruptConfirmMode {
    One(CorruptEntry),
    All,
}

#[derive(Debug, Clone)]
pub enum WorktreeConfirmMode {
    One(Box<ResidualWorktree>),
    All,
}

fn copy_for_tui(text: &str, lang: Lang) -> std::result::Result<Option<String>, String> {
    if copy_text_local(text) {
        return Ok(None);
    }
    if std::io::stdout().is_terminal() {
        return Ok(Some(format_osc52_sequence(text)));
    }
    Err(i18n::msg_clipboard_unavailable(lang).to_string())
}

#[derive(Debug, Clone)]
pub struct ProjectListEntry {
    pub key: Option<String>,
    pub name: String,
    pub repo_root: String,
    pub pinned: bool,
    pub is_current: bool,
    pub active_count: usize,
    pub blocked_count: usize,
    pub expired_count: usize,
    pub active_corrupt_count: usize,
    pub residual_worktree_count: usize,
    pub error: String,
}

pub fn adjust_scroll(offset: usize, selected: usize, total: usize, capacity: usize) -> usize {
    if capacity == 0 || total <= capacity {
        return 0;
    }
    let max_offset = total - capacity;
    let mut next = offset.min(max_offset);
    let margin = usize::from(capacity >= 5);
    if selected < next.saturating_add(margin) {
        next = selected.saturating_sub(margin);
    } else if selected + margin >= next + capacity {
        next = (selected + margin + 1).saturating_sub(capacity);
    }
    next.min(max_offset)
}

pub fn cell_width(ch: char) -> usize {
    if ch.is_control() {
        return 1;
    }
    UnicodeWidthChar::width(ch).unwrap_or(0)
}

pub fn text_width(text: &str) -> usize {
    text.chars().map(cell_width).sum()
}

pub fn clip(text: &str, max_width: usize) -> String {
    let mut out = String::new();
    let mut used = 0usize;
    for raw_ch in text.chars() {
        let ch = if raw_ch.is_control() { ' ' } else { raw_ch };
        let w = cell_width(ch);
        if used + w > max_width {
            break;
        }
        out.push(ch);
        used += w;
    }
    out
}

pub fn ellipsis(text: &str, max_width: usize) -> String {
    if max_width == 0 {
        return String::new();
    }
    let cleaned = clip(text, max_width);
    if cleaned.chars().count() == text.chars().count() {
        cleaned
    } else {
        format!("{}…", clip(text, max_width.saturating_sub(1)))
    }
}

fn wrap_single_line(line: &str, width: usize) -> Vec<String> {
    let width = width.max(2);
    let cleaned: String = line
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect();
    if cleaned.is_empty() {
        return vec![String::new()];
    }
    let chars: Vec<char> = cleaned.chars().collect();
    let mut out = Vec::new();
    let mut start = 0usize;
    while start < chars.len() {
        let mut used = 0usize;
        let mut idx = start;
        let mut last_break: Option<(usize, usize)> = None;
        while idx < chars.len() {
            let ch = chars[idx];
            let w = cell_width(ch);
            if used + w > width {
                break;
            }
            used += w;
            idx += 1;
            if ch == ' ' {
                if chars[start..idx - 1].iter().any(|&c| c != ' ') {
                    last_break = Some((idx - 1, idx));
                }
            } else if w > 1 {
                last_break = Some((idx, idx));
            }
        }
        if idx == chars.len() {
            out.push(chars[start..idx].iter().collect());
            break;
        }
        if idx == start {
            out.push(chars[start..start + 1].iter().collect());
            start += 1;
            continue;
        }
        if chars[idx] == ' ' {
            out.push(chars[start..idx].iter().collect());
            start = idx + 1;
            while start < chars.len() && chars[start] == ' ' {
                start += 1;
            }
        } else if let Some((end_pos, mut next_pos)) = last_break
            && end_pos > start
        {
            out.push(chars[start..end_pos].iter().collect());
            while next_pos < chars.len() && chars[next_pos] == ' ' {
                next_pos += 1;
            }
            start = next_pos;
        } else {
            out.push(chars[start..idx].iter().collect());
            start = idx;
        }
    }
    if out.is_empty() {
        out.push(String::new());
    }
    out
}

pub fn wrap_lines(text: &str, width: usize) -> Vec<String> {
    if text.is_empty() {
        return vec![String::new()];
    }
    let mut out = Vec::new();
    for raw_line in text.split('\n') {
        let trimmed = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        out.extend(wrap_single_line(trimmed, width));
    }
    if out.is_empty() {
        out.push(String::new());
    }
    out
}

pub fn wrap_detail_lines(lines: &[DetailLine], width: usize) -> Vec<Vec<StyledSpan>> {
    let width = width.max(2);
    let mut out = Vec::new();
    for line in lines {
        if line.spans.is_empty() {
            out.push(Vec::new());
            continue;
        }
        if line.hang_indent > 0 && line.spans.len() == 2 && width > line.hang_indent + 8 {
            let key_span = &line.spans[0];
            let val_span = &line.spans[1];
            let val_w = width.saturating_sub(line.hang_indent);
            let parts = wrap_lines(&val_span.text, val_w);
            for (idx, part) in parts.into_iter().enumerate() {
                if idx == 0 {
                    out.push(vec![
                        key_span.clone(),
                        StyledSpan::styled(part, val_span.style),
                    ]);
                } else {
                    out.push(vec![
                        StyledSpan::plain(" ".repeat(line.hang_indent)),
                        StyledSpan::styled(part, val_span.style),
                    ]);
                }
            }
            continue;
        }
        if line.spans.len() == 1 {
            let span = &line.spans[0];
            for part in wrap_lines(&span.text, width) {
                out.push(vec![StyledSpan::styled(part, span.style)]);
            }
            continue;
        }
        let mut current: Vec<StyledSpan> = Vec::new();
        let mut used = 0usize;
        for span in &line.spans {
            let span_w = text_width(&span.text);
            if used + span_w <= width {
                current.push(span.clone());
                used += span_w;
            } else {
                if !current.is_empty() {
                    out.push(std::mem::take(&mut current));
                    used = 0;
                }
                let trimmed = span.text.trim_start_matches(" · ").trim_start();
                if trimmed.is_empty() {
                    continue;
                }
                let tw = text_width(trimmed);
                if tw <= width {
                    current.push(StyledSpan::styled(trimmed.to_string(), span.style));
                    used = tw;
                } else {
                    for part in wrap_lines(trimmed, width) {
                        out.push(vec![StyledSpan::styled(part, span.style)]);
                    }
                }
            }
        }
        if !current.is_empty() {
            out.push(current);
        }
    }
    out
}

pub fn wrap_detail_document(doc: &DetailDocument, width: usize) -> Vec<Vec<StyledSpan>> {
    let width = width.max(2);
    let mut out = wrap_detail_lines(&doc.main_lines, width);
    if width >= 82 {
        let left_w = (width.saturating_sub(3)) * 54 / 100;
        let right_w = width.saturating_sub(left_w + 3);
        let left_rows = wrap_detail_lines(&doc.workspace_lines, left_w);
        let right_rows = wrap_detail_lines(&doc.metadata_lines, right_w);
        out.push(Vec::new());
        let total = left_rows.len().max(right_rows.len());
        for idx in 0..total {
            let mut row = Vec::new();
            let mut left_used = 0usize;
            if let Some(l_spans) = left_rows.get(idx) {
                for sp in l_spans {
                    left_used += text_width(&sp.text);
                    row.push(sp.clone());
                }
            }
            if left_used < left_w {
                row.push(StyledSpan::plain(" ".repeat(left_w - left_used)));
            }
            row.push(StyledSpan::styled(" │ ", "border"));
            if let Some(r_spans) = right_rows.get(idx) {
                row.extend(r_spans.iter().cloned());
            }
            out.push(row);
        }
    } else {
        out.push(Vec::new());
        out.extend(wrap_detail_lines(&doc.workspace_lines, width));
        out.push(Vec::new());
        out.extend(wrap_detail_lines(&doc.metadata_lines, width));
    }
    out
}

fn str_val<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(|x| x.as_str()).unwrap_or("")
}

fn vec_str_val(v: &Value, key: &str) -> Vec<String> {
    v.get(key)
        .and_then(|x| x.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|i| i.as_str().map(ToOwned::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

pub fn scope_tree(
    scopes: &[String],
    labels: Option<&BTreeMap<String, &'static str>>,
) -> Vec<StyledLine> {
    scope_tree_for(scopes, labels, Lang::En)
}

pub fn scope_tree_for(
    scopes: &[String],
    labels: Option<&BTreeMap<String, &'static str>>,
    lang: Lang,
) -> Vec<StyledLine> {
    #[derive(Default)]
    struct Node {
        children: BTreeMap<String, Node>,
    }
    let mut root = Node::default();
    let mut terminals: BTreeSet<Vec<String>> = BTreeSet::new();
    for scope in scopes {
        let parts: Vec<String> = scope.split('/').map(ToOwned::to_owned).collect();
        terminals.insert(parts.clone());
        let mut cursor = &mut root;
        for part in parts {
            cursor = cursor.children.entry(part).or_default();
        }
    }

    struct TreeRenderCtx<'a> {
        root_len: usize,
        terminals: &'a BTreeSet<Vec<String>>,
        labels: Option<&'a BTreeMap<String, &'static str>>,
        lang: Lang,
        out: &'a mut Vec<StyledLine>,
    }

    let mut lines = Vec::new();
    fn render_node(
        node: &Node,
        path: Vec<String>,
        indent: String,
        is_last: bool,
        ctx: &mut TreeRenderCtx<'_>,
    ) {
        let mut current_node = node;
        let mut current_path = path;
        let mut next_indent = indent;
        if !current_path.is_empty() {
            let sole_root = current_path.len() == 1 && ctx.root_len == 1;
            let mut name = current_path.last().cloned().unwrap_or_default();
            while current_node.children.len() == 1 && !ctx.terminals.contains(&current_path) {
                let (child_name, child_node) = current_node.children.iter().next().unwrap();
                name.push('/');
                name.push_str(child_name);
                current_path.push(child_name.clone());
                current_node = child_node;
            }
            let mut label = if current_node.children.is_empty() {
                name.clone()
            } else {
                format!("{name}/")
            };
            let joined = current_path.join("/");
            let annotation = ctx.labels.and_then(|m| m.get(&joined).copied());
            if name == "." {
                label.push_str(i18n::scope_entire_repo(ctx.lang));
            }
            if annotation.is_none()
                && !current_node.children.is_empty()
                && ctx.terminals.contains(&current_path)
            {
                label.push_str(i18n::scope_marker(ctx.lang));
            }
            match annotation {
                Some("waiting") => label.push_str(i18n::scope_waiting_tag(ctx.lang)),
                Some("ungranted") => label.push_str(i18n::scope_ungranted_tag(ctx.lang)),
                _ => {}
            }
            let connector = if sole_root {
                ""
            } else if is_last {
                "└── "
            } else {
                "├── "
            };
            let style = match annotation {
                Some("held") => "scope_held",
                Some("waiting") => "scope_pending",
                Some("previously held" | "ungranted") => "muted",
                _ => "",
            };
            ctx.out.push(StyledLine::styled(
                format!("{next_indent}{connector}{label}"),
                style,
            ));
            if !connector.is_empty() {
                next_indent.push_str(if is_last { "    " } else { "│   " });
            }
        }
        let entries: Vec<(&String, &Node)> = current_node.children.iter().collect();
        for (idx, (child_name, child_node)) in entries.iter().enumerate() {
            let mut child_path = current_path.clone();
            child_path.push((*child_name).clone());
            render_node(
                child_node,
                child_path,
                next_indent.clone(),
                idx + 1 == entries.len(),
                ctx,
            );
        }
    }

    let mut ctx = TreeRenderCtx {
        root_len: root.children.len(),
        terminals: &terminals,
        labels,
        lang,
        out: &mut lines,
    };
    render_node(&root, Vec::new(), String::new(), false, &mut ctx);
    lines
}

fn format_local_timestamp(raw: &str, now: chrono::DateTime<chrono::Utc>, lang: Lang) -> String {
    if raw.is_empty() {
        return "-".to_string();
    }
    if parse_time(raw).is_ok() {
        let (day, hh_mm) = local_day_and_time_for(raw, now, lang);
        format!("{day} {hh_mm}")
    } else {
        raw.to_string()
    }
}

pub fn build_detail_document_for(
    record: &Value,
    active_records: &[Value],
    residual: Option<&ResidualWorktree>,
    show_project: bool,
    lang: Lang,
) -> DetailDocument {
    let now = utc_now();
    let finished_at = str_val(record, "finished_at");
    let finished = !finished_at.is_empty();
    let status = {
        let res = str_val(record, "result");
        if !res.is_empty() {
            res
        } else {
            str_val(record, "status")
        }
    };
    let expired = !finished && record.get("expired").and_then(|v| v.as_bool()) == Some(true);
    let status_icon = if expired {
        '⊘'
    } else {
        match status {
            "working" => '●',
            "blocked" | "abandoned" => '⊘',
            "completed" => '✓',
            "superseded" => '↻',
            _ => '·',
        }
    };
    let status_style = if expired || status == "abandoned" {
        "scope_pending"
    } else if status == "superseded" {
        "heading"
    } else {
        match status {
            "working" => "working",
            "blocked" => "blocked",
            "completed" => "completed",
            _ => "",
        }
    };
    let status_text = format!(
        "{status_icon} {}",
        i18n::status_badge_text(status, expired, lang)
    );
    let agent = {
        let a = str_val(record, "agent");
        if a.is_empty() {
            i18n::unknown_agent(lang)
        } else {
            a
        }
    };
    let started_at = str_val(record, "started_at");
    let now_str = format_time(now);
    let duration = format_duration_for(
        started_at,
        if finished { finished_at } else { &now_str },
        false,
        lang,
    );

    let mut meta_spans = vec![
        StyledSpan::styled(status_text, status_style),
        StyledSpan::styled(" · ", "muted"),
        StyledSpan::plain(agent),
    ];
    if !duration.is_empty() && duration != "-" {
        meta_spans.push(StyledSpan::styled(" · ", "muted"));
        meta_spans.push(StyledSpan::plain(duration));
    }
    if record.get("workspace").is_some() {
        meta_spans.push(StyledSpan::styled(" · ", "muted"));
        meta_spans.push(StyledSpan::styled(
            i18n::detail_managed_badge(lang),
            "heading",
        ));
    }
    if show_project && !str_val(record, "project").is_empty() {
        meta_spans.push(StyledSpan::styled(" · ", "muted"));
        meta_spans.push(StyledSpan::styled(str_val(record, "project"), "heading"));
    }

    let mut main_lines = vec![
        DetailLine::styled(str_val(record, "task"), "bold"),
        DetailLine::spans(meta_spans),
    ];

    let blocked_by = vec_str_val(record, "blocked_by");
    if !blocked_by.is_empty() {
        let rec_state = str_val(record, "state_dir");
        let mut names = BTreeMap::new();
        for item in active_records {
            if rec_state.is_empty() || str_val(item, "state_dir") == rec_state {
                names.insert(
                    str_val(item, "session_id").to_string(),
                    str_val(item, "task").to_string(),
                );
            }
        }
        main_lines.push(DetailLine::blank());
        main_lines.push(DetailLine::styled(
            i18n::detail_heading_blocked_by(lang),
            "heading",
        ));
        for id in blocked_by {
            let task_name = names.get(&id).map(String::as_str).unwrap_or(&id);
            let short_id = if id.len() > 8 {
                &id[id.len() - 8..]
            } else {
                &id
            };
            main_lines.push(DetailLine::styled(
                i18n::detail_waiting_on(task_name, short_id, lang),
                "blocked",
            ));
        }
    }

    let note = str_val(record, "note");
    if !note.is_empty() {
        main_lines.push(DetailLine::blank());
        main_lines.push(DetailLine::styled(
            i18n::detail_heading_note(lang),
            "heading",
        ));
        main_lines.push(DetailLine::plain(note));
    }

    let summary = str_val(record, "summary");
    if !summary.is_empty() {
        main_lines.push(DetailLine::blank());
        main_lines.push(DetailLine::styled(
            i18n::detail_heading_summary(lang),
            "heading",
        ));
        main_lines.push(DetailLine::plain(summary));
    }

    let write_scopes = vec_str_val(record, "write_scopes");
    let held_scopes = vec_str_val(record, "held_scopes");
    main_lines.push(DetailLine::blank());
    main_lines.push(DetailLine::styled(
        i18n::detail_heading_scopes(lang),
        "heading",
    ));
    if write_scopes.is_empty() {
        main_lines.push(DetailLine::styled(i18n::detail_none(lang), "muted"));
    } else {
        let mut all_scopes: Vec<String> = write_scopes.clone();
        for h in &held_scopes {
            if !all_scopes.contains(h) {
                all_scopes.push(h.clone());
            }
        }
        all_scopes.sort();
        let ignore_case = ignores_case(Path::new(str_val(record, "worktree")));
        let mut labels = BTreeMap::new();
        for s in &all_scopes {
            let is_held = held_scopes
                .iter()
                .any(|h| scope_contains(h, s, ignore_case));
            let tag = if finished {
                if is_held {
                    "previously held"
                } else {
                    "ungranted"
                }
            } else if is_held {
                "held"
            } else {
                "waiting"
            };
            labels.insert(s.clone(), tag);
        }
        for item in scope_tree_for(&all_scopes, Some(&labels), lang) {
            main_lines.push(DetailLine::styled(item.text, item.style));
        }
    }

    let mut workspace_lines = vec![DetailLine::styled(
        i18n::detail_heading_workspace(lang),
        "heading",
    )];
    workspace_lines.push(DetailLine::kv(
        i18n::detail_key_worktree(lang),
        short_path(str_val(record, "worktree")),
        "",
    ));
    let branch = str_val(record, "branch");
    workspace_lines.push(DetailLine::kv(
        i18n::detail_key_branch(lang),
        if branch.is_empty() { "-" } else { branch },
        "",
    ));

    if let Some(ws) = record.get("workspace") {
        workspace_lines.push(DetailLine::kv(
            i18n::detail_key_managed(lang),
            i18n::detail_val_managed(
                str_val(ws, "state"),
                str_val(ws, "target_branch"),
                &short_path(str_val(ws, "target_worktree")),
                lang,
            ),
            "",
        ));
        let ic = str_val(ws, "integrated_commit");
        if !ic.is_empty() {
            workspace_lines.push(DetailLine::kv(i18n::detail_key_merged(lang), ic, ""));
        }
    }
    if let Some(res_wt) = residual {
        let wt_style = match res_wt.status.as_str() {
            "reclaimable" => "completed",
            "dirty" => "blocked",
            _ => "scope_pending",
        };
        workspace_lines.push(DetailLine::kv(
            i18n::detail_key_leftover(lang),
            i18n::detail_val_leftover(res_wt, lang),
            wt_style,
        ));
    }
    let resumed_from = str_val(record, "resumed_from");
    if !resumed_from.is_empty() {
        workspace_lines.push(DetailLine::kv(
            i18n::detail_key_resumed(lang),
            resumed_from,
            "",
        ));
    }
    if !finished {
        let hb = str_val(record, "heartbeat_at");
        let exp = str_val(record, "lease_expires_at");
        workspace_lines.push(DetailLine::kv(
            i18n::detail_key_heartbeat(lang),
            i18n::detail_val_heartbeat(
                &relative_time_for(hb, false, lang),
                &format_local_timestamp(hb, now, lang),
                lang,
            ),
            "",
        ));
        workspace_lines.push(DetailLine::kv(
            i18n::detail_key_lease(lang),
            i18n::detail_val_lease(
                &relative_time_for(exp, true, lang),
                &format_local_timestamp(exp, now, lang),
                lang,
            ),
            if expired { "blocked" } else { "" },
        ));
    }

    let mut metadata_lines = vec![DetailLine::styled(
        i18n::detail_heading_metadata(lang),
        "heading",
    )];
    metadata_lines.push(DetailLine::kv(
        i18n::detail_key_session(lang),
        str_val(record, "session_id"),
        "",
    ));
    let native = {
        let n = str_val(record, "agent_session_id");
        if n.is_empty() { "-" } else { n }
    };
    metadata_lines.push(DetailLine::kv(
        i18n::detail_key_agent(lang),
        format!("{agent} / {native}"),
        "",
    ));
    metadata_lines.push(DetailLine::kv(
        i18n::detail_key_started(lang),
        format_local_timestamp(started_at, now, lang),
        "",
    ));
    if finished {
        metadata_lines.push(DetailLine::kv(
            i18n::detail_key_finished(lang),
            format_local_timestamp(finished_at, now, lang),
            "",
        ));
    }

    DetailDocument {
        main_lines,
        workspace_lines,
        metadata_lines,
    }
}

pub fn build_rich_detail_lines_for(
    record: &Value,
    active_records: &[Value],
    residual: Option<&ResidualWorktree>,
    show_project: bool,
    lang: Lang,
) -> Vec<DetailLine> {
    let doc = build_detail_document_for(record, active_records, residual, show_project, lang);
    let mut lines = doc.main_lines;
    lines.push(DetailLine::blank());
    lines.extend(doc.workspace_lines);
    lines.push(DetailLine::blank());
    lines.extend(doc.metadata_lines);
    lines
}

pub fn build_detail_lines(
    record: &Value,
    active_records: &[Value],
    residual: Option<&ResidualWorktree>,
    show_project: bool,
) -> Vec<StyledLine> {
    build_detail_lines_for(record, active_records, residual, show_project, Lang::En)
}

pub fn build_detail_lines_for(
    record: &Value,
    active_records: &[Value],
    residual: Option<&ResidualWorktree>,
    show_project: bool,
    lang: Lang,
) -> Vec<StyledLine> {
    let mut lines = vec![StyledLine::plain(str_val(record, "task"))];

    let blocked_by = vec_str_val(record, "blocked_by");
    if !blocked_by.is_empty() {
        let rec_state = str_val(record, "state_dir");
        let mut names = BTreeMap::new();
        for item in active_records {
            if rec_state.is_empty() || str_val(item, "state_dir") == rec_state {
                names.insert(
                    str_val(item, "session_id").to_string(),
                    str_val(item, "task").to_string(),
                );
            }
        }
        lines.push(StyledLine::plain(""));
        lines.push(StyledLine::styled(
            i18n::detail_heading_blocked_by(lang),
            "heading",
        ));
        for id in blocked_by {
            let task_name = names.get(&id).map(String::as_str).unwrap_or(&id);
            let short_id = if id.len() > 8 {
                &id[id.len() - 8..]
            } else {
                &id
            };
            lines.push(StyledLine::plain(i18n::detail_waiting_on(
                task_name, short_id, lang,
            )));
        }
    }

    let note = str_val(record, "note");
    if !note.is_empty() {
        lines.push(StyledLine::plain(""));
        lines.push(StyledLine::styled(
            i18n::detail_heading_note(lang),
            "heading",
        ));
        lines.push(StyledLine::plain(note));
    }

    let summary = str_val(record, "summary");
    if !summary.is_empty() {
        lines.push(StyledLine::plain(""));
        lines.push(StyledLine::styled(
            i18n::detail_heading_summary(lang),
            "heading",
        ));
        lines.push(StyledLine::plain(summary));
    }

    let write_scopes = vec_str_val(record, "write_scopes");
    let held_scopes = vec_str_val(record, "held_scopes");
    let finished = !str_val(record, "finished_at").is_empty();
    lines.push(StyledLine::plain(""));
    lines.push(StyledLine::styled(
        i18n::detail_heading_scopes(lang),
        "heading",
    ));
    if write_scopes.is_empty() {
        lines.push(StyledLine::styled(i18n::detail_none(lang), "muted"));
    } else {
        let mut all_scopes: Vec<String> = write_scopes.clone();
        for h in &held_scopes {
            if !all_scopes.contains(h) {
                all_scopes.push(h.clone());
            }
        }
        all_scopes.sort();
        let ignore_case = ignores_case(Path::new(str_val(record, "worktree")));
        let mut labels = BTreeMap::new();
        for s in &all_scopes {
            let is_held = held_scopes
                .iter()
                .any(|h| scope_contains(h, s, ignore_case));
            let tag = if finished {
                if is_held {
                    "previously held"
                } else {
                    "ungranted"
                }
            } else if is_held {
                "held"
            } else {
                "waiting"
            };
            labels.insert(s.clone(), tag);
        }
        lines.extend(scope_tree_for(&all_scopes, Some(&labels), lang));
    }

    lines.push(StyledLine::plain(""));
    lines.push(StyledLine::styled(
        i18n::detail_heading_workspace(lang),
        "heading",
    ));
    if show_project && !str_val(record, "project").is_empty() {
        lines.push(StyledLine::plain(i18n::detail_field_project(
            str_val(record, "project"),
            lang,
        )));
    }
    lines.push(StyledLine::plain(i18n::detail_field_worktree(
        &short_path(str_val(record, "worktree")),
        lang,
    )));
    let branch = str_val(record, "branch");
    lines.push(StyledLine::plain(i18n::detail_field_branch(
        if branch.is_empty() { "-" } else { branch },
        lang,
    )));

    if let Some(ws) = record.get("workspace") {
        lines.push(StyledLine::plain(i18n::detail_field_managed(
            str_val(ws, "state"),
            str_val(ws, "target_branch"),
            &short_path(str_val(ws, "target_worktree")),
            lang,
        )));
        let ic = str_val(ws, "integrated_commit");
        if !ic.is_empty() {
            lines.push(StyledLine::plain(i18n::detail_field_merged(ic, lang)));
        }
    }
    if let Some(res_wt) = residual {
        lines.push(StyledLine::plain(i18n::detail_field_leftover(res_wt, lang)));
    }
    let resumed_from = str_val(record, "resumed_from");
    if !resumed_from.is_empty() {
        lines.push(StyledLine::plain(i18n::detail_field_resumed(
            resumed_from,
            lang,
        )));
    }
    if !finished {
        let hb = str_val(record, "heartbeat_at");
        let exp = str_val(record, "lease_expires_at");
        lines.push(StyledLine::plain(i18n::detail_field_heartbeat(
            &relative_time_for(hb, false, lang),
            hb,
            lang,
        )));
        lines.push(StyledLine::plain(i18n::detail_field_lease(
            &relative_time_for(exp, true, lang),
            exp,
            lang,
        )));
    }

    lines.push(StyledLine::plain(""));
    lines.push(StyledLine::styled(
        i18n::detail_heading_metadata(lang),
        "heading",
    ));
    lines.push(StyledLine::plain(i18n::detail_field_session(
        str_val(record, "session_id"),
        lang,
    )));
    let agent = {
        let a = str_val(record, "agent");
        if a.is_empty() {
            i18n::unknown_agent(lang)
        } else {
            a
        }
    };
    let native = {
        let n = str_val(record, "agent_session_id");
        if n.is_empty() { "-" } else { n }
    };
    lines.push(StyledLine::plain(i18n::detail_field_agent(
        agent, native, lang,
    )));
    lines.push(StyledLine::plain(i18n::detail_field_started(
        str_val(record, "started_at"),
        lang,
    )));
    let finished_at = str_val(record, "finished_at");
    if !finished_at.is_empty() {
        lines.push(StyledLine::plain(i18n::detail_field_finished(
            finished_at,
            lang,
        )));
    }

    lines
}

fn project_sort_key(s: &ProjectSummary) -> (u8, bool, bool, i64, String, String) {
    let attention = s.blocked_count > 0
        || s.expired_count > 0
        || s.active_corrupt_count > 0
        || !s.error.is_empty();
    let active = s.active_count > 0;
    let rank = if attention {
        0
    } else if active {
        1
    } else if s.pinned {
        2
    } else {
        3
    };
    (
        rank,
        !s.pinned,
        s.is_current != Some(true),
        -(s.active_count as i64),
        s.name.to_lowercase(),
        s.state_dir.clone(),
    )
}

fn active_attention_sort_key(
    rec: &Value,
) -> (u8, Option<chrono::DateTime<chrono::Utc>>, String, String) {
    let rank = if rec.get("status").and_then(|v| v.as_str()) == Some("blocked")
        && rec.get("expired").and_then(|v| v.as_bool()) != Some(true)
    {
        0
    } else if rec.get("expired").and_then(|v| v.as_bool()) == Some(true) {
        1
    } else {
        2
    };
    let started = parse_time(str_val(rec, "started_at")).ok();
    (
        rank,
        started,
        str_val(rec, "project").to_lowercase(),
        str_val(rec, "session_id").to_string(),
    )
}

fn tab_label(prefix: &str, detail: &str) -> String {
    let raw = if !prefix.is_empty() && !detail.is_empty() {
        format!("{prefix}·{detail}")
    } else if !prefix.is_empty() {
        prefix.to_string()
    } else if !detail.is_empty() {
        detail.to_string()
    } else {
        "coord".to_string()
    };
    let cleaned: String = raw
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .trim()
        .to_string();
    ellipsis(
        if cleaned.is_empty() {
            "coord"
        } else {
            &cleaned
        },
        28,
    )
}

pub struct DashboardApp {
    pub store: Option<StateStore>,
    pub global_mode: bool,
    pub current_repo: Option<PathBuf>,
    pub current_state_dir: Option<PathBuf>,
    pub selected_project_key: Option<String>,
    pub projects: Vec<ProjectSummary>,
    pub project_cache: BTreeMap<String, CachedProjectData>,
    pub project_warnings: Vec<String>,
    pub last_sidebar_visible: bool,
    pub sidebar_collapsed: bool,
    pub project_picker_open: bool,
    pub project_picker_query: String,
    pub project_picker_selected: usize,
    pub picker_scroll: usize,
    pub worktrees_open: bool,
    pub worktrees_selected: usize,
    pub worktrees_scroll: usize,
    pub worktrees_confirm: Option<WorktreeConfirmMode>,
    pub residual_worktrees: Vec<ResidualWorktree>,
    pub sessions: Vec<Value>,
    pub history_records: Vec<Value>,
    pub history_total: Option<usize>,
    pub corrupt: Vec<CorruptEntry>,
    pub history_view: bool,
    pub history_limit: usize,
    pub refresh_history_limit: usize,
    pub loading_more_history: bool,
    pub history_filter: HistoryFilter,
    pub filter_text: String,
    pub filter_editing: bool,
    pub help_open: bool,
    pub help_offset: usize,
    pub stop_target: Option<Value>,
    pub stop_confirmed: bool,
    pub corrupt_open: bool,
    pub corrupt_selected: usize,
    pub corrupt_scroll: usize,
    pub corrupt_confirm: Option<CorruptConfirmMode>,
    pub ignored_corrupt: BTreeSet<(String, String, String, String)>,
    pub action_error: String,
    pub action_message: String,
    pub focus: PaneFocus,
    pub selected_id: Option<String>,
    pub selected_state_dir: Option<String>,
    pub list_scroll: usize,
    pub project_scroll: usize,
    pub detail_offset: usize,
    pub error: String,
    pub updated: String,
    pub next_refresh: Instant,
    pub loaded: bool,
    pub motion: bool,
    pub message_until: Instant,
    pub changed: BTreeMap<(String, String), Instant>,
    pub pending: Option<PendingJob>,
    pub pending_osc52: Option<String>,
    pub terminal_available: bool,
    pub mouse_regions: Vec<MouseRegion>,
    pub lang: Lang,
    pub lang_override: Option<LangSource>,
    pub preferences_path: Option<PathBuf>,
    pub startup_warnings: Vec<String>,
}

impl DashboardApp {
    pub fn new(
        store: Option<StateStore>,
        global_mode: bool,
        current_repo: Option<PathBuf>,
        initial_state_dir: Option<PathBuf>,
    ) -> Self {
        Self::with_language(
            store,
            global_mode,
            current_repo,
            initial_state_dir,
            Lang::En,
            None,
            None,
            Vec::new(),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn with_language(
        store: Option<StateStore>,
        global_mode: bool,
        current_repo: Option<PathBuf>,
        initial_state_dir: Option<PathBuf>,
        lang: Lang,
        lang_override: Option<LangSource>,
        preferences_path: Option<PathBuf>,
        startup_warnings: Vec<String>,
    ) -> Self {
        let current_repo = current_repo.map(|p| canonicalize_clean(&p).unwrap_or(p));
        let current_state_dir = store
            .as_ref()
            .map(|s| canonicalize_clean(&s.root).unwrap_or_else(|_| s.root.clone()))
            .or_else(|| {
                initial_state_dir
                    .as_ref()
                    .map(|p| canonicalize_clean(p).unwrap_or_else(|_| p.clone()))
            });
        let selected_project_key = if global_mode {
            initial_state_dir.map(|p| {
                canonicalize_clean(&p)
                    .unwrap_or(p)
                    .to_string_lossy()
                    .into_owned()
            })
        } else {
            None
        };
        let now = Instant::now();
        Self {
            store,
            global_mode,
            current_repo,
            current_state_dir,
            selected_project_key,
            projects: Vec::new(),
            project_cache: BTreeMap::new(),
            project_warnings: Vec::new(),
            last_sidebar_visible: false,
            sidebar_collapsed: false,
            project_picker_open: false,
            project_picker_query: String::new(),
            project_picker_selected: 0,
            picker_scroll: 0,
            worktrees_open: false,
            worktrees_selected: 0,
            worktrees_scroll: 0,
            worktrees_confirm: None,
            residual_worktrees: Vec::new(),
            sessions: Vec::new(),
            history_records: Vec::new(),
            history_total: Some(0),
            corrupt: Vec::new(),
            history_view: false,
            history_limit: 30,
            refresh_history_limit: 30,
            loading_more_history: false,
            history_filter: HistoryFilter::All,
            filter_text: String::new(),
            filter_editing: false,
            help_open: false,
            help_offset: 0,
            stop_target: None,
            stop_confirmed: false,
            corrupt_open: false,
            corrupt_selected: 0,
            corrupt_scroll: 0,
            corrupt_confirm: None,
            ignored_corrupt: BTreeSet::new(),
            action_error: String::new(),
            action_message: String::new(),
            focus: PaneFocus::List,
            selected_id: None,
            selected_state_dir: None,
            list_scroll: 0,
            project_scroll: 0,
            detail_offset: 0,
            error: String::new(),
            updated: "pending".to_string(),
            next_refresh: now,
            loaded: false,
            motion: true,
            message_until: now,
            changed: BTreeMap::new(),
            pending: None,
            pending_osc52: None,
            terminal_available: Self::terminal_integration_available(),
            mouse_regions: Vec::new(),
            lang,
            lang_override,
            preferences_path,
            startup_warnings,
        }
    }

    pub fn toggle_language(&mut self) {
        self.lang = self.lang.toggle();
        let mut save_failed = false;
        if self.lang_override.is_none()
            && let Some(ref path) = self.preferences_path
        {
            if save_language_preference(self.lang, Some(path)).is_err() {
                save_failed = true;
            } else {
                self.startup_warnings.clear();
            }
        }
        self.set_message(i18n::msg_lang_switched(
            self.lang,
            self.lang_override,
            save_failed,
        ));
    }

    pub fn record_state_dir(&self, record: &Value) -> String {
        let explicit = str_val(record, "state_dir");
        if !explicit.is_empty() {
            return explicit.to_string();
        }
        self.store
            .as_ref()
            .map(|s| s.root.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    pub fn record_key(&self, record: &Value) -> (String, String) {
        let sd = if self.global_mode {
            self.record_state_dir(record)
        } else {
            String::new()
        };
        (sd, str_val(record, "session_id").to_string())
    }

    fn store_for_state_dir(
        &self,
        state_dir: Option<&str>,
    ) -> std::result::Result<StateStore, String> {
        if !self.global_mode
            && let Some(ref s) = self.store
        {
            return Ok(s.clone());
        }
        if let Some(sd) = state_dir.filter(|s| !s.is_empty()) {
            if let Some(ref s) = self.store
                && s.root.to_string_lossy() == sd
            {
                return Ok(s.clone());
            }
            return StateStore::new(PathBuf::from(sd), false).map_err(|e| e.message);
        }
        if let Some(ref s) = self.store {
            return Ok(s.clone());
        }
        Err(i18n::msg_ledger_unknown(self.lang).to_string())
    }

    pub fn selected_project_summary(&self) -> Option<&ProjectSummary> {
        let key = self.selected_project_key.as_deref()?;
        self.projects.iter().find(|p| p.state_dir == key)
    }

    pub fn all_project_entries(&self) -> Vec<ProjectListEntry> {
        let mut out = Vec::with_capacity(self.projects.len() + 1);
        out.push(ProjectListEntry {
            key: None,
            name: i18n::all_projects_label(self.lang).to_string(),
            repo_root: String::new(),
            pinned: false,
            is_current: false,
            active_count: self.projects.iter().map(|p| p.active_count).sum(),
            blocked_count: self.projects.iter().map(|p| p.blocked_count).sum(),
            expired_count: self.projects.iter().map(|p| p.expired_count).sum(),
            active_corrupt_count: self.projects.iter().map(|p| p.active_corrupt_count).sum(),
            residual_worktree_count: self
                .projects
                .iter()
                .map(|p| p.residual_worktree_count)
                .sum(),
            error: String::new(),
        });
        for p in &self.projects {
            out.push(ProjectListEntry {
                key: Some(p.state_dir.clone()),
                name: p.name.clone(),
                repo_root: p.repo_root.clone(),
                pinned: p.pinned,
                is_current: p.is_current == Some(true),
                active_count: p.active_count,
                blocked_count: p.blocked_count,
                expired_count: p.expired_count,
                active_corrupt_count: p.active_corrupt_count,
                residual_worktree_count: p.residual_worktree_count,
                error: p.error.clone(),
            });
        }
        out
    }

    pub fn picker_entries(&self) -> Vec<ProjectListEntry> {
        let entries = self.all_project_entries();
        let q = self.project_picker_query.trim().to_lowercase();
        if q.is_empty() {
            return entries;
        }
        entries
            .into_iter()
            .filter(|e| {
                e.name.to_lowercase().contains(&q)
                    || (e.key.is_none() && ("all".contains(&q) || "全部".contains(&q)))
                    || short_path(&e.repo_root).to_lowercase().contains(&q)
                    || e.repo_root.to_lowercase().contains(&q)
            })
            .collect()
    }

    pub fn select_project(&mut self, key: Option<String>) {
        if !self.global_mode || key == self.selected_project_key {
            return;
        }
        self.selected_project_key = key;
        self.selected_id = None;
        self.selected_state_dir = None;
        self.list_scroll = 0;
        self.detail_offset = 0;
        self.history_limit = 30;
        self.loading_more_history = false;
        self.corrupt_selected = 0;
        self.corrupt_scroll = 0;
        self.worktrees_selected = 0;
        self.worktrees_scroll = 0;
        self.worktrees_confirm = None;
        self.apply_cached_view();
        self.select(0);
        self.next_refresh = Instant::now();
    }

    pub fn step_project(&mut self, delta: isize) {
        if !self.global_mode {
            return;
        }
        let entries = self.all_project_entries();
        if entries.len() <= 1 {
            return;
        }
        let current = entries
            .iter()
            .position(|e| e.key == self.selected_project_key)
            .unwrap_or(0);
        let len = entries.len() as isize;
        let next = ((current as isize + delta).rem_euclid(len)) as usize;
        self.select_project(entries[next].key.clone());
    }

    pub fn apply_cached_view(&mut self) {
        if !self.global_mode {
            return;
        }
        if let Some(ref key) = self.selected_project_key
            && let Some(cached) = self.project_cache.get(key)
        {
            self.sessions = cached.sessions.clone();
            self.history_records = cached.history.clone();
            self.history_total = Some(cached.history_total);
            self.corrupt = cached.corrupt.clone();
            self.residual_worktrees = cached.residual_worktrees.clone();
            self.error = self
                .selected_project_summary()
                .filter(|s| !s.error.is_empty())
                .map(|s| i18n::msg_project_unreadable(&s.error, self.lang))
                .unwrap_or_default();
            return;
        }

        let mut sessions = Vec::new();
        let mut history = Vec::new();
        let mut corrupt = Vec::new();
        let mut residuals = Vec::new();
        let mut history_total = 0usize;
        let mut any_history_loaded = false;

        for p in &self.projects {
            let Some(cached) = self.project_cache.get(&p.state_dir) else {
                continue;
            };
            sessions.extend(cached.sessions.iter().cloned());
            corrupt.extend(cached.corrupt.iter().cloned());
            residuals.extend(cached.residual_worktrees.iter().cloned());
            if cached.history_loaded {
                any_history_loaded = true;
                history.extend(cached.history.iter().cloned());
                history_total += cached.history_total;
            }
        }
        sessions.sort_by_key(active_attention_sort_key);
        history.sort_by(|a, b| {
            let ta = parse_time(str_val(a, "finished_at")).ok();
            let tb = parse_time(str_val(b, "finished_at")).ok();
            (tb, str_val(b, "session_id")).cmp(&(ta, str_val(a, "session_id")))
        });
        if self.history_limit > 0 && history.len() > self.history_limit {
            history.truncate(self.history_limit);
        }
        self.sessions = sessions;
        self.history_records = history;
        self.history_total = any_history_loaded.then_some(history_total);
        self.corrupt = corrupt;
        self.residual_worktrees = residuals;
        self.error.clear();
    }

    pub fn filtered_records(&self) -> Vec<Value> {
        let base = if self.history_view {
            &self.history_records
        } else {
            &self.sessions
        };
        let mut items: Vec<Value> = base
            .iter()
            .filter(|item| {
                if !self.history_view {
                    return true;
                }
                match self.history_filter {
                    HistoryFilter::All => true,
                    HistoryFilter::Completed => str_val(item, "result") == "completed",
                    HistoryFilter::Unfinished => str_val(item, "result") != "completed",
                }
            })
            .filter(|item| {
                if self.filter_text.is_empty() {
                    return true;
                }
                let needle = self.filter_text.to_lowercase();
                let mut hay = format!(
                    "{} {} {} {} {} {} {}",
                    str_val(item, "project"),
                    str_val(item, "session_id"),
                    str_val(item, "task"),
                    str_val(item, "summary"),
                    str_val(item, "note"),
                    str_val(item, "agent"),
                    str_val(item, "branch")
                );
                for s in vec_str_val(item, "write_scopes") {
                    hay.push(' ');
                    hay.push_str(&s);
                }
                for s in vec_str_val(item, "held_scopes") {
                    hay.push(' ');
                    hay.push_str(&s);
                }
                hay.to_lowercase().contains(&needle)
            })
            .cloned()
            .collect();
        items.shrink_to_fit();
        items
    }

    pub fn index_in(&self, records: &[Value]) -> usize {
        if self.global_mode
            && let Some(ref sd) = self.selected_state_dir
            && let Some(ref sid) = self.selected_id
            && let Some(idx) = records
                .iter()
                .position(|r| str_val(r, "session_id") == sid && self.record_state_dir(r) == *sd)
        {
            return idx;
        }
        if let Some(ref sid) = self.selected_id
            && let Some(idx) = records.iter().position(|r| str_val(r, "session_id") == sid)
        {
            return idx;
        }
        0
    }

    pub fn select(&mut self, index: isize) {
        let records = self.filtered_records();
        let (identifier, state_dir) = if records.is_empty() {
            (None, None)
        } else {
            let clamped = index.clamp(0, records.len() as isize - 1) as usize;
            let rec = &records[clamped];
            (
                Some(str_val(rec, "session_id").to_string()),
                Some(self.record_state_dir(rec)),
            )
        };
        if identifier != self.selected_id || state_dir != self.selected_state_dir {
            self.detail_offset = 0;
        }
        self.selected_id = identifier;
        self.selected_state_dir = state_dir;
    }

    fn effective_history_limit(&self) -> usize {
        if self.history_view
            && (self.history_filter != HistoryFilter::All || !self.filter_text.is_empty())
        {
            match self.history_total {
                None => return 0,
                Some(total) if self.history_limit == 0 || self.history_records.len() < total => {
                    return 0;
                }
                _ if self.refresh_history_limit == 0 => return 0,
                _ => {}
            }
        }
        self.history_limit
    }

    fn needs_full_history_for_filter(&self) -> bool {
        if !self.history_view
            || (self.history_filter == HistoryFilter::All && self.filter_text.is_empty())
        {
            return false;
        }
        match self.history_total {
            None => true,
            Some(total) => self.history_records.len() < total,
        }
    }

    fn ensure_filtered_history(&mut self) {
        if self.needs_full_history_for_filter() {
            self.next_refresh = Instant::now();
            if self.loaded && self.pending.is_none() {
                self.refresh();
            }
        }
    }

    pub fn start_job<F>(&mut self, kind: JobKind, op: F)
    where
        F: FnOnce() -> std::result::Result<JobPayload, String> + Send + 'static,
    {
        if self.pending.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.pending = Some(PendingJob {
            kind,
            rx,
            started: Instant::now(),
        });
        thread::Builder::new()
            .name(format!("coord-{kind:?}"))
            .spawn(move || {
                let _ = tx.send(op());
            })
            .ok();
    }

    pub fn refresh(&mut self) {
        let requested_limit = self.effective_history_limit();
        if self.pending.is_none() {
            self.refresh_history_limit = requested_limit;
        }
        if self.global_mode {
            let selected_key = self.selected_project_key.clone();
            let need_history = self.history_view;
            let current_repo = self.current_repo.clone();
            let current_state_dir = self.current_state_dir.clone();
            self.start_job(JobKind::Refresh, move || {
                let (projects, warnings) = discover_projects(
                    current_repo.as_deref(),
                    current_state_dir.as_deref(),
                    None,
                    false,
                );
                let current_key = current_state_dir
                    .as_ref()
                    .map(|p| p.to_string_lossy().into_owned());
                let shared_hist = if selected_key.is_none() && need_history {
                    Some(requested_limit)
                } else {
                    None
                };
                let snapshots = collect_project_snapshots(
                    &projects,
                    shared_hist,
                    None,
                    None,
                    None,
                    true,
                    false,
                );
                let mut summaries = Vec::with_capacity(projects.len());
                let mut cache = BTreeMap::new();
                for (project, mut snap) in projects.iter().zip(snapshots) {
                    let key = project.state_dir.to_string_lossy().into_owned();
                    let mut hist_loaded = shared_hist.is_some();
                    if need_history && selected_key.as_deref() == Some(key.as_str()) {
                        snap = list_project_snapshot(
                            project,
                            Some(requested_limit),
                            None,
                            None,
                            None,
                            true,
                        );
                        hist_loaded = true;
                    }
                    snap.summary.is_current = Some(current_key.as_deref() == Some(key.as_str()));
                    summaries.push(snap.summary);
                    cache.insert(
                        key,
                        CachedProjectData {
                            sessions: snap.sessions,
                            history: snap.history,
                            history_total: snap.history_total,
                            history_loaded: hist_loaded,
                            corrupt: snap.corrupt,
                            residual_worktrees: snap.residual_worktrees,
                        },
                    );
                }
                summaries.sort_by_key(project_sort_key);
                Ok(JobPayload::GlobalRefresh {
                    projects: summaries,
                    cache,
                    warnings,
                })
            });
        } else if let Some(store) = self.store.clone() {
            let current_repo = self.current_repo.clone();
            self.start_job(JobKind::Refresh, move || {
                let raw = list_command(
                    &store,
                    &ListOptions {
                        history_limit: Some(requested_limit),
                        result_filter: None,
                        agent_filter: None,
                        grep_filter: None,
                        repo: None,
                        include_worktrees: false,
                        scan_all_corrupt: false,
                    },
                )
                .map_err(|e| e.message)?;
                let repo_root = current_repo.or_else(|| {
                    (store.root.file_name().and_then(|n| n.to_str()) == Some(".agent-coordination"))
                        .then(|| store.root.parent().map(Path::to_path_buf))
                        .flatten()
                });
                let residuals = if let Some(root) = repo_root
                    && worktrees_dir(&root).is_some()
                {
                    let sessions = raw
                        .get("sessions")
                        .and_then(|v| v.as_array())
                        .cloned()
                        .unwrap_or_default();
                    let project = crate::registry::Project {
                        name: root
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| "repo".to_string()),
                        repo_root: root,
                        state_dir: store.root.clone(),
                        pinned: false,
                        last_seen_at: String::new(),
                        sources: Vec::new(),
                        exists: true,
                    };
                    inspect_residual_worktrees(&project, &sessions, Some(&store))
                } else {
                    Vec::new()
                };
                Ok(JobPayload::SingleRefresh {
                    raw,
                    residual_worktrees: residuals,
                })
            });
        }
    }

    pub fn set_message(&mut self, text: impl Into<String>) {
        self.action_message = text.into();
        self.message_until = Instant::now() + MESSAGE_DURATION;
    }

    fn mark_changes(&mut self, previous: &[Value], next: &[Value], now: Instant) {
        if !self.loaded {
            return;
        }
        let mut prev_map = BTreeMap::new();
        for rec in previous {
            prev_map.insert(self.record_key(rec), rec);
        }
        const FIELDS: &[&str] = &[
            "status",
            "result",
            "task",
            "note",
            "summary",
            "blocked_by",
            "held_scopes",
            "write_scopes",
            "branch",
        ];
        for rec in next {
            let key = self.record_key(rec);
            let changed = match prev_map.get(&key) {
                None => true,
                Some(old) => FIELDS.iter().any(|f| old.get(*f) != rec.get(*f)),
            };
            if changed {
                self.changed.insert(key, now + HIGHLIGHT_DURATION);
            }
        }
    }

    pub fn corrupt_key(item: &CorruptEntry) -> (String, String, String, String) {
        (
            item.state_dir.clone().unwrap_or_default(),
            item.location
                .clone()
                .unwrap_or_else(|| "active".to_string()),
            item.file.clone(),
            item.error.clone(),
        )
    }

    pub fn visible_corrupt(&self, location: Option<&str>) -> Vec<CorruptEntry> {
        self.corrupt
            .iter()
            .filter(|item| {
                let loc = if item.location.as_deref() == Some("history") {
                    "history"
                } else {
                    "active"
                };
                location.is_none_or(|l| l == loc)
                    && !self.ignored_corrupt.contains(&Self::corrupt_key(item))
            })
            .cloned()
            .collect()
    }

    pub fn residual_for_record(&self, record: &Value) -> Option<&ResidualWorktree> {
        if str_val(record, "finished_at").is_empty() || self.residual_worktrees.is_empty() {
            return None;
        }
        let raw_wt = str_val(record, "worktree");
        let rec_wt = canonicalize_clean(Path::new(raw_wt))
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|_| raw_wt.to_string());
        let rec_state = self.record_state_dir(record);
        self.residual_worktrees.iter().find(|item| {
            item.worktree == rec_wt && (rec_state.is_empty() || item.state_dir == rec_state)
        })
    }

    pub fn poll(&mut self) -> bool {
        let now = Instant::now();
        let mut dirty = false;
        if !self.action_message.is_empty() && now >= self.message_until {
            self.action_message.clear();
            dirty = true;
        }
        let prev_changed = self.changed.len();
        self.changed.retain(|_, &mut end| end > now);
        if self.changed.len() != prev_changed {
            dirty = true;
        }

        let Some(ref pending) = self.pending else {
            return dirty;
        };
        let Ok(outcome) = pending.rx.try_recv() else {
            return dirty;
        };
        let kind = pending.kind;
        self.pending = None;

        match outcome {
            Err(err) => {
                if kind == JobKind::Refresh {
                    self.error = i18n::msg_refresh_failed(&err, self.lang);
                } else {
                    let localized = i18n::localize_integration_error(&err, self.lang);
                    self.action_error = i18n::msg_action_failed(kind, &localized, self.lang);
                }
            }
            Ok(payload) => match payload {
                JobPayload::GlobalRefresh {
                    projects,
                    cache,
                    warnings,
                } => {
                    let mut prev = self.sessions.clone();
                    prev.extend(self.history_records.iter().cloned());
                    self.projects = projects;
                    self.project_cache = cache;
                    self.project_warnings = warnings;
                    if let Some(ref sel) = self.selected_project_key
                        && !self.projects.iter().any(|p| &p.state_dir == sel)
                    {
                        self.selected_project_key = None;
                    }
                    self.apply_cached_view();
                    let mut next = self.sessions.clone();
                    next.extend(self.history_records.iter().cloned());
                    self.mark_changes(&prev, &next, now);
                    self.finalize_refresh_state();
                }
                JobPayload::SingleRefresh {
                    raw,
                    residual_worktrees,
                } => {
                    let mut prev = self.sessions.clone();
                    prev.extend(self.history_records.iter().cloned());
                    let new_sessions = raw
                        .get("sessions")
                        .and_then(|v| v.as_array())
                        .cloned()
                        .unwrap_or_default();
                    let new_history = raw
                        .get("history")
                        .and_then(|v| v.as_array())
                        .cloned()
                        .unwrap_or_default();
                    let mut next = new_sessions.clone();
                    next.extend(new_history.iter().cloned());
                    self.mark_changes(&prev, &next, now);
                    self.sessions = new_sessions;
                    self.history_records = new_history;
                    self.history_total = raw
                        .get("history_total")
                        .and_then(|v| v.as_u64())
                        .map(|n| n as usize);
                    self.corrupt = raw
                        .get("corrupt")
                        .cloned()
                        .and_then(|v| serde_json::from_value(v).ok())
                        .unwrap_or_default();
                    self.residual_worktrees = residual_worktrees;
                    self.error.clear();
                    self.finalize_refresh_state();
                }
                JobPayload::Copied { label, osc52 } => {
                    if let Some(seq) = osc52 {
                        self.pending_osc52 = Some(seq);
                    }
                    self.set_message(i18n::msg_copied(&label, self.lang));
                }
                JobPayload::OpenedTerminal { label, provider } => {
                    let provider_name = if self.lang == Lang::Zh && provider == "terminal" {
                        "终端"
                    } else {
                        provider
                    };
                    self.set_message(i18n::msg_opened_terminal(provider_name, &label, self.lang));
                }
                JobPayload::Quarantined(count) => {
                    self.set_message(i18n::msg_quarantined(count, self.lang));
                }
                JobPayload::Reclaimed { reclaimed, skipped } => {
                    self.set_message(i18n::msg_reclaimed(reclaimed, skipped, self.lang));
                }
                JobPayload::Finished => {
                    self.set_message(i18n::msg_abandoned_lease(self.lang));
                }
            },
        }

        if kind == JobKind::Refresh {
            if self.refresh_history_limit != self.effective_history_limit() {
                self.next_refresh = Instant::now();
            } else {
                self.loading_more_history = false;
                self.next_refresh = now + REFRESH_INTERVAL;
            }
        } else if matches!(
            kind,
            JobKind::Finish | JobKind::Quarantine | JobKind::ReclaimWorktrees
        ) {
            self.refresh();
        }
        true
    }

    fn finalize_refresh_state(&mut self) {
        self.terminal_available = Self::terminal_integration_available();
        let current_corrupt: BTreeSet<(String, String, String, String)> =
            self.corrupt.iter().map(Self::corrupt_key).collect();
        self.ignored_corrupt.retain(|k| current_corrupt.contains(k));
        if self.corrupt.is_empty() {
            self.corrupt_open = false;
            self.corrupt_confirm = None;
            self.corrupt_selected = 0;
        } else {
            self.corrupt_selected = self.corrupt_selected.min(self.corrupt.len() - 1);
        }
        if self.residual_worktrees.is_empty() {
            self.worktrees_open = false;
            self.worktrees_confirm = None;
            self.worktrees_selected = 0;
        } else {
            self.worktrees_selected = self
                .worktrees_selected
                .min(self.residual_worktrees.len() - 1);
        }
        self.loaded = true;
        self.updated = Local::now().format("%H:%M:%S").to_string();
        let idx = self.index_in(&self.filtered_records()) as isize;
        self.select(idx);
    }

    pub fn animation_tick(&self) -> (Option<usize>, Option<usize>) {
        let busy_frame = self.pending.as_ref().and_then(|pending| {
            let elapsed = pending.started.elapsed();
            if elapsed < LOADING_DELAY {
                None
            } else if self.motion {
                Some(((elapsed.as_secs_f64() / 0.12) as usize) % SPINNER.len() + 1)
            } else {
                Some(0)
            }
        });
        let overlay_active = self.help_open
            || self.corrupt_open
            || self.worktrees_open
            || self.project_picker_open
            || self.stop_target.is_some();
        let has_working = self.motion
            && !self.history_view
            && !overlay_active
            && self.sessions.iter().any(|rec| {
                str_val(rec, "status") == "working"
                    && rec.get("expired").and_then(|v| v.as_bool()) != Some(true)
            });
        let working_frame = has_working.then(|| {
            let secs = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs_f64())
                .unwrap_or(0.0);
            ((secs / 0.18) as usize) % SPINNER.len()
        });
        (busy_frame, working_frame)
    }

    pub fn busy_label(&self) -> String {
        let Some(ref pending) = self.pending else {
            return String::new();
        };
        let elapsed = pending.started.elapsed();
        if elapsed < LOADING_DELAY {
            return String::new();
        }
        let symbol = if self.motion {
            SPINNER[((elapsed.as_secs_f64() / 0.12) as usize) % SPINNER.len()]
        } else {
            '…'
        };
        format!("{symbol} {}", pending.kind.busy_text_for(self.lang))
    }

    fn maybe_load_more_history(&mut self) {
        let records = self.filtered_records();
        if !self.history_view || records.is_empty() || self.index_in(&records) < records.len() - 1 {
            return;
        }
        let total = self.history_total.unwrap_or(0);
        if self.history_limit == 0
            || self.history_records.len() >= total
            || self.loading_more_history
        {
            return;
        }
        self.history_limit += 30;
        self.next_refresh = Instant::now();
        self.loading_more_history = true;
        self.set_message(i18n::msg_loading_more_history(
            self.history_limit,
            self.lang,
        ));
    }

    fn scroll_list(&mut self, delta: isize) {
        let current = self.index_in(&self.filtered_records()) as isize;
        self.select(current + delta);
        if delta > 0 {
            self.maybe_load_more_history();
        }
    }

    fn cycle_focus(&mut self, reverse: bool) {
        let order: &[PaneFocus] = if self.global_mode && self.last_sidebar_visible {
            &[PaneFocus::Projects, PaneFocus::List, PaneFocus::Detail]
        } else {
            &[PaneFocus::List, PaneFocus::Detail]
        };
        let pos = order.iter().position(|&f| f == self.focus).unwrap_or(0) as isize;
        let step = if reverse { -1 } else { 1 };
        let next = (pos + step).rem_euclid(order.len() as isize) as usize;
        self.focus = order[next];
    }

    fn start_terminal_open(&mut self, worktree: String, label: String, argv: Option<Vec<String>>) {
        self.action_error.clear();
        self.action_message.clear();
        if self.pending.is_some() {
            self.set_message(i18n::msg_wait_current_action(self.lang));
            return;
        }
        let (config, _) = load_config();
        let term_cfg = config.terminal;
        self.start_job(JobKind::TerminalOpen, move || {
            let (lbl, provider) = open_in_terminal(&term_cfg, &worktree, &label, argv.as_deref())?;
            Ok(JobPayload::OpenedTerminal {
                label: lbl,
                provider,
            })
        });
    }

    pub fn terminal_integration_available() -> bool {
        let (config, _) = load_config();
        detect_terminal_provider(&config.terminal).is_some()
    }

    pub fn handle_mouse(&mut self, event: MouseEvent) -> bool {
        let x = event.column;
        let y = event.row;
        let click = matches!(event.kind, MouseEventKind::Down(MouseButton::Left));
        let scroll: isize = match event.kind {
            MouseEventKind::ScrollUp => -1,
            MouseEventKind::ScrollDown => 1,
            _ => 0,
        };
        if !click && scroll == 0 {
            return true;
        }
        let regions = self.mouse_regions.clone();
        for reg in regions.into_iter().rev() {
            if !(reg.x <= x && x < reg.right && reg.y <= y && y < reg.bottom) {
                continue;
            }
            match reg.action {
                MouseAction::FocusPane(pane) => {
                    self.focus = pane;
                    if scroll != 0 {
                        match pane {
                            PaneFocus::Detail => {
                                let next = self.detail_offset as isize + scroll * 3;
                                self.detail_offset = next.max(0) as usize;
                            }
                            PaneFocus::List => self.scroll_list(scroll),
                            PaneFocus::Projects => self.step_project(scroll),
                        }
                    }
                    return true;
                }
                MouseAction::SelectSession(idx) => {
                    if click {
                        self.focus = PaneFocus::List;
                        self.select(idx as isize);
                    } else if scroll != 0 {
                        self.focus = PaneFocus::List;
                        self.scroll_list(scroll);
                    }
                    return true;
                }
                MouseAction::SelectProject(key) => {
                    if click {
                        self.select_project(key);
                        self.focus = PaneFocus::List;
                    } else if scroll != 0 {
                        self.focus = PaneFocus::Projects;
                        self.step_project(scroll);
                    }
                    return true;
                }
                MouseAction::PickerProject(key) => {
                    if click {
                        self.project_picker_open = false;
                        self.project_picker_query.clear();
                        self.select_project(key);
                        self.focus = PaneFocus::List;
                    } else if scroll != 0 {
                        let len = self.picker_entries().len();
                        if len > 0 {
                            let next = (self.project_picker_selected as isize + scroll)
                                .clamp(0, len as isize - 1)
                                as usize;
                            self.project_picker_selected = next;
                        }
                    }
                    return true;
                }
                MouseAction::SelectWorktree(idx) => {
                    if click {
                        self.worktrees_selected = idx;
                    } else if scroll != 0 && !self.residual_worktrees.is_empty() {
                        let next = (self.worktrees_selected as isize + scroll)
                            .clamp(0, self.residual_worktrees.len() as isize - 1)
                            as usize;
                        self.worktrees_selected = next;
                    }
                    return true;
                }
                MouseAction::SelectCorrupt(idx) => {
                    if click {
                        self.corrupt_selected = idx;
                    } else if scroll != 0 && !self.corrupt.is_empty() {
                        let next = (self.corrupt_selected as isize + scroll)
                            .clamp(0, self.corrupt.len() as isize - 1)
                            as usize;
                        self.corrupt_selected = next;
                    }
                    return true;
                }
                MouseAction::ScrollPicker => {
                    if scroll != 0 {
                        let len = self.picker_entries().len();
                        if len > 0 {
                            let next = (self.project_picker_selected as isize + scroll)
                                .clamp(0, len as isize - 1)
                                as usize;
                            self.project_picker_selected = next;
                        }
                    }
                    return true;
                }
                MouseAction::ScrollWorktrees => {
                    if scroll != 0 && !self.residual_worktrees.is_empty() {
                        let next = (self.worktrees_selected as isize + scroll)
                            .clamp(0, self.residual_worktrees.len() as isize - 1)
                            as usize;
                        self.worktrees_selected = next;
                    }
                    return true;
                }
                MouseAction::ScrollCorrupt => {
                    if scroll != 0 && !self.corrupt.is_empty() {
                        let next = (self.corrupt_selected as isize + scroll)
                            .clamp(0, self.corrupt.len() as isize - 1)
                            as usize;
                        self.corrupt_selected = next;
                    }
                    return true;
                }
                MouseAction::ScrollHelp => {
                    if scroll != 0 {
                        let next = self.help_offset as isize + scroll * 2;
                        self.help_offset = next.max(0) as usize;
                    }
                    return true;
                }
                MouseAction::TriggerKey(code) => {
                    if click {
                        return self.handle_key(KeyEvent::new(code, KeyModifiers::NONE));
                    }
                    return true;
                }
            }
        }
        true
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> bool {
        let code = key.code;
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);

        if ctrl && code == KeyCode::Char('l') {
            return true;
        }

        if let Some(target) = self.stop_target.clone() {
            match code {
                KeyCode::Esc | KeyCode::Char('n' | 'q') => {
                    self.stop_target = None;
                }
                KeyCode::Tab | KeyCode::BackTab | KeyCode::Left | KeyCode::Right => {
                    self.stop_confirmed = !self.stop_confirmed;
                }
                KeyCode::Char('y') | KeyCode::Enter
                    if self.stop_confirmed || code == KeyCode::Char('y') =>
                {
                    if self.pending.is_some() {
                        return true;
                    }
                    self.stop_target = None;
                    let state_dir = str_val(&target, "state_dir");
                    let sid = str_val(&target, "session_id").to_string();
                    match self.store_for_state_dir((!state_dir.is_empty()).then_some(state_dir)) {
                        Ok(target_store) => {
                            self.start_job(JobKind::Finish, move || {
                                finish_command(
                                    &sid,
                                    FinishResult::Abandoned,
                                    Some("Abandoned manually from coord dashboard.".to_string()),
                                    &target_store,
                                )
                                .map(|_| JobPayload::Finished)
                                .map_err(|e| e.message)
                            });
                        }
                        Err(err) => self.action_error = err,
                    }
                }
                KeyCode::Enter => {
                    self.stop_target = None;
                }
                _ => {}
            }
            return true;
        }

        if self.project_picker_open {
            let entries = self.picker_entries();
            match code {
                KeyCode::Esc => {
                    self.project_picker_open = false;
                    self.project_picker_query.clear();
                }
                KeyCode::Enter => {
                    if !entries.is_empty() {
                        let chosen = &entries[self.project_picker_selected.min(entries.len() - 1)];
                        let key = chosen.key.clone();
                        self.project_picker_open = false;
                        self.project_picker_query.clear();
                        self.select_project(key);
                        self.focus = PaneFocus::List;
                    } else {
                        self.project_picker_open = false;
                    }
                }
                KeyCode::Down | KeyCode::Char('n')
                    if (code == KeyCode::Down || ctrl) && !entries.is_empty() =>
                {
                    self.project_picker_selected =
                        (self.project_picker_selected + 1) % entries.len();
                }
                KeyCode::Up | KeyCode::Char('p')
                    if (code == KeyCode::Up || ctrl) && !entries.is_empty() =>
                {
                    self.project_picker_selected =
                        (self.project_picker_selected + entries.len() - 1) % entries.len();
                }
                KeyCode::Backspace => {
                    self.project_picker_query.pop();
                    self.project_picker_selected = 0;
                    self.picker_scroll = 0;
                }
                KeyCode::Char(ch) if !ctrl && !ch.is_control() => {
                    self.project_picker_query.push(ch);
                    self.project_picker_selected = 0;
                    self.picker_scroll = 0;
                }
                _ => {}
            }
            return true;
        }

        if self.worktrees_open {
            if let Some(confirm) = self.worktrees_confirm.clone() {
                match code {
                    KeyCode::Esc | KeyCode::Char('n' | 'q') => {
                        self.worktrees_confirm = None;
                    }
                    KeyCode::Char('y') | KeyCode::Enter => {
                        if self.pending.is_some() {
                            return true;
                        }
                        self.worktrees_confirm = None;
                        self.action_error.clear();
                        let targets: Vec<ResidualWorktree> = match confirm {
                            WorktreeConfirmMode::One(target) => vec![*target],
                            WorktreeConfirmMode::All => self
                                .residual_worktrees
                                .iter()
                                .filter(|w| w.status == "reclaimable")
                                .cloned()
                                .collect(),
                        };
                        let lang = self.lang;
                        self.start_job(JobKind::ReclaimWorktrees, move || {
                            let (reclaimed, skipped, errors) =
                                reclaim_worktrees_locked(&targets, false);
                            if let Some(first) = errors.first() {
                                return Err(format!("{}: {}", first.worktree, first.error));
                            }
                            if reclaimed.is_empty()
                                && let Some(skip) = skipped.first()
                            {
                                return Err(i18n::msg_skipped_worktree(
                                    &skip.branch,
                                    &skip.reason,
                                    lang,
                                ));
                            }
                            Ok(JobPayload::Reclaimed {
                                reclaimed: reclaimed.len(),
                                skipped: skipped.len(),
                            })
                        });
                    }
                    _ => {}
                }
                return true;
            }

            let len = self.residual_worktrees.len();
            match code {
                KeyCode::Esc | KeyCode::Char('q' | 'w') => {
                    self.worktrees_open = false;
                    self.worktrees_confirm = None;
                }
                KeyCode::Down | KeyCode::Char('j') if len > 0 => {
                    self.worktrees_selected = (self.worktrees_selected + 1).min(len - 1);
                }
                KeyCode::Up | KeyCode::Char('k') if len > 0 => {
                    self.worktrees_selected = self.worktrees_selected.saturating_sub(1);
                }
                KeyCode::Char('c') if len > 0 => {
                    if self.pending.is_some() {
                        self.set_message(i18n::msg_wait_current_action(self.lang));
                        return true;
                    }
                    let item =
                        self.residual_worktrees[self.worktrees_selected.min(len - 1)].clone();
                    let is_cleanup = item.cleanup_command.is_some();
                    let cmd = item
                        .cleanup_command
                        .clone()
                        .unwrap_or_else(|| item.inspect_command.clone());
                    let lang = self.lang;
                    let label = i18n::worktree_status_label(&item, lang);
                    self.action_error.clear();
                    self.start_job(JobKind::Copy, move || {
                        let osc52 = copy_for_tui(&cmd, lang)?;
                        Ok(JobPayload::Copied {
                            label: if is_cleanup {
                                cmd
                            } else {
                                i18n::msg_inspect_cmd(&label, &cmd, lang)
                            },
                            osc52,
                        })
                    });
                }
                KeyCode::Char('x') | KeyCode::Enter if len > 0 && self.pending.is_none() => {
                    let item =
                        self.residual_worktrees[self.worktrees_selected.min(len - 1)].clone();
                    if item.status == "reclaimable" {
                        self.action_error.clear();
                        self.worktrees_confirm = Some(WorktreeConfirmMode::One(Box::new(item)));
                    } else {
                        let status_label = i18n::worktree_status_label(&item, self.lang);
                        self.action_error =
                            i18n::msg_cannot_reclaim(&item.branch, &status_label, self.lang);
                    }
                }
                KeyCode::Char('X') if len > 0 && self.pending.is_none() => {
                    let reclaimable_count = self
                        .residual_worktrees
                        .iter()
                        .filter(|w| w.status == "reclaimable")
                        .count();
                    if reclaimable_count > 0 {
                        self.action_error.clear();
                        self.worktrees_confirm = Some(WorktreeConfirmMode::All);
                    } else {
                        self.action_error =
                            i18n::msg_no_reclaimable_worktrees(self.lang).to_string();
                    }
                }
                KeyCode::Char('o') if len > 0 => {
                    let item = &self.residual_worktrees[self.worktrees_selected.min(len - 1)];
                    let lbl = tab_label(&item.project, &item.branch);
                    let wt = item.worktree.clone();
                    self.start_terminal_open(wt, lbl, None);
                }
                KeyCode::Char('r') => {
                    self.next_refresh = Instant::now();
                }
                _ => {}
            }
            return true;
        }

        if self.corrupt_open {
            if let Some(confirm) = self.corrupt_confirm.clone() {
                match code {
                    KeyCode::Esc | KeyCode::Char('n' | 'q') => {
                        self.corrupt_confirm = None;
                    }
                    KeyCode::Char('y') | KeyCode::Enter => {
                        if self.pending.is_some() {
                            return true;
                        }
                        self.corrupt_confirm = None;
                        match confirm {
                            CorruptConfirmMode::One(target) => {
                                let loc = if target.location.as_deref() == Some("history") {
                                    "history".to_string()
                                } else {
                                    "active".to_string()
                                };
                                let fname = target.file.clone();
                                match self.store_for_state_dir(target.state_dir.as_deref()) {
                                    Ok(store) => {
                                        self.start_job(JobKind::Quarantine, move || {
                                            let rep = store
                                                .quarantine_corrupt(Some(&loc), Some(&fname))
                                                .map_err(|e| e.message)?;
                                            Ok(JobPayload::Quarantined(rep.quarantined.len()))
                                        });
                                    }
                                    Err(err) => self.action_error = err,
                                }
                            }
                            CorruptConfirmMode::All => {
                                if !self.global_mode || self.selected_project_key.is_some() {
                                    let sd = self.selected_project_key.clone();
                                    match self.store_for_state_dir(sd.as_deref()) {
                                        Ok(store) => {
                                            self.start_job(JobKind::Quarantine, move || {
                                                let rep = store
                                                    .quarantine_corrupt(None, None)
                                                    .map_err(|e| e.message)?;
                                                Ok(JobPayload::Quarantined(rep.quarantined.len()))
                                            });
                                        }
                                        Err(err) => self.action_error = err,
                                    }
                                } else {
                                    let dirs: BTreeSet<String> = self
                                        .corrupt
                                        .iter()
                                        .filter_map(|c| c.state_dir.clone())
                                        .filter(|s| !s.is_empty())
                                        .collect();
                                    self.start_job(JobKind::Quarantine, move || {
                                        let mut total = 0usize;
                                        for dir in dirs {
                                            let store = StateStore::new(PathBuf::from(dir), false)
                                                .map_err(|e| e.message)?;
                                            let rep: QuarantineReport = store
                                                .quarantine_corrupt(None, None)
                                                .map_err(|e| e.message)?;
                                            total += rep.quarantined.len();
                                        }
                                        Ok(JobPayload::Quarantined(total))
                                    });
                                }
                            }
                        }
                    }
                    _ => {}
                }
                return true;
            }

            let len = self.corrupt.len();
            match code {
                KeyCode::Esc | KeyCode::Char('q' | '!') => {
                    self.corrupt_open = false;
                }
                KeyCode::Down | KeyCode::Char('j') if len > 0 => {
                    self.corrupt_selected = (self.corrupt_selected + 1).min(len - 1);
                }
                KeyCode::Up | KeyCode::Char('k') if len > 0 => {
                    self.corrupt_selected = self.corrupt_selected.saturating_sub(1);
                }
                KeyCode::Char('i') if len > 0 => {
                    let item = &self.corrupt[self.corrupt_selected.min(len - 1)];
                    let k = Self::corrupt_key(item);
                    let fname = item.file.clone();
                    if self.ignored_corrupt.remove(&k) {
                        self.set_message(i18n::msg_restored_alert(&fname, self.lang));
                    } else {
                        self.ignored_corrupt.insert(k);
                        self.set_message(i18n::msg_muted_alert(&fname, self.lang));
                    }
                }
                KeyCode::Char('I') if len > 0 => {
                    let mut count = 0usize;
                    for item in &self.corrupt {
                        if item.location.as_deref() == Some("history") {
                            self.ignored_corrupt.insert(Self::corrupt_key(item));
                            count += 1;
                        }
                    }
                    if count > 0 {
                        self.set_message(i18n::msg_muted_history_alerts(count, self.lang));
                    } else {
                        self.set_message(i18n::msg_no_corrupt_history_to_mute(self.lang));
                    }
                }
                KeyCode::Char('x') | KeyCode::Enter if len > 0 && self.pending.is_none() => {
                    let item = self.corrupt[self.corrupt_selected.min(len - 1)].clone();
                    self.corrupt_confirm = Some(CorruptConfirmMode::One(item));
                }
                KeyCode::Char('X') if len > 0 && self.pending.is_none() => {
                    self.corrupt_confirm = Some(CorruptConfirmMode::All);
                }
                _ => {}
            }
            return true;
        }

        if code == KeyCode::Char('?') {
            self.help_open = !self.help_open;
            self.help_offset = 0;
            return true;
        }
        if self.help_open {
            match code {
                KeyCode::Esc => self.help_open = false,
                KeyCode::Char('L') => self.toggle_language(),
                KeyCode::Char('m') => {
                    self.motion = !self.motion;
                    self.set_message(i18n::msg_motion_toggled(self.motion, self.lang));
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    self.help_offset = self.help_offset.saturating_add(1);
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    self.help_offset = self.help_offset.saturating_sub(1);
                }
                KeyCode::PageDown => {
                    self.help_offset = self.help_offset.saturating_add(5);
                }
                KeyCode::PageUp => {
                    self.help_offset = self.help_offset.saturating_sub(5);
                }
                KeyCode::Home => {
                    self.help_offset = 0;
                }
                KeyCode::Char('q') => return false,
                _ => {}
            }
            return true;
        }

        if self.filter_editing {
            match code {
                KeyCode::Esc => {
                    self.filter_text.clear();
                    self.filter_editing = false;
                    self.select(0);
                }
                KeyCode::Enter => {
                    self.filter_editing = false;
                    self.ensure_filtered_history();
                }
                KeyCode::Backspace => {
                    self.filter_text.pop();
                    self.select(0);
                }
                KeyCode::Char(ch) if !ctrl && !ch.is_control() => {
                    self.filter_text.push(ch);
                    self.ensure_filtered_history();
                    self.select(0);
                }
                _ => {}
            }
            return true;
        }

        match code {
            KeyCode::Char('q') | KeyCode::Esc => {
                if code == KeyCode::Esc && !self.filter_text.is_empty() {
                    self.filter_text.clear();
                    self.select(0);
                    return true;
                }
                if let Some(ref p) = self.pending
                    && matches!(
                        p.kind,
                        JobKind::Finish | JobKind::Quarantine | JobKind::ReclaimWorktrees
                    )
                {
                    self.set_message(i18n::msg_writing_ledger(self.lang));
                    return true;
                }
                return false;
            }
            KeyCode::Char('L') => {
                self.toggle_language();
            }
            KeyCode::Char('!') => {
                if !self.corrupt.is_empty() {
                    self.corrupt_open = true;
                    self.corrupt_confirm = None;
                    self.corrupt_selected = self.corrupt_selected.min(self.corrupt.len() - 1);
                } else {
                    self.set_message(i18n::msg_no_corrupt_records(self.lang));
                }
            }
            KeyCode::Char('w') => {
                if !self.residual_worktrees.is_empty() {
                    self.worktrees_open = true;
                    self.worktrees_confirm = None;
                    self.worktrees_selected = self
                        .worktrees_selected
                        .min(self.residual_worktrees.len() - 1);
                } else {
                    self.set_message(i18n::msg_no_residual_worktrees(self.lang));
                }
            }
            KeyCode::Char('p') if self.global_mode => {
                self.project_picker_open = true;
                self.project_picker_query.clear();
                self.picker_scroll = 0;
                let entries = self.all_project_entries();
                self.project_picker_selected = entries
                    .iter()
                    .position(|e| e.key == self.selected_project_key)
                    .unwrap_or(0);
            }
            KeyCode::Char('b') if self.global_mode => {
                self.sidebar_collapsed = !self.sidebar_collapsed;
                if self.sidebar_collapsed && self.focus == PaneFocus::Projects {
                    self.focus = PaneFocus::List;
                }
                self.set_message(i18n::msg_sidebar_toggled(self.sidebar_collapsed, self.lang));
            }
            KeyCode::Char('[') if self.global_mode => self.step_project(-1),
            KeyCode::Char(']') if self.global_mode => self.step_project(1),
            KeyCode::Char(d @ '0'..='9') if self.global_mode => {
                let idx = (d as u8 - b'0') as usize;
                let entries = self.all_project_entries();
                if idx < entries.len() {
                    self.select_project(entries[idx].key.clone());
                }
            }
            KeyCode::Char('c' | 'x' | 'o' | 'g') if self.pending.is_some() => {
                self.set_message(i18n::msg_wait_current_action(self.lang));
            }
            KeyCode::Char('m') => {
                self.motion = !self.motion;
                self.set_message(i18n::msg_motion_toggled(self.motion, self.lang));
            }
            KeyCode::Char('c') => {
                self.action_error.clear();
                self.action_message.clear();
                let records = self.filtered_records();
                if records.is_empty() {
                    self.action_error = i18n::msg_copy_no_session(self.lang).to_string();
                } else {
                    let rec = &records[self.index_in(&records)];
                    let (config, _) = load_config();
                    let agent = {
                        let a = str_val(rec, "agent");
                        if a.is_empty() { "unknown" } else { a }
                    };
                    let native = {
                        let n = str_val(rec, "agent_session_id");
                        (!n.is_empty()).then_some(n)
                    };
                    match resume_argv(agent, native, &config.agents) {
                        Ok(argv) => {
                            let cmd = format_resume_command(str_val(rec, "worktree"), &argv);
                            let lang = self.lang;
                            self.start_job(JobKind::Copy, move || {
                                let osc52 = copy_for_tui(&cmd, lang)?;
                                Ok(JobPayload::Copied { label: cmd, osc52 })
                            });
                        }
                        Err(err) => {
                            let localized = i18n::localize_integration_error(&err, self.lang);
                            self.action_error = i18n::msg_copy_failed(&localized, self.lang);
                        }
                    }
                }
            }
            KeyCode::Char('o') => {
                let records = self.filtered_records();
                if records.is_empty() {
                    self.action_error = i18n::msg_open_no_session(self.lang).to_string();
                } else {
                    let rec = &records[self.index_in(&records)];
                    let wt = str_val(rec, "worktree").to_string();
                    let proj = {
                        let p = str_val(rec, "project");
                        if p.is_empty() {
                            Path::new(&wt)
                                .file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_else(|| "repo".to_string())
                        } else {
                            p.to_string()
                        }
                    };
                    let lbl = tab_label(&proj, str_val(rec, "branch"));
                    self.start_terminal_open(wt, lbl, None);
                }
            }
            KeyCode::Char('g') => {
                let records = self.filtered_records();
                if records.is_empty() {
                    self.action_error = i18n::msg_resume_no_session(self.lang).to_string();
                } else {
                    let rec = &records[self.index_in(&records)];
                    let (config, _) = load_config();
                    let agent = {
                        let a = str_val(rec, "agent");
                        if a.is_empty() { "unknown" } else { a }
                    };
                    let native = {
                        let n = str_val(rec, "agent_session_id");
                        (!n.is_empty()).then_some(n)
                    };
                    match resume_argv(agent, native, &config.agents) {
                        Ok(argv) => {
                            let wt = str_val(rec, "worktree").to_string();
                            let proj = {
                                let p = str_val(rec, "project");
                                if p.is_empty() {
                                    Path::new(&wt)
                                        .file_name()
                                        .map(|n| n.to_string_lossy().into_owned())
                                        .unwrap_or_else(|| "repo".to_string())
                                } else {
                                    p.to_string()
                                }
                            };
                            let lbl = tab_label(agent, &proj);
                            self.start_terminal_open(wt, lbl, Some(argv));
                        }
                        Err(err) => {
                            let localized = i18n::localize_integration_error(&err, self.lang);
                            self.action_error = i18n::msg_resume_failed(&localized, self.lang);
                        }
                    }
                }
            }
            KeyCode::Char('x') if !self.history_view => {
                let records = self.filtered_records();
                if !records.is_empty() {
                    self.stop_target = Some(records[self.index_in(&records)].clone());
                    self.stop_confirmed = false;
                    self.action_error.clear();
                }
            }
            KeyCode::Tab => self.cycle_focus(false),
            KeyCode::BackTab => self.cycle_focus(true),
            KeyCode::Enter if self.focus == PaneFocus::Projects => {
                self.focus = PaneFocus::List;
            }
            KeyCode::Char(ch @ ('h' | 'l')) => {
                let want_history = ch == 'l';
                if want_history != self.history_view {
                    self.history_view = want_history;
                    self.selected_id = None;
                    self.selected_state_dir = None;
                    self.list_scroll = 0;
                    self.detail_offset = 0;
                    if self.global_mode && self.selected_project_key.is_none() && want_history {
                        self.next_refresh = Instant::now();
                    }
                    self.ensure_filtered_history();
                    self.select(0);
                }
            }
            KeyCode::Down | KeyCode::Char('j') => match self.focus {
                PaneFocus::Detail => self.detail_offset += 1,
                PaneFocus::Projects => self.step_project(1),
                PaneFocus::List => self.scroll_list(1),
            },
            KeyCode::Up | KeyCode::Char('k') => match self.focus {
                PaneFocus::Detail => self.detail_offset = self.detail_offset.saturating_sub(1),
                PaneFocus::Projects => self.step_project(-1),
                PaneFocus::List => self.scroll_list(-1),
            },
            KeyCode::Home if self.focus == PaneFocus::List => self.select(0),
            KeyCode::End if self.focus == PaneFocus::List => {
                let len = self.filtered_records().len() as isize;
                self.select(len - 1);
                self.maybe_load_more_history();
            }
            KeyCode::PageDown if self.focus == PaneFocus::Detail => self.detail_offset += 5,
            KeyCode::PageUp if self.focus == PaneFocus::Detail => {
                self.detail_offset = self.detail_offset.saturating_sub(5);
            }
            KeyCode::Char('/') => {
                self.filter_editing = true;
                self.focus = PaneFocus::List;
            }
            KeyCode::Char('f') if self.history_view => {
                self.history_filter = match self.history_filter {
                    HistoryFilter::All => HistoryFilter::Completed,
                    HistoryFilter::Completed => HistoryFilter::Unfinished,
                    HistoryFilter::Unfinished => HistoryFilter::All,
                };
                self.set_message(i18n::msg_history_filter(self.history_filter, self.lang));
                self.ensure_filtered_history();
                self.select(0);
            }
            KeyCode::Char('a') if self.history_view => {
                if self.history_limit == 0 {
                    self.set_message(i18n::msg_already_full_history(self.lang));
                } else {
                    self.history_limit = 0;
                    self.next_refresh = Instant::now();
                    self.loading_more_history = true;
                    self.set_message(i18n::msg_loading_full_history(self.lang));
                }
            }
            KeyCode::Char('r') => {
                self.action_error.clear();
                self.next_refresh = Instant::now();
            }
            _ => {}
        }
        true
    }
}
