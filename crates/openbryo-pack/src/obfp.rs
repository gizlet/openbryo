//! Compact zlib-compressed raw-NIF archive (`fp_nifs.obfp`) for 1st-person arms, armor sleeves,
//! `BIPL` gloves, and Pip-Boy 3000 so `--mode standalone` packs render full 1st-person skinned
//! viewmodels without needing raw `.bsa` archives on disk.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{BufReader, Cursor, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::{Arc, Mutex};

use flate2::write::ZlibEncoder;
use flate2::{Compression, Decompress, FlushDecompress};

use openbryo_formats::{normalize_vfs_path, FormatError, Result};

use crate::binio::{BinReader, BinWriter};
use crate::{is_supported_pack_schema_version, PACK_SCHEMA_VERSION};

const OBFP_MAGIC: &[u8; 8] = b"OBFP01\0\0";
const MAX_NIF_UNCOMPRESSED_BYTES: usize = 32 * 1024 * 1024;

#[derive(Debug)]
struct CompressedNifEntry {
    offset: u64,
    compressed_len: u32,
    uncompressed_len: u32,
}

#[derive(Clone, Debug)]
enum NifArchive {
    File(Arc<Mutex<File>>),
    Memory(Arc<[u8]>),
}

impl Default for NifArchive {
    fn default() -> Self {
        Self::Memory(Arc::default())
    }
}

/// The legacy archive interleaves names and compressed payloads. Index just the
/// names and byte ranges on open, sharing both the index and backing data on clone.
#[derive(Clone, Debug, Default)]
pub struct FirstPersonNifPack {
    entries: Arc<HashMap<String, CompressedNifEntry>>,
    archive: NifArchive,
}

impl FirstPersonNifPack {
    pub fn open<P: AsRef<Path>>(path: P) -> Result<Self> {
        let file = File::open(path)?;
        // Most headers fit in a single small read. Avoid buffering the following
        // compressed asset just to seek past it on removable storage.
        let entries = Self::index(BufReader::with_capacity(256, &file), file.metadata()?.len())?;
        Ok(Self {
            entries: Arc::new(entries),
            archive: NifArchive::File(Arc::new(Mutex::new(file))),
        })
    }

    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let entries = Self::index(Cursor::new(bytes), bytes.len() as u64)?;
        Ok(Self {
            entries: Arc::new(entries),
            archive: NifArchive::Memory(Arc::from(bytes)),
        })
    }

    fn index(
        mut input: impl Read + Seek,
        file_len: u64,
    ) -> Result<HashMap<String, CompressedNifEntry>> {
        let mut header = [0; 16];
        input.read_exact(&mut header)?;
        let mut r = BinReader::new(&header);
        if &r.read_array::<8>()? != OBFP_MAGIC {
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
            let mut length = [0; 4];
            input.read_exact(&mut length)?;
            let name_len = u32::from_le_bytes(length) as usize;
            if name_len > 64 * 1024 {
                return Err(FormatError::InvalidData("invalid .obfp path length".into()));
            }
            let mut name = vec![0; name_len];
            input.read_exact(&mut name)?;
            let norm = String::from_utf8(name)
                .map_err(|_| FormatError::InvalidData("invalid .obfp path".into()))?;
            let mut sizes = [0; 8];
            input.read_exact(&mut sizes)?;
            let mut sizes = BinReader::new(&sizes);
            let uncompressed_len = sizes.read_u32()?;
            let compressed_len = sizes.read_u32()?;
            let offset = input.stream_position()?;
            let end = offset
                .checked_add(u64::from(compressed_len))
                .filter(|&end| end <= file_len)
                .ok_or_else(|| FormatError::InvalidData("truncated .obfp payload".into()))?;
            input.seek(SeekFrom::Start(end))?;
            entries.insert(
                norm,
                CompressedNifEntry {
                    offset,
                    compressed_len,
                    uncompressed_len,
                },
            );
        }
        Ok(entries)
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
        let len = ent.compressed_len as usize;
        // Allow zlib framing overhead on incompressible data while bounding
        // allocations even if an archive advertises a huge payload.
        if len > 2 * MAX_NIF_UNCOMPRESSED_BYTES {
            return None;
        }
        let mut buf;
        let compressed = match &self.archive {
            NifArchive::Memory(bytes) => {
                let start = ent.offset as usize;
                bytes.get(start..start.checked_add(len)?)?
            }
            NifArchive::File(file) => {
                buf = vec![0; len];
                let mut file = file.lock().ok()?;
                file.seek(SeekFrom::Start(ent.offset)).ok()?;
                file.read_exact(&mut buf).ok()?;
                buf.as_slice()
            }
        };
        let mut raw = Vec::with_capacity(cap);
        let mut dec = Decompress::new(true);
        let status = dec
            .decompress_vec(compressed, &mut raw, FlushDecompress::Finish)
            .ok()?;
        (status == flate2::Status::StreamEnd && raw.len() == cap).then_some(raw)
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
    fn indexed_reads_share_the_original_file_and_match_memory_decode() {
        let dir = std::env::temp_dir().join(format!("openbryo_obfp_index_{}", std::process::id()));
        let path = dir.join("fp_nifs.obfp");
        let entries = vec![
            ("a.nif".to_owned(), b"first".repeat(123)),
            ("b.nif".to_owned(), b"second".repeat(45)),
            ("c.tri".to_owned(), b"third".repeat(9000)),
        ];
        write_fp_nif_pack(&path, entries.clone()).unwrap();
        let pack = FirstPersonNifPack::open(&path).unwrap();
        let bytes = fs::read(&path).unwrap();
        let memory = FirstPersonNifPack::decode(&bytes).unwrap();
        assert!(FirstPersonNifPack::decode(&bytes[..bytes.len() - 1]).is_err());
        assert!(matches!(pack.archive, NifArchive::File(_)));
        let original = dir.join("original.obfp");
        fs::rename(&path, &original).unwrap();
        fs::write(&path, b"replacement").unwrap();
        std::thread::scope(|scope| {
            for (key, expected) in entries.iter().rev() {
                assert_eq!(memory.get_bytes(key).as_ref(), Some(expected));
                let reader = pack.clone();
                scope.spawn(move || {
                    for _ in 0..10 {
                        assert_eq!(reader.get_bytes(key).as_ref(), Some(expected));
                    }
                });
            }
        });
        // A short read after indexing must not yield stale or partial asset data.
        fs::write(&original, &bytes[..bytes.len() - 1]).unwrap();
        assert!(pack.get_bytes("c.tri").is_none());
        assert!(FirstPersonNifPack::open(&original).is_err());
        assert_eq!(pack.get_bytes("a.nif").unwrap(), entries[0].1);
        let _ = fs::remove_dir_all(dir);
    }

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
