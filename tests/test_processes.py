"""Regression coverage for process diagnosis and control."""

from contextlib import nullcontext
from collections import namedtuple
import json
import os
import subprocess
import sys
import tempfile
import time
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, patch

import psutil

from sysmon.processes import (
    ProcessError, absolute_script_path, control_process, inspect_process, process_location, process_tree,
)


class ProcessTreeTests(unittest.TestCase):
    def rows(self):
        return [
            {"pid": 10, "ppid": 1, "name": "trainer", "cpu": 1.0, "memory": 100, "create_time": 1},
            {"pid": 11, "ppid": 10, "name": "loader", "cpu": 50.0, "memory": 200, "create_time": 2},
            {"pid": 12, "ppid": 11, "name": "worker", "cpu": 10.0, "memory": 300, "create_time": 3},
            {"pid": 20, "ppid": 1, "name": "editor", "cpu": 20.0, "memory": 50, "create_time": 1},
            {"pid": 13, "ppid": 10, "name": "unknown", "cpu": None, "memory": None, "create_time": 2},
        ]

    def test_subtree_totals_sort_families_and_keep_inputs_unchanged(self):
        rows = self.rows()
        tree = process_tree(rows)
        self.assertEqual([row["pid"] for row in tree], [10, 11, 12, 13, 20])
        self.assertEqual([row["depth"] for row in tree], [0, 1, 2, 1, 0])
        self.assertEqual(tree[0]["subtree_cpu"], 61)
        self.assertEqual(tree[0]["subtree_memory"], 600)
        self.assertEqual(tree[0]["descendants"], 3)
        self.assertIsNone(tree[3]["subtree_memory"])
        self.assertNotIn("depth", rows[0])
        self.assertIn("worker", tree[2]["tree_name"])

    def test_search_keeps_ancestor_path_without_unmatched_siblings(self):
        tree = process_tree(self.rows(), query="worker")
        self.assertEqual([row["pid"] for row in tree], [10, 11, 12])
        self.assertEqual(tree[0]["subtree_cpu"], 61)
        self.assertEqual(process_tree(self.rows(), query="absent"), [])

    def test_reused_parent_and_cycles_are_detached(self):
        rows = self.rows()
        rows[0]["create_time"] = 100
        tree = process_tree(rows)
        worker = next(row for row in tree if row["pid"] == 11)
        self.assertEqual(worker["depth"], 0)
        tree = process_tree([
            {"pid": 1, "ppid": 2, "name": "a"},
            {"pid": 2, "ppid": 3, "name": "b"},
            {"pid": 3, "ppid": 1, "name": "c"},
        ])
        self.assertEqual(len(tree), 3)
        self.assertEqual(len({row["pid"] for row in tree}), 3)

    def test_deep_tree_does_not_depend_on_recursion_limit(self):
        rows = [{"pid": pid, "ppid": pid - 1, "cpu": 1, "memory": 1} for pid in range(2, 1502)]
        tree = process_tree(rows)
        self.assertEqual(tree[0]["descendants"], 1499)
        self.assertEqual(tree[-1]["depth"], 1499)


class ProcessLocationTests(unittest.TestCase):
    def test_python_script_options_and_module_or_inline_code(self):
        cwd = os.path.abspath("project")
        relative = os.path.join("research", "train data.py")
        expected = os.path.join(cwd, relative)
        for flags in ([], ["-B"], ["-W", "ignore"], ["-X", "dev"], ["-I", "-B"], ["--"]):
            with self.subTest(flags=flags):
                self.assertEqual(absolute_script_path(cwd, [sys.executable, *flags, relative, "--data", "input"]), expected)
        for argv in ([sys.executable, "-m", "module"], [sys.executable, "-c", "x = 1"],
                     [sys.executable, "-Bc", "x = 1"], [sys.executable, "-", "input"]):
            self.assertIsNone(absolute_script_path(cwd, argv))
        self.assertEqual(absolute_script_path(None, [sys.executable, expected]), expected)
        self.assertIsNone(absolute_script_path(None, [sys.executable, relative]))
        self.assertEqual(absolute_script_path(cwd, ["bash", "train.sh"]), os.path.join(cwd, "train.sh"))
        self.assertIsNone(absolute_script_path(cwd, ["bash", "-c", "echo hi"]))

    def test_live_relative_script_and_working_directory(self):
        with tempfile.TemporaryDirectory(prefix="vital-location-") as directory:
            relative = os.path.join("research", "train data.py")
            script = os.path.join(directory, relative)
            os.makedirs(os.path.dirname(script))
            with open(script, "w", encoding="utf-8") as output:
                output.write("import time; time.sleep(30)")
            with subprocess.Popen([sys.executable, "-B", relative], cwd=directory) as child:
                try:
                    process = psutil.Process(child.pid)
                    created = process.create_time()
                    cwd, absolute = process_location(child.pid, created)
                    self.assertEqual(os.path.normcase(cwd), os.path.normcase(directory))
                    self.assertEqual(os.path.normcase(absolute), os.path.normcase(script))
                    self.assertEqual(process_location(child.pid, created - 10), (None, None))
                    details = inspect_process(child.pid, created)
                    self.assertEqual(os.path.normcase(details["script_path"]), os.path.normcase(script))
                finally:
                    child.terminate()

    def test_inaccessible_cwd_preserves_absolute_script(self):
        script = os.path.abspath("train.py")
        process = Mock()
        process.oneshot.return_value = nullcontext()
        process.cwd.side_effect = psutil.AccessDenied(123)
        process.cmdline.return_value = [sys.executable, script]
        process.is_running.return_value = True
        with patch("sysmon.processes.psutil.Process", return_value=process):
            self.assertEqual(process_location(123), (None, script))
            process.cmdline.side_effect = psutil.AccessDenied(123)
            self.assertEqual(process_location(123), (None, None))


class ProcessControlTests(unittest.TestCase):
    def fake_process(self):
        return Mock(create_time=Mock(return_value=12.0), is_running=Mock(return_value=True))

    def test_reused_pid_never_receives_action(self):
        process = self.fake_process()
        with patch("sysmon.processes.psutil.Process", return_value=process):
            with self.assertRaises(ProcessError) as caught:
                control_process(43210, 11, "kill")
            self.assertEqual(caught.exception.kind, "reused")
            process.kill.assert_not_called()

    def test_protected_and_invalid_actions_do_not_lookup_a_process(self):
        with patch("sysmon.processes.psutil.Process") as lookup:
            for pid in (1, os.getpid()):
                with self.assertRaises(ProcessError) as caught:
                    control_process(pid, 1, "kill")
                self.assertEqual(caught.exception.kind, "protected")
            with self.assertRaises(ProcessError):
                control_process(43210, 12, "priority", priority="realtime")
            lookup.assert_not_called()

    def test_permission_and_exit_errors_remain_actionable(self):
        process = self.fake_process()
        with patch("sysmon.processes.psutil.Process", return_value=process):
            process.suspend.side_effect = psutil.AccessDenied(43210)
            with self.assertRaises(ProcessError) as caught:
                control_process(43210, 12, "suspend")
            self.assertEqual(caught.exception.kind, "denied")
            process.suspend.side_effect = psutil.NoSuchProcess(43210)
            with self.assertRaises(ProcessError) as caught:
                control_process(43210, 12, "suspend")
            self.assertEqual(caught.exception.kind, "gone")

    def test_windows_priority_maps_to_native_classes(self):
        process = self.fake_process()
        with patch("sysmon.processes.psutil.Process", return_value=process), \
                patch("sysmon.processes.psutil.WINDOWS", True), \
                patch("sysmon.processes.psutil.BELOW_NORMAL_PRIORITY_CLASS", 16384, create=True), \
                patch("sysmon.processes.psutil.NORMAL_PRIORITY_CLASS", 32, create=True), \
                patch("sysmon.processes.psutil.HIGH_PRIORITY_CLASS", 128, create=True):
            for name, value in (("low", 16384), ("normal", 32), ("high", 128)):
                result = control_process(43210, 12, "priority", priority=name)
                process.nice.assert_called_with(value)
                self.assertEqual(result["status"], "applied")

    def test_live_child_diagnose_suspend_resume_priority_and_terminate(self):
        with tempfile.TemporaryDirectory(prefix="vital-process-") as directory:
            path = os.path.join(directory, "opened.txt")
            code = (
                "import socket,sys,time; "
                "f=open(sys.argv[1],'w'); f.write('ready'); f.flush(); "
                "s=socket.socket(); s.bind(('127.0.0.1',0)); s.listen(); "
                "print('ready',flush=True); time.sleep(120)"
            )
            child = subprocess.Popen([sys._base_executable, "-u", "-c", code, path], stdout=subprocess.PIPE, text=True)
            try:
                self.assertEqual(child.stdout.readline().strip(), "ready")
                process = psutil.Process(child.pid)
                created = process.create_time()
                snapshot = {"processes": [{"pid": child.pid, "create_time": created, "cpu": 12.5}],
                            "gpus": [{"index": 0, "name": "GPU", "processes": [
                                {"pid": child.pid, "memory": 2048, "gpu_utilization": 20, "type": "C"}]}]}
                row = inspect_process(child.pid, created, snapshot)
                self.assertEqual(row["ppid"], os.getpid())
                self.assertEqual(row["parent"]["pid"], os.getpid())
                self.assertGreater(row["memory"], 0)
                self.assertGreaterEqual(row["elapsed"], 0)
                self.assertIn(path, [entry["path"] for entry in row["files"]])
                self.assertGreaterEqual(row["thread_count"], 1)
                self.assertGreaterEqual(len(row["threads"]), 1)
                self.assertEqual(row["cpu"], 12.5)
                self.assertEqual(row["gpu"][0]["memory"], 2048)
                self.assertTrue(row["can_control"])
                json.dumps(row, allow_nan=False)
                control_process(child.pid, created, "suspend")
                deadline = time.monotonic() + 2
                while process.status() != psutil.STATUS_STOPPED and time.monotonic() < deadline:
                    time.sleep(.02)
                self.assertEqual(process.status(), psutil.STATUS_STOPPED)
                control_process(child.pid, created, "resume")
                deadline = time.monotonic() + 2
                while process.status() == psutil.STATUS_STOPPED and time.monotonic() < deadline:
                    time.sleep(.02)
                self.assertNotEqual(process.status(), psutil.STATUS_STOPPED)
                control_process(child.pid, created, "priority", priority="low")
                self.assertEqual(process.nice(), psutil.BELOW_NORMAL_PRIORITY_CLASS if psutil.WINDOWS else 10)
                control_process(child.pid, created, "terminate")
                child.wait(timeout=5)
            finally:
                if child.poll() is None:
                    child.kill()
                    child.wait(timeout=5)
                child.stdout.close()

    def test_force_kill_exits_a_real_child(self):
        child = subprocess.Popen([sys._base_executable, "-c", "import time; time.sleep(120)"])
        try:
            created = psutil.Process(child.pid).create_time()
            result = control_process(child.pid, created, "kill")
            self.assertEqual(result["status"], "sent")
            child.wait(timeout=5)
            self.assertIsNotNone(child.returncode)
        finally:
            if child.poll() is None:
                child.kill()
                child.wait(timeout=5)

    def test_diagnostics_preserve_available_fields_when_access_is_denied(self):
        process = self.fake_process()
        process.oneshot.return_value = nullcontext()
        for field, value in {
            "name": "worker", "status": "sleeping", "username": "owner", "ppid": 1,
            "exe": "/bin/worker", "cwd": "/", "cmdline": ["worker"], "num_threads": 1,
            "nice": 0, "parent": None, "threads": [], "net_connections": [],
        }.items():
            getattr(process, field).return_value = value
        process.memory_info.return_value = SimpleNamespace(rss=32, vms=64)
        process.cpu_times.return_value = SimpleNamespace(user=2, system=3)
        process.io_counters.return_value = namedtuple("IO", "read_bytes write_bytes")(10, 20)
        process.open_files.side_effect = psutil.AccessDenied(43210)
        with patch("sysmon.processes.psutil.Process", return_value=process):
            row = inspect_process(43210, 12)
        self.assertEqual(row["memory"], 32)
        self.assertEqual(row["cpu_seconds"], 5)
        self.assertEqual(row["files"], [])
        self.assertEqual(row["errors"][0]["field"], "files")
        self.assertEqual(row["errors"][0]["kind"], "denied")

    def test_windows_diagnostics_keep_wddm_unknowns_and_permission_gaps(self):
        process = self.fake_process()
        process.oneshot.return_value = nullcontext()
        for field, value in {
            "name": "python.exe", "status": "stopped", "username": "workstation\\owner", "ppid": 101,
            "exe": "C:\\Python312\\python.exe", "cwd": "D:\\training",
            "cmdline": ["python.exe", "訓練.py"], "num_threads": 8, "nice": 16384,
            "threads": [], "net_connections": [],
        }.items():
            getattr(process, field).return_value = value
        parent = Mock(pid=101)
        parent.name.side_effect = psutil.AccessDenied(101)
        process.parent.return_value = parent
        process.memory_info.return_value = SimpleNamespace(rss=2048, vms=4096)
        process.cpu_times.return_value = SimpleNamespace(user=2, system=3)
        process.io_counters.return_value = namedtuple(
            "WindowsIO", "read_count write_count read_bytes write_bytes other_count other_bytes",
        )(1, 2, 100, 200, 3, 300)
        process.open_files.side_effect = psutil.AccessDenied(43210)
        snapshot = {"processes": [{"pid": 43210, "create_time": 12, "cpu": 4}],
                    "gpus": [{"index": 0, "name": "RTX 4090", "processes": [
                        {"pid": 43210, "memory": None, "gpu_utilization": None, "type": "C"}]}]}
        with patch("sysmon.processes.psutil.Process", return_value=process), \
                patch("sysmon.processes.psutil.WINDOWS", True):
            row = inspect_process(43210, 12, snapshot)
        self.assertEqual(row["priority_name"], "low")
        self.assertEqual(row["parent"], {"pid": 101, "name": None})
        self.assertEqual(row["io"]["other_bytes"], 300)
        self.assertIsNone(row["gpu"][0]["memory"])
        self.assertIsNone(row["gpu"][0]["utilization"])
        self.assertEqual({entry["field"] for entry in row["errors"]}, {"parent", "files"})
        self.assertEqual(row["command"], ["python.exe", "訓練.py"])
        json.dumps(row, allow_nan=False)

    def test_gpu_snapshot_for_reused_pid_is_not_attributed_to_new_process(self):
        process = self.fake_process()
        process.oneshot.return_value = nullcontext()
        for field, value in {
            "name": "worker", "status": "sleeping", "username": "owner", "ppid": 1,
            "exe": "/bin/worker", "cwd": "/", "cmdline": ["worker"], "num_threads": 1,
            "nice": 0, "parent": None, "threads": [], "net_connections": [], "open_files": [],
            "memory_info": None, "cpu_times": None, "io_counters": None,
        }.items():
            getattr(process, field).return_value = value
        snapshot = {"processes": [{"pid": 43210, "create_time": 11, "cpu": 100}],
                    "gpus": [{"index": 0, "name": "GPU", "processes": [{"pid": 43210, "memory": 4096}]}]}
        with patch("sysmon.processes.psutil.Process", return_value=process):
            row = inspect_process(43210, 12, snapshot)
        self.assertEqual(row["gpu"], [])
        self.assertIsNone(row["cpu"])
