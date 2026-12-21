"""Notification delivery through real loopback HTTP endpoints."""

from copy import deepcopy
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
from queue import Queue
import tempfile
import threading
import time
import unittest
from unittest.mock import patch
from urllib.error import HTTPError
from urllib.request import Request, urlopen

from sysmon.history import HistoryStore, MonitoringSession
from sysmon.notifications import NotificationDelivery, NotificationError
from sysmon.settings import DEFAULT_SETTINGS, load_settings, save_settings, validate_settings
from sysmon.web import MonitorController, make_server


class WebhookSink:
    def __init__(self):
        self.requests = Queue()
        self.paths = Queue()
        self.code = 204
        self.release = threading.Event()
        self.release.set()
        sink = self

        class Handler(BaseHTTPRequestHandler):
            def do_POST(self):
                body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
                sink.paths.put(self.path)
                sink.requests.put((self.headers.get_content_type(), body))
                sink.release.wait(5)
                self.send_response(sink.code)
                self.send_header("Content-Length", "0")
                self.end_headers()

            def log_message(self, *args):
                pass

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.server.daemon_threads = True
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()
        self.url = f"http://127.0.0.1:{self.server.server_port}/secret-token"

    def close(self):
        self.release.set()
        self.server.shutdown()
        self.server.server_close()
        self.thread.join(timeout=2)

    def receive(self):
        content_type, payload = self.requests.get(timeout=3)
        assert content_type == "application/json"
        return payload


def snapshot(stamp, cpu=20):
    return {"timestamp": stamp, "hostname": "gpu-workstation",
            "cpu": {"percent": cpu}, "memory": {"percent": 20},
            "processes": [{"pid": 100, "name": "trainer", "cpu": 99,
                           "command": "train --token private-value"}],
            "gpus": [], "disks": []}


class NotificationTests(unittest.TestCase):
    def setUp(self):
        self.sink = WebhookSink()
        self.addCleanup(self.sink.close)
        self.settings = deepcopy(DEFAULT_SETTINGS)
        self.settings.update(notification_webhook_url=self.sink.url, alert_duration=0,
                             history_enabled=False)
        self.store = HistoryStore(":memory:")
        self.addCleanup(self.store.close)
        self.session = MonitoringSession(self.settings, store=self.store)
        self.addCleanup(self.session.close)

    def wait_status(self, notifier, expected):
        deadline = time.monotonic() + 3
        while time.monotonic() < deadline:
            if notifier.status()["status"] == expected:
                return notifier.status()
            time.sleep(.01)
        self.fail(f"Expected {expected}, received {notifier.status()}")

    def test_resource_open_and_recovery_deliver_once_without_private_process_data(self):
        opened = self.session.ingest(snapshot(100, 99))
        self.assertEqual(len(opened), 1)
        for stamp in range(101, 106):
            self.assertEqual(self.session.ingest(snapshot(stamp, 99)), [])
        resolved = self.session.ingest(snapshot(106, 20))
        self.assertEqual(len(resolved), 1)
        messages = [self.sink.receive(), self.sink.receive()]
        self.assertEqual([m["status"] for m in messages], ["active", "resolved"])
        self.assertEqual([m["event_id"] for m in messages], [opened[0]["id"]] * 2)
        self.assertEqual(messages[0]["host"], "gpu-workstation")
        self.assertEqual(messages[0]["rule"], "cpu")
        self.assertEqual(messages[0]["value"], 99)
        self.assertEqual(messages[0]["threshold"], 95)
        self.assertEqual(messages[1]["value"], 20)
        self.assertNotIn("private-value", json.dumps(messages))
        self.assertNotIn("command", json.dumps(messages))
        state = self.wait_status(self.session.notifications, "delivered")
        self.assertGreater(state["last_sent_at"], 0)
        self.assertEqual(state["last_error"], "")
        self.assertTrue(self.sink.requests.empty())

    def test_offline_and_reconnected_hosts_deliver_with_the_configured_name(self):
        self.session.configure({"fleet": [{"id": "remote", "name": "Training host",
                                          "target": "remote", "command": "vital --agent"}]})
        self.session.host_status("remote", False, "SSH secret-token failed")
        self.session.host_status("remote", False, "SSH secret-token failed")
        self.session.ingest(snapshot(time.time()), "remote")
        first, second = self.sink.receive(), self.sink.receive()
        self.assertEqual(first["rule"], "host_offline")
        self.assertEqual(first["host"], "Training host")
        self.assertEqual([first["status"], second["status"]], ["active", "resolved"])
        self.assertNotIn("secret-token", json.dumps([first, second]))

    def test_slow_receiver_does_not_hold_sampling(self):
        self.sink.release.clear()
        complete = threading.Event()
        failure = []

        def collect():
            try:
                self.session.ingest(snapshot(100, 99))
                self.session.ingest(snapshot(101, 98))
            except Exception as error:
                failure.append(error)
            finally:
                complete.set()

        thread = threading.Thread(target=collect)
        thread.start()
        try:
            self.assertEqual(self.sink.receive()["status"], "active")
            self.assertTrue(complete.wait(1), "Sampling must finish while the receiver is still blocked")
            self.assertEqual(failure, [])
            self.assertFalse(self.sink.release.is_set())
            self.assertEqual(self.session.notifications.status()["status"], "sending")
        finally:
            self.sink.release.set()
            thread.join(timeout=2)
        self.wait_status(self.session.notifications, "delivered")

    def test_disabled_delivery_and_enabling_do_not_replay_old_incidents(self):
        self.session.configure({"notification_webhook_url": ""})
        self.session.ingest(snapshot(100, 99))
        self.assertFalse(self.session.notifications.status()["enabled"])
        self.assertIsNone(self.session.notifications._thread)
        self.session.configure({"notification_webhook_url": self.sink.url})
        self.session.ingest(snapshot(101, 99))
        self.assertTrue(self.sink.requests.empty())
        self.session.ingest(snapshot(102, 20))
        self.assertEqual(self.sink.receive()["status"], "resolved")

    def test_slack_discord_and_json_payloads_use_saved_format(self):
        for kind in ("json", "slack", "discord"):
            with self.subTest(kind=kind):
                self.session.configure({"notification_webhook_format": kind})
                result = self.session.notifications.test()
                payload = self.sink.receive()
                self.assertEqual(result["status"], "delivered")
                self.assertIn("Notifications are connected", json.dumps(payload))
                if kind == "json":
                    self.assertEqual(payload["status"], "test")
                    self.assertEqual(payload["source"], "vital")
                elif kind == "slack":
                    self.assertEqual(set(payload), {"text"})
                else:
                    self.assertIn("content", payload)
                    self.assertEqual(payload["allowed_mentions"], {"parse": []})

    def test_discord_waits_for_the_message_and_preserves_existing_query_parameters(self):
        self.session.configure({"notification_webhook_url": self.sink.url + "?thread_id=123&wait=false",
                                "notification_webhook_format": "discord"})
        self.session.notifications.test()
        self.sink.receive()
        self.assertEqual(self.sink.paths.get(timeout=1), "/secret-token?thread_id=123&wait=true")

    def test_remote_errors_report_status_without_webhook_url_or_response_body(self):
        self.sink.code = 503
        with self.assertRaisesRegex(NotificationError, "Webhook returned HTTP 503"):
            self.session.notifications.test()
        self.sink.receive()
        result = self.session.notifications.status()
        self.assertEqual(result["status"], "failed")
        self.assertIsNone(result["last_sent_at"])
        self.assertNotIn("secret-token", json.dumps(result))
        self.sink.code = 204
        self.session.notifications.test()
        self.sink.receive()
        self.assertEqual(self.session.notifications.status()["last_error"], "")

    def test_timeout_has_a_clear_result_and_uses_the_short_request_timeout(self):
        with patch("sysmon.notifications.urlopen", side_effect=TimeoutError) as request:
            with self.assertRaisesRegex(NotificationError, "timed out"):
                self.session.notifications.test()
        self.assertEqual(request.call_args.kwargs["timeout"], 3)
        self.assertEqual(self.session.notifications.status()["status"], "failed")

    def test_settings_accept_http_https_and_reject_incomplete_addresses(self):
        for url in ("", "https://hooks.example.test/path?key=secret", self.sink.url):
            self.assertEqual(validate_settings({"notification_webhook_url": url})["notification_webhook_url"], url)
        for url in ("ftp://host/path", "https://", "host/path", "https://a/contains space", "http://a:invalid"):
            with self.subTest(url=url), self.assertRaises(ValueError):
                validate_settings({"notification_webhook_url": url})
        with self.assertRaises(ValueError):
            validate_settings({"notification_webhook_format": "email"})


class NotificationAPITests(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory(prefix="vital-notification-test-")
        self.addCleanup(self.directory.cleanup)
        environment = patch.dict(os.environ, {"XDG_CONFIG_HOME": self.directory.name})
        environment.start()
        self.addCleanup(environment.stop)
        self.sink = WebhookSink()
        self.addCleanup(self.sink.close)
        settings = save_settings({"history_enabled": False})
        self.store = HistoryStore(Path(self.directory.name) / "history.sqlite3")
        self.addCleanup(self.store.close)
        self.session = MonitoringSession(settings, store=self.store)
        self.controller = MonitorController(settings, session=self.session)
        self.addCleanup(self.controller.close)
        self.server = make_server(self.controller, port=0)
        thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        thread.start()
        self.addCleanup(thread.join, 2)
        self.addCleanup(self.server.server_close)
        self.addCleanup(self.server.shutdown)
        self.base = f"http://127.0.0.1:{self.server.server_port}"

    def request(self, path, body=None):
        request = Request(self.base + path,
                          data=None if body is None else json.dumps(body).encode(),
                          headers={} if body is None else {"Content-Type": "application/json"})
        try:
            response = urlopen(request, timeout=5)
        except HTTPError as error:
            response = error
        with response:
            return response.status, json.loads(response.read())

    def test_save_test_failure_recovery_and_disable_via_real_http(self):
        code, state = self.request("/api/notifications")
        self.assertEqual(code, 200)
        self.assertEqual(state["status"], "disabled")
        code, result = self.request("/api/notifications/test", {})
        self.assertEqual(code, 400)
        self.assertIn("Save a webhook URL", result["error"])
        code, settings = self.request("/api/settings", {
            "notification_webhook_url": self.sink.url, "notification_webhook_format": "slack"})
        self.assertEqual(code, 200)
        self.assertEqual(load_settings()["notification_webhook_url"], self.sink.url)
        code, result = self.request("/api/notifications/test", {})
        self.assertEqual(code, 200)
        self.assertEqual(result["status"], "delivered")
        self.assertIn("text", self.sink.receive())
        self.sink.code = 503
        code, result = self.request("/api/notifications/test", {})
        self.assertEqual(code, 502)
        self.assertEqual(result["error"], "Webhook returned HTTP 503.")
        self.assertEqual(result["notifications"]["status"], "failed")
        self.assertNotIn("secret-token", json.dumps(result))
        self.sink.receive()
        _, state = self.request("/api/state")
        self.assertEqual(state["notifications"]["status"], "failed")
        self.request("/api/settings", {"notification_webhook_url": ""})
        _, state = self.request("/api/notifications")
        self.assertFalse(state["enabled"])
        self.assertEqual(state["status"], "disabled")


    def test_bounded_queue_drops_oldest_and_closes_cleanly(self):
        from sysmon.notifications import MAX_QUEUE_SIZE, NotificationDelivery
        gate = threading.Event()
        delivery = NotificationDelivery({"notification_webhook_url": "http://127.0.0.1:9/hook", "notification_webhook_format": "json"})
        with patch.object(delivery, "_deliver", side_effect=lambda *a, **k: (gate.wait(2), "")[1]):
            events = [{"id": i, "status": "active", "host_id": "local", "title": f"E{i}", "rule": "cpu", "value": 90.0}
                      for i in range(MAX_QUEUE_SIZE + 10)]
            delivery.publish(events)
            self.assertLessEqual(delivery._queue.qsize(), MAX_QUEUE_SIZE)
            gate.set()
            delivery.close()


if __name__ == "__main__":
    unittest.main()
