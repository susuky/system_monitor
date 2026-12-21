//! TUI state, modal state machines, and live controller integration.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use serde_json::{json, Value};

use crate::disk_usage::{DiskEntry, DiskTree};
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

#[derive(Debug, Clone)]
pub struct DiskModalState {
    pub root: PathBuf,
    pub current: PathBuf,
    pub entries: Vec<DiskEntry>,
    pub selected: usize,
    pub scanning: bool,
    pub error: Option<String>,
    pub cancel: Arc<AtomicBool>,
    pub result: Arc<Mutex<Option<Result<Vec<DiskEntry>, String>>>>,
}

#[derive(Debug, Clone)]
pub struct SwapModalState {
    pub devices: Vec<SwapDevice>,
    pub can_clear: bool,
    pub confirm: bool,
    pub status: String,
    pub error: Option<String>,
}

#[derive(Debug, Clone)]
pub struct HistoryModalState {
    pub window_idx: usize, // 0=1h, 1=6h, 2=24h, 3=7d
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
    pub status: String,
}

#[derive(Debug, Clone)]
pub enum Modal {
    None,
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
    pub sort_by: SortBy,
    pub sort_desc: bool,
    pub tree_mode: bool,
    pub proc_selected: usize,
    pub disk_selected: usize,
    pub core_by_busy: bool,
    pub cpu_hist: VecDeque<f64>,
    pub mem_hist: VecDeque<f64>,
    pub gpu_hist: VecDeque<f64>,
    pub net_rx_hist: VecDeque<f64>,
    pub net_tx_hist: VecDeque<f64>,
    pub modal: Modal,
    pub banner_msg: String,
    pub should_quit: bool,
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
            sort_by: SortBy::Cpu,
            sort_desc: true,
            tree_mode: false,
            proc_selected: 0,
            disk_selected: 0,
            core_by_busy: false,
            cpu_hist: VecDeque::with_capacity(90),
            mem_hist: VecDeque::with_capacity(90),
            gpu_hist: VecDeque::with_capacity(90),
            net_rx_hist: VecDeque::with_capacity(90),
            net_tx_hist: VecDeque::with_capacity(90),
            modal: Modal::None,
            banner_msg: String::new(),
            should_quit: false,
        }
    }

    pub fn current_host_id(&self) -> Option<&str> {
        self.host_ids.get(self.host_idx).map(|s| s.as_str())
    }

    pub fn refresh(&mut self) {
        // Check async disk usage scan completion
        if let Modal::DiskUsage(ref mut d) = self.modal {
            if d.scanning {
                if let Some(res) = d.result.lock().unwrap().take() {
                    d.scanning = false;
                    match res {
                        Ok(entries) => {
                            d.entries = entries;
                            d.selected = 0;
                            d.error = None;
                        }
                        Err(e) => d.error = Some(e),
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
            let push_cap = |q: &mut VecDeque<f64>, val: f64| {
                if q.len() >= 90 { q.pop_front(); }
                q.push_back(val);
            };
            if let Some(c) = snap["cpu"]["percent"].as_f64() { push_cap(&mut self.cpu_hist, c); }
            if let Some(m) = snap["memory"]["percent"].as_f64() { push_cap(&mut self.mem_hist, m); }
            if let Some(g) = snap["gpu"]["devices"][0]["utilization"].as_f64() { push_cap(&mut self.gpu_hist, g); }
            push_cap(&mut self.net_rx_hist, snap["network"]["recv_bps"].as_f64().unwrap_or(0.0));
            push_cap(&mut self.net_tx_hist, snap["network"]["send_bps"].as_f64().unwrap_or(0.0));
            self.snapshot = Some(snap.clone());
        }
    }
}

impl TuiApp {
    pub fn visible_processes(&self) -> Vec<Value> {
        let Some(ref snap) = self.snapshot else { return Vec::new(); };
        let raw = snap["processes"].as_array().cloned().unwrap_or_default();
        if self.tree_mode {
            return process_tree(&raw, self.sort_by.key(), self.sort_desc, &self.search_query);
        }
        let q = self.search_query.trim().to_lowercase();
        let mut rows: Vec<Value> = if q.is_empty() {
            raw
        } else {
            raw.into_iter().filter(|p| {
                p["name"].as_str().unwrap_or("").to_lowercase().contains(&q)
                    || p["user"].as_str().unwrap_or("").to_lowercase().contains(&q)
                    || p["command"].as_str().unwrap_or("").to_lowercase().contains(&q)
                    || p["pid"].as_u64().map(|n| n.to_string()).unwrap_or_default().contains(&q)
            }).collect()
        };
        let desc = self.sort_desc;
        rows.sort_by(|a, b| {
            let ord = match self.sort_by {
                SortBy::Cpu => a["cpu"].as_f64().unwrap_or(0.0).partial_cmp(&b["cpu"].as_f64().unwrap_or(0.0)).unwrap_or(std::cmp::Ordering::Equal),
                SortBy::Memory => a["memory"].as_f64().unwrap_or(0.0).partial_cmp(&b["memory"].as_f64().unwrap_or(0.0)).unwrap_or(std::cmp::Ordering::Equal),
                SortBy::Swap => a["swap"].as_f64().unwrap_or(0.0).partial_cmp(&b["swap"].as_f64().unwrap_or(0.0)).unwrap_or(std::cmp::Ordering::Equal),
                SortBy::Net => {
                    let va = a["net_recv_bps"].as_f64().unwrap_or(0.0) + a["net_send_bps"].as_f64().unwrap_or(0.0);
                    let vb = b["net_recv_bps"].as_f64().unwrap_or(0.0) + b["net_send_bps"].as_f64().unwrap_or(0.0);
                    va.partial_cmp(&vb).unwrap_or(std::cmp::Ordering::Equal)
                }
                SortBy::Pid => a["pid"].as_u64().unwrap_or(0).cmp(&b["pid"].as_u64().unwrap_or(0)),
                SortBy::Name => a["name"].as_str().unwrap_or("").cmp(b["name"].as_str().unwrap_or("")),
            };
            if desc { ord.reverse() } else { ord }
        });
        rows
    }

    pub fn selected_process(&self) -> Option<Value> {
        let rows = self.visible_processes();
        if rows.is_empty() { return None; }
        let idx = self.proc_selected.min(rows.len() - 1);
        rows.into_iter().nth(idx)
    }

    pub fn toggle_language(&mut self) {
        let next = if self.settings.language.starts_with("zh") { "en" } else { "zh-TW" };
        self.settings.language = next.to_string();
        let _ = save_settings(&json!({ "language": next }));
        self.banner_msg = if next == "zh-TW" { "語言已切換為繁體中文".into() } else { "Language switched to English".into() };
    }

    pub fn cycle_host(&mut self, delta: isize) {
        if self.host_ids.len() <= 1 { return; }
        let len = self.host_ids.len() as isize;
        self.host_idx = ((self.host_idx as isize + delta).rem_euclid(len)) as usize;
        self.cpu_hist.clear();
        self.mem_hist.clear();
        self.gpu_hist.clear();
        self.net_rx_hist.clear();
        self.net_tx_hist.clear();
        self.refresh();
    }

    pub fn open_process_inspect(&mut self) {
        let Some(p) = self.selected_process() else { return; };
        let pid = p["pid"].as_u64().unwrap_or(0) as u32;
        let ct = p["create_time"].as_f64().unwrap_or(0.0);
        let is_local = self.host_idx == 0;
        let info = if is_local {
            inspect_process(pid, ct, Some(&p)).unwrap_or_else(|e| json!({
                "pid": pid, "name": p["name"], "user": p["user"], "command": p["command"],
                "error": e.detail,
            }))
        } else {
            p.clone()
        };
        self.modal = Modal::ProcessInspect { pid, create_time: ct, info, status: String::new() };
    }

    pub fn run_process_action(&mut self, action: &str, priority: Option<&str>) {
        if let Modal::ProcessInspect { pid, create_time, ref mut status, .. } = self.modal {
            if self.host_idx != 0 {
                *status = "Remote host process control is disabled".into();
                return;
            }
            match control_process(pid, create_time, action, priority) {
                Ok(res) => *status = format!("OK: {action} ({})", res["status"].as_str().unwrap_or("done")),
                Err(e) => *status = format!("Error: {}", e.detail),
            }
        }
    }

    pub fn open_kill_confirm(&mut self, force: bool) {
        if self.host_idx != 0 {
            self.banner_msg = "Cannot kill processes on remote SSH host".into();
            return;
        }
        let Some(p) = self.selected_process() else { return; };
        self.modal = Modal::KillConfirm {
            pid: p["pid"].as_u64().unwrap_or(0) as u32,
            create_time: p["create_time"].as_f64().unwrap_or(0.0),
            name: p["name"].as_str().unwrap_or("?").to_string(),
            force,
        };
    }

    pub fn confirm_kill(&mut self) {
        if let Modal::KillConfirm { pid, create_time, force, .. } = self.modal.clone() {
            let act = if force { "kill" } else { "terminate" };
            match control_process(pid, create_time, act, None) {
                Ok(_) => self.banner_msg = format!("Sent {act} to PID {pid}"),
                Err(e) => self.banner_msg = format!("Failed ({pid}): {}", e.detail),
            }
            self.modal = Modal::None;
        }
    }

    pub fn open_disk_usage(&mut self, mount: PathBuf) {
        let mountpoints: Vec<String> = self.snapshot.as_ref()
            .and_then(|s| s["disks"].as_array())
            .map(|arr| arr.iter().filter_map(|d| d["mount"].as_str().map(|s| s.to_string())).collect())
            .unwrap_or_default();
        let cancel = Arc::new(AtomicBool::new(false));
        let result: Arc<Mutex<Option<Result<Vec<DiskEntry>, String>>>> = Arc::new(Mutex::new(None));
        let state = DiskModalState {
            root: mount.clone(),
            current: mount.clone(),
            entries: Vec::new(),
            selected: 0,
            scanning: true,
            error: None,
            cancel: cancel.clone(),
            result: result.clone(),
        };
        self.modal = Modal::DiskUsage(state);
        thread::spawn(move || {
            let res = DiskTree::new(&mount, &mountpoints).map(|mut tree| {
                let c = cancel.clone();
                tree.scan(&move || c.load(Ordering::SeqCst))
            });
            *result.lock().unwrap() = Some(res);
        });
    }

    pub fn drill_disk_usage(&mut self, path: PathBuf) {
        if let Modal::DiskUsage(ref d) = self.modal {
            d.cancel.store(true, Ordering::SeqCst);
        }
        self.open_disk_usage(path);
    }

    pub fn open_swap_modal(&mut self) {
        let devices = swap_devices().unwrap_or_default();
        let (avail, used, total) = self.snapshot.as_ref().map(|s| (
            s["memory"]["available"].as_u64().unwrap_or(0),
            s["memory"]["swap"]["used"].as_u64().unwrap_or(0),
            s["memory"]["total"].as_u64().unwrap_or(0),
        )).unwrap_or((0, 0, 0));
        let can_clear = !devices.is_empty() && used > 0 && enough_memory(avail, used, total);
        self.modal = Modal::Swap(SwapModalState {
            devices,
            can_clear,
            confirm: false,
            status: String::new(),
            error: None,
        });
    }

    pub fn run_swap_clear(&mut self) {
        if let Modal::Swap(ref mut st) = self.modal {
            let mut last = String::new();
            match clear_swap(|m| last = m.to_string()) {
                Ok(()) => {
                    st.status = if last.is_empty() { "Swap cleared".into() } else { last };
                    st.error = None;
                    st.confirm = false;
                    st.devices = swap_devices().unwrap_or_default();
                }
                Err(e) => {
                    st.error = Some(e);
                    st.confirm = false;
                }
            }
        }
    }

    pub fn open_history_modal(&mut self) {
        self.modal = Modal::History(HistoryModalState {
            window_idx: 0,
            points: Vec::new(),
            selected: 0,
            peak_snapshot: None,
        });
        self.reload_history();
    }

    pub fn reload_history(&mut self) {
        let windows = [3600.0, 21600.0, 86400.0, 604800.0];
        let win_idx = match self.modal {
            Modal::History(ref h) => h.window_idx.min(3),
            _ => return,
        };
        let hist = self.controller.history(self.current_host_id(), windows[win_idx], 120);
        let pts = hist["points"].as_array().cloned().unwrap_or_default();
        if let Modal::History(ref mut h) = self.modal {
            h.points = pts;
            h.selected = h.points.len().saturating_sub(1);
            h.peak_snapshot = None;
        }
    }

    pub fn inspect_history_point(&mut self) {
        let ts = match self.modal {
            Modal::History(ref h) => h.points.get(h.selected).and_then(|p| p["timestamp"].as_f64()),
            _ => None,
        };
        if let Some(t) = ts {
            let res = self.controller.snapshot_at(self.current_host_id(), t);
            if let Modal::History(ref mut h) = self.modal {
                h.peak_snapshot = res.get("snapshot").filter(|v| !v.is_null()).cloned();
            }
        }
    }

    pub fn open_alerts_modal(&mut self) {
        let active_only = false;
        let evs = self.controller.events(self.current_host_id(), active_only, 100)["events"]
            .as_array().cloned().unwrap_or_default();
        self.modal = Modal::Alerts(AlertsModalState {
            active_only,
            events: evs,
            selected: 0,
            status: String::new(),
        });
    }

    pub fn reload_alerts(&mut self) {
        let active_only = match self.modal {
            Modal::Alerts(ref a) => a.active_only,
            _ => return,
        };
        let evs = self.controller.events(self.current_host_id(), active_only, 100)["events"]
            .as_array().cloned().unwrap_or_default();
        if let Modal::Alerts(ref mut a) = self.modal {
            a.events = evs;
            if a.selected >= a.events.len() { a.selected = a.events.len().saturating_sub(1); }
        }
    }

    pub fn ack_selected_alert(&mut self) {
        let id = match self.modal {
            Modal::Alerts(ref a) => a.events.get(a.selected).and_then(|e| e["id"].as_i64()),
            _ => None,
        };
        if let Some(eid) = id {
            let msg = match self.controller.acknowledge(eid) {
                Ok(true) => format!("Acknowledged #{eid}"),
                Ok(false) => format!("Already acknowledged #{eid}"),
                Err(e) => format!("Error: {e}"),
            };
            self.reload_alerts();
            if let Modal::Alerts(ref mut a) = self.modal { a.status = msg; }
        }
    }

    pub fn open_settings_modal(&mut self) {
        let s = &self.settings;
        let fields = vec![
            ("interval", format!("{}", s.interval)),
            ("language", s.language.clone()),
            ("retention_days", format!("{}", s.retention_days)),
            ("alerts_enabled", format!("{}", s.alerts_enabled)),
            ("alert_duration", format!("{}", s.alert_duration)),
            ("thresholds.cpu", s.thresholds.cpu.map(|v| v.to_string()).unwrap_or_default()),
            ("thresholds.memory", s.thresholds.memory.map(|v| v.to_string()).unwrap_or_default()),
            ("thresholds.gpu_memory", s.thresholds.gpu_memory.map(|v| v.to_string()).unwrap_or_default()),
            ("thresholds.gpu_temperature", s.thresholds.gpu_temperature.map(|v| v.to_string()).unwrap_or_default()),
            ("thresholds.disk", s.thresholds.disk.map(|v| v.to_string()).unwrap_or_default()),
            ("notification_webhook_url", s.notification_webhook_url.clone()),
            ("notification_webhook_format", s.notification_webhook_format.clone()),
        ];
        self.modal = Modal::Settings(SettingsModalState {
            fields,
            selected: 0,
            editing: false,
            edit_buf: String::new(),
            status: String::new(),
        });
    }

    pub fn save_settings_modal(&mut self) {
        let fields = match self.modal {
            Modal::Settings(ref s) => s.fields.clone(),
            _ => return,
        };
        let get = |k: &str| fields.iter().find(|(fk, _)| *fk == k).map(|(_, v)| v.clone()).unwrap_or_default();
        let patch = json!({
            "interval": get("interval").parse::<f64>().unwrap_or(self.settings.interval),
            "language": get("language"),
            "retention_days": get("retention_days").parse::<i64>().unwrap_or(self.settings.retention_days),
            "alerts_enabled": matches!(get("alerts_enabled").to_lowercase().as_str(), "true" | "1" | "yes"),
            "alert_duration": get("alert_duration").parse::<f64>().unwrap_or(self.settings.alert_duration),
            "thresholds": {
                "cpu": get("thresholds.cpu").trim().parse::<f64>().ok(),
                "memory": get("thresholds.memory").trim().parse::<f64>().ok(),
                "gpu_memory": get("thresholds.gpu_memory").trim().parse::<f64>().ok(),
                "gpu_temperature": get("thresholds.gpu_temperature").trim().parse::<f64>().ok(),
                "disk": get("thresholds.disk").trim().parse::<f64>().ok(),
            },
            "notification_webhook_url": get("notification_webhook_url"),
            "notification_webhook_format": get("notification_webhook_format"),
        });
        let msg = match self.controller.update_settings(&patch) {
            Ok(_) => {
                self.settings = crate::settings::load_settings();
                "Settings saved".into()
            }
            Err(e) => format!("Error: {e}"),
        };
        if let Modal::Settings(ref mut s) = self.modal { s.status = msg; }
    }

    pub fn test_webhook_modal(&mut self) {
        let msg = match self.controller.test_notification(None) {
            Ok(_) => "Test webhook sent!".into(),
            Err(e) => format!("Webhook error: {e}"),
        };
        if let Modal::Settings(ref mut s) = self.modal { s.status = msg; }
    }
}
