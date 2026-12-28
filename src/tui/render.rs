//! 1:1 visual recreation of Vital's Python Textual dashboard in ratatui.

use chrono::{Local, TimeZone};
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Cell, Paragraph, Row, Table, TableState, Wrap};
use ratatui::Frame;
use serde_json::Value;

use crate::formatting::{memory_speed, size};


fn format_with_cursor(text: &str, cursor: usize) -> String {
    let mut out = String::with_capacity(text.len() + 4);
    let mut placed = false;
    for (i, ch) in text.chars().enumerate() {
        if i == cursor { out.push('▌'); placed = true; }
        out.push(ch);
    }
    if !placed { out.push('▌'); }
    out
}

fn format_size(v: f64) -> String { size(Some(v)) }
use crate::tui::modals::draw_modal;
use crate::tui::state::{HitRegions, Modal, Page, SortBy, SparklineRow, TuiApp};

// Exact Python sysmon/app.py color palette
pub const BG: Color = Color::Rgb(0x10, 0x15, 0x1c);
pub const SURFACE: Color = Color::Rgb(0x17, 0x1f, 0x29);
pub const ODD_ROW: Color = Color::Rgb(0x14, 0x1c, 0x25);
pub const CURSOR_BG: Color = Color::Rgb(0x24, 0x41, 0x4d);
pub const CURSOR_FG: Color = Color::Rgb(0xf1, 0xff, 0xff);
pub const BORDER: Color = Color::Rgb(0x45, 0x57, 0x66);
pub const DIVIDER: Color = Color::Rgb(0x34, 0x46, 0x57);
pub const ROW_DIVIDER: Color = Color::Rgb(0x26, 0x34, 0x40);
pub const BTN_BG: Color = Color::Rgb(0x20, 0x30, 0x3e);
pub const TEXT: Color = Color::Rgb(0xe8, 0xef, 0xf6);
pub const MUTED: Color = Color::Rgb(0xa3, 0xb5, 0xc5);
pub const CYAN: Color = Color::Rgb(0x52, 0xde, 0xd6);
pub const MINT: Color = Color::Rgb(0xaf, 0xf5, 0xcf);
pub const AMBER: Color = Color::Rgb(0xff, 0xcf, 0x70);
pub const RED: Color = Color::Rgb(0xff, 0x93, 0x93);

const SPARK_BLOCKS: [char; 9] = [' ', '▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];

fn t<'a>(zh: bool, zh_s: &'a str, en_s: &'a str) -> &'a str {
    if zh { zh_s } else { en_s }
}

fn char_width(c: char) -> usize {
    unicode_width::UnicodeWidthChar::width(c).unwrap_or(0)
}

pub fn str_width(s: &str) -> usize {
    s.chars().map(char_width).sum()
}

fn truncate_w(s: &str, max_w: usize) -> String {
    if max_w == 0 {
        return String::new();
    }
    if str_width(s) <= max_w {
        return s.to_string();
    }
    let mut out = String::new();
    let mut w = 0;
    let target = max_w.saturating_sub(1);
    for c in s.chars() {
        let cw = char_width(c);
        if w + cw > target {
            break;
        }
        out.push(c);
        w += cw;
    }
    if max_w >= 1 {
        out.push('…');
    }
    out
}

fn pad_right_w(s: &str, width: usize) -> String {
    let tr = truncate_w(s, width);
    let w = str_width(&tr);
    if w < width {
        format!("{tr}{}", " ".repeat(width - w))
    } else {
        tr
    }
}

fn pad_left_w(s: &str, width: usize) -> String {
    let tr = truncate_w(s, width);
    let w = str_width(&tr);
    if w < width {
        format!("{}{tr}", " ".repeat(width - w))
    } else {
        tr
    }
}

fn clean_str(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn short_command(cmd: &str, name: &str) -> String {
    let c = clean_str(cmd);
    if c.is_empty() {
        return clean_str(name);
    }
    let mut parts = c.split_whitespace();
    if let Some(first) = parts.next() {
        let base = first.rsplit('/').next().unwrap_or(first);
        let rest: Vec<&str> = parts.collect();
        if rest.is_empty() {
            base.to_string()
        } else {
            format!("{base} {}", rest.join(" "))
        }
    } else {
        clean_str(name)
    }
}

fn fmt_num(val: Option<f64>, unit: &str, digits: usize) -> String {
    match val {
        Some(v) if v.is_finite() => format!("{v:.digits$}{unit}"),
        _ => "—".to_string(),
    }
}

fn fmt_opt_size(val: Option<u64>) -> String {
    match val {
        Some(v) => format_size(v as f64),
        None => "—".to_string(),
    }
}

fn fmt_opt_rate(val: Option<f64>) -> String {
    match val {
        Some(v) if v.is_finite() => format!("{}/s", format_size(v)),
        _ => "—".to_string(),
    }
}

fn digit_glyph(c: char) -> [&'static str; 3] {
    // Textual bold heavy Digits glyphs
    match c {
        '0' => ["┏━┓", "┃ ┃", "┗━┛"],
        '1' => ["╺┓ ", " ┃ ", "╺┻╸"],
        '2' => ["╺━┓", "┏━┛", "┗━╸"],
        '3' => ["╺━┓", " ━┫", "╺━┛"],
        '4' => ["╻ ╻", "┗━┫", "  ╹"],
        '5' => ["┏━╸", "┗━┓", "╺━┛"],
        '6' => ["┏━╸", "┣━┓", "┗━┛"],
        '7' => ["╺━┓", "  ┃", "  ╹"],
        '8' => ["┏━┓", "┣━┫", "┗━┛"],
        '9' => ["┏━┓", "┗━┫", "╺━┛"],
        '.' => [" ", " ", "•"],
        '%' => [" ", " ", "%"],
        '—' => [" ", " ", "—"],
        _ => [" ", " ", " "],
    }
}

/// Exact 3-row Textual `metric(value, values, width, color)` widget:
/// Left: 3-line bold Digits ("100.0%"), Right: 3-row 0-100% sparkline with "100┤", " 50┤", "  0┤".
fn render_digits_metric(
    value: Option<f64>,
    history: &[f64],
    width: usize,
    color: Color,
    origin: Option<(u16, u16, u16, u16)>,
    spark_out: &mut Vec<SparklineRow>,
) -> [Line<'static>; 3] {
    let value_text = fmt_num(value, "%", 1);
    let mut big_lines = [String::new(), String::new(), String::new()];
    for ch in value_text.chars() {
        let g = digit_glyph(ch);
        for r in 0..3 {
            big_lines[r].push_str(g[r]);
        }
    }
    // Textual Digits.get_width("100.0%") = 3+3+3+1+3+1 = 14, + 2 = 16
    let mut val_w = 16usize;
    let lines = if width < val_w + 12 {
        val_w = 7;
        [value_text.clone(), String::new(), String::new()]
    } else {
        big_lines
    };
    let plot_w = width.saturating_sub(val_w + 4).clamp(1, 90);
    let mut points: Vec<Option<f64>> = Vec::with_capacity(plot_w);
    let take = history.len().min(plot_w);
    for _ in 0..(plot_w - take) {
        points.push(None);
    }
    for &v in &history[history.len() - take..] {
        points.push(Some(v));
    }
    let levels: Vec<Option<i32>> = points
        .iter()
        .map(|p| p.map(|v| (v.clamp(0.0, 100.0) * 24.0 / 100.0).round() as i32))
        .collect();

    let axis = ["100┤", " 50┤", "  0┤"];
    let mut out = Vec::with_capacity(3);
    for row in 0..3 {
        let left_str = pad_right_w(&lines[row], val_w);
        let mut cells = String::with_capacity(plot_w * 3);
        for &lv in &levels {
            let ch = match lv {
                None => ' ',
                Some(l) => {
                    let filled = (l - (2 - row as i32) * 8).clamp(0, 8) as usize;
                    if filled > 0 {
                        SPARK_BLOCKS[filled]
                    } else if row == 2 && l == 0 {
                        '▁'
                    } else {
                        ' '
                    }
                }
            };
            cells.push(ch);
        }
        if let Some((ox, oy, max_x, max_y)) = origin {
            let sy = oy + row as u16;
            let sx = ox + (val_w + 4) as u16;
            if sy < max_y && sx < max_x {
                let avail = max_x.saturating_sub(sx);
                let clear_w = (plot_w as u16 + 1).min(avail);
                spark_out.push(SparklineRow {
                    x: sx,
                    y: sy,
                    clear_width: clear_w,
                    color,
                    cells: cells.clone(),
                });
            }
        }
        out.push(Line::from(vec![
            Span::styled(left_str, Style::default().fg(color).add_modifier(Modifier::BOLD)),
            Span::styled(axis[row], Style::default().fg(MUTED)),
            Span::styled(cells, Style::default().fg(color).bg(BG)),
        ]));
    }
    [out.remove(0), out.remove(0), out.remove(0)]
}

fn meter_spans(percent: Option<f64>, width: usize, color: Color) -> Vec<Span<'static>> {
    match percent {
        None => vec![Span::styled(pad_right_w("—", width), Style::default().fg(MUTED))],
        Some(p) => {
            let filled = ((p.clamp(0.0, 100.0) * width as f64) / 100.0).round() as usize;
            let filled = filled.min(width);
            vec![
                Span::styled("▮".repeat(filled), Style::default().fg(color)),
                Span::styled("▮".repeat(width - filled), Style::default().fg(DIVIDER)),
            ]
        }
    }
}

/// Disjoint htop-style memory segments: (used, shared, cached, free)
fn memory_segments(mem: &Value) -> (u64, u64, u64, u64) {
    let total = mem["total"].as_u64().unwrap_or(0);
    let free = mem["free"].as_u64().unwrap_or(0);
    let cached_raw = mem["cached"].as_u64();
    if let Some(c_raw) = cached_raw {
        let shared = c_raw.min(mem["shared"].as_u64().unwrap_or(0));
        let cached = c_raw.saturating_sub(shared) + mem["buffers"].as_u64().unwrap_or(0);
        let used = total.saturating_sub(free).saturating_sub(cached).saturating_sub(shared);
        (used, shared, cached, free)
    } else {
        (mem["used"].as_u64().unwrap_or(0), 0, 0, free)
    }
}

fn memory_meter_spans(mem: &Value, width: usize) -> Vec<Span<'static>> {
    let total = mem["total"].as_u64().unwrap_or(0) as f64;
    let (used, shared, cached, free) = memory_segments(mem);
    let segs = [(used, MINT), (shared, CYAN), (cached, AMBER), (free, DIVIDER)];
    let mut boundary = 0usize;
    let mut consumed = 0f64;
    let mut spans = Vec::with_capacity(4);
    for (val, color) in segs {
        consumed += val as f64;
        let end = if total > 0.0 {
            ((consumed / total) * width as f64).round() as usize
        } else {
            width
        }
        .min(width);
        let count = end.saturating_sub(boundary);
        if count > 0 {
            spans.push(Span::styled("▮".repeat(count), Style::default().fg(color)));
        }
        boundary = end;
    }
    spans
}

fn aligned_line(left: Vec<Span<'static>>, right: Vec<Span<'static>>, width: usize) -> Line<'static> {
    let rw: usize = right.iter().map(|s| str_width(s.content.as_ref())).sum();
    let lw: usize = left.iter().map(|s| str_width(s.content.as_ref())).sum();
    let gap = width.saturating_sub(lw + rw).max(1);
    let mut spans = left;
    spans.push(Span::raw(" ".repeat(gap)));
    spans.extend(right);
    Line::from(spans)
}

fn panel_block<'a>(title: String, title_color: Color, bold_title: bool) -> Block<'a> {
    let mut st = Style::default().fg(title_color);
    if bold_title {
        st = st.add_modifier(Modifier::BOLD);
    }
    Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Plain)
        .border_style(Style::default().fg(BORDER))
        .style(Style::default().bg(BG).fg(TEXT))
        .title(Span::styled(format!(" {title} "), st))
}

fn summary_block<'a>(title: String, subtitle: String, sub_color: Color) -> Block<'a> {
    let mut b = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Plain)
        .border_style(Style::default().fg(BORDER))
        .style(Style::default().bg(BG).fg(TEXT))
        .title(Span::styled(format!(" {title} "), Style::default().fg(MUTED)));
    if !subtitle.is_empty() && subtitle != "—" {
        b = b.title_bottom(
            Line::from(Span::styled(format!(" {subtitle} "), Style::default().fg(sub_color)))
                .alignment(Alignment::Right),
        );
    }
    b
}

pub fn draw_ui(f: &mut Frame, app: &mut TuiApp) {
    let area = f.area();
    app.hits = HitRegions::default();

    // Paint entire terminal background with #10151c (exact Python Screen background)
    f.render_widget(Block::default().style(Style::default().bg(BG).fg(TEXT)), area);

    let compact = area.height < 32 || area.width < 60;
    let summary_h = if compact {
        if area.width < 60 { 2 } else { 1 }
    } else {
        6
    };

    let root = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),         // #top-bar
            Constraint::Length(2),         // #navigation (tabs + underline)
            Constraint::Length(summary_h), // #summary (4 cards) or #quick-stats
            Constraint::Min(8),            // #content
            Constraint::Length(1),         // Footer
        ])
        .split(area);

    draw_top_bar(f, app, root[0]);
    draw_tabs(f, app, root[1]);
    if compact {
        draw_quick_stats(f, app, root[2]);
    } else {
        draw_summary_cards(f, app, root[2]);
    }

    match app.page {
        Page::Overview => draw_overview(f, app, root[3]),
        Page::Cpu => draw_cpu_page(f, app, root[3]),
        Page::Processes => draw_processes_page(f, app, root[3]),
        Page::Gpu => draw_gpu_page(f, app, root[3]),
        Page::Storage => draw_storage_page(f, app, root[3]),
        Page::Hardware => draw_hardware_page(f, app, root[3]),
    }

    draw_footer(f, app, root[4]);

    if !matches!(app.modal, Modal::None) {
        draw_modal(f, app, area);
    }
}

fn draw_top_bar(f: &mut Frame, app: &mut TuiApp, area: Rect) {
    let zh = app.is_zh();
    let alert_count = app.active_events.len();
    let show_alert = alert_count > 0;
    let t_lbl = t(zh, " F2 工具 ", " F2 Tools ");
    let tools_w = str_width(t_lbl) as u16;
    let alert_w = if show_alert { 4u16 } else { 0u16 };
    let line_w = area.width.saturating_sub(tools_w + alert_w);

    let left_rect = Rect::new(area.x, area.y, line_w, 1);
    let alert_rect = Rect::new(area.x + line_w, area.y, alert_w, 1);
    let tools_rect = Rect::new(area.x + line_w + alert_w, area.y, tools_w.min(area.width), 1);

    let line = if let Some(ref snap) = app.snapshot {
        let host = clean_str(snap["hostname"].as_str().unwrap_or("localhost"));
        let os_name = {
            let raw = snap["hardware"]["os"].as_str().unwrap_or("");
            if raw.contains("Windows") { "Windows" }
            else if raw.contains("macOS") || raw.contains("Darwin") { "macOS" }
            else { "Linux" }
        };
        let state = if app.paused {
            t(zh, "已暫停", "Paused")
        } else {
            t(zh, "即時", "Live")
        };
        let ts = snap["timestamp"].as_f64().unwrap_or(0.0) as i64;
        let clock = Local
            .timestamp_opt(ts, 0)
            .single()
            .map(|dt| dt.format("%H:%M:%S").to_string())
            .unwrap_or_else(|| "--:--:--".into());
        let up = snap["uptime"].as_f64().unwrap_or(0.0) as u64;
        let days = up / 86400;
        let hours = (up % 86400) / 3600;
        let mins = (up % 3600) / 60;

        let mut left = vec![
            Span::styled(" vital", Style::default().fg(CYAN).add_modifier(Modifier::BOLD)),
            Span::styled(format!("  │  {host}  │  {os_name}"), Style::default().fg(TEXT)),
        ];
        if !app.banner_msg.is_empty() {
            left.push(Span::styled(format!("  ·  {}", app.banner_msg), Style::default().fg(AMBER)));
        }
        let right = vec![
            Span::styled(format!("{state}  {}s", app.settings.interval), Style::default().fg(CYAN)),
            Span::styled("  │  ", Style::default().fg(TEXT)),
            Span::styled(clock, Style::default().fg(MINT)),
            Span::styled(
                format!("  │  {} {days}d {hours:02}:{mins:02} ", t(zh, "開機", "Up")),
                Style::default().fg(MUTED),
            ),
        ];
        aligned_line(left, right, left_rect.width as usize)
    } else {
        Line::from(Span::styled(
            format!(" {}", t(zh, "讀取系統資料…", "Reading system data…")),
            Style::default().fg(MUTED),
        ))
    };

    f.render_widget(Paragraph::new(line).style(Style::default().bg(SURFACE).fg(TEXT)), left_rect);

    if show_alert {
        app.hits.alert_btn = Some(alert_rect);
        let a_lbl = format!("!{alert_count}");
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(
                pad_right_w(&a_lbl, alert_w as usize),
                Style::default().fg(AMBER).bg(BTN_BG).add_modifier(Modifier::BOLD),
            )))
            .alignment(Alignment::Center)
            .style(Style::default().bg(BTN_BG)),
            alert_rect,
        );
    }

    app.hits.tools_btn = Some(tools_rect);
    // t_lbl computed above to size tools_rect accurately
    f.render_widget(
        Paragraph::new(Line::from(Span::styled(t_lbl, Style::default().fg(TEXT).bg(BTN_BG))))
            .style(Style::default().bg(BTN_BG)),
        tools_rect,
    );
}

fn draw_tabs(f: &mut Frame, app: &mut TuiApp, area: Rect) {
    let zh = app.is_zh();
    let phone = area.width < 60;
    let labels = if phone {
        if zh {
            ["1概覽", "2CPU", "3程序", "4GPU", "5I/O", "6硬體"]
        } else {
            ["1Home", "2CPU", "3Proc", "4GPU", "5I/O", "6Info"]
        }
    } else if zh {
        ["1 概覽", "2 CPU", "3 程序", "4 GPU", "5 磁碟 / 網路", "6 硬體"]
    } else {
        ["1 Overview", "2 CPU", "3 Processes", "4 GPU", "5 Disk / Network", "6 Hardware"]
    };

    let pad = if phone { 1usize } else { 2usize };
    let mut tab_spans = Vec::new();
    let mut underline_spans = Vec::new();
    let mut cursor_x = area.x;

    for (i, label) in labels.iter().enumerate() {
        let page = Page::from_index(i);
        let active = app.page == page;
        let text = format!("{}{label}{}", " ".repeat(pad), " ".repeat(pad));
        let w = str_width(&text);
        let rect = Rect::new(cursor_x, area.y, w as u16, 2);
        app.hits.tabs.push((rect, page));
        cursor_x = cursor_x.saturating_add(w as u16);

        if active {
            tab_spans.push(Span::styled(
                text,
                Style::default().fg(BG).bg(CYAN).add_modifier(Modifier::BOLD),
            ));
            underline_spans.push(Span::styled("━".repeat(w), Style::default().fg(CYAN).bg(BG)));
        } else {
            tab_spans.push(Span::styled(text, Style::default().fg(MUTED).bg(BG)));
            underline_spans.push(Span::styled("━".repeat(w), Style::default().fg(DIVIDER).bg(BG)));
        }
    }
    let rem = (area.x + area.width).saturating_sub(cursor_x) as usize;
    if rem > 0 {
        underline_spans.push(Span::styled("━".repeat(rem), Style::default().fg(DIVIDER).bg(BG)));
    }

    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(1), Constraint::Length(1)])
        .split(area);
    f.render_widget(Paragraph::new(Line::from(tab_spans)).style(Style::default().bg(BG)), rows[0]);
    f.render_widget(
        Paragraph::new(Line::from(underline_spans)).style(Style::default().bg(BG)),
        rows[1],
    );
}

fn draw_quick_stats(f: &mut Frame, app: &mut TuiApp, area: Rect) {
    let Some(ref snap) = app.snapshot else { return };
    let mem = &snap["memory"];
    let (used, shared, _, _) = memory_segments(mem);
    let total = mem["total"].as_u64().unwrap_or(1).max(1) as f64;
    let ram_pct = (used + shared) as f64 / total * 100.0;
    let cpu_pct = snap["cpu"]["percent"].as_f64();
    let swap_pct = if mem["swap"]["total"].as_u64().unwrap_or(0) > 0 {
        mem["swap"]["percent"].as_f64()
    } else {
        None
    };
    let gpu_pct = snap["gpu"]["devices"]
        .as_array()
        .and_then(|d| d.iter().filter_map(|g| g["utilization"].as_f64()).reduce(f64::max));
    let vram_pct = snap["gpu"]["devices"]
        .as_array()
        .and_then(|d| d.iter().filter_map(|g| g["memory_percent"].as_f64()).reduce(f64::max));

    let line = Line::from(vec![
        Span::styled(" CPU ", Style::default().fg(MUTED)),
        Span::styled(fmt_num(cpu_pct, "%", 0), Style::default().fg(CYAN)),
        Span::styled("  RAM ", Style::default().fg(MUTED)),
        Span::styled(
            format!("{ram_pct:.0}%"),
            Style::default().fg(if ram_pct >= 90.0 { RED } else { MINT }),
        ),
        Span::styled("  GPU ", Style::default().fg(MUTED)),
        Span::styled(fmt_num(gpu_pct, "%", 0), Style::default().fg(AMBER)),
        Span::styled("  VRAM ", Style::default().fg(MUTED)),
        Span::styled(fmt_num(vram_pct, "%", 0), Style::default().fg(AMBER)),
        Span::styled("  Swap ", Style::default().fg(MUTED)),
        Span::styled(fmt_num(swap_pct, "%", 0), Style::default().fg(MINT)),
    ]);
    app.hits.swap_line = Some(area);
    f.render_widget(Paragraph::new(line).style(Style::default().bg(SURFACE)), area);
}

fn draw_summary_cards(f: &mut Frame, app: &mut TuiApp, area: Rect) {
    let zh = app.is_zh();
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Ratio(1, 4),
            Constraint::Ratio(1, 4),
            Constraint::Ratio(1, 4),
            Constraint::Ratio(1, 4),
        ])
        .split(area);

    let Some(ref snap) = app.snapshot else {
        for (i, title) in ["CPU", t(zh, "記憶體", "Memory"), "GPU", t(zh, "網路", "Network")]
            .iter()
            .enumerate()
        {
            f.render_widget(panel_block(title.to_string(), MUTED, false), cols[i]);
        }
        return;
    };

    // 1. CPU summary card
    {
        let cpu = &snap["cpu"];
        let freq = cpu["frequency_mhz"]
            .as_f64()
            .map(|v| format!("{v:.0} MHz"))
            .unwrap_or_default();
        let blk = summary_block("CPU".into(), freq, CYAN);
        let inner = blk.inner(cols[0]);
        let hist: Vec<f64> = app.cpu_hist.iter().copied().collect();
        let [l0, l1, l2] = render_digits_metric(
            cpu["percent"].as_f64(),
            &hist,
            inner.width.saturating_sub(2) as usize,
            CYAN,
            Some((inner.x + 1, inner.y, inner.x + inner.width, inner.y + inner.height)),
            &mut app.hits.sparkline_rows,
        );
        let l3 = Line::from(vec![
            Span::styled(t(zh, "溫度 ", "Temp "), Style::default().fg(MUTED)),
            Span::styled(fmt_num(cpu["temperature"].as_f64(), "°C", 1), Style::default().fg(TEXT)),
            Span::styled(t(zh, "  功率 ", "  Power "), Style::default().fg(MUTED)),
            Span::styled(fmt_num(cpu["power_watts"].as_f64(), " W", 1), Style::default().fg(TEXT)),
        ]);
        let pad_inner = Rect::new(
            inner.x + 1,
            inner.y,
            inner.width.saturating_sub(2),
            inner.height,
        );
        f.render_widget(blk, cols[0]);
        f.render_widget(Paragraph::new(vec![l0, l1, l2, l3]).style(Style::default().bg(BG)), pad_inner);
    }

    // 2. Memory summary card
    {
        let mem = &snap["memory"];
        let speeds: Vec<u32> = mem["speeds_mts"]
            .as_array()
            .map(|a| a.iter().filter_map(|v| v.as_u64().map(|x| x as u32)).collect())
            .unwrap_or_default();
        let spd = memory_speed(&speeds);
        let blk = summary_block(t(zh, "記憶體", "Memory").into(), spd, MINT);
        let inner = blk.inner(cols[1]);
        let pad_inner = Rect::new(
            inner.x + 1,
            inner.y,
            inner.width.saturating_sub(2),
            inner.height,
        );
        let (used, shared, cached, _) = memory_segments(mem);
        let total = mem["total"].as_u64().unwrap_or(0);
        let used_plus_shared = used + shared;
        let used_pct = if total > 0 {
            used_plus_shared as f64 / total as f64 * 100.0
        } else {
            0.0
        };
        let l0 = Line::from(Span::styled(
            format!(
                "{} {} / {}",
                t(zh, "已用", "Used"),
                format_size(used_plus_shared as f64),
                format_size(total as f64)
            ),
            Style::default().fg(MINT).add_modifier(Modifier::BOLD),
        ));
        let bar_w = (pad_inner.width as usize).saturating_sub(7).max(1);
        let mut bar_spans = memory_meter_spans(mem, bar_w);
        bar_spans.push(Span::styled(format!(" {used_pct:5.1}%"), Style::default().fg(TEXT)));
        let l1 = Line::from(bar_spans);
        let cache_s = if mem["cached"].is_null() && mem["buffers"].is_null() { "—".to_string() } else { format_size(cached as f64) };
        let shared_s = if mem["shared"].is_null() { "—".to_string() } else { format_size(shared as f64) };
        let full_l2 = format!("Cache {cache_s}  Shared {shared_s}");
        let l2 = if str_width(&full_l2) <= pad_inner.width as usize {
            Line::from(vec![
                Span::styled(format!("Cache {cache_s}"), Style::default().fg(AMBER)),
                Span::styled(format!("  Shared {shared_s}"), Style::default().fg(CYAN)),
            ])
        } else {
            Line::from(vec![
                Span::styled(format!("Cache {cache_s}"), Style::default().fg(AMBER)),
                Span::styled(format!(" Shr {shared_s}"), Style::default().fg(CYAN)),
            ])
        };
        let swap = &mem["swap"];
        let l3 = if app.swap_clear_running {
            Line::from(vec![
                Span::styled(
                    format!("Swap {} ", fmt_opt_size(swap["used"].as_u64())),
                    Style::default().fg(TEXT),
                ),
                Span::styled(t(zh, "清除中…", "Clearing…"), Style::default().fg(AMBER)),
            ])
        } else {
            Line::from(Span::styled(
                format!(
                    "Swap {} / {}  {}",
                    fmt_opt_size(swap["used"].as_u64()),
                    fmt_opt_size(swap["total"].as_u64()),
                    fmt_num(swap["percent"].as_f64(), "%", 1)
                ),
                Style::default().fg(TEXT),
            ))
        };
        // Clickable Swap row -> opens SwapScreen
        if pad_inner.height >= 4 {
            app.hits.swap_line = Some(Rect::new(pad_inner.x, pad_inner.y + 3, pad_inner.width, 1));
        }
        f.render_widget(blk, cols[1]);
        f.render_widget(Paragraph::new(vec![l0, l1, l2, l3]).style(Style::default().bg(BG)), pad_inner);
    }

    // 3. GPU summary card
    {
        let devs = snap["gpu"]["devices"].as_array().cloned().unwrap_or_default();
        let title = if devs.len() > 1 {
            format!("GPU · {}", devs.len())
        } else if let Some(g) = devs.first() {
            format!("GPU {}", g["index"].as_u64().unwrap_or(0))
        } else {
            "GPU".into()
        };
        let blk = summary_block(title, String::new(), AMBER);
        let inner = blk.inner(cols[2]);
        let pad_inner = Rect::new(
            inner.x + 1,
            inner.y,
            inner.width.saturating_sub(2),
            inner.height,
        );
        let lines: Vec<Line<'static>> = if devs.len() > 1 {
            let visible = if devs.len() > 4 { 3 } else { 4 };
            let mut rows = Vec::new();
            for g in devs.iter().take(visible) {
                rows.push(aligned_line(
                    vec![Span::styled(
                        format!("GPU {}", g["index"].as_u64().unwrap_or(0)),
                        Style::default().fg(CYAN),
                    )],
                    vec![Span::styled(
                        format!(
                            "{}  {}",
                            fmt_num(g["utilization"].as_f64(), "%", 1),
                            fmt_opt_size(g["memory_used"].as_u64())
                        ),
                        Style::default().fg(AMBER),
                    )],
                    pad_inner.width as usize,
                ));
            }
            if devs.len() > visible {
                rows.push(Line::from(Span::styled(
                    format!("… +{} GPU", devs.len() - visible),
                    Style::default().fg(MUTED),
                )));
            }
            rows
        } else if let Some(g) = devs.first() {
            let key = g["uuid"]
                .as_str()
                .map(|s| s.to_string())
                .unwrap_or_else(|| g["index"].as_u64().unwrap_or(0).to_string());
            let hist: Vec<f64> = app
                .gpu_hists
                .get(&key)
                .map(|q| q.iter().copied().collect())
                .unwrap_or_default();
            let [l0, l1, l2] = render_digits_metric(
                g["utilization"].as_f64(),
                &hist,
                pad_inner.width as usize,
                AMBER,
                Some((pad_inner.x, pad_inner.y, inner.x + inner.width, pad_inner.y + pad_inner.height)),
                &mut app.hits.sparkline_rows,
            );
            let vram = if g["unified_memory"].as_bool().unwrap_or(false) {
                t(zh, "共用系統 RAM", "Shared system RAM").to_string()
            } else {
                format!(
                    "VRAM {} / {}",
                    fmt_opt_size(g["memory_used"].as_u64()),
                    fmt_opt_size(g["memory_total"].as_u64())
                )
            };
            let l3 = Line::from(Span::styled(vram, Style::default().fg(MUTED)));
            vec![l0, l1, l2, l3]
        } else {
            let st = snap["gpu"]["status"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| t(zh, "未偵測到 NVIDIA GPU", "No NVIDIA GPU detected"));
            vec![Line::from(Span::styled(st.to_string(), Style::default().fg(MUTED)))]
        };
        f.render_widget(blk, cols[2]);
        f.render_widget(Paragraph::new(lines).style(Style::default().bg(BG)), pad_inner);
    }

    // 4. Network summary card
    {
        let blk = summary_block(t(zh, "網路", "Network").into(), String::new(), CYAN);
        let inner = blk.inner(cols[3]);
        let pad_inner = Rect::new(
            inner.x + 1,
            inner.y,
            inner.width.saturating_sub(2),
            inner.height,
        );
        let net = &snap["network"];
        let rx = net["recv_bps"].as_f64();
        let tx = net["send_bps"].as_f64();
        let rx_s = format!("↓ {}", fmt_opt_rate(rx));
        let tx_s = format!("↑ {}", fmt_opt_rate(tx));
        let mut lines = if str_width(&rx_s) + 2 + str_width(&tx_s) <= pad_inner.width as usize {
            vec![Line::from(vec![
                Span::styled(rx_s, Style::default().fg(CYAN).add_modifier(Modifier::BOLD)),
                Span::raw("  "),
                Span::styled(tx_s, Style::default().fg(MINT).add_modifier(Modifier::BOLD)),
            ])]
        } else {
            vec![
                Line::from(Span::styled(rx_s, Style::default().fg(CYAN).add_modifier(Modifier::BOLD))),
                Line::from(Span::styled(tx_s, Style::default().fg(MINT).add_modifier(Modifier::BOLD))),
            ]
        };
        if let Some(procs) = net["processes"].as_array() {
            let base_y = pad_inner.y + lines.len() as u16;
            let max_rows = (pad_inner.height as usize).saturating_sub(lines.len()).min(2);
            for (pi, p) in procs.iter().take(max_rows).enumerate() {
                let name = clean_str(p["name"].as_str().unwrap_or(""));
                let rate = p["recv_bps"].as_f64().unwrap_or(0.0) + p["send_bps"].as_f64().unwrap_or(0.0);
                lines.push(aligned_line(
                    vec![Span::styled(
                        name,
                        Style::default().fg(TEXT).add_modifier(Modifier::UNDERLINED),
                    )],
                    vec![Span::styled(format!("{}/s", format_size(rate)), Style::default().fg(TEXT))],
                    pad_inner.width as usize,
                ));
                let ry = base_y + pi as u16;
                if ry < pad_inner.y + pad_inner.height {
                    app.hits.net_proc_rows.push((Rect::new(pad_inner.x, ry, pad_inner.width, 1), pi));
                }
            }
        }
        f.render_widget(blk, cols[3]);
        f.render_widget(Paragraph::new(lines).style(Style::default().bg(BG)), pad_inner);
    }
}

fn draw_overview(f: &mut Frame, app: &mut TuiApp, area: Rect) {
    let zh = app.is_zh();
    // Scale top row proportionally on tall windows while keeping 21 rows on standard ~45-row terminals
    let target_top = ((area.height as u32 * 45) / 100) as u16;
    let top_h = target_top.clamp(21, 28).min(area.height.saturating_sub(7).max(10));
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(top_h), Constraint::Min(7)])
        .split(area);

    // 2fr : 1fr horizontal split (exact Python #cpu-panel/#process-panel = 2fr, #gpu-panel/#filesystem-panel = 1fr)
    let top_cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Ratio(2, 3), Constraint::Ratio(1, 3)])
        .split(rows[0]);
    let bot_cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Ratio(2, 3), Constraint::Ratio(1, 3)])
        .split(rows[1]);

    draw_overview_cores(f, app, top_cols[0], zh);
    draw_overview_gpu(f, app, top_cols[1], zh);
    draw_overview_processes(f, app, bot_cols[0], zh);
    draw_overview_disks(f, app, bot_cols[1], zh);
}

fn core_indices(app: &TuiApp) -> Vec<usize> {
    let Some(ref snap) = app.snapshot else {
        return Vec::new();
    };
    let vals = snap["cpu"]["per_core"].as_array().cloned().unwrap_or_default();
    let mut indices: Vec<usize> = (0..vals.len())
        .filter(|&i| !app.busy_only || vals[i].as_f64().map(|v| v > 1.0).unwrap_or(false))
        .collect();
    if app.core_by_busy {
        indices.sort_by(|&a, &b| {
            let va = vals[a].as_f64().unwrap_or(-1.0);
            let vb = vals[b].as_f64().unwrap_or(-1.0);
            vb.partial_cmp(&va)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.cmp(&b))
        });
    }
    indices
}

fn draw_overview_cores(f: &mut Frame, app: &mut TuiApp, area: Rect, zh: bool) {
    let title = if let Some(ref snap) = app.snapshot {
        let cpu = &snap["cpu"];
        let phys = cpu["physical"]
            .as_u64()
            .map(|v| v.to_string())
            .unwrap_or_else(|| "—".into());
        let logi = cpu["logical"].as_u64().unwrap_or(0);
        format!(
            "{}  ·  {phys} {} / {logi} {}",
            t(zh, "CPU 核心", "CPU cores"),
            t(zh, "核心", "cores"),
            t(zh, "執行緒", "threads")
        )
    } else {
        t(zh, "CPU 核心", "CPU cores").into()
    };

    let blk = panel_block(title, CYAN, true);
    let inner = blk.inner(area);
    f.render_widget(blk, area);
    if inner.height < 4 || inner.width < 12 {
        return;
    }

    let pad = Rect::new(inner.x + 1, inner.y, inner.width.saturating_sub(2), inner.height);
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1), // controls row
            Constraint::Min(1),    // cores grid
            Constraint::Length(2), // #core-footer (border-top + stats)
        ])
        .split(pad);

    // Controls row (right aligned): [ 依核心編號 ]  [ ] 僅顯示 >1%
    let sort_lbl = if app.core_by_busy {
        t(zh, " 依使用率 ↓ ", " Usage ↓ ")
    } else {
        t(zh, " 依核心編號 ", " Core ID ")
    };
    let busy_mark = if app.busy_only { "[✓]" } else { "[ ]" };
    let busy_lbl = format!(" {busy_mark} {} ", t(zh, "僅顯示 >1%", "Busy >1%"));
    let sw = str_width(sort_lbl) as u16;
    let bw = str_width(&busy_lbl) as u16;
    let total_ctrl = sw + 2 + bw;
    let start_x = chunks[0].x + chunks[0].width.saturating_sub(total_ctrl);
    let sort_rect = Rect::new(start_x, chunks[0].y, sw.min(chunks[0].width), 1);
    let busy_rect = Rect::new(
        (start_x + sw + 2).min(chunks[0].x + chunks[0].width),
        chunks[0].y,
        bw.min(chunks[0].width),
        1,
    );
    app.hits.core_sort_btn = Some(sort_rect);
    app.hits.core_busy_chk = Some(busy_rect);

    f.render_widget(
        Paragraph::new(Line::from(Span::styled(
            sort_lbl,
            Style::default().fg(TEXT).bg(BTN_BG),
        ))),
        sort_rect,
    );
    f.render_widget(
        Paragraph::new(Line::from(Span::styled(
            busy_lbl,
            Style::default().fg(if app.busy_only { CYAN } else { MUTED }).bg(BG),
        ))),
        busy_rect,
    );

    let Some(ref snap) = app.snapshot else { return };
    let cpu = &snap["cpu"];
    let vals = cpu["per_core"].as_array().cloned().unwrap_or_default();
    let core_ids = cpu["core_ids"].as_array().cloned().unwrap_or_default();
    let indices = core_indices(app);

    let max_id = core_ids.iter().filter_map(|v| v.as_u64()).max().unwrap_or(0);
    let id_w = max_id.to_string().len().max(2);
    let width = chunks[1].width as usize;
    let cols = (width / (id_w + 14)).clamp(1, 6);
    let col_w = (width / cols).max(1);
    let bar_w = col_w.saturating_sub(id_w + 11).max(3);
    let grid_rows = (indices.len() + cols - 1) / cols.max(1);
    let spacious = chunks[1].height as usize >= grid_rows * 2;

    let mut lines: Vec<Line<'static>> = Vec::new();
    if indices.is_empty() {
        lines.push(Line::from(Span::styled(
            t(zh, "沒有符合條件的核心", "No matching cores"),
            Style::default().fg(MUTED),
        )));
    } else {
        for r in 0..grid_rows {
            let mut spans = Vec::new();
            for c in 0..cols {
                let pos = r + c * grid_rows;
                if pos >= indices.len() {
                    spans.push(Span::raw(" ".repeat(col_w)));
                    continue;
                }
                let idx = indices[pos];
                let val = vals.get(idx).and_then(|v| v.as_f64());
                let cid = core_ids.get(idx).and_then(|v| v.as_u64()).unwrap_or(idx as u64);
                let color = match val {
                    Some(v) if v >= 95.0 => RED,
                    Some(v) if v >= 80.0 => AMBER,
                    _ => CYAN,
                };
                let id_str = format!("{cid:0id_w$} ");
                let pct_str = format!(" {:>6}", fmt_num(val, "%", 1));
                let sep = if c + 1 < cols { " │ " } else { "" };
                let cell_len = id_str.len() + bar_w + pct_str.len() + str_width(sep);
                spans.push(Span::styled(id_str, Style::default().fg(MUTED)));
                spans.extend(meter_spans(val, bar_w, color));
                spans.push(Span::styled(pct_str, Style::default().fg(color)));
                if !sep.is_empty() {
                    spans.push(Span::styled(sep, Style::default().fg(DIVIDER)));
                }
                if cell_len < col_w {
                    spans.push(Span::raw(" ".repeat(col_w - cell_len)));
                }
            }
            lines.push(Line::from(spans));
            if spacious && r + 1 < grid_rows {
                let seg = format!("{}  ", "─".repeat(col_w.saturating_sub(2).max(1)));
                lines.push(Line::from(Span::styled(
                    seg.repeat(cols),
                    Style::default().fg(ROW_DIVIDER),
                )));
            }
        }
    }
    f.render_widget(Paragraph::new(lines).style(Style::default().bg(BG)), chunks[1]);

    // Footer divider + Load / user sys iowait
    let div = Line::from(Span::styled(
        "─".repeat(chunks[2].width as usize),
        Style::default().fg(DIVIDER),
    ));
    let load_str = cpu["load"]
        .as_array()
        .map(|a| {
            let parts: Vec<String> = a
                .iter()
                .filter_map(|v| v.as_f64().map(|x| format!("{x:.2}")))
                .collect();
            if parts.is_empty() {
                String::new()
            } else {
                format!("Load {}", parts.join("  "))
            }
        })
        .unwrap_or_default();
    let times = &cpu["times"];
    let right_str = format!(
        "user {}  sys {}  iowait {}",
        fmt_num(times["user"].as_f64(), "%", 1),
        fmt_num(times["system"].as_f64(), "%", 1),
        fmt_num(times["iowait"].as_f64(), "%", 1),
    );
    let foot = aligned_line(
        vec![Span::styled(load_str, Style::default().fg(TEXT))],
        vec![Span::styled(right_str, Style::default().fg(MUTED))],
        chunks[2].width as usize,
    );
    f.render_widget(Paragraph::new(vec![div, foot]).style(Style::default().bg(BG)), chunks[2]);
}

fn draw_overview_gpu(f: &mut Frame, app: &mut TuiApp, area: Rect, zh: bool) {
    let blk = panel_block("GPU".into(), CYAN, true);
    let inner = blk.inner(area);
    f.render_widget(blk, area);
    if inner.height < 3 || inner.width < 12 {
        return;
    }
    let pad = Rect::new(inner.x + 1, inner.y, inner.width.saturating_sub(2), inner.height);
    let Some(ref snap) = app.snapshot else { return };
    let devs = snap["gpu"]["devices"].as_array().cloned().unwrap_or_default();
    if devs.is_empty() {
        let st = snap["gpu"]["status"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| t(zh, "未偵測到 NVIDIA GPU", "No NVIDIA GPU detected"));
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(st.to_string(), Style::default().fg(MUTED)))),
            pad,
        );
        return;
    }

    let w = pad.width as usize;
    let mut lines: Vec<Line<'static>> = Vec::new();
    for g in &devs {
        let idx = g["index"].as_u64().unwrap_or(0);
        let name = clean_str(g["name"].as_str().unwrap_or("GPU"));
        lines.push(Line::from(vec![
            Span::styled(format!("GPU {idx}  "), Style::default().fg(CYAN).add_modifier(Modifier::BOLD)),
            Span::styled(name, Style::default().fg(TEXT).add_modifier(Modifier::BOLD)),
        ]));
        let key = g["uuid"]
            .as_str()
            .map(|s| s.to_string())
            .unwrap_or_else(|| idx.to_string());
        let hist: Vec<f64> = app
            .gpu_hists
            .get(&key)
            .map(|q| q.iter().copied().collect())
            .unwrap_or_default();
        let sy = pad.y + lines.len() as u16;
        let [l0, l1, l2] = render_digits_metric(
            g["utilization"].as_f64(),
            &hist,
            w,
            AMBER,
            Some((pad.x, sy, inner.x + inner.width, pad.y + pad.height)),
            &mut app.hits.sparkline_rows,
        );
        lines.push(l0);
        lines.push(l1);
        lines.push(l2);

        if g["unified_memory"].as_bool().unwrap_or(false) {
            lines.push(Line::from(Span::styled(
                t(zh, "共用系統 RAM", "Shared system RAM"),
                Style::default().fg(MUTED),
            )));
        } else {
            lines.push(Line::from(vec![
                Span::styled(t(zh, "顯存  ", "VRAM  "), Style::default().fg(MUTED)),
                Span::styled(
                    format!(
                        "{} / {}",
                        fmt_opt_size(g["memory_used"].as_u64()),
                        fmt_opt_size(g["memory_total"].as_u64())
                    ),
                    Style::default().fg(TEXT),
                ),
            ]));
            lines.push(Line::from(meter_spans(g["memory_percent"].as_f64(), w, AMBER)));
        }

        let core_clk = fmt_num(g["clock_graphics"].as_f64(), " MHz", 0);
        let mem_clk = fmt_num(g["clock_memory"].as_f64(), " MHz", 0);
        lines.push(Line::from(vec![
            Span::styled(t(zh, "核心 ", "Core "), Style::default().fg(MUTED)),
            Span::styled(core_clk, Style::default().fg(TEXT)),
            Span::styled(t(zh, "  顯存 ", "  VRAM "), Style::default().fg(MUTED)),
            Span::styled(mem_clk, Style::default().fg(TEXT)),
        ]));

        let cw = w.saturating_sub(4) / 3;
        lines.push(Line::from(vec![
            Span::styled(pad_right_w(t(zh, "溫度", "Temp"), cw), Style::default().fg(MUTED)),
            Span::raw("  "),
            Span::styled(pad_right_w(t(zh, "功率", "Power"), cw), Style::default().fg(MUTED)),
            Span::raw("  "),
            Span::styled(pad_right_w(t(zh, "風扇", "Fan"), cw), Style::default().fg(MUTED)),
        ]));
        lines.push(Line::from(vec![
            Span::styled(
                pad_right_w(&fmt_num(g["temperature"].as_f64(), "°C", 0), cw),
                Style::default().fg(TEXT).bg(SURFACE).add_modifier(Modifier::BOLD),
            ),
            Span::raw("  "),
            Span::styled(
                pad_right_w(&fmt_num(g["power"].as_f64(), " W", 0), cw),
                Style::default().fg(TEXT).bg(SURFACE).add_modifier(Modifier::BOLD),
            ),
            Span::raw("  "),
            Span::styled(
                pad_right_w(&fmt_num(g["fan"].as_f64(), "%", 0), cw),
                Style::default().fg(TEXT).bg(SURFACE).add_modifier(Modifier::BOLD),
            ),
        ]));

        if devs.len() > 1 {
            lines.push(Line::from(""));
            continue;
        }
        if devs.len() == 1 {
            lines.push(Line::from(Span::styled("─".repeat(w), Style::default().fg(DIVIDER))));
            let mut procs = g["processes"].as_array().cloned().unwrap_or_default();
            procs.sort_by(|a, b| {
                let ga = a["gpu_utilization"].as_f64().unwrap_or(-1.0);
                let gb = b["gpu_utilization"].as_f64().unwrap_or(-1.0);
                gb.partial_cmp(&ga)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| b["memory"].as_u64().unwrap_or(0).cmp(&a["memory"].as_u64().unwrap_or(0)))
                    .then_with(|| a["pid"].as_u64().unwrap_or(0).cmp(&b["pid"].as_u64().unwrap_or(0)))
            });
            if procs.is_empty() {
                lines.push(Line::from(Span::styled(
                    t(zh, "未取得 GPU 程序", "No GPU processes reported"),
                    Style::default().fg(MUTED),
                )));
            } else {
                let show_name = w >= 41;
                let nw = if show_name { w.saturating_sub(35).max(6) } else { 0 };
                let hdr_style = Style::default().fg(MUTED).add_modifier(Modifier::UNDERLINED);
                if show_name {
                    lines.push(Line::from(vec![
                        Span::styled(pad_right_w("PID", 7), hdr_style),
                        Span::raw("  "),
                        Span::styled(pad_right_w(t(zh, "程序", "Process"), nw), hdr_style),
                        Span::raw("  "),
                        Span::styled(pad_left_w("GPU%", 5), hdr_style),
                        Span::raw("  "),
                        Span::styled(pad_left_w("CPU%", 6), hdr_style),
                        Span::raw("  "),
                        Span::styled(pad_left_w(t(zh, "顯存", "VRAM"), 9), hdr_style),
                    ]));
                } else {
                    lines.push(Line::from(vec![
                        Span::styled(pad_right_w("PID", 7), hdr_style),
                        Span::raw("  "),
                        Span::styled(pad_left_w("GPU%", 4), hdr_style),
                        Span::raw("  "),
                        Span::styled(pad_left_w("CPU%", 6), hdr_style),
                        Span::raw("  "),
                        Span::styled(pad_left_w(t(zh, "顯存", "VRAM"), w.saturating_sub(23).max(8)), hdr_style),
                    ]));
                }
                let base_y = pad.y + lines.len() as u16;
                for (pi, p) in procs.iter().take(8).enumerate() {
                    let pid = p["pid"].as_u64().unwrap_or(0).to_string();
                    let pname = clean_str(p["name"].as_str().unwrap_or(""));
                    let gpct = fmt_num(
                        p["gpu_utilization"].as_f64().or_else(|| p["gpu_util"].as_f64()),
                        "",
                        0,
                    );
                    let cpct = fmt_num(p["cpu_percent"].as_f64(), "", 1);
                    let vram = fmt_opt_size(p["memory"].as_u64());
                    let link_st = Style::default().fg(TEXT).add_modifier(Modifier::UNDERLINED);
                    if show_name {
                        lines.push(Line::from(vec![
                            Span::styled(pad_right_w(&pid, 7), link_st),
                            Span::raw("  "),
                            Span::styled(pad_right_w(&pname, nw), link_st),
                            Span::raw("  "),
                            Span::styled(pad_left_w(&gpct, 5), Style::default().fg(AMBER)),
                            Span::raw("  "),
                            Span::styled(pad_left_w(&cpct, 6), Style::default().fg(CYAN)),
                            Span::raw("  "),
                            Span::styled(pad_left_w(&vram, 9), Style::default().fg(TEXT)),
                        ]));
                    } else {
                        let vw = w.saturating_sub(23).max(8);
                        lines.push(Line::from(vec![
                            Span::styled(pad_right_w(&pid, 7), link_st),
                            Span::raw("  "),
                            Span::styled(pad_left_w(&gpct, 4), Style::default().fg(AMBER)),
                            Span::raw("  "),
                            Span::styled(pad_left_w(&cpct, 6), Style::default().fg(CYAN)),
                            Span::raw("  "),
                            Span::styled(pad_left_w(&vram, vw), Style::default().fg(TEXT)),
                        ]));
                    }
                    let ry = base_y + pi as u16;
                    if ry < pad.y + pad.height {
                        app.hits.gpu_proc_rows.push((Rect::new(pad.x, ry, pad.width, 1), pi));
                    }
                }
            }
        }
        lines.push(Line::from(""));
    }

    f.render_widget(Paragraph::new(lines).style(Style::default().bg(BG)), pad);
}

fn draw_overview_processes(f: &mut Frame, app: &mut TuiApp, area: Rect, zh: bool) {
    let title = if app.tree_mode {
        t(zh, "程序樹", "Process tree")
    } else {
        t(zh, "程序", "Processes")
    };
    let blk = panel_block(title.into(), CYAN, true);
    let inner = blk.inner(area);
    f.render_widget(blk, area);
    if inner.height < 3 || inner.width < 20 {
        return;
    }

    let pad = Rect::new(inner.x + 1, inner.y, inner.width.saturating_sub(2), inner.height);
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(1), Constraint::Min(1)])
        .split(pad);

    let all_procs = app.visible_processes();
    let total_count = all_procs.len();
    let shown_count = total_count.min(100);
    let count_str = format!(" {shown_count} / {total_count} ");
    let count_w = str_width(&count_str) as u16;
    let search_w = chunks[0].width.saturating_sub(count_w + 1);
    let search_rect = Rect::new(chunks[0].x, chunks[0].y, search_w, 1);
    let count_rect = Rect::new(chunks[0].x + search_w + 1, chunks[0].y, count_w, 1);
    app.hits.search_box = Some(search_rect);

    let search_text = if app.search_mode {
        format!(" {}", format_with_cursor(&app.search_query, app.search_cursor))
    } else if !app.search_query.is_empty() {
        format!(" {}", app.search_query)
    } else {
        format!(" {}", t(zh, "搜尋程序 / PID / 使用者", "Search process / PID / user"))
    };
    let search_style = if app.search_mode {
        Style::default().fg(TEXT).bg(CURSOR_BG)
    } else if !app.search_query.is_empty() {
        Style::default().fg(CYAN).bg(SURFACE)
    } else {
        Style::default().fg(MUTED).bg(SURFACE)
    };
    f.render_widget(Paragraph::new(search_text).style(search_style), search_rect);
    f.render_widget(
        Paragraph::new(count_str).style(Style::default().fg(MUTED).bg(BG)),
        count_rect,
    );

    render_process_table(f, app, chunks[1], &all_procs[..shown_count], zh);
}

fn proc_state_label(st: &str, zh: bool) -> String {
    if !zh {
        return st.to_string();
    }
    match st {
        "running" | "R" => "執行中".into(),
        "sleeping" | "S" => "睡眠".into(),
        "disk-sleep" | "D" => "I/O 等待".into(),
        "stopped" | "T" => "已停止".into(),
        "zombie" | "Z" => "殭屍".into(),
        "idle" | "I" => "閒置".into(),
        other => other.to_string(),
    }
}

fn sort_suffix(app: &TuiApp, col: SortBy) -> &'static str {
    if app.sort_by == col {
        if app.sort_desc { " ↓" } else { " ↑" }
    } else {
        ""
    }
}

fn render_process_table(
    f: &mut Frame,
    app: &mut TuiApp,
    area: Rect,
    procs: &[Value],
    zh: bool,
) {
    let cpu_lbl = if app.tree_mode { "CPU Σ%" } else { "CPU%" };
    let mem_lbl = if app.tree_mode {
        "RAM Σ"
    } else {
        t(zh, "記憶體", "Memory")
    };
    let hdr_cells = vec![
        pad_right_w(&format!("PID{}", sort_suffix(app, SortBy::Pid)), 8),
        pad_right_w(t(zh, "使用者", "User"), 10),
        pad_left_w(&format!("{cpu_lbl}{}", sort_suffix(app, SortBy::Cpu)), 8),
        pad_left_w(&format!("{mem_lbl}{}", sort_suffix(app, SortBy::Memory)), 10),
        pad_right_w(t(zh, "狀態", "State"), 10),
        format!("{}{}", t(zh, "程序", "Command"), sort_suffix(app, SortBy::Name)),
    ];
    let col_keys: [&'static str; 6] = ["pid", "user", "cpu", "memory", "status", "command"];
    let col_widths = [8u16, 10, 8, 10, 10, area.width.saturating_sub(56).max(10)];

    // Register clickable header hitboxes
    let mut hx = area.x;
    for (k, &cw) in col_keys.iter().zip(col_widths.iter()) {
        app.hits.proc_headers.push((Rect::new(hx, area.y, cw, 1), k));
        hx = hx.saturating_add(cw + 2);
    }

    let header = Row::new(hdr_cells)
        .style(Style::default().bg(SURFACE).fg(MUTED).add_modifier(Modifier::BOLD))
        .height(1);

    let sel = app.proc_selected.min(procs.len().saturating_sub(1));
    let visible_rows = area.height.saturating_sub(1) as usize;
    let offset = if sel >= visible_rows && visible_rows > 0 {
        sel + 1 - visible_rows
    } else {
        0
    };

    let rows: Vec<Row> = procs
        .iter()
        .enumerate()
        .skip(offset)
        .take(visible_rows.max(1))
        .map(|(idx, p)| {
            let pid = p["pid"].as_u64().unwrap_or(0).to_string();
            let user = truncate_w(p["user"].as_str().unwrap_or("—"), 10);
            let cpu_v = if app.tree_mode {
                p["subtree_cpu"].as_f64().or_else(|| p["cpu"].as_f64())
            } else {
                p["cpu"].as_f64()
            };
            let mem_v = if app.tree_mode {
                p["subtree_memory"].as_u64().or_else(|| p["memory"].as_u64())
            } else {
                p["memory"].as_u64()
            };
            let state = proc_state_label(p["status"].as_str().unwrap_or(""), zh);
            let mut cmd = short_command(
                p["command"].as_str().unwrap_or(""),
                p["name"].as_str().unwrap_or(""),
            );
            if app.tree_mode {
                let depth = p["depth"].as_u64().unwrap_or(0).min(12) as usize;
                let prefix = if depth > 0 {
                    format!("{}└ ", "  ".repeat(depth))
                } else {
                    String::new()
                };
                cmd = format!("{prefix}{cmd}");
            }

            let row_y = area.y + 1 + (idx - offset) as u16;
            if row_y < area.y + area.height {
                app.hits.proc_rows.push((Rect::new(area.x, row_y, area.width, 1), idx));
            }

            let (bg, fg, is_sel) = if idx == sel {
                (CURSOR_BG, CURSOR_FG, true)
            } else if idx % 2 == 1 {
                (ODD_ROW, TEXT, false)
            } else {
                (BG, TEXT, false)
            };
            let mut st = Style::default().bg(bg).fg(fg);
            if is_sel {
                st = st.add_modifier(Modifier::BOLD);
            }
            Row::new(vec![
                Cell::from(pad_right_w(&pid, 8)),
                Cell::from(pad_right_w(&user, 10)),
                Cell::from(pad_left_w(&fmt_num(cpu_v, "", 1), 8)),
                Cell::from(pad_left_w(&fmt_opt_size(mem_v), 10)),
                Cell::from(pad_right_w(&state, 10)),
                Cell::from(cmd),
            ])
            .style(st)
        })
        .collect();

    let table = Table::new(
        rows,
        [
            Constraint::Length(8),
            Constraint::Length(10),
            Constraint::Length(8),
            Constraint::Length(10),
            Constraint::Length(10),
            Constraint::Min(10),
        ],
    )
    .header(header)
    .column_spacing(2)
    .style(Style::default().bg(BG).fg(TEXT));

    f.render_widget(table, area);
}

fn render_disk_throughput_lines(app: &TuiApp, width: usize, detail: bool, zh: bool) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    let (r_now, w_now) = app.disk_hist.back().copied().unwrap_or((None, None));
    let r_lbl = t(zh, "讀取", "Read");
    let w_lbl = t(zh, "寫入", "Write");
    let r_str = fmt_opt_rate(r_now);
    let w_str = fmt_opt_rate(w_now);
    let label_w = str_width(r_lbl).max(str_width(w_lbl));
    let rate_w = 12usize.max(str_width(&r_str)).max(str_width(&w_str));
    let prefix_w = label_w + 1 + rate_w;
    let plot_w = width.saturating_sub(prefix_w + 2).min(90);

    let take = app.disk_hist.len().min(plot_w);
    let samples: Vec<(Option<f64>, Option<f64>)> = app
        .disk_hist
        .iter()
        .skip(app.disk_hist.len().saturating_sub(take))
        .copied()
        .collect();
    let peak = samples
        .iter()
        .flat_map(|&(r, w)| [r, w])
        .flatten()
        .fold(0.0f64, f64::max);

    if detail {
        let left = vec![Span::styled(
            t(zh, "磁碟讀寫", "Disk throughput"),
            Style::default().fg(CYAN).add_modifier(Modifier::BOLD),
        )];
        let right = if peak > 0.0 {
            vec![Span::styled(
                format!("0–{}/s", format_size(peak)),
                Style::default().fg(MUTED),
            )]
        } else {
            vec![]
        };
        lines.push(aligned_line(left, right, (prefix_w + 2 + plot_w).min(width)));
    }

    for (idx, (lbl, rate, has_v, color)) in [
        (r_lbl, r_str, r_now.is_some(), CYAN),
        (w_lbl, w_str, w_now.is_some(), MINT),
    ]
    .into_iter()
    .enumerate()
    {
        let mut spans = vec![
            Span::styled(pad_right_w(lbl, label_w), Style::default().fg(color)),
            Span::raw(" "),
            Span::styled(
                pad_left_w(&rate, rate_w),
                if has_v {
                    Style::default().fg(color).add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(MUTED)
                },
            ),
        ];
        if plot_w > 0 && !samples.is_empty() {
            let mut blocks = String::with_capacity(plot_w * 3);
            for _ in 0..(plot_w - samples.len()) {
                blocks.push(' ');
            }
            for &(rv, wv) in &samples {
                let v = if idx == 0 { rv } else { wv };
                let ch = match v {
                    None => ' ',
                    Some(x) if x <= 0.0 => '·',
                    Some(x) => {
                        let lv = if peak > 0.0 {
                            ((x * 8.0 / peak).round() as usize).clamp(1, 8)
                        } else {
                            1
                        };
                        SPARK_BLOCKS[lv]
                    }
                };
                blocks.push(ch);
            }
            spans.push(Span::raw("  "));
            spans.push(Span::styled(blocks, Style::default().fg(color)));
        }
        lines.push(Line::from(spans));
    }
    lines
}

fn draw_overview_disks(f: &mut Frame, app: &mut TuiApp, area: Rect, zh: bool) {
    let blk = panel_block(t(zh, "磁碟", "Disks").into(), CYAN, true);
    let inner = blk.inner(area);
    f.render_widget(blk, area);
    if inner.height < 3 || inner.width < 12 {
        return;
    }
    let pad = Rect::new(inner.x + 1, inner.y, inner.width.saturating_sub(2), inner.height);
    let w = pad.width as usize;

    let mut lines = render_disk_throughput_lines(app, w, false, zh);
    let Some(ref snap) = app.snapshot else {
        f.render_widget(Paragraph::new(lines).style(Style::default().bg(BG)), pad);
        return;
    };

    let disks = snap["disks"].as_array().cloned().unwrap_or_default();
    let cap_w = 10usize;
    let pct_w = 6usize;
    let gap = 2usize;
    let col_w = cap_w + gap;
    let avail = w.saturating_sub(pct_w + gap);
    // Exact Python sysmon/app.py draw_filesystems column breakpoints
    let mode: usize = if avail >= 10 + 3 * col_w {
        3 // Used, Free, Total
    } else if avail >= 6 + col_w {
        1 // Free only
    } else {
        0 // Mount + Usage only
    };
    let mount_w = if mode == 3 {
        avail.saturating_sub(3 * col_w).clamp(6, 16)
    } else {
        avail.saturating_sub(mode * col_w).max(6)
    };
    let bar_w = avail.saturating_sub(mount_w + mode * col_w + 1);
    let hdr_style = Style::default().fg(MUTED).add_modifier(Modifier::UNDERLINED);

    let mut hdr = vec![Span::styled(
        pad_right_w(t(zh, "掛載點", "Mount"), mount_w),
        hdr_style,
    )];
    if mode == 3 {
        hdr.push(Span::raw("  "));
        hdr.push(Span::styled(pad_left_w(t(zh, "已用", "Used"), cap_w), hdr_style));
        hdr.push(Span::raw("  "));
        hdr.push(Span::styled(pad_left_w(t(zh, "剩餘", "Free"), cap_w), hdr_style));
        hdr.push(Span::raw("  "));
        hdr.push(Span::styled(pad_left_w(t(zh, "總計", "Total"), cap_w), hdr_style));
    } else if mode == 1 {
        hdr.push(Span::raw("  "));
        hdr.push(Span::styled(pad_left_w(t(zh, "剩餘", "Free"), cap_w), hdr_style));
    }
    lines.push(aligned_line(
        hdr,
        vec![Span::styled(pad_left_w(t(zh, "使用率", "Usage"), pct_w), hdr_style)],
        w,
    ));

    let base_y = pad.y + lines.len() as u16;
    for (i, d) in disks.iter().enumerate() {
        let mount = d["mount"]
            .as_str()
            .or_else(|| d["mountpoint"].as_str())
            .unwrap_or("/");
        let pct = d["percent"].as_f64();
        let mut left = vec![Span::styled(pad_right_w(mount, mount_w), Style::default().fg(TEXT))];
        if mode == 3 {
            left.push(Span::raw("  "));
            left.push(Span::styled(pad_left_w(&fmt_opt_size(d["used"].as_u64()), cap_w), Style::default().fg(TEXT)));
            left.push(Span::raw("  "));
            left.push(Span::styled(pad_left_w(&fmt_opt_size(d["free"].as_u64()), cap_w), Style::default().fg(TEXT)));
            left.push(Span::raw("  "));
            left.push(Span::styled(pad_left_w(&fmt_opt_size(d["total"].as_u64()), cap_w), Style::default().fg(TEXT)));
        } else if mode == 1 {
            left.push(Span::raw("  "));
            left.push(Span::styled(pad_left_w(&fmt_opt_size(d["free"].as_u64()), cap_w), Style::default().fg(TEXT)));
        }
        let mut right = Vec::new();
        if bar_w >= 4 {
            right.extend(meter_spans(pct, bar_w.min(12), MINT));
            right.push(Span::raw(" "));
        }
        right.push(Span::styled(
            pad_left_w(&fmt_num(pct, "%", 1), pct_w),
            Style::default().fg(MINT),
        ));
        lines.push(aligned_line(left, right, w));

        let ry = base_y + i as u16;
        if ry < pad.y + pad.height {
            app.hits
                .fs_rows
                .push((Rect::new(pad.x, ry, pad.width, 1), mount.to_string()));
        }
    }

    f.render_widget(Paragraph::new(lines).style(Style::default().bg(BG)), pad);
}

fn draw_cpu_page(f: &mut Frame, app: &mut TuiApp, area: Rect) {
    let zh = app.is_zh();
    let Some(ref snap) = app.snapshot else { return };
    let cpu = &snap["cpu"];
    let hw = &snap["hardware"];

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(4), // #cpu-detail-summary
            Constraint::Length(1), // #cpu-controls
            Constraint::Min(4),    // #cpu-detail-table
        ])
        .split(area);

    let model = clean_str(hw["cpu_model"].as_str().unwrap_or("CPU"));
    let phys = cpu["physical"]
        .as_u64()
        .map(|v| v.to_string())
        .unwrap_or_else(|| "—".into());
    let logi = cpu["logical"].as_u64().unwrap_or(0);
    let load_str = cpu["load"]
        .as_array()
        .map(|a| {
            let p: Vec<String> = a
                .iter()
                .filter_map(|v| v.as_f64().map(|x| format!("{x:.2}")))
                .collect();
            if p.is_empty() { String::new() } else { format!("Load {}", p.join(" / ")) }
        })
        .unwrap_or_default();

    let summary_lines = vec![
        Line::from(Span::styled(
            format!(" {model}"),
            Style::default().fg(CYAN).add_modifier(Modifier::BOLD),
        )),
        Line::from(Span::styled(
            format!(
                " {phys} {} / {logi} {}   {} {}   {} {}   {} {}",
                t(zh, "核心", "cores"),
                t(zh, "執行緒", "threads"),
                t(zh, "頻率", "Frequency"),
                fmt_num(cpu["frequency_mhz"].as_f64(), " MHz", 0),
                t(zh, "溫度", "Temp"),
                fmt_num(cpu["temperature"].as_f64(), "°C", 1),
                t(zh, "功率", "Power"),
                fmt_num(cpu["power_watts"].as_f64(), " W", 1),
            ),
            Style::default().fg(TEXT),
        )),
        Line::from(Span::styled(format!(" {load_str}"), Style::default().fg(MUTED))),
    ];
    f.render_widget(Paragraph::new(summary_lines).style(Style::default().bg(BG)), chunks[0]);

    // Controls
    let sort_lbl = if app.core_by_busy {
        t(zh, " 依使用率 ↓ ", " Usage ↓ ")
    } else {
        t(zh, " 依核心編號 ", " Core ID ")
    };
    let busy_lbl = format!(
        " {} {} ",
        if app.busy_only { "[✓]" } else { "[ ]" },
        t(zh, "僅顯示 >1%", "Busy >1%")
    );
    let sw = str_width(sort_lbl) as u16;
    let bw = str_width(&busy_lbl) as u16;
    let sort_rect = Rect::new(chunks[1].x + 1, chunks[1].y, sw, 1);
    let busy_rect = Rect::new(chunks[1].x + 2 + sw, chunks[1].y, bw, 1);
    app.hits.core_sort_btn = Some(sort_rect);
    app.hits.core_busy_chk = Some(busy_rect);
    f.render_widget(
        Paragraph::new(Span::styled(sort_lbl, Style::default().fg(TEXT).bg(BTN_BG))),
        sort_rect,
    );
    f.render_widget(
        Paragraph::new(Span::styled(
            busy_lbl,
            Style::default().fg(if app.busy_only { CYAN } else { MUTED }),
        )),
        busy_rect,
    );

    // Full per-core detail table
    let topo_map: std::collections::HashMap<u64, &Value> = hw["topology"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|item| item["cpu"].as_u64().map(|id| (id, item)))
                .collect()
        })
        .unwrap_or_default();
    let per_core = cpu["per_core"].as_array().cloned().unwrap_or_default();
    let per_times = cpu["per_core_times"].as_array().cloned().unwrap_or_default();
    let core_ids = cpu["core_ids"].as_array().cloned().unwrap_or_default();
    let indices = core_indices(app);

    let header = Row::new(vec![
        "CPU",
        "Core",
        "Socket",
        "NUMA",
        t(zh, "使用率%", "Busy%"),
        "user%",
        "sys%",
        "iowait%",
        "irq%",
        "soft%",
        "steal%",
        "idle%",
    ])
    .style(Style::default().bg(SURFACE).fg(MUTED).add_modifier(Modifier::BOLD));

    let sel = app.cpu_selected.min(indices.len().saturating_sub(1));
    let rows: Vec<Row> = indices
        .iter()
        .enumerate()
        .map(|(row_i, &idx)| {
            let cid = core_ids.get(idx).and_then(|v| v.as_u64()).unwrap_or(idx as u64);
            let topo = topo_map.get(&cid);
            let tval = per_times.get(idx);
            let dash = |k: &str| {
                topo.and_then(|m| m[k].as_u64())
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "—".into())
            };
            let tv = |k: &str| fmt_num(tval.and_then(|m| m[k].as_f64()), "", 1);
            let bg = if row_i == sel {
                CURSOR_BG
            } else if row_i % 2 == 1 {
                ODD_ROW
            } else {
                BG
            };
            let fg = if row_i == sel { CURSOR_FG } else { TEXT };
            Row::new(vec![
                cid.to_string(),
                dash("core"),
                dash("socket"),
                dash("node"),
                fmt_num(per_core.get(idx).and_then(|v| v.as_f64()), "", 1),
                tv("user"),
                tv("system"),
                tv("iowait"),
                tv("irq"),
                tv("softirq"),
                tv("steal"),
                tv("idle"),
            ])
            .style(Style::default().bg(bg).fg(fg))
        })
        .collect();

    let mut ts = TableState::default();
    ts.select(Some(sel));
    let table = Table::new(
        rows,
        [
            Constraint::Length(6),
            Constraint::Length(6),
            Constraint::Length(7),
            Constraint::Length(6),
            Constraint::Length(9),
            Constraint::Length(8),
            Constraint::Length(8),
            Constraint::Length(8),
            Constraint::Length(7),
            Constraint::Length(7),
            Constraint::Length(7),
            Constraint::Min(7),
        ],
    )
    .header(header)
    .style(Style::default().bg(BG).fg(TEXT));
    f.render_stateful_widget(table, chunks[2], &mut ts);
}

fn draw_processes_page(f: &mut Frame, app: &mut TuiApp, area: Rect) {
    let zh = app.is_zh();
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1), // #process-controls
            Constraint::Min(4),    // #process-table
            Constraint::Length(4), // #process-command-scroll
        ])
        .split(area);

    let procs = app.visible_processes();
    let count_str = format!(" {} {} ", procs.len(), t(zh, "個程序", "processes"));
    let cpu_btn = " CPU% ↓ ";
    let mem_btn = t(zh, " 記憶體 ↓ ", " Memory ↓ ");
    let cw = str_width(&count_str) as u16;
    let bw1 = str_width(cpu_btn) as u16;
    let bw2 = str_width(mem_btn) as u16;
    let sw = chunks[0].width.saturating_sub(bw1 + bw2 + cw + 4);

    let s_rect = Rect::new(chunks[0].x + 1, chunks[0].y, sw, 1);
    let c_btn_rect = Rect::new(s_rect.x + sw + 1, chunks[0].y, bw1, 1);
    let m_btn_rect = Rect::new(c_btn_rect.x + bw1 + 1, chunks[0].y, bw2, 1);
    let cnt_rect = Rect::new(m_btn_rect.x + bw2 + 1, chunks[0].y, cw, 1);
    app.hits.search_box = Some(s_rect);
    app.hits.sort_cpu_btn = Some(c_btn_rect);
    app.hits.sort_mem_btn = Some(m_btn_rect);

    let s_txt = if app.search_mode {
        format!(" {}", format_with_cursor(&app.search_query, app.search_cursor))
    } else if !app.search_query.is_empty() {
        format!(" {}", app.search_query)
    } else {
        format!(" {}", t(zh, "搜尋程序 / PID / 使用者", "Search process / PID / user"))
    };
    f.render_widget(
        Paragraph::new(s_txt).style(if app.search_mode {
            Style::default().fg(TEXT).bg(CURSOR_BG)
        } else {
            Style::default().fg(MUTED).bg(SURFACE)
        }),
        s_rect,
    );
    f.render_widget(
        Paragraph::new(cpu_btn).style(Style::default().fg(TEXT).bg(if app.sort_by == SortBy::Cpu {
            CURSOR_BG
        } else {
            BTN_BG
        })),
        c_btn_rect,
    );
    f.render_widget(
        Paragraph::new(mem_btn).style(Style::default().fg(TEXT).bg(if app.sort_by == SortBy::Memory {
            CURSOR_BG
        } else {
            BTN_BG
        })),
        m_btn_rect,
    );
    f.render_widget(
        Paragraph::new(count_str).style(Style::default().fg(MUTED).bg(BG)),
        cnt_rect,
    );

    render_process_table(f, app, chunks[1], &procs, zh);

    // Bottom 4-line full command box (#process-command-scroll)
    let cmd_blk = Block::default()
        .borders(Borders::TOP)
        .border_style(Style::default().fg(DIVIDER))
        .style(Style::default().bg(BG).fg(TEXT));
    let cmd_text = if let Some(p) = procs.get(app.proc_selected.min(procs.len().saturating_sub(1))) {
        let pid = p["pid"].as_u64().unwrap_or(0);
        let thr = p["threads"]
            .as_u64()
            .map(|v| v.to_string())
            .unwrap_or_else(|| "—".into());
        let full = clean_str(
            p["command"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| p["name"].as_str().unwrap_or("")),
        );
        format!(" PID {pid}  ·  {thr} {}\n {full}", t(zh, "執行緒", "threads"))
    } else if !app.search_query.trim().is_empty() {
        format!(" {}", t(zh, "找不到符合條件的程序", "No matching processes"))
    } else {
        String::new()
    };
    f.render_widget(
        Paragraph::new(cmd_text).block(cmd_blk).wrap(Wrap { trim: false }),
        chunks[2],
    );
}

fn draw_gpu_page(f: &mut Frame, app: &mut TuiApp, area: Rect) {
    let zh = app.is_zh();
    let blk = panel_block("GPU".into(), CYAN, true);
    let inner = blk.inner(area);
    f.render_widget(blk, area);
    if inner.height < 6 {
        return;
    }

    let gp_rows = app.gpu_process_rows();
    let procs_supported = app
        .snapshot
        .as_ref()
        .and_then(|s| s["gpu"]["devices"].as_array())
        .map(|devs| devs.iter().any(|g| g["processes_supported"].as_bool().unwrap_or(true)))
        .unwrap_or(true);
    let stats_h = if procs_supported {
        (inner.height / 2).max(8)
    } else {
        inner.height
    };
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints(if procs_supported {
            vec![
                Constraint::Length(stats_h),
                Constraint::Min(4),
                Constraint::Length(4),
            ]
        } else {
            vec![
                Constraint::Min(4),
                Constraint::Length(0),
                Constraint::Length(0),
            ]
        })
        .split(inner);

    let pad_top = Rect::new(chunks[0].x + 1, chunks[0].y, chunks[0].width.saturating_sub(2), chunks[0].height);
    if let Some(ref snap) = app.snapshot {
        let devs = snap["gpu"]["devices"].as_array().cloned().unwrap_or_default();
        let w = pad_top.width as usize;
        let mut lines = Vec::new();
        if devs.is_empty() {
            lines.push(Line::from(Span::styled(
                t(zh, "未偵測到 NVIDIA GPU", "No NVIDIA GPU detected"),
                Style::default().fg(MUTED),
            )));
        } else {
            for g in &devs {
                let idx = g["index"].as_u64().unwrap_or(0);
                let name = clean_str(g["name"].as_str().unwrap_or("GPU"));
                lines.push(Line::from(vec![
                    Span::styled(format!("GPU {idx}  "), Style::default().fg(CYAN).add_modifier(Modifier::BOLD)),
                    Span::styled(name, Style::default().fg(TEXT).add_modifier(Modifier::BOLD)),
                ]));
                let key = g["uuid"]
                    .as_str()
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| idx.to_string());
                let hist: Vec<f64> = app
                    .gpu_hists
                    .get(&key)
                    .map(|q| q.iter().copied().collect())
                    .unwrap_or_default();
                let sy = pad_top.y + lines.len() as u16;
                let [l0, l1, l2] = render_digits_metric(
                    g["utilization"].as_f64(),
                    &hist,
                    w,
                    AMBER,
                    Some((pad_top.x, sy, inner.x + inner.width, pad_top.y + pad_top.height)),
                    &mut app.hits.sparkline_rows,
                );
                lines.push(l0);
                lines.push(l1);
                lines.push(l2);
                lines.push(Line::from(vec![
                    Span::styled(t(zh, "核心 ", "Core "), Style::default().fg(MUTED)),
                    Span::styled(fmt_num(g["clock_graphics"].as_f64(), " MHz", 0), Style::default().fg(TEXT)),
                    Span::styled(t(zh, "  顯存 ", "  VRAM "), Style::default().fg(MUTED)),
                    Span::styled(fmt_num(g["clock_memory"].as_f64(), " MHz", 0), Style::default().fg(TEXT)),
                ]));
                lines.push(Line::from(vec![
                    Span::styled(pad_right_w("GPU%", 8), Style::default().fg(MUTED)),
                    Span::styled(pad_right_w(t(zh, "顯存", "VRAM"), 24), Style::default().fg(MUTED)),
                    Span::styled(pad_right_w(t(zh, "溫度", "Temp"), 8), Style::default().fg(MUTED)),
                    Span::styled(pad_right_w(t(zh, "功率", "Power"), 11), Style::default().fg(MUTED)),
                    Span::styled(pad_right_w(t(zh, "風扇", "Fan"), 8), Style::default().fg(MUTED)),
                    Span::styled(t(zh, "功率上限", "Power limit"), Style::default().fg(MUTED)),
                ]));
                let vram_s = format!(
                    "{} / {}",
                    fmt_opt_size(g["memory_used"].as_u64()),
                    fmt_opt_size(g["memory_total"].as_u64())
                );
                lines.push(Line::from(vec![
                    Span::styled(pad_right_w(&fmt_num(g["utilization"].as_f64(), "%", 0), 8), Style::default().fg(AMBER)),
                    Span::styled(pad_right_w(&vram_s, 24), Style::default().fg(TEXT)),
                    Span::styled(pad_right_w(&fmt_num(g["temperature"].as_f64(), "°C", 0), 8), Style::default().fg(TEXT)),
                    Span::styled(pad_right_w(&fmt_num(g["power"].as_f64(), " W", 0), 11), Style::default().fg(TEXT)),
                    Span::styled(pad_right_w(&fmt_num(g["fan"].as_f64(), "%", 0), 8), Style::default().fg(TEXT)),
                    Span::styled(fmt_num(g["power_limit"].as_f64(), " W", 0), Style::default().fg(TEXT)),
                ]));
                lines.push(Line::from(""));
            }
        }
        f.render_widget(Paragraph::new(lines).style(Style::default().bg(BG)), pad_top);
    }

    if !procs_supported {
        return;
    }

    // GPU processes table
    let header = Row::new(vec![
        "PID".to_string(),
        t(zh, "使用者", "User").to_string(),
        t(zh, "卡號", "Dev").to_string(),
        t(zh, "類型", "Type").to_string(),
        pad_left_w("GPU%", 6),
        pad_left_w(t(zh, "顯存", "GPU memory"), 12),
        pad_left_w("CPU%", 7),
        pad_left_w(t(zh, "主記憶體", "Host memory"), 11),
        t(zh, "指令", "Command").to_string(),
    ])
    .style(Style::default().bg(SURFACE).fg(MUTED).add_modifier(Modifier::BOLD));

    let sel = app.gpu_proc_selected.min(gp_rows.len().saturating_sub(1));
    let visible_rows = chunks[1].height.saturating_sub(1) as usize;
    let offset = if sel >= visible_rows && visible_rows > 0 { sel + 1 - visible_rows } else { 0 };
    let rows: Vec<Row> = gp_rows
        .iter()
        .enumerate()
        .skip(offset)
        .take(visible_rows.max(1))
        .map(|(i, (dev, p))| {
            let bg = if i == sel {
                CURSOR_BG
            } else if i % 2 == 1 {
                ODD_ROW
            } else {
                BG
            };
            let fg = if i == sel { CURSOR_FG } else { TEXT };
            let kind = match p["type"].as_str().unwrap_or("") {
                "C" => t(zh, "運算", "Compute"),
                "G" => t(zh, "圖形", "Graphics"),
                "C+G" => t(zh, "運算/圖形", "C+G"),
                other => other,
            };
            let cmd = clean_str(
                p["command"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| p["name"].as_str().unwrap_or("—")),
            );
            let ry = chunks[1].y + 1 + (i - offset) as u16;
            if ry < chunks[1].y + chunks[1].height {
                app.hits
                    .gpu_proc_rows
                    .push((Rect::new(chunks[1].x, ry, chunks[1].width, 1), i));
            }
            Row::new(vec![
                p["pid"].as_u64().unwrap_or(0).to_string(),
                p["user"].as_str().unwrap_or("—").to_string(),
                dev.to_string(),
                kind.to_string(),
                pad_left_w(&fmt_num(p["gpu_utilization"].as_f64(), "", 0), 6),
                pad_left_w(&fmt_opt_size(p["memory"].as_u64()), 12),
                pad_left_w(&fmt_num(p["cpu"].as_f64().or_else(|| p["cpu_percent"].as_f64()), "", 1), 7),
                pad_left_w(&fmt_opt_size(p["host_memory"].as_u64()), 11),
                cmd,
            ])
            .style(Style::default().bg(bg).fg(fg))
        })
        .collect();

    let table = Table::new(
        rows,
        [
            Constraint::Length(8),
            Constraint::Length(10),
            Constraint::Length(5),
            Constraint::Length(9),
            Constraint::Length(6),
            Constraint::Length(12),
            Constraint::Length(7),
            Constraint::Length(11),
            Constraint::Min(10),
        ],
    )
    .header(header)
    .style(Style::default().bg(BG).fg(TEXT));
    f.render_widget(table, chunks[1]);

    // Bottom GPU command box
    let cmd_blk = Block::default()
        .borders(Borders::TOP)
        .border_style(Style::default().fg(DIVIDER))
        .style(Style::default().bg(BG).fg(TEXT));
    let cmd_text = if let Some((dev, p)) = gp_rows.get(sel) {
        let pid = p["pid"].as_u64().unwrap_or(0);
        let cmd = clean_str(
            p["command"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| p["name"].as_str().unwrap_or("—")),
        );
        format!(" GPU {dev}  ·  PID {pid}\n {cmd}")
    } else {
        format!(" {}", t(zh, "未取得 GPU 程序", "No GPU processes reported"))
    };
    f.render_widget(
        Paragraph::new(cmd_text).block(cmd_blk).wrap(Wrap { trim: false }),
        chunks[2],
    );
}

fn draw_storage_page(f: &mut Frame, app: &mut TuiApp, area: Rect) {
    let zh = app.is_zh();
    let pad = Rect::new(area.x + 1, area.y, area.width.saturating_sub(2), area.height);
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3), // Disk throughput
            Constraint::Length(1), // Filesystems label
            Constraint::Min(5),    // Filesystems table
            Constraint::Length(1), // Disk I/O label
            Constraint::Length(6), // Disk I/O table
            Constraint::Length(1), // Network label
            Constraint::Length(6), // Network table
        ])
        .split(pad);

    let tp_lines = render_disk_throughput_lines(app, pad.width as usize, true, zh);
    f.render_widget(Paragraph::new(tp_lines).style(Style::default().bg(BG)), chunks[0]);

    let Some(ref snap) = app.snapshot else { return };

    // 1. Filesystems
    f.render_widget(
        Paragraph::new(Span::styled(
            t(zh, "磁碟容量（Enter 或點擊開啟目錄掃描）", "Disk capacity (Enter or click to scan)"),
            Style::default().fg(CYAN).add_modifier(Modifier::BOLD),
        )),
        chunks[1],
    );
    let disks = snap["disks"].as_array().cloned().unwrap_or_default();
    let sel = app.disk_selected.min(disks.len().saturating_sub(1));
    let fs_rows: Vec<Row> = disks
        .iter()
        .enumerate()
        .map(|(i, d)| {
            let mount = d["mount"]
                .as_str()
                .or_else(|| d["mountpoint"].as_str())
                .unwrap_or("/");
            let ry = chunks[2].y + 1 + i as u16;
            if ry < chunks[2].y + chunks[2].height {
                app.hits
                    .storage_fs_rows
                    .push((Rect::new(chunks[2].x, ry, chunks[2].width, 1), mount.to_string()));
            }
            let bg = if i == sel {
                CURSOR_BG
            } else if i % 2 == 1 {
                ODD_ROW
            } else {
                BG
            };
            let fg = if i == sel { CURSOR_FG } else { TEXT };
            Row::new(vec![
                mount.to_string(),
                d["device"].as_str().unwrap_or("—").to_string(),
                d["fstype"].as_str().unwrap_or("—").to_string(),
                fmt_opt_size(d["used"].as_u64()),
                fmt_opt_size(d["free"].as_u64()),
                fmt_opt_size(d["total"].as_u64()),
                fmt_num(d["percent"].as_f64(), "%", 1),
            ])
            .style(Style::default().bg(bg).fg(fg))
        })
        .collect();
    let fs_table = Table::new(
        fs_rows,
        [
            Constraint::Length(18),
            Constraint::Length(18),
            Constraint::Length(8),
            Constraint::Length(11),
            Constraint::Length(11),
            Constraint::Length(11),
            Constraint::Min(8),
        ],
    )
    .header(
        Row::new(vec![
            t(zh, "掛載點", "Mount"),
            t(zh, "裝置", "Device"),
            t(zh, "格式", "Type"),
            t(zh, "已用", "Used"),
            t(zh, "剩餘", "Free"),
            t(zh, "總計", "Total"),
            t(zh, "使用率%", "Used%"),
        ])
        .style(Style::default().bg(SURFACE).fg(MUTED).add_modifier(Modifier::BOLD)),
    )
    .style(Style::default().bg(BG).fg(TEXT));
    f.render_widget(fs_table, chunks[2]);

    // 2. Disk I/O
    f.render_widget(
        Paragraph::new(Span::styled(
            t(zh, "磁碟 I/O", "Disk I/O"),
            Style::default().fg(CYAN).add_modifier(Modifier::BOLD),
        )),
        chunks[3],
    );
    let io_rows: Vec<Row> = snap["disk_io"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .iter()
        .enumerate()
        .map(|(i, d)| {
            Row::new(vec![
                d["name"].as_str().unwrap_or("—").to_string(),
                fmt_opt_rate(d["read_bps"].as_f64()),
                fmt_opt_rate(d["write_bps"].as_f64()),
                fmt_num(d["read_iops"].as_f64(), "", 1),
                fmt_num(d["write_iops"].as_f64(), "", 1),
                fmt_num(d["busy_percent"].as_f64(), "%", 1),
            ])
            .style(Style::default().bg(if i % 2 == 1 { ODD_ROW } else { BG }).fg(TEXT))
        })
        .collect();
    let io_table = Table::new(
        io_rows,
        [
            Constraint::Length(14),
            Constraint::Length(13),
            Constraint::Length(13),
            Constraint::Length(10),
            Constraint::Length(10),
            Constraint::Min(8),
        ],
    )
    .header(
        Row::new(vec![
            t(zh, "裝置", "Device"),
            t(zh, "讀取/s", "Read/s"),
            t(zh, "寫入/s", "Write/s"),
            t(zh, "讀 IOPS", "Read IOPS"),
            t(zh, "寫 IOPS", "Write IOPS"),
            t(zh, "忙碌%", "Busy%"),
        ])
        .style(Style::default().bg(SURFACE).fg(MUTED).add_modifier(Modifier::BOLD)),
    )
    .style(Style::default().bg(BG).fg(TEXT));
    f.render_widget(io_table, chunks[4]);

    // 3. Network interfaces
    f.render_widget(
        Paragraph::new(Span::styled(
            t(zh, "網路介面", "Network interfaces"),
            Style::default().fg(CYAN).add_modifier(Modifier::BOLD),
        )),
        chunks[5],
    );
    let net_rows: Vec<Row> = snap["network"]["interfaces"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .iter()
        .enumerate()
        .map(|(i, n)| {
            let up = n["is_up"].as_bool().unwrap_or(false);
            let addrs = n["addresses"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .unwrap_or_default();
            Row::new(vec![
                n["name"].as_str().unwrap_or("—").to_string(),
                if up { t(zh, "連線", "Up") } else { t(zh, "未連線", "Down") }.to_string(),
                fmt_opt_rate(n["recv_bps"].as_f64()),
                fmt_opt_rate(n["send_bps"].as_f64()),
                fmt_opt_size(n["bytes_recv"].as_u64()),
                fmt_opt_size(n["bytes_sent"].as_u64()),
                addrs,
            ])
            .style(Style::default().bg(if i % 2 == 1 { ODD_ROW } else { BG }).fg(TEXT))
        })
        .collect();
    let net_table = Table::new(
        net_rows,
        [
            Constraint::Length(14),
            Constraint::Length(8),
            Constraint::Length(12),
            Constraint::Length(12),
            Constraint::Length(11),
            Constraint::Length(11),
            Constraint::Min(14),
        ],
    )
    .header(
        Row::new(vec![
            t(zh, "介面", "Interface"),
            t(zh, "狀態", "State"),
            t(zh, "接收/s", "Receive/s"),
            t(zh, "傳送/s", "Send/s"),
            t(zh, "累計接收", "Received"),
            t(zh, "累計傳送", "Sent"),
            t(zh, "位址", "Address"),
        ])
        .style(Style::default().bg(SURFACE).fg(MUTED).add_modifier(Modifier::BOLD)),
    )
    .style(Style::default().bg(BG).fg(TEXT));
    f.render_widget(net_table, chunks[6]);
}

fn draw_hardware_page(f: &mut Frame, app: &mut TuiApp, area: Rect) {
    let zh = app.is_zh();
    let Some(ref snap) = app.snapshot else { return };
    let hw = &snap["hardware"];
    let mem = &snap["memory"];
    let swap = &mem["swap"];
    let speeds: Vec<u32> = mem["speeds_mts"]
        .as_array()
        .map(|a| a.iter().filter_map(|v| v.as_u64().map(|x| x as u32)).collect())
        .unwrap_or_default();

    let hstr = |k: &str| {
        if let Some(s) = hw[k].as_str() {
            if !s.is_empty() {
                return clean_str(s);
            }
        } else if let Some(n) = hw[k].as_u64() {
            return n.to_string();
        }
        "—".to_string()
    };

    let items: Vec<(&str, String)> = vec![
        (t(zh, "作業系統", "Operating system"), hstr("os")),
        ("Kernel", hstr("kernel")),
        (t(zh, "架構", "Architecture"), hstr("architecture")),
        ("CPU", hstr("cpu_model")),
        (t(zh, "Socket 數", "Sockets"), hstr("sockets")),
        (t(zh, "每 Socket 核心", "Cores per socket"), hstr("cores_per_socket")),
        (t(zh, "每核心執行緒", "Threads per core"), hstr("threads_per_core")),
        (t(zh, "虛擬化", "Virtualization"), hstr("virtualization")),
        ("L1d Cache", hstr("cache_l1d")),
        ("L1i Cache", hstr("cache_l1i")),
        ("L2 Cache", hstr("cache_l2")),
        ("L3 Cache", hstr("cache_l3")),
        (t(zh, "NVIDIA 驅動", "NVIDIA driver"), hstr("driver_version")),
        (t(zh, "實體記憶體", "Total memory"), fmt_opt_size(mem["total"].as_u64())),
        (t(zh, "記憶體速率", "RAM speed"), memory_speed(&speeds)),
        (
            t(zh, "已用記憶體", "Used memory"),
            format!(
                "{} ({})",
                fmt_opt_size(mem["used"].as_u64()),
                fmt_num(mem["percent"].as_f64(), "%", 1)
            ),
        ),
        (t(zh, "空閒記憶體", "Free memory"), fmt_opt_size(mem["free"].as_u64())),
        (t(zh, "可用記憶體", "Available memory"), fmt_opt_size(mem["available"].as_u64())),
        (t(zh, "記憶體 Cache", "Memory cache"), fmt_opt_size(mem["cached"].as_u64())),
        (
            t(zh, "Swap 已用 / 總計", "Swap used / total"),
            format!(
                "{} / {} ({})",
                fmt_opt_size(swap["used"].as_u64()),
                fmt_opt_size(swap["total"].as_u64()),
                fmt_num(swap["percent"].as_f64(), "%", 1)
            ),
        ),
        ("Buffers", fmt_opt_size(mem["buffers"].as_u64())),
        ("Shared", fmt_opt_size(mem["shared"].as_u64())),
    ];

    let pad = Rect::new(area.x + 2, area.y + 1, area.width.saturating_sub(4), area.height.saturating_sub(1));
    let rows: Vec<Row> = items
        .into_iter()
        .skip(app.hardware_scroll)
        .enumerate()
        .map(|(i, (k, v))| {
            Row::new(vec![k.to_string(), v])
                .style(Style::default().bg(if i % 2 == 1 { ODD_ROW } else { BG }).fg(TEXT))
        })
        .collect();

    let table = Table::new(rows, [Constraint::Length(24), Constraint::Min(20)])
        .header(
            Row::new(vec![t(zh, "項目", "Item"), t(zh, "資訊", "Details")])
                .style(Style::default().bg(SURFACE).fg(MUTED).add_modifier(Modifier::BOLD)),
        )
        .style(Style::default().bg(BG).fg(TEXT));
    f.render_widget(table, pad);
}

fn display_width(s: &str) -> u16 {
    s.chars()
        .map(|c| {
            let u = c as u32;
            if (0x1100..=0x115F).contains(&u)
                || (0x2E80..=0xA4CF).contains(&u)
                || (0xAC00..=0xD7A3).contains(&u)
                || (0xF900..=0xFAFF).contains(&u)
                || (0xFE10..=0xFE19).contains(&u)
                || (0xFE30..=0xFE6F).contains(&u)
                || (0xFF00..=0xFF60).contains(&u)
                || (0xFFE0..=0xFFE6).contains(&u)
            {
                2
            } else {
                1
            }
        })
        .sum()
}

fn draw_footer(f: &mut Frame, app: &mut TuiApp, area: Rect) {
    let zh = app.is_zh();
    let mut items: Vec<(&str, &str, &'static str)> = Vec::new();
    match app.page {
        Page::Overview | Page::Processes => {
            items.push(("Enter", if zh { "完整指令" } else { "Full command" }, "cmd"));
            items.push(("K", if zh { "強制結束" } else { "Kill" }, "kill"));
        }
        Page::Gpu => {
            items.push(("Enter", if zh { "完整指令" } else { "Full command" }, "cmd"));
        }
        _ => {}
    }
    items.extend_from_slice(&[
        ("q", if zh { "離開" } else { "Quit" }, "quit"),
        ("space", if zh { "暫停/恢復" } else { "Pause/Resume" }, "pause"),
        ("/", if zh { "搜尋" } else { "Search" }, "search"),
        ("l", if zh { "English" } else { "繁體中文" }, "lang"),
        ("f2", if zh { "工具" } else { "Tools" }, "tools"),
        ("h", if zh { "歷史" } else { "History" }, "history"),
        ("a", if zh { "警報" } else { "Alerts" }, "alerts"),
        ("d", if zh { "診斷" } else { "Details" }, "details"),
    ]);

    f.render_widget(
        Paragraph::new("").style(Style::default().bg(SURFACE).fg(TEXT)),
        area,
    );
    let mut x = area.x + 1;
    for (k, desc, action_id) in items {
        let key_str = format!(" {k}");
        let desc_str = format!(" {desc} ");
        let item_w = display_width(&key_str) + display_width(&desc_str);
        if x >= area.x + area.width {
            break;
        }
        let avail = (area.x + area.width).saturating_sub(x);
        let w = item_w.min(avail);
        let rect = Rect::new(x, area.y, w, 1);
        let line = Line::from(vec![
            Span::styled(
                key_str,
                Style::default().fg(CYAN).bg(BTN_BG).add_modifier(Modifier::BOLD),
            ),
            Span::styled(desc_str, Style::default().fg(TEXT).bg(SURFACE)),
        ]);
        f.render_widget(Paragraph::new(line), rect);
        app.hits.footer_buttons.push((rect, action_id));
        x = x.saturating_add(item_w);
    }
}
