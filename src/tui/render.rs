//! Main ratatui layout and rendering for all 6 dashboard pages.

use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Cell, Paragraph, Row, Table, Tabs};
use ratatui::Frame;

use crate::formatting::{memory_speed, number, size};
use crate::tui::i18n::{
    clean_cell, fmt_duration, fmt_rate, meter_bar, pct_color, sparkline, t, AMBER, BG_DARK,
    BG_PANEL, BORDER, CYAN, MINT, MUTED, RED,
};
use crate::tui::modals::draw_modal;
use crate::tui::state::{Modal, Page, TuiApp};

fn panel_block<'a>(title: impl Into<String>) -> Block<'a> {
    Block::default()
        .title(Span::styled(
            format!(" {} ", title.into()),
            Style::default().fg(CYAN).add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(BORDER))
        .style(Style::default().bg(BG_PANEL))
}

pub fn draw_ui(f: &mut Frame, app: &TuiApp) {
    let area = f.area();
    f.render_widget(Block::default().style(Style::default().bg(BG_DARK)), area);

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3), // header + tabs
            Constraint::Min(8),    // page content
            Constraint::Length(2), // footer
        ])
        .split(area);

    draw_header(f, app, chunks[0]);
    match app.page {
        Page::Overview => draw_overview(f, app, chunks[1]),
        Page::Cpu => draw_cpu(f, app, chunks[1]),
        Page::Processes => draw_processes(f, app, chunks[1]),
        Page::Gpu => draw_gpu(f, app, chunks[1]),
        Page::Storage => draw_storage(f, app, chunks[1]),
        Page::Hardware => draw_hardware(f, app, chunks[1]),
    }
    draw_footer(f, app, chunks[2]);

    if !matches!(app.modal, Modal::None) {
        draw_modal(f, app, area);
    }
}

fn draw_header(f: &mut Frame, app: &TuiApp, area: Rect) {
    let lang = &app.settings.language;
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(1), Constraint::Length(2)])
        .split(area);

    let host_label = app
        .snapshot
        .as_ref()
        .and_then(|s| s["hostname"].as_str())
        .unwrap_or("localhost");
    let uptime = app
        .snapshot
        .as_ref()
        .and_then(|s| s["uptime"].as_f64());
    let mut spans = vec![
        Span::styled(" VITAL ", Style::default().fg(BG_DARK).bg(CYAN).add_modifier(Modifier::BOLD)),
        Span::raw(" "),
        Span::styled(host_label, Style::default().fg(MINT).add_modifier(Modifier::BOLD)),
    ];
    if app.host_ids.len() > 1 {
        spans.push(Span::styled(
            format!(" [{}/{}]", app.host_idx + 1, app.host_ids.len()),
            Style::default().fg(AMBER),
        ));
    }
    spans.push(Span::styled(
        format!("  up {}", fmt_duration(uptime)),
        Style::default().fg(MUTED),
    ));
    if app.paused {
        spans.push(Span::styled(
            format!("  [{}]", t(lang, "已暫停", "PAUSED")),
            Style::default().fg(AMBER).add_modifier(Modifier::BOLD),
        ));
    }
    if !app.active_events.is_empty() {
        spans.push(Span::styled(
            format!("  ⚠ {} {}", app.active_events.len(), t(lang, "警報", "ALERTS")),
            Style::default().fg(RED).add_modifier(Modifier::BOLD),
        ));
    }
    if !app.banner_msg.is_empty() {
        spans.push(Span::styled(format!("  • {}", app.banner_msg), Style::default().fg(MINT)));
    }
    f.render_widget(Paragraph::new(Line::from(spans)), rows[0]);

    let titles = [
        format!("1 {}", t(lang, "總覽", "Overview")),
        format!("2 {}", t(lang, "CPU", "CPU")),
        format!("3 {}", t(lang, "程序", "Processes")),
        format!("4 {}", t(lang, "GPU", "GPU")),
        format!("5 {}", t(lang, "儲存/網路", "Storage/Net")),
        format!("6 {}", t(lang, "硬體", "Hardware")),
    ];
    let tabs = Tabs::new(titles)
        .select(app.page as usize)
        .style(Style::default().fg(MUTED))
        .highlight_style(Style::default().fg(CYAN).add_modifier(Modifier::BOLD | Modifier::UNDERLINED))
        .divider(" │ ");
    f.render_widget(tabs, rows[1]);
}

fn draw_overview(f: &mut Frame, app: &TuiApp, area: Rect) {
    let lang = &app.settings.language;
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(8), Constraint::Length(7), Constraint::Min(6)])
        .split(area);

    let top = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
        .split(rows[0]);
    let mid = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
        .split(rows[1]);

    let Some(ref snap) = app.snapshot else {
        f.render_widget(
            Paragraph::new(t(lang, "正在收集系統資料...", "Collecting telemetry...")).block(panel_block("Vital")),
            area,
        );
        return;
    };

    // CPU card
    let cpu_pct = snap["cpu"]["percent"].as_f64();
    let cpu_temp = snap["cpu"]["temperature"].as_f64().map(|v| format!("{v:.1}°C")).unwrap_or_else(|| "—".into());
    let cpu_pwr = snap["cpu"]["power"].as_f64().map(|v| format!("{v:.1}W")).unwrap_or_else(|| "—".into());
    let load = snap["cpu"]["load_avg"].as_array().map(|a| {
        format!("{:.2} {:.2} {:.2}", a.first().and_then(|v| v.as_f64()).unwrap_or(0.0),
            a.get(1).and_then(|v| v.as_f64()).unwrap_or(0.0), a.get(2).and_then(|v| v.as_f64()).unwrap_or(0.0))
    }).unwrap_or_else(|| "—".into());
    let cpu_vec: Vec<f64> = app.cpu_hist.iter().copied().collect();
    let sp_w = top[0].width.saturating_sub(4) as usize;
    let cpu_lines = vec![
        Line::from(vec![
            Span::styled(format!("{:>5} ", number(cpu_pct, "%", 1)), Style::default().fg(pct_color(cpu_pct)).add_modifier(Modifier::BOLD)),
            Span::styled(meter_bar(cpu_pct, 20), Style::default().fg(pct_color(cpu_pct))),
        ]),
        Line::from(Span::styled(format!("Temp: {cpu_temp}   Power: {cpu_pwr}"), Style::default().fg(MUTED))),
        Line::from(Span::styled(format!("Load: {load}"), Style::default().fg(MUTED))),
        Line::from(Span::styled(sparkline(&cpu_vec, sp_w, Some(100.0)), Style::default().fg(CYAN))),
    ];
    f.render_widget(Paragraph::new(cpu_lines).block(panel_block("CPU")), top[0]);

    // Memory & Swap card
    let mem_pct = snap["memory"]["percent"].as_f64();
    let mem_used = size(snap["memory"]["used"].as_f64());
    let mem_tot = size(snap["memory"]["total"].as_f64());
    let sw_used = size(snap["memory"]["swap"]["used"].as_f64());
    let sw_tot = size(snap["memory"]["swap"]["total"].as_f64());
    let sw_pct = snap["memory"]["swap"]["percent"].as_f64();
    let mem_vec: Vec<f64> = app.mem_hist.iter().copied().collect();
    let mem_lines = vec![
        Line::from(vec![
            Span::styled(format!("{:>5} ", number(mem_pct, "%", 1)), Style::default().fg(pct_color(mem_pct)).add_modifier(Modifier::BOLD)),
            Span::styled(meter_bar(mem_pct, 20), Style::default().fg(pct_color(mem_pct))),
        ]),
        Line::from(Span::styled(format!("RAM:  {mem_used} / {mem_tot}"), Style::default().fg(MINT))),
        Line::from(Span::styled(format!("Swap: {sw_used} / {sw_tot} ({})", number(sw_pct, "%", 1)), Style::default().fg(MUTED))),
        Line::from(Span::styled(sparkline(&mem_vec, sp_w, Some(100.0)), Style::default().fg(MINT))),
    ];
    f.render_widget(Paragraph::new(mem_lines).block(panel_block(t(lang, "記憶體", "Memory"))), top[1]);

    // GPU summary card
    let mut gpu_lines = Vec::new();
    if let Some(devs) = snap["gpu"]["devices"].as_array().filter(|d| !d.is_empty()) {
        for d in devs.iter().take(4) {
            let idx = d["index"].as_u64().unwrap_or(0);
            let name = clean_cell(d["name"].as_str().unwrap_or("GPU"), 24);
            let u = d["utilization"].as_f64();
            let mp = d["memory_percent"].as_f64();
            let temp = d["temperature"].as_f64().map(|v| format!("{v:.0}°C")).unwrap_or_else(|| "—".into());
            gpu_lines.push(Line::from(vec![
                Span::styled(format!("G{idx} "), Style::default().fg(CYAN).add_modifier(Modifier::BOLD)),
                Span::styled(format!("{name:<24} "), Style::default().fg(MINT)),
                Span::styled(format!("{} ", number(u, "%", 0)), Style::default().fg(pct_color(u))),
                Span::styled(format!("VRAM {} ", number(mp, "%", 0)), Style::default().fg(pct_color(mp))),
                Span::styled(temp, Style::default().fg(AMBER)),
            ]));
        }
    } else {
        gpu_lines.push(Line::from(Span::styled(
            snap["gpu"]["status"].as_str().unwrap_or("No GPU"),
            Style::default().fg(MUTED),
        )));
    }
    f.render_widget(Paragraph::new(gpu_lines).block(panel_block("GPU")), mid[0]);

    // Network & Disk summary card
    let rx = fmt_rate(snap["network"]["recv_bps"].as_f64());
    let tx = fmt_rate(snap["network"]["send_bps"].as_f64());
    let rx_vec: Vec<f64> = app.net_rx_hist.iter().copied().collect();
    let mut net_lines = vec![
        Line::from(vec![
            Span::styled(format!("↓ {rx:<14}"), Style::default().fg(CYAN)),
            Span::styled(format!("↑ {tx}"), Style::default().fg(MINT)),
        ]),
        Line::from(Span::styled(sparkline(&rx_vec, sp_w, None), Style::default().fg(CYAN))),
    ];
    if let Some(disks) = snap["disks"].as_array() {
        for d in disks.iter().take(2) {
            let mp = clean_cell(d["mount"].as_str().unwrap_or("?"), 16);
            let p = d["percent"].as_f64();
            net_lines.push(Line::from(vec![
                Span::styled(format!("{mp:<16} "), Style::default().fg(MUTED)),
                Span::styled(meter_bar(p, 12), Style::default().fg(pct_color(p))),
                Span::styled(format!(" {}", number(p, "%", 1)), Style::default().fg(pct_color(p))),
            ]));
        }
    }
    f.render_widget(Paragraph::new(net_lines).block(panel_block(t(lang, "網路 / 磁碟", "Network / Disk"))), mid[1]);

    // Top processes table
    draw_process_table(f, app, rows[2], true);
}

fn draw_cpu(f: &mut Frame, app: &TuiApp, area: Rect) {
    let lang = &app.settings.language;
    let Some(ref snap) = app.snapshot else { return; };
    let cores = snap["cpu"]["per_core"].as_array().cloned().unwrap_or_default();
    let core_times = snap["cpu"]["core_times"].as_array().cloned().unwrap_or_default();
    let mut indices: Vec<usize> = (0..cores.len()).collect();
    if app.core_by_busy {
        indices.sort_by(|&a, &b| {
            let va = cores.get(a).and_then(|v| v.as_f64()).unwrap_or(0.0);
            let vb = cores.get(b).and_then(|v| v.as_f64()).unwrap_or(0.0);
            vb.partial_cmp(&va).unwrap_or(std::cmp::Ordering::Equal)
        });
    }
    let header = Row::new(["CPU", t(lang, "使用率", "Usage"), "Bar", "user%", "sys%", "iowait%", "idle%"])
        .style(Style::default().fg(CYAN).add_modifier(Modifier::BOLD));
    let rows: Vec<Row> = indices.into_iter().map(|idx| {
        let pct = cores.get(idx).and_then(|v| v.as_f64());
        let ct = core_times.get(idx);
        let fmt_t = |k: &str| ct.and_then(|o| o.get(k)).and_then(|v| v.as_f64()).map(|v| format!("{v:5.1}")).unwrap_or_else(|| "  —".into());
        Row::new(vec![
            Cell::from(format!("CPU {idx:02}")),
            Cell::from(number(pct, "%", 1)).style(Style::default().fg(pct_color(pct))),
            Cell::from(meter_bar(pct, 16)).style(Style::default().fg(pct_color(pct))),
            Cell::from(fmt_t("user")),
            Cell::from(fmt_t("system")),
            Cell::from(fmt_t("iowait")),
            Cell::from(fmt_t("idle")),
        ])
    }).collect();
    let title = format!(
        "CPU ({} — b: {})",
        number(snap["cpu"]["percent"].as_f64(), "%", 1),
        if app.core_by_busy { t(lang, "依忙碌排序", "by busy") } else { t(lang, "依編號排序", "by index") }
    );
    let table = Table::new(
        rows,
        [
            Constraint::Length(8), Constraint::Length(8), Constraint::Length(18),
            Constraint::Length(8), Constraint::Length(8), Constraint::Length(8), Constraint::Length(8),
        ],
    )
    .header(header)
    .block(panel_block(title));
    f.render_widget(table, area);
}

fn draw_processes(f: &mut Frame, app: &TuiApp, area: Rect) {
    draw_process_table(f, app, area, false);
}

fn draw_process_table(f: &mut Frame, app: &TuiApp, area: Rect, compact: bool) {
    let lang = &app.settings.language;
    let procs = app.visible_processes();
    let total = procs.len();
    let sel = if total == 0 { 0 } else { app.proc_selected.min(total - 1) };
    let visible_rows = area.height.saturating_sub(3) as usize;
    let start = if visible_rows > 0 && sel >= visible_rows { sel + 1 - visible_rows } else { 0 };

    let header = Row::new([
        "PID",
        t(lang, "名稱", "Name"),
        t(lang, "使用者", "User"),
        "CPU%",
        t(lang, "記憶體", "Mem"),
        "Swap",
        t(lang, "網路", "Net"),
        t(lang, "指令", "Command"),
    ])
    .style(Style::default().fg(CYAN).add_modifier(Modifier::BOLD));

    let rows: Vec<Row> = procs.iter().enumerate().skip(start).take(visible_rows.max(1)).map(|(idx, p)| {
        let pid = p["pid"].as_u64().unwrap_or(0);
        let prefix = p["tree_prefix"].as_str().unwrap_or("");
        let name = format!("{prefix}{}", p["name"].as_str().unwrap_or("?"));
        let user = clean_cell(p["user"].as_str().unwrap_or(""), 12);
        let cpu = p["cpu"].as_f64().unwrap_or(0.0);
        let mem = size(p["memory"].as_f64());
        let sw = size(p["swap"].as_f64());
        let net_tot = p["net_recv_bps"].as_f64().unwrap_or(0.0) + p["net_send_bps"].as_f64().unwrap_or(0.0);
        let net_s = if net_tot > 0.0 { fmt_rate(Some(net_tot)) } else { "—".into() };
        let cmd = clean_cell(p["command"].as_str().unwrap_or(""), 60);
        let style = if idx == sel {
            Style::default().bg(Color::Rgb(40, 62, 84)).fg(MINT).add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(MUTED)
        };
        Row::new(vec![
            Cell::from(pid.to_string()),
            Cell::from(clean_cell(&name, 22)),
            Cell::from(user),
            Cell::from(format!("{cpu:5.1}%")).style(Style::default().fg(pct_color(Some(cpu)))),
            Cell::from(mem),
            Cell::from(sw),
            Cell::from(net_s),
            Cell::from(cmd),
        ])
        .style(style)
    }).collect();

    let mode = if app.tree_mode { t(lang, "樹狀", "Tree") } else { t(lang, "列表", "Flat") };
    let search_tag = if app.search_mode {
        format!("  /{}_", app.search_query)
    } else if !app.search_query.is_empty() {
        format!("  [filter: {}]", app.search_query)
    } else {
        String::new()
    };
    let title = if compact {
        format!("{} ({total}) [{}]{search_tag}", t(lang, "主要程序", "Top Processes"), app.sort_by.key())
    } else {
        format!("{} ({total}) [{mode} | sort: {}]{search_tag}", t(lang, "程序", "Processes"), app.sort_by.key())
    };

    let table = Table::new(
        rows,
        [
            Constraint::Length(8), Constraint::Length(22), Constraint::Length(12),
            Constraint::Length(7), Constraint::Length(10), Constraint::Length(9),
            Constraint::Length(11), Constraint::Min(12),
        ],
    )
    .header(header)
    .block(panel_block(title));
    f.render_widget(table, area);
}

fn draw_gpu(f: &mut Frame, app: &TuiApp, area: Rect) {
    let lang = &app.settings.language;
    let Some(ref snap) = app.snapshot else { return; };
    let devs = snap["gpu"]["devices"].as_array().cloned().unwrap_or_default();
    if devs.is_empty() {
        let msg = snap["gpu"]["status"].as_str().unwrap_or("No GPU");
        f.render_widget(Paragraph::new(msg).block(panel_block("GPU")), area);
        return;
    }

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Percentage(55), Constraint::Percentage(45)])
        .split(area);

    let mut lines = Vec::new();
    for d in &devs {
        let idx = d["index"].as_u64().unwrap_or(0);
        let name = d["name"].as_str().unwrap_or("GPU");
        let u = d["utilization"].as_f64();
        let mp = d["memory_percent"].as_f64();
        let mu = size(d["memory_used"].as_f64());
        let mt = size(d["memory_total"].as_f64());
        let temp = d["temperature"].as_f64().map(|v| format!("{v:.0}°C")).unwrap_or_else(|| "—".into());
        let pwr = match (d["power"].as_f64(), d["power_limit"].as_f64()) {
            (Some(p), Some(l)) => format!("{p:.1}/{l:.0}W"),
            (Some(p), None) => format!("{p:.1}W"),
            _ => "—".into(),
        };
        let fan = d["fan"].as_f64().map(|v| format!("{v:.0}%")).unwrap_or_else(|| "—".into());
        let clk = d["clock_graphics"].as_f64().map(|v| format!("{v:.0} MHz")).unwrap_or_else(|| "—".into());
        lines.push(Line::from(vec![
            Span::styled(format!("GPU {idx}: {name}"), Style::default().fg(CYAN).add_modifier(Modifier::BOLD)),
            Span::styled(format!("   {temp}  {pwr}  Fan {fan}  {clk}"), Style::default().fg(AMBER)),
        ]));
        lines.push(Line::from(vec![
            Span::styled("  Util ", Style::default().fg(MUTED)),
            Span::styled(meter_bar(u, 22), Style::default().fg(pct_color(u))),
            Span::styled(format!(" {:>5}   VRAM ", number(u, "%", 1)), Style::default().fg(pct_color(u))),
            Span::styled(meter_bar(mp, 22), Style::default().fg(pct_color(mp))),
            Span::styled(format!(" {mu} / {mt} ({})", number(mp, "%", 1)), Style::default().fg(MINT)),
        ]));
    }
    f.render_widget(Paragraph::new(lines).block(panel_block("GPU")), chunks[0]);

    let header = Row::new(["GPU", "PID", t(lang, "名稱", "Name"), t(lang, "使用者", "User"), "VRAM", "SM%", t(lang, "類型", "Type")])
        .style(Style::default().fg(CYAN).add_modifier(Modifier::BOLD));
    let mut rows = Vec::new();
    for d in &devs {
        let idx = d["index"].as_u64().unwrap_or(0);
        if let Some(procs) = d["processes"].as_array() {
            for p in procs {
                rows.push(Row::new(vec![
                    Cell::from(format!("G{idx}")),
                    Cell::from(p["pid"].as_u64().unwrap_or(0).to_string()),
                    Cell::from(clean_cell(p["name"].as_str().unwrap_or("?"), 24)),
                    Cell::from(clean_cell(p["user"].as_str().unwrap_or(""), 12)),
                    Cell::from(size(p["memory"].as_f64())),
                    Cell::from(number(p["gpu_util"].as_f64(), "%", 0)),
                    Cell::from(p["type"].as_str().unwrap_or("")),
                ]));
            }
        }
    }
    let table = Table::new(
        rows,
        [
            Constraint::Length(4), Constraint::Length(8), Constraint::Length(24),
            Constraint::Length(12), Constraint::Length(11), Constraint::Length(6), Constraint::Min(10),
        ],
    )
    .header(header)
    .block(panel_block(t(lang, "GPU 程序", "GPU Processes")));
    f.render_widget(table, chunks[1]);
}

fn draw_storage(f: &mut Frame, app: &TuiApp, area: Rect) {
    let lang = &app.settings.language;
    let Some(ref snap) = app.snapshot else { return; };
    let halves = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
        .split(area);
    let top = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(55), Constraint::Percentage(45)])
        .split(halves[0]);
    let bot = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(55), Constraint::Percentage(45)])
        .split(halves[1]);

    // Mounts
    let disks = snap["disks"].as_array().cloned().unwrap_or_default();
    let sel = if disks.is_empty() { 0 } else { app.disk_selected.min(disks.len() - 1) };
    let d_hdr = Row::new([t(lang, "掛載點", "Mount"), "FS", t(lang, "已用", "Used"), t(lang, "總計", "Total"), "%"])
        .style(Style::default().fg(CYAN).add_modifier(Modifier::BOLD));
    let d_rows: Vec<Row> = disks.iter().enumerate().map(|(i, d)| {
        let p = d["percent"].as_f64();
        let st = if i == sel { Style::default().bg(Color::Rgb(40, 62, 84)).fg(MINT).add_modifier(Modifier::BOLD) } else { Style::default().fg(MUTED) };
        Row::new(vec![
            Cell::from(clean_cell(d["mount"].as_str().unwrap_or("?"), 22)),
            Cell::from(d["fstype"].as_str().unwrap_or("")),
            Cell::from(size(d["used"].as_f64())),
            Cell::from(size(d["total"].as_f64())),
            Cell::from(number(p, "%", 1)).style(Style::default().fg(pct_color(p))),
        ]).style(st)
    }).collect();
    f.render_widget(
        Table::new(d_rows, [Constraint::Min(14), Constraint::Length(8), Constraint::Length(10), Constraint::Length(10), Constraint::Length(7)])
            .header(d_hdr)
            .block(panel_block(t(lang, "磁碟容量 (Enter: 空間分析)", "Disks (Enter: Usage Analyzer)"))),
        top[0],
    );

    // Disk I/O
    let io_hdr = Row::new([t(lang, "裝置", "Dev"), "R/s", "W/s", "Busy%"])
        .style(Style::default().fg(CYAN).add_modifier(Modifier::BOLD));
    let io_rows: Vec<Row> = snap["disk_io"].as_array().cloned().unwrap_or_default().into_iter().map(|d| {
        Row::new(vec![
            Cell::from(d["name"].as_str().unwrap_or("").to_string()),
            Cell::from(fmt_rate(d["read_bps"].as_f64())),
            Cell::from(fmt_rate(d["write_bps"].as_f64())),
            Cell::from(number(d["busy_percent"].as_f64(), "%", 1)),
        ])
    }).collect();
    f.render_widget(
        Table::new(io_rows, [Constraint::Length(10), Constraint::Length(12), Constraint::Length(12), Constraint::Min(7)])
            .header(io_hdr)
            .block(panel_block("Disk I/O")),
        top[1],
    );

    // Network interfaces
    let n_hdr = Row::new([t(lang, "介面", "Iface"), "IP", "↓", "↑"])
        .style(Style::default().fg(CYAN).add_modifier(Modifier::BOLD));
    let n_rows: Vec<Row> = snap["network"]["interfaces"].as_array().cloned().unwrap_or_default().into_iter().map(|n| {
        Row::new(vec![
            Cell::from(n["name"].as_str().unwrap_or("").to_string()),
            Cell::from(clean_cell(n["address"].as_str().unwrap_or(""), 16)),
            Cell::from(fmt_rate(n["recv_bps"].as_f64())),
            Cell::from(fmt_rate(n["send_bps"].as_f64())),
        ])
    }).collect();
    f.render_widget(
        Table::new(n_rows, [Constraint::Length(12), Constraint::Length(16), Constraint::Length(12), Constraint::Min(12)])
            .header(n_hdr)
            .block(panel_block(t(lang, "網路介面", "Network Interfaces"))),
        bot[0],
    );

    // Per-process network
    let np_hdr = Row::new(["PID", t(lang, "程序", "Process"), "↓", "↑"])
        .style(Style::default().fg(CYAN).add_modifier(Modifier::BOLD));
    let np_rows: Vec<Row> = snap["network"]["processes"].as_array().cloned().unwrap_or_default().into_iter().take(12).map(|p| {
        Row::new(vec![
            Cell::from(p["pid"].as_u64().unwrap_or(0).to_string()),
            Cell::from(clean_cell(p["name"].as_str().unwrap_or("?"), 16)),
            Cell::from(fmt_rate(p["recv_bps"].as_f64())),
            Cell::from(fmt_rate(p["send_bps"].as_f64())),
        ])
    }).collect();
    let status = snap["network"]["process_status"].as_str().unwrap_or("");
    f.render_widget(
        Table::new(np_rows, [Constraint::Length(7), Constraint::Min(12), Constraint::Length(11), Constraint::Length(11)])
            .header(np_hdr)
            .block(panel_block(format!("{} {status}", t(lang, "程序流量", "Process Net")))),
        bot[1],
    );
}

fn draw_hardware(f: &mut Frame, app: &TuiApp, area: Rect) {
    let lang = &app.settings.language;
    let Some(ref snap) = app.snapshot else { return; };
    let hw = &snap["hardware"];
    let speeds: Vec<u32> = snap["memory"]["speeds_mts"]
        .as_array()
        .map(|a| a.iter().filter_map(|v| v.as_u64().map(|n| n as u32)).collect())
        .unwrap_or_default();
    let rows = vec![
        (t(lang, "主機名稱", "Hostname"), snap["hostname"].as_str().unwrap_or("—").to_string()),
        ("OS", hw["os"].as_str().unwrap_or("—").to_string()),
        ("Kernel", hw["kernel"].as_str().unwrap_or("—").to_string()),
        (t(lang, "架構", "Architecture"), hw["architecture"].as_str().unwrap_or("—").to_string()),
        ("CPU", hw["cpu_model"].as_str().unwrap_or("—").to_string()),
        (
            t(lang, "核心 / 執行緒", "Sockets / Cores / Threads"),
            format!(
                "{} / {} / {}",
                hw["sockets"].as_str().unwrap_or("—"),
                hw["cores_per_socket"].as_str().unwrap_or("—"),
                hw["threads_per_core"].as_str().unwrap_or("—")
            ),
        ),
        (t(lang, "虛擬化", "Virtualization"), hw["virtualization"].as_str().unwrap_or("—").to_string()),
        ("L1d / L1i", format!("{} / {}", hw["cache_l1d"].as_str().unwrap_or("—"), hw["cache_l1i"].as_str().unwrap_or("—"))),
        ("L2 / L3", format!("{} / {}", hw["cache_l2"].as_str().unwrap_or("—"), hw["cache_l3"].as_str().unwrap_or("—"))),
        (t(lang, "記憶體總計", "Memory Total"), size(snap["memory"]["total"].as_f64())),
        (t(lang, "記憶體速度", "Memory Speed"), memory_speed(&speeds)),
        ("NVIDIA Driver", hw["driver_version"].as_str().unwrap_or("—").to_string()),
    ];
    let lines: Vec<Line> = rows.into_iter().map(|(k, v)| {
        Line::from(vec![
            Span::styled(format!("{k:<26} "), Style::default().fg(CYAN)),
            Span::styled(v, Style::default().fg(MINT)),
        ])
    }).collect();
    f.render_widget(Paragraph::new(lines).block(panel_block(t(lang, "硬體資訊", "Hardware Info"))), area);
}

fn draw_footer(f: &mut Frame, app: &TuiApp, area: Rect) {
    let lang = &app.settings.language;
    let hint = if app.search_mode {
        t(lang, "輸入搜尋關鍵字 | Enter 確認 | Esc 清除搜尋", "Type to filter | Enter confirm | Esc clear")
    } else {
        t(
            lang,
            "1-6 頁面 | / 搜尋 | t 樹狀 | c/m/n/p 排序 | Enter 詳情 | k 終止 | h 歷史 | a 警報 | w Swap | g 設定 | o 工具 | l 語言 | [ ] 主機 | Space 暫停 | ? 說明 | q 離開",
            "1-6 Tabs | / Search | t Tree | c/m/n/p Sort | Enter Inspect | k Kill | h History | a Alerts | w Swap | g Settings | o Tools | l Lang | [ ] Host | Space Pause | ? Help | q Quit",
        )
    };
    f.render_widget(
        Paragraph::new(Line::from(Span::styled(hint, Style::default().fg(MUTED))))
            .style(Style::default().bg(BG_DARK)),
        area,
    );
}
