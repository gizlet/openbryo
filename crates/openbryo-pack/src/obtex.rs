//! O(1) indexed mip-chained ETC2 texture archive (`textures.obtex`) backed by
//! [`game_kit_pack::texpack`], preserving the `OBTEX01\0` magic, schema version
//! window, and Gamebryo backslash VFS path normalization.

use std::path::Path;

use game_kit_pack::texpack::TexPackSpec;
use openbryo_formats::{normalize_vfs_path, Result};

pub use game_kit_pack::texpack::TextureEntryMeta;

use crate::etc2::EncodedEtc2Texture;
use crate::{MIN_COMPAT_PACK_SCHEMA_VERSION, PACK_SCHEMA_VERSION};

const OBTEX_SPEC: TexPackSpec = TexPackSpec {
    magic: *b"OBTEX01\0",
    write_version: PACK_SCHEMA_VERSION,
    min_read_version: MIN_COMPAT_PACK_SCHEMA_VERSION,
    max_read_version: PACK_SCHEMA_VERSION,
};

/// Write a collection of `(vfs_path, EncodedEtc2Texture)` into `textures.obtex`.
/// Returns total written file bytes.
pub fn write_texture_pack<P: AsRef<Path>>(
    path: P,
    entries: Vec<(String, EncodedEtc2Texture)>,
) -> Result<usize> {
    game_kit_pack::texpack::write_texture_pack_with_spec(
        path,
        entries,
        OBTEX_SPEC,
        normalize_vfs_path,
    )
    .map_err(Into::into)
}

/// Thread-safe O(1) random-access reader for `textures.obtex`.
pub struct TexturePack(game_kit_pack::texpack::TexturePack);

impl TexturePack {
    pub fn open<P: AsRef<Path>>(path: P) -> Result<Self> {
        Ok(Self(game_kit_pack::texpack::TexturePack::open_with_spec(
            path, OBTEX_SPEC,
        )?))
    }

    pub fn path(&self) -> &Path {
        self.0.path()
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn get_meta(&self, vfs_path: &str) -> Option<TextureEntryMeta> {
        let norm = normalize_vfs_path(vfs_path);
        self.0.get_meta_exact(&norm)
    }

    /// Read a single mip-chained ETC2 texture in O(1) via pread (safe for parallel threads).
    pub fn read(&self, vfs_path: &str) -> Result<EncodedEtc2Texture> {
        let norm = normalize_vfs_path(vfs_path);
        self.0.read_exact(&norm).map_err(Into::into)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::etc2::{decode_etc2_rgba, encode_etc2_mipchain, Etc2Format};

    #[test]
    fn obtex_archive_roundtrip_o1_lookup() {
        let dir = std::env::temp_dir().join(format!("openbryo_obtex_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file_path = dir.join("textures.obtex");

        let rgba_a = [200, 120, 40, 255].repeat(16 * 16);
        let mut rgba_b = [40, 200, 90, 255].repeat(8 * 8);
        rgba_b[3] = 0;

        let enc_a = encode_etc2_mipchain(&rgba_a, 16, 16, false);
        let enc_b = encode_etc2_mipchain(&rgba_b, 8, 8, true);

        let written = write_texture_pack(
            &file_path,
            vec![
                ("TEXTURES/Landscape/Sand.DDS".into(), enc_a.clone()),
                ("textures\\plants\\bush.dds".into(), enc_b.clone()),
            ],
        )
        .unwrap();
        assert!(written > 100);

        let pack = TexturePack::open(&file_path).unwrap();
        assert_eq!(pack.len(), 2);

        let got_a = pack.read("textures\\landscape\\sand.dds").unwrap();
        assert_eq!(got_a.format, Etc2Format::Rgb8);
        assert_eq!(got_a.data, enc_a.data);

        let got_b = pack.read("textures/plants/bush.dds").unwrap();
        assert_eq!(got_b.format, Etc2Format::Rgba8Eac);
        let (w, h, m0) = got_b.mip_slice(0).unwrap();
        let dec_b = decode_etc2_rgba(m0, w, h, got_b.format);
        assert_eq!(dec_b[3], 0);
        assert_eq!(dec_b[7], 255);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
