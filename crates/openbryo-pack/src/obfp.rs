//! Compact zlib-compressed raw-NIF archive (`fp_nifs.obfp`) for 1st-person arms, armor sleeves,
//! `BIPL` gloves, and Pip-Boy 3000 so `--mode standalone` packs render full 1st-person skinned
//! viewmodels without needing raw `.bsa` archives on disk.

use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::Path;

use flate2::write::ZlibEncoder;
use flate2::{Compression, Decompress, FlushDecompress};

use openbryo_formats::{normalize_vfs_path, FormatError, Result};

use crate::binio::{BinReader, BinWriter};
use crate::{is_supported_pack_schema_version, PACK_SCHEMA_VERSION};

const OBFP_MAGIC: &[u8; 8] = b"OBFP01\0\0";
const MAX_NIF_UNCOMPRESSED_BYTES: usize = 32 * 1024 * 1024;

#[derive(Clone, Debug)]
struct CompressedNifEntry {
    uncompressed_len: u32,
    compressed: Vec<u8>,
}

/// In-memory lookup table of zlib-compressed raw 1st-person NIF files.
#[derive(Clone, Debug, Default)]
pub struct FirstPersonNifPack {
    entries: HashMap<String, CompressedNifEntry>,
}

impl FirstPersonNifPack {
    pub fn open<P: AsRef<Path>>(path: P) -> Result<Self> {
        let bytes = fs::read(path.as_ref())?;
        Self::decode(&bytes)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = BinReader::new(bytes);
        let magic = r.read_array::<8>()?;
        if &magic != OBFP_MAGIC {
            return Err(FormatError::InvalidData("bad .obfp magic".into()));
        }
        let version = r.read_u32()?;
        if !is_supported_pack_schema_version(version) {
            return Err(FormatError::Unsupported(format!(
                "unsupported .obfp schema version {version}"
            )));
        }
        let count = r.read_u32()? as usize;
        let mut entries = HashMap::with_capacity(count.min(4096));
        for _ in 0..count {
            let norm = r.read_str()?;
            let uncompressed_len = r.read_u32()?;
            let compressed_len = r.read_u32()? as usize;
            let comp = r.read_slice(compressed_len)?.to_vec();
            entries.insert(
                norm,
                CompressedNifEntry {
                    uncompressed_len,
                    compressed: comp,
                },
            );
        }
        Ok(Self { entries })
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn contains(&self, vfs_path: &str) -> bool {
        let norm = normalize_vfs_path(vfs_path);
        self.entries.contains_key(&norm)
    }

    /// Inflate and return the raw NIF bytes for `vfs_path` on demand.
    pub fn get_bytes(&self, vfs_path: &str) -> Option<Vec<u8>> {
        let norm = normalize_vfs_path(vfs_path);
        let ent = self.entries.get(&norm)?;
        let cap = ent.uncompressed_len as usize;
        if cap == 0 || cap > MAX_NIF_UNCOMPRESSED_BYTES {
            return None;
        }
        let mut raw = Vec::with_capacity(cap);
        let mut dec = Decompress::new(true);
        dec.decompress_vec(&ent.compressed, &mut raw, FlushDecompress::Finish)
            .ok()?;
        Some(raw)
    }
}

/// Write a sorted, deduplicated zlib-compressed `.obfp` raw-NIF archive.
pub fn write_fp_nif_pack<P: AsRef<Path>>(
    path: P,
    mut entries: Vec<(String, Vec<u8>)>,
) -> Result<usize> {
    for (p, _) in &mut entries {
        *p = normalize_vfs_path(p);
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    entries.dedup_by(|a, b| a.0 == b.0);

    let mut w = BinWriter::with_capacity(256 * 1024);
    w.write_bytes(OBFP_MAGIC);
    w.write_u32(PACK_SCHEMA_VERSION);
    w.write_u32(entries.len() as u32);
    for (norm, raw) in &entries {
        let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
        enc.write_all(raw)?;
        let comp = enc.finish()?;
        w.write_str(norm);
        w.write_u32(raw.len() as u32);
        w.write_u32(comp.len() as u32);
        w.write_bytes(&comp);
    }
    let bytes = w.into_bytes();
    if let Some(parent) = path.as_ref().parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path.as_ref(), &bytes)?;
    Ok(bytes.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn obfp_roundtrip_compresses_and_restores_nifs() {
        let dir = std::env::temp_dir().join("openbryo_obfp_roundtrip_test");
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("fp_nifs.obfp");
        let sample = b"Gamebryo File Format, Version 20.2.0.7\nPAYLOAD".repeat(64);
        let written = write_fp_nif_pack(
            &path,
            vec![(
                "Meshes\\Characters\\_1stPerson\\Skeleton.NIF".to_string(),
                sample.clone(),
            )],
        )
        .unwrap();
        assert!(written < sample.len());
        let pack = FirstPersonNifPack::open(&path).unwrap();
        assert_eq!(pack.len(), 1);
        let got = pack
            .get_bytes("meshes\\characters\\_1stperson\\skeleton.nif")
            .unwrap();
        assert_eq!(got, sample);
        let _ = fs::remove_dir_all(&dir);
    }
}
