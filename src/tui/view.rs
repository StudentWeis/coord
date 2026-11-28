use crate::i18n;
use crate::path_util::short_path;
use crate::time_util::{format_duration_for, local_day_and_time_for, utc_now};
use crate::tui::app::{
    CorruptConfirmMode, DashboardApp, HistoryFilter, MouseAction, MouseRegion, PaneFocus,
    ProjectListEntry, SIDEBAR_MIN_WIDTH, SPINNER, StyledLine, WorktreeConfirmMode,
    build_detail_lines_for, ellipsis, text_width, wrap_lines,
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

fn dim_backdrop(buf: &mut Buffer, no_color: bool) {
    let dim_style = style_for("muted", no_color);
    for cell in &mut buf.content {
        cell.fg = dim_style.fg.unwrap_or(Color::Reset);
        cell.bg = Color::Reset;
        cell.modifier = dim_style.add_modifier;
    }
}

fn clear_modal_rect(buf: &mut Buffer, x: u16, y: u16, w: u16, h: u16, no_color: bool) {
    let dim_style = style_for("muted", no_color);
    let max_y = (y + h).min(buf.area.height);
    let max_x = (x + w).min(buf.area.width);
    for row in y..max_y {
        // Avoid leaving a broken trailing half of a wide glyph on the left border.
        if x > 0 && text_width(buf[(x - 1, row)].symbol()) > 1 {
            buf[(x - 1, row)].set_symbol(" ").set_style(dim_style);
        }
        for col in x..max_x {
            buf[(col, row)].reset();
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_help_entry(
    buf: &mut Buffer,
    row: u16,
    x: u16,
    col_w: u16,
    key_w: u16,
    entry: &i18n::HelpEntry,
    no_color: bool,
    mouse_regions: &mut Vec<MouseRegion>,
    area_w: u16,
    area_h: u16,
) {
    let key_span = key_w.min(col_w);
    put_str(
        buf,
        row,
        x,
        entry.key,
        style_for("title", no_color),
        key_span,
    );
    let desc_x = x + key_w + 2;
    let desc_avail = (x + col_w).saturating_sub(desc_x);
    if desc_avail > 0 {
        if let Some(badge) = entry.badge {
            let badge_w = text_width(badge) as u16;
            if desc_avail > badge_w + 2 {
                let text_span = desc_avail.saturating_sub(badge_w + 1);
                put_str(buf, row, desc_x, entry.desc, Style::default(), text_span);
                let badge_style = if entry.badge_active {
                    style_for("completed", no_color).add_modifier(Modifier::BOLD)
                } else {
                    style_for("muted", no_color)
                };
                put_str(buf, row, x + col_w - badge_w, badge, badge_style, badge_w);
            } else {
                put_str(
                    buf,
                    row,
                    desc_x,
                    &format!("{} {badge}", entry.desc),
                    Style::default(),
                    desc_avail,
                );
            }
        } else {
            put_str(buf, row, desc_x, entry.desc, Style::default(), desc_avail);
        }
    }
    if let Some(ch) = entry.click_key {
        mouse_regions.push(MouseRegion {
            x,
            y: row,
            right: (x + col_w).min(area_w),
            bottom: (row + 1).min(area_h),
            action: MouseAction::TriggerKey(KeyCode::Char(ch)),
        });
    }
}

fn draw_help_overlay(buf: &mut Buffer, app: &mut DashboardApp, no_color: bool) {
    let area = buf.area;
    let width = area.width;
    let height = area.height;
    let lang = app.lang;

    dim_backdrop(buf, no_color);
    app.mouse_regions.clear();

    let (left_sec, right_sec) = i18n::help_sections(app.global_mode, app.motion, lang);
    let title = i18n::help_modal_title(lang);
    let mouse_note = i18n::help_mouse_note(lang);
    let two_col = width >= 88 && height >= 16;

    if two_col {
        let rows_count = left_sec.entries.len().max(right_sec.entries.len());
        let top_pad: u16 = if height >= 18 { 1 } else { 0 };
        let box_w: u16 = (width.saturating_sub(4)).min(84);
        let box_h: u16 = (top_pad + 1 + rows_count as u16 + 4).min(height.saturating_sub(2));
        let x = (width - box_w) / 2;
        let top = (height - box_h) / 2;

        clear_modal_rect(buf, x, top, box_w, box_h, no_color);
        draw_frame_box(
            buf,
            x,
            top,
            box_w,
            box_h,
            &title,
            true,
            true,
            i18n::help_footer_hint(false, lang),
            no_color,
        );

        let inner_x = x + 3;
        let inner_w = box_w.saturating_sub(6);
        let left_w = (inner_w.saturating_sub(5)) * 53 / 100;
        let div_x = inner_x + left_w + 2;
        let right_x = div_x + 3;
        let right_w = (inner_x + inner_w).saturating_sub(right_x);

        let heading_y = top + 1 + top_pad;
        put_str(
            buf,
            heading_y,
            inner_x,
            left_sec.title,
            style_for("heading", no_color),
            left_w,
        );
        put_str(buf, heading_y, div_x, "│", style_for("border", no_color), 1);
        put_str(
            buf,
            heading_y,
            right_x,
            right_sec.title,
            style_for("heading", no_color),
            right_w,
        );

        let items_top = heading_y + 1;
        let max_item_y = top + box_h - 3;
        for idx in 0..rows_count {
            let row = items_top + idx as u16;
            if row >= max_item_y {
                break;
            }
            put_str(buf, row, div_x, "│", style_for("border", no_color), 1);
            if let Some(item) = left_sec.entries.get(idx) {
                draw_help_entry(
                    buf,
                    row,
                    inner_x,
                    left_w,
                    12,
                    item,
                    no_color,
                    &mut app.mouse_regions,
                    width,
                    height,
                );
            }
            if let Some(item) = right_sec.entries.get(idx) {
                draw_help_entry(
                    buf,
                    row,
                    right_x,
                    right_w,
                    7,
                    item,
                    no_color,
                    &mut app.mouse_regions,
                    width,
                    height,
                );
            }
        }

        let sep_y = top + box_h - 3;
        put_str(
            buf,
            sep_y,
            inner_x,
            &"─".repeat(inner_w as usize),
            style_for("border", no_color),
            inner_w,
        );
        put_str(
            buf,
            sep_y + 1,
            inner_x,
            mouse_note,
            style_for("muted", no_color),
            inner_w,
        );
        app.help_offset = 0;
        return;
    }

    // Narrow / short single-column scrollable layout
    enum HelpRow<'a> {
        Heading(&'a str),
        Entry(&'a i18n::HelpEntry),
        Blank,
        Divider,
        Note(&'a str),
    }
    let mut rows: Vec<HelpRow<'_>> = Vec::new();
    rows.push(HelpRow::Heading(left_sec.title));
    for item in &left_sec.entries {
        rows.push(HelpRow::Entry(item));
    }
    rows.push(HelpRow::Blank);
    rows.push(HelpRow::Heading(right_sec.title));
    for item in &right_sec.entries {
        rows.push(HelpRow::Entry(item));
    }
    rows.push(HelpRow::Divider);
    rows.push(HelpRow::Note(mouse_note));

    let box_w: u16 = (width.saturating_sub(2)).min(64);
    let box_h: u16 = (height.saturating_sub(2)).min(rows.len() as u16 + 2);
    let x = (width - box_w) / 2;
    let top = (height - box_h) / 2;
    let cap = (box_h.saturating_sub(2)).max(1) as usize;
    let scrollable = rows.len() > cap;
    app.help_offset = app.help_offset.min(rows.len().saturating_sub(cap));

    clear_modal_rect(buf, x, top, box_w, box_h, no_color);
    draw_frame_box(
        buf,
        x,
        top,
        box_w,
        box_h,
        &title,
        true,
        true,
        i18n::help_footer_hint(scrollable, lang),
        no_color,
    );
    app.mouse_regions.push(MouseRegion {
        x,
        y: top,
        right: (x + box_w).min(width),
        bottom: (top + box_h).min(height),
        action: MouseAction::ScrollHelp,
    });

    let inner_x = x + 2;
    let inner_w = box_w.saturating_sub(4);
    for (idx, row_item) in rows.iter().skip(app.help_offset).take(cap).enumerate() {
        let y = top + 1 + idx as u16;
        match row_item {
            HelpRow::Heading(heading) => {
                put_str(
                    buf,
                    y,
                    inner_x,
                    heading,
                    style_for("heading", no_color),
                    inner_w,
                );
            }
            HelpRow::Entry(entry) => {
                draw_help_entry(
                    buf,
                    y,
                    inner_x,
                    inner_w,
                    12,
                    entry,
                    no_color,
                    &mut app.mouse_regions,
                    width,
                    height,
                );
            }
            HelpRow::Blank => {}
            HelpRow::Divider => {
                put_str(
                    buf,
                    y,
                    inner_x,
                    &"─".repeat(inner_w as usize),
                    style_for("border", no_color),
                    inner_w,
                );
            }
            HelpRow::Note(note) => {
                put_str(buf, y, inner_x, note, style_for("muted", no_color), inner_w);
            }
        }
    }
    draw_scrollbar(
        buf,
        x + box_w - 1,
        top + 1,
        cap as u16,
        rows.len(),
        app.help_offset,
        no_color,
    );
}

fn str_v<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(|x| x.as_str()).unwrap_or("")
}

pub fn draw(frame: &mut Frame<'_>, app: &mut DashboardApp) {
    let area = frame.area();
    let width = area.width;
    let height = area.height;
    let no_color = std::env::var_os("NO_COLOR").is_some();
    let lang = app.lang;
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
            i18n::min_size_title(lang),
            Style::default(),
            width,
        );
        put_str(
            buf,
            2,
            0,
            i18n::min_size_hint(lang),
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
            i18n::stop_modal_title(lang),
            true,
            false,
            "",
            no_color,
        );
        let mut lines = Vec::new();
        if show_proj {
            lines.push(i18n::stop_modal_project(proj, lang));
        }
        lines.push(str_v(target, "task").to_string());
        lines.push(str_v(target, "session_id").to_string());
        lines.push(i18n::stop_modal_desc_1(lang).to_string());
        lines.push(i18n::stop_modal_desc_2(lang).to_string());
        lines.push(String::new());
        lines.push(String::new());
        lines.push(i18n::stop_modal_keys(lang).to_string());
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
        let cancel_lbl = i18n::stop_modal_cancel_btn(app.stop_confirmed, lang);
        let confirm_lbl = i18n::stop_modal_confirm_btn(app.stop_confirmed, lang);
        let cancel_w = text_width(cancel_lbl) as u16;
        let confirm_w = text_width(confirm_lbl) as u16;
        let confirm_x = x + 2 + cancel_w + 4;
        put_str(
            buf,
            btn_row,
            x + 2,
            cancel_lbl,
            style_for("muted", no_color),
            cancel_w,
        );
        push_region!(
            x + 2,
            btn_row,
            cancel_w,
            1,
            MouseAction::TriggerKey(KeyCode::Char('n')),
        );
        put_str(
            buf,
            btn_row,
            confirm_x,
            confirm_lbl,
            style_for("blocked", no_color),
            confirm_w,
        );
        push_region!(
            confirm_x,
            btn_row,
            confirm_w,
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
            i18n::picker_modal_title(lang),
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
            &i18n::picker_search_line(&app.project_picker_query, lang),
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
                i18n::picker_projects_count(app.projects.len(), lang)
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
                i18n::picker_empty(lang),
                style_for("muted", no_color),
                inner_w,
            );
        }
        put_str(
            buf,
            top + box_h - 2,
            x + 2,
            i18n::picker_footer(lang),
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
            &i18n::worktrees_modal_title(items.len(), lang),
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
            let status_lbl = i18n::worktree_status_label(item, lang);
            let title = format!("{prefix}{proj}{} ({status_lbl}){task_part}", item.branch);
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
                    i18n::worktrees_confirm_all_label(count, lang)
                }
            };
            put_str(
                buf,
                top + box_h - 3,
                x + 2,
                &i18n::worktrees_confirm_prompt(&label, lang),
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
                    i18n::worktrees_safety_note(lang),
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
            i18n::worktrees_footer(lang),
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
            &i18n::corrupt_modal_title(items.len(), lang),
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
            let is_history = item.location.as_deref() == Some("history");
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
            let badge = i18n::corrupt_loc_badge(is_history, lang);
            let tag = if ignored {
                i18n::corrupt_muted_tag(lang)
            } else {
                ""
            };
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
                CorruptConfirmMode::All => i18n::corrupt_confirm_all_label(items.len(), lang),
            };
            put_str(
                buf,
                top + box_h - 3,
                x + 2,
                &i18n::corrupt_confirm_prompt(&label, lang),
                style_for("blocked", no_color).add_modifier(Modifier::BOLD),
                inner_w,
            );
        } else {
            put_str(
                buf,
                top + box_h - 3,
                x + 2,
                i18n::corrupt_info_note(lang),
                style_for("muted", no_color),
                inner_w,
            );
        }
        put_str(
            buf,
            top + box_h - 2,
            x + 2,
            i18n::corrupt_footer(lang),
            style_for("muted", no_color),
            inner_w,
        );
        return;
    }

    // Header row
    let quit_lbl = i18n::header_quit(lang);
    let help_lbl = i18n::header_help(lang);
    let quit_w = text_width(quit_lbl) as u16;
    let help_w = text_width(help_lbl) as u16;
    let quit_x = width.saturating_sub(quit_w + 1);
    let help_x = quit_x.saturating_sub(help_w + 2);
    let controls_left = help_x;

    let busy = app.busy_label();
    let status_text = if !busy.is_empty() {
        busy.clone()
    } else if width >= 100 {
        i18n::header_updated(&app.updated, lang)
    } else {
        String::new()
    };
    let status_w: u16 = if status_text.is_empty() {
        0
    } else {
        (text_width(&status_text) as u16).min(20)
    };
    let status_x = if status_w > 0 {
        controls_left.saturating_sub(status_w + 2)
    } else {
        controls_left
    };
    if status_w > 0 {
        put_str(
            buf,
            0,
            status_x,
            &status_text,
            style_for("muted", no_color),
            status_w,
        );
    }

    let active_corrupt = app.visible_corrupt(Some("active"));
    let history_corrupt = app.visible_corrupt(Some("history"));

    let history_loaded = app.history_records.len();
    let history_badge = i18n::header_history_badge(history_loaded, app.history_total, lang);
    let (tabs, active_tab_text, history_tab_text) = if app.history_view {
        let mut parts = vec![history_badge];
        if let Some(tag) = i18n::header_history_filter_tag(app.history_filter, lang) {
            parts.push(tag.to_string());
        }
        let h_tab = format!("[{}]", parts.join(" · "));
        let a_tab = i18n::header_active_tab(app.sessions.len(), false, lang);
        (format!(" {a_tab}   {h_tab}"), a_tab, h_tab)
    } else {
        let h_tab = if !history_corrupt.is_empty() {
            format!("{history_badge} ⚠{}", history_corrupt.len())
        } else {
            history_badge
        };
        let a_tab = i18n::header_active_tab(app.sessions.len(), true, lang);
        (format!(" {a_tab}   {h_tab}"), a_tab, h_tab)
    };
    let wt_count = app.residual_worktrees.len();
    let wt_label = if wt_count > 0 {
        i18n::header_worktrees_label(wt_count, lang)
    } else {
        String::new()
    };
    let wt_pill = if wt_count > 0 {
        format!("   {wt_label}")
    } else {
        String::new()
    };
    let brand_prefix = i18n::header_brand(width >= 80);
    let header_left = format!("{brand_prefix}{tabs}{wt_pill}");
    let left_limit = status_x.saturating_sub(1);
    put_str(
        buf,
        0,
        0,
        &header_left,
        style_for("title", no_color),
        left_limit,
    );

    let tab_x = text_width(&brand_prefix) as u16 + 1;
    let active_w = text_width(&active_tab_text) as u16;
    if tab_x < left_limit {
        push_region!(
            tab_x,
            0,
            active_w.min(left_limit - tab_x),
            1,
            MouseAction::TriggerKey(KeyCode::Char('h'))
        );
    }
    let history_x = tab_x + active_w + 3;
    let history_w = text_width(&history_tab_text) as u16;
    if history_x < left_limit {
        push_region!(
            history_x,
            0,
            history_w.min(left_limit - history_x),
            1,
            MouseAction::TriggerKey(KeyCode::Char('l')),
        );
    }
    if wt_count > 0 {
        let wt_x = history_x + history_w + 3;
        let wt_w = text_width(&wt_label) as u16;
        if wt_x < left_limit {
            push_region!(
                wt_x,
                0,
                wt_w.min(left_limit - wt_x),
                1,
                MouseAction::TriggerKey(KeyCode::Char('w'))
            );
        }
    }

    put_str(
        buf,
        0,
        help_x,
        help_lbl,
        style_for("muted", no_color),
        help_w,
    );
    push_region!(
        help_x,
        0,
        help_w,
        1,
        MouseAction::TriggerKey(KeyCode::Char('?'))
    );
    put_str(
        buf,
        0,
        quit_x,
        quit_lbl,
        style_for("muted", no_color),
        quit_w,
    );
    push_region!(
        quit_x,
        0,
        quit_w,
        1,
        MouseAction::TriggerKey(KeyCode::Char('q'))
    );

    let error_warning = if !app.error.is_empty() && app.loaded {
        i18n::notice_refresh_error(&app.updated, &app.error, lang)
    } else if !app.error.is_empty() {
        i18n::notice_initial_load_failed(&app.error, lang)
    } else {
        app.action_error.clone()
    };

    let corrupt_warning = if !active_corrupt.is_empty() {
        i18n::notice_corrupt_active(active_corrupt.len(), &active_corrupt[0].file, lang)
    } else if app.history_view && !history_corrupt.is_empty() {
        i18n::notice_corrupt_history(history_corrupt.len(), &history_corrupt[0].file, lang)
    } else {
        String::new()
    };

    let filter_notice = if app.filter_editing {
        i18n::notice_filter_editing(&app.filter_text, lang)
    } else if !app.filter_text.is_empty() {
        i18n::notice_filter_active(&app.filter_text, lang)
    } else {
        String::new()
    };

    let inline_x = text_width(&header_left) as u16 + 3;
    let right_limit = status_x.saturating_sub(2);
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
    } else if let Some(first_warn) = app
        .project_warnings
        .first()
        .or_else(|| app.startup_warnings.first())
    {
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
        let prefix = i18n::narrow_projects_prefix(lang);
        put_str(
            buf,
            strip_y,
            1,
            prefix,
            style_for("muted", no_color),
            width.saturating_sub(2),
        );
        let mut cursor_x = 1 + text_width(prefix) as u16;
        let switch_hint = i18n::narrow_projects_switch(lang);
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
            i18n::pane_projects_title(lang),
            app.focus == PaneFocus::Projects,
            true,
            i18n::pane_projects_hint(lang),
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
            let (day, _) = local_day_and_time_for(str_v(rec, "finished_at"), now, lang);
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

    let list_title = i18n::pane_sessions_title(
        app.global_mode,
        app.selected_project_summary().map(|p| p.name.as_str()),
        lang,
    );
    let list_hint = i18n::pane_sessions_hint(app.history_view, lang);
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
                let label = if !expired && status == "working" {
                    icon.to_string()
                } else {
                    format!("{icon} {}", i18n::status_badge_text(status, expired, lang))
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
                    let (_, hh_mm) =
                        local_day_and_time_for(str_v(rec, "finished_at"), utc_now(), lang);
                    let dur = format_duration_for(
                        str_v(rec, "started_at"),
                        str_v(rec, "finished_at"),
                        true,
                        lang,
                    );
                    let br = str_v(rec, "branch");
                    let mut meta = format!(" · {hh_mm} · {dur}");
                    if !br.is_empty() && br != "main" && br != "master" {
                        meta.push_str(&format!(" · {br}"));
                    }
                    ellipsis(&meta, available / 2)
                } else {
                    let agent = {
                        let a = str_v(rec, "agent");
                        if a.is_empty() {
                            i18n::unknown_agent(lang)
                        } else {
                            a
                        }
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
        let empty = i18n::empty_sessions_text(
            app.loaded,
            !app.error.is_empty(),
            !app.filter_text.is_empty() || app.history_filter != HistoryFilter::All,
            lang,
        );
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
        let raw_lines =
            build_detail_lines_for(rec, &app.sessions, residual.as_ref(), app.global_mode, lang);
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
        let empty = i18n::empty_details_text(app.loaded, !app.error.is_empty(), lang);
        put_str(
            buf,
            det_inner_top,
            det_inner_x,
            empty,
            style_for("muted", no_color),
            det_inner_w as u16,
        );
    }

    let detail_hint = i18n::pane_details_hint(app.terminal_available, lang);
    draw_frame_box(
        buf,
        detail_x,
        detail_y,
        detail_w,
        detail_h,
        i18n::pane_details_title(lang),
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

    if app.help_open {
        draw_help_overlay(buf, app, no_color);
    }
}
