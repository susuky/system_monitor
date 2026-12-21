"""Sustained resource alerts with durable acknowledgement and recovery."""

from __future__ import annotations

from copy import deepcopy
import time
from typing import Any, TYPE_CHECKING

from .history import _number

if TYPE_CHECKING:
    from .history import HistoryStore


RULE_TITLES = {
    "cpu": "CPU saturation",
    "memory": "Memory pressure",
    "gpu_memory": "GPU memory pressure",
    "gpu_temperature": "GPU temperature",
    "disk": "Disk space",
    "gpu_idle": "GPU idle with allocated memory",
    "host_offline": "Host offline",
}


def _culprits(processes: list[dict[str, Any]], metric: str) -> list[dict[str, Any]]:
    fields = ("pid", "name", "user", "command", "create_time", "cpu", "memory", "host_memory", "type")
    return [
        {key: process[key] for key in fields if key in process}
        for process in sorted(processes, key=lambda p: _number(p.get(metric)) or 0, reverse=True)[:3]
    ]


class AlertEngine:
    def __init__(self, store: HistoryStore, settings: dict[str, Any]) -> None:
        self.store = store
        self.settings = deepcopy(settings)
        self._pending: dict[tuple[str, str, str], float] = {}
        self._last_seen: dict[tuple[str, str, str], float] = {}
        self._active: dict[tuple[str, str, str], dict[str, Any]] = {}
        self.sample_required = False

    def configure(self, settings: dict[str, Any]) -> None:
        if any(settings.get(key) != self.settings.get(key) for key in
               ("thresholds", "alerts_enabled", "alert_duration", "gpu_idle_duration")):
            self._pending.clear()
        self.settings = deepcopy(settings)

    def _restore(self, host_id: str) -> None:
        self._active = {key: event for key, event in self._active.items() if key[0] != host_id}
        for event in self.store.events(host_id=host_id, active_only=True, limit=10000):
            self._active[(host_id, event["rule"], event["resource"])] = event

    def _observe(
        self, host_id: str, rule: str, resource: str, timestamp: float,
        value: float, threshold: float, context: dict[str, Any], *,
        triggered: bool, duration: float, severity: str = "warning",
    ) -> list[dict[str, Any]]:
        key = (host_id, rule, resource)
        previous = self._last_seen.get(key)
        if previous is not None and timestamp < previous:
            return []
        self._last_seen[key] = timestamp
        event = self._active.get(key)
        if not triggered:
            self._pending.pop(key, None)
            if event is not None:
                resolved = self.store.resolve_event(event["id"], timestamp, value)
                self._active.pop(key, None)
                return [resolved] if resolved is not None else []
            return []
        if event is not None:
            peak = event.get("peak_value")
            worse = peak is None or (value < peak if rule == "gpu_idle" else value > peak)
            if worse and timestamp >= event["updated_at"]:
                self.sample_required = True
            self.store.refresh_event(event["id"], value, timestamp, context,
                                     lower_is_worse=rule == "gpu_idle", severity=severity)
            return []
        maximum_gap = max(15, float(self.settings.get("interval", 1)) * 3)
        if previous is not None and timestamp - previous > maximum_gap:
            self._pending.pop(key, None)
        started_at = self._pending.setdefault(key, timestamp)
        if timestamp - started_at < duration:
            return []
        event, created = self.store.open_event({
            "host_id": host_id, "rule": rule, "resource": resource,
            "severity": severity, "started_at": started_at, "updated_at": timestamp,
            "title": RULE_TITLES[rule], "value": value, "threshold": threshold, "context": context,
        })
        self._active[key] = event
        self.sample_required = self.sample_required or created
        self._pending.pop(key, None)
        return [event] if created else []

    def evaluate(self, snapshot: dict[str, Any], host_id: str = "local", *, restore: bool = True) -> list[dict[str, Any]]:
        self.sample_required = False
        if restore:
            self._restore(host_id)
        timestamp = float(snapshot["timestamp"])
        thresholds = self.settings["thresholds"]
        duration = float(self.settings["alert_duration"])
        events: list[dict[str, Any]] = []
        processes = snapshot.get("processes", [])
        common = {"hostname": snapshot.get("hostname", host_id), "timestamp": timestamp}

        def observe(rule: str, resource: str, raw: Any, context: dict[str, Any]) -> None:
            value, threshold = _number(raw), thresholds.get(rule)
            if value is None or threshold is None:
                return
            events.extend(self._observe(
                host_id, rule, resource, timestamp, value, threshold, {**common, **context},
                triggered=value >= threshold, duration=duration,
                severity="critical" if rule in ("memory", "gpu_memory", "disk") and value >= 98
                or rule == "gpu_temperature" and value >= 95 else "warning",
            ))

        observe("cpu", "total", snapshot.get("cpu", {}).get("percent"),
                {"processes": _culprits(processes, "cpu")})
        observe("memory", "total", snapshot.get("memory", {}).get("percent"),
                {"processes": _culprits(processes, "memory")})
        for disk in snapshot.get("disks", []):
            if not disk.get("error"):
                observe("disk", str(disk.get("mountpoint", disk.get("device", ""))), disk.get("percent"),
                        {"device": disk.get("device"), "mountpoint": disk.get("mountpoint"),
                         "free": disk.get("free"), "total": disk.get("total")})
        for gpu in snapshot.get("gpus", []):
            resource = str(gpu.get("uuid") or gpu.get("index", 0))
            gpu_processes = gpu.get("processes", [])
            context = {
                "index": gpu.get("index", 0), "name": gpu.get("name"),
                "processes": _culprits(gpu_processes, "memory"),
                "memory_used": gpu.get("memory_used"), "memory_total": gpu.get("memory_total"),
            }
            used, total = _number(gpu.get("memory_used")), _number(gpu.get("memory_total"))
            if not gpu.get("memory_shared") and used is not None and total:
                observe("gpu_memory", resource, used / total * 100, context)
            observe("gpu_temperature", resource, gpu.get("temperature"), context)
            utilization, threshold = _number(gpu.get("utilization")), thresholds.get("gpu_idle")
            if gpu.get("memory_shared") or utilization is None or threshold is None:
                continue
            compute = [process for process in gpu_processes
                       if "C" in str(process.get("type", "")).upper()]
            allocation = sum(_number(process.get("memory")) or 0 for process in compute)
            events.extend(self._observe(
                host_id, "gpu_idle", resource, timestamp, utilization, threshold,
                {**common, **context, "processes": _culprits(compute, "memory"),
                 "allocated_bytes": allocation},
                triggered=bool(compute) and allocation >= 1024**3 and utilization <= threshold,
                duration=float(self.settings["gpu_idle_duration"]),
            ))
        return events

    def host_status(
        self, host_id: str, online: bool, error: str = "", timestamp: float | None = None,
    ) -> list[dict[str, Any]]:
        self._restore(host_id)
        return self._observe(
            host_id, "host_offline", "host", time.time() if timestamp is None else timestamp,
            0 if online else 1, 0, {"error": error}, triggered=not online,
            duration=0, severity="critical",
        )
