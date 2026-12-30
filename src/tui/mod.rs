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
use unicode_segmentation::UnicodeSegmentation;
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
        let _ = execute!(io::stdout(), DisableMouseCapture, LeaveAlternateScreen);
        let _ = io::Write::flush(&mut io::stdout());
        // Drain any in-flight mouse/key escape sequences while still in raw mode
        // so trailing SGR sequences (e.g. `2;col;rowm`) never leak into the shell.
        if tty_hangup() {
            let _ = disable_raw_mode();
            return;
        }
        let deadline = Instant::now() + Duration::from_millis(50);
        while Instant::now() < deadline && !tty_hangup() {
            let rem = deadline.saturating_duration_since(Instant::now());
            if event::poll(rem.min(Duration::from_millis(10))).unwrap_or(false) {
                let _ = event::read();
            } else {
                break;
            }
        }
        let _ = disable_raw_mode();
    }
}


#[cfg(unix)]
static SIGHUP_RECEIVED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(unix)]
extern "C" fn handle_sighup(_sig: libc::c_int) {
    SIGHUP_RECEIVED.store(true, std::sync::atomic::Ordering::SeqCst);
}

#[cfg(unix)]
fn install_sighup_handler() {
    SIGHUP_RECEIVED.store(false, std::sync::atomic::Ordering::SeqCst);
    unsafe {
        let mut sa: libc::sigaction = std::mem::zeroed();
        sa.sa_sigaction = handle_sighup as *const () as libc::sighandler_t;
        // Explicitly omit SA_RESTART so blocking poll() wakes immediately on SIGHUP.
        sa.sa_flags = 0;
        libc::sigemptyset(&mut sa.sa_mask);
        libc::sigaction(libc::SIGHUP, &sa, std::ptr::null_mut());
    }
}

#[cfg(unix)]
fn tty_hangup() -> bool {
    if SIGHUP_RECEIVED.load(std::sync::atomic::Ordering::Relaxed) {
        return true;
    }
    unsafe {
        if libc::isatty(0) == 0 || libc::isatty(1) == 0 {
            return true;
        }
        let mut pfds = [
            libc::pollfd { fd: 0, events: 0, revents: 0 },
            libc::pollfd { fd: 1, events: 0, revents: 0 },
        ];
        if libc::poll(pfds.as_mut_ptr(), 2, 0) >= 0 {
            let err_mask = libc::POLLHUP | libc::POLLERR | libc::POLLNVAL;
            if (pfds[0].revents & err_mask) != 0 || (pfds[1].revents & err_mask) != 0 {
                return true;
            }
        }
    }
    false
}

/// Wait for terminal input without entering crossterm's blocking mio/epoll loop on Unix,
/// which can busy-spin at 100% CPU when the controlling PTY master closes (EPOLLHUP).
#[cfg(unix)]
fn poll_terminal_event(timeout: Duration) -> io::Result<bool> {
    if tty_hangup() {
        return Err(io::Error::new(io::ErrorKind::BrokenPipe, "tty hangup"));
    }
    if event::poll(Duration::ZERO)? {
        return Ok(true);
    }
    let timeout_ms = timeout.as_millis().min(i32::MAX as u128) as libc::c_int;
    let mut pfd = libc::pollfd {
        fd: 0,
        events: libc::POLLIN,
        revents: 0,
    };
    let rc = unsafe { libc::poll(&mut pfd, 1, timeout_ms) };
    if rc < 0 {
        let err = io::Error::last_os_error();
        if err.kind() == io::ErrorKind::Interrupted {
            if tty_hangup() {
                return Err(io::Error::new(io::ErrorKind::BrokenPipe, "tty hangup"));
            }
            return Ok(false);
        }
        return Err(err);
    }
    if rc == 0 {
        if tty_hangup() {
            return Err(io::Error::new(io::ErrorKind::BrokenPipe, "tty hangup"));
        }
        return Ok(false);
    }
    if (pfd.revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL)) != 0 {
        return Err(io::Error::new(io::ErrorKind::BrokenPipe, "tty hangup"));
    }
    if (pfd.revents & libc::POLLIN) != 0 {
        return event::poll(Duration::ZERO);
    }
    Ok(false)
}

#[cfg(not(unix))]
fn install_sighup_handler() {}

#[cfg(not(unix))]
fn tty_hangup() -> bool {
    false
}

#[cfg(not(unix))]
fn poll_terminal_event(timeout: Duration) -> io::Result<bool> {
    event::poll(timeout)
}

fn hit(rect: Rect, col: u16, row: u16) -> bool {
    col >= rect.x && col < rect.x + rect.width && row >= rect.y && row < rect.y + rect.height
}

#[cfg(windows)]
mod win_console {
    use super::*;

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct Coord {
        x: i16,
        y: i16,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct ConsoleFontInfoEx {
        cb_size: u32,
        n_font: u32,
        dw_font_size: Coord,
        font_family: u32,
        font_weight: u32,
        face_name: [u16; 32],
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct WinRect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn SetConsoleOutputCP(w_code_page_id: u32) -> i32;
        fn SetConsoleCP(w_code_page_id: u32) -> i32;
        fn GetStdHandle(n_std_handle: u32) -> isize;
        fn GetConsoleWindow() -> isize;
        fn GetCurrentConsoleFontEx(
            h_console_output: isize,
            b_maximum_window: i32,
            lp_console_current_font_ex: *mut ConsoleFontInfoEx,
        ) -> i32;
        fn SetCurrentConsoleFontEx(
            h_console_output: isize,
            b_maximum_window: i32,
            lp_console_current_font_ex: *mut ConsoleFontInfoEx,
        ) -> i32;
    }

    #[link(name = "user32")]
    extern "system" {
        fn GetForegroundWindow() -> isize;
        fn GetClassNameW(h_wnd: isize, lp_class_name: *mut u16, n_max_count: i32) -> i32;
        fn GetWindowRect(h_wnd: isize, lp_rect: *mut WinRect) -> i32;
        fn SetWindowPos(
            h_wnd: isize,
            h_wnd_insert_after: isize,
            x: i32,
            y: i32,
            cx: i32,
            cy: i32,
            u_flags: u32,
        ) -> i32;
        fn IsIconic(h_wnd: isize) -> i32;
        fn IsZoomed(h_wnd: isize) -> i32;
    }

    const STD_OUTPUT_HANDLE: u32 = (-11i32) as u32;
    const SWP_NOMOVE: u32 = 0x0002;
    const SWP_NOZORDER: u32 = 0x0004;
    const SWP_NOACTIVATE: u32 = 0x0010;

    fn find_terminal_hwnd(is_wt: bool) -> isize {
        unsafe {
            if is_wt {
                let fg = GetForegroundWindow();
                if fg != 0 {
                    let mut buf = [0u16; 128];
                    let len = GetClassNameW(fg, buf.as_mut_ptr(), buf.len() as i32);
                    if len > 0 {
                        let cls = String::from_utf16_lossy(&buf[..len as usize]);
                        if cls == "CASCADIA_HOSTING_WINDOW_CLASS" {
                            return fg;
                        }
                    }
                }
                0
            } else {
                GetConsoleWindow()
            }
        }
    }

    fn read_window_size(hwnd: isize) -> Option<(i32, i32)> {
        if hwnd == 0 {
            return None;
        }
        unsafe {
            if IsIconic(hwnd) != 0 {
                return None;
            }
            let mut r = WinRect::default();
            if GetWindowRect(hwnd, &mut r) == 0 {
                return None;
            }
            let w = r.right - r.left;
            let h = r.bottom - r.top;
            if (300..=7680).contains(&w) && (200..=4320).contains(&h) {
                Some((w, h))
            } else {
                None
            }
        }
    }

    fn read_conhost_font_size() -> Option<i16> {
        unsafe {
            let h = GetStdHandle(STD_OUTPUT_HANDLE);
            if h == 0 || h == -1 {
                return None;
            }
            let mut info = ConsoleFontInfoEx {
                cb_size: std::mem::size_of::<ConsoleFontInfoEx>() as u32,
                n_font: 0,
                dw_font_size: Coord::default(),
                font_family: 0,
                font_weight: 0,
                face_name: [0u16; 32],
            };
            if GetCurrentConsoleFontEx(h, 0, &mut info) != 0 {
                let sz = info.dw_font_size.y;
                if (8..=72).contains(&sz) {
                    return Some(sz);
                }
            }
            None
        }
    }

    pub struct WindowsConsoleState {
        hwnd: isize,
        is_wt: bool,
        last_w: Option<i32>,
        last_h: Option<i32>,
        last_font: Option<i16>,
        pub pending_save_at: Option<Instant>,
    }

    impl WindowsConsoleState {
        pub fn init(settings: &Settings) -> Self {
            let is_wt = std::env::var_os("WT_SESSION").is_some();
            unsafe {
                let _ = SetConsoleOutputCP(65001);
                let _ = SetConsoleCP(65001);
                if !is_wt {
                    let h = GetStdHandle(STD_OUTPUT_HANDLE);
                    if h != 0 && h != -1 {
                        let target_font = settings.font_size.unwrap_or(18).clamp(8, 72);
                        for face in ["Cascadia Mono", "Consolas"] {
                            let mut info = ConsoleFontInfoEx {
                                cb_size: std::mem::size_of::<ConsoleFontInfoEx>() as u32,
                                n_font: 0,
                                dw_font_size: Coord { x: 0, y: target_font },
                                font_family: 0x36,
                                font_weight: 400,
                                face_name: [0u16; 32],
                            };
                            for (i, u) in face.encode_utf16().take(31).enumerate() {
                                info.face_name[i] = u;
                            }
                            if SetCurrentConsoleFontEx(h, 0, &mut info) != 0 {
                                break;
                            }
                        }
                    }
                }
            }
            let hwnd = find_terminal_hwnd(is_wt);
            if hwnd != 0 {
                if let (Some(w), Some(h)) = (settings.window_width, settings.window_height) {
                    unsafe {
                        if IsZoomed(hwnd) == 0 && IsIconic(hwnd) == 0 {
                            let _ = SetWindowPos(
                                hwnd,
                                0,
                                0,
                                0,
                                w.clamp(300, 7680),
                                h.clamp(200, 4320),
                                SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
                            );
                        }
                    }
                }
            }
            let cur_size = read_window_size(hwnd);
            let cur_font = if is_wt { None } else { read_conhost_font_size() };
            Self {
                hwnd,
                is_wt,
                last_w: cur_size.map(|s| s.0),
                last_h: cur_size.map(|s| s.1),
                last_font: cur_font,
                pending_save_at: None,
            }
        }

        pub fn note_resize(&mut self) {
            self.pending_save_at = Some(Instant::now() + Duration::from_millis(600));
        }

        pub fn flush_if_due(&mut self, force: bool) {
            if !force {
                let Some(due) = self.pending_save_at else { return };
                if Instant::now() < due {
                    return;
                }
            }
            self.pending_save_at = None;
            let cur_size = read_window_size(self.hwnd);
            let cur_font = if self.is_wt { None } else { read_conhost_font_size() };
            let mut patch = serde_json::Map::new();
            if let Some((w, h)) = cur_size {
                if self.last_w != Some(w) || self.last_h != Some(h) {
                    patch.insert("window_width".into(), serde_json::json!(w));
                    patch.insert("window_height".into(), serde_json::json!(h));
                    self.last_w = Some(w);
                    self.last_h = Some(h);
                }
            }
            if let Some(f) = cur_font {
                if self.last_font != Some(f) {
                    patch.insert("font_size".into(), serde_json::json!(f));
                    self.last_font = Some(f);
                }
            }
            if !patch.is_empty() {
                let _ = crate::settings::save_settings_to(
                    &crate::settings::config_path(),
                    &serde_json::Value::Object(patch),
                );
            }
        }
    }
}

fn to_ct_color(c: ratatui::style::Color) -> crossterm::style::Color {
    match c {
        ratatui::style::Color::Rgb(r, g, b) => crossterm::style::Color::Rgb { r, g, b },
        ratatui::style::Color::Indexed(i) => crossterm::style::Color::AnsiValue(i),
        _ => crossterm::style::Color::Reset,
    }
}

/// Wipe and contiguously repaint sparkline plot rows inside a synchronized frame.
/// Prevents 1px vertical ghosting in terminals (e.g. Windows Terminal / DirectWrite /
/// CJK fallback fonts) when partial Unicode block glyphs (`▁..█`) scroll left under
/// Ratatui's sparse cell-diff renderer.
fn repaint_sparklines<W: io::Write>(
    w: &mut W,
    rows: &[crate::tui::state::SparklineRow],
) -> io::Result<()> {
    use crossterm::cursor::MoveTo;
    use crossterm::queue;
    use crossterm::style::{Print, ResetColor, SetBackgroundColor, SetForegroundColor};

    let bg = to_ct_color(render::BG);
    for row in rows {
        if row.clear_width == 0 {
            continue;
        }
        let fg = to_ct_color(row.color);
        let blanks = " ".repeat(row.clear_width as usize);
        queue!(
            w,
            MoveTo(row.x, row.y),
            SetBackgroundColor(bg),
            Print(&blanks),
            MoveTo(row.x, row.y),
            SetForegroundColor(fg),
            SetBackgroundColor(bg),
            Print(&row.cells),
        )?;
    }
    queue!(w, ResetColor)?;
    w.flush()
}

pub fn run_tui(settings: Settings, demo_gpus: usize) -> Result<(), String> {
    #[cfg(windows)]
    let mut win_console = win_console::WindowsConsoleState::init(&settings);

    let controller = MonitorController::new(Some(settings.clone()), demo_gpus)?;
    controller.start();

    enable_raw_mode().map_err(|e| format!("Failed to enable raw mode: {e}"))?;
    let mut stdout = io::stdout();
    execute!(
        stdout,
        EnterAlternateScreen,
        EnableMouseCapture,
        crossterm::terminal::SetTitle("vital")
    )
    .map_err(|e| format!("Failed to enter alternate screen: {e}"))?;
    install_sighup_handler();
    let _guard = TerminalGuard;

    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend).map_err(|e| format!("Terminal init failed: {e}"))?;
    let mut app = TuiApp::new(controller.clone(), settings);
    app.refresh();

    let mut last_tick = Instant::now();
    let mut needs_redraw = true;
    loop {
        if tty_hangup() {
            break;
        }
        if needs_redraw {
            app.expire_banner();
            let _ = execute!(
                terminal.backend_mut(),
                crossterm::terminal::BeginSynchronizedUpdate
            );
            let draw_res = terminal.draw(|f| draw_ui(f, &mut app)).map(|_| ());
            if draw_res.is_ok()
                && matches!(app.modal, Modal::None)
                && !app.hits.sparkline_rows.is_empty()
            {
                let _ = repaint_sparklines(terminal.backend_mut(), &app.hits.sparkline_rows);
            }
            let _ = execute!(
                terminal.backend_mut(),
                crossterm::terminal::EndSynchronizedUpdate
            );
            draw_res.map_err(|e| format!("Draw error: {e}"))?;
            needs_redraw = false;
        }

        let is_scanning = matches!(app.modal, Modal::DiskUsage(ref d) if d.scanning) || app.swap_clear_running;
        let tick_ms = if app.snapshot.is_none() {
            50
        } else if is_scanning {
            150
        } else {
            (app.settings.interval * 1000.0).clamp(250.0, 1000.0) as u64
        };
        let timeout = Duration::from_millis(tick_ms).saturating_sub(last_tick.elapsed());
        match poll_terminal_event(timeout) {
            Ok(true) => loop {
                if tty_hangup() {
                    app.should_quit = true;
                    break;
                }
                match event::read() {
                    Ok(Event::Key(key)) if matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) => {
                        handle_key(&mut app, key);
                        needs_redraw = true;
                    }
                    Ok(Event::Mouse(mouse)) => {
                        if !matches!(mouse.kind, MouseEventKind::Moved) {
                            handle_mouse(&mut app, mouse);
                            needs_redraw = true;
                        }
                    }
                    Ok(Event::Resize(_, _)) => {
                        #[cfg(windows)]
                        win_console.note_resize();
                        needs_redraw = true;
                    }
                    Ok(_) => {}
                    Err(_) => {
                        app.should_quit = true;
                        break;
                    }
                }
                if app.should_quit || !event::poll(Duration::ZERO).unwrap_or(false) {
                    break;
                }
            },
            Ok(false) => {
                if tty_hangup() {
                    break;
                }
            }
            Err(_) => break,
        }
        if last_tick.elapsed() >= Duration::from_millis(tick_ms) {
            app.refresh();
            last_tick = Instant::now();
            needs_redraw = true;
        }
        if app.pending_sudo_swap_clear {
            app.pending_sudo_swap_clear = false;
            let authorized = authorize_sudo_swap_clear(&mut terminal, &mut app);
            if authorized {
                app.start_swap_clear_async();
            }
            needs_redraw = true;
        }
        #[cfg(windows)]
        win_console.flush_if_due(false);
        if app.should_quit {
            break;
        }
    }

    #[cfg(windows)]
    win_console.flush_if_due(true);
    controller.close();
    Ok(())
}

fn handle_mouse(app: &mut TuiApp, mouse: MouseEvent) {
    let col = mouse.column;
    let row = mouse.row;

    // Right-click on main screen quits on release (matches Python events.Click),
    // right-click inside modal dismisses modal. Consume Down/Drag so the release
    // SGR escape sequence (`2;col;rowm`) never leaks to the parent shell on exit.
    match mouse.kind {
        MouseEventKind::Down(MouseButton::Right) | MouseEventKind::Drag(MouseButton::Right) => {
            return;
        }
        MouseEventKind::Up(MouseButton::Right) => {
            if let Modal::Command(ref cm) = app.modal {
                if is_on_cmd_text(cm, col, row) {
                    copy_command_modal(app);
                    return;
                }
                close_modal(app);
            } else if let Modal::DiskUsage(ref d) = app.modal.clone() {
                if d.current != d.root {
                    if let Some(parent) = d.current.parent() {
                        app.disk_modal_navigate(parent.to_path_buf(), false);
                        return;
                    }
                }
                close_modal(app);
            } else if !matches!(app.modal, Modal::None) {
                close_modal(app);
            } else if app.search_mode || !app.search_query.is_empty() {
                app.search_query.clear();
                app.search_cursor = 0;
                app.search_mode = false;
                app.proc_selected = 0;
            } else if !app.swap_clear_running {
                app.should_quit = true;
            }
            return;
        }
        _ => {}
    }

    // Modal mouse interactions (ALL 10 modals: footer buttons, dialog buttons, table rows, CommandScreen drag-select)
    if !matches!(app.modal, Modal::None) {
        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                let btns = app.hits.modal_buttons.clone();
                for (r, action_id) in btns {
                    if hit(r, col, row) {
                        handle_modal_button(app, action_id);
                        return;
                    }
                }
                let rows = app.hits.modal_rows.clone();
                for (r, idx) in rows {
                    if hit(r, col, row) {
                        handle_modal_row_click(app, idx);
                        return;
                    }
                }
                if let Modal::Command(ref mut cm) = app.modal {
                    if hit(cm.text_area, col, row) {
                        if let Some(pos) = map_cmd_mouse(cm, col, row) {
                            cm.sel_anchor = Some(pos);
                            cm.sel_end = Some(pos);
                            cm.selecting = true;
                            cm.status.clear();
                        }
                    } else {
                        cm.sel_anchor = None;
                        cm.sel_end = None;
                        cm.selecting = false;
                    }
                }
            }
            MouseEventKind::Drag(MouseButton::Left) => {
                if let Modal::Command(ref mut cm) = app.modal {
                    if cm.selecting {
                        if let Some(pos) = map_cmd_mouse(cm, col, row) {
                            cm.sel_end = Some(pos);
                        }
                    }
                }
            }
            MouseEventKind::Up(MouseButton::Left) => {
                let mut should_copy = false;
                if let Modal::Command(ref mut cm) = app.modal {
                    if cm.selecting {
                        if let Some(pos) = map_cmd_mouse(cm, col, row) {
                            cm.sel_end = Some(pos);
                        }
                        cm.selecting = false;
                        if cm.sel_anchor == cm.sel_end {
                            cm.sel_anchor = None;
                            cm.sel_end = None;
                        } else if extract_selected_command_text(cm).is_some() {
                            should_copy = true;
                        }
                    }
                }
                if should_copy {
                    copy_command_modal(app);
                }
            }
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
                    app.search_cursor = app.search_query.chars().count();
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

            // 7. Process table rows -> single click selects and opens CommandScreen
            let proc_rows = app.hits.proc_rows.clone();
            for (r, idx) in proc_rows {
                if hit(r, col, row) {
                    app.proc_selected = idx;
                    if let Some(p) = app.visible_processes().get(idx).cloned() {
                        app.open_command_modal(&p, None, true);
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

            // 9. GPU process rows -> single click selects and opens CommandScreen
            let gp_rows = app.hits.gpu_proc_rows.clone();
            for (r, idx) in gp_rows {
                if hit(r, col, row) {
                    app.gpu_proc_selected = idx;
                    let rows = app.gpu_process_rows();
                    if let Some((gname, p)) = rows.get(idx) {
                        app.open_command_modal(p, Some(*gname), true);
                    }
                    return;
                }
            }

            // 10. Network process rows -> single click opens CommandScreen
            let net_rows = app.hits.net_proc_rows.clone();
            for (r, idx) in net_rows {
                if hit(r, col, row) {
                    if let Some(p) = app
                        .snapshot
                        .as_ref()
                        .and_then(|s| s["network"]["processes"].as_array())
                        .and_then(|arr| arr.get(idx))
                        .cloned()
                    {
                        app.open_command_modal(&p, None, false);
                    }
                    return;
                }
            }

            // 11. Main screen footer bar buttons (1:1 clickable Textual Footer)
            let footer_btns = app.hits.footer_buttons.clone();
            for (r, action_id) in footer_btns {
                if hit(r, col, row) {
                    match action_id {
                        "cmd" => {
                            if app.page == Page::Gpu {
                                let rows = app.gpu_process_rows();
                                if let Some((gname, p)) = rows.get(app.gpu_proc_selected) {
                                    app.open_command_modal(p, Some(gname.clone()), true);
                                }
                            } else if let Some(p) = app.selected_process() {
                                app.open_command_modal(&p, None, true);
                            }
                        }
                        "kill" => app.open_kill_confirm(true),
                        "quit" => {
                            if !app.swap_clear_running {
                                app.should_quit = true;
                            }
                        }
                        "pause" => {
                            app.paused = !app.paused;
                            if !app.paused {
                                app.refresh();
                            }
                        }
                        "search" => {
                            if !matches!(app.page, Page::Overview | Page::Processes) {
                                app.page = Page::Processes;
                            }
                            app.search_mode = true;
                            app.search_cursor = app.search_query.chars().count();
                        }
                        "lang" => app.toggle_language(),
                        "tools" => app.modal = Modal::Tools { selected: 0 },
                        "history" => app.open_history_modal(),
                        "alerts" => app.open_alerts_modal(),
                        "details" => app.open_process_inspect(),
                        _ => {}
                    }
                    return;
                }
            }
        }
        _ => {}
    }
}

fn handle_modal_scroll(app: &mut TuiApp, delta: isize) {
    match app.modal {
        Modal::Command(ref mut cm) => {
            if delta > 0 {
                cm.scroll = cm.scroll.saturating_add(delta as u16).min(cm.max_scroll);
            } else {
                cm.scroll = cm.scroll.saturating_sub((-delta) as u16);
            }
        }
        Modal::Swap(_) => {
            let max = swap_process_count(app).saturating_sub(1);
            if let Modal::Swap(ref mut sw) = app.modal {
                sw.selected = (sw.selected as isize + delta).clamp(0, max as isize) as usize;
            }
        }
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

fn char_to_byte_idx(s: &str, char_idx: usize) -> usize {
    s.char_indices()
        .nth(char_idx)
        .map(|(b, _)| b)
        .unwrap_or_else(|| s.len())
}

fn prev_word_pos(buf: &str, cursor: usize) -> usize {
    let chars: Vec<char> = buf.chars().collect();
    let mut c = cursor.min(chars.len());
    while c > 0 && chars[c - 1].is_whitespace() { c -= 1; }
    while c > 0 && !chars[c - 1].is_whitespace() { c -= 1; }
    c
}

fn next_word_pos(buf: &str, cursor: usize) -> usize {
    let chars: Vec<char> = buf.chars().collect();
    let mut c = cursor.min(chars.len());
    while c < chars.len() && !chars[c].is_whitespace() { c += 1; }
    while c < chars.len() && chars[c].is_whitespace() { c += 1; }
    c
}

fn handle_text_edit(buf: &mut String, cursor: &mut usize, key: KeyEvent) -> bool {
    let char_len = buf.chars().count();
    *cursor = (*cursor).min(char_len);
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);

    match key.code {
        KeyCode::Backspace if ctrl => {
            if *cursor == 0 { return false; }
            let new_c = prev_word_pos(buf, *cursor);
            buf.replace_range(char_to_byte_idx(buf, new_c)..char_to_byte_idx(buf, *cursor), "");
            *cursor = new_c;
            true
        }
        KeyCode::Backspace => {
            if *cursor == 0 { return false; }
            buf.replace_range(char_to_byte_idx(buf, *cursor - 1)..char_to_byte_idx(buf, *cursor), "");
            *cursor -= 1;
            true
        }
        KeyCode::Char('h') | KeyCode::Char('H') if ctrl => {
            if *cursor == 0 { return false; }
            buf.replace_range(char_to_byte_idx(buf, *cursor - 1)..char_to_byte_idx(buf, *cursor), "");
            *cursor -= 1;
            true
        }
        KeyCode::Delete => {
            if *cursor >= char_len { return false; }
            buf.replace_range(char_to_byte_idx(buf, *cursor)..char_to_byte_idx(buf, *cursor + 1), "");
            true
        }
        KeyCode::Char('d') | KeyCode::Char('D') if ctrl => {
            if *cursor >= char_len { return false; }
            buf.replace_range(char_to_byte_idx(buf, *cursor)..char_to_byte_idx(buf, *cursor + 1), "");
            true
        }
        KeyCode::Left if ctrl => { *cursor = prev_word_pos(buf, *cursor); false }
        KeyCode::Right if ctrl => { *cursor = next_word_pos(buf, *cursor); false }
        KeyCode::Left => { if *cursor > 0 { *cursor -= 1; } false }
        KeyCode::Right => { if *cursor < char_len { *cursor += 1; } false }
        KeyCode::Home => { *cursor = 0; false }
        KeyCode::End => { *cursor = char_len; false }
        KeyCode::Char('a') | KeyCode::Char('A') if ctrl => { *cursor = 0; false }
        KeyCode::Char('e') | KeyCode::Char('E') if ctrl => { *cursor = char_len; false }
        KeyCode::Char('u') | KeyCode::Char('U') if ctrl => {
            if *cursor == 0 { return false; }
            buf.replace_range(0..char_to_byte_idx(buf, *cursor), "");
            *cursor = 0;
            true
        }
        KeyCode::Char('k') | KeyCode::Char('K') if ctrl => {
            if *cursor >= char_len { return false; }
            buf.truncate(char_to_byte_idx(buf, *cursor));
            true
        }
        KeyCode::Char('w') | KeyCode::Char('W') if ctrl => {
            if *cursor == 0 { return false; }
            let new_c = prev_word_pos(buf, *cursor);
            buf.replace_range(char_to_byte_idx(buf, new_c)..char_to_byte_idx(buf, *cursor), "");
            *cursor = new_c;
            true
        }
        KeyCode::Char('b') | KeyCode::Char('B') if alt => { *cursor = prev_word_pos(buf, *cursor); false }
        KeyCode::Char('f') | KeyCode::Char('F') if alt => { *cursor = next_word_pos(buf, *cursor); false }
        KeyCode::Char(c) if !ctrl && !alt => {
            buf.insert(char_to_byte_idx(buf, *cursor), c);
            *cursor += 1;
            true
        }
        _ => false,
    }
}

fn handle_key(app: &mut TuiApp, key: KeyEvent) {
    if key.modifiers.contains(KeyModifiers::CONTROL) && matches!(key.code, KeyCode::Char('c') | KeyCode::Char('C')) {
        if matches!(app.modal, Modal::Command(_)) {
            copy_command_modal(app);
            return;
        }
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
                app.search_cursor = 0;
                app.search_mode = false;
                app.proc_selected = 0;
            }
            KeyCode::Enter => {
                app.search_mode = false;
            }
            KeyCode::Down => {
                app.search_mode = false;
                move_selection(app, 1);
            }
            KeyCode::Up => {
                app.search_mode = false;
                move_selection(app, -1);
            }
            _ => {
                if handle_text_edit(&mut app.search_query, &mut app.search_cursor, key) {
                    app.proc_selected = 0;
                }
            }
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
            app.search_cursor = app.search_query.chars().count();
        }
        KeyCode::Esc => {
            app.search_query.clear();
            app.search_cursor = 0;
            app.clear_banner();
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
            let msg = if app.tree_mode {
                if app.is_zh() { "程序樹" } else { "Process tree" }
            } else {
                if app.is_zh() { "程序清單" } else { "Process list" }
            };
            app.set_banner(msg);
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
                if let (Some(pid), Some(ct), Some(ref name)) = (
                    cmd.kill_pid,
                    cmd.kill_create_time,
                    &cmd.kill_name,
                ) {
                    app.modal = Modal::KillConfirm {
                        pid,
                        create_time: ct,
                        name: name.clone(),
                        force: true,
                    };
                }
            }
            KeyCode::Char('d') | KeyCode::Char('D') => {
                app.modal = Modal::None;
                app.open_process_inspect();
            }
            KeyCode::Up => {
                if let Modal::Command(ref mut cm) = app.modal {
                    cm.scroll = cm.scroll.saturating_sub(1);
                }
            }
            KeyCode::Down => {
                if let Modal::Command(ref mut cm) = app.modal {
                    cm.scroll = cm.scroll.saturating_add(1).min(cm.max_scroll);
                }
            }
            KeyCode::PageUp => {
                if let Modal::Command(ref mut cm) = app.modal {
                    cm.scroll = cm.scroll.saturating_sub(8);
                }
            }
            KeyCode::PageDown => {
                if let Modal::Command(ref mut cm) = app.modal {
                    cm.scroll = cm.scroll.saturating_add(8).min(cm.max_scroll);
                }
            }
            KeyCode::Home => {
                if let Modal::Command(ref mut cm) = app.modal {
                    cm.scroll = 0;
                }
            }
            KeyCode::End => {
                if let Modal::Command(ref mut cm) = app.modal {
                    cm.scroll = cm.max_scroll;
                }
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
            KeyCode::PageDown => {
                if let Modal::DiskUsage(ref mut dm) = app.modal {
                    if !dm.entries.is_empty() {
                        dm.selected = (dm.selected + 10).min(dm.entries.len() - 1);
                    }
                }
            }
            KeyCode::PageUp => {
                if let Modal::DiskUsage(ref mut dm) = app.modal {
                    dm.selected = dm.selected.saturating_sub(10);
                }
            }
            KeyCode::Home => {
                if let Modal::DiskUsage(ref mut dm) = app.modal {
                    dm.selected = 0;
                }
            }
            KeyCode::End => {
                if let Modal::DiskUsage(ref mut dm) = app.modal {
                    dm.selected = dm.entries.len().saturating_sub(1);
                }
            }
            KeyCode::Enter => {
                if let Some(entry) = d.entries.get(d.selected) {
                    if entry.directory {
                        app.disk_modal_navigate(PathBuf::from(&entry.path), false);
                    }
                }
            }
            KeyCode::Backspace => {
                if d.current != d.root {
                    if let Some(parent) = d.current.parent() {
                        app.disk_modal_navigate(parent.to_path_buf(), false);
                    }
                }
            }
            KeyCode::Char('h') | KeyCode::Char('H') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                if d.current != d.root {
                    if let Some(parent) = d.current.parent() {
                        app.disk_modal_navigate(parent.to_path_buf(), false);
                    }
                }
            }
            KeyCode::Char('r') | KeyCode::Char('R') => {
                app.disk_modal_rescan();
            }
            _ => {}
        },
        Modal::Swap(ref sw) => {
            if sw.confirm {
                match key.code {
                    KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => app.execute_swap_clear(),
                    KeyCode::Char('n') | KeyCode::Char('N') => {
                        if let Modal::Swap(ref mut s) = app.modal {
                            s.confirm = false;
                        }
                    }
                    _ => {}
                }
            } else {
                match key.code {
                    KeyCode::Char('c') | KeyCode::Char('C') => app.request_swap_clear(),
                    KeyCode::Char('r') | KeyCode::Char('R') => app.open_swap_modal(),
                    KeyCode::Down => {
                        let count = swap_process_count(app);
                        if let Modal::Swap(ref mut s) = app.modal {
                            if count > 0 {
                                s.selected = (s.selected + 1).min(count - 1);
                            }
                        }
                    }
                    KeyCode::Up => {
                        if let Modal::Swap(ref mut s) = app.modal {
                            s.selected = s.selected.saturating_sub(1);
                        }
                    }
                    KeyCode::Enter => open_selected_swap_command(app),
                    _ => {}
                }
            }
        }
        Modal::History(_) => match key.code {
            KeyCode::Char('1') => update_history_window(app, 0),
            KeyCode::Char('2') => update_history_window(app, 1),
            KeyCode::Char('3') => update_history_window(app, 2),
            KeyCode::Char('4') => update_history_window(app, 3),
            KeyCode::Char('m') | KeyCode::Char('M') => {
                if let Modal::History(ref mut h) = app.modal {
                    h.metric_idx = (h.metric_idx + 1) % 5;
                }
            }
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
            KeyCode::Char('f') | KeyCode::Char('F') => {
                if let Modal::Alerts(ref mut a) = app.modal {
                    a.active_only = !a.active_only;
                }
                app.reload_alerts();
            }
            KeyCode::Char('r') | KeyCode::Char('R') => app.reload_alerts(),
            KeyCode::Char('k') | KeyCode::Char('K') | KeyCode::Enter => app.ack_selected_alert(),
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
                    _ => {
                        if let Modal::Settings(ref mut s) = app.modal {
                            handle_text_edit(&mut s.edit_buf, &mut s.edit_cursor, key);
                        }
                    }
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
                                s.edit_cursor = s.edit_buf.chars().count();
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
            KeyCode::Char('v') | KeyCode::Char('V') => activate_tool(app, 0),
            KeyCode::Char('h') | KeyCode::Char('H') => activate_tool(app, 1),
            KeyCode::Char('a') | KeyCode::Char('A') => activate_tool(app, 2),
            KeyCode::Char('d') | KeyCode::Char('D') => activate_tool(app, 3),
            KeyCode::Char('t') | KeyCode::Char('T') => activate_tool(app, 4),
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
        0 => app.open_swap_modal(),
        1 => app.open_history_modal(),
        2 => app.open_alerts_modal(),
        3 => app.open_process_inspect(),
        4 => {
            app.tree_mode = !app.tree_mode;
            app.page = Page::Processes;
        }
        5 => app.open_settings_modal(),
        6 => app.launch_web_dashboard(),
        _ => app.modal = Modal::Help,
    }
}

fn swap_process_count(app: &TuiApp) -> usize {
    app.snapshot
        .as_ref()
        .and_then(|s| s["processes"].as_array())
        .map(|arr| arr.iter().filter(|p| p["swap"].as_u64().unwrap_or(0) > 0).count())
        .unwrap_or(0)
}

fn open_selected_swap_command(app: &mut TuiApp) {
    let sel = if let Modal::Swap(ref s) = app.modal { s.selected } else { return };
    let mut procs: Vec<serde_json::Value> = app
        .snapshot
        .as_ref()
        .and_then(|s| s["processes"].as_array())
        .map(|arr| arr.iter().filter(|p| p["swap"].as_u64().unwrap_or(0) > 0).cloned().collect())
        .unwrap_or_default();
    procs.sort_by(|a, b| {
        b["swap"].as_u64().unwrap_or(0).cmp(&a["swap"].as_u64().unwrap_or(0))
            .then_with(|| a["pid"].as_u64().unwrap_or(0).cmp(&b["pid"].as_u64().unwrap_or(0)))
    });
    if let Some(p) = procs.get(sel) {
        app.open_command_modal(p, None, true);
    }
}

fn handle_modal_button(app: &mut TuiApp, action_id: &'static str) {
    match action_id {
        "close" | "kill_cancel" | "settings_cancel" => close_modal(app),
        "cmd_copy" => copy_command_modal(app),
        "cmd_kill" => {
            if let Modal::Command(ref c) = app.modal.clone() {
                if let (Some(pid), Some(ct), Some(ref name)) = (c.kill_pid, c.kill_create_time, &c.kill_name) {
                    app.modal = Modal::KillConfirm {
                        pid,
                        create_time: ct,
                        name: name.clone(),
                        force: false,
                    };
                }
            }
        }
        "kill_confirm" => app.execute_kill(),
        "swap_refresh" => app.open_swap_modal(),
        "swap_clear" => app.request_swap_clear(),
        "swap_confirm_yes" => app.execute_swap_clear(),
        "swap_confirm_no" => {
            if let Modal::Swap(ref mut s) = app.modal {
                s.confirm = false;
            }
        }
        "disk_up" => {
            if let Modal::DiskUsage(ref d) = app.modal.clone() {
                if d.current != d.root {
                    if let Some(parent) = d.current.parent() {
                        app.disk_modal_navigate(parent.to_path_buf(), false);
                    }
                }
            }
        }
        "disk_rescan" => {
            app.disk_modal_rescan();
        }
        "disk_open" => {
            if let Modal::DiskUsage(ref d) = app.modal.clone() {
                if let Some(entry) = d.entries.get(d.selected) {
                    if entry.directory {
                        app.disk_modal_navigate(PathBuf::from(&entry.path), false);
                    }
                }
            }
        }
        "hist_w0" => update_history_window(app, 0),
        "hist_w1" => update_history_window(app, 1),
        "hist_w2" => update_history_window(app, 2),
        "hist_w3" => update_history_window(app, 3),
        "hist_metric" => {
            if let Modal::History(ref mut h) = app.modal {
                h.metric_idx = (h.metric_idx + 1) % 5;
            }
        }
        "alert_filter" => {
            if let Modal::Alerts(ref mut a) = app.modal {
                a.active_only = !a.active_only;
            }
            app.reload_alerts();
        }
        "alert_ack" => app.ack_selected_alert(),
        "alert_refresh" => app.reload_alerts(),
        "settings_save" => app.save_settings_modal(),
        "settings_edit" => {
            if let Modal::Settings(ref mut s) = app.modal {
                let idx = s.selected;
                if let Some((_, v)) = s.fields.get(idx) {
                    s.edit_buf = v.clone();
                    s.edit_cursor = s.edit_buf.chars().count();
                    s.editing = true;
                }
            }
        }
        "proc_refresh" => app.open_process_inspect(),
        "proc_suspend" => app.execute_inspect_action("suspend", None),
        "proc_resume" => app.execute_inspect_action("resume", None),
        "proc_terminate" => app.execute_inspect_action("terminate", None),
        "proc_kill" => app.execute_inspect_action("kill", None),
        "proc_prio_low" => app.execute_inspect_action("priority", Some("low")),
        "proc_prio_normal" => app.execute_inspect_action("priority", Some("normal")),
        "proc_prio_high" => app.execute_inspect_action("priority", Some("high")),
        _ => {}
    }
}

fn handle_modal_row_click(app: &mut TuiApp, idx: usize) {
    let now = Instant::now();
    let is_double = app
        .last_click_modal
        .map(|(prev, t)| prev == idx && now.duration_since(t) < Duration::from_millis(450))
        .unwrap_or(false);
    app.last_click_modal = Some((idx, now));

    match app.modal {
        Modal::Tools { .. } => activate_tool(app, idx),
        Modal::Swap(ref mut sw) => {
            sw.selected = idx;
            if is_double {
                open_selected_swap_command(app);
            }
        }
        Modal::DiskUsage(ref mut d) => {
            d.selected = idx;
            if is_double {
                if let Some(entry) = d.entries.get(idx).cloned() {
                    if entry.directory {
                        app.disk_modal_navigate(PathBuf::from(&entry.path), false);
                    }
                }
            }
        }
        Modal::History(ref mut h) => {
            h.selected = idx;
        }
        Modal::Alerts(ref mut a) => {
            a.selected = idx;
        }
        Modal::Settings(ref mut s) => {
            s.selected = idx;
            if is_double {
                if let Some((_, v)) = s.fields.get(idx) {
                    if v == "true" || v == "false" {
                        let next = if v == "true" { "false" } else { "true" };
                        s.fields[idx].1 = next.to_string();
                    } else if s.fields[idx].0 == "language" {
                        let next = if v.starts_with("zh") { "en" } else { "zh-TW" };
                        s.fields[idx].1 = next.to_string();
                    } else {
                        s.edit_buf = v.clone();
                        s.edit_cursor = s.edit_buf.chars().count();
                        s.editing = true;
                    }
                }
            }
        }
        _ => {}
    }
}

fn authorize_sudo_swap_clear(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    app: &mut TuiApp,
) -> bool {
    #[cfg(unix)]
    {
        let is_root = std::process::Command::new("id")
            .arg("-u")
            .output()
            .ok()
            .and_then(|o| String::from_utf8(o.stdout).ok())
            .map(|s| s.trim() == "0")
            .unwrap_or(false);
        if is_root {
            return true;
        }
        let _ = execute!(terminal.backend_mut(), DisableMouseCapture, LeaveAlternateScreen);
        let _ = disable_raw_mode();
        let _ = terminal.show_cursor();
        let status = std::process::Command::new("sudo").arg("-v").status();
        let _ = enable_raw_mode();
        let _ = execute!(terminal.backend_mut(), EnterAlternateScreen, EnableMouseCapture);
        let _ = terminal.clear();
        match status {
            Ok(s) if s.success() => true,
            Ok(_) => {
                let zh = app.is_zh();
                if let Modal::Swap(ref mut sw) = app.modal {
                    sw.confirm = false;
                    sw.error = Some(if zh {
                        "未取得 sudo 權限。".into()
                    } else {
                        "Sudo authentication failed.".into()
                    });
                }
                false
            }
            Err(e) => {
                if let Modal::Swap(ref mut sw) = app.modal {
                    sw.confirm = false;
                    sw.error = Some(e.to_string());
                }
                false
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (terminal, app);
        true
    }
}

fn update_history_window(app: &mut TuiApp, idx: usize) {
    if let Modal::History(mut h) = app.modal.clone() {
        h.window_idx = idx;
        app.load_history_points(&mut h);
        app.modal = Modal::History(h);
    }
}


fn map_cmd_mouse(
    cm: &crate::tui::state::CommandModalState,
    col: u16,
    row: u16,
) -> Option<(usize, usize)> {
    if cm.wrapped_lines.is_empty() || cm.text_area.width == 0 || cm.text_area.height == 0 {
        return None;
    }
    let rel_y = row.saturating_sub(cm.text_area.y) as usize;
    // The header is rendered separately; the text area starts at wrapped row zero.
    let line_idx = (cm.scroll as usize + rel_y).min(cm.wrapped_lines.len().saturating_sub(1));
    let rel_x = col.saturating_sub(cm.text_area.x) as usize;
    let line = &cm.wrapped_lines[line_idx];
    let mut acc_w = 0usize;
    let mut char_col = 0usize;
    for grapheme in line.graphemes(true) {
        let cw = unicode_width::UnicodeWidthStr::width(grapheme);
        if acc_w + cw > rel_x {
            break;
        }
        acc_w += cw;
        char_col += 1;
    }
    Some((line_idx, char_col))
}

fn extract_selected_command_text(cm: &crate::tui::state::CommandModalState) -> Option<String> {
    let ((sl, sc), (el, ec)) = modals::normalize_cmd_selection(cm.sel_anchor, cm.sel_end)?;
    if sl >= cm.wrapped_lines.len() {
        return None;
    }
    let end_l = el.min(cm.wrapped_lines.len().saturating_sub(1));
    let mut out = String::new();
    for li in sl..=end_l {
        let graphemes: Vec<&str> = cm.wrapped_lines[li].graphemes(true).collect();
        let len = graphemes.len();
        let a = if li == sl { sc.min(len) } else { 0 };
        let b = if li == end_l { ec.min(len) } else { len };
        if b > a {
            out.push_str(&graphemes[a..b].concat());
        }
        if li < end_l && cm.wrapped_breaks.get(li).copied().unwrap_or(false) {
            out.push('\n');
        }
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity((bytes.len() + 2) / 3 * 4);
    let mut i = 0;
    while i < bytes.len() {
        let b0 = bytes[i] as u32;
        let b1 = if i + 1 < bytes.len() { bytes[i + 1] as u32 } else { 0 };
        let b2 = if i + 2 < bytes.len() { bytes[i + 2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        if i + 1 < bytes.len() {
            out.push(TABLE[((n >> 6) & 63) as usize] as char);
        } else {
            out.push('=');
        }
        if i + 2 < bytes.len() {
            out.push(TABLE[(n & 63) as usize] as char);
        } else {
            out.push('=');
        }
        i += 3;
    }
    out
}

fn is_on_cmd_text(
    cm: &crate::tui::state::CommandModalState,
    col: u16,
    row: u16,
) -> bool {
    if !hit(cm.text_area, col, row) {
        return false;
    }
    let rel_y = (row - cm.text_area.y) as usize;
    let line_idx = cm.scroll as usize + rel_y;
    if line_idx >= cm.wrapped_lines.len() {
        return false;
    }
    let line = &cm.wrapped_lines[line_idx];
    let line_w = unicode_width::UnicodeWidthStr::width(line.as_str());
    let rel_x = (col - cm.text_area.x) as usize;
    rel_x < line_w
}

#[cfg(windows)]
fn write_windows_clipboard(text: &str) -> bool {
    #[link(name = "user32")]
    extern "system" {
        fn OpenClipboard(hwnd: *mut std::ffi::c_void) -> i32;
        fn EmptyClipboard() -> i32;
        fn SetClipboardData(uformat: u32, hmem: *mut std::ffi::c_void) -> *mut std::ffi::c_void;
        fn CloseClipboard() -> i32;
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GlobalAlloc(uflags: u32, dwbytes: usize) -> *mut std::ffi::c_void;
        fn GlobalLock(hmem: *mut std::ffi::c_void) -> *mut std::ffi::c_void;
        fn GlobalUnlock(hmem: *mut std::ffi::c_void) -> i32;
        fn GlobalFree(hmem: *mut std::ffi::c_void) -> *mut std::ffi::c_void;
    }
    const CF_UNICODETEXT: u32 = 13;
    const GMEM_MOVEABLE: u32 = 0x0002;
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let bytes = wide.len() * std::mem::size_of::<u16>();
    unsafe {
        if OpenClipboard(std::ptr::null_mut()) == 0 {
            return false;
        }
        if EmptyClipboard() == 0 {
            CloseClipboard();
            return false;
        }
        let hmem = GlobalAlloc(GMEM_MOVEABLE, bytes);
        if hmem.is_null() {
            let _ = CloseClipboard();
            return false;
        }
        let ptr = GlobalLock(hmem) as *mut u16;
        if ptr.is_null() {
            let _ = GlobalFree(hmem);
            let _ = CloseClipboard();
            return false;
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
        let _ = GlobalUnlock(hmem);
        let ok = !SetClipboardData(CF_UNICODETEXT, hmem).is_null();
        if !ok {
            let _ = GlobalFree(hmem);
        }
        let _ = CloseClipboard();
        ok
    }
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
enum CopyResult {
    Copied,
    Requested,
    Failed,
}

#[derive(Default)]
struct ClipboardEnv {
    ssh: bool,
    windows: bool,
    wsl: bool,
    wayland: bool,
    x11: bool,
    mac: bool,
    tmux: bool,
    osc: bool,
}

fn run_tool(cmd: &mut std::process::Command, input: &[u8]) -> bool {
    use std::process::Stdio;
    use std::io::Write;
    let Ok(mut child) = cmd.stdin(Stdio::piped()).stdout(Stdio::null())
        .stderr(Stdio::null()).spawn() else { return false };
    // Close stdin before waiting, including on broken pipes.
    let written = child.stdin.take().is_some_and(|mut pipe| pipe.write_all(input).is_ok());
    let exited = child.wait().is_ok_and(|s| s.success());
    written && exited
}

fn copy_using(
    text: &str, env: ClipboardEnv, mut native: impl FnMut(&str) -> bool,
    mut tool: impl FnMut(&str, &[&str], &[u8]) -> bool, out: &mut impl std::io::Write,
) -> CopyResult {
    if !env.ssh {
        if env.windows && native(text) {
            return CopyResult::Copied;
        }
        if env.windows || env.wsl {
            // clip.exe guesses the encoding and corrupts some Unicode-only selections.
            // The command is constant. Clipboard content travels only through stdin.
            const SET_TEXT: &str = "$ErrorActionPreference='Stop'; [Console]::InputEncoding=[Text.UTF8Encoding]::new($false); $s=[Console]::In.ReadToEnd(); Set-Clipboard -Value $s; if ((Get-Clipboard -Raw) -cne $s) { exit 1 }";
            if tool("powershell.exe", &["-NoProfile", "-NonInteractive", "-Command", SET_TEXT], text.as_bytes())
                || (text.is_ascii() && tool("clip.exe", &[], text.as_bytes()))
            {
                return CopyResult::Copied;
            }
        }
        let bytes = text.as_bytes();
        if (env.wayland && tool("wl-copy", &[], bytes))
            || (env.x11 && (tool("xclip", &["-selection", "clipboard"], bytes)
                || tool("xsel", &["--clipboard", "--input"], bytes)))
            || (env.mac && tool("pbcopy", &[], bytes))
        {
            return CopyResult::Copied;
        }
    }
    if !env.osc {
        return CopyResult::Failed;
    }
    let b64 = base64_encode(text.as_bytes());
    let osc = if env.tmux {
        format!("\x1bPtmux;\x1b\x1b]52;c;{b64}\x07\x1b\\\x1b]52;c;{b64}\x07")
    } else {
        format!("\x1b]52;c;{b64}\x07")
    };
    if out.write_all(osc.as_bytes()).and_then(|_| out.flush()).is_ok() {
        CopyResult::Requested
    } else {
        CopyResult::Failed
    }
}

fn write_clipboard(text: &str) -> CopyResult {
    use std::io::IsTerminal;
    let has = |name| std::env::var_os(name).is_some_and(|v| !v.is_empty());
    let env = ClipboardEnv {
        ssh: has("SSH_CONNECTION") || has("SSH_CLIENT") || has("SSH_TTY"),
        windows: cfg!(windows),
        wsl: cfg!(target_os = "linux") && (has("WSL_DISTRO_NAME") || has("WSL_INTEROP")),
        wayland: !cfg!(windows) && has("WAYLAND_DISPLAY"),
        x11: !cfg!(windows) && has("DISPLAY"),
        mac: cfg!(target_os = "macos"),
        tmux: has("TMUX"),
        osc: io::stdout().is_terminal() && std::env::var("TERM").as_deref() != Ok("dumb"),
    };
    #[cfg(windows)]
    let native = write_windows_clipboard;
    #[cfg(not(windows))]
    let native = |_: &str| false;
    let wsl = env.wsl;
    copy_using(text, env, native, |bin, args, input| {
        run_tool(&mut clipboard_command(wsl, bin, args), input)
    }, &mut io::stdout())
}

fn clipboard_command(wsl: bool, bin: &str, args: &[&str]) -> std::process::Command {
    use std::process::Command;
    // WSL interop can hang before the Windows process starts, even on stdin writes.
    let mut cmd = if wsl && matches!(bin, "powershell.exe" | "clip.exe") {
        let mut timeout = Command::new("/usr/bin/timeout");
        timeout.args(["-s", "KILL", "2", bin]);
        timeout
    } else {
        Command::new(bin)
    };
    cmd.args(args);
    cmd
}

fn copy_command_modal(app: &mut TuiApp) {
    copy_command_with(app, write_clipboard);
}

fn copy_command_with(app: &mut TuiApp, copy: impl FnOnce(&str) -> CopyResult) {
    let zh = app.is_zh();
    let (text, is_sel) = if let Modal::Command(ref cm) = app.modal {
        match extract_selected_command_text(cm) {
            Some(sel) => (sel, true),
            None => (cm.command.clone(), false),
        }
    } else {
        return;
    };
    let msg = match (copy(&text), zh, is_sel) {
        (CopyResult::Failed, true, _) => "複製失敗".to_string(),
        (CopyResult::Failed, false, _) => "Copy failed".to_string(),
        (CopyResult::Requested, true, _) => "已送出 OSC 52 請求，未確認複製".to_string(),
        (CopyResult::Requested, false, _) => "OSC 52 sent, copy unconfirmed".to_string(),
        (CopyResult::Copied, true, true) => format!("已複製選取內容 ({} 字元)", text.chars().count()),
        (CopyResult::Copied, true, false) => "已複製完整指令到剪貼簿".to_string(),
        (CopyResult::Copied, false, true) => format!("Copied selection ({} chars)", text.chars().count()),
        (CopyResult::Copied, false, false) => "Copied full command to clipboard".to_string(),
    };
    if let Modal::Command(ref mut cm) = app.modal {
        cm.status = msg.clone();
    }
    app.set_banner(msg);
}


#[cfg(test)]
mod tui_edit_tests {
    use super::*;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    fn key(code: KeyCode, mods: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, mods)
    }

    #[test]
    fn test_handle_text_edit_ctrl_h_and_cursor() {
        let mut buf = String::new();
        let mut cur = 0usize;
        for ch in ['a', 'b', 'c', 'd', 'e'] {
            assert!(handle_text_edit(&mut buf, &mut cur, key(KeyCode::Char(ch), KeyModifiers::NONE)));
        }
        assert_eq!(buf, "abcde");
        assert_eq!(cur, 5);

        // Ctrl+H must delete char before cursor, NOT insert 'h'
        assert!(handle_text_edit(&mut buf, &mut cur, key(KeyCode::Char('h'), KeyModifiers::CONTROL)));
        assert_eq!(buf, "abcd");
        assert_eq!(cur, 4);

        // Left x2, insert 'X', Home, Delete -> "bXcd"
        assert!(!handle_text_edit(&mut buf, &mut cur, key(KeyCode::Left, KeyModifiers::NONE)));
        assert!(!handle_text_edit(&mut buf, &mut cur, key(KeyCode::Left, KeyModifiers::NONE)));
        assert_eq!(cur, 2);
        assert!(handle_text_edit(&mut buf, &mut cur, key(KeyCode::Char('X'), KeyModifiers::NONE)));
        assert_eq!(buf, "abXcd");
        assert!(!handle_text_edit(&mut buf, &mut cur, key(KeyCode::Home, KeyModifiers::NONE)));
        assert_eq!(cur, 0);
        assert!(handle_text_edit(&mut buf, &mut cur, key(KeyCode::Delete, KeyModifiers::NONE)));
        assert_eq!(buf, "bXcd");

        // End, Backspace -> "bXc"
        assert!(!handle_text_edit(&mut buf, &mut cur, key(KeyCode::End, KeyModifiers::NONE)));
        assert!(handle_text_edit(&mut buf, &mut cur, key(KeyCode::Backspace, KeyModifiers::NONE)));
        assert_eq!(buf, "bXc");

        // Unicode (Traditional Chinese)
        assert!(handle_text_edit(&mut buf, &mut cur, key(KeyCode::Char('測'), KeyModifiers::NONE)));
        assert!(handle_text_edit(&mut buf, &mut cur, key(KeyCode::Char('試'), KeyModifiers::NONE)));
        assert!(!handle_text_edit(&mut buf, &mut cur, key(KeyCode::Left, KeyModifiers::NONE)));
        assert!(handle_text_edit(&mut buf, &mut cur, key(KeyCode::Backspace, KeyModifiers::NONE)));
        assert_eq!(buf, "bXc試");

        // Ctrl+U clears to start of line
        assert!(!handle_text_edit(&mut buf, &mut cur, key(KeyCode::End, KeyModifiers::NONE)));
        assert!(handle_text_edit(&mut buf, &mut cur, key(KeyCode::Char('u'), KeyModifiers::CONTROL)));
        assert_eq!(buf, "");
        assert_eq!(cur, 0);
    }

    #[test]
    fn test_zh_layout_no_clipping() {
        use ratatui::backend::TestBackend;
        use ratatui::Terminal;
        use serde_json::json;

        let mut settings = Settings::default();
        settings.language = "zh-TW".to_string();
        let ctrl = MonitorController::new(Some(settings.clone()), 0).unwrap();
        let mut app = state::TuiApp::new(ctrl, settings);
        app.snapshot = Some(json!({
            "hostname": "super4090",
            "timestamp": 1797876000.0,
            "uptime": 432000.0,
            "hardware": {"os": "Windows 11 Home", "cpu_model": "i9-13900KF", "physical_cores": 24, "logical_cores": 32},
            "cpu": {"percent": 22.7, "physical": 24, "logical": 32, "frequency_mhz": 3000.0, "per_core": [10.0, 20.0], "core_ids": [0, 1], "times": {"user": 22.7, "system": 0.0, "iowait": 0.0}},
            "memory": {"used": 28_000_000_000u64, "total": 68_000_000_000u64, "percent": 44.7, "cached": null, "shared": null, "swap": {"used": 0u64, "total": 12_000_000_000u64, "percent": 0.0}},
            "network": {"recv_bps": 74000.0, "send_bps": 33000.0, "processes": [], "interfaces": []},
            "gpu": {"status": "OK", "devices": [{
                "index": 0, "name": "NVIDIA GeForce RTX 4090", "utilization": 1.0,
                "memory_used": 3_000_000_000u64, "memory_total": 25_000_000_000u64, "memory_percent": 12.0,
                "clock_graphics": 480.0, "clock_memory": 405.0, "temperature": 34.0, "power": 17.0, "fan": 0.0,
                "processes": [{"pid": 20024, "name": "chrome.exe", "gpu_utilization": 1.0, "cpu_percent": 2.5, "memory": 512_000_000u64}]
            }]},
            "disks": [{"mount": "C:\\", "used": 1_100_000_000_000u64, "free": 770_000_000_000u64, "total": 1_870_000_000_000u64, "percent": 58.6}],
            "processes": [{"pid": 32300, "user": "ping", "cpu": 97.3, "memory": 28_600_000u64, "status": "running", "name": "python.exe", "command": "python.exe"}]
        }));

        let backend = TestBackend::new(180, 48);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| render::draw_ui(f, &mut app)).unwrap();
        let buf = terminal.backend().buffer();
        let mut rows_text = Vec::new();
        for y in 0..48 {
            let mut row = String::new();
            let mut x = 0u16;
            while x < 180 {
                let sym = buf[(x, y)].symbol();
                row.push_str(sym);
                let w = unicode_width::UnicodeWidthStr::width(sym).max(1) as u16;
                x += w;
            }
            rows_text.push(row);
        }
        let full = rows_text.join("
");
        assert!(rows_text[0].contains("F2 工具"), "Top bar clipped F2 工具: {}", rows_text[0]);
        assert!(full.contains("顯存"), "GPU table clipped 顯存!");
        assert!(full.contains("488.3 MiB"), "GPU VRAM cell missing/clipped!");
    }

    #[test]
    fn test_toggle_language_no_banner() {
        let settings = Settings::default();
        let ctrl = MonitorController::new(Some(settings.clone()), 0).unwrap();
        let mut st = state::TuiApp::new(ctrl, settings);
        st.toggle_language();
        assert!(st.banner_msg.is_empty(), "toggle_language must not set banner_msg");
    }

    #[test]
    fn test_process_row_single_click_opens_command_modal() {
        use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
        use ratatui::backend::TestBackend;
        use ratatui::Terminal;
        use serde_json::json;

        let settings = Settings::default();
        let ctrl = MonitorController::new(Some(settings.clone()), 0).unwrap();
        let mut app = state::TuiApp::new(ctrl, settings);
        app.snapshot = Some(json!({
            "hostname": "test", "timestamp": 1797876000.0, "uptime": 100.0,
            "hardware": {"os": "Linux", "cpu_model": "CPU", "physical_cores": 4, "logical_cores": 8},
            "cpu": {"percent": 20.0, "physical": 4, "logical": 8, "frequency_mhz": 3000.0, "per_core": [10.0, 20.0], "core_ids": [0, 1], "times": {"user": 10.0, "system": 5.0, "iowait": 0.0}},
            "memory": {"used": 1_000_000_000u64, "total": 8_000_000_000u64, "percent": 12.5, "swap": {"used": 0u64, "total": 0u64, "percent": 0.0}},
            "network": {"recv_bps": 0.0, "send_bps": 0.0, "processes": [], "interfaces": []},
            "gpu": {"status": "OK", "devices": [{
                "index": 0, "name": "GPU 0", "utilization": 50.0,
                "memory_used": 1_000_000_000u64, "memory_total": 8_000_000_000u64, "memory_percent": 12.5,
                "processes": [
                    {"pid": 101, "name": "low_gpu", "gpu_utilization": 5.0, "cpu_percent": 1.0, "memory": 100_000_000u64, "command": "low_gpu --arg"},
                    {"pid": 202, "name": "high_gpu", "gpu_utilization": 80.0, "cpu_percent": 2.0, "memory": 500_000_000u64, "command": "high_gpu --run"}
                ]
            }]},
            "disks": [],
            "processes": [
                {"pid": 1001, "user": "nvidia", "cpu": 90.0, "memory": 200_000_000u64, "status": "running", "name": "alpha", "command": "alpha --first"},
                {"pid": 1002, "user": "nvidia", "cpu": 50.0, "memory": 100_000_000u64, "status": "sleeping", "name": "beta", "command": "beta --second"}
            ]
        }));

        let backend = TestBackend::new(160, 44);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| render::draw_ui(f, &mut app)).unwrap();

        let (rect, idx) = app.hits.proc_rows[1];
        assert_eq!(idx, 1);
        handle_mouse(&mut app, MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: rect.x + 1, row: rect.y, modifiers: KeyModifiers::NONE,
        });
        assert_eq!(app.proc_selected, 1);
        match &app.modal {
            Modal::Command(cm) => {
                assert!(cm.title.contains("1002"));
                assert_eq!(cm.command, "beta --second");
            }
            other => panic!("expected Modal::Command on single click, got {:?}", other),
        }

        app.modal = Modal::None;
        let (grect, gidx) = app.hits.gpu_proc_rows[0];
        assert_eq!(gidx, 0);
        handle_mouse(&mut app, MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: grect.x + 1, row: grect.y, modifiers: KeyModifiers::NONE,
        });
        match &app.modal {
            Modal::Command(cm) => {
                assert!(cm.title.contains("202"));
                assert_eq!(cm.command, "high_gpu --run");
            }
            other => panic!("expected Modal::Command on GPU click, got {:?}", other),
        }
    }

    #[test]
    fn test_command_unicode_wrapping_and_multiline_copy() {
        use ratatui::backend::TestBackend;
        use ratatui::Terminal;
        use serde_json::json;

        let settings = Settings::default();
        let ctrl = MonitorController::new(Some(settings.clone()), 0).unwrap();
        let mut app = state::TuiApp::new(ctrl, settings);
        let command = format!("A👨‍👩‍👧‍👦e\u{301}台灣{}\n第二行🙂Done", "abc中文".repeat(36));
        app.open_command_modal(
            &json!({"pid": 123, "name": "unicode", "command": command, "create_time": 1.0}),
            None,
            false,
        );
        if let Modal::Command(ref mut cm) = app.modal {
            cm.command = command.clone();
            cm.cwd = None;
            cm.script = None;
        }
        let backend = TestBackend::new(80, 26);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| modals::draw_modal(f, &mut app, f.area())).unwrap();
        let Modal::Command(ref mut cm) = app.modal else { panic!("expected command modal"); };
        assert!(cm.wrapped_lines.len() > 3, "must soft-wrap before hard newline");
        assert_eq!(cm.wrapped_lines[0].graphemes(true).nth(1), Some("👨‍👩‍👧‍👦"));
        let row = cm.text_area.y;
        assert_eq!(map_cmd_mouse(cm, cm.text_area.x + 1, row), Some((0, 1)));
        assert_eq!(map_cmd_mouse(cm, cm.text_area.x + 3, row), Some((0, 2)));

        let end_line = cm.wrapped_lines.len() - 1;
        let end_col = cm.wrapped_lines[end_line].graphemes(true).count();
        cm.sel_anchor = Some((0, 0));
        cm.sel_end = Some((end_line, end_col));
        assert_eq!(extract_selected_command_text(cm).as_deref(), Some(command.as_str()));
        cm.sel_anchor = Some((end_line, end_col));
        cm.sel_end = Some((0, 0));
        assert_eq!(extract_selected_command_text(cm).as_deref(), Some(command.as_str()));

        cm.sel_anchor = Some((0, 1));
        cm.sel_end = Some((0, 3));
        assert_eq!(extract_selected_command_text(cm).as_deref(), Some("👨‍👩‍👧‍👦e\u{301}"));
    }

    #[test]
    fn test_command_modal_cwd_and_script_selectable() {
        use ratatui::backend::TestBackend;
        use ratatui::Terminal;
        use serde_json::json;

        let mut settings = Settings::default();
        settings.language = "zh-TW".to_string();
        let ctrl = MonitorController::new(Some(settings.clone()), 0).unwrap();
        let mut app = state::TuiApp::new(ctrl, settings);
        app.open_command_modal(
            &json!({
                "pid": 45128,
                "name": "python.exe",
                "command": "python.exe",
                "cwd": r"D:\projects\tobi-benchpress\",
                "script": r"D:\projects\tobi-benchpress\tools\transcribe_ja_gpu.py",
                "create_time": 1.0
            }),
            None,
            true,
        );
        if let Modal::Command(ref mut cm) = app.modal {
            cm.cwd = Some(r"D:\projects\tobi-benchpress\".to_string());
            cm.script = Some(r"D:\projects\tobi-benchpress\tools\transcribe_ja_gpu.py".to_string());
        }
        let backend = TestBackend::new(120, 32);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| modals::draw_modal(f, &mut app, f.area())).unwrap();

        let Modal::Command(ref mut cm) = app.modal else { panic!("expected command modal"); };
        let cwd_idx = cm.wrapped_lines.iter().position(|l| l.starts_with("工作目錄：")).expect("cwd line present");
        let scr_idx = cm.wrapped_lines.iter().position(|l| l.starts_with("腳本：")).expect("script line present");
        let cwd_row = cm.text_area.y + cwd_idx as u16;
        let scr_row = cm.text_area.y + scr_idx as u16;
        // "工作目錄：" is 5 CJK chars = 10 display columns
        let path_start_col = cm.text_area.x + 10;
        let path_end_col = cm.text_area.x + 40;
        assert!(is_on_cmd_text(cm, path_start_col, cwd_row));
        assert!(is_on_cmd_text(cm, cm.text_area.x + 6, scr_row));

        let a = map_cmd_mouse(cm, path_start_col, cwd_row).unwrap();
        let b = map_cmd_mouse(cm, path_end_col, cwd_row).unwrap();
        cm.sel_anchor = Some(a);
        cm.sel_end = Some(b);
        assert_eq!(
            extract_selected_command_text(cm).as_deref(),
            Some(r"D:\projects\tobi-benchpress\")
        );
    }
    #[test]
    fn test_sparkline_rows_recorded_and_repainted() {
        use ratatui::backend::TestBackend;
        use ratatui::Terminal;
        use serde_json::json;

        let settings = Settings::default();
        let ctrl = MonitorController::new(Some(settings.clone()), 0).unwrap();
        let mut app = state::TuiApp::new(ctrl, settings);
        app.cpu_hist.push_back(45.0);
        app.gpu_hists.entry("gpu-0".into()).or_default().extend([80.0, 0.0, 80.0]);
        app.snapshot = Some(json!({
            "hostname": "test", "timestamp": 1797876000.0, "uptime": 100.0,
            "hardware": {"os": "Linux", "cpu_model": "CPU", "physical_cores": 4, "logical_cores": 8},
            "cpu": {"percent": 45.0, "physical": 4, "logical": 8, "frequency_mhz": 3000.0, "per_core": [45.0], "core_ids": [0], "times": {"user": 10.0, "system": 5.0, "iowait": 0.0}},
            "memory": {"used": 1_000_000_000u64, "total": 8_000_000_000u64, "percent": 12.5, "swap": {"used": 0u64, "total": 0u64, "percent": 0.0}},
            "network": {"recv_bps": 0.0, "send_bps": 0.0, "processes": [], "interfaces": []},
            "gpu": {"status": "OK", "devices": [{
                "index": 0, "uuid": "gpu-0", "name": "RTX 5090", "utilization": 80.0,
                "memory_used": 2_000_000_000u64, "memory_total": 32_000_000_000u64, "memory_percent": 6.2,
                "processes": []
            }]},
            "disks": [],
            "processes": []
        }));

        let backend = TestBackend::new(160, 44);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| render::draw_ui(f, &mut app)).unwrap();

        assert_eq!(app.hits.sparkline_rows.len(), 9);
        let mut out = Vec::new();
        repaint_sparklines(&mut out, &app.hits.sparkline_rows).unwrap();
        let text = String::from_utf8_lossy(&out);
        assert!(text.contains('█'));
        assert!(text.contains('▁'));
    }

    #[test]
    fn test_right_click_clears_search_and_filter_across_pages() {
        use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};

        let settings = Settings::default();
        let ctrl = MonitorController::new(Some(settings.clone()), 0).unwrap();
        let mut app = state::TuiApp::new(ctrl, settings);
        let rclick = MouseEvent {
            kind: MouseEventKind::Up(MouseButton::Right),
            column: 10,
            row: 10,
            modifiers: KeyModifiers::NONE,
        };

        // 1. Active search_mode with empty query exits search without quitting
        app.page = Page::Overview;
        app.search_mode = true;
        handle_mouse(&mut app, rclick);
        assert!(!app.search_mode);
        assert!(!app.should_quit);

        // 2. Active filter across every page (Overview, Cpu, Processes, Gpu, Storage, Hardware)
        for page in Page::ALL {
            app.page = page;
            app.search_mode = true;
            app.search_query = "0328".to_string();
            app.search_cursor = 4;
            app.proc_selected = 3;
            app.should_quit = false;

            handle_mouse(&mut app, rclick);
            assert!(!app.search_mode, "page {:?} should exit search_mode", page);
            assert!(app.search_query.is_empty(), "page {:?} should clear search_query", page);
            assert_eq!(app.search_cursor, 0);
            assert_eq!(app.proc_selected, 0);
            assert!(!app.should_quit, "page {:?} should not quit when clearing search", page);

            // Also test when search_mode is false (Enter already pressed) but filter is non-empty
            app.search_mode = false;
            app.search_query = "0328".to_string();
            app.search_cursor = 4;
            handle_mouse(&mut app, rclick);
            assert!(app.search_query.is_empty(), "page {:?} should clear non-empty filter", page);
            assert!(!app.should_quit, "page {:?} should not quit when clearing filter", page);
        }

        // 3. Once search is cleared & inactive, right-click still quits
        handle_mouse(&mut app, rclick);
        assert!(app.should_quit);
    }

    #[test]
    fn clipboard_routes() {
        use CopyResult::*;
        let mut out = Vec::new();
        let win = || ClipboardEnv { windows: true, osc: true, ..Default::default() };
        assert_eq!(copy_using("中", win(), |_| true, |_,_,_| panic!(), &mut out), Copied);
        assert_eq!(copy_using("中", win(), |_| false, |bin,_,input| {
            assert_eq!(bin, "powershell.exe");
            assert_eq!(input, "中".as_bytes());
            true
        }, &mut out), Copied);
        let mut windows_calls = Vec::new();
        assert_eq!(copy_using("abc", win(), |_| false, |bin,_,input| {
            windows_calls.push(bin.to_owned());
            assert_eq!(input, b"abc");
            bin == "clip.exe"
        }, &mut out), Copied);
        assert_eq!(windows_calls, ["powershell.exe", "clip.exe"]);
        let mut calls = Vec::new();
        let env = ClipboardEnv { wsl: true, wayland: true, x11: true, osc: true, ..Default::default() };
        assert_eq!(copy_using("測🧪", env, |_| panic!(), |bin,_,input| {
            calls.push(bin.to_owned());
            assert_eq!(input, "測🧪".as_bytes());
            bin == "xsel"
        }, &mut out), Copied);
        assert_eq!(calls, ["powershell.exe", "wl-copy", "xclip", "xsel"]);
        assert!(out.is_empty());
        for tmux in [false, true] {
            let env = ClipboardEnv { ssh: true, tmux, x11: true, ..win() };
            out.clear();
            assert_eq!(copy_using("abc", env, |_| panic!(), |_,_,_| panic!(), &mut out), Requested);
            let plain = "\x1b]52;c;YWJj\x07";
            let expected = if tmux { format!("\x1bPtmux;\x1b{plain}\x1b\\{plain}") } else { plain.into() };
            assert_eq!(out, expected.as_bytes());
        }
        out.clear();
        assert_eq!(copy_using("x", ClipboardEnv::default(), |_| false, |_,_,_| false, &mut out), Failed);
        assert!(out.is_empty());
        let mut short = [0; 2];
        assert_eq!(copy_using("x", win(), |_| false, |_,_,_| false, &mut &mut short[..]), Failed);
        struct BadFlush;
        impl std::io::Write for BadFlush {
            fn write(&mut self, buf: &[u8]) -> io::Result<usize> { Ok(buf.len()) }
            fn flush(&mut self) -> io::Result<()> { Err(io::ErrorKind::BrokenPipe.into()) }
        }
        assert_eq!(copy_using("x", win(), |_| false, |_,_,_| false, &mut BadFlush), Failed);
    }

    #[test]
    fn only_wsl_interop_has_a_deadline() {
        for bin in ["powershell.exe", "clip.exe"] {
            let cmd = clipboard_command(true, bin, &["arg"]);
            assert_eq!(cmd.get_program(), "/usr/bin/timeout");
            assert_eq!(cmd.get_args().collect::<Vec<_>>(), ["-s", "KILL", "2", bin, "arg"]);
            assert_eq!(clipboard_command(false, bin, &[]).get_program(), bin);
        }
        assert_eq!(clipboard_command(true, "xclip", &[]).get_program(), "xclip");
    }

    #[cfg(unix)]
    #[test]
    fn clipboard_child_failures_and_fallback() {
        use std::process::Command;
        assert!(!run_tool(&mut Command::new("/dev/null/missing"), b"x"));
        assert!(!run_tool(&mut Command::new("/bin/true"), &vec![0; 4 * 1024 * 1024]));
        let env = ClipboardEnv { x11: true, ..Default::default() };
        let mut calls = 0;
        let result = copy_using("中文🧪", env, |_| false, |bin,_,input| {
            calls += 1;
            let code = if bin == "xclip" { "cat >/dev/null; exit 1" } else { "test \"$(cat)\" = '中文🧪'" };
            run_tool(Command::new("/bin/sh").args(["-c", code]), input)
        }, &mut io::sink());
        assert_eq!(calls, 2);
        assert_eq!(result, CopyResult::Copied);
    }

    #[test]
    fn test_copy_command_modal_banner_auto_expires() {
        let mut settings = Settings::default();
        settings.language = "en".to_string();
        let ctrl = MonitorController::new(Some(settings.clone()), 0).unwrap();
        let mut app = state::TuiApp::new(ctrl, settings);

        app.modal = Modal::Command(state::CommandModalState {
            title: "PID 123".to_string(),
            command: "python3 train.py --epochs 10".to_string(),
            cwd: None,
            script: None,
            kill_pid: None,
            kill_create_time: None,
            kill_name: None,
            scroll: 0,
            max_scroll: 0,
            status: String::new(),
            sel_anchor: Some((0, 0)),
            sel_end: Some((0, 10)),
            selecting: false,
            wrapped_lines: vec!["python3 train.py --epochs 10".to_string()],
            wrapped_breaks: vec![true],
            text_area: ratatui::layout::Rect::default(),
        });

        for (result, prefix) in [
            (CopyResult::Copied, "Copied selection"),
            (CopyResult::Requested, "OSC 52 sent"),
            (CopyResult::Failed, "Copy failed"),
        ] {
            copy_command_with(&mut app, |text| {
                assert_eq!(text, "python3 tr");
                result
            });
            assert!(app.banner_msg.starts_with(prefix));
            assert!(matches!(&app.modal, Modal::Command(cm) if cm.status == app.banner_msg));
            let now = std::time::Instant::now();
            app.banner_msg_at = Some(now - std::time::Duration::from_secs(2));
            assert!(!app.expire_banner());
            app.banner_msg_at = Some(now - std::time::Duration::from_secs(3));
            assert!(app.expire_banner());
            assert!(app.banner_msg.is_empty() && app.banner_msg_at.is_none());
            assert!(matches!(&app.modal, Modal::Command(cm) if cm.status.is_empty()));
        }
        if let Modal::Command(cm) = &mut app.modal {
            cm.command = "A中🧪éZ".to_string();
            cm.wrapped_lines = vec![cm.command.clone()];
            cm.sel_anchor = Some((0, 1));
            cm.sel_end = Some((0, 4));
        }
        copy_command_with(&mut app, |text| {
            assert_eq!(text, "中🧪é");
            CopyResult::Requested
        });
        if let Modal::Command(cm) = &mut app.modal {
            cm.sel_anchor = None;
            cm.sel_end = None;
        }
        copy_command_with(&mut app, |text| {
            assert_eq!(text, "A中🧪éZ");
            CopyResult::Copied
        });
        assert_eq!(app.banner_msg, "Copied full command to clipboard");
    }
}
