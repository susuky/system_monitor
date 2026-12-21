//! Centered modal popups for all interactive tools & dialogs.

use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Wrap};
use ratatui::Frame;

use crate::formatting::{number, size};
use crate::tui::i18n::{
    clean_cell, fmt_time_short, sparkline, t, AMBER, BG_PANEL, CYAN, MINT, MUTED, RED,
};
use crate::tui::state::{Modal, TuiApp};

fn centered_rect(pct_x: u16, pct_y: u16, r: Rect) -> Rect {
    let vert = Layout::default()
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
        .split(vert[1])[1]
}

fn modal_block<'a>(title: impl Into<String>) -> Block<'a> {
    Block::default()
        .title(Span::styled(
            format!(" {} ", title.into()),
            Style::default().fg(CYAN).add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(CYAN))
        .style(Style::default().bg(BG_PANEL))
}

pub fn draw_modal(f: &mut Frame, app: &TuiApp, area: Rect) {
    let lang = &app.settings.language;
    match &app.modal {
        Modal::None => {}
        Modal::ProcessInspect { pid, info, status, .. } => {
            let popup = centered_rect(76, 72, area);
            f.render_widget(Clear, popup);
            let mut lines = vec![
                Line::from(vec![
                    Span::styled(format!("PID {pid}  "), Style::default().fg(CYAN).add_modifier(Modifier::BOLD)),
                    Span::styled(info["name"].as_str().unwrap_or("?"), Style::default().fg(MINT)),
                    Span::styled(format!("  user={}", info["user"].as_str().unwrap_or("?")), Style::default().fg(MUTED)),
                ]),
                Line::from(Span::styled(format!("Status: {}  Threads: {}  Nice: {}",
                    info["status"].as_str().unwrap_or("?"),
                    info["threads"].as_u64().unwrap_or(0),
                    info["nice"].as_i64().map(|n| n.to_string()).unwrap_or_else(|| "—".into())), Style::default().fg(MUTED))),
                Line::from(Span::styled(format!("CPU: {}  RSS: {}  Swap: {}",
                    number(info["cpu"].as_f64(), "%", 1),
                    size(info["memory"].as_f64()),
                    size(info["swap"].as_f64())), Style::default().fg(MINT))),
                Line::from(Span::styled(format!("Exe: {}", info["exe"].as_str().unwrap_or("—")), Style::default().fg(MUTED))),
                Line::from(Span::styled(format!("Cwd: {}", info["cwd"].as_str().unwrap_or("—")), Style::default().fg(MUTED))),
                Line::from(Span::styled(format!("Cmd: {}", info["command"].as_str().unwrap_or("—")), Style::default().fg(CYAN))),
                Line::from(Span::styled(format!("Open files: {}  Connections: {}",
                    info["open_files_count"].as_u64().unwrap_or(0),
                    info["connections_count"].as_u64().unwrap_or(0)), Style::default().fg(MUTED))),
                Line::from(""),
                Line::from(Span::styled(
                    t(lang, "[s] 暫停  [r] 恢復  [t] 結束(TERM)  [k] 強制(KILL)  [+/-] 調整 Nice  [Esc] 關閉",
                        "[s] Suspend  [r] Resume  [t] Terminate  [k] Kill  [+/-] Renice  [Esc] Close"),
                    Style::default().fg(AMBER),
                )),
            ];
            if !status.is_empty() {
                lines.push(Line::from(Span::styled(status.as_str(), Style::default().fg(MINT).add_modifier(Modifier::BOLD))));
            }
            f.render_widget(
                Paragraph::new(lines).wrap(Wrap { trim: false }).block(modal_block(t(lang, "程序詳情與控制", "Process Details & Control"))),
                popup,
            );
        }
        Modal::KillConfirm { pid, name, force, .. } => {
            let popup = centered_rect(54, 28, area);
            f.render_widget(Clear, popup);
            let sig = if *force { "SIGKILL" } else { "SIGTERM" };
            let lines = vec![
                Line::from(Span::styled(
                    format!("{} PID {pid} ({name}) [{sig}]?", t(lang, "確定要終止程序", "Terminate process")),
                    Style::default().fg(RED).add_modifier(Modifier::BOLD),
                )),
                Line::from(""),
                Line::from(Span::styled(
                    t(lang, "[y / Enter] 確認    [n / Esc] 取消", "[y / Enter] Confirm    [n / Esc] Cancel"),
                    Style::default().fg(AMBER),
                )),
            ];
            f.render_widget(Paragraph::new(lines).block(modal_block(t(lang, "確認終止", "Confirm Kill"))), popup);
        }
        Modal::DiskUsage(d) => {
            let popup = centered_rect(80, 78, area);
            f.render_widget(Clear, popup);
            let mut lines = vec![Line::from(Span::styled(
                format!("{}  (Enter: {} | Backspace: {} | Esc: {})",
                    d.current.display(), t(lang, "進入目錄", "Open"), t(lang, "上一層", "Parent"), t(lang, "關閉", "Close")),
                Style::default().fg(AMBER),
            ))];
            if d.scanning {
                lines.push(Line::from(Span::styled(t(lang, "掃描磁碟空間中...", "Scanning disk usage..."), Style::default().fg(CYAN))));
            } else if let Some(ref e) = d.error {
                lines.push(Line::from(Span::styled(e.as_str(), Style::default().fg(RED))));
            } else {
                let total_sz: u64 = d.entries.iter().filter_map(|e| e.size).sum::<u64>().max(1);
                for (idx, ent) in d.entries.iter().take(24).enumerate() {
                    let kind = if ent.directory { "📁" } else { "📄" };
                    let name = ent.path.file_name().and_then(|n| n.to_str()).unwrap_or("?");
                    let sz = ent.size.map(|v| v as f64);
                    let pct = ent.size.map(|v| (v as f64 / total_sz as f64) * 100.0).unwrap_or(0.0);
                    let st = if idx == d.selected {
                        Style::default().bg(Color::Rgb(40, 62, 84)).fg(MINT).add_modifier(Modifier::BOLD)
                    } else { Style::default().fg(MUTED) };
                    lines.push(Line::from(Span::styled(
                        format!("{:>10}  {:5.1}%  {kind} {}", size(sz), pct, clean_cell(name, 48)),
                        st,
                    )));
                }
            }
            f.render_widget(Paragraph::new(lines).block(modal_block(t(lang, "磁碟空間分析", "Disk Usage Analyzer"))), popup);
        }
        Modal::Swap(s) => draw_swap_modal(f, lang, s, area),
        Modal::History(h) => draw_history_modal(f, lang, h, area),
        Modal::Alerts(a) => draw_alerts_modal(f, lang, a, area),
        Modal::Settings(s) => draw_settings_modal(f, lang, s, area),
        Modal::Tools { selected } => draw_tools_modal(f, lang, *selected, area),
        Modal::Help => draw_help_modal(f, lang, area),
    }
}

use crate::tui::state::{AlertsModalState, HistoryModalState, SettingsModalState, SwapModalState};

fn draw_swap_modal(f: &mut Frame, lang: &str, s: &SwapModalState, area: Rect) {
    let popup = centered_rect(68, 56, area);
    f.render_widget(Clear, popup);
    let mut lines = Vec::new();
    if s.devices.is_empty() {
        lines.push(Line::from(Span::styled(t(lang, "未偵測到作用中的 Swap 裝置", "No active swap devices"), Style::default().fg(MUTED))));
    } else {
        for dev in &s.devices {
            lines.push(Line::from(Span::styled(
                format!("{} ({})  {} / {}", dev.name, dev.kind, size(Some(dev.used as f64)), size(Some(dev.total as f64))),
                Style::default().fg(MINT),
            )));
        }
    }
    lines.push(Line::from(""));
    if s.confirm {
        lines.push(Line::from(Span::styled(
            t(lang, "確定要執行 swapoff -a && swapon -a？ [y] 確認  [n] 取消", "Confirm swap clear (swapoff/swapon)? [y] Yes  [n] No"),
            Style::default().fg(RED).add_modifier(Modifier::BOLD),
        )));
    } else if s.can_clear {
        lines.push(Line::from(Span::styled(
            t(lang, "記憶體充裕，可安全清理 Swap。按 [c] 清理  [Esc] 關閉", "RAM margin OK. Press [c] to clear swap, [Esc] to close"),
            Style::default().fg(AMBER),
        )));
    } else {
        lines.push(Line::from(Span::styled(
            t(lang, "無需清理或可用記憶體不足。按 [Esc] 關閉", "No swap to clear or insufficient RAM margin. [Esc] Close"),
            Style::default().fg(MUTED),
        )));
    }
    if !s.status.is_empty() { lines.push(Line::from(Span::styled(s.status.as_str(), Style::default().fg(CYAN)))); }
    if let Some(ref e) = s.error { lines.push(Line::from(Span::styled(e.as_str(), Style::default().fg(RED)))); }
    f.render_widget(Paragraph::new(lines).block(modal_block("Swap")), popup);
}

fn draw_history_modal(f: &mut Frame, lang: &str, h: &HistoryModalState, area: Rect) {
    let popup = centered_rect(82, 76, area);
    f.render_widget(Clear, popup);
    let wins = ["1h", "6h", "24h", "7d"];
    let cpu_pts: Vec<f64> = h.points.iter().map(|p| p["cpu"].as_f64().unwrap_or(0.0)).collect();
    let mem_pts: Vec<f64> = h.points.iter().map(|p| p["memory"].as_f64().unwrap_or(0.0)).collect();
    let sp_w = popup.width.saturating_sub(14) as usize;
    let mut lines = vec![
        Line::from(Span::styled(
            format!("Window: [{}]  (1/2/3/4: 1h/6h/24h/7d | ↑↓ select | Enter inspect | Esc close)", wins[h.window_idx.min(3)]),
            Style::default().fg(AMBER),
        )),
        Line::from(vec![Span::styled("CPU: ", Style::default().fg(CYAN)), Span::styled(sparkline(&cpu_pts, sp_w, Some(100.0)), Style::default().fg(CYAN))]),
        Line::from(vec![Span::styled("MEM: ", Style::default().fg(MINT)), Span::styled(sparkline(&mem_pts, sp_w, Some(100.0)), Style::default().fg(MINT))]),
        Line::from(""),
    ];
    let start = h.selected.saturating_sub(8);
    for (i, p) in h.points.iter().enumerate().skip(start).take(12) {
        let st = if i == h.selected { Style::default().bg(Color::Rgb(40, 62, 84)).fg(MINT) } else { Style::default().fg(MUTED) };
        lines.push(Line::from(Span::styled(
            format!("{}  CPU {:>5} (max {:>5})  MEM {:>5}  GPU {:>5}",
                fmt_time_short(p["timestamp"].as_f64().unwrap_or(0.0)),
                number(p["cpu"].as_f64(), "%", 1), number(p["cpu_max"].as_f64(), "%", 1),
                number(p["memory"].as_f64(), "%", 1), number(p["gpu"].as_f64(), "%", 1)),
            st,
        )));
    }
    if let Some(ref snap) = h.peak_snapshot {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            format!("Peak Snapshot: CPU {}  MEM {}  Top: {}",
                number(snap["cpu"]["percent"].as_f64(), "%", 1),
                number(snap["memory"]["percent"].as_f64(), "%", 1),
                snap["processes"][0]["name"].as_str().unwrap_or("—")),
            Style::default().fg(CYAN),
        )));
    }
    f.render_widget(Paragraph::new(lines).block(modal_block(t(lang, "歷史紀錄 (SQLite)", "History (SQLite)"))), popup);
}

fn draw_alerts_modal(f: &mut Frame, lang: &str, a: &AlertsModalState, area: Rect) {
    let popup = centered_rect(82, 74, area);
    f.render_widget(Clear, popup);
    let mut lines = vec![Line::from(Span::styled(
        format!("Filter: {}  ([f] toggle | [a/Enter] acknowledge | [Esc] close)", if a.active_only { "Active" } else { "All" }),
        Style::default().fg(AMBER),
    ))];
    if a.events.is_empty() {
        lines.push(Line::from(Span::styled(t(lang, "目前無警報事件", "No alert events"), Style::default().fg(MUTED))));
    } else {
        for (i, ev) in a.events.iter().take(18).enumerate() {
            let st = if i == a.selected { Style::default().bg(Color::Rgb(40, 62, 84)).fg(MINT) } else { Style::default().fg(MUTED) };
            let ack = if ev["acknowledged"].as_bool().unwrap_or(false) { "✓" } else { " " };
            lines.push(Line::from(Span::styled(
                format!("[{ack}] #{} [{}] {}  {}  peak={}",
                    ev["id"].as_i64().unwrap_or(0),
                    ev["status"].as_str().unwrap_or("?"),
                    ev["rule"].as_str().unwrap_or("?"),
                    fmt_time_short(ev["started_at"].as_f64().unwrap_or(0.0)),
                    number(ev["peak_value"].as_f64(), "", 1)),
                st,
            )));
        }
    }
    if !a.status.is_empty() { lines.push(Line::from(Span::styled(a.status.as_str(), Style::default().fg(CYAN)))); }
    f.render_widget(Paragraph::new(lines).block(modal_block(t(lang, "警報事件", "Alert Events"))), popup);
}

fn draw_settings_modal(f: &mut Frame, lang: &str, s: &SettingsModalState, area: Rect) {
    let popup = centered_rect(76, 74, area);
    f.render_widget(Clear, popup);
    let mut lines = vec![Line::from(Span::styled(
        t(lang, "↑↓ 選擇 | Enter 編輯 | [s] 儲存 | [t] 測試 Webhook | Esc 關閉",
            "↑↓ Select | Enter Edit | [s] Save | [t] Test Webhook | Esc Close"),
        Style::default().fg(AMBER),
    ))];
    for (i, (k, v)) in s.fields.iter().enumerate() {
        let val = if i == s.selected && s.editing { format!("{}_", s.edit_buf) } else { v.clone() };
        let st = if i == s.selected { Style::default().bg(Color::Rgb(40, 62, 84)).fg(MINT).add_modifier(Modifier::BOLD) } else { Style::default().fg(MUTED) };
        lines.push(Line::from(Span::styled(format!("{k:<28} = {val}"), st)));
    }
    if !s.status.is_empty() {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(s.status.as_str(), Style::default().fg(CYAN))));
    }
    f.render_widget(Paragraph::new(lines).block(modal_block(t(lang, "設定", "Settings"))), popup);
}

fn draw_tools_modal(f: &mut Frame, lang: &str, selected: usize, area: Rect) {
    let popup = centered_rect(48, 42, area);
    f.render_widget(Clear, popup);
    let items = [
        t(lang, "歷史紀錄 (h)", "History (h)"),
        t(lang, "警報事件 (a)", "Alerts & Events (a)"),
        t(lang, "Swap 管理與清理 (w)", "Swap Manager (w)"),
        t(lang, "磁碟空間分析 (d)", "Disk Usage Analyzer (d)"),
        t(lang, "系統設定與 Webhook (g)", "Settings & Webhooks (g)"),
        t(lang, "切換語言 zh-TW / en (l)", "Toggle Language (l)"),
    ];
    let lines: Vec<Line> = items.iter().enumerate().map(|(i, label)| {
        let st = if i == selected { Style::default().bg(Color::Rgb(40, 62, 84)).fg(MINT).add_modifier(Modifier::BOLD) } else { Style::default().fg(MUTED) };
        Line::from(Span::styled(format!("  {label}"), st))
    }).collect();
    f.render_widget(Paragraph::new(lines).block(modal_block(t(lang, "工具選單", "Tools"))), popup);
}

fn draw_help_modal(f: &mut Frame, lang: &str, area: Rect) {
    let popup = centered_rect(74, 68, area);
    f.render_widget(Clear, popup);
    let lines = vec![
        Line::from(Span::styled("Vital TUI — Keyboard & Mouse Shortcuts", Style::default().fg(CYAN).add_modifier(Modifier::BOLD))),
        Line::from("  1 - 6        Switch tabs (Overview, CPU, Processes, GPU, Storage/Net, Hardware)"),
        Line::from("  ↑ / ↓ / j/k  Navigate rows (mouse wheel & click also supported)"),
        Line::from("  /            Filter processes  (Esc clears filter)"),
        Line::from("  t            Toggle process Tree / Flat view"),
        Line::from("  c/m/n/p/s    Sort processes by CPU / Memory / Net / PID / Swap"),
        Line::from("  b            Toggle CPU core ordering (index vs busy)"),
        Line::from("  Enter / i    Inspect selected process (Suspend/Resume/Term/Kill/Renice)"),
        Line::from("  k / K        Terminate (SIGTERM) / Force Kill (SIGKILL) selected process"),
        Line::from("  h / a / w    Open History / Alerts / Swap modal"),
        Line::from("  d / g / o    Disk Usage Analyzer / Settings / Tools menu"),
        Line::from("  [ / ]        Switch Fleet host (Local / SSH remote hosts)"),
        Line::from("  l / Space    Toggle zh-TW/en language / Pause sampling"),
        Line::from("  q / Ctrl+C   Quit Vital"),
    ];
    f.render_widget(Paragraph::new(lines).block(modal_block(t(lang, "說明", "Help"))), popup);
}
