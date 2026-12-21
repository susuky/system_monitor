//! Command-line parser and non-TUI execution modes.

use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::collector::Collector;
use crate::formatting::{number, size};
use crate::history::MonitoringSession;
use crate::settings::{load_settings, Settings};
use crate::swap::clear_swap;
use crate::web::run_server;

pub const VERSION: &str = "0.3.1";

#[derive(Debug, Clone, Default)]
pub struct CliArgs {
    pub interval: Option<f64>,
    pub once: bool,
    pub samples: Option<usize>,
    pub web: bool,
    pub host: Option<String>,
    pub port: Option<u16>,
    pub allow_remote_settings: bool,
    pub agent: bool,
    pub record: bool,
    pub json: bool,
    pub lang: Option<String>,
    pub demo_gpus: usize,
    pub clear_swap_internal: bool,
    pub show_help: bool,
    pub show_version: bool,
}


fn normalize_language(raw: &str) -> String {
    let low = raw.trim().to_lowercase();
    if low.starts_with("zh") { "zh-TW".into() } else { "en".into() }
}

fn validate_bind_host(raw: &str) -> Option<String> {
    let s = raw.trim();
    if s.is_empty() || s.chars().any(|c| c.is_whitespace() || c.is_control()) { None } else { Some(s.to_string()) }
}

fn fmt_bytes(v: Option<f64>) -> String { size(v) }
fn fmt_pct(v: Option<f64>) -> String { number(v, "%", 1) }
fn fmt_rate(v: Option<f64>) -> String {
    match v {
        Some(n) if n.is_finite() => format!("{}/s", size(Some(n))),
        _ => "N/A".into(),
    }
}
fn fmt_duration(secs: Option<f64>) -> String {
    let Some(s) = secs.filter(|v| v.is_finite() && *v >= 0.0) else { return "N/A".into(); };
    let total = s as u64;
    let d = total / 86400;
    let h = (total % 86400) / 3600;
    let m = (total % 3600) / 60;
    if d > 0 { format!("{d}d {h}h {m}m") } else if h > 0 { format!("{h}h {m}m") } else { format!("{m}m {}s", total % 60) }
}

fn is_zh(lang: &str) -> bool {
    lang.to_lowercase().starts_with("zh")
}

pub fn help_text(lang: &str) -> String {
    if is_zh(lang) {
        format!(
            "vital {VERSION} — 跨平台系統、GPU 與多主機監控工具\n\n用法: vital [選項]\n\n選項:\n  -i, --interval <秒>         取樣間隔 (0.2 ~ 3600 秒)\n      --once, --text          輸出文字快照後結束\n  -n, --samples <次數>        取樣次數\n      --json                  以 JSON 格式輸出快照\n      --web                   啟動本機 Web 監控介面\n      --host <位址>           Web 伺服器監聽位址 (預設 127.0.0.1)\n      --port <埠號>           Web 伺服器監聽埠號 (預設 8765)\n      --allow-remote-settings 允許非本機連線修改設定與 Webhook\n      --agent                 以 NDJSON 串流輸出供多主機 SSH Fleet 連線\n      --record                背景記錄歷史資料與警報至 SQLite\n      --lang <zh-TW|en>       介面與輸出語言\n      --demo-gpus <數量>      顯示模擬 GPU (0 ~ 8)\n  -V, --version               顯示版本資訊\n  -h, --help                  顯示此說明\n"
        )
    } else {
        format!(
            "vital {VERSION} — System, GPU & multi-host monitor\n\nUsage: vital [OPTIONS]\n\nOptions:\n  -i, --interval <SEC>        Sampling interval (0.2..3600 seconds)\n      --once, --text          Print a text snapshot and exit\n  -n, --samples <N>           Number of samples to collect\n      --json                  Output snapshots as JSON\n      --web                   Start the local Web dashboard server\n      --host <ADDR>           Web server bind address (default 127.0.0.1)\n      --port <PORT>           Web server port (default 8765)\n      --allow-remote-settings Allow non-loopback clients to change settings/webhooks\n      --agent                 Stream NDJSON snapshots for SSH fleet monitoring\n      --record                Record history and alerts in the background\n      --lang <zh-TW|en>       UI and CLI language\n      --demo-gpus <N>         Show simulated GPUs (0..8)\n  -V, --version               Show version and exit\n  -h, --help                  Show this help message\n"
        )
    }
}

pub fn parse_args(raw: &[String], default_lang: &str) -> Result<CliArgs, String> {
    let mut args = CliArgs::default();
    let mut lang = default_lang.to_string();
    let mut k = 0;
    while k < raw.len() {
        if raw[k] == "--lang" {
            if let Some(v) = raw.get(k + 1) { lang = normalize_language(v); }
        } else if let Some(v) = raw[k].strip_prefix("--lang=") {
            lang = normalize_language(v);
        }
        k += 1;
    }

    let mut i = 0;
    while i < raw.len() {
        let tok = raw[i].as_str();
        let next_val = |idx: &mut usize, name: &str| -> Result<String, String> {
            *idx += 1;
            raw.get(*idx).cloned().ok_or_else(|| {
                if is_zh(&lang) { format!("選項 {name} 需要參數值") } else { format!("Option {name} requires a value") }
            })
        };
        match tok {
            "-h" | "--help" => args.show_help = true,
            "-V" | "--version" => args.show_version = true,
            "--once" | "--text" => args.once = true,
            "--web" => args.web = true,
            "--allow-remote-settings" => args.allow_remote_settings = true,
            "--agent" => args.agent = true,
            "--record" => args.record = true,
            "--json" => args.json = true,
            "--clear-swap-internal" => args.clear_swap_internal = true,
            "-i" | "--interval" => { let s = next_val(&mut i, tok)?; args.interval = Some(parse_interval(&s, &lang)?); }
            "-n" | "--samples" => { let s = next_val(&mut i, tok)?; args.samples = Some(parse_samples(&s, &lang)?); }
            "--host" => {
                let s = next_val(&mut i, tok)?;
                args.host = Some(validate_bind_host(&s).ok_or_else(|| {
                    if is_zh(&lang) { format!("無效的主機位址: {s}") } else { format!("Invalid host address: {s}") }
                })?);
            }
            "--port" => {
                let s = next_val(&mut i, tok)?;
                args.port = Some(parse_port(&s, &lang)?);
            }
            "--lang" => { let s = next_val(&mut i, tok)?; args.lang = Some(normalize_language(&s)); }
            "--demo-gpus" => { let s = next_val(&mut i, tok)?; args.demo_gpus = parse_demo_gpus(&s, &lang)?; }
            _ if tok.starts_with("--interval=") => args.interval = Some(parse_interval(&tok[11..], &lang)?),
            _ if tok.starts_with("--samples=") => args.samples = Some(parse_samples(&tok[10..], &lang)?),
            _ if tok.starts_with("--host=") => {
                let s = &tok[7..];
                args.host = Some(validate_bind_host(s).ok_or_else(|| {
                    if is_zh(&lang) { format!("無效的主機位址: {s}") } else { format!("Invalid host address: {s}") }
                })?);
            }
            _ if tok.starts_with("--port=") => args.port = Some(parse_port(&tok[7..], &lang)?),
            _ if tok.starts_with("--lang=") => args.lang = Some(normalize_language(&tok[7..])),
            _ if tok.starts_with("--demo-gpus=") => args.demo_gpus = parse_demo_gpus(&tok[12..], &lang)?,
            _ => {
                return Err(if is_zh(&lang) {
                    format!("未知的選項: {tok} (請使用 --help 查看用法)")
                } else {
                    format!("Unknown option: {tok} (use --help for usage)")
                });
            }
        }
        i += 1;
    }
    Ok(args)
}

fn parse_interval(s: &str, lang: &str) -> Result<f64, String> {
    s.parse::<f64>().ok().filter(|v| v.is_finite() && *v >= 0.2 && *v <= 3600.0).ok_or_else(|| {
        if is_zh(lang) { format!("無效的取樣間隔: {s}") } else { format!("Invalid interval: {s}") }
    })
}

fn parse_samples(s: &str, lang: &str) -> Result<usize, String> {
    s.parse::<usize>().ok().filter(|&v| v >= 1).ok_or_else(|| {
        if is_zh(lang) { format!("無效的取樣次數: {s}") } else { format!("Invalid sample count: {s}") }
    })
}

fn parse_port(s: &str, lang: &str) -> Result<u16, String> {
    s.parse::<u16>().ok().filter(|&v| v >= 1).ok_or_else(|| {
        if is_zh(lang) { format!("無效的埠號: {s}") } else { format!("Invalid port: {s}") }
    })
}

fn parse_demo_gpus(s: &str, lang: &str) -> Result<usize, String> {
    s.parse::<usize>().ok().filter(|&v| v <= 8).ok_or_else(|| {
        if is_zh(lang) { format!("--demo-gpus 必須為 0..8: {s}") } else { format!("--demo-gpus must be 0..8: {s}") }
    })
}

pub fn render_text_snapshot(snap: &Value, lang: &str) -> String {
    let zh = is_zh(lang);
    let mut out = String::new();
    let host = snap["hostname"].as_str().unwrap_or("?");
    let uptime = fmt_duration(snap["uptime"].as_f64());
    let cpu_pct = fmt_pct(snap["cpu"]["percent"].as_f64());
    let mem_pct = fmt_pct(snap["memory"]["percent"].as_f64());
    let mem_used = fmt_bytes(snap["memory"]["used"].as_f64());
    let mem_tot = fmt_bytes(snap["memory"]["total"].as_f64());
    let swap_used = fmt_bytes(snap["memory"]["swap"]["used"].as_f64());
    let swap_tot = fmt_bytes(snap["memory"]["swap"]["total"].as_f64());

    if zh {
        out.push_str(&format!("主機: {host}  運行時間: {uptime}\nCPU:  {cpu_pct}"));
    } else {
        out.push_str(&format!("Host: {host}  Uptime: {uptime}\nCPU:  {cpu_pct}"));
    }
    if let Some(t) = snap["cpu"]["temperature"].as_f64() { out.push_str(&format!("  {t:.1}°C")); }
    if let Some(p) = snap["cpu"]["power"].as_f64() { out.push_str(&format!("  {p:.1}W")); }
    if let Some(la) = snap["cpu"]["load_avg"].as_array() {
        if la.len() == 3 {
            out.push_str(&format!("  load {:.2} {:.2} {:.2}",
                la[0].as_f64().unwrap_or(0.0), la[1].as_f64().unwrap_or(0.0), la[2].as_f64().unwrap_or(0.0)));
        }
    }
    out.push('\n');

    if let Some(cores) = snap["cpu"]["per_core"].as_array() {
        let mut row = String::new();
        for (idx, c) in cores.iter().enumerate() {
            if let Some(v) = c.as_f64() {
                row.push_str(&format!("C{idx:02}:{v:5.1}% "));
                if (idx + 1) % 8 == 0 {
                    out.push_str(&format!("  {}\n", row.trim_end()));
                    row.clear();
                }
            }
        }
        if !row.is_empty() { out.push_str(&format!("  {}\n", row.trim_end())); }
    }

    if zh {
        out.push_str(&format!("記憶體: {mem_pct} ({mem_used} / {mem_tot})  Swap: {swap_used} / {swap_tot}\n"));
    } else {
        out.push_str(&format!("Memory: {mem_pct} ({mem_used} / {mem_tot})  Swap: {swap_used} / {swap_tot}\n"));
    }

    if let Some(devs) = snap["gpu"]["devices"].as_array() {
        for d in devs {
            let idx = d["index"].as_u64().unwrap_or(0);
            let name = d["name"].as_str().unwrap_or("GPU");
            let util = fmt_pct(d["utilization"].as_f64());
            let vram = match (d["memory_used"].as_f64(), d["memory_total"].as_f64()) {
                (Some(u), Some(t)) => format!("{} / {}", fmt_bytes(Some(u)), fmt_bytes(Some(t))),
                _ => "N/A".into(),
            };
            let temp = d["temperature"].as_f64().map(|t| format!(" {t:.0}°C")).unwrap_or_default();
            out.push_str(&format!("GPU{idx}: {name}  {util}  VRAM {vram}{temp}\n"));
        }
    }

    let rx = fmt_rate(snap["network"]["recv_bps"].as_f64());
    let tx = fmt_rate(snap["network"]["send_bps"].as_f64());
    out.push_str(&format!("{}: ↓ {rx}  ↑ {tx}\n", if zh { "網路" } else { "Net " }));

    if let Some(disks) = snap["disks"].as_array() {
        for d in disks.iter().take(4) {
            out.push_str(&format!("Disk {}: {} ({} / {})\n",
                d["mount"].as_str().unwrap_or("?"),
                fmt_pct(d["percent"].as_f64()),
                fmt_bytes(d["used"].as_f64()),
                fmt_bytes(d["total"].as_f64())));
        }
    }

    if let Some(procs) = snap["processes"].as_array() {
        let mut sorted = procs.clone();
        sorted.sort_by(|a, b| b["cpu"].as_f64().unwrap_or(0.0).partial_cmp(&a["cpu"].as_f64().unwrap_or(0.0)).unwrap_or(std::cmp::Ordering::Equal));
        out.push_str(if zh { "主要處理程序:\n" } else { "Top processes:\n" });
        for p in sorted.iter().take(8) {
            out.push_str(&format!("  {:>7}  {:6.1}%  {:>9}  {}\n",
                p["pid"].as_u64().unwrap_or(0),
                p["cpu"].as_f64().unwrap_or(0.0),
                fmt_bytes(p["memory"].as_f64()),
                p["name"].as_str().unwrap_or("?")));
        }
    }
    out
}

pub fn run_cli(raw_args: &[String]) -> i32 {
    let mut settings = load_settings();
    let parsed = match parse_args(raw_args, &settings.language) {
        Ok(a) => a,
        Err(msg) => { eprintln!("{msg}"); return 2; }
    };
    if let Some(ref lang) = parsed.lang { settings.language = lang.clone(); }
    if parsed.show_help { print!("{}", help_text(&settings.language)); return 0; }
    if parsed.show_version { println!("vital {VERSION}"); return 0; }
    if parsed.clear_swap_internal {
        return match clear_swap(|msg| println!("{msg}")) {
            Ok(()) => 0,
            Err(e) => { eprintln!("{e}"); 1 }
        };
    }
    if let Some(iv) = parsed.interval { settings.interval = iv; }
    if parsed.web {
        let host = parsed.host.as_deref().unwrap_or("127.0.0.1");
        let port = parsed.port.unwrap_or(8765);
        return match run_server(host, port, settings, parsed.demo_gpus, parsed.allow_remote_settings) {
            Ok(()) => 0,
            Err(e) => { eprintln!("{e}"); 1 }
        };
    }
    if parsed.agent { return run_agent(settings.interval, parsed.demo_gpus); }
    if parsed.record { return run_record(settings, parsed.demo_gpus); }
    if parsed.once || parsed.json || parsed.samples.is_some() {
        let count = parsed.samples.unwrap_or(1);
        let mut collector = Collector::new(parsed.demo_gpus);
        let _ = collector.sample();
        let mut out = io::stdout().lock();
        for idx in 0..count {
            thread::sleep(if idx == 0 { Duration::from_millis(200) } else { Duration::from_secs_f64(settings.interval) });
            let snap = collector.sample();
            if parsed.json {
                if let Ok(line) = serde_json::to_string(&snap) { let _ = writeln!(out, "{line}"); }
            } else {
                if count > 1 && idx > 0 { let _ = writeln!(out, "---"); }
                let _ = write!(out, "{}", render_text_snapshot(&snap, &settings.language));
            }
            let _ = out.flush();
        }
        collector.close();
        return 0;
    }
    match crate::tui::run_tui(settings, parsed.demo_gpus) {
        Ok(()) => 0,
        Err(e) => { eprintln!("{e}"); 1 }
    }
}

fn run_agent(interval: f64, demo_gpus: usize) -> i32 {
    let mut collector = Collector::new(demo_gpus);
    let _ = collector.sample();
    let stdout = io::stdout();
    loop {
        let started = Instant::now();
        let snap = collector.sample();
        if let Ok(line) = serde_json::to_string(&snap) {
            let mut lock = stdout.lock();
            if writeln!(lock, "{line}").is_err() || lock.flush().is_err() { break; }
        }
        thread::sleep(Duration::from_secs_f64((interval - started.elapsed().as_secs_f64()).max(0.05)));
    }
    collector.close();
    0
}

fn run_record(settings: Settings, demo_gpus: usize) -> i32 {
    let session = match MonitoringSession::new(Some(settings.clone()), None) {
        Ok(s) => s,
        Err(e) => { eprintln!("Failed to open history store: {e}"); return 1; }
    };
    let stop = Arc::new(AtomicBool::new(false));
    let mut collector = Collector::new(demo_gpus);
    let _ = collector.sample();
    println!("Recording system telemetry every {:.1}s (Ctrl-C to stop)...", settings.interval);
    while !stop.load(Ordering::SeqCst) {
        let started = Instant::now();
        let snap = collector.sample();
        let _ = session.ingest(&snap, "local");
        thread::sleep(Duration::from_secs_f64((settings.interval - started.elapsed().as_secs_f64()).max(0.1)));
    }
    collector.close();
    session.close();
    0
}
