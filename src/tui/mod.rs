//! Interactive TUI powered by ratatui + crossterm (1:1 keyboard + mouse UX with Python Vital).

pub mod i18n;
pub mod modals;
pub mod render;
pub mod state;

use std::io;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEvent, KeyEventKind,
    KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::Rect;
use ratatui::Terminal;

use crate::settings::Settings;
use crate::tui::render::draw_ui;
use crate::tui::state::{Modal, Page, SortBy, TuiApp};
use crate::web::MonitorController;

struct TerminalGuard;
impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let _ = execute!(io::stdout(), LeaveAlternateScreen, DisableMouseCapture);
    }
}

fn hit(rect: Rect, col: u16, row: u16) -> bool {
    col >= rect.x && col < rect.x + rect.width && row >= rect.y && row < rect.y + rect.height
}

pub fn run_tui(settings: Settings, demo_gpus: usize) -> Result<(), String> {
    let controller = MonitorController::new(Some(settings.clone()), demo_gpus)?;
    controller.start();

    enable_raw_mode().map_err(|e| format!("Failed to enable raw mode: {e}"))?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen, EnableMouseCapture)
        .map_err(|e| format!("Failed to enter alternate screen: {e}"))?;
    let _guard = TerminalGuard;

    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend).map_err(|e| format!("Terminal init failed: {e}"))?;
    let mut app = TuiApp::new(controller.clone(), settings);
    app.refresh();

    let mut last_tick = Instant::now();
    loop {
        terminal
            .draw(|f| draw_ui(f, &mut app))
            .map_err(|e| format!("Draw error: {e}"))?;

        let is_scanning = matches!(app.modal, Modal::DiskUsage(ref d) if d.scanning) || app.swap_clear_running;
        let tick_ms = if is_scanning {
            150
        } else {
            (app.settings.interval * 1000.0).clamp(250.0, 1000.0) as u64
        };
        let timeout = Duration::from_millis(tick_ms).saturating_sub(last_tick.elapsed());
        if event::poll(timeout).map_err(|e| format!("Event poll error: {e}"))? {
            match event::read().map_err(|e| format!("Event read error: {e}"))? {
                Event::Key(key) if key.kind == KeyEventKind::Press => handle_key(&mut app, key),
                Event::Mouse(mouse) => handle_mouse(&mut app, mouse),
                _ => {}
            }
        }
        if last_tick.elapsed() >= Duration::from_millis(tick_ms) {
            app.refresh();
            last_tick = Instant::now();
        }
        if app.should_quit {
            break;
        }
    }

    controller.close();
    Ok(())
}

fn handle_mouse(app: &mut TuiApp, mouse: MouseEvent) {
    let col = mouse.column;
    let row = mouse.row;

    // Right-click on main screen quits (matches Python: "Q / Ctrl+C / 右鍵 離開"),
    // right-click inside modal dismisses modal.
    if let MouseEventKind::Down(MouseButton::Right) = mouse.kind {
        if !matches!(app.modal, Modal::None) {
            close_modal(app);
        } else if !app.swap_clear_running {
            app.should_quit = true;
        }
        return;
    }

    // Modal mouse interactions
    if !matches!(app.modal, Modal::None) {
        if let MouseEventKind::Down(MouseButton::Left) = mouse.kind {
            if let Modal::Tools { .. } = app.modal {
                let items = app.hits.modal_items.clone();
                for (r, idx) in items {
                    if hit(r, col, row) {
                        activate_tool(app, idx);
                        return;
                    }
                }
            }
        }
        match mouse.kind {
            MouseEventKind::ScrollDown => handle_modal_scroll(app, 1),
            MouseEventKind::ScrollUp => handle_modal_scroll(app, -1),
            _ => {}
        }
        return;
    }

    match mouse.kind {
        MouseEventKind::ScrollDown => move_selection(app, 1),
        MouseEventKind::ScrollUp => move_selection(app, -1),
        MouseEventKind::Down(MouseButton::Left) => {
            app.search_mode = false;

            // 1. Top bar buttons
            if let Some(r) = app.hits.alert_btn {
                if hit(r, col, row) {
                    app.open_alerts_modal();
                    return;
                }
            }
            if let Some(r) = app.hits.tools_btn {
                if hit(r, col, row) {
                    app.modal = Modal::Tools { selected: 0 };
                    return;
                }
            }

            // 2. Navigation tabs
            let tabs = app.hits.tabs.clone();
            for (r, p) in tabs {
                if hit(r, col, row) {
                    app.page = p;
                    app.last_click_proc = None;
                    return;
                }
            }

            // 3. Swap line on Memory summary card
            if let Some(r) = app.hits.swap_line {
                if hit(r, col, row) {
                    app.open_swap_modal();
                    return;
                }
            }

            // 4. Core controls
            if let Some(r) = app.hits.core_sort_btn {
                if hit(r, col, row) {
                    app.core_by_busy = !app.core_by_busy;
                    return;
                }
            }
            if let Some(r) = app.hits.core_busy_chk {
                if hit(r, col, row) {
                    app.busy_only = !app.busy_only;
                    return;
                }
            }

            // 5. Search box & process sort buttons
            if let Some(r) = app.hits.search_box {
                if hit(r, col, row) {
                    app.search_mode = true;
                    return;
                }
            }
            if let Some(r) = app.hits.sort_cpu_btn {
                if hit(r, col, row) {
                    app.sort_by = SortBy::Cpu;
                    app.sort_desc = true;
                    return;
                }
            }
            if let Some(r) = app.hits.sort_mem_btn {
                if hit(r, col, row) {
                    app.sort_by = SortBy::Memory;
                    app.sort_desc = true;
                    return;
                }
            }

            // 6. Process table headers -> sort column
            let headers = app.hits.proc_headers.clone();
            for (r, key) in headers {
                if hit(r, col, row) {
                    app.toggle_sort_column(key);
                    return;
                }
            }

            // 7. Process table rows (1st click selects, 2nd click on same row opens CommandScreen)
            let proc_rows = app.hits.proc_rows.clone();
            for (r, idx) in proc_rows {
                if hit(r, col, row) {
                    if app.last_click_proc == Some(idx) && app.proc_selected == idx {
                        if let Some(p) = app.visible_processes().get(idx).cloned() {
                            app.open_command_modal(&p, None, true);
                        }
                        app.last_click_proc = None;
                    } else {
                        app.proc_selected = idx;
                        app.last_click_proc = Some(idx);
                    }
                    return;
                }
            }

            // 8. Overview / Storage filesystem rows -> open DiskScreen
            let fs_rows = app.hits.fs_rows.clone();
            for (r, mount) in fs_rows {
                if hit(r, col, row) {
                    app.open_disk_modal(PathBuf::from(mount));
                    return;
                }
            }
            let st_fs = app.hits.storage_fs_rows.clone();
            for (r, mount) in st_fs {
                if hit(r, col, row) {
                    app.open_disk_modal(PathBuf::from(mount));
                    return;
                }
            }

            // 9. GPU process rows
            let gp_rows = app.hits.gpu_proc_rows.clone();
            for (r, idx) in gp_rows {
                if hit(r, col, row) {
                    app.gpu_proc_selected = idx;
                    return;
                }
            }
        }
        _ => {}
    }
}

fn handle_modal_scroll(app: &mut TuiApp, delta: isize) {
    match app.modal {
        Modal::DiskUsage(ref mut d) => {
            let max = d.entries.len().saturating_sub(1);
            d.selected = (d.selected as isize + delta).clamp(0, max as isize) as usize;
        }
        Modal::History(ref mut h) => {
            let max = h.points.len().saturating_sub(1);
            h.selected = (h.selected as isize + delta).clamp(0, max as isize) as usize;
        }
        Modal::Alerts(ref mut a) => {
            let max = a.events.len().saturating_sub(1);
            a.selected = (a.selected as isize + delta).clamp(0, max as isize) as usize;
        }
        Modal::Settings(ref mut s) => {
            let max = s.fields.len().saturating_sub(1);
            s.selected = (s.selected as isize + delta).clamp(0, max as isize) as usize;
        }
        Modal::Tools { ref mut selected } => {
            *selected = (*selected as isize + delta).clamp(0, 7) as usize;
        }
        _ => {}
    }
}

fn move_selection(app: &mut TuiApp, delta: isize) {
    match app.page {
        Page::Overview | Page::Processes => {
            let max_idx = app.visible_processes().len().saturating_sub(1);
            app.proc_selected = (app.proc_selected as isize + delta).clamp(0, max_idx as isize) as usize;
        }
        Page::Cpu => {
            let max_idx = app
                .snapshot
                .as_ref()
                .and_then(|s| s["cpu"]["per_core"].as_array())
                .map(|a| a.len().saturating_sub(1))
                .unwrap_or(0);
            app.cpu_selected = (app.cpu_selected as isize + delta).clamp(0, max_idx as isize) as usize;
        }
        Page::Gpu => {
            let max_idx = app.gpu_process_rows().len().saturating_sub(1);
            app.gpu_proc_selected = (app.gpu_proc_selected as isize + delta).clamp(0, max_idx as isize) as usize;
        }
        Page::Storage => {
            let max_idx = app
                .snapshot
                .as_ref()
                .and_then(|s| s["disks"].as_array())
                .map(|a| a.len().saturating_sub(1))
                .unwrap_or(0);
            app.disk_selected = (app.disk_selected as isize + delta).clamp(0, max_idx as isize) as usize;
        }
        Page::Hardware => {
            app.hardware_scroll = (app.hardware_scroll as isize + delta).clamp(0, 18) as usize;
        }
    }
}

fn close_modal(app: &mut TuiApp) {
    if let Modal::DiskUsage(ref d) = app.modal {
        d.cancel.store(true, Ordering::Relaxed);
    }
    app.modal = Modal::None;
}

fn handle_key(app: &mut TuiApp, key: KeyEvent) {
    if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
        if !app.swap_clear_running {
            app.should_quit = true;
        }
        return;
    }

    if !matches!(app.modal, Modal::None) {
        handle_modal_key(app, key);
        return;
    }

    if app.search_mode {
        match key.code {
            KeyCode::Esc => {
                app.search_query.clear();
                app.search_mode = false;
                app.proc_selected = 0;
            }
            KeyCode::Enter => {
                app.search_mode = false;
            }
            KeyCode::Backspace => {
                app.search_query.pop();
                app.proc_selected = 0;
            }
            KeyCode::Char(c) => {
                app.search_query.push(c);
                app.proc_selected = 0;
            }
            _ => {}
        }
        return;
    }

    // Exact Python sysmon/app.py keybindings
    match key.code {
        KeyCode::Char('q') | KeyCode::Char('Q') => {
            if !app.swap_clear_running {
                app.should_quit = true;
            }
        }
        KeyCode::Char('1') => app.page = Page::Overview,
        KeyCode::Char('2') => app.page = Page::Cpu,
        KeyCode::Char('3') => app.page = Page::Processes,
        KeyCode::Char('4') => app.page = Page::Gpu,
        KeyCode::Char('5') => app.page = Page::Storage,
        KeyCode::Char('6') => app.page = Page::Hardware,
        KeyCode::Tab => app.page = Page::from_index((app.page as usize + 1) % Page::ALL.len()),
        KeyCode::BackTab => {
            app.page = Page::from_index((app.page as usize + Page::ALL.len() - 1) % Page::ALL.len())
        }
        KeyCode::Char(' ') => {
            app.paused = !app.paused;
            if !app.paused {
                app.refresh();
            }
        }
        KeyCode::Char('/') => {
            if !matches!(app.page, Page::Overview | Page::Processes) {
                app.page = Page::Processes;
            }
            app.search_mode = true;
        }
        KeyCode::Esc => {
            app.search_query.clear();
            app.banner_msg.clear();
        }
        KeyCode::Char('b') | KeyCode::Char('B') => app.core_by_busy = !app.core_by_busy,
        KeyCode::Char('u') | KeyCode::Char('U') => app.busy_only = !app.busy_only,
        KeyCode::Char('c') | KeyCode::Char('C') => {
            app.sort_by = SortBy::Cpu;
            app.sort_desc = true;
        }
        KeyCode::Char('m') | KeyCode::Char('M') => {
            app.sort_by = SortBy::Memory;
            app.sort_desc = true;
        }
        KeyCode::Char('t') | KeyCode::Char('T') => {
            app.tree_mode = !app.tree_mode;
            app.page = Page::Processes;
            app.proc_selected = 0;
            app.banner_msg = if app.tree_mode {
                if app.is_zh() { "程序樹" } else { "Process tree" }.into()
            } else {
                if app.is_zh() { "程序清單" } else { "Process list" }.into()
            };
        }
        KeyCode::Char('l') | KeyCode::Char('L') => app.toggle_language(),
        KeyCode::Char('k') | KeyCode::Char('K') => app.open_kill_confirm(true),
        KeyCode::Char('d') | KeyCode::Char('D') => app.open_process_inspect(),
        KeyCode::Char('v') | KeyCode::Char('V') => app.open_swap_modal(),
        KeyCode::Char('h') | KeyCode::Char('H') => app.open_history_modal(),
        KeyCode::Char('a') | KeyCode::Char('A') => app.open_alerts_modal(),
        KeyCode::Char('s') | KeyCode::Char('S') => app.open_settings_modal(),
        KeyCode::Char('w') | KeyCode::Char('W') => app.launch_web_dashboard(),
        KeyCode::F(2) => app.modal = Modal::Tools { selected: 0 },
        KeyCode::Char('?') => app.modal = Modal::Help,
        KeyCode::Char('[') => app.cycle_host(-1),
        KeyCode::Char(']') => app.cycle_host(1),
        KeyCode::Down => move_selection(app, 1),
        KeyCode::Up => move_selection(app, -1),
        KeyCode::PageDown => move_selection(app, 10),
        KeyCode::PageUp => move_selection(app, -10),
        KeyCode::Home => match app.page {
            Page::Overview | Page::Processes => app.proc_selected = 0,
            Page::Cpu => app.cpu_selected = 0,
            Page::Gpu => app.gpu_proc_selected = 0,
            Page::Storage => app.disk_selected = 0,
            Page::Hardware => app.hardware_scroll = 0,
        },
        KeyCode::Enter => match app.page {
            Page::Overview | Page::Processes => {
                if let Some(p) = app.selected_process() {
                    app.open_command_modal(&p, None, true);
                }
            }
            Page::Gpu => {
                let gp = app.gpu_process_rows();
                if let Some((dev, p)) = gp.get(app.gpu_proc_selected.min(gp.len().saturating_sub(1))) {
                    app.open_command_modal(p, Some(*dev), false);
                }
            }
            Page::Storage => {
                if let Some(mount) = app
                    .snapshot
                    .as_ref()
                    .and_then(|s| s["disks"].as_array())
                    .and_then(|a| a.get(app.disk_selected))
                    .and_then(|d| d["mount"].as_str().or_else(|| d["mountpoint"].as_str()))
                    .map(|s| s.to_string())
                {
                    app.open_disk_modal(PathBuf::from(mount));
                }
            }
            _ => {}
        },
        _ => {}
    }
}

fn handle_modal_key(app: &mut TuiApp, key: KeyEvent) {
    if key.code == KeyCode::Esc {
        if let Modal::Settings(ref mut s) = app.modal {
            if s.editing {
                s.editing = false;
                return;
            }
        }
        close_modal(app);
        return;
    }

    match app.modal.clone() {
        Modal::None => {}
        Modal::Command(ref cmd) => match key.code {
            KeyCode::Char('k') | KeyCode::Char('K') => {
                if cmd.kill_pid.is_some() {
                    app.open_kill_confirm(true);
                }
            }
            KeyCode::Char('d') | KeyCode::Char('D') => {
                app.modal = Modal::None;
                app.open_process_inspect();
            }
            KeyCode::Enter => app.modal = Modal::None,
            _ => {}
        },
        Modal::Help => {
            if matches!(key.code, KeyCode::Char('q') | KeyCode::Enter | KeyCode::Char('?')) {
                app.modal = Modal::None;
            }
        }
        Modal::KillConfirm { .. } => match key.code {
            KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => app.execute_kill(),
            KeyCode::Char('n') | KeyCode::Char('N') => app.modal = Modal::None,
            _ => {}
        },
        Modal::ProcessInspect { .. } => match key.code {
            KeyCode::Char('t') => app.execute_inspect_action("terminate", None),
            KeyCode::Char('k') => app.execute_inspect_action("kill", None),
            KeyCode::Char('p') => app.execute_inspect_action("suspend", None),
            KeyCode::Char('r') => app.execute_inspect_action("resume", None),
            KeyCode::Char('+') => app.execute_inspect_action("priority", Some("low")),
            KeyCode::Char('-') => app.execute_inspect_action("priority", Some("high")),
            _ => {}
        },
        Modal::DiskUsage(ref d) => match key.code {
            KeyCode::Down => {
                if let Modal::DiskUsage(ref mut dm) = app.modal {
                    if !dm.entries.is_empty() {
                        dm.selected = (dm.selected + 1).min(dm.entries.len() - 1);
                    }
                }
            }
            KeyCode::Up => {
                if let Modal::DiskUsage(ref mut dm) = app.modal {
                    dm.selected = dm.selected.saturating_sub(1);
                }
            }
            KeyCode::Enter => {
                if let Some(entry) = d.entries.get(d.selected) {
                    if entry.directory {
                        app.disk_modal_navigate(PathBuf::from(&entry.path));
                    }
                }
            }
            KeyCode::Backspace => {
                if d.current != d.root {
                    if let Some(parent) = d.current.parent() {
                        app.disk_modal_navigate(parent.to_path_buf());
                    }
                }
            }
            KeyCode::Char('r') => {
                let cur = d.current.clone();
                app.disk_modal_navigate(cur);
            }
            _ => {}
        },
        Modal::Swap(ref sw) => {
            if sw.confirm {
                match key.code {
                    KeyCode::Char('y') | KeyCode::Char('Y') => app.execute_swap_clear(),
                    KeyCode::Char('n') | KeyCode::Char('N') => {
                        if let Modal::Swap(ref mut s) = app.modal {
                            s.confirm = false;
                        }
                    }
                    _ => {}
                }
            } else {
                match key.code {
                    KeyCode::Char('c') if sw.can_clear => {
                        if let Modal::Swap(ref mut s) = app.modal {
                            s.confirm = true;
                        }
                    }
                    KeyCode::Char('r') => app.open_swap_modal(),
                    _ => {}
                }
            }
        }
        Modal::History(_) => match key.code {
            KeyCode::Char('1') => update_history_window(app, 0),
            KeyCode::Char('2') => update_history_window(app, 1),
            KeyCode::Char('3') => update_history_window(app, 2),
            KeyCode::Char('4') => update_history_window(app, 3),
            KeyCode::Down => {
                if let Modal::History(ref mut h) = app.modal {
                    h.selected = h.selected.saturating_sub(1);
                }
            }
            KeyCode::Up => {
                if let Modal::History(ref mut h) = app.modal {
                    if h.selected + 1 < h.points.len() {
                        h.selected += 1;
                    }
                }
            }
            _ => {}
        },
        Modal::Alerts(_) => match key.code {
            KeyCode::Char('f') => {
                if let Modal::Alerts(ref mut a) = app.modal {
                    a.active_only = !a.active_only;
                }
                app.reload_alerts();
            }
            KeyCode::Down => {
                if let Modal::Alerts(ref mut a) = app.modal {
                    if !a.events.is_empty() {
                        a.selected = (a.selected + 1).min(a.events.len() - 1);
                    }
                }
            }
            KeyCode::Up => {
                if let Modal::Alerts(ref mut a) = app.modal {
                    a.selected = a.selected.saturating_sub(1);
                }
            }
            KeyCode::Enter => app.ack_selected_alert(),
            _ => {}
        },
        Modal::Settings(ref st) => {
            if st.editing {
                match key.code {
                    KeyCode::Enter => {
                        if let Modal::Settings(ref mut s) = app.modal {
                            let val = s.edit_buf.clone();
                            let idx = s.selected;
                            if let Some(f) = s.fields.get_mut(idx) {
                                f.1 = val;
                            }
                            s.editing = false;
                        }
                    }
                    KeyCode::Backspace => {
                        if let Modal::Settings(ref mut s) = app.modal {
                            s.edit_buf.pop();
                        }
                    }
                    KeyCode::Char(c) => {
                        if let Modal::Settings(ref mut s) = app.modal {
                            s.edit_buf.push(c);
                        }
                    }
                    _ => {}
                }
            } else {
                match key.code {
                    KeyCode::Down => {
                        if let Modal::Settings(ref mut s) = app.modal {
                            if !s.fields.is_empty() {
                                s.selected = (s.selected + 1).min(s.fields.len() - 1);
                            }
                        }
                    }
                    KeyCode::Up => {
                        if let Modal::Settings(ref mut s) = app.modal {
                            s.selected = s.selected.saturating_sub(1);
                        }
                    }
                    KeyCode::Enter => {
                        if let Modal::Settings(ref mut s) = app.modal {
                            let idx = s.selected;
                            if let Some((_, v)) = s.fields.get(idx) {
                                s.edit_buf = v.clone();
                                s.editing = true;
                            }
                        }
                    }
                    KeyCode::Char('s') | KeyCode::Char('S') => app.save_settings_modal(),
                    _ => {}
                }
            }
        }
        Modal::Tools { selected } => match key.code {
            KeyCode::Down => {
                app.modal = Modal::Tools {
                    selected: (selected + 1).min(7),
                };
            }
            KeyCode::Up => {
                app.modal = Modal::Tools {
                    selected: selected.saturating_sub(1),
                };
            }
            KeyCode::Enter => activate_tool(app, selected),
            KeyCode::Char('d') | KeyCode::Char('D') => activate_tool(app, 0),
            KeyCode::Char('t') | KeyCode::Char('T') => activate_tool(app, 1),
            KeyCode::Char('v') | KeyCode::Char('V') => activate_tool(app, 2),
            KeyCode::Char('h') | KeyCode::Char('H') => activate_tool(app, 3),
            KeyCode::Char('a') | KeyCode::Char('A') => activate_tool(app, 4),
            KeyCode::Char('s') | KeyCode::Char('S') => activate_tool(app, 5),
            KeyCode::Char('w') | KeyCode::Char('W') => activate_tool(app, 6),
            KeyCode::Char('?') => activate_tool(app, 7),
            _ => {}
        },
    }
}

fn activate_tool(app: &mut TuiApp, idx: usize) {
    app.modal = Modal::None;
    match idx {
        0 => app.open_process_inspect(),
        1 => {
            app.tree_mode = !app.tree_mode;
            app.page = Page::Processes;
        }
        2 => app.open_swap_modal(),
        3 => app.open_history_modal(),
        4 => app.open_alerts_modal(),
        5 => app.open_settings_modal(),
        6 => app.launch_web_dashboard(),
        _ => app.modal = Modal::Help,
    }
}

fn update_history_window(app: &mut TuiApp, idx: usize) {
    if let Modal::History(mut h) = app.modal.clone() {
        h.window_idx = idx;
        app.load_history_points(&mut h);
        app.modal = Modal::History(h);
    }
}
