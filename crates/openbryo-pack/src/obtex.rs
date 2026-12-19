//! O(1) indexed mip-chained ETC2 texture archive (`textures.obtex` + optional numbered shards
//! `textures-2.obtex`, `textures-3.obtex`, ...) backed by [`game_kit_pack::texpack`], preserving
//! the `OBTEX01\0` magic, schema version window, and Gamebryo backslash VFS path normalization.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use game_kit_pack::texpack::TexPackSpec;
use openbryo_formats::{normalize_vfs_path, FormatError, Result};

pub use game_kit_pack::texpack::TextureEntryMeta;

use crate::etc2::EncodedEtc2Texture;
use crate::{MIN_COMPAT_PACK_SCHEMA_VERSION, PACK_SCHEMA_VERSION};

const OBTEX_SPEC: TexPackSpec = TexPackSpec {
    magic: *b"OBTEX01\0",
    write_version: PACK_SCHEMA_VERSION,
    min_read_version: MIN_COMPAT_PACK_SCHEMA_VERSION,
    max_read_version: PACK_SCHEMA_VERSION,
};

/// Default per-shard byte ceiling (`850 MiB`) so every `textures*.obtex` shard fits comfortably
/// inside a `< 1 GiB` Gizlet Schema 4 `.gzla` split part.
pub const DEFAULT_TEX_SHARD_BYTES: u64 = 850 * 1024 * 1024;

/// Derive the path for shard index `idx` (`0 -> base_path`, `1 -> <stem>-2.<ext>`, ...).
pub fn texture_shard_path(base_path: &Path, shard_idx: usize) -> PathBuf {
    if shard_idx == 0 {
        return base_path.to_path_buf();
    }
    let stem = base_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("textures");
    let ext = base_path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("obtex");
    let fname = format!("{stem}-{}.{ext}", shard_idx + 1);
    match base_path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join(fname),
        _ => PathBuf::from(fname),
    }
}

/// Write a collection of `(vfs_path, EncodedEtc2Texture)` into a single `textures.obtex`.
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

/// Write a collection of `(vfs_path, EncodedEtc2Texture)` across one or more sharded `.obtex`
/// archives (`textures.obtex`, `textures-2.obtex`, ...), auto-rotating before each shard exceeds
/// `max_shard_bytes` (defaults to [`DEFAULT_TEX_SHARD_BYTES`]).
/// Returns `(total_written_bytes, written_shard_paths)`.
pub fn write_texture_pack_sharded<P: AsRef<Path>>(
    base_path: P,
    mut entries: Vec<(String, EncodedEtc2Texture)>,
    max_shard_bytes: Option<u64>,
) -> Result<(usize, Vec<PathBuf>)> {
    let base_path = base_path.as_ref();
    let limit = max_shard_bytes.unwrap_or(DEFAULT_TEX_SHARD_BYTES);
    for (k, _) in &mut entries {
        *k = normalize_vfs_path(k);
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    entries.dedup_by(|a, b| a.0 == b.0);

    // Clean up any stale numbered shards from previous runs before writing.
    for stale_idx in 1..64 {
        let p = texture_shard_path(base_path, stale_idx);
        if p.is_file() {
            let _ = std::fs::remove_file(&p);
        } else if stale_idx > 4 {
            break;
        }
    }

    let mut total_bytes = 0usize;
    let mut written_paths: Vec<PathBuf> = Vec::new();
    let mut cur_shard: Vec<(String, EncodedEtc2Texture)> = Vec::new();
    let mut cur_est_bytes: u64 = 24;

    for (key, tex) in entries {
        // 8-byte alignment + payload + directory entry (4 + key + 22 bytes).
        let entry_est = (tex.data.len() as u64) + 8 + (key.len() as u64) + 26;
        if limit > 0 && !cur_shard.is_empty() && cur_est_bytes + entry_est > limit {
            let shard_path = texture_shard_path(base_path, written_paths.len());
            let sz = write_texture_pack(&shard_path, std::mem::take(&mut cur_shard))?;
            total_bytes += sz;
            written_paths.push(shard_path);
            cur_est_bytes = 24;
        }
        cur_est_bytes += entry_est;
        cur_shard.push((key, tex));
    }

    if !cur_shard.is_empty() || written_paths.is_empty() {
        let shard_path = texture_shard_path(base_path, written_paths.len());
        let sz = write_texture_pack(&shard_path, cur_shard)?;
        total_bytes += sz;
        written_paths.push(shard_path);
    }

    Ok((total_bytes, written_paths))
}

/// Thread-safe O(1) random-access reader across one or more sharded `textures*.obtex` archives.
pub struct TexturePack {
    primary_path: PathBuf,
    shards: Vec<game_kit_pack::texpack::TexturePack>,
    key_to_shard: HashMap<String, usize>,
}

impl TexturePack {
    pub fn open<P: AsRef<Path>>(path: P) -> Result<Self> {
        Self::open_many(&[path.as_ref().to_path_buf()])
    }

    /// Open and merge multiple sharded `.obtex` files (`textures.obtex`, `textures-2.obtex`, ...)
    /// with O(1) shard dispatch. Earlier shards take precedence on duplicate keys.
    pub fn open_many<P: AsRef<Path>>(paths: &[P]) -> Result<Self> {
        let Some(first) = paths.first() else {
            return Err(FormatError::InvalidData("empty .obtex path list".into()));
        };
        let primary_path = first.as_ref().to_path_buf();
        let mut shards = Vec::with_capacity(paths.len());
        let mut key_to_shard = HashMap::new();
        for p in paths {
            let shard = game_kit_pack::texpack::TexturePack::open_with_spec(p, OBTEX_SPEC)?;
            let idx = shards.len();
            key_to_shard.reserve(shard.len());
            for (k, _) in shard.iter_meta() {
                key_to_shard.entry(k.to_string()).or_insert(idx);
            }
            shards.push(shard);
        }
        Ok(Self {
            primary_path,
            shards,
            key_to_shard,
        })
    }

    pub fn path(&self) -> &Path {
        &self.primary_path
    }

    pub fn shard_count(&self) -> usize {
        self.shards.len()
    }

    pub fn len(&self) -> usize {
        self.key_to_shard.len()
    }

    pub fn is_empty(&self) -> bool {
        self.key_to_shard.is_empty()
    }

    pub fn get_meta(&self, vfs_path: &str) -> Option<TextureEntryMeta> {
        let norm = normalize_vfs_path(vfs_path);
        let &shard_idx = self.key_to_shard.get(&norm)?;
        self.shards[shard_idx].get_meta_exact(&norm)
    }

    /// Read a single mip-chained ETC2 texture in O(1) via pread (safe for parallel threads).
    pub fn read(&self, vfs_path: &str) -> Result<EncodedEtc2Texture> {
        let norm = normalize_vfs_path(vfs_path);
        let Some(&shard_idx) = self.key_to_shard.get(&norm) else {
            return Err(FormatError::NotFound(format!("texture not in pack: {norm}")));
        };
        self.shards[shard_idx].read_exact(&norm).map_err(Into::into)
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
        assert_eq!(pack.shard_count(), 1);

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

    #[test]
    fn obtex_multi_shard_roundtrip() {
        let dir = std::env::temp_dir().join(format!("openbryo_obtex_shards_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let base = dir.join("textures.obtex");

        let enc_a = encode_etc2_mipchain(&[210, 100, 30, 255].repeat(16 * 16), 16, 16, false);
        let enc_b = encode_etc2_mipchain(&[30, 180, 120, 255].repeat(16 * 16), 16, 16, false);
        let enc_c = encode_etc2_mipchain(&[90, 60, 220, 255].repeat(16 * 16), 16, 16, true);

        // Tiny 350-byte shard ceiling forces rotation across 3 shards: textures.obtex, textures-2.obtex, textures-3.obtex.
        let (total_bytes, paths) = write_texture_pack_sharded(
            &base,
            vec![
                ("textures/a.dds".into(), enc_a.clone()),
                ("textures/b.dds".into(), enc_b.clone()),
                ("textures/c.dds".into(), enc_c.clone()),
            ],
            Some(350),
        )
        .unwrap();
        assert!(total_bytes > 500);
        assert_eq!(paths.len(), 3);
        assert_eq!(paths[0].file_name().unwrap(), "textures.obtex");
        assert_eq!(paths[1].file_name().unwrap(), "textures-2.obtex");
        assert_eq!(paths[2].file_name().unwrap(), "textures-3.obtex");

        let pack = TexturePack::open_many(&paths).unwrap();
        assert_eq!(pack.shard_count(), 3);
        assert_eq!(pack.len(), 3);
        assert_eq!(pack.read("textures\\a.dds").unwrap().data, enc_a.data);
        assert_eq!(pack.read("textures\\b.dds").unwrap().data, enc_b.data);
        assert_eq!(pack.read("textures\\c.dds").unwrap().data, enc_c.data);
        assert!(pack.get_meta("textures\\c.dds").is_some());
        assert!(pack.read("textures\\missing.dds").is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
