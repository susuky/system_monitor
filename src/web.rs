//! Local browser dashboard (embedded web_assets/*) and read-only SSH fleet API.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::extract::{ConnectInfo, Path as AxumPath, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use serde_json::{json, Value};

use crate::collector::Collector;
use crate::fleet::Fleet;
use crate::history::MonitoringSession;
use crate::notifications::NotificationError;
use crate::settings::{load_settings, save_settings, Settings, SettingsWatcher};

const INDEX_HTML: &str = include_str!("../sysmon/web_assets/index.html");
const APP_JS: &str = include_str!("../sysmon/web_assets/app.js");
const STYLES_CSS: &str = include_str!("../sysmon/web_assets/styles.css");
const ICON_SVG: &str = include_str!("../sysmon/web_assets/icon.svg");

const CSP: &str = "default-src 'self'; style-src 'self'; script-src 'self'; img-src 'self' data:; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'";

fn now_unix() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

fn is_loopback_str(addr: &str) -> bool {
    let trimmed = addr.trim();
    if trimmed.is_empty() {
        return false;
    }
    if trimmed.eq_ignore_ascii_case("localhost") {
        return true;
    }
    let clean = trimmed.trim_start_matches('[').trim_end_matches(']');
    clean.parse::<IpAddr>().map(|ip| ip.is_loopback()).unwrap_or(false)
}

fn hostname_from_host_header(host: &str) -> String {
    let h = host.trim();
    if h.starts_with('[') {
        if let Some(end) = h.find(']') {
            return h[1..end].to_string();
        }
    }
    h.split(':').next().unwrap_or("").to_string()
}

struct ControllerInner {
    settings: Settings,
    settings_watcher: SettingsWatcher,
    saved_interval: f64,
    local_host_id: String,
    local_snapshot: Option<Value>,
    local_seen: Option<f64>,
    local_error: String,
    storage_error: String,
}

pub struct MonitorController {
    inner: Mutex<ControllerInner>,
    pub session: Arc<MonitoringSession>,
    pub fleet: Arc<Fleet>,
    demo_gpus: usize,
    stop: Arc<AtomicBool>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl MonitorController {
    pub fn new(settings: Option<Settings>, demo_gpus: usize) -> Result<Arc<Self>, String> {
        let s = settings.unwrap_or_else(load_settings);
        let saved_interval = load_settings().interval;
        let session = Arc::new(MonitoringSession::new(Some(s.clone()), None)?);
        let hostname = std::fs::read_to_string("/proc/sys/kernel/hostname")
            .map(|h| h.trim().to_string())
            .unwrap_or_else(|_| "localhost".into());
        let local_host_id = if demo_gpus > 0 {
            format!("demo:{hostname}")
        } else {
            "local".to_string()
        };

        let ctrl_weak: Arc<Mutex<Option<std::sync::Weak<MonitorController>>>> =
            Arc::new(Mutex::new(None));
        let w1 = Arc::clone(&ctrl_weak);
        let on_sample = Arc::new(move |snap: Value, host_id: String| {
            if let Some(weak) = w1.lock().unwrap().as_ref() {
                if let Some(c) = weak.upgrade() {
                    c.ingest(snap, &host_id);
                }
            }
        });
        let w2 = Arc::clone(&ctrl_weak);
        let on_status = Arc::new(move |host_id: String, online: bool, err: String| {
            if let Some(weak) = w2.lock().unwrap().as_ref() {
                if let Some(c) = weak.upgrade() {
                    c.on_host_status(&host_id, online, &err);
                }
            }
        });

        let fleet = Arc::new(Fleet::new(on_sample, on_status));
        let ctrl = Arc::new(Self {
            inner: Mutex::new(ControllerInner {
                settings: s,
                settings_watcher: SettingsWatcher::new(),
                saved_interval,
                local_host_id,
                local_snapshot: None,
                local_seen: None,
                local_error: String::new(),
                storage_error: String::new(),
            }),
            session,
            fleet,
            demo_gpus,
            stop: Arc::new(AtomicBool::new(false)),
            worker: Mutex::new(None),
        });
        *ctrl_weak.lock().unwrap() = Some(Arc::downgrade(&ctrl));
        Ok(ctrl)
    }

    pub fn ingest(&self, mut snapshot: Value, host_id: &str) {
        let local = host_id == "local";
        let resolved_id = if local && self.demo_gpus > 0 {
            if let Some(obj) = snapshot.as_object_mut() {
                obj.insert("demo".into(), json!(true));
            }
            let hname = snapshot.get("hostname").and_then(|v| v.as_str()).unwrap_or("localhost");
            let demo_id = format!("demo:{hname}");
            self.inner.lock().unwrap().local_host_id = demo_id.clone();
            demo_id
        } else {
            host_id.to_string()
        };
        let storage_error = match self.session.ingest(&snapshot, &resolved_id) {
            Ok(_) => String::new(),
            Err(e) => e,
        };
        let mut inner = self.inner.lock().unwrap();
        inner.storage_error = storage_error;
        if local {
            inner.local_snapshot = Some(snapshot);
            inner.local_seen = Some(now_unix());
            inner.local_error.clear();
        }
    }

    fn on_host_status(&self, host_id: &str, online: bool, err: &str) {
        self.session.host_status(host_id, online, err);
    }

    pub fn start(self: &Arc<Self>) {
        let mut w = self.worker.lock().unwrap();
        if w.is_some() {
            return;
        }
        let fleet_hosts = self.inner.lock().unwrap().settings.fleet.clone();
        self.fleet.configure(&fleet_hosts);
        let me = Arc::clone(self);
        *w = thread::Builder::new()
            .name("vital-web-collector".into())
            .spawn(move || me.collect_loop())
            .ok();
    }

    fn collect_loop(self: Arc<Self>) {
        let mut collector = Collector::new(self.demo_gpus);
        // Prime CPU/process/disk/network baselines so the very first published snapshot has live deltas
        let _ = collector.sample();
        let prime_deadline = Instant::now() + Duration::from_millis(120);
        while !self.stop.load(Ordering::SeqCst) && Instant::now() < prime_deadline {
            thread::sleep(Duration::from_millis(20));
        }
        while !self.stop.load(Ordering::SeqCst) {
            let started = Instant::now();
            let updated_settings = {
                let mut inner = self.inner.lock().unwrap();
                if let Some(mut updated) = inner.settings_watcher.poll() {
                    let saved = updated.interval;
                    if (saved - inner.saved_interval).abs() < 1e-9 {
                        updated.interval = inner.settings.interval;
                    }
                    inner.saved_interval = saved;
                    inner.settings = updated.clone();
                    Some(updated)
                } else {
                    None
                }
            };
            if let Some(upd) = updated_settings {
                self.session.configure(upd.clone());
                self.fleet.configure(&upd.fleet);
            }
            let snap = collector.sample();
            self.ingest(snap, "local");
            self.fleet.check_stale();
            let interval = self.inner.lock().unwrap().settings.interval;
            let wait_secs = (interval - started.elapsed().as_secs_f64()).max(0.1);
            let deadline = Instant::now() + Duration::from_secs_f64(wait_secs);
            while !self.stop.load(Ordering::SeqCst) && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(50));
            }
        }
        collector.close();
    }

    pub fn close(&self) {
        self.stop.store(true, Ordering::SeqCst);
        self.fleet.close();
        if let Some(h) = self.worker.lock().unwrap().take() {
            let _ = h.join();
        }
        self.session.close();
    }
}

impl MonitorController {
    fn resolve_host(&self, requested: Option<&str>) -> String {
        let local_id = self.inner.lock().unwrap().local_host_id.clone();
        match requested.map(|s| s.trim()).filter(|s| !s.is_empty()) {
            None | Some("local") => local_id,
            Some(other) => other.to_string(),
        }
    }

    pub fn hosts(&self) -> Vec<Value> {
        let (local_id, local_snap, local_seen, local_err) = {
            let g = self.inner.lock().unwrap();
            (g.local_host_id.clone(), g.local_snapshot.clone(), g.local_seen, g.local_error.clone())
        };
        let mut out = Vec::new();
        let local_name = local_snap
            .as_ref()
            .and_then(|s| s.get("hostname"))
            .and_then(|v| v.as_str())
            .unwrap_or("local")
            .to_string();
        out.push(json!({
            "id": local_id,
            "name": local_name,
            "local": true,
            "status": if local_err.is_empty() { "online" } else { "error" },
            "error": local_err,
            "last_seen": local_seen,
            "summary": local_snap.as_ref().map(snapshot_summary),
        }));
        for h in self.fleet.states() {
            let snap = h.get("snapshot").filter(|v| !v.is_null());
            out.push(json!({
                "id": h["id"],
                "name": h["name"],
                "target": h["target"],
                "local": false,
                "status": h["status"],
                "error": h["error"],
                "last_seen": h["last_seen"],
                "summary": snap.map(snapshot_summary),
            }));
        }
        out
    }

    pub fn snapshot_for(&self, host_id: Option<&str>) -> (String, Option<Value>) {
        let resolved = self.resolve_host(host_id);
        let local_id = self.inner.lock().unwrap().local_host_id.clone();
        if resolved == local_id || resolved == "local" {
            let snap = self.inner.lock().unwrap().local_snapshot.clone();
            (local_id, snap)
        } else {
            let snap = self.fleet.states().into_iter()
                .find(|h| h.get("id").and_then(|v| v.as_str()) == Some(resolved.as_str()))
                .and_then(|h| h.get("snapshot").cloned())
                .filter(|v| !v.is_null());
            (resolved, snap)
        }
    }

    pub fn state(&self, host_id: Option<&str>) -> Value {
        let (resolved, snap) = self.snapshot_for(host_id);
        let (settings, storage_error) = {
            let g = self.inner.lock().unwrap();
            (g.settings.clone(), g.storage_error.clone())
        };
        let active_events = self.session.store.events(Some(&resolved), 100, true, "", None, None, 0, None, true).unwrap_or_default();
        let recent_events = self.session.store.events(Some(&resolved), 20, false, "", None, None, 0, None, false).unwrap_or_default();
        let notif_status = self.session.notifications.status();
        json!({
            "host": resolved,
            "hosts": self.hosts(),
            "snapshot": snap,
            "active_events": active_events,
            "recent_events": recent_events,
            "settings": settings.to_value(),
            "notifications": notif_status,
            "storage_error": storage_error,
            "server_time": now_unix(),
        })
    }

    pub fn processes(
        &self,
        host_id: Option<&str>,
        query: Option<&str>,
        sort: Option<&str>,
        limit: usize,
    ) -> Value {
        let (resolved, snap) = self.snapshot_for(host_id);
        let mut rows: Vec<Value> = snap
            .as_ref()
            .and_then(|s| s.get("processes"))
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        if let Some(q) = query.map(|s| s.trim().to_lowercase()).filter(|s| !s.is_empty()) {
            rows.retain(|p| {
                let name = p.get("name").and_then(|v| v.as_str()).unwrap_or("").to_lowercase();
                let user = p.get("user").and_then(|v| v.as_str()).unwrap_or("").to_lowercase();
                let cmd = p.get("command").and_then(|v| v.as_str()).unwrap_or("").to_lowercase();
                let pid = p.get("pid").and_then(|v| v.as_u64()).map(|n| n.to_string()).unwrap_or_default();
                name.contains(&q) || user.contains(&q) || cmd.contains(&q) || pid.contains(&q)
            });
        }
        let sort_key = sort.unwrap_or("cpu");
        rows.sort_by(|a, b| match sort_key {
            "memory" | "mem" => {
                let va = a["memory"].as_f64().unwrap_or(0.0);
                let vb = b["memory"].as_f64().unwrap_or(0.0);
                vb.partial_cmp(&va).unwrap_or(std::cmp::Ordering::Equal)
            }
            "swap" => {
                let va = a["swap"].as_f64().unwrap_or(0.0);
                let vb = b["swap"].as_f64().unwrap_or(0.0);
                vb.partial_cmp(&va).unwrap_or(std::cmp::Ordering::Equal)
            }
            "net" => {
                let va = a["net_recv_bps"].as_f64().unwrap_or(0.0) + a["net_send_bps"].as_f64().unwrap_or(0.0);
                let vb = b["net_recv_bps"].as_f64().unwrap_or(0.0) + b["net_send_bps"].as_f64().unwrap_or(0.0);
                vb.partial_cmp(&va).unwrap_or(std::cmp::Ordering::Equal)
            }
            "pid" => a["pid"].as_u64().unwrap_or(0).cmp(&b["pid"].as_u64().unwrap_or(0)),
            "name" => a["name"].as_str().unwrap_or("").cmp(b["name"].as_str().unwrap_or("")),
            _ => {
                let va = a["cpu"].as_f64().unwrap_or(0.0);
                let vb = b["cpu"].as_f64().unwrap_or(0.0);
                vb.partial_cmp(&va).unwrap_or(std::cmp::Ordering::Equal)
            }
        });
        let total = rows.len();
        if limit > 0 && rows.len() > limit {
            rows.truncate(limit);
        }
        json!({ "host": resolved, "total": total, "processes": rows })
    }

    pub fn history(&self, host_id: Option<&str>, window_secs: f64, points: usize) -> Value {
        let resolved = self.resolve_host(host_id);
        let since = now_unix() - window_secs.max(1.0);
        let rows = self.session.store.series(&resolved, Some(since), None, points).unwrap_or_default();
        json!({ "host": resolved, "window": window_secs, "points": rows })
    }

    pub fn export_csv(&self, host_id: Option<&str>, window_secs: f64) -> String {
        let resolved = self.resolve_host(host_id);
        let since = now_unix() - window_secs.max(1.0);
        let rows = self.session.store.series(&resolved, Some(since), None, 10_000).unwrap_or_default();
        let mut out = String::from("\u{feff}timestamp,cpu,cpu_max,memory,memory_max,gpu,gpu_max,gpu_memory,gpu_memory_max,temperature,temperature_max,disk,disk_max,network_recv,network_send,disk_read,disk_write,sample_count\n");
        let fmt_opt = |v: &Value| -> String {
            if let Some(f) = v.as_f64() { format!("{f:.2}") }
            else if let Some(i) = v.as_i64() { i.to_string() }
            else { String::new() }
        };
        for r in rows {
            let fields = [
                fmt_opt(&r["timestamp"]),
                fmt_opt(&r["cpu"]), fmt_opt(&r["cpu_max"]),
                fmt_opt(&r["memory"]), fmt_opt(&r["memory_max"]),
                fmt_opt(&r["gpu"]), fmt_opt(&r["gpu_max"]),
                fmt_opt(&r["gpu_memory"]), fmt_opt(&r["gpu_memory_max"]),
                fmt_opt(&r["temperature"]), fmt_opt(&r["temperature_max"]),
                fmt_opt(&r["disk"]), fmt_opt(&r["disk_max"]),
                fmt_opt(&r["network_recv"]), fmt_opt(&r["network_send"]),
                fmt_opt(&r["disk_read"]), fmt_opt(&r["disk_write"]),
                fmt_opt(&r["sample_count"]),
            ];
            out.push_str(&fields.join(","));
            out.push('\n');
        }
        out
    }

    pub fn events(&self, host_id: Option<&str>, active_only: bool, limit: usize) -> Value {
        let resolved = host_id.map(|h| self.resolve_host(Some(h)));
        let items = self.session.store.events(resolved.as_deref(), limit, active_only, "", None, None, 0, None, active_only).unwrap_or_default();
        json!({ "events": items })
    }

    pub fn acknowledge(&self, event_id: i64) -> Result<bool, String> {
        self.session.store.acknowledge(event_id)
    }

    pub fn snapshot_at(&self, host_id: Option<&str>, timestamp: f64) -> Value {
        let resolved = self.resolve_host(host_id);
        let snap = self.session.store.snapshot_at(timestamp, &resolved).ok().flatten();
        json!({ "host": resolved, "timestamp": timestamp, "snapshot": snap })
    }

    pub fn update_settings(&self, payload: &Value) -> Result<Value, String> {
        let updated = save_settings(payload)?;
        {
            let mut g = self.inner.lock().unwrap();
            g.settings = updated.clone();
            g.saved_interval = updated.interval;
        }
        self.session.configure(updated.clone());
        self.fleet.configure(&updated.fleet);
        Ok(updated.to_value())
    }

    pub fn test_notification(&self, _payload: Option<&Value>) -> Result<Value, NotificationError> {
        self.session.notifications.test()
    }
}

fn snapshot_summary(snap: &Value) -> Value {
    let cpu = snap.pointer("/cpu/percent").cloned().unwrap_or(Value::Null);
    let mem = snap.pointer("/memory/percent").cloned().unwrap_or(Value::Null);
    let gpu = snap
        .pointer("/gpu/devices/0/utilization")
        .cloned()
        .unwrap_or(Value::Null);
    let gpu_mem = snap
        .pointer("/gpu/devices/0/memory_percent")
        .cloned()
        .unwrap_or(Value::Null);
    let temp = snap
        .pointer("/gpu/devices/0/temperature")
        .or_else(|| snap.pointer("/cpu/temperature"))
        .cloned()
        .unwrap_or(Value::Null);
    json!({ "cpu": cpu, "memory": mem, "gpu": gpu, "gpu_memory": gpu_mem, "temperature": temp })
}

#[derive(Clone)]
pub struct WebState {
    pub controller: Arc<MonitorController>,
    pub bind_loopback: bool,
    pub allow_remote_settings: bool,
}

fn with_security_headers(mut resp: Response) -> Response {
    let h = resp.headers_mut();
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    h.insert(
        header::HeaderName::from_static("content-security-policy"),
        HeaderValue::from_static(CSP),
    );
    resp
}

fn json_resp(status: StatusCode, body: Value) -> Response {
    let bytes = serde_json::to_vec(&body).unwrap_or_else(|_| b"{}".to_vec());
    let resp = (
        status,
        [(header::CONTENT_TYPE, "application/json; charset=utf-8")],
        bytes,
    )
        .into_response();
    with_security_headers(resp)
}

fn check_host(state: &WebState, headers: &HeaderMap) -> Result<(), Response> {
    if !state.bind_loopback {
        return Ok(());
    }
    if let Some(host_val) = headers.get(header::HOST).and_then(|v| v.to_str().ok()) {
        let hostname = hostname_from_host_header(host_val);
        if !is_loopback_str(&hostname) {
            return Err(json_resp(
                StatusCode::FORBIDDEN,
                json!({ "error": "Use the local Vital address" }),
            ));
        }
    }
    Ok(())
}

fn check_post_security(
    state: &WebState,
    headers: &HeaderMap,
    client_ip: IpAddr,
    require_admin: bool,
) -> Result<(), Response> {
    check_host(state, headers)?;
    if let Some(sfs) = headers.get("sec-fetch-site").and_then(|v| v.to_str().ok()) {
        if sfs.eq_ignore_ascii_case("cross-site") {
            return Err(json_resp(StatusCode::FORBIDDEN, json!({ "error": "Cross-site request blocked" })));
        }
    }
    if let Some(origin) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) {
        let host = headers.get(header::HOST).and_then(|v| v.to_str().ok()).unwrap_or("");
        let ok_http = format!("http://{host}");
        let ok_https = format!("https://{host}");
        if origin != ok_http && origin != ok_https {
            return Err(json_resp(StatusCode::FORBIDDEN, json!({ "error": "Origin mismatch" })));
        }
    }
    let ctype = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if !ctype.to_ascii_lowercase().starts_with("application/json") {
        return Err(json_resp(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            json!({ "error": "Content-Type must be application/json" }),
        ));
    }
    if require_admin && !state.allow_remote_settings && !state.bind_loopback && !client_ip.is_loopback() {
        return Err(json_resp(
            StatusCode::FORBIDDEN,
            json!({ "error": "Remote settings and webhook changes require --allow-remote-settings" }),
        ));
    }
    Ok(())
}

fn parse_json_body(body: &axum::body::Bytes) -> Result<Value, Response> {
    if body.is_empty() || body.len() > 65_536 {
        return Err(json_resp(StatusCode::BAD_REQUEST, json!({ "error": "Invalid JSON body size" })));
    }
    serde_json::from_slice::<Value>(body)
        .map_err(|_| json_resp(StatusCode::BAD_REQUEST, json!({ "error": "Invalid JSON" })))
}

async fn asset_handler(
    State(state): State<WebState>,
    headers: HeaderMap,
    content_type: &'static str,
    body: &'static str,
) -> Response {
    if let Err(e) = check_host(&state, &headers) {
        return e;
    }
    with_security_headers((StatusCode::OK, [(header::CONTENT_TYPE, content_type)], body).into_response())
}

async fn api_state(
    State(state): State<WebState>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    if let Err(e) = check_host(&state, &headers) { return e; }
    let host = q.get("host").map(|s| s.as_str());
    json_resp(StatusCode::OK, state.controller.state(host))
}

async fn api_processes(
    State(state): State<WebState>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    if let Err(e) = check_host(&state, &headers) { return e; }
    let host = q.get("host").map(|s| s.as_str());
    let search = q.get("q").or_else(|| q.get("query")).map(|s| s.as_str());
    let sort = q.get("sort").map(|s| s.as_str());
    let limit = q.get("limit").and_then(|s| s.parse::<usize>().ok()).unwrap_or(100);
    json_resp(StatusCode::OK, state.controller.processes(host, search, sort, limit))
}

async fn api_history(
    State(state): State<WebState>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    if let Err(e) = check_host(&state, &headers) { return e; }
    let host = q.get("host").map(|s| s.as_str());
    let window = q.get("window").and_then(|s| s.parse::<f64>().ok()).unwrap_or(3600.0);
    let points = q.get("points").and_then(|s| s.parse::<usize>().ok()).unwrap_or(240);
    json_resp(StatusCode::OK, state.controller.history(host, window, points))
}

async fn api_export_csv(
    State(state): State<WebState>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    if let Err(e) = check_host(&state, &headers) { return e; }
    let host = q.get("host").map(|s| s.as_str());
    let window = q.get("window").and_then(|s| s.parse::<f64>().ok()).unwrap_or(86400.0);
    let csv = state.controller.export_csv(host, window);
    with_security_headers(
        (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, "text/csv; charset=utf-8"),
                (header::CONTENT_DISPOSITION, "attachment; filename=\"vital-history.csv\""),
            ],
            csv,
        )
            .into_response(),
    )
}

async fn api_snapshot(
    State(state): State<WebState>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    if let Err(e) = check_host(&state, &headers) { return e; }
    let host = q.get("host").map(|s| s.as_str());
    let ts = q.get("timestamp").or_else(|| q.get("ts")).and_then(|s| s.parse::<f64>().ok());
    let Some(timestamp) = ts else {
        return json_resp(StatusCode::BAD_REQUEST, json!({ "error": "Missing timestamp" }));
    };
    json_resp(StatusCode::OK, state.controller.snapshot_at(host, timestamp))
}

async fn api_events(
    State(state): State<WebState>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    if let Err(e) = check_host(&state, &headers) { return e; }
    let host = q.get("host").map(|s| s.as_str());
    let active = q.get("active").map(|s| s == "1" || s.eq_ignore_ascii_case("true")).unwrap_or(false);
    let limit = q.get("limit").and_then(|s| s.parse::<usize>().ok()).unwrap_or(100);
    json_resp(StatusCode::OK, state.controller.events(host, active, limit))
}

async fn api_event_ack(
    State(state): State<WebState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<i64>,
) -> Response {
    if let Err(e) = check_post_security(&state, &headers, addr.ip(), false) { return e; }
    match state.controller.acknowledge(id) {
        Ok(changed) => json_resp(StatusCode::OK, json!({ "ok": changed, "id": id })),
        Err(err) => json_resp(StatusCode::INTERNAL_SERVER_ERROR, json!({ "error": err })),
    }
}

async fn api_notifications(State(state): State<WebState>, headers: HeaderMap) -> Response {
    if let Err(e) = check_host(&state, &headers) { return e; }
    json_resp(StatusCode::OK, state.controller.session.notifications.status())
}

async fn api_notifications_test(
    State(state): State<WebState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    if let Err(e) = check_post_security(&state, &headers, addr.ip(), true) { return e; }
    let payload = if body.is_empty() {
        None
    } else {
        match parse_json_body(&body) {
            Ok(v) => Some(v),
            Err(e) => return e,
        }
    };
    match state.controller.test_notification(payload.as_ref()) {
        Ok(v) => json_resp(StatusCode::OK, v),
        Err(err) => json_resp(StatusCode::BAD_REQUEST, json!({ "error": err.to_string() })),
    }
}

async fn api_settings_get(State(state): State<WebState>, headers: HeaderMap) -> Response {
    if let Err(e) = check_host(&state, &headers) { return e; }
    let s = state.controller.inner.lock().unwrap().settings.to_value();
    json_resp(StatusCode::OK, s)
}

async fn api_settings_post(
    State(state): State<WebState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    if let Err(e) = check_post_security(&state, &headers, addr.ip(), true) { return e; }
    let payload = match parse_json_body(&body) {
        Ok(v) => v,
        Err(e) => return e,
    };
    match state.controller.update_settings(&payload) {
        Ok(v) => json_resp(StatusCode::OK, v),
        Err(err) => json_resp(StatusCode::BAD_REQUEST, json!({ "error": err })),
    }
}

pub fn build_router(state: WebState) -> Router {
    Router::new()
        .route("/", get(|s, h| asset_handler(s, h, "text/html; charset=utf-8", INDEX_HTML)))
        .route("/index.html", get(|s, h| asset_handler(s, h, "text/html; charset=utf-8", INDEX_HTML)))
        .route("/app.js", get(|s, h| asset_handler(s, h, "application/javascript; charset=utf-8", APP_JS)))
        .route("/styles.css", get(|s, h| asset_handler(s, h, "text/css; charset=utf-8", STYLES_CSS)))
        .route("/icon.svg", get(|s, h| asset_handler(s, h, "image/svg+xml", ICON_SVG)))
        .route("/favicon.ico", get(|| async { with_security_headers(StatusCode::NO_CONTENT.into_response()) }))
        .route("/api/state", get(api_state))
        .route("/api/processes", get(api_processes))
        .route("/api/history", get(api_history))
        .route("/api/export.csv", get(api_export_csv))
        .route("/api/snapshot", get(api_snapshot))
        .route("/api/events", get(api_events))
        .route("/api/events/:id/ack", post(api_event_ack))
        .route("/api/notifications", get(api_notifications))
        .route("/api/notifications/test", post(api_notifications_test))
        .route("/api/settings", get(api_settings_get).post(api_settings_post))
        .with_state(state)
}

pub fn run_server(
    host: &str,
    port: u16,
    settings: Settings,
    demo_gpus: usize,
    allow_remote_settings: bool,
) -> Result<(), String> {
    let bind_host = if host.trim().is_empty() { "127.0.0.1".to_string() } else { host.trim().to_string() };
    let bind_loopback = is_loopback_str(&bind_host);
    let controller = MonitorController::new(Some(settings), demo_gpus)?;
    controller.start();

    let state = WebState {
        controller: controller.clone(),
        bind_loopback,
        allow_remote_settings,
    };
    let router = build_router(state);
    let addr_str = if bind_host.contains(':') && !bind_host.starts_with('[') {
        format!("[{bind_host}]:{port}")
    } else {
        format!("{bind_host}:{port}")
    };

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("Failed to start async runtime: {e}"))?;

    let res = rt.block_on(async move {
        let listener = tokio::net::TcpListener::bind(&addr_str)
            .await
            .map_err(|e| format!("Failed to bind {addr_str}: {e}"))?;
        let local_addr = listener.local_addr().map(|a| a.to_string()).unwrap_or(addr_str);
        println!("Vital Web UI listening on http://{local_addr}");
        axum::serve(listener, router.into_make_service_with_connect_info::<SocketAddr>())
            .with_graceful_shutdown(async {
                let _ = tokio::signal::ctrl_c().await;
            })
            .await
            .map_err(|e| format!("Server error: {e}"))
    });
    controller.close();
    res
}
