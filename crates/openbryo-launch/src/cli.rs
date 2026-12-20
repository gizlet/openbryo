//! CLI parsing, path validation, TF1-safe Data dir resolution, and launch planning
//! for `openbryo-launch` (`io.gizlet.runtime-openbryo`).
//!
//! Uses Rust `std` only (zero external crates).

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
#[cfg(unix)]
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

pub const RUNTIME_ID: &str = "io.gizlet.runtime-openbryo";

pub const FALLBACK_R36S_GAMECONTROLLERCONFIG: &str =
    "19000000010000008811000088010000,r36s_Gamepad,\
a:b1,b:b0,x:b2,y:b3,leftshoulder:b4,rightshoulder:b5,lefttrigger:b6,righttrigger:b7,\
back:b8,start:b9,leftstick:b11,rightstick:b12,dpup:b13,dpdown:b14,dpleft:b15,dpright:b16,\
guide:b10,leftx:a0,lefty:a1,rightx:a2,righty:a3,platform:Linux,";

pub const USAGE: &str = "\
usage: openbryo-launch run --dir=<app_dir> --entry=<rel_entry> --save=<save_dir> [--dry-run] [-- <extra_args...>]
       openbryo-launch --help | -h
       openbryo-launch --version | -V";

/// Top-level parsed CLI command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommandAction {
    Help,
    Version,
    Run(RunConfig),
}

/// Environment variables inspected by `openbryo-launch` (captured for deterministic testing).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EnvConfig {
    pub app_dir: Option<PathBuf>,
    pub payload_root: Option<PathBuf>,
    pub save_dir: Option<PathBuf>,
    pub runtime_1: Option<PathBuf>,
    pub runner_root: Option<PathBuf>,
    pub openbryo_bin: Option<PathBuf>,
    pub asset_gamedata_path: Option<PathBuf>,
    pub sdl_videodriver: Option<OsString>,
    pub sdl_audiodriver: Option<OsString>,
    pub gizlet_lang: Option<OsString>,
    pub sdl_gamecontrollerconfig: Option<OsString>,
    pub ld_library_path: Option<OsString>,
    pub dry_run: bool,
}

/// Validated `openbryo-launch run ...` invocation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunConfig {
    pub dir: PathBuf,
    pub entry: String,
    pub save: PathBuf,
    pub dry_run: bool,
    pub extra_args: Vec<OsString>,
    pub env: EnvConfig,
}

/// Resolved game data directory and optional `.esm` file override.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedData {
    pub canon_dir: PathBuf,
    pub data_dir: PathBuf,
    pub esm_override: Option<PathBuf>,
}

/// Writable per-app sandbox directories under `--save`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SandboxDirs {
    pub save_root: PathBuf,
    pub home: PathBuf,
    pub tmp: PathBuf,
    pub cache: PathBuf,
    pub mesa_cache: PathBuf,
    pub config: PathBuf,
    pub data: PathBuf,
}

/// Final planned execution specification.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaunchPlan {
    pub program: PathBuf,
    pub args: Vec<OsString>,
    pub env: Vec<(String, OsString)>,
    pub current_dir: PathBuf,
    pub data_dir: PathBuf,
    pub save_dir: PathBuf,
}

fn non_empty_os(map: &HashMap<String, OsString>, key: &str) -> Option<OsString> {
    map.get(key).filter(|v| !v.is_empty()).cloned()
}

fn non_empty_path(map: &HashMap<String, OsString>, key: &str) -> Option<PathBuf> {
    non_empty_os(map, key).map(PathBuf::from)
}

fn is_truthy_env(val: Option<&OsStr>) -> bool {
    match val.and_then(|v| v.to_str()) {
        Some(s) => matches!(
            s.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        ),
        None => false,
    }
}

pub fn env_config_from_map(map: &HashMap<String, OsString>) -> EnvConfig {
    EnvConfig {
        app_dir: non_empty_path(map, "GIZLET_APP_DIR"),
        payload_root: non_empty_path(map, "GIZLET_PAYLOAD_ROOT"),
        save_dir: non_empty_path(map, "GIZLET_SAVE_DIR"),
        runtime_1: non_empty_path(map, "GIZLET_RUNTIME_1"),
        runner_root: non_empty_path(map, "GIZLET_RUNNER_ROOT"),
        openbryo_bin: non_empty_path(map, "OPENBRYO_BIN"),
        asset_gamedata_path: non_empty_path(map, "GIZLET_ASSET_GAMEDATA_PATH"),
        sdl_videodriver: non_empty_os(map, "SDL_VIDEODRIVER"),
        sdl_audiodriver: non_empty_os(map, "SDL_AUDIODRIVER"),
        gizlet_lang: non_empty_os(map, "GIZLET_LANG"),
        sdl_gamecontrollerconfig: non_empty_os(map, "SDL_GAMECONTROLLERCONFIG"),
        ld_library_path: non_empty_os(map, "LD_LIBRARY_PATH"),
        dry_run: is_truthy_env(non_empty_os(map, "OPENBRYO_LAUNCH_DRY_RUN").as_deref()),
    }
}

pub fn env_config_from_process() -> EnvConfig {
    let map: HashMap<String, OsString> = std::env::vars_os()
        .filter_map(|(k, v)| k.into_string().ok().map(|ks| (ks, v)))
        .collect();
    env_config_from_map(&map)
}

#[cfg(unix)]
fn strip_flag_prefix<'a>(arg: &'a OsStr, prefix: &str) -> Option<&'a OsStr> {
    arg.as_bytes()
        .strip_prefix(prefix.as_bytes())
        .map(OsStr::from_bytes)
}

#[cfg(not(unix))]
fn strip_flag_prefix<'a>(arg: &'a OsStr, prefix: &str) -> Option<&'a OsStr> {
    arg.to_str()
        .and_then(|s| s.strip_prefix(prefix))
        .map(OsStr::new)
}

#[cfg(unix)]
fn os_eq(arg: &OsStr, expected: &str) -> bool {
    arg.as_bytes() == expected.as_bytes()
}

#[cfg(not(unix))]
fn os_eq(arg: &OsStr, expected: &str) -> bool {
    arg.to_str() == Some(expected)
}

fn require_utf8(flag: &str, val: &OsStr) -> Result<String, String> {
    val.to_str()
        .map(ToOwned::to_owned)
        .ok_or_else(|| format!("{flag} must be valid UTF-8"))
}

/// Validates `--entry`: must be a non-empty relative POSIX path with no leading `/`,
/// no `\` or NUL byte, and no empty, `.` or `..` segments.
pub fn validate_entry_path(value: &str) -> Result<String, String> {
    if value.is_empty() {
        return Err("--entry must not be empty".into());
    }
    if value.starts_with('/') || value.contains('\\') || value.contains('\0') {
        return Err(format!("--entry {value:?} must be a relative POSIX path"));
    }
    for seg in value.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return Err(format!(
                "--entry {value:?} must not contain empty, '.' or '..' segments"
            ));
        }
    }
    Ok(value.to_string())
}

/// Parses `argv[1..]` for `openbryo-launch`.
pub fn parse_args(args: &[OsString], env: EnvConfig) -> Result<CommandAction, String> {
    let first = match args.first() {
        Some(a) => a,
        None => return Err(format!("missing subcommand\n{USAGE}")),
    };

    if os_eq(first, "-h") || os_eq(first, "--help") {
        return Ok(CommandAction::Help);
    }
    if os_eq(first, "-V") || os_eq(first, "--version") {
        return Ok(CommandAction::Version);
    }
    if !os_eq(first, "run") {
        return Err(format!("expected 'run' subcommand, got {first:?}\n{USAGE}"));
    }

    let mut dir: Option<PathBuf> = None;
    let mut entry: Option<String> = None;
    let mut save: Option<PathBuf> = None;
    let mut dry_run = env.dry_run;
    let mut extra_args: Vec<OsString> = Vec::new();

    let rest = &args[1..];
    let mut i = 0;
    while i < rest.len() {
        let arg = &rest[i];
        if os_eq(arg, "--") {
            extra_args.extend(rest[i + 1..].iter().cloned());
            break;
        }
        if os_eq(arg, "-h") || os_eq(arg, "--help") {
            return Ok(CommandAction::Help);
        }
        if os_eq(arg, "--dry-run") {
            dry_run = true;
        } else if let Some(val) = strip_flag_prefix(arg, "--dir=") {
            if val.is_empty() {
                return Err("--dir must not be empty".into());
            }
            dir = Some(PathBuf::from(val));
        } else if os_eq(arg, "--dir") {
            i += 1;
            let val = rest.get(i).ok_or("--dir requires a value")?;
            if val.is_empty() {
                return Err("--dir must not be empty".into());
            }
            dir = Some(PathBuf::from(val));
        } else if let Some(val) = strip_flag_prefix(arg, "--entry=") {
            entry = Some(require_utf8("--entry", val)?);
        } else if os_eq(arg, "--entry") {
            i += 1;
            let val = rest.get(i).ok_or("--entry requires a value")?;
            entry = Some(require_utf8("--entry", val)?);
        } else if let Some(val) = strip_flag_prefix(arg, "--save=") {
            if val.is_empty() {
                return Err("--save must not be empty".into());
            }
            save = Some(PathBuf::from(val));
        } else if os_eq(arg, "--save") {
            i += 1;
            let val = rest.get(i).ok_or("--save requires a value")?;
            if val.is_empty() {
                return Err("--save must not be empty".into());
            }
            save = Some(PathBuf::from(val));
        } else {
            return Err(format!("unexpected argument {arg:?}\n{USAGE}"));
        }
        i += 1;
    }

    let dir = dir
        .or_else(|| env.payload_root.clone())
        .or_else(|| env.app_dir.clone())
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| {
            format!("missing --dir (or GIZLET_PAYLOAD_ROOT / GIZLET_APP_DIR)\n{USAGE}")
        })?;
    let entry_raw = entry.ok_or_else(|| format!("missing --entry\n{USAGE}"))?;
    let entry = validate_entry_path(&entry_raw)?;
    let save = save
        .or_else(|| env.save_dir.clone())
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| format!("missing --save (or GIZLET_SAVE_DIR)\n{USAGE}"))?;

    Ok(CommandAction::Run(RunConfig {
        dir,
        entry,
        save,
        dry_run,
        extra_args,
        env,
    }))
}

/// Returns `true` if `dir` contains `.openbryo/pack.json` or any `*.esm` file (case-insensitive).
pub fn dir_has_game_data(dir: &Path) -> bool {
    if dir.join(".openbryo").join("pack.json").is_file() {
        return true;
    }
    let entries = match fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(_) => return false,
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() && is_esm_path(&path) {
            return true;
        }
    }
    false
}

fn is_esm_path(path: &Path) -> bool {
    path.extension()
        .and_then(OsStr::to_str)
        .map(|ext| ext.eq_ignore_ascii_case("esm"))
        .unwrap_or(false)
}

/// Canonicalizes `candidate` if it exists and verifies it remains inside `canon_dir`.
///
/// Note: on Linux, a bind mount at `<canon_dir>/Data` canonicalizes to `<canon_dir>/Data`,
/// which stays within `canon_dir`. A symlink targeting outside `canon_dir` fails containment.
fn canonical_within_dir(
    canon_dir: &Path,
    candidate: &Path,
    label: &str,
) -> Result<Option<PathBuf>, String> {
    match fs::symlink_metadata(candidate) {
        Ok(_) => {}
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => {
            return Err(format!(
                "{label} ({}) is not accessible: {err}",
                candidate.display()
            ));
        }
    }
    let canon = fs::canonicalize(candidate).map_err(|err| {
        format!(
            "{label} ({}) could not be resolved: {err}",
            candidate.display()
        )
    })?;
    if !canon.starts_with(canon_dir) {
        return Err(format!(
            "{label} resolves outside --dir {} ({})",
            canon_dir.display(),
            canon.display()
        ));
    }
    Ok(Some(canon))
}

/// Resolves the OpenBryo `Data/` directory with TF1 bind-mount priority over
/// `GIZLET_ASSET_GAMEDATA_PATH`, plus optional `.esm` override.
///
/// Candidate order:
/// 1. First path segment of `--entry` under `<canon_dir>` (e.g. `<canon_dir>/Data`)
///    containing `.openbryo/pack.json` or any `*.esm` file.
/// 2. Parent directory of `<canon_dir>/<entry>` if it is an existing regular file
///    staying within `<canon_dir>` (stepping out of `.openbryo/pack.json` if needed).
/// 3. Fallback: `<canon_dir>/Data` if it exists and is a directory within `<canon_dir>`.
/// 4. Fallback: `GIZLET_ASSET_GAMEDATA_PATH` if set and points to an existing directory
///    containing `.openbryo/pack.json` or `*.esm`.
pub fn resolve_data_dir(
    dir: &Path,
    entry: &str,
    asset_gamedata_path: Option<&Path>,
    extra_args: &[OsString],
) -> Result<ResolvedData, String> {
    let canon_dir = fs::canonicalize(dir)
        .map_err(|e| format!("--dir {} is not accessible: {e}", dir.display()))?;
    if !canon_dir.is_dir() {
        return Err(format!("--dir {} is not a directory", dir.display()));
    }

    let mut checked: Vec<String> = Vec::new();

    // Always validate symlink containment for both the first segment and full entry path
    // if they exist under --dir so symlink traversal can never escape --dir.
    let first_seg = entry.split('/').next().unwrap_or(entry);
    let first_cand = canon_dir.join(first_seg);
    let canon_first = canonical_within_dir(&canon_dir, &first_cand, "--entry")?;

    let entry_cand = canon_dir.join(entry);
    let canon_entry = canonical_within_dir(&canon_dir, &entry_cand, "--entry")?;

    let mut resolved: Option<PathBuf> = None;

    // 1. First path segment of --entry under <canon_dir>
    checked.push(first_cand.display().to_string());
    if let Some(ref p) = canon_first {
        if p.is_dir() && dir_has_game_data(p) {
            resolved = Some(p.clone());
        }
    }

    // 2. If <canon_dir>/<entry> is an existing regular file within <canon_dir>, use its parent
    if resolved.is_none() {
        if let Some(ref p) = canon_entry {
            if p.is_file() {
                if let Some(parent) = p.parent() {
                    let candidate = if p
                        .file_name()
                        .and_then(OsStr::to_str)
                        .map(|n| n.eq_ignore_ascii_case("pack.json"))
                        .unwrap_or(false)
                        && parent
                            .file_name()
                            .and_then(OsStr::to_str)
                            .map(|n| n == ".openbryo")
                            .unwrap_or(false)
                    {
                        parent
                            .parent()
                            .filter(|gp| gp.starts_with(&canon_dir))
                            .unwrap_or(parent)
                    } else {
                        parent
                    };
                    if candidate.starts_with(&canon_dir) && candidate.is_dir() {
                        checked.push(candidate.display().to_string());
                        if dir_has_game_data(candidate) {
                            resolved = Some(candidate.to_path_buf());
                        }
                    }
                }
            }
        }
    }

    // 3. Fallback: <canon_dir>/Data
    if resolved.is_none() {
        let data_fallback = canon_dir.join("Data");
        checked.push(data_fallback.display().to_string());
        if let Some(p) = canonical_within_dir(&canon_dir, &data_fallback, "Data")? {
            if p.is_dir() && dir_has_game_data(&p) {
                resolved = Some(p);
            }
        }
    }

    // 4. Fallback: GIZLET_ASSET_GAMEDATA_PATH
    if resolved.is_none() {
        if let Some(env_data) = asset_gamedata_path.filter(|p| !p.as_os_str().is_empty()) {
            checked.push(format!(
                "GIZLET_ASSET_GAMEDATA_PATH={}",
                env_data.display()
            ));
            if env_data.is_dir() {
                let canon_env = fs::canonicalize(env_data).unwrap_or_else(|_| env_data.to_path_buf());
                if dir_has_game_data(&canon_env) {
                    resolved = Some(canon_env);
                }
            }
        }
    }

    let data_dir = match resolved {
        Some(d) if dir_has_game_data(&d) => d,
        _ => {
            return Err(format!(
                "no valid OpenBryo game data (.openbryo/pack.json or *.esm) found for --entry {entry:?}; checked: {}",
                checked.join(", ")
            ));
        }
    };

    let has_packed = data_dir.join(".openbryo").join("pack.json").is_file();
    let esm_override = if !has_packed && !has_flag(extra_args, "--esm") {
        canon_entry.filter(|p| p.is_file() && is_esm_path(p))
    } else {
        None
    };

    Ok(ResolvedData {
        canon_dir,
        data_dir,
        esm_override,
    })
}

/// Creates writable per-app sandbox directories under `--save` (best effort).
pub fn prepare_sandbox_dirs(save: &Path) -> SandboxDirs {
    let _ = fs::create_dir_all(save);
    let save_root = fs::canonicalize(save).unwrap_or_else(|_| save.to_path_buf());
    let dirs = SandboxDirs {
        home: save_root.join("home"),
        tmp: save_root.join("tmp"),
        cache: save_root.join("cache"),
        mesa_cache: save_root.join("cache").join("mesa"),
        config: save_root.join("config"),
        data: save_root.join("data"),
        save_root,
    };
    for dir in [
        &dirs.home,
        &dirs.tmp,
        &dirs.cache,
        &dirs.mesa_cache,
        &dirs.config,
        &dirs.data,
    ] {
        let _ = fs::create_dir_all(dir);
    }
    dirs
}

/// Locates the `openbryo` engine binary in priority order:
/// 1. `$GIZLET_RUNNER_ROOT/bin/openbryo`
/// 2. `$OPENBRYO_BIN`
/// 3. sibling `<exe_dir>/openbryo`
pub fn resolve_openbryo_bin<F>(
    runner_root: Option<&Path>,
    openbryo_bin_env: Option<&Path>,
    self_exe: Option<&Path>,
    is_exec: F,
) -> Result<PathBuf, String>
where
    F: Fn(&Path) -> bool,
{
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(root) = runner_root.filter(|p| !p.as_os_str().is_empty()) {
        candidates.push(root.join("bin").join("openbryo"));
    }
    if let Some(override_bin) = openbryo_bin_env.filter(|p| !p.as_os_str().is_empty()) {
        candidates.push(override_bin.to_path_buf());
    }
    if let Some(exe_dir) = self_exe.and_then(Path::parent) {
        if !exe_dir.as_os_str().is_empty() {
            candidates.push(exe_dir.join("openbryo"));
        }
    }

    for cand in &candidates {
        if is_exec(cand) {
            return Ok(fs::canonicalize(cand).unwrap_or_else(|_| cand.clone()));
        }
    }

    let tried = candidates
        .iter()
        .map(|p| p.display().to_string())
        .collect::<Vec<_>>()
        .join(", ");
    Err(format!(
        "could not locate executable openbryo binary (checked: {tried})"
    ))
}

/// Checks whether `extra_args` already sets `--flag` or `--flag=...`.
pub fn has_flag(extra_args: &[OsString], flag: &str) -> bool {
    let prefix = format!("{flag}=");
    extra_args.iter().any(|a| {
        if let Some(s) = a.to_str() {
            s == flag || s.starts_with(&prefix)
        } else {
            false
        }
    })
}

fn should_suppress_title_screen(extra_args: &[OsString]) -> bool {
    extra_args.iter().any(|a| {
        if let Some(s) = a.to_str() {
            s.starts_with("--test-")
                || s == "--bench-frames"
                || s == "--quick-start"
                || s == "--screenshot"
                || s.starts_with("--screenshot=")
                || s == "--screenshot-ui"
                || s == "--headless"
                || s.starts_with("--headless-")
                || s == "--no-title-screen"
                || s == "--title-screen"
        } else {
            false
        }
    })
}

/// Builds the argument vector passed to `openbryo`.
pub fn build_openbryo_args(resolved: &ResolvedData, save_root: &Path, extra_args: &[OsString]) -> Vec<OsString> {
    let mut args: Vec<OsString> = Vec::with_capacity(16 + extra_args.len());

    args.push(OsString::from("--data"));
    args.push(resolved.data_dir.as_os_str().to_os_string());
    args.push(OsString::from("--save-dir"));
    args.push(save_root.as_os_str().to_os_string());

    if let Some(ref esm) = resolved.esm_override {
        args.push(OsString::from("--esm"));
        args.push(esm.as_os_str().to_os_string());
    }

    if !should_suppress_title_screen(extra_args) {
        args.push(OsString::from("--title-screen"));
    }

    if !has_flag(extra_args, "--lang") {
        args.push(OsString::from("--lang"));
        args.push(OsString::from("auto"));
    }
    if !has_flag(extra_args, "--max-tex") {
        args.push(OsString::from("--max-tex"));
        args.push(OsString::from("512"));
    }
    if !has_flag(extra_args, "--compact-tex") && !has_flag(extra_args, "--no-compact-tex") {
        args.push(OsString::from("--compact-tex"));
    }
    if !has_flag(extra_args, "--width") {
        args.push(OsString::from("--width"));
        args.push(OsString::from("640"));
    }
    if !has_flag(extra_args, "--height") {
        args.push(OsString::from("--height"));
        args.push(OsString::from("480"));
    }

    // Forward extra_args verbatim except launcher-only `--no-title-screen`
    // (which `openbryo` itself does not recognize).
    for arg in extra_args {
        if arg.to_str() == Some("--no-title-screen") {
            continue;
        }
        args.push(arg.clone());
    }

    args
}

/// Builds the sandbox environment overrides applied before execing `openbryo`.
pub fn build_sandbox_env(env_cfg: &EnvConfig, dirs: &SandboxDirs) -> Vec<(String, OsString)> {
    let mut out: Vec<(String, OsString)> = vec![
        ("HOME".into(), dirs.home.as_os_str().to_os_string()),
        ("TMPDIR".into(), dirs.tmp.as_os_str().to_os_string()),
        ("XDG_CACHE_HOME".into(), dirs.cache.as_os_str().to_os_string()),
        ("XDG_CONFIG_HOME".into(), dirs.config.as_os_str().to_os_string()),
        ("XDG_DATA_HOME".into(), dirs.data.as_os_str().to_os_string()),
        (
            "MESA_SHADER_CACHE_DIR".into(),
            dirs.mesa_cache.as_os_str().to_os_string(),
        ),
        (
            "GIZLET_SAVE_DIR".into(),
            dirs.save_root.as_os_str().to_os_string(),
        ),
    ];

    if env_cfg.sdl_videodriver.is_none() {
        out.push(("SDL_VIDEODRIVER".into(), OsString::from("kmsdrm")));
    }
    if env_cfg.sdl_audiodriver.is_none() {
        out.push(("SDL_AUDIODRIVER".into(), OsString::from("alsa")));
    }
    if env_cfg.gizlet_lang.is_none() {
        out.push(("GIZLET_LANG".into(), OsString::from("zh-CN")));
    }
    if env_cfg.sdl_gamecontrollerconfig.is_none() {
        out.push((
            "SDL_GAMECONTROLLERCONFIG".into(),
            OsString::from(FALLBACK_R36S_GAMECONTROLLERCONFIG),
        ));
    }

    out
}

fn join_lib_path(rt1_lib: &Path, existing: Option<&OsStr>) -> OsString {
    let mut out = rt1_lib.as_os_str().to_os_string();
    if let Some(prev) = existing {
        if !prev.is_empty() {
            out.push(":");
            out.push(prev);
        }
    }
    out
}

/// Plans final program + argv + env, selecting Runtime 1 `gizlet-run`, `ld.so`, or direct exec.
pub fn plan_launch<F>(
    cfg: &RunConfig,
    resolved: &ResolvedData,
    dirs: &SandboxDirs,
    openbryo_bin: &Path,
    is_exec: F,
) -> LaunchPlan
where
    F: Fn(&Path) -> bool,
{
    let engine_args = build_openbryo_args(resolved, &dirs.save_root, &cfg.extra_args);
    let env = build_sandbox_env(&cfg.env, dirs);

    let (program, args) = if let Some(ref rt1) = cfg.env.runtime_1 {
        let gizlet_run = rt1.join("bin").join("gizlet-run");
        let ld_so = rt1.join("lib").join("ld-linux-aarch64.so.1");
        if is_exec(&gizlet_run) {
            let mut a = Vec::with_capacity(1 + engine_args.len());
            a.push(openbryo_bin.as_os_str().to_os_string());
            a.extend(engine_args);
            (gizlet_run, a)
        } else if is_exec(&ld_so) {
            let lib_path = join_lib_path(&rt1.join("lib"), cfg.env.ld_library_path.as_deref());
            let mut a = Vec::with_capacity(3 + engine_args.len());
            a.push(OsString::from("--library-path"));
            a.push(lib_path);
            a.push(openbryo_bin.as_os_str().to_os_string());
            a.extend(engine_args);
            (ld_so, a)
        } else {
            (openbryo_bin.to_path_buf(), engine_args)
        }
    } else {
        (openbryo_bin.to_path_buf(), engine_args)
    };

    LaunchPlan {
        program,
        args,
        env,
        current_dir: resolved.canon_dir.clone(),
        data_dir: resolved.data_dir.clone(),
        save_dir: dirs.save_root.clone(),
    }
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                use std::fmt::Write as _;
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Formats `LaunchPlan` as deterministic JSON (zero external crates) for `--dry-run`.
pub fn format_plan_json(plan: &LaunchPlan) -> String {
    let mut out = String::from("{\n");
    out.push_str("  \"program\": ");
    out.push_str(&json_escape(&plan.program.to_string_lossy()));
    out.push_str(",\n  \"args\": [");
    for (idx, arg) in plan.args.iter().enumerate() {
        if idx > 0 {
            out.push_str(", ");
        }
        out.push_str(&json_escape(&arg.to_string_lossy()));
    }
    out.push_str("],\n  \"cwd\": ");
    out.push_str(&json_escape(&plan.current_dir.to_string_lossy()));
    out.push_str(",\n  \"data_dir\": ");
    out.push_str(&json_escape(&plan.data_dir.to_string_lossy()));
    out.push_str(",\n  \"save_dir\": ");
    out.push_str(&json_escape(&plan.save_dir.to_string_lossy()));
    out.push_str(",\n  \"env\": {\n");
    for (idx, (k, v)) in plan.env.iter().enumerate() {
        if idx > 0 {
            out.push_str(",\n");
        }
        out.push_str("    ");
        out.push_str(&json_escape(k));
        out.push_str(": ");
        out.push_str(&json_escape(&v.to_string_lossy()));
    }
    out.push_str("\n  }\n}\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

    fn os(items: &[&str]) -> Vec<OsString> {
        items.iter().map(OsString::from).collect()
    }

    fn make_temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "openbryo-launch-test-{label}-{}-{nanos}-{seq}",
            std::process::id()
        ));
        fs::create_dir_all(&path).unwrap();
        path
    }

    fn env_value<'a>(env: &'a [(String, OsString)], key: &str) -> Option<&'a str> {
        env.iter()
            .rev()
            .find(|(k, _)| k == key)
            .and_then(|(_, v)| v.to_str())
    }

    #[test]
    fn parses_help_version_and_all_run_flag_forms() {
        assert_eq!(
            parse_args(&os(&["--help"]), EnvConfig::default()).unwrap(),
            CommandAction::Help
        );
        assert_eq!(
            parse_args(&os(&["-h"]), EnvConfig::default()).unwrap(),
            CommandAction::Help
        );
        assert_eq!(
            parse_args(&os(&["--version"]), EnvConfig::default()).unwrap(),
            CommandAction::Version
        );
        assert_eq!(
            parse_args(&os(&["-V"]), EnvConfig::default()).unwrap(),
            CommandAction::Version
        );
        assert_eq!(
            parse_args(&os(&["run", "--help"]), EnvConfig::default()).unwrap(),
            CommandAction::Help
        );

        // --flag=value form
        let act1 = parse_args(
            &os(&[
                "run",
                "--dir=/app",
                "--entry=Data/.openbryo/pack.json",
                "--save=/save",
                "--",
                "--lang",
                "en",
                "--cheats",
            ]),
            EnvConfig::default(),
        )
        .unwrap();
        match act1 {
            CommandAction::Run(cfg) => {
                assert_eq!(cfg.dir, PathBuf::from("/app"));
                assert_eq!(cfg.entry, "Data/.openbryo/pack.json");
                assert_eq!(cfg.save, PathBuf::from("/save"));
                assert!(!cfg.dry_run);
                assert_eq!(cfg.extra_args, os(&["--lang", "en", "--cheats"]));
            }
            other => panic!("expected Run, got {other:?}"),
        }

        // --flag value form + --dry-run
        let act2 = parse_args(
            &os(&[
                "run",
                "--dir",
                "/app2",
                "--entry",
                "Data/FalloutNV.esm",
                "--save",
                "/save2",
                "--dry-run",
                "--",
                "--width",
                "1280",
            ]),
            EnvConfig::default(),
        )
        .unwrap();
        match act2 {
            CommandAction::Run(cfg) => {
                assert_eq!(cfg.dir, PathBuf::from("/app2"));
                assert_eq!(cfg.entry, "Data/FalloutNV.esm");
                assert_eq!(cfg.save, PathBuf::from("/save2"));
                assert!(cfg.dry_run);
                assert_eq!(cfg.extra_args, os(&["--width", "1280"]));
            }
            other => panic!("expected Run, got {other:?}"),
        }
    }

    #[test]
    fn rejects_invalid_cli_and_path_traversal_entries() {
        assert!(parse_args(&[], EnvConfig::default()).is_err());
        assert!(parse_args(&os(&["invalid"]), EnvConfig::default()).is_err());
        assert!(parse_args(&os(&["run", "--dir=/a", "--save=/s"]), EnvConfig::default()).is_err());
        assert!(parse_args(&os(&["run", "--entry=Data", "--save=/s"]), EnvConfig::default()).is_err());
        assert!(parse_args(&os(&["run", "--dir=/a", "--entry=Data"]), EnvConfig::default()).is_err());
        assert!(parse_args(&os(&["run", "--dir=", "--entry=Data", "--save=/s"]), EnvConfig::default()).is_err());
        assert!(parse_args(&os(&["run", "--dir=/a", "--entry=Data", "--save="]), EnvConfig::default()).is_err());
        assert!(parse_args(&os(&["run", "--dir=/a", "--entry=Data", "--save=/s", "--unknown"]), EnvConfig::default()).is_err());

        for bad in [
            "",
            "/",
            "/etc/passwd",
            "/Data/FalloutNV.esm",
            ".",
            "./Data",
            "..",
            "../Data",
            "Data/..",
            "Data/../etc/passwd",
            "Data/./FalloutNV.esm",
            "Data/.",
            "Data//FalloutNV.esm",
            "Data/",
            "Data\\FalloutNV.esm",
            "Data/bad\0.esm",
        ] {
            assert!(
                validate_entry_path(bad).is_err(),
                "expected validate_entry_path to reject {bad:?}"
            );
            assert!(
                parse_args(
                    &os(&["run", "--dir=/a", &format!("--entry={bad}"), "--save=/s"]),
                    EnvConfig::default()
                )
                .is_err(),
                "expected parse_args to reject --entry={bad:?}"
            );
        }

        for good in [
            "Data",
            "Data/.openbryo/pack.json",
            "Data/FalloutNV.esm",
            "FalloutNV.esm",
            "sub/Data/MyGame.ESM",
        ] {
            assert_eq!(validate_entry_path(good).unwrap(), good);
        }
    }

    #[test]
    fn resolves_packed_and_raw_data_dirs_and_esm_override() {
        let root = make_temp_dir("resolve");
        let packed_app = root.join("packed_app");
        fs::create_dir_all(packed_app.join("Data/.openbryo")).unwrap();
        fs::write(packed_app.join("Data/.openbryo/pack.json"), b"{}").unwrap();
        fs::write(packed_app.join("Data/FalloutNV.esm"), b"TES4").unwrap();

        // Packed dataset: resolves Data/, does NOT pass --esm even if entry is .esm
        let res_packed = resolve_data_dir(&packed_app, "Data/.openbryo/pack.json", None, &[]).unwrap();
        assert_eq!(res_packed.data_dir, fs::canonicalize(packed_app.join("Data")).unwrap());
        assert_eq!(res_packed.esm_override, None);

        let res_packed_esm = resolve_data_dir(&packed_app, "Data/FalloutNV.esm", None, &[]).unwrap();
        assert_eq!(res_packed_esm.data_dir, fs::canonicalize(packed_app.join("Data")).unwrap());
        assert_eq!(res_packed_esm.esm_override, None);

        // Raw dataset (no pack.json): resolves Data/ and passes --esm <canon_entry>
        let raw_app = root.join("raw_app");
        fs::create_dir_all(raw_app.join("Data")).unwrap();
        fs::write(raw_app.join("Data/Custom.ESM"), b"TES4").unwrap();

        let res_raw = resolve_data_dir(&raw_app, "Data/Custom.ESM", None, &[]).unwrap();
        let canon_raw_data = fs::canonicalize(raw_app.join("Data")).unwrap();
        assert_eq!(res_raw.data_dir, canon_raw_data);
        assert_eq!(res_raw.esm_override, Some(canon_raw_data.join("Custom.ESM")));

        // Raw dataset with explicit --esm in extra_args suppresses duplicate --esm override
        let res_raw_override = resolve_data_dir(
            &raw_app,
            "Data/Custom.ESM",
            None,
            &os(&["--esm", "/other/Alt.esm"]),
        )
        .unwrap();
        assert_eq!(res_raw_override.esm_override, None);

        // Nested file entry uses Step 2 parent directory
        let nested_app = root.join("nested_app");
        fs::create_dir_all(nested_app.join("content/game")).unwrap();
        fs::write(nested_app.join("content/game/Main.esm"), b"TES4").unwrap();
        let res_nested = resolve_data_dir(&nested_app, "content/game/Main.esm", None, &[]).unwrap();
        let canon_nested = fs::canonicalize(nested_app.join("content/game")).unwrap();
        assert_eq!(res_nested.data_dir, canon_nested);
        assert_eq!(res_nested.esm_override, Some(canon_nested.join("Main.esm")));

        // Missing game data fails with clear diagnostic
        let empty_app = root.join("empty_app");
        fs::create_dir_all(empty_app.join("Data")).unwrap();
        let err = resolve_data_dir(&empty_app, "Data/.openbryo/pack.json", None, &[]).unwrap_err();
        assert!(
            err.contains("pack.json") && err.contains("*.esm"),
            "unexpected error: {err}"
        );

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn tf1_dir_data_takes_priority_over_gizlet_asset_gamedata_path() {
        let root = make_temp_dir("tf1-priority");
        let app_view = root.join("run/gizlet-app-view/io.example.game");
        let tf1_path = root.join("media/tf1/apps/io.example.game/Data");
        fs::create_dir_all(app_view.join("Data/.openbryo")).unwrap();
        fs::write(app_view.join("Data/.openbryo/pack.json"), b"{}").unwrap();
        fs::create_dir_all(tf1_path.join(".openbryo")).unwrap();
        fs::write(tf1_path.join(".openbryo/pack.json"), b"{}").unwrap();

        // Even when GIZLET_ASSET_GAMEDATA_PATH points to an existing directory on TF1,
        // --dir/Data (the overlay view bind mount) MUST win.
        let res = resolve_data_dir(
            &app_view,
            "Data/.openbryo/pack.json",
            Some(&tf1_path),
            &[],
        )
        .unwrap();
        assert_eq!(res.data_dir, fs::canonicalize(app_view.join("Data")).unwrap());
        assert_ne!(res.data_dir, fs::canonicalize(&tf1_path).unwrap());

        // When --dir has no Data/, GIZLET_ASSET_GAMEDATA_PATH works as fallback (Step 4).
        let bare_view = root.join("bare_app");
        fs::create_dir_all(&bare_view).unwrap();
        let res_fb = resolve_data_dir(
            &bare_view,
            "Data/.openbryo/pack.json",
            Some(&tf1_path),
            &[],
        )
        .unwrap();
        assert_eq!(res_fb.data_dir, fs::canonicalize(&tf1_path).unwrap());

        fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlink_escape_outside_app_dir() {
        use std::os::unix::fs::symlink;

        let root = make_temp_dir("symlink");
        let app = root.join("app");
        let outside = root.join("outside_data");
        fs::create_dir_all(&app).unwrap();
        fs::create_dir_all(outside.join(".openbryo")).unwrap();
        fs::write(outside.join(".openbryo/pack.json"), b"{}").unwrap();
        symlink(&outside, app.join("Data")).unwrap();

        let err = resolve_data_dir(&app, "Data/.openbryo/pack.json", None, &[]).unwrap_err();
        assert!(err.contains("outside"), "expected outside error, got: {err}");

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn title_screen_suppression_and_flag_override_deduplication() {
        let resolved = ResolvedData {
            canon_dir: PathBuf::from("/app"),
            data_dir: PathBuf::from("/app/Data"),
            esm_override: None,
        };
        let save = Path::new("/save");

        // Default handheld invocation includes --title-screen and all handheld defaults
        let default_args = build_openbryo_args(&resolved, save, &[]);
        assert_eq!(
            default_args,
            os(&[
                "--data",
                "/app/Data",
                "--save-dir",
                "/save",
                "--title-screen",
                "--lang",
                "auto",
                "--max-tex",
                "512",
                "--compact-tex",
                "--width",
                "640",
                "--height",
                "480",
            ])
        );

        let bench = build_openbryo_args(&resolved, save, &os(&["--bench-frames", "300"]));
        assert!(!bench.contains(&OsString::from("--title-screen")));
        assert!(bench.ends_with(&os(&["--bench-frames", "300"])));

        // --test-* suppresses --title-screen
        let test_args = build_openbryo_args(&resolved, save, &os(&["--test-rpg"]));
        assert!(!test_args.contains(&OsString::from("--title-screen")));
        assert!(test_args.contains(&OsString::from("--test-rpg")));

        // --screenshot suppresses --title-screen
        let shot_args = build_openbryo_args(&resolved, save, &os(&["--screenshot", "/tmp/out.ppm"]));
        assert!(!shot_args.contains(&OsString::from("--title-screen")));

        // --headless / --headless-stats suppresses --title-screen
        let hl_args = build_openbryo_args(&resolved, save, &os(&["--headless-stats"]));
        assert!(!hl_args.contains(&OsString::from("--title-screen")));
        let hl2_args = build_openbryo_args(&resolved, save, &os(&["--headless"]));
        assert!(!hl2_args.contains(&OsString::from("--title-screen")));

        // --no-title-screen suppresses --title-screen AND is consumed (not forwarded to openbryo)
        let notitle_args = build_openbryo_args(&resolved, save, &os(&["--no-title-screen", "--cheats"]));
        assert!(!notitle_args.contains(&OsString::from("--title-screen")));
        assert!(!notitle_args.contains(&OsString::from("--no-title-screen")));
        assert!(notitle_args.contains(&OsString::from("--cheats")));

        // Overriding handheld defaults avoids duplicating any overridden flag
        let custom_args = build_openbryo_args(
            &resolved,
            save,
            &os(&[
                "--lang",
                "en",
                "--max-tex",
                "1024",
                "--no-compact-tex",
                "--width",
                "1280",
                "--height",
                "720",
            ]),
        );
        assert_eq!(
            custom_args,
            os(&[
                "--data",
                "/app/Data",
                "--save-dir",
                "/save",
                "--title-screen",
                "--lang",
                "en",
                "--max-tex",
                "1024",
                "--no-compact-tex",
                "--width",
                "1280",
                "--height",
                "720",
            ])
        );
    }

    #[test]
    fn sandbox_dirs_and_env_respect_caller_overrides() {
        let root = make_temp_dir("sandbox");
        let save = root.join("saves/io.example.game");
        let dirs = prepare_sandbox_dirs(&save);
        assert!(dirs.home.is_dir());
        assert!(dirs.tmp.is_dir());
        assert!(dirs.cache.is_dir());
        assert!(dirs.mesa_cache.is_dir());
        assert!(dirs.config.is_dir());
        assert!(dirs.data.is_dir());

        // When SDL/GIZLET env vars are unset, defaults are populated
        let env_defaults = build_sandbox_env(&EnvConfig::default(), &dirs);
        assert_eq!(env_value(&env_defaults, "HOME"), Some(dirs.home.to_str().unwrap()));
        assert_eq!(env_value(&env_defaults, "TMPDIR"), Some(dirs.tmp.to_str().unwrap()));
        assert_eq!(
            env_value(&env_defaults, "XDG_CACHE_HOME"),
            Some(dirs.cache.to_str().unwrap())
        );
        assert_eq!(
            env_value(&env_defaults, "XDG_CONFIG_HOME"),
            Some(dirs.config.to_str().unwrap())
        );
        assert_eq!(
            env_value(&env_defaults, "XDG_DATA_HOME"),
            Some(dirs.data.to_str().unwrap())
        );
        assert_eq!(
            env_value(&env_defaults, "MESA_SHADER_CACHE_DIR"),
            Some(dirs.mesa_cache.to_str().unwrap())
        );
        assert_eq!(
            env_value(&env_defaults, "GIZLET_SAVE_DIR"),
            Some(dirs.save_root.to_str().unwrap())
        );
        assert_eq!(env_value(&env_defaults, "SDL_VIDEODRIVER"), Some("kmsdrm"));
        assert_eq!(env_value(&env_defaults, "SDL_AUDIODRIVER"), Some("alsa"));
        assert_eq!(env_value(&env_defaults, "GIZLET_LANG"), Some("zh-CN"));
        assert_eq!(
            env_value(&env_defaults, "SDL_GAMECONTROLLERCONFIG"),
            Some(FALLBACK_R36S_GAMECONTROLLERCONFIG)
        );

        // When Launcher already sets SDL_GAMECONTROLLERCONFIG / GIZLET_LANG / SDL_*,
        // openbryo-launch does NOT overwrite them!
        let inherited = EnvConfig {
            sdl_videodriver: Some(OsString::from("wayland")),
            sdl_audiodriver: Some(OsString::from("pipewire")),
            gizlet_lang: Some(OsString::from("en")),
            sdl_gamecontrollerconfig: Some(OsString::from("custom-swapped-ab")),
            ..EnvConfig::default()
        };
        let env_preserved = build_sandbox_env(&inherited, &dirs);
        assert_eq!(env_value(&env_preserved, "SDL_VIDEODRIVER"), None);
        assert_eq!(env_value(&env_preserved, "SDL_AUDIODRIVER"), None);
        assert_eq!(env_value(&env_preserved, "GIZLET_LANG"), None);
        assert_eq!(env_value(&env_preserved, "SDL_GAMECONTROLLERCONFIG"), None);

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn binary_and_runtime_1_loader_resolution_follow_priority() {
        let bin1 = resolve_openbryo_bin(
            Some(Path::new("/mnt/runner")),
            Some(Path::new("/override/openbryo")),
            Some(Path::new("/pkg/bin/launch")),
            |p| p == Path::new("/mnt/runner/bin/openbryo") || p == Path::new("/override/openbryo"),
        )
        .unwrap();
        assert_eq!(bin1, PathBuf::from("/mnt/runner/bin/openbryo"));

        let bin2 = resolve_openbryo_bin(
            Some(Path::new("/mnt/runner")),
            Some(Path::new("/override/openbryo")),
            Some(Path::new("/pkg/bin/launch")),
            |p| p == Path::new("/override/openbryo") || p == Path::new("/pkg/bin/openbryo"),
        )
        .unwrap();
        assert_eq!(bin2, PathBuf::from("/override/openbryo"));

        let bin3 = resolve_openbryo_bin(
            None,
            None,
            Some(Path::new("/pkg/bin/launch")),
            |p| p == Path::new("/pkg/bin/openbryo"),
        )
        .unwrap();
        assert_eq!(bin3, PathBuf::from("/pkg/bin/openbryo"));

        assert!(resolve_openbryo_bin(None, None, None, |_| false).is_err());

        // Loader selection: gizlet-run > ld-linux-aarch64.so.1 > direct exec
        let resolved = ResolvedData {
            canon_dir: PathBuf::from("/app"),
            data_dir: PathBuf::from("/app/Data"),
            esm_override: None,
        };
        let dirs = SandboxDirs {
            save_root: PathBuf::from("/save"),
            home: PathBuf::from("/save/home"),
            tmp: PathBuf::from("/save/tmp"),
            cache: PathBuf::from("/save/cache"),
            mesa_cache: PathBuf::from("/save/cache/mesa"),
            config: PathBuf::from("/save/config"),
            data: PathBuf::from("/save/data"),
        };
        let cfg = RunConfig {
            dir: PathBuf::from("/app"),
            entry: "Data/.openbryo/pack.json".into(),
            save: PathBuf::from("/save"),
            dry_run: true,
            extra_args: Vec::new(),
            env: EnvConfig {
                runtime_1: Some(PathBuf::from("/rt1")),
                ..EnvConfig::default()
            },
        };

        let p_gizlet_run = plan_launch(&cfg, &resolved, &dirs, Path::new("/mnt/bin/openbryo"), |p| {
            p == Path::new("/rt1/bin/gizlet-run") || p == Path::new("/rt1/lib/ld-linux-aarch64.so.1")
        });
        assert_eq!(p_gizlet_run.program, PathBuf::from("/rt1/bin/gizlet-run"));
        assert_eq!(p_gizlet_run.args[0], OsString::from("/mnt/bin/openbryo"));

        let p_ldso = plan_launch(&cfg, &resolved, &dirs, Path::new("/mnt/bin/openbryo"), |p| {
            p == Path::new("/rt1/lib/ld-linux-aarch64.so.1")
        });
        assert_eq!(p_ldso.program, PathBuf::from("/rt1/lib/ld-linux-aarch64.so.1"));
        assert_eq!(p_ldso.args[0], OsString::from("--library-path"));
        assert_eq!(p_ldso.args[1], OsString::from("/rt1/lib"));
        assert_eq!(p_ldso.args[2], OsString::from("/mnt/bin/openbryo"));

        let p_direct = plan_launch(&cfg, &resolved, &dirs, Path::new("/mnt/bin/openbryo"), |_| false);
        assert_eq!(p_direct.program, PathBuf::from("/mnt/bin/openbryo"));
        assert_eq!(p_direct.args[0], OsString::from("--data"));
    }
}
