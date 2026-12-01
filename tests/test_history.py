"""History is useful only when a peak can be traced to its original process."""

from concurrent.futures import ThreadPoolExecutor
from copy import deepcopy
from pathlib import Path
import tempfile
import unittest

from sysmon.history import HistoryStore, MonitoringSession, snapshot_metrics
from sysmon.settings import DEFAULT_SETTINGS


def sample(timestamp=100000.0, cpu=20.0, memory=40.0):
    return {
        "timestamp": timestamp, "hostname": "workstation", "uptime": 100,
        "cpu": {"percent": cpu, "logical": 8, "per_core": [cpu] * 8},
        "memory": {"percent": memory, "used": memory * 100, "total": 10000, "swap": {}},
        "processes": [
            {"pid": 10, "name": "train", "cpu": cpu * 4, "memory": 5000,
             "command": "python train.py --run experiment-7", "create_time": 400.0},
            {"pid": 11, "name": "editor", "cpu": 2, "memory": 1000, "create_time": 300.0},
        ],
        "gpus": [], "disks": [{"mountpoint": "/", "percent": 30, "free": 1000}],
        "network": [{"up": True, "recv_rate": 10, "send_rate": 20}],
        "disk_throughput": {"read_rate": 100, "write_rate": 200},
        "hardware": {"os": "Linux", "cpu_model": "Test CPU"},
    }


class HistoryTests(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory(prefix="vital-history-")
        self.addCleanup(self.directory.cleanup)
        self.path = Path(self.directory.name) / "history.sqlite3"

    def store(self, **kwargs):
        result = HistoryStore(self.path, **kwargs)
        self.addCleanup(result.close)
        return result

    def test_restart_preserves_values_and_process_identity_at_peak(self):
        store = self.store()
        original = sample(cpu=99)
        store.record(original)
        store.close()
        resumed = self.store()
        result = resumed.snapshot_at(original["timestamp"])
        self.assertEqual(result["cpu"]["percent"], 99)
        self.assertEqual(result["processes"][0]["command"], original["processes"][0]["command"])
        self.assertEqual(result["processes"][0]["create_time"], 400.0)
        self.assertEqual(resumed.hosts()[0]["hostname"], "workstation")
        self.assertIsNone(resumed.snapshot_at(original["timestamp"] - 1))

    def test_downsampling_preserves_spike_time_and_its_culprit(self):
        store = self.store()
        for index, cpu in enumerate((10, 99, 20, 30)):
            snapshot = sample(100000 + index, cpu=cpu)
            snapshot["processes"][0]["name"] = f"run-{index}"
            store.record(snapshot)
        points = store.series(limit=2)
        self.assertEqual(len(points), 2)
        self.assertEqual(points[0]["cpu"], 54.5)
        self.assertEqual(points[0]["cpu_max"], 99)
        self.assertEqual(points[0]["cpu_max_at"], 100001)
        culprit = store.snapshot_at(points[0]["cpu_max_at"])["processes"][0]
        self.assertEqual(culprit["name"], "run-1")
        self.assertEqual(sum(point["sample_count"] for point in points), 4)
        self.assertEqual(store.series(since=100001, until=100002)[0]["timestamp"], 100001)

    def test_retention_removes_old_samples_and_resolved_events_but_keeps_active(self):
        store = self.store(retention_days=1)
        store.record(sample(100000))
        old, _ = store.open_event({
            "host_id": "local", "rule": "memory", "resource": "total", "severity": "warning",
            "started_at": 100000, "updated_at": 100000, "title": "Memory pressure",
            "value": 95, "threshold": 90, "context": {},
        })
        store.resolve_event(old["id"], 100010, 50)
        active, _ = store.open_event({
            "host_id": "local", "rule": "cpu", "resource": "total", "severity": "warning",
            "started_at": 100000, "updated_at": 100000, "title": "CPU saturation",
            "value": 99, "threshold": 95, "context": {},
        })
        store.record(sample(300000))
        self.assertEqual(len(store.series()), 1)
        self.assertEqual([event["id"] for event in store.events()], [active["id"]])

    def test_concurrent_tui_and_web_coalesce_samples_and_events(self):
        settings = deepcopy(DEFAULT_SETTINGS)
        settings["alert_duration"] = 0
        first, second = self.store(), self.store()
        sessions = [MonitoringSession(settings, store=store) for store in (first, second)]
        with ThreadPoolExecutor(max_workers=2) as executor:
            results = list(executor.map(
                lambda item: item[0].ingest(sample(100000 + item[1] * 0.1, memory=96)),
                zip(sessions, range(2)),
            ))
        self.assertEqual(sum(point["sample_count"] for point in first.series()), 1)
        self.assertEqual(len(first.events(active_only=True)), 1)
        self.assertEqual(sum(len(events) for events in results), 1)

    def test_distinct_hosts_and_demo_do_not_merge(self):
        settings = deepcopy(DEFAULT_SETTINGS)
        settings["alerts_enabled"] = False
        store = self.store()
        session = MonitoringSession(settings, store=store)
        session.ingest(sample(), "local")
        session.ingest(sample(cpu=70), "other")
        demo = sample(cpu=99)
        demo["demo"] = True
        session.ingest(demo)
        self.assertEqual(store.series("local")[0]["cpu"], 20)
        self.assertEqual(store.series("other")[0]["cpu"], 70)
        self.assertEqual(store.series("demo:workstation")[0]["cpu"], 99)

    def test_compact_history_keeps_gpu_process_even_outside_cpu_and_ram_top(self):
        store = self.store()
        snapshot = sample()
        snapshot["processes"] = [
            {"pid": pid, "cpu": 100 - pid, "memory": (100 - pid) * 1000, "name": f"p{pid}"}
            for pid in range(1, 100)
        ]
        snapshot["gpus"] = [{
            "index": 0, "utilization": 20, "memory_used": 1000, "memory_total": 2000,
            "temperature": 50, "processes": [{"pid": 99, "memory": 1000, "type": "C"}],
        }]
        store.record(snapshot)
        result = store.snapshot_at(snapshot["timestamp"])
        self.assertEqual(result["process_count"], 99)
        self.assertFalse(result["processes_complete"])
        self.assertIn(99, [process["pid"] for process in result["processes"]])
        self.assertLess(len(result["processes"]), 20)
        self.assertEqual(store.series()[0]["gpu_memory"], 50)

    def test_disabling_history_still_records_alert_events(self):
        settings = deepcopy(DEFAULT_SETTINGS)
        settings.update(history_enabled=False, alert_duration=0)
        store = self.store()
        events = MonitoringSession(settings, store=store).ingest(sample(memory=99))
        self.assertEqual(store.series(), [])
        self.assertEqual(events[0]["rule"], "memory")
        self.assertTrue(store.acknowledge(events[0]["id"]))
        self.assertTrue(store.events()[0]["acknowledged"])
        self.assertFalse(store.acknowledge(98765))

    def test_gpu_history_keeps_device_peak_separate_from_aggregate_capacity(self):
        gib = 1024**3
        snapshot = sample()
        snapshot["gpus"] = [
            {"index": 0, "memory_used": 31.5 * gib, "memory_total": 32 * gib, "utilization": 80},
            {"index": 1, "memory_used": gib, "memory_total": 32 * gib, "utilization": 10},
        ]
        store = self.store()
        store.record(snapshot)
        point = store.series()[0]
        self.assertEqual(point["gpu_memory"], 98.4375)
        self.assertEqual(point["gpu_memory_max"], 98.4375)
        self.assertEqual(point["gpu_memory_max_at"], snapshot["timestamp"])
        replay = store.snapshot_at(snapshot["timestamp"])
        used = sum(gpu["memory_used"] for gpu in replay["gpus"])
        total = sum(gpu["memory_total"] for gpu in replay["gpus"])
        self.assertEqual(used, 32.5 * gib)
        self.assertEqual(total, 64 * gib)
        self.assertEqual(100 * used / total, 50.78125)

        for readings, expected in (
            ([(None, 32, False)], None),
            ([(0, 32, False)], 0),
            ([(0, None, False)], None),
            ([(31.5, 32, False), (1, 32, False)], 98.4375),
            ([(12, 16, False), (8, 32, False)], 75),
            ([(None, 32, False), (8, 32, False)], 25),
            ([(31.5, 32, True)], None),
            ([(31.5, 32, True), (8, 32, False)], 25),
        ):
            with self.subTest(readings=readings):
                snapshot["gpus"] = [
                    {"index": index, "memory_used": used * gib if used is not None else None,
                     "memory_total": total * gib if total is not None else None,
                     "memory_shared": shared}
                    for index, (used, total, shared) in enumerate(readings)
                ]
                self.assertEqual(snapshot_metrics(snapshot)["gpu_memory"], expected)

    def test_unknown_sensor_values_remain_missing(self):
        store = self.store()
        snapshot = sample()
        snapshot["cpu"]["percent"] = None
        snapshot["disk_throughput"] = {}
        store.record(snapshot)
        point = store.series()[0]
        self.assertIsNone(point["cpu"])
        self.assertIsNone(point["gpu"])
        self.assertIsNone(point["gpu_max_at"])
        self.assertIsNone(point["disk_read"])


    def test_alert_peak_between_recording_intervals_has_its_exact_snapshot(self):
        settings = deepcopy(DEFAULT_SETTINGS)
        settings.update(history_interval=60, alert_duration=0)
        store = self.store()
        session = MonitoringSession(settings, store=store)
        session.ingest(sample(100000, memory=40))
        incident = sample(100001, memory=96)
        incident["processes"][0]["name"] = "initial-culprit"
        opened = session.ingest(incident)[0]
        self.assertEqual(store.snapshot_at(opened["context"]["timestamp"])["timestamp"], 100001)
        peak = sample(100002, memory=99)
        peak["processes"][0]["name"] = "peak-culprit"
        self.assertEqual(session.ingest(peak), [])
        event = store.events()[0]
        recorded = store.snapshot_at(event["context"]["timestamp"])
        self.assertEqual(recorded["timestamp"], 100002)
        self.assertEqual(recorded["memory"]["percent"], event["peak_value"])
        self.assertEqual(recorded["processes"][0]["name"], "peak-culprit")
        recovered = session.ingest(sample(100003))[0]
        self.assertEqual(recovered["context"]["timestamp"], 100002)
        self.assertEqual(store.snapshot_at(recovered["resolved_at"])["timestamp"], 100003)


    def test_shared_ram_gpu_keeps_gpu_readings_without_false_vram_or_idle_alerts(self):
        settings = deepcopy(DEFAULT_SETTINGS)
        settings.update(alert_duration=0, gpu_idle_duration=0)
        store = self.store()
        session = MonitoringSession(settings, store=store)
        snapshot = sample()
        snapshot["gpus"] = [{
            "index": 0, "name": "Jetson", "memory_shared": True,
            "utilization": 1, "temperature": 60,
            "memory_used": 31 * 1024**3, "memory_total": 32 * 1024**3,
            "processes": [{"pid": 10, "type": "C", "memory": 4 * 1024**3}],
        }]
        self.assertEqual(session.ingest(snapshot), [])
        point = store.series()[0]
        self.assertIsNone(point["gpu_memory"])
        self.assertEqual(point["gpu"], 1)
        self.assertEqual(point["temperature"], 60)


if __name__ == "__main__":
    unittest.main()
