//! Interactive TUI powered by ratatui + crossterm (keyboard + mouse + all modals).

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
    KeyModifiers, MouseEvent, MouseEventKind,
};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::backend::CrosstermBackend;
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
            .draw(|f| draw_ui(f, &app))
            .map_err(|e| format!("Draw error: {e}"))?;

        let tick_ms = (app.settings.interval * 500.0).clamp(100.0, 500.0) as u64;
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
    if !matches!(app.modal, Modal::None) {
        return;
    }
    match mouse.kind {
        MouseEventKind::ScrollDown => move_selection(app, 1),
        MouseEventKind::ScrollUp => move_selection(app, -1),
        MouseEventKind::Down(_) => {
            // Row 1 is the tab bar
            if mouse.row == 1 {
                let idx = (mouse.column as usize) / 14;
                if idx < Page::ALL.len() {
                    app.page = Page::from_index(idx);
                }
            }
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
        Page::Storage => {
            let max_idx = app.snapshot.as_ref()
                .and_then(|s| s["disks"].as_array())
                .map(|a| a.len().saturating_sub(1))
                .unwrap_or(0);
            app.disk_selected = (app.disk_selected as isize + delta).clamp(0, max_idx as isize) as usize;
        }
        _ => {}
    }
}

fn handle_key(app: &mut TuiApp, key: KeyEvent) {
    if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
        app.should_quit = true;
        return;
    }
    if !matches!(app.modal, Modal::None) {
        handle_modal_key(app, key);
        return;
    }
    if app.search_mode {
        match key.code {
            KeyCode::Esc => { app.search_mode = false; app.search_query.clear(); app.proc_selected = 0; }
            KeyCode::Enter => { app.search_mode = false; }
            KeyCode::Backspace => { app.search_query.pop(); app.proc_selected = 0; }
            KeyCode::Char(c) => { app.search_query.push(c); app.proc_selected = 0; }
            _ => {}
        }
        return;
    }

    match key.code {
        KeyCode::Char('q') => app.should_quit = true,
        KeyCode::Char('1') => app.page = Page::Overview,
        KeyCode::Char('2') => app.page = Page::Cpu,
        KeyCode::Char('3') => app.page = Page::Processes,
        KeyCode::Char('4') => app.page = Page::Gpu,
        KeyCode::Char('5') => app.page = Page::Storage,
        KeyCode::Char('6') => app.page = Page::Hardware,
        KeyCode::Tab => app.page = Page::from_index((app.page as usize + 1) % Page::ALL.len()),
        KeyCode::BackTab => app.page = Page::from_index((app.page as usize + Page::ALL.len() - 1) % Page::ALL.len()),
        KeyCode::Up | KeyCode::Char('k') if app.page == Page::Storage => move_selection(app, -1),
        KeyCode::Up => move_selection(app, -1),
        KeyCode::Down | KeyCode::Char('j') => move_selection(app, 1),
        KeyCode::PageUp => move_selection(app, -10),
        KeyCode::PageDown => move_selection(app, 10),
        KeyCode::Char(' ') => app.paused = !app.paused,
        KeyCode::Char('/') => { app.search_mode = true; if app.page != Page::Overview { app.page = Page::Processes; } }
        KeyCode::Esc => { app.search_query.clear(); app.banner_msg.clear(); }
        KeyCode::Char('t') => app.tree_mode = !app.tree_mode,
        KeyCode::Char('b') => app.core_by_busy = !app.core_by_busy,
        KeyCode::Char('c') => set_sort(app, SortBy::Cpu),
        KeyCode::Char('m') => set_sort(app, SortBy::Memory),
        KeyCode::Char('s') => set_sort(app, SortBy::Swap),
        KeyCode::Char('n') => set_sort(app, SortBy::Net),
        KeyCode::Char('p') => set_sort(app, SortBy::Pid),
        KeyCode::Char('l') => app.toggle_language(),
        KeyCode::Char('[') => app.cycle_host(-1),
        KeyCode::Char(']') => app.cycle_host(1),
        KeyCode::Char('i') => app.open_process_inspect(),
        KeyCode::Char('k') => app.open_kill_confirm(false),
        KeyCode::Char('K') => app.open_kill_confirm(true),
        KeyCode::Enter => {
            if app.page == Page::Storage {
                if let Some(mp) = app.snapshot.as_ref()
                    .and_then(|s| s["disks"].as_array())
                    .and_then(|a| a.get(app.disk_selected))
                    .and_then(|d| d["mount"].as_str())
                {
                    app.open_disk_usage(PathBuf::from(mp));
                }
            } else {
                app.open_process_inspect();
            }
        }
        KeyCode::Char('d') => {
            let mp = app.snapshot.as_ref()
                .and_then(|s| s["disks"].as_array())
                .and_then(|a| a.get(app.disk_selected).or_else(|| a.first()))
                .and_then(|d| d["mount"].as_str())
                .unwrap_or("/");
            app.open_disk_usage(PathBuf::from(mp));
        }
        KeyCode::Char('w') => app.open_swap_modal(),
        KeyCode::Char('h') => app.open_history_modal(),
        KeyCode::Char('a') => app.open_alerts_modal(),
        KeyCode::Char('g') => app.open_settings_modal(),
        KeyCode::Char('o') => app.modal = Modal::Tools { selected: 0 },
        KeyCode::Char('?') => app.modal = Modal::Help,
        _ => {}
    }
}

fn set_sort(app: &mut TuiApp, by: SortBy) {
    if app.sort_by == by {
        app.sort_desc = !app.sort_desc;
    } else {
        app.sort_by = by;
        app.sort_desc = !matches!(by, SortBy::Pid | SortBy::Name);
    }
}

fn handle_modal_key(app: &mut TuiApp, key: KeyEvent) {
    // Handle Settings text-editing mode first
    if let Modal::Settings(ref mut s) = app.modal {
        if s.editing {
            match key.code {
                KeyCode::Esc => { s.editing = false; }
                KeyCode::Enter => {
                    if let Some((_, ref mut v)) = s.fields.get_mut(s.selected) {
                        *v = s.edit_buf.clone();
                    }
                    s.editing = false;
                }
                KeyCode::Backspace => { s.edit_buf.pop(); }
                KeyCode::Char(c) => { s.edit_buf.push(c); }
                _ => {}
            }
            return;
        }
    }

    if key.code == KeyCode::Esc {
        if let Modal::DiskUsage(ref d) = app.modal {
            d.cancel.store(true, Ordering::SeqCst);
        }
        app.modal = Modal::None;
        return;
    }

    match &mut app.modal {
        Modal::ProcessInspect { .. } => match key.code {
            KeyCode::Char('s') => app.run_process_action("suspend", None),
            KeyCode::Char('r') => app.run_process_action("resume", None),
            KeyCode::Char('t') => app.run_process_action("terminate", None),
            KeyCode::Char('k') => app.run_process_action("kill", None),
            KeyCode::Char('+') | KeyCode::Char('=') => app.run_process_action("renice", Some("higher")),
            KeyCode::Char('-') => app.run_process_action("renice", Some("lower")),
            _ => {}
        },
        Modal::KillConfirm { .. } => match key.code {
            KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => app.confirm_kill(),
            KeyCode::Char('n') | KeyCode::Char('N') => app.modal = Modal::None,
            _ => {}
        },
        Modal::DiskUsage(d) => match key.code {
            KeyCode::Up => d.selected = d.selected.saturating_sub(1),
            KeyCode::Down => if !d.entries.is_empty() { d.selected = (d.selected + 1).min(d.entries.len() - 1); }
            KeyCode::Enter => {
                if let Some(ent) = d.entries.get(d.selected).filter(|e| e.directory) {
                    let next = ent.path.clone();
                    app.drill_disk_usage(next);
                }
            }
            KeyCode::Backspace => {
                if d.current != d.root {
                    if let Some(parent) = d.current.parent().map(|p| p.to_path_buf()) {
                        app.drill_disk_usage(parent);
                    }
                }
            }
            _ => {}
        },
        Modal::Swap(s) => match key.code {
            KeyCode::Char('c') if s.can_clear && !s.confirm => s.confirm = true,
            KeyCode::Char('y') | KeyCode::Char('Y') if s.confirm => app.run_swap_clear(),
            KeyCode::Char('n') | KeyCode::Char('N') if s.confirm => s.confirm = false,
            _ => {}
        },
        Modal::History(h) => match key.code {
            KeyCode::Char('1') => { h.window_idx = 0; app.reload_history(); }
            KeyCode::Char('2') => { h.window_idx = 1; app.reload_history(); }
            KeyCode::Char('3') => { h.window_idx = 2; app.reload_history(); }
            KeyCode::Char('4') => { h.window_idx = 3; app.reload_history(); }
            KeyCode::Up => h.selected = h.selected.saturating_sub(1),
            KeyCode::Down => if !h.points.is_empty() { h.selected = (h.selected + 1).min(h.points.len() - 1); }
            KeyCode::Enter => app.inspect_history_point(),
            _ => {}
        },
        Modal::Alerts(a) => match key.code {
            KeyCode::Up => a.selected = a.selected.saturating_sub(1),
            KeyCode::Down => if !a.events.is_empty() { a.selected = (a.selected + 1).min(a.events.len() - 1); }
            KeyCode::Char('f') => { a.active_only = !a.active_only; app.reload_alerts(); }
            KeyCode::Char('a') | KeyCode::Enter => app.ack_selected_alert(),
            _ => {}
        },
        Modal::Settings(s) => match key.code {
            KeyCode::Up => s.selected = s.selected.saturating_sub(1),
            KeyCode::Down => if !s.fields.is_empty() { s.selected = (s.selected + 1).min(s.fields.len() - 1); }
            KeyCode::Enter => {
                if let Some((_, v)) = s.fields.get(s.selected) {
                    s.edit_buf = v.clone();
                    s.editing = true;
                }
            }
            KeyCode::Char('s') => app.save_settings_modal(),
            KeyCode::Char('t') => app.test_webhook_modal(),
            _ => {}
        },
        Modal::Tools { selected } => match key.code {
            KeyCode::Up => *selected = selected.saturating_sub(1),
            KeyCode::Down => *selected = (*selected + 1).min(5),
            KeyCode::Enter => {
                let idx = *selected;
                app.modal = Modal::None;
                match idx {
                    0 => app.open_history_modal(),
                    1 => app.open_alerts_modal(),
                    2 => app.open_swap_modal(),
                    3 => app.open_disk_usage(PathBuf::from("/")),
                    4 => app.open_settings_modal(),
                    5 => app.toggle_language(),
                    _ => {}
                }
            }
            _ => {}
        },
        Modal::Help | Modal::None => {
            if matches!(key.code, KeyCode::Char('q') | KeyCode::Enter | KeyCode::Char('?')) {
                app.modal = Modal::None;
            }
        }
    }
}
