//! Pre-baked standalone mesh archive (`meshes.obmsh`) for first-person weapon viewmodels
//! so `--mode standalone` packs render complete firearms with zero `.bsa` files present.

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use openbryo_formats::math::{Aabb, Vec3};
use openbryo_formats::{normalize_vfs_path, FormatError, Result};
use openbryo_world::MeshBatch;

use crate::binio::{BinReader, BinWriter};
use crate::obcell::{read_mesh_batches, write_mesh_batches};
use crate::{is_supported_pack_schema_version, PACK_SCHEMA_VERSION};

const OBMSH_MAGIC: &[u8; 8] = b"OBMSH01\0";

#[derive(Clone, Debug)]
pub struct PackedMesh {
    pub path: String,
    pub aabb: Aabb,
    pub batches: Vec<MeshBatch>,
    /// Optional weapon iron-sight alignment anchor (`##SightingNode`) in local weapon space (Pack v26+).
    pub sighting_node: Option<Vec3>,
}

/// In-memory lookup table of pre-baked standalone meshes (weapon viewmodels).
#[derive(Clone, Debug, Default)]
pub struct MeshPack {
    entries: HashMap<String, PackedMesh>,
}

impl MeshPack {
    pub fn open<P: AsRef<Path>>(path: P) -> Result<Self> {
        let bytes = fs::read(path.as_ref())?;
        Self::decode(&bytes)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = BinReader::new(bytes);
        let magic = r.read_array::<8>()?;
        if &magic != OBMSH_MAGIC {
            return Err(FormatError::InvalidData("bad .obmsh magic".into()));
        }
        let version = r.read_u32()?;
        if !is_supported_pack_schema_version(version) {
            return Err(FormatError::Unsupported(format!(
                "unsupported .obmsh schema version {version}"
            )));
        }
        let count = r.read_u32()? as usize;
        let mut entries = HashMap::with_capacity(count);
        for _ in 0..count {
            let norm = r.read_str()?;
            let aabb = r.read_aabb()?;
            let batches = read_mesh_batches(&mut r)?;
            let sighting_node = if version >= 26 && r.remaining() >= 1 {
                if r.read_bool()? {
                    Some(r.read_vec3()?)
                } else {
                    None
                }
            } else {
                None
            };
            entries.insert(
                norm.clone(),
                PackedMesh {
                    path: norm,
                    aabb,
                    batches,
                    sighting_node,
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

    pub fn get(&self, vfs_path: &str) -> Option<&PackedMesh> {
        let norm = normalize_vfs_path(vfs_path);
        self.entries.get(&norm)
    }
}

pub fn write_mesh_pack<P: AsRef<Path>>(path: P, mut meshes: Vec<PackedMesh>) -> Result<usize> {
    for m in &mut meshes {
        m.path = normalize_vfs_path(&m.path);
    }
    meshes.sort_by(|a, b| a.path.cmp(&b.path));
    meshes.dedup_by(|a, b| a.path == b.path);

    let mut w = BinWriter::with_capacity(256 * 1024);
    w.write_bytes(OBMSH_MAGIC);
    w.write_u32(PACK_SCHEMA_VERSION);
    w.write_u32(meshes.len() as u32);
    for m in &meshes {
        w.write_str(&m.path);
        w.write_aabb(&m.aabb);
        write_mesh_batches(&mut w, &m.batches);
        w.write_bool(m.sighting_node.is_some());
        if let Some(sn) = m.sighting_node {
            w.write_vec3(sn);
        }
    }
    let bytes = w.into_bytes();
    if let Some(parent) = path.as_ref().parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path.as_ref(), &bytes)?;
    Ok(bytes.len())
}
