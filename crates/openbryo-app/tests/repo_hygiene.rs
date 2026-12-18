//! Repository IP & asset hygiene test: fail if any copyrighted game file or
//! local capture accidentally appears anywhere inside the repository tree.

use std::fs;
use std::path::{Path, PathBuf};

const FORBIDDEN_EXTENSIONS: &[&str] = &[
    "esm", "esp", "bsa", "nif", "kf", "dds", "exe", "fos", "bik", "sdp", "wav", "mp3", "ogg",
    "lip", "ppm", "png", "obidx", "obtex", "obcell", "obmsh", "obstm", "obanim", "obvox", "oblip",
    "obvid", "oblod", "dlodsettings", "gzla",
];

fn scan_dir(root: &Path, dir: &Path, violations: &mut Vec<String>) {
    let entries = match fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) => panic!("failed to read directory {}: {e}", dir.display()),
    };

    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        let name_str = name.to_string_lossy();

        // Skip git metadata and cargo build directory.
        if name_str == ".git" || name_str == "target" {
            continue;
        }

        if path.is_dir() {
            if name_str.eq_ignore_ascii_case("data")
                || name_str.eq_ignore_ascii_case("packeddata")
                || name_str.eq_ignore_ascii_case(".openbryo")
            {
                let rel = path.strip_prefix(root).unwrap_or(&path);
                violations.push(format!("forbidden directory: {}", rel.display()));
            }
            scan_dir(root, &path, violations);
        } else if path.is_file() {
            if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
                let lower = ext.to_ascii_lowercase();
                if FORBIDDEN_EXTENSIONS.contains(&lower.as_str()) {
                    let rel = path.strip_prefix(root).unwrap_or(&path);
                    violations.push(format!(
                        "forbidden asset extension '.{lower}': {}",
                        rel.display()
                    ));
                }
            }
        }
    }
}

#[test]
fn repo_contains_no_copyrighted_game_assets() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let repo_root = manifest_dir
        .parent()
        .and_then(Path::parent)
        .expect("workspace root two levels above crates/openbryo-app");

    assert!(
        repo_root.join("Cargo.toml").is_file(),
        "expected workspace Cargo.toml at {}",
        repo_root.display()
    );

    let mut violations = Vec::new();
    scan_dir(repo_root, repo_root, &mut violations);

    assert!(
        violations.is_empty(),
        "Repository IP hygiene check failed! Forbidden files found:\n{}",
        violations.join("\n")
    );
}
