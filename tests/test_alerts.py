"""Regression tests for alert noise, recovery and exact process attribution."""

from copy import deepcopy
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from sysmon.history import HistoryStore, MonitoringSession
from sysmon.settings import DEFAULT_SETTINGS


def sample(timestamp, memory=40, cpu=20):
    return {
        "timestamp": timestamp, "hostname": "test",
        "cpu": {"percent": cpu},
        "memory": {"percent": memory},
        "processes": [{"pid": 4102, "name": "python", "command": "python train.py",
                       "create_time": 42, "cpu": 400, "memory": 8 * 1024**3}],
        "gpus": [], "disks": [], "network": [],
    }


class AlertTests(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory(prefix="vital-alerts-")
        self.addCleanup(self.directory.cleanup)
        self.path = Path(self.directory.name) / "history.sqlite3"
        self.store = HistoryStore(self.path)
        self.addCleanup(self.store.close)
        self.settings = deepcopy(DEFAULT_SETTINGS)
        self.settings.update(history_enabled=False, alert_duration=20, gpu_idle_duration=20)
        self.session = MonitoringSession(self.settings, store=self.store)

    def test_sustained_threshold_deduplicates_and_recovers_with_ack(self):
        self.assertEqual(self.session.ingest(sample(100, memory=96)), [])
        self.assertEqual(self.session.ingest(sample(110, memory=96)), [])
        opened = self.session.ingest(sample(120, memory=96))
        self.assertEqual(len(opened), 1)
        self.assertEqual(opened[0]["rule"], "memory")
        self.assertEqual(opened[0]["started_at"], 100)
        self.assertEqual(opened[0]["context"]["processes"][0]["pid"], 4102)
        self.assertEqual(opened[0]["context"]["processes"][0]["create_time"], 42)
        self.assertTrue(self.store.acknowledge(opened[0]["id"]))
        self.assertEqual(self.session.ingest(sample(130, memory=99)), [])
        event = self.store.events()[0]
        self.assertEqual(event["peak_value"], 99)
        self.assertEqual(event["context"]["timestamp"], 130)
        self.assertEqual(event["severity"], "critical")
        self.assertTrue(event["acknowledged"])
        recovered = self.session.ingest(sample(140, memory=40))
        self.assertEqual(recovered[0]["status"], "resolved")
        self.assertEqual(recovered[0]["resolved_at"], 140)
        self.assertEqual(recovered[0]["context"]["timestamp"], 130)
        self.assertTrue(recovered[0]["acknowledged"])
        self.assertEqual(self.store.events(active_only=True), [])

    def test_brief_spikes_and_sampling_gaps_do_not_trigger(self):
        for timestamp, memory in ((100, 96), (110, 40), (120, 96), (130, 96), (160, 96), (170, 96)):
            self.assertEqual(self.session.ingest(sample(timestamp, memory=memory)), [])
        self.assertEqual(self.store.events(), [])
        self.assertEqual(len(self.session.ingest(sample(180, memory=96))), 1)

    def test_restart_resolves_the_existing_event_without_opening_duplicate(self):
        self.session.configure({"alert_duration": 0})
        opened = self.session.ingest(sample(100, cpu=99))[0]
        restarted = MonitoringSession(self.session.settings, store=self.store)
        self.assertEqual(restarted.ingest(sample(101, cpu=99)), [])
        recovered = restarted.ingest(sample(102, cpu=20))
        self.assertEqual(recovered[0]["id"], opened["id"])
        self.assertEqual(len(self.store.events()), 1)

    def test_new_incident_after_recovery_requires_fresh_acknowledgement(self):
        self.session.configure({"alert_duration": 0})
        first = self.session.ingest(sample(100, cpu=99))[0]
        self.store.acknowledge(first["id"])
        self.session.ingest(sample(101))
        second = self.session.ingest(sample(102, cpu=99))[0]
        self.assertNotEqual(first["id"], second["id"])
        self.assertFalse(second["acknowledged"])

    def test_missing_sensor_does_not_report_false_recovery(self):
        self.session.configure({"alert_duration": 0})
        self.session.ingest(sample(100, cpu=99))
        missing = sample(101)
        missing["cpu"]["percent"] = None
        self.assertEqual(self.session.ingest(missing), [])
        self.assertEqual(len(self.store.events(active_only=True)), 1)
        self.assertEqual(self.session.ingest(sample(102))[0]["status"], "resolved")

    def test_gpu_idle_requires_compute_allocation_and_sustained_idle(self):
        def gpu_snapshot(timestamp, kind="C", utilization=2):
            result = sample(timestamp)
            result["gpus"] = [{
                "index": 0, "uuid": "GPU-0", "name": "Test GPU", "utilization": utilization,
                "memory_used": 4 * 1024**3, "memory_total": 24 * 1024**3, "temperature": 50,
                "processes": [{"pid": 4102, "type": kind, "memory": 4 * 1024**3,
                               "command": "python train.py"}],
            }]
            return result
        for timestamp in (100, 110, 120):
            self.assertEqual(self.session.ingest(gpu_snapshot(timestamp, kind="G")), [])
        for timestamp in (130, 140):
            self.assertEqual(self.session.ingest(gpu_snapshot(timestamp)), [])
        idle = self.session.ingest(gpu_snapshot(150))
        self.assertEqual(idle[0]["rule"], "gpu_idle")
        self.assertEqual(idle[0]["context"]["allocated_bytes"], 4 * 1024**3)
        self.session.ingest(gpu_snapshot(160, utilization=0))
        self.assertEqual(self.store.events()[0]["peak_value"], 0)
        resumed = self.session.ingest(gpu_snapshot(170, utilization=60))
        self.assertEqual(resumed[0]["status"], "resolved")

    def test_host_offline_and_recovery_are_persistent_and_deduplicated(self):
        with patch("sysmon.alerts.time.time", return_value=100):
            offline = self.session.host_status("gpu-server", False, "Connection timed out")
        with patch("sysmon.alerts.time.time", return_value=110):
            self.assertEqual(self.session.host_status("gpu-server", False, "Connection timed out"), [])
        self.assertEqual(offline[0]["rule"], "host_offline")
        self.assertIn("timed out", offline[0]["context"]["error"])
        restarted = MonitoringSession(self.settings, store=self.store)
        with patch("sysmon.alerts.time.time", return_value=120):
            recovered = restarted.ingest(sample(80), host_id="gpu-server")
        self.assertEqual(recovered[0]["id"], offline[0]["id"])
        self.assertEqual(recovered[0]["status"], "resolved")

    def test_disabled_rule_and_other_host_do_not_trigger_false_alarms(self):
        thresholds = {**self.settings["thresholds"], "cpu": None}
        self.session.configure({"thresholds": thresholds, "alert_duration": 0})
        self.assertEqual(self.session.ingest(sample(100, cpu=99), "server-a"), [])
        event = self.session.ingest(sample(100, memory=99), "server-a")[0]
        self.assertEqual(self.session.ingest(sample(101), "server-b"), [])
        self.assertEqual(self.store.events(active_only=True)[0]["id"], event["id"])


if __name__ == "__main__":
    unittest.main()
