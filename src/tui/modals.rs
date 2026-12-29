//! Modal overlays matching Python Vital's sysmon/screens.py 1:1 in layout, colors, and click hitboxes.

use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Cell, Clear, Paragraph, Row, Table, Wrap};
use ratatui::Frame;
use unicode_segmentation::UnicodeSegmentation;

use crate::formatting::{number, size};
use crate::tui::render::{
    AMBER, BG, CURSOR_BG, CURSOR_FG, CYAN, DIVIDER, MINT, MUTED, ODD_ROW, RED, SURFACE, TEXT,
};
use crate::tui::state::{Modal, TuiApp};

fn format_size(v: f64) -> String {
    size(Some(v))
}

fn t<'a>(zh: bool, zh_s: &'a str, en_s: &'a str) -> &'a str {
    if zh {
        zh_s
    } else {
        en_s
    }
}

pub fn centered_rect(pct_x: u16, pct_y: u16, r: Rect) -> Rect {
    let v = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Percentage((100 - pct_y) / 2),
            Constraint::Percentage(pct_y),
            Constraint::Percentage((100 - pct_y) / 2),
        ])
        .split(r);
    Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage((100 - pct_x) / 2),
            Constraint::Percentage(pct_x),
            Constraint::Percentage((100 - pct_x) / 2),
        ])
        .split(v[1])[1]
}

fn monitor_dialog_rect(area: Rect, max_w: u16, pct_x: u16, pct_y: u16) -> Rect {
    let w = ((area.width as u32 * pct_x as u32) / 100)
        .min(max_w as u32)
        .min(area.width as u32)
        .max(24.min(area.width as u32)) as u16;
    let h = ((area.height as u32 * pct_y as u32) / 100)
        .min(area.height as u32)
        .max(10.min(area.height as u32)) as u16;
    let x = area.x + area.width.saturating_sub(w) / 2;
    let y = area.y + area.height.saturating_sub(h) / 2;
    Rect::new(x, y, w, h)
}

fn fixed_dialog_rect(area: Rect, max_w: u16, height: u16) -> Rect {
    let w = max_w
        .min(area.width.saturating_sub(2))
        .max(24.min(area.width));
    let h = height
        .min(area.height.saturating_sub(2))
        .max(6.min(area.height));
    let x = area.x + area.width.saturating_sub(w) / 2;
    let y = area.y + area.height.saturating_sub(h) / 2;
    Rect::new(x, y, w, h)
}

fn modal_block<'a>(title: String) -> Block<'a> {
    Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Plain)
        .border_style(Style::default().fg(CYAN))
        .style(Style::default().bg(BG).fg(TEXT))
        .title(Span::styled(
            format!(" {title} "),
            Style::default().fg(CYAN).add_modifier(Modifier::BOLD),
        ))
}

/// Render a Python Textual-style dark footer bar inside a modal, registering clickable hitboxes.
fn render_modal_footer(
    f: &mut Frame,
    app: &mut TuiApp,
    area: Rect,
    items: &[(&str, &str, &'static str)],
) {
    if area.height == 0 || area.width == 0 {
        return;
    }
    f.render_widget(
        Paragraph::new("").style(Style::default().bg(SURFACE).fg(TEXT)),
        area,
    );
    let mut x = area.x + 1;
    for (key, label, action_id) in items {
        let key_w = key.chars().count() as u16;
        let lbl_w = display_width(label);
        let item_w = key_w + 1 + lbl_w + 2;
        if x >= area.x + area.width {
            break;
        }
        let avail = (area.x + area.width).saturating_sub(x);
        let w = item_w.min(avail);
        let rect = Rect::new(x, area.y, w, 1);
        let line = Line::from(vec![
            Span::styled(
                (*key).to_string(),
                Style::default()
                    .fg(CYAN)
                    .bg(SURFACE)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(" ", Style::default().bg(SURFACE)),
            Span::styled((*label).to_string(), Style::default().fg(TEXT).bg(SURFACE)),
        ]);
        f.render_widget(Paragraph::new(line), rect);
        app.hits.modal_buttons.push((rect, *action_id));
        x = x.saturating_add(item_w);
    }
}

/// Render a row of clickable styled buttons and register their hitboxes.
fn render_button_row(
    f: &mut Frame,
    app: &mut TuiApp,
    area: Rect,
    buttons: &[(&str, &'static str, Color, Color)],
) {
    if area.height == 0 || area.width == 0 {
        return;
    }
    let mut x = area.x;
    for (label, action_id, fg, bg) in buttons {
        let w = (display_width(label) + 4).max(10);
        if x >= area.x + area.width {
            break;
        }
        let bw = w.min((area.x + area.width).saturating_sub(x));
        let rect = Rect::new(x, area.y, bw, 1);
        let text = format!("  {label}  ");
        f.render_widget(
            Paragraph::new(text).style(
                Style::default()
                    .fg(*fg)
                    .bg(*bg)
                    .add_modifier(Modifier::BOLD),
            ),
            rect,
        );
        app.hits.modal_buttons.push((rect, *action_id));
        x = x.saturating_add(bw + 2);
    }
}

fn display_width(s: &str) -> u16 {
    s.chars()
        .map(|c| {
            let cp = c as u32;
            if (0x1100..=0x115F).contains(&cp)
                || (0x2E80..=0xA4CF).contains(&cp)
                || (0xAC00..=0xD7A3).contains(&cp)
                || (0xF900..=0xFAFF).contains(&cp)
                || (0xFE10..=0xFE6F).contains(&cp)
                || (0xFF00..=0xFF60).contains(&cp)
                || (0xFFE0..=0xFFE6).contains(&cp)
            {
                2
            } else {
                1
            }
        })
        .sum()
}

fn wrap_command_lines(text: &str, width: usize) -> Vec<String> {
    let w = width.max(1);
    let mut out = Vec::new();
    for raw_line in text.split('\n') {
        if raw_line.is_empty() {
            out.push(String::new());
            continue;
        }
        let mut cur = String::new();
        let mut cur_w = 0usize;
        for grapheme in raw_line.graphemes(true) {
            let cw = unicode_width::UnicodeWidthStr::width(grapheme);
            if cur_w + cw > w && !cur.is_empty() {
                out.push(cur);
                cur = String::new();
                cur_w = 0;
            }
            cur.push_str(grapheme);
            cur_w += cw;
        }
        if !cur.is_empty() {
            out.push(cur);
        }
    }
    if out.is_empty() {
        out.push(String::new());
    }
    out
}

pub fn normalize_cmd_selection(
    anchor: Option<(usize, usize)>,
    end: Option<(usize, usize)>,
) -> Option<((usize, usize), (usize, usize))> {
    let (a, b) = (anchor?, end?);
    if a == b {
        return None;
    }
    if a <= b {
        Some((a, b))
    } else {
        Some((b, a))
    }
}

fn wrap_labeled_rows(
    label: &str,
    value: &str,
    width: usize,
    label_style: Style,
    value_style: Style,
) -> Vec<(String, Vec<Style>)> {
    let label_chars = label.graphemes(true).count();
    let wrapped = wrap_command_lines(&format!("{label}{value}"), width);
    let mut seen = 0usize;
    wrapped
        .into_iter()
        .map(|wline| {
            let len = wline.graphemes(true).count();
            let start = seen;
            seen += len;
            let styles = (0..len)
                .map(|i| if start + i < label_chars { label_style } else { value_style })
                .collect();
            (wline, styles)
        })
        .collect()
}

fn render_selectable_line(
    text: &str,
    base_styles: &[Style],
    li: usize,
    norm_sel: Option<((usize, usize), (usize, usize))>,
) -> Line<'static> {
    let graphemes: Vec<&str> = text.graphemes(true).collect();
    let len = graphemes.len();
    if len == 0 {
        return Line::from("");
    }
    let sel_range = norm_sel.and_then(|((sl, sc), (el, ec))| {
        if li >= sl && li <= el {
            let a = if li == sl { sc.min(len) } else { 0 };
            let b = if li == el { ec.min(len) } else { len };
            if b > a { Some((a, b)) } else { None }
        } else {
            None
        }
    });
    let sel_style = Style::default().bg(CYAN).fg(BG);
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut cur_text = String::new();
    let mut cur_style: Option<Style> = None;
    for (ci, grapheme) in graphemes.into_iter().enumerate() {
        let st = if sel_range.map(|(a, b)| ci >= a && ci < b).unwrap_or(false) {
            sel_style
        } else {
            base_styles.get(ci).copied().unwrap_or_else(|| Style::default().fg(TEXT))
        };
        if cur_style == Some(st) {
            cur_text.push_str(grapheme);
        } else {
            if let Some(prev) = cur_style {
                spans.push(Span::styled(std::mem::take(&mut cur_text), prev));
            }
            cur_text.push_str(grapheme);
            cur_style = Some(st);
        }
    }
    if let Some(prev) = cur_style {
        spans.push(Span::styled(cur_text, prev));
    }
    Line::from(spans)
}

fn render_vertical_scrollbar(f: &mut Frame, area: Rect, total: usize, visible: usize, offset: usize) {
    if area.width == 0 || area.height == 0 || total <= visible || visible == 0 {
        return;
    }
    let h = area.height as usize;
    let thumb_h = ((visible * h + total - 1) / total).max(1).min(h);
    let max_off = total.saturating_sub(visible);
    let max_top = h.saturating_sub(thumb_h);
    let top = if max_off == 0 { 0 } else { (offset.min(max_off) * max_top + max_off / 2) / max_off };
    let buf = f.buffer_mut();
    for dy in 0..h {
        let cell = &mut buf[(area.x, area.y + dy as u16)];
        if dy >= top && dy < top + thumb_h {
            cell.set_symbol("█");
            cell.set_style(Style::default().fg(CYAN).bg(BG));
        } else {
            cell.set_symbol("│");
            cell.set_style(Style::default().fg(DIVIDER).bg(BG));
        }
    }
}

fn pad_inner(r: Rect) -> Rect {
    if r.width > 2 {
        Rect::new(r.x + 1, r.y, r.width - 2, r.height)
    } else {
        r
    }
}

pub fn draw_modal(f: &mut Frame, app: &mut TuiApp, area: Rect) {
    let zh = app.is_zh();
    let modal = app.modal.clone();
    match modal {
        Modal::None => {}
        Modal::Command(ref cmd) => {
            let popup = fixed_dialog_rect(area, 96, 22);
            f.render_widget(Clear, popup);
            let blk = modal_block(cmd.title.clone());
            let inner = pad_inner(blk.inner(popup));
            f.render_widget(blk, popup);
            let has_status = !cmd.status.is_empty();
            let chunks = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Length(1),
                    Constraint::Min(2),
                    Constraint::Length(if has_status { 1 } else { 0 }),
                    Constraint::Length(1),
                ])
                .split(inner);
            let header_area = chunks[0];
            let body_area = chunks[1];
            let vis_rows = body_area.height as usize;

            let build = |wrap_w: usize| -> (Vec<String>, Vec<bool>, Vec<Line<'static>>) {
                let w = wrap_w.max(12);
                let norm_sel = normalize_cmd_selection(cmd.sel_anchor, cmd.sel_end);
                let mut rows: Vec<(String, Vec<Style>, bool)> = Vec::new();
                let command_lines: Vec<&str> = cmd.command.split('\n').collect();
                for (raw_idx, raw) in command_lines.iter().enumerate() {
                    let segments = wrap_command_lines(raw, w);
                    let count = segments.len();
                    for (segment_idx, wline) in segments.into_iter().enumerate() {
                        let styles = vec![Style::default().fg(TEXT); wline.graphemes(true).count()];
                        let hard_break = segment_idx + 1 == count
                            && (raw_idx + 1 < command_lines.len()
                                || cmd.cwd.is_some() || cmd.script.is_some());
                        rows.push((wline, styles, hard_break));
                    }
                }
                if let Some(ref cwd) = cmd.cwd {
                    rows.push((String::new(), Vec::new(), true));
                    let cwd_rows = wrap_labeled_rows(
                        t(zh, "工作目錄：", "CWD: "),
                        cwd,
                        w,
                        Style::default().fg(MUTED),
                        Style::default().fg(TEXT),
                    );
                    let cwd_len = cwd_rows.len();
                    for (idx, (wline, styles)) in cwd_rows.into_iter().enumerate() {
                        rows.push((wline, styles, idx + 1 == cwd_len));
                    }
                }
                if let Some(ref script) = cmd.script {
                    let scr_rows = wrap_labeled_rows(
                        t(zh, "腳本：", "Script: "),
                        script,
                        w,
                        Style::default().fg(MUTED),
                        Style::default().fg(MINT),
                    );
                    let scr_len = scr_rows.len();
                    for (idx, (wline, styles)) in scr_rows.into_iter().enumerate() {
                        rows.push((wline, styles, idx + 1 == scr_len));
                    }
                }
                let mut wrapped = Vec::with_capacity(rows.len());
                let mut breaks = Vec::with_capacity(rows.len());
                let mut lines = Vec::with_capacity(rows.len());
                for (li, (wline, styles, brk)) in rows.into_iter().enumerate() {
                    lines.push(render_selectable_line(&wline, &styles, li, norm_sel));
                    wrapped.push(wline);
                    breaks.push(brk);
                }
                (wrapped, breaks, lines)
            };

            let (mut wrapped, mut breaks, mut lines) = build((body_area.width as usize).max(12));
            let needs_sb = lines.len() > vis_rows && body_area.width > 12;
            let content_w = if needs_sb { (body_area.width as usize).saturating_sub(2).max(12) } else { body_area.width as usize };
            if needs_sb {
                let rebuilt = build(content_w);
                wrapped = rebuilt.0;
                breaks = rebuilt.1;
                lines = rebuilt.2;
            }
            let total_lines = lines.len();
            let max_scroll = total_lines.saturating_sub(vis_rows) as u16;
            let eff_scroll = cmd.scroll.min(max_scroll);
            let text_area = Rect::new(body_area.x, body_area.y, content_w as u16, body_area.height);

            if let Modal::Command(ref mut cm) = app.modal {
                cm.wrapped_lines = wrapped;
                cm.wrapped_breaks = breaks;
                cm.text_area = text_area;
                cm.scroll = eff_scroll;
                cm.max_scroll = max_scroll;
            }

            f.render_widget(
                Paragraph::new(Line::from(Span::styled(
                    t(zh, "完整指令", "Full command"),
                    Style::default().fg(CYAN).add_modifier(Modifier::BOLD),
                ))),
                header_area,
            );
            if max_scroll > 0 && header_area.width > 20 {
                let first = (eff_scroll as usize + 1).min(total_lines);
                let last = (eff_scroll as usize + vis_rows).min(total_lines);
                let ind = format!("{first}-{last} / {total_lines}");
                let iw = ind.len() as u16;
                if iw + 14 < header_area.width {
                    let ir = Rect::new(header_area.x + header_area.width - iw, header_area.y, iw, 1);
                    f.render_widget(Paragraph::new(Span::styled(ind, Style::default().fg(MUTED))), ir);
                }
            }
            f.render_widget(Paragraph::new(lines).scroll((eff_scroll, 0)), text_area);
            if needs_sb {
                let sb = Rect::new(body_area.x + body_area.width.saturating_sub(1), body_area.y, 1, body_area.height);
                render_vertical_scrollbar(f, sb, total_lines, vis_rows, eff_scroll as usize);
            }
            if has_status {
                f.render_widget(Paragraph::new(cmd.status.clone()).style(Style::default().fg(MINT)), chunks[2]);
            }
            let mut footer_items = vec![
                ("Esc", t(zh, "返回", "Back"), "close"),
                ("Ctrl+C", t(zh, "複製", "Copy"), "cmd_copy"),
            ];
            if max_scroll > 0 {
                footer_items.push(("↑↓", t(zh, "捲動", "Scroll"), "noop"));
            }
            if cmd.kill_pid.is_some() {
                footer_items.push(("K", t(zh, "強制結束", "Kill"), "cmd_kill"));
            }
            render_modal_footer(f, app, chunks[3], &footer_items);
        }
        Modal::KillConfirm {
            pid,
            ref name,
            force,
            ..
        } => {
            let popup = fixed_dialog_rect(area, 62, 10);
            f.render_widget(Clear, popup);
            let label = if force {
                t(zh, "強制結束 (SIGKILL)", "Force Kill (SIGKILL)")
            } else {
                t(zh, "終止程序 (SIGTERM)", "Terminate (SIGTERM)")
            };
            let blk = modal_block(label.to_string());
            let inner = pad_inner(blk.inner(popup));
            f.render_widget(blk, popup);
            let chunks = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Min(3),
                    Constraint::Length(1),
                    Constraint::Length(1),
                ])
                .split(inner);

            let lines = vec![
                Line::from(Span::styled(
                    format!("PID {pid} · {name}"),
                    Style::default().fg(TEXT).add_modifier(Modifier::BOLD),
                )),
                Line::from(""),
                Line::from(Span::styled(
                    t(
                        zh,
                        "確定要對這個程序執行此操作？",
                        "Confirm this action on the process?",
                    ),
                    Style::default().fg(MUTED),
                )),
            ];
            f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), chunks[0]);
            render_button_row(
                f,
                app,
                chunks[1],
                &[
                    (t(zh, "取消", "Cancel"), "kill_cancel", TEXT, SURFACE),
                    (label, "kill_confirm", Color::Rgb(16, 21, 28), RED),
                ],
            );
            render_modal_footer(
                f,
                app,
                chunks[2],
                &[
                    ("Esc", t(zh, "取消", "Cancel"), "kill_cancel"),
                    ("Y", t(zh, "確認", "Confirm"), "kill_confirm"),
                ],
            );
        }
        Modal::ProcessInspect {
            pid,
            ref info,
            ref status,
            ..
        } => {
            let popup = monitor_dialog_rect(area, 150, 94, 92);
            f.render_widget(Clear, popup);
            let pname = info["name"].as_str().unwrap_or("");
            let title = format!("PID {pid} · {pname}");
            let blk = modal_block(title);
            let inner = pad_inner(blk.inner(popup));
            f.render_widget(blk, popup);
            let chunks = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Min(6),
                    Constraint::Length(1),
                    Constraint::Length(3),
                    Constraint::Length(1),
                ])
                .split(inner);

            let parent_str = if let Some(par) = info.get("parent").and_then(|v| v.as_object()) {
                format!(
                    "{} {}",
                    par.get("pid").and_then(|v| v.as_u64()).unwrap_or(0),
                    par.get("name").and_then(|v| v.as_str()).unwrap_or("")
                )
            } else {
                "—".to_string()
            };
            let cmd_str = info["command"]
                .as_array()
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str())
                        .collect::<Vec<_>>()
                        .join(" ")
                })
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| info["command"].as_str().unwrap_or("—").to_string());

            let mut lines = vec![
                Line::from(vec![
                    Span::styled(t(zh, "指令：", "Command: "), Style::default().fg(CYAN)),
                    Span::styled(cmd_str, Style::default().fg(TEXT)),
                ]),
                Line::from(vec![
                    Span::styled(t(zh, "狀態：", "State: "), Style::default().fg(CYAN)),
                    Span::styled(
                        info["status"].as_str().unwrap_or("—").to_string(),
                        Style::default().fg(TEXT),
                    ),
                    Span::styled("   RAM: ", Style::default().fg(CYAN)),
                    Span::styled(size(info["memory"].as_f64()), Style::default().fg(MINT)),
                    Span::styled(
                        t(zh, "   執行緒：", "   Threads: "),
                        Style::default().fg(CYAN),
                    ),
                    Span::styled(
                        info["threads"]
                            .as_u64()
                            .map(|n| n.to_string())
                            .unwrap_or_else(|| "—".into()),
                        Style::default().fg(TEXT),
                    ),
                ]),
                Line::from(vec![
                    Span::styled(t(zh, "上層程序：", "Parent: "), Style::default().fg(CYAN)),
                    Span::styled(parent_str, Style::default().fg(TEXT)),
                    Span::styled(
                        t(zh, "   優先等級：", "   Priority: "),
                        Style::default().fg(CYAN),
                    ),
                    Span::styled(
                        info["priority_name"]
                            .as_str()
                            .map(|s| s.to_string())
                            .or_else(|| info["priority"].as_i64().map(|n| n.to_string()))
                            .unwrap_or_else(|| "—".into()),
                        Style::default().fg(TEXT),
                    ),
                ]),
                Line::from(vec![
                    Span::styled(
                        t(zh, "執行檔：", "Executable: "),
                        Style::default().fg(CYAN),
                    ),
                    Span::styled(
                        info["exe"].as_str().unwrap_or("—").to_string(),
                        Style::default().fg(TEXT),
                    ),
                ]),
                Line::from(vec![
                    Span::styled(
                        t(zh, "工作目錄：", "Working directory: "),
                        Style::default().fg(CYAN),
                    ),
                    Span::styled(
                        info["cwd"].as_str().unwrap_or("—").to_string(),
                        Style::default().fg(TEXT),
                    ),
                ]),
            ];
            if let Some(files) = info["open_files"].as_array() {
                if !files.is_empty() {
                    lines.push(Line::from(""));
                    lines.push(Line::from(Span::styled(
                        format!("{} ({})", t(zh, "開啟檔案", "Open files"), files.len()),
                        Style::default().fg(CYAN).add_modifier(Modifier::BOLD),
                    )));
                    for fpath in files.iter().take(8) {
                        lines.push(Line::from(Span::styled(
                            format!("  {}", fpath.as_str().unwrap_or("")),
                            Style::default().fg(MUTED),
                        )));
                    }
                }
            }
            if let Some(conns) = info["connections"].as_array() {
                if !conns.is_empty() {
                    lines.push(Line::from(""));
                    lines.push(Line::from(Span::styled(
                        format!("{} ({})", t(zh, "網路連線", "Connections"), conns.len()),
                        Style::default().fg(CYAN).add_modifier(Modifier::BOLD),
                    )));
                    for c in conns.iter().take(6) {
                        lines.push(Line::from(Span::styled(
                            format!(
                                "  {} -> {} ({})",
                                c["local"].as_str().unwrap_or("—"),
                                c["remote"].as_str().unwrap_or("—"),
                                c["status"].as_str().unwrap_or("")
                            ),
                            Style::default().fg(MUTED),
                        )));
                    }
                }
            }
            f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), chunks[0]);

            if !status.is_empty() {
                f.render_widget(
                    Paragraph::new(status.clone()).style(Style::default().fg(AMBER)),
                    chunks[1],
                );
            }

            let btn_rows = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Length(1),
                    Constraint::Length(1),
                    Constraint::Length(1),
                ])
                .split(chunks[2]);
            render_button_row(
                f,
                app,
                btn_rows[0],
                &[
                    (t(zh, "重新整理", "Refresh"), "proc_refresh", TEXT, SURFACE),
                    (t(zh, "暫停", "Suspend"), "proc_suspend", TEXT, SURFACE),
                    (t(zh, "繼續", "Resume"), "proc_resume", TEXT, SURFACE),
                    (
                        t(zh, "終止", "Terminate"),
                        "proc_terminate",
                        Color::Rgb(16, 21, 28),
                        AMBER,
                    ),
                    (
                        t(zh, "強制結束", "Kill"),
                        "proc_kill",
                        Color::Rgb(16, 21, 28),
                        RED,
                    ),
                ],
            );
            render_button_row(
                f,
                app,
                btn_rows[2],
                &[
                    (t(zh, "低優先", "Low"), "proc_prio_low", TEXT, SURFACE),
                    (
                        t(zh, "正常優先", "Normal"),
                        "proc_prio_normal",
                        TEXT,
                        SURFACE,
                    ),
                    (t(zh, "高優先", "High"), "proc_prio_high", TEXT, SURFACE),
                ],
            );

            render_modal_footer(
                f,
                app,
                chunks[3],
                &[
                    ("Esc", t(zh, "返回", "Back"), "close"),
                    ("R", t(zh, "重新整理", "Refresh"), "proc_refresh"),
                    ("T", t(zh, "終止", "Terminate"), "proc_terminate"),
                    ("K", t(zh, "強制結束", "Kill"), "proc_kill"),
                ],
            );
        }
        Modal::DiskUsage(ref d) => {
            let popup = monitor_dialog_rect(area, 150, 94, 92);
            f.render_widget(Clear, popup);
            let blk = modal_block(t(zh, "磁碟空間", "Disk usage").into());
            let inner = pad_inner(blk.inner(popup));
            f.render_widget(blk, popup);
            let chunks = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Length(2),
                    Constraint::Min(4),
                    Constraint::Length(1),
                    Constraint::Length(1),
                ])
                .split(inner);

            let cap_line = app
                .snapshot
                .as_ref()
                .and_then(|s| s["disks"].as_array())
                .and_then(|arr| {
                    let root_s = d.root.to_string_lossy();
                    arr.iter().find(|x| x["mount"].as_str().or_else(|| x["mountpoint"].as_str()) == Some(root_s.as_ref()))
                })
                .map(|disk| {
                    Line::from(vec![
                        Span::styled(
                            format!(
                                "{}  {}  ",
                                disk["device"].as_str().unwrap_or("—"),
                                disk["fstype"].as_str().unwrap_or("—")
                            ),
                            Style::default().fg(TEXT).add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(
                            format!(
                                "{} {} / {} ({})  {} {}",
                                t(zh, "已用", "Used"),
                                size(disk["used"].as_f64()),
                                size(disk["total"].as_f64()),
                                number(disk["percent"].as_f64(), "%", 1),
                                t(zh, "剩餘", "Free"),
                                size(disk["free"].as_f64()),
                            ),
                            Style::default().fg(MUTED),
                        ),
                    ])
                })
                .unwrap_or_else(|| Line::from(""));

            f.render_widget(
                Paragraph::new(vec![
                    Line::from(Span::styled(
                        d.current.display().to_string(),
                        Style::default().fg(CYAN).add_modifier(Modifier::BOLD),
                    )),
                    cap_line,
                ]),
                chunks[0],
            );

            let disk_total: u64 = app
                .snapshot
                .as_ref()
                .and_then(|s| s["disks"].as_array())
                .and_then(|arr| {
                    let root_s = d.root.to_string_lossy();
                    arr.iter().find(|x| x["mount"].as_str().or_else(|| x["mountpoint"].as_str()) == Some(root_s.as_ref()))
                        .and_then(|x| x["total"].as_u64().or_else(|| x["total"].as_f64().map(|v| v as u64)))
                })
                .unwrap_or(0);

            if d.entries.is_empty() && d.scanning {
                f.render_widget(
                    Paragraph::new(t(zh, "掃描中…", "Scanning…"))
                        .style(Style::default().fg(AMBER)),
                    chunks[1],
                );
            } else if d.entries.is_empty() && d.error.is_some() {
                f.render_widget(
                    Paragraph::new(format!("Error: {}", d.error.as_deref().unwrap_or("")))
                        .style(Style::default().fg(RED)),
                    chunks[1],
                );
            } else {
                let max_vis = chunks[1].height.saturating_sub(1) as usize;
                let scroll = if d.selected >= max_vis && max_vis > 0 {
                    d.selected + 1 - max_vis
                } else {
                    0
                };
                let rows: Vec<Row> = d
                    .entries
                    .iter()
                    .enumerate()
                    .skip(scroll)
                    .take(max_vis)
                    .map(|(idx, e)| {
                        let name = e
                            .path
                            .file_name()
                            .and_then(|n| n.to_str())
                            .map(|s| s.to_string())
                            .unwrap_or_else(|| e.path.display().to_string());
                        let prefix = if e.directory { "▸ " } else { "  " };
                        let amount = match e.size {
                            Some(sz) => {
                                let ge = if e.errors > 0 { "≥ " } else { "" };
                                format!("{ge}{}", format_size(sz as f64))
                            }
                            None => "—".to_string(),
                        };
                        let pct_str = match (e.size, disk_total) {
                            (Some(sz), tot) if tot > 0 => {
                                format!("{:5.1}%", (sz as f64 / tot as f64) * 100.0)
                            }
                            _ => "—".to_string(),
                        };
                        let st = if idx == d.selected {
                            Style::default().bg(CURSOR_BG).fg(CURSOR_FG)
                        } else if idx % 2 == 1 {
                            Style::default().bg(ODD_ROW).fg(TEXT)
                        } else {
                            Style::default().bg(BG).fg(TEXT)
                        };
                        let name_style = if idx == d.selected {
                            st
                        } else if e.directory {
                            st.fg(CYAN)
                        } else {
                            st
                        };
                        let y = chunks[1].y + 1 + (idx - scroll) as u16;
                        if y < chunks[1].y + chunks[1].height {
                            app.hits
                                .modal_rows
                                .push((Rect::new(chunks[1].x, y, chunks[1].width, 1), idx));
                        }
                        Row::new(vec![
                            Cell::from(Span::styled(format!("{prefix}{name}"), name_style)),
                            Cell::from(amount),
                            Cell::from(pct_str),
                        ])
                        .style(st)
                    })
                    .collect();
                let tbl = Table::new(
                    rows,
                    [
                        Constraint::Min(20),
                        Constraint::Length(14),
                        Constraint::Length(10),
                    ],
                )
                .header(
                    Row::new(vec![
                        t(zh, "名稱", "Name"),
                        if cfg!(windows) { t(zh, "檔案大小", "File size") } else { t(zh, "佔用空間", "Allocated") },
                        t(zh, "磁碟容量%", "Volume %"),
                    ])
                    .style(
                        Style::default()
                            .fg(MUTED)
                            .bg(SURFACE)
                            .add_modifier(Modifier::BOLD),
                    ),
                );
                let has_sb = d.entries.len() > max_vis && chunks[1].width > 30;
                let tbl_area = if has_sb { Rect::new(chunks[1].x, chunks[1].y, chunks[1].width.saturating_sub(1), chunks[1].height) } else { chunks[1] };
                f.render_widget(tbl, tbl_area);
                if has_sb {
                    let sb_area = Rect::new(chunks[1].x + chunks[1].width.saturating_sub(1), chunks[1].y + 1, 1, chunks[1].height.saturating_sub(1));
                    render_vertical_scrollbar(f, sb_area, d.entries.len(), max_vis, scroll);
                }
            }

            let err_sum: usize = d.entries.iter().map(|e| e.errors).sum();
            let mut status_txt = format!("{} {}", d.entries.len(), t(zh, "個項目", "items"));
            if err_sum > 0 {
                status_txt.push_str(&format!(
                    " · {} {}",
                    err_sum,
                    t(zh, "個項目無法讀取", "unreadable")
                ));
            }
            if let Some(ref e) = d.error {
                status_txt.push_str(&format!(" · {e}"));
            } else if d.scanning {
                status_txt.push_str(t(zh, " · 掃描中…", " · Scanning…"));
            }
            f.render_widget(
                Paragraph::new(status_txt).style(Style::default().fg(MUTED)),
                chunks[2],
            );
            render_modal_footer(
                f,
                app,
                chunks[3],
                &[
                    ("Esc", t(zh, "返回", "Back"), "close"),
                    ("Backspace", t(zh, "上層", "Up"), "disk_up"),
                    ("R", t(zh, "重掃", "Rescan"), "disk_rescan"),
                    ("Enter", t(zh, "開啟", "Open"), "disk_open"),
                ],
            );
        }
        Modal::Swap(ref sw) => {
            let popup = monitor_dialog_rect(area, 150, 94, 92);
            f.render_widget(Clear, popup);
            let blk = modal_block("Swap".to_string());
            let inner = pad_inner(blk.inner(popup));
            f.render_widget(blk, popup);

            let dev_h = (sw.devices.len() as u16 + 1).clamp(2, 6);
            let chunks = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Length(2),
                    Constraint::Length(dev_h),
                    Constraint::Length(1),
                    Constraint::Min(4),
                    Constraint::Length(1),
                    Constraint::Length(1),
                ])
                .split(inner);

            let (swap_used, swap_total, swap_pct, avail_ram, in_rate, out_rate) = app
                .snapshot
                .as_ref()
                .map(|s| {
                    let m = &s["memory"];
                    let sp = &m["swap"];
                    (
                        sp["used"].as_f64(),
                        sp["total"].as_f64(),
                        sp["percent"].as_f64(),
                        m["available"].as_f64(),
                        sp["in_rate"].as_f64(),
                        sp["out_rate"].as_f64(),
                    )
                })
                .unwrap_or((None, None, None, None, None, None));
            let fmt_rate = |v: Option<f64>| {
                v.map(|x| format!("{}/s", size(Some(x))))
                    .unwrap_or_else(|| "—".to_string())
            };
            let summary = vec![
                Line::from(vec![
                    Span::styled(
                        format!(
                            "Swap {} / {}  {}",
                            size(swap_used),
                            size(swap_total),
                            number(swap_pct, "%", 1)
                        ),
                        Style::default().fg(MINT).add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        format!(
                            "   {} {}",
                            t(zh, "可用 RAM", "Available RAM"),
                            size(avail_ram)
                        ),
                        Style::default().fg(TEXT),
                    ),
                ]),
                Line::from(vec![
                    Span::styled("Swap in ", Style::default().fg(CYAN)),
                    Span::styled(fmt_rate(in_rate), Style::default().fg(TEXT)),
                    Span::styled("   ", Style::default()),
                    Span::styled("Swap out ", Style::default().fg(CYAN)),
                    Span::styled(fmt_rate(out_rate), Style::default().fg(TEXT)),
                ]),
            ];
            f.render_widget(Paragraph::new(summary), chunks[0]);

            let dev_rows: Vec<Row> = if sw.devices.is_empty() {
                vec![Row::new(vec![
                    t(zh, "(無啟用的 Swap 裝置)", "(No active swap devices)").to_string(),
                    "—".into(),
                    "—".into(),
                    "—".into(),
                ])
                .style(Style::default().fg(MUTED))]
            } else {
                sw.devices
                    .iter()
                    .enumerate()
                    .map(|(i, dev)| {
                        let st = if i % 2 == 1 {
                            Style::default().bg(ODD_ROW).fg(TEXT)
                        } else {
                            Style::default().bg(BG).fg(TEXT)
                        };
                        Row::new(vec![
                            dev.name.clone(),
                            format_size(dev.used as f64),
                            format_size(dev.total as f64),
                            dev.priority
                                .map(|p| p.to_string())
                                .unwrap_or_else(|| "—".into()),
                        ])
                        .style(st)
                    })
                    .collect()
            };
            let dev_tbl = Table::new(
                dev_rows,
                [
                    Constraint::Min(20),
                    Constraint::Length(12),
                    Constraint::Length(12),
                    Constraint::Length(10),
                ],
            )
            .header(
                Row::new(vec![
                    t(zh, "裝置", "Device"),
                    t(zh, "已用", "Used"),
                    t(zh, "總計", "Total"),
                    t(zh, "優先序", "Priority"),
                ])
                .style(
                    Style::default()
                        .fg(MUTED)
                        .bg(SURFACE)
                        .add_modifier(Modifier::BOLD),
                ),
            );
            f.render_widget(dev_tbl, chunks[1]);

            f.render_widget(
                Paragraph::new(t(zh, "程序 Swap 排行（VmSwap）", "Processes · VmSwap"))
                    .style(Style::default().fg(CYAN)),
                chunks[2],
            );

            let mut procs: Vec<serde_json::Value> = app
                .snapshot
                .as_ref()
                .and_then(|s| s["processes"].as_array())
                .map(|arr| {
                    arr.iter()
                        .filter(|p| p["swap"].as_u64().unwrap_or(0) > 0)
                        .cloned()
                        .collect()
                })
                .unwrap_or_default();
            procs.sort_by(|a, b| {
                b["swap"]
                    .as_u64()
                    .unwrap_or(0)
                    .cmp(&a["swap"].as_u64().unwrap_or(0))
                    .then_with(|| {
                        a["pid"]
                            .as_u64()
                            .unwrap_or(0)
                            .cmp(&b["pid"].as_u64().unwrap_or(0))
                    })
            });
            let sel = if procs.is_empty() {
                0
            } else {
                sw.selected.min(procs.len() - 1)
            };
            let max_vis = chunks[3].height.saturating_sub(1) as usize;
            let scroll = if sel >= max_vis && max_vis > 0 {
                sel + 1 - max_vis
            } else {
                0
            };
            let proc_rows: Vec<Row> = procs
                .iter()
                .enumerate()
                .skip(scroll)
                .take(max_vis)
                .map(|(idx, p)| {
                    let st = if idx == sel {
                        Style::default().bg(CURSOR_BG).fg(CURSOR_FG)
                    } else if idx % 2 == 1 {
                        Style::default().bg(ODD_ROW).fg(TEXT)
                    } else {
                        Style::default().bg(BG).fg(TEXT)
                    };
                    let y = chunks[3].y + 1 + (idx - scroll) as u16;
                    if y < chunks[3].y + chunks[3].height {
                        app.hits
                            .modal_rows
                            .push((Rect::new(chunks[3].x, y, chunks[3].width, 1), idx));
                    }
                    Row::new(vec![
                        p["pid"].as_u64().unwrap_or(0).to_string(),
                        format_size(p["swap"].as_u64().unwrap_or(0) as f64),
                        format_size(p["memory"].as_u64().unwrap_or(0) as f64),
                        p["name"].as_str().unwrap_or("—").to_string(),
                    ])
                    .style(st)
                })
                .collect();
            let proc_tbl = Table::new(
                proc_rows,
                [
                    Constraint::Length(10),
                    Constraint::Length(12),
                    Constraint::Length(12),
                    Constraint::Min(16),
                ],
            )
            .header(
                Row::new(vec!["PID", "Swap", "RAM", t(zh, "程序", "Process")]).style(
                    Style::default()
                        .fg(MUTED)
                        .bg(SURFACE)
                        .add_modifier(Modifier::BOLD),
                ),
            );
            f.render_widget(proc_tbl, chunks[3]);

            if let Some(ref e) = sw.error {
                f.render_widget(
                    Paragraph::new(e.clone()).style(Style::default().fg(RED)),
                    chunks[4],
                );
            } else if !sw.status.is_empty() {
                f.render_widget(
                    Paragraph::new(sw.status.clone()).style(Style::default().fg(MINT)),
                    chunks[4],
                );
            }

            let mut footer_items = vec![
                ("Esc", t(zh, "返回", "Back"), "close"),
                ("R", t(zh, "更新", "Refresh"), "swap_refresh"),
            ];
            if !app.swap_clear_running {
                footer_items.push(("C", t(zh, "清除 Swap", "Clear Swap"), "swap_clear"));
            }
            render_modal_footer(f, app, chunks[5], &footer_items);

            if sw.confirm {
                app.hits.modal_buttons.clear();
                app.hits.modal_rows.clear();
                let cbox = fixed_dialog_rect(area, 68, 9);
                f.render_widget(Clear, cbox);
                let cblk = modal_block(t(zh, "清除 Swap？", "Clear swap?").into());
                let cinner = pad_inner(cblk.inner(cbox));
                f.render_widget(cblk, cbox);
                let cchunks = Layout::default()
                    .direction(Direction::Vertical)
                    .constraints([
                        Constraint::Min(3),
                        Constraint::Length(1),
                        Constraint::Length(1),
                    ])
                    .split(cinner);
                let ctext = vec![
                    Line::from(Span::styled(
                        t(
                            zh,
                            "將 Swap 資料搬回 RAM，完成後重新啟用 Swap。",
                            "Move swap pages back into RAM, then re-enable swap.",
                        ),
                        Style::default().fg(TEXT),
                    )),
                    Line::from(Span::styled(
                        format!(
                            "{}: {}   {}: {}",
                            t(zh, "Swap 已用", "Swap used"),
                            size(swap_used),
                            t(zh, "可用 RAM", "Available RAM"),
                            size(avail_ram)
                        ),
                        Style::default().fg(MUTED),
                    )),
                ];
                f.render_widget(Paragraph::new(ctext).wrap(Wrap { trim: false }), cchunks[0]);
                render_button_row(
                    f,
                    app,
                    cchunks[1],
                    &[
                        (t(zh, "取消", "Cancel"), "swap_confirm_no", TEXT, SURFACE),
                        (
                            t(zh, "清除", "Clear"),
                            "swap_confirm_yes",
                            Color::Rgb(16, 21, 28),
                            RED,
                        ),
                    ],
                );
                render_modal_footer(
                    f,
                    app,
                    cchunks[2],
                    &[
                        ("N/Esc", t(zh, "取消", "Cancel"), "swap_confirm_no"),
                        ("Y", t(zh, "確認清除", "Confirm"), "swap_confirm_yes"),
                    ],
                );
            }
        }
        Modal::History(ref h) => {
            let popup = monitor_dialog_rect(area, 150, 94, 92);
            f.render_widget(Clear, popup);
            let wlabels = [
                t(zh, "1 小時", "1 hour"),
                t(zh, "6 小時", "6 hours"),
                t(zh, "24 小時", "24 hours"),
                t(zh, "7 天", "7 days"),
            ];
            let mlabels = [
                t(zh, "CPU 尖峰", "CPU peak"),
                t(zh, "RAM 尖峰", "RAM peak"),
                t(zh, "GPU 尖峰", "GPU peak"),
                t(zh, "VRAM 尖峰", "VRAM peak"),
                t(zh, "GPU 溫度", "GPU temp"),
            ];
            let blk = modal_block(t(zh, "歷史回看", "History").into());
            let inner = pad_inner(blk.inner(popup));
            f.render_widget(blk, popup);
            let chunks = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Length(1),
                    Constraint::Length(3),
                    Constraint::Length(1),
                    Constraint::Min(5),
                    Constraint::Length(6),
                    Constraint::Length(1),
                ])
                .split(inner);

            let mut sel_btns: Vec<(&str, &'static str, Color, Color)> = Vec::new();
            let w_ids = ["hist_w0", "hist_w1", "hist_w2", "hist_w3"];
            for i in 0..4 {
                let active = h.window_idx == i;
                sel_btns.push((
                    wlabels[i],
                    w_ids[i],
                    if active { BG } else { TEXT },
                    if active { CYAN } else { SURFACE },
                ));
            }
            sel_btns.push((mlabels[h.metric_idx.min(4)], "hist_metric", MINT, SURFACE));
            render_button_row(f, app, chunks[0], &sel_btns);

            let blocks = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
            let chart_w = chunks[1].width.saturating_sub(6).max(8).min(100) as usize;
            let mut chart_lines = Vec::new();
            for (key, lbl, color) in [
                ("cpu_max", "CPU ", CYAN),
                ("memory_max", "RAM ", MINT),
                ("gpu_max", "GPU ", AMBER),
            ] {
                let mut bar = String::with_capacity(chart_w);
                if !h.points.is_empty() {
                    let n = h.points.len();
                    for i in 0..chart_w {
                        let a = i * n / chart_w;
                        let b = ((i + 1) * n / chart_w).max(a + 1).min(n);
                        let mut mx: Option<f64> = None;
                        for pt in &h.points[a..b] {
                            if let Some(v) = pt[key].as_f64() {
                                mx = Some(mx.map_or(v, |m| m.max(v)));
                            }
                        }
                        if let Some(v) = mx {
                            let idx = ((v / 100.0 * 7.0) as usize).min(7);
                            bar.push(blocks[idx]);
                        } else {
                            bar.push(' ');
                        }
                    }
                }
                chart_lines.push(Line::from(vec![
                    Span::styled(lbl, Style::default().fg(color).add_modifier(Modifier::BOLD)),
                    Span::styled(bar, Style::default().fg(color)),
                ]));
            }
            f.render_widget(Paragraph::new(chart_lines), chunks[1]);

            let sample_count: u64 = h
                .points
                .iter()
                .map(|p| p["sample_count"].as_u64().unwrap_or(1))
                .sum();
            let note = if h.points.is_empty() {
                t(
                    zh,
                    "尚無歷史資料。請在設定中啟用「儲存歷史」。",
                    "No history yet. Enable recording in Settings.",
                )
                .to_string()
            } else {
                format!(
                    "{sample_count} {}",
                    t(zh, "筆取樣 · 顯示各區間最高值", "samples · interval peaks")
                )
            };
            f.render_widget(
                Paragraph::new(note).style(Style::default().fg(MUTED)),
                chunks[2],
            );

            let rev_pts: Vec<&serde_json::Value> = h.points.iter().rev().collect();
            let sel_disp = if rev_pts.is_empty() {
                0
            } else {
                (rev_pts.len() - 1).saturating_sub(h.selected.min(rev_pts.len() - 1))
            };
            let max_vis = chunks[3].height.saturating_sub(1) as usize;
            let scroll = if sel_disp >= max_vis && max_vis > 0 {
                sel_disp + 1 - max_vis
            } else {
                0
            };
            let rows: Vec<Row> = rev_pts
                .iter()
                .enumerate()
                .skip(scroll)
                .take(max_vis)
                .map(|(disp_idx, pt)| {
                    let orig_idx = rev_pts.len() - 1 - disp_idx;
                    let ts = pt["timestamp"].as_f64().unwrap_or(0.0) as i64;
                    let ts_str = chrono::DateTime::from_timestamp(ts, 0)
                        .map(|dt| {
                            dt.with_timezone(&chrono::Local)
                                .format("%m-%d %H:%M:%S")
                                .to_string()
                        })
                        .unwrap_or_else(|| "—".into());
                    let st = if disp_idx == sel_disp {
                        Style::default().bg(CURSOR_BG).fg(CURSOR_FG)
                    } else if disp_idx % 2 == 1 {
                        Style::default().bg(ODD_ROW).fg(TEXT)
                    } else {
                        Style::default().bg(BG).fg(TEXT)
                    };
                    let y = chunks[3].y + 1 + (disp_idx - scroll) as u16;
                    if y < chunks[3].y + chunks[3].height {
                        app.hits
                            .modal_rows
                            .push((Rect::new(chunks[3].x, y, chunks[3].width, 1), orig_idx));
                    }
                    Row::new(vec![
                        ts_str,
                        number(pt["cpu_max"].as_f64(), "%", 1),
                        number(pt["memory_max"].as_f64(), "%", 1),
                        number(pt["gpu_max"].as_f64(), "%", 1),
                        number(pt["gpu_memory_max"].as_f64(), "%", 1),
                        number(pt["temperature_max"].as_f64(), "°C", 0),
                    ])
                    .style(st)
                })
                .collect();
            let tbl = Table::new(
                rows,
                [
                    Constraint::Length(16),
                    Constraint::Length(10),
                    Constraint::Length(10),
                    Constraint::Length(10),
                    Constraint::Length(10),
                    Constraint::Min(8),
                ],
            )
            .header(
                Row::new(vec![
                    t(zh, "時間", "Time"),
                    "CPU %",
                    "RAM %",
                    "GPU %",
                    "VRAM %",
                    "GPU °C",
                ])
                .style(
                    Style::default()
                        .fg(MUTED)
                        .bg(SURFACE)
                        .add_modifier(Modifier::BOLD),
                ),
            );
            f.render_widget(tbl, chunks[3]);

            let mut detail_lines = Vec::new();
            if let Some(ref snap) = h.peak_snapshot {
                let ts = snap["timestamp"].as_f64().unwrap_or(0.0) as i64;
                let ts_str = chrono::DateTime::from_timestamp(ts, 0)
                    .map(|dt| {
                        dt.with_timezone(&chrono::Local)
                            .format("%Y-%m-%d %H:%M:%S")
                            .to_string()
                    })
                    .unwrap_or_default();
                detail_lines.push(Line::from(Span::styled(
                    format!(
                        "{ts_str} · {}",
                        t(zh, "當時的主要程序", "Processes at this time")
                    ),
                    Style::default().fg(CYAN),
                )));
                if let Some(procs) = snap["processes"].as_array() {
                    let mut top = procs.clone();
                    if h.metric_idx == 1 {
                        top.sort_by(|a, b| {
                            b["memory"]
                                .as_u64()
                                .unwrap_or(0)
                                .cmp(&a["memory"].as_u64().unwrap_or(0))
                        });
                    } else {
                        top.sort_by(|a, b| {
                            b["cpu"]
                                .as_f64()
                                .unwrap_or(0.0)
                                .partial_cmp(&a["cpu"].as_f64().unwrap_or(0.0))
                                .unwrap_or(std::cmp::Ordering::Equal)
                        });
                    }
                    for p in top.iter().take(4) {
                        detail_lines.push(Line::from(format!(
                            "PID {}  {} CPU  {} RAM  {}",
                            p["pid"].as_u64().unwrap_or(0),
                            number(p["cpu"].as_f64(), "%", 1),
                            size(p["memory"].as_f64()),
                            p["command"]
                                .as_str()
                                .filter(|s| !s.is_empty())
                                .unwrap_or_else(|| p["name"].as_str().unwrap_or(""))
                        )));
                    }
                }
            }
            f.render_widget(
                Paragraph::new(detail_lines)
                    .block(
                        Block::default()
                            .borders(Borders::TOP)
                            .border_style(Style::default().fg(DIVIDER)),
                    )
                    .wrap(Wrap { trim: false }),
                chunks[4],
            );

            render_modal_footer(
                f,
                app,
                chunks[5],
                &[
                    ("Esc", t(zh, "返回", "Back"), "close"),
                    ("1-4", t(zh, "區間", "Range"), "hist_w0"),
                    ("M", t(zh, "指標", "Metric"), "hist_metric"),
                ],
            );
        }
        Modal::Alerts(ref a) => {
            let popup = monitor_dialog_rect(area, 150, 94, 92);
            f.render_widget(Clear, popup);
            let blk = modal_block(t(zh, "警報事件", "Alerts").into());
            let inner = pad_inner(blk.inner(popup));
            f.render_widget(blk, popup);
            let chunks = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Length(1),
                    Constraint::Min(5),
                    Constraint::Length(4),
                    Constraint::Length(1),
                    Constraint::Length(1),
                ])
                .split(inner);

            let filter_lbl = if a.active_only {
                t(zh, "篩選：尚未恢復 ▾", "Filter: Active ▾")
            } else {
                t(zh, "篩選：所有事件 ▾", "Filter: All events ▾")
            };
            render_button_row(
                f,
                app,
                chunks[0],
                &[(filter_lbl, "alert_filter", CYAN, SURFACE)],
            );

            if a.events.is_empty() {
                f.render_widget(
                    Paragraph::new(t(zh, "目前沒有符合條件的警報事件。", "No alert events."))
                        .style(Style::default().fg(MUTED)),
                    chunks[1],
                );
            } else {
                let max_vis = chunks[1].height.saturating_sub(1) as usize;
                let sel = a.selected.min(a.events.len().saturating_sub(1));
                let scroll = if sel >= max_vis && max_vis > 0 {
                    sel + 1 - max_vis
                } else {
                    0
                };
                let rows: Vec<Row> = a
                    .events
                    .iter()
                    .enumerate()
                    .skip(scroll)
                    .take(max_vis)
                    .map(|(idx, ev)| {
                        let ts = ev["started_at"].as_f64().unwrap_or(0.0) as i64;
                        let ts_str = chrono::DateTime::from_timestamp(ts, 0)
                            .map(|dt| {
                                dt.with_timezone(&chrono::Local)
                                    .format("%m-%d %H:%M:%S")
                                    .to_string()
                            })
                            .unwrap_or_else(|| "—".into());
                        let state = if ev["resolved_at"].is_null() {
                            if ev["acknowledged"].as_bool().unwrap_or(false) {
                                t(zh, "已讀", "Ack")
                            } else {
                                t(zh, "進行中", "Active")
                            }
                        } else {
                            t(zh, "已恢復", "Resolved")
                        };
                        let st = if idx == sel {
                            Style::default().bg(CURSOR_BG).fg(CURSOR_FG)
                        } else if idx % 2 == 1 {
                            Style::default().bg(ODD_ROW).fg(TEXT)
                        } else {
                            Style::default().bg(BG).fg(TEXT)
                        };
                        let y = chunks[1].y + 1 + (idx - scroll) as u16;
                        if y < chunks[1].y + chunks[1].height {
                            app.hits
                                .modal_rows
                                .push((Rect::new(chunks[1].x, y, chunks[1].width, 1), idx));
                        }
                        Row::new(vec![
                            ts_str,
                            ev["host_id"].as_str().unwrap_or("local").to_string(),
                            ev["message"]
                                .as_str()
                                .or_else(|| ev["rule"].as_str())
                                .unwrap_or("—")
                                .to_string(),
                            state.to_string(),
                        ])
                        .style(st)
                    })
                    .collect();
                let tbl = Table::new(
                    rows,
                    [
                        Constraint::Length(16),
                        Constraint::Length(12),
                        Constraint::Min(20),
                        Constraint::Length(10),
                    ],
                )
                .header(
                    Row::new(vec![
                        t(zh, "時間", "Time"),
                        t(zh, "主機", "Host"),
                        t(zh, "事件", "Event"),
                        t(zh, "狀態", "State"),
                    ])
                    .style(
                        Style::default()
                            .fg(MUTED)
                            .bg(SURFACE)
                            .add_modifier(Modifier::BOLD),
                    ),
                );
                let has_sb = a.events.len() > max_vis && chunks[1].width > 30;
                let tbl_area = if has_sb { Rect::new(chunks[1].x, chunks[1].y, chunks[1].width.saturating_sub(1), chunks[1].height) } else { chunks[1] };
                f.render_widget(tbl, tbl_area);
                if has_sb {
                    let sb_area = Rect::new(chunks[1].x + chunks[1].width.saturating_sub(1), chunks[1].y + 1, 1, chunks[1].height.saturating_sub(1));
                    render_vertical_scrollbar(f, sb_area, a.events.len(), max_vis, scroll);
                }
            }

            let detail_txt = a
                .events
                .get(a.selected)
                .map(|ev| format!("{}\n{}", ev["message"].as_str().unwrap_or("—"), a.status))
                .unwrap_or_else(|| a.status.clone());
            f.render_widget(
                Paragraph::new(detail_txt)
                    .style(Style::default().fg(TEXT))
                    .block(
                        Block::default()
                            .borders(Borders::TOP)
                            .border_style(Style::default().fg(DIVIDER)),
                    )
                    .wrap(Wrap { trim: false }),
                chunks[2],
            );

            render_button_row(
                f,
                app,
                chunks[3],
                &[
                    (t(zh, "標為已讀", "Acknowledge"), "alert_ack", BG, CYAN),
                    (t(zh, "重新整理", "Refresh"), "alert_refresh", TEXT, SURFACE),
                ],
            );
            render_modal_footer(
                f,
                app,
                chunks[4],
                &[
                    ("Esc", t(zh, "返回", "Back"), "close"),
                    ("F", t(zh, "切換篩選", "Filter"), "alert_filter"),
                    ("K", t(zh, "標為已讀", "Acknowledge"), "alert_ack"),
                    ("R", t(zh, "重新整理", "Refresh"), "alert_refresh"),
                ],
            );
        }
        Modal::Settings(ref st) => {
            let popup = monitor_dialog_rect(area, 120, 90, 90);
            f.render_widget(Clear, popup);
            let blk = modal_block(t(zh, "設定", "Settings").into());
            let inner = pad_inner(blk.inner(popup));
            f.render_widget(blk, popup);
            let chunks = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Min(6),
                    Constraint::Length(1),
                    Constraint::Length(1),
                    Constraint::Length(1),
                ])
                .split(inner);

            let max_vis = chunks[0].height.saturating_sub(1) as usize;
            let scroll = if st.selected >= max_vis && max_vis > 0 {
                st.selected + 1 - max_vis
            } else {
                0
            };
            let rows: Vec<Row> = st
                .fields
                .iter()
                .enumerate()
                .skip(scroll)
                .take(max_vis)
                .map(|(i, (k, v))| {
                    let display_val = if st.editing && i == st.selected {
                        {
                        let mut out = String::with_capacity(st.edit_buf.len() + 4);
                        let mut placed = false;
                        for (ci, ch) in st.edit_buf.chars().enumerate() {
                            if ci == st.edit_cursor { out.push('▌'); placed = true; }
                            out.push(ch);
                        }
                        if !placed { out.push('▌'); }
                        out
                    }
                    } else {
                        v.clone()
                    };
                    let row_st = if i == st.selected {
                        Style::default().bg(CURSOR_BG).fg(CURSOR_FG)
                    } else if i % 2 == 1 {
                        Style::default().bg(ODD_ROW).fg(TEXT)
                    } else {
                        Style::default().bg(BG).fg(TEXT)
                    };
                    let y = chunks[0].y + 1 + (i - scroll) as u16;
                    if y < chunks[0].y + chunks[0].height {
                        app.hits
                            .modal_rows
                            .push((Rect::new(chunks[0].x, y, chunks[0].width, 1), i));
                    }
                    Row::new(vec![(*k).to_string(), display_val]).style(row_st)
                })
                .collect();
            let tbl = Table::new(rows, [Constraint::Length(26), Constraint::Min(20)]).header(
                Row::new(vec![t(zh, "設定項目", "Setting"), t(zh, "數值", "Value")]).style(
                    Style::default()
                        .fg(MUTED)
                        .bg(SURFACE)
                        .add_modifier(Modifier::BOLD),
                ),
            );
            f.render_widget(tbl, chunks[0]);

            if !st.status.is_empty() {
                f.render_widget(
                    Paragraph::new(st.status.clone()).style(Style::default().fg(AMBER)),
                    chunks[1],
                );
            }
            render_button_row(
                f,
                app,
                chunks[2],
                &[
                    (t(zh, "儲存", "Save"), "settings_save", BG, CYAN),
                    (t(zh, "取消", "Cancel"), "settings_cancel", TEXT, SURFACE),
                ],
            );
            render_modal_footer(
                f,
                app,
                chunks[3],
                &[
                    ("Esc", t(zh, "取消", "Cancel"), "settings_cancel"),
                    ("Enter", t(zh, "編輯/切換", "Edit/Toggle"), "settings_edit"),
                    ("S", t(zh, "儲存", "Save"), "settings_save"),
                ],
            );
        }
        Modal::Tools { selected } => {
            let items = [
                ("V  Swap", "tool_0"),
                (t(zh, "H  歷史回看", "H  History"), "tool_1"),
                (t(zh, "A  警報事件", "A  Alerts"), "tool_2"),
                (t(zh, "D  程序診斷", "D  Process details"), "tool_3"),
                (t(zh, "T  程序樹", "T  Process tree"), "tool_4"),
                (t(zh, "S  設定", "S  Settings"), "tool_5"),
                (t(zh, "W  網頁與多主機", "W  Web & hosts"), "tool_6"),
                (t(zh, "?  快捷鍵", "?  Shortcuts"), "tool_7"),
            ];
            let popup = fixed_dialog_rect(area, 48, (items.len() as u16 * 2) + 4);
            f.render_widget(Clear, popup);
            let blk = modal_block(t(zh, "工具", "Tools").into());
            let inner = pad_inner(blk.inner(popup));
            f.render_widget(blk, popup);
            let chunks = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Min(4), Constraint::Length(1)])
                .split(inner);

            for (i, (label, _)) in items.iter().enumerate() {
                let y = chunks[0].y + (i as u16) * 2;
                if y >= chunks[0].y + chunks[0].height {
                    break;
                }
                let r = Rect::new(chunks[0].x, y, chunks[0].width, 1);
                let st = if i == selected {
                    Style::default()
                        .bg(CURSOR_BG)
                        .fg(CURSOR_FG)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().bg(SURFACE).fg(TEXT)
                };
                f.render_widget(Paragraph::new(format!("  {label}")).style(st), r);
                app.hits.modal_items.push((r, i));
                app.hits.modal_rows.push((r, i));
            }
            render_modal_footer(
                f,
                app,
                chunks[1],
                &[("Esc", t(zh, "返回", "Back"), "close")],
            );
        }
        Modal::Help => {
            let popup = fixed_dialog_rect(area, 86, 22);
            f.render_widget(Clear, popup);
            let blk = modal_block(t(zh, "快捷鍵與操作說明", "Shortcuts & Help").into());
            let inner = pad_inner(blk.inner(popup));
            f.render_widget(blk, popup);
            let chunks = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Min(6), Constraint::Length(1)])
                .split(inner);

            let rows = [
                (
                    "1 - 6",
                    t(
                        zh,
                        "切換分頁（總覽 / CPU / 程序 / GPU / 儲存 / 硬體）",
                        "Switch tabs (Overview / CPU / Processes / GPU / Storage / Hardware)",
                    ),
                ),
                (
                    "Space",
                    t(zh, "暫停 / 恢復畫面更新", "Pause / resume live updates"),
                ),
                (
                    "/",
                    t(zh, "搜尋程序（Esc 清除搜尋）", "Filter processes (Esc clears)"),
                ),
                (
                    "c / m / t",
                    t(
                        zh,
                        "依 CPU / 記憶體排序、切換程序樹",
                        "Sort by CPU / Memory, toggle process tree",
                    ),
                ),
                (
                    "b / u",
                    t(
                        zh,
                        "核心依忙碌排序 / 只顯示 >1% 忙碌核心",
                        "Sort cores by usage / filter >1% busy cores",
                    ),
                ),
                (
                    "Enter / d / k",
                    t(
                        zh,
                        "完整指令 / 程序診斷 / 終止程序",
                        "Full command / Process details / Terminate process",
                    ),
                ),
                (
                    "v / h / a / s",
                    t(
                        zh,
                        "Swap / 歷史回看 / 警報 / 設定",
                        "Swap / History / Alerts / Settings",
                    ),
                ),
                (
                    "F2 / w / l",
                    t(
                        zh,
                        "工具選單 / 網頁模式提示 / 切換中英文",
                        "Tools menu / Web mode hint / Toggle language",
                    ),
                ),
                (
                    t(zh, "q / Ctrl+C / 右鍵", "q / Ctrl+C / R-click"),
                    t(
                        zh,
                        "離開 Vital（彈窗內返回／搜尋時清空並退出）",
                        "Quit Vital (Right-click closes modal / clears search)",
                    ),
                ),
            ];
            let lines: Vec<Line> = rows
                .iter()
                .map(|(k, d)| {
                    Line::from(vec![
                        Span::styled(
                            format!("  {:18}", k),
                            Style::default().fg(CYAN).add_modifier(Modifier::BOLD),
                        ),
                        Span::styled((*d).to_string(), Style::default().fg(TEXT)),
                    ])
                })
                .collect();
            f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), chunks[0]);
            render_modal_footer(
                f,
                app,
                chunks[1],
                &[("Esc", t(zh, "關閉", "Close"), "close")],
            );
        }
    }
}
