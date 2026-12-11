"""Interactive history, alert, settings and process investigation screens."""

from __future__ import annotations

from copy import deepcopy
from datetime import datetime
import math
import os
import subprocess
from threading import Event
from pathlib import Path
import time

from rich.text import Text
from textual import events, on, work
from textual.app import ComposeResult
from textual.binding import Binding
from textual.containers import Grid, Horizontal, Vertical, VerticalScroll
from textual.coordinate import Coordinate
from textual.screen import ModalScreen
from textual.widgets import Button, Checkbox, DataTable, Footer, Input, Select, Static

from .formatting import number, size
from .disk_usage import DiskTree
from . import swap as swap_ops
from .widgets import PlainDataTable


RULE_NAMES = {
    "cpu": ("CPU 持續高負載", "Sustained CPU load"),
    "memory": ("記憶體不足", "Memory pressure"),
    "gpu_memory": ("顯存不足", "VRAM pressure"),
    "gpu_temperature": ("GPU 溫度偏高", "GPU temperature"),
    "disk": ("磁碟空間不足", "Disk capacity"),
    "gpu_idle": ("GPU 閒置但仍占用顯存", "Allocated GPU is idle"),
    "host_offline": ("主機離線", "Host offline"),
}


def event_label(event, language):
    pair = RULE_NAMES.get(event.get("rule"))
    return pair[language == "en"] if pair else event.get("title", event.get("rule", ""))


def plain(value):
    return " ".join(str(value).split())


class MonitorScreen(ModalScreen):
    BINDINGS = [Binding("escape", "dismiss", "返回", key_display="Esc")]
    DEFAULT_CSS = """
    MonitorScreen { align: center middle; background: #10151c 85%; }
    .monitor-dialog { width: 94%; height: 92%; max-width: 150; border: solid #52ded6;
                      background: #10151c; border-title-color: #52ded6; padding: 0 1; }
    .monitor-body { height: 1fr; }
    .monitor-actions { height: 3; }
    .monitor-actions Button { min-width: 9; }
    .monitor-note { height: auto; color: #a3b5c5; }
    .monitor-error { height: auto; color: #ff9393; }
    .monitor-text { height: auto; }
    """

    def __init__(self, language="zh-TW"):
        super().__init__()
        self.language = language
        self._bindings.key_to_bindings["escape"] = [
            Binding("escape", "dismiss", self.t("返回", "Back"), key_display="Esc")
        ]

    def t(self, zh, en):
        return en if self.language == "en" else zh


class DiskScreen(MonitorScreen):
    DEFAULT_CSS = """
    #disk-path, #disk-capacity, #disk-status { height: auto; }
    #disk-table { height: 1fr; }
    #disk-status { color: #a3b5c5; }
    """

    def __init__(self, disk, mountpoints, language="zh-TW"):
        super().__init__(language)
        self.disk = dict(disk)
        self.mountpoints = tuple(mountpoints)
        self.root = self.path = disk["mountpoint"]
        self.entries = {}
        self.cache = {}
        self.trees = []
        self.scan_token = Event()
        for key, action, label in (
            ("backspace", "parent", self.t("上層", "Up")),
            ("r", "rescan", self.t("重掃", "Rescan")),
            ("enter", "open_folder", self.t("開啟", "Open")),
        ):
            self._bindings.key_to_bindings[key] = [Binding(key, action, label, key_display=key.title())]

    def compose(self):
        with Vertical(classes="monitor-dialog") as dialog:
            dialog.border_title = self.t("磁碟空間", "Disk usage")
            yield Static(id="disk-path")
            d = self.disk
            yield Static(Text.assemble(
                (plain(d.get("device") or "—") + "  " + plain(d.get("fstype") or "—"), "bold"),
                f"  {self.t('已用', 'Used')} {size(d['used'])} / {size(d['total'])} ({number(d['percent'], '%')})",
                f"  {self.t('剩餘', 'Free')} {size(d['free'])}"
            ), id="disk-capacity")
            yield PlainDataTable(id="disk-table", zebra_stripes=True, cursor_type="row")
            yield Static(id="disk-status")
            yield Footer()

    def on_mount(self):
        table = self.query_one("#disk-table", DataTable)
        table.add_column(self.t("名稱", "Name"), key="name")
        table.add_column(self.t("佔用空間", "Allocated") if os.name != "nt" else self.t("檔案大小", "File size"), key="size")
        table.add_column(self.t("磁碟容量%", "Volume %"), key="percent")
        table.focus()
        self.open_path(self.root)

    def on_unmount(self):
        self.scan_token.set()

    def _forward_event(self, event):
        if isinstance(event, (events.MouseDown, events.MouseUp, events.Click)) and event.button == 3:
            if isinstance(event, events.Click):
                if self.path == self.root:
                    self.scan_token.set()
                    self.dismiss()
                else:
                    self.action_parent()
            return
        super()._forward_event(event)

    def open_path(self, path, refresh=False):
        self.scan_token.set()
        self.scan_token = Event()
        self.path = path
        self.query_one("#disk-path", Static).update(Text(path, style="bold #52ded6"))
        self.query_one("#disk-table", DataTable).clear()
        self.entries = {}
        if path in self.cache and not refresh:
            self.show_usage(self.scan_token, self.cache[path], True)
            return
        self.query_one("#disk-status", Static).update(self.t("掃描中…", "Scanning…"))
        self.scan(path, self.scan_token)

    @work(thread=True, exclusive=True, exit_on_error=False)
    def scan(self, path, token):
        rows = {}
        published = 0.0
        try:
            existing = next((tree for tree in self.trees if path in tree.directories), None)
            if existing is not None:
                children = existing.cached_children(path, token.is_set)
                if not token.is_set():
                    self.app.call_from_thread(self.show_usage, token, children, True)
                return
            tree = DiskTree(path, self.mountpoints)
            for batch in tree.scan(token.is_set, preview=True):
                rows.update((row.path, row) for row in batch)
                if time.monotonic() - published >= 0.3 and not token.is_set():
                    self.app.call_from_thread(self.show_usage, token, list(rows.values()), False)
                    published = time.monotonic()
            if not token.is_set():
                self.app.call_from_thread(self.show_usage, token, list(rows.values()), True, None, tree)
        except OSError as error:
            if not token.is_set():
                self.app.call_from_thread(self.show_usage, token, list(rows.values()), True, str(error))

    def show_usage(self, token, rows, done, error=None, tree=None):
        if token is not self.scan_token or token.is_set() or not self.is_mounted:
            return
        table = self.query_one("#disk-table", PlainDataTable)
        selected = table.coordinate_to_cell_key(table.cursor_coordinate).row_key.value if table.row_count else None
        ordered = sorted(rows, key=lambda row: (-(row.size if row.size is not None else -1), row.path.casefold()))
        previous = self.entries
        self.entries = {row.path: row for row in ordered}
        total = self.disk["total"]
        with self.app.batch_update():
            for key in previous.keys() - self.entries.keys():
                table.remove_row(key)
            for row in ordered:
                if previous.get(row.path) == row:
                    continue
                name = plain(os.path.basename(row.path)) or row.path
                label = Text(("▸ " if row.directory else "  ") + name, style="#52ded6" if row.directory else "")
                amount = ("≥ " if row.errors and row.size is not None else "") + size(row.size)
                percent = number(100 * row.size / total, "%") if row.size is not None and total else "—"
                if row.path in previous:
                    table.update_cell(row.path, "size", Text(amount), update_width=True)
                    table.update_cell(row.path, "percent", Text(percent), update_width=True)
                else:
                    table.add_row(label, Text(amount), Text(percent), key=row.path)
            if list(previous) != list(self.entries):
                table.order_by_row_keys(self.entries)
            if selected in self.entries:
                table.set_reactive(DataTable.cursor_coordinate, Coordinate(table.get_row_index(selected), table.cursor_column))
        status = self.t(f"{len(rows)} 個項目", f"{len(rows)} items")
        errors = sum(row.errors for row in rows)
        if errors:
            status += self.t(f" · {errors} 個項目無法讀取", f" · {errors} unreadable")
        if error:
            status += " · " + plain(error)
        elif not done:
            status += self.t(" · 掃描中…", " · Scanning…")
        else:
            self.cache[self.path] = rows
            if tree is not None:
                self.trees.append(tree)
        self.query_one("#disk-status", Static).update(Text(status))

    def action_parent(self):
        if self.path != self.root:
            self.open_path(os.path.dirname(self.path))

    def action_rescan(self):
        self.cache.clear()
        self.trees.clear()
        self.open_path(self.path, refresh=True)

    def action_open_folder(self):
        table = self.query_one("#disk-table", DataTable)
        if table.row_count:
            key = table.coordinate_to_cell_key(table.cursor_coordinate).row_key.value
            self.open_entry(key)

    @on(DataTable.RowSelected, "#disk-table")
    def folder_selected(self, event):
        self.open_entry(event.row_key.value)

    def open_entry(self, key):
        row = self.entries.get(key)
        if row and row.directory:
            self.open_path(row.path)


class ConfirmSwapScreen(MonitorScreen):
    AUTO_FOCUS = "#swap-cancel"
    DEFAULT_CSS = """
    ConfirmSwapScreen .monitor-dialog { width: 95%; max-width: 68; height: auto; padding: 1; }
    #swap-confirm-text { height: auto; margin-bottom: 1; }
    """
    def __init__(self, memory, language):
        super().__init__(language)
        self.memory = memory

    def compose(self):
        with Vertical(classes="monitor-dialog") as dialog:
            dialog.border_title = self.t("清除 Swap？", "Clear swap?")
            memory = self.memory
            yield Static(Text(
                self.t("將 Swap 資料搬回 RAM，完成後重新啟用 Swap。", "Move swap pages back into RAM, then re-enable swap.")
                + "\n" + self.t("Swap 已用", "Swap used") + f": {size(memory['swap']['used'])}"
                + "   " + self.t("可用 RAM", "Available RAM") + f": {size(memory['available'])}"),
                id="swap-confirm-text")
            with Horizontal(classes="monitor-actions"):
                yield Button(self.t("取消", "Cancel"), id="swap-cancel")
                yield Button(self.t("清除", "Clear"), id="swap-confirm", variant="error")

    @on(Button.Pressed)
    def choose(self, event):
        event.stop()
        self.dismiss(event.button.id == "swap-confirm")


class SwapScreen(MonitorScreen):
    DEFAULT_CSS = """
    #swap-summary, #swap-status { height: auto; }
    #swap-devices { height: 4; max-height: 6; }
    #swap-processes { height: 1fr; min-height: 3; }
    #swap-process-label { height: 1; color: #52ded6; }
    #swap-status { color: #a3b5c5; }
    """

    def __init__(self, language="zh-TW", *, windows=None):
        super().__init__(language)
        self.windows = os.name == "nt" if windows is None else windows
        self.clearing_swap = False
        self._tables = {}
        self._process_rows = {}
        self._last_device_read = 0.0
        self._device_reading = False
        self._bindings.key_to_bindings["r"] = [
            Binding("r", "refresh", self.t("更新", "Refresh"), key_display="R")
        ]
        if not self.windows:
            self._bindings.key_to_bindings["c"] = [
                Binding("c", "clear_swap", self.t("清除 Swap", "Clear Swap"), key_display="C", priority=True)
            ]

    def compose(self):
        with Vertical(classes="monitor-dialog") as dialog:
            dialog.border_title = "Swap" if not self.windows else self.t("分頁檔", "Page files")
            yield Static(id="swap-summary")
            yield PlainDataTable(id="swap-devices", cursor_type="row", zebra_stripes=True)
            yield Static(self.t("程序：私人認可記憶體", "Processes · Private commit") if self.windows
                         else self.t("程序 Swap 排行（VmSwap）", "Processes · VmSwap"), id="swap-process-label")
            yield PlainDataTable(id="swap-processes", cursor_type="row", zebra_stripes=True)
            yield Static(id="swap-status")
            yield Footer()

    def on_mount(self):
        devices = self.query_one("#swap-devices", PlainDataTable)
        for key, label in (
            ("name", self.t("裝置", "Device")), ("used", self.t("已用", "Used")),
            ("total", self.t("總計", "Total")),
            ("priority", self.t("優先序", "Priority")) if not self.windows else ("type", self.t("類型", "Type")),
        ):
            devices.add_column(label, key=key)
        processes = self.query_one("#swap-processes", PlainDataTable)
        for key, label in (("pid", "PID"), ("swap", self.t("私人認可", "Private commit") if self.windows else "Swap"),
                           ("ram", "RAM"), ("name", self.t("程序", "Process"))):
            processes.add_column(label, key=key)
        processes.focus()
        self.refresh_live()
        self.set_interval(1, self.refresh_live)

    def current_memory(self):
        snapshot = self.app.latest or self.app.snapshot or {}
        return snapshot.get("memory", {})

    def refresh_live(self):
        if self.app.screen is not self:
            return
        snapshot = self.app.latest or self.app.snapshot or {}
        memory = snapshot.get("memory", {})
        swap = memory.get("swap", {})
        prefix = self.t("分頁檔", "Page files") if self.windows else "Swap"
        def rate(value):
            return size(value) + "/s" if value is not None else "—"
        label_in, label_out = (self.t("換頁讀入", "Paging in"), self.t("換頁寫出", "Paging out")) if self.windows else ("Swap in", "Swap out")
        summary = Text.assemble(
            (f"{prefix} {size(swap.get('used'))} / {size(swap.get('total'))}  {number(swap.get('percent'), '%')}", "bold #aff5cf"),
            f"   {self.t('可用 RAM', 'Available RAM')} {size(memory.get('available'))}\n",
            (label_in + " ", "#52ded6"), rate(swap.get("in_rate")),
            "   ", (label_out + " ", "#52ded6"), rate(swap.get("out_rate")))
        widget = self.query_one("#swap-summary", Static)
        if widget.content != summary:
            widget.update(summary, layout=False)
        field = "private_commit" if self.windows else "swap"
        processes = sorted((row for row in snapshot.get("processes", []) if (row.get(field) or 0) > 0),
                           key=lambda row: (-row[field], row["pid"]))
        self._process_rows = {str(row["pid"]): row for row in processes}
        self.sync_rows("swap-processes", [
            (str(row["pid"]), (str(row["pid"]), size(row[field]), size(row.get("memory")), plain(row.get("name") or "—")))
            for row in processes])
        if not self.clearing_swap:
            if self.windows:
                if time.monotonic() - self._last_device_read >= 10:
                    self.refresh_devices()
            else:
                try:
                    self.show_devices(swap_ops.linux_swap_devices())
                except (OSError, ValueError) as error:
                    self.set_status(str(error))

    def sync_rows(self, identifier, rows):
        table = self.query_one("#" + identifier, PlainDataTable)
        previous = self._tables.get(identifier, {})
        current = dict(rows)
        if previous == current and list(previous) == list(current):
            return
        selected = table.coordinate_to_cell_key(table.cursor_coordinate).row_key.value if table.row_count else None
        with self.app.batch_update():
            for key in previous.keys() - current.keys():
                table.remove_row(key)
            for key, values in rows:
                if key not in previous:
                    table.add_row(*(Text(value) for value in values), key=key)
                elif previous[key] != values:
                    for column, old, value in zip(table.columns, previous[key], values):
                        if value != old:
                            table.update_cell(key, column, Text(value), update_width=True)
            if list(previous) != list(current):
                table.order_by_row_keys(current)
            if selected in current:
                table.set_reactive(DataTable.cursor_coordinate, Coordinate(table.get_row_index(selected), 0))
        self._tables[identifier] = current

    def show_devices(self, rows):
        self.sync_rows("swap-devices", [
            (row["name"], (plain(row["name"]), size(row["used"]), size(row["total"]),
                           row["type"] if self.windows else str(row["priority"]))) for row in rows])
        table = self.query_one("#swap-devices", PlainDataTable)
        table.styles.height = max(2, min(6, len(rows) + 1))

    def refresh_devices(self):
        if not self._device_reading:
            self._device_reading = True
            self._last_device_read = time.monotonic()
            self.read_devices()

    @work(thread=True, exclusive=True, group="swap-devices", exit_on_error=False)
    def read_devices(self):
        try:
            rows = swap_ops.swap_devices()
            error = None
        except (OSError, ValueError, subprocess.SubprocessError) as exc:
            rows = []
            error = getattr(exc, "stderr", None) or str(exc)
        if self.is_mounted:
            self.app.call_from_thread(self.devices_ready, rows, error)

    def devices_ready(self, rows, error):
        self._device_reading = False
        if error:
            self.set_status(error)
        else:
            self.show_devices(rows)
            self.set_status("")

    def set_status(self, message):
        self.query_one("#swap-status", Static).update(Text(message))

    def action_refresh(self):
        if not self.clearing_swap:
            self.refresh_live()
            if self.windows:
                self.refresh_devices()

    def check_action(self, action, parameters):
        if self.clearing_swap and action in ("dismiss", "clear_swap", "refresh"):
            return None
        return True

    def _forward_event(self, event):
        if isinstance(event, (events.MouseDown, events.MouseUp, events.Click)) and event.button == 3:
            if isinstance(event, events.Click) and not self.clearing_swap:
                self.dismiss()
            return
        super()._forward_event(event)

    @on(DataTable.RowSelected, "#swap-processes")
    def process_selected(self, event):
        if not self.clearing_swap:
            row = self._process_rows.get(event.row_key.value)
            if row:
                self.app.show_command(row)

    def action_clear_swap(self):
        if self.windows or self.clearing_swap:
            return
        memory = self.current_memory()
        used = memory.get("swap", {}).get("used")
        if not used:
            self.set_status(self.t("目前沒有 Swap 資料。", "No swap pages to clear."))
            return
        if not swap_ops.enough_memory(memory["available"], used, memory["total"]):
            self.set_status(self.t("可用 RAM 不足，暫時無法清除 Swap。", "Not enough available RAM to clear swap."))
            return
        self.app.push_screen(ConfirmSwapScreen(memory, self.language), self.clear_confirmed)

    def authorize_clear(self):
        if os.geteuid() == 0:
            return True
        # Ask for the user's own sudo password in the real terminal, not a
        # captured input box or a background process.
        driver = self.app._driver
        if driver is None or not driver.can_suspend:
            self.set_status(self.t("請使用 sudo 啟動 Vital。", "Start Vital with sudo."))
            return False
        error = None
        with self.app.suspend():
            try:
                result = subprocess.run(["sudo", "-v"], check=False)
                if result.returncode != 0:
                    error = self.t("未取得 sudo 權限。", "Sudo authentication failed.")
            except OSError as exc:
                error = str(exc)
        if error:
            self.set_status(error)
            return False
        return True

    def clear_confirmed(self, confirmed):
        if not confirmed or self.clearing_swap or not self.authorize_clear():
            return
        self.clearing_swap = True
        self.refresh_bindings()
        self.set_status(self.t("正在清除 Swap…", "Clearing swap…"))
        self.clear_worker()

    @work(thread=True, exclusive=True, group="swap-clear", exit_on_error=False)
    def clear_worker(self):
        error = None
        remaining = None
        try:
            swap_ops.clear_swap(lambda message: self.app.call_from_thread(self.set_status, message))
            import psutil
            remaining = psutil.swap_memory().used
        except (OSError, ValueError, subprocess.SubprocessError) as exc:
            error = getattr(exc, "stderr", None) or str(exc)
        if self.is_mounted:
            self.app.call_from_thread(self.clear_finished, remaining, error)

    def clear_finished(self, remaining, error):
        self.clearing_swap = False
        self.refresh_bindings()
        self.refresh_live()
        self.set_status(error or (self.t("清除完成 · Swap 已用 ", "Clear complete · Swap used ") + size(remaining)))


class ToolsScreen(MonitorScreen):
    DEFAULT_CSS = """
    ToolsScreen .monitor-dialog { max-width: 48; height: auto; max-height: 95%; }
    #tools-list { height: auto; max-height: 27; }
    #tools-list Button { width: 100%; margin: 0 0 1 0; text-align: left; }
    """

    def compose(self):
        with Vertical(classes="monitor-dialog") as dialog:
            dialog.border_title = self.t("工具", "Tools")
            with VerticalScroll(id="tools-list"):
                for action, label in (
                    ("swap_details", "V  Swap"),
                    ("history", self.t("H  歷史回看", "H  History")),
                    ("alerts", self.t("A  警報事件", "A  Alerts")),
                    ("inspect_process", self.t("D  程序診斷", "D  Process details")),
                    ("tree", self.t("T  程序樹", "T  Process tree")),
                    ("settings", self.t("S  設定", "S  Settings")),
                    ("web", self.t("W  網頁與多主機", "W  Web & hosts")),
                    ("help", self.t("?  快捷鍵", "?  Shortcuts")),
                ):
                    yield Button(label, id="tool-" + action)
            yield Footer()

    @on(Button.Pressed)
    def choose(self, event):
        event.stop()
        action = event.button.id.removeprefix("tool-")
        self.dismiss()
        self.app.call_after_refresh(getattr(self.app, "action_" + action))


class SettingsScreen(MonitorScreen):
    DEFAULT_CSS = """
    #settings-fields { height: 1fr; padding: 1 0; }
    #settings-fields Static { height: auto; margin-top: 1; }
    #settings-fields Input, #settings-fields Select { width: 100%; }
    """

    def compose(self):
        config = self.app.settings
        self.original = deepcopy(config)
        self.original.update(interval=self.app.interval, language=self.language)
        thresholds = config["thresholds"]
        with Vertical(classes="monitor-dialog") as dialog:
            dialog.border_title = self.t("設定", "Settings")
            with VerticalScroll(id="settings-fields"):
                yield Static(self.t("語言", "Language"))
                yield Select([("繁體中文", "zh-TW"), ("English", "en")],
                             value=self.language, allow_blank=False, id="setting-language")
                yield Static(self.t("更新間隔（秒）", "Refresh interval (seconds)"))
                yield Input(str(self.app.interval), id="setting-interval", type="number")
                yield Checkbox(self.t("儲存歷史", "Record history"), config["history_enabled"],
                               id="setting-history-enabled")
                yield Static(self.t("歷史取樣間隔（秒）", "History interval (seconds)"))
                yield Input(str(config["history_interval"]), id="setting-history-interval", type="number")
                yield Static(self.t("保留天數", "Retention (days)"))
                yield Input(str(config["retention_days"]), id="setting-retention-days", type="integer")
                yield Checkbox(self.t("啟用警報", "Enable alerts"), config["alerts_enabled"],
                               id="setting-alerts-enabled")
                yield Static(self.t("持續多久觸發（秒）", "Alert duration (seconds)"))
                yield Input(str(config["alert_duration"]), id="setting-alert-duration", type="number")
                yield Static(self.t("警報門檻（留空停用單項）", "Alert thresholds (blank disables a rule)"))
                for key, label in (("cpu", "CPU %"), ("memory", "RAM %"),
                                   ("gpu_memory", "VRAM %"), ("gpu_temperature", "GPU °C"),
                                   ("disk", self.t("磁碟已用 %", "Disk used %"))):
                    yield Static(label)
                    yield Input("" if thresholds[key] is None else str(thresholds[key]), id="threshold-" + key, type="number")
                yield Static(self.t("GPU 閒置判定（% 以下）", "GPU idle threshold (%)"))
                yield Input("" if thresholds["gpu_idle"] is None else str(thresholds["gpu_idle"]), id="threshold-gpu_idle", type="number")
                yield Static(self.t("GPU 閒置多久觸發（秒）", "GPU idle duration (seconds)"))
                yield Input(str(config["gpu_idle_duration"]), id="setting-gpu-idle-duration", type="number")
            yield Static(id="settings-error", classes="monitor-error")
            with Horizontal(classes="monitor-actions"):
                yield Button(self.t("儲存", "Save"), id="settings-save", variant="primary")
                yield Button(self.t("取消", "Cancel"), id="settings-cancel")

    @on(Button.Pressed, "#settings-cancel")
    def cancel(self, event):
        event.stop()
        self.dismiss()

    @on(Button.Pressed, "#settings-save")
    def save(self, event):
        event.stop()
        from .settings import SettingsError, save_settings

        try:
            patch = {"language": self.query_one("#setting-language", Select).value}
            for key in ("interval", "history_interval", "retention_days", "alert_duration", "gpu_idle_duration"):
                raw = self.query_one("#setting-" + key.replace("_", "-"), Input).value
                patch[key] = int(raw) if key == "retention_days" else float(raw)
                if not math.isfinite(patch[key]):
                    raise ValueError(key)
            for key in ("history_enabled", "alerts_enabled"):
                patch[key] = self.query_one("#setting-" + key.replace("_", "-"), Checkbox).value
            patch["thresholds"] = {}
            for key in self.app.settings["thresholds"]:
                value = self.query_one("#threshold-" + key, Input).value.strip()
                patch["thresholds"][key] = float(value) if value else None
            changed = {key: value for key, value in patch.items()
                       if key != "thresholds" and value != self.original.get(key)}
            thresholds = {key: value for key, value in patch["thresholds"].items()
                          if value != self.original["thresholds"].get(key)}
            if thresholds:
                changed["thresholds"] = thresholds
            config = save_settings(changed)
            if "interval" not in changed:
                config["interval"] = self.app.interval
        except (ValueError, SettingsError) as error:
            self.query_one("#settings-error", Static).update(
                Text(self.t("設定未儲存：", "Settings not saved: ") + str(error)))
            return
        self.app.apply_settings(config)
        self.dismiss()
        self.app.notify(self.t("已儲存設定", "Settings saved"))


class HistoryScreen(MonitorScreen):
    DEFAULT_CSS = """
    #history-range { width: 16; }
    #history-host { width: 1fr; }
    #history-selectors { height: 3; }
    #history-chart { height: 4; color: #52ded6; }
    #history-table { height: 1fr; min-height: 5; }
    #history-detail-scroll { height: 8; border-top: solid #344657; }
    HistoryScreen.compact-history #history-chart { display: none; }
    HistoryScreen.compact-history #history-table { height: 5; min-height: 4; }
    HistoryScreen.compact-history #history-detail-scroll { height: 1fr; min-height: 5; }
    """

    def __init__(self, store, language="zh-TW", host_id="local"):
        super().__init__(language)
        self.store = store
        self.host_id = host_id
        self.points = []

    def compose(self):
        host_rows = self.store.hosts()
        hosts = [(str(row.get("hostname") or row.get("name") or row.get("host_id") or row.get("id")),
                  str(row.get("host_id") or row.get("id"))) for row in host_rows]
        if not any(key == self.host_id for _, key in hosts):
            hosts.insert(0, (self.app.snapshot.get("hostname", self.host_id) if self.app.snapshot else self.host_id, self.host_id))
        with Vertical(classes="monitor-dialog") as dialog:
            dialog.border_title = self.t("歷史回看", "History")
            with Horizontal(id="history-selectors"):
                yield Select(hosts, value=self.host_id, allow_blank=False, id="history-host")
                yield Select([(self.t("1 小時", "1 hour"), 3600), (self.t("24 小時", "24 hours"), 86400),
                              (self.t("7 天", "7 days"), 604800)], value=3600, allow_blank=False, id="history-range")
            yield Select([(self.t("CPU 尖峰", "CPU peak"), "cpu"), (self.t("RAM 尖峰", "RAM peak"), "memory"),
                          (self.t("GPU 尖峰", "GPU peak"), "gpu"), (self.t("VRAM 尖峰", "VRAM peak"), "gpu_memory"),
                          (self.t("GPU 溫度尖峰", "GPU temperature peak"), "temperature")],
                         value="cpu", allow_blank=False, id="history-metric")
            yield Static(id="history-chart")
            yield Static(id="history-summary", classes="monitor-note")
            yield DataTable(id="history-table", cursor_type="row", zebra_stripes=True)
            with VerticalScroll(id="history-detail-scroll"):
                yield Static(id="history-detail", classes="monitor-text")
            yield Footer()

    def on_mount(self):
        self.set_class(self.size.width < 60 or self.size.height < 32, "compact-history")
        self.refresh_history()
        self.query_one("#history-table", DataTable).focus()

    def on_resize(self, event):
        self.set_class(event.size.width < 60 or event.size.height < 32, "compact-history")
        if self.is_mounted:
            self.refresh_history()

    def on_unmount(self):
        self.store.close()

    @on(Select.Changed)
    def changed(self, event):
        event.stop()
        if self.is_mounted:
            self.refresh_history()

    def refresh_history(self):
        self.host_id = str(self.query_one("#history-host", Select).value)
        seconds = int(self.query_one("#history-range", Select).value)
        self.points = self.store.series(host_id=self.host_id, since=time.time() - seconds, limit=180)
        table = self.query_one("#history-table", DataTable)
        table.clear(columns=True)
        metrics = {"cpu": "CPU %", "memory": "RAM %", "gpu": "GPU %",
                   "gpu_memory": "VRAM %", "temperature": "GPU °C"}
        compact = self.size.width < 60
        selected_metric = str(self.query_one("#history-metric", Select).value)
        columns = [selected_metric] if compact else list(metrics)
        for label in [self.t("時間", "Time"), *(metrics[key] for key in columns)]:
            table.add_column(label)
        for index, point in reversed(list(enumerate(self.points))):
            table.add_row(datetime.fromtimestamp(point["timestamp"]).strftime("%H:%M:%S" if compact else "%m-%d %H:%M:%S"),
                          *(number(point.get(key + "_max")) for key in columns), key=str(index))
        chart = Text()
        blocks = "▁▂▃▄▅▆▇█"
        width = max(8, min(100, self.size.width - 15))
        for row, (key, label, color) in enumerate((("cpu", "CPU ", "#52ded6"), ("memory", "RAM ", "#aff5cf"),
                                                  ("gpu", "GPU ", "#ffcf70"))):
            if row:
                chart.append("\n")
            chart.append(label, style=color)
            groups = [self.points[i * len(self.points) // width:(i + 1) * len(self.points) // width] for i in range(width)]
            for group in groups:
                values = [p.get(key + "_max") for p in group if p.get(key + "_max") is not None]
                chart.append(blocks[min(7, int(max(values) / 100 * 7))] if values else " ", style=color)
        self.query_one("#history-chart", Static).update(chart)
        count = sum(p.get("sample_count", 1) for p in self.points)
        text = (self.t(f"{count} 筆取樣 · 顯示各區間最高值", f"{count} samples · interval peaks")
                if self.points else self.t("尚無歷史資料。啟用儲存歷史後開始累積。", "No history yet. Enable recording in Settings."))
        self.query_one("#history-summary", Static).update(text)
        self.show_point()

    @on(DataTable.RowHighlighted, "#history-table")
    def show_point(self):
        table = self.query_one("#history-table", DataTable)
        if not table.row_count:
            self.query_one("#history-detail", Static).update("")
            return
        key = table.coordinate_to_cell_key(table.cursor_coordinate).row_key.value
        point = self.points[int(key)]
        metric = str(self.query_one("#history-metric", Select).value)
        at = point.get(metric + "_max_at") or point["timestamp"]
        snapshot = self.store.snapshot_at(at, host_id=self.host_id)
        if snapshot is None:
            return
        rows = snapshot.get("processes", [])
        heading = datetime.fromtimestamp(snapshot["timestamp"]).strftime("%Y-%m-%d %H:%M:%S")
        if self.size.width >= 60:
            heading += " · " + self.t("當時的主要程序", "Processes at this time")
        lines = [heading]
        if metric in ("gpu", "gpu_memory", "temperature"):
            def gpu_value(gpu):
                if metric == "gpu_memory":
                    return 100 * (gpu.get("memory_used") or 0) / max(1, gpu.get("memory_total") or 0)
                return gpu.get("utilization" if metric == "gpu" else "temperature") or 0
            gpus = [gpu for gpu in snapshot.get("gpus", [])
                    if metric != "gpu_memory" or not gpu.get("memory_shared")]
            gpu = max(gpus, key=gpu_value, default={})
            lookup = {row["pid"]: row for row in rows}
            rows = sorted(gpu.get("processes", []), key=lambda p: p.get("memory") or 0, reverse=True)[:8]
            if gpu:
                lines.append(f"GPU {gpu.get('index')} · {gpu.get('name', '')}")
            for process in rows:
                owner = lookup.get(process["pid"], {})
                command = process.get("command") or owner.get("command") or process.get("name") or owner.get("name", "")
                lines.append(f"PID {process['pid']}  {size(process.get('memory'))} VRAM  {plain(command)}")
        else:
            rows = sorted(rows, key=lambda p: p.get("memory" if metric == "memory" else "cpu") or 0, reverse=True)[:8]
            for process in rows:
                lines.append(f"PID {process['pid']}  {number(process.get('cpu'), '%')} CPU  "
                             f"{size(process.get('memory'))} RAM  {plain(process.get('command') or process.get('name', ''))}")
        if not rows:
            lines.append(self.t("此筆取樣沒有程序資料", "No process data in this sample"))
        self.query_one("#history-detail", Static).update(Text("\n".join(lines)))


class AlertsScreen(MonitorScreen):
    DEFAULT_CSS = """
    #alert-filter { width: 24; }
    #alert-table { height: 1fr; min-height: 4; }
    #alert-detail-scroll { height: 7; border-top: solid #344657; }
    """

    def __init__(self, store, language="zh-TW"):
        super().__init__(language)
        self.store = store
        self.rows = {}

    def compose(self):
        with Vertical(classes="monitor-dialog") as dialog:
            dialog.border_title = self.t("警報事件", "Alerts")
            yield Select([(self.t("尚未恢復", "Active"), "active"), (self.t("所有事件", "All events"), "all")],
                         value="active", allow_blank=False, id="alert-filter")
            yield Static(id="alert-count", classes="monitor-note")
            yield DataTable(id="alert-table", cursor_type="row", zebra_stripes=True)
            with VerticalScroll(id="alert-detail-scroll"):
                yield Static(id="alert-detail", classes="monitor-text")
            with Horizontal(classes="monitor-actions"):
                yield Button(self.t("標為已讀", "Acknowledge"), id="alert-ack")
                yield Button(self.t("重新整理", "Refresh"), id="alert-refresh")
            yield Footer()

    def on_mount(self):
        table = self.query_one("#alert-table", DataTable)
        for label in self.t(("時間", "主機", "事件", "狀態"), ("Time", "Host", "Event", "State")):
            table.add_column(label)
        self.refresh_events()
        table.focus()
        self.set_interval(3, self.refresh_events)

    def on_unmount(self):
        self.store.close()

    @on(Select.Changed, "#alert-filter")
    @on(Button.Pressed, "#alert-refresh")
    def refresh_clicked(self, event):
        event.stop()
        if self.is_mounted:
            self.refresh_events()

    def refresh_events(self):
        table = self.query_one("#alert-table", DataTable)
        selected = table.coordinate_to_cell_key(table.cursor_coordinate).row_key.value if table.row_count else None
        events = self.store.events(limit=200, active_only=self.query_one("#alert-filter", Select).value == "active")
        self.rows = {str(event["id"]): event for event in events}
        table.clear()
        for event in events:
            resolved = event.get("resolved_at") is not None or event.get("status") == "resolved"
            state = self.t("已恢復", "Resolved") if resolved else self.t("持續中", "Active")
            if event.get("acknowledged"):
                state += self.t(" · 已讀", " · Read")
            table.add_row(datetime.fromtimestamp(event["started_at"]).strftime("%m-%d %H:%M"),
                          str(event["host_id"]), event_label(event, self.language), state, key=str(event["id"]))
        if selected in self.rows:
            table.move_cursor(row=list(self.rows).index(selected), animate=False)
        self.query_one("#alert-count", Static).update(
            self.t(f"{len(events)} 個事件", f"{len(events)} events") if events else self.t("沒有符合條件的事件", "No matching events"))
        self.show_event()

    @on(DataTable.RowHighlighted, "#alert-table")
    def show_event(self):
        table = self.query_one("#alert-table", DataTable)
        if not table.row_count:
            self.query_one("#alert-detail", Static).update("")
            self.query_one("#alert-ack", Button).disabled = True
            return
        key = table.coordinate_to_cell_key(table.cursor_coordinate).row_key.value
        event = self.rows.get(key)
        if not event:
            return
        self.query_one("#alert-ack", Button).disabled = bool(event.get("acknowledged"))
        lines = [f"{event_label(event, self.language)} · {event.get('resource', '')}",
                 self.t("目前值", "Value") + f": {number(event.get('value'))}   " +
                 self.t("門檻", "Threshold") + f": {number(event.get('threshold'))}"]
        context = event.get("context") or {}
        gpu_rule = event.get("rule", "").startswith("gpu_")
        if gpu_rule and context.get("index") is not None:
            lines.append(f"GPU {context['index']}")
        for process in context.get("processes", context.get("top_processes", [])):
            memory_label = "VRAM" if gpu_rule else "RAM"
            lines.append(f"PID {process.get('pid')}  {plain(process.get('name', ''))}  "
                         f"CPU {number(process.get('cpu'), '%')}  {memory_label} {size(process.get('memory'))}")
            if process.get("command"):
                lines.append(plain(process["command"]))
        for key in ("detail", "error"):
            if context.get(key):
                lines.append(str(context[key]))
        self.query_one("#alert-detail", Static).update(Text("\n".join(lines)))

    @on(Button.Pressed, "#alert-ack")
    def acknowledge(self, event):
        event.stop()
        table = self.query_one("#alert-table", DataTable)
        if table.row_count:
            key = table.coordinate_to_cell_key(table.cursor_coordinate).row_key.value
            self.store.acknowledge(int(key))
            self.refresh_events()


class ConfirmProcessScreen(MonitorScreen):
    AUTO_FOCUS = "#process-cancel"
    DEFAULT_CSS = """
    ConfirmProcessScreen .monitor-dialog { width: 95%; max-width: 62; height: auto; padding: 1; }
    #process-confirm-target { height: auto; margin-bottom: 1; }
    """

    def __init__(self, process, label, language):
        super().__init__(language)
        self.process = process
        self.label = label

    def compose(self):
        with Vertical(classes="monitor-dialog") as dialog:
            dialog.border_title = self.label
            yield Static(Text(f"PID {self.process['pid']} · {plain(self.process.get('name', ''))}\n"
                              + plain(self.process.get("command", ""))), id="process-confirm-target")
            with Horizontal(classes="monitor-actions"):
                yield Button(self.t("取消", "Cancel"), id="process-cancel")
                yield Button(self.label, id="process-confirm", variant="error")

    @on(Button.Pressed)
    def choose(self, event):
        event.stop()
        self.dismiss(event.button.id == "process-confirm")


class ProcessScreen(MonitorScreen):
    DEFAULT_CSS = """
    #process-details-scroll { height: 1fr; }
    #process-detail-actions { grid-size: 3; height: 9; grid-gutter: 0 1; }
    #process-detail-actions Button { width: 100%; min-width: 8; margin: 0; }
    """

    def __init__(self, process, snapshot, language="zh-TW"):
        super().__init__(language)
        self.process = dict(process)
        self.snapshot = snapshot
        self.details = None

    def compose(self):
        with Vertical(classes="monitor-dialog") as dialog:
            dialog.border_title = f"PID {self.process['pid']} · {plain(self.process.get('name', ''))}"
            with VerticalScroll(id="process-details-scroll"):
                yield Static(self.t("讀取中…", "Reading…"), id="process-details", classes="monitor-text")
            yield Static(id="process-action-status", classes="monitor-error")
            with Grid(id="process-detail-actions"):
                for key, label in (
                    ("refresh", self.t("重新整理", "Refresh")),
                    ("suspend", self.t("暫停", "Suspend")), ("resume", self.t("繼續", "Resume")),
                    ("terminate", self.t("終止", "Terminate")), ("kill", self.t("強制結束", "Kill")),
                    ("priority-low", self.t("低優先", "Low")),
                    ("priority-normal", self.t("正常優先", "Normal")),
                    ("priority-high", self.t("高優先", "High")),
                ):
                    yield Button(label, id="process-op-" + key)
            yield Footer()

    def on_mount(self):
        self.load_details()

    @work(thread=True, exit_on_error=False, exclusive=True)
    def load_details(self):
        from .processes import ProcessError, inspect_process
        try:
            details = inspect_process(self.process["pid"], self.process.get("create_time"), self.snapshot)
        except ProcessError as error:
            self.app.call_from_thread(self.show_error, error)
            return
        if self.is_mounted:
            self.app.call_from_thread(self.show_details, details)

    def show_error(self, error):
        if self.is_mounted:
            messages = {
                "gone": ("程序已結束", "The process has exited"),
                "reused": ("選取的程序已結束，PID 已由其他程序使用", "The selected process has exited and its PID was reused"),
                "denied": ("權限不足；請以程序擁有者或管理員身分執行", "Permission denied; run as the process owner or administrator"),
                "protected": ("此程序無法從 Vital 操作", "This process cannot be controlled from Vital"),
                "invalid": ("請重新選取程序", "Select the process again"),
                "unsupported": ("此平台未提供這項操作", "This operation is unavailable on this platform"),
            }
            pair = messages.get(getattr(error, "kind", ""), (str(error), str(error)))
            self.query_one("#process-action-status", Static).update(Text(self.t(*pair)))

    def show_details(self, details):
        if not self.is_mounted:
            return
        self.details = details
        parent = details.get("parent") or {}
        parent_label = f"{parent.get('pid', '—')} {parent.get('name', '')}" if isinstance(parent, dict) else str(parent)
        lines = [
            self.t("指令", "Command") + ": " + plain(self.process.get("command") or " ".join(details.get("command") or [])),
            self.t("狀態", "State") + ": " + str(details.get("status", "—")),
            f"CPU {number(self.process.get('cpu'), '%')}   RAM {size(details.get('memory', self.process.get('memory')))}",
            self.t("上層程序", "Parent") + ": " + parent_label,
            self.t("已執行", "Elapsed") + ": " + number(details.get("elapsed"), "s", 0),
            self.t("優先等級", "Priority") + ": " + str(details.get("priority_name") or details.get("priority", "—")),
            self.t("執行檔", "Executable") + ": " + str(details.get("exe") or "—"),
            self.t("工作目錄", "Working directory") + ": " + str(details.get("cwd") or "—"),
        ]
        io = details.get("io") or {}
        if io:
            lines.append(f"I/O  {self.t('讀取', 'Read')} {size(io.get('read_bytes'))}  "
                         f"{self.t('寫入', 'Written')} {size(io.get('write_bytes'))}")
        threads = details.get("threads")
        if isinstance(threads, list):
            lines.append(self.t("執行緒", "Threads") + f": {details.get('thread_count', len(threads))}")
        elif threads is not None:
            lines.append(self.t("執行緒", "Threads") + f": {threads}")
        for gpu in details.get("gpu", []):
            lines.append(f"GPU {gpu.get('index', '—')}  VRAM {size(gpu.get('memory'))}  {gpu.get('name', '')}")
        files = details.get("files", [])
        if files:
            lines.append("\n" + self.t("開啟的檔案", "Open files"))
            lines.extend(str(row.get("path", row)) if isinstance(row, dict) else str(row) for row in files[:30])
        connections = details.get("connections", [])
        if connections:
            lines.append("\n" + self.t("連線", "Connections"))
            for row in connections[:20]:
                local = ":".join(map(str, row.get("local", []))) or "—"
                remote = ":".join(map(str, row.get("remote", []))) or "—"
                lines.append(f"{local} → {remote}  {row.get('status', '')}")
        errors = details.get("errors", {})
        if errors:
            lines.append("\n" + self.t("讀取狀態", "Read status"))
            if isinstance(errors, dict):
                lines.extend(f"{key}: {value}" for key, value in errors.items())
            else:
                for error in errors:
                    detail = self.t("權限不足，請以程序擁有者或管理員執行", "Permission denied; run as owner or administrator") if error.get("kind") == "denied" else error.get("message", "")
                    lines.append(f"{error.get('field')}: {detail}")
        controllable = bool(details.get("can_control", True))
        for button in self.query("#process-detail-actions Button"):
            if button.id != "process-op-refresh":
                button.disabled = not controllable
        self.query_one("#process-op-suspend", Button).disabled = not controllable or details.get("status") == "stopped"
        self.query_one("#process-op-resume", Button).disabled = not controllable or details.get("status") != "stopped"
        self.query_one("#process-details", Static).update(Text("\n".join(lines)))
        self.query_one("#process-action-status", Static).update("")

    @on(Button.Pressed, "#process-op-refresh")
    def refresh_details(self, event):
        event.stop()
        self.load_details()

    @on(Button.Pressed)
    def operate(self, event):
        key = event.button.id or ""
        if not key.startswith("process-op-") or key == "process-op-refresh":
            return
        event.stop()
        action = key.removeprefix("process-op-")
        self.app.push_screen(ConfirmProcessScreen(self.process, str(event.button.label), self.language),
                             lambda confirmed: self.perform(action) if confirmed else None)

    def perform(self, action):
        from .processes import ProcessError, control_process
        priority = action.removeprefix("priority-") if action.startswith("priority-") else None
        try:
            result = control_process(self.process["pid"], self.process.get("create_time"),
                                     "priority" if priority else action, priority=priority)
        except ProcessError as error:
            self.show_error(error)
            return
        self.app.notify(self.t("操作已送出", "Action sent") + f" · PID {self.process['pid']}")
        if action in ("kill", "terminate"):
            self.dismiss()
        else:
            self.load_details()
