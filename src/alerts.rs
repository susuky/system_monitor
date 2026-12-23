//! Sustained threshold and host availability alert engine.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use crate::history::HistoryStore;
use crate::settings::Settings;

const GIB: f64 = 1024.0 * 1024.0 * 1024.0;

fn now_unix() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

fn num(v: Option<&Value>) -> Option<f64> {
    let val = v?;
    if val.is_boolean() {
        return None;
    }
    val.as_f64().filter(|n| n.is_finite())
}

#[derive(Debug, Clone)]
struct Finding {
    rule: &'static str,
    resource: String,
    value: f64,
    threshold: f64,
    duration: f64,
    lower_is_worse: bool,
    severity: &'static str,
    title: String,
    context: Value,
}

pub struct AlertEngine {
    store: Arc<HistoryStore>,
    settings: Settings,
    pending: HashMap<(String, String, String), f64>,
    active: HashMap<(String, String, String), i64>,
    pub sample_required: bool,
}

impl AlertEngine {
    pub fn new(store: Arc<HistoryStore>, settings: Settings) -> Self {
        let mut active = HashMap::new();
        if let Ok(rows) = store.events(None, 10000, true, "", None, None, 0, None, false) {
            for row in rows {
                if let (Some(id), Some(host_id), Some(rule), Some(resource)) = (
                    row.get("id").and_then(|v| v.as_i64()),
                    row.get("host_id").and_then(|v| v.as_str()),
                    row.get("rule").and_then(|v| v.as_str()),
                    row.get("resource").and_then(|v| v.as_str()),
                ) {
                    active.insert(
                        (host_id.to_string(), rule.to_string(), resource.to_string()),
                        id,
                    );
                }
            }
        }
        Self {
            store,
            settings,
            pending: HashMap::new(),
            active,
            sample_required: false,
        }
    }

    pub fn configure(&mut self, settings: Settings) {
        self.settings = settings;
    }

    pub fn host_status(&mut self, host_id: &str, online: bool, error: &str) -> Vec<Value> {
        let key = (
            host_id.to_string(),
            "host_offline".to_string(),
            host_id.to_string(),
        );
        let now = now_unix();
        let mut published = Vec::new();
        if online {
            if let Some(event_id) = self.active.remove(&key) {
                if let Ok(Some(resolved)) = self.store.resolve_event(event_id, now, Some(0.0)) {
                    published.push(resolved);
                }
            }
        } else if !self.active.contains_key(&key) {
            let ev = json!({
                "host_id": host_id,
                "rule": "host_offline",
                "resource": host_id,
                "severity": "critical",
                "started_at": now,
                "updated_at": now,
                "title": format!("Host {host_id} offline"),
                "value": 1.0,
                "threshold": 0.0,
                "context": { "error": error, "timestamp": now },
            });
            if let Ok((opened, created)) = self.store.open_event(&ev) {
                if let Some(id) = opened.get("id").and_then(|v| v.as_i64()) {
                    self.active.insert(key, id);
                }
                if created {
                    published.push(opened);
                }
            }
        }
        published
    }

    fn collect_findings(&self, snapshot: &Value) -> Vec<Finding> {
        let mut findings = Vec::new();
        let ts = num(snapshot.get("timestamp")).unwrap_or_else(now_unix);
        let th = &self.settings.thresholds;
        let dur = self.settings.alert_duration;

        if let (Some(limit), Some(val)) = (th.cpu, num(snapshot.pointer("/cpu/percent"))) {
            if val >= limit {
                findings.push(Finding {
                    rule: "cpu",
                    resource: "cpu".into(),
                    value: val,
                    threshold: limit,
                    duration: dur,
                    lower_is_worse: false,
                    severity: "warning",
                    title: format!("CPU usage {val:.1}% >= {limit:.0}%"),
                    context: json!({ "timestamp": ts, "cpu": val }),
                });
            }
        }

        if let (Some(limit), Some(val)) = (th.memory, num(snapshot.pointer("/memory/percent"))) {
            if val >= limit {
                findings.push(Finding {
                    rule: "memory",
                    resource: "memory".into(),
                    value: val,
                    threshold: limit,
                    duration: dur,
                    lower_is_worse: false,
                    severity: if val >= 98.0 { "critical" } else { "warning" },
                    title: format!("Memory usage {val:.1}% >= {limit:.0}%"),
                    context: json!({ "timestamp": ts, "memory": val }),
                });
            }
        }

        if let Some(gpus) = snapshot.get("gpus").and_then(|v| v.as_array()) {
            for gpu in gpus {
                let idx = gpu.get("index").and_then(|v| v.as_i64()).unwrap_or(0);
                let gname = gpu.get("name").and_then(|v| v.as_str()).unwrap_or("GPU");
                let res = format!("gpu:{idx}");
                let shared = gpu.get("memory_shared").and_then(|v| v.as_bool()).unwrap_or(false);

                if !shared {
                    if let (Some(limit), Some(used), Some(total)) = (
                        th.gpu_memory,
                        num(gpu.get("memory_used")),
                        num(gpu.get("memory_total")),
                    ) {
                        if total > 0.0 {
                            let pct = used / total * 100.0;
                            if pct >= limit {
                                findings.push(Finding {
                                    rule: "gpu_memory",
                                    resource: res.clone(),
                                    value: pct,
                                    threshold: limit,
                                    duration: dur,
                                    lower_is_worse: false,
                                    severity: if pct >= 98.0 { "critical" } else { "warning" },
                                    title: format!("GPU {idx} ({gname}) VRAM {pct:.1}% >= {limit:.0}%"),
                                    context: json!({ "timestamp": ts, "gpu": idx, "name": gname }),
                                });
                            }
                        }
                    }
                }

                if let (Some(limit), Some(temp)) = (th.gpu_temperature, num(gpu.get("temperature"))) {
                    if temp >= limit {
                        findings.push(Finding {
                            rule: "gpu_temperature",
                            resource: res.clone(),
                            value: temp,
                            threshold: limit,
                            duration: dur,
                            lower_is_worse: false,
                            severity: if temp >= 95.0 { "critical" } else { "warning" },
                            title: format!("GPU {idx} ({gname}) temp {temp:.0}°C >= {limit:.0}°C"),
                            context: json!({ "timestamp": ts, "gpu": idx, "name": gname }),
                        });
                    }
                }

                if let (Some(limit), Some(util)) = (th.gpu_idle, num(gpu.get("utilization"))) {
                    if util <= limit {
                        let compute_mem: f64 = gpu
                            .get("processes")
                            .and_then(|v| v.as_array())
                            .map(|procs| {
                                procs
                                    .iter()
                                    .filter(|p| {
                                        p.get("type")
                                            .and_then(|t| t.as_str())
                                            .map(|t| t.contains('C'))
                                            .unwrap_or(false)
                                    })
                                    .filter_map(|p| num(p.get("memory")))
                                    .sum()
                            })
                            .unwrap_or(0.0);
                        if compute_mem >= GIB {
                            findings.push(Finding {
                                rule: "gpu_idle",
                                resource: res,
                                value: util,
                                threshold: limit,
                                duration: self.settings.gpu_idle_duration,
                                lower_is_worse: true,
                                severity: "warning",
                                title: format!(
                                    "GPU {idx} ({gname}) idle ({util:.1}% <= {limit:.0}%) with {:.1} GiB allocated",
                                    compute_mem / GIB
                                ),
                                context: json!({
                                    "timestamp": ts,
                                    "gpu": idx,
                                    "name": gname,
                                    "allocated_bytes": compute_mem as u64,
                                }),
                            });
                        }
                    }
                }
            }
        }

        if let (Some(limit), Some(disks)) = (th.disk, snapshot.get("disks").and_then(|v| v.as_array())) {
            for disk in disks {
                if disk.get("error").is_some() {
                    continue;
                }
                if let (Some(mp), Some(pct)) = (
                    disk.get("mount").or_else(|| disk.get("mountpoint")).and_then(|v| v.as_str()),
                    num(disk.get("percent")),
                ) {
                    if pct >= limit {
                        findings.push(Finding {
                            rule: "disk",
                            resource: mp.to_string(),
                            value: pct,
                            threshold: limit,
                            duration: dur,
                            lower_is_worse: false,
                            severity: if pct >= 98.0 { "critical" } else { "warning" },
                            title: format!("Disk {mp} usage {pct:.1}% >= {limit:.0}%"),
                            context: json!({ "timestamp": ts, "mountpoint": mp }),
                        });
                    }
                }
            }
        }

        findings
    }

    pub fn evaluate(&mut self, snapshot: &Value, host_id: &str, restore: bool) -> Vec<Value> {
        self.sample_required = false;
        let ts = num(snapshot.get("timestamp")).unwrap_or_else(now_unix);
        let findings = self.collect_findings(snapshot);
        let mut seen = HashSet::new();
        let mut published = Vec::new();

        if restore {
            published.extend(self.host_status(host_id, true, ""));
        }

        for f in &findings {
            let key = (host_id.to_string(), f.rule.to_string(), f.resource.clone());
            seen.insert(key.clone());

            if let Some(&event_id) = self.active.get(&key) {
                let _ = self.store.refresh_event(
                    event_id,
                    f.value,
                    ts,
                    &f.context,
                    f.lower_is_worse,
                    f.severity,
                );
                self.sample_required = true;
                continue;
            }

            let first_seen = *self.pending.entry(key.clone()).or_insert(ts);
            if ts - first_seen >= f.duration {
                self.pending.remove(&key);
                let ev = json!({
                    "host_id": host_id,
                    "rule": f.rule,
                    "resource": f.resource,
                    "severity": f.severity,
                    "started_at": first_seen,
                    "updated_at": ts,
                    "title": f.title,
                    "value": f.value,
                    "threshold": f.threshold,
                    "context": f.context,
                });
                if let Ok((opened, created)) = self.store.open_event(&ev) {
                    if let Some(id) = opened.get("id").and_then(|v| v.as_i64()) {
                        self.active.insert(key, id);
                    }
                    self.sample_required = true;
                    if created {
                        published.push(opened);
                    }
                }
            }
        }

        // Clear pending keys for this host that are no longer firing.
        self.pending
            .retain(|k, _| k.0 != host_id || seen.contains(k));

        // Resolve active keys for this host (except host_offline) that are no longer firing.
        let to_resolve: Vec<_> = self
            .active
            .iter()
            .filter(|(k, _)| k.0 == host_id && k.1 != "host_offline" && !seen.contains(*k))
            .map(|(k, &id)| (k.clone(), id))
            .collect();
        for (key, event_id) in to_resolve {
            self.active.remove(&key);
            if let Ok(Some(resolved)) = self.store.resolve_event(event_id, ts, None) {
                published.push(resolved);
            }
        }

        published
    }
}
