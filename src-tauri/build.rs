#[cfg(target_os = "windows")]
fn prepare_conpty() {
    use std::path::{Path, PathBuf};
    use std::process::Command;

    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let bin_dir = manifest_dir.join("bin");
    let files = ["conpty.dll", "OpenConsole.exe"];

    for f in &files {
        println!("cargo:rerun-if-changed=bin/{f}");
    }

    if !files.iter().all(|f| bin_dir.join(f).is_file()) {
        let script = manifest_dir.join("..").join("scripts").join("fetch-conpty.mjs");
        let arch = match std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
            Ok("aarch64") => "arm64",
            _ => "x64",
        };
        let status = Command::new("node")
            .arg(&script)
            .arg(format!("--arch={arch}"))
            .status()
            .expect("failed to run node scripts/fetch-conpty.mjs");
        assert!(
            status.success(),
            "scripts/fetch-conpty.mjs failed with status {status}"
        );
    }

    // Copy conpty.dll and OpenConsole.exe next to the built executable
    // (target/<profile>/) so `tauri dev`, `cargo run`, and release builds
    // all sideload the modern ConPTY instead of inbox conhost.exe.
    if let Ok(out_dir) = std::env::var("OUT_DIR") {
        if let Some(profile_dir) = Path::new(&out_dir)
            .ancestors()
            .nth(3)
        {
            for f in &files {
                let src = bin_dir.join(f);
                let dst = profile_dir.join(f);
                if src.is_file() {
                    let _ = std::fs::copy(&src, &dst);
                }
            }
        }
    }
}

fn main() {
    #[cfg(target_os = "windows")]
    prepare_conpty();

    tauri_build::build()
}
