//! Thin adapter over [`game_kit_pack::gzla`] pinning OpenBryo's default app id
//! (`io.gizlet.openbryo`) and packed metadata directory (`.openbryo`).

use std::path::Path;

use openbryo_formats::Result;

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

pub fn split_packed_assets(cfg: &SplitAssetsConfig) -> Result<SplitAssetsReport> {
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
