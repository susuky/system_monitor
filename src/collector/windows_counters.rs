//! Windows PDH telemetry: physical disk I/O, WDDM per-process GPU VRAM,
//! CPU package power (Energy Meter / RAPL), and paging rates.

#![cfg(windows)]

use std::collections::HashMap;
use std::ffi::{c_char, c_int, c_uint, c_void, CString};
use std::ptr;

use libloading::{Library, Symbol};
use serde_json::{json, Value};

const PDH_MORE_DATA: u32 = 0x8000_07D2;
const PDH_FMT_DOUBLE: u32 = 0x0000_0200;
const PDH_FMT_NOSCALE: u32 = 0x0000_1000;
const PDH_FMT_NOCAP100: u32 = 0x0000_8000;
const PDH_FMT_FLAGS: u32 = PDH_FMT_DOUBLE | PDH_FMT_NOSCALE | PDH_FMT_NOCAP100;

type PdhHandle = *mut c_void;

#[repr(C)]
struct PdhFmtCounterValueDouble {
    c_status: u32,
    double_value: f64,
}

#[repr(C)]
struct PdhFmtCounterItemW {
    sz_name: *mut u16,
    fmt_value: PdhFmtCounterValueDouble,
}

unsafe fn read_utf16z(ptr: *const u16) -> String {
    if ptr.is_null() {
        return String::new();
    }
    let mut len = 0usize;
    while *ptr.add(len) != 0 && len < 2048 {
        len += 1;
    }
    String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len))
}

fn to_utf16z(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn parse_gpu_instance(name: &str) -> Option<(u32, (u32, u32, u32))> {
    let base = name.split('#').next().unwrap_or(name);
    if base.len() < 5 || !base[..4].eq_ignore_ascii_case("pid_") {
        return None;
    }
    let mut parts = base[4..].split('_');
    let pid: u32 = parts.next()?.parse().ok()?;
    if !parts.next()?.eq_ignore_ascii_case("luid") {
        return None;
    }
    let high_s = parts.next()?;
    let low_s = parts.next()?;
    if !parts.next()?.eq_ignore_ascii_case("phys") {
        return None;
    }
    let node: u32 = parts.next()?.parse().ok()?;
    fn strip_hex(s: &str) -> &str {
        s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")).unwrap_or(s)
    }
    let high = u32::from_str_radix(strip_hex(high_s), 16).ok()?;
    let low = u32::from_str_radix(strip_hex(low_s), 16).ok()?;
    Some((pid, (high, low, node)))
}

fn is_cpu_package_energy(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.starts_with("rapl_package") && lower.ends_with("_pkg")
}

fn disk_instance_name(raw: &str) -> Option<String> {
    if raw.eq_ignore_ascii_case("_Total") {
        return None;
    }
    let num = raw.split(' ').next()?;
    if !num.is_empty() && num.bytes().all(|b| b.is_ascii_digit()) {
        Some(format!("PhysicalDrive{num}"))
    } else {
        None
    }
}

#[derive(Default, Clone)]
pub struct WindowsCounterSample {
    pub disk_io: Vec<Value>,
    pub gpu_vram_by_adapter: HashMap<(u32, u32, u32), HashMap<u32, u64>>,
    pub gpu_vram_by_pid: HashMap<u32, u64>,
    pub cpu_power_watts: Option<f64>,
    pub page_in_bps: Option<f64>,
    pub page_out_bps: Option<f64>,
}

pub struct WindowsCounters {
    pdh: Option<Library>,
    query: PdhHandle,
    c_disk_read_bps: PdhHandle,
    c_disk_write_bps: PdhHandle,
    c_disk_reads: PdhHandle,
    c_disk_writes: PdhHandle,
    c_disk_idle: PdhHandle,
    c_gpu_mem: PdhHandle,
    c_cpu_power: PdhHandle,
    c_page_in: PdhHandle,
    c_page_out: PdhHandle,
    cuda: Option<Library>,
    cuda_inited: bool,
    adapter_cache: HashMap<String, Option<(u32, u32, u32)>>,
    last: WindowsCounterSample,
}

unsafe impl Send for WindowsCounters {}

impl WindowsCounters {
    pub fn new() -> Self {
        let mut s = Self {
            pdh: None,
            query: ptr::null_mut(),
            c_disk_read_bps: ptr::null_mut(),
            c_disk_write_bps: ptr::null_mut(),
            c_disk_reads: ptr::null_mut(),
            c_disk_writes: ptr::null_mut(),
            c_disk_idle: ptr::null_mut(),
            c_gpu_mem: ptr::null_mut(),
            c_cpu_power: ptr::null_mut(),
            c_page_in: ptr::null_mut(),
            c_page_out: ptr::null_mut(),
            cuda: None,
            cuda_inited: false,
            adapter_cache: HashMap::new(),
            last: WindowsCounterSample::default(),
        };
        unsafe {
            let Ok(lib) = Library::new("pdh.dll") else { return s; };
            let mut q: PdhHandle = ptr::null_mut();
            let ok = lib
                .get::<unsafe extern "system" fn(*const u16, usize, *mut PdhHandle) -> u32>(
                    b"PdhOpenQueryW\0",
                )
                .map(|f| f(ptr::null(), 0, &mut q) == 0)
                .unwrap_or(false);
            if !ok || q.is_null() { return s; }
            s.query = q;
            s.c_disk_read_bps = Self::add_counter(&lib, q, r"\PhysicalDisk(*)\Disk Read Bytes/sec");
            s.c_disk_write_bps = Self::add_counter(&lib, q, r"\PhysicalDisk(*)\Disk Write Bytes/sec");
            s.c_disk_reads = Self::add_counter(&lib, q, r"\PhysicalDisk(*)\Disk Reads/sec");
            s.c_disk_writes = Self::add_counter(&lib, q, r"\PhysicalDisk(*)\Disk Writes/sec");
            s.c_disk_idle = Self::add_counter(&lib, q, r"\PhysicalDisk(*)\% Idle Time");
            s.c_gpu_mem = Self::add_counter(&lib, q, r"\GPU Process Memory(*)\Dedicated Usage");
            s.c_cpu_power = Self::add_counter(&lib, q, r"\Energy Meter(*)\Power");
            s.c_page_in = Self::add_counter(&lib, q, r"\Memory\Pages Input/sec");
            s.c_page_out = Self::add_counter(&lib, q, r"\Memory\Pages Output/sec");
            if let Ok(collect) =
                lib.get::<unsafe extern "system" fn(PdhHandle) -> u32>(b"PdhCollectQueryData\0")
            {
                let _ = collect(q);
            }
            s.pdh = Some(lib);
        }
        s
    }

    unsafe fn add_counter(lib: &Library, query: PdhHandle, path: &str) -> PdhHandle {
        let Ok(add) = lib.get::<unsafe extern "system" fn(
            PdhHandle, *const u16, usize, *mut PdhHandle,
        ) -> u32>(b"PdhAddEnglishCounterW\0") else {
            return ptr::null_mut();
        };
        let wide = to_utf16z(path);
        let mut h: PdhHandle = ptr::null_mut();
        if add(query, wide.as_ptr(), 0, &mut h) == 0 { h } else { ptr::null_mut() }
    }

    fn read_array(&self, counter: PdhHandle) -> Vec<(String, f64)> {
        if counter.is_null() { return Vec::new(); }
        let Some(ref lib) = self.pdh else { return Vec::new(); };
        unsafe {
            let Ok(get_arr) = lib.get::<unsafe extern "system" fn(
                PdhHandle, u32, *mut u32, *mut u32, *mut c_void,
            ) -> u32>(b"PdhGetFormattedCounterArrayW\0") else {
                return Vec::new();
            };
            let (mut sz, mut cnt) = (0u32, 0u32);
            if get_arr(counter, PDH_FMT_FLAGS, &mut sz, &mut cnt, ptr::null_mut()) != PDH_MORE_DATA || sz == 0 {
                return Vec::new();
            }
            let mut buf = vec![0u8; sz as usize];
            if get_arr(counter, PDH_FMT_FLAGS, &mut sz, &mut cnt, buf.as_mut_ptr() as *mut c_void) != 0 {
                return Vec::new();
            }
            let items = std::slice::from_raw_parts(buf.as_ptr() as *const PdhFmtCounterItemW, cnt as usize);
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                if (item.fmt_value.c_status == 0 || item.fmt_value.c_status == 1)
                    && item.fmt_value.double_value.is_finite()
                {
                    out.push((read_utf16z(item.sz_name), item.fmt_value.double_value));
                }
            }
            out
        }
    }

    fn read_scalar(&self, counter: PdhHandle) -> Option<f64> {
        if counter.is_null() { return None; }
        let lib = self.pdh.as_ref()?;
        unsafe {
            let f = lib.get::<unsafe extern "system" fn(
                PdhHandle, u32, *mut u32, *mut PdhFmtCounterValueDouble,
            ) -> u32>(b"PdhGetFormattedCounterValue\0").ok()?;
            let mut v = PdhFmtCounterValueDouble { c_status: 0, double_value: 0.0 };
            if f(counter, PDH_FMT_FLAGS, ptr::null_mut(), &mut v) == 0
                && (v.c_status == 0 || v.c_status == 1)
                && v.double_value.is_finite()
                && v.double_value >= 0.0
            {
                Some(v.double_value)
            } else {
                None
            }
        }
    }

    pub fn sample(&mut self) -> &WindowsCounterSample {
        let mut out = WindowsCounterSample::default();
        let Some(ref lib) = self.pdh else {
            self.last = out;
            return &self.last;
        };
        if self.query.is_null() {
            self.last = out;
            return &self.last;
        }
        let collected = unsafe {
            lib.get::<unsafe extern "system" fn(PdhHandle) -> u32>(b"PdhCollectQueryData\0")
                .map(|f| f(self.query) == 0)
                .unwrap_or(false)
        };
        if !collected {
            return &self.last;
        }

        let mut by_disk: HashMap<String, (f64, f64, f64, f64, Option<f64>)> = HashMap::new();
        for (raw, v) in self.read_array(self.c_disk_read_bps) {
            if let Some(n) = disk_instance_name(&raw) { by_disk.entry(n).or_default().0 = v.max(0.0); }
        }
        for (raw, v) in self.read_array(self.c_disk_write_bps) {
            if let Some(n) = disk_instance_name(&raw) { by_disk.entry(n).or_default().1 = v.max(0.0); }
        }
        for (raw, v) in self.read_array(self.c_disk_reads) {
            if let Some(n) = disk_instance_name(&raw) { by_disk.entry(n).or_default().2 = v.max(0.0); }
        }
        for (raw, v) in self.read_array(self.c_disk_writes) {
            if let Some(n) = disk_instance_name(&raw) { by_disk.entry(n).or_default().3 = v.max(0.0); }
        }
        for (raw, idle) in self.read_array(self.c_disk_idle) {
            if let Some(n) = disk_instance_name(&raw) {
                let busy = (100.0 - idle).clamp(0.0, 100.0);
                by_disk.entry(n).or_default().4 = Some((busy * 10.0).round() / 10.0);
            }
        }
        let mut disk_rows: Vec<Value> = by_disk
            .into_iter()
            .map(|(name, (rb, wb, ri, wi, busy))| json!({
                "name": name, "read_bps": rb, "write_bps": wb,
                "read_iops": ri, "write_iops": wi, "busy_percent": busy,
                "read_bytes": Value::Null, "write_bytes": Value::Null,
            }))
            .collect();
        disk_rows.sort_by(|a, b| {
            let ta = a["read_bps"].as_f64().unwrap_or(0.0) + a["write_bps"].as_f64().unwrap_or(0.0);
            let tb = b["read_bps"].as_f64().unwrap_or(0.0) + b["write_bps"].as_f64().unwrap_or(0.0);
            tb.partial_cmp(&ta).unwrap_or(std::cmp::Ordering::Equal)
        });
        out.disk_io = disk_rows;

        for (raw, used) in self.read_array(self.c_gpu_mem) {
            if used < 0.0 { continue; }
            if let Some((pid, adapter)) = parse_gpu_instance(&raw) {
                let bytes = used as u64;
                let e = out.gpu_vram_by_adapter.entry(adapter).or_default().entry(pid).or_insert(0);
                if bytes > *e { *e = bytes; }
                let p = out.gpu_vram_by_pid.entry(pid).or_insert(0);
                if bytes > *p { *p = bytes; }
            }
        }

        let mut pkg_mw: HashMap<String, f64> = HashMap::new();
        for (name, mw) in self.read_array(self.c_cpu_power) {
            if mw >= 0.0 && is_cpu_package_energy(&name) {
                pkg_mw.insert(name.to_ascii_lowercase(), mw);
            }
        }
        if !pkg_mw.is_empty() {
            out.cpu_power_watts = Some(pkg_mw.values().sum::<f64>() / 1000.0);
        }

        out.page_in_bps = self.read_scalar(self.c_page_in).map(|p| p * 4096.0);
        out.page_out_bps = self.read_scalar(self.c_page_out).map(|p| p * 4096.0);
        self.last = out;
        &self.last
    }

    pub fn last(&self) -> &WindowsCounterSample { &self.last }

    pub fn gpu_adapter_key(&mut self, pci_bus_id: &str) -> Option<(u32, u32, u32)> {
        if let Some(&cached) = self.adapter_cache.get(pci_bus_id) {
            return cached;
        }
        let key = self.resolve_cuda_luid(pci_bus_id);
        self.adapter_cache.insert(pci_bus_id.to_string(), key);
        key
    }

    fn resolve_cuda_luid(&mut self, pci_bus_id: &str) -> Option<(u32, u32, u32)> {
        unsafe {
            if !self.cuda_inited {
                self.cuda_inited = true;
                if let Ok(lib) = Library::new("nvcuda.dll") {
                    let ok = lib.get::<unsafe extern "system" fn(c_uint) -> c_int>(b"cuInit\0")
                        .map(|f| f(0) == 0).unwrap_or(false);
                    if ok { self.cuda = Some(lib); }
                }
            }
            let lib = self.cuda.as_ref()?;
            let get_dev: Symbol<unsafe extern "system" fn(*mut c_int, *const c_char) -> c_int> =
                lib.get(b"cuDeviceGetByPCIBusId\0").ok()?;
            let get_luid: Symbol<unsafe extern "system" fn(*mut u8, *mut c_uint, c_int) -> c_int> =
                lib.get(b"cuDeviceGetLuid\0").ok()?;
            let c_bus = CString::new(pci_bus_id).ok()?;
            let mut dev: c_int = 0;
            if get_dev(&mut dev, c_bus.as_ptr()) != 0 { return None; }
            let mut luid = [0u8; 8];
            let mut mask: c_uint = 0;
            if get_luid(luid.as_mut_ptr(), &mut mask, dev) != 0 || mask.count_ones() != 1 {
                return None;
            }
            let low = u32::from_le_bytes([luid[0], luid[1], luid[2], luid[3]]);
            let high = u32::from_le_bytes([luid[4], luid[5], luid[6], luid[7]]);
            Some((high, low, mask.trailing_zeros()))
        }
    }

    pub fn process_vram(&mut self, pci_bus_id: Option<&str>, pid: u32) -> Option<u64> {
        if let Some(bus) = pci_bus_id {
            if let Some(key) = self.gpu_adapter_key(bus) {
                if let Some(map) = self.last.gpu_vram_by_adapter.get(&key) {
                    return map.get(&pid).copied();
                }
            }
        }
        self.last.gpu_vram_by_pid.get(&pid).copied()
    }
}

impl Drop for WindowsCounters {
    fn drop(&mut self) {
        if let Some(ref lib) = self.pdh {
            if !self.query.is_null() {
                unsafe {
                    if let Ok(close) = lib.get::<unsafe extern "system" fn(PdhHandle) -> u32>(b"PdhCloseQuery\0") {
                        let _ = close(self.query);
                    }
                }
            }
        }
    }
}

#[repr(C)]
struct FileTime {
    low_date_time: u32,
    high_date_time: u32,
}

const HKEY_CURRENT_USER: *mut c_void = (0x8000_0001u32 as i32 as isize) as *mut c_void;
const HKEY_LOCAL_MACHINE: *mut c_void = (0x8000_0002u32 as i32 as isize) as *mut c_void;
const KEY_READ: u32 = 0x0002_0019;
const REG_SZ: u32 = 1;
const REG_EXPAND_SZ: u32 = 2;
const FILETIME_UNIX_EPOCH_TICKS: u64 = 116_444_736_000_000_000;
const FILETIME_TICKS_PER_SEC: f64 = 10_000_000.0;

/// Read the CPU package temperature exported by HWiNFO64's Gadget (VSB) registry key.
pub fn hwinfo_cpu_temperature() -> Option<f64> {
    use std::time::{SystemTime, UNIX_EPOCH};

    let lib = unsafe { Library::new("advapi32.dll").ok()? };
    type RegOpenKeyExWFn = unsafe extern "system" fn(
        *mut c_void, *const u16, u32, u32, *mut *mut c_void,
    ) -> i32;
    type RegQueryInfoKeyWFn = unsafe extern "system" fn(
        *mut c_void, *mut u16, *mut u32, *mut u32, *mut u32, *mut u32, *mut u32,
        *mut u32, *mut u32, *mut u32, *mut u32, *mut FileTime,
    ) -> i32;
    type RegEnumValueWFn = unsafe extern "system" fn(
        *mut c_void, u32, *mut u16, *mut u32, *mut u32, *mut u32, *mut u8, *mut u32,
    ) -> i32;
    type RegCloseKeyFn = unsafe extern "system" fn(*mut c_void) -> i32;

    let open_key: Symbol<RegOpenKeyExWFn> = unsafe { lib.get(b"RegOpenKeyExW\0").ok()? };
    let query_info: Symbol<RegQueryInfoKeyWFn> = unsafe { lib.get(b"RegQueryInfoKeyW\0").ok()? };
    let enum_value: Symbol<RegEnumValueWFn> = unsafe { lib.get(b"RegEnumValueW\0").ok()? };
    let close_key: Symbol<RegCloseKeyFn> = unsafe { lib.get(b"RegCloseKey\0").ok()? };

    let subkey: Vec<u16> = "SOFTWARE\\HWiNFO64\\VSB".encode_utf16().chain(Some(0)).collect();
    let now_secs = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs_f64();

    for hive in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
        let mut hkey: *mut c_void = ptr::null_mut();
        let rc = unsafe { open_key(hive, subkey.as_ptr(), 0, KEY_READ, &mut hkey) };
        if rc != 0 || hkey.is_null() {
            continue;
        }
        let mut val_count: u32 = 0;
        let mut max_name_len: u32 = 0;
        let mut max_data_len: u32 = 0;
        let mut last_write = FileTime { low_date_time: 0, high_date_time: 0 };
        let qrc = unsafe {
            query_info(
                hkey, ptr::null_mut(), ptr::null_mut(), ptr::null_mut(),
                ptr::null_mut(), ptr::null_mut(), ptr::null_mut(),
                &mut val_count, &mut max_name_len, &mut max_data_len,
                ptr::null_mut(), &mut last_write,
            )
        };
        if qrc != 0 || val_count == 0 {
            unsafe { close_key(hkey); }
            continue;
        }
        let ticks = ((last_write.high_date_time as u64) << 32) | (last_write.low_date_time as u64);
        let updated_secs = ticks.saturating_sub(FILETIME_UNIX_EPOCH_TICKS) as f64 / FILETIME_TICKS_PER_SEC;
        if now_secs - updated_secs > 10.0 {
            unsafe { close_key(hkey); }
            continue;
        }

        let mut values: HashMap<String, String> = HashMap::with_capacity(val_count as usize);
        let mut name_buf: Vec<u16> = vec![0; (max_name_len as usize).saturating_add(2)];
        let mut data_buf: Vec<u8> = vec![0; (max_data_len as usize).saturating_add(4)];
        for idx in 0..val_count {
            let mut nlen = name_buf.len() as u32;
            let mut dlen = data_buf.len() as u32;
            let mut vtype: u32 = 0;
            let erc = unsafe {
                enum_value(
                    hkey, idx, name_buf.as_mut_ptr(), &mut nlen,
                    ptr::null_mut(), &mut vtype, data_buf.as_mut_ptr(), &mut dlen,
                )
            };
            if erc != 0 || (vtype != REG_SZ && vtype != REG_EXPAND_SZ) {
                continue;
            }
            let name = String::from_utf16_lossy(&name_buf[..nlen as usize]);
            let u16_count = (dlen as usize) / 2;
            let wide: Vec<u16> = data_buf[..u16_count * 2]
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect();
            let val = String::from_utf16_lossy(&wide).trim_end_matches('\0').to_string();
            values.insert(name, val);
        }
        unsafe { close_key(hkey); }

        if let Some(temp) = parse_hwinfo_vsb_temperature(&values) {
            return Some(temp);
        }
    }
    None
}

fn parse_hwinfo_vsb_temperature(values: &HashMap<String, String>) -> Option<f64> {
    let mut best: Option<f64> = None;
    for (name, label) in values {
        let Some(index) = name.strip_prefix("Label") else { continue; };
        if !matches!(label.as_str(), "CPU Package" | "CPU封裝" | "CPU (Tctl/Tdie)") {
            continue;
        }
        let sensor = values.get(&format!("Sensor{index}")).map(String::as_str).unwrap_or("");
        let display = values.get(&format!("Value{index}")).map(|s| s.trim_end()).unwrap_or("");
        if !sensor.starts_with("CPU [#")
            || !(display.ends_with("°C") || display.ends_with("℃") || display.ends_with("°F") || display.ends_with("℉"))
        {
            continue;
        }
        let raw = values.get(&format!("ValueRaw{index}")).map(String::as_str).unwrap_or("");
        let Ok(v) = raw.replace(',', ".").parse::<f64>() else { continue; };
        if !v.is_finite() {
            continue;
        }
        let c = if display.ends_with("°F") || display.ends_with("℉") {
            (v - 32.0) * 5.0 / 9.0
        } else {
            v
        };
        best = Some(match best {
            Some(prev) => prev.max(c),
            None => c,
        });
    }
    best
}
