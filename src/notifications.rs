//! Outbound webhook alert delivery (generic JSON, Slack, Discord).

use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use crate::settings::Settings;

pub const HTTP_TIMEOUT: Duration = Duration::from_secs(3);
pub const MAX_QUEUE_SIZE: usize = 256;

#[derive(Debug, Clone)]
pub struct NotificationError(pub String);

impl std::fmt::Display for NotificationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for NotificationError {}

fn now_unix() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

fn escape_slack(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn append_discord_wait(url: &str) -> String {
    if url.contains("wait=") {
        return url.to_string();
    }
    if url.contains('?') {
        format!("{url}&wait=true")
    } else {
        format!("{url}?wait=true")
    }
}

fn format_event_summary(event: &Value) -> String {
    let status = event.get("status").and_then(|v| v.as_str()).unwrap_or("active");
    let severity = event.get("severity").and_then(|v| v.as_str()).unwrap_or("warning");
    let host_id = event.get("host_id").and_then(|v| v.as_str()).unwrap_or("local");
    let title = event.get("title").and_then(|v| v.as_str()).unwrap_or("Alert");
    let value = event.get("value").and_then(|v| v.as_f64());
    let threshold = event.get("threshold").and_then(|v| v.as_f64());
    let tag = if status == "resolved" {
        "RESOLVED"
    } else if severity == "critical" {
        "CRITICAL"
    } else {
        "WARNING"
    };
    match (value, threshold) {
        (Some(v), Some(t)) => format!("[{tag}] {host_id}: {title} ({v:.1} / threshold {t:.1})"),
        (Some(v), None) => format!("[{tag}] {host_id}: {title} ({v:.1})"),
        _ => format!("[{tag}] {host_id}: {title}"),
    }
}

pub fn build_payload(format: &str, event: &Value) -> (Value, bool) {
    let summary = format_event_summary(event);
    match format {
        "slack" => (json!({ "text": escape_slack(&summary) }), false),
        "discord" => {
            let truncated: String = summary.chars().take(2000).collect();
            (
                json!({
                    "content": truncated,
                    "allowed_mentions": { "parse": [] },
                }),
                true,
            )
        }
        _ => (
            json!({
                "source": "vital",
                "summary": summary,
                "event": event,
            }),
            false,
        ),
    }
}

fn post_webhook(url: &str, format: &str, event: &Value) -> Result<(), NotificationError> {
    let (payload, is_discord) = build_payload(format, event);
    let target_url = if is_discord {
        append_discord_wait(url)
    } else {
        url.to_string()
    };
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(HTTP_TIMEOUT)
        .timeout_read(HTTP_TIMEOUT)
        .timeout_write(HTTP_TIMEOUT)
        .build();
    let resp = agent
        .post(&target_url)
        .set("User-Agent", "Vital")
        .set("Content-Type", "application/json")
        .send_string(&serde_json::to_string(&payload).unwrap_or_default());
    match resp {
        Ok(r) => {
            if (200..300).contains(&r.status()) {
                Ok(())
            } else {
                Err(NotificationError(format!("Webhook returned HTTP {}", r.status())))
            }
        }
        Err(ureq::Error::Status(code, _)) => {
            Err(NotificationError(format!("Webhook returned HTTP {code}")))
        }
        Err(ureq::Error::Transport(t)) => Err(NotificationError(t.to_string())),
    }
}

#[derive(Debug, Clone)]
struct SharedState {
    url: String,
    format: String,
    queue: VecDeque<Value>,
    stop: bool,
    sent: u64,
    failed: u64,
    dropped: u64,
    last_sent_at: Option<f64>,
    last_error: String,
}

pub struct NotificationDelivery {
    state: Arc<(Mutex<SharedState>, Condvar)>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl NotificationDelivery {
    pub fn new(settings: &Settings) -> Self {
        let state = Arc::new((
            Mutex::new(SharedState {
                url: settings.notification_webhook_url.clone(),
                format: settings.notification_webhook_format.clone(),
                queue: VecDeque::new(),
                stop: false,
                sent: 0,
                failed: 0,
                dropped: 0,
                last_sent_at: None,
                last_error: String::new(),
            }),
            Condvar::new(),
        ));
        let worker_state = Arc::clone(&state);
        let handle = thread::Builder::new()
            .name("vital-webhook".to_string())
            .spawn(move || Self::run_worker(worker_state))
            .ok();
        Self {
            state,
            worker: Mutex::new(handle),
        }
    }

    fn run_worker(shared: Arc<(Mutex<SharedState>, Condvar)>) {
        let (lock, cvar) = &*shared;
        loop {
            let item = {
                let mut guard = lock.lock().unwrap();
                while guard.queue.is_empty() && !guard.stop {
                    guard = cvar.wait(guard).unwrap();
                }
                if guard.stop && guard.queue.is_empty() {
                    return;
                }
                let ev = guard.queue.pop_front();
                (ev, guard.url.clone(), guard.format.clone())
            };
            let (Some(event), url, format) = item else { continue };
            if url.is_empty() {
                continue;
            }
            let result = post_webhook(&url, &format, &event);
            let mut guard = lock.lock().unwrap();
            match result {
                Ok(()) => {
                    guard.sent += 1;
                    guard.last_sent_at = Some(now_unix());
                    guard.last_error.clear();
                }
                Err(e) => {
                    guard.failed += 1;
                    guard.last_error = e.0;
                }
            }
        }
    }

    pub fn configure(&self, settings: &Settings) {
        let (lock, _) = &*self.state;
        let mut guard = lock.lock().unwrap();
        guard.url = settings.notification_webhook_url.clone();
        guard.format = settings.notification_webhook_format.clone();
    }

    pub fn publish(&self, events: &[Value]) {
        if events.is_empty() {
            return;
        }
        let (lock, cvar) = &*self.state;
        let mut guard = lock.lock().unwrap();
        if guard.url.is_empty() {
            return;
        }
        for event in events {
            if guard.queue.len() >= MAX_QUEUE_SIZE {
                guard.queue.pop_front();
                guard.dropped += 1;
            }
            guard.queue.push_back(event.clone());
        }
        cvar.notify_one();
    }

    pub fn test(&self) -> Result<Value, NotificationError> {
        let (url, format) = {
            let (lock, _) = &*self.state;
            let guard = lock.lock().unwrap();
            (guard.url.clone(), guard.format.clone())
        };
        if url.is_empty() {
            return Err(NotificationError("No webhook URL configured".into()));
        }
        let sample_event = json!({
            "host_id": "local",
            "rule": "test",
            "resource": "vital",
            "severity": "warning",
            "status": "active",
            "title": "Vital webhook test notification",
            "started_at": now_unix(),
            "updated_at": now_unix(),
            "value": null,
            "threshold": null,
            "context": {},
        });
        let result = post_webhook(&url, &format, &sample_event);
        {
            let (lock, _) = &*self.state;
            let mut guard = lock.lock().unwrap();
            match &result {
                Ok(()) => {
                    guard.sent += 1;
                    guard.last_sent_at = Some(now_unix());
                    guard.last_error.clear();
                }
                Err(e) => {
                    guard.failed += 1;
                    guard.last_error = e.0.clone();
                }
            }
        }
        result?;
        Ok(json!({ "ok": true, "notifications": self.status() }))
    }

    pub fn status(&self) -> Value {
        let (lock, _) = &*self.state;
        let guard = lock.lock().unwrap();
        json!({
            "configured": !guard.url.is_empty(),
            "format": guard.format,
            "queued": guard.queue.len(),
            "sent": guard.sent,
            "failed": guard.failed,
            "dropped": guard.dropped,
            "last_sent_at": guard.last_sent_at,
            "last_error": guard.last_error,
        })
    }

    pub fn close(&self) {
        {
            let (lock, cvar) = &*self.state;
            let mut guard = lock.lock().unwrap();
            guard.stop = true;
            cvar.notify_all();
        }
        if let Some(handle) = self.worker.lock().unwrap().take() {
            let _ = handle.join();
        }
    }
}

impl Drop for NotificationDelivery {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_payload_formats() {
        let ev = json!({
            "host_id": "gpu1",
            "status": "active",
            "severity": "critical",
            "title": "CPU > 95% <test & alert>",
            "value": 98.5,
            "threshold": 95.0,
        });
        let (slack, is_discord) = build_payload("slack", &ev);
        assert!(!is_discord);
        assert!(slack["text"].as_str().unwrap().contains("&lt;test &amp; alert&gt;"));

        let (discord, is_discord) = build_payload("discord", &ev);
        assert!(is_discord);
        assert_eq!(discord["allowed_mentions"]["parse"], json!([]));
        assert_eq!(append_discord_wait("https://discord.com/api/webhooks/1/2"), "https://discord.com/api/webhooks/1/2?wait=true");
        assert_eq!(append_discord_wait("https://discord.com/api/webhooks/1/2?thread_id=9"), "https://discord.com/api/webhooks/1/2?thread_id=9&wait=true");
    }
}
