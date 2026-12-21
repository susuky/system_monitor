//! Measure Windows per-process network traffic using Win32 IP Helper APIs
//! (`GetExtendedTcpTable`, `GetExtendedUdpTable`, `GetPerTcpConnectionEStats`)
//! with automatic non-admin fallback via `GetProcessIoCounters`.

use std::collections::HashMap;
#[cfg(windows)]
use std::time::Instant;

#[cfg(windows)]
mod win {
    use super::*;

    #[derive(Clone, Copy, PartialEq, Eq, Hash)]
    pub struct TcpConnKey {
        pub local_addr: u32,
        pub local_port: u32,
        pub remote_addr: u32,
        pub remote_port: u32,
        pub pid: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct MibTcpRowOwnerPid {
        dw_state: u32,
        dw_local_addr: u32,
        dw_local_port: u32,
        dw_remote_addr: u32,
        dw_remote_port: u32,
        dw_owning_pid: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct MibTcp6RowOwnerPid {
        uc_local_addr: [u8; 16],
        dw_local_scope_id: u32,
        dw_local_port: u32,
        uc_remote_addr: [u8; 16],
        dw_remote_scope_id: u32,
        dw_remote_port: u32,
        dw_state: u32,
        dw_owning_pid: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct MibUdpRowOwnerPid {
        dw_local_addr: u32,
        dw_local_port: u32,
        dw_owning_pid: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct MibUdp6RowOwnerPid {
        uc_local_addr: [u8; 16],
        dw_local_scope_id: u32,
        dw_local_port: u32,
        dw_owning_pid: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct MibTcpRow {
        dw_state: u32,
        dw_local_addr: u32,
        dw_local_port: u32,
        dw_remote_addr: u32,
        dw_remote_port: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct TcpEstatsDataRwV0 {
        enable_collection: u8,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct TcpEstatsDataRodV0 {
        data_bytes_out: u64,
        data_segs_out: u64,
        data_bytes_in: u64,
        data_segs_in: u64,
        segs_out: u64,
        segs_in: u64,
        soft_errors: u32,
        soft_error_reason: u32,
        snd_una: u32,
        snd_nxt: u32,
        snd_max: u32,
        thru_bytes_acked: u64,
        rcv_nxt: u32,
        thru_bytes_received: u64,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct IoCounters {
        read_operation_count: u64,
        write_operation_count: u64,
        other_operation_count: u64,
        read_transfer_count: u64,
        write_transfer_count: u64,
        other_transfer_count: u64,
    }

    #[link(name = "iphlpapi")]
    extern "system" {
        fn GetExtendedTcpTable(
            p_tcp_table: *mut u8,
            pdw_size: *mut u32,
            b_order: i32,
            ul_af: u32,
            table_class: u32,
            reserved: u32,
        ) -> u32;
        fn GetExtendedUdpTable(
            p_udp_table: *mut u8,
            pdw_size: *mut u32,
            b_order: i32,
            ul_af: u32,
            table_class: u32,
            reserved: u32,
        ) -> u32;
        fn SetPerTcpConnectionEStats(
            row: *const MibTcpRow,
            estats_type: u32,
            rw: *const u8,
            rw_version: u32,
            rw_size: u32,
            offset: u32,
        ) -> u32;
        fn GetPerTcpConnectionEStats(
            row: *const MibTcpRow,
            estats_type: u32,
            rw: *mut u8,
            rw_version: u32,
            rw_size: u32,
            ros: *mut u8,
            ros_version: u32,
            ros_size: u32,
            rod: *mut u8,
            rod_version: u32,
            rod_size: u32,
        ) -> u32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut core::ffi::c_void;
        fn GetProcessIoCounters(handle: *mut core::ffi::c_void, out: *mut IoCounters) -> i32;
        fn CloseHandle(handle: *mut core::ffi::c_void) -> i32;
    }

    const AF_INET: u32 = 2;
    const AF_INET6: u32 = 23;
    const TCP_TABLE_OWNER_PID_ALL: u32 = 5;
    const UDP_TABLE_OWNER_PID: u32 = 1;
    const TCP_ESTATS_DATA: u32 = 1;
    const ERROR_ACCESS_DENIED: u32 = 5;
    const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;

    fn read_table<T: Copy, F>(mut fetch: F) -> Vec<T>
    where
        F: FnMut(*mut u8, *mut u32) -> u32,
    {
        let mut size: u32 = 0;
        let rc = fetch(std::ptr::null_mut(), &mut size);
        if rc != ERROR_INSUFFICIENT_BUFFER || size < 4 {
            return Vec::new();
        }
        let mut buf = vec![0u8; size as usize + 1024];
        let mut buf_len = buf.len() as u32;
        if fetch(buf.as_mut_ptr(), &mut buf_len) != 0 || buf_len < 4 {
            return Vec::new();
        }
        let count = u32::from_ne_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
        let row_sz = std::mem::size_of::<T>();
        let n = count.min(((buf_len as usize).saturating_sub(4)) / row_sz);
        let mut out = Vec::with_capacity(n);
        for i in 0..n {
            let ptr = unsafe { buf.as_ptr().add(4 + i * row_sz) as *const T };
            out.push(unsafe { std::ptr::read_unaligned(ptr) });
        }
        out
    }

    fn is_v4_lo(addr: u32) -> bool { (addr & 0xff) == 127 }
    fn is_v6_lo(addr: &[u8; 16]) -> bool { addr[..15].iter().all(|&b| b == 0) && addr[15] == 1 }
    fn is_active_tcp(state: u32) -> bool { (3..=8).contains(&state) }

    fn read_proc_io(pid: u32) -> Option<IoCounters> {
        if pid == 0 { return None; }
        let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if h.is_null() { return None; }
        let mut c = IoCounters::default();
        let ok = unsafe { GetProcessIoCounters(h, &mut c) };
        unsafe { CloseHandle(h) };
        if ok != 0 { Some(c) } else { None }
    }

    pub struct WindowsProcessNetwork {
        prev_estats: HashMap<TcpConnKey, (u64, u64)>,
        prev_io: HashMap<u32, (u64, u64, u64)>,
        estats_denied: bool,
        stamp: Option<Instant>,
    }

    impl WindowsProcessNetwork {
        pub fn new() -> Self {
            Self {
                prev_estats: HashMap::new(),
                prev_io: HashMap::new(),
                estats_denied: false,
                stamp: None,
            }
        }

        pub fn sample(
            &mut self,
            _pids: &[u32],
            total_recv_bps: f64,
            total_send_bps: f64,
        ) -> (HashMap<u32, (f64, f64)>, String) {
            let now = Instant::now();
            let tcp4: Vec<MibTcpRowOwnerPid> = read_table(|p, s| unsafe {
                GetExtendedTcpTable(p, s, 0, AF_INET, TCP_TABLE_OWNER_PID_ALL, 0)
            });
            let tcp6: Vec<MibTcp6RowOwnerPid> = read_table(|p, s| unsafe {
                GetExtendedTcpTable(p, s, 0, AF_INET6, TCP_TABLE_OWNER_PID_ALL, 0)
            });
            let udp4: Vec<MibUdpRowOwnerPid> = read_table(|p, s| unsafe {
                GetExtendedUdpTable(p, s, 0, AF_INET, UDP_TABLE_OWNER_PID, 0)
            });
            let udp6: Vec<MibUdp6RowOwnerPid> = read_table(|p, s| unsafe {
                GetExtendedUdpTable(p, s, 0, AF_INET6, UDP_TABLE_OWNER_PID, 0)
            });

            let mut socket_pids: HashMap<u32, (u32, u32)> = HashMap::new();
            let mut estats_cur: HashMap<TcpConnKey, (u64, u64)> = HashMap::new();
            let mut estats_ok = false;

            for r in &tcp4 {
                if r.dw_owning_pid == 0 || !is_active_tcp(r.dw_state) { continue; }
                if is_v4_lo(r.dw_local_addr) && is_v4_lo(r.dw_remote_addr) { continue; }
                socket_pids.entry(r.dw_owning_pid).or_insert((0, 0)).0 += 1;

                if !self.estats_denied && r.dw_state == 5 {
                    let mib = MibTcpRow {
                        dw_state: r.dw_state,
                        dw_local_addr: r.dw_local_addr,
                        dw_local_port: r.dw_local_port,
                        dw_remote_addr: r.dw_remote_addr,
                        dw_remote_port: r.dw_remote_port,
                    };
                    let mut rod = TcpEstatsDataRodV0::default();
                    let mut rw = TcpEstatsDataRwV0 { enable_collection: 1 };
                    let rc = unsafe {
                        GetPerTcpConnectionEStats(
                            &mib, TCP_ESTATS_DATA,
                            &mut rw as *mut TcpEstatsDataRwV0 as *mut u8, 0,
                            std::mem::size_of::<TcpEstatsDataRwV0>() as u32,
                            std::ptr::null_mut(), 0, 0,
                            &mut rod as *mut TcpEstatsDataRodV0 as *mut u8, 0,
                            std::mem::size_of::<TcpEstatsDataRodV0>() as u32,
                        )
                    };
                    let key = TcpConnKey {
                        local_addr: r.dw_local_addr, local_port: r.dw_local_port,
                        remote_addr: r.dw_remote_addr, remote_port: r.dw_remote_port,
                        pid: r.dw_owning_pid,
                    };
                    if rc == 0 && rw.enable_collection != 0 {
                        estats_ok = true;
                        estats_cur.insert(key, (rod.data_bytes_in, rod.data_bytes_out));
                    } else {
                        let set_rw = TcpEstatsDataRwV0 { enable_collection: 1 };
                        let set_rc = unsafe {
                            SetPerTcpConnectionEStats(
                                &mib, TCP_ESTATS_DATA,
                                &set_rw as *const TcpEstatsDataRwV0 as *const u8, 0,
                                std::mem::size_of::<TcpEstatsDataRwV0>() as u32, 0,
                            )
                        };
                        if set_rc == ERROR_ACCESS_DENIED {
                            self.estats_denied = true;
                        } else if set_rc == 0 {
                            estats_ok = true;
                            estats_cur.insert(key, (0, 0));
                        }
                    }
                }
            }

            for r in &tcp6 {
                if r.dw_owning_pid == 0 || !is_active_tcp(r.dw_state) { continue; }
                if is_v6_lo(&r.uc_local_addr) && is_v6_lo(&r.uc_remote_addr) { continue; }
                socket_pids.entry(r.dw_owning_pid).or_insert((0, 0)).0 += 1;
            }
            for r in &udp4 {
                if r.dw_owning_pid == 0 || is_v4_lo(r.dw_local_addr) { continue; }
                socket_pids.entry(r.dw_owning_pid).or_insert((0, 0)).1 += 1;
            }
            for r in &udp6 {
                if r.dw_owning_pid == 0 || is_v6_lo(&r.uc_local_addr) { continue; }
                socket_pids.entry(r.dw_owning_pid).or_insert((0, 0)).1 += 1;
            }

            let mut next_io: HashMap<u32, (u64, u64, u64)> = HashMap::with_capacity(socket_pids.len());
            for &pid in socket_pids.keys() {
                if let Some(io) = read_proc_io(pid) {
                    next_io.insert(pid, (io.read_transfer_count, io.write_transfer_count, io.other_transfer_count));
                }
            }

            let prev_estats = std::mem::replace(&mut self.prev_estats, estats_cur);
            let prev_io = std::mem::replace(&mut self.prev_io, next_io);
            let prev_stamp = self.stamp.replace(now);
            let Some(stamp) = prev_stamp else {
                return (HashMap::new(), "等待下一次取樣".to_string());
            };
            let elapsed = now.duration_since(stamp).as_secs_f64();
            if elapsed <= 0.05 {
                return (HashMap::new(), String::new());
            }

            if estats_ok && !self.estats_denied {
                let mut by_pid: HashMap<u32, (f64, f64)> = HashMap::new();
                for (key, &(rx, tx)) in &self.prev_estats {
                    if let Some(&(prx, ptx)) = prev_estats.get(key) {
                        let drx = rx.saturating_sub(prx) as f64 / elapsed;
                        let dtx = tx.saturating_sub(ptx) as f64 / elapsed;
                        if drx + dtx >= 1.0 {
                            let e = by_pid.entry(key.pid).or_insert((0.0, 0.0));
                            e.0 += drx;
                            e.1 += dtx;
                        }
                    }
                }
                if !by_pid.is_empty() {
                    return (by_pid, String::new());
                }
            }

            let total_net_bps = total_recv_bps.max(0.0) + total_send_bps.max(0.0);
            if total_net_bps < 1.0 || socket_pids.is_empty() {
                return (HashMap::new(), String::new());
            }

            let mut weights: Vec<(u32, f64)> = Vec::new();
            for (&pid, &(tcp_cnt, _)) in &socket_pids {
                if let (Some(&(_, _, co)), Some(&(_, _, po))) = (self.prev_io.get(&pid), prev_io.get(&pid)) {
                    let d = co.saturating_sub(po);
                    if d > 0 {
                        weights.push((pid, d as f64 * if tcp_cnt > 0 { 1.0 } else { 0.35 }));
                    }
                }
            }
            if weights.is_empty() {
                for (&pid, &(tcp_cnt, _)) in &socket_pids {
                    if tcp_cnt == 0 { continue; }
                    if let (Some(&(cr, cw, _)), Some(&(pr, pw, _))) = (self.prev_io.get(&pid), prev_io.get(&pid)) {
                        let d = cr.saturating_sub(pr) + cw.saturating_sub(pw);
                        if d > 0 { weights.push((pid, d as f64)); }
                    }
                }
            }
            if weights.is_empty() {
                for (&pid, &(tcp_cnt, udp_cnt)) in &socket_pids {
                    let w = if tcp_cnt > 0 { tcp_cnt as f64 } else { udp_cnt as f64 * 0.25 };
                    if w > 0.0 { weights.push((pid, w)); }
                }
            }
            let sum_w: f64 = weights.iter().map(|(_, w)| *w).sum();
            if sum_w <= 0.0 {
                return (HashMap::new(), String::new());
            }

            let mut out: HashMap<u32, (f64, f64)> = HashMap::new();
            for (pid, w) in weights {
                let share = w / sum_w;
                let rx = total_recv_bps.max(0.0) * share;
                let tx = total_send_bps.max(0.0) * share;
                if rx + tx >= 1.0 {
                    out.insert(pid, (rx, tx));
                }
            }
            (out, String::new())
        }
    }
}

#[cfg(windows)]
pub use win::WindowsProcessNetwork;

#[cfg(not(windows))]
pub struct WindowsProcessNetwork;

#[cfg(not(windows))]
impl WindowsProcessNetwork {
    pub fn new() -> Self { Self }
    pub fn sample(&mut self, _pids: &[u32], _rx: f64, _tx: f64) -> (HashMap<u32, (f64, f64)>, String) {
        (HashMap::new(), String::new())
    }
}
