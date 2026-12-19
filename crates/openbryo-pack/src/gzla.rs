//! Thin adapter over [`game_kit_pack::gzla`] pinning OpenBryo's default app id
//! (`io.gizlet.openbryo`) and packed metadata directory (`.openbryo`).

use std::fs;
use std::path::Path;

use openbryo_formats::{FormatError, Result};

pub use game_kit_pack::gzla::{
    crc32_bytes, hex_lower, is_valid_asset_mount, is_valid_asset_name, is_valid_gizlet_id,
    sha256_bytes, sha256_hex, EmittedGzlaPart, GzlaVerifyReport, Sha256, SplitAssetsReport,
    GZLA_ASSET_META_SCHEMA, GZLA_DEFAULT_MAX_PART_MB, GZLA_MAX_ASSETS, GZLA_MAX_ENTRIES,
    GZLA_MAX_PART_BYTES, GZLA_MAX_SPLIT_UNPACKED_BYTES,
};

use crate::PACK_DIR_NAME;

/// Default Gizlet reverse-DNS package identifier for OpenBryo `.gzla` companion packs.
pub const GZLA_DEFAULT_APP_ID: &str = "io.gizlet.openbryo";

/// Configuration for [`split_packed_assets`] (delegates to [`game_kit_pack::gzla::SplitAssetsConfig`]).
#[derive(Clone, Debug)]
pub struct SplitAssetsConfig {
    pub input_dir: std::path::PathBuf,
    pub output_dir: std::path::PathBuf,
    pub max_part_mb: u64,
    pub app_id: String,
    pub prefix: Option<String>,
    pub mount_root: String,
}

impl Default for SplitAssetsConfig {
    fn default() -> Self {
        Self {
            input_dir: std::path::PathBuf::new(),
            output_dir: std::path::PathBuf::new(),
            max_part_mb: GZLA_DEFAULT_MAX_PART_MB,
            app_id: GZLA_DEFAULT_APP_ID.to_string(),
            prefix: None,
            mount_root: "Data".to_string(),
        }
    }
}

/// Pre-split category file/byte breakdown matching `game-kit-pack`'s `.gzla` bucket routing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SplitCategoryBreakdown {
    pub cells_files: usize,
    pub cells_bytes: u64,
    pub voices_files: usize,
    pub voices_bytes: u64,
    pub music_files: usize,
    pub music_bytes: u64,
    pub core_files: usize,
    pub core_bytes: u64,
}

impl SplitCategoryBreakdown {
    pub fn total_files(&self) -> usize {
        self.cells_files + self.voices_files + self.music_files + self.core_files
    }

    pub fn total_bytes(&self) -> u64 {
        self.cells_bytes + self.voices_bytes + self.music_bytes + self.core_bytes
    }

    pub fn format_summary(&self) -> String {
        let mib = |b: u64| b as f64 / (1024.0 * 1024.0);
        format!(
            "cells={} ({:.1} MiB), voices={} ({:.1} MiB), music={} ({:.1} MiB), core={} ({:.1} MiB), total={} ({:.1} MiB)",
            self.cells_files,
            mib(self.cells_bytes),
            self.voices_files,
            mib(self.voices_bytes),
            self.music_files,
            mib(self.music_bytes),
            self.core_files,
            mib(self.core_bytes),
            self.total_files(),
            mib(self.total_bytes()),
        )
    }
}

/// Inspect `input_dir` and compute exact per-category file count and unpacked byte totals.
pub fn scan_split_breakdown(input_dir: &Path) -> Result<SplitCategoryBreakdown> {
    let mut out = SplitCategoryBreakdown::default();
    if !input_dir.is_dir() {
        return Err(FormatError::NotFound(format!(
            "split-assets input directory does not exist: {}",
            input_dir.display()
        )));
    }
    let cells_prefix = format!("{PACK_DIR_NAME}/cells/");
    let vox_prefix = format!("{PACK_DIR_NAME}/voices.");
    let mut stack = vec![input_dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for ent in fs::read_dir(&dir)? {
            let path = ent?.path();
            let meta = fs::symlink_metadata(&path)?;
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                stack.push(path);
                continue;
            }
            if !meta.is_file() {
                continue;
            }
            let Ok(rel) = path.strip_prefix(input_dir) else {
                continue;
            };
            let rel_posix = rel
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/");
            let fname = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if fname == ".DS_Store" || rel_posix == ".gizlet" || rel_posix.starts_with(".gizlet/") {
                continue;
            }
            let low = rel_posix.to_ascii_lowercase();
            let sz = meta.len();
            if rel_posix.starts_with(&cells_prefix) {
                out.cells_files += 1;
                out.cells_bytes += sz;
            } else if rel_posix.starts_with(&vox_prefix) || low.starts_with("sound/") {
                out.voices_files += 1;
                out.voices_bytes += sz;
            } else if low.starts_with("music/") {
                out.music_files += 1;
                out.music_bytes += sz;
            } else {
                out.core_files += 1;
                out.core_bytes += sz;
            }
        }
    }
    Ok(out)
}

pub fn split_packed_assets(cfg: &SplitAssetsConfig) -> Result<SplitAssetsReport> {
    let breakdown = scan_split_breakdown(&cfg.input_dir)?;
    let max_part_bytes = cfg
        .max_part_mb
        .max(1)
        .saturating_mul(1024 * 1024)
        .min(GZLA_MAX_PART_BYTES);
    let est_parts = |bytes: u64, files: usize| -> usize {
        if files == 0 {
            0
        } else {
            (bytes.div_ceil(max_part_bytes) as usize).max(1)
        }
    };
    let min_parts = (est_parts(breakdown.cells_bytes, breakdown.cells_files)
        + est_parts(breakdown.voices_bytes, breakdown.voices_files)
        + est_parts(breakdown.music_bytes, breakdown.music_files)
        + est_parts(breakdown.core_bytes, breakdown.core_files))
    .max(1);
    let min_entries = breakdown.total_files().saturating_add(2 * min_parts);
    if min_entries > GZLA_MAX_ENTRIES {
        return Err(FormatError::InvalidData(format!(
            "split-assets input exceeds Gizlet OS Schema 4 entry limit before packing: {} input files + 2*{} min parts = {} entries > {GZLA_MAX_ENTRIES} max ({}). Avoid --include-empty or pass --pack-sfx.",
            breakdown.total_files(),
            min_parts,
            min_entries,
            breakdown.format_summary()
        )));
    }
    if breakdown.total_bytes() > GZLA_MAX_SPLIT_UNPACKED_BYTES {
        return Err(FormatError::InvalidData(format!(
            "split-assets input exceeds Gizlet OS Schema 4 unpacked size limit: {:.1} MiB > {:.1} MiB ({}). Lower --voice-budget-mb or set --include-music compact/none.",
            breakdown.total_bytes() as f64 / (1024.0 * 1024.0),
            GZLA_MAX_SPLIT_UNPACKED_BYTES as f64 / (1024.0 * 1024.0),
            breakdown.format_summary()
        )));
    }
    let inner = game_kit_pack::gzla::SplitAssetsConfig {
        input_dir: cfg.input_dir.clone(),
        output_dir: cfg.output_dir.clone(),
        max_part_mb: cfg.max_part_mb,
        app_id: cfg.app_id.clone(),
        prefix: cfg.prefix.clone(),
        mount_root: cfg.mount_root.clone(),
        pack_dir_name: PACK_DIR_NAME.to_string(),
    };
    Ok(game_kit_pack::gzla::split_packed_assets(&inner)?)
}

pub fn verify_gzla_archive(path: &Path) -> Result<GzlaVerifyReport> {
    Ok(game_kit_pack::gzla::verify_gzla_archive(path)?)
}

pub fn extract_gzla_into_app_root(gzla_path: &Path, app_root: &Path) -> Result<usize> {
    Ok(game_kit_pack::gzla::extract_gzla_into_app_root(gzla_path, app_root)?)
}
