//! Offline handheld asset optimizer, binary baking formats (`.obidx`, `.obtex`, `.obcell`,
//! `.obmsh`), pure-Rust ETC2 RGB8/RGBA8 EAC texture codec, and UV-preserving cell-LOD pipeline.

pub mod binio;
pub mod etc2;
pub mod manifest;
pub mod obanim;
pub mod obcell;
pub mod obidx;
pub mod obmsh;
pub mod obtex;
pub mod obvid;
pub mod obvox;
pub mod optimize;
pub mod packer;
pub mod runtime;

pub const PACK_SCHEMA_VERSION: u32 = 13;
pub const PACK_DIR_NAME: &str = ".openbryo";
