pub mod alerts;
pub mod cli;
pub mod collector;
pub mod disk_usage;
pub mod fleet;
pub mod formatting;
pub mod gpu_demo;
pub mod history;
pub mod notifications;
pub mod processes;
pub mod settings;
pub mod swap;
pub mod tui;
pub mod web;

/// Resolve the current executable path, handling Linux /proc/self/exe
/// " (deleted)" suffix when the binary is rebuilt or replaced while running.
pub fn resolve_current_exe() -> std::path::PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(resolved) = resolve_exe_candidate(&exe) {
            return resolved;
        }
    }
    if let Some(arg0) = std::env::args_os().next() {
        let p = std::path::PathBuf::from(&arg0);
        if p.components().count() > 1 && p.is_file() {
            return p;
        }
    }
    #[cfg(unix)]
    {
        let installed = std::path::Path::new("/usr/local/bin/vital");
        if installed.is_file() {
            return installed.to_path_buf();
        }
    }
    std::path::PathBuf::from("vital")
}

fn resolve_exe_candidate(exe: &std::path::Path) -> Option<std::path::PathBuf> {
    if exe.is_file() {
        return Some(exe.to_path_buf());
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::{OsStrExt, OsStringExt};
        const SUFFIX: &[u8] = b" (deleted)";
        let bytes = exe.as_os_str().as_bytes();
        if let Some(stripped) = bytes.strip_suffix(SUFFIX) {
            let candidate =
                std::path::PathBuf::from(std::ffi::OsString::from_vec(stripped.to_vec()));
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

#[cfg(test)]
mod exe_tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn strips_deleted_suffix_when_replaced_binary_exists() {
        let dir = std::env::temp_dir().join(format!("vital_exe_test_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let bin = dir.join("vital");
        std::fs::write(&bin, b"stub").unwrap();
        let deleted = std::path::PathBuf::from(format!("{} (deleted)", bin.display()));
        assert_eq!(resolve_exe_candidate(&deleted), Some(bin.clone()));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
