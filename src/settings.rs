//! Persistent user settings, validation, file watching and status translation.

use std::collections::HashSet;
use std::env;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

pub const LANGUAGES: &[&str] = &["en", "zh-TW"];
pub const WEBHOOK_FORMATS: &[&str] = &["json", "slack", "discord"];
pub const DEFAULT_AGENT_COMMAND: &str = "vital --agent --interval 2";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Thresholds {
    pub cpu: Option<f64>,
    pub memory: Option<f64>,
    pub gpu_memory: Option<f64>,
    pub gpu_temperature: Option<f64>,
    pub disk: Option<f64>,
    pub gpu_idle: Option<f64>,
}

impl Default for Thresholds {
    fn default() -> Self {
        Self {
            cpu: Some(95.0),
            memory: Some(90.0),
            gpu_memory: Some(95.0),
            gpu_temperature: Some(85.0),
            disk: Some(90.0),
            gpu_idle: Some(5.0),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FleetHost {
    pub id: String,
    pub name: String,
    pub target: String,
    pub command: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Settings {
    pub language: String,
    pub interval: f64,
    pub history_enabled: bool,
    pub history_interval: f64,
    pub retention_days: i64,
    pub alerts_enabled: bool,
    pub alert_duration: f64,
    pub gpu_idle_duration: f64,
    pub notification_webhook_url: String,
    pub notification_webhook_format: String,
    pub thresholds: Thresholds,
    pub fleet: Vec<FleetHost>,
    pub web_port: u16,
    #[serde(default)]
    pub window_width: Option<i32>,
    #[serde(default)]
    pub window_height: Option<i32>,
    #[serde(default)]
    pub font_size: Option<i16>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            language: "zh-TW".to_string(),
            interval: 1.0,
            history_enabled: true,
            history_interval: 5.0,
            retention_days: 7,
            alerts_enabled: true,
            alert_duration: 30.0,
            gpu_idle_duration: 300.0,
            notification_webhook_url: String::new(),
            notification_webhook_format: "json".to_string(),
            thresholds: Thresholds::default(),
            fleet: Vec::new(),
            web_port: 8765,
            window_width: None,
            window_height: None,
            font_size: None,
        }
    }
}

impl Settings {
    pub fn to_value(&self) -> Value {
        serde_json::to_value(self).unwrap_or_else(|_| json!({}))
    }
}

pub fn home_dir() -> PathBuf {
    #[cfg(windows)]
    if let Ok(p) = env::var("USERPROFILE") {
        return PathBuf::from(p);
    }
    env::var("HOME").map(PathBuf::from).unwrap_or_else(|_| PathBuf::from("."))
}

pub fn config_path() -> PathBuf {
    if let Ok(xdg) = env::var("XDG_CONFIG_HOME") {
        if !xdg.trim().is_empty() {
            return PathBuf::from(xdg).join("vital").join("config.json");
        }
    }
    #[cfg(windows)]
    if let Ok(appdata) = env::var("APPDATA") {
        if !appdata.trim().is_empty() {
            return PathBuf::from(appdata).join("vital").join("config.json");
        }
    }
    home_dir().join(".config").join("vital").join("config.json")
}

pub fn default_history_path() -> PathBuf {
    #[cfg(windows)]
    if let Ok(local) = env::var("LOCALAPPDATA") {
        if !local.trim().is_empty() {
            return PathBuf::from(local).join("vital").join("history.sqlite3");
        }
    }
    if let Ok(xdg) = env::var("XDG_DATA_HOME") {
        if !xdg.trim().is_empty() {
            return PathBuf::from(xdg).join("vital").join("history.sqlite3");
        }
    }
    home_dir().join(".local").join("share").join("vital").join("history.sqlite3")
}

fn as_finite_f64(v: &Value, name: &str) -> Result<f64, String> {
    if v.is_boolean() {
        return Err(format!("{name} must be a number"));
    }
    match v.as_f64() {
        Some(n) if n.is_finite() => Ok(n),
        _ => Err(format!("{name} must be a number")),
    }
}

fn as_bool(v: &Value, name: &str) -> Result<bool, String> {
    v.as_bool().ok_or_else(|| format!("{name} must be a boolean"))
}

fn as_int(v: &Value, name: &str) -> Result<i64, String> {
    if v.is_boolean() {
        return Err(format!("{name} must be an integer"));
    }
    if let Some(i) = v.as_i64() { return Ok(i); }
    if let Some(u) = v.as_u64() { return i64::try_from(u).map_err(|_| format!("{name} out of range")); }
    Err(format!("{name} must be an integer"))
}

pub fn validate_host_value(host: &Value) -> Result<FleetHost, String> {
    let obj = host.as_object().ok_or_else(|| "Each host must be an object".to_string())?;
    let id = obj.get("id").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    let target = obj.get("target").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    let raw_name = obj.get("name").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    let name = if raw_name.is_empty() { target.clone() } else { raw_name };
    let raw_cmd = obj.get("command").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    let command = if raw_cmd.is_empty() { DEFAULT_AGENT_COMMAND.to_string() } else { raw_cmd };

    let valid_id = !id.is_empty() && id.len() <= 64 && id != "local"
        && id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'));
    if !valid_id {
        return Err("Host ID must be 1–64 letters, digits, dots, dashes or underscores; local is reserved".into());
    }
    let valid_target = !target.is_empty() && target.len() <= 255 && !target.starts_with('-')
        && target.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '@' | ':' | '[' | ']' | '-'));
    if !valid_target {
        return Err("SSH target must be a hostname, IP address, SSH alias or user@host".into());
    }
    if name.is_empty() || name.chars().count() > 100 {
        return Err("Host name must contain 1–100 characters".into());
    }
    if command.chars().count() > 2000 || command.chars().any(|c| matches!(c, '\r' | '\n' | '\0')) {
        return Err("Agent command must be a single line of at most 2000 characters".into());
    }
    Ok(FleetHost { id, name, target, command })
}

pub fn validate_webhook_url(url: &str) -> Result<String, String> {
    let trimmed = url.trim();
    if trimmed.is_empty() { return Ok(String::new()); }
    if trimmed.len() > 2048 || trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("Webhook URL must be a valid http:// or https:// URL".into());
    }
    let lower = trimmed.to_ascii_lowercase();
    if !lower.starts_with("http://") && !lower.starts_with("https://") {
        return Err("Webhook URL must start with http:// or https://".into());
    }
    let rest = if lower.starts_with("https://") { &trimmed[8..] } else { &trimmed[7..] };
    let host_part = rest.split('/').next().unwrap_or("");
    if host_part.is_empty() || host_part.starts_with(':') {
        return Err("Webhook URL must include a host".into());
    }
    Ok(trimmed.to_string())
}

pub fn validate_settings_patch(base: &Settings, patch: &Value) -> Result<Settings, String> {
    let obj = patch.as_object().ok_or_else(|| "Settings must be an object".to_string())?;
    let mut s = base.clone();

    if let Some(v) = obj.get("language") {
        let lang = v.as_str().ok_or_else(|| "Language must be 'en' or 'zh-TW'".to_string())?;
        if !LANGUAGES.contains(&lang) { return Err("Language must be 'en' or 'zh-TW'".into()); }
        s.language = lang.to_string();
    }
    if let Some(v) = obj.get("interval") {
        let n = as_finite_f64(v, "interval")?;
        if !(0.2..=3600.0).contains(&n) { return Err("interval must be between 0.2 and 3600".into()); }
        s.interval = n;
    }
    if let Some(v) = obj.get("history_enabled") { s.history_enabled = as_bool(v, "history_enabled")?; }
    if let Some(v) = obj.get("history_interval") {
        let n = as_finite_f64(v, "history_interval")?;
        if !(0.2..=3600.0).contains(&n) { return Err("history_interval must be between 0.2 and 3600".into()); }
        s.history_interval = n;
    }
    if let Some(v) = obj.get("retention_days") {
        let n = as_int(v, "retention_days")?;
        if !(1..=365).contains(&n) { return Err("retention_days must be between 1 and 365".into()); }
        s.retention_days = n;
    }
    if let Some(v) = obj.get("alerts_enabled") { s.alerts_enabled = as_bool(v, "alerts_enabled")?; }
    if let Some(v) = obj.get("alert_duration") {
        let n = as_finite_f64(v, "alert_duration")?;
        if !(0.0..=86400.0).contains(&n) { return Err("alert_duration must be between 0 and 86400".into()); }
        s.alert_duration = n;
    }
    if let Some(v) = obj.get("gpu_idle_duration") {
        let n = as_finite_f64(v, "gpu_idle_duration")?;
        if !(0.0..=86400.0).contains(&n) { return Err("gpu_idle_duration must be between 0 and 86400".into()); }
        s.gpu_idle_duration = n;
    }
    if let Some(v) = obj.get("notification_webhook_url") {
        let url = v.as_str().ok_or_else(|| "notification_webhook_url must be a string".to_string())?;
        s.notification_webhook_url = validate_webhook_url(url)?;
    }
    if let Some(v) = obj.get("notification_webhook_format") {
        let fmt = v.as_str().ok_or_else(|| "notification_webhook_format must be json, slack, or discord".to_string())?;
        if !WEBHOOK_FORMATS.contains(&fmt) { return Err("notification_webhook_format must be json, slack, or discord".into()); }
        s.notification_webhook_format = fmt.to_string();
    }
    if let Some(v) = obj.get("web_port") {
        let n = as_int(v, "web_port")?;
        if !(1..=65535).contains(&n) { return Err("web_port must be between 1 and 65535".into()); }
        s.web_port = n as u16;
    }
    if let Some(v) = obj.get("window_width") {
        if v.is_null() {
            s.window_width = None;
        } else {
            let n = as_int(v, "window_width")?;
            if !(300..=7680).contains(&n) { return Err("window_width must be between 300 and 7680".into()); }
            s.window_width = Some(n as i32);
        }
    }
    if let Some(v) = obj.get("window_height") {
        if v.is_null() {
            s.window_height = None;
        } else {
            let n = as_int(v, "window_height")?;
            if !(200..=4320).contains(&n) { return Err("window_height must be between 200 and 4320".into()); }
            s.window_height = Some(n as i32);
        }
    }
    if let Some(v) = obj.get("font_size") {
        if v.is_null() {
            s.font_size = None;
        } else {
            let n = as_int(v, "font_size")?;
            if !(8..=72).contains(&n) { return Err("font_size must be between 8 and 72".into()); }
            s.font_size = Some(n as i16);
        }
    }
    if let Some(v) = obj.get("thresholds") {
        let map = v.as_object().ok_or_else(|| "thresholds must be an object".to_string())?;
        validate_threshold_field(map, "cpu", 0.0, 100.0, &mut s.thresholds.cpu)?;
        validate_threshold_field(map, "memory", 0.0, 100.0, &mut s.thresholds.memory)?;
        validate_threshold_field(map, "gpu_memory", 0.0, 100.0, &mut s.thresholds.gpu_memory)?;
        validate_threshold_field(map, "gpu_temperature", 0.0, 150.0, &mut s.thresholds.gpu_temperature)?;
        validate_threshold_field(map, "disk", 0.0, 100.0, &mut s.thresholds.disk)?;
        validate_threshold_field(map, "gpu_idle", 0.0, 100.0, &mut s.thresholds.gpu_idle)?;
    }
    if let Some(v) = obj.get("fleet") {
        let arr = v.as_array().ok_or_else(|| "Hosts must be a list".to_string())?;
        let mut hosts = Vec::with_capacity(arr.len());
        let mut ids = HashSet::new();
        for item in arr {
            let h = validate_host_value(item)?;
            if !ids.insert(h.id.clone()) { return Err("Host IDs must be unique".into()); }
            hosts.push(h);
        }
        s.fleet = hosts;
    }
    Ok(s)
}

fn validate_threshold_field(map: &Map<String, Value>, key: &str, lo: f64, hi: f64, slot: &mut Option<f64>) -> Result<(), String> {
    if let Some(v) = map.get(key) {
        if v.is_null() {
            *slot = None;
        } else {
            let n = as_finite_f64(v, key)?;
            if !(lo..=hi).contains(&n) { return Err(format!("thresholds.{key} must be between {lo} and {hi}")); }
            *slot = Some(n);
        }
    }
    Ok(())
}

pub fn load_settings_from(path: &Path) -> Settings {
    let default = Settings::default();
    let Ok(content) = fs::read_to_string(path) else { return default };
    let Ok(parsed) = serde_json::from_str::<Value>(&content) else { return default };
    validate_settings_patch(&default, &parsed).unwrap_or(default)
}

pub fn load_settings() -> Settings {
    let primary = config_path();
    if primary.exists() { return load_settings_from(&primary); }
    let fallback = PathBuf::from("sysmon").join("config.json");
    if fallback.exists() { return load_settings_from(&fallback); }
    Settings::default()
}

pub fn save_settings_to(path: &Path, patch: &Value) -> Result<Settings, String> {
    let current = load_settings_from(path);
    let updated = validate_settings_patch(&current, patch)?;
    if let Some(parent) = path.parent() { fs::create_dir_all(parent).map_err(|e| e.to_string())?; }
    let serialized = serde_json::to_string_pretty(&updated).map_err(|e| e.to_string())?;
    let tmp = path.with_extension("json.tmp");
    {
        let mut f = fs::File::create(&tmp).map_err(|e| e.to_string())?;
        f.write_all(serialized.as_bytes()).map_err(|e| e.to_string())?;
        let _ = f.sync_all();
    }
    fs::rename(&tmp, path).map_err(|e| e.to_string())?;
    Ok(updated)
}

pub fn save_settings(patch: &Value) -> Result<Settings, String> {
    save_settings_to(&config_path(), patch)
}

pub struct SettingsWatcher {
    path: PathBuf,
    stamp: Option<(SystemTime, u64)>,
}

impl SettingsWatcher {
    pub fn new() -> Self {
        let path = config_path();
        let stamp = Self::file_stamp(&path);
        Self { path, stamp }
    }
    pub fn with_path(path: PathBuf) -> Self {
        let stamp = Self::file_stamp(&path);
        Self { path, stamp }
    }
    fn file_stamp(path: &Path) -> Option<(SystemTime, u64)> {
        let meta = fs::metadata(path).ok()?;
        Some((meta.modified().ok()?, meta.len()))
    }
    pub fn sync(&mut self) { self.stamp = Self::file_stamp(&self.path); }
    pub fn poll(&mut self) -> Option<Settings> {
        let current = Self::file_stamp(&self.path);
        if current != self.stamp {
            self.stamp = current;
            return Some(load_settings_from(&self.path));
        }
        None
    }
}

impl Default for SettingsWatcher {
    fn default() -> Self { Self::new() }
}

pub fn translate_status(text: &str, language: &str) -> String {
    if text.is_empty() || language != "en" { return text.to_string(); }
    let replacements = [
        ("系統未提供 CPU 功耗感測器", "CPU power sensor unavailable"),
        ("無權讀取 CPU 功耗", "No permission to read CPU power"),
        ("CPU 功耗感測器讀取失敗", "Failed to read CPU power sensor"),
        ("CPU 功耗計數器已重設", "CPU power counter reset"),
        ("等待下一次取樣", "Waiting for next sample"),
        ("未安裝 NVIDIA GPU 支援（nvidia-ml-py）", "NVIDIA GPU support unavailable"),
        ("未偵測到 NVIDIA GPU", "No NVIDIA GPU detected"),
        ("無法讀取 NVIDIA GPU", "Unable to read NVIDIA GPU"),
        ("WSL 未提供完整 GPU 程序清單", "WSL does not expose full GPU process list"),
        ("Windows WDDM 未提供逐程序顯存", "Windows WDDM does not report per-process VRAM"),
        ("Jetson GPU 程序資料不可用", "Jetson GPU process data unavailable"),
        ("無法讀取 Jetson GPU 使用率", "Unable to read Jetson GPU utilization"),
        ("無法讀取程序流量", "Unable to read per-process network traffic"),
        ("無權讀取", "Permission denied"),
        ("無法讀取檔案系統", "Unable to read filesystem"),
    ];
    let mut out = text.to_string();
    for (zh, en) in replacements { out = out.replace(zh, en); }
    out.replace("；", "; ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_validate_defaults_and_patch() {
        let base = Settings::default();
        let patched = validate_settings_patch(
            &base,
            &json!({"language": "en", "interval": 2.5, "thresholds": {"cpu": 80.0, "disk": null}}),
        ).unwrap();
        assert_eq!(patched.language, "en");
        assert_eq!(patched.interval, 2.5);
        assert_eq!(patched.thresholds.cpu, Some(80.0));
        assert_eq!(patched.thresholds.disk, None);
        assert_eq!(patched.thresholds.memory, Some(90.0));
    }

    #[test]
    fn test_validate_rejects_invalid() {
        let base = Settings::default();
        assert!(validate_settings_patch(&base, &json!({"interval": 0.1})).is_err());
        assert!(validate_settings_patch(&base, &json!({"web_port": 0})).is_err());
        assert!(validate_settings_patch(&base, &json!({"language": "fr"})).is_err());
        assert!(validate_settings_patch(&base, &json!({"fleet": [{"id": "local", "target": "host"}]})).is_err());
        assert!(validate_settings_patch(&base, &json!({"fleet": [{"id": "a", "target": "-bad"}]})).is_err());
    }
}
