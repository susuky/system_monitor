"""Real headless recorder and SSH-agent lifecycle regression tests."""

import json
import os
from pathlib import Path
import queue
import signal
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time
import unittest

from sysmon.history import HistoryStore


class RecordingCliTests(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory(prefix="vital-record-cli-")
        self.addCleanup(self.directory.cleanup)
        self.root = Path(self.directory.name)
        self.config = self.root / "config" / "vital" / "config.json"
        self.config.parent.mkdir(parents=True)
        self.data = self.root / "data"
        self.database = self.data / "vital" / "history.sqlite3"
        self.environment = {
            **os.environ, "XDG_CONFIG_HOME": str(self.root / "config"), "XDG_DATA_HOME": str(self.data),
        }
        self.repo = Path(__file__).resolve().parents[1]
        self.write_settings(history_enabled=True)

    def write_settings(self, *, history_enabled):
        path = self.config.with_suffix(".tmp")
        path.write_text(json.dumps({
            "language": "en", "interval": 0.2, "history_interval": 0.2,
            "history_enabled": history_enabled, "alerts_enabled": False,
        }), encoding="utf-8")
        os.replace(path, self.config)

    def start(self, *args):
        process = subprocess.Popen(
            [sys.executable, "-m", "sysmon", *args], cwd=self.repo, env=self.environment,
            stdout=subprocess.PIPE, stderr=subprocess.PIPE,
        )
        self.addCleanup(self.stop, process)
        return process

    @staticmethod
    def stop(process):
        if process.poll() is None:
            process.terminate()
            try:
                process.wait(timeout=5)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait(timeout=5)
        if process.stdout:
            process.stdout.close()
        if process.stderr:
            process.stderr.close()

    def count_samples(self):
        if not self.database.exists():
            return 0
        with sqlite3.connect(self.database, timeout=1) as connection:
            try:
                return connection.execute("SELECT COUNT(*) FROM samples").fetchone()[0]
            except sqlite3.OperationalError:
                return 0

    def wait_for_samples(self, count, process, timeout=12):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            if process.poll() is not None:
                self.fail(process.stderr.read().decode(errors="replace"))
            if self.count_samples() >= count:
                return
            time.sleep(0.05)
        self.fail(f"Expected {count} recorded samples, got {self.count_samples()}")

    def test_agent_streams_real_json_without_creating_history(self):
        process = self.start("--agent", "-i", "0.2")
        received = queue.Queue()

        def read_samples():
            try:
                received.put(process.stdout.readline())
                received.put(process.stdout.readline())
            except (OSError, ValueError) as error:
                received.put(error)

        reader = threading.Thread(target=read_samples, daemon=True)
        reader.start()
        first = received.get(timeout=12)
        second = received.get(timeout=12)
        self.assertIsInstance(first, bytes)
        self.assertIsInstance(second, bytes)
        snapshots = [json.loads(line) for line in (first, second)]
        self.assertLess(snapshots[0]["timestamp"], snapshots[1]["timestamp"])
        self.assertIn("cpu", snapshots[0])
        self.assertIn("processes", snapshots[0])
        self.assertFalse(self.database.exists())
        reader.join(timeout=1)
        if sys.platform != "win32":
            process.send_signal(signal.SIGINT)
            output, errors = process.communicate(timeout=5)
            self.assertEqual(process.returncode, 130)
            self.assertNotIn(b"Traceback", output + errors)

    @unittest.skipIf(sys.platform == "win32", "SIGINT lifecycle uses POSIX; agent and database tests run on Windows")
    def test_recorder_reloads_disabled_setting_resumes_and_preserves_data_after_exit(self):
        process = self.start("--record", "-i", "0.2")
        self.wait_for_samples(2, process)
        self.write_settings(history_enabled=False)
        # Wait for the collector to observe the saved change, then check a full collection window.
        time.sleep(0.6)
        paused_count = self.count_samples()
        time.sleep(0.65)
        self.assertEqual(self.count_samples(), paused_count)
        self.write_settings(history_enabled=True)
        self.wait_for_samples(paused_count + 2, process)
        process.send_signal(signal.SIGINT)
        output, errors = process.communicate(timeout=5)
        self.assertEqual(process.returncode, 130, errors.decode(errors="replace"))
        self.assertEqual(output, b"")
        self.assertIn(b"Recording:", errors)
        self.assertNotIn(b"Traceback", errors)
        with HistoryStore(self.database) as reopened:
            points = reopened.series()
            self.assertGreaterEqual(len(points), paused_count + 2)
            snapshot = reopened.snapshot_at(points[-1]["timestamp"])
            self.assertGreater(snapshot["process_count"], 0)
            self.assertIn("create_time", snapshot["processes"][0])

    def test_database_open_failure_reports_an_error_without_traceback(self):
        self.database.parent.mkdir(parents=True)
        self.database.write_bytes(b"this is not a SQLite database")
        result = subprocess.run(
            [sys.executable, "-m", "sysmon", "--record"], cwd=self.repo, env=self.environment,
            stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=12,
        )
        self.assertEqual(result.returncode, 2)
        self.assertEqual(result.stdout, b"")
        self.assertIn(b"database", result.stderr.lower())
        self.assertNotIn(b"Traceback", result.stderr)


if __name__ == "__main__":
    unittest.main()
