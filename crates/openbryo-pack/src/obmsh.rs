//! Pre-baked standalone mesh archive (`meshes.obmsh`) for first-person weapon viewmodels
//! so `--mode standalone` packs render complete firearms with zero `.bsa` files present.

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use openbryo_formats::math::{Aabb, Vec3};
use openbryo_formats::{normalize_vfs_path, FormatError, Result};
use openbryo_world::MeshBatch;

use crate::binio::{BinReader, BinWriter};
use crate::obcell::{
    read_mesh_batches, read_mesh_batches_quantized, write_mesh_batches_quantized,
};
use crate::{is_supported_pack_schema_version, PACK_SCHEMA_VERSION};

const OBMSH_MAGIC: &[u8; 8] = b"OBMSH01\0";

#[derive(Clone, Debug)]
pub struct PackedMesh {
    pub path: String,
    pub aabb: Aabb,
    pub batches: Vec<MeshBatch>,
    /// Optional weapon iron-sight alignment anchor (`##SightingNode`) in local weapon space (Pack v26+).
    pub sighting_node: Option<Vec3>,
    /// Optional weapon muzzle/projectile anchor (`ProjectileNode`) in local weapon space (Pack v31+).
    pub projectile_node: Option<Vec3>,
    /// Optional weapon shell ejection anchor (`ShellCasingNode`) in local weapon space (Pack v31+).
    pub shell_casing_node: Option<Vec3>,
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
            let batches = if version >= 30 {
                read_mesh_batches_quantized(&mut r)?
            } else {
                read_mesh_batches(&mut r)?
            };
            let sighting_node = if version >= 26 && r.remaining() >= 1 {
                if r.read_bool()? {
                    Some(r.read_vec3()?)
                } else {
                    None
                }
            } else {
                None
            };
            let (projectile_node, shell_casing_node) = if version >= 31 && r.remaining() >= 2 {
                let pn = if r.read_bool()? {
                    Some(r.read_vec3()?)
                } else {
                    None
                };
                let sn = if r.read_bool()? {
                    Some(r.read_vec3()?)
                } else {
                    None
                };
                (pn, sn)
            } else {
                (None, None)
            };
            entries.insert(
                norm.clone(),
                PackedMesh {
                    path: norm,
                    aabb,
                    batches,
                    sighting_node,
                    projectile_node,
                    shell_casing_node,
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
        write_mesh_batches_quantized(&mut w, &m.batches);
        w.write_bool(m.sighting_node.is_some());
        if let Some(sn) = m.sighting_node {
            w.write_vec3(sn);
        }
        w.write_bool(m.projectile_node.is_some());
        if let Some(pn) = m.projectile_node {
            w.write_vec3(pn);
        }
        w.write_bool(m.shell_casing_node.is_some());
        if let Some(cn) = m.shell_casing_node {
            w.write_vec3(cn);
        }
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
    use crate::obcell::write_mesh_batches;
    use openbryo_world::{AlphaMode, MaterialProps, Vertex};

    fn sample_batch(mat: MaterialProps) -> MeshBatch {
        MeshBatch {
            vertices: vec![
                Vertex { pos: [0.0, 0.0, 0.0], normal: [0.0, 0.0, 1.0], uv: [0.0, 0.0], color: [255; 4] },
                Vertex { pos: [8.0, 0.0, 0.0], normal: [0.0, 0.0, 1.0], uv: [1.0, 0.0], color: [255; 4] },
                Vertex { pos: [0.0, 8.0, 0.0], normal: [0.0, 0.0, 1.0], uv: [0.0, 1.0], color: [255; 4] },
            ],
            indices: vec![0, 1, 2],
            texture_path: Some("textures\\weapons\\1handpistol\\9mmpistol.dds".into()),
            alpha_mode: AlphaMode::Opaque,
            double_sided: false,
            unlit: false,
            layer: 0,
            aabb: Aabb { min: Vec3::ZERO, max: Vec3::new(8.0, 8.0, 1.0) },
            max_draw_dist: 0.0,
            material: mat,
        }
    }

    #[test]
    fn obmsh_v30_preserves_viewmodel_material_props_and_reads_legacy_v29() {
        let dir = std::env::temp_dir().join(format!("openbryo_obmsh_v30_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let mat = MaterialProps {
            visibility_ref: 0,
            motion: None,
            texture_target: None,
            normal_map: Some("textures\\weapons\\1handpistol\\9mmpistol_n.dds".into()),
            glow_map: None,
            env_mask: Some("textures\\weapons\\1handpistol\\9mmpistol_m.dds".into()),
            emissive_color: [0.15, 0.45, 0.20],
            spec_strength: 0.78,
            glossiness: 52.0,
            env_scale: 0.90,
            is_skin: true,
        };
        let mesh = PackedMesh {
            path: "meshes\\weapons\\1handpistol\\9mmpistol.nif".into(),
            aabb: Aabb { min: Vec3::ZERO, max: Vec3::new(8.0, 8.0, 1.0) },
            batches: vec![sample_batch(mat.clone())],
            sighting_node: Some(Vec3::new(1.5, 2.5, 3.5)),
            projectile_node: Some(Vec3::new(14.0, 3.2, 0.0)),
            shell_casing_node: Some(Vec3::new(5.5, 3.8, 1.1)),
        };

        let p30 = dir.join("meshes_v30.obmsh");
        write_mesh_pack(&p30, vec![mesh.clone()]).unwrap();
        let loaded = MeshPack::open(&p30).unwrap();
        let got = loaded.get("meshes/weapons/1handpistol/9mmpistol.nif").unwrap();
        assert_eq!(got.sighting_node, Some(Vec3::new(1.5, 2.5, 3.5)));
        assert_eq!(got.projectile_node, Some(Vec3::new(14.0, 3.2, 0.0)));
        assert_eq!(got.shell_casing_node, Some(Vec3::new(5.5, 3.8, 1.1)));
        let got_mat = &got.batches[0].material;
        assert_eq!(got_mat.normal_map, mat.normal_map);
        assert_eq!(got_mat.env_mask, mat.env_mask);
        assert!((got_mat.spec_strength - 0.78).abs() < 1e-4);
        assert!((got_mat.glossiness - 52.0).abs() < 1e-3);
        assert!((got_mat.env_scale - 0.90).abs() < 1e-4);
        assert!(got_mat.is_skin);

        // Synthesize a legacy v29 .obmsh payload using unquantized write_mesh_batches and verify decode.
        let mut w29 = BinWriter::with_capacity(4096);
        w29.write_bytes(OBMSH_MAGIC);
        w29.write_u32(29);
        w29.write_u32(1);
        w29.write_str(&mesh.path);
        w29.write_aabb(&mesh.aabb);
        write_mesh_batches(&mut w29, &mesh.batches);
        w29.write_bool(true);
        w29.write_vec3(Vec3::new(1.5, 2.5, 3.5));
        let legacy = MeshPack::decode(&w29.into_bytes()).unwrap();
        let legacy_got = legacy.get(&mesh.path).unwrap();
        assert_eq!(legacy_got.batches.len(), 1);
        assert_eq!(legacy_got.sighting_node, Some(Vec3::new(1.5, 2.5, 3.5)));
        assert!(!legacy_got.batches[0].material.is_skin);

        let _ = fs::remove_dir_all(&dir);
    }
}
