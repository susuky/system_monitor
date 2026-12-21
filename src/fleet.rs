//! Read Vital snapshot streams over the user's existing SSH connections.

use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use crate::settings::FleetHost;

pub const MAX_SNAPSHOT_BYTES: usize = 8 * 1024 * 1024;
pub const DEFAULT_STALE_AFTER: f64 = 20.0;

fn now_unix() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

pub fn ssh_argv(host: &FleetHost) -> Vec<String> {
    let mut executable = "ssh".to_string();
    #[cfg(windows)]
    {
        if let Ok(pf) = std::env::var("ProgramFiles") {
            let git_ssh = std::path::PathBuf::from(pf)
                .join("Git")
                .join("usr")
                .join("bin")
                .join("ssh.exe");
            if git_ssh.is_file() {
                executable = git_ssh.to_string_lossy().to_string();
            }
        }
    }
    vec![
        executable,
        "-T".into(),
        "-o".into(),
        "BatchMode=yes".into(),
        "-o".into(),
        "ConnectTimeout=8".into(),
        "-o".into(),
        "ServerAliveInterval=5".into(),
        "-o".into(),
        "ServerAliveCountMax=2".into(),
        "--".into(),
        host.target.clone(),
        host.command.clone(),
    ]
}

pub fn parse_snapshot(line: &str) -> Result<Value, String> {
    if line.len() > MAX_SNAPSHOT_BYTES {
        return Err("Agent snapshot exceeds 8 MiB".into());
    }
    let snapshot: Value = serde_json::from_str(line).map_err(|e| e.to_string())?;
    let obj = snapshot
        .as_object()
        .ok_or_else(|| "Agent did not return a snapshot object".to_string())?;
    let ts = obj
        .get("timestamp")
        .and_then(|v| if v.is_boolean() { None } else { v.as_f64() })
        .filter(|n| n.is_finite());
    if ts.is_none() {
        return Err("Agent snapshot has no valid timestamp".into());
    }
    if !obj.get("cpu").map_or(false, |v| v.is_object())
        || !obj.get("memory").map_or(false, |v| v.is_object())
    {
        return Err("Agent snapshot has no CPU or memory readings".into());
    }
    if let Some(p) = obj.get("processes") {
        if !p.is_array() {
            return Err("Agent process and GPU readings must be lists".into());
        }
    }
    if let Some(g) = obj.get("gpus") {
        if !g.is_array() {
            return Err("Agent process and GPU readings must be lists".into());
        }
    }
    Ok(snapshot)
}

pub type SampleCallback = Arc<dyn Fn(Value, String) + Send + Sync>;
pub type StatusCallback = Arc<dyn Fn(String, bool, String) + Send + Sync>;

struct HostState {
    status: String,
    error: String,
    last_seen: Option<f64>,
    connection_started: Instant,
    last_sample_mono: Option<Instant>,
    snapshot: Option<Value>,
    child_pid: Option<u32>,
}

pub struct RemoteHost {
    pub host: FleetHost,
    stale_after: f64,
    stop: Arc<AtomicBool>,
    state: Arc<Mutex<HostState>>,
    on_sample: SampleCallback,
    on_status: StatusCallback,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl RemoteHost {
    pub fn new(host: FleetHost, on_sample: SampleCallback, on_status: StatusCallback) -> Arc<Self> {
        Arc::new(Self {
            host,
            stale_after: DEFAULT_STALE_AFTER,
            stop: Arc::new(AtomicBool::new(false)),
            state: Arc::new(Mutex::new(HostState {
                status: "connecting".into(),
                error: String::new(),
                last_seen: None,
                connection_started: Instant::now(),
                last_sample_mono: None,
                snapshot: None,
                child_pid: None,
            })),
            on_sample,
            on_status,
            worker: Mutex::new(None),
        })
    }

    pub fn start(self: &Arc<Self>) {
        let mut guard = self.worker.lock().unwrap();
        if guard.is_some() {
            return;
        }
        let me = Arc::clone(self);
        *guard = thread::Builder::new()
            .name(format!("vital-ssh-{}", self.host.id))
            .spawn(move || me.run())
            .ok();
    }

    pub fn state(&self) -> Value {
        let s = self.state.lock().unwrap();
        json!({
            "id": self.host.id,
            "name": self.host.name,
            "target": self.host.target,
            "command": self.host.command,
            "status": s.status,
            "error": s.error,
            "last_seen": s.last_seen,
            "snapshot": s.snapshot,
        })
    }

    fn set_status(&self, status: &str, error: &str) {
        let changed = {
            let mut s = self.state.lock().unwrap();
            let c = s.status != status;
            s.status = status.to_string();
            s.error = error.to_string();
            c
        };
        if changed && (status == "online" || status == "offline") {
            (self.on_status)(self.host.id.clone(), status == "online", error.to_string());
        }
    }

    fn kill_pid(pid: u32) {
        #[cfg(unix)]
        unsafe {
            libc::kill(pid as libc::pid_t, libc::SIGTERM);
        }
        #[cfg(windows)]
        {
            let _ = Command::new("taskkill").args(["/PID", &pid.to_string(), "/F"]).output();
        }
    }

    pub fn check_stale(&self) {
        let (child_pid, age) = {
            let s = self.state.lock().unwrap();
            let deadline = s.last_sample_mono.unwrap_or(s.connection_started);
            (s.child_pid, deadline.elapsed().as_secs_f64())
        };
        if let Some(pid) = child_pid {
            if age > self.stale_after {
                self.set_status("offline", &format!("No sample received for {} seconds", self.stale_after));
                Self::kill_pid(pid);
            }
        }
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(pid) = self.state.lock().unwrap().child_pid {
            Self::kill_pid(pid);
        }
        if let Some(handle) = self.worker.lock().unwrap().take() {
            let _ = handle.join();
        }
    }

    fn run(self: Arc<Self>) {
        let mut delay = 2.0_f64;
        while !self.stop.load(Ordering::SeqCst) {
            {
                let mut s = self.state.lock().unwrap();
                s.connection_started = Instant::now();
                s.last_sample_mono = None;
            }
            let argv = ssh_argv(&self.host);
            let mut cmd = Command::new(&argv[0]);
            cmd.args(&argv[1..])
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());

            let child_res = cmd.spawn();
            match child_res {
                Ok(mut child) => {
                    self.state.lock().unwrap().child_pid = Some(child.id());
                    let errors = Arc::new(Mutex::new(VecDeque::<String>::with_capacity(8)));
                    let stderr_handle = child.stderr.take().map(|stderr| {
                        let errs = Arc::clone(&errors);
                        thread::spawn(move || {
                            let reader = BufReader::new(stderr);
                            for line in reader.lines().flatten() {
                                let trimmed: String = line.trim().chars().take(500).collect();
                                let mut g = errs.lock().unwrap();
                                if g.len() >= 8 {
                                    g.pop_front();
                                }
                                g.push_back(trimmed);
                            }
                        })
                    });

                    if let Some(stdout) = child.stdout.take() {
                        let mut reader = BufReader::new(stdout);
                        let mut line = String::new();
                        while !self.stop.load(Ordering::SeqCst) {
                            line.clear();
                            match reader.read_line(&mut line) {
                                Ok(0) => break,
                                Ok(_) => {
                                    if line.trim().is_empty() {
                                        continue;
                                    }
                                    match parse_snapshot(&line) {
                                        Ok(snapshot) => {
                                            (self.on_sample)(snapshot.clone(), self.host.id.clone());
                                            {
                                                let mut s = self.state.lock().unwrap();
                                                s.last_seen = Some(now_unix());
                                                s.snapshot = Some(snapshot);
                                                s.last_sample_mono = Some(Instant::now());
                                            }
                                            self.set_status("online", "");
                                            delay = 2.0;
                                        }
                                        Err(e) => {
                                            self.set_status("offline", &e);
                                            break;
                                        }
                                    }
                                }
                                Err(e) => {
                                    if !self.stop.load(Ordering::SeqCst) {
                                        self.set_status("offline", &e.to_string());
                                    }
                                    break;
                                }
                            }
                        }
                    }

                    Self::terminate_child(&mut child);
                    if let Some(h) = stderr_handle {
                        let _ = h.join();
                    }
                    self.state.lock().unwrap().child_pid = None;
                    if !self.stop.load(Ordering::SeqCst) {
                        let err_msg = {
                            let g = errors.lock().unwrap();
                            let joined = g.iter().cloned().collect::<Vec<_>>().join("\n");
                            if joined.is_empty() {
                                "SSH agent stream ended".to_string()
                            } else {
                                joined.chars().rev().take(1200).collect::<String>().chars().rev().collect()
                            }
                        };
                        self.set_status("offline", &err_msg);
                    }
                }
                Err(e) => {
                    if !self.stop.load(Ordering::SeqCst) {
                        self.set_status("offline", &e.to_string());
                    }
                }
            }

            let sleep_until = Instant::now() + Duration::from_secs_f64(delay);
            while !self.stop.load(Ordering::SeqCst) && Instant::now() < sleep_until {
                thread::sleep(Duration::from_millis(100));
            }
            delay = (delay * 2.0).min(30.0);
        }
    }

    fn terminate_child(child: &mut Child) {
        if let Ok(None) = child.try_wait() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

pub struct Fleet {
    on_sample: SampleCallback,
    on_status: StatusCallback,
    hosts: Mutex<HashMap<String, Arc<RemoteHost>>>,
}

impl Fleet {
    pub fn new(on_sample: SampleCallback, on_status: StatusCallback) -> Self {
        Self {
            on_sample,
            on_status,
            hosts: Mutex::new(HashMap::new()),
        }
    }

    pub fn configure(&self, wanted_list: &[FleetHost]) {
        let wanted: HashMap<String, FleetHost> = wanted_list
            .iter()
            .map(|h| (h.id.clone(), h.clone()))
            .collect();
        let removed: Vec<Arc<RemoteHost>> = {
            let mut guard = self.hosts.lock().unwrap();
            let keys: Vec<String> = guard
                .iter()
                .filter(|(id, worker)| wanted.get(*id) != Some(&worker.host))
                .map(|(id, _)| id.clone())
                .collect();
            keys.into_iter().filter_map(|k| guard.remove(&k)).collect()
        };
        for worker in removed {
            worker.stop();
        }
        let mut guard = self.hosts.lock().unwrap();
        for (id, host) in wanted {
            if !guard.contains_key(&id) {
                let worker = RemoteHost::new(
                    host,
                    Arc::clone(&self.on_sample),
                    Arc::clone(&self.on_status),
                );
                worker.start();
                guard.insert(id, worker);
            }
        }
    }

    pub fn states(&self) -> Vec<Value> {
        let guard = self.hosts.lock().unwrap();
        guard.values().map(|w| w.state()).collect()
    }

    pub fn check_stale(&self) {
        let workers: Vec<Arc<RemoteHost>> = self.hosts.lock().unwrap().values().cloned().collect();
        for w in workers {
            w.check_stale();
        }
    }

    pub fn close(&self) {
        let workers: Vec<Arc<RemoteHost>> = {
            let mut guard = self.hosts.lock().unwrap();
            guard.drain().map(|(_, v)| v).collect()
        };
        for w in workers {
            w.stop();
        }
    }
}
