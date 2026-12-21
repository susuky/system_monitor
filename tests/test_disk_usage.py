import os
from pathlib import Path
import tempfile
import unittest

from textual import events
from textual.widgets import DataTable, Static

from scripts.capture_demo import DemoApp, demo_snapshot
from sysmon.app import CommandScreen
from sysmon.disk_usage import DiskTree, directory_usage
from sysmon.screens import DiskScreen
try:
    from tests.test_app import right_click
except ImportError:
    from test_app import right_click


class DiskUsageTests(unittest.TestCase):
    def test_usage_stays_on_mount_and_skips_links(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "large").mkdir()
            (root / "large" / "payload").write_bytes(b"x" * 32768)
            (root / "small").write_bytes(b"x" * 1024)
            (root / "other_mount").mkdir()
            (root / "other_mount" / "hidden").write_bytes(b"x" * 65536)
            try:
                (root / "large" / "loop").symlink_to(root, target_is_directory=True)
            except OSError:
                pass
            rows = {Path(row.path).name: row for row in directory_usage(root, [root / "other_mount"])}
            self.assertNotIn("other_mount", rows)
            self.assertTrue(rows["large"].directory)
            self.assertFalse(rows["small"].directory)
            self.assertGreaterEqual(rows["large"].size, 32768)
            self.assertLess(rows["large"].size, 65536)
            self.assertEqual(list(directory_usage(root, cancelled=lambda: True)), [])

    def test_preview_and_cached_children_never_rescan_descendants(self):
        from unittest.mock import patch
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            sub = root / "large"
            deep = sub / "deep"
            deep.mkdir(parents=True)
            (deep / "payload").write_bytes(b"x" * 32768)
            (sub / "small").write_bytes(b"x" * 1024)
            tree = DiskTree(root)
            scan = tree.scan(preview=True)
            preview = next(scan)
            self.assertEqual(len(preview), 1)
            self.assertIsNone(preview[0].size)
            self.assertTrue(preview[0].directory)
            self.assertEqual(len(tree.directories), 0)
            final = list(scan)
            self.assertGreaterEqual(final[-1][0].size, 32768)
            self.assertIn(str(deep), tree.directories)
            real_scandir = os.scandir
            visited = []
            def observe(path):
                visited.append(os.fspath(path))
                return real_scandir(path)
            with patch("sysmon.disk_usage.os.scandir", side_effect=observe):
                children = tree.cached_children(str(sub), lambda: False)
            self.assertEqual(visited, [str(sub)])
            self.assertGreaterEqual(next(row.size for row in children if row.directory), 32768)

    @unittest.skipIf(os.name == "nt", "POSIX allocated blocks")
    def test_sparse_file_and_hardlink_use_allocated_blocks(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            file = root / "file"
            with file.open("wb") as stream:
                stream.seek(1024 * 1024 - 1)
                stream.write(b"x")
            os.link(file, root / "link")
            rows = list(directory_usage(root))
            self.assertEqual(sum(row.size for row in rows), file.stat().st_blocks * 512)


class DiskInteractionTests(unittest.IsolatedAsyncioTestCase):
    async def wait_scanned(self, pilot):
        for _ in range(60):
            if isinstance(pilot.app.screen, DiskScreen):
                screen = pilot.app.screen
                if screen.path in screen.cache:
                    return
            await pilot.pause(.03)
        self.fail("disk scan did not finish")

    async def test_overview_and_storage_open_navigate_and_rescan(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            large = root / "large"
            large.mkdir()
            (large / "payload").write_bytes(b"x" * 32768)
            (root / "small").write_bytes(b"x" * 1024)
            app = DemoApp(language="en")
            data = demo_snapshot()
            data["disks"] = [{"mountpoint": str(root), "device": "test-volume",
                              "fstype": "test", "used": 100000, "free": 900000,
                              "total": 1000000, "percent": 10}]
            async with app.run_test(size=(160, 44)) as pilot:
                app.accept_snapshot(data)
                await pilot.pause()
                widget = app.query_one("#filesystems")
                # The disk rows must retain the original visual style.
                for segment in widget.render_line(1):
                    self.assertFalse(segment.style and segment.style.underline)
                    self.assertFalse(segment.style and "@click" in segment.style.meta)
                await pilot.click(widget, offset=(1, 1))
                await self.wait_scanned(pilot)
                screen = app.screen
                self.assertIsInstance(screen, DiskScreen)
                table = screen.query_one("#disk-table", DataTable)
                self.assertEqual(table.row_count, 2)
                self.assertIn("large", str(table.get_row_at(0)[0]))
                await pilot.click(table, offset=(3, table.header_height))
                await self.wait_scanned(pilot)
                self.assertEqual(screen.path, str(large))
                self.assertIn("payload", str(table.get_row_at(0)[0]))
                await right_click(pilot, table, (3, table.header_height))
                self.assertEqual(screen.path, str(root))
                (root / "new").write_bytes(b"x")
                await pilot.press("r")
                await self.wait_scanned(pilot)
                self.assertEqual(table.row_count, 3)
                await right_click(pilot, table, (3, table.header_height))
                self.assertNotIsInstance(app.screen, DiskScreen)
                self.assertTrue(app.is_running)
                await pilot.press("5")
                await pilot.pause()
                app.query_one("#storage-filesystems", DataTable).focus()
                await pilot.press("enter")
                await self.wait_scanned(pilot)
                self.assertEqual(app.screen.path, str(root))
                await pilot.press("escape")
                self.assertNotIsInstance(app.screen, DiskScreen)

    async def test_release_without_mouse_move_copies_exact_fragment(self):
        app = DemoApp(language="en")
        async with app.run_test(size=(120, 40)) as pilot:
            command = "python /home/demo/train.py --dataset research"
            await app.push_screen(CommandScreen("PID 9", command, "en"))
            await pilot.pause()
            widget = app.screen.query_one("#command-text", Static)
            start = command.index("research")
            for cls, offset in [(events.MouseDown, start), (events.MouseUp, start + len("research"))]:
                x, y = widget.region.offset + (offset, 0)
                app.post_message(cls(None, x, y, 0, 0, button=1, shift=False, meta=False, ctrl=False))
                await pilot.pause()
            self.assertEqual(app.screen.get_selected_text(), "research")
            await pilot.press("ctrl+c")
            self.assertEqual(app.clipboard, "research")
            await pilot.click(widget, offset=(0, 0))
            await pilot.press("ctrl+c")
            self.assertEqual(app.clipboard, command)

    async def test_drag_highlights_before_release_and_hidden_dashboard_does_not_draw(self):
        from unittest.mock import patch
        app = DemoApp(language="en")
        async with app.run_test(size=(120, 40)) as pilot:
            data = demo_snapshot()
            app.accept_snapshot(data)
            await pilot.pause()
            command = "python /home/demo/train.py --dataset research"
            await app.push_screen(CommandScreen("PID 9", command, "en"))
            await pilot.pause()
            widget = app.screen.query_one("#command-text", Static)
            start = command.index("research")
            for cls, offset in [(events.MouseDown, start), (events.MouseMove, start + 4)]:
                x, y = widget.region.offset + (offset, 0)
                app.post_message(cls(None, x, y, 0, 0, button=1, shift=False, meta=False, ctrl=False))
                await pilot.pause()
            self.assertEqual(app.screen.get_selected_text(), "rese")
            selected = [segment for segment in widget.render_line(0)
                        if segment.style and segment.style.bgcolor and segment.style.bgcolor.triplet
                        and tuple(segment.style.bgcolor.triplet) == (82, 222, 214)]
            self.assertEqual("".join(seg.text for seg in selected), "rese")
            with patch.object(app, "draw_processes") as draw:
                app.accept_snapshot(data)
                await pilot.pause()
                draw.assert_not_called()
            x, y = widget.region.offset + (start + 8, 0)
            app.post_message(events.MouseMove(None, x, y, 0, 0, button=1, shift=False, meta=False, ctrl=False))
            await pilot.pause()
            self.assertEqual(app.screen.get_selected_text(), "research")
            app.post_message(events.MouseUp(None, x, y, 0, 0, button=1, shift=False, meta=False, ctrl=False))
            await pilot.pause()
            await pilot.press("ctrl+c")
            self.assertEqual(app.clipboard, "research")
            await pilot.press("escape")
            self.assertNotIsInstance(app.screen, CommandScreen)

    async def test_right_click_cancels_in_progress_scan_and_returns(self):
        from threading import Event
        from unittest.mock import patch
        app = DemoApp(language="en")
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "slow").mkdir()
            disk = {**demo_snapshot()["disks"][0], "mountpoint": str(root)}
            started = Event()
            cancelled = Event()

            def slow_scan(tree, row, is_cancelled):
                started.set()
                while not is_cancelled():
                    cancelled.wait(.01)
                cancelled.set()
                return None

            async with app.run_test(size=(120, 40)) as pilot:
                with patch.object(DiskTree, "subtree", slow_scan):
                    screen = DiskScreen(disk, (str(root),), "en")
                    await app.push_screen(screen)
                    for _ in range(50):
                        await pilot.pause(.02)
                        if started.is_set() and screen.entries:
                            break
                    self.assertTrue(started.is_set())
                    table = screen.query_one("#disk-table", DataTable)
                    self.assertEqual(table.row_count, 1)
                    self.assertIn("slow", str(table.get_row_at(0)[0]))
                    self.assertIsNone(screen.entries[str(root / "slow")].size)
                    await right_click(pilot, table, (3, table.header_height))
                    self.assertNotIsInstance(app.screen, DiskScreen)
                    self.assertTrue(app.is_running)
                    for _ in range(50):
                        await pilot.pause(.02)
                        if cancelled.is_set():
                            break
                    self.assertTrue(cancelled.is_set())
