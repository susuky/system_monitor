"""Swap diagnostics tests. All clear operations are mocked."""
from pathlib import Path
import subprocess
import tempfile
from threading import Event
from types import SimpleNamespace
import unittest
from unittest.mock import patch, PropertyMock

from textual.widgets import DataTable, Static
from scripts.capture_demo import DemoApp, demo_snapshot
from sysmon import swap
from sysmon.app import CommandScreen
from sysmon.collector import Collector
from sysmon.screens import ConfirmSwapScreen, SwapScreen
try:
    from tests.test_app import right_click
except ImportError:
    from test_app import right_click

GiB = 2**30

class SwapTests(unittest.TestCase):
    def test_proc_swaps_paths_and_units(self):
        with tempfile.TemporaryDirectory() as directory:
            source = Path(directory) / "swaps"
            source.write_text("Filename Type Size Used Priority\n\n/swap\\040file file 1048576 524288 -2\n   \n/dev/zram0 partition 2048 1024 100\n")
            rows = swap.linux_swap_devices(source)
            self.assertEqual(rows, [
                {"name": "/swap file", "type": "file", "total": GiB, "used": GiB//2, "priority": -2},
                {"name": "/dev/zram0", "type": "partition", "total": 2**21, "used": 2**20, "priority": 100},
            ])

    def test_clear_swap_invokes_resolved_script_path_under_isolated_mode(self):
        class FakeChild:
            stdout = ["Clearing swap...\n"]
            def __enter__(self): return self
            def __exit__(self, *args): return False
            def wait(self): return 0
        with patch.object(swap.psutil, "WINDOWS", False), \
             patch.object(swap.os, "geteuid", return_value=1000, create=True), \
             patch.object(swap.subprocess, "Popen", return_value=FakeChild()) as popen:
            swap.clear_swap()
        argv = popen.call_args.args[0]
        self.assertEqual(argv[:5], ["sudo", "-n", "--", swap.sys.executable, "-I"])
        self.assertEqual(argv[5], str(Path(swap.__file__).resolve()))
        self.assertEqual(argv[6:], ["--clear"])

    def test_clear_restores_devices_and_priorities(self):
        devices = [{"name": "/a", "used": GiB, "priority": -2},
                   {"name": "/b", "used": GiB, "priority": 10}]
        with patch.object(swap.psutil, "WINDOWS", False), patch.object(swap.os, "geteuid", return_value=0, create=True), \
             patch.object(swap, "linux_swap_devices", return_value=devices), \
             patch.object(swap.psutil, "virtual_memory", return_value=SimpleNamespace(available=10*GiB,total=16*GiB)), \
             patch.object(swap.subprocess, "run") as run:
            swap.clear_swap()
            self.assertEqual([args.args[0] for args in run.call_args_list], [
                ["swapoff", "--", "/a"], ["swapoff", "--", "/b"],
                ["swapon", "--", "/a"], ["swapon", "-p", "10", "--", "/b"],
            ])
            run.reset_mock()
            run.side_effect = [None, subprocess.CalledProcessError(1, "swapoff"), None]
            with self.assertRaises(subprocess.CalledProcessError):
                swap.clear_swap()
            self.assertEqual([args.args[0] for args in run.call_args_list], [
                ["swapoff", "--", "/a"], ["swapoff", "--", "/b"], ["swapon", "--", "/a"],
            ])

    def test_insufficient_memory_blocks_clear(self):
        with patch.object(swap.psutil, "WINDOWS", False), patch.object(swap.os, "geteuid", return_value=0, create=True), \
             patch.object(swap, "linux_swap_devices", return_value=[{"name": "/a", "used": 4*GiB, "priority": -1}]), \
             patch.object(swap.psutil, "virtual_memory", return_value=SimpleNamespace(available=2*GiB,total=16*GiB)), \
             patch.object(swap.subprocess, "run") as run:
            with self.assertRaises(OSError):
                swap.clear_swap()
            run.assert_not_called()

    def test_rates_use_elapsed_time_and_page_size(self):
        collector = Collector.__new__(Collector)
        collector._memory_speeds = ()
        collector._previous_swap = None
        memory = SimpleNamespace(total=16*GiB,available=8*GiB,free=GiB,percent=50)
        first = SimpleNamespace(total=GiB,used=GiB//2,free=GiB//2,percent=50,sin=4096,sout=8192)
        second = SimpleNamespace(**{**vars(first), "sin": 8192, "sout": 16384})
        with patch("sysmon.collector.psutil.WINDOWS", False), \
             patch("sysmon.collector.psutil.virtual_memory", return_value=memory), \
             patch("sysmon.collector.psutil.swap_memory", side_effect=[first, second]), \
             patch("sysmon.collector.os.sysconf", return_value=65536, create=True), \
             patch("sysmon.collector.time.monotonic", side_effect=[1,3]):
            self.assertIsNone(collector._memory()["swap"]["in_rate"])
            rates = collector._memory()["swap"]
            self.assertEqual(rates["in_rate"], 32768)
            self.assertEqual(rates["out_rate"], 65536)

class SwapScreenTests(unittest.IsolatedAsyncioTestCase):
    def snapshot(self):
        data = demo_snapshot()
        data["memory"]["swap"].update(in_rate=0,out_rate=1024)
        data["processes"][0].update(swap=GiB,private_commit=2*GiB)
        data["processes"][1].update(swap=2*GiB,private_commit=GiB)
        return data

    async def test_summary_click_live_rank_and_back(self):
        app = DemoApp(language="en")
        devices = [{"name": "/swap", "type": "file", "total": 8*GiB, "used": GiB, "priority": -2}]
        with patch("sysmon.screens.swap_ops.linux_swap_devices",return_value=devices), \
             patch("sysmon.screens.swap_ops.swap_devices",return_value=devices):
            async with app.run_test(size=(180,44)) as pilot:
                app.accept_snapshot(self.snapshot())
                await pilot.pause()
                widget = app.query_one("#summary-memory")
                await pilot.click(widget,offset=(3,4))
                await pilot.pause()
                self.assertIsInstance(app.screen,SwapScreen)
                screen = app.screen
                table = screen.query_one("#swap-processes",DataTable)
                self.assertEqual(str(table.get_row_at(0)[1]), "2.0 GiB")
                self.assertIn("Available RAM",screen.query_one("#swap-summary",Static).content.plain)
                self.assertIn("1.0 KiB/s",screen.query_one("#swap-summary",Static).content.plain)
                await pilot.click(table, offset=(3,table.header_height))
                self.assertIsInstance(app.screen,CommandScreen)
                await pilot.press("escape")
                self.assertIs(app.screen,screen)
                await right_click(pilot,table,(3,table.header_height))
                self.assertNotIsInstance(app.screen,SwapScreen)
                self.assertTrue(app.is_running)
                await pilot.press("v")
                self.assertIsInstance(app.screen,SwapScreen)
                await pilot.press("escape")

    async def test_repeated_mouse_navigation(self):
        app = DemoApp(language="en")
        with patch("sysmon.screens.swap_ops.linux_swap_devices", return_value=[]), patch("sysmon.screens.swap_ops.swap_devices", return_value=[]):
            async with app.run_test(size=(180,44)) as pilot:
                app.accept_snapshot(self.snapshot())
                await pilot.pause()
                driver = app._driver
                with patch.object(type(driver), "is_headless", new_callable=PropertyMock, return_value=False), patch.object(driver, "write") as write:
                    for _ in range(20):
                        await pilot.click(app.query_one("#summary-memory"), offset=(3,4))
                        await pilot.pause()
                        self.assertIsInstance(app.screen, SwapScreen)
                        table = app.screen.query_one("#swap-processes", DataTable)
                        await pilot.click(table, offset=(3,table.header_height))
                        await pilot.pause()
                        self.assertIsInstance(app.screen, CommandScreen)
                        await right_click(pilot, app.screen.query_one("#command-dialog"), (0,1))
                        self.assertIsInstance(app.screen, SwapScreen)
                        await right_click(pilot, app.screen.query_one("#swap-processes", DataTable), (3,1))
                        self.assertNotIsInstance(app.screen, SwapScreen)
                        self.assertTrue(app.is_running)
                    self.assertFalse(any("1002" in str(c) or "1003" in str(c) for c in write.call_args_list))

    async def test_clear_only_after_confirmation(self):
        app = DemoApp(language="en")
        with patch("sysmon.screens.swap_ops.linux_swap_devices",return_value=[]), \
             patch.object(SwapScreen,"authorize_clear",return_value=True), \
             patch("sysmon.screens.swap_ops.clear_swap") as clear, \
             patch("sysmon.swap.psutil.swap_memory",return_value=SimpleNamespace(used=0)):
            async with app.run_test(size=(120,40)) as pilot:
                app.accept_snapshot(self.snapshot())
                screen = SwapScreen("en",windows=False)
                await app.push_screen(screen)
                await pilot.pause()
                await pilot.press("c")
                await pilot.pause()
                self.assertIsInstance(app.screen,ConfirmSwapScreen)
                await pilot.click("#swap-cancel")
                await pilot.pause()
                clear.assert_not_called()
                self.assertIs(app.screen,screen)
                await pilot.press("c")
                await pilot.pause()
                await pilot.click("#swap-confirm")
                for _ in range(50):
                    await pilot.pause(.02)
                    if clear.called and not screen.clearing_swap:
                        break
                clear.assert_called_once()
                self.assertFalse(screen.clearing_swap)
                self.assertIn("Clear complete",screen.query_one("#swap-status",Static).content.plain)

    async def test_clear_survives_screen_dismissal_and_navigation(self):
        app = DemoApp(language="en")
        started, release = Event(), Event()

        def slow_clear(progress):
            progress("swapoff /swap")
            started.set()
            release.wait(20)
            progress("swapon /swap")

        with patch("sysmon.screens.swap_ops.linux_swap_devices", return_value=[]), \
             patch("sysmon.screens.swap_ops.swap_devices", return_value=[]), \
             patch.object(SwapScreen, "authorize_clear", return_value=True), \
             patch("sysmon.screens.swap_ops.clear_swap", side_effect=slow_clear) as clear, \
             patch("sysmon.swap.psutil.swap_memory", return_value=SimpleNamespace(used=0)):
            async with app.run_test(size=(180,44)) as pilot:
                try:
                    data = self.snapshot()
                    app.accept_snapshot(data)
                    screen = SwapScreen("en", windows=False)
                    await app.push_screen(screen)
                    await pilot.pause()
                    await pilot.press("c")
                    await pilot.pause()
                    await pilot.click("#swap-confirm")
                    for _ in range(50):
                        await pilot.pause(.02)
                        if started.is_set():
                            break
                    self.assertTrue(started.is_set())
                    self.assertTrue(app.swap_clear_running)
                    table = screen.query_one("#swap-processes", DataTable)
                    await pilot.click(table, offset=(3,table.header_height))
                    self.assertIsInstance(app.screen, CommandScreen)
                    await right_click(pilot, app.screen.query_one("#command-dialog"), (0,1))
                    self.assertIs(app.screen, screen)
                    await right_click(pilot, table, (3,1))
                    self.assertIs(app.screen, app.default_screen)
                    self.assertTrue(app.swap_clear_running)
                    self.assertIn("Clearing", app.query_one("#summary-memory", Static).content.plain)
                    await pilot.press("3")
                    self.assertIsInstance(app.focused, DataTable)
                    await pilot.press("enter")
                    self.assertIsInstance(app.screen, CommandScreen)
                    await pilot.press("escape")
                    await app.push_screen(SwapScreen("en", windows=False))
                    await pilot.pause()
                    reopened = app.screen
                    self.assertTrue(reopened.clearing_swap)
                    self.assertIn("Clearing swap", reopened.query_one("#swap-status", Static).content.plain)
                    await pilot.press("r", "c")
                    self.assertIs(app.screen, reopened)
                    clear.assert_called_once()
                    await pilot.press("escape")
                    self.assertIs(app.screen, app.default_screen)
                    self.assertTrue(app.swap_clear_running)
                    await pilot.press("2")
                    self.assertEqual(app.focused.id, "cpu-detail-table")
                    release.set()
                    for _ in range(100):
                        await pilot.pause(.02)
                        if not app.swap_clear_running:
                            break
                    self.assertFalse(app.swap_clear_running)
                    self.assertIn("Clear complete", app.swap_clear_status)
                    await app.push_screen(SwapScreen("en", windows=False))
                    await pilot.pause()
                    self.assertIn("Clear complete", app.screen.query_one("#swap-status", Static).content.plain)
                    clear.assert_called_once()
                finally:
                    release.set()

    async def test_windows_commit_label_and_no_clear(self):
        app = DemoApp(language="en")
        devices = [{"name": "C:\\pagefile.sys", "type":"pagefile","total":8*GiB,"used":GiB,"priority":None}]
        with patch("sysmon.screens.swap_ops.swap_devices",return_value=devices), \
             patch("sysmon.screens.swap_ops.clear_swap") as clear:
            async with app.run_test(size=(120,40)) as pilot:
                app.accept_snapshot(self.snapshot())
                screen=SwapScreen("en",windows=True)
                await app.push_screen(screen)
                for _ in range(50):
                    await pilot.pause(.02)
                    if screen.query_one("#swap-devices",DataTable).row_count:
                        break
                self.assertEqual(screen.query_one("#swap-devices",DataTable).row_count,1)
                self.assertIn("Private commit",str(screen.query_one("#swap-process-label",Static).content))
                self.assertIn("Paging in",screen.query_one("#swap-summary",Static).content.plain)
                self.assertNotIn("c",screen._bindings.key_to_bindings)
                screen.action_clear_swap()
                clear.assert_not_called()
