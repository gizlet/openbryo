//! `openbryo-launch`: Gizlet OS Schema 3 static runner for `io.gizlet.runtime-openbryo`.
//!
//! Packaged into the outer `.gzl` as `bin/launch` (static `aarch64-unknown-linux-musl`)
//! so writable sandbox setup and TF1-safe `Data/` resolution execute BEFORE Gizlet OS
//! Runtime 1's `gizlet-run` starts `bin/openbryo`.

mod cli;

use cli::{
    env_config_from_process, format_plan_json, parse_args, plan_launch, prepare_sandbox_dirs,
    resolve_data_dir, resolve_openbryo_bin, CommandAction, LaunchPlan, RUNTIME_ID, USAGE,
};
use std::ffi::OsString;
use std::fs;
use std::io;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
#[cfg(unix)]
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, ExitCode};

#[cfg(unix)]
fn is_executable_file(path: &Path) -> bool {
    fs::metadata(path)
        .map(|m| m.is_file() && (m.permissions().mode() & 0o111 != 0))
        .unwrap_or(false)
}

#[cfg(not(unix))]
fn is_executable_file(path: &Path) -> bool {
    fs::metadata(path).map(|m| m.is_file()).unwrap_or(false)
}

fn command_from_plan(plan: &LaunchPlan) -> Command {
    let mut cmd = Command::new(&plan.program);
    cmd.args(&plan.args).current_dir(&plan.current_dir);
    for (k, v) in &plan.env {
        cmd.env(k, v);
    }
    cmd
}

#[cfg(unix)]
fn exec_plan(plan: &LaunchPlan) -> ExitCode {
    let err = command_from_plan(plan).exec();
    eprintln!(
        "openbryo-launch: failed to exec {}: {err}",
        plan.program.display()
    );
    match err.kind() {
        io::ErrorKind::PermissionDenied => ExitCode::from(126),
        _ => ExitCode::from(127),
    }
}

#[cfg(not(unix))]
fn exec_plan(plan: &LaunchPlan) -> ExitCode {
    match command_from_plan(plan).status() {
        Ok(status) => ExitCode::from(status.code().unwrap_or(1) as u8),
        Err(err) => {
            eprintln!(
                "openbryo-launch: failed to spawn {}: {err}",
                plan.program.display()
            );
            ExitCode::from(127)
        }
    }
}

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let env = env_config_from_process();

    let cfg = match parse_args(&args, env) {
        Ok(CommandAction::Help) => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Ok(CommandAction::Version) => {
            println!("{RUNTIME_ID} {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        Ok(CommandAction::Run(cfg)) => cfg,
        Err(err) => {
            eprintln!("openbryo-launch: {err}");
            return ExitCode::from(2);
        }
    };

    let resolved = match resolve_data_dir(
        &cfg.dir,
        &cfg.entry,
        cfg.env.asset_gamedata_path.as_deref(),
        &cfg.extra_args,
    ) {
        Ok(r) => r,
        Err(err) => {
            eprintln!("openbryo-launch: {err}");
            return ExitCode::from(2);
        }
    };

    let dirs = prepare_sandbox_dirs(&cfg.save);
    let self_exe = std::env::current_exe().ok();

    let openbryo_bin = match resolve_openbryo_bin(
        cfg.env.runner_root.as_deref(),
        cfg.env.openbryo_bin.as_deref(),
        self_exe.as_deref(),
        is_executable_file,
    ) {
        Ok(bin) => bin,
        Err(err) => {
            eprintln!("openbryo-launch: {err}");
            return ExitCode::from(127);
        }
    };

    let plan = plan_launch(&cfg, &resolved, &dirs, &openbryo_bin, is_executable_file);
    if cfg.dry_run {
        print!("{}", format_plan_json(&plan));
        return ExitCode::SUCCESS;
    }

    exec_plan(&plan)
}
