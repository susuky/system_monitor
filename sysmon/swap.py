"""Local swap diagnostics and user-confirmed Linux swap cycling."""

from __future__ import annotations

import json
import os
from pathlib import Path
import re
import subprocess
import sys

import psutil


def linux_swap_devices(path=None):
    source = Path(path) if path is not None else Path(psutil.PROCFS_PATH) / "swaps"
    lines = source.read_text(encoding="utf-8", errors="surrogateescape").splitlines()[1:]
    rows = []
    for line in lines:
        if not line.strip():
            continue
        name, kind, total, used, priority = line.rsplit(None, 4)
        name = re.sub(r"\\([0-7]{3})", lambda match: chr(int(match.group(1), 8)), name)
        rows.append({"name": name, "type": kind, "total": int(total) * 1024,
                     "used": int(used) * 1024, "priority": int(priority)})
    return rows


def swap_devices():
    if not psutil.WINDOWS:
        return linux_swap_devices()
    # Query actual page-file allocations only when the detail screen is open.
    result = subprocess.run(
        ["powershell.exe", "-NoProfile", "-NonInteractive", "-Command",
         "[Console]::OutputEncoding=[Text.Encoding]::UTF8; "
         "@(Get-CimInstance Win32_PageFileUsage -ErrorAction Stop | "
         "Select-Object Name,AllocatedBaseSize,CurrentUsage) | ConvertTo-Json -Compress"],
        capture_output=True, encoding="utf-8-sig", errors="replace", timeout=12,
        creationflags=subprocess.CREATE_NO_WINDOW, check=True,
    )
    values = json.loads(result.stdout or "[]")
    if isinstance(values, dict):
        values = [values]
    return [{"name": row["Name"], "type": "pagefile", "total": int(row["AllocatedBaseSize"]) * 2**20,
             "used": int(row["CurrentUsage"]) * 2**20, "priority": None} for row in (values or [])]


def enough_memory(available, used, total):
    return available >= used + max(512 * 2**20, total * .02)


def clear_swap(progress=lambda message: None):
    """Cycle exactly the active Linux swap devices; restore disabled devices on error.

    This is called only after interactive confirmation and sudo authentication.
    """
    if psutil.WINDOWS:
        raise OSError("Active Windows page files cannot be cycled.")
    if os.geteuid() != 0:
        # Keep the off/on operation within one authenticated process.
        with subprocess.Popen(
            ["sudo", "-n", "--", sys.executable, "-I", str(Path(__file__).resolve()), "--clear"],
            stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
        ) as child:
            last = ""
            for line in child.stdout:
                if line.strip():
                    last = line.strip()
                    progress(last)
            if child.wait():
                raise OSError(last or "Could not clear swap.")
        return
    devices = linux_swap_devices()
    if not devices or not any(row["used"] for row in devices):
        return
    memory = psutil.virtual_memory()
    if not enough_memory(memory.available, sum(row["used"] for row in devices), memory.total):
        raise OSError("Insufficient available RAM to move swap pages back into memory.")
    disabled = []
    try:
        for row in devices:
            progress("swapoff " + row["name"])
            subprocess.run(["swapoff", "--", row["name"]],
                           capture_output=True, text=True, check=True)
            disabled.append(row)
    finally:
        errors = []
        for row in disabled:
            progress("swapon " + row["name"])
            priority = ["-p", str(row["priority"])] if row["priority"] >= 0 else []
            try:
                subprocess.run(["swapon", *priority, "--", row["name"]],
                               capture_output=True, text=True, check=True)
            except (OSError, subprocess.CalledProcessError) as error:
                errors.append(f"{row['name']}: {getattr(error, 'stderr', None) or error}")
        if errors:
            raise OSError("Failed to re-enable swap: " + "; ".join(errors))


if __name__ == "__main__":
    if sys.argv[1:] != ["--clear"] or psutil.WINDOWS or os.geteuid() != 0:
        sys.exit("Clear swap requires an authenticated Linux administrator.")
    try:
        clear_swap(lambda message: print(message, flush=True))
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        sys.exit(getattr(error, "stderr", None) or str(error))
