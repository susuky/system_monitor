//! Process relationships, on-demand diagnostics and identity-aware controls.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Map, Value};

#[derive(Debug, Clone)]
pub struct ProcessError {
    pub kind: &'static str,
    pub pid: u32,
    pub detail: String,
}

impl ProcessError {
    pub fn new(kind: &'static str, pid: u32, detail: impl Into<String>) -> Self {
        let d = detail.into();
        let msg = if d.is_empty() {
            match kind {
                "gone" => "The process has exited.",
                "reused" => "The selected process has exited and its PID has been reused.",
                "denied" => "Permission denied. Open Vital as administrator or as the process owner.",
                "protected" => "This process cannot be controlled from Vital.",
                "invalid" => "Select a current process and a supported action.",
                "unsupported" => "This operation is unavailable on this platform.",
                _ => kind,
            }
            .to_string()
        } else {
            d
        };
        Self { kind, pid, detail: msg }
    }
}

impl std::fmt::Display for ProcessError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.detail)
    }
}

fn num(v: Option<&Value>) -> Option<f64> {
    let val = v?;
    if val.is_boolean() { return None; }
    val.as_f64().filter(|n| n.is_finite())
}

pub fn process_tree(rows: &[Value], sort_by: &str, reverse: bool, query: &str) -> Vec<Value> {
    let mut nodes: HashMap<i64, Map<String, Value>> = HashMap::new();
    for row in rows {
        if let Some(obj) = row.as_object() {
            if let Some(pid) = obj.get("pid").and_then(|v| v.as_i64()) {
                nodes.insert(pid, obj.clone());
            }
        }
    }
    let mut parents: HashMap<i64, Option<i64>> = HashMap::new();
    for (&pid, row) in &nodes {
        let mut parent = row.get("ppid").and_then(|v| v.as_i64());
        if parent == Some(pid) || parent.map_or(true, |p| !nodes.contains_key(&p)) {
            parent = None;
        } else if let Some(p) = parent {
            if let (Some(ct), Some(pct)) = (num(row.get("create_time")), num(nodes[&p].get("create_time"))) {
                if pct > ct { parent = None; }
            }
        }
        parents.insert(pid, parent);
    }

    let mut done = HashSet::new();
    let all_pids: Vec<i64> = nodes.keys().copied().collect();
    for pid in all_pids {
        let mut path = HashSet::new();
        let mut cursor = Some(pid);
        while let Some(c) = cursor {
            if done.contains(&c) { break; }
            if !path.insert(c) { parents.insert(c, None); break; }
            cursor = parents.get(&c).copied().flatten();
        }
        done.extend(path);
    }

    let mut children: HashMap<Option<i64>, Vec<i64>> = HashMap::new();
    children.insert(None, Vec::new());
    for (&pid, &parent) in &parents {
        children.entry(parent).or_default().push(pid);
        children.entry(Some(pid)).or_default();
    }

    let mut traversal = Vec::with_capacity(nodes.len());
    let mut pending = children.get(&None).cloned().unwrap_or_default();
    while let Some(pid) = pending.pop() {
        traversal.push(pid);
        if let Some(ch) = children.get(&Some(pid)) {
            pending.extend(ch.iter().copied());
        }
    }

    for &pid in traversal.iter().rev() {
        let ch = children.get(&Some(pid)).cloned().unwrap_or_default();
        let descendants: i64 = ch.iter().map(|c| nodes[c].get("descendants").and_then(|v| v.as_i64()).unwrap_or(0) + 1).sum();
        let mut any_cpu = false;
        let mut sum_cpu = 0.0;
        if let Some(v) = num(nodes[&pid].get("cpu")) { any_cpu = true; sum_cpu += v; }
        for c in &ch { if let Some(v) = num(nodes[c].get("subtree_cpu")) { any_cpu = true; sum_cpu += v; } }
        let mut any_mem = false;
        let mut sum_mem = 0.0;
        if let Some(v) = num(nodes[&pid].get("memory")) { any_mem = true; sum_mem += v; }
        for c in &ch { if let Some(v) = num(nodes[c].get("subtree_memory")) { any_mem = true; sum_mem += v; } }
        let row = nodes.get_mut(&pid).unwrap();
        row.insert("descendants".into(), json!(descendants));
        row.insert("subtree_cpu".into(), json!(if any_cpu { Some(sum_cpu) } else { None }));
        row.insert("subtree_memory".into(), json!(if any_mem { Some(sum_mem) } else { None }));
    }

    let key = match sort_by { "cpu" => "subtree_cpu", "memory" => "subtree_memory", other => other };
    for siblings in children.values_mut() {
        siblings.sort_by(|a, b| {
            let va = nodes[a].get(key);
            let vb = nodes[b].get(key);
            let a_some = va.map_or(false, |v| !v.is_null());
            let b_some = vb.map_or(false, |v| !v.is_null());
            match (a_some, b_some) {
                (true, false) => std::cmp::Ordering::Less,
                (false, true) => std::cmp::Ordering::Greater,
                (false, false) => a.cmp(b),
                (true, true) => {
                    let ord = if key == "name" {
                        va.and_then(|v| v.as_str()).unwrap_or("").cmp(vb.and_then(|v| v.as_str()).unwrap_or(""))
                    } else {
                        num(va).unwrap_or(0.0).partial_cmp(&num(vb).unwrap_or(0.0)).unwrap_or(std::cmp::Ordering::Equal)
                    };
                    (if reverse { ord.reverse() } else { ord }).then_with(|| a.cmp(b))
                }
            }
        });
    }

    let q = query.trim().to_lowercase();
    let included: HashSet<i64> = if q.is_empty() {
        nodes.keys().copied().collect()
    } else {
        let mut inc = HashSet::new();
        for (&pid, row) in &nodes {
            let hay = format!("{} {} {} {}",
                row.get("pid").and_then(|v| v.as_i64()).unwrap_or(0),
                row.get("name").and_then(|v| v.as_str()).unwrap_or(""),
                row.get("user").and_then(|v| v.as_str()).unwrap_or(""),
                row.get("command").and_then(|v| v.as_str()).unwrap_or(""),
            ).to_lowercase();
            if hay.contains(&q) {
                let mut cursor = Some(pid);
                while let Some(c) = cursor {
                    if !inc.insert(c) { break; }
                    cursor = parents.get(&c).copied().flatten();
                }
            }
        }
        inc
    };

    let mut output = Vec::with_capacity(included.len());
    let mut stack: Vec<(i64, usize)> = children.get(&None).map(|r| r.iter().rev().map(|&p| (p, 0)).collect()).unwrap_or_default();
    while let Some((pid, depth)) = stack.pop() {
        if !included.contains(&pid) { continue; }
        let mut row = nodes[&pid].clone();
        let name = row.get("name").and_then(|v| v.as_str()).unwrap_or("");
        let label = if name.is_empty() { pid.to_string() } else { name.to_string() };
        let tree_name = if depth > 0 { format!("{}↳ {label}", "  ".repeat(depth)) } else { label };
        row.insert("depth".into(), json!(depth));
        row.insert("tree_name".into(), json!(tree_name));
        output.push(Value::Object(row));
        if let Some(ch) = children.get(&Some(pid)) {
            for &c in ch.iter().rev() { stack.push((c, depth + 1)); }
        }
    }
    output
}

pub fn absolute_script_path(cwd: Option<&str>, argv: &[String]) -> Option<String> {
    if argv.is_empty() { return None; }
    let exe = Path::new(&argv[0]).file_name()?.to_string_lossy().to_lowercase();
    let mut script: Option<&str> = None;
    if exe.starts_with("python") || exe == "py" || exe == "py.exe" {
        let mut iter = argv[1..].iter();
        while let Some(arg) = iter.next() {
            if arg == "--" { script = iter.next().map(|s| s.as_str()); break; }
            if arg == "-" || arg.starts_with("-m") || arg.starts_with("-c") { return None; }
            if matches!(arg.as_str(), "-W" | "-X" | "--check-hash-based-pycs") {
                let _ = iter.next();
            } else if arg.starts_with("-W") || arg.starts_with("-X") || arg.starts_with("--check-hash-based-pycs=") {
                continue;
            } else if arg.starts_with('-') {
                if !arg.starts_with("--") && arg[1..].chars().any(|c| matches!(c, 'c' | 'm' | 'W' | 'X')) {
                    return None;
                }
            } else {
                script = Some(arg.as_str());
                break;
            }
        }
    } else if matches!(exe.as_str(), "sh" | "bash" | "dash" | "zsh" | "ksh" | "node" | "node.exe") {
        if argv.len() > 1 && !argv[1].starts_with('-') {
            script = Some(argv[1].as_str());
        } else if argv.len() > 2 && argv[1] == "--" {
            script = Some(argv[2].as_str());
        }
    } else if Path::new(&argv[0]).parent().map_or(false, |p| !p.as_os_str().is_empty())
        && [".py", ".pyw", ".sh", ".bash", ".js", ".mjs", ".cjs", ".ps1", ".bat", ".cmd"]
            .iter()
            .any(|ext| exe.ends_with(ext))
    {
        script = Some(argv[0].as_str());
    }
    let s = script?;
    if s.is_empty() || s == "-" { return None; }
    let p = Path::new(s);
    if p.is_absolute() {
        return Some(normalize_path(p));
    }
    if let Some(c) = cwd {
        let cp = Path::new(c);
        if cp.is_absolute() {
            return Some(normalize_path(&cp.join(p)));
        }
    }
    None
}

fn normalize_path(path: &Path) -> String {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => { out.pop(); }
            other => out.push(other.as_os_str()),
        }
    }
    out.to_string_lossy().into_owned()
}

#[cfg(target_os = "linux")]
fn linux_boot_and_ticks() -> (f64, f64) {
    let ticks = unsafe { libc::sysconf(libc::_SC_CLK_TCK) }.max(1) as f64;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
    let uptime = fs::read_to_string("/proc/uptime")
        .ok()
        .and_then(|s| s.split_whitespace().next().and_then(|v| v.parse::<f64>().ok()))
        .unwrap_or(0.0);
    (now - uptime, ticks)
}

#[cfg(target_os = "linux")]
fn verify_linux_process(pid: u32, expected_create_time: f64, boot_time: f64, clk_tck: f64) -> Result<Vec<u8>, ProcessError> {
    let stat = fs::read(format!("/proc/{pid}/stat")).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => ProcessError::new("gone", pid, ""),
        std::io::ErrorKind::PermissionDenied => ProcessError::new("denied", pid, ""),
        _ => ProcessError::new("gone", pid, e.to_string()),
    })?;
    let end = stat.iter().rposition(|&b| b == b')').ok_or_else(|| ProcessError::new("gone", pid, ""))?;
    let rest = std::str::from_utf8(&stat[end + 2..]).map_err(|_| ProcessError::new("gone", pid, ""))?;
    let fields: Vec<&str> = rest.split_whitespace().collect();
    if fields.len() < 21 {
        return Err(ProcessError::new("gone", pid, ""));
    }
    let start_ticks: u64 = fields[19].parse().map_err(|_| ProcessError::new("gone", pid, ""))?;
    let actual_ct = boot_time + (start_ticks as f64) / clk_tck;
    if (actual_ct - expected_create_time).abs() >= 0.05 {
        return Err(ProcessError::new("reused", pid, ""));
    }
    Ok(stat)
}

pub fn process_location(pid: u32) -> (Option<String>, Option<String>) {
    #[cfg(target_os = "linux")]
    {
        let cwd = fs::read_link(format!("/proc/{pid}/cwd")).ok().map(|p| p.to_string_lossy().into_owned());
        let cmdline_bytes = fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
        let argv: Vec<String> = cmdline_bytes
            .split(|&b| b == 0)
            .filter(|s| !s.is_empty())
            .map(|s| String::from_utf8_lossy(s).into_owned())
            .collect();
        let script = absolute_script_path(cwd.as_deref(), &argv);
        (cwd, script)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let mut sys = sysinfo::System::new();
        let target = sysinfo::Pid::from_u32(pid);
        sys.refresh_processes_specifics(
            sysinfo::ProcessesToUpdate::Some(&[target]),
            true,
            sysinfo::ProcessRefreshKind::nothing()
                .with_cmd(sysinfo::UpdateKind::Always)
                .with_cwd(sysinfo::UpdateKind::Always),
        );
        if let Some(proc) = sys.process(target) {
            let cwd = proc.cwd().map(|p| p.to_string_lossy().into_owned());
            let argv: Vec<String> = proc.cmd().iter().map(|a| a.to_string_lossy().into_owned()).collect();
            let script = absolute_script_path(cwd.as_deref(), &argv);
            return (cwd, script);
        }
        (None, None)
    }
}

pub fn control_process(pid: u32, create_time: f64, action: &str, priority: Option<&str>) -> Result<Value, ProcessError> {
    if pid <= 1 || pid == std::process::id() {
        return Err(ProcessError::new("protected", pid, ""));
    }
    if !matches!(action, "terminate" | "kill" | "suspend" | "resume" | "priority") {
        return Err(ProcessError::new("invalid", pid, ""));
    }
    if action == "priority" && !matches!(priority, Some("low" | "normal" | "high")) {
        return Err(ProcessError::new("invalid", pid, ""));
    }
    #[cfg(target_os = "linux")]
    {
        let (boot, ticks) = linux_boot_and_ticks();
        let _ = verify_linux_process(pid, create_time, boot, ticks)?;
        if action == "priority" {
            let nice = match priority.unwrap() { "low" => 10, "high" => -5, _ => 0 };
            let rc = unsafe { libc::setpriority(libc::PRIO_PROCESS, pid, nice) };
            if rc != 0 {
                let err = std::io::Error::last_os_error();
                let kind = match err.raw_os_error() {
                    Some(libc::ESRCH) => "gone",
                    _ => "denied",
                };
                return Err(ProcessError::new(kind, pid, err.to_string()));
            }
            return Ok(json!({ "pid": pid, "action": action, "priority": priority, "status": "applied" }));
        }
        let sig = match action {
            "terminate" => libc::SIGTERM,
            "kill" => libc::SIGKILL,
            "suspend" => libc::SIGSTOP,
            "resume" => libc::SIGCONT,
            _ => unreachable!(),
        };
        let rc = unsafe { libc::kill(pid as libc::pid_t, sig) };
        if rc != 0 {
            let err = std::io::Error::last_os_error();
            let kind = match err.raw_os_error() {
                Some(libc::ESRCH) => "gone",
                _ => "denied",
            };
            return Err(ProcessError::new(kind, pid, err.to_string()));
        }
        Ok(json!({ "pid": pid, "action": action, "status": "sent" }))
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = create_time;
        Err(ProcessError::new("unsupported", pid, ""))
    }
}

pub fn inspect_process(pid: u32, create_time: f64, snapshot: Option<&Value>) -> Result<Value, ProcessError> {
    #[cfg(target_os = "linux")]
    {
        let (boot, ticks) = linux_boot_and_ticks();
        let stat = verify_linux_process(pid, create_time, boot, ticks)?;
        let lparen = stat.iter().position(|&b| b == b'(').unwrap_or(0);
        let rparen = stat.iter().rposition(|&b| b == b')').unwrap_or(stat.len());
        let name = String::from_utf8_lossy(&stat[lparen + 1..rparen]).into_owned();
        let fields: Vec<&str> = std::str::from_utf8(&stat[rparen + 2..]).unwrap_or("").split_whitespace().collect();
        let ppid: i64 = fields.get(1).and_then(|s| s.parse().ok()).unwrap_or(0);
        let utime: f64 = fields.get(11).and_then(|s| s.parse().ok()).unwrap_or(0.0);
        let stime: f64 = fields.get(12).and_then(|s| s.parse().ok()).unwrap_or(0.0);
        let nice: i64 = fields.get(16).and_then(|s| s.parse().ok()).unwrap_or(0);
        let threads: i64 = fields.get(17).and_then(|s| s.parse().ok()).unwrap_or(1);

        let exe = fs::read_link(format!("/proc/{pid}/exe")).ok().map(|p| p.to_string_lossy().into_owned());
        let cwd = fs::read_link(format!("/proc/{pid}/cwd")).ok().map(|p| p.to_string_lossy().into_owned());
        let cmdline_bytes = fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
        let argv: Vec<String> = cmdline_bytes
            .split(|&b| b == 0)
            .filter(|s| !s.is_empty())
            .map(|s| String::from_utf8_lossy(s).into_owned())
            .collect();
        let script_path = absolute_script_path(cwd.as_deref(), &argv);

        let mut rss = None;
        let mut vms = None;
        if let Ok(status) = fs::read_to_string(format!("/proc/{pid}/status")) {
            for line in status.lines() {
                if let Some(v) = line.strip_prefix("VmRSS:") {
                    rss = v.split_whitespace().next().and_then(|n| n.parse::<u64>().ok()).map(|k| k * 1024);
                } else if let Some(v) = line.strip_prefix("VmSize:") {
                    vms = v.split_whitespace().next().and_then(|n| n.parse::<u64>().ok()).map(|k| k * 1024);
                }
            }
        }
        let mut files = Vec::new();
        if let Ok(rd) = fs::read_dir(format!("/proc/{pid}/fd")) {
            for entry in rd.flatten() {
                if let Ok(target) = fs::read_link(entry.path()) {
                    let s = target.to_string_lossy().into_owned();
                    if s.starts_with('/') { files.push(json!({ "path": s })); }
                }
            }
        }
        let files_total = files.len();
        files.truncate(50);

        let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
        let priority_name = if nice > 0 { "low" } else if nice < 0 { "high" } else { "normal" };
        let mut gpu_entries = Vec::new();
        let mut cpu_pct = Value::Null;
        if let Some(snap) = snapshot {
            if let Some(procs) = snap.get("processes").and_then(|v| v.as_array()) {
                if let Some(p) = procs.iter().find(|p| p.get("pid").and_then(|v| v.as_u64()) == Some(pid as u64)) {
                    cpu_pct = p.get("cpu").cloned().unwrap_or(Value::Null);
                }
            }
            if let Some(gpus) = snap.get("gpus").and_then(|v| v.as_array()) {
                for g in gpus {
                    if let Some(gp) = g.get("processes").and_then(|v| v.as_array()) {
                        for entry in gp {
                            if entry.get("pid").and_then(|v| v.as_u64()) == Some(pid as u64) {
                                gpu_entries.push(json!({
                                    "index": g.get("index"), "name": g.get("name"),
                                    "memory": entry.get("memory"), "utilization": entry.get("gpu_utilization"),
                                    "type": entry.get("type"),
                                }));
                            }
                        }
                    }
                }
            }
        }

        Ok(json!({
            "pid": pid, "create_time": create_time, "elapsed": (now - create_time).max(0.0),
            "name": name, "ppid": ppid, "exe": exe, "cwd": cwd, "command": argv,
            "script_path": script_path, "thread_count": threads, "priority": nice,
            "priority_name": priority_name, "memory": rss, "virtual_memory": vms,
            "cpu_seconds": (utime + stime) / ticks, "cpu": cpu_pct, "gpu": gpu_entries,
            "files_total": files_total, "files": files,
            "can_control": pid > 1 && pid != std::process::id(), "errors": [],
        }))
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (create_time, snapshot);
        Err(ProcessError::new("unsupported", pid, ""))
    }
}
