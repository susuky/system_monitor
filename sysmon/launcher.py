"""Launch the persistent local dashboard from the terminal interface."""

from __future__ import annotations

import json
import os
import subprocess
import sys
import time
import urllib.error
import urllib.request
import webbrowser

from .settings import default_history_path


def _ready(url):
    try:
        with urllib.request.urlopen(url + "api/state?host=local", timeout=0.5) as response:
            data = json.load(response)
        return isinstance(data, dict) and "hosts" in data and "snapshot" in data
    except (OSError, ValueError, urllib.error.URLError):
        return False


def open_dashboard(settings):
    port = settings.get("web_port", 8765)
    url = f"http://127.0.0.1:{port}/"
    if not _ready(url):
        command = [sys.executable]
        if not getattr(sys, "frozen", False):
            command += ["-m", "sysmon"]
        command += ["--web", "--host", "127.0.0.1", "--port", str(port)]
        log_path = default_history_path().parent / "web.log"
        log_path.parent.mkdir(parents=True, exist_ok=True)
        options = {"stdin": subprocess.DEVNULL}
        if getattr(sys, "frozen", False):
            # The web server must own its bundle after the terminal app exits.
            options["env"] = {**os.environ, "PYINSTALLER_RESET_ENVIRONMENT": "1"}
        if os.name == "nt":
            options["creationflags"] = subprocess.CREATE_NO_WINDOW | subprocess.CREATE_NEW_PROCESS_GROUP
        else:
            options["start_new_session"] = True
        with log_path.open("ab") as log:
            process = subprocess.Popen(command, stdout=log, stderr=log, **options)
        deadline = time.monotonic() + 10
        while time.monotonic() < deadline:
            if _ready(url):
                break
            if process.poll() is not None:
                raise RuntimeError(f"{url} · {log_path}")
            time.sleep(0.15)
        else:
            raise RuntimeError(f"{url} · {log_path}")
    if os.name == "nt" or os.environ.get("DISPLAY") or os.environ.get("WAYLAND_DISPLAY"):
        webbrowser.open(url, new=2)
    return url
