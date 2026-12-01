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
            self.assertTrue(all(event["host_id"] == identity for event in demo.events("local")))
            self.assertTrue(all(event["host_id"] == identity for event in demo.events()))
            self.assertTrue(all(event["host_id"] == "local" for event in self.store.events(host_id="local")))
        finally:
            demo.close()

    def test_unknown_host_has_no_substituted_local_data(self):
        code, _, data = self.request("/api/state?host=missing")
        self.assertEqual(code, 200)
        self.assertIsNone(data["snapshot"])
        code, _, _ = self.request("/api/snapshot?host=missing")
        self.assertEqual(code, 404)


if __name__ == "__main__":
    unittest.main()
