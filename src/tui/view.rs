use crate::path_util::short_path;
use crate::time_util::{format_duration, local_day_and_time, utc_now};
use crate::tui::app::{
    CorruptConfirmMode, DashboardApp, HistoryFilter, MouseAction, MouseRegion, PaneFocus,
    ProjectListEntry, SIDEBAR_MIN_WIDTH, SPINNER, StyledLine, WorktreeConfirmMode,
    build_detail_lines, ellipsis, text_width, wrap_lines,
};
use crossterm::event::KeyCode;
use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::style::{Color, Modifier, Style};
use serde_json::Value;

fn style_for(name: &str, no_color: bool) -> Style {
    if no_color {
        return match name {
            "selected" => Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD),
            "title" | "heading" | "blocked" | "scope_pending" => {
                Style::default().add_modifier(Modifier::BOLD)
            }
            "muted" | "border" => Style::default().add_modifier(Modifier::DIM),
            _ => Style::default(),
        };
    }
    match name {
        "title" => Style::default()
            .fg(Color::Blue)
            .add_modifier(Modifier::BOLD),
        "border" => Style::default().fg(Color::DarkGray),
        "heading" => Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::BOLD),
        "muted" => Style::default().fg(Color::DarkGray),
        "working" => Style::default().fg(Color::Blue),
        "blocked" => Style::default().fg(Color::Red),
        "completed" => Style::default().fg(Color::Green),
        "scope_held" => Style::default()
            .fg(Color::Green)
            .add_modifier(Modifier::BOLD),
        "scope_pending" => Style::default()
            .fg(Color::Yellow)
            .add_modifier(Modifier::BOLD),
        "selected" => Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD),
        _ => Style::default(),
    }
}

fn put_str(buf: &mut Buffer, y: u16, x: u16, text: &str, style: Style, max_span: u16) {
    let area = buf.area;
    if y >= area.height || x >= area.width || max_span == 0 {
        return;
    }
    let available = (area.width.saturating_sub(x)).min(max_span) as usize;
    if available == 0 {
        return;
    }
    let clipped = ellipsis(text, available);
    buf.set_string(x, y, clipped, style);
}

#[allow(clippy::too_many_arguments)]
fn draw_frame_box(
    buf: &mut Buffer,
    x: u16,
    y: u16,
    box_w: u16,
    box_h: u16,
    title: &str,
    focused: bool,
    centered: bool,
    hint: &str,
    no_color: bool,
) {
    if box_w < 3 || box_h < 2 {
        return;
    }
    let style = if focused {
        style_for("title", no_color)
    } else {
        style_for("border", no_color)
    };
    let (tl, horiz, tr, vert, bl, br) = if focused {
        ('╔', "═", '╗', "║", '╚', '╝')
    } else {
        ('┌', "─", '┐', "│", '└', '┘')
    };
    let inner = (box_w - 2) as usize;
    let top_bar = format!("{tl}{}{tr}", horiz.repeat(inner));
    put_str(buf, y, x, &top_bar, style, box_w);

    if box_w > 6 {
        let cap = format!(" {} ", ellipsis(title, (box_w - 6) as usize));
        let cap_w = text_width(&cap) as u16;
        let cap_x = if centered {
            x + (box_w.saturating_sub(cap_w)) / 2
        } else {
            x + 2
        };
        put_str(buf, y, cap_x, &cap, style, box_w - 4);
    }

    for row in (y + 1)..(y + box_h - 1) {
        put_str(buf, row, x, vert, style, 1);
        put_str(buf, row, x + box_w - 1, vert, style, 1);
    }
    let bottom_bar = format!("{bl}{}{br}", horiz.repeat(inner));
    put_str(buf, y + box_h - 1, x, &bottom_bar, style, box_w);

    if focused && !hint.is_empty() && box_w > 6 {
        let hint_text = format!(" {} ", ellipsis(hint, (box_w - 6) as usize));
        put_str(buf, y + box_h - 1, x + 2, &hint_text, style, box_w - 4);
    }
}

fn draw_scrollbar(
    buf: &mut Buffer,
    x: u16,
    y: u16,
    size: u16,
    total: usize,
    offset: usize,
    no_color: bool,
) {
    let size_usize = size as usize;
    if size_usize == 0 || total <= size_usize {
        return;
    }
    let thumb = (size_usize * size_usize / total).max(1);
    let start = (size_usize - thumb) * offset / (total - size_usize);
    let style = style_for("muted", no_color);
    for row in 0..size_usize {
        let ch = if (start..start + thumb).contains(&row) {
            "┃"
        } else {
            "│"
        };
        put_str(buf, y + row as u16, x, ch, style, 1);
    }
}

fn project_badge(item: &ProjectListEntry) -> (String, &'static str) {
    let mut parts = Vec::new();
    let mut color_key = "muted";
    if !item.error.is_empty() {
        parts.push("!".to_string());
        color_key = "blocked";
    } else {
        if item.active_count > 0 {
            parts.push(item.active_count.to_string());
            color_key = "working";
        }
        if item.blocked_count > 0 || item.expired_count > 0 {
            parts.push("⊘".to_string());
            color_key = "blocked";
        }
        if item.active_corrupt_count > 0 {
            parts.push("⚠".to_string());
            color_key = "blocked";
        }
        if parts.is_empty() {
            parts.push("·".to_string());
        }
    }
    (parts.join(" "), color_key)
}

fn str_v<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(|x| x.as_str()).unwrap_or("")
}

pub fn draw(frame: &mut Frame<'_>, app: &mut DashboardApp) {
    let area = frame.area();
    let width = area.width;
    let height = area.height;
    let no_color = std::env::var_os("NO_COLOR").is_some();
    let buf = frame.buffer_mut();
    app.mouse_regions.clear();

    macro_rules! push_region {
        ($x:expr, $y:expr, $w:expr, $h:expr, $action:expr $(,)?) => {{
            let rx = $x;
            let ry = $y;
            app.mouse_regions.push(MouseRegion {
                x: rx,
                y: ry,
                right: (rx + $w).min(width),
                bottom: (ry + $h).min(height),
                action: $action,
            });
        }};
    }

    if height < 12 || width < 40 {
        put_str(
            buf,
            0,
            0,
            "COORD: min 40x12 cols/rows",
            Style::default(),
            width,
        );
        put_str(
            buf,
            2,
            0,
            "Resize window; q to quit",
            style_for("muted", no_color),
            width,
        );
        return;
    }

    if let Some(ref target) = app.stop_target.clone() {
        let proj = str_v(target, "project");
        let show_proj = app.global_mode && !proj.is_empty();
        let box_h = if show_proj { 11 } else { 10 };
        let box_w = (width.saturating_sub(2)).min(76);
        let x = (width - box_w) / 2;
        let top = (height.saturating_sub(box_h)) / 2;
        draw_frame_box(
            buf,
            x,
            top,
            box_w,
            box_h,
            "Abandon Active Lease?",
            true,
            false,
            "",
            no_color,
        );
        let mut lines = Vec::new();
        if show_proj {
            lines.push(format!("Project: {proj}"));
        }
        lines.push(str_v(target, "task").to_string());
        lines.push(str_v(target, "session_id").to_string());
        lines.push("Releases coordination scopes and archives as abandoned.".to_string());
        lines.push("Does NOT terminate agent processes or delete worktrees/files.".to_string());
        lines.push(String::new());
        lines.push(String::new());
        lines.push("Tab / ←→ choose · Enter confirm · y abandon · Esc cancel".to_string());
        for (idx, line) in lines.iter().enumerate() {
            put_str(
                buf,
                top + 1 + idx as u16,
                x + 2,
                line,
                Style::default(),
                box_w - 4,
            );
        }
        let btn_row = top + if show_proj { 7 } else { 6 };
        let cancel_lbl = if app.stop_confirmed {
            " Cancel "
        } else {
            "[Cancel]"
        };
        let confirm_lbl = if app.stop_confirmed {
            "[Abandon]"
        } else {
            " Abandon "
        };
        put_str(
            buf,
            btn_row,
            x + 2,
            cancel_lbl,
            style_for("muted", no_color),
            cancel_lbl.len() as u16,
        );
        push_region!(
            x + 2,
            btn_row,
            cancel_lbl.len() as u16,
            1,
            MouseAction::TriggerKey(KeyCode::Char('n')),
        );
        put_str(
            buf,
            btn_row,
            x + 14,
            confirm_lbl,
            style_for("blocked", no_color),
            confirm_lbl.len() as u16,
        );
        push_region!(
            x + 14,
            btn_row,
            confirm_lbl.len() as u16,
            1,
            MouseAction::TriggerKey(KeyCode::Char('y')),
        );
        return;
    }

    if app.project_picker_open {
        let entries = app.picker_entries();
        let box_w = (width.saturating_sub(2)).min(78);
        let box_h = (height.saturating_sub(2)).min((entries.len() as u16 + 6).max(10));
        let x = (width - box_w) / 2;
        let top = (height - box_h) / 2;
        draw_frame_box(
            buf,
            x,
            top,
            box_w,
            box_h,
            "Switch Project",
            true,
            true,
            "",
            no_color,
        );
        let inner_w = box_w - 4;
        put_str(
            buf,
            top + 1,
            x + 2,
            &format!("Search: {}_", app.project_picker_query),
            style_for("title", no_color),
            inner_w,
        );
        let list_top = top + 3;
        let capacity = (box_h.saturating_sub(5)).max(1) as usize;
        let selected_idx = app
            .project_picker_selected
            .min(entries.len().saturating_sub(1));
        let offset = (selected_idx + 1).saturating_sub(capacity);
        for (row_idx, item) in entries.iter().skip(offset).take(capacity).enumerate() {
            let y = list_top + row_idx as u16;
            let is_sel = offset + row_idx == selected_idx;
            let (badge, badge_color) = project_badge(item);
            let wt_text = if item.residual_worktree_count > 0 {
                format!(" wt:{}", item.residual_worktree_count)
            } else {
                String::new()
            };
            let pin = if item.pinned { "* " } else { "  " };
            let prefix = if is_sel { "› " } else { "  " };
            let right_meta = format!(" {badge}{wt_text}");
            let path_str = if !item.repo_root.is_empty() {
                format!("  {}", short_path(&item.repo_root))
            } else {
                format!("  ({} projects)", app.projects.len())
            };
            let left_label = format!("{prefix}{pin}{}", item.name);
            let row_style = if is_sel {
                style_for("selected", no_color)
            } else {
                Style::default()
            };
            put_str(
                buf,
                y,
                x + 2,
                &" ".repeat(inner_w as usize),
                row_style,
                inner_w,
            );
            put_str(buf, y, x + 2, &left_label, row_style, inner_w);
            let used_left = text_width(&ellipsis(&left_label, inner_w as usize)) as u16;
            let right_w = text_width(&right_meta) as u16;
            let path_space = inner_w.saturating_sub(used_left + right_w);
            if path_space > 4 {
                let ps = if is_sel {
                    row_style
                } else {
                    style_for("muted", no_color)
                };
                put_str(buf, y, x + 2 + used_left, &path_str, ps, path_space);
            }
            if inner_w > right_w {
                let bs = if is_sel {
                    row_style
                } else {
                    style_for(badge_color, no_color)
                };
                put_str(buf, y, x + 2 + inner_w - right_w, &right_meta, bs, right_w);
            }
            push_region!(
                x + 2,
                y,
                inner_w,
                1,
                MouseAction::PickerProject(item.key.clone()),
            );
        }
        if entries.is_empty() {
            put_str(
                buf,
                list_top,
                x + 2,
                "No matching projects",
                style_for("muted", no_color),
                inner_w,
            );
        }
        put_str(
            buf,
            top + box_h - 2,
            x + 2,
            "Type to filter · ↑↓ select · Enter switch · Esc close",
            style_for("muted", no_color),
            inner_w,
        );
        return;
    }

    if app.worktrees_open {
        let items = &app.residual_worktrees;
        let box_w = (width.saturating_sub(2)).min(96);
        let box_h = (height.saturating_sub(2)).min((items.len() as u16 * 2 + 6).max(10));
        let x = (width - box_w) / 2;
        let top = (height - box_h) / 2;
        draw_frame_box(
            buf,
            x,
            top,
            box_w,
            box_h,
            &format!("Residual Worktrees ({})", items.len()),
            true,
            true,
            "",
            no_color,
        );
        let inner_w = box_w - 4;
        let list_rows = (box_h.saturating_sub(5)).max(1) as usize;
        let per_item = if list_rows >= 4 { 2 } else { 1 };
        let capacity = (list_rows / per_item).max(1);
        let selected_idx = app.worktrees_selected.min(items.len().saturating_sub(1));
        let offset = (selected_idx + 1).saturating_sub(capacity);
        let mut row = top + 1;
        for (i, item) in items.iter().enumerate().skip(offset).take(capacity) {
            let is_sel = i == selected_idx;
            let prefix = if is_sel { "› " } else { "  " };
            let proj = if app.global_mode && app.selected_project_key.is_none() {
                format!("[{}] ", item.project)
            } else {
                String::new()
            };
            let task_part = if !item.task.is_empty() {
                format!(" · {}", item.task)
            } else {
                String::new()
            };
            let title = format!(
                "{prefix}{proj}{} ({}){task_part}",
                item.branch, item.status_label
            );
            let status_color = match item.status.as_str() {
                "reclaimable" => "completed",
                "dirty" => "blocked",
                _ => "scope_pending",
            };
            let style = if is_sel {
                style_for("selected", no_color)
            } else {
                style_for(status_color, no_color)
            };
            put_str(buf, row, x + 2, &title, style, inner_w);
            push_region!(
                x + 2,
                row,
                inner_w,
                per_item as u16,
                MouseAction::SelectWorktree(i),
            );
            row += 1;
            if per_item == 2 && row < top + box_h - 3 {
                let detail = item
                    .cleanup_command
                    .as_deref()
                    .map(|c| format!("    {c}"))
                    .unwrap_or_else(|| format!("    {}", short_path(&item.worktree)));
                put_str(
                    buf,
                    row,
                    x + 2,
                    &detail,
                    style_for("muted", no_color),
                    inner_w,
                );
                row += 1;
            }
        }
        if let Some(ref confirm) = app.worktrees_confirm {
            let label = match confirm {
                WorktreeConfirmMode::One(target) => target.branch.clone(),
                WorktreeConfirmMode::All => {
                    let count = items.iter().filter(|w| w.status == "reclaimable").count();
                    format!("all {count} reclaimable worktree(s)")
                }
            };
            put_str(
                buf,
                top + box_h - 3,
                x + 2,
                &format!(
                    "Reclaim {label} (non-forced git worktree remove + branch -d)? y/Enter confirm · n/Esc cancel"
                ),
                style_for("blocked", no_color).add_modifier(Modifier::BOLD),
                inner_w,
            );
        } else {
            let footer_msg = if !app.action_error.is_empty() {
                (
                    &app.action_error as &str,
                    style_for("blocked", no_color).add_modifier(Modifier::BOLD),
                )
            } else if !app.action_message.is_empty() {
                (&app.action_message as &str, style_for("muted", no_color))
            } else {
                (
                    "Safety: x/X reclaims merged clean worktrees only (never --force or -D)",
                    style_for("muted", no_color),
                )
            };
            put_str(
                buf,
                top + box_h - 3,
                x + 2,
                footer_msg.0,
                footer_msg.1,
                inner_w,
            );
        }
        put_str(
            buf,
            top + box_h - 2,
            x + 2,
            "↑↓ select · x reclaim · X reclaim all · c copy cmd · o open shell · r refresh · Esc back",
            style_for("muted", no_color),
            inner_w,
        );
        return;
    }

    if app.corrupt_open {
        let items = &app.corrupt;
        let box_w = (width.saturating_sub(2)).min(92);
        let box_h = (height.saturating_sub(2)).min((items.len() as u16 * 2 + 6).max(10));
        let x = (width - box_w) / 2;
        let top = (height - box_h) / 2;
        draw_frame_box(
            buf,
            x,
            top,
            box_w,
            box_h,
            &format!("Corrupt Ledger Records ({})", items.len()),
            true,
            true,
            "",
            no_color,
        );
        let inner_w = box_w - 4;
        let list_rows = (box_h.saturating_sub(5)).max(1) as usize;
        let per_item = if list_rows >= 4 { 2 } else { 1 };
        let capacity = (list_rows / per_item).max(1);
        let selected_idx = app.corrupt_selected.min(items.len().saturating_sub(1));
        let offset = (selected_idx + 1).saturating_sub(capacity);
        let mut row = top + 1;
        for (i, item) in items.iter().enumerate().skip(offset).take(capacity) {
            let loc = if item.location.as_deref() == Some("history") {
                "history"
            } else {
                "active"
            };
            let ignored = app
                .ignored_corrupt
                .contains(&DashboardApp::corrupt_key(item));
            let is_sel = i == selected_idx;
            let prefix = if is_sel { "› " } else { "  " };
            let proj = if app.global_mode && app.selected_project_key.is_none() {
                item.project
                    .as_deref()
                    .map(|p| format!("[{p}] "))
                    .unwrap_or_default()
            } else {
                String::new()
            };
            let badge = if loc == "history" {
                "[history]"
            } else {
                "[active] "
            };
            let tag = if ignored { " (muted)" } else { "" };
            let title_line = format!("{prefix}{proj}{badge} {}{tag}", item.file);
            let style = if is_sel {
                style_for("selected", no_color)
            } else if ignored {
                style_for("muted", no_color)
            } else {
                Style::default()
            };
            put_str(buf, row, x + 2, &title_line, style, inner_w);
            row += 1;
            if per_item == 2 && row < top + box_h - 3 {
                put_str(
                    buf,
                    row,
                    x + 2,
                    &format!("    {}", item.error),
                    style_for("muted", no_color),
                    inner_w,
                );
                row += 1;
            }
        }
        if let Some(ref confirm) = app.corrupt_confirm {
            let label = match confirm {
                CorruptConfirmMode::One(target) => target.file.clone(),
                CorruptConfirmMode::All => format!("all {} record(s)", items.len()),
            };
            put_str(
                buf,
                top + box_h - 3,
                x + 2,
                &format!(
                    "Move {label} to corrupt/? (preserves original file) y confirm · n/Esc cancel"
                ),
                style_for("blocked", no_color).add_modifier(Modifier::BOLD),
                inner_w,
            );
        } else {
            put_str(
                buf,
                top + box_h - 3,
                x + 2,
                "Quarantined files move to .agent-coordination/corrupt/ with .meta.json diagnostics",
                style_for("muted", no_color),
                inner_w,
            );
        }
        put_str(
            buf,
            top + box_h - 2,
            x + 2,
            "↑↓ select · i mute/unmute · I mute history · x quarantine · X quarantine all · Esc back",
            style_for("muted", no_color),
            inner_w,
        );
        return;
    }

    if app.help_open {
        let mut help_lines = vec![
            "Keyboard & Mouse Shortcuts · ? / Esc to close",
            "j / k or ↓ / ↑  Select project / session / scroll detail",
            "h / l           Switch Active / History view",
            "/               Filter by keyword (project/task/summary/scopes)",
            "f / a           History: cycle result filter / load all",
            "Tab / Shift+Tab Cycle pane focus",
            "Home / End      Jump to first / last session",
            "PgDn / PgUp     Scroll detail by 5 lines",
        ];
        if app.global_mode {
            help_lines.push("[ / ] / 0-9     Step projects / jump to project");
            help_lines.push("p               Open fuzzy project picker");
        }
        help_lines.extend_from_slice(&[
            "c               Copy native agent resume command",
            "o / g           Open worktree shell / resume agent in terminal",
            "w / !           Inspect/reclaim residual worktrees / corrupt records",
            "x               Abandon selected active lease (with confirm)",
            "r / m           Refresh now / toggle spinner motion",
            "q / Esc         Quit dashboard / close active overlay",
            "Mouse: click tabs, projects, rows, or buttons; wheel scrolls",
        ]);
        let x = width.saturating_sub(66) / 2;
        let top = height.saturating_sub(help_lines.len() as u16 + 2) / 2;
        for (idx, line) in help_lines.iter().enumerate() {
            let row = top + idx as u16;
            if row >= height - 1 {
                break;
            }
            let s = if idx == 0 {
                Style::default().add_modifier(Modifier::BOLD)
            } else {
                Style::default()
            };
            put_str(buf, row, x, line, s, width - x);
        }
        let close_row = (top + help_lines.len() as u16 + 1).min(height - 1);
        let close_lbl = "[Back to Dashboard] ? / Esc";
        put_str(
            buf,
            close_row,
            x,
            close_lbl,
            style_for("muted", no_color),
            close_lbl.len() as u16,
        );
        push_region!(
            x,
            close_row,
            close_lbl.len() as u16,
            1,
            MouseAction::TriggerKey(KeyCode::Char('?')),
        );
        return;
    }

    // Header row
    let busy = app.busy_label();
    let status_w: u16 = if width >= 100 { 20 } else { 12 };
    let status_x = width.saturating_sub(18 + status_w);
    let status_text = if !busy.is_empty() {
        busy.clone()
    } else if width >= 100 {
        format!("Updated {}", app.updated)
    } else {
        String::new()
    };
    put_str(
        buf,
        0,
        status_x,
        &status_text,
        style_for("muted", no_color),
        status_w,
    );

    let active_corrupt = app.visible_corrupt(Some("active"));
    let history_corrupt = app.visible_corrupt(Some("history"));

    let history_loaded = app.history_records.len();
    let history_badge = match app.history_total {
        None => "History".to_string(),
        Some(total) if history_loaded < total => format!("History {history_loaded}/{total}"),
        Some(total) => format!("History {total}"),
    };
    let (tabs, active_tab_text, history_tab_text) = if app.history_view {
        let mut parts = vec![history_badge];
        match app.history_filter {
            HistoryFilter::All => {}
            HistoryFilter::Completed => parts.push("completed".to_string()),
            HistoryFilter::Unfinished => parts.push("unfinished".to_string()),
        }
        let h_tab = format!("[{}]", parts.join(" · "));
        let a_tab = format!("Active {}", app.sessions.len());
        (format!(" {a_tab}   {h_tab}"), a_tab, h_tab)
    } else {
        let h_tab = if !history_corrupt.is_empty() {
            format!("{history_badge} ⚠{}", history_corrupt.len())
        } else {
            history_badge
        };
        let a_tab = format!("[Active {}]", app.sessions.len());
        (format!(" {a_tab}   {h_tab}"), a_tab, h_tab)
    };
    let wt_count = app.residual_worktrees.len();
    let wt_pill = if wt_count > 0 {
        format!("   Worktrees {wt_count}")
    } else {
        String::new()
    };
    let header_left = format!(" COORD ·{tabs}{wt_pill}");
    put_str(
        buf,
        0,
        0,
        &header_left,
        style_for("title", no_color),
        status_x.saturating_sub(1),
    );

    let tab_x = text_width(" COORD · ") as u16;
    let active_w = text_width(&active_tab_text) as u16;
    push_region!(
        tab_x,
        0,
        active_w,
        1,
        MouseAction::TriggerKey(KeyCode::Char('h'))
    );
    let history_x = tab_x + active_w + 3;
    let history_w = text_width(&history_tab_text) as u16;
    push_region!(
        history_x,
        0,
        history_w,
        1,
        MouseAction::TriggerKey(KeyCode::Char('l')),
    );
    if wt_count > 0 {
        let wt_x = history_x + history_w + 3;
        let wt_w = text_width(&format!("Worktrees {wt_count}")) as u16;
        push_region!(
            wt_x,
            0,
            wt_w,
            1,
            MouseAction::TriggerKey(KeyCode::Char('w'))
        );
    }

    put_str(
        buf,
        0,
        width - 16,
        "? Help",
        style_for("muted", no_color),
        6,
    );
    push_region!(
        width - 16,
        0,
        6,
        1,
        MouseAction::TriggerKey(KeyCode::Char('?'))
    );
    put_str(buf, 0, width - 8, "q Quit", style_for("muted", no_color), 6);
    push_region!(
        width - 8,
        0,
        6,
        1,
        MouseAction::TriggerKey(KeyCode::Char('q'))
    );

    let error_warning = if !app.error.is_empty() && app.loaded {
        format!(
            "Refresh error · showing {} snapshot | {}",
            app.updated, app.error
        )
    } else if !app.error.is_empty() {
        format!("Initial load failed | {}", app.error)
    } else {
        app.action_error.clone()
    };

    let corrupt_warning = if !active_corrupt.is_empty() {
        format!(
            "Corrupt active ledger ({}): {} (press ! to inspect/quarantine)",
            active_corrupt.len(),
            active_corrupt[0].file
        )
    } else if app.history_view && !history_corrupt.is_empty() {
        format!(
            "Corrupt history ledger ({}): {} (press ! to inspect/quarantine/mute)",
            history_corrupt.len(),
            history_corrupt[0].file
        )
    } else {
        String::new()
    };

    let filter_notice = if app.filter_editing {
        format!("Filter: {}_  (Enter confirm · Esc clear)", app.filter_text)
    } else if !app.filter_text.is_empty() {
        format!("Filter: {}  (/ edit · Esc clear)", app.filter_text)
    } else {
        String::new()
    };

    let inline_x = text_width(&header_left) as u16 + 3;
    let right_limit = if !busy.is_empty() || width >= 100 {
        status_x.saturating_sub(2)
    } else {
        width.saturating_sub(18)
    };
    let mut inline_shown = false;
    if !app.action_message.is_empty() && error_warning.is_empty() && !app.filter_editing {
        let cand = format!("· {}", app.action_message);
        let space = right_limit.saturating_sub(inline_x);
        if space as usize >= text_width(&cand).min(18) {
            put_str(buf, 0, inline_x, &cand, style_for("muted", no_color), space);
            inline_shown = true;
        }
    }

    let (notice, notice_style) = if !error_warning.is_empty() {
        (
            error_warning,
            style_for("blocked", no_color).add_modifier(Modifier::BOLD),
        )
    } else if app.filter_editing {
        (filter_notice, style_for("title", no_color))
    } else if !app.action_message.is_empty() && !inline_shown {
        (app.action_message.clone(), style_for("muted", no_color))
    } else if !corrupt_warning.is_empty() {
        (
            corrupt_warning,
            style_for("blocked", no_color).add_modifier(Modifier::BOLD),
        )
    } else if !filter_notice.is_empty() {
        (filter_notice, style_for("muted", no_color))
    } else if let Some(first_warn) = app.project_warnings.first() {
        (first_warn.clone(), style_for("scope_pending", no_color))
    } else {
        (String::new(), Style::default())
    };

    let show_sidebar = app.global_mode && width >= SIDEBAR_MIN_WIDTH;
    app.last_sidebar_visible = show_sidebar;
    if !show_sidebar && app.focus == PaneFocus::Projects {
        app.focus = PaneFocus::List;
    }

    let mut header_y: u16 = 1;
    if app.global_mode && !show_sidebar {
        let strip_y = header_y;
        let prefix = "Projects: ";
        put_str(
            buf,
            strip_y,
            1,
            prefix,
            style_for("muted", no_color),
            width.saturating_sub(2),
        );
        let mut cursor_x = 1 + text_width(prefix) as u16;
        let switch_hint = "p Switch";
        let switch_w = text_width(switch_hint) as u16;
        let max_strip_x = width.saturating_sub(switch_w + 3);
        let entries = app.all_project_entries();
        let sel_idx = entries
            .iter()
            .position(|e| e.key == app.selected_project_key)
            .unwrap_or(0);
        let mut ordered = entries.clone();
        if sel_idx >= 3 {
            ordered = vec![entries[0].clone(), entries[sel_idx].clone()];
            for (i, item) in entries.into_iter().enumerate() {
                if i != 0 && i != sel_idx {
                    ordered.push(item);
                }
            }
        }
        for item in ordered {
            let is_sel = item.key == app.selected_project_key;
            let (badge, badge_color) = project_badge(&item);
            let badge_txt = if badge == "·" {
                String::new()
            } else {
                format!(" {badge}")
            };
            let label = if is_sel {
                format!("[{}{badge_txt}]", item.name)
            } else {
                format!("{}{badge_txt}", item.name)
            };
            let pill_w = text_width(&label) as u16;
            if cursor_x + pill_w > max_strip_x {
                break;
            }
            let pill_style = if is_sel {
                style_for("selected", no_color)
            } else if badge != "·" {
                style_for(badge_color, no_color)
            } else {
                style_for("muted", no_color)
            };
            put_str(buf, strip_y, cursor_x, &label, pill_style, pill_w);
            push_region!(
                cursor_x,
                strip_y,
                pill_w,
                1,
                MouseAction::SelectProject(item.key),
            );
            cursor_x += pill_w + 2;
        }
        put_str(
            buf,
            strip_y,
            width - switch_w - 2,
            switch_hint,
            style_for("muted", no_color),
            switch_w,
        );
        push_region!(
            width - switch_w - 2,
            strip_y,
            switch_w,
            1,
            MouseAction::TriggerKey(KeyCode::Char('p')),
        );
        header_y += 1;
    }

    if !notice.is_empty() {
        put_str(buf, header_y, 0, &notice, notice_style, width);
        header_y += 1;
    }

    let body_h = height.saturating_sub(header_y);
    let project_w: u16 = if show_sidebar {
        (width / 5).clamp(22, 32)
    } else {
        0
    };
    let list_x: u16 = if show_sidebar { project_w + 1 } else { 0 };

    if show_sidebar {
        let proj_entries = app.all_project_entries();
        let proj_cap = (body_h.saturating_sub(2)).max(1) as usize;
        let sel_proj_idx = proj_entries
            .iter()
            .position(|e| e.key == app.selected_project_key)
            .unwrap_or(0);
        let mut proj_rows: Vec<Option<ProjectListEntry>> = vec![Some(proj_entries[0].clone())];
        if proj_entries.len() > 1 {
            proj_rows.push(None);
            for e in proj_entries.into_iter().skip(1) {
                proj_rows.push(Some(e));
            }
        }
        let sel_proj_row = if sel_proj_idx == 0 {
            0
        } else {
            sel_proj_idx + 1
        };
        let proj_offset = (sel_proj_row + 1).saturating_sub(proj_cap);
        draw_frame_box(
            buf,
            0,
            header_y,
            project_w,
            body_h,
            "Projects",
            app.focus == PaneFocus::Projects,
            true,
            "[/] step · p search",
            no_color,
        );
        push_region!(
            0,
            header_y,
            project_w,
            body_h,
            MouseAction::FocusPane(PaneFocus::Projects),
        );
        let proj_inner = project_w.saturating_sub(2);
        for (row_idx, maybe_item) in proj_rows
            .iter()
            .skip(proj_offset)
            .take(proj_cap)
            .enumerate()
        {
            let y = header_y + 1 + row_idx as u16;
            let Some(item) = maybe_item else {
                put_str(
                    buf,
                    y,
                    2,
                    &"─".repeat(proj_inner.saturating_sub(2) as usize),
                    style_for("border", no_color),
                    proj_inner.saturating_sub(2),
                );
                continue;
            };
            let is_sel = item.key == app.selected_project_key;
            let active_sel = is_sel && app.focus == PaneFocus::Projects;
            let row_style = if active_sel {
                style_for("selected", no_color)
            } else if is_sel {
                Style::default().add_modifier(Modifier::BOLD)
            } else {
                Style::default()
            };
            let bg_line = format!(
                "{}{}",
                if is_sel { "›" } else { " " },
                " ".repeat(proj_inner.saturating_sub(1) as usize)
            );
            put_str(buf, y, 1, &bg_line, row_style, proj_inner);
            let (badge, badge_color) = project_badge(item);
            let badge_w = text_width(&badge) as u16;
            let pin = if item.pinned { "* " } else { "" };
            let name_x: u16 = 3;
            let name_space = project_w.saturating_sub(name_x + badge_w + 3).max(1);
            let name_style = if is_sel {
                row_style
            } else if item.active_count > 0 || item.pinned || item.key.is_none() {
                Style::default()
            } else {
                style_for("muted", no_color)
            };
            put_str(
                buf,
                y,
                name_x,
                &format!("{pin}{}", item.name),
                name_style,
                name_space,
            );
            let badge_style = if active_sel {
                row_style
            } else {
                style_for(badge_color, no_color).patch(row_style)
            };
            put_str(
                buf,
                y,
                project_w.saturating_sub(badge_w + 2),
                &badge,
                badge_style,
                badge_w,
            );
            push_region!(
                1,
                y,
                proj_inner,
                1,
                MouseAction::SelectProject(item.key.clone()),
            );
        }
        draw_scrollbar(
            buf,
            project_w - 1,
            header_y + 1,
            proj_cap as u16,
            proj_rows.len(),
            proj_offset,
            no_color,
        );
    }

    let records = app.filtered_records();
    let selected_index = app.index_in(&records);
    enum DisplayRow {
        Header(String),
        Record(Value, usize),
    }
    let mut display_rows = Vec::new();
    let mut selected_row = 0usize;
    if app.history_view {
        let now = utc_now();
        let mut current_day: Option<String> = None;
        for (idx, rec) in records.iter().enumerate() {
            let (day, _) = local_day_and_time(str_v(rec, "finished_at"), now);
            if current_day.as_deref() != Some(day.as_str()) {
                display_rows.push(DisplayRow::Header(day.clone()));
                current_day = Some(day);
            }
            if idx == selected_index {
                selected_row = display_rows.len();
            }
            display_rows.push(DisplayRow::Record(rec.clone(), idx));
        }
    } else {
        selected_row = selected_index;
        for (idx, rec) in records.iter().enumerate() {
            display_rows.push(DisplayRow::Record(rec.clone(), idx));
        }
    }

    let (list_w, list_h, detail_x, detail_y, detail_w, detail_h) = if app.global_mode {
        let lw = width.saturating_sub(list_x);
        let max_lh = body_h.saturating_sub(4).max(4);
        let desired = if app.history_view {
            ((display_rows.len() as u16 + 2).min(body_h / 2)).max(5)
        } else {
            ((display_rows.len() as u16 + 2).min((body_h * 45 / 100).max(4))).max(4)
        };
        let lh = max_lh.min(desired);
        (lw, lh, list_x, header_y + lh, lw, body_h.saturating_sub(lh))
    } else if width >= 110 {
        let lw = (width * 2 / 5).min(52);
        (
            lw,
            body_h,
            lw + 1,
            header_y,
            width.saturating_sub(lw + 1),
            body_h,
        )
    } else {
        let lw = width;
        let lh = (body_h / 2)
            .max(4)
            .min((display_rows.len() as u16 + 2).max(4));
        (lw, lh, 0, header_y + lh, lw, body_h.saturating_sub(lh))
    };

    let list_title = if app.global_mode {
        if let Some(proj) = app.selected_project_summary() {
            format!("Sessions · {}", proj.name)
        } else {
            "Sessions · All".to_string()
        }
    } else {
        "Sessions".to_string()
    };
    let list_hint = if app.history_view {
        "↑↓ select · / search · f filter"
    } else {
        "↑↓ select · Tab detail"
    };
    draw_frame_box(
        buf,
        list_x,
        header_y,
        list_w,
        list_h,
        &list_title,
        app.focus == PaneFocus::List,
        true,
        list_hint,
        no_color,
    );
    push_region!(
        list_x,
        header_y,
        list_w,
        list_h,
        MouseAction::FocusPane(PaneFocus::List),
    );
    push_region!(
        detail_x,
        detail_y,
        detail_w,
        detail_h,
        MouseAction::FocusPane(PaneFocus::Detail),
    );

    let list_top = header_y + 1;
    let capacity = (list_h.saturating_sub(2)).max(1) as usize;
    let offset = (selected_row + 1).saturating_sub(capacity);
    let content_w = list_w.saturating_sub(2);
    let show_proj_tag = app.global_mode && app.selected_project_key.is_none();

    for (i, row_entry) in display_rows.iter().skip(offset).take(capacity).enumerate() {
        let y = list_top + i as u16;
        match row_entry {
            DisplayRow::Header(day) => {
                put_str(
                    buf,
                    y,
                    list_x + 2,
                    &format!("── {day} ──"),
                    style_for("muted", no_color).add_modifier(Modifier::BOLD),
                    content_w.saturating_sub(1),
                );
            }
            DisplayRow::Record(rec, rec_idx) => {
                push_region!(
                    list_x + 1,
                    y,
                    content_w,
                    1,
                    MouseAction::SelectSession(*rec_idx),
                );
                let status = {
                    let res = str_v(rec, "result");
                    if !res.is_empty() {
                        res
                    } else {
                        str_v(rec, "status")
                    }
                };
                let is_sel = *rec_idx == selected_index && !records.is_empty();
                let highlight = app.motion && app.changed.contains_key(&app.record_key(rec));
                let active_sel = is_sel && app.focus == PaneFocus::List;
                let mut sel_style = if active_sel {
                    style_for("selected", no_color)
                } else if is_sel || highlight {
                    Style::default().add_modifier(Modifier::BOLD)
                } else {
                    Style::default()
                };
                if highlight {
                    sel_style = sel_style.add_modifier(Modifier::BOLD);
                }

                let expired =
                    !app.history_view && rec.get("expired").and_then(|v| v.as_bool()) == Some(true);
                let mut icon = if expired {
                    '⊘'
                } else {
                    match status {
                        "working" => '·',
                        "blocked" | "abandoned" => '⊘',
                        "completed" => '✓',
                        "superseded" => '↻',
                        _ => '·',
                    }
                };
                if status == "working" && !expired && !app.history_view && app.motion {
                    let tick = (std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_secs_f64())
                        .unwrap_or(0.0)
                        / 0.18) as usize;
                    icon = SPINNER[tick % SPINNER.len()];
                }
                let label = if expired {
                    format!("{icon} expired")
                } else if status == "working" {
                    icon.to_string()
                } else {
                    format!("{icon} {status}")
                };

                put_str(
                    buf,
                    y,
                    list_x + 1,
                    &format!(
                        "{}{}",
                        if is_sel { "›" } else { " " },
                        " ".repeat(content_w.saturating_sub(1) as usize)
                    ),
                    sel_style,
                    content_w,
                );

                let status_color_key = if expired || status == "abandoned" {
                    "scope_pending"
                } else if status == "superseded" {
                    "heading"
                } else {
                    status
                };
                let status_style = if active_sel {
                    sel_style
                } else {
                    style_for(status_color_key, no_color).patch(sel_style)
                };
                put_str(
                    buf,
                    y,
                    list_x + 3,
                    &label,
                    status_style,
                    content_w.saturating_sub(2),
                );

                let mut task_x = list_x + 4 + text_width(&label) as u16;
                let mut available = (list_x + list_w).saturating_sub(task_x + 1) as usize;

                let proj_name = str_v(rec, "project");
                if show_proj_tag && !proj_name.is_empty() && available > 8 {
                    let ptag = format!("[{}] ", ellipsis(proj_name, (available / 3).max(4)));
                    let ptag_w = text_width(&ptag);
                    let pstyle = if active_sel {
                        sel_style
                    } else {
                        style_for("heading", no_color).patch(sel_style)
                    };
                    put_str(buf, y, task_x, &ptag, pstyle, ptag_w as u16);
                    task_x += ptag_w as u16;
                    available = available.saturating_sub(ptag_w);
                }

                let identity = if app.history_view {
                    let (_, hh_mm) = local_day_and_time(str_v(rec, "finished_at"), utc_now());
                    let dur =
                        format_duration(str_v(rec, "started_at"), str_v(rec, "finished_at"), true);
                    let br = str_v(rec, "branch");
                    let mut meta = format!(" · {hh_mm} · {dur}");
                    if !br.is_empty() && br != "main" && br != "master" {
                        meta.push_str(&format!(" · {br}"));
                    }
                    ellipsis(&meta, available / 2)
                } else {
                    let agent = {
                        let a = str_v(rec, "agent");
                        if a.is_empty() { "unknown" } else { a }
                    };
                    let br = {
                        let b = str_v(rec, "branch");
                        if b.is_empty() { "-" } else { b }
                    };
                    ellipsis(&format!(" · {agent} · {br}"), available / 2)
                };

                let id_w = text_width(&identity);
                let task_space = available.saturating_sub(id_w);
                let task_str = ellipsis(str_v(rec, "task"), task_space);
                let task_drawn_w = text_width(&task_str);
                put_str(buf, y, task_x, &task_str, sel_style, task_space as u16);
                let id_style = if active_sel {
                    sel_style
                } else {
                    style_for("muted", no_color)
                };
                put_str(
                    buf,
                    y,
                    task_x + task_drawn_w as u16,
                    &identity,
                    id_style,
                    id_w as u16,
                );
            }
        }
    }

    if records.is_empty() {
        let empty = if !app.loaded && !app.error.is_empty() {
            " Initial read failed; press r to retry"
        } else if !app.loaded {
            " Reading coordination ledger…"
        } else if !app.filter_text.is_empty() || app.history_filter != HistoryFilter::All {
            " No matching sessions"
        } else {
            " No sessions"
        };
        put_str(
            buf,
            list_top,
            list_x + 1,
            empty,
            style_for("muted", no_color),
            content_w,
        );
    }
    draw_scrollbar(
        buf,
        list_x + list_w - 1,
        list_top,
        capacity as u16,
        display_rows.len(),
        offset,
        no_color,
    );

    // Detail pane
    let det_inner_x = detail_x + 2;
    let det_inner_top = detail_y + 1;
    let det_inner_w = detail_w.saturating_sub(4) as usize;
    let det_inner_h = detail_h.saturating_sub(2) as usize;
    let mut detail_total = 0usize;

    if !records.is_empty() && det_inner_w > 0 {
        let rec = &records[selected_index];
        let residual = app.residual_for_record(rec).cloned();
        let raw_lines = build_detail_lines(rec, &app.sessions, residual.as_ref(), app.global_mode);
        let mut wrapped: Vec<StyledLine> = Vec::new();
        for item in raw_lines {
            for part in wrap_lines(&item.text, det_inner_w) {
                wrapped.push(StyledLine::styled(part, item.style));
            }
        }
        detail_total = wrapped.len();
        app.detail_offset = app
            .detail_offset
            .min(wrapped.len().saturating_sub(det_inner_h));
        for (row_idx, line) in wrapped
            .iter()
            .skip(app.detail_offset)
            .take(det_inner_h)
            .enumerate()
        {
            let st = if line.style.is_empty() {
                Style::default()
            } else {
                style_for(line.style, no_color)
            };
            put_str(
                buf,
                det_inner_top + row_idx as u16,
                det_inner_x,
                &line.text,
                st,
                det_inner_w as u16,
            );
        }
    } else if det_inner_h > 0 && det_inner_w > 0 {
        let empty = if !app.loaded && !app.error.is_empty() {
            "Initial read failed; press r to retry"
        } else if !app.loaded {
            "Reading coordination ledger…"
        } else {
            "No session details"
        };
        put_str(
            buf,
            det_inner_top,
            det_inner_x,
            empty,
            style_for("muted", no_color),
            det_inner_w as u16,
        );
    }

    let detail_hint = if app.terminal_available {
        "↑↓ scroll · o/g open · c copy · Tab pane"
    } else {
        "↑↓ scroll · c copy resume cmd · Tab pane"
    };
    draw_frame_box(
        buf,
        detail_x,
        detail_y,
        detail_w,
        detail_h,
        "Details",
        app.focus == PaneFocus::Detail,
        true,
        detail_hint,
        no_color,
    );
    draw_scrollbar(
        buf,
        detail_x + detail_w - 1,
        det_inner_top,
        det_inner_h as u16,
        detail_total,
        app.detail_offset,
        no_color,
    );
}
