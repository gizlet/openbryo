//! Commit only complete files. Recovery is read-only and never promotes a temporary file.

use super::{SaveData, SAVE_FORMAT_VERSION};
use game_kit_pack::json::{self, Value};
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

// Optional metadata on disk only. Older v15 readers ignore it, and we still accept
// unsealed legacy files. Cover the exact bytes before the last field so even a torn
// write that happens to parse as valid JSON is detected.
const CHECKSUM_FIELD: &str = ",\n  \"fnv1a64\": \"";

fn checksum(bytes: &str) -> u64 {
    bytes.bytes().fold(0xcbf29ce484222325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3)
    })
}

pub(super) fn verify(text: &str, value: &Value) -> Result<(), String> {
    let Some((payload, _)) = text.rsplit_once(CHECKSUM_FIELD) else {
        return Err("invalid save checksum field".into());
    };
    if value.as_str() != Some(&format!("{:016x}", checksum(payload))) {
        return Err("save checksum mismatch".into());
    }
    Ok(())
}

pub(super) fn generations(path: &Path) -> [PathBuf; 2] {
    let mut backup = path.as_os_str().to_owned();
    backup.push(".bak");
    [path.to_owned(), PathBuf::from(backup)]
}

fn read_bytes(path: &Path) -> io::Result<Option<(Vec<u8>, SystemTime)>> {
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
        Ok(meta) if meta.is_file() => Ok(Some((
            fs::read(path)?,
            meta.modified().unwrap_or(UNIX_EPOCH),
        ))),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected a regular save file",
        )),
    }
}

fn decode(bytes: &[u8]) -> Result<SaveData, String> {
    SaveData::from_json(std::str::from_utf8(bytes).map_err(|e| e.to_string())?)
}

pub(super) struct SavedFile {
    pub data: SaveData,
    pub path: PathBuf,
    pub modified: SystemTime,
}

/// Try committed generations in order. Only report an empty slot if every file was absent.
pub(super) fn read(paths: impl IntoIterator<Item = PathBuf>) -> Result<Option<SavedFile>, String> {
    let mut first_error = None;
    for path in paths {
        let error = match read_bytes(&path) {
            Ok(None) => continue,
            Ok(Some((bytes, modified))) => match decode(&bytes) {
                Ok(data) => {
                    return Ok(Some(SavedFile {
                        data,
                        path,
                        modified,
                    }))
                }
                Err(e) => e,
            },
            Err(e) => e.to_string(),
        };
        first_error.get_or_insert_with(|| format!("cannot load {}: {error}", path.display()));
    }
    match first_error {
        Some(e) => Err(e),
        None => Ok(None),
    }
}

pub(super) fn write(path: &Path, data: &SaveData) -> Result<(), String> {
    let mut text = data.to_json();
    let body = text.strip_suffix("\n}\n").ok_or("invalid save encoding")?;
    let tag = checksum(body);
    text.truncate(body.len());
    text.push_str(&format!("{CHECKSUM_FIELD}{tag:016x}\"\n}}\n"));
    // Reject invalid runtime state (e.g. NaN) before touching either generation.
    SaveData::from_json(&text)?;
    let [_, backup] = generations(path);
    let previous = read_bytes(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    if let Some((bytes, modified)) = previous {
        match decode(&bytes) {
            Ok(_) => replace(&backup, &bytes, Some(modified))?,
            Err(e) => {
                // Never rotate a torn primary over a good backup or downgrade a future save.
                let future = std::str::from_utf8(&bytes)
                    .ok()
                    .and_then(|s| json::parse_str(s).ok())
                    .and_then(|v| v.get("version")?.as_u64())
                    .is_some_and(|v| v > u64::from(SAVE_FORMAT_VERSION));
                if future || read([backup])?.is_none() {
                    return Err(format!("refusing to overwrite {}: {e}", path.display()));
                }
            }
        }
    }
    replace(path, text.as_bytes(), None)
}

/// Sync the staged file in the destination directory, then atomically replace the
/// destination. Never fall back to truncating a live file when rename fails.
fn replace(path: &Path, bytes: &[u8], modified: Option<SystemTime>) -> Result<(), String> {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let dir = path
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let (tmp, mut file) = loop {
        let seq = NEXT.fetch_add(1, Ordering::Relaxed);
        let tmp = dir.join(format!(".openbryo-{}-{seq}.tmp", std::process::id()));
        match File::create_new(&tmp) {
            Ok(file) => break (tmp, file),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("cannot stage {}: {e}", path.display())),
        }
    };
    let commit = || -> io::Result<()> {
        file.write_all(bytes)?;
        if let Some(t) = modified {
            file.set_modified(t)?; // Preserve the time of legacy saves without a timestamp.
        }
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp, path)?;
        #[cfg(unix)]
        File::open(dir)?.sync_all()?;
        Ok(())
    };
    commit().map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("cannot commit {}: {e}", path.display())
    })
}
