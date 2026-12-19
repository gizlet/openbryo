//! End-to-end CLI integration tests for the `openbryo-launch` binary.

use std::fs;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn make_temp_dir(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!(
        "openbryo-launch-e2e-{label}-{}-{nanos}-{seq}",
        std::process::id()
    ));
    fs::create_dir_all(&path).unwrap();
    path
}

#[cfg(unix)]
fn write_exec_script(path: &Path, body: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, body).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

#[cfg(unix)]
#[test]
fn dry_run_and_exec_via_fake_gizlet_run_work_end_to_end() {
    let root = make_temp_dir("e2e");
    let app = root.join("app");
    let save = root.join("save");
    let runner = root.join("runner");
    let rt1 = root.join("rt1");
    let log = root.join("exec.log");

    fs::create_dir_all(app.join("Data/.openbryo")).unwrap();
    fs::write(app.join("Data/.openbryo/pack.json"), b"{}").unwrap();
    write_exec_script(&runner.join("bin/openbryo"), "#!/bin/sh\nexit 0\n");
    write_exec_script(
        &rt1.join("bin/gizlet-run"),
        &format!(
            "#!/bin/sh\n\
             printf 'bin=%s\\nargs=%s\\nhome=%s\\nmesa=%s\\nlang=%s\\n' \\\n\
               \"$1\" \"$*\" \"$HOME\" \"$MESA_SHADER_CACHE_DIR\" \"$GIZLET_LANG\" > \"{}\"\n",
            log.display()
        ),
    );

    let exe = env!("CARGO_BIN_EXE_openbryo-launch");

    // --version / -V
    for flag in ["--version", "-V"] {
        let ver = Command::new(exe).arg(flag).output().unwrap();
        assert!(ver.status.success());
        let ver_out = String::from_utf8(ver.stdout).unwrap();
        assert_eq!(
            ver_out.trim(),
            format!("io.gizlet.runtime-openbryo {}", env!("CARGO_PKG_VERSION"))
        );
    }

    // --help / -h
    for flag in ["--help", "-h"] {
        let help = Command::new(exe).arg(flag).output().unwrap();
        assert!(help.status.success());
        assert!(String::from_utf8(help.stdout)
            .unwrap()
            .contains("openbryo-launch run"));
    }

    // --dry-run via flag
    let dry = Command::new(exe)
        .args([
            "run",
            &format!("--dir={}", app.display()),
            "--entry=Data/.openbryo/pack.json",
            &format!("--save={}", save.display()),
            "--dry-run",
            "--",
            "--width",
            "800",
        ])
        .env("GIZLET_RUNNER_ROOT", &runner)
        .env("GIZLET_RUNTIME_1", &rt1)
        .env_remove("GIZLET_LANG")
        .output()
        .unwrap();
    assert!(
        dry.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&dry.stderr)
    );
    let json = String::from_utf8(dry.stdout).unwrap();
    assert!(json.contains("gizlet-run"), "unexpected dry-run output: {json}");
    assert!(json.contains("\"--width\", \"800\""), "{json}");
    assert!(!json.contains("\"--width\", \"640\""), "{json}");
    assert!(json.contains("\"--title-screen\""), "{json}");

    // Dry run via OPENBRYO_LAUNCH_DRY_RUN=1 env var
    let dry_env = Command::new(exe)
        .args([
            "run",
            &format!("--dir={}", app.display()),
            "--entry=Data/.openbryo/pack.json",
            &format!("--save={}", save.display()),
            "--",
            "--test-rpg",
        ])
        .env("OPENBRYO_LAUNCH_DRY_RUN", "1")
        .env("GIZLET_RUNNER_ROOT", &runner)
        .env_remove("GIZLET_RUNTIME_1")
        .output()
        .unwrap();
    assert!(dry_env.status.success());
    let json2 = String::from_utf8(dry_env.stdout).unwrap();
    assert!(!json2.contains("\"--title-screen\""), "{json2}");
    assert!(json2.contains("\"--test-rpg\""), "{json2}");

    // Real exec via fake gizlet-run
    let run = Command::new(exe)
        .args([
            "run",
            "--dir",
            app.to_str().unwrap(),
            "--entry",
            "Data/.openbryo/pack.json",
            "--save",
            save.to_str().unwrap(),
            "--",
            "--no-title-screen",
        ])
        .env("GIZLET_RUNNER_ROOT", &runner)
        .env("GIZLET_RUNTIME_1", &rt1)
        .env_remove("GIZLET_LANG")
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&run.stderr)
    );

    let logged = fs::read_to_string(&log).unwrap();
    let canon_openbryo = fs::canonicalize(runner.join("bin/openbryo")).unwrap();
    let canon_save = fs::canonicalize(&save).unwrap();
    assert!(
        logged.contains(&format!("bin={}\n", canon_openbryo.display())),
        "{logged}"
    );
    assert!(!logged.contains("--title-screen"), "{logged}");
    assert!(!logged.contains("--no-title-screen"), "{logged}");
    assert!(
        logged.contains(&format!("home={}/home\n", canon_save.display())),
        "{logged}"
    );
    assert!(
        logged.contains(&format!("mesa={}/cache/mesa\n", canon_save.display())),
        "{logged}"
    );
    assert!(logged.contains("lang=zh-CN\n"), "{logged}");

    fs::remove_dir_all(&root).unwrap();
}
