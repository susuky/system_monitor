//! End-to-end parity tests covering CLI, Collector, Process Tree, Disk Usage,
//! SQLite History/Alerts, Web API & Security Headers, and Ratatui TUI rendering.

use std::fs;
use std::net::SocketAddr;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use ratatui::backend::TestBackend;
use ratatui::Terminal;
use serde_json::{json, Value};
use tempfile::tempdir;
use tower::ServiceExt;

use vital::cli::{help_text, parse_args, render_text_snapshot};
use vital::collector::Collector;
use vital::disk_usage::DiskTree;
use vital::processes::process_tree;
use vital::settings::Settings;
use vital::tui::render::draw_ui;
use vital::tui::state::{Modal, Page, TuiApp};
use vital::web::{build_router, MonitorController, WebState};

#[test]
fn test_cli_parsing_and_i18n() {
    let args: Vec<String> = vec!["--once", "--json", "-i", "1.5", "-n", "2", "--demo-gpus", "3", "--lang", "en"]
        .into_iter().map(String::from).collect();
    let parsed = parse_args(&args, "zh-TW").expect("valid args");
    assert!(parsed.once);
    assert!(parsed.json);
    assert_eq!(parsed.interval, Some(1.5));
    assert_eq!(parsed.samples, Some(2));
    assert_eq!(parsed.demo_gpus, 3);
    assert_eq!(parsed.lang.as_deref(), Some("en"));

    // Invalid interval & port localized error
    let bad = vec!["--interval".into(), "0.01".into(), "--lang".into(), "zh-TW".into()];
    assert!(parse_args(&bad, "zh-TW").unwrap_err().contains("無效"));
    let bad_en = vec!["--port".into(), "0".into(), "--lang".into(), "en".into()];
    assert!(parse_args(&bad_en, "en").unwrap_err().contains("Invalid port"));

    assert!(help_text("zh-TW").contains("取樣間隔"));
    assert!(help_text("en").contains("Sampling interval"));
}

#[test]
fn test_collector_schema_and_text_render() {
    let mut c = Collector::new(2);
    let _ = c.sample();
    let snap = c.sample();
    for key in ["timestamp", "hostname", "uptime", "hardware", "cpu", "memory", "gpu", "disks", "disk_io", "network", "processes"] {
        assert!(snap.get(key).is_some(), "missing key {key}");
    }
    assert_eq!(snap["gpu"]["devices"].as_array().unwrap().len(), 2);
    assert!(snap["memory"]["total"].as_u64().unwrap_or(0) > 0);
    assert!(!snap["processes"].as_array().unwrap().is_empty());

    let txt_zh = render_text_snapshot(&snap, "zh-TW");
    assert!(txt_zh.contains("主機:") && txt_zh.contains("記憶體:"));
    let txt_en = render_text_snapshot(&snap, "en");
    assert!(txt_en.contains("Host:") && txt_en.contains("Memory:"));
    c.close();
}

#[test]
fn test_process_tree_and_cycle_safety() {
    let rows = vec![
        json!({"pid": 1, "ppid": 0, "name": "init", "user": "root", "cpu": 1.0, "memory": 100.0, "swap": 0.0, "command": "/sbin/init"}),
        json!({"pid": 10, "ppid": 1, "name": "worker", "user": "app", "cpu": 25.0, "memory": 500.0, "swap": 0.0, "command": "python worker.py"}),
        json!({"pid": 11, "ppid": 10, "name": "child", "user": "app", "cpu": 10.0, "memory": 200.0, "swap": 0.0, "command": "python child.py"}),
        // Cycle test (20 <-> 21)
        json!({"pid": 20, "ppid": 21, "name": "cycA", "user": "u", "cpu": 1.0, "memory": 10.0, "swap": 0.0, "command": "a"}),
        json!({"pid": 21, "ppid": 20, "name": "cycB", "user": "u", "cpu": 1.0, "memory": 10.0, "swap": 0.0, "command": "b"}),
    ];
    let tree = process_tree(&rows, "cpu", true, "");
    assert_eq!(tree.len(), 5);
    let filtered = process_tree(&rows, "cpu", true, "child");
    assert!(!filtered.is_empty());
}

#[test]
fn test_disk_usage_scanner() {
    let dir = tempdir().unwrap();
    fs::write(dir.path().join("big.bin"), vec![0u8; 4096]).unwrap();
    fs::create_dir(dir.path().join("sub")).unwrap();
    fs::write(dir.path().join("sub").join("nested.bin"), vec![0u8; 8192]).unwrap();

    let mut tree = DiskTree::new(dir.path(), &[]).unwrap();
    let entries = tree.scan(&|| false);
    assert_eq!(entries.len(), 2);
    assert!(entries[0].size.unwrap_or(0) >= 8192);
    assert!(entries[0].directory);
}

#[tokio::test]
async fn test_web_api_and_security_headers() {
    let ctrl = MonitorController::new(Some(Settings::default()), 1).unwrap();
    let mut c = Collector::new(1);
    let snap = c.sample();
    ctrl.ingest(snap, "local");
    c.close();

    let state = WebState {
        controller: ctrl.clone(),
        bind_loopback: true,
        allow_remote_settings: false,
    };
    let app = build_router(state);

    // 1. Index HTML + security headers
    let req = Request::builder()
        .uri("/")
        .header(header::HOST, "127.0.0.1:8765")
        .body(Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(resp.headers().get(header::X_CONTENT_TYPE_OPTIONS).unwrap(), "nosniff");
    assert_eq!(resp.headers().get(header::CACHE_CONTROL).unwrap(), "no-store");
    assert!(resp.headers().contains_key("content-security-policy"));

    // 2. Host header DNS rebinding protection
    let bad_host = Request::builder()
        .uri("/api/state")
        .header(header::HOST, "evil.example.com:8765")
        .body(Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(bad_host).await.unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);

    // 3. /api/state & /api/export.csv
    let ok_state = Request::builder()
        .uri("/api/state")
        .header(header::HOST, "127.0.0.1:8765")
        .body(Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(ok_state).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024).await.unwrap();
    let val: Value = serde_json::from_slice(&bytes).unwrap();
    assert!(val["snapshot"]["cpu"].is_object());

    let csv_req = Request::builder()
        .uri("/api/export.csv")
        .header(header::HOST, "127.0.0.1:8765")
        .body(Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(csv_req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let csv_bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024).await.unwrap();
    let csv_txt = String::from_utf8(csv_bytes.to_vec()).unwrap();
    assert!(csv_txt.starts_with("\u{feff}timestamp,cpu,cpu_max,"));

    // 4. Remote settings POST blocked when non-loopback without --allow-remote-settings
    let remote_state = WebState {
        controller: ctrl.clone(),
        bind_loopback: false,
        allow_remote_settings: false,
    };
    let remote_app = build_router(remote_state);
    let mut req = Request::builder()
        .method("POST")
        .uri("/api/settings")
        .header(header::HOST, "10.0.0.5:8765")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"interval":2.0}"#))
        .unwrap();
    req.extensions_mut().insert(axum::extract::ConnectInfo("10.0.0.99:54321".parse::<SocketAddr>().unwrap()));
    let resp = remote_app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);

    ctrl.close();
}

#[test]
fn test_tui_renders_all_pages_and_modals_without_panic() {
    let ctrl = MonitorController::new(Some(Settings::default()), 2).unwrap();
    let mut c = Collector::new(2);
    ctrl.ingest(c.sample(), "local");
    c.close();

    let mut app = TuiApp::new(Arc::clone(&ctrl), Settings::default());
    app.refresh();

    let backend = TestBackend::new(120, 36);
    let mut terminal = Terminal::new(backend).unwrap();

    for page in Page::ALL {
        app.page = page;
        terminal.draw(|f| draw_ui(f, &mut app)).unwrap();
    }

    // Exercise modals
    app.open_process_inspect();
    terminal.draw(|f| draw_ui(f, &mut app)).unwrap();
    app.open_swap_modal();
    terminal.draw(|f| draw_ui(f, &mut app)).unwrap();
    app.open_history_modal();
    terminal.draw(|f| draw_ui(f, &mut app)).unwrap();
    app.open_alerts_modal();
    terminal.draw(|f| draw_ui(f, &mut app)).unwrap();
    app.open_settings_modal();
    terminal.draw(|f| draw_ui(f, &mut app)).unwrap();
    app.modal = Modal::Tools { selected: 0 };
    terminal.draw(|f| draw_ui(f, &mut app)).unwrap();
    app.modal = Modal::Help;
    terminal.draw(|f| draw_ui(f, &mut app)).unwrap();

    ctrl.close();
}
