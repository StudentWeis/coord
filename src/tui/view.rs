use crate::i18n::{self, Lang};
use crate::path_util::short_path;
use crate::time_util::{format_duration_for, format_time, local_day_and_time_for, utc_now};
use crate::tui::app::{
    CorruptConfirmMode, DashboardApp, HistoryFilter, MouseAction, MouseRegion, PaneFocus,
    ProjectListEntry, SIDEBAR_MIN_WIDTH, SINGLE_TWO_COL_MIN_WIDTH, SPINNER, StyledSpan,
    THREE_COL_MIN_WIDTH, WorktreeConfirmMode, adjust_scroll, build_detail_document_for, ellipsis,
    text_width, wrap_detail_document, wrap_lines,
};
use crossterm::event::KeyCode;
use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::style::{Color, Modifier, Style};
use serde_json::Value;

#[derive(Clone, Copy)]
struct RenderArea {
    width: u16,
    height: u16,
    no_color: bool,
}

#[derive(Clone, Copy)]
struct RowRect {
    x: u16,
    y: u16,
    w: u16,
}

#[derive(Clone, Copy)]
struct PaneRect {
    x: u16,
    y: u16,
    w: u16,
    h: u16,
}

#[derive(Clone, Copy)]
struct ModalListConfig {
    x: u16,
    inner_w: u16,
    per_item: u16,
    sep_y: u16,
    selected_idx: usize,
}

#[derive(Clone, Copy)]
struct StripCursor {
    y: u16,
    x: u16,
    max_x: u16,
}

enum HelpRow<'a> {
    Heading(&'a str),
    Entry(&'a i18n::HelpEntry),
    Blank,
    Divider,
    Note(&'a str),
}

enum DisplayRow {
    Header(String),
    Record(usize),
}

struct SessionRowLayout<'a> {
    list_x: u16,
    list_w: u16,
    content_w: u16,
    status_col_w: u16,
    proj_col_w: u16,
    selected_index: usize,
    spinner_tick: usize,
    use_text_badge: bool,
    now: chrono::DateTime<chrono::Utc>,
    now_str: &'a str,
}

struct BodyLayout {
    project_w: u16,
    list_x: u16,
    list_w: u16,
    list_h: u16,
    detail_x: u16,
    detail_y: u16,
    detail_w: u16,
    detail_h: u16,
}

fn saturating_u16(n: usize) -> u16 {
    u16::try_from(n).unwrap_or(u16::MAX)
}

fn text_width_u16(s: &str) -> u16 {
    saturating_u16(text_width(s))
}

fn style_for(name: &str, no_color: bool) -> Style {
    if no_color {
        return match name {
            "selected" => Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD),
            "title" | "heading" | "blocked" | "scope_pending" | "bold" => {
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
        "bold" => Style::default().add_modifier(Modifier::BOLD),
        "border" | "muted" => Style::default().fg(Color::DarkGray),
        "heading" => Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::BOLD),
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

#[expect(
    clippy::too_many_arguments,
    reason = "rect coordinates and viewport bounds for hit testing"
)]
fn push_mouse_region(
    regions: &mut Vec<MouseRegion>,
    x: u16,
    y: u16,
    w: u16,
    h: u16,
    area_w: u16,
    area_h: u16,
    action: MouseAction,
) {
    if w == 0 || h == 0 || x >= area_w || y >= area_h {
        return;
    }
    regions.push(MouseRegion {
        x,
        y,
        right: (x.saturating_add(w)).min(area_w),
        bottom: (y.saturating_add(h)).min(area_h),
        action,
    });
}

fn put_str(buf: &mut Buffer, y: u16, x: u16, text: &str, style: Style, max_span: u16) -> u16 {
    let area = buf.area;
    if y >= area.height || x >= area.width || max_span == 0 {
        return 0;
    }
    let available = (area.width.saturating_sub(x)).min(max_span) as usize;
    if available == 0 {
        return 0;
    }
    let clipped = ellipsis(text, available);
    let drawn = text_width_u16(&clipped);
    buf.set_string(x, y, clipped, style);
    drawn
}

fn put_spans(
    buf: &mut Buffer,
    y: u16,
    x: u16,
    spans: &[StyledSpan],
    max_span: u16,
    no_color: bool,
) -> u16 {
    let mut cursor = x;
    let mut remaining = max_span;
    for span in spans {
        if remaining == 0 {
            break;
        }
        let st = if span.style.is_empty() {
            Style::default()
        } else {
            style_for(span.style, no_color)
        };
        let drawn = put_str(buf, y, cursor, &span.text, st, remaining);
        cursor = cursor.saturating_add(drawn);
        remaining = remaining.saturating_sub(drawn);
    }
    cursor.saturating_sub(x)
}

#[expect(
    clippy::too_many_arguments,
    reason = "box geometry, title, footer hint, and styling options"
)]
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
        let cap_w = text_width_u16(&cap);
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
    let max_offset = total - size_usize;
    let clamped_offset = offset.min(max_offset);
    let start = (size_usize - thumb) * clamped_offset / max_offset;
    let style = style_for("muted", no_color);
    for row in 0..size_usize {
        let ch = if (start..start + thumb).contains(&row) {
            "┃"
        } else {
            "│"
        };
        put_str(buf, y + saturating_u16(row), x, ch, style, 1);
    }
}

fn project_badge_segments(item: &ProjectListEntry) -> Vec<(String, &'static str)> {
    let mut parts = Vec::new();
    if !item.error.is_empty() {
        parts.push(("!".to_string(), "blocked"));
        return parts;
    }
    if item.active_count > 0 {
        parts.push((item.active_count.to_string(), "working"));
    }
    if item.blocked_count > 0 || item.expired_count > 0 {
        parts.push(("⊘".to_string(), "blocked"));
    }
    if item.active_corrupt_count > 0 {
        parts.push(("⚠".to_string(), "blocked"));
    }
    if item.residual_worktree_count > 0 {
        parts.push((
            format!("w{}", item.residual_worktree_count),
            "scope_pending",
        ));
    }
    if parts.is_empty() {
        parts.push(("·".to_string(), "muted"));
    }
    parts
}

fn badge_segments_width(segs: &[(String, &'static str)]) -> u16 {
    if segs.is_empty() {
        return 0;
    }
    let text_sum: usize = segs.iter().map(|(t, _)| text_width(t)).sum();
    saturating_u16(text_sum + segs.len().saturating_sub(1))
}

fn badge_segments_plain(segs: &[(String, &'static str)]) -> (String, &'static str) {
    let text = segs
        .iter()
        .map(|(t, _)| t.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    let color = segs
        .iter()
        .find(|(_, c)| *c == "blocked")
        .or_else(|| segs.iter().find(|(_, c)| *c == "working"))
        .or_else(|| segs.iter().find(|(_, c)| *c == "scope_pending"))
        .map_or("muted", |(_, c)| *c);
    (text, color)
}

fn draw_badge_segments(
    buf: &mut Buffer,
    y: u16,
    x: u16,
    segs: &[(String, &'static str)],
    base_style: Style,
    force_base: bool,
    no_color: bool,
) {
    let mut cursor = x;
    for (idx, (text, color_key)) in segs.iter().enumerate() {
        if idx > 0 {
            put_str(buf, y, cursor, " ", base_style, 1);
            cursor = cursor.saturating_add(1);
        }
        let st = if force_base {
            base_style
        } else {
            style_for(color_key, no_color).patch(base_style)
        };
        let w = text_width_u16(text);
        put_str(buf, y, cursor, text, st, w);
        cursor = cursor.saturating_add(w);
    }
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

fn str_v<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or("")
}

#[expect(
    clippy::too_many_arguments,
    reason = "column layout, entry metadata, and hit-test viewport bounds"
)]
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
            let badge_w = text_width_u16(badge);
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
        push_mouse_region(
            mouse_regions,
            x,
            row,
            col_w,
            1,
            area_w,
            area_h,
            MouseAction::TriggerKey(KeyCode::Char(ch)),
        );
    }
}

fn draw_help_two_col(
    buf: &mut Buffer,
    app: &mut DashboardApp,
    left_sec: &i18n::HelpSection,
    right_sec: &i18n::HelpSection,
    title: &str,
    mouse_note: &str,
    area: RenderArea,
) {
    let rows_count = left_sec.entries.len().max(right_sec.entries.len());
    let rows_u16 = saturating_u16(rows_count);
    let min_two_col_h = rows_u16 + 7;
    let top_pad = u16::from(area.height >= min_two_col_h + 2);
    let box_w = (area.width.saturating_sub(4)).min(92);
    let box_h = (top_pad + 1 + rows_u16 + 4).min(area.height.saturating_sub(2));
    let x = (area.width - box_w) / 2;
    let top = (area.height - box_h) / 2;

    clear_modal_rect(buf, x, top, box_w, box_h, area.no_color);
    draw_frame_box(
        buf,
        x,
        top,
        box_w,
        box_h,
        title,
        true,
        true,
        i18n::help_footer_hint(false, app.lang),
        area.no_color,
    );

    let inner_x = x + 3;
    let inner_w = box_w.saturating_sub(6);
    let left_w = (inner_w.saturating_sub(5)) * 54 / 100;
    let div_x = inner_x + left_w + 2;
    let right_x = div_x + 3;
    let right_w = (inner_x + inner_w).saturating_sub(right_x);
    let heading_y = top + 1 + top_pad;
    let heading_st = style_for("heading", area.no_color);
    let border_st = style_for("border", area.no_color);
    put_str(buf, heading_y, inner_x, left_sec.title, heading_st, left_w);
    put_str(buf, heading_y, div_x, "│", border_st, 1);
    put_str(
        buf,
        heading_y,
        right_x,
        right_sec.title,
        heading_st,
        right_w,
    );

    let items_top = heading_y + 1;
    let sep_y = top + box_h - 3;
    for idx in 0..rows_count {
        let row = items_top + saturating_u16(idx);
        if row >= sep_y {
            break;
        }
        put_str(buf, row, div_x, "│", border_st, 1);
        if let Some(item) = left_sec.entries.get(idx) {
            draw_help_entry(
                buf,
                row,
                inner_x,
                left_w,
                12,
                item,
                area.no_color,
                &mut app.mouse_regions,
                area.width,
                area.height,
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
                area.no_color,
                &mut app.mouse_regions,
                area.width,
                area.height,
            );
        }
    }

    put_str(
        buf,
        sep_y,
        inner_x,
        &"─".repeat(inner_w as usize),
        border_st,
        inner_w,
    );
    put_str(
        buf,
        sep_y + 1,
        inner_x,
        mouse_note,
        style_for("muted", area.no_color),
        inner_w,
    );
    app.help_offset = 0;
}

fn build_help_rows<'a>(
    left_sec: &'a i18n::HelpSection,
    right_sec: &'a i18n::HelpSection,
    mouse_note: &'a str,
) -> Vec<HelpRow<'a>> {
    let mut rows = Vec::new();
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
    rows
}

fn draw_help_single_col(
    buf: &mut Buffer,
    app: &mut DashboardApp,
    left_sec: &i18n::HelpSection,
    right_sec: &i18n::HelpSection,
    title: &str,
    mouse_note: &str,
    area: RenderArea,
) {
    let rows = build_help_rows(left_sec, right_sec, mouse_note);
    let box_w = (area.width.saturating_sub(2)).min(68);
    let box_h = (area.height.saturating_sub(2)).min(saturating_u16(rows.len()) + 2);
    let x = (area.width - box_w) / 2;
    let top = (area.height - box_h) / 2;
    let cap = (box_h.saturating_sub(2)).max(1) as usize;
    let scrollable = rows.len() > cap;
    app.help_offset = app.help_offset.min(rows.len().saturating_sub(cap));

    clear_modal_rect(buf, x, top, box_w, box_h, area.no_color);
    draw_frame_box(
        buf,
        x,
        top,
        box_w,
        box_h,
        title,
        true,
        true,
        i18n::help_footer_hint(scrollable, app.lang),
        area.no_color,
    );
    push_mouse_region(
        &mut app.mouse_regions,
        x,
        top,
        box_w,
        box_h,
        area.width,
        area.height,
        MouseAction::ScrollHelp,
    );

    let inner_x = x + 2;
    let inner_w = box_w.saturating_sub(4);
    for (idx, row_item) in rows.iter().skip(app.help_offset).take(cap).enumerate() {
        let y = top + 1 + saturating_u16(idx);
        match row_item {
            HelpRow::Heading(heading) => {
                put_str(
                    buf,
                    y,
                    inner_x,
                    heading,
                    style_for("heading", area.no_color),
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
                    area.no_color,
                    &mut app.mouse_regions,
                    area.width,
                    area.height,
                );
            }
            HelpRow::Blank => {}
            HelpRow::Divider => {
                put_str(
                    buf,
                    y,
                    inner_x,
                    &"─".repeat(inner_w as usize),
                    style_for("border", area.no_color),
                    inner_w,
                );
            }
            HelpRow::Note(note) => {
                put_str(
                    buf,
                    y,
                    inner_x,
                    note,
                    style_for("muted", area.no_color),
                    inner_w,
                );
            }
        }
    }
    draw_scrollbar(
        buf,
        x + box_w - 1,
        top + 1,
        saturating_u16(cap),
        rows.len(),
        app.help_offset,
        area.no_color,
    );
}

fn draw_help_overlay(buf: &mut Buffer, app: &mut DashboardApp, no_color: bool) {
    let area = RenderArea {
        width: buf.area.width,
        height: buf.area.height,
        no_color,
    };
    let lang = app.lang;

    dim_backdrop(buf, no_color);
    app.mouse_regions.clear();

    let (left_sec, right_sec) = i18n::help_sections(app.global_mode, app.motion, lang);
    let title = i18n::help_modal_title(lang);
    let mouse_note = i18n::help_mouse_note(lang);
    let rows_count = left_sec.entries.len().max(right_sec.entries.len());
    let min_two_col_h = saturating_u16(rows_count) + 7;
    if area.width >= 90 && area.height >= min_two_col_h {
        draw_help_two_col(buf, app, &left_sec, &right_sec, &title, mouse_note, area);
    } else {
        draw_help_single_col(buf, app, &left_sec, &right_sec, &title, mouse_note, area);
    }
}

fn draw_stop_modal(buf: &mut Buffer, app: &mut DashboardApp, target: &Value, no_color: bool) {
    let area = buf.area;
    let width = area.width;
    let height = area.height;
    let lang = app.lang;

    dim_backdrop(buf, no_color);
    app.mouse_regions.clear();

    let proj = str_v(target, "project");
    let show_proj = app.global_mode && !proj.is_empty();
    let box_w = (width.saturating_sub(4)).min(76).max(36.min(width));
    let inner_w = box_w.saturating_sub(4);

    let mut content_lines: Vec<(String, &'static str)> = Vec::new();
    if show_proj {
        content_lines.push((i18n::stop_modal_project(proj, lang), "heading"));
    }
    let mut wrapped_task = wrap_lines(str_v(target, "task"), inner_w as usize);
    if wrapped_task.len() > 2 {
        wrapped_task.truncate(2);
        if let Some(last) = wrapped_task.last_mut() {
            *last = ellipsis(&format!("{last}…"), inner_w as usize);
        }
    }
    for line in wrapped_task {
        content_lines.push((line, "bold"));
    }
    content_lines.push((str_v(target, "session_id").to_string(), "muted"));
    content_lines.push((i18n::stop_modal_desc_1(lang).to_string(), ""));
    content_lines.push((i18n::stop_modal_desc_2(lang).to_string(), "muted"));

    // Borders (2) + content + blank spacer (1) + button row (1)
    let box_h = (saturating_u16(content_lines.len()) + 4).min(height.saturating_sub(2).max(6));
    let x = (width.saturating_sub(box_w)) / 2;
    let top = (height.saturating_sub(box_h)) / 2;

    clear_modal_rect(buf, x, top, box_w, box_h, no_color);
    draw_frame_box(
        buf,
        x,
        top,
        box_w,
        box_h,
        i18n::stop_modal_title(lang),
        true,
        true,
        i18n::stop_modal_keys(lang),
        no_color,
    );

    let btn_row = top + box_h - 2;
    for (idx, (line, st_key)) in content_lines.iter().enumerate() {
        let row = top + 1 + saturating_u16(idx);
        if row + 1 >= btn_row {
            break;
        }
        let st = if st_key.is_empty() {
            Style::default()
        } else {
            style_for(st_key, no_color)
        };
        put_str(buf, row, x + 2, line, st, inner_w);
    }

    let cancel_lbl = i18n::stop_modal_cancel_btn(app.stop_confirmed, lang);
    let confirm_lbl = i18n::stop_modal_confirm_btn(app.stop_confirmed, lang);
    let cancel_w = text_width_u16(cancel_lbl);
    let confirm_w = text_width_u16(confirm_lbl);
    let confirm_x = x + 2 + cancel_w + 4;

    let cancel_style = if app.stop_confirmed {
        style_for("muted", no_color)
    } else {
        style_for("selected", no_color)
    };
    let confirm_style = if app.stop_confirmed {
        style_for("blocked", no_color).add_modifier(Modifier::REVERSED | Modifier::BOLD)
    } else {
        style_for("blocked", no_color)
    };

    put_str(buf, btn_row, x + 2, cancel_lbl, cancel_style, cancel_w);
    push_mouse_region(
        &mut app.mouse_regions,
        x + 2,
        btn_row,
        cancel_w,
        1,
        width,
        height,
        MouseAction::TriggerKey(KeyCode::Char('n')),
    );
    put_str(
        buf,
        btn_row,
        confirm_x,
        confirm_lbl,
        confirm_style,
        confirm_w,
    );
    push_mouse_region(
        &mut app.mouse_regions,
        confirm_x,
        btn_row,
        confirm_w,
        1,
        width,
        height,
        MouseAction::TriggerKey(KeyCode::Char('y')),
    );
}

fn draw_picker_row(
    buf: &mut Buffer,
    app: &mut DashboardApp,
    item: &ProjectListEntry,
    rect: RowRect,
    is_sel: bool,
    area: RenderArea,
) {
    let badge_segs = project_badge_segments(item);
    let right_w = badge_segments_width(&badge_segs);
    let cur = if item.is_current { "● " } else { "" };
    let pin = if item.pinned { "* " } else { "" };
    let prefix = if is_sel { "› " } else { "  " };
    let path_str = if item.repo_root.is_empty() {
        i18n::picker_projects_count(app.projects.len(), app.lang)
    } else {
        format!("  {}", short_path(&item.repo_root))
    };
    let left_label = format!("{prefix}{cur}{pin}{}", item.name);
    let row_style = if is_sel {
        style_for("selected", area.no_color)
    } else {
        Style::default()
    };
    put_str(
        buf,
        rect.y,
        rect.x,
        &" ".repeat(rect.w as usize),
        row_style,
        rect.w,
    );
    let max_left = rect.w.saturating_sub(right_w + 1);
    let used_left = put_str(buf, rect.y, rect.x, &left_label, row_style, max_left);
    let path_space = rect.w.saturating_sub(used_left + right_w + 1);
    if path_space > 4 {
        let ps = if is_sel {
            row_style
        } else {
            style_for("muted", area.no_color)
        };
        put_str(buf, rect.y, rect.x + used_left, &path_str, ps, path_space);
    }
    if rect.w > right_w {
        draw_badge_segments(
            buf,
            rect.y,
            rect.x + rect.w - right_w,
            &badge_segs,
            row_style,
            is_sel,
            area.no_color,
        );
    }
    push_mouse_region(
        &mut app.mouse_regions,
        rect.x,
        rect.y,
        rect.w,
        1,
        area.width,
        area.height,
        MouseAction::PickerProject(item.key.clone()),
    );
}

fn draw_picker_modal(buf: &mut Buffer, app: &mut DashboardApp, no_color: bool) {
    let area = RenderArea {
        width: buf.area.width,
        height: buf.area.height,
        no_color,
    };
    let lang = app.lang;

    dim_backdrop(buf, no_color);
    app.mouse_regions.clear();

    let entries = app.picker_entries();
    let box_w = (area.width.saturating_sub(4))
        .min(80)
        .max(36.min(area.width));
    let box_h = (area.height.saturating_sub(2)).min((saturating_u16(entries.len()) + 5).max(9));
    let x = (area.width.saturating_sub(box_w)) / 2;
    let top = (area.height.saturating_sub(box_h)) / 2;

    clear_modal_rect(buf, x, top, box_w, box_h, no_color);
    draw_frame_box(
        buf,
        x,
        top,
        box_w,
        box_h,
        i18n::picker_modal_title(lang),
        true,
        true,
        i18n::picker_footer(lang),
        no_color,
    );
    push_mouse_region(
        &mut app.mouse_regions,
        x,
        top,
        box_w,
        box_h,
        area.width,
        area.height,
        MouseAction::ScrollPicker,
    );

    let inner_w = box_w.saturating_sub(4);
    put_str(
        buf,
        top + 1,
        x + 2,
        &i18n::picker_search_line(&app.project_picker_query, lang),
        style_for("title", no_color),
        inner_w,
    );
    put_str(
        buf,
        top + 2,
        x + 2,
        &"─".repeat(inner_w as usize),
        style_for("border", no_color),
        inner_w,
    );

    let list_top = top + 3;
    let capacity = (box_h.saturating_sub(4)).max(1) as usize;
    let selected_idx = app
        .project_picker_selected
        .min(entries.len().saturating_sub(1));
    app.picker_scroll = adjust_scroll(app.picker_scroll, selected_idx, entries.len(), capacity);

    for (row_idx, item) in entries
        .iter()
        .skip(app.picker_scroll)
        .take(capacity)
        .enumerate()
    {
        let rect = RowRect {
            x: x + 2,
            y: list_top + saturating_u16(row_idx),
            w: inner_w,
        };
        let is_sel = app.picker_scroll + row_idx == selected_idx;
        draw_picker_row(buf, app, item, rect, is_sel, area);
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
    draw_scrollbar(
        buf,
        x + box_w - 1,
        list_top,
        saturating_u16(capacity),
        entries.len(),
        app.picker_scroll,
        no_color,
    );
}

fn draw_worktree_row(
    buf: &mut Buffer,
    app: &mut DashboardApp,
    idx: usize,
    item: &crate::registry::ResidualWorktree,
    row: &mut u16,
    cfg: ModalListConfig,
    area: RenderArea,
) {
    let is_sel = idx == cfg.selected_idx;
    let prefix = if is_sel { "› " } else { "  " };
    let proj = if app.global_mode && app.selected_project_key.is_none() {
        format!("[{}] ", item.project)
    } else {
        String::new()
    };
    let task_part = if item.task.is_empty() {
        String::new()
    } else {
        format!(" · {}", item.task)
    };
    let status_lbl = i18n::worktree_status_label(item, app.lang);
    let title = format!("{prefix}{proj}{} ({status_lbl}){task_part}", item.branch);
    let status_color = match item.status.as_str() {
        "reclaimable" => "completed",
        "dirty" => "blocked",
        _ => "scope_pending",
    };
    let style = if is_sel {
        style_for("selected", area.no_color)
    } else {
        style_for(status_color, area.no_color)
    };
    if is_sel {
        put_str(
            buf,
            *row,
            cfg.x,
            &" ".repeat(cfg.inner_w as usize),
            style,
            cfg.inner_w,
        );
    }
    put_str(buf, *row, cfg.x, &title, style, cfg.inner_w);
    push_mouse_region(
        &mut app.mouse_regions,
        cfg.x,
        *row,
        cfg.inner_w,
        cfg.per_item,
        area.width,
        area.height,
        MouseAction::SelectWorktree(idx),
    );
    *row += 1;
    if cfg.per_item == 2 && *row < cfg.sep_y {
        let detail = item.cleanup_command.as_deref().map_or_else(
            || format!("    {}", short_path(&item.worktree)),
            |c| format!("    {c}"),
        );
        put_str(
            buf,
            *row,
            cfg.x,
            &detail,
            style_for("muted", area.no_color),
            cfg.inner_w,
        );
        *row += 1;
    }
}

fn draw_worktrees_footer(
    buf: &mut Buffer,
    app: &DashboardApp,
    x: u16,
    sep_y: u16,
    inner_w: u16,
    no_color: bool,
) {
    put_str(
        buf,
        sep_y,
        x,
        &"─".repeat(inner_w as usize),
        style_for("border", no_color),
        inner_w,
    );
    let note_y = sep_y + 1;
    if let Some(ref confirm) = app.worktrees_confirm {
        let label = match confirm {
            WorktreeConfirmMode::One(target) => target.branch.clone(),
            WorktreeConfirmMode::All => {
                let count = app
                    .residual_worktrees
                    .iter()
                    .filter(|w| w.status == "reclaimable")
                    .count();
                i18n::worktrees_confirm_all_label(count, app.lang)
            }
        };
        put_str(
            buf,
            note_y,
            x,
            &i18n::worktrees_confirm_prompt(&label, app.lang),
            style_for("blocked", no_color).add_modifier(Modifier::BOLD),
            inner_w,
        );
    } else {
        let (msg, st) = if !app.action_error.is_empty() {
            (
                app.action_error.as_str(),
                style_for("blocked", no_color).add_modifier(Modifier::BOLD),
            )
        } else if !app.action_message.is_empty() {
            (app.action_message.as_str(), style_for("muted", no_color))
        } else {
            (
                i18n::worktrees_safety_note(app.lang),
                style_for("muted", no_color),
            )
        };
        put_str(buf, note_y, x, msg, st, inner_w);
    }
}

fn draw_worktrees_modal(buf: &mut Buffer, app: &mut DashboardApp, no_color: bool) {
    let area = RenderArea {
        width: buf.area.width,
        height: buf.area.height,
        no_color,
    };
    let lang = app.lang;

    dim_backdrop(buf, no_color);
    app.mouse_regions.clear();

    let items_len = app.residual_worktrees.len();
    let box_w = (area.width.saturating_sub(4))
        .min(96)
        .max(36.min(area.width));
    let box_h = (area.height.saturating_sub(2))
        .min((saturating_u16(items_len).saturating_mul(2) + 5).max(9));
    let x = (area.width.saturating_sub(box_w)) / 2;
    let top = (area.height.saturating_sub(box_h)) / 2;

    clear_modal_rect(buf, x, top, box_w, box_h, no_color);
    draw_frame_box(
        buf,
        x,
        top,
        box_w,
        box_h,
        &i18n::worktrees_modal_title(items_len, lang),
        true,
        true,
        i18n::worktrees_footer(lang),
        no_color,
    );
    push_mouse_region(
        &mut app.mouse_regions,
        x,
        top,
        box_w,
        box_h,
        area.width,
        area.height,
        MouseAction::ScrollWorktrees,
    );

    let inner_w = box_w.saturating_sub(4);
    let list_rows = (box_h.saturating_sub(4)).max(1) as usize;
    let per_item = if list_rows >= 4 { 2 } else { 1 };
    let capacity = (list_rows / per_item).max(1);
    let selected_idx = app.worktrees_selected.min(items_len.saturating_sub(1));
    app.worktrees_scroll = adjust_scroll(app.worktrees_scroll, selected_idx, items_len, capacity);

    let sep_y = top + box_h - 3;
    let cfg = ModalListConfig {
        x: x + 2,
        inner_w,
        per_item: saturating_u16(per_item),
        sep_y,
        selected_idx,
    };
    let items_snapshot = app.residual_worktrees.clone();
    let mut row = top + 1;
    for (i, item) in items_snapshot
        .iter()
        .enumerate()
        .skip(app.worktrees_scroll)
        .take(capacity)
    {
        draw_worktree_row(buf, app, i, item, &mut row, cfg, area);
    }

    draw_worktrees_footer(buf, app, x + 2, sep_y, inner_w, no_color);
    draw_scrollbar(
        buf,
        x + box_w - 1,
        top + 1,
        saturating_u16(list_rows),
        items_len,
        app.worktrees_scroll,
        no_color,
    );
}

fn draw_corrupt_row(
    buf: &mut Buffer,
    app: &mut DashboardApp,
    idx: usize,
    item: &crate::store::CorruptEntry,
    row: &mut u16,
    cfg: ModalListConfig,
    area: RenderArea,
) {
    let is_history = item.location.as_deref() == Some("history");
    let ignored = app
        .ignored_corrupt
        .contains(&DashboardApp::corrupt_key(item));
    let is_sel = idx == cfg.selected_idx;
    let prefix = if is_sel { "› " } else { "  " };
    let proj = if app.global_mode && app.selected_project_key.is_none() {
        item.project
            .as_deref()
            .map_or_else(String::new, |p| format!("[{p}] "))
    } else {
        String::new()
    };
    let badge = i18n::corrupt_loc_badge(is_history, app.lang);
    let tag = if ignored {
        i18n::corrupt_muted_tag(app.lang)
    } else {
        ""
    };
    let title_line = format!("{prefix}{proj}{badge} {}{tag}", item.file);
    let style = if is_sel {
        style_for("selected", area.no_color)
    } else if ignored {
        style_for("muted", area.no_color)
    } else {
        Style::default()
    };
    if is_sel {
        put_str(
            buf,
            *row,
            cfg.x,
            &" ".repeat(cfg.inner_w as usize),
            style,
            cfg.inner_w,
        );
    }
    put_str(buf, *row, cfg.x, &title_line, style, cfg.inner_w);
    push_mouse_region(
        &mut app.mouse_regions,
        cfg.x,
        *row,
        cfg.inner_w,
        cfg.per_item,
        area.width,
        area.height,
        MouseAction::SelectCorrupt(idx),
    );
    *row += 1;
    if cfg.per_item == 2 && *row < cfg.sep_y {
        put_str(
            buf,
            *row,
            cfg.x,
            &format!("    {}", item.error),
            style_for("muted", area.no_color),
            cfg.inner_w,
        );
        *row += 1;
    }
}

fn draw_corrupt_footer(
    buf: &mut Buffer,
    app: &DashboardApp,
    x: u16,
    sep_y: u16,
    inner_w: u16,
    no_color: bool,
) {
    put_str(
        buf,
        sep_y,
        x,
        &"─".repeat(inner_w as usize),
        style_for("border", no_color),
        inner_w,
    );
    let note_y = sep_y + 1;
    if let Some(ref confirm) = app.corrupt_confirm {
        let label = match confirm {
            CorruptConfirmMode::One(target) => target.file.clone(),
            CorruptConfirmMode::All => i18n::corrupt_confirm_all_label(app.corrupt.len(), app.lang),
        };
        put_str(
            buf,
            note_y,
            x,
            &i18n::corrupt_confirm_prompt(&label, app.lang),
            style_for("blocked", no_color).add_modifier(Modifier::BOLD),
            inner_w,
        );
    } else {
        put_str(
            buf,
            note_y,
            x,
            i18n::corrupt_info_note(app.lang),
            style_for("muted", no_color),
            inner_w,
        );
    }
}

fn draw_corrupt_modal(buf: &mut Buffer, app: &mut DashboardApp, no_color: bool) {
    let area = RenderArea {
        width: buf.area.width,
        height: buf.area.height,
        no_color,
    };
    let lang = app.lang;

    dim_backdrop(buf, no_color);
    app.mouse_regions.clear();

    let items_len = app.corrupt.len();
    let box_w = (area.width.saturating_sub(4))
        .min(92)
        .max(36.min(area.width));
    let box_h = (area.height.saturating_sub(2))
        .min((saturating_u16(items_len).saturating_mul(2) + 5).max(9));
    let x = (area.width.saturating_sub(box_w)) / 2;
    let top = (area.height.saturating_sub(box_h)) / 2;

    clear_modal_rect(buf, x, top, box_w, box_h, no_color);
    draw_frame_box(
        buf,
        x,
        top,
        box_w,
        box_h,
        &i18n::corrupt_modal_title(items_len, lang),
        true,
        true,
        i18n::corrupt_footer(lang),
        no_color,
    );
    push_mouse_region(
        &mut app.mouse_regions,
        x,
        top,
        box_w,
        box_h,
        area.width,
        area.height,
        MouseAction::ScrollCorrupt,
    );

    let inner_w = box_w.saturating_sub(4);
    let list_rows = (box_h.saturating_sub(4)).max(1) as usize;
    let per_item = if list_rows >= 4 { 2 } else { 1 };
    let capacity = (list_rows / per_item).max(1);
    let selected_idx = app.corrupt_selected.min(items_len.saturating_sub(1));
    app.corrupt_scroll = adjust_scroll(app.corrupt_scroll, selected_idx, items_len, capacity);

    let sep_y = top + box_h - 3;
    let cfg = ModalListConfig {
        x: x + 2,
        inner_w,
        per_item: saturating_u16(per_item),
        sep_y,
        selected_idx,
    };
    let items_snapshot = app.corrupt.clone();
    let mut row = top + 1;
    for (i, item) in items_snapshot
        .iter()
        .enumerate()
        .skip(app.corrupt_scroll)
        .take(capacity)
    {
        draw_corrupt_row(buf, app, i, item, &mut row, cfg, area);
    }

    draw_corrupt_footer(buf, app, x + 2, sep_y, inner_w, no_color);
    draw_scrollbar(
        buf,
        x + box_w - 1,
        top + 1,
        saturating_u16(list_rows),
        items_len,
        app.corrupt_scroll,
        no_color,
    );
}

fn draw_header_tabs(
    buf: &mut Buffer,
    app: &mut DashboardApp,
    mut cursor_x: u16,
    left_limit: u16,
    history_corrupt_len: usize,
    area: RenderArea,
) -> u16 {
    let lang = app.lang;

    // Active tab
    let active_tab_text = i18n::header_active_tab(app.sessions.len(), !app.history_view, lang);
    let active_style = if app.history_view {
        style_for("muted", area.no_color)
    } else {
        style_for("title", area.no_color)
    };
    if cursor_x < left_limit {
        let ax = cursor_x;
        let aw = put_str(
            buf,
            0,
            ax,
            &active_tab_text,
            active_style,
            left_limit.saturating_sub(ax),
        );
        push_mouse_region(
            &mut app.mouse_regions,
            ax,
            0,
            aw,
            1,
            area.width,
            area.height,
            MouseAction::TriggerKey(KeyCode::Char('h')),
        );
        cursor_x = ax.saturating_add(aw).saturating_add(2);
    }

    // History tab
    let history_badge =
        i18n::header_history_badge(app.history_records.len(), app.history_total, lang);
    let history_tab_text = if app.history_view {
        let mut parts = vec![history_badge];
        if let Some(tag) = i18n::header_history_filter_tag(app.history_filter, lang) {
            parts.push(tag.to_string());
        }
        format!("[{}]", parts.join(" · "))
    } else {
        history_badge
    };
    let history_style = if app.history_view {
        style_for("title", area.no_color)
    } else {
        style_for("muted", area.no_color)
    };
    if cursor_x < left_limit {
        let hx = cursor_x;
        let mut hw = put_str(
            buf,
            0,
            hx,
            &history_tab_text,
            history_style,
            left_limit.saturating_sub(hx),
        );
        if !app.history_view && history_corrupt_len > 0 && hx + hw + 2 < left_limit {
            let warn_txt = format!(" ⚠{history_corrupt_len}");
            let ww = put_str(
                buf,
                0,
                hx + hw,
                &warn_txt,
                style_for("blocked", area.no_color).add_modifier(Modifier::BOLD),
                left_limit.saturating_sub(hx + hw),
            );
            hw = hw.saturating_add(ww);
        }
        push_mouse_region(
            &mut app.mouse_regions,
            hx,
            0,
            hw,
            1,
            area.width,
            area.height,
            MouseAction::TriggerKey(KeyCode::Char('l')),
        );
        cursor_x = hx.saturating_add(hw).saturating_add(2);
    }
    cursor_x
}

fn draw_header_pills(
    buf: &mut Buffer,
    app: &mut DashboardApp,
    mut cursor_x: u16,
    left_limit: u16,
    active_corrupt_len: usize,
    history_corrupt_len: usize,
    area: RenderArea,
) {
    // Worktrees pill
    let wt_count = app.residual_worktrees.len();
    if wt_count > 0 && cursor_x < left_limit {
        let wx = cursor_x;
        let prefix_w = put_str(
            buf,
            0,
            wx,
            "w ",
            style_for("muted", area.no_color),
            left_limit.saturating_sub(wx),
        );
        let lbl = i18n::header_worktrees_label(wt_count, app.lang);
        let lbl_w = put_str(
            buf,
            0,
            wx + prefix_w,
            &lbl,
            style_for("scope_pending", area.no_color),
            left_limit.saturating_sub(wx + prefix_w),
        );
        let total_w = prefix_w.saturating_add(lbl_w);
        push_mouse_region(
            &mut app.mouse_regions,
            wx,
            0,
            total_w,
            1,
            area.width,
            area.height,
            MouseAction::TriggerKey(KeyCode::Char('w')),
        );
        cursor_x = wx.saturating_add(total_w).saturating_add(2);
    }

    // Corrupt pill (always accessible from header even when footer shows toast/error)
    let corrupt_count = if active_corrupt_len > 0 {
        active_corrupt_len
    } else if app.history_view {
        history_corrupt_len
    } else {
        0
    };
    if corrupt_count > 0 && cursor_x + 4 < left_limit {
        let cx = cursor_x;
        let kw = put_str(
            buf,
            0,
            cx,
            "! ",
            style_for("muted", area.no_color),
            left_limit.saturating_sub(cx),
        );
        let cw = put_str(
            buf,
            0,
            cx + kw,
            &format!("⚠{corrupt_count}"),
            style_for("blocked", area.no_color).add_modifier(Modifier::BOLD),
            left_limit.saturating_sub(cx + kw),
        );
        push_mouse_region(
            &mut app.mouse_regions,
            cx,
            0,
            kw.saturating_add(cw),
            1,
            area.width,
            area.height,
            MouseAction::TriggerKey(KeyCode::Char('!')),
        );
    }
}

fn draw_header_brand(
    buf: &mut Buffer,
    mut cursor_x: u16,
    left_limit: u16,
    area: RenderArea,
) -> u16 {
    let brand_w = put_str(
        buf,
        0,
        cursor_x,
        "COORD",
        style_for("title", area.no_color),
        left_limit.saturating_sub(cursor_x),
    );
    cursor_x = cursor_x.saturating_add(brand_w);
    if area.width >= 80 && cursor_x < left_limit {
        let ver = format!(" v{}", i18n::VERSION);
        let vw = put_str(
            buf,
            0,
            cursor_x,
            &ver,
            style_for("muted", area.no_color),
            left_limit.saturating_sub(cursor_x),
        );
        cursor_x = cursor_x.saturating_add(vw);
    }
    if cursor_x < left_limit {
        let sep_w = put_str(
            buf,
            0,
            cursor_x,
            " · ",
            style_for("muted", area.no_color),
            left_limit.saturating_sub(cursor_x),
        );
        cursor_x = cursor_x.saturating_add(sep_w);
    }
    cursor_x
}

fn draw_header(buf: &mut Buffer, app: &mut DashboardApp, area: RenderArea) {
    let lang = app.lang;
    let quit_lbl = i18n::header_quit(lang);
    let help_lbl = i18n::header_help(lang);
    let quit_w = text_width_u16(quit_lbl);
    let help_w = text_width_u16(help_lbl);
    let quit_x = area.width.saturating_sub(quit_w + 1);
    let help_x = quit_x.saturating_sub(help_w + 2);

    let busy = app.busy_label();
    let busy_w = if busy.is_empty() {
        0
    } else {
        text_width_u16(&busy).min(18)
    };
    let busy_x = if busy_w > 0 {
        help_x.saturating_sub(busy_w + 2)
    } else {
        help_x
    };
    if busy_w > 0 {
        put_str(
            buf,
            0,
            busy_x,
            &busy,
            style_for("heading", area.no_color),
            busy_w,
        );
    }

    let left_limit = busy_x.saturating_sub(1);
    let mut cursor_x = draw_header_brand(buf, 1, left_limit, area);

    let active_corrupt_len = app.visible_corrupt(Some("active")).len();
    let history_corrupt_len = app.visible_corrupt(Some("history")).len();
    cursor_x = draw_header_tabs(buf, app, cursor_x, left_limit, history_corrupt_len, area);
    draw_header_pills(
        buf,
        app,
        cursor_x,
        left_limit,
        active_corrupt_len,
        history_corrupt_len,
        area,
    );

    // Right controls (? Help, q Quit)
    put_str(
        buf,
        0,
        help_x,
        help_lbl,
        style_for("muted", area.no_color),
        help_w,
    );
    push_mouse_region(
        &mut app.mouse_regions,
        help_x,
        0,
        help_w,
        1,
        area.width,
        area.height,
        MouseAction::TriggerKey(KeyCode::Char('?')),
    );
    put_str(
        buf,
        0,
        quit_x,
        quit_lbl,
        style_for("muted", area.no_color),
        quit_w,
    );
    push_mouse_region(
        &mut app.mouse_regions,
        quit_x,
        0,
        quit_w,
        1,
        area.width,
        area.height,
        MouseAction::TriggerKey(KeyCode::Char('q')),
    );
}

fn ordered_narrow_projects(app: &DashboardApp) -> Vec<ProjectListEntry> {
    let entries = app.all_project_entries();
    let sel_idx = entries
        .iter()
        .position(|e| e.key == app.selected_project_key)
        .unwrap_or(0);
    let mut ordered = Vec::with_capacity(entries.len());
    if !entries.is_empty() {
        ordered.push(entries[0].clone());
        if sel_idx > 0 {
            ordered.push(entries[sel_idx].clone());
        }
        for (i, item) in entries.into_iter().enumerate() {
            if i != 0 && i != sel_idx {
                ordered.push(item);
            }
        }
    }
    ordered
}

fn draw_narrow_project_pill(
    buf: &mut Buffer,
    app: &mut DashboardApp,
    item: ProjectListEntry,
    cursor: StripCursor,
    remaining_after: usize,
    area: RenderArea,
) -> Option<u16> {
    let is_sel = item.key == app.selected_project_key;
    let segs = project_badge_segments(&item);
    let (badge, badge_color) = badge_segments_plain(&segs);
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
    let overflow_reserve = if remaining_after > 0 {
        text_width_u16(&format!(" +{remaining_after}"))
    } else {
        0
    };
    let avail = cursor.max_x.saturating_sub(cursor.x);
    let pill_w = text_width_u16(&label);
    let pill_style = if is_sel {
        style_for("selected", area.no_color)
    } else if badge != "·" {
        style_for(badge_color, area.no_color)
    } else {
        style_for("muted", area.no_color)
    };

    if pill_w + overflow_reserve > avail {
        if is_sel && avail >= 5 {
            let target_w = avail.saturating_sub(overflow_reserve).max(5);
            let inner_max = target_w.saturating_sub(2) as usize;
            let clipped = format!(
                "[{}]",
                ellipsis(&format!("{}{badge_txt}", item.name), inner_max)
            );
            let drawn = put_str(buf, cursor.y, cursor.x, &clipped, pill_style, target_w);
            push_mouse_region(
                &mut app.mouse_regions,
                cursor.x,
                cursor.y,
                drawn,
                1,
                area.width,
                area.height,
                MouseAction::SelectProject(item.key),
            );
            return Some(cursor.x.saturating_add(drawn).saturating_add(2));
        }
        return None;
    }

    put_str(buf, cursor.y, cursor.x, &label, pill_style, pill_w);
    push_mouse_region(
        &mut app.mouse_regions,
        cursor.x,
        cursor.y,
        pill_w,
        1,
        area.width,
        area.height,
        MouseAction::SelectProject(item.key),
    );
    Some(cursor.x.saturating_add(pill_w).saturating_add(2))
}

fn draw_narrow_projects_strip(
    buf: &mut Buffer,
    app: &mut DashboardApp,
    strip_y: u16,
    area: RenderArea,
) {
    let lang = app.lang;
    let prefix = i18n::narrow_projects_prefix(lang);
    put_str(
        buf,
        strip_y,
        1,
        prefix,
        style_for("muted", area.no_color),
        area.width.saturating_sub(2),
    );
    let mut cursor_x = 1 + text_width_u16(prefix);
    let switch_hint = i18n::narrow_projects_switch(lang);
    let switch_w = text_width_u16(switch_hint);
    let switch_x = area.width.saturating_sub(switch_w + 1);
    let max_strip_x = switch_x.saturating_sub(2);

    let ordered = ordered_narrow_projects(app);
    let total_entries = ordered.len();
    let mut rendered_count = 0usize;
    for (idx, item) in ordered.into_iter().enumerate() {
        let remaining_after = total_entries.saturating_sub(idx + 1);
        let cursor = StripCursor {
            y: strip_y,
            x: cursor_x,
            max_x: max_strip_x,
        };
        let Some(next_x) = draw_narrow_project_pill(buf, app, item, cursor, remaining_after, area)
        else {
            break;
        };
        cursor_x = next_x;
        rendered_count += 1;
    }

    if rendered_count < total_entries && cursor_x < max_strip_x {
        let hidden = total_entries - rendered_count;
        let more_txt = format!("+{hidden}");
        let mw = put_str(
            buf,
            strip_y,
            cursor_x,
            &more_txt,
            style_for("muted", area.no_color),
            max_strip_x.saturating_sub(cursor_x),
        );
        push_mouse_region(
            &mut app.mouse_regions,
            cursor_x,
            strip_y,
            mw,
            1,
            area.width,
            area.height,
            MouseAction::TriggerKey(KeyCode::Char('p')),
        );
    }

    put_str(
        buf,
        strip_y,
        switch_x,
        switch_hint,
        style_for("muted", area.no_color),
        switch_w,
    );
    push_mouse_region(
        &mut app.mouse_regions,
        switch_x,
        strip_y,
        switch_w,
        1,
        area.width,
        area.height,
        MouseAction::TriggerKey(KeyCode::Char('p')),
    );
}

fn draw_footer(
    buf: &mut Buffer,
    app: &mut DashboardApp,
    footer_y: u16,
    show_sidebar: bool,
    area: RenderArea,
) {
    let lang = app.lang;
    let active_corrupt = app.visible_corrupt(Some("active"));
    let history_corrupt = app.visible_corrupt(Some("history"));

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

    let (left_text, left_style, click_action) = if !error_warning.is_empty() {
        (
            error_warning,
            style_for("blocked", area.no_color).add_modifier(Modifier::BOLD),
            None,
        )
    } else if !app.action_message.is_empty() {
        let st = if app.action_message.starts_with('✓') {
            style_for("completed", area.no_color)
        } else {
            style_for("heading", area.no_color)
        };
        (app.action_message.clone(), st, None)
    } else if !corrupt_warning.is_empty() {
        (
            corrupt_warning,
            style_for("blocked", area.no_color).add_modifier(Modifier::BOLD),
            Some(MouseAction::TriggerKey(KeyCode::Char('!'))),
        )
    } else if let Some(first_warn) = app
        .project_warnings
        .first()
        .or_else(|| app.startup_warnings.first())
    {
        (
            first_warn.clone(),
            style_for("scope_pending", area.no_color),
            None,
        )
    } else {
        (
            i18n::footer_hints(
                app.focus,
                app.global_mode,
                show_sidebar,
                app.history_view,
                app.terminal_available,
                lang,
            )
            .to_string(),
            style_for("muted", area.no_color),
            None,
        )
    };

    let updated_txt = i18n::header_updated(&app.updated, lang);
    let updated_w = text_width_u16(&updated_txt);
    let show_updated = area.width >= 64 && area.width.saturating_sub(updated_w + 4) >= 30;
    let left_avail = if show_updated {
        area.width.saturating_sub(updated_w + 4)
    } else {
        area.width.saturating_sub(2)
    };

    let drawn_w = put_str(buf, footer_y, 1, &left_text, left_style, left_avail);
    if let Some(action) = click_action {
        push_mouse_region(
            &mut app.mouse_regions,
            1,
            footer_y,
            drawn_w,
            1,
            area.width,
            area.height,
            action,
        );
    }
    if show_updated {
        let ux = area.width.saturating_sub(updated_w + 1);
        put_str(
            buf,
            footer_y,
            ux,
            &updated_txt,
            style_for("muted", area.no_color),
            updated_w,
        );
    }
}

fn draw_sidebar_row(
    buf: &mut Buffer,
    app: &mut DashboardApp,
    entry_idx: usize,
    item: &ProjectListEntry,
    y: u16,
    project_w: u16,
    area: RenderArea,
) {
    let proj_inner = project_w.saturating_sub(2);
    let is_sel = item.key == app.selected_project_key;
    let active_sel = is_sel && app.focus == PaneFocus::Projects;
    let row_style = if active_sel {
        style_for("selected", area.no_color)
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

    // Numeric jump hint (0..=9)
    let mut name_x: u16 = 2;
    if entry_idx <= 9 {
        let idx_style = if active_sel {
            row_style
        } else {
            style_for("muted", area.no_color).patch(row_style)
        };
        put_str(buf, y, name_x, &entry_idx.to_string(), idx_style, 1);
    }
    name_x += 2;

    let badge_segs = project_badge_segments(item);
    let badge_w = badge_segments_width(&badge_segs);
    let badge_x = project_w.saturating_sub(badge_w + 2);
    let max_name_end = badge_x.saturating_sub(1);

    if item.is_current && name_x + 2 < max_name_end {
        let cur_style = if active_sel {
            row_style
        } else {
            style_for("heading", area.no_color).patch(row_style)
        };
        put_str(buf, y, name_x, "● ", cur_style, 2);
        name_x += 2;
    }
    if item.pinned && name_x + 2 < max_name_end {
        let pin_style = if active_sel {
            row_style
        } else {
            style_for("scope_pending", area.no_color).patch(row_style)
        };
        put_str(buf, y, name_x, "* ", pin_style, 2);
        name_x += 2;
    }

    let name_space = max_name_end.saturating_sub(name_x).max(1);
    let name_style = if is_sel {
        row_style
    } else if item.active_count > 0
        || item.pinned
        || item.is_current
        || item.residual_worktree_count > 0
        || item.key.is_none()
    {
        Style::default()
    } else {
        style_for("muted", area.no_color)
    };
    put_str(buf, y, name_x, &item.name, name_style, name_space);
    draw_badge_segments(
        buf,
        y,
        badge_x,
        &badge_segs,
        row_style,
        active_sel,
        area.no_color,
    );
    push_mouse_region(
        &mut app.mouse_regions,
        1,
        y,
        proj_inner,
        1,
        area.width,
        area.height,
        MouseAction::SelectProject(item.key.clone()),
    );
}

fn draw_sidebar(
    buf: &mut Buffer,
    app: &mut DashboardApp,
    body_y: u16,
    project_w: u16,
    body_h: u16,
    area: RenderArea,
) {
    let lang = app.lang;
    let proj_entries = app.all_project_entries();
    let proj_cap = (body_h.saturating_sub(2)).max(1) as usize;
    let sel_proj_idx = proj_entries
        .iter()
        .position(|e| e.key == app.selected_project_key)
        .unwrap_or(0);
    let mut proj_rows: Vec<Option<(usize, ProjectListEntry)>> =
        vec![Some((0, proj_entries[0].clone()))];
    if proj_entries.len() > 1 {
        proj_rows.push(None);
        for (idx, e) in proj_entries.into_iter().enumerate().skip(1) {
            proj_rows.push(Some((idx, e)));
        }
    }
    let sel_proj_row = if sel_proj_idx == 0 {
        0
    } else {
        sel_proj_idx + 1
    };
    app.project_scroll = adjust_scroll(app.project_scroll, sel_proj_row, proj_rows.len(), proj_cap);

    draw_frame_box(
        buf,
        0,
        body_y,
        project_w,
        body_h,
        i18n::pane_projects_title(lang),
        app.focus == PaneFocus::Projects,
        true,
        "",
        area.no_color,
    );
    push_mouse_region(
        &mut app.mouse_regions,
        0,
        body_y,
        project_w,
        body_h,
        area.width,
        area.height,
        MouseAction::FocusPane(PaneFocus::Projects),
    );

    let proj_inner = project_w.saturating_sub(2);
    for (row_idx, maybe_item) in proj_rows
        .iter()
        .skip(app.project_scroll)
        .take(proj_cap)
        .enumerate()
    {
        let y = body_y + 1 + saturating_u16(row_idx);
        let Some((entry_idx, item)) = maybe_item else {
            put_str(
                buf,
                y,
                2,
                &"─".repeat(proj_inner.saturating_sub(2) as usize),
                style_for("border", area.no_color),
                proj_inner.saturating_sub(2),
            );
            continue;
        };
        draw_sidebar_row(buf, app, *entry_idx, item, y, project_w, area);
    }
    draw_scrollbar(
        buf,
        project_w - 1,
        body_y + 1,
        saturating_u16(proj_cap),
        proj_rows.len(),
        app.project_scroll,
        area.no_color,
    );
}

fn build_display_rows(
    history_view: bool,
    records: &[Value],
    selected_index: usize,
    now: chrono::DateTime<chrono::Utc>,
    lang: Lang,
) -> (Vec<DisplayRow>, usize) {
    let mut display_rows = Vec::new();
    let mut selected_row = 0usize;
    if history_view {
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
            display_rows.push(DisplayRow::Record(idx));
        }
    } else {
        selected_row = selected_index;
        for idx in 0..records.len() {
            display_rows.push(DisplayRow::Record(idx));
        }
    }
    (display_rows, selected_row)
}

fn draw_filter_bar(
    buf: &mut Buffer,
    app: &DashboardApp,
    records_len: usize,
    pane: PaneRect,
    no_color: bool,
) -> (u16, usize) {
    let content_w = pane.w.saturating_sub(2);
    let filter_visible = app.filter_editing || !app.filter_text.is_empty();
    let list_top = pane.y + 1;
    if !filter_visible || pane.h < 4 {
        return (list_top, (pane.h.saturating_sub(2)).max(1) as usize);
    }
    let total_unfiltered = if app.history_view {
        app.history_records.len()
    } else {
        app.sessions.len()
    };
    let hint = i18n::filter_bar_hint(app.filter_editing, records_len, total_unfiltered, app.lang);
    let hint_w = text_width_u16(&hint);
    let query_prefix = if app.filter_editing {
        format!(" / {}_", app.filter_text)
    } else {
        format!(" / {}", app.filter_text)
    };
    let query_style = if app.filter_editing {
        style_for("title", no_color)
    } else {
        style_for("heading", no_color)
    };
    let query_max = if content_w > hint_w + 8 {
        content_w.saturating_sub(hint_w + 2)
    } else {
        content_w
    };
    put_str(
        buf,
        list_top,
        pane.x + 1,
        &query_prefix,
        query_style,
        query_max,
    );
    if content_w > hint_w + 8 {
        put_str(
            buf,
            list_top,
            pane.x + 1 + content_w - hint_w - 1,
            &hint,
            style_for("muted", no_color),
            hint_w,
        );
    }
    (list_top + 1, (pane.h.saturating_sub(3)).max(1) as usize)
}

fn format_session_row_meta(
    rec: &Value,
    history_view: bool,
    now: chrono::DateTime<chrono::Utc>,
    now_str: &str,
    avail: usize,
    lang: Lang,
) -> String {
    let agent = {
        let a = str_v(rec, "agent");
        if a.is_empty() {
            i18n::unknown_agent(lang)
        } else {
            a
        }
    };
    if history_view {
        let (_, hh_mm) = local_day_and_time_for(str_v(rec, "finished_at"), now, lang);
        let dur = format_duration_for(
            str_v(rec, "started_at"),
            str_v(rec, "finished_at"),
            true,
            lang,
        );
        if avail >= 52 {
            format!("{agent} · {dur:>4} · {hh_mm}")
        } else if avail >= 32 {
            format!("{dur} · {hh_mm}")
        } else {
            hh_mm
        }
    } else {
        let br = {
            let b = str_v(rec, "branch");
            if b.is_empty() { "-" } else { b }
        };
        let elapsed = format_duration_for(str_v(rec, "started_at"), now_str, true, lang);
        let wt_prefix = if rec.get("workspace").is_some() && !br.starts_with("coord/") {
            "wt:"
        } else {
            ""
        };
        if avail >= 52 {
            format!("{agent} · {wt_prefix}{br} · {elapsed}")
        } else if avail >= 32 {
            format!("{agent} · {elapsed}")
        } else {
            elapsed
        }
    }
}

fn session_status_badge(
    status: &str,
    expired: bool,
    animated: bool,
    spinner_tick: usize,
    use_text_badge: bool,
    lang: Lang,
) -> (String, &str) {
    let icon = if status == "working" && !expired && animated {
        SPINNER[spinner_tick % SPINNER.len()]
    } else if expired {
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
    let label = if use_text_badge {
        format!("{icon} {}", i18n::status_badge_text(status, expired, lang))
    } else {
        icon.to_string()
    };
    let color_key = if expired || status == "abandoned" {
        "scope_pending"
    } else if status == "superseded" {
        "heading"
    } else {
        status
    };
    (label, color_key)
}

#[derive(Clone, Copy)]
struct TaskMetaDraw {
    y: u16,
    task_x: u16,
    row_right: u16,
    active_sel: bool,
    sel_style: Style,
}

fn draw_session_task_and_meta(
    buf: &mut Buffer,
    app: &DashboardApp,
    rec: &Value,
    layout: &SessionRowLayout<'_>,
    draw: TaskMetaDraw,
    area: RenderArea,
) {
    let avail = draw.row_right.saturating_sub(draw.task_x) as usize;
    let raw_meta = format_session_row_meta(
        rec,
        app.history_view,
        layout.now,
        layout.now_str,
        avail,
        app.lang,
    );
    let max_meta_w = (avail * 45 / 100).max(5);
    let meta = ellipsis(&raw_meta, max_meta_w);
    let meta_w = text_width(&meta);
    let gap = if meta_w > 0 && avail > meta_w + 2 {
        2
    } else {
        0
    };
    let task_space = avail.saturating_sub(meta_w + gap);
    if task_space > 0 {
        put_str(
            buf,
            draw.y,
            draw.task_x,
            str_v(rec, "task"),
            draw.sel_style,
            saturating_u16(task_space),
        );
    }
    if meta_w > 0 && avail >= meta_w {
        let meta_w_u16 = saturating_u16(meta_w);
        let meta_x = draw.row_right.saturating_sub(meta_w_u16);
        let meta_style = if draw.active_sel {
            draw.sel_style
        } else {
            style_for("muted", area.no_color)
        };
        put_str(buf, draw.y, meta_x, &meta, meta_style, meta_w_u16);
    }
}

fn draw_session_record_row(
    buf: &mut Buffer,
    app: &mut DashboardApp,
    rec: &Value,
    rec_idx: usize,
    y: u16,
    layout: &SessionRowLayout<'_>,
    area: RenderArea,
) {
    push_mouse_region(
        &mut app.mouse_regions,
        layout.list_x + 1,
        y,
        layout.content_w,
        1,
        area.width,
        area.height,
        MouseAction::SelectSession(rec_idx),
    );
    let res = str_v(rec, "result");
    let status = if res.is_empty() {
        str_v(rec, "status")
    } else {
        res
    };
    let is_sel = rec_idx == layout.selected_index;
    let highlight = app.motion && app.changed.contains_key(&app.record_key(rec));
    let active_sel = is_sel && app.focus == PaneFocus::List;
    let mut sel_style = if active_sel {
        style_for("selected", area.no_color)
    } else if is_sel || highlight {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        Style::default()
    };
    if highlight {
        sel_style = sel_style.add_modifier(Modifier::BOLD);
    }

    let expired = !app.history_view && rec.get("expired").and_then(Value::as_bool) == Some(true);
    let (label, status_color_key) = session_status_badge(
        status,
        expired,
        !app.history_view && app.motion,
        layout.spinner_tick,
        layout.use_text_badge,
        app.lang,
    );

    put_str(
        buf,
        y,
        layout.list_x + 1,
        &format!(
            "{}{}",
            if is_sel { "›" } else { " " },
            " ".repeat(layout.content_w.saturating_sub(1) as usize)
        ),
        sel_style,
        layout.content_w,
    );

    let status_style = if active_sel {
        sel_style
    } else {
        style_for(status_color_key, area.no_color).patch(sel_style)
    };
    put_str(
        buf,
        y,
        layout.list_x + 3,
        &label,
        status_style,
        layout.status_col_w,
    );

    let mut task_x = layout.list_x + 3 + layout.status_col_w + 1;
    let row_right = layout.list_x + layout.list_w - 2; // 1 space right margin before border

    if layout.proj_col_w > 0 && task_x + layout.proj_col_w < row_right {
        let proj_name = str_v(rec, "project");
        if !proj_name.is_empty() {
            let max_name = layout.proj_col_w.saturating_sub(3) as usize;
            let ptag = format!("[{}]", ellipsis(proj_name, max_name));
            let pstyle = if active_sel {
                sel_style
            } else {
                style_for("heading", area.no_color).patch(sel_style)
            };
            put_str(
                buf,
                y,
                task_x,
                &ptag,
                pstyle,
                layout.proj_col_w.saturating_sub(1),
            );
        }
        task_x = task_x.saturating_add(layout.proj_col_w);
    }

    draw_session_task_and_meta(
        buf,
        app,
        rec,
        layout,
        TaskMetaDraw {
            y,
            task_x,
            row_right,
            active_sel,
            sel_style,
        },
        area,
    );
}

fn compute_session_row_layout<'a>(
    app: &DashboardApp,
    records: &[Value],
    selected_index: usize,
    pane: PaneRect,
    now: chrono::DateTime<chrono::Utc>,
    now_str: &'a str,
) -> SessionRowLayout<'a> {
    let content_w = pane.w.saturating_sub(2);
    let show_proj_tag = app.global_mode && app.selected_project_key.is_none() && content_w >= 44;
    let use_text_badge = content_w >= 54;
    let status_col_w: u16 = if !use_text_badge {
        1
    } else if app.history_view {
        match app.lang {
            Lang::En => 12,
            Lang::Zh => 8,
        }
    } else {
        match app.lang {
            Lang::En => 9,
            Lang::Zh => 8,
        }
    };
    let proj_col_w: u16 = if show_proj_tag && !records.is_empty() {
        let max_proj = records
            .iter()
            .map(|r| text_width(str_v(r, "project")))
            .max()
            .unwrap_or(0);
        if max_proj > 0 {
            saturating_u16(max_proj.clamp(4, 14) + 3)
        } else {
            0
        }
    } else {
        0
    };
    let spinner_tick = if app.motion && !app.history_view {
        let millis = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis());
        usize::try_from((millis / 180) % (SPINNER.len() as u128)).unwrap_or(0)
    } else {
        0
    };
    SessionRowLayout {
        list_x: pane.x,
        list_w: pane.w,
        content_w,
        status_col_w,
        proj_col_w,
        selected_index,
        spinner_tick,
        use_text_badge,
        now,
        now_str,
    }
}

fn draw_sessions_pane(
    buf: &mut Buffer,
    app: &mut DashboardApp,
    records: &[Value],
    selected_index: usize,
    pane: PaneRect,
    area: RenderArea,
) {
    let lang = app.lang;
    let now = utc_now();
    let now_str = format_time(now);
    let (display_rows, selected_row) =
        build_display_rows(app.history_view, records, selected_index, now, lang);

    let list_title = i18n::pane_sessions_title(
        app.global_mode,
        app.selected_project_summary().map(|p| p.name.as_str()),
        lang,
    );
    draw_frame_box(
        buf,
        pane.x,
        pane.y,
        pane.w,
        pane.h,
        &list_title,
        app.focus == PaneFocus::List,
        true,
        "",
        area.no_color,
    );
    push_mouse_region(
        &mut app.mouse_regions,
        pane.x,
        pane.y,
        pane.w,
        pane.h,
        area.width,
        area.height,
        MouseAction::FocusPane(PaneFocus::List),
    );

    let content_w = pane.w.saturating_sub(2);
    let (items_top, capacity) = draw_filter_bar(buf, app, records.len(), pane, area.no_color);
    app.list_scroll = adjust_scroll(app.list_scroll, selected_row, display_rows.len(), capacity);
    let row_layout = compute_session_row_layout(app, records, selected_index, pane, now, &now_str);

    for (i, row_entry) in display_rows
        .iter()
        .skip(app.list_scroll)
        .take(capacity)
        .enumerate()
    {
        let y = items_top + saturating_u16(i);
        match row_entry {
            DisplayRow::Header(day) => {
                put_str(
                    buf,
                    y,
                    pane.x + 2,
                    &format!("── {day} ──"),
                    style_for("muted", area.no_color).add_modifier(Modifier::BOLD),
                    content_w.saturating_sub(1),
                );
            }
            DisplayRow::Record(rec_idx) => {
                draw_session_record_row(
                    buf,
                    app,
                    &records[*rec_idx],
                    *rec_idx,
                    y,
                    &row_layout,
                    area,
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
            items_top,
            pane.x + 1,
            empty,
            style_for("muted", area.no_color),
            content_w,
        );
    }
    draw_scrollbar(
        buf,
        pane.x + pane.w - 1,
        items_top,
        saturating_u16(capacity),
        display_rows.len(),
        app.list_scroll,
        area.no_color,
    );
}

fn draw_details_pane(
    buf: &mut Buffer,
    app: &mut DashboardApp,
    records: &[Value],
    selected_index: usize,
    pane: PaneRect,
    area: RenderArea,
) {
    let lang = app.lang;
    let det_inner_x = pane.x + 2;
    let det_inner_top = pane.y + 1;
    let det_inner_w = pane.w.saturating_sub(4) as usize;
    let det_inner_h = pane.h.saturating_sub(2) as usize;
    let mut detail_total = 0usize;

    push_mouse_region(
        &mut app.mouse_regions,
        pane.x,
        pane.y,
        pane.w,
        pane.h,
        area.width,
        area.height,
        MouseAction::FocusPane(PaneFocus::Detail),
    );

    if !records.is_empty() && det_inner_w > 0 && det_inner_h > 0 {
        let rec = &records[selected_index];
        let residual = app.residual_for_record(rec).cloned();
        let doc =
            build_detail_document_for(rec, &app.sessions, residual.as_ref(), app.global_mode, lang);
        let wrapped = wrap_detail_document(&doc, det_inner_w);
        detail_total = wrapped.len();
        app.detail_offset = app
            .detail_offset
            .min(wrapped.len().saturating_sub(det_inner_h));
        for (row_idx, spans) in wrapped
            .iter()
            .skip(app.detail_offset)
            .take(det_inner_h)
            .enumerate()
        {
            put_spans(
                buf,
                det_inner_top + saturating_u16(row_idx),
                det_inner_x,
                spans,
                saturating_u16(det_inner_w),
                area.no_color,
            );
        }
    } else if det_inner_h > 0 && det_inner_w > 0 {
        let empty = i18n::empty_details_text(app.loaded, !app.error.is_empty(), lang);
        put_str(
            buf,
            det_inner_top,
            det_inner_x,
            empty,
            style_for("muted", area.no_color),
            saturating_u16(det_inner_w),
        );
    }

    draw_frame_box(
        buf,
        pane.x,
        pane.y,
        pane.w,
        pane.h,
        i18n::pane_details_title(lang),
        app.focus == PaneFocus::Detail,
        true,
        "",
        area.no_color,
    );
    draw_scrollbar(
        buf,
        pane.x + pane.w - 1,
        det_inner_top,
        saturating_u16(det_inner_h),
        detail_total,
        app.detail_offset,
        area.no_color,
    );
}

fn compute_body_layout(show_sidebar: bool, width: u16, body_y: u16, body_h: u16) -> BodyLayout {
    if show_sidebar && width >= THREE_COL_MIN_WIDTH {
        let pw = (width / 6).clamp(24, 30);
        let lx = pw + 1;
        let rem = width.saturating_sub(lx);
        let lw = (rem.saturating_sub(1) * 48 / 100).clamp(52, 76);
        let dx = lx + lw + 1;
        let dw = width.saturating_sub(dx);
        BodyLayout {
            project_w: pw,
            list_x: lx,
            list_w: lw,
            list_h: body_h,
            detail_x: dx,
            detail_y: body_y,
            detail_w: dw,
            detail_h: body_h,
        }
    } else if show_sidebar {
        let pw = (width / 5).clamp(24, 32);
        let lx = pw + 1;
        let lw = width.saturating_sub(lx);
        let desired = (body_h * 38 / 100).max(4);
        let max_lh = body_h.saturating_sub(4).max(3);
        let lh = desired.min(max_lh);
        BodyLayout {
            project_w: pw,
            list_x: lx,
            list_w: lw,
            list_h: lh,
            detail_x: lx,
            detail_y: body_y + lh,
            detail_w: lw,
            detail_h: body_h.saturating_sub(lh),
        }
    } else if width >= SINGLE_TWO_COL_MIN_WIDTH {
        let lw = (width.saturating_sub(1) * 45 / 100).clamp(46, 66);
        let dx = lw + 1;
        let dw = width.saturating_sub(dx);
        BodyLayout {
            project_w: 0,
            list_x: 0,
            list_w: lw,
            list_h: body_h,
            detail_x: dx,
            detail_y: body_y,
            detail_w: dw,
            detail_h: body_h,
        }
    } else {
        let desired = (body_h * 38 / 100).max(4);
        let max_lh = body_h.saturating_sub(4).max(3);
        let lh = desired.min(max_lh);
        BodyLayout {
            project_w: 0,
            list_x: 0,
            list_w: width,
            list_h: lh,
            detail_x: 0,
            detail_y: body_y + lh,
            detail_w: width,
            detail_h: body_h.saturating_sub(lh),
        }
    }
}

/// Renders the interactive dashboard frame and refreshes clickable mouse hit regions.
pub fn draw(frame: &mut Frame<'_>, app: &mut DashboardApp) {
    let frame_area = frame.area();
    let area = RenderArea {
        width: frame_area.width,
        height: frame_area.height,
        no_color: std::env::var_os("NO_COLOR").is_some(),
    };
    let lang = app.lang;
    let buf = frame.buffer_mut();
    app.mouse_regions.clear();

    if area.height < 12 || area.width < 40 {
        put_str(
            buf,
            0,
            0,
            i18n::min_size_title(lang),
            Style::default(),
            area.width,
        );
        put_str(
            buf,
            2,
            0,
            i18n::min_size_hint(lang),
            style_for("muted", area.no_color),
            area.width,
        );
        return;
    }

    draw_header(buf, app, area);

    let show_sidebar = app.global_mode && area.width >= SIDEBAR_MIN_WIDTH && !app.sidebar_collapsed;
    let show_narrow_strip = app.global_mode && area.width < SIDEBAR_MIN_WIDTH;
    app.last_sidebar_visible = show_sidebar;
    if !show_sidebar && app.focus == PaneFocus::Projects {
        app.focus = PaneFocus::List;
    }

    let mut body_y: u16 = 1;
    if show_narrow_strip {
        draw_narrow_projects_strip(buf, app, body_y, area);
        body_y += 1;
    }

    let footer_y = area.height - 1;
    let body_h = footer_y.saturating_sub(body_y);
    let layout = compute_body_layout(show_sidebar, area.width, body_y, body_h);

    if show_sidebar {
        draw_sidebar(buf, app, body_y, layout.project_w, body_h, area);
    }

    let records = app.filtered_records();
    let selected_index = app.index_in(&records);

    draw_sessions_pane(
        buf,
        app,
        &records,
        selected_index,
        PaneRect {
            x: layout.list_x,
            y: body_y,
            w: layout.list_w,
            h: layout.list_h,
        },
        area,
    );

    draw_details_pane(
        buf,
        app,
        &records,
        selected_index,
        PaneRect {
            x: layout.detail_x,
            y: layout.detail_y,
            w: layout.detail_w,
            h: layout.detail_h,
        },
        area,
    );

    draw_footer(buf, app, footer_y, show_sidebar, area);

    // Render active modal over dimmed backdrop (consistent across all 5 overlays)
    if let Some(target) = app.stop_target.clone() {
        draw_stop_modal(buf, app, &target, area.no_color);
    } else if app.project_picker_open {
        draw_picker_modal(buf, app, area.no_color);
    } else if app.worktrees_open {
        draw_worktrees_modal(buf, app, area.no_color);
    } else if app.corrupt_open {
        draw_corrupt_modal(buf, app, area.no_color);
    } else if app.help_open {
        draw_help_overlay(buf, app, area.no_color);
    }
}
