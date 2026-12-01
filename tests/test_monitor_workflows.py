"""Regression coverage for the monitoring and diagnostic workflows."""

import asyncio
from copy import deepcopy
from pathlib import Path
import os
import subprocess
import sys
import tempfile
import time
import unittest
from unittest.mock import patch

import psutil
from textual.widgets import Button, Checkbox, DataTable, Input, Select, Static

from scripts.capture_demo import DemoApp, demo_snapshot
from sysmon.app import SystemMonitorApp
from sysmon.history import HistoryStore, MonitoringSession
from sysmon.screens import AlertsScreen, ConfirmProcessScreen, HistoryScreen, ProcessScreen, SettingsScreen, ToolsScreen
from sysmon.settings import DEFAULT_SETTINGS, load_settings, save_settings


class MonitorWorkflowTests(unittest.IsolatedAsyncioTestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory(prefix="vital-workflows-")
        self.addCleanup(self.directory.cleanup)
        self.environment = patch.dict(os.environ, {"XDG_CONFIG_HOME": self.directory.name,
                                                   "XDG_DATA_HOME": self.directory.name})
        self.environment.start()
        self.addCleanup(self.environment.stop)
        self.settings = deepcopy(DEFAULT_SETTINGS)
        self.settings["history_path"] = str(Path(self.directory.name) / "history.sqlite3")

    def app(self, **kwargs):
        return DemoApp(settings=self.settings, language="en", **kwargs)

    async def click(self, pilot, selector):
        # New modal screens need a completed layout before mouse coordinates exist.
        await pilot.pause()
        await pilot.click(selector)

    async def test_tools_settings_apply_and_persist_without_changing_core_filter(self):
        app = self.app()
        async with app.run_test(size=(120, 40)) as pilot:
            app.accept_snapshot(demo_snapshot())
            await self.click(pilot, "#tools-menu")
            self.assertIsInstance(app.screen, ToolsScreen)
            await self.click(pilot, "#tool-settings")
            await pilot.pause()
            self.assertIsInstance(app.screen, SettingsScreen)
            app.screen.query_one("#setting-interval", Input).value = "2"
            app.screen.query_one("#setting-history-enabled", Checkbox).value = False
            app.screen.query_one("#setting-alert-duration", Input).value = "15"
            await self.click(pilot, "#settings-save")
            await pilot.pause()
            self.assertNotIsInstance(app.screen, SettingsScreen)
            self.assertEqual(app.interval, 2)
            self.assertFalse(app.settings["history_enabled"])
            self.assertFalse(app.busy_only)
            saved = load_settings()
            self.assertEqual(saved["interval"], 2)
            self.assertEqual(saved["alert_duration"], 15)
            self.assertFalse(saved["history_enabled"])

    async def test_invalid_settings_stays_open_and_does_not_write(self):
        app = self.app()
        async with app.run_test(size=(80, 32)) as pilot:
            app.accept_snapshot(demo_snapshot())
            await pilot.press("s")
            app.screen.query_one("#setting-interval", Input).value = "0"
            await self.click(pilot, "#settings-save")
            self.assertIsInstance(app.screen, SettingsScreen)
            self.assertIn("interval", str(app.screen.query_one("#settings-error", Static).content))
            self.assertEqual(app.interval, 1)
            self.assertFalse((Path(self.directory.name) / "vital" / "config.json").exists())
            await pilot.press("escape")
            self.assertNotIsInstance(app.screen, SettingsScreen)

    async def test_history_peak_attribution_and_event_acknowledgement_survive_reopen(self):
        now = time.time()
        high = demo_snapshot()
        high["timestamp"] = now - 10
        high["cpu"]["percent"] = 99
        high["processes"][0]["command"] = "python expensive-training.py"
        high["processes"][0]["cpu"] = 100
        settings = {**self.settings, "alert_duration": 0, "history_interval": .2}
        session = MonitoringSession(settings, path=self.settings["history_path"])
        events = session.ingest(high)
        self.assertTrue(events)
        event_id = next(event["id"] for event in events if event["rule"] == "cpu")
        app = self.app()
        try:
            async with app.run_test(size=(120, 40)) as pilot:
                app.accept_snapshot(high)
                await pilot.press("h")
                self.assertIsInstance(app.screen, HistoryScreen)
                self.assertEqual(app.screen.query_one("#history-table", DataTable).row_count, 1)
                self.assertIn("expensive-training.py", str(app.screen.query_one("#history-detail", Static).content))
                await pilot.press("escape", "a")
                self.assertIsInstance(app.screen, AlertsScreen)
                table = app.screen.query_one("#alert-table", DataTable)
                key = str(event_id)
                table.move_cursor(row=list(table.rows).index(next(row for row in table.rows if row.value == key)))
                await pilot.pause()
                await self.click(pilot, "#alert-ack")
                self.assertTrue(next(row for row in session.store.events() if row["id"] == event_id)["acknowledged"])
                await pilot.press("escape", "a")
                self.assertIn("Read", " ".join(str(x) for x in app.screen.query_one("#alert-table", DataTable).get_row(key)))
                await pilot.press("escape")
        finally:
            session.close()

    async def test_paused_display_keeps_recording_and_external_stop_takes_effect(self):
        settings = {**self.settings, "interval": .2, "history_interval": .2, "language": "en"}
        save_settings(settings)
        app = SystemMonitorApp(settings=settings, interval=.2, language="en")

        async def until(predicate):
            for _ in range(50):
                if predicate():
                    return
                await asyncio.sleep(.1)
            self.fail("Live collection did not reach the expected state")

        async with app.run_test(size=(100, 34)) as pilot:
            try:
                await until(lambda: app.latest is not None)
                app.action_pause()
                frozen_timestamp = app.snapshot["timestamp"]
                await until(lambda: app.latest["timestamp"] > frozen_timestamp + .3)
                self.assertEqual(app.snapshot["timestamp"], frozen_timestamp)
                with HistoryStore(self.settings["history_path"]) as store:
                    self.assertGreater(store.hosts()[0]["last_seen"], frozen_timestamp)
                    save_settings({"history_enabled": False})
                    await until(lambda: not app.settings["history_enabled"])
                    count = store.hosts()[0]["sample_count"]
                    await asyncio.sleep(.6)
                    self.assertEqual(store.hosts()[0]["sample_count"], count)
                app.action_pause()
                self.assertGreater(app.snapshot["timestamp"], frozen_timestamp)
            finally:
                app.stop_sampling.set()
                await app.workers.wait_for_complete()

    async def test_ram_and_gpu_history_attribute_the_selected_resource(self):
        data = demo_snapshot()
        data["timestamp"] = time.time() - 2
        base = data["processes"][0]
        data["processes"] = [dict(base, pid=70000 + i, cpu=200 - i, memory=1024**2,
                                  command=f"cpu-worker-{i}") for i in range(12)]
        data["processes"].append(dict(base, pid=71000, cpu=0, memory=80 * 1024**3,
                                      command="memory-culprit", name="memory-worker"))
        gpu = data["gpus"][0]
        gpu["processes"] = [dict(gpu["processes"][0], pid=71000, memory=4 * 1024**3,
                                  command="gpu-culprit", name="gpu-worker")]
        with HistoryStore(self.settings["history_path"]) as store:
            store.record(data)
        app = self.app()
        async with app.run_test(size=(120, 40)) as pilot:
            app.accept_snapshot(data)
            await pilot.press("h")
            screen = app.screen
            screen.query_one("#history-metric", Select).value = "memory"
            await pilot.pause()
            self.assertIn("memory-culprit", str(screen.query_one("#history-detail", Static).content))
            screen.query_one("#history-metric", Select).value = "gpu_memory"
            await pilot.pause()
            detail = str(screen.query_one("#history-detail", Static).content)
            self.assertIn("gpu-culprit", detail)
            self.assertIn("VRAM", detail)
            self.assertIn("4.0 GiB", detail)
            await pilot.press("escape")

    async def test_disabled_threshold_can_be_edited_and_saved_in_tui(self):
        self.settings["thresholds"]["cpu"] = None
        save_settings({"thresholds": {"cpu": None}})
        app = self.app()
        async with app.run_test(size=(100, 36)) as pilot:
            app.accept_snapshot(demo_snapshot())
            await pilot.press("s")
            self.assertEqual(app.screen.query_one("#threshold-cpu", Input).value, "")
            await self.click(pilot, "#settings-save")
            self.assertNotIsInstance(app.screen, SettingsScreen)
            self.assertIsNone(load_settings()["thresholds"]["cpu"])

    async def test_open_settings_preserves_other_entry_changes(self):
        save_settings(self.settings)
        app = self.app()
        async with app.run_test(size=(100, 36)) as pilot:
            app.accept_snapshot(demo_snapshot())
            await pilot.press("s")
            screen = app.screen
            self.assertTrue(screen.query_one("#setting-history-enabled", Checkbox).value)
            save_settings({"history_enabled": False, "thresholds": {"gpu_memory": None},
                           "language": "zh-TW"})
            screen.query_one("#setting-interval", Input).value = "2"
            screen.query_one("#threshold-cpu", Input).value = "93"
            await self.click(pilot, "#settings-save")
            saved = load_settings()
            self.assertFalse(saved["history_enabled"])
            self.assertIsNone(saved["thresholds"]["gpu_memory"])
            self.assertEqual(saved["language"], "zh-TW")
            self.assertEqual(saved["interval"], 2)
            self.assertEqual(saved["thresholds"]["cpu"], 93)
            self.assertFalse(app.settings["history_enabled"])

    async def test_phone_tools_history_and_settings_have_visible_actions(self):
        app = self.app()
        async with app.run_test(size=(40, 24)) as pilot:
            app.accept_snapshot(demo_snapshot())
            await self.click(pilot, "#tools-menu")
            self.assertIsInstance(app.screen, ToolsScreen)
            await pilot.press("escape", "s")
            self.assertIsInstance(app.screen, SettingsScreen)
            button = app.screen.query_one("#settings-save", Button)
            self.assertGreater(button.region.height, 0)
            self.assertLessEqual(button.region.bottom, app.size.height)
            await pilot.press("escape", "h")
            self.assertIsInstance(app.screen, HistoryScreen)
            self.assertIn("No history", str(app.screen.query_one("#history-summary", Static).content))
            point = demo_snapshot()
            point["timestamp"] = time.time() - 1
            point["processes"][0]["command"] = "python phone-culprit.py"
            app.screen.store.record(point)
            app.screen.refresh_history()
            await pilot.pause()
            table = app.screen.query_one("#history-table", DataTable)
            detail = app.screen.query_one("#history-detail-scroll")
            self.assertEqual(len(table.columns), 2)
            self.assertFalse(app.screen.query_one("#history-chart").display)
            self.assertGreaterEqual(detail.region.height, 5)
            self.assertLessEqual(detail.region.bottom, app.size.height - 1)
            self.assertIn("phone-culprit.py", str(app.screen.query_one("#history-detail", Static).content))
            app.screen.query_one("#history-metric", Select).value = "memory"
            await pilot.pause()
            self.assertIn("RAM %", [str(column.label) for column in table.columns.values()])
            await pilot.resize_terminal(120, 40)
            await pilot.pause()
            self.assertEqual(len(table.columns), 6)
            self.assertTrue(app.screen.query_one("#history-chart").display)
            await pilot.press("escape")

    async def test_tree_search_keeps_parent_and_real_process_actions_use_selected_identity(self):
        child = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(60)"])
        self.addCleanup(lambda: child.poll() is None and child.kill())
        process = psutil.Process(child.pid)
        data = demo_snapshot()
        parent = dict(data["processes"][0], pid=9999990, ppid=0, name="launcher", command="launcher",
                      create_time=process.create_time() - 1)
        target = dict(parent, pid=child.pid, ppid=parent["pid"], name="python", command="python child-probe",
                      create_time=process.create_time(), cpu=0, memory=1024)
        data["processes"] = [parent, target]
        app = self.app()
        async with app.run_test(size=(120, 40)) as pilot:
            app.accept_snapshot(data)
            await pilot.press("t")
            self.assertTrue(app.tree_mode)
            app.query_one("#search", Input).value = "child-probe"
            await pilot.pause()
            table = app.query_one("#process-table", DataTable)
            self.assertEqual(table.row_count, 2)
            table.move_cursor(row=1)
            table.focus()
            await pilot.press("d")
            await app.workers.wait_for_complete()
            self.assertIsInstance(app.screen, ProcessScreen)
            self.assertEqual(app.screen.process["pid"], child.pid)
            self.assertIsNotNone(app.screen.details)
            await self.click(pilot, "#process-op-suspend")
            await pilot.pause()
            self.assertIsInstance(app.screen, ConfirmProcessScreen)
            await pilot.press("escape")
            self.assertNotEqual(process.status(), psutil.STATUS_STOPPED)
            await self.click(pilot, "#process-op-suspend")
            await pilot.pause()
            await self.click(pilot, "#process-confirm")
            await app.workers.wait_for_complete()
            self.assertEqual(process.status(), psutil.STATUS_STOPPED)
            await self.click(pilot, "#process-op-resume")
            await pilot.pause()
            await self.click(pilot, "#process-confirm")
            await app.workers.wait_for_complete()
            self.assertNotEqual(process.status(), psutil.STATUS_STOPPED)
            await self.click(pilot, "#process-op-terminate")
            await pilot.pause()
            await self.click(pilot, "#process-confirm")
            self.assertNotIsInstance(app.screen, ProcessScreen)
        child.wait(timeout=5)
