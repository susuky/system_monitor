"""Run the observed incident workflows in an isolated desktop/touch browser.

    python -m unittest discover -s tests -p test_web_browser.py -v

Requires Node 22+ and Chrome/Chromium. Set VITAL_BROWSER_CHROME to override
the browser path and VITAL_BROWSER_ARTIFACTS to retain PNG evidence.
"""
import json
import os
from pathlib import Path
import shutil
import subprocess
import unittest

from tests.web_fixture import BrowserFixture

ROOT = Path(__file__).resolve().parents[1]


def chrome_path():
    configured = os.environ.get("VITAL_BROWSER_CHROME")
    if configured:
        return configured if Path(configured).is_file() else None
    for executable in ("google-chrome", "chromium", "chromium-browser", "chrome"):
        found = shutil.which(executable)
        if found:
            return found
    for base in (os.environ.get("ProgramFiles"), os.environ.get("ProgramFiles(x86)"),
                 os.environ.get("LOCALAPPDATA")):
        if base:
            path = Path(base) / "Google" / "Chrome" / "Application" / "chrome.exe"
            if path.is_file():
                return str(path)
    return None


NODE = shutil.which("node")
CHROME = chrome_path()


@unittest.skipUnless(NODE and CHROME, "Node 22+ and Chrome are required for browser workflows")
class BrowserWorkflowTests(unittest.TestCase):
    def run_viewport(self, width, height, *, demo=False):
        with BrowserFixture(demo=demo) as fixture:
            config = {
                **fixture.config(), "chrome": CHROME,
                "width": width, "height": height, "demo": demo,
                "artifactDir": os.environ.get("VITAL_BROWSER_ARTIFACTS"),
            }
            result = subprocess.run(
                [NODE, str(ROOT / "tests" / "browser_workflows.cjs"), json.dumps(config)],
                cwd=ROOT, capture_output=True, text=True, encoding="utf-8", timeout=90,
            )
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            evidence = json.loads(result.stdout)
            self.assertEqual(evidence["width"], width)
            print(json.dumps(evidence, ensure_ascii=False), flush=True)

    def test_demo_host_events_are_visible_on_first_navigation(self):
        self.run_viewport(390, 844, demo=True)

    def test_desktop_incident_offline_and_gpu_capacity(self):
        self.run_viewport(1280, 960)

    def test_phone_incident_offline_and_gpu_capacity(self):
        self.run_viewport(390, 844)

    def test_narrow_phone_incident_offline_and_gpu_capacity(self):
        self.run_viewport(320, 740)


if __name__ == "__main__":
    unittest.main()
