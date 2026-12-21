"""Persistent interface and monitoring settings."""

from __future__ import annotations

from copy import deepcopy
import json
import math
import os
from pathlib import Path
import re
import tempfile
from typing import Any
from urllib.parse import urlsplit


LANGUAGES = ("en", "zh-TW")
DEFAULT_LANGUAGE = "zh-TW"
DEFAULT_SETTINGS: dict[str, Any] = {
    "language": DEFAULT_LANGUAGE,
    "interval": 1.0,
    "history_enabled": True,
    "history_interval": 5.0,
    "retention_days": 7,
    "alerts_enabled": True,
    "alert_duration": 30.0,
    "gpu_idle_duration": 300.0,
    "notification_webhook_url": "",
    "notification_webhook_format": "json",
    "thresholds": {
        "cpu": 95.0, "memory": 90.0, "gpu_memory": 95.0,
        "gpu_temperature": 85.0, "disk": 90.0, "gpu_idle": 5.0,
    },
    "fleet": [],
    "web_port": 8765,
}


class SettingsError(ValueError):
    def __init__(self, kind: str, path: Path, detail: str) -> None:
        self.kind = kind
        self.path = path
        self.detail = detail
        message = {"read": "Cannot read", "format": "Invalid", "write": "Cannot save"}[kind]
        super().__init__(f"{message} settings at {path}: {detail}")


def _path() -> Path:
    directory = os.environ.get("XDG_CONFIG_HOME") or Path.home() / ".config"
    return Path(directory) / "vital" / "config.json"


def default_history_path() -> Path:
    directory = os.environ.get("XDG_DATA_HOME")
    if not directory:
        directory = (os.environ.get("LOCALAPPDATA") if os.name == "nt" else None)
    return Path(directory or Path.home() / ".local" / "share") / "vital" / "history.sqlite3"


def _read_data() -> tuple[dict[str, Any], Path, bool]:
    path = _path()
    if not path.exists():
        path = path.parent.parent / "sysmon" / "config.json"
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
    except FileNotFoundError:
        return {}, path, False
    except (json.JSONDecodeError, UnicodeDecodeError) as error:
        raise SettingsError("format", path, str(error)) from error
    except OSError as error:
        raise SettingsError("read", path, str(error)) from error
    if not isinstance(data, dict):
        raise SettingsError("format", path, "Expected a JSON object")
    return data, path, True


def load_language() -> str:
    data, path, exists = _read_data()
    if not exists:
        return DEFAULT_LANGUAGE
    if data.get("language") not in LANGUAGES:
        raise SettingsError("format", path, 'Expected {"language": "en"} or {"language": "zh-TW"}')
    return data["language"]


def _write_data(data: dict[str, Any]) -> None:
    path = _path()
    temporary = None
    try:
        path.parent.mkdir(parents=True, exist_ok=True)
        with tempfile.NamedTemporaryFile(
            mode="w", encoding="utf-8", dir=path.parent, prefix=".config-", suffix=".tmp", delete=False,
        ) as stream:
            temporary = Path(stream.name)
            json.dump(data, stream, ensure_ascii=False, allow_nan=False, indent=2)
            stream.write("\n")
        os.replace(temporary, path)
    except OSError as error:
        raise SettingsError("write", path, str(error)) from error
    finally:
        if temporary is not None:
            temporary.unlink(missing_ok=True)


def save_language(language: str) -> None:
    if language not in LANGUAGES:
        raise ValueError(f"Unsupported language: {language}")
    try:
        data, _, _ = _read_data()
    except SettingsError as error:
        # An explicit --lang also repairs unreadable JSON, as the CLI has always allowed.
        if error.kind == "read":
            raise SettingsError("write", _path(), error.detail) from error
        data = {}
    data["language"] = language
    _write_data(data)


def validate_settings(values: dict[str, Any]) -> dict[str, Any]:
    if not isinstance(values, dict):
        raise ValueError("Expected settings object")
    result = deepcopy(DEFAULT_SETTINGS)
    result.update(deepcopy(values))
    if result["language"] not in LANGUAGES:
        raise ValueError("Unsupported language")
    for key in ("history_enabled", "alerts_enabled"):
        if not isinstance(result[key], bool):
            raise ValueError(f"{key} must be true or false")
    url = result["notification_webhook_url"]
    if not isinstance(url, str):
        raise ValueError("Webhook URL must be a string")
    url = url.strip()
    if url:
        try:
            parsed = urlsplit(url)
            valid = (parsed.scheme in ("http", "https") and bool(parsed.hostname)
                     and not any(char.isspace() or ord(char) < 32 for char in url))
            parsed.port
        except ValueError:
            valid = False
        if not valid:
            raise ValueError("Webhook URL must be a complete http:// or https:// address")
    result["notification_webhook_url"] = url
    if result["notification_webhook_format"] not in ("json", "slack", "discord"):
        raise ValueError("Webhook format must be json, slack or discord")
    ranges = {
        "interval": (0.2, 3600), "history_interval": (0.2, 3600),
        "retention_days": (1, 365), "alert_duration": (0, 86400),
        "gpu_idle_duration": (0, 86400), "web_port": (1, 65535),
    }
    for key, (minimum, maximum) in ranges.items():
        value = result[key]
        if isinstance(value, bool) or not isinstance(value, (int, float)) or not math.isfinite(value):
            raise ValueError(f"{key} must be a finite number")
        if not minimum <= value <= maximum:
            raise ValueError(f"{key} must be between {minimum:g} and {maximum:g}")
        if key in ("retention_days", "web_port"):
            if value != int(value):
                raise ValueError(f"{key} must be an integer")
            result[key] = int(value)
    supplied = result.get("thresholds")
    if not isinstance(supplied, dict):
        raise ValueError("thresholds must be an object")
    thresholds = deepcopy(DEFAULT_SETTINGS["thresholds"])
    thresholds.update(supplied)
    for key, value in thresholds.items():
        if key not in DEFAULT_SETTINGS["thresholds"]:
            raise ValueError(f"Unknown alert threshold: {key}")
        if value is None:
            continue
        maximum = 150 if key == "gpu_temperature" else 100
        if isinstance(value, bool) or not isinstance(value, (int, float)) or not math.isfinite(value):
            raise ValueError(f"{key} threshold must be a finite number or null")
        if not 0 <= value <= maximum:
            raise ValueError(f"{key} threshold must be between 0 and {maximum}")
    result["thresholds"] = thresholds
    fleet = result["fleet"]
    if not isinstance(fleet, list):
        raise ValueError("fleet must be a list")
    seen = {"local"}
    for host in fleet:
        if not isinstance(host, dict):
            raise ValueError("Each host must be an object")
        identifier = host.get("id", "")
        if not isinstance(identifier, str) or not re.fullmatch(r"[A-Za-z0-9_.-]+", identifier):
            raise ValueError("Host id must contain letters, numbers, dots, dashes or underscores")
        if identifier in seen:
            raise ValueError(f"Duplicate or reserved host id: {identifier}")
        seen.add(identifier)
        for key in ("name", "target", "command"):
            value = host.get(key, "")
            if not isinstance(value, str) or not value.strip() or any(ord(char) < 32 for char in value):
                raise ValueError(f"Host {identifier}: {key} is required")
        if host["target"].startswith("-"):
            raise ValueError("SSH target cannot begin with '-'")
    return result


def load_settings() -> dict[str, Any]:
    data, path, exists = _read_data()
    if exists and data.get("language") not in LANGUAGES:
        raise SettingsError("format", path, "A supported language is required")
    try:
        return validate_settings(data)
    except ValueError as error:
        raise SettingsError("format", path, str(error)) from error


def save_settings(changes: dict[str, Any]) -> dict[str, Any]:
    data, _, _ = _read_data()
    if not isinstance(changes, dict):
        raise ValueError("Expected settings object")
    if "thresholds" in changes and isinstance(changes["thresholds"], dict):
        existing_thresholds = data.get("thresholds", {})
        merged = dict(existing_thresholds) if isinstance(existing_thresholds, dict) else {}
        merged.update(changes["thresholds"])
        changes = {**changes, "thresholds": merged}
    data.update(changes)
    values = validate_settings(data)
    _write_data(values)
    return values


class SettingsWatcher:
    """Reload settings only after the file changes; explicit startup options stay intact."""

    def __init__(self) -> None:
        self._source, self._modified_at, self._size, self._inode = self._file_state()

    @staticmethod
    def _file_state() -> tuple[Path, int | None, int | None, int | None]:
        path = _path()
        if not path.exists():
            path = path.parent.parent / "sysmon" / "config.json"
        try:
            stat = path.stat()
            return path, stat.st_mtime_ns, stat.st_size, stat.st_ino
        except FileNotFoundError:
            return path, None, None, None
        except OSError as error:
            raise SettingsError("read", path, str(error)) from error

    def sync(self) -> None:
        self._source, self._modified_at, self._size, self._inode = self._file_state()

    def poll(self) -> dict[str, Any] | None:
        source, modified_at, size, inode = self._file_state()
        if (source == self._source and modified_at == self._modified_at
                and size == self._size and inode == self._inode):
            return None
        settings = load_settings()
        self._source, self._modified_at, self._size, self._inode = source, modified_at, size, inode
        return settings


_STATUS_EN = {
    "系統未提供 CPU 功耗感測器": "CPU power sensor unavailable",
    "無權讀取 CPU 功耗": "Permission denied reading CPU power",
    "CPU 功耗感測器讀取失敗": "Cannot read CPU power sensor",
    "等待下一次取樣": "Waiting for next sample",
    "無法讀取程序流量": "Process traffic unavailable",
    "以系統管理員身分開啟 Vital": "Run Vital as administrator",
    "CPU 功耗計數器已重設": "CPU power counter reset",
    "未安裝 NVIDIA GPU 支援（nvidia-ml-py）": "NVIDIA GPU support not installed (nvidia-ml-py)",
    "無法讀取 NVIDIA GPU": "Cannot read NVIDIA GPU",
    "未偵測到 NVIDIA GPU": "No NVIDIA GPU detected",
    "WSL 未提供完整 GPU 程序清單": "WSL does not expose all GPU processes",
    "Windows WDDM 未提供逐程序顯存": "Windows WDDM does not expose per-process VRAM",
    "Jetson GPU 程序資料不可用": "Jetson GPU process data unavailable",
    "無法讀取 Jetson GPU 使用率": "Cannot read Jetson GPU utilization",
    "無權讀取": "Permission denied",
    "無法讀取檔案系統": "Cannot read filesystem",
    "/proc/stat 缺少 CPU 計數器": "CPU counters missing from /proc/stat",
}


def translate_status(text: str, language: str) -> str:
    if language != "en" or not text:
        return text
    if "；" in text:
        return "; ".join(translate_status(part, language) for part in text.split("；"))
    if text in _STATUS_EN:
        return _STATUS_EN[text]
    if text.startswith("無法讀取 NVIDIA GPU："):
        return "Cannot read NVIDIA GPU: " + text.split("：", 1)[1]
    match = re.fullmatch(r"GPU (\d+) 無法讀取(?: (C|G|compute|graphics) 程序資料)?", text)
    if match:
        index, kind = match.groups()
        if kind is None:
            return f"Cannot read GPU {index}"
        kind = {"C": "compute", "G": "graphics"}.get(kind, kind)
        return f"Cannot read GPU {index} {kind} processes"
    return text
