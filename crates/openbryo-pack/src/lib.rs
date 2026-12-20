//! Offline handheld asset optimizer, binary baking formats (`.obidx`, `.obtex`, `.obcell`,
//! `.obmsh`), pure-Rust ETC2 RGB8/RGBA8 EAC texture codec, and UV-preserving cell-LOD pipeline.

pub mod activation;
pub mod binio;
pub mod destruction;
pub mod dialogue_areas;
pub mod door_bases;
pub use game_kit_pack::etc2;
pub mod gzla;
mod inflate;
pub mod manifest;
pub mod obanim;
pub mod obcell;
pub mod obfp;
pub mod obidx;
pub mod oblod;
pub mod obmsh;
pub mod obstm;
pub mod obtex;
pub mod obvid;
pub mod obvox;
pub mod optimize;
pub mod package_dialogue;
pub mod packer;
pub mod patrol;
pub mod runtime;
pub mod shared_infos;

pub const PACK_SCHEMA_VERSION: u32 = 35;
/// Minimum backward-compatible packed schema version still decoded cleanly by runtime loaders.
pub const MIN_COMPAT_PACK_SCHEMA_VERSION: u32 = 13;
pub const PACK_DIR_NAME: &str = ".openbryo";

#[inline]
pub fn is_supported_pack_schema_version(version: u32) -> bool {
    (MIN_COMPAT_PACK_SCHEMA_VERSION..=PACK_SCHEMA_VERSION).contains(&version)
}
