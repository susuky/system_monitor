//! Measure Linux process network traffic via NETLINK_SOCK_DIAG TCP counters with inode owner caching.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::time::Instant;

#[cfg(target_os = "linux")]
use std::os::unix::io::RawFd;

pub struct LinuxProcessNetwork {
    counters: HashMap<(u32, u64), (u64, u64)>,
    inode_owners: HashMap<u32, Option<u32>>,
    stamp: Option<Instant>,
    last_fd_scan: Option<Instant>,
}

impl LinuxProcessNetwork {
    pub fn new() -> Self {
        Self {
            counters: HashMap::new(),
            inode_owners: HashMap::new(),
            stamp: None,
            last_fd_scan: None,
        }
    }

    pub fn scope(&self) -> &'static str {
        "tcp"
    }

    pub fn interfaces(&self) -> Option<Vec<String>> {
        None
    }

    pub fn close(&mut self) {
        self.counters.clear();
        self.inode_owners.clear();
        self.stamp = None;
    }

    #[cfg(not(target_os = "linux"))]
    pub fn sample(&mut self, _pids: &[u32]) -> (HashMap<u32, (f64, f64)>, String) {
        (HashMap::new(), String::new())
    }

    #[cfg(target_os = "linux")]
    pub fn sample(&mut self, pids: &[u32]) -> (HashMap<u32, (f64, f64)>, String) {
        let counters = match tcp_counters() {
            Ok(c) => c,
            Err(_) => {
                self.counters.clear();
                self.stamp = None;
                return (HashMap::new(), "無法讀取程序流量".to_string());
            }
        };
        let now = Instant::now();
        let prev = std::mem::replace(&mut self.counters, counters);
        let prev_stamp = self.stamp.replace(now);
        let Some(stamp) = prev_stamp else {
            return (HashMap::new(), "等待下一次取樣".to_string());
        };
        let elapsed = now.duration_since(stamp).as_secs_f64();
        if elapsed <= 0.0 {
            return (HashMap::new(), String::new());
        }

        let mut active: HashMap<u32, (u64, u64)> = HashMap::new();
        for (&(inode, cookie), &(rx, tx)) in &self.counters {
            let (old_rx, old_tx) = prev.get(&(inode, cookie)).copied().unwrap_or((0, 0));
            let d_rx = rx.saturating_sub(old_rx);
            let d_tx = tx.saturating_sub(old_tx);
            if d_rx > 0 || d_tx > 0 {
                let entry = active.entry(inode).or_insert((0, 0));
                entry.0 = entry.0.saturating_add(d_rx);
                entry.1 = entry.1.saturating_add(d_tx);
            }
        }
        let live_inodes: HashSet<u32> = self.counters.keys().map(|(i, _)| *i).collect();
        self.inode_owners.retain(|inode, _| live_inodes.contains(inode));
        if active.is_empty() {
            return (HashMap::new(), String::new());
        }

        let live_pids: HashSet<u32> = pids.iter().copied().collect();
        let missing: Vec<u32> = active
            .keys()
            .copied()
            .filter(|inode| match self.inode_owners.get(inode) {
                None => true,
                Some(Some(pid)) => !live_pids.contains(pid),
                Some(None) => false,
            })
            .collect();
        let allow_scan = self
            .last_fd_scan
            .map(|t| now.duration_since(t).as_secs_f64() >= 3.0)
            .unwrap_or(true);
        if !missing.is_empty() && allow_scan {
            self.last_fd_scan = Some(now);
            let resolved = resolve_inode_owners(&missing, pids);
            for inode in missing {
                self.inode_owners.insert(inode, resolved.get(&inode).copied().flatten());
            }
        }

        let mut rates: HashMap<u32, (f64, f64)> = HashMap::new();
        for (inode, (rx, tx)) in active {
            if let Some(Some(pid)) = self.inode_owners.get(&inode) {
                let e = rates.entry(*pid).or_insert((0.0, 0.0));
                e.0 += rx as f64 / elapsed;
                e.1 += tx as f64 / elapsed;
            }
        }
        (rates, String::new())
    }
}

#[cfg(target_os = "linux")]
fn is_loopback_or_self(payload: &[u8], width: usize) -> bool {
    const V4_MAPPED: [u8; 12] = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xff, 0xff];
    const V6_LOOP: [u8; 16] = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1];
    if payload.len() < 24 + width {
        return true;
    }
    let mut local = &payload[8..8 + width];
    let mut peer = &payload[24..24 + width];
    if width == 16 {
        if local.starts_with(&V4_MAPPED) {
            local = &local[12..];
        }
        if peer.starts_with(&V4_MAPPED) {
            peer = &peer[12..];
        }
    }
    if local == peer {
        return true;
    }
    if local.len() == 4 && local[0] == 127 {
        return true;
    }
    if local == V6_LOOP {
        return true;
    }
    if peer.len() == 4 && peer[0] == 127 {
        return true;
    }
    peer == V6_LOOP
}

#[cfg(target_os = "linux")]
fn dump_tcp_family(fd: RawFd, family: u8, width: usize, out: &mut HashMap<(u32, u64), (u64, u64)>) -> Result<(), ()> {
    // SOCK_DIAG_BY_FAMILY = 20, NLM_F_REQUEST | NLM_F_DUMP = 0x301
    let states: u32 = 0xFFFF_FFFF & !((1 << 6) | (1 << 10)); // skip TIME_WAIT, LISTEN
    let mut req = [0u8; 72]; // 16 nlmsghdr + 56 inet_diag_req_v2
    req[0..4].copy_from_slice(&(72u32).to_ne_bytes());
    req[4..6].copy_from_slice(&(20u16).to_ne_bytes());
    req[6..8].copy_from_slice(&(0x301u16).to_ne_bytes());
    req[8..12].copy_from_slice(&(family as u32).to_ne_bytes());
    req[12..16].copy_from_slice(&0u32.to_ne_bytes());
    req[16] = family;
    req[17] = libc::IPPROTO_TCP as u8;
    req[18] = 2; // INET_DIAG_INFO
    req[19] = 0;
    req[20..24].copy_from_slice(&states.to_ne_bytes());

    let mut addr: libc::sockaddr_nl = unsafe { std::mem::zeroed() };
    addr.nl_family = libc::AF_NETLINK as u16;
    let sent = unsafe {
        libc::sendto(
            fd,
            req.as_ptr() as *const libc::c_void,
            req.len(),
            0,
            &addr as *const libc::sockaddr_nl as *const libc::sockaddr,
            std::mem::size_of::<libc::sockaddr_nl>() as libc::socklen_t,
        )
    };
    if sent < 0 {
        return Err(());
    }

    let mut buf = vec![0u8; 65536];
    loop {
        let mut sender: libc::sockaddr_nl = unsafe { std::mem::zeroed() };
        let mut sender_len = std::mem::size_of::<libc::sockaddr_nl>() as libc::socklen_t;
        let n = unsafe {
            libc::recvfrom(
                fd,
                buf.as_mut_ptr() as *mut libc::c_void,
                buf.len(),
                0,
                &mut sender as *mut libc::sockaddr_nl as *mut libc::sockaddr,
                &mut sender_len,
            )
        };
        if n <= 0 {
            return Err(());
        }
        if sender.nl_pid != 0 {
            continue;
        }
        let data = &buf[..n as usize];
        let mut offset = 0usize;
        while offset + 16 <= data.len() {
            let length = u32::from_ne_bytes(data[offset..offset + 4].try_into().unwrap()) as usize;
            let kind = u16::from_ne_bytes(data[offset + 4..offset + 6].try_into().unwrap());
            let flags = u16::from_ne_bytes(data[offset + 6..offset + 8].try_into().unwrap());
            let seq = u32::from_ne_bytes(data[offset + 8..offset + 12].try_into().unwrap());
            if seq != family as u32 || length < 16 || offset + length > data.len() || (flags & 0x10) != 0 {
                return Err(());
            }
            let payload = &data[offset + 16..offset + length];
            offset += (length + 3) & !3;
            if kind == 3 {
                // NLMSG_DONE
                if payload.len() >= 4 && i32::from_ne_bytes(payload[0..4].try_into().unwrap()) != 0 {
                    return Err(());
                }
                return Ok(());
            }
            if kind == 2 {
                // NLMSG_ERROR
                return Err(());
            }
            if kind == 20 && payload.len() >= 72 {
                let inode = u32::from_ne_bytes(payload[68..72].try_into().unwrap());
                if inode == 0 || is_loopback_or_self(payload, width) {
                    continue;
                }
                let mut aoff = 72usize;
                while aoff + 4 <= payload.len() {
                    let alen = u16::from_ne_bytes(payload[aoff..aoff + 2].try_into().unwrap()) as usize;
                    let akind = u16::from_ne_bytes(payload[aoff + 2..aoff + 4].try_into().unwrap());
                    if alen < 4 || aoff + alen > payload.len() {
                        break;
                    }
                    if akind == 2 && alen >= 140 {
                        let info = aoff + 4;
                        let rx = u64::from_ne_bytes(payload[info + 128..info + 136].try_into().unwrap());
                        let tx_off = if alen >= 212 { info + 200 } else { info + 120 };
                        let tx = u64::from_ne_bytes(payload[tx_off..tx_off + 8].try_into().unwrap());
                        let cookie = u64::from_ne_bytes(payload[44..52].try_into().unwrap());
                        out.insert((inode, cookie), (rx, tx));
                        break;
                    }
                    aoff += (alen + 3) & !3;
                }
            }
        }
    }
}

#[cfg(target_os = "linux")]
fn tcp_counters() -> Result<HashMap<(u32, u64), (u64, u64)>, ()> {
    let fd = unsafe { libc::socket(libc::AF_NETLINK, libc::SOCK_RAW | libc::SOCK_CLOEXEC, 4) };
    if fd < 0 {
        return Err(());
    }
    let tv = libc::timeval {
        tv_sec: 0,
        tv_usec: 250_000,
    };
    unsafe {
        libc::setsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_RCVTIMEO,
            &tv as *const libc::timeval as *const libc::c_void,
            std::mem::size_of::<libc::timeval>() as libc::socklen_t,
        );
    }
    let mut out = HashMap::new();
    let r4 = dump_tcp_family(fd, libc::AF_INET as u8, 4, &mut out);
    let r6 = dump_tcp_family(fd, libc::AF_INET6 as u8, 16, &mut out);
    unsafe { libc::close(fd) };
    if r4.is_err() && r6.is_err() {
        return Err(());
    }
    Ok(out)
}

#[cfg(target_os = "linux")]
fn resolve_inode_owners(inodes: &[u32], pids: &[u32]) -> HashMap<u32, Option<u32>> {
    let targets: HashMap<String, u32> = inodes.iter().map(|&i| (format!("socket:[{i}]"), i)).collect();
    let mut owners: HashMap<u32, Option<u32>> = HashMap::new();
    for &pid in pids {
        if owners.len() >= targets.len() {
            break;
        }
        let fd_dir = format!("/proc/{pid}/fd");
        let Ok(entries) = fs::read_dir(&fd_dir) else { continue };
        for entry in entries.flatten() {
            if let Ok(link) = fs::read_link(entry.path()) {
                if let Some(s) = link.to_str() {
                    if let Some(&inode) = targets.get(s) {
                        owners.entry(inode).or_insert(Some(pid));
                        if owners.len() >= targets.len() {
                            break;
                        }
                    }
                }
            }
        }
    }
    owners
}
