use std::env;
use std::path::Path;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-env-changed=SDL2_LIB_DIR");

    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os == "macos" {
        if let Ok(dir) = env::var("SDL2_LIB_DIR") {
            println!("cargo:rustc-link-search=native={dir}");
        } else if let Ok(out) = Command::new("sdl2-config").arg("--libs").output() {
            if out.status.success() {
                let text = String::from_utf8_lossy(&out.stdout);
                for tok in text.split_whitespace() {
                    if let Some(dir) = tok.strip_prefix("-L") {
                        println!("cargo:rustc-link-search=native={dir}");
                    }
                }
            }
        }
        for fallback in ["/opt/homebrew/lib", "/usr/local/lib"] {
            if Path::new(fallback).is_dir() {
                println!("cargo:rustc-link-search=native={fallback}");
            }
        }
        println!("cargo:rustc-link-lib=SDL2");
    }
    // On Linux (including ARM64 Gizlet OS Runtime 1), libSDL2-2.0.so.0 is loaded dynamically
    // via libc::dlopen at runtime, so zero link-time SDL2 libraries are emitted.
}
