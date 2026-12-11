import os
from pathlib import Path
import tempfile
import unittest

from textual import events
from textual.widgets import DataTable, Static

from scripts.capture_demo import DemoApp, demo_snapshot
from sysmon.app import CommandScreen
from sysmon.disk_usage import directory_usage
from sysmon.screens import DiskScreen
from test_app import click_action_position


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
                action = f"app.disk_details({str(root)!r})"
                position = click_action_position(widget, action)
                self.assertIsNotNone(position)
                await pilot.click(widget, offset=position)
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
                await pilot.press("backspace")
                self.assertEqual(screen.path, str(root))
                (root / "new").write_bytes(b"x")
                await pilot.press("r")
                await self.wait_scanned(pilot)
                self.assertEqual(table.row_count, 3)
                await pilot.press("escape", "5")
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
