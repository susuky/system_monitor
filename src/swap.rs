//! Local swap diagnostics and user-confirmed Linux swap cycling.

use std::fs;
use std::path::Path;
use std::process::Command;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SwapDevice {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub total: u64,
    pub used: u64,
    pub priority: Option<i64>,
}

fn unescape_octal(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 3 < bytes.len() {
            let d0 = bytes[i + 1];
            let d1 = bytes[i + 2];
            let d2 = bytes[i + 3];
            if (b'0'..=b'7').contains(&d0)
                && (b'0'..=b'7').contains(&d1)
                && (b'0'..=b'7').contains(&d2)
            {
                let val = ((d0 - b'0') << 6) | ((d1 - b'0') << 3) | (d2 - b'0');
                out.push(val);
                i += 4;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn linux_swap_devices(path: Option<&Path>) -> Result<Vec<SwapDevice>, String> {
    let source = path.unwrap_or_else(|| Path::new("/proc/swaps"));
    let text = fs::read_to_string(source).map_err(|e| e.to_string())?;
    let mut rows = Vec::new();
    for line in text.lines().skip(1) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let parts: Vec<&str> = trimmed.split_whitespace().collect();
        if parts.len() < 5 {
            continue;
        }
        let n = parts.len();
        let priority: i64 = parts[n - 1].parse().map_err(|e: std::num::ParseIntError| e.to_string())?;
        let used_kb: u64 = parts[n - 2].parse().map_err(|e: std::num::ParseIntError| e.to_string())?;
        let total_kb: u64 = parts[n - 3].parse().map_err(|e: std::num::ParseIntError| e.to_string())?;
        let kind = parts[n - 4].to_string();
        let name = unescape_octal(&parts[..n - 4].join(" "));
        rows.push(SwapDevice {
            name,
            kind,
            total: total_kb.saturating_mul(1024),
            used: used_kb.saturating_mul(1024),
            priority: Some(priority),
        });
    }
    Ok(rows)
}

pub fn swap_devices() -> Result<Vec<SwapDevice>, String> {
    #[cfg(not(windows))]
    {
        linux_swap_devices(None)
    }
    #[cfg(windows)]
    {
        let output = Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "[Console]::OutputEncoding=[Text.Encoding]::UTF8; @(Get-CimInstance Win32_PageFileUsage -ErrorAction Stop | Select-Object Name,AllocatedBaseSize,CurrentUsage) | ConvertTo-Json -Compress",
            ])
            .output()
            .map_err(|e| e.to_string())?;
        if !output.status.success() {
            return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
        }
        let s = String::from_utf8_lossy(&output.stdout);
        let trimmed = s.trim_start_matches('\u{feff}').trim();
        if trimmed.is_empty() {
            return Ok(Vec::new());
        }
        let val: serde_json::Value = serde_json::from_str(trimmed).map_err(|e| e.to_string())?;
        let items = match val {
            serde_json::Value::Array(a) => a,
            serde_json::Value::Object(_) => vec![val],
            _ => Vec::new(),
        };
        let mut out = Vec::new();
        for row in items {
            let name = row.get("Name").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let total = row.get("AllocatedBaseSize").and_then(|v| v.as_u64()).unwrap_or(0) * (1 << 20);
            let used = row.get("CurrentUsage").and_then(|v| v.as_u64()).unwrap_or(0) * (1 << 20);
            out.push(SwapDevice {
                name,
                kind: "pagefile".to_string(),
                total,
                used,
                priority: None,
            });
        }
        Ok(out)
    }
}

pub fn enough_memory(available: u64, used: u64, total: u64) -> bool {
    let margin = (512 * 1024 * 1024_u64).max((total as f64 * 0.02) as u64);
    available >= used.saturating_add(margin)
}

#[cfg(unix)]
fn read_mem_avail_total() -> Result<(u64, u64), String> {
    let text = fs::read_to_string("/proc/meminfo").map_err(|e| e.to_string())?;
    let mut total = 0_u64;
    let mut avail = 0_u64;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("MemTotal:") {
            if let Some(kb) = rest.split_whitespace().next().and_then(|s| s.parse::<u64>().ok()) {
                total = kb * 1024;
            }
        } else if let Some(rest) = line.strip_prefix("MemAvailable:") {
            if let Some(kb) = rest.split_whitespace().next().and_then(|s| s.parse::<u64>().ok()) {
                avail = kb * 1024;
            }
        }
    }
    Ok((avail, total))
}

pub fn clear_swap<F: FnMut(&str)>(mut progress: F) -> Result<(), String> {
    #[cfg(windows)]
    {
        let _ = &mut progress;
        return Err("Active Windows page files cannot be cycled.".to_string());
    }
    #[cfg(unix)]
    {
        let is_root = unsafe { libc::geteuid() == 0 };
        if !is_root {
            let exe = std::env::current_exe().map_err(|e| e.to_string())?;
            let output = Command::new("sudo")
                .arg("-n")
                .arg("--")
                .arg(&exe)
                .arg("--clear-swap-internal")
                .output()
                .map_err(|e| e.to_string())?;
            for line in String::from_utf8_lossy(&output.stdout).lines() {
                if !line.trim().is_empty() {
                    progress(line.trim());
                }
            }
            if !output.status.success() {
                let err = String::from_utf8_lossy(&output.stderr).trim().to_string();
                return Err(if err.is_empty() {
                    "Could not clear swap.".to_string()
                } else {
                    err
                });
            }
            return Ok(());
        }
        let devices = linux_swap_devices(None)?;
        let total_used: u64 = devices.iter().map(|d| d.used).sum();
        if devices.is_empty() || total_used == 0 {
            return Ok(());
        }
        let (avail, total) = read_mem_avail_total()?;
        if !enough_memory(avail, total_used, total) {
            return Err("Insufficient available RAM to move swap pages back into memory.".into());
        }
        let mut disabled = Vec::new();
        let mut swapoff_err: Option<String> = None;
        for dev in &devices {
            progress(&format!("swapoff {}", dev.name));
            let res = Command::new("swapoff").arg("--").arg(&dev.name).output();
            match res {
                Ok(out) if out.status.success() => disabled.push(dev),
                Ok(out) => {
                    swapoff_err = Some(String::from_utf8_lossy(&out.stderr).trim().to_string());
                    break;
                }
                Err(e) => {
                    swapoff_err = Some(e.to_string());
                    break;
                }
            }
        }
        let mut swapon_errors = Vec::new();
        for dev in disabled {
            progress(&format!("swapon {}", dev.name));
            let mut cmd = Command::new("swapon");
            if let Some(p) = dev.priority {
                if p >= 0 {
                    cmd.args(["-p", &p.to_string()]);
                }
            }
            cmd.arg("--").arg(&dev.name);
            match cmd.output() {
                Ok(out) if out.status.success() => {}
                Ok(out) => swapon_errors.push(format!(
                    "{}: {}",
                    dev.name,
                    String::from_utf8_lossy(&out.stderr).trim()
                )),
                Err(e) => swapon_errors.push(format!("{}: {e}", dev.name)),
            }
        }
        if !swapon_errors.is_empty() {
            return Err(format!("Failed to re-enable swap: {}", swapon_errors.join("; ")));
        }
        if let Some(err) = swapoff_err {
            return Err(err);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn test_linux_swap_devices_parses_tabs_and_spaces() {
        let mut f = tempfile::NamedTempFile::new().unwrap();
        writeln!(f, "Filename\t\t\t\tType\t\tSize\t\tUsed\t\tPriority").unwrap();
        writeln!(f, "/swap-128g.img                          file\t\t134217728\t5356360\t\t-1").unwrap();
        let devs = linux_swap_devices(Some(f.path())).unwrap();
        assert_eq!(devs.len(), 1);
        assert_eq!(devs[0].name, "/swap-128g.img");
        assert_eq!(devs[0].kind, "file");
        assert_eq!(devs[0].total, 134217728 * 1024);
        assert_eq!(devs[0].used, 5356360 * 1024);
        assert_eq!(devs[0].priority, Some(-1));
    }
}
