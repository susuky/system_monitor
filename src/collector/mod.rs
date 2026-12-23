//! Local system telemetry collector (Linux /proc + /sys + Netlink + dynamic NVML + Jetson + Demo GPUs).

pub mod linux_memory;
pub mod linux_network;
pub mod windows_network;
pub mod nvml;
pub mod smbios;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::{CStr, CString};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use crate::gpu_demo;
use linux_network::LinuxProcessNetwork;
#[cfg(windows)]
pub mod windows_counters;
#[cfg(windows)]
use windows_counters::WindowsCounters;
#[cfg(windows)]
use windows_network::WindowsProcessNetwork;
use nvml::NvmlClient;

const CPU_SENSORS: &[&str] = &[
    "k10temp",
    "coretemp",
    "cpu_thermal",
    "cpu-thermal",
    "cpu-therm",
    "zenpower",
];

const PSEUDO_FS: &[&str] = &[
    "autofs", "binfmt_misc", "bpf", "cgroup", "cgroup2", "configfs",
    "debugfs", "devpts", "fusectl", "fuse.portal", "fuse.gvfsd-fuse",
    "hugetlbfs", "mqueue", "nsfs", "proc", "pstore", "rpc_pipefs",
    "securityfs", "squashfs", "sysfs", "tracefs",
];

#[derive(Debug, Clone, Copy, Default)]
struct CpuTimes {
    user: u64,
    nice: u64,
    system: u64,
    idle: u64,
    iowait: u64,
    irq: u64,
    softirq: u64,
    steal: u64,
    guest: u64,
    guest_nice: u64,
}

#[derive(Debug, Clone, Copy, Default)]
struct DiskCounter {
    read_count: u64,
    write_count: u64,
    read_bytes: u64,
    write_bytes: u64,
    busy_time_ms: u64,
}

#[derive(Debug, Clone, Copy, Default)]
struct NetCounter {
    bytes_recv: u64,
    bytes_sent: u64,
}

fn now_unix() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

fn process_state_label(ch: u8) -> &'static str {
    match ch {
        b'R' => "running",
        b'S' => "sleeping",
        b'D' => "disk-sleep",
        b'T' => "stopped",
        b't' => "tracing-stop",
        b'Z' => "zombie",
        b'X' | b'x' => "dead",
        b'K' => "wake-kill",
        b'W' => "waking",
        b'I' => "idle",
        b'P' => "parked",
        _ => "?",
    }
}

fn cpu_usage(cur: CpuTimes, prev: Option<CpuTimes>) -> (Option<f64>, Value) {
    let Some(p) = prev else {
        return (
            None,
            json!({
                "user": null, "system": null, "idle": null, "iowait": null,
                "irq": null, "softirq": null, "nice": null, "steal": null,
                "guest": null, "guest_nice": null,
            }),
        );
    };
    let d_guest = cur.guest.saturating_sub(p.guest) as f64;
    let d_gnice = cur.guest_nice.saturating_sub(p.guest_nice) as f64;
    let d_user = (cur.user.saturating_sub(p.user) as f64 - d_guest).max(0.0);
    let d_nice = (cur.nice.saturating_sub(p.nice) as f64 - d_gnice).max(0.0);
    let d_sys = cur.system.saturating_sub(p.system) as f64;
    let d_idle = cur.idle.saturating_sub(p.idle) as f64;
    let d_iowait = cur.iowait.saturating_sub(p.iowait) as f64;
    let d_irq = cur.irq.saturating_sub(p.irq) as f64;
    let d_softirq = cur.softirq.saturating_sub(p.softirq) as f64;
    let d_steal = cur.steal.saturating_sub(p.steal) as f64;
    let total = d_user + d_nice + d_sys + d_idle + d_iowait + d_irq + d_softirq + d_steal + d_guest + d_gnice;
    if total <= 0.0 {
        return (
            None,
            json!({
                "user": null, "system": null, "idle": null, "iowait": null,
                "irq": null, "softirq": null, "nice": null, "steal": null,
                "guest": null, "guest_nice": null,
            }),
        );
    }
    let pct = |x: f64| 100.0 * x / total;
    let idle_p = pct(d_idle);
    let iowait_p = pct(d_iowait);
    let busy = (100.0 - idle_p - iowait_p).clamp(0.0, 100.0);
    let breakdown = json!({
        "user": pct(d_user),
        "system": pct(d_sys),
        "idle": idle_p,
        "iowait": iowait_p,
        "irq": pct(d_irq),
        "softirq": pct(d_softirq),
        "nice": pct(d_nice),
        "steal": pct(d_steal),
        "guest": pct(d_guest),
        "guest_nice": pct(d_gnice),
    });
    (Some(busy), breakdown)
}

fn read_hostname() -> String {
    if let Ok(s) = fs::read_to_string("/proc/sys/kernel/hostname") {
        let t = s.trim();
        if !t.is_empty() {
            return t.to_string();
        }
    }
    #[cfg(windows)]
    {
        if let Some(name) = sysinfo::System::host_name() {
            if !name.is_empty() {
                return name;
            }
        }
    }
    #[cfg(unix)]
    {
        let mut buf = [0u8; 256];
        if unsafe { libc::gethostname(buf.as_mut_ptr() as *mut libc::c_char, buf.len()) } == 0 {
            if let Ok(c) = unsafe { CStr::from_ptr(buf.as_ptr() as *const libc::c_char) }.to_str() {
                if !c.is_empty() {
                    return c.to_string();
                }
            }
        }
    }
    "localhost".to_string()
}

fn read_hardware() -> Value {
    let mut fields: HashMap<String, String> = HashMap::new();
    if let Ok(out) = Command::new("lscpu")
        .arg("--json")
        .env("LC_ALL", "C")
        .output()
    {
        if out.status.success() {
            if let Ok(v) = serde_json::from_slice::<Value>(&out.stdout) {
                fn collect(rows: &[Value], out: &mut HashMap<String, String>) {
                    for row in rows {
                        if let (Some(f), Some(d)) = (
                            row.get("field").and_then(|v| v.as_str()),
                            row.get("data").and_then(|v| v.as_str()),
                        ) {
                            out.insert(f.trim_end_matches(':').to_string(), d.to_string());
                        }
                        if let Some(ch) = row.get("children").and_then(|v| v.as_array()) {
                            collect(ch, out);
                        }
                    }
                }
                if let Some(arr) = v.get("lscpu").and_then(|v| v.as_array()) {
                    collect(arr, &mut fields);
                }
            }
        }
    }

    let mut topology = Vec::new();
    if let Ok(rd) = fs::read_dir("/sys/devices/system/cpu") {
        for entry in rd.flatten() {
            let name = entry.file_name();
            let s = name.to_string_lossy();
            let Some(rest) = s.strip_prefix("cpu") else { continue };
            let Ok(cpu_id) = rest.parse::<u32>() else { continue };
            let base = entry.path();
            let Ok(core_s) = fs::read_to_string(base.join("topology/core_id")) else { continue };
            let Ok(sock_s) = fs::read_to_string(base.join("topology/physical_package_id")) else { continue };
            let (Ok(core), Ok(socket)) = (core_s.trim().parse::<u32>(), sock_s.trim().parse::<u32>()) else { continue };
            let mut node: Option<u32> = None;
            if let Ok(sub) = fs::read_dir(&base) {
                for se in sub.flatten() {
                    let sn = se.file_name();
                    if let Some(nr) = sn.to_string_lossy().strip_prefix("node") {
                        if let Ok(nid) = nr.parse::<u32>() {
                            node = Some(nid);
                            break;
                        }
                    }
                }
            }
            topology.push(json!({ "cpu": cpu_id, "core": core, "socket": socket, "node": node }));
        }
    }
    topology.sort_by_key(|v| v.get("cpu").and_then(|c| c.as_u64()).unwrap_or(0));

    let os_name = fs::read_to_string("/etc/os-release")
        .ok()
        .and_then(|txt| {
            txt.lines().find_map(|l| {
                l.strip_prefix("PRETTY_NAME=")
                    .map(|v| v.trim().trim_matches('"').to_string())
            })
        })
        .unwrap_or_else(|| std::env::consts::OS.to_string());

    let kernel = fs::read_to_string("/proc/sys/kernel/osrelease")
        .map(|s| s.trim().to_string())
        .unwrap_or_default();

    json!({
        "os": os_name,
        "kernel": kernel,
        "architecture": fields.get("Architecture").cloned().unwrap_or_else(|| std::env::consts::ARCH.to_string()),
        "cpu_model": fields.get("Model name").cloned(),
        "sockets": fields.get("Socket(s)").cloned(),
        "cores_per_socket": fields.get("Core(s) per socket").cloned(),
        "threads_per_core": fields.get("Thread(s) per core").cloned(),
        "virtualization": fields.get("Hypervisor vendor").or_else(|| fields.get("Virtualization")).cloned(),
        "cache_l1d": fields.get("L1d cache").cloned(),
        "cache_l1i": fields.get("L1i cache").cloned(),
        "cache_l2": fields.get("L2 cache").cloned(),
        "cache_l3": fields.get("L3 cache").cloned(),
        "driver_version": null,
        "topology": topology,
    })
}

pub struct Collector {
    pub hardware: Value,
    pub hostname: String,
    memory_speeds: Vec<u32>,
    wsl: bool,
    physical_cores: Option<usize>,
    boot_time: f64,
    clock_ticks: f64,
    page_size: f64,
    process_network: LinuxProcessNetwork,
    prev_cpu: Option<CpuTimes>,
    prev_cores: BTreeMap<usize, CpuTimes>,
    prev_swap: Option<(Instant, f64, f64)>,
    prev_processes: HashMap<(u32, u64), (Instant, f64)>,
    process_meta: HashMap<(u32, u64, String), (String, String, String, Option<u64>)>,
    proc_status_tick: u64,
    kthread_users: HashMap<(u32, u64, String), String>,
    uid_cache: HashMap<u32, String>,
    prev_disk: HashMap<String, DiskCounter>,
    disk_time: Option<Instant>,
    prev_net: HashMap<String, NetCounter>,
    net_time: Option<Instant>,
    power_domains: Vec<(PathBuf, u64)>,
    power_prev: Option<(Instant, Vec<u64>)>,
    nvml: Option<NvmlClient>,
    jetson_gpu: Option<PathBuf>,
    jetson_temp: Option<PathBuf>,
    gpu_status: String,
    demo_gpus: usize,
    #[cfg(windows)]
    win_sys: sysinfo::System,
    #[cfg(windows)]
    win_disks: sysinfo::Disks,
    #[cfg(windows)]
    win_networks: sysinfo::Networks,
    #[cfg(windows)]
    win_users: sysinfo::Users,
    #[cfg(windows)]
    win_net_time: Option<Instant>,
    #[cfg(windows)]
    win_process_network: WindowsProcessNetwork,
    #[cfg(windows)]
    win_counters: WindowsCounters,
}

impl Collector {
    pub fn new(demo_gpus: usize) -> Self {
        let mut hardware = read_hardware();
        let memory_speeds = linux_memory::memory_speeds();
        let kernel = hardware
            .get("kernel")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_lowercase();
        let wsl = kernel.contains("microsoft") || kernel.contains("wsl");
        let hostname = read_hostname();

        let physical_cores: Option<usize> = {
            let mut pairs = HashSet::new();
            if let Some(topo) = hardware.get("topology").and_then(|v| v.as_array()) {
                for row in topo {
                    if let (Some(s), Some(c)) = (row.get("socket").and_then(|v| v.as_u64()), row.get("core").and_then(|v| v.as_u64())) {
                        pairs.insert((s, c));
                    }
                }
            }
            #[cfg(windows)]
            { None }
            #[cfg(not(windows))]
            { if pairs.is_empty() { None } else { Some(pairs.len()) } }
        };

        #[cfg(windows)]
        let mut win_sys = {
            let mut s = sysinfo::System::new_all();
            s.refresh_cpu_all();
            s.refresh_memory();
            s
        };
        #[cfg(windows)]
        {
            if let Some(obj) = hardware.as_object_mut() {
                obj.insert("os".into(), json!(sysinfo::System::long_os_version().unwrap_or_else(|| "Windows".into())));
                obj.insert("kernel".into(), json!(sysinfo::System::kernel_version().unwrap_or_default()));
                obj.insert("arch".into(), json!(std::env::consts::ARCH));
                if let Some(cpu0) = win_sys.cpus().first() {
                    obj.insert("cpu_model".into(), json!(cpu0.brand().trim()));
                }
                obj.insert("logical_cores".into(), json!(win_sys.cpus().len()));
                if let Some(pc) = win_sys.physical_core_count() {
                    obj.insert("physical_cores".into(), json!(pc));
                }
            }
        }
        #[cfg(windows)]
        let physical_cores = win_sys.physical_core_count();
        #[cfg(windows)]
        let uptime = sysinfo::System::uptime() as f64;
        #[cfg(not(windows))]
        let uptime = fs::read_to_string("/proc/uptime")
            .ok()
            .and_then(|s| s.split_whitespace().next().and_then(|v| v.parse::<f64>().ok()))
            .unwrap_or(0.0);
        let boot_time = now_unix() - uptime;

        #[cfg(unix)]
        let (clock_ticks, page_size) = unsafe {
            (
                libc::sysconf(libc::_SC_CLK_TCK).max(1) as f64,
                libc::sysconf(libc::_SC_PAGESIZE).max(4096) as f64,
            )
        };
        #[cfg(not(unix))]
        let (clock_ticks, page_size) = (100.0, 4096.0);

        let mut power_domains = Vec::new();
        if let Ok(rd) = fs::read_dir("/sys/class/powercap") {
            for entry in rd.flatten() {
                let p = entry.path();
                if let Ok(name) = fs::read_to_string(p.join("name")) {
                    if name.trim().starts_with("package-") {
                        if let Ok(max_s) = fs::read_to_string(p.join("max_energy_range_uj")) {
                            if let Ok(max_v) = max_s.trim().parse::<u64>() {
                                power_domains.push((p.join("energy_uj"), max_v));
                            }
                        }
                    }
                }
            }
        }

        let mut nvml = None;
        let mut jetson_gpu = None;
        let mut jetson_temp = None;
        let mut gpu_status = String::new();

        if demo_gpus == 0 {
            if let Ok(rd) = fs::read_dir("/sys/class/devfreq") {
                for entry in rd.flatten() {
                    if entry.file_name().to_string_lossy().ends_with(".ga10b") {
                        jetson_gpu = Some(entry.path());
                        break;
                    }
                }
            }
            if jetson_gpu.is_some() {
                if let Ok(rd) = fs::read_dir("/sys/class/thermal") {
                    for entry in rd.flatten() {
                        if entry.file_name().to_string_lossy().starts_with("thermal_zone") {
                            if let Ok(t) = fs::read_to_string(entry.path().join("type")) {
                                if t.trim() == "GPU-therm" {
                                    jetson_temp = Some(entry.path().join("temp"));
                                    break;
                                }
                            }
                        }
                    }
                }
            } else {
                match NvmlClient::load() {
                    Ok(client) => {
                        if let Some(drv) = client.driver_version() {
                            if let Some(obj) = hardware.as_object_mut() {
                                obj.insert("driver_version".into(), json!(drv));
                            }
                        }
                        nvml = Some(client);
                    }
                    Err(e) => {
                        gpu_status = format!("無法讀取 NVIDIA GPU：{e}");
                    }
                }
            }
        }

        Self {
            hardware,
            hostname,
            memory_speeds,
            wsl,
            physical_cores,
            boot_time,
            clock_ticks,
            page_size,
            process_network: LinuxProcessNetwork::new(),
            prev_cpu: None,
            prev_cores: BTreeMap::new(),
            prev_swap: None,
            prev_processes: HashMap::new(),
            process_meta: HashMap::new(),
            proc_status_tick: 0,
            kthread_users: HashMap::new(),
            uid_cache: HashMap::new(),
            prev_disk: HashMap::new(),
            disk_time: None,
            prev_net: HashMap::new(),
            net_time: None,
            power_domains,
            power_prev: None,
            nvml,
            jetson_gpu,
            jetson_temp,
            gpu_status,
            demo_gpus,
            #[cfg(windows)]
            win_sys,
            #[cfg(windows)]
            win_disks: sysinfo::Disks::new_with_refreshed_list(),
            #[cfg(windows)]
            win_networks: sysinfo::Networks::new_with_refreshed_list(),
            #[cfg(windows)]
            win_users: sysinfo::Users::new_with_refreshed_list(),
            #[cfg(windows)]
            win_net_time: Some(Instant::now()),
            #[cfg(windows)]
            win_process_network: WindowsProcessNetwork::new(),
            #[cfg(windows)]
            win_counters: WindowsCounters::new(),
        }
    }

    pub fn close(&mut self) {
        self.process_network.close();
        self.nvml = None;
    }

    fn read_cpu_times() -> Option<(CpuTimes, BTreeMap<usize, CpuTimes>)> {
        let text = fs::read_to_string("/proc/stat").ok()?;
        let mut total = None;
        let mut cores = BTreeMap::new();
        for line in text.lines() {
            if !line.starts_with("cpu") {
                continue;
            }
            let mut parts = line.split_whitespace();
            let Some(name) = parts.next() else { continue };
            let mut vals = [0u64; 10];
            for (i, tok) in parts.take(10).enumerate() {
                vals[i] = tok.parse().unwrap_or(0);
            }
            let ct = CpuTimes {
                user: vals[0], nice: vals[1], system: vals[2], idle: vals[3],
                iowait: vals[4], irq: vals[5], softirq: vals[6], steal: vals[7],
                guest: vals[8], guest_nice: vals[9],
            };
            if name == "cpu" {
                total = Some(ct);
            } else if let Some(rest) = name.strip_prefix("cpu") {
                if let Ok(id) = rest.parse::<usize>() {
                    cores.insert(id, ct);
                }
            }
        }
        total.map(|t| (t, cores))
    }

    fn cpu_frequency_mhz() -> Option<f64> {
        // Average scaling_cur_freq across online CPUs, fallback to /proc/cpuinfo
        let mut sum = 0.0;
        let mut cnt = 0usize;
        if let Ok(rd) = fs::read_dir("/sys/devices/system/cpu") {
            for entry in rd.flatten() {
                let name = entry.file_name();
                let s = name.to_string_lossy();
                if s.starts_with("cpu") && s[3..].chars().all(|c| c.is_ascii_digit()) {
                    if let Ok(txt) = fs::read_to_string(entry.path().join("cpufreq/scaling_cur_freq")) {
                        if let Ok(khz) = txt.trim().parse::<f64>() {
                            if khz > 0.0 {
                                sum += khz / 1000.0;
                                cnt += 1;
                            }
                        }
                    }
                }
            }
        }
        if cnt > 0 {
            return Some(sum / cnt as f64);
        }
        if let Ok(txt) = fs::read_to_string("/proc/cpuinfo") {
            for line in txt.lines() {
                if let Some(rest) = line.strip_prefix("cpu MHz") {
                    if let Some(v) = rest.split(':').nth(1).and_then(|s| s.trim().parse::<f64>().ok()) {
                        if v > 0.0 {
                            sum += v;
                            cnt += 1;
                        }
                    }
                }
            }
        }
        if cnt > 0 { Some(sum / cnt as f64) } else { None }
    }

    fn cpu_temperature() -> Option<f64> {
        let mut readings = Vec::new();
        let mut seen = HashSet::new();
        if let Ok(rd) = fs::read_dir("/sys/class/hwmon") {
            for entry in rd.flatten() {
                let dir = entry.path();
                let name = fs::read_to_string(dir.join("name"))
                    .or_else(|_| fs::read_to_string(dir.join("device/name")))
                    .unwrap_or_default()
                    .trim()
                    .to_lowercase();
                if !CPU_SENSORS.contains(&name.as_str()) {
                    continue;
                }
                let canon = fs::canonicalize(&dir).unwrap_or(dir);
                if !seen.insert(canon.clone()) {
                    continue;
                }
                let mut sensors = Vec::new();
                let mut packages = Vec::new();
                if let Ok(sub) = fs::read_dir(&canon) {
                    for se in sub.flatten() {
                        let fn_str = se.file_name().to_string_lossy().into_owned();
                        if fn_str.starts_with("temp") && fn_str.ends_with("_input") {
                            let p = se.path();
                            let label_path = canon.join(fn_str.replace("_input", "_label"));
                            let label = fs::read_to_string(&label_path).unwrap_or_default().trim().to_string();
                            if label == "Tctl" || label == "Tdie" || label.starts_with("Package") {
                                packages.push(p.clone());
                            }
                            sensors.push(p);
                        }
                    }
                }
                let candidates = if !packages.is_empty() { &packages } else { &sensors };
                for p in candidates {
                    if let Ok(txt) = fs::read_to_string(p) {
                        if let Ok(mc) = txt.trim().parse::<f64>() {
                            readings.push(mc / 1000.0);
                        }
                    }
                }
            }
        }
        if readings.is_empty() {
            if let Ok(rd) = fs::read_dir("/sys/class/thermal") {
                for entry in rd.flatten() {
                    if entry.file_name().to_string_lossy().starts_with("thermal_zone") {
                        let t = fs::read_to_string(entry.path().join("type")).unwrap_or_default().trim().to_lowercase();
                        if CPU_SENSORS.contains(&t.as_str()) {
                            if let Ok(val) = fs::read_to_string(entry.path().join("temp")) {
                                if let Ok(mc) = val.trim().parse::<f64>() {
                                    readings.push(mc / 1000.0);
                                }
                            }
                        }
                    }
                }
            }
        }
        readings.into_iter().reduce(f64::max)
    }

    fn cpu_power(&mut self) -> (Option<f64>, String) {
        if self.power_domains.is_empty() {
            return (None, "系統未提供 CPU 功耗感測器".into());
        }
        let now = Instant::now();
        let mut energies = Vec::with_capacity(self.power_domains.len());
        for (path, _) in &self.power_domains {
            match fs::read_to_string(path) {
                Ok(s) => match s.trim().parse::<u64>() {
                    Ok(v) => energies.push(v),
                    Err(_) => {
                        self.power_prev = None;
                        return (None, "CPU 功耗感測器讀取失敗".into());
                    }
                },
                Err(e) => {
                    self.power_prev = None;
                    if e.kind() == std::io::ErrorKind::PermissionDenied {
                        return (None, "無權讀取 CPU 功耗".into());
                    }
                    return (None, "CPU 功耗感測器讀取失敗".into());
                }
            }
        }
        let prev = self.power_prev.replace((now, energies.clone()));
        let Some((prev_t, prev_e)) = prev else {
            return (None, "等待下一次取樣".into());
        };
        let dt = now.duration_since(prev_t).as_secs_f64();
        if dt <= 0.0 {
            return (None, "等待下一次取樣".into());
        }
        let mut total_uj: f64 = 0.0;
        for ((&cur, &old), &(_, max_uj)) in energies.iter().zip(prev_e.iter()).zip(self.power_domains.iter()) {
            let delta = if cur >= old {
                (cur - old) as f64
            } else {
                (max_uj.saturating_sub(old).saturating_add(cur)) as f64
            };
            total_uj += delta;
        }
        (Some(total_uj / 1_000_000.0 / dt), String::new())
    }
}

#[cfg(unix)]
fn read_proc_file_at(dir_fd: libc::c_int, name: &CStr, read_all: bool) -> Option<Vec<u8>> {
    let fd = unsafe {
        libc::openat(
            dir_fd,
            name.as_ptr(),
            libc::O_RDONLY | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return None;
    }
    let mut buf = vec![0u8; 8192];
    let n = unsafe { libc::read(fd, buf.as_mut_ptr() as *mut libc::c_void, buf.len()) };
    if n < 0 {
        unsafe { libc::close(fd) };
        return None;
    }
    let mut out = buf[..n as usize].to_vec();
    if read_all && n as usize == buf.len() {
        loop {
            let m = unsafe { libc::read(fd, buf.as_mut_ptr() as *mut libc::c_void, buf.len()) };
            if m <= 0 {
                break;
            }
            out.extend_from_slice(&buf[..m as usize]);
        }
    }
    unsafe { libc::close(fd) };
    Some(out)
}

fn find_status_u64(status: &[u8], prefix: &[u8]) -> Option<u64> {
    let pos = status.windows(prefix.len()).position(|w| w == prefix)?;
    let rest = &status[pos + prefix.len()..];
    let end = rest.iter().position(|&b| b == b'\n').unwrap_or(rest.len());
    let line = std::str::from_utf8(&rest[..end]).ok()?;
    line.split_whitespace().next()?.parse::<u64>().ok()
}

impl Collector {
    #[cfg(windows)]
    fn sample_cpu(&mut self) -> Value {
        self.win_sys.refresh_cpu_all();
        let cpus = self.win_sys.cpus();
        let logical = cpus.len().max(1);
        let core_ids: Vec<usize> = (0..cpus.len()).collect();
        let per_core: Vec<Value> = cpus.iter().map(|c| json!((c.cpu_usage() as f64 * 10.0).round() / 10.0)).collect();
        let per_core_times: Vec<Value> = cpus.iter().map(|c| json!({
            "user": (c.cpu_usage() as f64 * 10.0).round() / 10.0,
            "system": 0.0, "idle": (100.0 - c.cpu_usage() as f64).max(0.0),
        })).collect();
        let avg = (self.win_sys.global_cpu_usage() as f64 * 10.0).round() / 10.0;
        let freq = cpus.iter().map(|c| c.frequency()).filter(|&f| f > 0).max().map(|f| f as f64);
        json!({
            "percent": avg,
            "per_core": per_core,
            "core_ids": core_ids,
            "times": { "user": avg, "system": 0.0, "iowait": 0.0, "idle": (100.0 - avg).max(0.0) },
            "per_core_times": per_core_times,
            "logical": logical,
            "physical": self.physical_cores,
            "frequency_mhz": freq,
            "load": Value::Null,
            "temperature": windows_counters::hwinfo_cpu_temperature(),
            "power_watts": self.win_counters.last().cpu_power_watts,
            "power_status": if self.win_counters.last().cpu_power_watts.is_some() { "" } else { "Windows 未提供 CPU 功耗感測器" },
        })
    }

    #[cfg(not(windows))]
    fn sample_cpu(&mut self) -> Value {
        let (total, cores) = Self::read_cpu_times().unwrap_or_default();
        let core_ids: Vec<usize> = cores.keys().copied().collect();
        let (percent, times) = cpu_usage(total, self.prev_cpu);
        let mut per_core = Vec::with_capacity(core_ids.len());
        let mut per_core_times = Vec::with_capacity(core_ids.len());
        for &cid in &core_ids {
            let (p, b) = cpu_usage(cores[&cid], self.prev_cores.get(&cid).copied());
            per_core.push(json!(p));
            per_core_times.push(b);
        }
        self.prev_cpu = Some(total);
        self.prev_cores = cores;

        let load = fs::read_to_string("/proc/loadavg").ok().and_then(|s| {
            let nums: Vec<f64> = s.split_whitespace().take(3).filter_map(|t| t.parse().ok()).collect();
            if nums.len() == 3 { Some(nums) } else { None }
        });
        let frequency = Self::cpu_frequency_mhz();
        let temperature = Self::cpu_temperature();
        let (power, power_status) = self.cpu_power();

        json!({
            "percent": percent,
            "per_core": per_core,
            "core_ids": core_ids,
            "times": times,
            "per_core_times": per_core_times,
            "logical": core_ids.len().max(1),
            "physical": self.physical_cores,
            "frequency_mhz": frequency,
            "load": load,
            "temperature": temperature,
            "power_watts": power,
            "power_status": power_status,
        })
    }

    #[cfg(windows)]
    fn sample_memory(&mut self) -> Value {
        self.win_sys.refresh_memory();
        let total = self.win_sys.total_memory();
        let used = self.win_sys.used_memory();
        let available = self.win_sys.available_memory();
        let free = self.win_sys.free_memory();
        let percent = if total > 0 { Some(((used as f64 / total as f64) * 100.0).clamp(0.0, 100.0)) } else { Some(0.0) };
        let swap_total = self.win_sys.total_swap();
        let swap_used = self.win_sys.used_swap();
        let swap_free = self.win_sys.free_swap();
        let swap_percent = if swap_total > 0 { (swap_used as f64 / swap_total as f64) * 100.0 } else { 0.0 };
        json!({
            "total": total,
            "available": available,
            "used": used,
            "free": free,
            "cached": Value::Null,
            "buffers": Value::Null,
            "shared": Value::Null,
            "percent": percent,
            "speeds_mts": self.memory_speeds,
            "swap": {
                "total": swap_total,
                "used": swap_used,
                "free": swap_free,
                "percent": swap_percent,
                "in_rate": self.win_counters.last().page_in_bps,
                "out_rate": self.win_counters.last().page_out_bps,
            },
        })
    }

    #[cfg(not(windows))]
    fn sample_memory(&mut self) -> Value {
        let mut kv: HashMap<String, u64> = HashMap::new();
        if let Ok(txt) = fs::read_to_string("/proc/meminfo") {
            for line in txt.lines() {
                if let Some((k, v)) = line.split_once(':') {
                    if let Some(num_s) = v.split_whitespace().next() {
                        if let Ok(kb) = num_s.parse::<u64>() {
                            kv.insert(k.to_string(), kb.saturating_mul(1024));
                        }
                    }
                }
            }
        }
        let total = kv.get("MemTotal").copied().unwrap_or(0);
        let free = kv.get("MemFree").copied().unwrap_or(0);
        let buffers = kv.get("Buffers").copied().unwrap_or(0);
        let cached = kv.get("Cached").copied().unwrap_or(0)
            + kv.get("SReclaimable").copied().unwrap_or(0);
        let shared = kv.get("Shmem").copied().unwrap_or(0);
        let available = kv.get("MemAvailable").copied().unwrap_or(free + buffers + cached);
        let used = total.saturating_sub(available);
        let percent = if total > 0 {
            Some(((used as f64) / (total as f64) * 100.0).clamp(0.0, 100.0))
        } else {
            Some(0.0)
        };

        let swap_total = kv.get("SwapTotal").copied().unwrap_or(0);
        let swap_free = kv.get("SwapFree").copied().unwrap_or(0);
        let swap_used = swap_total.saturating_sub(swap_free);
        let swap_percent = if swap_total > 0 {
            (swap_used as f64) / (swap_total as f64) * 100.0
        } else {
            0.0
        };

        let mut pswpin = 0.0_f64;
        let mut pswpout = 0.0_f64;
        if let Ok(vm) = fs::read_to_string("/proc/vmstat") {
            for line in vm.lines() {
                if let Some(rest) = line.strip_prefix("pswpin ") {
                    pswpin = rest.trim().parse::<f64>().unwrap_or(0.0) * self.page_size;
                } else if let Some(rest) = line.strip_prefix("pswpout ") {
                    pswpout = rest.trim().parse::<f64>().unwrap_or(0.0) * self.page_size;
                }
            }
        }
        let now = Instant::now();
        let (in_rate, out_rate) = if let Some((pt, pin, pout)) = self.prev_swap {
            let dt = now.duration_since(pt).as_secs_f64();
            if dt > 0.0 {
                (
                    if pswpin >= pin { Some((pswpin - pin) / dt) } else { None },
                    if pswpout >= pout { Some((pswpout - pout) / dt) } else { None },
                )
            } else {
                (None, None)
            }
        } else {
            (None, None)
        };
        self.prev_swap = Some((now, pswpin, pswpout));

        json!({
            "total": total,
            "available": available,
            "used": used,
            "free": free,
            "cached": cached,
            "buffers": buffers,
            "shared": shared,
            "percent": percent,
            "speeds_mts": self.memory_speeds,
            "swap": {
                "total": swap_total,
                "used": swap_used,
                "free": swap_free,
                "percent": swap_percent,
                "in_rate": in_rate,
                "out_rate": out_rate,
            },
        })
    }

    fn lookup_uid(&mut self, uid: u32) -> String {
        if let Some(name) = self.uid_cache.get(&uid) {
            return name.clone();
        }
        #[cfg(unix)]
        let name = unsafe {
            let pw = libc::getpwuid(uid);
            if !pw.is_null() && !(*pw).pw_name.is_null() {
                CStr::from_ptr((*pw).pw_name).to_string_lossy().into_owned()
            } else {
                uid.to_string()
            }
        };
        #[cfg(not(unix))]
        let name = uid.to_string();
        self.uid_cache.insert(uid, name.clone());
        name
    }

    #[cfg(windows)]
    fn sample_processes(&mut self) -> Vec<Value> {
        self.win_sys.refresh_processes_specifics(
            sysinfo::ProcessesToUpdate::All,
            true,
            sysinfo::ProcessRefreshKind::nothing()
                .with_cpu()
                .with_memory()
                .with_cmd(sysinfo::UpdateKind::OnlyIfNotSet)
                .with_exe(sysinfo::UpdateKind::OnlyIfNotSet)
                .with_user(sysinfo::UpdateKind::OnlyIfNotSet),
        );
        let mut rows = Vec::new();
        for (pid, proc_) in self.win_sys.processes() {
            let pid_u = pid.as_u32();
            let name = proc_.name().to_string_lossy().into_owned();
            let user = proc_.user_id()
                .and_then(|uid| self.win_users.get_user_by_id(uid))
                .map(|u| u.name().to_string())
                .unwrap_or_default();
            let status = match proc_.status() {
                sysinfo::ProcessStatus::Run => "running",
                sysinfo::ProcessStatus::Sleep | sysinfo::ProcessStatus::Idle => "sleeping",
                sysinfo::ProcessStatus::Stop => "stopped",
                sysinfo::ProcessStatus::Zombie => "zombie",
                _ => "sleeping",
            };
            let cmd = proc_.cmd().iter().map(|s| s.to_string_lossy()).collect::<Vec<_>>().join(" ");
            let command = if cmd.is_empty() {
                proc_.exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|| name.clone())
            } else {
                cmd
            };
            rows.push(json!({
                "pid": pid_u,
                "name": name,
                "user": user,
                "status": status,
                "cpu": (proc_.cpu_usage() as f64 * 10.0).round() / 10.0,
                "memory": proc_.memory(),
                "swap": proc_.virtual_memory(),
                "threads": Value::Null,
                "command": command,
                "create_time": proc_.start_time() as f64,
                "ppid": proc_.parent().map(|p| p.as_u32() as i64),
            }));
        }
        rows.sort_by(|a, b| {
            let ca = a["cpu"].as_f64().unwrap_or(0.0);
            let cb = b["cpu"].as_f64().unwrap_or(0.0);
            let ma = a["memory"].as_u64().unwrap_or(0);
            let mb = b["memory"].as_u64().unwrap_or(0);
            cb.partial_cmp(&ca).unwrap_or(std::cmp::Ordering::Equal).then_with(|| mb.cmp(&ma))
        });
        rows
    }

    #[cfg(not(windows))]
    fn sample_processes(&mut self) -> Vec<Value> {
        self.proc_status_tick = self.proc_status_tick.wrapping_add(1);
        let refresh_status_full = self.proc_status_tick % 10 == 1;
        let mut rows = Vec::new();
        let mut next_prev = HashMap::with_capacity(self.prev_processes.len());
        let mut next_meta = HashMap::with_capacity(self.process_meta.len());
        let mut next_kthreads = HashMap::with_capacity(self.kthread_users.len());
        let stat_c = CString::new("stat").unwrap();
        let status_c = CString::new("status").unwrap();
        let cmdline_c = CString::new("cmdline").unwrap();

        let Ok(entries) = fs::read_dir("/proc") else {
            return rows;
        };
        for entry in entries.flatten() {
            let fname = entry.file_name();
            let Some(name_str) = fname.to_str() else { continue };
            if !name_str.bytes().all(|b| b.is_ascii_digit()) {
                continue;
            }
            let Ok(pid) = name_str.parse::<u32>() else { continue };
            let proc_path = format!("/proc/{pid}");
            let Ok(c_path) = CString::new(proc_path) else { continue };

            #[cfg(unix)]
            let dir_fd = unsafe {
                libc::open(
                    c_path.as_ptr(),
                    libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC,
                )
            };
            #[cfg(not(unix))]
            let dir_fd = -1;

            if dir_fd < 0 {
                let err = std::io::Error::last_os_error();
                if err.kind() == std::io::ErrorKind::PermissionDenied {
                    rows.push(json!({
                        "pid": pid, "name": "", "user": "", "status": "",
                        "cpu": null, "memory": null, "swap": null, "threads": null,
                        "command": "", "create_time": null, "ppid": null,
                    }));
                }
                continue;
            }

            #[cfg(unix)]
            let (stat_opt, status_opt, cmdline_opt, valid_stat, kernel_thread, raw_name, meta_key, cached_meta, cached_kuser, fields_owned) = {
                let stat = read_proc_file_at(dir_fd, &stat_c, false);
                let mut valid = false;
                let mut kthread = false;
                let mut rname = String::new();
                let mut mkey: Option<(u32, u64, String)> = None;
                let mut parsed_fields: Vec<String> = Vec::new();
                if let Some(ref sb) = stat {
                    if let (Some(lp), Some(rp)) = (sb.iter().position(|&b| b == b'('), sb.iter().rposition(|&b| b == b')')) {
                        if rp > lp && rp + 2 <= sb.len() {
                            rname = String::from_utf8_lossy(&sb[lp + 1..rp]).into_owned();
                            let rest = String::from_utf8_lossy(&sb[rp + 2..]);
                            parsed_fields = rest.split_whitespace().map(|s| s.to_string()).collect();
                            if parsed_fields.len() >= 21 {
                                valid = true;
                                let flags = parsed_fields[6].parse::<u64>().unwrap_or(0);
                                kthread = (flags & 0x0020_0000) != 0 && parsed_fields[20] == "0";
                                if let Ok(st) = parsed_fields[19].parse::<u64>() {
                                    mkey = Some((pid, st, rname.clone()));
                                }
                            }
                        }
                    }
                }
                let ckuser = if kthread {
                    mkey.as_ref().and_then(|k| self.kthread_users.get(k).cloned())
                } else {
                    None
                };
                let cmeta = if !kthread {
                    mkey.as_ref().and_then(|k| self.process_meta.get(k).cloned())
                } else {
                    None
                };
                let status = if ckuser.is_some() || (cmeta.is_some() && !refresh_status_full) {
                    None
                } else {
                    read_proc_file_at(dir_fd, &status_c, false)
                };
                let cmdline = if kthread || cmeta.is_some() {
                    None
                } else {
                    read_proc_file_at(dir_fd, &cmdline_c, true)
                };
                unsafe { libc::close(dir_fd) };
                (stat, status, cmdline, valid, kthread, rname, mkey, cmeta, ckuser, parsed_fields)
            };

            if stat_opt.as_deref() == Some(&[]) && status_opt.is_none() {
                continue;
            }

            let stamp = Instant::now();
            let mut p_name = raw_name;
            let mut p_status = String::new();
            let mut p_threads: Option<i64> = None;
            let mut p_ppid: Option<i64> = None;
            let mut p_ct: Option<f64> = None;
            let mut p_cpu: Option<f64> = None;
            let mut p_mem: Option<u64> = None;
            let mut p_swap: Option<u64> = None;
            let mut p_user = String::new();
            let mut p_cmd = String::new();

            if valid_stat {
                p_status = process_state_label(fields_owned[0].as_bytes().first().copied().unwrap_or(b'?')).to_string();
                p_ppid = fields_owned[1].parse().ok();
                p_threads = fields_owned[17].parse().ok();
                if let Ok(start_ticks) = fields_owned[19].parse::<u64>() {
                    p_ct = Some(self.boot_time + (start_ticks as f64) / self.clock_ticks);
                    let utime = fields_owned[11].parse::<f64>().unwrap_or(0.0);
                    let stime = fields_owned[12].parse::<f64>().unwrap_or(0.0);
                    let cpu_time = (utime + stime) / self.clock_ticks;
                    let ident = (pid, start_ticks);
                    if let Some(&(pt, prev_cpu_t)) = self.prev_processes.get(&ident) {
                        let dt = stamp.duration_since(pt).as_secs_f64();
                        if dt > 0.0 {
                            p_cpu = Some(((cpu_time - prev_cpu_t) / dt * 100.0).max(0.0));
                        }
                    }
                    next_prev.insert(ident, (stamp, cpu_time));
                }
            }

            if let Some(ku) = cached_kuser {
                p_mem = Some(0);
                p_user = ku.clone();
                if let Some(ref mk) = meta_key {
                    next_kthreads.insert(mk.clone(), ku);
                }
            } else if let Some(ref st_bytes) = status_opt {
                p_mem = Some(0);
                if let Some(uid) = find_status_u64(st_bytes, b"\nUid:") {
                    p_user = self.lookup_uid(uid as u32);
                }
                if kernel_thread {
                    if let Some(ref mk) = meta_key {
                        next_kthreads.insert(mk.clone(), p_user.clone());
                    }
                } else {
                    if let Some(rss_kb) = find_status_u64(st_bytes, b"\nVmRSS:") {
                        p_mem = Some(rss_kb.saturating_mul(1024));
                    }
                    if let Some(swap_kb) = find_status_u64(st_bytes, b"\nVmSwap:") {
                        p_swap = Some(swap_kb.saturating_mul(1024));
                    }
                }
            } else if valid_stat && !kernel_thread {
                // Fast path: RSS directly from /proc/<pid>/stat field[21] (pages) without opening /proc/<pid>/status
                if let Some(rss_pages) = fields_owned.get(21).and_then(|s| s.parse::<u64>().ok()) {
                    p_mem = Some(rss_pages.saturating_mul(self.page_size as u64));
                }
            }

            if let Some((cm_cmd, cm_name, cm_user, cm_swap)) = cached_meta {
                p_cmd = cm_cmd.clone();
                p_name = cm_name.clone();
                if p_user.is_empty() {
                    p_user = cm_user.clone();
                }
                if p_swap.is_none() {
                    p_swap = cm_swap;
                }
                if let Some(mk) = meta_key {
                    next_meta.insert(mk, (cm_cmd, cm_name, p_user.clone(), p_swap));
                }
            } else if let Some(ref cb) = cmdline_opt {
                if !cb.is_empty() {
                    let s = String::from_utf8_lossy(cb);
                    let sep = if s.ends_with('\0') { '\0' } else { ' ' };
                    let trimmed = s.strip_suffix(sep).unwrap_or(&s);
                    p_cmd = trimmed.replace(sep, " ");
                    if p_name.len() >= 15 {
                        let delim = if trimmed.contains(sep) { sep } else { ' ' };
                        let first = trimmed.split(delim).next().unwrap_or("");
                        if let Some(base) = Path::new(first).file_name().and_then(|n| n.to_str()) {
                            if base.starts_with(&p_name) {
                                p_name = base.to_string();
                            }
                        }
                    }
                }
                if let Some(mk) = meta_key {
                    next_meta.insert(mk, (p_cmd.clone(), p_name.clone(), p_user.clone(), p_swap));
                }
            }

            rows.push(json!({
                "pid": pid,
                "name": p_name,
                "user": p_user,
                "status": p_status,
                "cpu": p_cpu,
                "memory": p_mem,
                "swap": p_swap,
                "threads": p_threads,
                "command": p_cmd,
                "create_time": p_ct,
                "ppid": p_ppid,
            }));
        }

        self.prev_processes = next_prev;
        self.process_meta = next_meta;
        self.kthread_users = next_kthreads;
        rows
    }
}

impl Collector {
    #[cfg(windows)]
    fn sample_disks(&mut self) -> Vec<Value> {
        self.win_disks.refresh(true);
        let mut rows = Vec::new();
        for d in self.win_disks.list() {
            let total = d.total_space();
            if total == 0 { continue; }
            let avail = d.available_space();
            let used = total.saturating_sub(avail);
            let pct = (used as f64 / total as f64) * 100.0;
            rows.push(json!({
                "device": d.name().to_string_lossy().into_owned(),
                "mount": d.mount_point().to_string_lossy().into_owned(),
                "fstype": d.file_system().to_string_lossy().into_owned(),
                "total": total,
                "used": used,
                "free": avail,
                "percent": (pct * 10.0).round() / 10.0,
            }));
        }
        rows.sort_by(|a, b| a["mount"].as_str().unwrap_or("").cmp(b["mount"].as_str().unwrap_or("")));
        rows
    }

    #[cfg(not(windows))]
    fn sample_disks(&mut self) -> Vec<Value> {
        let mut mounts: Vec<(String, String, String)> = Vec::new();
        let Ok(content) = fs::read_to_string("/proc/mounts") else {
            return Vec::new();
        };
        let mut seen_mounts: HashSet<String> = HashSet::new();
        for line in content.lines() {
            let parts: Vec<&str> = line.split_whitespace().collect();
            if parts.len() < 3 { continue; }
            let device = parts[0];
            let mount = parts[1].replace("\\040", " ").replace("\\011", "\t");
            let fstype = parts[2];
            if PSEUDO_FS.contains(&fstype) { continue; }
            if device.starts_with("/dev/loop") || device.starts_with("/dev/ram") { continue; }
            if fstype == "overlay" && mount != "/" { continue; }
            if mount.starts_with("/snap/") || mount.starts_with("/sys/") || mount.starts_with("/proc/") { continue; }
            if self.wsl && (mount.starts_with("/usr/lib/wsl/") || mount.starts_with("/usr/src/linux-headers-") || mount == "/init" || mount.starts_with("/mnt/wsl")) { continue; }
            if !seen_mounts.insert(mount.clone()) { continue; }
            mounts.push((device.to_string(), mount, fstype.to_string()));
        }

        let mut rows = Vec::new();
        for (device, mount, fstype) in mounts {
            let Ok(cpath) = CString::new(mount.as_str()) else { continue };
            let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
            if unsafe { libc::statvfs(cpath.as_ptr(), &mut st) } != 0 { continue; }
            let frsize = if st.f_frsize > 0 { st.f_frsize as u64 } else { st.f_bsize as u64 };
            let total = (st.f_blocks as u64).saturating_mul(frsize);
            if total == 0 { continue; }
            let free = (st.f_bfree as u64).saturating_mul(frsize);
            let avail = (st.f_bavail as u64).saturating_mul(frsize);
            let used = total.saturating_sub(free);
            let denom = used.saturating_add(avail);
            let percent = if denom > 0 { (used as f64 / denom as f64) * 100.0 } else { 0.0 };
            rows.push(json!({
                "device": device, "mount": mount, "fstype": fstype,
                "total": total, "used": used, "free": avail,
                "percent": (percent * 10.0).round() / 10.0,
            }));
        }
        rows.sort_by(|a, b| {
            let ma = a.get("mount").and_then(|v| v.as_str()).unwrap_or("");
            let mb = b.get("mount").and_then(|v| v.as_str()).unwrap_or("");
            (ma != "/").cmp(&(mb != "/")).then_with(|| ma.cmp(mb))
        });
        rows
    }

    #[cfg(windows)]
    fn sample_disk_io(&mut self) -> Vec<Value> {
        self.win_counters.last().disk_io.clone()
    }

    #[cfg(not(windows))]
    fn sample_disk_io(&mut self) -> Vec<Value> {
        let now = Instant::now();
        let dt = self.disk_time.map(|t| now.duration_since(t).as_secs_f64()).unwrap_or(0.0);
        let mut current: HashMap<String, DiskCounter> = HashMap::new();
        if let Ok(content) = fs::read_to_string("/proc/diskstats") {
            for line in content.lines() {
                let parts: Vec<&str> = line.split_whitespace().collect();
                if parts.len() < 14 { continue; }
                let name = parts[2];
                if name.starts_with("loop") || name.starts_with("ram") || name.starts_with("zram") { continue; }
                if !Path::new("/sys/block").join(name).exists() { continue; }
                current.insert(name.to_string(), DiskCounter {
                    read_count: parts[3].parse().unwrap_or(0),
                    write_count: parts[7].parse().unwrap_or(0),
                    read_bytes: parts[5].parse::<u64>().unwrap_or(0).saturating_mul(512),
                    write_bytes: parts[9].parse::<u64>().unwrap_or(0).saturating_mul(512),
                    busy_time_ms: parts[12].parse().unwrap_or(0),
                });
            }
        }
        let mut rows = Vec::new();
        for (name, cur) in &current {
            let (rb, wb, ri, wi, busy) = if dt > 0.05 {
                if let Some(prev) = self.prev_disk.get(name) {
                    let b = ((cur.busy_time_ms.saturating_sub(prev.busy_time_ms) as f64) / (dt * 1000.0) * 100.0).clamp(0.0, 100.0);
                    (
                        cur.read_bytes.saturating_sub(prev.read_bytes) as f64 / dt,
                        cur.write_bytes.saturating_sub(prev.write_bytes) as f64 / dt,
                        cur.read_count.saturating_sub(prev.read_count) as f64 / dt,
                        cur.write_count.saturating_sub(prev.write_count) as f64 / dt,
                        Some((b * 10.0).round() / 10.0),
                    )
                } else { (0.0, 0.0, 0.0, 0.0, None) }
            } else { (0.0, 0.0, 0.0, 0.0, None) };
            rows.push(json!({
                "name": name, "read_bps": rb, "write_bps": wb,
                "read_iops": ri, "write_iops": wi, "busy_percent": busy,
                "read_bytes": cur.read_bytes, "write_bytes": cur.write_bytes,
            }));
        }
        rows.sort_by(|a, b| {
            let ta = a["read_bps"].as_f64().unwrap_or(0.0) + a["write_bps"].as_f64().unwrap_or(0.0);
            let tb = b["read_bps"].as_f64().unwrap_or(0.0) + b["write_bps"].as_f64().unwrap_or(0.0);
            tb.partial_cmp(&ta).unwrap_or(std::cmp::Ordering::Equal)
        });
        self.prev_disk = current;
        self.disk_time = Some(now);
        rows
    }

    #[cfg(windows)]
    fn sample_network(&mut self) -> Value {
        let now = Instant::now();
        let dt = self.win_net_time.map(|t| now.duration_since(t).as_secs_f64()).unwrap_or(0.0);
        self.win_networks.refresh(true);
        self.win_net_time = Some(now);
        let mut total_recv_bps = 0.0_f64;
        let mut total_send_bps = 0.0_f64;
        let mut interfaces = Vec::new();
        for (name, data) in self.win_networks.list() {
            let (recv_bps, send_bps) = if dt > 0.05 {
                (data.received() as f64 / dt, data.transmitted() as f64 / dt)
            } else {
                (0.0, 0.0)
            };
            if !name.to_lowercase().contains("loopback") {
                total_recv_bps += recv_bps;
                total_send_bps += send_bps;
            }
            let addrs: Vec<String> = data.ip_networks().iter().map(|ip| ip.addr.to_string()).collect();
            let ipv4 = addrs.iter().find(|a| !a.contains(':')).cloned();
            interfaces.push(json!({
                "name": name,
                "is_up": true,
                "speed": Value::Null,
                "address": ipv4.or_else(|| addrs.first().cloned()).unwrap_or_default(),
                "addresses": addrs,
                "recv_bps": recv_bps,
                "send_bps": send_bps,
                "bytes_recv": data.total_received(),
                "bytes_sent": data.total_transmitted(),
            }));
        }
        interfaces.sort_by(|a, b| {
            let ta = a["recv_bps"].as_f64().unwrap_or(0.0) + a["send_bps"].as_f64().unwrap_or(0.0);
            let tb = b["recv_bps"].as_f64().unwrap_or(0.0) + b["send_bps"].as_f64().unwrap_or(0.0);
            tb.partial_cmp(&ta).unwrap_or(std::cmp::Ordering::Equal)
        });
        json!({ "recv_bps": total_recv_bps, "send_bps": total_send_bps, "interfaces": interfaces })
    }

    #[cfg(not(windows))]
    fn sample_network(&mut self) -> Value {
        let now = Instant::now();
        let dt = self.net_time.map(|t| now.duration_since(t).as_secs_f64()).unwrap_or(0.0);
        let mut current: HashMap<String, NetCounter> = HashMap::new();
        if let Ok(content) = fs::read_to_string("/proc/net/dev") {
            for line in content.lines().skip(2) {
                let Some((iface_raw, rest)) = line.split_once(':') else { continue };
                let iface = iface_raw.trim();
                let parts: Vec<&str> = rest.split_whitespace().collect();
                if parts.len() < 10 { continue; }
                current.insert(iface.to_string(), NetCounter {
                    bytes_recv: parts[0].parse().unwrap_or(0),
                    bytes_sent: parts[8].parse().unwrap_or(0),
                });
            }
        }
        let mut addrs_map: HashMap<String, Vec<String>> = HashMap::new();
        unsafe {
            let mut ifap: *mut libc::ifaddrs = std::ptr::null_mut();
            if libc::getifaddrs(&mut ifap) == 0 && !ifap.is_null() {
                let mut cur = ifap;
                while !cur.is_null() {
                    let ifa = &*cur;
                    if !ifa.ifa_name.is_null() && !ifa.ifa_addr.is_null() {
                        let name = CStr::from_ptr(ifa.ifa_name).to_string_lossy().to_string();
                        let fam = (*ifa.ifa_addr).sa_family as i32;
                        if fam == libc::AF_INET {
                            let sin = &*(ifa.ifa_addr as *const libc::sockaddr_in);
                            let ip = std::net::Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr));
                            addrs_map.entry(name).or_default().push(ip.to_string());
                        } else if fam == libc::AF_INET6 {
                            let sin6 = &*(ifa.ifa_addr as *const libc::sockaddr_in6);
                            let ip = std::net::Ipv6Addr::from(sin6.sin6_addr.s6_addr);
                            if !ip.is_loopback() && (ip.segments()[0] & 0xffc0) != 0xfe80 {
                                addrs_map.entry(name).or_default().push(ip.to_string());
                            }
                        }
                    }
                    cur = ifa.ifa_next;
                }
                libc::freeifaddrs(ifap);
            }
        }
        let mut total_recv_bps = 0.0_f64;
        let mut total_send_bps = 0.0_f64;
        let mut interfaces = Vec::new();
        for (name, cur) in &current {
            let (recv_bps, send_bps) = if dt > 0.05 {
                if let Some(prev) = self.prev_net.get(name) {
                    (
                        cur.bytes_recv.saturating_sub(prev.bytes_recv) as f64 / dt,
                        cur.bytes_sent.saturating_sub(prev.bytes_sent) as f64 / dt,
                    )
                } else { (0.0, 0.0) }
            } else { (0.0, 0.0) };
            if name != "lo" {
                total_recv_bps += recv_bps;
                total_send_bps += send_bps;
            }
            let oper = fs::read_to_string(format!("/sys/class/net/{name}/operstate"))
                .map(|s| s.trim().to_string()).unwrap_or_default();
            let is_up = oper == "up" || oper == "unknown" || name == "lo";
            let speed = fs::read_to_string(format!("/sys/class/net/{name}/speed"))
                .ok().and_then(|s| s.trim().parse::<i64>().ok()).filter(|&v| v > 0);
            let addrs = addrs_map.remove(name).unwrap_or_default();
            let ipv4 = addrs.iter().find(|a| !a.contains(':')).cloned();
            interfaces.push(json!({
                "name": name, "is_up": is_up, "speed": speed,
                "address": ipv4.or_else(|| addrs.first().cloned()).unwrap_or_default(),
                "addresses": addrs, "recv_bps": recv_bps, "send_bps": send_bps,
                "bytes_recv": cur.bytes_recv, "bytes_sent": cur.bytes_sent,
            }));
        }
        interfaces.sort_by(|a, b| {
            let ta = a["recv_bps"].as_f64().unwrap_or(0.0) + a["send_bps"].as_f64().unwrap_or(0.0);
            let tb = b["recv_bps"].as_f64().unwrap_or(0.0) + b["send_bps"].as_f64().unwrap_or(0.0);
            tb.partial_cmp(&ta).unwrap_or(std::cmp::Ordering::Equal)
        });
        self.prev_net = current;
        self.net_time = Some(now);
        json!({ "recv_bps": total_recv_bps, "send_bps": total_send_bps, "interfaces": interfaces })
    }

    fn sample_gpus(&mut self, process_map: &HashMap<u32, Value>) -> Value {
        if self.demo_gpus > 0 {
            let devices = gpu_demo::sample_gpus(self.demo_gpus, now_unix());
            return json!({ "status": "OK", "devices": devices });
        }
        if let Some(ref nvml) = self.nvml {
            if let Some(drv) = nvml.driver_version() {
                if let Some(hw) = self.hardware.as_object_mut() {
                    hw.insert("driver_version".into(), json!(drv));
                }
            }
            let count = nvml.device_count().unwrap_or(0);
            let mut devices = Vec::with_capacity(count as usize);
            for idx in 0..count {
                let Some(handle) = nvml.device_handle(idx) else { continue };
                let name = nvml.device_name(handle).unwrap_or_else(|| format!("GPU {idx}"));
                let uuid = nvml.device_uuid(handle);
                let (mem_used, mem_total) = nvml.memory_info(handle).map(|(u, t)| (Some(u), Some(t))).unwrap_or((None, None));
                let mem_pct = match (mem_used, mem_total) {
                    (Some(u), Some(t)) if t > 0 => Some(((u as f64 / t as f64) * 1000.0).round() / 10.0),
                    _ => None,
                };
                let util = nvml.utilization(handle).map(|v| v as f64);
                let temp = nvml.temperature(handle).map(|v| v as f64);
                let clk_g = nvml.clock_graphics(handle).map(|v| v as f64);
                let clk_m = nvml.clock_mem(handle).map(|v| v as f64);
                let power = nvml.power_watts(handle);
                let power_lim = nvml.power_limit_watts(handle);
                let fan = nvml.fan_speed(handle).map(|v| v as f64);

                let now_us = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_micros() as u64)
                    .unwrap_or(0);
                let oldest_us = now_us.saturating_sub(2_000_000);
                let mut util_map: HashMap<u32, (u64, u32)> = HashMap::new();
                for u in nvml.process_utilization(handle, oldest_us) {
                    if u.sm_util <= 100 {
                        util_map
                            .entry(u.pid)
                            .and_modify(|prev| {
                                if u.timestamp >= prev.0 {
                                    *prev = (u.timestamp, u.sm_util);
                                }
                            })
                            .or_insert((u.timestamp, u.sm_util));
                    }
                }
                let mut seen_pids: HashMap<u32, (Option<u64>, &'static str)> = HashMap::new();
                if let Some(list) = nvml.running_processes(handle, true) {
                    for (pid, mem) in list { seen_pids.insert(pid, (mem, "compute")); }
                }
                if let Some(list) = nvml.running_processes(handle, false) {
                    for (pid, mem) in list {
                        seen_pids.entry(pid).and_modify(|e| {
                            if e.0.is_none() { e.0 = mem; }
                            e.1 = "compute+graphics";
                        }).or_insert((mem, "graphics"));
                    }
                }
                let mut gpu_procs = Vec::new();
                for (pid, (vram, kind)) in seen_pids {
                    let pinfo = process_map.get(&pid);
                    let pname = pinfo
                        .and_then(|v| v.get("name")).and_then(|v| v.as_str()).map(|s| s.to_string())
                        .or_else(|| nvml.process_name(pid))
                        .unwrap_or_else(|| format!("pid {pid}"));
                    let puser = pinfo
                        .and_then(|v| v.get("user")).and_then(|v| v.as_str()).unwrap_or("");
                    let pcmd = pinfo
                        .and_then(|v| v.get("command")).and_then(|v| v.as_str()).unwrap_or(&pname);
                    let cpu_pct = pinfo.and_then(|v| v.get("cpu")).and_then(|v| v.as_f64());
                    let host_mem = pinfo.and_then(|v| v.get("memory")).and_then(|v| v.as_u64());
                    let mem_pct = pinfo.and_then(|v| v.get("memory_percent")).and_then(|v| v.as_f64());
                    let create_time = pinfo.and_then(|v| v.get("create_time")).and_then(|v| v.as_f64());
                    #[cfg(windows)]
                    let vram = vram.or_else(|| {
                        let bus = nvml.pci_bus_id(handle);
                        self.win_counters.process_vram(bus.as_deref(), pid)
                    });
                    let sm_util = util_map.get(&pid).map(|&(_, sm)| sm as f64);
                    gpu_procs.push(json!({
                        "pid": pid, "name": pname, "user": puser,
                        "memory": vram,
                        "gpu_utilization": sm_util,
                        "gpu_util": sm_util,
                        "cpu_percent": cpu_pct,
                        "host_memory": host_mem,
                        "memory_percent": mem_pct,
                        "command": pcmd,
                        "create_time": create_time,
                        "type": kind,
                    }));
                }
                gpu_procs.sort_by(|a, b| b["memory"].as_u64().unwrap_or(0).cmp(&a["memory"].as_u64().unwrap_or(0)));

                devices.push(json!({
                    "index": idx, "name": name, "uuid": uuid,
                    "utilization": util, "memory_util": null,
                    "memory_used": mem_used, "memory_total": mem_total, "memory_percent": mem_pct,
                    "temperature": temp, "power": power, "power_limit": power_lim, "fan": fan,
                    "clock_graphics": clk_g, "clock_graphics_max": null,
                    "clock_memory": clk_m, "clock_memory_max": null,
                    "pstate": null, "pcie_tx": null, "pcie_rx": null,
                    "encoder": null, "decoder": null,
                    "processes": gpu_procs, "unified_memory": false,
                }));
            }
            return json!({
                "status": if devices.is_empty() { "No GPU" } else { "OK" },
                "devices": devices,
            });
        }
        if let Some(ref devfreq) = self.jetson_gpu {
            let util = fs::read_to_string(devfreq.join("load")).ok()
                .and_then(|s| s.trim().parse::<f64>().ok()).map(|v| (v / 10.0).clamp(0.0, 100.0));
            let cur_freq = fs::read_to_string(devfreq.join("cur_freq")).ok()
                .and_then(|s| s.trim().parse::<f64>().ok()).map(|hz| hz / 1_000_000.0);
            let max_freq = fs::read_to_string(devfreq.join("max_freq")).ok()
                .and_then(|s| s.trim().parse::<f64>().ok()).map(|hz| hz / 1_000_000.0);
            let temp = self.jetson_temp.as_ref().and_then(|p| fs::read_to_string(p).ok())
                .and_then(|s| s.trim().parse::<f64>().ok()).map(|m| if m > 200.0 { m / 1000.0 } else { m });
            return json!({
                "status": "OK",
                "devices": [json!({
                    "index": 0, "name": "NVIDIA Jetson GPU", "utilization": util,
                    "memory_util": null, "memory_used": null, "memory_total": null, "memory_percent": null,
                    "temperature": temp, "power": null, "power_limit": null, "fan": null,
                    "clock_graphics": cur_freq, "clock_graphics_max": max_freq,
                    "clock_memory": null, "clock_memory_max": null, "pstate": null,
                    "pcie_tx": null, "pcie_rx": null, "encoder": null, "decoder": null,
                    "processes": [], "unified_memory": true,
                })],
            });
        }
        json!({ "status": self.gpu_status, "devices": [] })
    }

    pub fn sample(&mut self) -> Value {
        let now = now_unix();
        #[cfg(windows)]
        self.win_counters.sample();
        let cpu = self.sample_cpu();
        let memory = self.sample_memory();
        let mut processes = self.sample_processes();
        let pids: Vec<u32> = processes.iter()
            .filter_map(|p| p.get("pid").and_then(|v| v.as_u64()).map(|v| v as u32))
            .collect();
        let disks = self.sample_disks();
        let disk_io = self.sample_disk_io();
        let mut network = self.sample_network();
        #[cfg(windows)]
        let (net_by_pid, proc_net_status) = {
            let rx = network.get("recv_bps").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let tx = network.get("send_bps").and_then(|v| v.as_f64()).unwrap_or(0.0);
            self.win_process_network.sample(&pids, rx, tx)
        };
        #[cfg(not(windows))]
        let (net_by_pid, proc_net_status) = self.process_network.sample(&pids);
        let mut proc_map: HashMap<u32, Value> = HashMap::with_capacity(processes.len());
        for p in &mut processes {
            if let Some(pid) = p.get("pid").and_then(|v| v.as_u64()).map(|v| v as u32) {
                if let Some(&(rx, tx)) = net_by_pid.get(&pid) {
                    if let Some(obj) = p.as_object_mut() {
                        obj.insert("net_recv_bps".into(), json!(rx));
                        obj.insert("net_send_bps".into(), json!(tx));
                    }
                }
                proc_map.insert(pid, p.clone());
            }
        }
        if let Some(net_obj) = network.as_object_mut() {
            let mut proc_net_rows: Vec<Value> = net_by_pid.iter().map(|(&pid, &(rx, tx))| {
                let p = proc_map.get(&pid);
                json!({
                    "pid": pid,
                    "name": p.and_then(|v| v.get("name")).and_then(|v| v.as_str()).unwrap_or(""),
                    "user": p.and_then(|v| v.get("user")).and_then(|v| v.as_str()).unwrap_or(""),
                    "recv_bps": rx, "send_bps": tx,
                })
            }).collect();
            proc_net_rows.sort_by(|a, b| {
                let ta = a["recv_bps"].as_f64().unwrap_or(0.0) + a["send_bps"].as_f64().unwrap_or(0.0);
                let tb = b["recv_bps"].as_f64().unwrap_or(0.0) + b["send_bps"].as_f64().unwrap_or(0.0);
                tb.partial_cmp(&ta).unwrap_or(std::cmp::Ordering::Equal)
            });
            net_obj.insert("processes".into(), Value::Array(proc_net_rows));
            net_obj.insert("process_status".into(), json!(proc_net_status));
        }
        let gpu = self.sample_gpus(&proc_map);
        let uptime = (now - self.boot_time).max(0.0);
        json!({
            "timestamp": now, "hostname": self.hostname, "uptime": uptime,
            "hardware": self.hardware, "cpu": cpu, "memory": memory,
            "gpu": gpu, "disks": disks, "disk_io": disk_io,
            "network": network, "processes": processes,
        })
    }
}
