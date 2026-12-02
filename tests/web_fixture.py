"""Synthetic browser scenarios backed by the real Vital HTTP and history code."""
from __future__ import annotations

from copy import deepcopy
import json
import os
from pathlib import Path
import sys
import tempfile
import threading
import time
from unittest.mock import patch
from urllib.parse import urlsplit

ROOT = Path(__file__).resolve().parents[1]
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))

from scripts.capture_demo import demo_snapshot
from sysmon.history import HistoryStore, MonitoringSession
from sysmon.settings import DEFAULT_SETTINGS, save_settings
from sysmon.web import MonitorController, make_server

GIB = 1024**3


class SyntheticFleet:
    """State changes are explicit test inputs; no SSH process is created."""

    def __init__(self, snapshot):
        self.snapshot = snapshot
        self.online = False

    def states(self):
        return [{
            "id": "lab-node", "name": "lab-node", "target": "synthetic@lab-node",
            "status": "online" if self.online else "offline",
            "error": "" if self.online else "SSH connection timed out (synthetic test)",
            "last_seen": time.time() if self.online else self.snapshot["timestamp"],
            "snapshot": deepcopy(self.snapshot),
        }, {
            "id": "empty-node", "name": "empty-node", "target": "synthetic@empty-node",
            "status": "offline", "error": "No sample received (synthetic test)",
            "last_seen": None, "snapshot": None,
        }]

    def configure(self, hosts):
        pass

    def close(self):
        pass


class BrowserFixture:
    """A loopback server and temporary SQLite database, with no collectors."""

    def __init__(self, *, demo=False):
        self.directory = tempfile.TemporaryDirectory(prefix="vital-browser-test-")
        self.environment = patch.dict(os.environ, {
            "XDG_CONFIG_HOME": self.directory.name,
            "XDG_DATA_HOME": self.directory.name,
        })
        self.environment.start()
        self.settings = deepcopy(DEFAULT_SETTINGS)
        self.settings.update(
            language="en", interval=1, alert_duration=0, history_interval=5,
            history_path=str(Path(self.directory.name) / "history.sqlite3"),
        )
        for key in self.settings["thresholds"]:
            self.settings["thresholds"][key] = None
        self.settings["thresholds"]["gpu_memory"] = 95
        self.settings = save_settings(self.settings)
        self.store = HistoryStore(self.settings["history_path"])
        self.session = MonitoringSession(self.settings, store=self.store)
        self.controller = MonitorController(self.settings, session=self.session, demo_gpus=2 if demo else 0)
        self.base_time = int(time.time()) - 610
        self.peak = self.base_time + 400
        self.offline_at = self.base_time + 190
        for index in range(61):
            self.controller._ingest(self.sample(index))
        remote = None
        for index in range(20):
            remote = self.sample(index, remote=True)
            self.controller._ingest(remote, host_id="lab-node")
        self.controller.fleet = SyntheticFleet(remote)
        self.session.alerts.host_status(
            "lab-node", False, "SSH connection timed out (synthetic test)",
        )
        self.session.alerts.host_status(
            "empty-node", False, "No sample received (synthetic test)",
        )
        # A retained incident outside the initial 1h chart exercises auto-ranging.
        old = self.sample(40)
        old["timestamp"] = self.base_time - 7200
        for process in old["processes"] + old["gpus"][0]["processes"]:
            process["create_time"] = old["timestamp"] - 100
        self.store.record(old)
        event, _ = self.store.open_event({
            "host_id": "local", "rule": "gpu_memory", "resource": "old-gpu-0",
            "severity": "critical", "started_at": old["timestamp"],
            "updated_at": old["timestamp"], "title": "Older VRAM pressure",
            "value": 98.4375, "threshold": 95,
            "context": {
                "timestamp": old["timestamp"], "index": 0,
                "processes": deepcopy(old["gpus"][0]["processes"]),
            },
        })
        self.store.resolve_event(event["id"], old["timestamp"] + 10, 37.5)
        self.old_peak = old["timestamp"]
        temperature, _ = self.store.open_event({
            "host_id": "local", "rule": "gpu_temperature", "resource": "GPU-synthetic-1",
            "severity": "warning", "started_at": self.peak, "updated_at": self.peak,
            "title": "GPU temperature", "value": 95, "threshold": 90,
            "context": {"timestamp": self.peak, "index": 1,
                        "processes": deepcopy(self.sample(40)["gpus"][1]["processes"])},
        })
        self.store.resolve_event(temperature["id"], self.peak + 10, 64)
        self.server = make_server(self.controller, port=0)
        original = self.server.RequestHandlerClass
        fixture = self
        self.snapshot_delay = 0.0
        self.notifications = []

        class FixtureHandler(original):
            def do_GET(self):
                if self.path == "/__fixture__/notifications":
                    return self.json({"messages": fixture.notifications})
                if self.path.startswith("/api/snapshot?") and fixture.snapshot_delay:
                    time.sleep(fixture.snapshot_delay)
                return super().do_GET()

            def do_POST(self):
                if urlsplit(self.path).path in ("/__fixture__/notify", "/__fixture__/notify-fail"):
                    data = json.loads(self.rfile.read(int(self.headers.get("Content-Length", "0"))))
                    if urlsplit(self.path).path.endswith("-fail"):
                        return self.json({"error": "Synthetic receiver unavailable"}, 503)
                    fixture.notifications.append(data)
                    return self.json({"ok": True})
                if self.path == "/__fixture__/delay":
                    data = json.loads(self.rfile.read(int(self.headers.get("Content-Length", "0"))))
                    fixture.snapshot_delay = min(1.0, max(0.0, float(data["seconds"])))
                    return self.json({"seconds": fixture.snapshot_delay})
                if self.path != "/__fixture__/remote":
                    return super().do_POST()
                data = json.loads(self.rfile.read(int(self.headers.get("Content-Length", "0"))))
                fixture.set_online(bool(data["online"]))
                self.json({"online": fixture.controller.fleet.online})

        self.server.RequestHandlerClass = FixtureHandler
        self.thread = threading.Thread(
            target=self.server.serve_forever, name="vital-synthetic-http", daemon=True,
        )
        self.thread.start()
        self.url = f"http://127.0.0.1:{self.server.server_port}"

    def sample(self, index, *, remote=False):
        sample = demo_snapshot()
        sample["hostname"] = "lab-node" if remote else "ai-workstation"
        sample["timestamp"] = self.base_time + index * 10
        sample["cpu"]["percent"] = 32 if index == 10 else 20.4
        sample["memory"].update(
            percent=75 if index == 10 else 31.25,
            used=(96 if index == 10 else 40) * GIB,
        )
        trainer = sample["processes"][0]
        trainer.update(
            name="remote-trainer" if remote else "python-trainer",
            pid=5102 if remote else 4102, create_time=self.base_time - 100,
            cpu=701, command="python train_synthetic.py",
        )
        for process in sample["processes"]:
            process.setdefault("create_time", self.base_time - 100)
        template = sample["gpus"][0]
        high = not remote and (35 <= index <= 45 or index >= 60)
        used = (31.5 if index in (40, 60) else 31) * GIB if high else (8 if remote else 12) * GIB
        first = deepcopy(template)
        first.update(
            index=0, uuid="GPU-synthetic-0", name="Synthetic GPU 0",
            memory_total=32 * GIB, memory_used=used, utilization=76, temperature=99 if index == 40 else 64,
            processes=[{
                **deepcopy(trainer), "type": "C",
                "memory": int((25.2 if high else 6) * GIB),
            }],
        )
        second = deepcopy(template)
        second.update(
            index=1, uuid="GPU-synthetic-1", name="Synthetic GPU 1",
            memory_total=32 * GIB, memory_used=GIB, utilization=4, temperature=95 if index == 40 else 64,
            processes=[{
                "pid": 4201, "name": "node", "type": "C",
                "memory": GIB, "cpu": 8, "command": "node synthetic-worker.js",
            }],
        )
        sample["gpus"] = [first, second]
        return sample

    def set_online(self, online):
        self.controller.fleet.online = online
        if online:
            snapshot = self.sample(61, remote=True)
            snapshot["timestamp"] = time.time()
            self.controller.fleet.snapshot = snapshot
            self.controller._ingest(snapshot, host_id="lab-node")
        self.controller._host_status(
            "lab-node", online, "" if online else "SSH connection timed out (synthetic test)",
        )

    def config(self):
        return {
            "url": self.url, "peak": self.peak,
            "offlineAt": self.offline_at, "oldPeak": self.old_peak,
        }

    def close(self):
        self.server.shutdown()
        self.server.server_close()
        self.thread.join(timeout=2)
        self.controller.close()
        self.store.close()
        self.environment.stop()
        self.directory.cleanup()

    def __enter__(self):
        return self

    def __exit__(self, *args):
        self.close()


if __name__ == "__main__":
    # Manual browser verification uses exactly the same data as the regressions.
    with BrowserFixture() as fixture:
        print(json.dumps(fixture.config()), flush=True)
        try:
            for line in sys.stdin:
                if line.strip() == "stop":
                    break
        except KeyboardInterrupt:
            pass
