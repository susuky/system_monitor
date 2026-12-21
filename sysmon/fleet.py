"""Read Vital snapshot streams over the user's existing SSH connections."""
from __future__ import annotations

from collections import deque
import json
import math
import os
from pathlib import Path
import re
import subprocess
import threading
import time
from typing import Any, Callable

DEFAULT_COMMAND = "vital --agent --interval 2"
MAX_SNAPSHOT_BYTES = 8 * 1024 * 1024


def validate_host(host: dict[str, Any]) -> dict[str, str]:
    if not isinstance(host, dict):
        raise ValueError("Each host must be an object")
    identity = str(host.get("id", "")).strip()
    target = str(host.get("target", "")).strip()
    name = str(host.get("name", "")).strip() or target
    command = str(host.get("command", "")).strip() or DEFAULT_COMMAND
    if not re.fullmatch(r"[A-Za-z0-9_.-]{1,64}", identity) or identity == "local":
        raise ValueError("Host ID must be 1–64 letters, digits, dots, dashes or underscores; local is reserved")
    if not target or target.startswith("-") or not re.fullmatch(r"[A-Za-z0-9_.@:\[\]-]{1,255}", target):
        raise ValueError("SSH target must be a hostname, IP address, SSH alias or user@host")
    if not name or len(name) > 100:
        raise ValueError("Host name must contain 1–100 characters")
    if len(command) > 2000 or any(char in command for char in "\r\n\x00"):
        raise ValueError("Agent command must be a single line of at most 2000 characters")
    return {"id": identity, "name": name, "target": target, "command": command}


def ssh_argv(host: dict[str, Any]) -> list[str]:
    host = validate_host(host)
    executable = "ssh"
    if os.name == "nt":
        git_ssh = Path(os.environ.get("ProgramFiles", r"C:\Program Files")) / "Git" / "usr" / "bin" / "ssh.exe"
        if git_ssh.is_file():
            executable = str(git_ssh)
    return [executable, "-T", "-o", "BatchMode=yes", "-o", "ConnectTimeout=8",
            "-o", "ServerAliveInterval=5", "-o", "ServerAliveCountMax=2",
            "--", host["target"], host["command"]]


def parse_snapshot(line: str) -> dict[str, Any]:
    if len(line.encode("utf-8")) > MAX_SNAPSHOT_BYTES:
        raise ValueError("Agent snapshot exceeds 8 MiB")
    snapshot = json.loads(line)
    if not isinstance(snapshot, dict):
        raise ValueError("Agent did not return a snapshot object")
    stamp = snapshot.get("timestamp")
    if not isinstance(stamp, (int, float)) or not math.isfinite(stamp):
        raise ValueError("Agent snapshot has no valid timestamp")
    if not isinstance(snapshot.get("cpu"), dict) or not isinstance(snapshot.get("memory"), dict):
        raise ValueError("Agent snapshot has no CPU or memory readings")
    if not isinstance(snapshot.get("processes", []), list) or not isinstance(snapshot.get("gpus", []), list):
        raise ValueError("Agent process and GPU readings must be lists")
    return snapshot


class RemoteHost:
    def __init__(self, host: dict[str, Any], on_sample: Callable, on_status: Callable,
                 *, popen: Callable = subprocess.Popen, stale_after: float = 20.0) -> None:
        self.host = validate_host(host)
        self._on_sample, self._on_status, self._popen = on_sample, on_status, popen
        self.stale_after = stale_after
        self._stop = threading.Event()
        self._lock = threading.RLock()
        self._process: subprocess.Popen | None = None
        self._thread: threading.Thread | None = None
        self._status = "connecting"
        self._error = ""
        self._last_seen: float | None = None
        self._connection_started = time.monotonic()
        self._last_sample_monotonic: float | None = None
        self._snapshot: dict | None = None

    def state(self) -> dict[str, Any]:
        with self._lock:
            return {**self.host, "status": self._status, "error": self._error,
                    "last_seen": self._last_seen, "snapshot": self._snapshot}

    def _set_status(self, status: str, error: str = "") -> None:
        with self._lock:
            changed = self._status != status
            self._status, self._error = status, error
        if changed and status in ("online", "offline"):
            self._on_status(self.host["id"], status == "online", error)

    def start(self) -> None:
        if self._thread is None:
            self._thread = threading.Thread(target=self._run, name=f"vital-ssh-{self.host['id']}", daemon=True)
            self._thread.start()

    @staticmethod
    def _terminate(process: subprocess.Popen) -> None:
        if process.poll() is None:
            process.terminate()
            try:
                process.wait(timeout=2)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait(timeout=2)

    def stop(self) -> None:
        self._stop.set()
        with self._lock:
            process = self._process
        if process is not None:
            self._terminate(process)
        if self._thread is not None and self._thread is not threading.current_thread():
            self._thread.join(timeout=4)

    def check_stale(self) -> None:
        with self._lock:
            process = self._process
            deadline = self._last_sample_monotonic or self._connection_started
            age = time.monotonic() - deadline
        if process is not None and age > self.stale_after:
            self._set_status("offline", f"No sample received for {self.stale_after:g} seconds")
            self._terminate(process)

    def _run(self) -> None:
        delay = 2.0
        while not self._stop.is_set():
            errors: deque[str] = deque(maxlen=8)
            process = None
            stderr_thread = None
            try:
                with self._lock:
                    self._connection_started = time.monotonic()
                    self._last_sample_monotonic = None
                process = self._popen(ssh_argv(self.host), stdin=subprocess.DEVNULL,
                                      stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                      text=True, encoding="utf-8", errors="replace", bufsize=1,
                                      creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0))
                with self._lock:
                    self._process = process
                def read_errors() -> None:
                    for line in process.stderr:
                        errors.append(line.strip()[:500])
                stderr_thread = threading.Thread(target=read_errors, name="vital-ssh-errors", daemon=True)
                stderr_thread.start()
                while not self._stop.is_set():
                    line = process.stdout.readline(MAX_SNAPSHOT_BYTES + 1)
                    if not line:
                        break
                    if not line.strip():
                        continue
                    snapshot = parse_snapshot(line)
                    self._on_sample(snapshot, self.host["id"])
                    with self._lock:
                        self._last_seen, self._snapshot = time.time(), snapshot
                        self._last_sample_monotonic = time.monotonic()
                    self._set_status("online")
                    delay = 2.0
                if not self._stop.is_set():
                    if stderr_thread is not None:
                        stderr_thread.join(timeout=.2)
                    self._set_status("offline", "\n".join(errors)[-1200:] or "SSH agent stream ended")
            except (OSError, ValueError, TypeError) as error:
                if not self._stop.is_set():
                    self._set_status("offline", str(error))
            finally:
                if process is not None:
                    self._terminate(process)
                    for stream in (process.stdout, process.stderr):
                        if stream is not None:
                            stream.close()
                if stderr_thread is not None:
                    stderr_thread.join(timeout=.2)
                with self._lock:
                    self._process = None
            self._stop.wait(delay)
            delay = min(30.0, delay * 2)


class Fleet:
    def __init__(self, on_sample: Callable, on_status: Callable) -> None:
        self._on_sample, self._on_status = on_sample, on_status
        self._hosts: dict[str, RemoteHost] = {}
        self._lock = threading.RLock()
        self._configure_lock = threading.Lock()

    def configure(self, hosts: list[dict]) -> None:
        validated = [validate_host(host) for host in hosts]
        if len({host["id"] for host in validated}) != len(validated):
            raise ValueError("Host IDs must be unique")
        wanted = {host["id"]: host for host in validated}
        with self._configure_lock:
            with self._lock:
                removed = [self._hosts.pop(identity) for identity, worker in list(self._hosts.items())
                           if identity not in wanted or worker.host != wanted[identity]]
            for worker in removed:
                worker.stop()
            with self._lock:
                for identity, host in wanted.items():
                    if identity not in self._hosts:
                        self._hosts[identity] = RemoteHost(host, self._on_sample, self._on_status)
                        self._hosts[identity].start()

    def states(self) -> list[dict]:
        with self._lock:
            return [worker.state() for worker in self._hosts.values()]

    def check_stale(self) -> None:
        with self._lock:
            workers = list(self._hosts.values())
        for worker in workers:
            worker.check_stale()

    def close(self) -> None:
        with self._configure_lock:
            with self._lock:
                workers, self._hosts = list(self._hosts.values()), {}
            for worker in workers:
                worker.stop()
