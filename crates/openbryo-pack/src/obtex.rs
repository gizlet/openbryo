//! O(1) indexed mip-chained ETC2 texture archive (`textures.obtex`).
//!
//! File layout (little-endian):
//! - Header (20 bytes):
//!   - `magic: [u8; 8]` = `b"OBTEX01\0"`
//!   - `version: u32`
//!   - `entry_count: u32`
//!   - `table_offset: u64` (offset of sorted path index table at end of file)
//! - Payload region: contiguous raw mip-chained ETC2 payloads (8-byte aligned)
//! - Sorted directory table at `table_offset`:
//!   - For each entry (sorted by normalized VFS path):
//!     - `path: str` (`u32 len` + UTF-8 bytes)
//!     - `offset: u64`
//!     - `byte_len: u32`
//!     - `width: u32`
//!     - `height: u32`
//!     - `mip_count: u8`
//!     - `format: u8` (`0 = Rgb8`, `1 = Rgba8Eac`)

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

use openbryo_formats::{normalize_vfs_path, FormatError, Result};

use crate::binio::{BinReader, BinWriter};
use crate::etc2::{EncodedEtc2Texture, Etc2Format};
use crate::{is_supported_pack_schema_version, PACK_SCHEMA_VERSION};

const OBTEX_MAGIC: &[u8; 8] = b"OBTEX01\0";
const HEADER_SIZE: usize = 24;

#[derive(Clone, Copy, Debug)]
pub struct TextureEntryMeta {
    pub offset: u64,
    pub byte_len: u32,
    pub width: u32,
    pub height: u32,
    pub mip_count: u8,
    pub format: Etc2Format,
}

/// Write a collection of `(vfs_path, EncodedEtc2Texture)` into `textures.obtex`.
/// Returns total written file bytes.
pub fn write_texture_pack<P: AsRef<Path>>(
    path: P,
    mut entries: Vec<(String, EncodedEtc2Texture)>,
) -> Result<usize> {
    // Normalize and deduplicate deterministically by sorted path.
    for (p, _) in &mut entries {
        *p = normalize_vfs_path(p);
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    entries.dedup_by(|a, b| a.0 == b.0);

    if let Some(parent) = path.as_ref().parent() {
        fs::create_dir_all(parent)?;
    }

    let mut file = File::create(path.as_ref())?;
    // Placeholder header (written back at end once table_offset is known).
    file.write_all(&[0u8; HEADER_SIZE])?;

    let mut cur_offset = HEADER_SIZE as u64;
    let mut table = BinWriter::with_capacity(entries.len() * 64);

    for (norm_path, tex) in &entries {
        // 8-byte align each payload for neat mmap/pread access.
        let pad = ((8 - (cur_offset % 8)) % 8) as usize;
        if pad > 0 {
            file.write_all(&[0u8; 8][..pad])?;
            cur_offset += pad as u64;
        }
        let payload_offset = cur_offset;
        file.write_all(&tex.data)?;
        cur_offset += tex.data.len() as u64;

        table.write_str(norm_path);
        table.write_u64(payload_offset);
        table.write_u32(tex.data.len() as u32);
        table.write_u32(tex.width);
        table.write_u32(tex.height);
        table.write_u8(tex.mip_count);
        table.write_u8(tex.format as u8);
    }

    let table_offset = cur_offset;
    let table_bytes = table.as_bytes();
    file.write_all(table_bytes)?;
    let total_size = table_offset as usize + table_bytes.len();

    // Patch final header at byte 0.
    let mut hdr = BinWriter::with_capacity(HEADER_SIZE);
    hdr.write_bytes(OBTEX_MAGIC);
    hdr.write_u32(PACK_SCHEMA_VERSION);
    hdr.write_u32(entries.len() as u32);
    hdr.write_u64(table_offset);
    write_all_at(&mut file, 0, hdr.as_bytes())?;

    Ok(total_size)
}

/// Thread-safe O(1) random-access reader for `textures.obtex`.
pub struct TexturePack {
    path: PathBuf,
    file: File,
    entries: HashMap<String, TextureEntryMeta>,
}

impl TexturePack {
    pub fn open<P: AsRef<Path>>(path: P) -> Result<Self> {
        let path = path.as_ref().to_path_buf();
        let file = File::open(&path)?;
        let file_len = file.metadata()?.len();
        if file_len < HEADER_SIZE as u64 {
            return Err(FormatError::InvalidData("truncated .obtex header".into()));
        }

        let mut hdr = [0u8; HEADER_SIZE];
        read_exact_at(&file, 0, &mut hdr)?;
        let mut hr = BinReader::new(&hdr);
        let magic = hr.read_array::<8>()?;
        if &magic != OBTEX_MAGIC {
            return Err(FormatError::InvalidData("bad .obtex magic".into()));
        }
        let version = hr.read_u32()?;
        if !is_supported_pack_schema_version(version) {
            return Err(FormatError::Unsupported(format!(
                "unsupported .obtex schema version {version}"
            )));
        }
        let entry_count = hr.read_u32()? as usize;
        let table_offset = hr.read_u64()?;
        if table_offset < HEADER_SIZE as u64 || table_offset > file_len {
            return Err(FormatError::InvalidData("invalid .obtex table offset".into()));
        }

        let table_len = (file_len - table_offset) as usize;
        let mut table_buf = vec![0u8; table_len];
        read_exact_at(&file, table_offset, &mut table_buf)?;

        let mut tr = BinReader::new(&table_buf);
        let mut entries = HashMap::with_capacity(entry_count);
        for _ in 0..entry_count {
            let norm_path = tr.read_str()?;
            let offset = tr.read_u64()?;
            let byte_len = tr.read_u32()?;
            let width = tr.read_u32()?;
            let height = tr.read_u32()?;
            let mip_count = tr.read_u8()?;
            let fmt_raw = tr.read_u8()?;
            let format = Etc2Format::from_u8(fmt_raw).ok_or_else(|| {
                FormatError::InvalidData(format!("invalid Etc2Format tag {fmt_raw}"))
            })?;
            entries.insert(
                norm_path,
                TextureEntryMeta {
                    offset,
                    byte_len,
                    width,
                    height,
                    mip_count,
                    format,
                },
            );
        }

        Ok(Self {
            path,
            file,
            entries,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn get_meta(&self, vfs_path: &str) -> Option<TextureEntryMeta> {
        let norm = normalize_vfs_path(vfs_path);
        self.entries.get(&norm).copied()
    }

    /// Read a single mip-chained ETC2 texture in O(1) via pread (safe for parallel threads).
    pub fn read(&self, vfs_path: &str) -> Result<EncodedEtc2Texture> {
        let norm = normalize_vfs_path(vfs_path);
        let meta = self
            .entries
            .get(&norm)
            .copied()
            .ok_or_else(|| FormatError::NotFound(format!("texture not in .obtex: {norm}")))?;
        let mut data = vec![0u8; meta.byte_len as usize];
        read_exact_at(&self.file, meta.offset, &mut data)?;
        Ok(EncodedEtc2Texture {
            width: meta.width,
            height: meta.height,
            mip_count: meta.mip_count,
            format: meta.format,
            data,
        })
    }
}

#[cfg(unix)]
fn read_exact_at(file: &File, mut offset: u64, mut buf: &mut [u8]) -> std::io::Result<()> {
    use std::os::unix::fs::FileExt;
    while !buf.is_empty() {
        let n = file.read_at(buf, offset)?;
        if n == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "unexpected EOF in .obtex read_at",
            ));
        }
        offset += n as u64;
        buf = &mut buf[n..];
    }
    Ok(())
}

#[cfg(not(unix))]
fn read_exact_at(file: &File, offset: u64, buf: &mut [u8]) -> std::io::Result<()> {
    use std::io::{Read, Seek, SeekFrom};
    let mut cloned = file.try_clone()?;
    cloned.seek(SeekFrom::Start(offset))?;
    cloned.read_exact(buf)
}

fn write_all_at(file: &mut File, offset: u64, buf: &[u8]) -> std::io::Result<()> {
    use std::io::{Seek, SeekFrom};
    file.seek(SeekFrom::Start(offset))?;
    file.write_all(buf)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::etc2::{decode_etc2_rgba, encode_etc2_mipchain};

    #[test]
    fn obtex_archive_roundtrip_o1_lookup() {
        let dir = std::env::temp_dir().join(format!("openbryo_obtex_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let file_path = dir.join("textures.obtex");

        let rgba_a = vec![200, 120, 40, 255].repeat(16 * 16);
        let mut rgba_b = vec![40, 200, 90, 255].repeat(8 * 8);
        rgba_b[3] = 0; // trigger RGBA8 EAC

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
        assert_eq!(got_a.width, 16);
        assert_eq!(got_a.height, 16);
        assert_eq!(got_a.format, Etc2Format::Rgb8);
        assert_eq!(got_a.data, enc_a.data);

        let got_b = pack.read("textures/plants/bush.dds").unwrap();
        assert_eq!(got_b.format, Etc2Format::Rgba8Eac);
        let (w, h, m0) = got_b.mip_slice(0).unwrap();
        let dec_b = decode_etc2_rgba(m0, w, h, got_b.format);
        assert_eq!(dec_b[3], 0);
        assert_eq!(dec_b[7], 255);

        let _ = fs::remove_dir_all(&dir);
    }
}
