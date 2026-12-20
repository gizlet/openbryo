//! Optional private packs for the command-line compatibility checks.
use openbryo_pack::runtime::PackedDataset;
use std::{env, path::PathBuf};

/// A missing setting means no sample was supplied. A bad setting is a failure.
pub(crate) fn open(version: u32) -> Result<Option<PackedDataset>, String> {
    let key = format!("OPENBRYO_PACK_V{version}");
    let value = env::var_os(&key).or_else(|| match version {
        25 => env::var_os("OPENBRYO_M11_LEGACY_PACK"),
        _ => None,
    });
    let Some(dir) = value.map(PathBuf::from) else {
        return Ok(None);
    };
    if !dir.is_dir() {
        return Err(format!(
            "{key} must point to a directory with a v{version} pack"
        ));
    }
    let pack = PackedDataset::try_open(&dir)
        .map_err(|e| format!("{key} failed to open: {e}"))?
        .ok_or_else(|| format!("{key} contains no packed dataset"))?;
    let actual = pack.manifest().version;
    if actual != version {
        return Err(format!("{key} expected v{version}, found v{actual}"));
    }
    Ok(Some(pack))
}
