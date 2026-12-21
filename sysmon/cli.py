"""命令列入口與定時取樣。"""

from __future__ import annotations

import argparse
from datetime import datetime
from functools import partial
from io import TextIOWrapper
import itertools
import json
import math
import os
import sqlite3
import sys
import time
from typing import TYPE_CHECKING, Any

if TYPE_CHECKING:
    from rich.console import Console

from . import __version__
from .formatting import memory_speed, number, size
from .settings import DEFAULT_LANGUAGE, LANGUAGES, SettingsError, SettingsWatcher, load_language, load_settings, save_language, translate_status


def _text(language: str, zh: str, en: str) -> str:
    return en if language == "en" else zh


class _ArgumentParser(argparse.ArgumentParser):
    def __init__(self, *, language: str, **kwargs: Any) -> None:
        self.language = language
        super().__init__(**kwargs)

    def format_help(self) -> str:
        text = super().format_help()
        return text if self.language == "en" else text.replace("usage: ", "用法：", 1).replace("options:\n", "選項：\n")

    def format_usage(self) -> str:
        text = super().format_usage()
        return text if self.language == "en" else text.replace("usage: ", "用法：", 1)

    def error(self, message: str) -> None:
        if self.language != "en":
            for original, translated in (
                ("unrecognized arguments:", "無法辨識的參數："),
                ("argument ", "參數 "),
                ("expected one argument", "需要一個值"),
                ("invalid choice:", "無效選項："),
                ("choose from", "可選"),
                ("not allowed with", "無法同時使用"),
                ("ignored explicit argument", "不接受額外的值"),
            ):
                message = message.replace(original, translated)
            if message.startswith("參數 "):
                message = message.replace(": ", "：", 1)
        self.print_usage(sys.stderr)
        label = _text(self.language, "錯誤", "error")
        separator = _text(self.language, "：", ": ")
        self.exit(2, f"{self.prog}{separator}{label}{separator}{message}\n")


def _interval(value: str, language: str = DEFAULT_LANGUAGE) -> float:
    message = _text(language, "間隔必須是介於 0.2 與 3600 秒之間的有限數字", "interval must be a finite number between 0.2 and 3600 seconds")
    try:
        number = float(value)
    except ValueError:
        raise argparse.ArgumentTypeError(message) from None
    if not math.isfinite(number) or not 0.2 <= number <= 3600:
        raise argparse.ArgumentTypeError(message)
    return number


def _positive_count(value: str, message: str) -> int:
    try:
        number = int(value)
    except ValueError:
        raise argparse.ArgumentTypeError(message) from None
    if number < 1:
        raise argparse.ArgumentTypeError(message)
    return number


def _parser(language: str = DEFAULT_LANGUAGE) -> argparse.ArgumentParser:
    t = partial(_text, language)
    parser = _ArgumentParser(
        language=language, prog="vital",
        description=t("CPU、GPU、記憶體、磁碟與程序監視器", "CPU, GPU, memory, disk and process monitor"),
        add_help=False,
    )
    parser.add_argument("-h", "--help", action="help", help=t("顯示說明", "show help"))
    parser.add_argument(
        "--version", action="version", version=f"vital {__version__}", help=t("顯示版本", "show version"),
    )
    parser.add_argument(
        "-i", "--interval", type=partial(_interval, language=language), default=None,
        metavar=t("秒", "SECONDS"),
        help=t("更新／取樣間隔（預設：1，最短：0.2）", "refresh/sample interval (default: 1, minimum: 0.2)"),
    )
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--once", "--text", action="store_true", help=t("輸出一次文字摘要", "print one text summary"))
    mode.add_argument(
        "-n", "--samples", type=partial(_positive_count, message=t(
            "取樣次數必須是正整數", "sample count must be a positive integer",
        )), metavar=t("次數", "COUNT"),
        help=t("連續取樣，包含每顆 CPU 核心的使用率", "take consecutive samples with per-core CPU usage"),
    )
    mode.add_argument("--web", action="store_true", help=t("啟動網頁與多主機監控", "start web and multi-host monitoring"))
    mode.add_argument("--agent", action="store_true", help=t("持續輸出 JSON 供遠端監控", "stream JSON for remote monitoring"))
    mode.add_argument("--record", action="store_true", help=t("背景終端持續記錄歷史與警報", "record history and alerts without a dashboard"))
    parser.add_argument("--host", help=t("網頁監聽位址（預設 127.0.0.1）", "web listen address (default: 127.0.0.1)"))
    parser.add_argument("--port", type=int, help=t("網頁連接埠（預設 8765）", "web port (default: 8765)"))
    parser.add_argument(
        "--allow-remote-settings", action="store_true",
        help=t("監聽非本機位址時允許遠端修改設定與測試通知", "allow remote settings and webhook changes on non-loopback addresses"),
    )
    parser.add_argument(
        "--json", action="store_true",
        help=t("輸出 JSON；搭配 --samples 時每行一筆", "print JSON; one line per sample with --samples"),
    )
    parser.add_argument(
        "--lang", choices=LANGUAGES,
        help=t("介面語言，啟動時記住選擇", "interface language; remember this choice on launch"),
    )
    parser.add_argument(
        "--demo-gpus", type=partial(_positive_count, message=t(
            "模擬 GPU 數量必須是正整數", "demo GPU count must be a positive integer",
        )), default=0, metavar=t("數量", "COUNT"),
        help=t("以指定數量的模擬 GPU 取代 GPU 資料", "replace GPU readings with COUNT simulated GPUs"),
    )
    return parser


def print_snapshot(
    snapshot: dict[str, Any], *, per_core: bool, console: Console, language: str = DEFAULT_LANGUAGE,
) -> None:
    """輸出一次量測；連續取樣另列每顆核心。"""
    from rich.table import Table

    cpu, memory = snapshot["cpu"], snapshot["memory"]
    t = partial(_text, language)
    swap = memory["swap"]
    stamp = datetime.fromtimestamp(snapshot["timestamp"]).astimezone().strftime("%Y-%m-%d %H:%M:%S %Z")
    console.print(f"{snapshot['hostname']}  {stamp}", style="bold cyan")
    console.print(
        f"CPU {number(cpu['percent'], '%')}  "
        f"{cpu['physical'] or '—'} {t('核心', 'cores')} / {cpu['logical']} {t('執行緒', 'threads')}  "
        f"{number(cpu['frequency_mhz'], ' MHz')}  "
        f"{t('溫度', 'Temp')} {number(cpu['temperature'], ' °C')}  "
        f"{t('功率', 'Power')} {number(cpu['power_watts'], ' W')}"
    )
    if cpu["power_watts"] is None and cpu["power_status"]:
        console.print(translate_status(cpu["power_status"], language), style="dim")
    load = f"Load {' / '.join(f'{value:.2f}' for value in cpu['load'])}  " if cpu["load"] else ""
    console.print(f"{load}{t('程序', 'Processes')} {len(snapshot['processes'])}")
    console.print(
        f"RAM {t('已用', 'Used')} {size(memory['used'])} / {size(memory['total'])} "
        f"({number(memory['percent'], '%')})  {t('可用', 'Available')} {size(memory['available'])}  "
        f"{t('速率', 'Speed')} {memory_speed(memory.get('speeds_mts', ()))}"
    )
    console.print(
        f"{t('空閒', 'Free')} {size(memory['free'])}  "
        f"Cache {size(memory['cached'])}  Buffers {size(memory['buffers'])}  "
        f"Shared {size(memory['shared'])}"
    )
    console.print(
        f"Swap {size(swap['used'])} / {size(swap['total'])} "
        f"({number(swap['percent'], '%')})"
    )

    if per_core:
        table = Table("CPU", "%usr", "%sys", "%iowait", "%idle", "%busy", box=None)
        for column in table.columns[1:]:
            column.justify = "right"
        rows = [("all", cpu["times"], cpu["percent"])]
        rows.extend(
            (str(cpu_id), times, busy)
            for cpu_id, times, busy in zip(cpu["core_ids"], cpu["per_core_times"], cpu["per_core"])
        )
        for name, times, busy in rows:
            table.add_row(
                name, *(number(times[key]) for key in ("user", "system", "iowait", "idle")),
                number(busy),
            )
        console.print(table)

    for gpu in snapshot["gpus"]:
        console.print(
            f"GPU {gpu['index']} · {gpu['name']}  {number(gpu['utilization'], '%')}"
        )
        gpu_memory = (t("共用系統 RAM", "Shared system RAM") if gpu.get("memory_shared") else
                      f"VRAM {size(gpu['memory_used'])} / {size(gpu['memory_total'])}")
        console.print(
            f"  {gpu_memory}  "
            f"{number(gpu['temperature'], ' °C')}  {number(gpu['power_watts'], ' W')}"
        )
        clocks = f"  {t('核心時脈', 'Core clock')} {number(gpu.get('frequency_mhz'), ' MHz', 0)}"
        if not gpu.get("memory_shared"):
            clocks += f"  {t('顯存時脈', 'VRAM clock')} {number(gpu.get('memory_frequency_mhz'), ' MHz', 0)}"
        console.print(clocks)
    if snapshot["gpu_status"]:
        console.print(translate_status(snapshot["gpu_status"], language), style="dim")

    if snapshot["disks"]:
        table = Table(
            t("磁碟", "Disk"), t("掛載點", "Mount"), t("已用", "Used"), t("剩餘", "Free"),
            t("總計", "Total"), t("使用率", "Usage"), box=None,
        )
        for row in snapshot["disks"]:
            table.add_row(
                row["device"], row["mountpoint"], size(row["used"]),
                size(row["free"]), size(row["total"]),
                translate_status(row["error"], language) if row.get("error") else number(row["percent"], "%"),
            )
        console.print(table)
    if snapshot["disk_io"]:
        table = Table(t("磁碟 I/O", "Disk I/O"), t("讀取 /s", "Read /s"), t("寫入 /s", "Write /s"), t("忙碌", "Busy"), box=None)
        for row in snapshot["disk_io"]:
            table.add_row(
                row["name"], size(row["read_rate"]), size(row["write_rate"]),
                number(row["busy_percent"], "%"),
            )
        console.print(table)
    interfaces = [row for row in snapshot["network"] if row["up"]]
    if interfaces:
        table = Table(t("網路介面", "Network interfaces"), t("接收 /s", "Receive /s"), t("傳送 /s", "Send /s"), box=None)
        for row in interfaces:
            table.add_row(row["name"], size(row["recv_rate"]), size(row["send_rate"]))
        console.print(table)
    processes = snapshot.get("network_processes", [])
    network_status = snapshot.get("network_process_status", "")
    scope = snapshot.get("network_process_scope", "tcp_udp" if snapshot["hardware"]["os"] == "Windows" else "tcp")
    if processes:
        protocols = "TCP" if scope == "tcp" else "TCP/UDP"
        title = f"{protocols} {t('程序流量', 'process traffic')}"
        table = Table("PID", t("程序", "Process"), t("接收 /s", "Receive /s"), t("傳送 /s", "Send /s"),
                      title=title, title_justify="left", box=None)
        for row in processes:
            table.add_row(str(row["pid"]), row["name"] or "—", size(row["recv_rate"]), size(row["send_rate"]))
        console.print(table)
    elif network_status:
        console.print(translate_status(network_status, language), style="dim")


def _sample(args: argparse.Namespace, language: str) -> int:
    from .collector import Collector

    collector = Collector(demo_gpus=args.demo_gpus)
    if not (args.json or args.agent):
        from rich.console import Console

        console = Console(highlight=False, markup=False)
    try:
        deadline = time.monotonic() + args.interval
        collector.sample()
        for index in (itertools.count() if args.agent else range(args.samples or 1)):
            time.sleep(max(0, deadline - time.monotonic()))
            snapshot = collector.sample()
            if args.json or args.agent:
                print(json.dumps(snapshot, ensure_ascii=False, allow_nan=False), flush=True)
            else:
                if index:
                    console.print()
                print_snapshot(snapshot, per_core=args.samples is not None, console=console, language=language)
            deadline += args.interval
    finally:
        collector.close()
    return 0



def _record(args: argparse.Namespace, settings: dict[str, Any]) -> int:
    from .collector import Collector
    from .history import MonitoringSession

    collector = monitoring = None
    try:
        monitoring = MonitoringSession(settings=settings, path=settings.get("history_path"))
        collector = Collector(demo_gpus=args.demo_gpus)
        watcher = SettingsWatcher()
        saved_interval = load_settings()["interval"]
        settings_error = None
        language = settings["language"]
        label = (_text(language, "開始記錄：", "Recording: ") if settings["history_enabled"] else
                 _text(language, "監控中（歷史記錄已停用）：", "Monitoring (history disabled): "))
        print(label + str(monitoring.store.path), file=sys.stderr, flush=True)
        while True:
            started = time.monotonic()
            try:
                changed = watcher.poll()
                if changed is not None:
                    if changed["interval"] != saved_interval:
                        args.interval = changed["interval"]
                    saved_interval = changed["interval"]
                    changed["interval"] = args.interval
                    monitoring.configure(changed)
                    settings = changed
                    language = changed["language"]
                settings_error = None
            except SettingsError as error:
                if settings_error != str(error):
                    print(_text(language, "設定未套用：", "Settings not applied: ") + str(error),
                          file=sys.stderr, flush=True)
                    settings_error = str(error)
            snapshot = collector.sample()
            host_id = "demo:" + snapshot["hostname"] if args.demo_gpus else "local"
            for event in monitoring.ingest(snapshot, host_id=host_id):
                print(f"{event.get('status', '')}: {event.get('title', '')}", file=sys.stderr, flush=True)
            time.sleep(max(0.05, args.interval - (time.monotonic() - started)))
    finally:
        if collector is not None:
            collector.close()
        if monitoring is not None:
            monitoring.close()
    return 0

def main(argv: list[str] | None = None) -> int:
    if sys.platform == "win32":
        for stream in (sys.stdout, sys.stderr):
            if isinstance(stream, TextIOWrapper) and not stream.isatty():
                stream.reconfigure(encoding="utf-8", errors="backslashreplace")
    argv = sys.argv[1:] if argv is None else argv
    language_parser = argparse.ArgumentParser(add_help=False, exit_on_error=False)
    language_parser.add_argument("--lang", choices=LANGUAGES)
    try:
        explicit_language = language_parser.parse_known_args(argv)[0].lang
    except argparse.ArgumentError:
        # The full parser reports invalid language arguments in the saved language.
        explicit_language = None
    language = explicit_language or DEFAULT_LANGUAGE
    try:
        if explicit_language is None:
            language = load_language()
        parser = _parser(language)
        args = parser.parse_args(argv)
        if args.lang is not None:
            save_language(language)
        settings = load_settings()
        args.interval = settings["interval"] if args.interval is None else args.interval
        settings["interval"] = args.interval
        if args.port is not None and not 1 <= args.port <= 65535:
            parser.error(_text(language, "連接埠必須介於 1 與 65535", "port must be between 1 and 65535"))
        if (args.host is not None or args.port is not None) and not args.web:
            parser.error(_text(language, "--host 與 --port 需搭配 --web", "--host and --port require --web"))
        if args.allow_remote_settings and not args.web:
            parser.error(_text(language, "--allow-remote-settings 需搭配 --web", "--allow-remote-settings requires --web"))
        if args.json and (args.web or args.record):
            parser.error(_text(language, "--json 無法搭配 --web 或 --record", "--json is not allowed with --web or --record"))
    except SettingsError as error:
        label = {
            "read": _text(language, "無法讀取設定", "Cannot read settings"),
            "format": _text(language, "設定格式錯誤", "Invalid settings"),
            "write": _text(language, "無法儲存設定", "Cannot save settings"),
        }[error.kind]
        separator = _text(language, "：", ": ")
        print(f"{label}{separator}{error.path}{separator}{error.detail}", file=sys.stderr)
        if error.kind == "format":
            print(_text(language, "請修正設定檔；語言可用 --lang en 或 --lang zh-TW 設定。", "Correct the settings file; use --lang en or --lang zh-TW to set the language."), file=sys.stderr)
        return 2
    try:
        if args.web:
            from .web import run_server
            run_server(host=args.host or "127.0.0.1", port=args.port or settings["web_port"],
                       settings=settings, demo_gpus=args.demo_gpus,
                       allow_remote_settings=args.allow_remote_settings)
            return 0
        if args.record:
            return _record(args, settings)
        if args.once or args.json or args.agent or args.samples is not None:
            return _sample(args, language)
        if not (sys.stdin.isatty() and sys.stdout.isatty()):
            parser.exit(2, _text(
                language, "即時介面需要終端機，請改用 --once、--samples 或 --json。\n",
                "Live view requires a terminal. Use --once, --samples or --json.\n",
            ))
        os.environ.setdefault("TEXTUAL_COLOR_SYSTEM", "truecolor")
        from .app import SystemMonitorApp

        SystemMonitorApp(interval=args.interval, language=language, demo_gpus=args.demo_gpus, settings=settings).run()
    except KeyboardInterrupt:
        return 130
    except BrokenPipeError:
        # A consumer such as `head` may finish before a sampling stream does.
        with open(os.devnull, "w") as null:
            os.dup2(null.fileno(), sys.stdout.fileno())
        return 0
    except (OSError, sqlite3.Error) as error:
        print(str(error), file=sys.stderr)
        return 2
    return 0
