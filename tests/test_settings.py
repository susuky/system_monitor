"""語言保存、設定失敗與命令列的實際輸出。"""

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

from sysmon.settings import SettingsError, load_language, save_language, translate_status


class SettingsTests(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory(prefix="sysmon-settings-test-")
        self.addCleanup(self.directory.cleanup)
        self.environment = patch.dict(os.environ, {"XDG_CONFIG_HOME": self.directory.name})
        self.environment.start()
        self.addCleanup(self.environment.stop)
        self.path = Path(self.directory.name) / "vital" / "config.json"

    def test_rename_preserves_old_language_until_new_settings_are_saved(self):
        legacy = self.path.parent.parent / "sysmon" / "config.json"
        legacy.parent.mkdir()
        legacy.write_text('{"language":"en"}')
        self.assertEqual(load_language(), "en")
        save_language("zh-TW")
        self.assertEqual(load_language(), "zh-TW")
        self.assertEqual(json.loads(legacy.read_text()), {"language": "en"})

    def test_save_load_and_failed_write_preserves_previous_choice(self):
        self.assertEqual(load_language(), "zh-TW")
        save_language("en")
        self.assertEqual(load_language(), "en")
        self.assertEqual(json.loads(self.path.read_text()), {"language": "en"})
        with patch("sysmon.settings.os.replace", side_effect=PermissionError("permission denied")):
            with self.assertRaises(SettingsError) as failure:
                save_language("zh-TW")
        self.assertEqual(failure.exception.kind, "write")
        self.assertEqual(failure.exception.path, self.path)
        self.assertEqual(load_language(), "en")
        self.assertEqual(list(self.path.parent.iterdir()), [self.path])
        save_language("zh-TW")
        self.assertEqual(load_language(), "zh-TW")

    def test_invalid_settings_and_real_path_errors(self):
        self.path.parent.mkdir()
        for content in ('{', '[]', '{"language":"fr"}', '{}'):
            self.path.write_text(content)
            with self.assertRaises(SettingsError) as failure:
                load_language()
            self.assertEqual(failure.exception.kind, "format")
        self.path.unlink()
        self.path.mkdir()
        with self.assertRaises(SettingsError) as failure:
            load_language()
        self.assertEqual(failure.exception.kind, "read")
        with self.assertRaises(SettingsError) as failure:
            save_language("en")
        self.assertEqual(failure.exception.kind, "write")
        self.assertEqual(list(self.path.parent.iterdir()), [self.path])
        with self.assertRaises(ValueError):
            save_language("fr")

    def test_status_translation_preserves_details(self):
        message = "GPU 1 無法讀取；GPU 2 無法讀取 C 程序資料；GPU 3 無法讀取 graphics 程序資料"
        self.assertEqual(translate_status(message, "zh-TW"), message)
        self.assertEqual(
            translate_status(message, "en"),
            "Cannot read GPU 1; Cannot read GPU 2 compute processes; Cannot read GPU 3 graphics processes",
        )
        self.assertEqual(
            translate_status("無法讀取 NVIDIA GPU：Driver not loaded", "en"),
            "Cannot read NVIDIA GPU: Driver not loaded",
        )
        self.assertEqual(translate_status("無權讀取 CPU 功耗", "en"), "Permission denied reading CPU power")
        self.assertEqual(
            translate_status("Windows WDDM 未提供逐程序顯存", "en"),
            "Windows WDDM does not expose per-process VRAM",
        )

    def run_cli(self, *args):
        return subprocess.run(
            [sys.executable, "-m", "sysmon", *args], cwd=Path(__file__).resolve().parents[1],
            encoding="utf-8", capture_output=True, timeout=15,
        )

    def test_live_cli_language_persists_and_json_stays_machine_readable(self):
        english = self.run_cli("--lang", "en", "--once", "-i", "0.2")
        self.assertEqual(english.returncode, 0, english.stderr)
        self.assertIn("cores /", english.stdout)
        self.assertIn("Available", english.stdout)
        self.assertIn("Network", english.stdout)
        self.assertEqual(load_language(), "en")
        help_text = self.run_cli("--help")
        self.assertIn("interface language", help_text.stdout)
        invalid = self.run_cli("--interval", "nan")
        self.assertEqual(invalid.returncode, 2)
        self.assertIn("finite number", invalid.stderr)
        missing_language = self.run_cli("--lang")
        self.assertEqual(missing_language.returncode, 2)
        self.assertIn("expected one argument", missing_language.stderr)
        non_tty = self.run_cli()
        self.assertEqual(non_tty.returncode, 2)
        self.assertIn("requires a terminal", non_tty.stderr)
        snapshot = self.run_cli("--json", "-i", "0.2")
        self.assertEqual(snapshot.returncode, 0, snapshot.stderr)
        data = json.loads(snapshot.stdout)
        self.assertIn("per_core_times", data["cpu"])
        self.assertIn("power_status", data["cpu"])
        self.assertNotIn("language", data)
        chinese = self.run_cli("--lang", "zh-TW", "--once", "-i", "0.2")
        self.assertEqual(chinese.returncode, 0, chinese.stderr)
        self.assertIn("核心 /", chinese.stdout)
        self.assertIn("可用", chinese.stdout)
        self.assertEqual(load_language(), "zh-TW")
        self.path.write_text("invalid JSON")
        broken = self.run_cli("--once", "-i", "0.2")
        self.assertEqual(broken.returncode, 2)
        self.assertIn(str(self.path), broken.stderr)
        repaired = self.run_cli("--lang", "en", "--json", "-i", "0.2")
        self.assertEqual(repaired.returncode, 0, repaired.stderr)
        self.assertEqual(load_language(), "en")

    def test_monitoring_settings_preserve_language_and_unknown_preferences(self):
        from sysmon.settings import load_settings, save_settings
        values = save_settings({"interval": 2.5, "retention_days": 30, "custom_theme": "dark",
                                "thresholds": {"memory": 92}})
        self.assertEqual(values["thresholds"]["cpu"], 95)
        self.assertEqual(values["thresholds"]["memory"], 92)
        save_language("en")
        resumed = load_settings()
        self.assertEqual(resumed["language"], "en")
        self.assertEqual(resumed["interval"], 2.5)
        self.assertEqual(resumed["retention_days"], 30)
        self.assertEqual(resumed["custom_theme"], "dark")
        save_settings({"thresholds": {"cpu": 98}})
        self.assertEqual(load_settings()["thresholds"]["memory"], 92)

    def test_invalid_monitoring_changes_leave_saved_settings_unchanged(self):
        from sysmon.settings import load_settings, save_settings
        saved = save_settings({"interval": 2})
        for changes in ({"interval": float("nan")}, {"retention_days": 0},
                        {"thresholds": {"memory": 120}}, {"history_enabled": "yes"},
                        {"fleet": [{"id": "local", "name": "Local", "target": "x", "command": "vital --agent"}]}):
            with self.assertRaises(ValueError):
                save_settings(changes)
            self.assertEqual(load_settings(), saved)

    def test_history_path_uses_data_location_and_defaults_are_independent(self):
        from sysmon.settings import DEFAULT_SETTINGS, default_history_path, load_settings
        with patch.dict(os.environ, {"XDG_DATA_HOME": self.directory.name}):
            self.assertEqual(default_history_path(), Path(self.directory.name) / "vital" / "history.sqlite3")
        first = load_settings()
        first["thresholds"]["memory"] = 20
        first["fleet"].append({"id": "test"})
        second = load_settings()
        self.assertEqual(second["thresholds"]["memory"], 90)
        self.assertEqual(DEFAULT_SETTINGS["thresholds"]["memory"], 90)
        self.assertEqual(second["fleet"], [])


    def test_settings_watcher_reloads_only_when_saved_file_changes(self):
        from sysmon.settings import SettingsWatcher, save_settings
        watcher = SettingsWatcher()
        self.assertIsNone(watcher.poll())
        save_settings({"history_enabled": False, "interval": 2})
        changed = watcher.poll()
        self.assertFalse(changed["history_enabled"])
        self.assertEqual(changed["interval"], 2)
        self.assertIsNone(watcher.poll())
        save_language("en")
        changed = watcher.poll()
        self.assertEqual(changed["language"], "en")
        self.assertFalse(changed["history_enabled"])
        self.path.unlink()
        self.assertTrue(watcher.poll()["history_enabled"])
        self.assertIsNone(watcher.poll())

    def test_settings_watcher_reports_invalid_changes_then_accepts_repair(self):
        from sysmon.settings import SettingsWatcher, save_settings
        save_settings({"interval": 2})
        watcher = SettingsWatcher()
        self.path.write_text("{")
        with self.assertRaises(SettingsError):
            watcher.poll()
        save_language("en")
        self.assertEqual(watcher.poll()["language"], "en")
        self.assertIsNone(watcher.poll())


    def test_settings_watcher_handles_same_timestamp_writes_and_atomic_replacement(self):
        from sysmon.settings import SettingsWatcher, save_settings
        save_settings({"interval": 2})
        watcher = SettingsWatcher()
        original = self.path.stat()
        self.path.write_text("{")
        os.utime(self.path, ns=(original.st_atime_ns, original.st_mtime_ns))
        with self.assertRaises(SettingsError):
            watcher.poll()
        save_language("en")
        watcher.poll()
        save_settings({"interval": 2})
        watcher.poll()
        original = self.path.stat()
        replacement = self.path.with_suffix(".replacement")
        replacement.write_text(self.path.read_text().replace('"interval": 2', '"interval": 3'))
        self.assertEqual(replacement.stat().st_size, original.st_size)
        os.utime(replacement, ns=(original.st_atime_ns, original.st_mtime_ns))
        os.replace(replacement, self.path)
        self.assertEqual(watcher.poll()["interval"], 3)


if __name__ == "__main__":
    unittest.main()
