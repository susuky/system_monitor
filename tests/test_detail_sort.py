import unittest

from scripts.capture_demo import DemoApp, demo_snapshot


class DetailSortTests(unittest.IsolatedAsyncioTestCase):
    async def test_gpu_and_storage_header_clicks_reorder_live_rows(self):
        snapshot = demo_snapshot()
        gpu = snapshot["gpus"][0]
        gpu["processes"][0]["memory"] = 2 * 1024**3
        gpu["processes"][1]["memory"] = 900 * 1024**2
        gpu["processes"][2].update(memory=None, memory_percent=None)
        snapshot["gpus"].append({**gpu, "index": 1, "uuid": "second-gpu", "processes": [
            {**gpu["processes"][0], "memory": 10 * 1024**3, "gpu_utilization": 8},
        ]})
        snapshot["network_processes"] = [
            {"pid": 4102, "name": "python", "recv_rate": 0, "send_rate": 900 * 1024},
            {"pid": 4120, "name": "ffmpeg", "recv_rate": 0, "send_rate": 2 * 1024**2},
        ]
        snapshot["disks"][1]["mountpoint"] = snapshot["disks"][0]["mountpoint"]
        snapshot["network"].append({**snapshot["network"][0], "name": "wifi", "addresses": ["10.1.1.2"]})

        app = DemoApp(language="en")
        async with app.run_test(size=(160, 84)) as pilot:
            app.accept_snapshot(snapshot)
            # Expected indices refer to the rows in each table's native order.
            for tab, name, key, first, second in (
                ("4", "gpu-processes", "memory", (1, 0, 2, 3), (2, 1, 0, 3)),
                ("5", "storage-network-processes", "send", (1, 0), (0, 1)),
                ("5", "storage-filesystems", "used", (1, 0), (0, 1)),
                ("5", "storage-io", "read_iops", (1, 0), (0, 1)),
                ("5", "storage-network", "addresses", (1, 0), (0, 1)),
            ):
                with self.subTest(table=name):
                    await pilot.press(tab)
                    table = app.query_one(f"#{name}")
                    original = [row.key for row in table.ordered_rows]
                    label = str(table.columns[key].label)
                    arrow = "↑" if key == "addresses" else "↓"
                    opposite = "↓" if arrow == "↑" else "↑"
                    for indices, suffix in ((first, f" {arrow}"), (second, f" {opposite}"), (range(len(original)), "")):
                        preceding = table.ordered_columns[:table.get_column_index(key)]
                        x = 1 + sum(column.get_render_width(table) for column in preceding)
                        self.assertTrue(await pilot.click(table, offset=(x, 0)))
                        self.assertEqual(str(table.columns[key].label), label + suffix)
                        self.assertEqual([row.key for row in table.ordered_rows], [original[i] for i in indices])
                        self.assertEqual(table.coordinate_to_cell_key(table.cursor_coordinate).row_key, original[0])
                        if name == "gpu-processes" and indices == first:
                            gpu["processes"][0]["memory"] = 20 * 1024**3
                            app.accept_snapshot(snapshot)
                            self.assertEqual([row.key for row in table.ordered_rows], original)
