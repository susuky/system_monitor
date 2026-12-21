//! Read system RAM transfer rate from Linux DMI/SMBIOS or AMD HSMP.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use super::smbios::memory_speeds as smbios_memory_speeds;

pub fn memory_speeds() -> Vec<u32> {
    if let Ok(bytes) = fs::read("/sys/firmware/dmi/tables/DMI") {
        let speeds = smbios_memory_speeds(&bytes);
        if !speeds.is_empty() {
            return speeds;
        }
    }
    hsmp_memory_speeds()
}

fn hsmp_memory_speeds() -> Vec<u32> {
    let mut clocks = BTreeSet::new();
    if let Ok(entries) = fs::read_dir("/sys/devices/platform") {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let s = name.to_string_lossy();
            if s.starts_with("AMDI0097:") {
                let p = entry.path().join("mclk_input");
                if let Ok(txt) = fs::read_to_string(&p) {
                    if let Ok(v) = txt.trim().parse::<u32>() {
                        if v > 0 {
                            clocks.insert(v);
                        }
                    }
                }
            }
        }
    }
    #[cfg(target_os = "linux")]
    if Path::new("/dev/hsmp").exists() {
        use std::os::unix::io::AsRawFd;
        const HSMP_IOCTL_CMD: libc::c_ulong = 0xC02C_F800;
        const HSMP_GET_FCLK_MCLK: u32 = 0x0F;
        if let Ok(dev) = fs::File::open("/dev/hsmp") {
            if let Ok(entries) = fs::read_dir("/sys/devices/platform/amd_hsmp") {
                for entry in entries.flatten() {
                    let name = entry.file_name();
                    let s = name.to_string_lossy();
                    if let Some(rest) = s.strip_prefix("socket") {
                        if let Ok(index) = rest.parse::<u16>() {
                            let mut req = [0u8; 44];
                            req[0..4].copy_from_slice(&HSMP_GET_FCLK_MCLK.to_le_bytes());
                            req[4..6].copy_from_slice(&0u16.to_le_bytes());
                            req[6..8].copy_from_slice(&2u16.to_le_bytes());
                            req[40..42].copy_from_slice(&index.to_le_bytes());
                            let rc = unsafe { libc::ioctl(dev.as_raw_fd(), HSMP_IOCTL_CMD as _, req.as_mut_ptr()) };
                            if rc == 0 {
                                let mclk = u32::from_le_bytes([req[12], req[13], req[14], req[15]]);
                                if mclk > 0 {
                                    clocks.insert(mclk);
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    clocks.into_iter().map(|c| c * 2).collect()
}
