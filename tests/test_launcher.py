"""Regression coverage for the persistent packaged dashboard."""

import os
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

from sysmon.launcher import open_dashboard


class LauncherTests(unittest.TestCase):
    def test_frozen_dashboard_owns_bundle_after_terminal_exits(self):
        with tempfile.TemporaryDirectory() as directory:
            with patch("sysmon.launcher.default_history_path", return_value=Path(directory) / "history.sqlite3"), \
                 patch("sysmon.launcher._ready", side_effect=[False, True]), \
                 patch("sysmon.launcher.subprocess.Popen") as launch, \
                 patch("sysmon.launcher.webbrowser.open"), \
                 patch.object(sys, "frozen", True, create=True), \
                 patch.dict(os.environ, {"PYINSTALLER_RESET_ENVIRONMENT": "0"}):
                self.assertEqual(open_dashboard({"web_port": 8765}), "http://127.0.0.1:8765/")
                args, kwargs = launch.call_args
                self.assertEqual(args[0], [sys.executable, "--web", "--host", "127.0.0.1", "--port", "8765"])
                self.assertEqual(kwargs["env"]["PYINSTALLER_RESET_ENVIRONMENT"], "1")
                self.assertEqual(os.environ["PYINSTALLER_RESET_ENVIRONMENT"], "0")
