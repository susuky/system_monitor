"""Keyboard-first terminal dashboard for local system resources."""

from __future__ import annotations

from collections import deque
from copy import deepcopy
from datetime import datetime
from functools import lru_cache, partial
from ipaddress import ip_address
import math
import os
from pathlib import Path
import platform
import shlex
import sqlite3
import subprocess
import threading
import time

import psutil
from rich.table import Table
from rich.text import Text
from rich.style import Style
from textual.renderables.digits import Digits
from textual import events, on, work
from textual.app import App, ComposeResult
from textual.binding import Binding
from textual.coordinate import Coordinate
from textual.containers import Grid, Horizontal, Vertical, VerticalScroll
from textual.screen import ModalScreen, Screen
from textual.widgets import Button, Checkbox, ContentSwitcher, DataTable, Footer, Input, Static, Tab, Tabs
from textual.worker import Worker, WorkerState

from .collector import Collector, vllm_launch_command
from .formatting import memory_speed, number, size
from .widgets import CommandDataTable, PlainDataTable
from .settings import DEFAULT_SETTINGS, SettingsError, SettingsWatcher, load_settings, save_language, translate_status
from .processes import process_location, process_tree
from . import swap as swap_ops


CYAN = "#52ded6"
MINT = "#aff5cf"
AMBER = "#ffcf70"
MUTED = "#a3b5c5"
RED = "#ff9393"
SPARK_BLOCKS = " ▁▂▃▄▅▆▇█"
SYSTEM = platform.system()
PROCESS_TABLES = {"overview-processes", "process-table"}
CPU_TIMES = ("user", "system", "iowait", "irq", "softirq", "steal", "idle")
CPU_COLUMNS = ("cpu_id", "core", "socket", "node", "busy", *CPU_TIMES)
DESCENDING_COLUMNS = {
    "cpu", "memory", "gpu", "gpu_utilization", "host_memory", "busy", "used", "free", "total", "percent",
    "read_rate", "write_rate", "read_iops", "write_iops", "busy_percent", "receive", "send",
    "recv_rate", "send_rate", "received", "sent",
}


def clean(value):
    """Keep terminal controls and multiline process arguments out of cell content."""
    return " ".join("".join(c for c in str(value) if c.isprintable() or c.isspace()).split())


def clean_command(value):
    """Preserve exact line breaks and Unicode joiners in selectable commands."""
    text = str(value).replace("\r\n", "\n").replace("\r", "\n").replace("\t", " ")
    return "".join(c for c in text if c.isprintable() or c in "\n\u200c\u200d")


def meter(percent, width=12, color=CYAN):
    if percent is None:
        return Text("—", style=MUTED)
    filled = round(max(0, min(100, percent)) * width / 100)
    return Text.assemble(("▮" * filled, color), ("▮" * (width - filled), "#344657"))


def text_table(headers, rows, widths):
    """Fixed-width, single-line cells for the frequently refreshed summary panels."""
    result = Text()
    for row_index, values in enumerate((headers, *rows)):
        if row_index:
            result.append("\n")
        for index, (value, width) in enumerate(zip(values, widths)):
            if index:
                result.append("  ")
            cell = value.copy() if isinstance(value, Text) else Text(clean(value))
            cell.truncate(max(1, width), overflow="ellipsis")
            cell.pad_right(max(0, width - cell.cell_len))
            if not row_index:
                cell.stylize(MUTED)
            result.append_text(cell)
    return result


def metric(value, values, width, color):
    """Fixed 0–100% history beside the current value; no plotting dependency."""
    value_text = number(value, "%")
    value_width = Digits.get_width("100.0%") + 2
    lines = [segment.text for segment in Digits(value_text).render(Style(color=color, bold=True))
             if segment.text != "\n"]
    if width < value_width + 12:
        lines = [value_text, "", ""]
        value_width = len("100.0%") + 1
    plot_width = max(1, min(90, width - value_width - 5))
    points = list(values)[-plot_width:]
    points = [None] * (plot_width - len(points)) + points
    levels = [None if point is None else round(max(0, min(100, point)) * 24 / 100) for point in points]
    rows = []
    for row, label in enumerate(("100", " 50", "  0")):
        left = Text(lines[row], style=f"bold {color}")
        left.pad_right(max(0, value_width - left.cell_len))
        cells = []
        for level in levels:
            filled = 0 if level is None else max(0, min(8, level - (2 - row) * 8))
            cells.append(SPARK_BLOCKS[filled] if filled else ("▁" if row == 2 and level == 0 else " "))
        rows.append(Text.assemble(left, (label + "┤", MUTED), ("".join(cells), color)))
    return Text("\n").join(rows)


def memory_segments(memory):
    """Disjoint htop-style portions; Linux cached already includes shared RAM."""
    if memory["cached"] is None:
        return memory["used"], None, None, memory["free"]
    shared = min(memory["cached"], memory["shared"] or 0)
    cached = memory["cached"] - shared + (memory["buffers"] or 0)
    used = max(0, memory["total"] - memory["free"] - cached - shared)
    return used, shared, cached, memory["free"]


def memory_meter(memory, width):
    result = Text()
    boundary = 0
    consumed = 0
    for value, color in zip(memory_segments(memory), (MINT, CYAN, AMBER, "#344657")):
        consumed += value or 0
        end = min(width, round(consumed / memory["total"] * width)) if memory["total"] else width
        result.append("▮" * max(0, end - boundary), style=color)
        boundary = end
    return result


def aligned(left, right, width):
    """Align two single-line fields without a Rich table layout pass."""
    right.truncate(width, overflow="ellipsis")
    left.truncate(max(0, width - right.cell_len - 1), overflow="ellipsis")
    left.pad_right(max(0, width - left.cell_len - right.cell_len))
    left.append_text(right)
    return left


@lru_cache(maxsize=4096)
def short_command(command, name):
    if SYSTEM == "Windows":
        return clean(command or name)
    try:
        parts = shlex.split(command)
    except ValueError:
        return clean(command or name)
    if not parts:
        return clean(name)
    parts[0] = Path(parts[0]).name
    return clean(" ".join(parts))


class DashboardScreen(Screen):
    def on_screen_resume(self):
        self.call_after_refresh(self.app.draw)

    def _forward_event(self, event):
        # Footer keys act on mouse-down and table rows consume clicks.
        if isinstance(event, (events.MouseDown, events.MouseUp, events.Click)) and event.button == 3:
            if isinstance(event, events.Click):
                self.app.action_quit()
            return
        super()._forward_event(event)


class ResizingPanel(VerticalScroll):
    def on_resize(self):
        # Wait for the content's actual width, including while paused and on
        # Jetson where the GPU process table is hidden.
        self.call_after_refresh(self.app.draw)


class CommandScreen(ModalScreen):
    DEFAULT_CSS = """
    CommandScreen { align: center middle; background: #10151c 85%; }
    #command-dialog { width: 90%; height: 85%; border: solid #52ded6;
                      background: #10151c; border-title-color: #52ded6; }
    #command-scroll { height: 1fr; padding: 0 1; overflow-x: hidden; }
    #command-text, #command-location { height: auto; }
    #command-location { margin-top: 1; }
    CommandScreen .screen--selection { background: #52ded6; color: #10151c; }
    """

    def __init__(self, title, command, language, kill_target=None, *, location=None):
        super().__init__()
        self.command_title = title
        self.command = command
        self.kill_target = kill_target
        self.location = location
        self._bindings.key_to_bindings["escape"] = [
            Binding("escape", "dismiss", "Back" if language == "en" else "返回", key_display="Esc")
        ]
        self._bindings.key_to_bindings["ctrl+c"] = [
            Binding("ctrl+c", "copy_text", "Copy" if language == "en" else "複製", key_display="Ctrl+C")
        ]
        if kill_target is not None:
            self._bindings.key_to_bindings["k"] = [
                Binding("k", "app.kill_process", "Kill" if language == "en" else "強制結束", key_display="K")
            ]

    def compose(self) -> ComposeResult:
        with Vertical(id="command-dialog") as dialog:
            dialog.border_title = self.command_title
            with VerticalScroll(id="command-scroll"):
                yield Static(Text(self.command, overflow="fold", no_wrap=False), id="command-text")
                if self.location:
                    yield Static(self.location, id="command-location")
            yield Footer()

    def on_mount(self):
        self.query_one("#command-scroll").focus()

    def _forward_event(self, event):
        # A terminal may coalesce drag motion. Use the release position as well
        # as intermediate motion to preserve the user's exact selection.
        if (isinstance(event, (events.MouseMove, events.MouseUp)) and not event.is_forwarded
                and self._selecting and self._select_start
                and (isinstance(event, events.MouseMove) or event.button == 1)):
            widget, offset = self.get_widget_and_offset_at(event.screen_x, event.screen_y)
            if widget is self._select_start[0] and widget.id in {"command-text", "command-location"} and offset is not None:
                self._select_end = (widget, event.screen_offset, offset)
                widget.selection_updated(self.selections.get(widget))
        super()._forward_event(event)

    def action_copy_text(self):
        self.app.copy_to_clipboard(self.get_selected_text() or self.command)

    def on_click(self, event):
        if event.button == 3:
            widget, _ = self.get_widget_at(event.screen_x, event.screen_y)
            if widget.id not in {"command-text", "command-location"} or "offset" not in event.style.meta:
                event.stop()
                self.dismiss()


class KillScreen(ModalScreen[bool]):
    AUTO_FOCUS = "#kill-cancel"
    BINDINGS = [Binding("escape", "dismiss(False)", show=False)]
    DEFAULT_CSS = """
    KillScreen { align: center middle; background: #10151c 85%; }
    #kill-dialog { width: 95%; max-width: 52; height: auto; padding: 1;
                   border: solid #ff9393; border-title-color: #ff9393; background: #10151c; }
    #kill-target { height: 1; margin-bottom: 1; }
    #kill-actions { height: 3; align-horizontal: right; }
    """

    def __init__(self, pid, name):
        super().__init__()
        self.target = Text(f"PID {pid}  ·  {clean(name) or '—'}", overflow="ellipsis", no_wrap=True)

    def compose(self) -> ComposeResult:
        t = self.app.t
        with Vertical(id="kill-dialog") as dialog:
            dialog.border_title = t("強制結束程序？", "Kill process?")
            yield Static(self.target, id="kill-target")
            with Horizontal(id="kill-actions"):
                yield Button(t("取消", "Cancel"), id="kill-cancel")
                yield Button(t("強制結束", "Kill"), id="kill-confirm")

    @on(Button.Pressed)
    def choose(self, event):
        self.dismiss(event.button.id == "kill-confirm")


class SystemMonitorApp(App):
    TITLE = "vital"
    ENABLE_COMMAND_PALETTE = False
    CSS = """
    Screen { background: #10151c; color: #e8eff6; }
    #top-bar { height: 1; background: #171f29; }
    #top-line { height: 1; width: 1fr; padding: 0 1; background: #171f29; }
    #tools-menu { height: 1; min-width: 9; width: 9; padding: 0; margin: 0; }
    #alert-indicator { height: 1; min-width: 4; width: 4; padding: 0; margin: 0; color: #ffcf70; display: none; }
    Tabs { height: 2; background: #10151c; }
    Tab { color: #a3b5c5; padding: 0 2; }
    Tab.-active { color: #10151c; background: #52ded6; text-style: bold; }
    Underline > .underline--bar { color: #52ded6; }
    #summary { grid-size: 4; grid-gutter: 0; height: 6; }
    .summary { border: solid #455766; padding: 0 1; height: 6; border-title-color: #a3b5c5; }
    #summary-cpu { border-subtitle-align: right; border-subtitle-color: #52ded6; }
    #summary-memory { border-subtitle-align: right; border-subtitle-color: #aff5cf; }
    #quick-stats { display: none; height: 1; padding: 0 1; background: #171f29; }
    #content { height: 1fr; }
    #overview { overflow: hidden hidden; }
    #overview-top { height: 21; }
    #overview-bottom { height: 1fr; min-height: 7; }
    .panel { border: solid #455766; padding: 0 1; border-title-color: #52ded6; border-title-style: bold; }
    #cpu-panel, #process-panel { width: 2fr; }
    #gpu-panel, #filesystem-panel { width: 1fr; }
    #gpu-panel, #filesystem-panel { scrollbar-gutter: stable; }
    #cores, #gpu-overview, #filesystems, #cpu-detail-summary, #gpu-detail, #hardware-detail { height: auto; }
    #overview-disk-throughput { height: 2; }
    #storage-disk-throughput { height: 3; margin-top: 1; }
    #core-scroll { height: 1fr; overflow-x: hidden; }
    #core-footer { height: 2; border-top: solid #344657; color: #a3b5c5; }
    #core-controls { height: 1; align-horizontal: right; margin-bottom: 1; }
    #core-controls Button, #core-controls Checkbox { height: 1; min-width: 14; padding: 0 1; }
    #cpu-controls, #process-controls { height: 3; }
    Button { min-width: 14; height: 3; margin: 0 1 0 0; background: #20303e; color: #e8eff6; border: none; }
    Button:focus { background: #335564; text-style: bold; }
    #kill-actions Button { min-width: 10; }
    #kill-confirm { background: #702c36; margin-right: 0; }
    #kill-confirm:focus { background: #a44350; }
    Checkbox { background: #10151c; border: none; height: 3; padding: 0; }
    Input { height: 3; border: solid #344657; background: #171f29; }
    Input:focus { border: solid #52ded6; }
    #search { width: 1fr; }
    #overview-search { height: 1; border: none; padding: 0 1; margin-bottom: 1; width: 1fr; }
    #overview-process-controls { height: 2; }
    #overview-process-count { width: auto; color: #a3b5c5; padding: 0 1; }
    #process-count { width: auto; padding: 1; }
    #process-command-scroll, #gpu-command-scroll, #network-command-scroll {
        height: 4; border-top: solid #344657; padding: 0 1;
    }
    #process-command, #gpu-command, #network-command { height: auto; }
    #gpu-stats { height: auto; max-height: 50%; }
    #gpu-processes { min-height: 4; }
    DataTable { height: 1fr; background: #10151c; scrollbar-size: 1 1; }
    CommandDataTable { scrollbar-size-horizontal: 0; }
    DataTable > .datatable--header { background: #171f29; color: #a3b5c5; text-style: bold; }
    DataTable > .datatable--cursor { background: #24414d; color: #f1ffff; }
    DataTable > .datatable--odd-row { background: #141c25; }
    #cpu-detail-summary { padding: 1; }
    #cpu-detail-table { height: 1fr; }
    #storage { padding: 0 1; }
    #storage-network-processes { height: 8; }
    #network-process-status { height: auto; color: #a3b5c5; }
    #storage-filesystems { height: 12; }
    #storage-io { height: 12; }
    #storage-network { height: 14; }
    .section-label { height: 1; color: #52ded6; text-style: bold; margin-top: 1; }
    #hardware { padding: 1 2; }
    Footer { background: #171f29; }
    FooterKey > .footer-key--key { background: #20303e; color: #52ded6; }
    .narrow #summary { grid-size: 2; height: 12; }
    .narrow #overview { overflow-y: auto; }
    .narrow #overview-top, .narrow #overview-bottom { layout: vertical; height: auto; }
    .narrow #cpu-panel, .narrow #process-panel, .narrow #gpu-panel, .narrow #filesystem-panel { width: 1fr; }
    .narrow #cpu-panel { height: 22; }
    .narrow #gpu-panel { height: 21; }
    .narrow #process-panel { height: 16; }
    .narrow #filesystem-panel { height: 10; }
    .narrow #process-count { display: none; }
    .compact #summary, .phone #summary { display: none; }
    .compact #quick-stats, .phone #quick-stats { display: block; }
    .phone #quick-stats { height: 2; }
    .phone Tab { padding: 0 1; }
    .phone #sort-cpu, .phone #sort-memory { min-width: 7; width: 7; }
    .phone #cpu-panel { height: 13; }
    .phone #gpu-panel { height: 16; }
    .phone #core-controls Button, .phone #core-controls Checkbox { min-width: 10; padding: 0; }
    """
    BINDINGS = [
        Binding("ctrl+c", "quit", "離開", show=False, priority=True),
        Binding("b", "core_order", "核心排序", show=False),
        Binding("escape", "clear_search", "清除搜尋", show=False),
        *[Binding(str(i), f"page('{name}')", name, show=False) for i, name in enumerate(
            ("overview", "cpu", "processes", "gpu", "storage", "hardware"), 1)],
    ]

    def get_driver_class(self):
        driver_class = super().get_driver_class()
        if os.name != "nt":
            from .terminal import LinuxMouseDriver
            from textual.drivers.linux_driver import LinuxDriver

            if driver_class is LinuxDriver:
                return LinuxMouseDriver
        return driver_class

    def __init__(self, interval=1.0, language="zh-TW", demo_gpus=0, settings=None):
        super().__init__()
        self.language = language
        self.interval = interval
        self.demo_gpus = demo_gpus
        self.settings = deepcopy(DEFAULT_SETTINGS if settings is None else settings)
        self.settings.update(language=language, interval=interval)
        self.tree_mode = False
        self.recording_error = None
        self._tool_target = None
        self.snapshot = None
        self.latest = None
        self.sampling_error = None
        self.paused = False
        self.hot_first = False
        self.busy_only = False
        self.table_sorts: dict[str, tuple[str, bool]] = {}
        self._search_on_process_page = False
        self.stop_sampling = threading.Event()
        self.cpu_history = deque(maxlen=90)
        self.gpu_history = {}
        self.disk_history = deque(maxlen=90)
        self.table_cache = {}
        self.table_signatures = {}
        self.table_selection = {}
        self.table_scroll = {}
        self.overview_cursor_key = None
        self.overview_selected = False
        self.filesystem_mounts = ()
        self.swap_clear_running = False
        self.swap_clear_status = ""

    def update_text(self, identifier, content, *, layout=False):
        widget = self.query_one(f"#{identifier}", Static)
        if widget.content != content:
            widget.update(content, layout=layout)

    def update_block(self, identifier, content):
        """Reflow a variable-height panel only when its rendered height changes."""
        widget = self.query_one(f"#{identifier}", Static)
        if widget.content != content:
            widget.update(content, layout=False)
        if widget.content_size.width:
            height = widget.get_content_height(widget.parent.size, self.size, widget.content_size.width)
            widget.styles.height = height + widget.styles.gutter.height

    def t(self, zh, en):
        return en if self.language == "en" else zh

    def check_action(self, action, parameters):
        # Let the modal's copy binding handle Ctrl+C before the app's quit action.
        return not (action == "quit" and isinstance(self.screen, CommandScreen))

    def status(self, text):
        return translate_status(text or "", self.language)

    def pages(self):
        return (("overview", self.t("概覽", "Overview")), ("cpu", "CPU"),
                ("processes", self.t("程序", "Processes")), ("gpu", "GPU"),
                ("storage", self.t("磁碟 / 網路", "Disk / Network")), ("hardware", self.t("硬體", "Hardware")))

    def navigation_labels(self, phone):
        if phone:
            return self.t(("概覽", "CPU", "程序", "GPU", "I/O", "硬體"),
                          ("Home", "CPU", "Proc", "GPU", "I/O", "Info"))
        return tuple(label for _, label in self.pages())

    def update_navigation(self, width=None):
        phone = (self.size.width if width is None else width) < 60
        for i, ((name, _), label) in enumerate(zip(self.pages(), self.navigation_labels(phone)), 1):
            self.query_one(f"#tab-{name}", Tab).label = f"{i}{'' if phone else ' '}{label}"
        self.query_one("#sort-cpu", Button).label = "CPU ↓" if phone else "CPU% ↓"
        self.query_one("#sort-memory", Button).label = "RAM ↓" if phone else self.t("記憶體 ↓", "Memory ↓")

    def get_default_screen(self):
        return DashboardScreen(id="_default")

    def compose(self) -> ComposeResult:
        with Horizontal(id="top-bar"):
            yield Static(self.t("讀取系統資料…", "Reading system data…"), id="top-line")
            yield Button("!0", id="alert-indicator")
            yield Button(self.t("F2 工具", "F2 Tools"), id="tools-menu")
        yield Tabs(*[Tab(f"{i} {label}", id=f"tab-{name}") for i, (name, label) in enumerate(self.pages(), 1)], id="navigation")
        yield Static(id="quick-stats")
        with Grid(id="summary"):
            for name in ("cpu", "memory", "gpu", "network"):
                yield Static(id=f"summary-{name}", classes="summary")
        with ContentSwitcher(initial="overview", id="content"):
            with ResizingPanel(id="overview"):
                with Horizontal(id="overview-top"):
                    with Vertical(id="cpu-panel", classes="panel"):
                        with Horizontal(id="core-controls"):
                            yield Button(id="core-sort")
                            yield Checkbox(id="core-busy")
                        with VerticalScroll(id="core-scroll"):
                            yield Static(id="cores")
                        yield Static(id="core-footer")
                    with VerticalScroll(id="gpu-panel", classes="panel"):
                        yield Static(id="gpu-overview")
                with Horizontal(id="overview-bottom"):
                    with Vertical(id="process-panel", classes="panel"):
                        with Horizontal(id="overview-process-controls"):
                            yield Input(id="overview-search")
                            yield Static(id="overview-process-count")
                        yield CommandDataTable(id="overview-processes", zebra_stripes=True, cursor_type="row", fixed_columns=1)
                    with ResizingPanel(id="filesystem-panel", classes="panel"):
                        yield Static(id="overview-disk-throughput")
                        yield Static(id="filesystems")
            with Vertical(id="cpu"):
                yield Static(id="cpu-detail-summary")
                with Horizontal(id="cpu-controls"):
                    yield Button(id="detail-core-sort")
                    yield Checkbox(id="detail-core-busy")
                yield PlainDataTable(id="cpu-detail-table", zebra_stripes=True, cursor_type="row")
            with Vertical(id="processes"):
                with Horizontal(id="process-controls"):
                    yield Input(id="search")
                    yield Button("CPU% ↓", id="sort-cpu")
                    yield Button(id="sort-memory")
                    yield Static(id="process-count")
                yield CommandDataTable(id="process-table", zebra_stripes=True, cursor_type="row", fixed_columns=1)
                with VerticalScroll(id="process-command-scroll"):
                    yield Static(id="process-command")
            with Vertical(id="gpu", classes="panel"):
                with ResizingPanel(id="gpu-stats"):
                    yield Static(id="gpu-detail")
                yield CommandDataTable(id="gpu-processes", zebra_stripes=True, cursor_type="row", fixed_columns=1)
                with VerticalScroll(id="gpu-command-scroll"):
                    yield Static(id="gpu-command")
            with ResizingPanel(id="storage"):
                yield Static(id="storage-disk-throughput")
                yield Static(id="network-process-label", classes="section-label")
                yield Static(id="network-process-status")
                yield CommandDataTable(id="storage-network-processes", zebra_stripes=True, cursor_type="row", fixed_columns=1)
                with VerticalScroll(id="network-command-scroll"):
                    yield Static(id="network-command")
                yield Static(id="storage-label", classes="section-label")
                yield PlainDataTable(id="storage-filesystems", zebra_stripes=True, cursor_type="row")
                yield Static(classes="section-label", id="io-label")
                yield PlainDataTable(id="storage-io", zebra_stripes=True, cursor_type="row")
                yield Static(id="network-label", classes="section-label")
                yield PlainDataTable(id="storage-network", zebra_stripes=True, cursor_type="row")
            with VerticalScroll(id="hardware"):
                yield Static(id="hardware-detail")
        yield Footer()

    def column_sort(self, identifier):
        return self.table_sorts.get("process-table" if identifier == "overview-processes" else identifier)

    def sort_heading(self, identifier, key, label):
        order = self.column_sort(identifier)
        if order and order[0] == key:
            return label + (" ↓" if order[1] else " ↑")
        return label

    def sorted_rows(self, identifier, rows, value_for):
        order = self.column_sort(identifier)
        if order is None:
            return rows
        column, descending = order

        def sort_value(row):
            value = value_for(row, column)
            if isinstance(value, str):
                value = value.casefold() or None
            # Missing measurements stay below real values in either direction.
            return (value is not None if descending else value is None, value)

        return sorted(rows, key=sort_value, reverse=descending)

    @on(DataTable.HeaderSelected)
    def header_selected(self, event):
        self.action_sort_column(event.data_table.id, event.column_key.value)

    def action_sort_column(self, identifier, key):
        descending = key in DESCENDING_COLUMNS or (identifier == "cpu-detail-table" and key in CPU_TIMES)
        order = self.column_sort(identifier)
        if order == (key, descending):
            order = (key, not descending)
        elif order == (key, not descending):
            order = None
        else:
            order = (key, descending)
        self.set_table_sort(identifier, order)

    def set_table_sort(self, identifier, order):
        group = "process-table" if identifier == "overview-processes" else identifier
        if order is None:
            self.table_sorts.pop(group, None)
        else:
            self.table_sorts[group] = order
        for table_id in PROCESS_TABLES if group == "process-table" else (identifier,):
            if columns := self.table_signatures.get(table_id):
                table = self.query_one(f"#{table_id}", PlainDataTable)
                table.set_header_labels((key, self.sort_heading(table_id, key, label)) for key, label, _ in columns)
        if identifier == "cpu-detail-table":
            self.update_core_order_labels()
        self.draw()

    def configure_table(self, identifier, columns):
        table = self.query_one(f"#{identifier}", DataTable)
        signature = tuple(columns)
        if self.table_signatures.get(identifier) == signature:
            return
        self.table_scroll[identifier] = table.scroll_offset
        if table.row_count and table.is_valid_coordinate(table.cursor_coordinate):
            self.table_selection[identifier] = table.coordinate_to_cell_key(table.cursor_coordinate).row_key.value
        table.clear(columns=True)
        self.table_cache.pop(identifier, None)
        for key, label, width in columns:
            heading = self.sort_heading(identifier, key, label)
            table.add_column(heading, key=key, width=max(width, Text(label).cell_len + 2) if width else None)
        self.table_signatures[identifier] = signature

    def update_core_order_labels(self):
        label = self.t("依使用率 ↓", "Usage ↓") if self.hot_first else self.t("依核心編號", "Core ID")
        self.query_one("#core-sort", Button).label = label
        order = self.column_sort("cpu-detail-table")
        if order:
            label = self.query_one("#cpu-detail-table", DataTable).columns[order[0]].label
        self.query_one("#detail-core-sort", Button).label = label

    def apply_language(self):
        self.update_navigation()
        self.query_one('#tools-menu', Button).label = self.t('F2 工具', 'F2 Tools')
        self.query_one("#alert-indicator", Button).tooltip = self.t("進行中的警報", "Active alerts")
        for identifier, title in (("cpu-panel", self.t("CPU 核心", "CPU cores")), ("gpu-panel", "GPU"),
                                  ("process-panel", self.t("程序", "Processes")), ("filesystem-panel", self.t("磁碟", "Disks")),
                                  ("summary-cpu", "CPU"), ("summary-memory", self.t("記憶體", "Memory")),
                                  ("summary-gpu", "GPU"), ("summary-network", self.t("網路", "Network"))):
            self.query_one(f"#{identifier}").border_title = title
        for name in ("core-busy", "detail-core-busy"):
            self.query_one(f"#{name}", Checkbox).label = self.t("僅顯示 >1%", "Busy >1%")
        for name in ("search", "overview-search"):
            field = self.query_one(f"#{name}", Input)
            field.placeholder = self.t("搜尋程序 / PID / 使用者", "Search process / PID / user")
            field.tooltip = self.t("搜尋名稱、指令、PID 或使用者", "Search name, command, PID or user")
        for table in self.query(CommandDataTable):
            table._bindings.key_to_bindings["enter"] = [
                Binding("enter", "select_cursor", self.t("完整指令", "Full command"), key_display="Enter")
            ]
            if table.id in PROCESS_TABLES:
                table._bindings.key_to_bindings["k"] = [
                    Binding("k", "app.kill_process", self.t("強制結束", "Kill"), key_display="K")
                ]
        for identifier, label in (("storage-label", self.t("磁碟容量", "Disk capacity")),
                                  ("io-label", self.t("磁碟 I/O", "Disk I/O")),
                                  ("network-label", self.t("網路介面", "Network interfaces"))):
            self.query_one(f"#{identifier}", Static).update(label)
        headings = (
            ("cpu-detail-table", CPU_COLUMNS,
             ("CPU", "Core", "Socket", "NUMA", self.t("使用率%", "Busy%"), "user%", "sys%", "iowait%", "irq%", "DPC%" if SYSTEM == "Windows" else "soft%", "steal%", "idle%")),
            ("storage-filesystems", ("mountpoint", "device", "fstype", "used", "free", "total", "percent"),
             self.t(("掛載點", "裝置", "格式", "已用", "剩餘", "總計", "使用率%"), ("Mount", "Device", "Type", "Used", "Free", "Total", "Used%"))),
            ("storage-io", ("name", "read_rate", "write_rate", "read_iops", "write_iops", "busy_percent"),
             self.t(("裝置", "讀取/s", "寫入/s", "讀 IOPS", "寫 IOPS", "忙碌%"), ("Device", "Read/s", "Write/s", "Read IOPS", "Write IOPS", "Busy%"))),
            ("storage-network", ("name", "up", "recv_rate", "send_rate", "received", "sent", "addresses"),
             self.t(("介面", "狀態", "接收/s", "傳送/s", "累計接收", "累計傳送", "位址"), ("Interface", "State", "Receive/s", "Send/s", "Received", "Sent", "Address"))),
        )
        for identifier, keys, labels in headings:
            self.configure_table(identifier, [(key, label, None) for key, label in zip(keys, labels)])
        self.update_core_order_labels()
        for key, action, label in (("q", "quit", self.t("離開", "Quit")), ("space", "pause", self.t("暫停/恢復", "Pause/Resume")),
                                   ("slash", "search", self.t("搜尋", "Search")), ("c", "sort_cpu", self.t("CPU 排序", "Sort CPU")),
                                   ("m", "sort_memory", self.t("記憶體排序", "Sort memory")), ("l", "language", self.t("English", "繁體中文")),
                                   ("f2", "tools", self.t("工具", "Tools")), ("v", "swap_details", "Swap"), ("h", "history", self.t("歷史", "History")),
                                   ("a", "alerts", self.t("警報", "Alerts")), ("s", "settings", self.t("設定", "Settings")),
                                   ("d", "inspect_process", self.t("診斷", "Details")), ("t", "tree", self.t("程序樹", "Tree")),
                                   ("w", "web", self.t("網頁", "Web")), ("question_mark", "help", self.t("快捷鍵", "Keys"))):
            # bind() appends, leaving the original description first in the footer.
            self._bindings.key_to_bindings[key] = [Binding(key, action, label,
                show=key in ("q", "space", "slash", "f2", "d", "h", "a", "l"))]
        self.refresh_bindings()
        self.draw()

    def on_mount(self):
        self.default_screen.set_class(self.size.width < 110, "narrow")
        self.default_screen.set_class(self.size.width < 60, "phone")
        self.default_screen.set_class(self.size.height < 32, "compact")
        self.apply_language()
        self.query_one("#overview" if self.size.width < 60 else "#overview-processes").focus(scroll_visible=False)
        self.collect()

    @work(thread=True, exit_on_error=False)
    def collect(self):
        collector = Collector(demo_gpus=self.demo_gpus)
        from .history import MonitoringSession
        monitoring = None
        configured = self.settings
        watcher = SettingsWatcher()
        saved_interval = self.interval
        try:
            saved_interval = load_settings()["interval"]
            monitoring = MonitoringSession(settings=configured, path=configured.get("history_path"))
        except (OSError, ValueError, sqlite3.Error) as error:
            self.recording_error = str(error)
            self.call_from_thread(self.notify, self.t("歷史記錄無法啟動：", "Could not start recording: ") + str(error), severity="error")
        try:
            while not self.stop_sampling.is_set():
                started = time.monotonic()
                try:
                    changed_settings = watcher.poll()
                    if changed_settings is not None:
                        persisted_interval = changed_settings["interval"]
                        if persisted_interval == saved_interval:
                            changed_settings["interval"] = self.interval
                        saved_interval = persisted_interval
                        self.call_from_thread(self.apply_settings, changed_settings)
                except SettingsError as error:
                    self.call_from_thread(self.notify, self.t("設定無法套用：", "Could not apply settings: ") + str(error), severity="error")
                data = collector.sample()
                if monitoring is not None:
                    try:
                        if self.settings is not configured:
                            monitoring.configure(self.settings)
                            configured = self.settings
                        host_id = "demo:" + data["hostname"] if self.demo_gpus else "local"
                        new_events = monitoring.ingest(data, host_id=host_id)
                        if new_events:
                            self.call_from_thread(self.notify_events, new_events)
                        active_count = monitoring.store.event_count(active_only=True)
                        self.call_from_thread(self.set_alert_count, active_count)
                        self.recording_error = None
                    except (OSError, ValueError, sqlite3.Error) as error:
                        if self.recording_error != str(error):
                            self.call_from_thread(self.notify, self.t("歷史記錄失敗：", "Recording failed: ") + str(error), severity="error")
                        self.recording_error = str(error)
                if self.stop_sampling.is_set():
                    break
                self.call_from_thread(self.accept_snapshot, data)
                self.stop_sampling.wait(max(0.05, self.interval - (time.monotonic() - started)))
        finally:
            collector.close()
            if monitoring is not None:
                monitoring.close()

    def on_worker_state_changed(self, event: Worker.StateChanged):
        if self.is_running and event.state == WorkerState.ERROR:
            self.sampling_error = clean(event.worker.error)
            self.draw_error()

    def draw_error(self):
        self.query_one("#top-line", Static).update(Text(
            self.t("資料讀取失敗：", "Could not read system data: ") + self.status(self.sampling_error), style=RED))

    def on_unmount(self):
        self.stop_sampling.set()

    def action_quit(self):
        if self.swap_clear_running:
            self.notify(self.t("Swap 正在清除，完成後即可關閉 Vital。", "Swap is clearing; you can quit when it finishes."))
            return
        self.stop_sampling.set()
        self.exit()

    def accept_snapshot(self, data):
        if not self.is_running:
            return
        self.sampling_error = None
        self.latest = data
        if self.paused:
            return
        new_sample = self.snapshot is None or data["timestamp"] != self.snapshot["timestamp"]
        self.snapshot = data
        disk = data.get("disk_throughput", {})
        histories = [(self.cpu_history, data["cpu"]["percent"]),
                     (self.disk_history, (disk.get("read_rate"), disk.get("write_rate")))]
        current_gpus = set()
        for gpu in data["gpus"]:
            key = gpu.get("uuid") or gpu["index"]
            current_gpus.add(key)
            history = self.gpu_history.setdefault(key, deque(maxlen=90))
            histories.append((history, gpu["utilization"]))
        for history, value in histories:
            if not new_sample and history:
                history[-1] = value
            else:
                history.append(value)
        for key in self.gpu_history.keys() - current_gpus:
            del self.gpu_history[key]
        with self.batch_update():
            self.draw()

    def on_resize(self, event):
        self.default_screen.set_class(event.size.width < 110, "narrow")
        phone = event.size.width < 60
        was_phone = self.default_screen.has_class("phone")
        self.default_screen.set_class(phone, "phone")
        self.default_screen.set_class(event.size.height < 32, "compact")
        if phone != was_phone:
            self.update_navigation(event.size.width)
            if not phone:
                for identifier in ("process-table", "gpu-processes"):
                    if self.table_sorts.get(identifier, ("", False))[0] == "name":
                        self.table_sorts.pop(identifier)
        if self.snapshot:
            self.call_after_refresh(self.draw)

    def draw(self):
        # Sampling and recording continue, but hidden tables need not redraw.
        if self.screen is not self.default_screen:
            return
        if not self.snapshot:
            if self.sampling_error:
                self.draw_error()
            else:
                self.query_one("#top-line", Static).update(self.t("讀取系統資料…", "Reading system data…"))
            return
        data = self.snapshot
        days, remainder = divmod(int(data["uptime"]), 86400)
        hours, remainder = divmod(remainder, 3600)
        state = self.t("已暫停", "Paused") if self.paused else self.t("即時", "Live")
        header = aligned(Text.assemble((self.TITLE, f"bold {CYAN}"), f"  │  {clean(data['hostname'])}  │  {SYSTEM}"),
                         Text.assemble((f"{state}  {self.interval:g}s", CYAN), "  │  ",
                                       (datetime.fromtimestamp(data["timestamp"]).strftime("%H:%M:%S"), MINT),
                                       (f"  │  {self.t('開機', 'Up')} {days}d {hours:02}:{remainder // 60:02}", MUTED)),
                         self.query_one("#top-line").content_size.width)
        if self.size.width < 60:
            header = aligned(Text.assemble((self.TITLE, f"bold {CYAN}"), f"  {clean(data['hostname'])}"),
                             Text.assemble((state, CYAN), "  ", (datetime.fromtimestamp(data["timestamp"]).strftime("%H:%M:%S"), MINT)),
                             self.query_one("#top-line").content_size.width)
        if self.recording_error:
            header.append(self.t(" · 記錄失敗", " · Recording failed"), style=RED)
        self.update_text("top-line", header)
        if self.sampling_error:
            self.draw_error()
        if self.size.height < 32 or self.size.width < 60:
            self.draw_quick_stats()
        else:
            self.draw_summary()
        active = self.query_one("#content", ContentSwitcher).current
        if active == "overview":
            self.draw_cores()
            self.update_block("gpu-overview", self.gpu_view(compact=True))
            self.draw_processes("overview-processes", limit=100)
            self.draw_disk_throughput("overview-disk-throughput")
            self.draw_filesystems()
        elif active == "cpu":
            self.draw_cpu_details()
        elif active == "processes":
            self.draw_processes("process-table")
        elif active == "gpu":
            self.update_block("gpu-detail", self.gpu_view())
            self.draw_gpu_processes()
        elif active == "storage":
            self.draw_storage()
        elif active == "hardware":
            self.draw_hardware()

    def draw_disk_throughput(self, identifier, *, detail=False):
        width = self.query_one(f"#{identifier}", Static).content_size.width
        if not width:
            return
        labels = tuple(map(Text, self.t(("讀取", "寫入"), ("Read", "Write"))))
        readings = self.disk_history[-1]
        rates = [Text(f"{size(value)}/s" if value is not None else "—") for value in readings]
        label_width = max(label.cell_len for label in labels)
        rate_width = max(12, *(rate.cell_len for rate in rates))
        prefix_width = label_width + 1 + rate_width
        plot_width = min(self.disk_history.maxlen, max(0, width - prefix_width - 2))
        samples = list(self.disk_history)[-plot_width:] if plot_width else []
        peak = max((value for sample in samples for value in sample if value is not None), default=0)
        lines = []
        if detail:
            title = Text(self.t("磁碟讀寫", "Disk throughput"), style=f"bold {CYAN}")
            if peak:
                scale = Text(f"0–{size(peak)}/s", style=MUTED)
                if title.cell_len + scale.cell_len + 2 <= width:
                    aligned(title, scale, prefix_width + 2 + plot_width)
            lines.append(title)
        for index, (label, rate, color) in enumerate(zip(labels, rates, (CYAN, MINT))):
            label.stylize(color)
            rate.stylize(f"bold {color}" if readings[index] is not None else MUTED)
            line = aligned(label, rate, min(width, prefix_width))
            if samples:
                blocks = []
                for sample in samples:
                    value = sample[index]
                    if value is None:
                        blocks.append(" ")
                    elif value == 0:
                        blocks.append("·")
                    else:
                        blocks.append(SPARK_BLOCKS[max(1, round(value * 8 / peak))])
                line.append("  ").append("".join(blocks).rjust(plot_width), color)
            lines.append(line)
        self.update_text(identifier, Text("\n", no_wrap=True, overflow="ellipsis").join(lines))

    def sort_link(self, identifier, key, label, width=None):
        title = self.sort_heading(identifier, key, label)
        style = Style(color=MUTED, meta={"@click": f"app.sort_column('{identifier}','{key}')"})
        text = Text(title, style=style)
        if width is not None and title != label and text.cell_len > width:
            # Keep the direction visible even in the compact GPU columns.
            text = Text(label, style=style)
            text.truncate(width - 1, overflow="crop")
            text.append(title[-1])
        return text

    def draw_filesystems(self):
        width = self.query_one("#filesystems", Static).content_size.width
        if not width:
            return
        usage_heading = self.sort_link("filesystems", "percent", self.t("使用率", "Usage"))
        capacity_width, percent_width, gap = 10, max(6, usage_heading.cell_len), 2
        capacity_columns = (("used", self.t("已用", "Used")), ("free", self.t("剩餘", "Free")),
                            ("total", self.t("總計", "Total")))
        available = width - percent_width - gap
        column_width = capacity_width + gap
        if available < 10 + 3 * column_width:
            capacity_columns = capacity_columns[1:2] if available >= 6 + column_width else ()
        mount_width = max(1, available - len(capacity_columns) * column_width)
        if len(capacity_columns) == 3:
            mount_width = min(16, mount_width)
        bar_width = available - mount_width - len(capacity_columns) * column_width - 1

        mount_heading = self.sort_link("filesystems", "mountpoint", self.t("掛載點", "Mount"), mount_width)
        mount_heading.truncate(mount_width, overflow="ellipsis", pad=True)
        heading = Text.assemble(mount_heading)
        for key, label in capacity_columns:
            cell = self.sort_link("filesystems", key, label)
            cell.align("right", capacity_width)
            heading.append(" " * gap).append_text(cell)
        lines = [aligned(heading, usage_heading, width)]
        disks = self.sorted_rows("filesystems", self.snapshot["disks"], dict.get)
        self.filesystem_mounts = tuple(disk["mountpoint"] for disk in disks)
        for disk in disks:
            row = Text(clean(disk["mountpoint"]))
            error = Text(self.status(disk.get("error")), style=MUTED)
            if error:
                error_mount_width = min(mount_width, max(3, width - gap - error.cell_len))
                row.truncate(error_mount_width, overflow="ellipsis", pad=True)
                row.append(" " * gap).append_text(error)
                row.truncate(width, overflow="ellipsis")
            else:
                row.truncate(mount_width, overflow="ellipsis", pad=True)
                for key, _ in capacity_columns:
                    row.append(" " * gap).append(f"{size(disk[key]):>{capacity_width}}")
                percent = disk["percent"]
                usage = Text(number(percent, "%"), style=MINT)
                if percent is not None and bar_width >= 4:
                    usage = Text.assemble(meter(percent, bar_width, MINT), " ", usage)
                aligned(row, usage, width)
            lines.append(row)
        self.update_block("filesystems", Text("\n", no_wrap=True, overflow="ellipsis").join(lines))

    def draw_quick_stats(self):
        data = self.snapshot
        memory = data["memory"]
        used, shared, _, _ = memory_segments(memory)
        ram = (used + (shared or 0)) / memory["total"] * 100 if memory["total"] else None
        gpu_loads = [g["utilization"] for g in data["gpus"] if g["utilization"] is not None]
        vram_loads = [100 * g["memory_used"] / g["memory_total"] for g in data["gpus"]
                      if not g.get("memory_shared") and g.get("memory_total") and g.get("memory_used") is not None]
        gpu = max(gpu_loads, default=None)
        vram = max(vram_loads, default=None)
        swap = memory["swap"]["percent"] if memory["swap"]["total"] else None

        def stat(label, value, color, *, capacity=False):
            return Text.assemble((label + " ", MUTED), (number(value, "%", digits=0),
                                  RED if capacity and value is not None and value >= 90 else color))

        first = Text("  ").join((stat("CPU", data["cpu"]["percent"], CYAN), stat("RAM", ram, MINT, capacity=True),
                                 stat("GPU" if len(data["gpus"]) <= 1 else "GPU↑", gpu, AMBER)))
        swap_stat = (Text.assemble(("Swap ", MUTED), ("↓", AMBER),
                                   size((self.latest or data)["memory"]["swap"]["used"]))
                     if self.swap_clear_running else stat("Swap", swap, MINT, capacity=True))
        second = Text("  ").join((stat("VRAM" if len(data["gpus"]) <= 1 else "VRAM↑", vram, AMBER, capacity=True),
                                  swap_stat))
        self.update_text("quick-stats", Text("\n" if self.size.width < 60 else "  ").join((first, second)))

    def draw_summary(self):
        data = self.snapshot
        cpu, memory = data["cpu"], data["memory"]
        cpu_card = self.query_one("#summary-cpu")
        cpu_card.border_subtitle = f"{number(cpu['frequency_mhz'], digits=0)} MHz"
        width = max(20, cpu_card.content_size.width)
        self.update_text("summary-cpu", Text.assemble(
            metric(cpu["percent"], self.cpu_history, width, CYAN),
            "\n", (self.t("溫度 ", "Temp "), MUTED), number(cpu["temperature"], "°C"),
            (self.t("  功率 ", "  Power "), MUTED), number(cpu["power_watts"], " W")))
        swap = memory["swap"]
        memory_card = self.query_one("#summary-memory")
        memory_card.border_subtitle = memory_speed(memory.get("speeds_mts", ()))
        memory_width = max(1, memory_card.content_size.width - 7)
        used, shared, cached, _ = memory_segments(memory)
        used += shared or 0
        used_percent = used / memory["total"] * 100
        swap_line = (Text.assemble(f"Swap {size((self.latest or data)['memory']['swap']['used'])} ",
                                   (self.t("清除中…", "Clearing…"), AMBER))
                     if self.swap_clear_running else
                     Text(f"Swap {size(swap['used'])} / {size(swap['total'])}  {number(swap['percent'], '%')}"))
        self.update_text("summary-memory", Text.assemble(
            (f"{self.t('已用', 'Used')} {size(used)} / {size(memory['total'])}\n", f"bold {MINT}"),
            memory_meter(memory, memory_width), f" {used_percent:5.1f}%\n",
            (f"Cache {size(cached)}", AMBER), (f"  Shared {size(shared)}\n", CYAN),
            swap_line))
        gpu = data["gpus"]
        self.query_one("#summary-gpu").border_title = f"GPU · {len(gpu)}" if len(gpu) > 1 else f"GPU {gpu[0]['index']}" if gpu else "GPU"
        gpu_width = max(8, self.query_one("#summary-gpu").content_size.width)
        if len(gpu) > 1:
            visible = 3 if len(gpu) > 4 else 4
            rows = [aligned(Text(f"GPU {item['index']}", style=CYAN),
                            Text(f"{number(item['utilization'], '%')}  {size(item['memory_used'])}", style=AMBER), gpu_width)
                    for item in gpu[:visible]]
            if len(gpu) > visible:
                rows.append(Text(f"… +{len(gpu) - visible} GPU", style=MUTED))
            summary = Text("\n").join(rows)
        elif gpu:
            summary = Text.assemble(
                metric(gpu[0]["utilization"], self.gpu_history.get(gpu[0].get("uuid") or gpu[0]["index"], ()), gpu_width, AMBER), "\n",
                Text(self.t("共用系統 RAM", "Shared system RAM") if gpu[0].get("memory_shared") else
                     f"VRAM {size(gpu[0]['memory_used'])} / {size(gpu[0]['memory_total'])}", style=MUTED))
        else:
            summary = Text(self.status(data["gpu_status"]) or self.t("未偵測到 NVIDIA GPU", "No NVIDIA GPU detected"), style=MUTED)
        self.update_text("summary-gpu", summary)
        self.draw_network_summary()

    def network_process_status(self):
        return self.status(self.snapshot.get("network_process_status")) or self.t("未偵測到程序流量", "No process traffic detected")

    def draw_network_summary(self):
        data = self.snapshot
        width = self.query_one("#summary-network").content_size.width
        measured = data.get("network_capture_interfaces")
        interfaces = [
            n for n in data["network"] if n["up"] and n["name"] != "lo"
            and (measured is None or n["name"] in measured)
            and not (n["addresses"] and all(ip_address(address).is_loopback for address in n["addresses"]))
        ]
        receive = sum(n["recv_rate"] or 0 for n in interfaces) if any(n["recv_rate"] is not None for n in interfaces) else None
        send = sum(n["send_rate"] or 0 for n in interfaces) if any(n["send_rate"] is not None for n in interfaces) else None
        down = Text(f"↓ {size(receive)}/s", style=f"bold {CYAN}")
        up = Text(f"↑ {size(send)}/s", style=f"bold {MINT}")
        split = down.cell_len + 2 + up.cell_len > width
        network = Text.assemble(down, "\n" if split else "  ", up)
        for row in data.get("network_processes", [])[:2]:
            name = clean(row["name"]) or str(row["pid"])
            rate = size(row["recv_rate"] + row["send_rate"])
            link = Style(underline=True, meta={"@click": f"app.network_command({row['pid']})"})
            network.append("\n")
            network.append_text(aligned(Text().append(name, link), Text(f"{rate}/s"), width))
        self.update_text("summary-network", network)

    def core_indices(self):
        values = self.snapshot["cpu"]["per_core"]
        indices = [i for i, value in enumerate(values) if not self.busy_only or (value is not None and value > 1)]
        return sorted(indices, key=lambda i: (-(values[i] or 0), i)) if self.hot_first else indices

    def draw_cores(self):
        cpu = self.snapshot["cpu"]
        panel = self.query_one("#cpu-panel")
        panel.border_title = self.t("CPU 核心", "CPU cores") + f"  ·  {cpu['physical'] or '—'} {self.t('核心', 'cores')} / {cpu['logical']} {self.t('執行緒', 'threads')}"
        id_width = max(2, len(str(max(cpu["core_ids"], default=0))))
        width = max(16, panel.content_size.width)
        columns = max(1, min(6, width // (id_width + 14)))
        indices = self.core_indices()
        rows = max(1, math.ceil(len(indices) / columns))
        narrow = self.size.width < 110
        available = self.query_one("#content").size.height
        top_height = max(10, min(rows * 2 + 5, available - 8))
        if not narrow:
            self.query_one("#overview-top").styles.height = top_height
            panel.styles.height = "1fr"
        else:
            self.query_one("#overview-top").styles.height = "auto"
            panel.styles.height = min(rows * 2 + 5, 13) if self.size.width < 60 else rows * 2 + 5
        spacious = narrow or top_height >= rows * 2 + 4
        grid = Text()
        bar_width = max(3, width // columns - id_width - 11)
        for row in range(rows):
            for col in range(columns):
                position = row + col * rows
                if position >= len(indices):
                    grid.append(" " * (width // columns))
                    continue
                index = indices[position]
                value = cpu["per_core"][index]
                color = RED if value is not None and value >= 95 else AMBER if value is not None and value >= 80 else CYAN
                cpu_id = cpu["core_ids"][index]
                cell = Text.assemble((f"{cpu_id:0{id_width}} ", MUTED), meter(value, bar_width, color),
                                     (f" {number(value, '%'):>6}", color), (" │ " if col < columns - 1 else "", "#344657"))
                cell.pad_right(max(0, width // columns - cell.cell_len))
                grid.append_text(cell)
            if row < rows - 1:
                grid.append("\n")
            if spacious and row < rows - 1:
                grid.append(("─" * max(1, width // columns - 2) + "  ") * columns + "\n", style="#263440")
        if not indices:
            grid = Text(self.t("沒有符合條件的核心", "No matching cores"), style=MUTED)
        load = Text()
        if self.size.height < 32:
            load.append(f"{number(cpu['frequency_mhz'], digits=0)} MHz", CYAN)
        if cpu["load"]:
            load.append("  " if load else "").append("Load " + "  ".join(f"{v:.2f}" for v in cpu["load"]))
        footer = aligned(load,
                         Text(f"user {number(cpu['times']['user'], '%')}  sys {number(cpu['times']['system'], '%')}  iowait {number(cpu['times']['iowait'], '%')}", style=MUTED),
                         self.query_one("#core-footer").content_size.width)
        self.query_one("#cores").styles.height = grid.plain.count("\n") + 1
        self.update_text("cores", grid)
        self.update_text("core-footer", footer)

    def draw_cpu_details(self):
        cpu = self.snapshot["cpu"]
        load = f"\nLoad {' / '.join(f'{v:.2f}' for v in cpu['load'])}" if cpu["load"] else ""
        power_status = self.status(cpu["power_status"]) if cpu["power_watts"] is None else ""
        if power_status:
            power_status = ("   " if load else "\n") + power_status
        self.update_block("cpu-detail-summary", Text.assemble(
            (clean(self.snapshot["hardware"]["cpu_model"] or "CPU"), f"bold {CYAN}"),
            f"\n{cpu['physical'] or '—'} {self.t('核心', 'cores')} / {cpu['logical']} {self.t('執行緒', 'threads')}   {self.t('頻率', 'Frequency')} {number(cpu['frequency_mhz'], ' MHz', 0)}",
            f"   {self.t('溫度', 'Temp')} {number(cpu['temperature'], '°C')}   {self.t('功率', 'Power')} {number(cpu['power_watts'], ' W')}",
            load, (power_status, MUTED)))
        topology = {item["cpu"]: item for item in self.snapshot["hardware"]["topology"]}
        cores = []
        for i in self.core_indices():
            cpu_id = cpu["core_ids"][i]
            cores.append({**topology.get(cpu_id, {}), **cpu["per_core_times"][i],
                          "cpu_id": cpu_id, "busy": cpu["per_core"][i]})
        self.sync_table("cpu-detail-table", [
            (str(core["cpu_id"]), [core["cpu_id"], *(core[k] if core.get(k) is not None else "—" for k in ("core", "socket", "node")),
                                   number(core["busy"]), *(number(core[k]) for k in CPU_TIMES)])
            for core in self.sorted_rows("cpu-detail-table", cores, dict.get)
        ])

    def gpu_view(self, compact=False):
        if not self.snapshot["gpus"]:
            return Text(self.status(self.snapshot["gpu_status"]) or self.t("未偵測到 NVIDIA GPU", "No NVIDIA GPU detected"), style=MUTED)
        elements = []
        width = max(20, self.query_one("#gpu-overview" if compact else "#gpu-detail").content_size.width)
        for gpu in self.snapshot["gpus"]:
            title = Text.assemble((f"GPU {gpu['index']}  ", f"bold {CYAN}"), (clean(gpu["name"]), "bold"))
            history = self.gpu_history.get(gpu.get("uuid") or gpu["index"], ())
            usage = metric(gpu["utilization"], history, width, AMBER)
            memory_text = (self.t("共用系統 RAM", "Shared system RAM") if gpu.get("memory_shared") else
                           f"{size(gpu['memory_used'])} / {size(gpu['memory_total'])}")
            clocks = Text.assemble((self.t("核心 ", "Core "), MUTED), number(gpu.get("frequency_mhz"), " MHz", 0))
            if not gpu.get("memory_shared"):
                vram = Text.assemble((self.t("顯存 ", "VRAM "), MUTED), number(gpu.get("memory_frequency_mhz"), " MHz", 0))
                clocks.append("  " if clocks.cell_len + vram.cell_len + 2 <= width else "\n").append_text(vram)
            if not compact and self.size.width < 60:
                memory_label = self.t("記憶體", "RAM") if gpu.get("memory_shared") else "VRAM"
                values = Text.assemble((f"GPU {number(gpu['utilization'], '%', 0)} ", AMBER),
                                       meter(gpu["utilization"], max(3, width - 11), AMBER))
                memory = Text.assemble((memory_label + " ", MUTED), memory_text)
                sensors = Text.assemble((self.t("溫度 ", "Temp "), MUTED), number(gpu["temperature"], "°C", 0),
                                        (self.t("  功率 ", "  Power "), MUTED), number(gpu["power_watts"], " W", 0))
                fan = Text.assemble((self.t("風扇 ", "Fan "), MUTED), number(gpu["fan_percent"], "%", 0),
                                    (self.t("  上限 ", "  Limit "), MUTED), number(gpu["power_limit_watts"], " W", 0))
                elements.extend([title, values, memory, sensors, fan, clocks, Text("")])
                continue
            if not compact:
                memory_label = self.t("記憶體", "Memory") if gpu.get("memory_shared") else self.t("顯存", "VRAM")
                headers = ("GPU%", memory_label, self.t("溫度", "Temp"),
                           self.t("功率", "Power"), self.t("風扇", "Fan"), self.t("功率上限", "Power limit"))
                values = (number(gpu["utilization"], "%", 0), memory_text,
                          number(gpu["temperature"], "°C", 0), number(gpu["power_watts"], " W", 0),
                          number(gpu["fan_percent"], "%", 0), number(gpu["power_limit_watts"], " W", 0))
                widths = (6, 23, 7, 10, 7, 13)
                extra = max(0, width - sum(widths) - 10) // len(widths)
                metrics = text_table(headers, [values], [size + extra for size in widths])
                elements.extend([title, usage, clocks, metrics, Text("")])
                continue
            memory_percent = (gpu["memory_used"] / gpu["memory_total"] * 100) if gpu["memory_total"] and gpu["memory_used"] is not None else None
            memory = Text.assemble((self.t("顯存  ", "VRAM  "), MUTED), f"{size(gpu['memory_used'])} / {size(gpu['memory_total'])}\n", meter(memory_percent, width, AMBER))
            if gpu.get("memory_shared"):
                memory = Text(memory_text, style=MUTED)
            metrics = text_table((self.t("溫度", "Temp"), self.t("功率", "Power"), self.t("風扇", "Fan")),
                                 [[Text(number(gpu[key], unit, 0), style="bold") for key, unit in
                                   (("temperature", "°C"), ("power_watts", " W"), ("fan_percent", "%"))]],
                                 [(width - 4) // 3] * 3)
            elements.extend([title, usage, memory, clocks, metrics])
            if len(self.snapshot["gpus"]) > 1 or not gpu.get("processes_supported", True):
                elements.append(Text(""))
                continue
            items = sorted(gpu["processes"], key=lambda p: (-(p.get("gpu_utilization") or 0), -(p["memory"] or 0), p["pid"]))
            items = self.sorted_rows("gpu-overview", items, dict.get)[:8]
            columns = [("pid", "PID"), ("name", self.t("程序", "Process")), ("gpu_utilization", "GPU%"),
                       ("cpu", "CPU%"), ("memory", self.t("顯存", "VRAM"))]
            rows = []
            for p in items:
                link = Style(underline=True, meta={"@click": f"app.gpu_command({gpu['index']},{p['pid']})"})
                rows.append([Text(str(p["pid"]), style=link), Text(clean(p["name"]), style=link),
                             number(p.get("gpu_utilization"), digits=0), number(p.get("cpu")), size(p["memory"])])
            widths = (7, max(4, width - 37), 5, 7, 10)
            if width < 41:
                # Keep PID and usage visible when the side panel is narrow.
                columns.pop(1)
                for row in rows:
                    row.pop(1)
                widths = (7, 4, 6, max(7, width - 23))
            headers = [self.sort_link("gpu-overview", key, label, w) for (key, label), w in zip(columns, widths)]
            processes = text_table(headers, rows, widths) if items else Text(self.t("未取得 GPU 程序", "No GPU processes reported"), style=MUTED)
            elements.extend([Text("─" * width, style="#344657"), processes])
            elements.append(Text(""))
        if self.snapshot["gpu_status"]:
            elements.append(Text(self.status(self.snapshot["gpu_status"]), style=AMBER))
        return Text("\n").join(elements)

    def draw_gpu_processes(self):
        table = self.query_one("#gpu-processes", DataTable)
        table.display = any(gpu.get("processes_supported", True) for gpu in self.snapshot["gpus"])
        self.query_one("#gpu-command-scroll").display = table.display
        self.query_one("#gpu-stats").styles.max_height = "50%" if table.display else "100%"
        widths = [8, 10, 4, 9, 6, 18, 7, 11]
        labels = ["PID", self.t("使用者", "User"), self.t("卡號", "Dev"), self.t("類型", "Type"), "GPU%",
                  self.t("顯存", "GPU memory"), "CPU%", self.t("主記憶體", "Host memory"), self.t("指令", "Command")]
        keys = ("pid", "user", "device", "type", "gpu", "memory", "cpu", "host_memory", "command")
        columns = list(zip(keys, labels, [*widths, None]))
        phone = self.size.width < 60
        if phone:
            columns = [columns[0], ("gpu", "GPU%", 6), ("memory", "VRAM", 8),
                       ("name", self.t("名稱", "Name"), 9), columns[2], columns[1],
                       columns[3], columns[6], columns[7], columns[8]]
        self.configure_table("gpu-processes", columns)
        kinds = self.t({"C": "運算", "G": "圖形", "C+G": "運算/圖形"}, {"C": "Compute", "G": "Graphics", "C+G": "C+G"})
        processes = [
            {**p, "device": gpu["index"], "gpu": p.get("gpu_utilization"), "type": kinds.get(p["type"], p["type"]),
             "user": clean(p.get("user") or "") or None, "command": clean(p.get("command") or p["name"]) or None}
            for gpu in self.snapshot["gpus"] for p in gpu["processes"]
        ]
        processes.sort(key=lambda p: (-(p["gpu"] or 0), -(p["memory"] or 0), p["device"], p["pid"]))
        rows = []
        for p in self.sorted_rows("gpu-processes", processes, dict.get):
            memory = size(p["memory"])
            if phone:
                memory = memory.replace(" ", "")
            elif p.get("memory_percent") is not None:
                memory += f" {p['memory_percent']:.0f}%"
            values = {"pid": str(p["pid"]), "user": Text(p["user"] or "—"), "device": str(p["device"]),
                      "type": p["type"], "gpu": number(p["gpu"], digits=0), "memory": memory,
                      "name": clean(p["name"]), "cpu": number(p.get("cpu")),
                      "host_memory": size(p.get("host_memory")), "command": Text(p["command"] or "—")}
            rows.append((f"{p['device']}:{p['pid']}", [values[key] for key, _, _ in columns]))
        self.sync_table("gpu-processes", rows)
        self.update_gpu_command()

    def draw_processes(self, identifier, limit=None):
        search_id = "#overview-search" if identifier == "overview-processes" else "#search"
        search = self.query_one(search_id, Input).value.casefold().strip()
        columns = [
            ("pid", "PID", 8), ("user", self.t("使用者", "User"), 10),
            ("cpu", "CPU Σ%" if self.tree_mode else "CPU%", 8), ("memory", "RAM Σ" if self.tree_mode else self.t("記憶體", "Memory"), 10),
            ("status", self.t("狀態", "State"), 10), ("command", self.t("程序", "Command"), None),
        ]
        if self.size.width < 60:
            columns = [columns[0], ("cpu", "CPU Σ%" if self.tree_mode else "CPU%", 6), ("memory", "RAM Σ" if self.tree_mode else "RAM", 8),
                       ("name", self.t("名稱", "Name"), 9), columns[1], columns[4], columns[5]]
        self.configure_table(identifier, columns)
        processes = [p for p in self.snapshot["processes"] if not search or search in f"{p['pid']} {p['user']} {p['name']} {p['command']}".casefold()]
        processes.sort(key=lambda p: (-(p["cpu"] if p["cpu"] is not None else -1), p["pid"]))
        states = {"running": "執行中", "sleeping": "睡眠", "disk-sleep": "I/O 等待", "stopped": "已停止", "zombie": "殭屍", "idle": "閒置"}

        def process_value(process, key):
            if key == "command":
                return short_command(process["command"], process["name"])
            if key == "status" and self.language != "en":
                return states.get(process["status"], process["status"])
            return process[key]

        if self.tree_mode:
            order = self.column_sort(identifier) or ("cpu", True)
            processes = process_tree(self.snapshot["processes"], sort_by=order[0], reverse=order[1], query=search)
        else:
            processes = self.sorted_rows(identifier, processes, process_value)
        rows = []
        for p in processes[:limit]:
            # Sorting must preserve the chosen process, including on Overview.
            cpu_value = p.get("subtree_cpu") if self.tree_mode else p["cpu"]
            memory_value = p.get("subtree_memory") if self.tree_mode else p["memory"]
            values = {"pid": str(p["pid"]), "user": p["user"], "cpu": number(cpu_value),
                      "memory": size(memory_value).replace(" ", "") if self.size.width < 60 else size(memory_value), "name": p["name"],
                      "status": process_value(p, "status"), "command": process_value(p, "command")}
            if self.tree_mode:
                values["command"] = "  " * min(p["depth"], 12) + ("└ " if p["depth"] else "") + values["command"]
                values["name"] = p.get("tree_name", p["name"])
            rows.append((str(p["pid"]), [values[key] for key, _, _ in columns]))
        self.sync_table(identifier, rows)
        if identifier == "overview-processes":
            self.update_text("overview-process-count", f"{min(len(processes), 100)} / {len(processes)}", layout=True)
        else:
            self.update_text("process-count", f"{len(processes)} " + self.t("個程序", "processes"), layout=True)
            self.update_command()

    def sync_table(self, identifier, rows):
        table = self.query_one(f"#{identifier}", PlainDataTable)
        previous = self.table_cache.get(identifier, {})
        current = dict(rows)
        removed = previous.keys() - current.keys()
        selected = self.table_selection.pop(identifier, None)
        if table.row_count and table.is_valid_coordinate(table.cursor_coordinate):
            selected = table.coordinate_to_cell_key(table.cursor_coordinate).row_key.value
        overview = identifier == "overview-processes"
        if overview:
            # Keep the default view ranked from the top until the user moves
            # its selection. Afterwards follow that PID through live ranking.
            if selected is not None and selected != self.overview_cursor_key:
                self.overview_selected = True
            if not self.overview_selected:
                selected = None
        with self.batch_update():
            for key in removed:
                table.remove_row(key)
            columns = list(table.columns)
            for key, values in rows:
                if key not in previous:
                    table.add_row(*(Text(clean(value)) if isinstance(value, str) else value for value in values), key=key)
                else:
                    for column, old, new in zip(columns, previous[key], values):
                        if old != new:
                            table.update_cell(key, column, Text(clean(new)) if isinstance(new, str) else new,
                                              update_width=column.value == "command")
            if removed and "command" in table.columns:
                # Textual retains auto widths after removing their widest row.
                if rows:
                    key = rows[0][0]
                    table.update_cell(key, "command", table.get_cell(key, "command"), update_width=True)
                else:
                    column = table.columns["command"]
                    column.content_width = column.label.cell_len
            if list(previous) != list(current):
                table.order_by_row_keys(current)
            if selected in current:
                # Textual 6's move_cursor(scroll=False) still scrolls from its
                # reactive watcher. Keep the viewport steady during live sorting.
                table.set_reactive(DataTable.cursor_coordinate, Coordinate(table.get_row_index(selected), table.cursor_column))
            elif overview:
                self.overview_selected = False
                if rows:
                    table.set_reactive(DataTable.cursor_coordinate, Coordinate(0, table.cursor_column))
        if overview:
            self.overview_cursor_key = selected if selected in current else next(iter(current), None)
        self.table_cache[identifier] = current
        if identifier in self.table_scroll:
            offset = self.table_scroll.pop(identifier)
            self.call_after_refresh(table.scroll_to, x=offset.x, y=offset.y, animate=False, immediate=True)

    def draw_storage(self):
        data = self.snapshot
        self.draw_disk_throughput("storage-disk-throughput", detail=True)
        processes = data.get("network_processes", [])
        scope = data.get("network_process_scope", "tcp_udp" if SYSTEM == "Windows" else "tcp")
        protocols = "TCP+UDP" if scope in ("packet", "tcp_udp") else "TCP"
        self.update_text("network-process-label", f"{protocols} {self.t('程序流量', 'process traffic')}")
        table = self.query_one("#storage-network-processes", DataTable)
        table.display = bool(processes)
        self.query_one("#network-command-scroll").display = table.display
        status = self.query_one("#network-process-status", Static)
        status.display = not processes
        if status.display:
            self.update_text("network-process-status", self.network_process_status(), layout=True)
        if processes:
            name_width = max(8, min(32, self.size.width - 43))
            self.configure_table("storage-network-processes", [
                ("pid", "PID", 10), ("name", self.t("程序", "Process"), name_width),
                ("receive", self.t("接收/s", "Receive/s"), 11), ("send", self.t("傳送/s", "Send/s"), 11),
                ("command", self.t("指令", "Command"), None),
            ])
        commands = {row["pid"]: row["command"] for row in data["processes"]} if processes else {}
        traffic = [
            {"pid": row["pid"], "name": clean(row["name"]) or None, "receive": row["recv_rate"], "send": row["send_rate"],
             "command": clean(row.get("command") or commands.get(row["pid"]) or row["name"]) or None}
            for row in processes
        ]
        self.sync_table("storage-network-processes", [
            (str(row["pid"]), [str(row["pid"]), Text(row["name"] or "—", overflow="ellipsis", no_wrap=True),
                               Text(size(row["receive"]), justify="right"), Text(size(row["send"]), justify="right"),
                               row["command"] or "—"])
            for row in self.sorted_rows("storage-network-processes", traffic, dict.get)
        ])
        self.update_network_command()
        self.sync_table("storage-filesystems", [
            (str((d["mountpoint"], d["device"])), [clean(d["mountpoint"]), clean(d["device"]), d["fstype"],
              size(d["used"]), size(d["free"]), size(d["total"]), self.status(d.get("error")) or number(d["percent"])])
            for d in self.sorted_rows("storage-filesystems", data["disks"], dict.get)
        ])
        self.sync_table("storage-io", [
            (d["name"], [d["name"], size(d["read_rate"]), size(d["write_rate"]), number(d["read_iops"]),
                         number(d["write_iops"]), number(d["busy_percent"])])
            for d in self.sorted_rows("storage-io", data["disk_io"], dict.get)
        ])
        interfaces = [{**n, "addresses": ", ".join(n["addresses"]) or None} for n in data["network"]]
        self.sync_table("storage-network", [
            (n["name"], [n["name"], self.t("連線", "Up") if n["up"] else self.t("未連線", "Down"),
                         size(n["recv_rate"]), size(n["send_rate"]), size(n["received"]), size(n["sent"]), n["addresses"] or ""])
            for n in self.sorted_rows("storage-network", interfaces, dict.get)
        ])

    def draw_hardware(self):
        data = self.snapshot
        rows = []
        for key, label in (("os", self.t("作業系統", "Operating system")), ("kernel", "Kernel"), ("architecture", self.t("架構", "Architecture")), ("cpu_model", "CPU"),
                           ("sockets", self.t("Socket 數", "Sockets")), ("cores_per_socket", self.t("每 Socket 核心", "Cores per socket")), ("threads_per_core", self.t("每核心執行緒", "Threads per core")),
                           ("virtualization", self.t("虛擬化", "Virtualization")), ("cache_l1d", "L1d Cache"), ("cache_l1i", "L1i Cache"),
                           ("cache_l2", "L2 Cache"), ("cache_l3", "L3 Cache"), ("driver_version", self.t("NVIDIA 驅動", "NVIDIA driver"))):
            rows.append((label, clean(data["hardware"].get(key) or "—")))
        memory = data["memory"]
        swap = data["memory"]["swap"]
        rows.extend([
            (self.t("實體記憶體", "Total memory"), size(memory["total"])),
            (self.t("記憶體速率", "RAM speed"), memory_speed(memory.get("speeds_mts", ()))),
            (self.t("已用記憶體", "Used memory"), f"{size(memory['used'])} ({memory['percent']:.1f}%)"),
            (self.t("空閒記憶體", "Free memory"), size(memory["free"])),
            (self.t("可用記憶體", "Available memory"), size(memory["available"])),
            (self.t("記憶體 Cache", "Memory cache"), size(memory["cached"])),
            (self.t("Swap 已用 / 總計", "Swap used / total"), f"{size(swap['used'])} / {size(swap['total'])} ({number(swap['percent'], '%')})"),
            ("Buffers", size(memory["buffers"])), ("Shared", size(memory["shared"])),
        ])

        def value_for(row, key):
            item, details = row
            if key == "item":
                return item
            return None if details == "—" else details

        table = Table(expand=True, box=None, padding=(0, 1), header_style=MUTED)
        for key, label in (("item", self.t("項目", "Item")), ("details", self.t("資訊", "Details"))):
            heading = self.sort_link("hardware-detail", key, label)
            table.add_column(heading.plain, header_style=heading.style)
        for item, details in self.sorted_rows("hardware-detail", rows, value_for):
            table.add_row(item, Text(details))
        self.update_block("hardware-detail", table)

    @on(Tabs.TabActivated, "#navigation")
    def tab_changed(self, event):
        self.query_one("#content", ContentSwitcher).current = event.tab.id.removeprefix("tab-")
        self.draw()
        identifier = {"tab-overview": "overview" if self.size.width < 60 else "overview-processes",
                      "tab-cpu": "cpu-detail-table", "tab-processes": "process-table",
                      "tab-gpu": "gpu-processes", "tab-storage": "storage-network-processes",
                      "tab-hardware": "hardware"}.get(event.tab.id)
        if event.tab.id == "tab-processes" and self._search_on_process_page:
            identifier = "search"
        self._search_on_process_page = False
        if identifier:
            if identifier == "gpu-processes" and not self.query_one("#gpu-processes").display:
                identifier = "gpu-stats"
            if identifier == "storage-network-processes" and not self.query_one("#storage-network-processes").display:
                identifier = "storage"
            self.query_one(f"#{identifier}").focus(scroll_visible=False)

    def action_page(self, name):
        self.query_one("#navigation", Tabs).active = f"tab-{name}"

    def action_pause(self):
        self.paused = not self.paused
        if not self.paused and self.latest:
            self.accept_snapshot(self.latest)
        else:
            self.draw()

    def action_search(self):
        page = self.query_one("#content", ContentSwitcher).current
        if page == "overview":
            self.query_one("#overview-search", Input).focus(scroll_visible=self.size.width < 60)
        elif page == "processes":
            self.query_one("#search", Input).focus(scroll_visible=False)
        else:
            self._search_on_process_page = True
            self.action_page("processes")

    def action_clear_search(self):
        page = self.query_one("#content", ContentSwitcher).current
        if page not in ("overview", "processes"):
            return
        self.query_one("#search", Input).value = ""
        self.query_one("#overview-search", Input).value = ""
        identifier = "overview-processes" if page == "overview" else "process-table"
        self.query_one(f"#{identifier}", DataTable).focus(scroll_visible=self.size.width < 60)

    @on(Input.Changed, "#search")
    @on(Input.Changed, "#overview-search")
    def search_changed(self, event):
        if event.value != event.input.value:
            return
        other = self.query_one("#search" if event.input.id == "overview-search" else "#overview-search", Input)
        if other.value != event.value:
            with other.prevent(Input.Changed):
                other.value = event.value
        self.draw()

    def action_language(self):
        self.language = "en" if self.language == "zh-TW" else "zh-TW"
        try:
            save_language(self.language)
        except SettingsError as error:
            self.notify(self.t("無法儲存語言設定：", "Could not save language: ") + str(error), severity="error")
        self.settings = {**self.settings, "language": self.language}
        self.apply_language()

    @on(Button.Pressed, "#sort-cpu")
    def action_sort_cpu(self):
        self.set_table_sort("process-table", ("cpu", True))

    @on(Button.Pressed, "#sort-memory")
    def action_sort_memory(self):
        self.set_table_sort("process-table", ("memory", True))

    @on(Button.Pressed, "#core-sort")
    @on(Button.Pressed, "#detail-core-sort")
    def action_core_order(self):
        self.hot_first = not self.hot_first
        self.set_table_sort("cpu-detail-table", None)

    @on(Checkbox.Changed, "#core-busy")
    @on(Checkbox.Changed, "#detail-core-busy")
    def busy_changed(self, event):
        if event.value != event.checkbox.value:
            return
        self.busy_only = event.value
        for name in ("core-busy", "detail-core-busy"):
            other = self.query_one(f"#{name}", Checkbox)
            if other.value != event.value:
                with other.prevent(Checkbox.Changed):
                    other.value = event.value
        self.draw()

    def show_command(self, process, device=None, *, allow_kill=False):
        title = f"PID {process['pid']}"
        command = clean_command(process.get("command") or process["name"]) or "—"
        if device is not None:
            title = f"GPU {device}  ·  {title}"
            if command.casefold().startswith("vllm::"):
                launch = vllm_launch_command(process["pid"])
                if launch is not None:
                    pid, args = launch
                    label = self.t("上層程序", "Ancestor process")
                    command += f"\n\n{label} PID {pid}\n{clean_command(args)}"
        created = process.get("create_time")
        if created is None and self.snapshot:
            owner = next((p for p in self.snapshot["processes"] if p["pid"] == process["pid"]), None)
            if owner:
                created = owner.get("create_time")
        cwd, script = process_location(process["pid"], created)
        location = Text(overflow="fold", no_wrap=False)
        if cwd:
            location.append(self.t("工作目錄", "Working directory") + "\n", style=MUTED)
            location.append(cwd)
        if script:
            if location:
                location.append("\n")
            location.append(self.t("腳本絕對路徑", "Absolute script path") + "\n", style=MUTED)
            location.append(script, style=CYAN)
        target = process if allow_kill and process.get("create_time") is not None else None
        self.push_screen(CommandScreen(title, command, self.language, target, location=location))

    def process_for_row(self, table, row_key):
        pid = int(str(table.get_cell(row_key, "pid")))
        return next((p for p in self.snapshot["processes"] if p["pid"] == pid), None)

    def action_kill_process(self):
        if isinstance(self.screen, CommandScreen):
            target = self.screen.kill_target
        else:
            table = self.focused
            if not isinstance(table, DataTable) or table.id not in PROCESS_TABLES:
                return
            if not self.snapshot or not table.is_valid_coordinate(table.cursor_coordinate):
                self.notify(self.t("請選取程序", "Select a process"), severity="warning")
                return
            key = table.coordinate_to_cell_key(table.cursor_coordinate).row_key
            target = self.process_for_row(table, key)
        if target is None:
            return
        pid, created = target["pid"], target.get("create_time")
        if pid <= 1 or pid == os.getpid() or created is None:
            self.notify(self.t(f"無法強制結束 PID {pid}", f"Cannot kill PID {pid}"), severity="error")
            return
        self.push_screen(KillScreen(pid, target["name"]), partial(self.finish_kill, pid, created))

    def finish_kill(self, pid, created, confirmed):
        if not confirmed:
            return
        try:
            process = psutil.Process(pid)
            # The row may be from a paused view or from before the dialog opened.
            if abs(process.create_time() - created) >= 0.00001:
                raise psutil.NoSuchProcess(pid)
            process.kill()
        except psutil.NoSuchProcess:
            self.notify(self.t(f"PID {pid} 已失效", f"PID {pid} is no longer available"), severity="warning")
        except psutil.AccessDenied:
            self.notify(self.t(f"沒有權限結束 PID {pid}", f"Permission denied for PID {pid}"), severity="error")
        except OSError:
            self.notify(self.t(f"無法強制結束 PID {pid}", f"Cannot kill PID {pid}"), severity="error")
        else:
            if isinstance(self.screen, CommandScreen):
                self.screen.dismiss()
            self.notify(self.t(f"已送出強制結束指令給 PID {pid}", f"Kill sent to PID {pid}"))

    @on(events.Click, "#summary-memory")
    @on(events.Click, "#quick-stats")
    def swap_clicked(self, event):
        if event.button != 1:
            return
        widget, offset = self.screen.get_widget_and_offset_at(event.screen_x, event.screen_y)
        if widget is None or offset is None:
            return
        lines = widget.content.plain.splitlines()
        if offset.y < len(lines):
            line = lines[offset.y]
            start = line.find("Swap ")
            if start >= 0 and offset.x >= start:
                event.stop()
                self.action_swap_details()

    def action_swap_details(self):
        if self.screen is self.default_screen and (self.latest is not None or self.snapshot is not None):
            from .screens import SwapScreen
            self.push_screen(SwapScreen(self.language))

    def start_swap_clear(self):
        if self.swap_clear_running:
            return
        self.swap_clear_running = True
        self.swap_clear_status = self.t("正在清除 Swap…", "Clearing swap…")
        self.refresh_swap_clear_ui()
        self.clear_swap_worker()

    def refresh_swap_clear_ui(self):
        from .screens import SwapScreen
        if isinstance(self.screen, SwapScreen) and self.screen.is_mounted:
            self.screen.refresh_clear_state()
        elif self.screen is self.default_screen:
            self.draw()

    def swap_clear_progress(self, message):
        if message.startswith("swapon "):
            self.swap_clear_status = self.t("正在重新啟用 Swap…", "Re-enabling swap…")
        else:
            self.swap_clear_status = self.t("正在清除 Swap…", "Clearing swap…")
        self.refresh_swap_clear_ui()

    @work(thread=True, exclusive=True, group="swap-clear", exit_on_error=False)
    def clear_swap_worker(self):
        error = None
        remaining = None
        try:
            swap_ops.clear_swap(lambda message: self.call_from_thread(self.swap_clear_progress, message))
            remaining = psutil.swap_memory().used
        except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as exc:
            error = getattr(exc, "stderr", None) or str(exc)
        self.call_from_thread(self.swap_clear_finished, remaining, error)

    def swap_clear_finished(self, remaining, error):
        self.swap_clear_running = False
        self.swap_clear_status = error or (self.t("清除完成 · Swap 已用 ", "Clear complete · Swap used ") + size(remaining))
        self.refresh_swap_clear_ui()
        self.notify(self.swap_clear_status, severity="error" if error else "information")

    @on(events.Click, "#filesystems")
    def filesystem_clicked(self, event):
        if event.button != 1:
            return
        widget = self.query_one("#filesystems", Static)
        offset = event.get_content_offset(widget)
        if offset is not None and 1 <= offset.y <= len(self.filesystem_mounts):
            event.stop()
            self.action_disk_details(self.filesystem_mounts[offset.y - 1])

    def action_disk_details(self, mountpoint):
        if not self.snapshot:
            return
        disk = next((d for d in self.snapshot["disks"]
                     if d["mountpoint"] == mountpoint), None)
        if disk is not None:
            from .screens import DiskScreen
            self.push_screen(DiskScreen(disk, [d["mountpoint"] for d in self.snapshot["disks"]], self.language))

    @on(DataTable.RowSelected, "#storage-filesystems")
    def disk_selected(self, event):
        if not self.snapshot:
            return
        disk = next((d for d in self.snapshot["disks"]
                     if str((d["mountpoint"], d["device"])) == event.row_key.value), None)
        if disk is not None:
            self.action_disk_details(disk["mountpoint"])

    @on(DataTable.RowSelected, "#overview-processes")
    @on(DataTable.RowSelected, "#process-table")
    @on(DataTable.RowSelected, "#gpu-processes")
    @on(DataTable.RowSelected, "#storage-network-processes")
    def command_selected(self, event):
        if not self.snapshot or event.row_key not in event.data_table.rows:
            return
        if event.data_table.id == "gpu-processes":
            device, pid = map(int, event.row_key.value.split(":"))
            self.action_gpu_command(device, pid)
        elif event.data_table.id == "storage-network-processes":
            self.action_network_command(int(event.row_key.value))
        else:
            process = self.process_for_row(event.data_table, event.row_key)
            if process:
                self.show_command(process, allow_kill=True)

    def action_gpu_command(self, device, pid):
        if not self.snapshot:
            return
        for gpu in self.snapshot["gpus"]:
            if gpu["index"] == device:
                process = next((p for p in gpu["processes"] if p["pid"] == pid), None)
                if process:
                    self.show_command(process, device)
                return

    def action_network_command(self, pid):
        if self.snapshot:
            process = next((p for p in self.snapshot.get("network_processes", []) if p["pid"] == pid), None)
            if process:
                if not process.get("command"):
                    command = next((p["command"] for p in self.snapshot["processes"] if p["pid"] == pid), "")
                    process = {**process, "command": command}
                self.show_command(process)

    @on(DataTable.RowHighlighted, "#process-table")
    def update_command(self):
        if not self.snapshot:
            return
        table = self.query_one("#process-table", DataTable)
        command = self.t("找不到符合條件的程序", "No matching processes") if self.query_one("#search", Input).value.strip() else ""
        if table.row_count and table.is_valid_coordinate(table.cursor_coordinate):
            key = table.coordinate_to_cell_key(table.cursor_coordinate).row_key
            process = self.process_for_row(table, key)
            if process:
                command = f"PID {process['pid']}  ·  {process['threads'] if process['threads'] is not None else '—'} {self.t('執行緒', 'threads')}\n{clean(process['command'] or process['name'])}"
        self.update_text("process-command", Text(command), layout=True)

    @on(DataTable.RowHighlighted, "#gpu-processes")
    def update_gpu_command(self):
        table = self.query_one("#gpu-processes", DataTable)
        command = self.t("未取得 GPU 程序", "No GPU processes reported")
        if table.row_count:
            key = table.coordinate_to_cell_key(table.cursor_coordinate).row_key
            command = f"GPU {table.get_cell(key, 'device')}  ·  PID {table.get_cell(key, 'pid')}\n{table.get_cell(key, 'command')}"
        self.update_text("gpu-command", Text(command), layout=True)

    @on(DataTable.RowHighlighted, "#storage-network-processes")
    def update_network_command(self):
        table = self.query_one("#storage-network-processes", DataTable)
        command = ""
        if table.row_count and table.is_valid_coordinate(table.cursor_coordinate):
            key = table.coordinate_to_cell_key(table.cursor_coordinate).row_key
            command = f"PID {table.get_cell(key, 'pid')}\n{table.get_cell(key, 'command')}"
        self.update_text("network-command", Text(command), layout=True)

    def apply_settings(self, settings):
        self.settings = deepcopy(settings)
        self.interval = settings["interval"]
        self.language = settings["language"]
        self.apply_language()

    def notify_events(self, events):
        from .screens import event_label
        for event in events:
            resolved = event.get("status") == "resolved" or event.get("resolved_at") is not None
            label = event_label(event, self.language)
            if resolved:
                label += self.t(" · 已恢復", " · Recovered")
            self.notify(label, severity="information" if resolved else "warning", timeout=8)

    def set_alert_count(self, count):
        button = self.query_one("#alert-indicator", Button)
        button.label = f"!{count}"
        button.display = count > 0

    def history_store(self):
        from .history import HistoryStore
        return HistoryStore(self.settings.get("history_path"), retention_days=self.settings["retention_days"])

    @on(Button.Pressed, "#tools-menu")
    def action_tools(self):
        from .screens import ToolsScreen
        self._tool_target = self.selected_process()
        self.push_screen(ToolsScreen(self.language), self._tool_chosen)

    def _tool_chosen(self, action):
        if action is not None:
            getattr(self, "action_" + action)()

    def action_settings(self):
        from .screens import SettingsScreen
        self.push_screen(SettingsScreen(self.language))

    def action_history(self):
        from .screens import HistoryScreen
        try:
            host_id = "demo:" + self.snapshot["hostname"] if self.demo_gpus and self.snapshot else "local"
            self.push_screen(HistoryScreen(self.history_store(), self.language, host_id))
        except (OSError, sqlite3.Error) as error:
            self.notify(self.t("無法開啟歷史：", "Could not open history: ") + str(error), severity="error")

    @on(Button.Pressed, "#alert-indicator")
    def action_alerts(self):
        from .screens import AlertsScreen
        try:
            self.push_screen(AlertsScreen(self.history_store(), self.language))
        except (OSError, sqlite3.Error) as error:
            self.notify(self.t("無法開啟事件：", "Could not open alerts: ") + str(error), severity="error")

    def selected_process(self):
        if isinstance(self.screen, CommandScreen):
            return self.screen.kill_target
        if not self.snapshot:
            return None
        table = self.focused
        if not isinstance(table, DataTable) or table.id not in (*PROCESS_TABLES, "gpu-processes"):
            active = self.query_one("#content", ContentSwitcher).current
            identifier = {"overview": "overview-processes", "processes": "process-table",
                          "gpu": "gpu-processes"}.get(active)
            if not identifier:
                return self._tool_target
            table = self.query_one("#" + identifier, DataTable)
        if not table.row_count or not table.is_valid_coordinate(table.cursor_coordinate):
            return None
        key = table.coordinate_to_cell_key(table.cursor_coordinate).row_key
        if table.id == "gpu-processes":
            pid = int(key.value.split(":")[1])
            return next((p for p in self.snapshot["processes"] if p["pid"] == pid), None)
        return self.process_for_row(table, key)

    def action_inspect_process(self):
        from .screens import ProcessScreen
        process = self.selected_process()
        if process is None:
            self.notify(self.t("請先選取程序", "Select a process first"), severity="warning")
            return
        self.push_screen(ProcessScreen(process, self.snapshot, self.language))

    def action_tree(self):
        self.tree_mode = not self.tree_mode
        self.action_page("processes")
        self.draw()
        self.query_one("#process-table").focus()
        self.query_one("#process-panel").border_title = self.t("程序樹", "Process tree") if self.tree_mode else self.t("程序", "Processes")
        self.notify(self.t("程序樹", "Process tree") if self.tree_mode else self.t("程序清單", "Process list"))

    def action_help(self):
        text = self.t(
            "1–6  切換頁面\n/  搜尋程序、PID、使用者或指令\nEnter  完整指令\nD  程序診斷與控制\nT  程序樹 / 清單\nV  Swap 明細\nH  歷史回看\nA  警報事件\nS  設定\nW  網頁與多主機\nSpace  暫停畫面（持續記錄）\nC / M  CPU / 記憶體排序\nK  強制結束選取的程序\nL  English\nEsc  返回 / 清除搜尋\nQ / Ctrl+C / 右鍵  離開",
            "1–6  Switch page\n/  Search name, PID, user or command\nEnter  Full command\nD  Process details and controls\nT  Process tree / list\nV  Swap details\nH  History\nA  Alerts\nS  Settings\nW  Web dashboard and hosts\nSpace  Pause display (recording continues)\nC / M  Sort by CPU / memory\nK  Kill selected process\nL  繁體中文\nEsc  Back / clear search\nQ / Ctrl+C / right-click  Quit")
        self.push_screen(CommandScreen(self.t("快捷鍵", "Shortcuts"), text, self.language))

    @work(thread=True, exit_on_error=False, exclusive=True, group="web-launch")
    def action_web(self):
        from .launcher import open_dashboard
        try:
            url = open_dashboard(self.settings)
        except (OSError, RuntimeError) as error:
            self.call_from_thread(self.notify, self.t("網頁啟動失敗：", "Could not start dashboard: ") + str(error), severity="error")
            return
        self.call_from_thread(self.notify, self.t("網頁已開啟：", "Dashboard ready: ") + url, timeout=12)
