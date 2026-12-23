//! Dynamic NVML loader via libloading (zero CUDA SDK compile-time dependency).

use std::ffi::{CStr, c_char, c_int, c_uint, c_ulonglong, c_void};
use std::path::Path;

use libloading::{Library, Symbol};

type NvmlReturn = c_int;
type NvmlDevice = *mut c_void;

const NVML_SUCCESS: NvmlReturn = 0;
const NVML_ERROR_INSUFFICIENT_SIZE: NvmlReturn = 7;
const NVML_TEMPERATURE_GPU: c_uint = 0;
const NVML_CLOCK_GRAPHICS: c_uint = 0;
const NVML_CLOCK_MEM: c_uint = 2;

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct NvmlMemoryV1 {
    total: c_ulonglong,
    free: c_ulonglong,
    used: c_ulonglong,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct NvmlMemoryV2 {
    version: c_uint,
    total: c_ulonglong,
    reserved: c_ulonglong,
    free: c_ulonglong,
    used: c_ulonglong,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct NvmlUtilization {
    gpu: c_uint,
    memory: c_uint,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct NvmlProcessInfoV1 {
    pid: c_uint,
    used_gpu_memory: c_ulonglong,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct NvmlProcessInfoV2 {
    pid: c_uint,
    used_gpu_memory: c_ulonglong,
    gpu_instance_id: c_uint,
    compute_instance_id: c_uint,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct NvmlProcessUtilizationSample {
    pub pid: c_uint,
    pub timestamp: c_ulonglong,
    pub sm_util: c_uint,
    pub mem_util: c_uint,
    pub enc_util: c_uint,
    pub dec_util: c_uint,
}

pub struct NvmlClient {
    lib: Library,
}

impl NvmlClient {
    pub fn load() -> Result<Self, String> {
        let candidates: Vec<&str> = {
            #[cfg(windows)]
            {
                vec!["nvml.dll"]
            }
            #[cfg(not(windows))]
            {
                vec![
                    "libnvidia-ml.so.1",
                    "/usr/lib/wsl/lib/libnvidia-ml.so.1",
                    "/usr/lib/x86_64-linux-gnu/libnvidia-ml.so.1",
                    "/usr/lib/aarch64-linux-gnu/libnvidia-ml.so.1",
                ]
            }
        };
        let mut last_err = String::from("libnvidia-ml.so.1 not found");
        for path in candidates {
            if path.starts_with('/') && !Path::new(path).exists() {
                continue;
            }
            match unsafe { Library::new(path) } {
                Ok(lib) => {
                    let init_ok = unsafe {
                        lib.get::<unsafe extern "C" fn() -> NvmlReturn>(b"nvmlInit_v2\0")
                            .or_else(|_| lib.get::<unsafe extern "C" fn() -> NvmlReturn>(b"nvmlInit\0"))
                            .map(|f| f() == NVML_SUCCESS)
                            .unwrap_or(false)
                    };
                    if init_ok {
                        return Ok(Self { lib });
                    }
                    last_err = format!("nvmlInit failed for {path}");
                }
                Err(e) => last_err = e.to_string(),
            }
        }
        Err(last_err)
    }

    pub fn driver_version(&self) -> Option<String> {
        unsafe {
            let f: Symbol<unsafe extern "C" fn(*mut c_char, c_uint) -> NvmlReturn> =
                self.lib.get(b"nvmlSystemGetDriverVersion\0").ok()?;
            let mut buf = [0u8; 80];
            if f(buf.as_mut_ptr() as *mut c_char, buf.len() as c_uint) == NVML_SUCCESS {
                let cstr = CStr::from_ptr(buf.as_ptr() as *const c_char);
                return Some(cstr.to_string_lossy().into_owned());
            }
        }
        None
    }

    pub fn device_count(&self) -> Option<u32> {
        unsafe {
            let f: Symbol<unsafe extern "C" fn(*mut c_uint) -> NvmlReturn> = self
                .lib
                .get(b"nvmlDeviceGetCount_v2\0")
                .or_else(|_| self.lib.get(b"nvmlDeviceGetCount\0"))
                .ok()?;
            let mut count: c_uint = 0;
            if f(&mut count) == NVML_SUCCESS {
                return Some(count);
            }
        }
        None
    }

    pub fn device_handle(&self, index: u32) -> Option<NvmlDevice> {
        unsafe {
            let f: Symbol<unsafe extern "C" fn(c_uint, *mut NvmlDevice) -> NvmlReturn> = self
                .lib
                .get(b"nvmlDeviceGetHandleByIndex_v2\0")
                .or_else(|_| self.lib.get(b"nvmlDeviceGetHandleByIndex\0"))
                .ok()?;
            let mut handle: NvmlDevice = std::ptr::null_mut();
            if f(index, &mut handle) == NVML_SUCCESS {
                return Some(handle);
            }
        }
        None
    }

    pub fn device_name(&self, handle: NvmlDevice) -> Option<String> {
        unsafe {
            let f: Symbol<unsafe extern "C" fn(NvmlDevice, *mut c_char, c_uint) -> NvmlReturn> =
                self.lib.get(b"nvmlDeviceGetName\0").ok()?;
            let mut buf = [0u8; 96];
            if f(handle, buf.as_mut_ptr() as *mut c_char, buf.len() as c_uint) == NVML_SUCCESS {
                return Some(CStr::from_ptr(buf.as_ptr() as *const c_char).to_string_lossy().into_owned());
            }
        }
        None
    }

    pub fn pci_bus_id(&self, handle: NvmlDevice) -> Option<String> {
        #[repr(C)]
        struct PciInfo {
            bus_id_legacy: [c_char; 16],
            domain: c_uint,
            bus: c_uint,
            device: c_uint,
            pci_device_id: c_uint,
            pci_sub_system_id: c_uint,
            bus_id: [c_char; 32],
        }
        unsafe {
            let f: Symbol<unsafe extern "C" fn(NvmlDevice, *mut PciInfo) -> NvmlReturn> =
                self.lib.get(b"nvmlDeviceGetPciInfo_v3\0")
                    .or_else(|_| self.lib.get(b"nvmlDeviceGetPciInfo_v2\0"))
                    .or_else(|_| self.lib.get(b"nvmlDeviceGetPciInfo\0"))
                    .ok()?;
            let mut info = std::mem::zeroed::<PciInfo>();
            if f(handle, &mut info) == NVML_SUCCESS {
                let s = CStr::from_ptr(info.bus_id.as_ptr()).to_string_lossy().into_owned();
                if !s.is_empty() { return Some(s); }
                let leg = CStr::from_ptr(info.bus_id_legacy.as_ptr()).to_string_lossy().into_owned();
                if !leg.is_empty() { return Some(leg); }
            }
        }
        None
    }

    pub fn device_uuid(&self, handle: NvmlDevice) -> Option<String> {
        unsafe {
            let f: Symbol<unsafe extern "C" fn(NvmlDevice, *mut c_char, c_uint) -> NvmlReturn> =
                self.lib.get(b"nvmlDeviceGetUUID\0").ok()?;
            let mut buf = [0u8; 96];
            if f(handle, buf.as_mut_ptr() as *mut c_char, buf.len() as c_uint) == NVML_SUCCESS {
                return Some(CStr::from_ptr(buf.as_ptr() as *const c_char).to_string_lossy().into_owned());
            }
        }
        None
    }

    pub fn memory_info(&self, handle: NvmlDevice) -> Option<(u64, u64)> {
        unsafe {
            if let Ok(f) = self.lib.get::<unsafe extern "C" fn(NvmlDevice, *mut NvmlMemoryV2) -> NvmlReturn>(b"nvmlDeviceGetMemoryInfo_v2\0") {
                let mut mem = NvmlMemoryV2 {
                    version: (std::mem::size_of::<NvmlMemoryV2>() as u32) | (2 << 24),
                    ..Default::default()
                };
                if f(handle, &mut mem) == NVML_SUCCESS {
                    return Some((mem.used, mem.total));
                }
            }
            if let Ok(f) = self.lib.get::<unsafe extern "C" fn(NvmlDevice, *mut NvmlMemoryV1) -> NvmlReturn>(b"nvmlDeviceGetMemoryInfo\0") {
                let mut mem = NvmlMemoryV1::default();
                if f(handle, &mut mem) == NVML_SUCCESS {
                    return Some((mem.used, mem.total));
                }
            }
        }
        None
    }

    pub fn utilization(&self, handle: NvmlDevice) -> Option<u32> {
        unsafe {
            let f: Symbol<unsafe extern "C" fn(NvmlDevice, *mut NvmlUtilization) -> NvmlReturn> =
                self.lib.get(b"nvmlDeviceGetUtilizationRates\0").ok()?;
            let mut u = NvmlUtilization::default();
            if f(handle, &mut u) == NVML_SUCCESS {
                return Some(u.gpu);
            }
        }
        None
    }

    pub fn temperature(&self, handle: NvmlDevice) -> Option<u32> {
        unsafe {
            let f: Symbol<unsafe extern "C" fn(NvmlDevice, c_uint, *mut c_uint) -> NvmlReturn> =
                self.lib.get(b"nvmlDeviceGetTemperature\0").ok()?;
            let mut t = 0;
            if f(handle, NVML_TEMPERATURE_GPU, &mut t) == NVML_SUCCESS {
                return Some(t);
            }
        }
        None
    }

    pub fn clock_graphics(&self, handle: NvmlDevice) -> Option<u32> {
        self.clock_info(handle, NVML_CLOCK_GRAPHICS)
    }

    pub fn clock_mem(&self, handle: NvmlDevice) -> Option<u32> {
        self.clock_info(handle, NVML_CLOCK_MEM)
    }

    fn clock_info(&self, handle: NvmlDevice, clock_type: c_uint) -> Option<u32> {
        unsafe {
            let f: Symbol<unsafe extern "C" fn(NvmlDevice, c_uint, *mut c_uint) -> NvmlReturn> =
                self.lib.get(b"nvmlDeviceGetClockInfo\0").ok()?;
            let mut mhz = 0;
            if f(handle, clock_type, &mut mhz) == NVML_SUCCESS {
                return Some(mhz);
            }
        }
        None
    }

    pub fn power_watts(&self, handle: NvmlDevice) -> Option<f64> {
        unsafe {
            let f: Symbol<unsafe extern "C" fn(NvmlDevice, *mut c_uint) -> NvmlReturn> =
                self.lib.get(b"nvmlDeviceGetPowerUsage\0").ok()?;
            let mut mw = 0;
            if f(handle, &mut mw) == NVML_SUCCESS {
                return Some(mw as f64 / 1000.0);
            }
        }
        None
    }

    pub fn power_limit_watts(&self, handle: NvmlDevice) -> Option<f64> {
        unsafe {
            let f: Symbol<unsafe extern "C" fn(NvmlDevice, *mut c_uint) -> NvmlReturn> =
                self.lib.get(b"nvmlDeviceGetEnforcedPowerLimit\0").ok()?;
            let mut mw = 0;
            if f(handle, &mut mw) == NVML_SUCCESS {
                return Some(mw as f64 / 1000.0);
            }
        }
        None
    }

    pub fn fan_speed(&self, handle: NvmlDevice) -> Option<u32> {
        unsafe {
            let f: Symbol<unsafe extern "C" fn(NvmlDevice, *mut c_uint) -> NvmlReturn> =
                self.lib.get(b"nvmlDeviceGetFanSpeed\0").ok()?;
            let mut speed = 0;
            if f(handle, &mut speed) == NVML_SUCCESS {
                return Some(speed);
            }
        }
        None
    }

    pub fn process_name(&self, pid: u32) -> Option<String> {
        unsafe {
            let f: Symbol<unsafe extern "C" fn(c_uint, *mut c_char, c_uint) -> NvmlReturn> =
                self.lib.get(b"nvmlSystemGetProcessName\0").ok()?;
            let mut buf = [0u8; 256];
            if f(pid, buf.as_mut_ptr() as *mut c_char, buf.len() as c_uint) == NVML_SUCCESS {
                return Some(CStr::from_ptr(buf.as_ptr() as *const c_char).to_string_lossy().into_owned());
            }
        }
        None
    }

    pub fn running_processes(&self, handle: NvmlDevice, compute: bool) -> Option<Vec<(u32, Option<u64>)>> {
        let (sym_v2, sym_v1): (&[u8], &[u8]) = if compute {
            (b"nvmlDeviceGetComputeRunningProcesses_v3\0", b"nvmlDeviceGetComputeRunningProcesses\0")
        } else {
            (b"nvmlDeviceGetGraphicsRunningProcesses_v3\0", b"nvmlDeviceGetGraphicsRunningProcesses\0")
        };
        unsafe {
            if let Ok(f) = self.lib.get::<unsafe extern "C" fn(NvmlDevice, *mut c_uint, *mut NvmlProcessInfoV2) -> NvmlReturn>(sym_v2) {
                let mut count: c_uint = 0;
                let rc = f(handle, &mut count, std::ptr::null_mut());
                if rc == NVML_SUCCESS {
                    return Some(Vec::new());
                }
                if rc == NVML_ERROR_INSUFFICIENT_SIZE {
                    let mut buf = vec![NvmlProcessInfoV2::default(); (count as usize) + 8];
                    let mut cap = buf.len() as c_uint;
                    if f(handle, &mut cap, buf.as_mut_ptr()) == NVML_SUCCESS {
                        return Some(
                            buf.into_iter()
                                .take(cap as usize)
                                .map(|p| {
                                    let mem = if p.used_gpu_memory >= u64::MAX - 1 { None } else { Some(p.used_gpu_memory) };
                                    (p.pid, mem)
                                })
                                .collect(),
                        );
                    }
                }
            }
            if let Ok(f) = self.lib.get::<unsafe extern "C" fn(NvmlDevice, *mut c_uint, *mut NvmlProcessInfoV1) -> NvmlReturn>(sym_v1) {
                let mut count: c_uint = 0;
                let rc = f(handle, &mut count, std::ptr::null_mut());
                if rc == NVML_SUCCESS {
                    return Some(Vec::new());
                }
                if rc == NVML_ERROR_INSUFFICIENT_SIZE {
                    let mut buf = vec![NvmlProcessInfoV1::default(); (count as usize) + 8];
                    let mut cap = buf.len() as c_uint;
                    if f(handle, &mut cap, buf.as_mut_ptr()) == NVML_SUCCESS {
                        return Some(
                            buf.into_iter()
                                .take(cap as usize)
                                .map(|p| {
                                    let mem = if p.used_gpu_memory >= u64::MAX - 1 { None } else { Some(p.used_gpu_memory) };
                                    (p.pid, mem)
                                })
                                .collect(),
                        );
                    }
                }
            }
        }
        None
    }

    pub fn process_utilization(&self, handle: NvmlDevice, last_seen_us: u64) -> Vec<NvmlProcessUtilizationSample> {
        unsafe {
            let Ok(f) = self.lib.get::<unsafe extern "C" fn(NvmlDevice, *mut NvmlProcessUtilizationSample, *mut c_uint, c_ulonglong) -> NvmlReturn>(b"nvmlDeviceGetProcessUtilization\0") else {
                return Vec::new();
            };
            let mut buf = vec![NvmlProcessUtilizationSample::default(); 64];
            let mut cap = buf.len() as c_uint;
            let rc = f(handle, buf.as_mut_ptr(), &mut cap, last_seen_us);
            if rc == NVML_SUCCESS {
                buf.truncate(cap as usize);
                return buf;
            }
            if rc == NVML_ERROR_INSUFFICIENT_SIZE && cap > 0 {
                buf.resize((cap as usize) + 16, NvmlProcessUtilizationSample::default());
                let mut cap2 = buf.len() as c_uint;
                if f(handle, buf.as_mut_ptr(), &mut cap2, last_seen_us) == NVML_SUCCESS {
                    buf.truncate(cap2 as usize);
                    return buf;
                }
            }
        }
        Vec::new()
    }
}

impl Drop for NvmlClient {
    fn drop(&mut self) {
        unsafe {
            if let Ok(f) = self.lib.get::<unsafe extern "C" fn() -> NvmlReturn>(b"nvmlShutdown\0") {
                let _ = f();
            }
        }
    }
}
