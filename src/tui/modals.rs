//! Modal overlays matching Python Vital's dark theme and all 10 interactive screens.

use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Paragraph, Row, Table, Wrap};
use ratatui::Frame;

use crate::formatting::size;

fn format_size(v: f64) -> String { size(Some(v)) }
use crate::tui::render::{AMBER, BG, CURSOR_BG, CURSOR_FG, CYAN, MINT, MUTED, ODD_ROW, RED, SURFACE, TEXT};
use crate::tui::state::{Modal, TuiApp};

fn t<'a>(zh: bool, zh_s: &'a str, en_s: &'a str) -> &'a str {
    if zh { zh_s } else { en_s }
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

pub fn draw_modal(f: &mut Frame, app: &mut TuiApp, area: Rect) {
    let zh = app.is_zh();
    let modal = app.modal.clone();
    match modal {
        Modal::None => {}
        Modal::Command(ref cmd) => {
            let popup = centered_rect(76, 56, area);
            f.render_widget(Clear, popup);
            let mut lines: Vec<Line> = Vec::new();
            lines.push(Line::from(Span::styled(
                t(zh, "完整指令", "Full command"),
                Style::default().fg(MUTED),
            )));
            lines.push(Line::from(Span::styled(
                cmd.command.clone(),
                Style::default().fg(TEXT),
            )));
            if let Some(ref cwd) = cmd.cwd {
                lines.push(Line::from(""));
                lines.push(Line::from(Span::styled(
                    t(zh, "工作目錄", "Working directory"),
                    Style::default().fg(MUTED),
                )));
                lines.push(Line::from(Span::styled(cwd.clone(), Style::default().fg(TEXT))));
            }
            if let Some(ref script) = cmd.script {
                lines.push(Line::from(""));
                lines.push(Line::from(Span::styled(
                    t(zh, "腳本絕對路徑", "Absolute script path"),
                    Style::default().fg(MUTED),
                )));
                lines.push(Line::from(Span::styled(script.clone(), Style::default().fg(CYAN))));
            }
            lines.push(Line::from(""));
            let hint = if cmd.kill_pid.is_some() {
                t(zh, "[K] 強制結束  [D] 診斷  [Esc] 返回", "[K] Kill  [D] Details  [Esc] Back")
            } else {
                t(zh, "[Esc] 返回", "[Esc] Back")
            };
            lines.push(Line::from(Span::styled(hint, Style::default().fg(AMBER))));
            f.render_widget(
                Paragraph::new(lines)
                    .block(modal_block(cmd.title.clone()))
                    .wrap(Wrap { trim: false }),
                popup,
            );
        }
        Modal::KillConfirm { pid, ref name, force, .. } => {
            let popup = centered_rect(54, 28, area);
            f.render_widget(Clear, popup);
            let title = if force {
                t(zh, "強制結束程序", "Force Kill Process")
            } else {
                t(zh, "終止程序", "Terminate Process")
            };
            let body = vec![
                Line::from(""),
                Line::from(Span::styled(
                    format!(
                        " {} PID {pid} ({name})?",
                        t(zh, "確定要強制結束", "Confirm kill")
                    ),
                    Style::default().fg(RED).add_modifier(Modifier::BOLD),
                )),
                Line::from(""),
                Line::from(Span::styled(
                    format!(" {}", t(zh, "[Y / Enter] 確認結束    [N / Esc] 取消", "[Y / Enter] Confirm    [N / Esc] Cancel")),
                    Style::default().fg(AMBER),
                )),
            ];
            f.render_widget(
                Paragraph::new(body)
                    .block(
                        Block::default()
                            .borders(Borders::ALL)
                            .border_style(Style::default().fg(RED))
                            .style(Style::default().bg(BG).fg(TEXT))
                            .title(Span::styled(format!(" {title} "), Style::default().fg(RED).add_modifier(Modifier::BOLD))),
                    )
                    .wrap(Wrap { trim: false }),
                popup,
            );
        }
        Modal::ProcessInspect { pid, ref info, ref status, .. } => {
            let popup = centered_rect(80, 76, area);
            f.render_widget(Clear, popup);
            let mut lines = vec![
                Line::from(vec![
                    Span::styled("PID: ", Style::default().fg(MUTED)),
                    Span::styled(format!("{pid}"), Style::default().fg(CYAN).add_modifier(Modifier::BOLD)),
                    Span::raw("   "),
                    Span::styled(t(zh, "名稱: ", "Name: "), Style::default().fg(MUTED)),
                    Span::styled(info["name"].as_str().unwrap_or("—").to_string(), Style::default().fg(TEXT)),
                    Span::raw("   "),
                    Span::styled(t(zh, "使用者: ", "User: "), Style::default().fg(MUTED)),
                    Span::styled(info["user"].as_str().unwrap_or("—").to_string(), Style::default().fg(TEXT)),
                    Span::raw("   "),
                    Span::styled(t(zh, "狀態: ", "Status: "), Style::default().fg(MUTED)),
                    Span::styled(info["status"].as_str().unwrap_or("—").to_string(), Style::default().fg(MINT)),
                ]),
                Line::from(format!(
                    "PPID: {}  Threads: {}  Nice: {}  RSS: {}  Swap: {}",
                    info["ppid"].as_u64().unwrap_or(0),
                    info["threads"].as_u64().unwrap_or(0),
                    info["nice"].as_i64().unwrap_or(0),
                    format_size(info["memory"].as_u64().unwrap_or(0) as f64),
                    format_size(info["swap"].as_u64().unwrap_or(0) as f64),
                )),
                Line::from(format!("CWD: {}", info["cwd"].as_str().unwrap_or("—"))),
                Line::from(format!("EXE: {}", info["exe"].as_str().unwrap_or("—"))),
                Line::from(format!("CMD: {}", info["command"].as_str().unwrap_or("—"))),
                Line::from(""),
            ];
            if let Some(files) = info["open_files"].as_array() {
                lines.push(Line::from(Span::styled(
                    format!("{} ({}):", t(zh, "開啟檔案", "Open files"), files.len()),
                    Style::default().fg(CYAN),
                )));
                for fpath in files.iter().take(6) {
                    lines.push(Line::from(format!("  {}", fpath.as_str().unwrap_or(""))));
                }
            }
            if let Some(conns) = info["connections"].as_array() {
                lines.push(Line::from(Span::styled(
                    format!("{} ({}):", t(zh, "網路連線", "Connections"), conns.len()),
                    Style::default().fg(CYAN),
                )));
                for c in conns.iter().take(6) {
                    lines.push(Line::from(format!(
                        "  {} {} -> {} ({})",
                        c["type"].as_str().unwrap_or(""),
                        c["laddr"].as_str().unwrap_or(""),
                        c["raddr"].as_str().unwrap_or(""),
                        c["status"].as_str().unwrap_or("")
                    )));
                }
            }
            lines.push(Line::from(""));
            if !status.is_empty() {
                lines.push(Line::from(Span::styled(status.clone(), Style::default().fg(AMBER))));
            }
            lines.push(Line::from(Span::styled(
                t(
                    zh,
                    "[t] 終止  [k] 強制結束  [p] 暫停  [r] 恢復  [+]/[-] Nice  [Esc] 返回",
                    "[t] Terminate  [k] Kill  [p] Suspend  [r] Resume  [+]/[-] Nice  [Esc] Back",
                ),
                Style::default().fg(AMBER),
            )));
            f.render_widget(
                Paragraph::new(lines)
                    .block(modal_block(format!("{} (PID {pid})", t(zh, "程序診斷與控制", "Process Details"))))
                    .wrap(Wrap { trim: true }),
                popup,
            );
        }
        Modal::DiskUsage(ref d) => {
            let popup = centered_rect(80, 76, area);
            f.render_widget(Clear, popup);
            let title = format!(
                "{}: {} {}",
                t(zh, "磁碟容量掃描", "Disk Usage"),
                d.current.display(),
                if d.scanning { t(zh, "(掃描中…)", "(Scanning…)") } else { "" }
            );
            let blk = modal_block(title);
            let inner = blk.inner(popup);
            f.render_widget(blk, popup);
            let chunks = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Min(3), Constraint::Length(1)])
                .split(inner);

            if let Some(ref err) = d.error {
                f.render_widget(Paragraph::new(err.clone()).style(Style::default().fg(RED)), chunks[0]);
            } else if d.scanning && d.entries.is_empty() {
                f.render_widget(
                    Paragraph::new(t(zh, " 正在掃描目錄…", " Scanning directory…")).style(Style::default().fg(AMBER)),
                    chunks[0],
                );
            } else {
                let total_sz: u64 = d.entries.iter().filter_map(|e| e.size).sum::<u64>().max(1);
                let sel = d.selected.min(d.entries.len().saturating_sub(1));
                let rows: Vec<Row> = d
                    .entries
                    .iter()
                    .enumerate()
                    .map(|(i, e)| {
                        let sz = e.size.unwrap_or(0);
                        let pct = (sz as f64 / total_sz as f64) * 100.0;
                        let kind = if e.directory { "DIR" } else { "FILE" };
                        let bg = if i == sel { CURSOR_BG } else if i % 2 == 1 { ODD_ROW } else { BG };
                        let fg = if i == sel { CURSOR_FG } else { TEXT };
                        Row::new(vec![
                            kind.to_string(),
                            format_size(sz as f64),
                            format!("{pct:5.1}%"),
                            e.path.file_name().and_then(|n| n.to_str()).map(|s| s.to_string()).unwrap_or_else(|| e.path.display().to_string()),
                        ])
                        .style(Style::default().bg(bg).fg(fg))
                    })
                    .collect();
                let table = Table::new(
                    rows,
                    [
                        Constraint::Length(5),
                        Constraint::Length(12),
                        Constraint::Length(8),
                        Constraint::Min(12),
                    ],
                )
                .header(
                    Row::new(vec![
                        t(zh, "類型", "Type"),
                        t(zh, "大小", "Size"),
                        "%",
                        t(zh, "名稱", "Name"),
                    ])
                    .style(Style::default().bg(SURFACE).fg(MUTED).add_modifier(Modifier::BOLD)),
                )
                .style(Style::default().bg(BG).fg(TEXT));
                f.render_widget(table, chunks[0]);
            }
            f.render_widget(
                Paragraph::new(Span::styled(
                    format!(" {}", t(zh, "[Enter] 進入目錄  [Backspace] 上一層  [r] 重新掃描  [Esc] 返回", "[Enter] Open  [Backspace] Parent  [r] Rescan  [Esc] Back")),
                    Style::default().fg(AMBER),
                )),
                chunks[1],
            );
        }
        Modal::Swap(ref sw) => {
            let popup = centered_rect(76, 68, area);
            f.render_widget(Clear, popup);
            let mut lines = vec![Line::from(Span::styled(
                t(zh, "Swap 裝置清單：", "Swap Devices:"),
                Style::default().fg(CYAN).add_modifier(Modifier::BOLD),
            ))];
            if sw.devices.is_empty() {
                lines.push(Line::from(Span::styled(
                    t(zh, "  (無啟用的 Swap 裝置)", "  (No active swap devices)"),
                    Style::default().fg(MUTED),
                )));
            } else {
                for dev in &sw.devices {
                    lines.push(Line::from(format!(
                        "  {} ({})  {} / {}  prio={}",
                        dev.name,
                        dev.kind,
                        format_size(dev.used as f64),
                        format_size(dev.total as f64),
                        dev.priority.map(|p| p.to_string()).unwrap_or_else(|| "—".into())
                    )));
                }
            }
            lines.push(Line::from(""));
            if let Some(ref snap) = app.snapshot {
                let mut procs = snap["processes"].as_array().cloned().unwrap_or_default();
                procs.sort_by(|a, b| b["swap"].as_u64().unwrap_or(0).cmp(&a["swap"].as_u64().unwrap_or(0)));
                lines.push(Line::from(Span::styled(
                    t(zh, "Swap 佔用最高程序：", "Top Swap Processes:"),
                    Style::default().fg(CYAN).add_modifier(Modifier::BOLD),
                )));
                for p in procs.iter().filter(|p| p["swap"].as_u64().unwrap_or(0) > 0).take(8) {
                    lines.push(Line::from(format!(
                        "  {:>7}  {:>10}  {}",
                        p["pid"].as_u64().unwrap_or(0),
                        format_size(p["swap"].as_u64().unwrap_or(0) as f64),
                        p["name"].as_str().unwrap_or("")
                    )));
                }
            }
            lines.push(Line::from(""));
            if !sw.status.is_empty() {
                lines.push(Line::from(Span::styled(sw.status.clone(), Style::default().fg(MINT))));
            }
            if let Some(ref e) = sw.error {
                lines.push(Line::from(Span::styled(format!("Error: {e}"), Style::default().fg(RED))));
            }
            let hint = if sw.confirm {
                t(zh, "確定清除 Swap (swapoff/swapon)？ [Y] 確認  [N] 取消", "Confirm clear swap? [Y] Yes  [N] No")
            } else if sw.can_clear {
                t(zh, "[c] 清除 Swap  [r] 重新整理  [Esc] 返回", "[c] Clear Swap  [r] Refresh  [Esc] Back")
            } else {
                t(zh, "可用記憶體不足以安全清除 Swap  [r] 重新整理  [Esc] 返回", "Insufficient free RAM to safely clear swap  [r] Refresh  [Esc] Back")
            };
            lines.push(Line::from(Span::styled(hint, Style::default().fg(AMBER))));
            f.render_widget(
                Paragraph::new(lines)
                    .block(modal_block(t(zh, "Swap 明細", "Swap Details").into()))
                    .wrap(Wrap { trim: false }),
                popup,
            );
        }
        Modal::History(ref h) => {
            let popup = centered_rect(82, 74, area);
            f.render_widget(Clear, popup);
            let wlabels = ["1h", "6h", "24h", "7d"];
            let title = format!("{} [{}]", t(zh, "歷史回看", "History"), wlabels[h.window_idx.min(3)]);
            let blk = modal_block(title);
            let inner = blk.inner(popup);
            f.render_widget(blk, popup);
            let chunks = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Min(4), Constraint::Length(2)])
                .split(inner);

            let sel = h.selected.min(h.points.len().saturating_sub(1));
            let rows: Vec<Row> = h
                .points
                .iter()
                .enumerate()
                .rev()
                .take(chunks[0].height.saturating_sub(1) as usize)
                .map(|(i, p)| {
                    let bg = if i == sel { CURSOR_BG } else if i % 2 == 1 { ODD_ROW } else { BG };
                    let fg = if i == sel { CURSOR_FG } else { TEXT };
                    Row::new(vec![
                        format!("{:.0}", p["timestamp"].as_f64().unwrap_or(0.0)),
                        format!("{:.1}%", p["cpu_percent"].as_f64().unwrap_or(0.0)),
                        format!("{:.1}%", p["memory_percent"].as_f64().unwrap_or(0.0)),
                        format!("{:.1}%", p["swap_percent"].as_f64().unwrap_or(0.0)),
                        format!("{:.1}%", p["gpu_max_util"].as_f64().unwrap_or(0.0)),
                        format!("{:.1}°C", p["gpu_max_temp"].as_f64().unwrap_or(0.0)),
                    ])
                    .style(Style::default().bg(bg).fg(fg))
                })
                .collect();
            let table = Table::new(
                rows,
                [
                    Constraint::Length(14),
                    Constraint::Length(9),
                    Constraint::Length(9),
                    Constraint::Length(9),
                    Constraint::Length(9),
                    Constraint::Min(9),
                ],
            )
            .header(
                Row::new(vec!["Timestamp", "CPU%", "RAM%", "Swap%", "GPU%", "GPU°C"])
                    .style(Style::default().bg(SURFACE).fg(MUTED).add_modifier(Modifier::BOLD)),
            )
            .style(Style::default().bg(BG).fg(TEXT));
            f.render_widget(table, chunks[0]);
            f.render_widget(
                Paragraph::new(Span::styled(
                    format!(" {}", t(zh, "[1]1h [2]6h [3]24h [4]7d  [↑/↓] 選擇  [Esc] 返回", "[1]1h [2]6h [3]24h [4]7d  [↑/↓] Select  [Esc] Back")),
                    Style::default().fg(AMBER),
                )),
                chunks[1],
            );
        }
        Modal::Alerts(ref a) => {
            let popup = centered_rect(82, 72, area);
            f.render_widget(Clear, popup);
            let title = format!(
                "{} ({})",
                t(zh, "警報事件", "Alert Events"),
                if a.active_only { t(zh, "進行中", "Active") } else { t(zh, "全部", "All") }
            );
            let blk = modal_block(title);
            let inner = blk.inner(popup);
            f.render_widget(blk, popup);
            let chunks = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Min(4), Constraint::Length(2)])
                .split(inner);

            let sel = a.selected.min(a.events.len().saturating_sub(1));
            let rows: Vec<Row> = a
                .events
                .iter()
                .enumerate()
                .map(|(i, e)| {
                    let bg = if i == sel { CURSOR_BG } else if i % 2 == 1 { ODD_ROW } else { BG };
                    let fg = if i == sel { CURSOR_FG } else { TEXT };
                    Row::new(vec![
                        e["id"].as_i64().unwrap_or(0).to_string(),
                        e["host_id"].as_str().unwrap_or("local").to_string(),
                        e["kind"].as_str().unwrap_or("").to_string(),
                        e["status"].as_str().unwrap_or("").to_string(),
                        format!("{:.1}", e["value"].as_f64().unwrap_or(0.0)),
                        e["message"].as_str().unwrap_or("").to_string(),
                    ])
                    .style(Style::default().bg(bg).fg(fg))
                })
                .collect();
            let table = Table::new(
                rows,
                [
                    Constraint::Length(5),
                    Constraint::Length(12),
                    Constraint::Length(16),
                    Constraint::Length(10),
                    Constraint::Length(8),
                    Constraint::Min(14),
                ],
            )
            .header(
                Row::new(vec!["ID", "Host", "Kind", "Status", "Val", "Message"])
                    .style(Style::default().bg(SURFACE).fg(MUTED).add_modifier(Modifier::BOLD)),
            )
            .style(Style::default().bg(BG).fg(TEXT));
            f.render_widget(table, chunks[0]);
            f.render_widget(
                Paragraph::new(Span::styled(
                    format!(
                        " {}  {}",
                        t(zh, "[f] 切換全部/進行中  [Enter] 確認警報  [Esc] 返回", "[f] Toggle Active/All  [Enter] Acknowledge  [Esc] Back"),
                        a.status
                    ),
                    Style::default().fg(AMBER),
                )),
                chunks[1],
            );
        }
        Modal::Settings(ref st) => {
            let popup = centered_rect(72, 74, area);
            f.render_widget(Clear, popup);
            let blk = modal_block(t(zh, "設定", "Settings").into());
            let inner = blk.inner(popup);
            f.render_widget(blk, popup);
            let chunks = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Min(4), Constraint::Length(2)])
                .split(inner);

            let rows: Vec<Row> = st
                .fields
                .iter()
                .enumerate()
                .map(|(i, (k, v))| {
                    let val = if i == st.selected && st.editing {
                        format!("{}▌", st.edit_buf)
                    } else {
                        v.clone()
                    };
                    let bg = if i == st.selected { CURSOR_BG } else if i % 2 == 1 { ODD_ROW } else { BG };
                    let fg = if i == st.selected { CURSOR_FG } else { TEXT };
                    Row::new(vec![k.to_string(), val]).style(Style::default().bg(bg).fg(fg))
                })
                .collect();
            let table = Table::new(rows, [Constraint::Length(24), Constraint::Min(16)])
                .header(
                    Row::new(vec![t(zh, "設定項", "Setting"), t(zh, "數值", "Value")])
                        .style(Style::default().bg(SURFACE).fg(MUTED).add_modifier(Modifier::BOLD)),
                )
                .style(Style::default().bg(BG).fg(TEXT));
            f.render_widget(table, chunks[0]);
            f.render_widget(
                Paragraph::new(Span::styled(
                    format!(
                        " {}  {}",
                        t(zh, "[Enter] 編輯/套用  [s] 儲存  [Esc] 返回", "[Enter] Edit/Apply  [s] Save  [Esc] Back"),
                        st.status
                    ),
                    Style::default().fg(AMBER),
                )),
                chunks[1],
            );
        }
        Modal::Tools { selected } => {
            let popup = centered_rect(44, 48, area);
            f.render_widget(Clear, popup);
            let blk = modal_block(t(zh, "工具", "Tools").into());
            let inner = blk.inner(popup);
            f.render_widget(blk, popup);
            let items: [&str; 8] = if zh {
                [
                    "D  程序診斷與控制",
                    "T  切換程序樹 / 清單",
                    "V  Swap 明細與清除",
                    "H  歷史回看",
                    "A  警報事件",
                    "S  設定",
                    "W  網頁儀表板與多主機",
                    "?  快捷鍵說明",
                ]
            } else {
                [
                    "D  Process details & controls",
                    "T  Toggle Process Tree / List",
                    "V  Swap details & clear",
                    "H  History viewer",
                    "A  Alert events",
                    "S  Settings",
                    "W  Web dashboard & hosts",
                    "?  Keyboard shortcuts",
                ]
            };
            let mut lines = Vec::new();
            for (i, label) in items.iter().enumerate() {
                let ry = inner.y + i as u16;
                if ry < inner.y + inner.height {
                    app.hits.modal_items.push((Rect::new(inner.x, ry, inner.width, 1), i));
                }
                let style = if i == selected {
                    Style::default().fg(CURSOR_FG).bg(CURSOR_BG).add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(TEXT).bg(BG)
                };
                lines.push(Line::from(Span::styled(format!("  {label}  "), style)));
            }
            f.render_widget(Paragraph::new(lines).style(Style::default().bg(BG)), inner);
        }
        Modal::Help => {
            let popup = centered_rect(64, 68, area);
            f.render_widget(Clear, popup);
            let text = if zh {
                "1–6    切換頁面\n/      搜尋程序、PID、使用者或指令\nEnter  完整指令 / 磁碟目錄掃描\nD      程序診斷與控制\nT      程序樹 / 清單\nV      Swap 明細\nH      歷史回看\nA      警報事件\nS      設定\nW      網頁與多主機\nSpace  暫停畫面（持續記錄）\nB      CPU 核心依使用率 / 編號排序\nU      CPU 核心僅顯示 >1%\nC / M  CPU / 記憶體排序\nK      強制結束選取的程序\nL      English / 繁體中文\nF2     工具選單\nEsc    返回 / 清除搜尋\nQ / Ctrl+C / 右鍵  離開"
            } else {
                "1–6    Switch page\n/      Search name, PID, user or command\nEnter  Full command / Disk usage scan\nD      Process details and controls\nT      Process tree / list\nV      Swap details\nH      History\nA      Alerts\nS      Settings\nW      Web dashboard and hosts\nSpace  Pause display (recording continues)\nB      Sort CPU cores by usage / ID\nU      Show busy cores >1% only\nC / M  Sort by CPU / memory\nK      Kill selected process\nL      繁體中文 / English\nF2     Tools menu\nEsc    Back / clear search\nQ / Ctrl+C / right-click  Quit"
            };
            let lines: Vec<Line> = text
                .lines()
                .map(|l| Line::from(Span::styled(format!(" {l}"), Style::default().fg(TEXT))))
                .collect();
            f.render_widget(
                Paragraph::new(lines)
                    .block(modal_block(t(zh, "快捷鍵", "Shortcuts").into()))
                    .wrap(Wrap { trim: false }),
                popup,
            );
        }
    }
}
