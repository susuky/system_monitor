"""Optional background delivery of alert transitions to a webhook."""

from __future__ import annotations

import json
from queue import Empty, Full, Queue
import socket
import threading
import time
from typing import Any
from urllib.error import HTTPError, URLError
from urllib.request import Request, urlopen
from urllib.parse import parse_qsl, urlencode, urlsplit, urlunsplit

HTTP_TIMEOUT = 3
MAX_QUEUE_SIZE = 256


class NotificationError(RuntimeError):
    pass


def event_payload(event: dict[str, Any], hosts: dict[str, str] | None = None) -> dict[str, Any]:
    context = event.get("context", {})
    identity = str(event.get("host_id", "local"))
    hostname = context.get("hostname") or (hosts or {}).get(identity) or identity
    status = event.get("status", "active")
    heading = {"active": "Alert", "resolved": "Recovered", "test": "Test"}[status]
    title = event.get("title", "Vital notification")
    resource = event.get("resource", "")
    if "index" in context:
        title += f" · GPU {context['index']}"
    elif resource and resource not in ("total", "host"):
        title += f" · {resource}"
    message = f"Vital · {heading} · {hostname}\n{title}"
    rule = event.get("rule", "")
    if rule not in ("host_offline", "test") and event.get("value") is not None:
        unit = "°C" if rule == "gpu_temperature" else "%"
        message += f"\nValue {event['value']:.1f}{unit}"
        if event.get("threshold") is not None:
            message += f" · Threshold {event['threshold']:.1f}{unit}"
    return {
        "source": "vital", "status": status, "event_id": event.get("id"),
        "host": hostname, "host_id": identity, "title": title,
        "rule": rule, "resource": resource, "severity": event.get("severity", "information"),
        "timestamp": event.get("updated_at", time.time()),
        "value": event.get("value"), "threshold": event.get("threshold"), "message": message,
    }


def format_payload(payload: dict[str, Any], kind: str) -> dict[str, Any]:
    if kind == "slack":
        text = payload["message"].replace("&", "&amp;").replace("<", "&lt;").replace(">", "&gt;")
        return {"text": text}
    if kind == "discord":
        return {"content": payload["message"][:2000], "allowed_mentions": {"parse": []}}
    return payload


class NotificationDelivery:
    def __init__(self, settings: dict[str, Any]) -> None:
        self._lock = threading.RLock()
        self._queue: Queue = Queue(maxsize=MAX_QUEUE_SIZE)
        self._thread: threading.Thread | None = None
        self._closed = False
        self._url = ""
        self._format = "json"
        self._hosts: dict[str, str] = {}
        self._status = "disabled"
        self._last_sent_at: float | None = None
        self._last_error = ""
        self.configure(settings)

    def configure(self, settings: dict[str, Any]) -> None:
        with self._lock:
            url = settings.get("notification_webhook_url", "")
            kind = settings.get("notification_webhook_format", "json")
            if (url, kind) != (self._url, self._format):
                self._status = "idle" if url else "disabled"
                self._last_error = ""
                self._last_sent_at = None
            self._url, self._format = url, kind
            self._hosts = {host["id"]: host["name"] for host in settings.get("fleet", [])}

    def status(self) -> dict[str, Any]:
        with self._lock:
            return {"enabled": bool(self._url), "status": self._status,
                    "last_sent_at": self._last_sent_at, "last_error": self._last_error}

    def publish(self, events: list[dict[str, Any]]) -> None:
        with self._lock:
            if not self._url or self._closed or not events:
                return
            if self._thread is None:
                self._thread = threading.Thread(target=self._work, name="vital-notifications", daemon=True)
                self._thread.start()
            for event in events:
                item = (self._url, self._format, event_payload(event, self._hosts))
                try:
                    self._queue.put_nowait(item)
                except Full:
                    try:
                        self._queue.get_nowait()
                    except Empty:
                        pass
                    try:
                        self._queue.put_nowait(item)
                    except Full:
                        pass

    def _work(self) -> None:
        while (job := self._queue.get()) is not None:
            url, kind, payload = job
            with self._lock:
                if (url, kind) != (self._url, self._format) or self._closed:
                    continue
            self._deliver(url, kind, payload)

    def _deliver(self, url: str, kind: str, payload: dict[str, Any]) -> str:
        with self._lock:
            self._status = "sending"
        error = ""
        try:
            destination = url
            if kind == "discord":
                parsed = urlsplit(url)
                query = [(key, value) for key, value in parse_qsl(parsed.query, keep_blank_values=True)
                         if key != "wait"]
                destination = urlunsplit(parsed._replace(query=urlencode([*query, ("wait", "true")])))
            request = Request(destination, data=json.dumps(format_payload(payload, kind), ensure_ascii=False,
                              allow_nan=False).encode("utf-8"),
                              headers={"Content-Type": "application/json", "User-Agent": "Vital"})
            with urlopen(request, timeout=HTTP_TIMEOUT) as response:
                if not 200 <= response.status < 300:
                    error = f"Webhook returned HTTP {response.status}."
        except HTTPError as failure:
            error = f"Webhook returned HTTP {failure.code}."
        except (TimeoutError, socket.timeout):
            error = "Webhook timed out."
        except URLError as failure:
            error = ("Webhook timed out." if isinstance(failure.reason, (TimeoutError, socket.timeout))
                     else "Could not reach the webhook.")
        except (OSError, ValueError):
            error = "Could not reach the webhook."
        with self._lock:
            if (url, kind) == (self._url, self._format):
                self._status = "failed" if error else "delivered"
                self._last_error = error
                if not error:
                    self._last_sent_at = time.time()
        return error

    def test(self) -> dict[str, Any]:
        with self._lock:
            if not self._url:
                raise ValueError("Save a webhook URL before sending a test.")
            url, kind = self._url, self._format
        payload = event_payload({"status": "test", "host_id": "local",
                                 "title": "Notifications are connected", "rule": "test",
                                 "context": {"hostname": socket.gethostname()}})
        error = self._deliver(url, kind, payload)
        if error:
            raise NotificationError(error)
        return self.status()

    def close(self) -> None:
        with self._lock:
            if self._closed:
                return
            self._closed = True
            thread = self._thread
            if thread is not None:
                while True:
                    try:
                        self._queue.put_nowait(None)
                        break
                    except Full:
                        try:
                            self._queue.get_nowait()
                        except Empty:
                            pass
        if thread is not None:
            thread.join(timeout=HTTP_TIMEOUT + .5)
