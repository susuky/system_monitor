"""Exercise the browser API against a real HTTP listener and SQLite store."""
from copy import deepcopy
import csv
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import io
import json
import os
from pathlib import Path
import tempfile
import threading
import time
import unittest
from unittest.mock import patch
from urllib.error import HTTPError
from urllib.request import Request, urlopen

from sysmon.history import HistoryStore, MonitoringSession
from sysmon.settings import DEFAULT_SETTINGS, load_settings, save_settings
from sysmon.web import MonitorController, make_server


def sample(stamp=None):
    return {"timestamp": time.time() if stamp is None else stamp, "hostname": "workstation",
            "cpu": {"percent": 70, "logical": 16},
            "memory": {"percent": 92, "used": 92, "total": 100},
            "processes": [{"pid": 10, "name": "trainer", "user": "user", "cpu": 150.0,
                           "memory": 300, "command": "python train.py --label <test>", "create_time": 100},
                          {"pid": 11, "name": "database", "user": "system", "cpu": 10.0,
                           "memory": 500, "command": "database", "create_time": 101}],
            "gpus": [{"index": 0, "name": "GPU", "utilization": 95, "memory_used": 80,
                      "memory_total": 100, "temperature": 65, "processes": [{"pid": 10, "memory": 80}]}],
            "network": [{"recv_rate": 100, "send_rate": 50}], "disk_io": [], "disks": []}


class WebTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.env = patch.dict(os.environ, {"XDG_CONFIG_HOME": self.temp.name})
        self.env.start()
        self.settings = deepcopy(DEFAULT_SETTINGS)
        self.settings.update(alert_duration=0, history_interval=.2)
        self.store = HistoryStore(Path(self.temp.name) / "history.db")
        self.session = MonitoringSession(self.settings, store=self.store)
        self.controller = MonitorController(self.settings, session=self.session)
        self.snapshot = sample()
        self.controller._ingest(self.snapshot)
        self.server = make_server(self.controller, port=0)
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()
        self.base = f"http://127.0.0.1:{self.server.server_port}"

    def tearDown(self):
        self.server.shutdown()
        self.server.server_close()
        self.thread.join(timeout=2)
        self.controller.close()
        self.store.close()
        self.env.stop()
        self.temp.cleanup()

    def request(self, path, data=None, headers=None):
        headers = {**({"Content-Type": "application/json"} if data is not None else {}), **(headers or {})}
        request = Request(self.base + path, data=None if data is None else json.dumps(data).encode(), headers=headers)
        try:
            response = urlopen(request, timeout=3)
        except HTTPError as error:
            response = error
        with response:
            body = response.read()
            return response.status, response.headers, json.loads(body) if "application/json" in response.headers.get("Content-Type", "") else body

    def event_record(self, resource, stamp, *, host="lab", severity="warning",
                     resolved=None, read=False, context=None):
        event, _ = self.store.open_event({
            "host_id": host, "rule": "memory", "resource": resource, "severity": severity,
            "started_at": stamp, "updated_at": stamp, "title": resource,
            "value": 95, "threshold": 90, "context": context or {},
        })
        if resolved is not None:
            self.store.resolve_event(event["id"], resolved, 40)
        if read:
            self.store.acknowledge(event["id"])
        return event["id"]

    def test_occupied_http_port_is_rejected_and_existing_service_stays_available(self):
        class ExistingHandler(BaseHTTPRequestHandler):
            def do_GET(self):
                body = b"existing-service"
                self.send_response(200)
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def log_message(self, format, *args):
                pass

        for existing_host in ("127.0.0.1", "0.0.0.0"):
            with self.subTest(existing_host=existing_host):
                existing = ThreadingHTTPServer((existing_host, 0), ExistingHandler)
                thread = threading.Thread(target=existing.serve_forever, daemon=True)
                thread.start()
                candidate, bind_error = None, None
                try:
                    try:
                        candidate = make_server(self.controller, port=existing.server_port)
                    except OSError as error:
                        bind_error = error
                    finally:
                        if candidate is not None:
                            candidate.server_close()
                    with urlopen(f"http://127.0.0.1:{existing.server_port}/", timeout=3) as response:
                        self.assertEqual(response.status, 200)
                        self.assertEqual(response.read(), b"existing-service")
                    self.assertIsNotNone(bind_error, "Vital must reject an address already serving HTTP")
                finally:
                    existing.shutdown()
                    existing.server_close()
                    thread.join(timeout=2)

    def test_running_vital_listener_cannot_be_shared_by_another_http_server(self):
        candidate, bind_error = None, None
        try:
            candidate = ThreadingHTTPServer(("127.0.0.1", self.server.server_port), BaseHTTPRequestHandler)
        except OSError as error:
            bind_error = error
        finally:
            if candidate is not None:
                candidate.server_close()
        code, _, data = self.request("/api/state")
        self.assertEqual(code, 200)
        self.assertEqual(data["hosts"][0]["name"], "workstation")
        self.assertIsNotNone(bind_error, "A live Vital listener must retain its endpoint exclusively")

    def test_real_state_process_filter_sort_and_detail_fields(self):
        code, _, data = self.request("/api/state")
        self.assertEqual(code, 200)
        self.assertEqual(data["hosts"][0]["status"], "online")
        self.assertEqual(data["snapshot"]["process_count"], 2)
        self.assertNotIn("processes", data["snapshot"])
        code, _, data = self.request("/api/processes?sort=memory")
        self.assertEqual([row["pid"] for row in data["rows"]], [11, 10])
        _, _, data = self.request("/api/processes?q=train%20user&gpu=1")
        self.assertEqual(data["total"], 1)
        self.assertEqual(data["rows"][0]["gpu_memory"], 80)
        self.assertEqual(data["rows"][0]["command"], "python train.py --label <test>")
        _, _, data = self.request("/api/processes?q=missing")
        self.assertEqual(data["total"], 0)

    def test_gpu_memory_api_preserves_unknown_zero_and_mixed_totals(self):
        for readings, expected in (([None], None), ([0], 0), ([128], 128),
                                   ([128, None], None), ([None, 128], None),
                                   ([0, 0], 0), ([128, 256], 384)):
            with self.subTest(readings=readings):
                self.snapshot["gpus"] = [
                    {"index": index, "processes": [{"pid": 10, "memory": memory}]}
                    for index, memory in enumerate(readings)
                ]
                self.controller._ingest(self.snapshot)
                code, _, data = self.request("/api/processes?gpu=1&sort=gpu_memory")
                self.assertEqual(code, 200)
                self.assertEqual(data["total"], 1)
                self.assertEqual(data["rows"][0]["pid"], 10)
                self.assertEqual(data["rows"][0]["gpu_memory"], expected)
                self.assertEqual(data["rows"][0]["gpu"], list(range(len(readings))))
        self.snapshot["gpus"] = [{"index": 0, "processes": [
            {"pid": 10, "memory": None}, {"pid": 11, "memory": 0}]}]
        self.controller._ingest(self.snapshot)
        _, _, data = self.request("/api/processes?gpu=1&sort=gpu_memory")
        self.assertEqual([row["pid"] for row in data["rows"]], [11, 10])
        self.assertEqual(data["rows"][0]["gpu_memory"], 0)
        self.assertIsNone(data["rows"][1]["gpu_memory"])

    def test_gpu_processes_missing_from_host_list_are_kept_and_scoped_per_device(self):
        gib = 1024**3
        at = self.snapshot["timestamp"] + 1
        snapshot = sample(at)
        snapshot["gpus"] = [
            {"index": 0, "memory_used": 7 * gib, "memory_total": 16 * gib, "processes": [
                {"pid": 10, "name": "trainer", "memory": gib, "host_memory": 999},
                {"pid": 90, "name": "gpu-only-worker", "memory": 3 * gib,
                 "host_memory": 2 * gib, "cpu": 0.0, "user": "gpu-user",
                 "command": "cuda --job only", "create_time": at - 60},
                {"pid": 91, "name": "unknown-first", "memory": None},
                {"pid": 92, "name": "unknown-second", "memory": 2 * gib},
            ]},
            {"index": 1, "memory_used": 8 * gib, "memory_total": 16 * gib, "processes": [
                {"pid": 90, "name": "gpu-only-worker", "memory": 4 * gib},
                {"pid": 91, "name": "unknown-first", "memory": gib},
                {"pid": 92, "name": "unknown-second", "memory": None},
            ]},
        ]
        self.controller._ingest(snapshot)

        for suffix in ("", f"&at={at}"):
            with self.subTest(historical=bool(suffix)):
                code, _, data = self.request("/api/processes?sort=gpu_memory" + suffix)
                self.assertEqual(code, 200)
                self.assertEqual(data["timestamp"], at)
                self.assertEqual(data["historical"], bool(suffix))
                self.assertEqual(data["total"], 5)
                self.assertEqual(data["rows"][0]["pid"], 90)
                rows = {row["pid"]: row for row in data["rows"]}
                worker = rows[90]
                self.assertEqual(worker["gpu_memory"], 7 * gib)
                self.assertEqual(worker["gpu"], [0, 1])
                self.assertEqual(worker["memory"], 2 * gib)
                self.assertEqual(worker["cpu"], 0)
                self.assertEqual(worker["user"], "gpu-user")
                self.assertEqual(worker["command"], "cuda --job only")
                self.assertEqual(worker["create_time"], at - 60)
                self.assertEqual(rows[10]["memory"], 300)
                for pid in (91, 92):
                    self.assertIsNone(rows[pid]["gpu_memory"])
                    self.assertIsNone(rows[pid]["memory"])
                    self.assertIsNone(rows[pid]["cpu"])

                _, _, data = self.request("/api/processes?gpu=1" + suffix)
                self.assertEqual({row["pid"] for row in data["rows"]}, {10, 90, 91, 92})
                _, _, data = self.request("/api/processes?q=cuda%20only" + suffix)
                self.assertEqual([row["pid"] for row in data["rows"]], [90])

                for index, expected in ((0, {10: gib, 90: 3 * gib, 91: None, 92: 2 * gib}),
                                        (1, {90: 4 * gib, 91: gib, 92: None})):
                    _, _, data = self.request(f"/api/processes?gpu_index={index}&sort=gpu_memory" + suffix)
                    self.assertEqual(data["timestamp"], at)
                    self.assertEqual({row["pid"]: row["gpu_memory"] for row in data["rows"]}, expected)
                    self.assertTrue(all(row["gpu"] == [index] for row in data["rows"]))
                    worker = next(row for row in data["rows"] if row["pid"] == 90)
                    self.assertEqual(worker["memory"], 2 * gib)

                _, _, data = self.request("/api/processes?gpu_index=1&q=trainer" + suffix)
                self.assertEqual(data["rows"], [])
                _, _, data = self.request("/api/processes?gpu_index=99" + suffix)
                self.assertEqual(data["rows"], [])
                self.assertEqual(data["total"], 0)

    def test_gpu_index_requires_a_nonnegative_integer(self):
        for value in ("", "-1", "1.5", "1.0", "nan", "inf", "one"):
            with self.subTest(value=value):
                code, _, data = self.request("/api/processes?gpu_index=" + value)
                self.assertEqual(code, 400)
                self.assertIn("gpu_index", data["error"])

    def test_persisted_history_peak_inspection_and_csv(self):
        stamp = self.snapshot["timestamp"]
        low = sample(stamp + 1)
        low["cpu"]["percent"] = 10
        self.controller._ingest(low)
        code, _, data = self.request(f"/api/history?seconds=3600&points=1&until={stamp + 2}")
        self.assertEqual(code, 200)
        self.assertEqual(data["rows"][0]["cpu_max"], 70)
        peak = data["rows"][0]["cpu_max_at"]
        _, _, data = self.request(f"/api/snapshot?at={peak}")
        self.assertEqual(data["snapshot"]["cpu"]["percent"], 70)
        self.assertTrue(any(row["name"] == "trainer" for row in data["snapshot"]["processes"]))
        code, headers, raw = self.request(f"/api/export.csv?seconds=3600&until={stamp+2}")
        self.assertEqual(code, 200)
        self.assertIn("attachment", headers["Content-Disposition"])
        rows = list(csv.DictReader(io.StringIO(raw.decode("utf-8-sig"))))
        self.assertEqual(len(rows), 2)
        self.assertIn("cpu_max", rows[0])

    def test_recovered_vram_event_keeps_exact_process_and_time_across_metrics(self):
        base = self.snapshot["timestamp"] - 7200
        gib = 1024**3
        host = "review-gpu-lab"
        self.session.configure({"history_interval": 60, "alert_duration": 0})

        def incident(stamp, used, pid, name, ram=40):
            result = sample(stamp)
            result["cpu"]["percent"] = 20
            result["memory"] = {"percent": ram, "used": ram * gib, "total": 100 * gib}
            result["processes"] = [
                {"pid": pid, "name": name, "cpu": 701.0, "memory": 8 * gib,
                 "command": f"python train.py --run {name}", "create_time": base - 100},
                {"pid": 4120, "name": "ffmpeg", "cpu": 15.0, "memory": 2 * gib,
                 "command": "ffmpeg -i synthetic.mp4", "create_time": base - 200},
                {"pid": 4300, "name": "gpu-preview", "cpu": 1.0, "memory": gib,
                 "command": "preview", "create_time": base - 300},
            ]
            result["gpus"] = [
                {"index": 0, "uuid": "review-gpu-0", "name": "GPU 0", "utilization": 80,
                 "memory_used": used * gib, "memory_total": 32 * gib, "temperature": 65,
                 "processes": [{"pid": pid, "name": name, "type": "C",
                                "memory": int(25.2 * gib), "create_time": base - 100}]},
                {"index": 1, "uuid": "review-gpu-1", "name": "GPU 1", "utilization": 10,
                 "memory_used": gib, "memory_total": 32 * gib, "temperature": 40,
                 "processes": [{"pid": 4300, "name": "gpu-preview", "type": "G", "memory": gib}]},
            ]
            return result

        for snapshot in (
            incident(base, 12, 4101, "initial-trainer"),
            incident(base + 1, 30.5, 4101, "initial-trainer"),
            incident(base + 2, 31.5, 4102, "python-trainer"),
            incident(base + 3, 12, 4140, "ram-peak", ram=96),
            incident(base + 4, 12, 4140, "ram-peak"),
        ):
            self.controller._ingest(snapshot, host_id=host)

        code, _, data = self.request(f"/api/events?host={host}")
        self.assertEqual(code, 200)
        event = next(row for row in data["events"] if row["rule"] == "gpu_memory")
        self.assertEqual(event["status"], "resolved")
        self.assertEqual(event["context"]["timestamp"], base + 2)
        self.assertEqual(event["peak_value"], 98.4375)
        self.assertEqual(event["value"], 37.5)
        self.assertEqual(event["threshold"], 95)
        self.assertEqual(event["context"]["processes"][0]["pid"], 4102)

        code, _, data = self.request(f"/api/history?host={host}&seconds=3600&points=1&until={base + 5}")
        self.assertEqual(code, 200)
        self.assertEqual(len(data["rows"]), 1)
        row = data["rows"][0]
        self.assertEqual(row["gpu_memory_max_at"], base + 2)
        self.assertEqual(row["memory_max_at"], base + 3)
        at = event["context"]["timestamp"]
        _, _, data = self.request(f"/api/snapshot?host={host}&at={at}")
        replay = data["snapshot"]
        self.assertEqual(replay["timestamp"], at)
        self.assertEqual(replay["memory"]["percent"], 40)
        self.assertEqual(replay["gpus"][0]["memory_used"], 31.5 * gib)
        self.assertEqual(sum(gpu["memory_used"] for gpu in replay["gpus"]), 32.5 * gib)
        self.assertEqual(sum(gpu["memory_total"] for gpu in replay["gpus"]), 64 * gib)

        _, _, filtered = self.request(f"/api/processes?host={host}&at={at}&q=ffmpeg")
        self.assertEqual([row["pid"] for row in filtered["rows"]], [4120])
        for sort in ("gpu_memory", "memory", "cpu"):
            with self.subTest(sort=sort):
                code, _, data = self.request(f"/api/processes?host={host}&at={at}&sort={sort}")
                self.assertEqual(code, 200)
                self.assertEqual(data["timestamp"], at)
                self.assertTrue(data["historical"])
                culprit = data["rows"][0]
                self.assertEqual(culprit["pid"], 4102)
                self.assertEqual(culprit["name"], "python-trainer")
                self.assertEqual(culprit["gpu_memory"], int(25.2 * gib))
                self.assertEqual(culprit["create_time"], base - 100)
                self.assertNotIn(4140, [row["pid"] for row in data["rows"]])

        # A floor lookup exposes its actual time so event replay can reject a missing exact sample.
        _, _, data = self.request(f"/api/snapshot?host={host}&at={at + .5}")
        self.assertEqual(data["snapshot"]["timestamp"], at)
        _, _, data = self.request(f"/api/processes?host={host}&at={at + .5}")
        self.assertEqual(data["timestamp"], at)
        code, _, data = self.request(f"/api/snapshot?host={host}&at={base - 1}")
        self.assertEqual(code, 404)
        self.assertIsNone(data["snapshot"])

    def test_offline_live_state_clears_cached_data_but_replay_and_reconnect_work(self):
        host = "review-offline-lab"
        at = self.snapshot["timestamp"] - 120
        recorded = sample(at)
        recorded["hostname"] = "Offline Lab"
        recorded["memory"]["percent"] = 40
        with patch("sysmon.alerts.time.time", return_value=at):
            self.controller._ingest(recorded, host_id=host)
        remote = {"id": host, "name": "Offline Lab", "status": "offline",
                  "error": "Synthetic disconnect", "last_seen": at, "snapshot": recorded}
        with patch.object(self.controller.fleet, "states", return_value=[remote]):
            for cached in (recorded, None):
                with self.subTest(cached=cached is not None):
                    remote["snapshot"] = cached
                    code, _, data = self.request(f"/api/state?host={host}")
                    self.assertEqual(code, 200)
                    self.assertIsNone(data["snapshot"])
                    status = next(row for row in data["hosts"] if row["id"] == host)
                    self.assertEqual(status["status"], "offline")
                    self.assertEqual(status["last_seen"], at)
                    self.assertEqual(status["error"], "Synthetic disconnect")
                    for metric in ("cpu", "memory", "gpu"):
                        self.assertIsNone(status[metric])
                    code, _, data = self.request(f"/api/processes?host={host}")
                    self.assertEqual(code, 200)
                    self.assertEqual(data["rows"], [])
                    self.assertEqual(data["total"], 0)
                    self.assertIsNone(data["timestamp"])
                    code, _, data = self.request(f"/api/snapshot?host={host}")
                    self.assertEqual(code, 404)
                    self.assertIsNone(data["snapshot"])

            with patch("sysmon.alerts.time.time", return_value=at + 10):
                event = self.session.host_status(host, False, "Synthetic disconnect")[0]
            self.assertEqual(event["rule"], "host_offline")
            code, _, data = self.request(f"/api/snapshot?host={host}&at={event['started_at']}")
            self.assertEqual(code, 200)
            self.assertEqual(data["snapshot"]["timestamp"], at)
            code, _, data = self.request(f"/api/processes?host={host}&at={event['started_at']}")
            self.assertEqual(code, 200)
            self.assertEqual(data["timestamp"], at)
            self.assertEqual([row["pid"] for row in data["rows"]], [10, 11])
            code, _, data = self.request(f"/api/history?host={host}&seconds=3600&until={at + 11}")
            self.assertEqual(code, 200)
            self.assertEqual(data["rows"][-1]["timestamp"], at)

            recovered = sample(at + 20)
            recovered["hostname"] = "Offline Lab"
            recovered["cpu"]["percent"] = 12
            recovered["memory"]["percent"] = 40
            with patch("sysmon.alerts.time.time", return_value=at + 20):
                self.controller._ingest(recovered, host_id=host)
            remote.update(status="online", error="", last_seen=at + 20, snapshot=recovered)
            _, _, data = self.request(f"/api/state?host={host}")
            self.assertEqual(data["snapshot"]["timestamp"], at + 20)
            self.assertEqual(data["snapshot"]["cpu"]["percent"], 12)
            _, _, data = self.request(f"/api/processes?host={host}")
            self.assertEqual(data["timestamp"], at + 20)
            self.assertEqual(data["total"], 2)
            _, _, data = self.request(f"/api/events?host={host}")
            recovered_event = next(row for row in data["events"] if row["id"] == event["id"])
            self.assertEqual(recovered_event["status"], "resolved")

    def test_local_collection_error_hides_cached_live_readings_and_preserves_history(self):
        self.controller._local_error = "Synthetic local collection error"
        _, _, data = self.request("/api/state")
        self.assertIsNone(data["snapshot"])
        self.assertEqual(data["hosts"][0]["status"], "offline")
        self.assertIsNone(data["hosts"][0]["cpu"])
        _, _, data = self.request("/api/processes")
        self.assertEqual(data["rows"], [])
        self.assertIsNone(data["timestamp"])
        at = self.snapshot["timestamp"]
        _, _, data = self.request(f"/api/snapshot?at={at}")
        self.assertEqual(data["snapshot"]["timestamp"], at)
        self.assertEqual(data["snapshot"]["cpu"]["percent"], 70)

    def test_event_query_finds_old_matches_and_pages_after_filtering(self):
        now = self.snapshot["timestamp"]
        base = now - 7200
        identities = []
        for index in range(125):
            identities.append(self.event_record(
                f"batch-{index}", base + index,
                host="host-a" if index % 2 == 0 else "host-b",
                resolved=now - 60 if index == 0 else base + index + 1,
                context={"processes": [{"pid": 4242 if index == 0 else 5000 + index,
                                       "name": "older-worker" if index == 0 else "renderer"}]},
            ))

        _, _, data = self.request("/api/events")
        self.assertEqual(len(data["events"]), 100)
        self.assertNotIn(identities[0], [event["id"] for event in data["events"]])
        code, _, data = self.request(f"/api/events?q=OLDER%204242&since={now - 300}&until={now}")
        self.assertEqual(code, 200)
        self.assertEqual([event["id"] for event in data["events"]], [identities[0]])
        self.assertEqual(data["total"], 1)
        self.assertEqual(data["active_unread"], 1)
        _, _, data = self.request("/api/events?q=older&host=host-b")
        self.assertEqual(data["events"], [])
        self.assertEqual(data["total"], 0)
        self.assertEqual(data["active_unread"], 1)

        _, _, data = self.request("/api/events?q=batch&limit=10&offset=100")
        self.assertEqual([event["id"] for event in data["events"]], list(reversed(identities))[100:110])
        self.assertEqual(data["total"], 125)
        self.assertEqual(data["limit"], 10)
        self.assertEqual(data["offset"], 100)
        _, _, data = self.request("/api/events?q=batch&active=1")
        self.assertEqual(data["events"], [])
        self.assertEqual(data["total"], 0)
        self.assertEqual(data["active_unread"], 1)

    def test_event_priority_and_unread_badge_are_independent_of_filters_and_pages(self):
        base = self.snapshot["timestamp"] + 10
        for event in self.store.events():
            self.store.resolve_event(event["id"], base - 1, 40)
        critical_old = self.event_record("triage-critical-old", base, host="host-a", severity="critical")
        warning = self.event_record("triage-warning", base + 10, host="host-a")
        critical_new = self.event_record("triage-critical-new", base + 20, host="host-b", severity="critical")
        same_time = self.event_record("triage-critical-same-time", base + 20, host="host-b", severity="critical")
        read_active = self.event_record("triage-read", base + 30, host="host-b", severity="critical", read=True)
        recovered = self.event_record("triage-recovered", base + 40, host="host-b",
                                      severity="critical", resolved=base + 50)

        _, _, data = self.request("/api/events?q=triage")
        self.assertEqual([event["id"] for event in data["events"]],
                         [same_time, critical_new, critical_old, warning, read_active, recovered])
        self.assertEqual(data["total"], 6)
        self.assertEqual(data["active_unread"], 4)
        _, _, data = self.request("/api/events?q=triage&host=host-a&limit=1")
        self.assertEqual([event["id"] for event in data["events"]], [critical_old])
        self.assertEqual(data["total"], 2)
        self.assertEqual(data["active_unread"], 4)
        _, _, data = self.request("/api/events?q=triage&active=1")
        self.assertEqual(data["total"], 5)
        self.assertNotIn(recovered, [event["id"] for event in data["events"]])

        self.request(f"/api/events/{critical_new}/ack", {})
        _, _, data = self.request("/api/events?q=triage&limit=1&offset=99")
        self.assertEqual(data["events"], [])
        self.assertEqual(data["total"], 6)
        self.assertEqual(data["active_unread"], 3)
        _, _, data = self.request("/api/events?q=no-match")
        self.assertEqual(data["total"], 0)
        self.assertEqual(data["active_unread"], 3)

    def test_demo_event_search_counts_and_unread_badge_keep_host_isolation(self):
        self.controller._demo_gpus = 2
        self.controller._local_host_id = "demo:workstation"
        self.controller.settings["fleet"] = [{"id": "remote-lab"}]
        at = self.snapshot["timestamp"]
        demo = self.event_record("demo-incident", at, host="demo:workstation")
        remote = self.event_record("remote-incident", at + 1, host="remote-lab")
        self.event_record("outside-incident", at + 2, host="outside")

        _, _, data = self.request("/api/events")
        self.assertEqual({event["id"] for event in data["events"]}, {demo, remote})
        self.assertEqual(data["total"], 2)
        self.assertEqual(data["active_unread"], 2)
        _, _, data = self.request("/api/events?host=local")
        self.assertEqual([event["id"] for event in data["events"]], [demo])
        self.assertEqual(data["total"], 1)
        self.assertEqual(data["active_unread"], 2)
        _, _, data = self.request("/api/events?host=outside")
        self.assertEqual(data["events"], [])
        self.assertEqual(data["total"], 0)
        self.assertEqual(data["active_unread"], 2)
        _, _, data = self.request("/api/events?q=no-match")
        self.assertEqual(data["total"], 0)
        self.assertEqual(data["active_unread"], 2)

    def test_event_query_rejects_invalid_dates_flags_and_page_numbers(self):
        for query in ("since=nan", "until=inf", "since=-1", "until=-1", "since=200&until=100",
                      "since=", "active=true", "active=2", "active=", "limit=0", "limit=1001",
                      "limit=1.5", "offset=-1", "offset=1.5", "offset=abc"):
            with self.subTest(query=query):
                code, _, data = self.request("/api/events?" + query)
                self.assertEqual(code, 400)
                self.assertTrue(data["error"])

    def test_event_acknowledgement_is_persistent(self):
        _, _, data = self.request("/api/events")
        event = next(row for row in data["events"] if row["rule"] == "memory")
        code, _, data = self.request(f"/api/events/{event['id']}/ack", {})
        self.assertEqual((code, data["acknowledged"]), (200, True))
        self.assertTrue(self.store.events()[0]["acknowledged"])
        code, _, _ = self.request("/api/events/999999/ack", {})
        self.assertEqual(code, 404)

    def test_settings_save_updates_collector_and_persisted_settings(self):
        code, _, data = self.request("/api/settings", {"interval": 2, "retention_days": 14, "thresholds": {"memory": 88}})
        self.assertEqual(code, 200)
        self.assertEqual(data["interval"], 2)
        self.assertEqual(self.session.settings["thresholds"]["memory"], 88)
        self.assertEqual(load_settings()["retention_days"], 14)
        self.assertEqual(load_settings()["language"], "zh-TW")

    def test_settings_patch_preserves_latest_values_saved_from_tui(self):
        save_settings({"history_enabled": False, "thresholds": {"cpu": 88}})
        code, _, data = self.request("/api/settings", {"interval": 2, "thresholds": {"memory": 89}})
        self.assertEqual(code, 200)
        self.assertFalse(data["history_enabled"])
        self.assertFalse(self.session.settings["history_enabled"])
        self.assertFalse(load_settings()["history_enabled"])
        self.assertEqual(load_settings()["thresholds"]["cpu"], 88)
        self.assertEqual(data["thresholds"]["memory"], 89)
        self.assertEqual(data["interval"], 2)

    def test_language_save_keeps_explicit_runtime_refresh_interval(self):
        self.controller.settings["interval"] = .5
        self.controller.session.configure(self.controller.settings)
        code, _, data = self.request("/api/settings", {"language": "en"})
        self.assertEqual(code, 200)
        self.assertEqual(data["interval"], .5)
        self.assertEqual(self.session.settings["interval"], .5)
        self.assertEqual(load_settings()["interval"], 1)
        code, _, data = self.request("/api/settings", {"interval": 2})
        self.assertEqual(data["interval"], 2)
        self.assertEqual(load_settings()["interval"], 2)

    def test_invalid_settings_or_host_cannot_be_saved(self):
        for body in ({"interval": -1}, {"fleet": [{"id": "bad", "target": "-oProxyCommand=bad"}]}, {"fleet": "bad"}):
            with self.subTest(body=body):
                code, _, _ = self.request("/api/settings", body)
                self.assertEqual(code, 400)
        self.assertEqual(self.controller.settings["interval"], 1)

    def test_invalid_history_or_process_numbers_return_actionable_errors(self):
        for path in ("/api/history?seconds=nan", "/api/history?seconds=-1", "/api/processes?limit=0", "/api/snapshot?at=inf"):
            with self.subTest(path=path):
                code, _, data = self.request(path)
                self.assertEqual(code, 400)
                self.assertIn("must be", data["error"])

    def test_cross_origin_mutation_and_rebinding_host_are_rejected(self):
        code, _, _ = self.request("/api/settings", {"language": "en"}, {"Origin": "https://elsewhere.example"})
        self.assertEqual(code, 403)
        self.assertEqual(self.controller.settings["language"], "zh-TW")
        code, _, _ = self.request("/api/state", headers={"Host": "elsewhere.example"})
        self.assertEqual(code, 403)
        code, _, _ = self.request("/api/settings", {"language": "en"}, {"Origin": self.base})
        self.assertEqual(code, 200)

    def test_frontend_assets_and_read_only_process_surface(self):
        for path in ("/", "/app.js", "/styles.css", "/icon.svg"):
            with self.subTest(path=path):
                code, headers, body = self.request(path)
                self.assertEqual(code, 200)
                self.assertGreater(len(body), 100)
                self.assertIn("frame-ancestors 'none'", headers["Content-Security-Policy"])
        code, _, _ = self.request("/api/processes/10/kill", {})
        self.assertEqual(code, 404)

    def test_gpu_demo_has_separate_host_history_and_alerts(self):
        local_before = self.store.series(host_id="local")
        demo = MonitorController(self.settings, demo_gpus=2, session=self.session)
        try:
            simulated = sample(self.snapshot["timestamp"] + 3)
            simulated["cpu"]["percent"] = 99
            demo._ingest(simulated)
            self.assertEqual(self.store.series(host_id="local"), local_before)
            self.assertNotIn("demo", simulated)
            identity = "demo:workstation"
            self.assertEqual(demo.state()["host"], identity)
            self.assertEqual(demo.state()["hosts"][0]["id"], identity)
            self.assertIn("GPU Demo", demo.state()["hosts"][0]["name"])
            self.assertTrue(demo.state()["snapshot"]["demo"])
            rows = demo.history("local", 3600, until=simulated["timestamp"] + 1)
            self.assertEqual(len(rows), 1)
            self.assertEqual(rows[0]["cpu"], 99)
            self.assertEqual(demo.snapshot("local", simulated["timestamp"])["cpu"]["percent"], 99)
            self.assertTrue(self.store.events(host_id=identity))
            self.assertTrue(all(event["host_id"] == identity for event in demo.events("local")["events"]))
            self.assertTrue(all(event["host_id"] == identity for event in demo.events()["events"]))
            self.assertTrue(all(event["host_id"] == "local" for event in self.store.events(host_id="local")))
        finally:
            demo.close()

    def test_unknown_host_has_no_substituted_local_data(self):
        code, _, data = self.request("/api/state?host=missing")
        self.assertEqual(code, 200)
        self.assertIsNone(data["snapshot"])
        code, _, _ = self.request("/api/snapshot?host=missing")
        self.assertEqual(code, 404)

    def test_https_same_host_origin_is_allowed(self):
        host_header = f"127.0.0.1:{self.server.server_port}"
        code, _, data = self.request(
            "/api/settings",
            data={"language": "en"},
            headers={"Origin": f"https://{host_header}"},
        )
        self.assertEqual(code, 200)
        self.assertEqual(data["language"], "en")

    def test_non_loopback_blocks_remote_admin_unless_opted_in(self):
        import http.client
        def call_server(allow_remote: bool, client_ip: str, path: str, body: dict) -> int:
            srv = make_server(self.controller, "0.0.0.0", 0, allow_remote_settings=allow_remote)
            orig_init = srv.RequestHandlerClass.__init__
            def wrapped_init(handler, request, client_address, server):
                return orig_init(handler, request, (client_ip, client_address[1]), server)
            srv.RequestHandlerClass.__init__ = wrapped_init
            thread = threading.Thread(target=srv.serve_forever, daemon=True)
            thread.start()
            try:
                conn = http.client.HTTPConnection("127.0.0.1", srv.server_port, timeout=5)
                payload = json.dumps(body).encode("utf-8")
                conn.request("POST", path, body=payload, headers={"Content-Type": "application/json"})
                response = conn.getresponse()
                response.read()
                conn.close()
                return response.status
            finally:
                srv.shutdown()
                srv.server_close()
                thread.join(timeout=5)

        self.assertEqual(call_server(False, "192.0.2.10", "/api/settings", {"language": "en"}), 403)
        self.assertEqual(call_server(False, "192.0.2.10", "/api/notifications/test", {}), 403)
        self.assertEqual(call_server(False, "127.0.0.1", "/api/settings", {"language": "en"}), 200)
        self.assertEqual(call_server(True, "192.0.2.10", "/api/settings", {"language": "zh-TW"}), 200)


if __name__ == "__main__":
    unittest.main()
