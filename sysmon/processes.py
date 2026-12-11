"""Process relationships, on-demand diagnostics and identity-aware controls."""

from __future__ import annotations

import math
import os
import re
import time
from typing import Any, Iterable

import psutil


class ProcessError(RuntimeError):
    """A process operation failed; kind is stable for translated interfaces."""

    def __init__(self, kind: str, pid: int, detail: str = "") -> None:
        self.kind, self.pid, self.detail = kind, pid, detail
        super().__init__(detail or {
            "gone": "The process has exited.",
            "reused": "The selected process has exited and its PID has been reused.",
            "denied": "Permission denied. Open Vital as administrator or as the process owner.",
            "protected": "This process cannot be controlled from Vital.",
            "invalid": "Select a current process and a supported action.",
            "unsupported": "This operation is unavailable on this platform.",
        }.get(kind, kind))


def _current_process(pid: int, create_time: float | None) -> psutil.Process:
    if not isinstance(pid, int) or pid < 0 or create_time is None:
        raise ProcessError("invalid", pid)
    try:
        expected = float(create_time)
        if not math.isfinite(expected):
            raise ProcessError("invalid", pid)
        process = psutil.Process(pid)
        if abs(process.create_time() - expected) >= 0.00001:
            raise ProcessError("reused", pid)
        if not process.is_running():
            raise ProcessError("gone", pid)
        return process
    except psutil.NoSuchProcess as error:
        raise ProcessError("gone", pid) from error
    except psutil.AccessDenied as error:
        raise ProcessError("denied", pid) from error
    except (TypeError, ValueError) as error:
        raise ProcessError("invalid", pid) from error


def process_tree(
    rows: Iterable[dict[str, Any]], *, sort_by: str = "cpu", reverse: bool = True, query: str = "",
) -> list[dict[str, Any]]:
    """Return a stable tree, keeping matching processes and their ancestors.

    CPU and RSS subtree totals include descendants. RSS is the sum of each
    process's resident size; shared pages can occur in several processes.
    """
    nodes = {row["pid"]: dict(row) for row in rows}
    parents: dict[int, int | None] = {}
    for pid, row in nodes.items():
        parent = row.get("ppid")
        if parent == pid or parent not in nodes:
            parent = None
        elif (row.get("create_time") is not None and nodes[parent].get("create_time") is not None
              and nodes[parent]["create_time"] > row["create_time"]):
            parent = None
        parents[pid] = parent
    # A snapshot can straddle reparenting; break cycles before traversing.
    done: set[int] = set()
    for pid in nodes:
        path: set[int] = set()
        cursor = pid
        while cursor is not None and cursor not in done:
            if cursor in path:
                parents[cursor] = None
                break
            path.add(cursor)
            cursor = parents[cursor]
        done.update(path)
    children: dict[int | None, list[int]] = {None: []}
    for pid, parent in parents.items():
        children.setdefault(parent, []).append(pid)
        children.setdefault(pid, [])
    traversal: list[int] = []
    pending = list(children[None])
    while pending:
        pid = pending.pop()
        traversal.append(pid)
        pending.extend(children[pid])
    for pid in reversed(traversal):
        row = nodes[pid]
        row["descendants"] = sum(nodes[child]["descendants"] + 1 for child in children[pid])
        for source, destination in (("cpu", "subtree_cpu"), ("memory", "subtree_memory")):
            values = [row.get(source)] + [nodes[child][destination] for child in children[pid]]
            row[destination] = sum(value for value in values if value is not None) if any(
                value is not None for value in values) else None
    key = {"cpu": "subtree_cpu", "memory": "subtree_memory"}.get(sort_by, sort_by)
    for siblings in children.values():
        present = [pid for pid in siblings if nodes[pid].get(key) is not None]
        missing = [pid for pid in siblings if nodes[pid].get(key) is None]
        present.sort(key=lambda pid: pid)
        present.sort(key=lambda pid: nodes[pid][key], reverse=reverse)
        siblings[:] = present + sorted(missing)
    included = set(nodes)
    query = query.strip().casefold()
    if query:
        included = set()
        for pid, row in nodes.items():
            if query in " ".join(str(row.get(field, "")) for field in ("pid", "name", "user", "command")).casefold():
                cursor = pid
                while cursor is not None and cursor not in included:
                    included.add(cursor)
                    cursor = parents[cursor]
    output = []
    pending = [(pid, 0) for pid in reversed(children[None])]
    while pending:
        pid, depth = pending.pop()
        if pid not in included:
            continue
        row = nodes[pid]
        row["depth"] = depth
        row["tree_name"] = ("  " * depth + "↳ " if depth else "") + (row.get("name") or str(pid))
        output.append(row)
        pending.extend((child, depth + 1) for child in reversed(children[pid]))
    return output


def _priority_name(value: int | None) -> str | None:
    if value is None:
        return None
    if psutil.WINDOWS:
        low = {getattr(psutil, "IDLE_PRIORITY_CLASS", 64), getattr(psutil, "BELOW_NORMAL_PRIORITY_CLASS", 16384)}
        high = {getattr(psutil, "ABOVE_NORMAL_PRIORITY_CLASS", 32768), getattr(psutil, "HIGH_PRIORITY_CLASS", 128),
                getattr(psutil, "REALTIME_PRIORITY_CLASS", 256)}
        return "low" if value in low else "high" if value in high else "normal"
    return "low" if value > 0 else "high" if value < 0 else "normal"


def absolute_script_path(cwd: str | None, argv: list[str]) -> str | None:
    """Resolve a script operand against the process's current working directory."""
    if not argv:
        return None
    executable = os.path.basename(argv[0]).casefold()
    script = None
    if re.fullmatch(r"(?:pythonw?(?:\d+(?:\.\d+)*)?|py)(?:\.exe)?", executable):
        arguments = iter(argv[1:])
        for arg in arguments:
            if arg == "--":
                script = next(arguments, None)
                break
            if arg == "-" or arg.startswith(("-m", "-c")):
                return None
            if arg in {"-W", "-X", "--check-hash-based-pycs"}:
                next(arguments, None)
            elif arg.startswith(("-W", "-X", "--check-hash-based-pycs=")):
                continue
            elif arg.startswith("-"):
                # Python accepts bundled single-letter switches; -c and -m
                # consume code/module names instead of a filesystem path.
                if not arg.startswith("--") and any(flag in arg[1:] for flag in "cmWX"):
                    return None
            else:
                script = arg
                break
    elif executable in {"sh", "bash", "dash", "zsh", "ksh", "node", "node.exe"}:
        if len(argv) > 1 and not argv[1].startswith("-"):
            script = argv[1]
        elif len(argv) > 2 and argv[1] == "--":
            script = argv[2]
    elif os.path.dirname(argv[0]) and executable.endswith(
            (".py", ".pyw", ".sh", ".bash", ".js", ".mjs", ".cjs", ".ps1", ".bat", ".cmd")):
        script = argv[0]

    if not script or script == "-":
        return None
    # On Windows a root-relative path needs the drive from cwd.
    if os.path.isabs(script) and (not psutil.WINDOWS or os.path.splitdrive(script)[0]):
        return os.path.normpath(script)
    if cwd and os.path.isabs(cwd):
        path = os.path.normpath(os.path.join(cwd, script))
        if os.path.isabs(path):
            return path
    return None


def process_location(pid: int, create_time: float | None = None) -> tuple[str | None, str | None]:
    """Read only cwd and argv when the command dialog opens, not while sampling."""
    try:
        process = _current_process(pid, create_time) if create_time is not None else psutil.Process(pid)
        with process.oneshot():
            try:
                cwd = process.cwd()
            except (psutil.AccessDenied, OSError, NotImplementedError):
                cwd = None
            try:
                argv = process.cmdline()
            except (psutil.AccessDenied, OSError, NotImplementedError):
                argv = []
        if process.is_running():
            return cwd, absolute_script_path(cwd, argv)
    except (ProcessError, psutil.Error, OSError, ValueError):
        pass
    return None, None


def inspect_process(
    pid: int, create_time: float, snapshot: dict[str, Any] | None = None,
) -> dict[str, Any]:
    """Read costly details only when a user opens a process."""
    process = _current_process(pid, create_time)
    errors: list[dict[str, str]] = []

    def read(field: str, operation, default=None):
        try:
            return operation()
        except psutil.NoSuchProcess as error:
            raise ProcessError("gone", pid) from error
        except psutil.AccessDenied:
            errors.append({"field": field, "kind": "denied",
                           "message": "Open Vital as administrator or as the process owner."})
        except (NotImplementedError, AttributeError):
            errors.append({"field": field, "kind": "unsupported", "message": "Unavailable on this platform."})
        except OSError as error:
            errors.append({"field": field, "kind": "unavailable", "message": str(error)})
        return default

    with process.oneshot():
        row: dict[str, Any] = {
            "pid": pid, "create_time": create_time, "elapsed": max(0.0, time.time() - create_time),
            "name": read("name", process.name), "status": read("status", process.status),
            "user": read("user", process.username), "ppid": read("parent", process.ppid),
            "exe": read("exe", process.exe), "cwd": read("cwd", process.cwd),
            "command": read("command", process.cmdline, []),
            "thread_count": read("threads", process.num_threads),
            "priority": read("priority", process.nice),
        }
        memory = read("memory", process.memory_info)
        cpu = read("cpu", process.cpu_times)
        io = read("io", process.io_counters)
    row["script_path"] = absolute_script_path(row["cwd"], row["command"] or [])
    row["memory"] = memory.rss if memory else None
    row["virtual_memory"] = memory.vms if memory else None
    row["cpu_seconds"] = (cpu.user + cpu.system) if cpu else None
    row["io"] = io._asdict() if io else None
    row["priority_name"] = _priority_name(row["priority"])
    parent = read("parent", process.parent)
    row["parent"] = None
    if parent:
        try:
            row["parent"] = {"pid": parent.pid, "name": parent.name()}
        except psutil.NoSuchProcess:
            row["parent"] = {"pid": parent.pid, "name": None}
        except psutil.AccessDenied:
            row["parent"] = {"pid": parent.pid, "name": None}
            errors.append({"field": "parent", "kind": "denied",
                           "message": "Open Vital as administrator or as the process owner."})
    threads = read("threads", process.threads, [])
    row["threads"] = [thread._asdict() for thread in sorted(
        threads, key=lambda thread: thread.user_time + thread.system_time, reverse=True)[:32]]
    files = read("files", process.open_files, [])
    row["files_total"] = len(files)
    row["files"] = [entry._asdict() for entry in files[:50]]
    connections = read("connections", lambda: process.net_connections(kind="inet"), [])
    row["connections_total"] = len(connections)
    row["connections"] = [{
        "local": list(entry.laddr), "remote": list(entry.raddr), "status": entry.status,
        "family": int(entry.family), "type": int(entry.type),
    } for entry in connections[:50]]
    row["gpu"] = []
    row["cpu"] = None
    if snapshot:
        sampled = next((entry for entry in snapshot.get("processes", []) if entry["pid"] == pid), None)
        if sampled and sampled.get("create_time") is not None and abs(sampled["create_time"] - create_time) < 0.00001:
            row["cpu"] = sampled.get("cpu")
            for gpu in snapshot.get("gpus", []):
                for entry in gpu.get("processes", []):
                    if entry["pid"] == pid:
                        row["gpu"].append({
                            "index": gpu["index"], "name": gpu["name"], "memory": entry.get("memory"),
                            "utilization": entry.get("gpu_utilization"), "type": entry.get("type"),
                        })
    if not process.is_running():
        raise ProcessError("gone", pid)
    row["errors"] = errors
    row["can_control"] = pid > 1 and pid != os.getpid()
    return row


def control_process(
    pid: int, create_time: float, action: str, *, priority: str | None = None,
) -> dict[str, Any]:
    """Apply one requested action to the selected process identity."""
    if pid <= 1 or pid == os.getpid():
        raise ProcessError("protected", pid)
    if action not in {"terminate", "kill", "suspend", "resume", "priority"}:
        raise ProcessError("invalid", pid)
    if action == "priority" and priority not in {"low", "normal", "high"}:
        raise ProcessError("invalid", pid)
    process = _current_process(pid, create_time)
    try:
        if action == "priority":
            if psutil.WINDOWS:
                values = {"low": psutil.BELOW_NORMAL_PRIORITY_CLASS, "normal": psutil.NORMAL_PRIORITY_CLASS,
                          "high": psutil.HIGH_PRIORITY_CLASS}
            else:
                values = {"low": 10, "normal": 0, "high": -5}
            process.nice(values[priority])
            return {"pid": pid, "action": action, "priority": priority, "status": "applied"}
        getattr(process, action)()
        return {"pid": pid, "action": action, "status": "sent"}
    except psutil.NoSuchProcess as error:
        raise ProcessError("gone", pid) from error
    except psutil.AccessDenied as error:
        raise ProcessError("denied", pid) from error
    except (NotImplementedError, AttributeError) as error:
        raise ProcessError("unsupported", pid) from error
