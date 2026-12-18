//! Compact, zlib-compressed random-access World LOD archive (`world_lod.oblod`).
//!
//! Layout:
//! - 24-byte header: `OBLOD01\0` (8B) | `version: u32` | `reserved: u32` | `table_offset: u64`
//! - 8-byte aligned zlib-compressed mesh chunks & zlib-compressed ETC2 mip-chained diffuse textures
//! - Directory table at `table_offset`:
//!   - `world_count: u32`, each `{ world_edid: str, has_settings: u8, [DlodSettings: 24B], buildings_diffuse: opt_str }`
//!   - `tile_count: u32`, each `{ world_edid: str, kind: u8, level: u32, gx: i32, gy: i32, diffuse_key: opt_str, offset: u64, byte_len: u32 }`
//!   - `tex_count: u32`, each `{ key: str, offset: u64, byte_len: u32 }`
//!
//! Mesh vertices are quantized to `u16` within exact `[bbox_min, bbox_max]` (after clamping border
//! skirts in `openbryo-formats::lod`) plus `u16` UVs over `[uv_min, uv_max]`, and optional `i8×3`
//! normals for `Blocks` tiles (`Terrain` normals are recomputed smoothly from surface triangles).

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;
use flate2::Compression;
use openbryo_formats::lod::{
    clamp_terrain_skirts, compute_smooth_terrain_normals, DlodSettings, LodMeshData, LodTileEntry,
    LodTileKey, LodTileKind, WorldLodCatalog,
};
use openbryo_formats::{normalize_vfs_path, FormatError, Result};

use crate::binio::{BinReader, BinWriter};
use crate::etc2::{EncodedEtc2Texture, Etc2Format};
use crate::{is_supported_pack_schema_version, PACK_SCHEMA_VERSION};

const OBLOD_MAGIC: &[u8; 8] = b"OBLOD01\0";
const HEADER_SIZE: usize = 24;

#[derive(Clone, Debug)]
struct LodWorldMeta {
    world_edid: String,
    settings: Option<DlodSettings>,
    buildings_diffuse: Option<String>,
}

#[derive(Clone, Debug)]
struct LodTileMeta {
    world_edid: String,
    key: LodTileKey,
    diffuse_key: Option<String>,
    offset: u64,
    byte_len: u32,
}

#[derive(Clone, Copy, Debug)]
struct LodTexMeta {
    offset: u64,
    byte_len: u32,
}

/// Worldspace metadata supplied to `write_lod_pack`.
#[derive(Clone, Debug)]
pub struct LodPackWorldInput {
    pub world_edid: String,
    pub settings: Option<DlodSettings>,
    pub buildings_diffuse: Option<String>,
}

/// Encode a single `LodMeshData` into a compact zlib-compressed quantized payload.
pub fn encode_lod_mesh_chunk(mesh: &LodMeshData) -> Result<Vec<u8>> {
    let mut w = BinWriter::with_capacity(mesh.positions.len() * 14 + mesh.indices.len() * 2 + 64);
    let mut uv_min = [f32::INFINITY; 2];
    let mut uv_max = [f32::NEG_INFINITY; 2];
    for uv in &mesh.uvs {
        uv_min[0] = uv_min[0].min(uv[0]);
        uv_min[1] = uv_min[1].min(uv[1]);
        uv_max[0] = uv_max[0].max(uv[0]);
        uv_max[1] = uv_max[1].max(uv[1]);
    }
    if !uv_min[0].is_finite() {
        uv_min = [0.0, 0.0];
        uv_max = [1.0, 1.0];
    }

    let store_normals = mesh.key.kind == LodTileKind::Blocks && mesh.normals.len() == mesh.positions.len();
    for c in 0..3 {
        w.write_f32(mesh.bbox_min[c]);
    }
    for c in 0..3 {
        w.write_f32(mesh.bbox_max[c]);
    }
    w.write_f32(uv_min[0]);
    w.write_f32(uv_min[1]);
    w.write_f32(uv_max[0]);
    w.write_f32(uv_max[1]);
    w.write_f32(mesh.min_surface_z);
    w.write_f32(mesh.max_surface_z);
    w.write_u8(u8::from(store_normals));
    w.write_u32(mesh.positions.len() as u32);
    w.write_u32((mesh.indices.len() / 3) as u32);
    w.write_opt_str(mesh.diffuse_path.as_deref());

    let span = [
        (mesh.bbox_max[0] - mesh.bbox_min[0]).max(1e-5),
        (mesh.bbox_max[1] - mesh.bbox_min[1]).max(1e-5),
        (mesh.bbox_max[2] - mesh.bbox_min[2]).max(1e-5),
    ];
    let uv_span = [
        (uv_max[0] - uv_min[0]).max(1e-5),
        (uv_max[1] - uv_min[1]).max(1e-5),
    ];
    let q16 = |v: f32, mn: f32, sp: f32| -> u16 {
        (((v - mn) / sp).clamp(0.0, 1.0) * 65535.0).round() as u16
    };

    for i in 0..mesh.positions.len() {
        let p = mesh.positions[i];
        let uv = mesh.uvs.get(i).copied().unwrap_or([0.0, 0.0]);
        w.write_u16(q16(p[0], mesh.bbox_min[0], span[0]));
        w.write_u16(q16(p[1], mesh.bbox_min[1], span[1]));
        w.write_u16(q16(p[2], mesh.bbox_min[2], span[2]));
        w.write_u16(q16(uv[0], uv_min[0], uv_span[0]));
        w.write_u16(q16(uv[1], uv_min[1], uv_span[1]));
    }
    if store_normals {
        for n in &mesh.normals {
            let qi8 = |v: f32| -> i8 { (v.clamp(-1.0, 1.0) * 127.0).round() as i8 };
            w.write_i8(qi8(n[0]));
            w.write_i8(qi8(n[1]));
            w.write_i8(qi8(n[2]));
        }
    }

    let use_u16 = mesh.positions.len() <= u16::MAX as usize;
    let tri_count = mesh.indices.len() / 3;
    if use_u16 {
        for &idx in &mesh.indices[..tri_count * 3] {
            w.write_u16(idx as u16);
        }
    } else {
        for &idx in &mesh.indices[..tri_count * 3] {
            w.write_u32(idx);
        }
    }

    let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
    enc.write_all(w.as_bytes())?;
    Ok(enc.finish()?)
}

/// Decode a zlib-compressed quantized LOD mesh chunk back into `LodMeshData`.
pub fn decode_lod_mesh_chunk(
    key: LodTileKey,
    compressed: &[u8],
    fallback_diffuse: Option<&str>,
) -> Result<LodMeshData> {
    let mut dec = ZlibDecoder::new(compressed);
    let mut raw = Vec::new();
    dec.read_to_end(&mut raw)?;

    let mut r = BinReader::new(&raw);
    let bbox_min = [r.read_f32()?, r.read_f32()?, r.read_f32()?];
    let bbox_max = [r.read_f32()?, r.read_f32()?, r.read_f32()?];
    let uv_min = [r.read_f32()?, r.read_f32()?];
    let uv_max = [r.read_f32()?, r.read_f32()?];
    let min_surface_z = r.read_f32()?;
    let max_surface_z = r.read_f32()?;
    let has_normals = r.read_u8()? != 0;
    let vert_count = r.read_u32()? as usize;
    let tri_count = r.read_u32()? as usize;
    let diffuse_path = r
        .read_opt_str()?
        .or_else(|| fallback_diffuse.map(normalize_vfs_path));

    let span = [
        bbox_max[0] - bbox_min[0],
        bbox_max[1] - bbox_min[1],
        bbox_max[2] - bbox_min[2],
    ];
    let uv_span = [uv_max[0] - uv_min[0], uv_max[1] - uv_min[1]];

    let mut positions = Vec::with_capacity(vert_count);
    let mut uvs = Vec::with_capacity(vert_count);
    for _ in 0..vert_count {
        let qx = f32::from(r.read_u16()?) / 65535.0;
        let qy = f32::from(r.read_u16()?) / 65535.0;
        let qz = f32::from(r.read_u16()?) / 65535.0;
        let qu = f32::from(r.read_u16()?) / 65535.0;
        let qv = f32::from(r.read_u16()?) / 65535.0;
        positions.push([
            bbox_min[0] + qx * span[0],
            bbox_min[1] + qy * span[1],
            bbox_min[2] + qz * span[2],
        ]);
        uvs.push([uv_min[0] + qu * uv_span[0], uv_min[1] + qv * uv_span[1]]);
    }

    let mut normals = Vec::with_capacity(vert_count);
    if has_normals {
        for _ in 0..vert_count {
            let nx = f32::from(r.read_i8()?) / 127.0;
            let ny = f32::from(r.read_i8()?) / 127.0;
            let nz = f32::from(r.read_i8()?) / 127.0;
            let len = (nx * nx + ny * ny + nz * nz).sqrt();
            if len > 1e-4 {
                normals.push([nx / len, ny / len, nz / len]);
            } else {
                normals.push([0.0, 0.0, 1.0]);
            }
        }
    }

    let idx_count = tri_count
        .checked_mul(3)
        .ok_or_else(|| FormatError::InvalidData("LOD triangle count overflow".into()))?;
    let mut indices = Vec::with_capacity(idx_count);
    if vert_count <= u16::MAX as usize {
        for _ in 0..idx_count {
            indices.push(u32::from(r.read_u16()?));
        }
    } else {
        for _ in 0..idx_count {
            indices.push(r.read_u32()?);
        }
    }

    if !has_normals {
        let mut pts_copy = positions.clone();
        let (_, _, skirt_mask) = if key.kind == LodTileKind::Terrain {
            clamp_terrain_skirts(&mut pts_copy, key.world_span())
        } else {
            (min_surface_z, max_surface_z, vec![false; vert_count])
        };
        compute_smooth_terrain_normals(&positions, &indices, &skirt_mask, &mut normals);
    }

    Ok(LodMeshData {
        key,
        positions,
        normals,
        uvs,
        indices,
        diffuse_path,
        bbox_min,
        bbox_max,
        min_surface_z,
        max_surface_z,
        stripped_degenerate_tris: 0,
    })
}

fn encode_lod_tex_chunk(tex: &EncodedEtc2Texture) -> Result<Vec<u8>> {
    let mut w = BinWriter::with_capacity(tex.data.len() + 8);
    w.write_u16(tex.width as u16);
    w.write_u16(tex.height as u16);
    w.write_u8(tex.mip_count);
    w.write_u8(tex.format as u8);
    w.write_u32(tex.data.len() as u32);
    w.write_bytes(&tex.data);
    let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
    enc.write_all(w.as_bytes())?;
    Ok(enc.finish()?)
}

fn decode_lod_tex_chunk(compressed: &[u8]) -> Result<EncodedEtc2Texture> {
    let mut dec = ZlibDecoder::new(compressed);
    let mut raw = Vec::new();
    dec.read_to_end(&mut raw)?;
    let mut r = BinReader::new(&raw);
    let width = u32::from(r.read_u16()?);
    let height = u32::from(r.read_u16()?);
    let mip_count = r.read_u8()?;
    let fmt_raw = r.read_u8()?;
    let format = Etc2Format::from_u8(fmt_raw)
        .ok_or_else(|| FormatError::InvalidData(format!("invalid LOD Etc2Format {fmt_raw}")))?;
    let data_len = r.read_u32()? as usize;
    let data = r.read_slice(data_len)?.to_vec();
    Ok(EncodedEtc2Texture {
        width,
        height,
        mip_count,
        format,
        data,
    })
}

/// Write a compact random-access `world_lod.oblod` archive to `path`, returning total bytes written.
pub fn write_lod_pack<P: AsRef<Path>>(
    path: P,
    worlds: &[LodPackWorldInput],
    tiles: &[(String, LodMeshData)],
    textures: &[(String, EncodedEtc2Texture)],
) -> Result<usize> {
    let path = path.as_ref();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut file = File::create(path)?;
    file.write_all(&[0u8; HEADER_SIZE])?;
    let mut cur_offset = HEADER_SIZE as u64;

    let mut tile_metas: Vec<LodTileMeta> = Vec::with_capacity(tiles.len());
    let mut sorted_tiles: Vec<(String, &LodMeshData)> = tiles
        .iter()
        .map(|(w, m)| (w.trim().to_ascii_lowercase(), m))
        .collect();
    sorted_tiles.sort_unstable_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.key.cmp(&b.1.key)));
    sorted_tiles.dedup_by(|a, b| a.0 == b.0 && a.1.key == b.1.key);

    for (world_edid, mesh) in sorted_tiles {
        let payload = encode_lod_mesh_chunk(mesh)?;
        let pad = ((8 - (cur_offset % 8)) % 8) as usize;
        if pad > 0 {
            file.write_all(&[0u8; 8][..pad])?;
            cur_offset += pad as u64;
        }
        let offset = cur_offset;
        file.write_all(&payload)?;
        cur_offset += payload.len() as u64;
        tile_metas.push(LodTileMeta {
            world_edid,
            key: mesh.key,
            diffuse_key: mesh.diffuse_path.as_deref().map(normalize_vfs_path),
            offset,
            byte_len: payload.len() as u32,
        });
    }

    let mut sorted_tex: Vec<(String, &EncodedEtc2Texture)> = textures
        .iter()
        .map(|(k, t)| (normalize_vfs_path(k), t))
        .collect();
    sorted_tex.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    sorted_tex.dedup_by(|a, b| a.0 == b.0);

    let mut tex_metas: Vec<(String, LodTexMeta)> = Vec::with_capacity(sorted_tex.len());
    for (key, tex) in sorted_tex {
        let payload = encode_lod_tex_chunk(tex)?;
        let pad = ((8 - (cur_offset % 8)) % 8) as usize;
        if pad > 0 {
            file.write_all(&[0u8; 8][..pad])?;
            cur_offset += pad as u64;
        }
        let offset = cur_offset;
        file.write_all(&payload)?;
        cur_offset += payload.len() as u64;
        tex_metas.push((
            key,
            LodTexMeta {
                offset,
                byte_len: payload.len() as u32,
            },
        ));
    }

    let mut sorted_worlds: Vec<(String, &LodPackWorldInput)> = worlds
        .iter()
        .map(|wi| (wi.world_edid.trim().to_ascii_lowercase(), wi))
        .collect();
    sorted_worlds.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    sorted_worlds.dedup_by(|a, b| a.0 == b.0);

    let mut table = BinWriter::with_capacity(64 * 1024);
    table.write_u32(sorted_worlds.len() as u32);
    for (w_lower, wi) in sorted_worlds {
        table.write_str(&w_lower);
        match wi.settings {
            Some(s) => {
                table.write_u8(1);
                table.write_u32(s.min_level);
                table.write_u32(s.max_level);
                table.write_u32(s.stride);
                table.write_i16(s.sw_x);
                table.write_i16(s.sw_y);
                table.write_i16(s.ne_x);
                table.write_i16(s.ne_y);
                table.write_u32(s.min_block_level);
            }
            None => table.write_u8(0),
        }
        let bdiff = wi.buildings_diffuse.as_deref().map(normalize_vfs_path);
        table.write_opt_str(bdiff.as_deref());
    }

    table.write_u32(tile_metas.len() as u32);
    for tm in &tile_metas {
        table.write_str(&tm.world_edid);
        table.write_u8(tm.key.kind as u8);
        table.write_u32(tm.key.level);
        table.write_i32(tm.key.gx);
        table.write_i32(tm.key.gy);
        table.write_opt_str(tm.diffuse_key.as_deref());
        table.write_u64(tm.offset);
        table.write_u32(tm.byte_len);
    }

    table.write_u32(tex_metas.len() as u32);
    for (key, meta) in &tex_metas {
        table.write_str(key);
        table.write_u64(meta.offset);
        table.write_u32(meta.byte_len);
    }

    let table_offset = cur_offset;
    let table_bytes = table.as_bytes();
    file.write_all(table_bytes)?;
    let total_size = table_offset as usize + table_bytes.len();

    let mut hdr = BinWriter::with_capacity(HEADER_SIZE);
    hdr.write_bytes(OBLOD_MAGIC);
    hdr.write_u32(PACK_SCHEMA_VERSION);
    hdr.write_u32(tile_metas.len() as u32);
    hdr.write_u64(table_offset);
    file.seek(SeekFrom::Start(0))?;
    file.write_all(hdr.as_bytes())?;
    Ok(total_size)
}

/// Random-access reader for `world_lod.oblod`.
pub struct LodPack {
    path: PathBuf,
    version: u32,
    file: File,
    worlds: HashMap<String, LodWorldMeta>,
    tiles: HashMap<(String, LodTileKey), LodTileMeta>,
    textures: HashMap<String, LodTexMeta>,
}

impl LodPack {
    pub fn open<P: AsRef<Path>>(path: P) -> Result<Self> {
        let path = path.as_ref().to_path_buf();
        let file = File::open(&path)?;
        let file_len = file.metadata()?.len();
        if file_len < HEADER_SIZE as u64 {
            return Err(FormatError::InvalidData("truncated .oblod header".into()));
        }
        let mut hdr = [0u8; HEADER_SIZE];
        read_exact_at(&file, 0, &mut hdr)?;
        let mut hr = BinReader::new(&hdr);
        let magic = hr.read_array::<8>()?;
        if &magic != OBLOD_MAGIC {
            return Err(FormatError::InvalidData("bad .oblod magic".into()));
        }
        let version = hr.read_u32()?;
        if !is_supported_pack_schema_version(version) {
            return Err(FormatError::Unsupported(format!(
                "unsupported .oblod schema version {version}"
            )));
        }
        let _tile_hint = hr.read_u32()?;
        let table_offset = hr.read_u64()?;
        if table_offset < HEADER_SIZE as u64 || table_offset > file_len {
            return Err(FormatError::InvalidData("invalid .oblod table offset".into()));
        }
        let mut table_buf = vec![0u8; (file_len - table_offset) as usize];
        read_exact_at(&file, table_offset, &mut table_buf)?;
        let mut tr = BinReader::new(&table_buf);

        let world_count = tr.read_u32()? as usize;
        let mut worlds = HashMap::with_capacity(world_count);
        for _ in 0..world_count {
            let world_edid = tr.read_str()?.to_ascii_lowercase();
            let has_settings = tr.read_u8()? != 0;
            let settings = if has_settings {
                Some(DlodSettings {
                    min_level: tr.read_u32()?,
                    max_level: tr.read_u32()?,
                    stride: tr.read_u32()?,
                    sw_x: tr.read_i16()?,
                    sw_y: tr.read_i16()?,
                    ne_x: tr.read_i16()?,
                    ne_y: tr.read_i16()?,
                    min_block_level: tr.read_u32()?,
                })
            } else {
                None
            };
            let buildings_diffuse = tr.read_opt_str()?;
            worlds.insert(
                world_edid.clone(),
                LodWorldMeta {
                    world_edid,
                    settings,
                    buildings_diffuse,
                },
            );
        }

        let tile_count = tr.read_u32()? as usize;
        let mut tiles = HashMap::with_capacity(tile_count);
        for _ in 0..tile_count {
            let world_edid = tr.read_str()?.to_ascii_lowercase();
            let kind_raw = tr.read_u8()?;
            let kind = LodTileKind::from_u8(kind_raw)
                .ok_or_else(|| FormatError::InvalidData(format!("invalid LodTileKind {kind_raw}")))?;
            let level = tr.read_u32()?;
            let gx = tr.read_i32()?;
            let gy = tr.read_i32()?;
            let diffuse_key = tr.read_opt_str()?;
            let offset = tr.read_u64()?;
            let byte_len = tr.read_u32()?;
            let key = LodTileKey::new(kind, level, gx, gy);
            tiles.insert(
                (world_edid.clone(), key),
                LodTileMeta {
                    world_edid,
                    key,
                    diffuse_key,
                    offset,
                    byte_len,
                },
            );
        }

        let tex_count = tr.read_u32()? as usize;
        let mut textures = HashMap::with_capacity(tex_count);
        for _ in 0..tex_count {
            let key = normalize_vfs_path(&tr.read_str()?);
            let offset = tr.read_u64()?;
            let byte_len = tr.read_u32()?;
            textures.insert(key, LodTexMeta { offset, byte_len });
        }

        Ok(Self {
            path,
            version,
            file,
            worlds,
            tiles,
            textures,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    #[inline]
    pub fn version(&self) -> u32 {
        self.version
    }

    /// Return all lowercase worldspace EDIDs indexed in this `world_lod.oblod`, sorted.
    pub fn world_names(&self) -> Vec<String> {
        let mut out: Vec<String> = self.worlds.keys().cloned().collect();
        out.sort_unstable();
        out
    }

    /// Return `true` when `world_edid` has at least one packed LOD tile in this archive.
    pub fn has_world(&self, world_edid: &str) -> bool {
        let w = world_edid.trim().to_ascii_lowercase();
        self.tiles.keys().any(|(tw, _)| tw == &w)
    }

    /// Count packed LOD tiles belonging to `world_edid`.
    pub fn tile_count_for_world(&self, world_edid: &str) -> usize {
        let w = world_edid.trim().to_ascii_lowercase();
        self.tiles.keys().filter(|(tw, _)| tw == &w).count()
    }

    pub fn tile_count(&self) -> usize {
        self.tiles.len()
    }

    pub fn texture_count(&self) -> usize {
        self.textures.len()
    }

    pub fn settings(&self, world_edid: &str) -> Option<DlodSettings> {
        let w = world_edid.trim().to_ascii_lowercase();
        self.worlds.get(&w).and_then(|m| m.settings)
    }

    /// Build a `WorldLodCatalog` view over all packed tiles for `world_edid`.
    pub fn to_catalog(&self, world_edid: &str) -> WorldLodCatalog {
        let w = world_edid.trim().to_ascii_lowercase();
        let mut cat = WorldLodCatalog::new(&w);
        if let Some(wm) = self.worlds.get(&w) {
            cat.settings = wm.settings;
            cat.buildings_diffuse = wm.buildings_diffuse.clone();
            let _ = &wm.world_edid;
        }
        for ((tw, key), meta) in &self.tiles {
            if tw == &w {
                let _ = (&meta.world_edid, meta.key);
                cat.tiles.insert(
                    *key,
                    LodTileEntry {
                        key: *key,
                        mesh_path: String::new(),
                        diffuse_path: meta.diffuse_key.clone(),
                    },
                );
            }
        }
        cat
    }

    pub fn read_tile_mesh(&self, world_edid: &str, key: LodTileKey) -> Result<Option<LodMeshData>> {
        let w = world_edid.trim().to_ascii_lowercase();
        let Some(meta) = self.tiles.get(&(w, key)) else {
            return Ok(None);
        };
        let mut buf = vec![0u8; meta.byte_len as usize];
        read_exact_at(&self.file, meta.offset, &mut buf)?;
        Ok(Some(decode_lod_mesh_chunk(
            key,
            &buf,
            meta.diffuse_key.as_deref(),
        )?))
    }

    pub fn read_texture(&self, key: &str) -> Result<Option<EncodedEtc2Texture>> {
        let norm = normalize_vfs_path(key);
        let Some(&meta) = self.textures.get(&norm) else {
            return Ok(None);
        };
        let mut buf = vec![0u8; meta.byte_len as usize];
        read_exact_at(&self.file, meta.offset, &mut buf)?;
        Ok(Some(decode_lod_tex_chunk(&buf)?))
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
                "unexpected EOF in .oblod read_at",
            ));
        }
        offset += n as u64;
        buf = &mut buf[n..];
    }
    Ok(())
}

#[cfg(not(unix))]
fn read_exact_at(file: &File, offset: u64, buf: &mut [u8]) -> std::io::Result<()> {
    let mut cloned = file.try_clone()?;
    cloned.seek(SeekFrom::Start(offset))?;
    cloned.read_exact(buf)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::etc2::encode_etc2_mipchain;

    #[test]
    fn oblod_roundtrip_terrain_blocks_and_etc2_texture() {
        let dir = std::env::temp_dir().join(format!("openbryo_oblod_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let out_path = dir.join("world_lod.oblod");

        let settings = DlodSettings {
            min_level: 4,
            max_level: 32,
            stride: 128,
            sw_x: -64,
            sw_y: -64,
            ne_x: 63,
            ne_y: 63,
            min_block_level: 4,
        };
        let tkey = LodTileKey::new(LodTileKind::Terrain, 32, -32, 0);
        let mut tmesh = LodMeshData {
            key: tkey,
            positions: vec![
                [0.0, 0.0, 8100.0],
                [131072.0, 0.0, 8300.0],
                [131072.0, 131072.0, 9200.0],
                [0.0, 131072.0, 8800.0],
            ],
            normals: vec![[0.0, 0.0, 1.0]; 4],
            uvs: vec![[0.0, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]],
            indices: vec![0, 1, 2, 0, 2, 3],
            diffuse_path: Some("textures\\landscape\\lod\\wastelandnv\\diffuse\\wastelandnv.n.level32.x-32.y0.dds".into()),
            bbox_min: [0.0; 3],
            bbox_max: [0.0; 3],
            min_surface_z: 8100.0,
            max_surface_z: 9200.0,
            stripped_degenerate_tris: 0,
        };
        tmesh.recompute_bounds();

        let bkey = LodTileKey::new(LodTileKind::Blocks, 4, -20, 0);
        let mut bmesh = LodMeshData {
            key: bkey,
            positions: vec![[100.0, 200.0, 8500.0], [200.0, 200.0, 8500.0], [150.0, 200.0, 9000.0]],
            normals: vec![[0.0, -1.0, 0.0]; 3],
            uvs: vec![[0.1, 0.2], [0.4, 0.2], [0.25, 0.8]],
            indices: vec![0, 1, 2],
            diffuse_path: Some("textures\\landscape\\lod\\wastelandnv\\blocks\\wastelandnv.buildings.dds".into()),
            bbox_min: [0.0; 3],
            bbox_max: [0.0; 3],
            min_surface_z: 8500.0,
            max_surface_z: 9000.0,
            stripped_degenerate_tris: 0,
        };
        bmesh.recompute_bounds();

        let rgba = vec![180u8, 150, 110, 255].repeat(8 * 8);
        let enc = encode_etc2_mipchain(&rgba, 8, 8, false);
        let tex_key = "textures\\landscape\\lod\\wastelandnv\\diffuse\\wastelandnv.n.level32.x-32.y0.dds".to_string();

        let written = write_lod_pack(
            &out_path,
            &[LodPackWorldInput {
                world_edid: "WastelandNV".into(),
                settings: Some(settings),
                buildings_diffuse: Some("textures\\landscape\\lod\\wastelandnv\\blocks\\wastelandnv.buildings.dds".into()),
            }],
            &[("wastelandnv".into(), tmesh), ("wastelandnv".into(), bmesh)],
            &[(tex_key.clone(), enc.clone())],
        )
        .expect("write oblod");
        assert!(written > 100);

        let pack = LodPack::open(&out_path).expect("open oblod");
        assert_eq!(pack.tile_count(), 2);
        assert_eq!(pack.texture_count(), 1);
        assert_eq!(pack.settings("WastelandNV"), Some(settings));

        let cat = pack.to_catalog("WastelandNV");
        assert_eq!(cat.count_terrain(32), 1);
        assert_eq!(cat.count_blocks(4), 1);

        let rt = pack.read_tile_mesh("WastelandNV", tkey).unwrap().unwrap();
        assert_eq!(rt.positions.len(), 4);
        assert_eq!(rt.indices.len(), 6);
        assert!((rt.positions[2][2] - 9200.0).abs() < 0.1);
        assert!(rt.normals[0][2] > 0.99);

        let rb = pack.read_tile_mesh("WastelandNV", bkey).unwrap().unwrap();
        assert!((rb.normals[0][1] - (-1.0)).abs() < 0.02);

        let rtex = pack.read_texture(&tex_key).unwrap().unwrap();
        assert_eq!((rtex.width, rtex.height, rtex.mip_count, rtex.format), (8, 8, enc.mip_count, Etc2Format::Rgb8));
        assert_eq!(rtex.data, enc.data);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn oblod_multi_world_roundtrip_and_v16_compat() {
        let dir = std::env::temp_dir().join(format!("openbryo_oblod_mw_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let out_path = dir.join("world_lod.oblod");

        let make_mesh = |level: u32, gx: i32, gy: i32| -> LodMeshData {
            let mut m = LodMeshData {
                key: LodTileKey::new(LodTileKind::Terrain, level, gx, gy),
                positions: vec![[0.0, 0.0, 100.0], [100.0, 0.0, 100.0], [0.0, 100.0, 200.0]],
                normals: vec![[0.0, 0.0, 1.0]; 3],
                uvs: vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]],
                indices: vec![0, 1, 2],
                diffuse_path: None,
                bbox_min: [0.0; 3],
                bbox_max: [0.0; 3],
                min_surface_z: 100.0,
                max_surface_z: 200.0,
                stripped_degenerate_tris: 0,
            };
            m.recompute_bounds();
            m
        };

        let m_a = make_mesh(8, 0, 0);
        let m_b = make_mesh(4, -4, 0);
        write_lod_pack(
            &out_path,
            &[
                LodPackWorldInput { world_edid: "WorldB".into(), settings: None, buildings_diffuse: None },
                LodPackWorldInput { world_edid: "WorldA".into(), settings: None, buildings_diffuse: None },
            ],
            &[("WorldB".into(), m_b.clone()), ("worlda".into(), m_a.clone())],
            &[],
        )
        .unwrap();

        let pack = LodPack::open(&out_path).unwrap();
        assert_eq!(pack.version(), PACK_SCHEMA_VERSION);
        assert_eq!(pack.world_names(), vec!["worlda".to_string(), "worldb".to_string()]);
        assert!(pack.has_world("WorldA"));
        assert!(pack.has_world("WORLDB"));
        assert!(!pack.has_world("Missing"));
        assert_eq!(pack.tile_count_for_world("worlda"), 1);
        assert_eq!(pack.tile_count_for_world("worldb"), 1);
        assert!(pack.read_tile_mesh("worldb", m_b.key).unwrap().is_some());

        // Patch version header to v16 to verify legacy v16/v17 multi-world archive compatibility.
        let mut raw = fs::read(&out_path).unwrap();
        raw[8..12].copy_from_slice(&16u32.to_le_bytes());
        let v16_path = dir.join("world_lod_v16.oblod");
        fs::write(&v16_path, &raw).unwrap();
        let pack16 = LodPack::open(&v16_path).unwrap();
        assert_eq!(pack16.version(), 16);
        assert_eq!(pack16.tile_count(), 2);

        let _ = fs::remove_dir_all(&dir);
    }
}
