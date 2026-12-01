import io
import json
import subprocess
import time
import unittest
from unittest.mock import patch

from sysmon.fleet import Fleet, RemoteHost, parse_snapshot, ssh_argv, validate_host

HOST = {"id": "workstation", "name": "GPU workstation", "target": "user@host", "command": '"C:\\Program Files\\Vital\\vital.exe" --agent --interval 2'}
SNAPSHOT = {"timestamp": 100.0, "cpu": {"percent": 25}, "memory": {"percent": 50}, "processes": [], "gpus": []}


class FakeProcess:
    def __init__(self, output="", error=""):
        self.stdout, self.stderr = io.StringIO(output), io.StringIO(error)
        self.returncode = 0
        self.terminated = False
    def poll(self): return self.returncode
    def terminate(self): self.terminated = True; self.returncode = 0
    def kill(self): self.terminated = True; self.returncode = -9
    def wait(self, timeout=None): return self.returncode


class FleetTests(unittest.TestCase):
    def test_ssh_preserves_quoted_remote_command_without_local_shell(self):
        args = ssh_argv(HOST)
        self.assertEqual(args[-2:], ["user@host", HOST["command"]])
        self.assertIn("BatchMode=yes", args)
        self.assertIn("ConnectTimeout=8", args)
        self.assertEqual(args[-3], "--")

    def test_windows_prefers_existing_git_ssh_for_native_stream(self):
        with patch("sysmon.fleet.os.name", "nt"), patch("sysmon.fleet.Path") as path:
            path.return_value.__truediv__.return_value = path.return_value
            path.return_value.is_file.return_value = True
            path.return_value.__str__.return_value = "C:/Program Files/Git/usr/bin/ssh.exe"
            self.assertEqual(ssh_argv(HOST)[0], "C:/Program Files/Git/usr/bin/ssh.exe")

    def test_bad_target_and_duplicate_ids_are_rejected_before_start(self):
        for target in ("-oProxyCommand=bad", "host && execute", "", "host\nsecond"):
            with self.subTest(target=target), self.assertRaises(ValueError):
                validate_host({**HOST, "target": target})
        with self.assertRaises(ValueError):
            validate_host({**HOST, "id": "local"})
        fleet = Fleet(lambda *args: None, lambda *args: None)
        with self.assertRaises(ValueError):
            fleet.configure([HOST, HOST])
        self.assertEqual(fleet.states(), [])

    def test_parse_rejects_non_snapshot_or_invalid_time(self):
        self.assertEqual(parse_snapshot(json.dumps(SNAPSHOT)), SNAPSHOT)
        for data in ([], {**SNAPSHOT, "timestamp": float("nan")}, {**SNAPSHOT, "cpu": []}, {**SNAPSHOT, "processes": {}}):
            with self.subTest(data=data), self.assertRaises(ValueError):
                parse_snapshot(json.dumps(data))

    def test_stream_updates_real_snapshot_and_stops_cleanly(self):
        samples, statuses, calls = [], [], []
        process = FakeProcess(json.dumps(SNAPSHOT) + "\n")
        def popen(*args, **kwargs):
            calls.append((args, kwargs)); return process
        worker = None
        def on_sample(snapshot, identity):
            samples.append((snapshot, identity)); worker._stop.set()
        worker = RemoteHost(HOST, on_sample, lambda *args: statuses.append(args), popen=popen)
        worker.start();worker._thread.join(timeout=2)
        self.assertFalse(worker._thread.is_alive())
        self.assertEqual(samples, [(SNAPSHOT, "workstation")])
        self.assertEqual(worker.state()["snapshot"], SNAPSHOT)
        self.assertEqual(worker.state()["status"], "online")
        self.assertNotIn("shell", calls[0][1])
        self.assertEqual(calls[0][1]["stdin"], subprocess.DEVNULL)
        worker.stop()

    def test_ssh_failure_reports_offline_with_actionable_error(self):
        statuses = []
        worker = None
        def on_status(*args):
            statuses.append(args);worker._stop.set()
        worker = RemoteHost(HOST, lambda *args: None, on_status,
                            popen=lambda *args, **kwargs: FakeProcess("", "Permission denied (publickey).\n"))
        worker.start();worker._thread.join(timeout=2)
        self.assertEqual(worker.state()["status"], "offline")
        self.assertIn("Permission denied", worker.state()["error"])
        self.assertFalse(statuses[0][1])
        self.assertIsNone(worker.state()["snapshot"])

    def test_stale_agent_is_offline_instead_of_showing_old_sample_as_live(self):
        statuses = []
        worker = RemoteHost(HOST, lambda *args: None, lambda *args: statuses.append(args))
        process = FakeProcess();process.returncode = None
        worker._process = process
        worker._last_seen = time.time() - 30
        worker._last_sample_monotonic = time.monotonic() - 30
        worker._status = "online"
        worker.check_stale()
        self.assertEqual(worker.state()["status"], "offline")
        self.assertTrue(process.terminated)
        self.assertFalse(statuses[0][1])
        self.assertIsNotNone(worker.state()["last_seen"])

    def test_reconnecting_preserves_last_seen_and_allows_new_stream_to_start(self):
        worker = RemoteHost(HOST, lambda *args: None, lambda *args: None)
        process = FakeProcess(); process.returncode = None
        worker._process = process
        worker._last_seen = time.time() - 300
        worker._status = "offline"
        worker._connection_started = time.monotonic()
        worker._last_sample_monotonic = None
        worker.check_stale()
        self.assertFalse(process.terminated)
        self.assertIsNotNone(worker.state()["last_seen"])

    def test_reconfiguring_same_host_keeps_stream_and_removal_stops_it(self):
        class Worker:
            def __init__(self, host, *args): self.host = host;self.started=False;self.stopped=False
            def start(self): self.started=True
            def stop(self): self.stopped=True
        with patch("sysmon.fleet.RemoteHost", Worker):
            fleet=Fleet(lambda *args: None, lambda *args: None)
            fleet.configure([HOST]); first=fleet._hosts[HOST["id"]]
            fleet.configure([HOST]);self.assertIs(fleet._hosts[HOST["id"]],first)
            fleet.configure([]);self.assertTrue(first.stopped)
            fleet.close()


if __name__ == "__main__":
    unittest.main()
