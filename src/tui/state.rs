//! TUI state, hit-testing regions, modal state machines, and live controller integration.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use ratatui::layout::Rect;
use serde_json::{json, Value};

use crate::disk_usage::{sort_disk_entries, DiskEntry, DiskTree};
use crate::processes::{control_process, inspect_process, process_tree};
use crate::settings::{save_settings, Settings};
use crate::swap::{clear_swap, enough_memory, swap_devices, SwapDevice};
use crate::web::MonitorController;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Overview = 0,
    Cpu = 1,
    Processes = 2,
    Gpu = 3,
    Storage = 4,
    Hardware = 5,
}

impl Page {
    pub const ALL: [Page; 6] = [
        Page::Overview,
        Page::Cpu,
        Page::Processes,
        Page::Gpu,
        Page::Storage,
        Page::Hardware,
    ];
    pub fn from_index(i: usize) -> Page {
        Self::ALL.get(i).copied().unwrap_or(Page::Overview)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortBy {
    Cpu,
    Memory,
    Swap,
    Net,
    Pid,
    Name,
}

impl SortBy {
    pub fn key(self) -> &'static str {
        match self {
            SortBy::Cpu => "cpu",
            SortBy::Memory => "memory",
            SortBy::Swap => "swap",
            SortBy::Net => "net",
            SortBy::Pid => "pid",
            SortBy::Name => "name",
        }
    }
}

/// Interactive click regions captured during the last render frame.
#[derive(Clone, Debug)]
pub struct SparklineRow {
    pub x: u16,
    pub y: u16,
    pub clear_width: u16,
    pub color: ratatui::style::Color,
    pub cells: String,
}

#[derive(Debug, Default, Clone)]
pub struct HitRegions {
    pub sparkline_rows: Vec<SparklineRow>,
    pub tabs: Vec<(Rect, Page)>,
    pub alert_btn: Option<Rect>,
    pub tools_btn: Option<Rect>,
    pub swap_line: Option<Rect>,
    pub core_sort_btn: Option<Rect>,
    pub core_busy_chk: Option<Rect>,
    pub search_box: Option<Rect>,
    pub sort_cpu_btn: Option<Rect>,
    pub sort_mem_btn: Option<Rect>,
    pub proc_rows: Vec<(Rect, usize)>,
    pub proc_headers: Vec<(Rect, &'static str)>,
    pub fs_rows: Vec<(Rect, String)>,
    pub gpu_proc_rows: Vec<(Rect, usize)>,
    pub net_proc_rows: Vec<(Rect, usize)>,
    pub storage_fs_rows: Vec<(Rect, String)>,
    pub modal_items: Vec<(Rect, usize)>,
    pub modal_buttons: Vec<(Rect, &'static str)>,
    pub modal_rows: Vec<(Rect, usize)>,
    pub footer_buttons: Vec<(Rect, &'static str)>,
}

#[derive(Debug, Default)]
pub struct DiskScanProgress {
    pub entries: Vec<DiskEntry>,
    pub done: bool,
    pub error: Option<String>,
    pub tree: Option<Arc<DiskTree>>,
    pub version: u64,
}

#[derive(Debug, Clone)]
pub struct DiskModalState {
    pub root: PathBuf,
    pub current: PathBuf,
    pub mountpoints: Vec<String>,
    pub entries: Vec<DiskEntry>,
    pub selected: usize,
    pub scanning: bool,
    pub error: Option<String>,
    pub cancel: Arc<AtomicBool>,
    pub progress: Arc<Mutex<DiskScanProgress>>,
    pub applied_version: u64,
    pub cache: HashMap<PathBuf, Vec<DiskEntry>>,
    pub trees: Vec<Arc<DiskTree>>,
}

#[derive(Debug, Clone)]
pub struct SwapModalState {
    pub devices: Vec<SwapDevice>,
    pub can_clear: bool,
    pub confirm: bool,
    pub selected: usize,
    pub status: String,
    pub error: Option<String>,
}

#[derive(Debug, Clone)]
pub struct HistoryModalState {
    pub window_idx: usize, // 0=1h, 1=6h, 2=24h, 3=7d
    pub metric_idx: usize, // 0=cpu, 1=memory, 2=gpu, 3=gpu_memory, 4=temperature
    pub points: Vec<Value>,
    pub selected: usize,
    pub peak_snapshot: Option<Value>,
}

#[derive(Debug, Clone)]
pub struct AlertsModalState {
    pub active_only: bool,
    pub events: Vec<Value>,
    pub selected: usize,
    pub status: String,
}

#[derive(Debug, Clone)]
pub struct SettingsModalState {
    pub fields: Vec<(&'static str, String)>,
    pub selected: usize,
    pub editing: bool,
    pub edit_buf: String,
    pub edit_cursor: usize,
    pub status: String,
}

#[derive(Debug, Clone)]
pub struct CommandModalState {
    pub title: String,
    pub command: String,
    pub cwd: Option<String>,
    pub script: Option<String>,
    pub kill_pid: Option<u32>,
    pub kill_create_time: Option<f64>,
    pub kill_name: Option<String>,
    pub scroll: u16,
    pub max_scroll: u16,
    pub status: String,
    pub sel_anchor: Option<(usize, usize)>,
    pub sel_end: Option<(usize, usize)>,
    pub selecting: bool,
    pub wrapped_lines: Vec<String>,
    pub wrapped_breaks: Vec<bool>,
    pub text_area: Rect,
}

#[derive(Debug, Clone)]
pub enum Modal {
    None,
    Command(CommandModalState),
    ProcessInspect {
        pid: u32,
        create_time: f64,
        info: Value,
        status: String,
    },
    KillConfirm {
        pid: u32,
        create_time: f64,
        name: String,
        force: bool,
    },
    DiskUsage(DiskModalState),
    Swap(SwapModalState),
    History(HistoryModalState),
    Alerts(AlertsModalState),
    Settings(SettingsModalState),
    Tools { selected: usize },
    Help,
}

pub struct TuiApp {
    pub controller: Arc<MonitorController>,
    pub settings: Settings,
    pub page: Page,
    pub paused: bool,
    pub host_ids: Vec<String>,
    pub host_idx: usize,
    pub hosts: Vec<Value>,
    pub snapshot: Option<Value>,
    pub active_events: Vec<Value>,
    pub search_mode: bool,
    pub search_query: String,
    pub search_cursor: usize,
    pub sort_by: SortBy,
    pub sort_desc: bool,
    pub tree_mode: bool,
    pub proc_selected: usize,
    pub cpu_selected: usize,
    pub gpu_proc_selected: usize,
    pub disk_selected: usize,
    pub net_proc_selected: usize,
    pub hardware_scroll: usize,
    pub core_by_busy: bool,
    pub busy_only: bool,
    pub cpu_hist: VecDeque<f64>,
    pub mem_hist: VecDeque<f64>,
    pub gpu_hists: HashMap<String, VecDeque<f64>>,
    pub disk_hist: VecDeque<(Option<f64>, Option<f64>)>,
    pub net_rx_hist: VecDeque<f64>,
    pub net_tx_hist: VecDeque<f64>,
    pub modal: Modal,
    pub banner_msg: String,
    pub banner_msg_at: Option<std::time::Instant>,
    pub swap_clear_running: bool,
    pub pending_sudo_swap_clear: bool,
    pub swap_clear_result: Arc<Mutex<Option<Result<(), String>>>>,
    pub swap_clear_status: Arc<Mutex<String>>,
    pub last_click_modal: Option<(usize, std::time::Instant)>,
    pub should_quit: bool,
    pub hits: HitRegions,
}

impl TuiApp {
    pub fn new(controller: Arc<MonitorController>, settings: Settings) -> Self {
        Self {
            controller,
            settings,
            page: Page::Overview,
            paused: false,
            host_ids: vec!["local".into()],
            host_idx: 0,
            hosts: Vec::new(),
            snapshot: None,
            active_events: Vec::new(),
            search_mode: false,
            search_query: String::new(),
            search_cursor: 0,
            sort_by: SortBy::Cpu,
            sort_desc: true,
            tree_mode: false,
            proc_selected: 0,
            cpu_selected: 0,
            gpu_proc_selected: 0,
            disk_selected: 0,
            net_proc_selected: 0,
            hardware_scroll: 0,
            core_by_busy: false,
            busy_only: false,
            cpu_hist: VecDeque::with_capacity(90),
            mem_hist: VecDeque::with_capacity(90),
            gpu_hists: HashMap::new(),
            disk_hist: VecDeque::with_capacity(90),
            net_rx_hist: VecDeque::with_capacity(90),
            net_tx_hist: VecDeque::with_capacity(90),
            modal: Modal::None,
            banner_msg: String::new(),
            banner_msg_at: None,
            swap_clear_running: false,
            pending_sudo_swap_clear: false,
            swap_clear_result: Arc::new(Mutex::new(None)),
            swap_clear_status: Arc::new(Mutex::new(String::new())),
            last_click_modal: None,
            should_quit: false,
            hits: HitRegions::default(),
        }
    }

    pub fn is_zh(&self) -> bool {
        self.settings.language.starts_with("zh")
    }

    pub fn current_host_id(&self) -> Option<&str> {
        self.host_ids.get(self.host_idx).map(|s| s.as_str())
    }

    pub fn refresh(&mut self) {
        self.expire_banner();
        // Check async swap clear completion
        if self.swap_clear_running {
            let live_st = self.swap_clear_status.lock().unwrap().clone();
            if let Modal::Swap(ref mut sw) = self.modal {
                if !live_st.is_empty() {
                    sw.status = live_st;
                }
            }
            let swap_res = self.swap_clear_result.lock().unwrap().take();
        if let Some(res) = swap_res {
                self.swap_clear_running = false;
                let zh = self.is_zh();
                match res {
                    Ok(()) => {
                        let msg = if zh { "已完成清除 Swap".to_string() } else { "Swap cleared".to_string() };
                        self.set_banner(msg.clone());
                        if let Modal::Swap(ref mut sw) = self.modal {
                            sw.status = msg;
                            sw.error = None;
                            sw.confirm = false;
                            sw.devices = swap_devices().unwrap_or_default();
                        }
                    }
                    Err(e) => {
                        self.set_banner(e.clone());
                        if let Modal::Swap(ref mut sw) = self.modal {
                            sw.error = Some(e);
                            sw.confirm = false;
                        }
                    }
                }
            }
        }
        // Poll incremental streaming disk usage scan (preview + live batch updates + completion)
        if let Modal::DiskUsage(ref mut d) = self.modal {
            if d.scanning {
                let update = {
                    let mut guard = d.progress.lock().unwrap();
                    if guard.version != d.applied_version {
                        let v = guard.version;
                        let entries = guard.entries.clone();
                        let done = guard.done;
                        let error = guard.error.clone();
                        let tree = guard.tree.take();
                        Some((v, entries, done, error, tree))
                    } else {
                        None
                    }
                };
                if let Some((v, entries, done, error, tree)) = update {
                    let prev_path = d.entries.get(d.selected).map(|e| e.path.clone());
                    d.applied_version = v;
                    d.entries = entries;
                    if let Some(pp) = prev_path {
                        if let Some(pos) = d.entries.iter().position(|e| e.path == pp) {
                            d.selected = pos;
                        } else {
                            d.selected = d.selected.min(d.entries.len().saturating_sub(1));
                        }
                    } else {
                        d.selected = 0;
                    }
                    d.error = error;
                    if done {
                        d.scanning = false;
                        if d.error.is_none() {
                            d.cache.insert(d.current.clone(), d.entries.clone());
                        }
                        if let Some(t) = tree {
                            d.trees.push(t);
                        }
                    }
                }
            }
        }
        if self.paused {
            return;
        }
        let state = self.controller.state(self.current_host_id());
        if let Some(hosts) = state["hosts"].as_array() {
            self.hosts = hosts.clone();
            let ids: Vec<String> = hosts
                .iter()
                .filter_map(|h| h["id"].as_str().map(|s| s.to_string()))
                .collect();
            if !ids.is_empty() {
                self.host_ids = ids;
                if self.host_idx >= self.host_ids.len() {
                    self.host_idx = 0;
                }
            }
        }
        self.active_events = state["active_events"].as_array().cloned().unwrap_or_default();
        if let Some(snap) = state.get("snapshot").filter(|v| !v.is_null()) {
            let new_ts = snap["timestamp"].as_f64();
            let old_ts = self.snapshot.as_ref().and_then(|s| s["timestamp"].as_f64());
            let is_new = new_ts.is_some() && new_ts != old_ts;

            if is_new || self.cpu_hist.is_empty() {
                let push_cap = |q: &mut VecDeque<f64>, val: f64| {
                    if q.len() >= 90 {
                        q.pop_front();
                    }
                    q.push_back(val);
                };
                if let Some(c) = snap["cpu"]["percent"].as_f64() {
                    push_cap(&mut self.cpu_hist, c);
                }
                if let Some(m) = snap["memory"]["percent"].as_f64() {
                    push_cap(&mut self.mem_hist, m);
                }
                if let Some(devs) = snap["gpu"]["devices"].as_array() {
                    for g in devs {
                        let key = g["uuid"]
                            .as_str()
                            .map(|s| s.to_string())
                            .unwrap_or_else(|| g["index"].as_u64().unwrap_or(0).to_string());
                        if let Some(u) = g["utilization"].as_f64() {
                            let q = self
                                .gpu_hists
                                .entry(key)
                                .or_insert_with(|| VecDeque::with_capacity(90));
                            if q.len() >= 90 {
                                q.pop_front();
                            }
                            q.push_back(u);
                        }
                    }
                }
                // Disk throughput: sum read_bps / write_bps across disk_io devices
                let (r_sum, w_sum) = if let Some(io) = snap["disk_io"].as_array() {
                    let mut has_r = false;
                    let mut has_w = false;
                    let mut rs = 0.0;
                    let mut ws = 0.0;
                    for d in io {
                        if let Some(v) = d["read_bps"].as_f64() {
                            has_r = true;
                            rs += v;
                        }
                        if let Some(v) = d["write_bps"].as_f64() {
                            has_w = true;
                            ws += v;
                        }
                    }
                    (has_r.then_some(rs), has_w.then_some(ws))
                } else {
                    (None, None)
                };
                if self.disk_hist.len() >= 90 {
                    self.disk_hist.pop_front();
                }
                self.disk_hist.push_back((r_sum, w_sum));

                push_cap(&mut self.net_rx_hist, snap["network"]["recv_bps"].as_f64().unwrap_or(0.0));
                push_cap(&mut self.net_tx_hist, snap["network"]["send_bps"].as_f64().unwrap_or(0.0));
            }
            self.snapshot = Some(snap.clone());
        }
    }

    pub fn visible_processes(&self) -> Vec<Value> {
        let Some(ref snap) = self.snapshot else {
            return Vec::new();
        };
        let raw = snap["processes"].as_array().cloned().unwrap_or_default();
        if self.tree_mode {
            return process_tree(&raw, self.sort_by.key(), self.sort_desc, &self.search_query);
        }
        let q = self.search_query.trim().to_lowercase();
        let mut rows: Vec<Value> = if q.is_empty() {
            raw
        } else {
            raw.into_iter()
                .filter(|p| {
                    p["name"].as_str().unwrap_or("").to_lowercase().contains(&q)
                        || p["user"].as_str().unwrap_or("").to_lowercase().contains(&q)
                        || p["command"].as_str().unwrap_or("").to_lowercase().contains(&q)
                        || p["pid"]
                            .as_u64()
                            .map(|n| n.to_string())
                            .unwrap_or_default()
                            .contains(&q)
                })
                .collect()
        };
        let desc = self.sort_desc;
        rows.sort_by(|a, b| {
            let ord = match self.sort_by {
                SortBy::Cpu => a["cpu"]
                    .as_f64()
                    .unwrap_or(-1.0)
                    .partial_cmp(&b["cpu"].as_f64().unwrap_or(-1.0))
                    .unwrap_or(std::cmp::Ordering::Equal),
                SortBy::Memory => a["memory"]
                    .as_f64()
                    .unwrap_or(-1.0)
                    .partial_cmp(&b["memory"].as_f64().unwrap_or(-1.0))
                    .unwrap_or(std::cmp::Ordering::Equal),
                SortBy::Swap => a["swap"]
                    .as_f64()
                    .unwrap_or(-1.0)
                    .partial_cmp(&b["swap"].as_f64().unwrap_or(-1.0))
                    .unwrap_or(std::cmp::Ordering::Equal),
                SortBy::Net => {
                    let va = a["net_recv_bps"].as_f64().unwrap_or(0.0)
                        + a["net_send_bps"].as_f64().unwrap_or(0.0);
                    let vb = b["net_recv_bps"].as_f64().unwrap_or(0.0)
                        + b["net_send_bps"].as_f64().unwrap_or(0.0);
                    va.partial_cmp(&vb).unwrap_or(std::cmp::Ordering::Equal)
                }
                SortBy::Pid => a["pid"].as_u64().unwrap_or(0).cmp(&b["pid"].as_u64().unwrap_or(0)),
                SortBy::Name => a["name"].as_str().unwrap_or("").cmp(b["name"].as_str().unwrap_or("")),
            };
            let primary = if desc { ord.reverse() } else { ord };
            if primary == std::cmp::Ordering::Equal {
                a["pid"].as_u64().unwrap_or(0).cmp(&b["pid"].as_u64().unwrap_or(0))
            } else {
                primary
            }
        });
        rows
    }

    pub fn gpu_process_rows(&self) -> Vec<(u64, Value)> {
        let Some(ref snap) = self.snapshot else {
            return Vec::new();
        };
        let mut out = Vec::new();
        if let Some(devs) = snap["gpu"]["devices"].as_array() {
            for g in devs {
                let dev_idx = g["index"].as_u64().unwrap_or(0);
                if let Some(ps) = g["processes"].as_array() {
                    for p in ps {
                        out.push((dev_idx, p.clone()));
                    }
                }
            }
        }
        out.sort_by(|a, b| {
            let ga = a.1["gpu_utilization"].as_f64().unwrap_or(-1.0);
            let gb = b.1["gpu_utilization"].as_f64().unwrap_or(-1.0);
            gb.partial_cmp(&ga)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| {
                    b.1["memory"]
                        .as_u64()
                        .unwrap_or(0)
                        .cmp(&a.1["memory"].as_u64().unwrap_or(0))
                })
                .then_with(|| a.0.cmp(&b.0))
                .then_with(|| {
                    a.1["pid"]
                        .as_u64()
                        .unwrap_or(0)
                        .cmp(&b.1["pid"].as_u64().unwrap_or(0))
                })
        });
        out
    }

    pub fn selected_process(&self) -> Option<Value> {
        if self.page == Page::Gpu {
            let gp = self.gpu_process_rows();
            if let Some((_, p)) = gp.get(self.gpu_proc_selected.min(gp.len().saturating_sub(1))) {
                let pid = p["pid"].as_u64().unwrap_or(0);
                if let Some(ref snap) = self.snapshot {
                    if let Some(full) = snap["processes"]
                        .as_array()
                        .and_then(|arr| arr.iter().find(|x| x["pid"].as_u64() == Some(pid)))
                    {
                        return Some(full.clone());
                    }
                }
                return Some(p.clone());
            }
        }
        let rows = self.visible_processes();
        if rows.is_empty() {
            return None;
        }
        let idx = self.proc_selected.min(rows.len() - 1);
        rows.into_iter().nth(idx)
    }

    pub fn set_banner(&mut self, msg: impl Into<String>) {
        let s = msg.into();
        if s.is_empty() {
            self.banner_msg.clear();
            self.banner_msg_at = None;
        } else {
            self.banner_msg = s;
            self.banner_msg_at = Some(std::time::Instant::now());
        }
    }

    pub fn clear_banner(&mut self) {
        self.banner_msg.clear();
        self.banner_msg_at = None;
    }

    pub fn expire_banner(&mut self) -> bool {
        if let Some(at) = self.banner_msg_at {
            if at.elapsed() >= std::time::Duration::from_secs(3) {
                if let Modal::Command(cm) = &mut self.modal {
                    if cm.status == self.banner_msg {
                        cm.status.clear();
                    }
                }
                self.clear_banner();
                return true;
            }
        }
        false
    }

    pub fn toggle_language(&mut self) {
        let next = if self.is_zh() { "en" } else { "zh-TW" };
        self.settings.language = next.to_string();
        let _ = save_settings(&json!({ "language": next }));
    }

    pub fn toggle_sort_column(&mut self, col: &str) {
        let target = match col {
            "pid" => SortBy::Pid,
            "cpu" => SortBy::Cpu,
            "memory" => SortBy::Memory,
            "swap" => SortBy::Swap,
            "net" => SortBy::Net,
            "name" | "command" | "user" => SortBy::Name,
            _ => return,
        };
        if self.sort_by == target {
            self.sort_desc = !self.sort_desc;
        } else {
            self.sort_by = target;
            self.sort_desc = matches!(target, SortBy::Cpu | SortBy::Memory | SortBy::Swap | SortBy::Net);
        }
    }

    pub fn cycle_host(&mut self, delta: isize) {
        if self.host_ids.len() <= 1 {
            return;
        }
        let len = self.host_ids.len() as isize;
        self.host_idx = ((self.host_idx as isize + delta).rem_euclid(len)) as usize;
        self.cpu_hist.clear();
        self.mem_hist.clear();
        self.gpu_hists.clear();
        self.disk_hist.clear();
        self.net_rx_hist.clear();
        self.net_tx_hist.clear();
        self.refresh();
    }

    pub fn open_command_modal(&mut self, proc: &Value, gpu_dev: Option<u64>, allow_kill: bool) {
        let pid = proc["pid"].as_u64().unwrap_or(0) as u32;
        let name = proc["name"].as_str().unwrap_or("?").to_string();
        let command = proc["command"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or(&name)
            .to_string();
        let create_time = proc["create_time"].as_f64();
        let (cwd, script) = crate::processes::process_location(pid);
        let title = if let Some(dev) = gpu_dev {
            format!("GPU {dev}  ·  PID {pid}")
        } else {
            format!("PID {pid}")
        };
        self.modal = Modal::Command(CommandModalState {
            title,
            command,
            cwd,
            script,
            kill_pid: if allow_kill { Some(pid) } else { None },
            kill_create_time: if allow_kill { create_time } else { None },
            kill_name: if allow_kill { Some(name) } else { None },
            scroll: 0,
            max_scroll: 0,
            status: String::new(),
            sel_anchor: None,
            sel_end: None,
            selecting: false,
            wrapped_lines: Vec::new(),
            wrapped_breaks: Vec::new(),
            text_area: Rect::default(),
        });
    }

    pub fn open_process_inspect(&mut self) {
        let Some(p) = self.selected_process() else {
            let m = if self.is_zh() { "請先選取程序" } else { "Select a process first" };
            self.set_banner(m);
            return;
        };
        let pid = p["pid"].as_u64().unwrap_or(0) as u32;
        let ct = p["create_time"].as_f64().unwrap_or(0.0);
        match inspect_process(pid, ct, self.snapshot.as_ref()) {
            Ok(info) => {
                self.modal = Modal::ProcessInspect {
                    pid,
                    create_time: ct,
                    info,
                    status: String::new(),
                };
            }
            Err(e) => self.set_banner(e.to_string()),
        }
    }

    pub fn open_kill_confirm(&mut self, force: bool) {
        if let Modal::Command(ref c) = self.modal {
            if let (Some(pid), Some(ct), Some(ref name)) = (c.kill_pid, c.kill_create_time, &c.kill_name) {
                self.modal = Modal::KillConfirm {
                    pid,
                    create_time: ct,
                    name: name.clone(),
                    force,
                };
                return;
            }
        }
        let Some(p) = self.selected_process() else {
            return;
        };
        let pid = p["pid"].as_u64().unwrap_or(0) as u32;
        if pid <= 1 || pid == std::process::id() {
            let m = if self.is_zh() { format!("無法強制結束 PID {pid}") } else { format!("Cannot kill PID {pid}") };
            self.set_banner(m);
            return;
        }
        let ct = p["create_time"].as_f64().unwrap_or(0.0);
        let name = p["name"].as_str().unwrap_or("?").to_string();
        self.modal = Modal::KillConfirm {
            pid,
            create_time: ct,
            name,
            force,
        };
    }

    pub fn execute_kill(&mut self) {
        if let Modal::KillConfirm {
            pid,
            create_time,
            force,
            ..
        } = self.modal.clone()
        {
            let action = if force { "kill" } else { "terminate" };
            match control_process(pid, create_time, action, None) {
                Ok(_) => {
                    let m = if self.is_zh() { format!("已送出強制結束指令給 PID {pid}") } else { format!("Kill sent to PID {pid}") };
                    self.set_banner(m);
                }
                Err(e) => self.set_banner(e.to_string()),
            }
            self.modal = Modal::None;
        }
    }

    pub fn execute_inspect_action(&mut self, action: &str, priority: Option<&str>) {
        if let Modal::ProcessInspect {
            pid,
            create_time,
            ref mut status,
            ..
        } = self.modal
        {
            match control_process(pid, create_time, action, priority) {
                Ok(_) => *status = format!("OK: {action}"),
                Err(e) => *status = format!("Error: {e}"),
            }
        }
    }

    fn spawn_disk_scan(
        target: PathBuf,
        mountpoints: Vec<String>,
        cancel: Arc<AtomicBool>,
        progress: Arc<Mutex<DiskScanProgress>>,
    ) {
        thread::spawn(move || {
            let mut rows: HashMap<PathBuf, DiskEntry> = HashMap::new();
            let mut last_pub = std::time::Instant::now() - std::time::Duration::from_secs(10);
            let res = DiskTree::new(&target, &mountpoints).and_then(|mut tree| {
                let c = cancel.clone();
                let mut first_batch = true;
                tree.scan_streaming(&move || c.load(Ordering::Relaxed), |batch| {
                    for item in batch {
                        rows.insert(item.path.clone(), item);
                    }
                    let now = std::time::Instant::now();
                    if (first_batch || now.duration_since(last_pub) >= std::time::Duration::from_millis(250))
                        && !cancel.load(Ordering::Relaxed)
                    {
                        first_batch = false;
                        last_pub = now;
                        let mut snapshot: Vec<DiskEntry> = rows.values().cloned().collect();
                        sort_disk_entries(&mut snapshot);
                        let mut guard = progress.lock().unwrap();
                        guard.entries = snapshot;
                        guard.done = false;
                        guard.version += 1;
                    }
                })?;
                Ok(tree)
            });
            if cancel.load(Ordering::Relaxed) {
                return;
            }
            let mut final_rows: Vec<DiskEntry> = rows.into_values().collect();
            sort_disk_entries(&mut final_rows);
            let mut guard = progress.lock().unwrap();
            match res {
                Ok(tree) => {
                    guard.entries = final_rows;
                    guard.done = true;
                    guard.error = None;
                    guard.tree = Some(Arc::new(tree));
                    guard.version += 1;
                }
                Err(e) => {
                    guard.entries = final_rows;
                    guard.done = true;
                    guard.error = Some(e);
                    guard.version += 1;
                }
            }
        });
    }

    pub fn open_disk_modal(&mut self, mount: PathBuf) {
        let mountpoints: Vec<String> = self
            .snapshot
            .as_ref()
            .and_then(|s| s["disks"].as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|d| d["mountpoint"].as_str().or_else(|| d["mount"].as_str()))
                    .map(|s| s.to_string())
                    .collect()
            })
            .unwrap_or_default();
        let cancel = Arc::new(AtomicBool::new(false));
        let progress = Arc::new(Mutex::new(DiskScanProgress::default()));
        let st = DiskModalState {
            root: mount.clone(),
            current: mount.clone(),
            mountpoints: mountpoints.clone(),
            entries: Vec::new(),
            selected: 0,
            scanning: true,
            error: None,
            cancel: cancel.clone(),
            progress: progress.clone(),
            applied_version: 0,
            cache: HashMap::new(),
            trees: Vec::new(),
        };
        Self::spawn_disk_scan(mount, mountpoints, cancel, progress);
        self.modal = Modal::DiskUsage(st);
    }

    pub fn disk_modal_navigate(&mut self, target: PathBuf, refresh: bool) {
        if let Modal::DiskUsage(ref mut d) = self.modal {
            d.cancel.store(true, Ordering::Relaxed);
            d.current = target.clone();
            d.selected = 0;
            d.error = None;
            if !refresh {
                if let Some(cached) = d.cache.get(&target).cloned() {
                    d.entries = cached;
                    d.scanning = false;
                    return;
                }
                if let Some(tree) = d.trees.iter().find(|t| t.directories.contains_key(&target)).cloned() {
                    let children = tree.cached_children_readonly(&target, &|| false);
                    d.cache.insert(target, children.clone());
                    d.entries = children;
                    d.scanning = false;
                    return;
                }
            }
            let cancel = Arc::new(AtomicBool::new(false));
            let progress = Arc::new(Mutex::new(DiskScanProgress::default()));
            d.entries.clear();
            d.scanning = true;
            d.cancel = cancel.clone();
            d.progress = progress.clone();
            d.applied_version = 0;
            Self::spawn_disk_scan(target, d.mountpoints.clone(), cancel, progress);
        }
    }

    pub fn disk_modal_rescan(&mut self) {
        let cur = if let Modal::DiskUsage(ref mut d) = self.modal {
            d.cache.clear();
            d.trees.clear();
            Some(d.current.clone())
        } else {
            None
        };
        if let Some(path) = cur {
            self.disk_modal_navigate(path, true);
        }
    }

    pub fn open_swap_modal(&mut self) {
        let devices = swap_devices().unwrap_or_default();
        let can_clear = self
            .snapshot
            .as_ref()
            .map(|s| {
                let swap_used = s["memory"]["swap"]["used"].as_u64().unwrap_or(0);
                let mem_avail = s["memory"]["available"].as_u64().unwrap_or(0);
                let mem_total = s["memory"]["total"].as_u64().unwrap_or(0);
                enough_memory(mem_avail, swap_used, mem_total)
            })
            .unwrap_or(false);
        let status = if self.swap_clear_running {
            self.swap_clear_status.lock().unwrap().clone()
        } else {
            String::new()
        };
        let prev_sel = if let Modal::Swap(ref s) = self.modal { s.selected } else { 0 };
        self.modal = Modal::Swap(SwapModalState {
            devices,
            can_clear,
            confirm: false,
            selected: prev_sel,
            status,
            error: None,
        });
    }

    pub fn request_swap_clear(&mut self) {
        if self.swap_clear_running {
            return;
        }
        let zh = self.is_zh();
        let (used, avail, total) = self
            .snapshot
            .as_ref()
            .map(|s| (
                s["memory"]["swap"]["used"].as_u64().unwrap_or(0),
                s["memory"]["available"].as_u64().unwrap_or(0),
                s["memory"]["total"].as_u64().unwrap_or(0),
            ))
            .unwrap_or((0, 0, 0));
        if let Modal::Swap(ref mut sw) = self.modal {
            if used == 0 {
                sw.status = if zh { "目前沒有 Swap 資料。".into() } else { "No swap pages to clear.".into() };
                sw.error = None;
                return;
            }
            if !enough_memory(avail, used, total) {
                sw.can_clear = false;
                sw.error = Some(if zh {
                    "可用 RAM 不足，暫時無法清除 Swap。".into()
                } else {
                    "Not enough available RAM to clear swap.".into()
                });
                return;
            }
            sw.can_clear = true;
            sw.error = None;
            sw.confirm = true;
        }
    }

    pub fn start_swap_clear_async(&mut self) {
        if self.swap_clear_running {
            return;
        }
        let zh = self.is_zh();
        self.swap_clear_running = true;
        *self.swap_clear_result.lock().unwrap() = None;
        let init_msg = if zh { "正在清除 Swap…".to_string() } else { "Clearing swap…".to_string() };
        *self.swap_clear_status.lock().unwrap() = init_msg.clone();
        if let Modal::Swap(ref mut sw) = self.modal {
            sw.confirm = false;
            sw.error = None;
            sw.status = init_msg;
        }
        let res_slot = self.swap_clear_result.clone();
        let st_slot = self.swap_clear_status.clone();
        thread::spawn(move || {
            let r = clear_swap(|phase| {
                let msg = match phase {
                    "swapoff" => if zh { "正在停用 Swap 並將頁面搬回 RAM… (swapoff -a)" } else { "Moving swap pages back to RAM… (swapoff -a)" },
                    "swapon" => if zh { "正在重新啟用 Swap… (swapon -a)" } else { "Re-enabling swap… (swapon -a)" },
                    _ => phase,
                };
                *st_slot.lock().unwrap() = msg.to_string();
            });
            *res_slot.lock().unwrap() = Some(r);
        });
    }

    pub fn execute_swap_clear(&mut self) {
        self.pending_sudo_swap_clear = true;
    }

    pub fn open_history_modal(&mut self) {
        let mut st = HistoryModalState {
            window_idx: 0,
            metric_idx: 0,
            points: Vec::new(),
            selected: 0,
            peak_snapshot: None,
        };
        self.load_history_points(&mut st);
        self.modal = Modal::History(st);
    }

    pub fn load_history_points(&self, st: &mut HistoryModalState) {
        let secs = match st.window_idx {
            0 => 3600.0,
            1 => 21600.0,
            2 => 86400.0,
            _ => 604800.0,
        };
        let host = self.current_host_id().unwrap_or("local");
        let resp = self.controller.history(Some(host), secs, 240);
        st.points = resp["points"].as_array().cloned().unwrap_or_default();
        st.selected = st.points.len().saturating_sub(1);
        st.peak_snapshot = None;
    }

    pub fn open_alerts_modal(&mut self) {
        let mut st = AlertsModalState {
            active_only: false,
            events: Vec::new(),
            selected: 0,
            status: String::new(),
        };
        let resp = self.controller.events(None, false, 100);
        st.events = resp["events"].as_array().cloned().unwrap_or_default();
        self.modal = Modal::Alerts(st);
    }

    pub fn reload_alerts(&mut self) {
        let active_only = match self.modal {
            Modal::Alerts(ref a) => a.active_only,
            _ => return,
        };
        let resp = self.controller.events(None, active_only, 100);
        if let Modal::Alerts(ref mut a) = self.modal {
            a.events = resp["events"].as_array().cloned().unwrap_or_default();
            if a.selected >= a.events.len() {
                a.selected = a.events.len().saturating_sub(1);
            }
        }
    }

    pub fn ack_selected_alert(&mut self) {
        let id = match self.modal {
            Modal::Alerts(ref a) => a.events.get(a.selected).and_then(|e| e["id"].as_i64()),
            _ => None,
        };
        if let Some(id) = id {
            let _ = self.controller.acknowledge(id);
            self.reload_alerts();
            if let Modal::Alerts(ref mut a) = self.modal {
                a.status = format!("Acknowledged #{id}");
            }
        }
    }

    pub fn open_settings_modal(&mut self) {
        let s = &self.settings;
        let opt = |v: Option<f64>| v.map(|x| format!("{x}")).unwrap_or_default();
        let fields = vec![
            ("language", s.language.clone()),
            ("interval", format!("{}", s.interval)),
            ("retention_days", format!("{}", s.retention_days)),
            ("alerts_enabled", format!("{}", s.alerts_enabled)),
            ("alert_duration", format!("{}", s.alert_duration)),
            ("cpu", opt(s.thresholds.cpu)),
            ("memory", opt(s.thresholds.memory)),
            ("disk", opt(s.thresholds.disk)),
            ("gpu_temperature", opt(s.thresholds.gpu_temperature)),
            ("gpu_memory", opt(s.thresholds.gpu_memory)),
            ("gpu_idle", opt(s.thresholds.gpu_idle)),
            ("notification_webhook_url", s.notification_webhook_url.clone()),
            ("web_port", format!("{}", s.web_port)),
        ];
        self.modal = Modal::Settings(SettingsModalState {
            fields,
            selected: 0,
            editing: false,
            edit_buf: String::new(),
            edit_cursor: 0,
            status: String::new(),
        });
    }

    pub fn save_settings_modal(&mut self) {
        let fields = match self.modal {
            Modal::Settings(ref st) => st.fields.clone(),
            _ => return,
        };
        let get = |k: &str| {
            fields
                .iter()
                .find(|(fk, _)| *fk == k)
                .map(|(_, v)| v.clone())
                .unwrap_or_default()
        };
        let f = |k: &str, d: f64| get(k).parse::<f64>().unwrap_or(d);
        let u = |k: &str, d: u64| get(k).parse::<u64>().unwrap_or(d);
        let b = |k: &str| matches!(get(k).to_lowercase().as_str(), "true" | "1" | "yes" | "on");
        let opt_f = |k: &str| {
            let v = get(k);
            if v.trim().is_empty() { Value::Null } else { v.parse::<f64>().map(Value::from).unwrap_or(Value::Null) }
        };
        let payload = json!({
            "language": get("language"),
            "interval": f("interval", 1.0),
            "retention_days": u("retention_days", 7),
            "alerts_enabled": b("alerts_enabled"),
            "alert_duration": f("alert_duration", 30.0),
            "thresholds": {
                "cpu": opt_f("cpu"),
                "memory": opt_f("memory"),
                "disk": opt_f("disk"),
                "gpu_temperature": opt_f("gpu_temperature"),
                "gpu_memory": opt_f("gpu_memory"),
                "gpu_idle": opt_f("gpu_idle"),
            },
            "notification_webhook_url": get("notification_webhook_url"),
            "web_port": u("web_port", 8765),
        });
        match self.controller.update_settings(&payload) {
            Ok(updated) => {
                if let Ok(parsed) = serde_json::from_value::<Settings>(updated) {
                    self.settings = parsed;
                }
                if let Modal::Settings(ref mut st) = self.modal {
                    st.status = if self.settings.language.starts_with("zh") {
                        "設定已儲存".into()
                    } else {
                        "Settings saved".into()
                    };
                }
            }
            Err(e) => {
                if let Modal::Settings(ref mut st) = self.modal {
                    st.status = format!("Error: {e}");
                }
            }
        }
    }

    pub fn launch_web_dashboard(&mut self) {
        let host = "127.0.0.1".to_string();
        let port = self.settings.web_port;
        let url = format!("http://{host}:{port}");
        let exe = crate::resolve_current_exe();
        let _ = std::process::Command::new(exe)
            .args(["--web", "--host", &host, "--port", &port.to_string()])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
        let m = if self.is_zh() { format!("網頁已開啟：{url}") } else { format!("Dashboard ready: {url}") };
        self.set_banner(m);
    }
}
