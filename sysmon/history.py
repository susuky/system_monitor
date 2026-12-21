"""Durable timelines, event records and the shared monitoring session."""

from __future__ import annotations

from copy import deepcopy
import json
import math
from pathlib import Path
import sqlite3
import threading
import time
from typing import Any
import zlib

from .settings import default_history_path, load_settings, validate_settings


METRICS = (
    "cpu", "memory", "gpu", "gpu_memory", "temperature", "disk",
    "network_recv", "network_send", "disk_read", "disk_write",
)


def _number(value: Any) -> float | None:
    if isinstance(value, (int, float)) and not isinstance(value, bool) and math.isfinite(value):
        return float(value)
    return None


def _maximum(values: Any) -> float | None:
    numbers = [number for value in values if (number := _number(value)) is not None]
    return max(numbers) if numbers else None


def snapshot_metrics(snapshot: dict[str, Any]) -> dict[str, float | None]:
    gpus = snapshot.get("gpus", [])
    disks = snapshot.get("disks", [])
    network = snapshot.get("network", [])
    throughput = snapshot.get("disk_throughput", {})
    return {
        "cpu": _number(snapshot.get("cpu", {}).get("percent")),
        "memory": _number(snapshot.get("memory", {}).get("percent")),
        "gpu": _maximum(gpu.get("utilization") for gpu in gpus),
        "gpu_memory": _maximum(
            gpu["memory_used"] / gpu["memory_total"] * 100
            for gpu in gpus
            if not gpu.get("memory_shared") and _number(gpu.get("memory_used")) is not None
            and _number(gpu.get("memory_total"))
        ),
        "temperature": _maximum(gpu.get("temperature") for gpu in gpus),
        "disk": _maximum(disk.get("percent") for disk in disks if not disk.get("error")),
        "network_recv": sum(_number(row.get("recv_rate")) or 0 for row in network if row.get("up", True)),
        "network_send": sum(_number(row.get("send_rate")) or 0 for row in network if row.get("up", True)),
        "disk_read": _number(throughput.get("read_rate")),
        "disk_write": _number(throughput.get("write_rate")),
    }


def compact_snapshot(snapshot: dict[str, Any]) -> dict[str, Any]:
    """Keep resource values and the processes that can explain their peaks."""
    result = {key: deepcopy(value) for key, value in snapshot.items() if key not in (
        "processes", "network_processes", "hardware",
    )}
    cpu = result.get("cpu", {})
    cpu.pop("per_core_times", None)
    processes = snapshot.get("processes", [])
    selected: dict[int, dict[str, Any]] = {}
    for key in ("cpu", "memory"):
        for process in sorted(processes, key=lambda p: _number(p.get(key)) or 0, reverse=True)[:8]:
            selected[process["pid"]] = process
    gpu_pids = {p["pid"] for gpu in snapshot.get("gpus", []) for p in gpu.get("processes", [])}
    for process in processes:
        if process["pid"] in gpu_pids:
            selected[process["pid"]] = process
    fields = ("pid", "ppid", "name", "user", "cpu", "memory", "status", "threads", "command", "create_time")
    result["processes"] = [{key: process.get(key) for key in fields if key in process}
                           for process in selected.values()]
    result["process_count"] = len(processes)
    result["processes_complete"] = len(selected) == len(processes)
    hardware = snapshot.get("hardware", {})
    result["hardware"] = {key: hardware[key] for key in ("os", "architecture", "cpu_model", "driver_version")
                          if key in hardware}
    return result


class _MaxAt:
    def __init__(self) -> None:
        self.value: float | None = None
        self.timestamp: float | None = None

    def step(self, value: float | None, timestamp: float) -> None:
        if value is not None and (self.value is None or value > self.value):
            self.value, self.timestamp = value, timestamp

    def finalize(self) -> float | None:
        return self.timestamp


class HistoryStore:
    def __init__(self, path: str | Path | None = None, retention_days: int = 7) -> None:
        self.path = Path(path) if path is not None else default_history_path()
        if str(self.path) != ":memory:":
            self.path.parent.mkdir(parents=True, exist_ok=True)
        self.retention_days = retention_days
        self._lock = threading.RLock()
        self._db = sqlite3.connect(str(self.path), timeout=10, check_same_thread=False)
        self._db.row_factory = sqlite3.Row
        self._db.execute("PRAGMA journal_mode=WAL")
        self._db.create_aggregate("vital_max_at", 2, _MaxAt)
        self._db.create_function("vital_casefold", 1, str.casefold, deterministic=True)
        self._db.executescript("""
            CREATE TABLE IF NOT EXISTS samples (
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
            CREATE INDEX IF NOT EXISTS events_time ON events(started_at);
        """)
        self._last_prune = 0.0
        self._closed = False

    def record(self, snapshot: dict[str, Any], host_id: str = "local", min_interval: float = 0) -> bool:
        timestamp = float(snapshot["timestamp"])
        with self._lock:
            try:
                self._db.execute("BEGIN IMMEDIATE")
                latest = self._db.execute(
                    "SELECT MAX(timestamp) FROM samples WHERE host_id = ?", (host_id,),
                ).fetchone()[0]
                if min_interval > 0 and latest is not None and timestamp - latest < min_interval:
                    self._db.rollback()
                    return False
                metrics = snapshot_metrics(snapshot)
                payload = zlib.compress(json.dumps(compact_snapshot(snapshot), ensure_ascii=False,
                                                   allow_nan=False, separators=(",", ":")).encode("utf-8"))
                placeholders = ", ".join("?" for _ in range(len(METRICS) + 4))
                cursor = self._db.execute(
                    f"INSERT OR IGNORE INTO samples VALUES ({placeholders})",
                    (host_id, timestamp, str(snapshot.get("hostname", host_id)),
                     *(metrics[key] for key in METRICS), payload),
                )
                self._db.commit()
            except BaseException:
                self._db.rollback()
                raise
        if timestamp - self._last_prune >= 3600:
            self.prune(now=timestamp)
            self._last_prune = timestamp
        return bool(cursor.rowcount)

    def prune(self, now: float | None = None) -> int:
        cutoff = (time.time() if now is None else now) - self.retention_days * 86400
        with self._lock, self._db:
            self._db.execute(
                "DELETE FROM events WHERE status = 'resolved' AND updated_at < ?", (cutoff,),
            )
            # Keep the one sample each remaining event opens, including the
            # last sample before a disconnect.
            result = self._db.execute("""
                DELETE FROM samples WHERE timestamp < ?
                AND (host_id, timestamp) NOT IN (
                    SELECT event.host_id, kept.timestamp
                    FROM events AS event JOIN samples AS kept
                    ON kept.host_id = event.host_id
                    AND kept.timestamp = CASE WHEN event.rule = 'host_offline' THEN (
                        SELECT MAX(previous.timestamp) FROM samples AS previous
                        WHERE previous.host_id = event.host_id
                        AND previous.timestamp <= event.started_at
                    ) ELSE json_extract(event.context, '$.timestamp') END
                )
            """, (cutoff,)).rowcount
        return result

    def series(
        self, host_id: str = "local", since: float | None = None,
        until: float | None = None, limit: int = 360,
    ) -> list[dict[str, Any]]:
        limit = max(1, min(int(limit), 10000))
        with self._lock:
            bounds = self._db.execute(
                "SELECT MIN(timestamp), MAX(timestamp) FROM samples WHERE host_id = ?", (host_id,),
            ).fetchone()
            if bounds[0] is None:
                return []
            since = bounds[0] if since is None else float(since)
            until = bounds[1] if until is None else float(until)
            if until < since:
                return []
            width = max((until - since) / limit, 0.001)
            fields = ["MAX(timestamp) AS timestamp", "COUNT(*) AS sample_count"]
            for metric in METRICS:
                fields.extend((
                    f"AVG({metric}) AS {metric}", f"MAX({metric}) AS {metric}_max",
                    f"vital_max_at({metric}, timestamp) AS {metric}_max_at",
                ))
            query = (
                f"SELECT {', '.join(fields)} FROM samples "
                "WHERE host_id = ? AND timestamp >= ? AND timestamp <= ? "
                "GROUP BY MIN(?, CAST((timestamp - ?) / ? AS INTEGER)) ORDER BY timestamp"
            )
            rows = self._db.execute(query, (host_id, since, until, limit - 1, since, width)).fetchall()
        return [dict(row) for row in rows]

    def snapshot_at(self, timestamp: float, host_id: str = "local") -> dict[str, Any] | None:
        with self._lock:
            row = self._db.execute(
                "SELECT snapshot FROM samples WHERE host_id = ? AND timestamp <= ? "
                "ORDER BY timestamp DESC LIMIT 1", (host_id, float(timestamp)),
            ).fetchone()
        return json.loads(zlib.decompress(row[0])) if row is not None else None

    def hosts(self) -> list[dict[str, Any]]:
        with self._lock:
            rows = self._db.execute(
                "SELECT host_id AS id, MIN(timestamp) AS first_seen, MAX(timestamp) AS last_seen, "
                "COUNT(*) AS sample_count FROM samples GROUP BY host_id ORDER BY host_id",
            ).fetchall()
            result = [dict(row) for row in rows]
            for host in result:
                row = self._db.execute(
                    "SELECT hostname FROM samples WHERE host_id = ? ORDER BY timestamp DESC LIMIT 1",
                    (host["id"],),
                ).fetchone()
                host["hostname"] = row[0]
                host["name"] = row[0]
        return result

    @staticmethod
    def _event(row: sqlite3.Row) -> dict[str, Any]:
        event = dict(row)
        event["acknowledged"] = bool(event["acknowledged"])
        event["context"] = json.loads(event["context"])
        return event

    @staticmethod
    def _event_where(
        host_id: str | None = None, *, q: str = "", since: float | None = None,
        until: float | None = None, active_only: bool = False, unread_only: bool = False,
        host_ids: list[str] | None = None,
    ) -> tuple[str, list[Any]]:
        clauses, parameters = [], []
        if host_id is not None:
            clauses.append("host_id = ?")
            parameters.append(host_id)
        if host_ids is not None:
            clauses.append("host_id IN (" + ",".join("?" for _ in host_ids) + ")" if host_ids else "0")
            parameters.extend(host_ids)
        if active_only:
            clauses.append("status = 'active'")
        if unread_only:
            clauses.append("acknowledged = 0")
        if since is not None:
            clauses.append("(status = 'active' OR COALESCE(resolved_at, updated_at) >= ?)")
            parameters.append(since)
        if until is not None:
            clauses.append("started_at <= ?")
            parameters.append(until)
        searchable = "vital_casefold(title || ' ' || rule || ' ' || resource || ' ' || host_id || ' ' || context)"
        for word in q.casefold().split():
            clauses.append(f"instr({searchable}, ?) > 0")
            parameters.append(word)
        return (" WHERE " + " AND ".join(clauses) if clauses else ""), parameters

    def events(
        self, host_id: str | None = None, limit: int = 100, active_only: bool = False, *,
        q: str = "", since: float | None = None, until: float | None = None,
        offset: int = 0, host_ids: list[str] | None = None, priority: bool = False,
    ) -> list[dict[str, Any]]:
        where, parameters = self._event_where(
            host_id, q=q, since=since, until=until, active_only=active_only, host_ids=host_ids,
        )
        order = "started_at DESC, id DESC"
        if priority:
            order = (
                "CASE WHEN status = 'active' AND acknowledged = 0 AND severity = 'critical' THEN 0 "
                "WHEN status = 'active' AND acknowledged = 0 THEN 1 "
                "WHEN status = 'active' THEN 2 ELSE 3 END, " + order
            )
        parameters.extend((max(1, min(int(limit), 10000)), max(0, int(offset))))
        with self._lock:
            rows = self._db.execute(
                f"SELECT * FROM events{where} ORDER BY {order} LIMIT ? OFFSET ?", parameters,
            ).fetchall()
        return [self._event(row) for row in rows]

    def event_count(
        self, host_id: str | None = None, *, q: str = "", since: float | None = None,
        until: float | None = None, active_only: bool = False, unread_only: bool = False,
        host_ids: list[str] | None = None,
    ) -> int:
        where, parameters = self._event_where(
            host_id, q=q, since=since, until=until, active_only=active_only,
            unread_only=unread_only, host_ids=host_ids,
        )
        with self._lock:
            return self._db.execute(f"SELECT COUNT(*) FROM events{where}", parameters).fetchone()[0]

    def acknowledge(self, event_id: int) -> bool:
        with self._lock, self._db:
            cursor = self._db.execute("UPDATE events SET acknowledged = 1 WHERE id = ?", (int(event_id),))
        return bool(cursor.rowcount)

    def open_event(self, event: dict[str, Any]) -> tuple[dict[str, Any], bool]:
        columns = (
            "host_id", "rule", "resource", "severity", "status", "started_at",
            "updated_at", "title", "value", "peak_value", "threshold", "context",
        )
        values = {**event, "status": "active", "peak_value": event.get("value")}
        values["context"] = json.dumps(values.get("context", {}), ensure_ascii=False, allow_nan=False)
        with self._lock, self._db:
            cursor = self._db.execute(
                f"INSERT OR IGNORE INTO events ({','.join(columns)}) VALUES ({','.join('?' for _ in columns)})",
                tuple(values.get(column) for column in columns),
            )
            row = self._db.execute(
                "SELECT * FROM events WHERE host_id = ? AND rule = ? AND resource = ? AND status = 'active'",
                (event["host_id"], event["rule"], event["resource"]),
            ).fetchone()
        return self._event(row), bool(cursor.rowcount)

    def refresh_event(
        self, event_id: int, value: float, timestamp: float, context: dict[str, Any],
        lower_is_worse: bool = False, severity: str = "warning",
    ) -> None:
        context_json = json.dumps(context, ensure_ascii=False, allow_nan=False)
        comparator = "<" if lower_is_worse else ">"
        with self._lock, self._db:
            self._db.execute(
                "UPDATE events SET value = ?, updated_at = ?, "
                "severity = CASE WHEN severity = 'critical' THEN severity ELSE ? END, "
                f"context = CASE WHEN peak_value IS NULL OR ? {comparator} peak_value THEN ? ELSE context END, "
                f"peak_value = CASE WHEN peak_value IS NULL OR ? {comparator} peak_value THEN ? ELSE peak_value END "
                "WHERE id = ? AND status = 'active' AND updated_at <= ?",
                (value, timestamp, severity, value, context_json, value, value, event_id, timestamp),
            )

    def resolve_event(self, event_id: int, timestamp: float, value: float | None) -> dict[str, Any] | None:
        with self._lock, self._db:
            cursor = self._db.execute(
                "UPDATE events SET status = 'resolved', resolved_at = ?, updated_at = ?, value = ? "
                "WHERE id = ? AND status = 'active' AND updated_at <= ?",
                (timestamp, timestamp, value, event_id, timestamp),
            )
            if not cursor.rowcount:
                return None
            row = self._db.execute("SELECT * FROM events WHERE id = ?", (event_id,)).fetchone()
        return self._event(row)

    def close(self) -> None:
        with self._lock:
            if not self._closed:
                self._db.close()
                self._closed = True

    def __enter__(self) -> HistoryStore:
        return self

    def __exit__(self, *args: Any) -> None:
        self.close()


class MonitoringSession:
    """One collection consumer; SQLite coalesces concurrent TUI and web writers."""

    def __init__(
        self, settings: dict[str, Any] | None = None, store: HistoryStore | None = None,
        path: str | Path | None = None,
    ) -> None:
        from .alerts import AlertEngine
        from .notifications import NotificationDelivery

        self.settings = validate_settings(settings if settings is not None else load_settings())
        self._owns_store = store is None
        self.store = store if store is not None else HistoryStore(path, self.settings["retention_days"])
        self._lock = threading.RLock()
        self.alerts = AlertEngine(self.store, self.settings)
        self.notifications = NotificationDelivery(self.settings)

    def configure(self, settings: dict[str, Any]) -> None:
        with self._lock:
            previous_retention = self.settings["retention_days"]
            thresholds = {**self.settings["thresholds"], **settings.get("thresholds", {})}
            self.settings = validate_settings({**self.settings, **settings, "thresholds": thresholds})
            self.store.retention_days = self.settings["retention_days"]
            self.alerts.configure(self.settings)
            self.notifications.configure(self.settings)
            if self.settings["retention_days"] < previous_retention:
                self.store.prune()

    def ingest(self, snapshot: dict[str, Any], host_id: str = "local") -> list[dict[str, Any]]:
        if snapshot.get("demo") and not host_id.startswith("demo:"):
            host_id = "demo:" + str(snapshot.get("hostname", host_id))
        with self._lock:
            if self.settings["history_enabled"]:
                self.store.record(snapshot, host_id, min_interval=self.settings["history_interval"])
            if not self.settings["alerts_enabled"]:
                return []
            events = self.alerts.host_status(host_id, True)
            events += self.alerts.evaluate(snapshot, host_id, restore=False)
            if self.settings["history_enabled"] and (events or self.alerts.sample_required):
                # Preserve the exact sample a user will open from an event, even between scheduled records.
                self.store.record(snapshot, host_id)
            self.notifications.publish(events)
            return events

    def host_status(self, host_id: str, online: bool, error: str = "") -> list[dict[str, Any]]:
        with self._lock:
            if not self.settings["alerts_enabled"]:
                return []
            events = self.alerts.host_status(host_id, online, error)
            self.notifications.publish(events)
            return events

    def close(self) -> None:
        self.notifications.close()
        if self._owns_store:
            self.store.close()
