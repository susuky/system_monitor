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


    def test_retention_keeps_only_the_active_peak_for_its_host(self):
        settings = deepcopy(DEFAULT_SETTINGS)
        settings.update(retention_days=1, history_interval=.2, alert_duration=0)
        store = self.store(retention_days=1)
        session = MonitoringSession(settings, store=store)
        for stamp, memory in ((100000, 40), (100001, 99), (100002, 96)):
            incident = sample(stamp, memory=memory)
            incident["processes"][0]["name"] = f"host-a-{stamp}"
            session.ingest(incident, "host-a")
            session.ingest(sample(stamp), "host-b")

        event = next(event for event in store.events("host-a") if event["rule"] == "memory")
        self.assertEqual(store.prune(now=300000), 5)
        replay = store.snapshot_at(event["context"]["timestamp"], "host-a")
        self.assertEqual(replay["timestamp"], 100001)
        self.assertEqual(replay["memory"]["percent"], 99)
        self.assertEqual(replay["processes"][0]["name"], "host-a-100001")
        self.assertEqual([row["timestamp"] for row in store.series("host-a")], [100001])
        self.assertEqual(store.series("host-b"), [])
        self.assertIsNone(store.snapshot_at(100001, "host-b"))
        self.assertEqual(store.events("host-a")[0]["status"], "active")

    def test_recent_recovery_keeps_its_old_peak_until_the_event_expires(self):
        settings = deepcopy(DEFAULT_SETTINGS)
        settings.update(retention_days=1, history_interval=.2, alert_duration=0)
        store = self.store(retention_days=1)
        session = MonitoringSession(settings, store=store)
        session.ingest(sample(100000, memory=99), "lab")
        session.ingest(sample(300000, memory=40), "lab")

        event = next(event for event in store.events("lab") if event["rule"] == "memory")
        self.assertEqual(event["status"], "resolved")
        self.assertEqual(event["context"]["timestamp"], 100000)
        self.assertEqual(store.prune(now=300001), 0)
        replay = store.snapshot_at(event["context"]["timestamp"], "lab")
        self.assertEqual(replay["timestamp"], 100000)
        self.assertEqual(replay["memory"]["percent"], event["peak_value"])

        self.assertEqual(store.prune(now=400000), 2)
        self.assertEqual(store.events("lab"), [])
        self.assertEqual(store.series("lab"), [])

    def test_retention_keeps_the_last_sample_before_a_disconnect_on_that_host(self):
        store = self.store(retention_days=1)
        for host, stamp in (("lab", 100000), ("lab", 100010), ("other", 100015)):
            store.record(sample(stamp), host)
        session = MonitoringSession(DEFAULT_SETTINGS, store=store)
        event = session.alerts.host_status("lab", False, "SSH stream ended", timestamp=100020)[0]
        store.acknowledge(event["id"])

        self.assertEqual(store.prune(now=300000), 2)
        replay = store.snapshot_at(event["started_at"], "lab")
        self.assertEqual(replay["timestamp"], 100010)
        self.assertEqual([row["timestamp"] for row in store.series("lab")], [100010])
        self.assertEqual(store.series("other"), [])
        self.assertTrue(store.events("lab")[0]["acknowledged"])

    def test_new_event_peak_releases_the_previous_retained_sample(self):
        settings = deepcopy(DEFAULT_SETTINGS)
        settings.update(retention_days=1, history_interval=.2, alert_duration=0)
        store = self.store(retention_days=1)
        session = MonitoringSession(settings, store=store)
        session.ingest(sample(100000, memory=96), "lab")
        self.assertEqual(store.prune(now=300000), 0)
        session.ingest(sample(300001, memory=99), "lab")
        event = next(event for event in store.events("lab") if event["rule"] == "memory")
        self.assertEqual(event["context"]["timestamp"], 300001)

        self.assertEqual(store.prune(now=300002), 1)
        self.assertIsNone(store.snapshot_at(100000, "lab"))
        self.assertEqual(store.snapshot_at(300001, "lab")["memory"]["percent"], 99)

    def test_event_search_matches_old_records_before_pagination(self):
        store = self.store()
        created = []
        for index in range(130):
            event, _ = store.open_event({
                "host_id": "host-a" if index % 2 == 0 else "host-b",
                "rule": "memory", "resource": f"resource-{index}", "severity": "warning",
                "started_at": 100000 + index, "updated_at": 100000 + index,
                "title": "Memory pressure", "value": 95, "threshold": 90,
                "context": {"processes": [{"pid": 7000 + index,
                            "name": "Époque_Trainer% 訓練" if index == 3 else f"render-{index}"}]},
            })
            created.append(event["id"])

        self.assertNotIn(created[3], [event["id"] for event in store.events()])
        found = store.events(q="éPOQUE_trainer% 7003")
        self.assertEqual([event["id"] for event in found], [created[3]])
        self.assertEqual(store.event_count(q="訓練 7003"), 1)
        self.assertEqual(store.events(host_id="host-a", q="7003"), [])
        self.assertEqual(store.event_count(host_id="host-b"), 65)
        self.assertEqual(store.event_count(q="render"), 129)
        expected = [identity for identity in reversed(created) if identity != created[3]]
        self.assertEqual([event["id"] for event in store.events(q="render", limit=7, offset=100)],
                         expected[100:107])
        self.assertEqual(store.events(q="Époque%Trainer"), [])
        self.assertEqual(store.events(q="' OR 1=1 --"), [])

    def test_event_dates_match_interval_overlap_and_active_events(self):
        store = self.store()
        definitions = (
            ("before", 100, 149), ("touches", 100, 150), ("spans", 100, 260),
            ("inside", 175, 190), ("after", 251, 300), ("ongoing", 100, None),
        )
        for resource, started, resolved in definitions:
            event, _ = store.open_event({
                "host_id": "lab", "rule": "memory", "resource": resource, "severity": "warning",
                "started_at": started, "updated_at": started, "title": resource,
                "value": 95, "threshold": 90, "context": {},
            })
            if resolved is not None:
                store.resolve_event(event["id"], resolved, 40)

        self.assertEqual({event["resource"] for event in store.events(since=150, until=250)},
                         {"touches", "spans", "inside", "ongoing"})
        self.assertEqual(store.event_count(since=150, until=250), 4)
        self.assertEqual({event["resource"] for event in store.events(since=251)},
                         {"spans", "after", "ongoing"})
        self.assertEqual([event["resource"] for event in store.events(active_only=True, since=10000)],
                         ["ongoing"])
        self.assertEqual(store.events(active_only=True, until=99), [])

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
