//! Durable SQLite timelines, event records and the shared monitoring session.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;
use flate2::Compression;
use rusqlite::functions::{Aggregate, Context, FunctionFlags};
use rusqlite::{params, params_from_iter, Connection, Row};
use serde_json::{json, Map, Value};

use crate::alerts::AlertEngine;
use crate::notifications::NotificationDelivery;
use crate::settings::{default_history_path, load_settings, validate_settings_patch, Settings};

pub const METRICS: &[&str] = &[
    "cpu",
    "memory",
    "gpu",
    "gpu_memory",
    "temperature",
    "disk",
    "network_recv",
    "network_send",
    "disk_read",
    "disk_write",
];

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

fn max_opt(iter: impl Iterator<Item = Option<f64>>) -> Option<f64> {
    iter.flatten().reduce(f64::max)
}

pub fn snapshot_metrics(snapshot: &Value) -> BTreeMap<&'static str, Option<f64>> {
    let gpus = snapshot.get("gpus").and_then(|v| v.as_array()).map(|v| v.as_slice()).unwrap_or(&[]);
    let disks = snapshot.get("disks").and_then(|v| v.as_array()).map(|v| v.as_slice()).unwrap_or(&[]);
    let network = snapshot.get("network").and_then(|v| v.as_array()).map(|v| v.as_slice()).unwrap_or(&[]);
    let throughput = snapshot.get("disk_throughput");

    let mut m = BTreeMap::new();
    m.insert("cpu", num(snapshot.pointer("/cpu/percent")));
    m.insert("memory", num(snapshot.pointer("/memory/percent")));
    m.insert("gpu", max_opt(gpus.iter().map(|g| num(g.get("utilization")))));
    m.insert(
        "gpu_memory",
        max_opt(gpus.iter().map(|g| {
            if g.get("memory_shared").and_then(|v| v.as_bool()).unwrap_or(false) {
                return None;
            }
            let used = num(g.get("memory_used"))?;
            let total = num(g.get("memory_total"))?;
            if total > 0.0 { Some(used / total * 100.0) } else { None }
        })),
    );
    m.insert("temperature", max_opt(gpus.iter().map(|g| num(g.get("temperature")))));
    m.insert(
        "disk",
        max_opt(disks.iter().filter(|d| d.get("error").is_none()).map(|d| num(d.get("percent")))),
    );
    let net_recv: f64 = network
        .iter()
        .filter(|r| r.get("up").and_then(|v| v.as_bool()).unwrap_or(true))
        .filter_map(|r| num(r.get("recv_rate")))
        .sum();
    let net_send: f64 = network
        .iter()
        .filter(|r| r.get("up").and_then(|v| v.as_bool()).unwrap_or(true))
        .filter_map(|r| num(r.get("send_rate")))
        .sum();
    m.insert("network_recv", Some(net_recv));
    m.insert("network_send", Some(net_send));
    m.insert("disk_read", num(throughput.and_then(|t| t.get("read_rate"))));
    m.insert("disk_write", num(throughput.and_then(|t| t.get("write_rate"))));
    m
}

pub fn compact_snapshot(snapshot: &Value) -> Value {
    let mut result = Map::new();
    if let Some(obj) = snapshot.as_object() {
        for (k, v) in obj {
            if matches!(k.as_str(), "processes" | "network_processes" | "hardware") {
                continue;
            }
            result.insert(k.clone(), v.clone());
        }
    }
    if let Some(cpu) = result.get_mut("cpu").and_then(|v| v.as_object_mut()) {
        cpu.remove("per_core_times");
    }

    let processes = snapshot.get("processes").and_then(|v| v.as_array()).map(|v| v.as_slice()).unwrap_or(&[]);
    let mut selected: HashMap<i64, &Value> = HashMap::new();
    for key in ["cpu", "memory"] {
        let mut sorted: Vec<&Value> = processes.iter().collect();
        sorted.sort_by(|a, b| {
            let va = num(a.get(key)).unwrap_or(0.0);
            let vb = num(b.get(key)).unwrap_or(0.0);
            vb.partial_cmp(&va).unwrap_or(std::cmp::Ordering::Equal)
        });
        for p in sorted.into_iter().take(8) {
            if let Some(pid) = p.get("pid").and_then(|v| v.as_i64()) {
                selected.insert(pid, p);
            }
        }
    }
    let mut gpu_pids = HashSet::new();
    if let Some(gpus) = snapshot.get("gpus").and_then(|v| v.as_array()) {
        for g in gpus {
            if let Some(gp) = g.get("processes").and_then(|v| v.as_array()) {
                for p in gp {
                    if let Some(pid) = p.get("pid").and_then(|v| v.as_i64()) {
                        gpu_pids.insert(pid);
                    }
                }
            }
        }
    }
    for p in processes {
        if let Some(pid) = p.get("pid").and_then(|v| v.as_i64()) {
            if gpu_pids.contains(&pid) {
                selected.insert(pid, p);
            }
        }
    }
    let keep_fields = ["pid", "ppid", "name", "user", "cpu", "memory", "status", "threads", "command", "create_time"];
    let compact_procs: Vec<Value> = selected
        .values()
        .map(|p| {
            let mut m = Map::new();
            for f in keep_fields {
                if let Some(v) = p.get(f) {
                    m.insert(f.to_string(), v.clone());
                }
            }
            Value::Object(m)
        })
        .collect();
    result.insert("process_count".into(), json!(processes.len()));
    result.insert("processes_complete".into(), json!(compact_procs.len() == processes.len()));
    result.insert("processes".into(), Value::Array(compact_procs));

    let mut hw_out = Map::new();
    if let Some(hw) = snapshot.get("hardware").and_then(|v| v.as_object()) {
        for k in ["os", "architecture", "cpu_model", "driver_version"] {
            if let Some(v) = hw.get(k) {
                hw_out.insert(k.to_string(), v.clone());
            }
        }
    }
    result.insert("hardware".into(), Value::Object(hw_out));
    Value::Object(result)
}

#[derive(Default)]
struct MaxAtAcc {
    value: Option<f64>,
    timestamp: Option<f64>,
}

struct MaxAtAgg;

impl Aggregate<MaxAtAcc, Option<f64>> for MaxAtAgg {
    fn init(&self, _ctx: &mut Context<'_>) -> rusqlite::Result<MaxAtAcc> {
        Ok(MaxAtAcc::default())
    }
    fn step(&self, ctx: &mut Context<'_>, acc: &mut MaxAtAcc) -> rusqlite::Result<()> {
        let val: Option<f64> = ctx.get(0)?;
        let ts: Option<f64> = ctx.get(1)?;
        if let (Some(v), Some(t)) = (val, ts) {
            if acc.value.map_or(true, |cur| v > cur) {
                acc.value = Some(v);
                acc.timestamp = Some(t);
            }
        }
        Ok(())
    }
    fn finalize(&self, _ctx: &mut Context<'_>, acc: Option<MaxAtAcc>) -> rusqlite::Result<Option<f64>> {
        Ok(acc.and_then(|a| a.timestamp))
    }
}

fn zlib_compress(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
    enc.write_all(bytes).map_err(|e| e.to_string())?;
    enc.finish().map_err(|e| e.to_string())
}

fn zlib_decompress(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let mut dec = ZlibDecoder::new(bytes);
    let mut out = Vec::new();
    dec.read_to_end(&mut out).map_err(|e| e.to_string())?;
    Ok(out)
}

struct StoreInner {
    db: Connection,
    retention_days: i64,
    last_prune: f64,
}

pub struct HistoryStore {
    pub path: PathBuf,
    inner: Mutex<StoreInner>,
}

impl HistoryStore {
    pub fn open(path: Option<&Path>, retention_days: i64) -> Result<Self, String> {
        let path_buf = match path {
            Some(p) => p.to_path_buf(),
            None => default_history_path(),
        };
        let is_mem = path_buf.to_str() == Some(":memory:");
        if !is_mem {
            if let Some(parent) = path_buf.parent() {
                fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
        }
        let db = if is_mem {
            Connection::open_in_memory().map_err(|e| e.to_string())?
        } else {
            Connection::open(&path_buf).map_err(|e| e.to_string())?
        };
        db.busy_timeout(std::time::Duration::from_secs(10))
            .map_err(|e| e.to_string())?;
        let _ = db.execute_batch("PRAGMA journal_mode=WAL;");
        db.create_aggregate_function(
            "vital_max_at",
            2,
            FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
            MaxAtAgg,
        )
        .map_err(|e| e.to_string())?;
        db.create_scalar_function(
            "vital_casefold",
            1,
            FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
            |ctx| {
                let s: String = ctx.get(0)?;
                Ok(s.to_lowercase())
            },
        )
        .map_err(|e| e.to_string())?;
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS samples (
                host_id TEXT NOT NULL, timestamp REAL NOT NULL, hostname TEXT NOT NULL,
                cpu REAL, memory REAL, gpu REAL, gpu_memory REAL, temperature REAL, disk REAL,
                network_recv REAL, network_send REAL, disk_read REAL, disk_write REAL,
                snapshot BLOB NOT NULL, PRIMARY KEY (host_id, timestamp)
            );
            CREATE INDEX IF NOT EXISTS samples_time ON samples(timestamp);
            CREATE TABLE IF NOT EXISTS events (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                host_id TEXT NOT NULL, rule TEXT NOT NULL, resource TEXT NOT NULL,
                severity TEXT NOT NULL, status TEXT NOT NULL,
                started_at REAL NOT NULL, updated_at REAL NOT NULL, resolved_at REAL,
                acknowledged INTEGER NOT NULL DEFAULT 0, title TEXT NOT NULL,
                value REAL, peak_value REAL, threshold REAL, context TEXT NOT NULL
            );
            CREATE UNIQUE INDEX IF NOT EXISTS one_active_event
                ON events(host_id, rule, resource) WHERE status = 'active';
            CREATE INDEX IF NOT EXISTS events_time ON events(started_at);",
        )
        .map_err(|e| e.to_string())?;

        Ok(Self {
            path: path_buf,
            inner: Mutex::new(StoreInner {
                db,
                retention_days,
                last_prune: 0.0,
            }),
        })
    }

    pub fn set_retention_days(&self, days: i64) {
        self.inner.lock().unwrap().retention_days = days;
    }

    pub fn record(&self, snapshot: &Value, host_id: &str, min_interval: f64) -> Result<bool, String> {
        let timestamp = num(snapshot.get("timestamp")).ok_or_else(|| "snapshot missing timestamp".to_string())?;
        let hostname = snapshot.get("hostname").and_then(|v| v.as_str()).unwrap_or(host_id);
        let metrics = snapshot_metrics(snapshot);
        let compact = compact_snapshot(snapshot);
        let json_bytes = serde_json::to_vec(&compact).map_err(|e| e.to_string())?;
        let payload = zlib_compress(&json_bytes)?;

        let (inserted, should_prune) = {
            let mut inner = self.inner.lock().unwrap();
            let tx = inner.db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .map_err(|e| e.to_string())?;
            let latest: Option<f64> = tx
                .query_row(
                    "SELECT MAX(timestamp) FROM samples WHERE host_id = ?1",
                    params![host_id],
                    |row| row.get(0),
                )
                .map_err(|e| e.to_string())?;
            if min_interval > 0.0 {
                if let Some(prev) = latest {
                    if timestamp - prev < min_interval {
                        let _ = tx.rollback();
                        return Ok(false);
                    }
                }
            }
            let changed = tx
                .execute(
                    "INSERT OR IGNORE INTO samples VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)",
                    params![
                        host_id,
                        timestamp,
                        hostname,
                        metrics["cpu"],
                        metrics["memory"],
                        metrics["gpu"],
                        metrics["gpu_memory"],
                        metrics["temperature"],
                        metrics["disk"],
                        metrics["network_recv"],
                        metrics["network_send"],
                        metrics["disk_read"],
                        metrics["disk_write"],
                        payload,
                    ],
                )
                .map_err(|e| e.to_string())?;
            tx.commit().map_err(|e| e.to_string())?;
            let do_prune = timestamp - inner.last_prune >= 3600.0;
            if do_prune {
                inner.last_prune = timestamp;
            }
            (changed > 0, do_prune)
        };
        if should_prune {
            let _ = self.prune(Some(timestamp));
        }
        Ok(inserted)
    }

    pub fn prune(&self, now: Option<f64>) -> Result<usize, String> {
        let mut inner = self.inner.lock().unwrap();
        let cutoff = now.unwrap_or_else(now_unix) - (inner.retention_days as f64) * 86400.0;
        let tx = inner.db.transaction().map_err(|e| e.to_string())?;
        tx.execute(
            "DELETE FROM events WHERE status = 'resolved' AND updated_at < ?1",
            params![cutoff],
        )
        .map_err(|e| e.to_string())?;
        let deleted = tx
            .execute(
                "DELETE FROM samples WHERE timestamp < ?1
                AND (host_id, timestamp) NOT IN (
                    SELECT event.host_id, kept.timestamp
                    FROM events AS event JOIN samples AS kept
                    ON kept.host_id = event.host_id
                    AND kept.timestamp = CASE WHEN event.rule = 'host_offline' THEN (
                        SELECT MAX(previous.timestamp) FROM samples AS previous
                        WHERE previous.host_id = event.host_id
                        AND previous.timestamp <= event.started_at
                    ) ELSE json_extract(event.context, '$.timestamp') END
                )",
                params![cutoff],
            )
            .map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())?;
        Ok(deleted)
    }

    pub fn series(&self, host_id: &str, since: Option<f64>, until: Option<f64>, limit: usize) -> Result<Vec<Value>, String> {
        let limit = limit.clamp(1, 10000);
        let inner = self.inner.lock().unwrap();
        let (min_ts, max_ts): (Option<f64>, Option<f64>) = inner
            .db
            .query_row(
                "SELECT MIN(timestamp), MAX(timestamp) FROM samples WHERE host_id = ?1",
                params![host_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .map_err(|e| e.to_string())?;
        let (Some(b_min), Some(b_max)) = (min_ts, max_ts) else {
            return Ok(Vec::new());
        };
        let since = since.unwrap_or(b_min);
        let until = until.unwrap_or(b_max);
        if until < since {
            return Ok(Vec::new());
        }
        let width = ((until - since) / limit as f64).max(0.001);
        let mut fields = vec!["MAX(timestamp) AS timestamp".to_string(), "COUNT(*) AS sample_count".to_string()];
        for metric in METRICS {
            fields.push(format!("AVG({metric}) AS {metric}"));
            fields.push(format!("MAX({metric}) AS {metric}_max"));
            fields.push(format!("vital_max_at({metric}, timestamp) AS {metric}_max_at"));
        }
        let sql = format!(
            "SELECT {} FROM samples WHERE host_id = ?1 AND timestamp >= ?2 AND timestamp <= ?3 \
             GROUP BY MIN(?4, CAST((timestamp - ?5) / ?6 AS INTEGER)) ORDER BY timestamp",
            fields.join(", ")
        );
        let mut stmt = inner.db.prepare(&sql).map_err(|e| e.to_string())?;
        let mut rows_out = Vec::new();
        let mut rows = stmt
            .query(params![host_id, since, until, (limit - 1) as i64, since, width])
            .map_err(|e| e.to_string())?;
        while let Some(row) = rows.next().map_err(|e| e.to_string())? {
            let mut m = Map::new();
            m.insert("timestamp".into(), json!(row.get::<_, f64>(0).ok()));
            m.insert("sample_count".into(), json!(row.get::<_, i64>(1).unwrap_or(0)));
            for (i, metric) in METRICS.iter().enumerate() {
                let base = 2 + i * 3;
                m.insert((*metric).into(), json!(row.get::<_, Option<f64>>(base).ok().flatten()));
                m.insert(format!("{metric}_max"), json!(row.get::<_, Option<f64>>(base + 1).ok().flatten()));
                m.insert(format!("{metric}_max_at"), json!(row.get::<_, Option<f64>>(base + 2).ok().flatten()));
            }
            rows_out.push(Value::Object(m));
        }
        Ok(rows_out)
    }

    pub fn snapshot_at(&self, timestamp: f64, host_id: &str) -> Result<Option<Value>, String> {
        let inner = self.inner.lock().unwrap();
        let mut stmt = inner
            .db
            .prepare("SELECT snapshot FROM samples WHERE host_id = ?1 AND timestamp <= ?2 ORDER BY timestamp DESC LIMIT 1")
            .map_err(|e| e.to_string())?;
        let blob: Option<Vec<u8>> = match stmt.query_row(params![host_id, timestamp], |row| row.get(0)) {
            Ok(b) => Some(b),
            Err(rusqlite::Error::QueryReturnedNoRows) => None,
            Err(e) => return Err(e.to_string()),
        };
        let Some(b) = blob else { return Ok(None) };
        let decompressed = zlib_decompress(&b)?;
        let val: Value = serde_json::from_slice(&decompressed).map_err(|e| e.to_string())?;
        Ok(Some(val))
    }

    pub fn hosts(&self) -> Result<Vec<Value>, String> {
        let inner = self.inner.lock().unwrap();
        let mut stmt = inner
            .db
            .prepare(
                "SELECT host_id, MIN(timestamp), MAX(timestamp), COUNT(*) FROM samples GROUP BY host_id ORDER BY host_id",
            )
            .map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        let mut rows = stmt.query([]).map_err(|e| e.to_string())?;
        while let Some(row) = rows.next().map_err(|e| e.to_string())? {
            let id: String = row.get(0).map_err(|e| e.to_string())?;
            let first_seen: f64 = row.get(1).map_err(|e| e.to_string())?;
            let last_seen: f64 = row.get(2).map_err(|e| e.to_string())?;
            let count: i64 = row.get(3).map_err(|e| e.to_string())?;
            let hostname: String = inner
                .db
                .query_row(
                    "SELECT hostname FROM samples WHERE host_id = ?1 ORDER BY timestamp DESC LIMIT 1",
                    params![&id],
                    |r| r.get(0),
                )
                .unwrap_or_else(|_| id.clone());
            out.push(json!({
                "id": id,
                "first_seen": first_seen,
                "last_seen": last_seen,
                "sample_count": count,
                "hostname": hostname,
                "name": hostname,
            }));
        }
        Ok(out)
    }
}

impl HistoryStore {
    fn row_to_event(row: &Row<'_>) -> rusqlite::Result<Value> {
        let ctx_str: String = row.get(14)?;
        let context: Value = serde_json::from_str(&ctx_str).unwrap_or_else(|_| json!({}));
        let ack: i64 = row.get(9)?;
        Ok(json!({
            "id": row.get::<_, i64>(0)?,
            "host_id": row.get::<_, String>(1)?,
            "rule": row.get::<_, String>(2)?,
            "resource": row.get::<_, String>(3)?,
            "severity": row.get::<_, String>(4)?,
            "status": row.get::<_, String>(5)?,
            "started_at": row.get::<_, f64>(6)?,
            "updated_at": row.get::<_, f64>(7)?,
            "resolved_at": row.get::<_, Option<f64>>(8)?,
            "acknowledged": ack != 0,
            "title": row.get::<_, String>(10)?,
            "value": row.get::<_, Option<f64>>(11)?,
            "peak_value": row.get::<_, Option<f64>>(12)?,
            "threshold": row.get::<_, Option<f64>>(13)?,
            "context": context,
        }))
    }

    fn event_where(
        host_id: Option<&str>,
        q: &str,
        since: Option<f64>,
        until: Option<f64>,
        active_only: bool,
        unread_only: bool,
        host_ids: Option<&[String]>,
    ) -> (String, Vec<rusqlite::types::Value>) {
        let mut clauses: Vec<String> = Vec::new();
        let mut vals: Vec<rusqlite::types::Value> = Vec::new();
        if let Some(h) = host_id {
            clauses.push("host_id = ?".into());
            vals.push(rusqlite::types::Value::Text(h.to_string()));
        }
        if let Some(ids) = host_ids {
            if ids.is_empty() {
                clauses.push("0".into());
            } else {
                let ph = vec!["?"; ids.len()].join(",");
                clauses.push(format!("host_id IN ({ph})"));
                for id in ids {
                    vals.push(rusqlite::types::Value::Text(id.clone()));
                }
            }
        }
        if active_only {
            clauses.push("status = 'active'".into());
        }
        if unread_only {
            clauses.push("acknowledged = 0".into());
        }
        if let Some(s) = since {
            clauses.push("(status = 'active' OR COALESCE(resolved_at, updated_at) >= ?)".into());
            vals.push(rusqlite::types::Value::Real(s));
        }
        if let Some(u) = until {
            clauses.push("started_at <= ?".into());
            vals.push(rusqlite::types::Value::Real(u));
        }
        let searchable = "vital_casefold(title || ' ' || rule || ' ' || resource || ' ' || host_id || ' ' || context)";
        for word in q.to_lowercase().split_whitespace() {
            clauses.push(format!("instr({searchable}, ?) > 0"));
            vals.push(rusqlite::types::Value::Text(word.to_string()));
        }
        let where_sql = if clauses.is_empty() {
            String::new()
        } else {
            format!(" WHERE {}", clauses.join(" AND "))
        };
        (where_sql, vals)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn events(
        &self,
        host_id: Option<&str>,
        limit: usize,
        active_only: bool,
        q: &str,
        since: Option<f64>,
        until: Option<f64>,
        offset: usize,
        host_ids: Option<&[String]>,
        priority: bool,
    ) -> Result<Vec<Value>, String> {
        let (where_sql, mut vals) =
            Self::event_where(host_id, q, since, until, active_only, false, host_ids);
        let order = if priority {
            "CASE WHEN status = 'active' AND acknowledged = 0 AND severity = 'critical' THEN 0 \
             WHEN status = 'active' AND acknowledged = 0 THEN 1 \
             WHEN status = 'active' THEN 2 ELSE 3 END, started_at DESC, id DESC"
        } else {
            "started_at DESC, id DESC"
        };
        vals.push(rusqlite::types::Value::Integer(limit.clamp(1, 10000) as i64));
        vals.push(rusqlite::types::Value::Integer(offset as i64));
        let sql = format!("SELECT * FROM events{where_sql} ORDER BY {order} LIMIT ? OFFSET ?");
        let inner = self.inner.lock().unwrap();
        let mut stmt = inner.db.prepare(&sql).map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(params_from_iter(vals.iter()), Self::row_to_event)
            .map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| e.to_string())?);
        }
        Ok(out)
    }

    pub fn event_count(
        &self,
        host_id: Option<&str>,
        q: &str,
        since: Option<f64>,
        until: Option<f64>,
        active_only: bool,
        unread_only: bool,
        host_ids: Option<&[String]>,
    ) -> Result<i64, String> {
        let (where_sql, vals) =
            Self::event_where(host_id, q, since, until, active_only, unread_only, host_ids);
        let sql = format!("SELECT COUNT(*) FROM events{where_sql}");
        let inner = self.inner.lock().unwrap();
        inner
            .db
            .query_row(&sql, params_from_iter(vals.iter()), |row| row.get(0))
            .map_err(|e| e.to_string())
    }

    pub fn acknowledge(&self, event_id: i64) -> Result<bool, String> {
        let inner = self.inner.lock().unwrap();
        let changed = inner
            .db
            .execute("UPDATE events SET acknowledged = 1 WHERE id = ?1", params![event_id])
            .map_err(|e| e.to_string())?;
        Ok(changed > 0)
    }

    pub fn open_event(&self, event: &Value) -> Result<(Value, bool), String> {
        let host_id = event.get("host_id").and_then(|v| v.as_str()).unwrap_or("local");
        let rule = event.get("rule").and_then(|v| v.as_str()).unwrap_or("");
        let resource = event.get("resource").and_then(|v| v.as_str()).unwrap_or("");
        let severity = event.get("severity").and_then(|v| v.as_str()).unwrap_or("warning");
        let started_at = num(event.get("started_at")).unwrap_or_else(now_unix);
        let updated_at = num(event.get("updated_at")).unwrap_or(started_at);
        let title = event.get("title").and_then(|v| v.as_str()).unwrap_or("");
        let value = num(event.get("value"));
        let threshold = num(event.get("threshold"));
        let ctx = serde_json::to_string(event.get("context").unwrap_or(&json!({})))
            .map_err(|e| e.to_string())?;

        let inner = self.inner.lock().unwrap();
        let changed = inner
            .db
            .execute(
                "INSERT OR IGNORE INTO events (host_id,rule,resource,severity,status,started_at,updated_at,title,value,peak_value,threshold,context) \
                 VALUES (?1,?2,?3,?4,'active',?5,?6,?7,?8,?8,?9,?10)",
                params![host_id, rule, resource, severity, started_at, updated_at, title, value, threshold, ctx],
            )
            .map_err(|e| e.to_string())?;
        let row = inner
            .db
            .query_row(
                "SELECT * FROM events WHERE host_id = ?1 AND rule = ?2 AND resource = ?3 AND status = 'active'",
                params![host_id, rule, resource],
                Self::row_to_event,
            )
            .map_err(|e| e.to_string())?;
        Ok((row, changed > 0))
    }

    pub fn refresh_event(
        &self,
        event_id: i64,
        value: f64,
        timestamp: f64,
        context: &Value,
        lower_is_worse: bool,
        severity: &str,
    ) -> Result<(), String> {
        let ctx_json = serde_json::to_string(context).map_err(|e| e.to_string())?;
        let cmp = if lower_is_worse { "<" } else { ">" };
        let sql = format!(
            "UPDATE events SET value = ?1, updated_at = ?2, \
             severity = CASE WHEN severity = 'critical' THEN severity ELSE ?3 END, \
             context = CASE WHEN peak_value IS NULL OR ?4 {cmp} peak_value THEN ?5 ELSE context END, \
             peak_value = CASE WHEN peak_value IS NULL OR ?6 {cmp} peak_value THEN ?7 ELSE peak_value END \
             WHERE id = ?8 AND status = 'active' AND updated_at <= ?9"
        );
        let inner = self.inner.lock().unwrap();
        inner
            .db
            .execute(&sql, params![value, timestamp, severity, value, ctx_json, value, value, event_id, timestamp])
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn resolve_event(&self, event_id: i64, timestamp: f64, value: Option<f64>) -> Result<Option<Value>, String> {
        let inner = self.inner.lock().unwrap();
        let changed = inner
            .db
            .execute(
                "UPDATE events SET status = 'resolved', resolved_at = ?1, updated_at = ?1, value = ?2 \
                 WHERE id = ?3 AND status = 'active' AND updated_at <= ?1",
                params![timestamp, value, event_id],
            )
            .map_err(|e| e.to_string())?;
        if changed == 0 {
            return Ok(None);
        }
        let row = inner
            .db
            .query_row("SELECT * FROM events WHERE id = ?1", params![event_id], Self::row_to_event)
            .map_err(|e| e.to_string())?;
        Ok(Some(row))
    }
}

pub struct MonitoringSession {
    pub store: Arc<HistoryStore>,
    pub notifications: Arc<NotificationDelivery>,
    inner: Mutex<(Settings, AlertEngine)>,
}

impl MonitoringSession {
    pub fn new(settings: Option<Settings>, path: Option<&Path>) -> Result<Self, String> {
        let s = settings.unwrap_or_else(load_settings);
        let store = Arc::new(HistoryStore::open(path, s.retention_days)?);
        let alerts = AlertEngine::new(Arc::clone(&store), s.clone());
        let notifications = Arc::new(NotificationDelivery::new(&s));
        Ok(Self {
            store,
            notifications,
            inner: Mutex::new((s, alerts)),
        })
    }

    pub fn configure(&self, settings: Settings) {
        let mut guard = self.inner.lock().unwrap();
        let prev_retention = guard.0.retention_days;
        guard.0 = settings.clone();
        self.store.set_retention_days(settings.retention_days);
        guard.1.configure(settings.clone());
        self.notifications.configure(&settings);
        if settings.retention_days < prev_retention {
            let _ = self.store.prune(None);
        }
    }

    pub fn configure_patch(&self, patch: &Value) -> Result<Settings, String> {
        let mut guard = self.inner.lock().unwrap();
        let updated = validate_settings_patch(&guard.0, patch)?;
        let prev_retention = guard.0.retention_days;
        guard.0 = updated.clone();
        self.store.set_retention_days(updated.retention_days);
        guard.1.configure(updated.clone());
        self.notifications.configure(&updated);
        if updated.retention_days < prev_retention {
            let _ = self.store.prune(None);
        }
        Ok(updated)
    }

    pub fn ingest(&self, snapshot: &Value, host_id: &str) -> Result<Vec<Value>, String> {
        let resolved_host = if snapshot.get("demo").and_then(|v| v.as_bool()).unwrap_or(false)
            && !host_id.starts_with("demo:")
        {
            format!(
                "demo:{}",
                snapshot.get("hostname").and_then(|v| v.as_str()).unwrap_or(host_id)
            )
        } else {
            host_id.to_string()
        };
        let mut guard = self.inner.lock().unwrap();
        let (settings, alerts) = &mut *guard;
        if settings.history_enabled {
            self.store.record(snapshot, &resolved_host, settings.history_interval)?;
        }
        if !settings.alerts_enabled {
            return Ok(Vec::new());
        }
        let mut events = alerts.host_status(&resolved_host, true, "");
        events.extend(alerts.evaluate(snapshot, &resolved_host, false));
        if settings.history_enabled && (!events.is_empty() || alerts.sample_required) {
            let _ = self.store.record(snapshot, &resolved_host, 0.0);
        }
        self.notifications.publish(&events);
        Ok(events)
    }

    pub fn host_status(&self, host_id: &str, online: bool, error: &str) -> Vec<Value> {
        let mut guard = self.inner.lock().unwrap();
        if !guard.0.alerts_enabled {
            return Vec::new();
        }
        let events = guard.1.host_status(host_id, online, error);
        self.notifications.publish(&events);
        events
    }

    pub fn close(&self) {
        self.notifications.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_history_store_roundtrip_and_alerts() {
        let store = HistoryStore::open(Some(Path::new(":memory:")), 7).unwrap();
        let snap = json!({
            "timestamp": 1000.0,
            "hostname": "test-host",
            "cpu": { "percent": 98.0 },
            "memory": { "percent": 50.0 },
            "gpus": [],
            "disks": [{ "mountpoint": "/", "percent": 40.0 }],
            "network": [{ "name": "eth0", "up": true, "recv_rate": 100.0, "send_rate": 50.0 }],
            "disk_throughput": { "read_rate": 10.0, "write_rate": 20.0 },
            "processes": [{ "pid": 1, "name": "init", "cpu": 1.0, "memory": 1024 }],
            "hardware": { "os": "Linux" }
        });
        assert!(store.record(&snap, "local", 0.0).unwrap());
        let series = store.series("local", None, None, 10).unwrap();
        assert_eq!(series.len(), 1);
        assert_eq!(series[0]["cpu"], 98.0);
        let restored = store.snapshot_at(1000.0, "local").unwrap().unwrap();
        assert_eq!(restored["hostname"], "test-host");
    }
}
