"""Local browser dashboard and read-only SSH fleet collection."""
from __future__ import annotations

import csv
import errno
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from io import StringIO
import ipaddress
import json
import math
from pathlib import Path
import socket
import sqlite3
import sys
import threading
import time
from typing import Any
from urllib.parse import parse_qs, urlsplit

from .collector import Collector
from .fleet import Fleet, validate_host
from .history import MonitoringSession
from .notifications import NotificationError
from .settings import SettingsWatcher, load_settings, save_settings

ASSETS = Path(__file__).with_name("web_assets")


def _is_loopback(address: str | None) -> bool:
    if not address:
        return False
    if address.casefold() == "localhost":
        return True
    try:
        return ipaddress.ip_address(address).is_loopback
    except ValueError:
        return False


class MonitorController:
    def __init__(self, settings: dict | None = None, *, demo_gpus: int = 0,
                 session: MonitoringSession | None = None, collector_factory=Collector) -> None:
        self.settings = settings or load_settings()
        self._settings_watcher = SettingsWatcher()
        self._saved_interval = load_settings()["interval"]
        self.session = session or MonitoringSession(self.settings)
        self._collector_factory, self._demo_gpus = collector_factory, demo_gpus
        self._local_host_id = "demo:" + socket.gethostname() if demo_gpus else "local"
        self._lock = threading.RLock()
        self._stop = threading.Event()
        self._thread: threading.Thread | None = None
        self._local_snapshot: dict | None = None
        self._local_seen: float | None = None
        self._local_error = ""
        self._storage_error = ""
        self.fleet = Fleet(self._ingest, self._host_status)

    def _ingest(self, snapshot: dict, host_id: str = "local") -> None:
        local = host_id == "local"
        if local and self._demo_gpus:
            snapshot = {**snapshot, "demo": True}
            self._local_host_id = "demo:" + str(snapshot.get("hostname", socket.gethostname()))
            host_id = self._local_host_id
        storage_error = ""
        try:
            self.session.ingest(snapshot, host_id=host_id)
        except (OSError, ValueError, sqlite3.Error) as error:
            storage_error = str(error)
        with self._lock:
            self._storage_error = storage_error
            if local:
                self._local_snapshot, self._local_seen, self._local_error = snapshot, time.time(), ""

    def _host_status(self, host_id: str, online: bool, error: str = "") -> None:
        try:
            self.session.host_status(host_id, online, error)
        except (OSError, sqlite3.Error) as exception:
            with self._lock:
                self._storage_error = str(exception)

    def start(self) -> None:
        if self._thread is not None:
            return
        with self._lock:
            fleet = list(self.settings.get("fleet", []))
        self.fleet.configure(fleet)
        self._thread = threading.Thread(target=self._collect, name="vital-web-collector", daemon=True)
        self._thread.start()

    def _collect(self) -> None:
        collector = None
        try:
            collector = self._collector_factory(demo_gpus=self._demo_gpus)
            while not self._stop.is_set():
                started = time.monotonic()
                try:
                    with self._lock:
                        updated = self._settings_watcher.poll()
                        if updated is not None:
                            saved_interval = updated["interval"]
                            if saved_interval == self._saved_interval:
                                updated["interval"] = self.settings["interval"]
                            self._saved_interval = saved_interval
                            self.settings = updated
                    if updated is not None:
                        self.session.configure(updated)
                        self.fleet.configure(updated.get("fleet", []))
                    self._ingest(collector.sample())
                except Exception as error:
                    with self._lock:
                        self._local_error = str(error)
                self.fleet.check_stale()
                with self._lock:
                    interval = float(self.settings.get("interval", 1))
                self._stop.wait(max(.1, interval - (time.monotonic() - started)))
        except Exception as error:
            with self._lock:
                self._local_error = str(error)
        finally:
            if collector is not None:
                collector.close()

    def close(self) -> None:
        self._stop.set()
        self.fleet.close()
        if self._thread is not None:
            self._thread.join(timeout=10)
        self.session.close()

    def _states(self) -> list[dict]:
        with self._lock:
            name = (self._local_snapshot or {}).get("hostname", socket.gethostname())
            local = {"id": self._local_host_id, "name": name + (" · GPU Demo" if self._demo_gpus else ""),
                     "demo": bool(self._demo_gpus),
                     "status": "offline" if self._local_error else "online" if self._local_seen else "connecting",
                     "error": self._local_error, "last_seen": self._local_seen, "snapshot": self._local_snapshot}
        return [local, *self.fleet.states()]

    def _resolve_host(self, host_id: str) -> str:
        return self._local_host_id if host_id == "local" else host_id

    def snapshot(self, host_id: str = "local", at: float | None = None) -> dict | None:
        host_id = self._resolve_host(host_id)
        if at is not None:
            return self.session.store.snapshot_at(at, host_id=host_id)
        return next((host["snapshot"] for host in self._states()
                     if host["id"] == host_id and host["status"] == "online"), None)

    def state(self, host_id: str = "local") -> dict:
        host_id = self._resolve_host(host_id)
        hosts = self._states()
        selected = next((host for host in hosts if host["id"] == host_id), None)
        # A disconnected collector can retain its last sample in memory.
        # Publish it through history, not as a current reading.
        snapshot = selected["snapshot"] if selected and selected["status"] == "online" else None
        if snapshot is not None:
            snapshot = {key: value for key, value in snapshot.items() if key != "processes"}
            snapshot["process_count"] = len(selected["snapshot"].get("processes", []))
        host_rows = []
        for host in hosts:
            sample = (host["snapshot"] or {}) if host["status"] == "online" else {}
            gpu_values = [gpu.get("utilization") for gpu in sample.get("gpus", []) if gpu.get("utilization") is not None]
            host_rows.append({key: value for key, value in host.items() if key != "snapshot"} | {
                "cpu": sample.get("cpu", {}).get("percent"), "memory": sample.get("memory", {}).get("percent"),
                "gpu": max(gpu_values, default=None), "gpu_count": len(sample.get("gpus", []))})
        with self._lock:
            storage_error = self._storage_error
            language = self.settings.get("language", "zh-TW")
            recording = bool(self.settings.get("history_enabled", True))
        return {"hosts": host_rows, "host": host_id, "snapshot": snapshot,
                "storage_error": storage_error, "server_time": time.time(),
                "notifications": self.session.notifications.status(),
                "language": language, "recording": recording}

    def processes(self, host_id: str, query: str = "", sort: str = "cpu", offset: int = 0,
                  limit: int = 50, at: float | None = None, gpu_only: bool = False,
                  gpu_index: int | None = None) -> dict:
        snapshot = self.snapshot(host_id, at) or {}
        host_processes = snapshot.get("processes", [])
        host_pids = {process.get("pid") for process in host_processes}
        gpu_processes, gpu_details = {}, {}
        detail_fields = ("name", "user", "cpu", "command", "create_time", "ppid", "status", "threads")
        for gpu in snapshot.get("gpus", []):
            for process in gpu.get("processes", []):
                pid = process.get("pid")
                if pid not in host_pids:
                    details = gpu_details.setdefault(pid, {"pid": pid, "cpu": None, "memory": None})
                    for key in detail_fields:
                        if details.get(key) in (None, "") and process.get(key) is not None:
                            details[key] = process[key]
                    if details["memory"] is None:
                        details["memory"] = process.get("host_memory")
                if gpu_index is not None and gpu.get("index") != gpu_index:
                    continue
                entry = gpu_processes.setdefault(pid, {"gpu_memory": 0, "gpu": []})
                memory = process.get("memory")
                if memory is None or entry["gpu_memory"] is None:
                    entry["gpu_memory"] = None
                else:
                    entry["gpu_memory"] += memory
                entry["gpu"].append(gpu.get("index"))
        rows = [dict(process, **gpu_processes.get(process.get("pid"), {})) for process in host_processes]
        rows.extend(dict(gpu_details[pid], **usage) for pid, usage in gpu_processes.items() if pid not in host_pids)
        if gpu_only or gpu_index is not None:
            rows = [row for row in rows if row.get("pid") in gpu_processes]
        if query:
            words = query.casefold().split()
            rows = [row for row in rows if all(word in " ".join(str(row.get(key, "")) for key in
                    ("pid", "name", "user", "command")).casefold() for word in words)]
        sort_key = sort if sort in ("cpu", "memory", "pid", "name", "gpu_memory") else "cpu"
        rows.sort(key=lambda row: (row.get(sort_key) is not None, row.get(sort_key) or ("" if sort_key == "name" else 0)),
                  reverse=sort_key not in ("pid", "name"))
        return {"rows": rows[offset:offset + limit], "total": len(rows), "offset": offset,
                "limit": limit, "historical": at is not None, "timestamp": snapshot.get("timestamp")}

    def history(self, host_id: str, seconds: float, points: int = 360, *, until: float | None = None) -> list[dict]:
        until = time.time() if until is None else until
        return self.session.store.series(host_id=self._resolve_host(host_id), since=until - seconds, until=until, limit=points)

    def events(
        self, host_id: str | None = None, *, q: str = "", since: float | None = None,
        until: float | None = None, active_only: bool = False, limit: int = 100, offset: int = 0,
    ) -> dict:
        with self._lock:
            fleet = list(self.settings.get("fleet", []))
        identities = (sorted({self._local_host_id, *(host["id"] for host in fleet)})
                      if self._demo_gpus else None)
        filters = {"host_id": self._resolve_host(host_id) if host_id is not None else None,
                   "q": q, "since": since, "until": until, "active_only": active_only,
                   "host_ids": identities}
        return {"events": self.session.store.events(**filters, limit=limit, offset=offset, priority=True),
                "total": self.session.store.event_count(**filters), "limit": limit, "offset": offset,
                "active_unread": self.session.store.event_count(
                    active_only=True, unread_only=True, host_ids=identities)}

    def acknowledge(self, event_id: int) -> bool:
        return self.session.store.acknowledge(event_id)

    def update_settings(self, patch: dict) -> dict:
        if not isinstance(patch, dict):
            raise ValueError("Settings must be an object")
        patch = dict(patch)
        if "fleet" in patch:
            if not isinstance(patch["fleet"], list):
                raise ValueError("Hosts must be a list")
            patch["fleet"] = [validate_host(host) for host in patch["fleet"]]
            if len({host["id"] for host in patch["fleet"]}) != len(patch["fleet"]):
                raise ValueError("Host IDs must be unique")
        with self._lock:
            updated = save_settings(patch)
            self._settings_watcher.sync()
            self._saved_interval = updated["interval"]
            if "interval" not in patch:
                updated["interval"] = self.settings["interval"]
            self.settings = updated
        self.session.configure(updated)
        self.fleet.configure(updated.get("fleet", []))
        return updated


class VitalHTTPServer(ThreadingHTTPServer):
    def server_bind(self) -> None:
        if sys.platform == "win32":
            # Winsock can still bind a specific address after a non-exclusive
            # wildcard listener. Check only the endpoint we are about to use.
            host, port = self.server_address[:2]
            if port:
                endpoint = ("127.0.0.1" if host in ("", "0.0.0.0") else host, port)
                with socket.socket(self.address_family, self.socket_type) as probe:
                    probe.settimeout(.25)
                    occupied = probe.connect_ex(endpoint) == 0
                if occupied:
                    raise OSError(errno.EADDRINUSE, f"Address already in use: {host}:{port}")
            # Exclusive use prevents subsequent sharing of the same endpoint.
            self.allow_reuse_address = False
            self.allow_reuse_port = False
            self.socket.setsockopt(socket.SOL_SOCKET, socket.SO_EXCLUSIVEADDRUSE, 1)
        super().server_bind()


def make_server(controller: MonitorController, host: str = "127.0.0.1", port: int = 8765, *, allow_remote_settings: bool = False) -> ThreadingHTTPServer:
    class Handler(BaseHTTPRequestHandler):
        server_version = "Vital"

        def log_message(self, format: str, *args: Any) -> None:
            pass

        def send_body(self, body: bytes, content_type: str, status: int = 200, *, filename: str | None = None) -> None:
            self.send_response(status)
            self.send_header("Content-Type", content_type)
            self.send_header("Content-Length", str(len(body)))
            self.send_header("Cache-Control", "no-store")
            self.send_header("X-Content-Type-Options", "nosniff")
            self.send_header("Content-Security-Policy", "default-src 'self'; style-src 'self'; script-src 'self'; img-src 'self' data:; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'")
            if filename:
                self.send_header("Content-Disposition", f'attachment; filename="{filename}"')
            self.end_headers()
            try:
                self.wfile.write(body)
            except (BrokenPipeError, ConnectionResetError):
                pass

        def json(self, value: Any, status: int = 200) -> None:
            self.send_body(json.dumps(value, ensure_ascii=False, allow_nan=False).encode(), "application/json; charset=utf-8", status)

        def _query(self) -> tuple[str, dict[str, str]]:
            url = urlsplit(self.path)
            return url.path, {key: values[-1] for key, values in parse_qs(url.query, keep_blank_values=True).items()}

        @staticmethod
        def _number(query: dict, key: str, default: float, lower: float, upper: float) -> float:
            value = float(query.get(key, default))
            if not math.isfinite(value) or not lower <= value <= upper:
                raise ValueError(f"{key} must be between {lower:g} and {upper:g}")
            return value

        @staticmethod
        def _integer(query: dict, key: str, default: int, lower: int, upper: int) -> int:
            message = f"{key} must be an integer between {lower} and {upper}"
            try:
                value = int(query.get(key, default))
            except ValueError:
                raise ValueError(message) from None
            if not lower <= value <= upper:
                raise ValueError(message)
            return value

        def _host_allowed(self) -> bool:
            hostname = urlsplit("http://" + self.headers.get("Host", "")).hostname
            if _is_loopback(host) and not _is_loopback(hostname):
                self.json({"error": "Use the local Vital address"}, 403)
                return False
            return True

        def _remote_admin_allowed(self) -> bool:
            if allow_remote_settings or _is_loopback(host):
                return True
            client_ip = self.client_address[0] if self.client_address else ""
            if _is_loopback(client_ip):
                return True
            self.json({"error": "Remote settings and webhook changes require --allow-remote-settings"}, 403)
            return False

        def do_GET(self) -> None:
            if not self._host_allowed():
                return
            try:
                path, query = self._query()
                identity = query.get("host", "local")
                at = self._number(query, "at", 0, 0, 1e12) if "at" in query else None
                if path == "/api/state":
                    self.json(controller.state(identity))
                elif path == "/api/processes":
                    gpu_index = None
                    if "gpu_index" in query:
                        try:
                            gpu_index = int(query["gpu_index"])
                        except ValueError:
                            raise ValueError("gpu_index must be a non-negative integer") from None
                        if gpu_index < 0:
                            raise ValueError("gpu_index must be a non-negative integer")
                    self.json(controller.processes(identity, query.get("q", ""), query.get("sort", "cpu"),
                              int(self._number(query, "offset", 0, 0, 1e7)),
                              int(self._number(query, "limit", 50, 1, 200)), at, query.get("gpu") == "1",
                              gpu_index=gpu_index))
                elif path in ("/api/history", "/api/export.csv"):
                    seconds = self._number(query, "seconds", 3600, 60, 365 * 86400)
                    points = int(self._number(query, "points", 10000 if path.endswith("csv") else 360, 1, 10000))
                    until = self._number(query, "until", time.time(), 0, 1e12)
                    rows = controller.history(identity, seconds, points, until=until)
                    if path == "/api/history":
                        self.json({"rows": rows, "host": identity, "since": until - seconds, "until": until})
                    else:
                        columns = ["timestamp", "cpu", "cpu_max", "memory", "memory_max", "gpu", "gpu_max",
                                   "gpu_memory", "gpu_memory_max", "temperature", "temperature_max", "disk",
                                   "disk_max", "network_recv", "network_send", "disk_read", "disk_write", "sample_count"]
                        output = StringIO(newline="")
                        writer = csv.DictWriter(output, fieldnames=columns, extrasaction="ignore")
                        writer.writeheader()
                        writer.writerows(rows)
                        self.send_body(output.getvalue().encode("utf-8-sig"), "text/csv; charset=utf-8", filename="vital-history.csv")
                elif path == "/api/snapshot":
                    snapshot = controller.snapshot(identity, at)
                    self.json({"snapshot": snapshot}, 200 if snapshot else 404)
                elif path == "/api/events":
                    since = self._number(query, "since", 0, 0, 1e12) if "since" in query else None
                    until = self._number(query, "until", 0, 0, 1e12) if "until" in query else None
                    if since is not None and until is not None and since > until:
                        raise ValueError("since must not be later than until")
                    if query.get("active", "0") not in ("0", "1"):
                        raise ValueError("active must be 0 or 1")
                    self.json(controller.events(
                        query.get("host"), q=query.get("q", ""), since=since, until=until,
                        active_only=query.get("active") == "1",
                        limit=self._integer(query, "limit", 100, 1, 1000),
                        offset=self._integer(query, "offset", 0, 0, 2**63 - 1),
                    ))
                elif path == "/api/notifications":
                    self.json(controller.session.notifications.status())
                elif path == "/api/settings":
                    with controller._lock:
                        self.json(dict(controller.settings))
                elif path in ("/", "/index.html", "/app.js", "/styles.css", "/icon.svg"):
                    filename = "index.html" if path == "/" else path.lstrip("/")
                    mime = {"html": "text/html", "js": "text/javascript", "css": "text/css", "svg": "image/svg+xml"}[filename.rsplit(".", 1)[1]]
                    self.send_body((ASSETS / filename).read_bytes(), mime + "; charset=utf-8")
                elif path == "/favicon.ico":
                    self.send_body(b"", "image/x-icon", 204)
                else:
                    self.json({"error": "Not found"}, 404)
            except (ValueError, TypeError) as error:
                self.json({"error": str(error)}, 400)
            except (OSError, sqlite3.Error) as error:
                self.json({"error": str(error)}, 503)

        def do_POST(self) -> None:
            if not self._host_allowed():
                return
            origin = self.headers.get("Origin")
            host_header = self.headers.get("Host", "")
            allowed_origins = (f"http://{host_header}", f"https://{host_header}") if host_header else ()
            if (origin is not None and origin not in allowed_origins) or self.headers.get("Sec-Fetch-Site") == "cross-site":
                self.json({"error": "Open settings from the Vital dashboard"}, 403)
                return
            if self.headers.get_content_type() != "application/json":
                self.json({"error": "Expected application/json"}, 415)
                return
            try:
                length = int(self.headers.get("Content-Length", "0"))
                if not 0 < length <= 64 * 1024:
                    raise ValueError("Request must contain 1–65536 bytes")
                body = json.loads(self.rfile.read(length))
                path, _ = self._query()
                if path == "/api/settings":
                    if not self._remote_admin_allowed():
                        return
                    self.json(controller.update_settings(body))
                elif path == "/api/notifications/test":
                    if not self._remote_admin_allowed():
                        return
                    self.json(controller.session.notifications.test())
                elif path.startswith("/api/events/") and path.endswith("/ack"):
                    event_id = int(path.split("/")[3])
                    success = controller.acknowledge(event_id)
                    self.json({"acknowledged": success}, 200 if success else 404)
                else:
                    self.json({"error": "Not found"}, 404)
            except NotificationError as error:
                self.json({"error": str(error), "notifications": controller.session.notifications.status()}, 502)
            except (ValueError, TypeError) as error:
                self.json({"error": str(error)}, 400)
            except (OSError, sqlite3.Error) as error:
                self.json({"error": str(error)}, 503)

    server = VitalHTTPServer((host, port), Handler)
    server.daemon_threads = True
    return server


def run_server(host: str = "127.0.0.1", port: int = 8765, settings: dict | None = None, *,
               demo_gpus: int = 0, allow_remote_settings: bool = False) -> int:
    controller = MonitorController(settings, demo_gpus=demo_gpus)
    server = None
    try:
        server = make_server(controller, host, port, allow_remote_settings=allow_remote_settings)
        controller.start()
        print(f"Vital: http://{host}:{server.server_port}", flush=True)
        server.serve_forever(poll_interval=.5)
    except KeyboardInterrupt:
        return 0
    finally:
        if server is not None:
            server.server_close()
        controller.close()
    return 0
