use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=docs/images/vital.ico");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let ico_path = manifest_dir.join("docs").join("images").join("vital.ico");
    if !ico_path.exists() {
        println!("cargo:warning=vital.ico not found at {}", ico_path.display());
        return;
    }

    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let rc_path = out_dir.join("vital.rc");
    let res_path = out_dir.join("vital.res");
    let ico_copy = out_dir.join("vital.ico");
    fs::copy(&ico_path, &ico_copy).expect("failed to copy vital.ico into OUT_DIR");
    fs::write(&rc_path, "1 ICON \"vital.ico\"\n").expect("failed to write vital.rc");

    let zig_ok = Command::new("zig")
        .args(["rc", "vital.rc", "vital.res"])
        .current_dir(&out_dir)
        .status()
        .map(|s| s.success())
        .unwrap_or(false);

    let compiled = if zig_ok && res_path.exists() {
        Some(res_path)
    } else {
        let obj_path = out_dir.join("vital_res.o");
        let windres_ok = ["x86_64-w64-mingw32-windres", "windres"]
            .iter()
            .any(|tool| {
                Command::new(tool)
                    .args(["vital.rc", "-O", "coff", "-o", "vital_res.o"])
                    .current_dir(&out_dir)
                    .status()
                    .map(|s| s.success())
                    .unwrap_or(false)
            });
        if windres_ok && obj_path.exists() {
            Some(obj_path)
        } else {
            None
        }
    };

    if let Some(res) = compiled {
        println!("cargo:rustc-link-arg-bins={}", res.display());
    } else {
        println!("cargo:warning=Failed to compile Windows icon resource (zig rc / windres not available)");
    }
}
