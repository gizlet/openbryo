//! Random-access, zlib-compressed, LRU-cached shared static mesh archive (`statics.obstm`).
//!
//! File layout (little-endian):
//! - Header (24 bytes):
//!   - `magic: [u8; 8]` = `b"OBSTM01\0"`
//!   - `version: u32` (`>= 17`)
//!   - `entry_count: u32`
//!   - `table_offset: u64` (offset of the `mesh_id`-indexed directory table at end of file)
//! - Payload region: contiguous 8-byte aligned zlib-compressed per-mesh payloads (`mesh_id` `0..entry_count`).
//!   Each uncompressed payload stores:
//!   - `aabb: Aabb` (24B, local-space union bounds)
//!   - `batches`: quantized SoA `Vec<MeshBatch>` (`u16` local-AABB positions + `snorm8×3` normals +
//!     `u16` bounded UVs with automatic `f32` fallback for extreme spans + optional `u8×4` colors +
//!     `u16`/`u32` indices).
//! - Directory table at `table_offset` (array of `entry_count` records, `mesh_id == index`):
//!   - `key: str` (canonical normalized NIF path + optional alt-texture tag for inspection)
//!   - `lod_bucket: u8` (`0 = interior/un-decimated`, `1 = exterior large`, `2 = exterior prop`)
//!   - `offset: u64`
//!   - `compressed_len: u32`
//!   - `uncompressed_len: u32`
//!   - `batch_count: u16`
//!   - `vertex_count: u32`
//!   - `triangle_count: u32`
//!   - `opaque_triangle_count: u32` (for exact upfront collider `Vec` reservation on decode)

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use flate2::write::ZlibEncoder;
use flate2::{Compression, Decompress, FlushDecompress};

use openbryo_formats::math::{Aabb, Vec3};
use openbryo_formats::{FormatError, Result};
use openbryo_world::{AlphaMode, MeshBatch, Vertex};

use crate::binio::{BinReader, BinWriter};
use crate::obcell::{read_mesh_batches_quantized, write_mesh_batches_quantized};

mod motion;
use crate::{is_supported_pack_schema_version, PACK_SCHEMA_VERSION};

pub const OBSTM_MAGIC: &[u8; 8] = b"OBSTM01\0";
const HEADER_SIZE: usize = 24;
const MAX_UNCOMPRESSED_MESH_BYTES: usize = 128 * 1024 * 1024;
/// Default bounded CPU cache budget for decoded local-space `StaticMesh`es (`16 MiB`).
pub const DEFAULT_STATIC_MESH_CACHE_BYTES: usize = 16 * 1024 * 1024;

/// Compact local-space Havok collision triangle stored inside `statics.obstm` (Pack v22+).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StaticCollisionTri {
    pub verts: [Vec3; 3],
    pub material: u8,
}

/// Decoded local-space static mesh entry stored in `statics.obstm`.
#[derive(Clone, Debug)]
pub struct StaticMesh {
    pub aabb: Aabb,
    pub batches: Vec<MeshBatch>,
    /// True when the source NIF authored Havok `bhk*` collision (Pack v22+; `false` on v17–v21).
    pub has_bhk: bool,
    /// Solid-layer Havok collision triangles in local NIF space (preserved before QEM decimation).
    pub collision_tris: Vec<StaticCollisionTri>,
}

impl StaticMesh {
    /// Approximate heap byte footprint (bytes) of this decoded `StaticMesh`.
    pub fn approx_bytes(&self) -> usize {
        let mut total = std::mem::size_of::<Self>()
            + self.batches.capacity() * std::mem::size_of::<MeshBatch>()
            + self.collision_tris.len() * std::mem::size_of::<StaticCollisionTri>();
        for b in &self.batches {
            total += b.vertices.len() * std::mem::size_of::<Vertex>()
                + b.indices.len() * std::mem::size_of::<u32>()
                + b.texture_path.as_ref().map(|s| s.len() + 24).unwrap_or(0)
                + 64;
        }
        total
    }

    pub fn vertex_count(&self) -> usize {
        self.batches.iter().map(|b| b.vertices.len()).sum()
    }

    pub fn triangle_count(&self) -> usize {
        self.batches.iter().map(|b| b.indices.len() / 3).sum()
    }

    pub fn opaque_triangle_count(&self) -> usize {
        if self.has_bhk {
            return self.collision_tris.len();
        }
        self.batches
            .iter()
            .filter(|b| matches!(b.alpha_mode, AlphaMode::Opaque))
            .map(|b| b.indices.len() / 3)
            .sum()
    }
}

/// Compact static `REFR` instance reference stored inside `.obcell` v17 (37 bytes uncompressed).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StaticMeshInstance {
    pub mesh_id: u32,
    pub refr_form_id: u32,
    pub pos: [f32; 3],
    pub rot: [f32; 3],
    pub scale: f32,
    pub lod_tier: u8,
    pub collidable: bool,
    /// True when this static placement starts disabled (e.g. `InitiallyDisabled` / `XESP`-governed).
    /// Encoded in bit `0x08` of `.obcell` v19 instance flags (defaults to `false` on v17–v18).
    pub initially_disabled: bool,
}

/// Compact pickable `WorldItemInstance` mesh reference stored inside `.obcell` v17 (32 bytes uncompressed).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WorldItemMeshRef {
    pub mesh_id: u32,
    pub rot: [f32; 3],
    pub scale: f32,
    pub max_draw_dist: f32,
}

/// Directory metadata for a single entry in `statics.obstm`.
#[derive(Clone, Debug)]
pub struct StaticMeshMeta {
    pub mesh_id: u32,
    pub key: String,
    pub lod_bucket: u8,
    pub offset: u64,
    pub compressed_len: u32,
    pub uncompressed_len: u32,
    pub batch_count: u16,
    pub vertex_count: u32,
    pub triangle_count: u32,
    pub opaque_triangle_count: u32,
}

/// Live LRU cache telemetry exposed by [`StaticMeshPack::cache_stats`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StaticMeshCacheStats {
    pub entry_count: usize,
    pub cached_meshes: usize,
    pub cached_bytes: usize,
    pub max_cache_bytes: usize,
    pub peak_cached_bytes: usize,
    pub hits: u64,
    pub misses: u64,
    pub evictions: u64,
}

/// Streaming writer for `statics.obstm` — compresses and writes each unique `StaticMesh` as it is
/// registered so packing full multi-thousand-cell worldspaces stays constant-memory.
pub struct StaticMeshWriter {
    file: File,
    cur_offset: u64,
    entries: Vec<StaticMeshMeta>,
}

impl StaticMeshWriter {
    pub fn create<P: AsRef<Path>>(path: P) -> Result<Self> {
        if let Some(parent) = path.as_ref().parent() {
            fs::create_dir_all(parent)?;
        }
        let mut file = File::create(path.as_ref())?;
        file.write_all(&[0u8; HEADER_SIZE])?;
        Ok(Self {
            file,
            cur_offset: HEADER_SIZE as u64,
            entries: Vec::new(),
        })
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Encode, zlib-compress, and append one `StaticMesh`, returning its assigned `mesh_id`.
    pub fn push_mesh(&mut self, key: String, lod_bucket: u8, mesh: &StaticMesh) -> Result<u32> {
        let mesh_id = self.entries.len() as u32;
        let vertex_count = mesh.vertex_count() as u32;
        let triangle_count = mesh.triangle_count() as u32;
        let opaque_triangle_count = mesh.opaque_triangle_count() as u32;
        let batch_count = mesh.batches.len().min(u16::MAX as usize) as u16;

        let mut w = BinWriter::with_capacity(
            64 + mesh.vertex_count() * 18
                + mesh.triangle_count() * 6
                + mesh.collision_tris.len() * 19,
        );
        w.write_aabb(&mesh.aabb);
        write_mesh_batches_quantized(&mut w, &mesh.batches);
        // Pack v22+: append compact Havok `bhk*` collision triangles (u16 quantized when span fits).
        write_static_collision(&mut w, mesh.has_bhk, &mesh.collision_tris);
        // Optional tail inside this mesh's bounded zlib payload. Existing meshes
        // without script-addressable surfaces retain the exact previous layout.
        let named = mesh.batches.iter().filter(|b| b.material.texture_target.is_some()).count();
        if named > 0 {
            w.write_bytes(b"SWAP");
            w.write_u32(named as u32);
            for (index, batch) in mesh.batches.iter().enumerate() {
                if let Some(target) = &batch.material.texture_target {
                    w.write_u32(index as u32);
                    w.write_str(&target.node);
                }
            }
        }
        motion::write(&mut w, &mesh.batches)?;
        let raw = w.into_bytes();
        let uncompressed_len = raw.len() as u32;

        let mut enc = ZlibEncoder::new(Vec::with_capacity(raw.len() / 2), Compression::default());
        enc.write_all(&raw)?;
        let compressed = enc.finish()?;

        // 8-byte align each payload for neat pread access.
        let pad = ((8 - (self.cur_offset % 8)) % 8) as usize;
        if pad > 0 {
            self.file.write_all(&[0u8; 8][..pad])?;
            self.cur_offset += pad as u64;
        }
        let offset = self.cur_offset;
        self.file.write_all(&compressed)?;
        self.cur_offset += compressed.len() as u64;

        self.entries.push(StaticMeshMeta {
            mesh_id,
            key,
            lod_bucket,
            offset,
            compressed_len: compressed.len() as u32,
            uncompressed_len,
            batch_count,
            vertex_count,
            triangle_count,
            opaque_triangle_count,
        });
        Ok(mesh_id)
    }

    /// Write the directory table, patch the 24-byte header, and return total written bytes.
    pub fn finish(mut self) -> Result<usize> {
        let mut table = BinWriter::with_capacity(self.entries.len() * 88);
        for e in &self.entries {
            table.write_str(&e.key);
            table.write_u8(e.lod_bucket);
            table.write_u64(e.offset);
            table.write_u32(e.compressed_len);
            table.write_u32(e.uncompressed_len);
            table.write_u16(e.batch_count);
            table.write_u32(e.vertex_count);
            table.write_u32(e.triangle_count);
            table.write_u32(e.opaque_triangle_count);
        }
        let table_offset = self.cur_offset;
        let table_bytes = table.as_bytes();
        self.file.write_all(table_bytes)?;
        let total_size = table_offset as usize + table_bytes.len();

        let mut hdr = BinWriter::with_capacity(HEADER_SIZE);
        hdr.write_bytes(OBSTM_MAGIC);
        hdr.write_u32(PACK_SCHEMA_VERSION);
        hdr.write_u32(self.entries.len() as u32);
        hdr.write_u64(table_offset);
        self.file.seek(SeekFrom::Start(0))?;
        self.file.write_all(hdr.as_bytes())?;
        self.file.flush()?;
        Ok(total_size)
    }
}

/// Convenience batch writer for `statics.obstm`.
pub fn write_static_mesh_pack<P: AsRef<Path>>(
    path: P,
    items: &[(String, u8, StaticMesh)],
) -> Result<usize> {
    let mut writer = StaticMeshWriter::create(path)?;
    for (key, lod_bucket, mesh) in items {
        let _ = writer.push_mesh(key.clone(), *lod_bucket, mesh)?;
    }
    writer.finish()
}

struct CachedMeshEntry {
    mesh: Arc<StaticMesh>,
    bytes: usize,
    last_used: u64,
}

struct StaticMeshLru {
    map: HashMap<u32, CachedMeshEntry>,
    cached_bytes: usize,
    max_cache_bytes: usize,
    peak_cached_bytes: usize,
    clock: u64,
    hits: u64,
    misses: u64,
    evictions: u64,
}

impl StaticMeshLru {
    fn new(max_cache_bytes: usize) -> Self {
        Self {
            map: HashMap::new(),
            cached_bytes: 0,
            max_cache_bytes,
            peak_cached_bytes: 0,
            clock: 0,
            hits: 0,
            misses: 0,
            evictions: 0,
        }
    }

    fn get(&mut self, mesh_id: u32) -> Option<Arc<StaticMesh>> {
        if let Some(entry) = self.map.get_mut(&mesh_id) {
            self.clock = self.clock.wrapping_add(1);
            entry.last_used = self.clock;
            self.hits += 1;
            Some(Arc::clone(&entry.mesh))
        } else {
            None
        }
    }

    fn insert(&mut self, mesh_id: u32, mesh: Arc<StaticMesh>) -> Arc<StaticMesh> {
        if let Some(existing) = self.map.get_mut(&mesh_id) {
            self.clock = self.clock.wrapping_add(1);
            existing.last_used = self.clock;
            return Arc::clone(&existing.mesh);
        }
        let bytes = mesh.approx_bytes();
        // Never exceed `max_cache_bytes`: oversized single meshes are returned directly without caching.
        if bytes <= self.max_cache_bytes {
            while self.cached_bytes.saturating_add(bytes) > self.max_cache_bytes
                && !self.map.is_empty()
            {
                if let Some((&oldest_id, _)) = self.map.iter().min_by_key(|(_, v)| v.last_used) {
                    if let Some(removed) = self.map.remove(&oldest_id) {
                        self.cached_bytes = self.cached_bytes.saturating_sub(removed.bytes);
                        self.evictions += 1;
                    }
                } else {
                    break;
                }
            }
            self.clock = self.clock.wrapping_add(1);
            self.map.insert(
                mesh_id,
                CachedMeshEntry {
                    mesh: Arc::clone(&mesh),
                    bytes,
                    last_used: self.clock,
                },
            );
            self.cached_bytes = self.cached_bytes.saturating_add(bytes);
            if self.cached_bytes > self.peak_cached_bytes {
                self.peak_cached_bytes = self.cached_bytes;
            }
        }
        mesh
    }

    fn evict_to_budget(&mut self) {
        while self.cached_bytes > self.max_cache_bytes && !self.map.is_empty() {
            if let Some((&oldest_id, _)) = self.map.iter().min_by_key(|(_, v)| v.last_used) {
                if let Some(removed) = self.map.remove(&oldest_id) {
                    self.cached_bytes = self.cached_bytes.saturating_sub(removed.bytes);
                    self.evictions += 1;
                }
            } else {
                break;
            }
        }
    }
}

/// Thread-safe O(1) random-access reader for `statics.obstm` with a strictly bounded LRU CPU cache.
pub struct StaticMeshPack {
    path: PathBuf,
    file: File,
    file_bytes: u64,
    version: u32,
    entries: Vec<StaticMeshMeta>,
    cache: Mutex<StaticMeshLru>,
}

impl StaticMeshPack {
    /// Open `statics.obstm` with the default `16 MiB` decoded CPU LRU cache budget.
    pub fn open<P: AsRef<Path>>(path: P) -> Result<Self> {
        Self::open_with_budget(path, DEFAULT_STATIC_MESH_CACHE_BYTES)
    }

    /// Open `statics.obstm` with an explicit decoded CPU LRU cache budget (bytes).
    pub fn open_with_budget<P: AsRef<Path>>(path: P, max_cache_bytes: usize) -> Result<Self> {
        let path = path.as_ref().to_path_buf();
        let file = File::open(&path)?;
        let file_bytes = file.metadata()?.len();
        if file_bytes < HEADER_SIZE as u64 {
            return Err(FormatError::InvalidData("truncated .obstm header".into()));
        }

        let mut hdr = [0u8; HEADER_SIZE];
        read_exact_at(&file, 0, &mut hdr)?;
        let mut hr = BinReader::new(&hdr);
        let magic = hr.read_array::<8>()?;
        if &magic != OBSTM_MAGIC {
            return Err(FormatError::InvalidData("bad .obstm magic".into()));
        }
        let version = hr.read_u32()?;
        if !is_supported_pack_schema_version(version) || version < 17 {
            return Err(FormatError::Unsupported(format!(
                "unsupported .obstm schema version {version}"
            )));
        }
        let entry_count = hr.read_u32()? as usize;
        let table_offset = hr.read_u64()?;
        if table_offset < HEADER_SIZE as u64 || table_offset > file_bytes {
            return Err(FormatError::InvalidData("invalid .obstm table offset".into()));
        }

        let table_len = (file_bytes - table_offset) as usize;
        let mut table_buf = vec![0u8; table_len];
        read_exact_at(&file, table_offset, &mut table_buf)?;

        let mut tr = BinReader::new(&table_buf);
        let mut entries = Vec::with_capacity(entry_count);
        for i in 0..entry_count {
            let key = tr.read_str()?;
            let lod_bucket = tr.read_u8()?;
            let offset = tr.read_u64()?;
            let compressed_len = tr.read_u32()?;
            let uncompressed_len = tr.read_u32()?;
            let batch_count = tr.read_u16()?;
            let vertex_count = tr.read_u32()?;
            let triangle_count = tr.read_u32()?;
            let opaque_triangle_count = tr.read_u32()?;
            if offset
                .checked_add(compressed_len as u64)
                .map(|end| end > table_offset)
                .unwrap_or(true)
            {
                return Err(FormatError::InvalidData(format!(
                    ".obstm entry {i} payload exceeds table offset"
                )));
            }
            if uncompressed_len as usize > MAX_UNCOMPRESSED_MESH_BYTES {
                return Err(FormatError::InvalidData(format!(
                    ".obstm entry {i} uncompressed size {uncompressed_len} exceeds cap"
                )));
            }
            entries.push(StaticMeshMeta {
                mesh_id: i as u32,
                key,
                lod_bucket,
                offset,
                compressed_len,
                uncompressed_len,
                batch_count,
                vertex_count,
                triangle_count,
                opaque_triangle_count,
            });
        }

        Ok(Self {
            path,
            file,
            file_bytes,
            version,
            entries,
            cache: Mutex::new(StaticMeshLru::new(max_cache_bytes)),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn file_bytes(&self) -> u64 {
        self.file_bytes
    }

    pub fn version(&self) -> u32 {
        self.version
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn meta(&self, mesh_id: u32) -> Option<&StaticMeshMeta> {
        self.entries.get(mesh_id as usize)
    }

    pub fn all_meta(&self) -> &[StaticMeshMeta] {
        &self.entries
    }

    /// Update the decoded LRU cache ceiling (bytes), evicting oldest entries immediately if needed.
    pub fn set_cache_budget(&self, max_cache_bytes: usize) {
        if let Ok(mut guard) = self.cache.lock() {
            guard.max_cache_bytes = max_cache_bytes;
            guard.evict_to_budget();
        }
    }

    /// Drop all decoded cached meshes (retaining only the compact directory table).
    pub fn clear_cache(&self) {
        if let Ok(mut guard) = self.cache.lock() {
            guard.map.clear();
            guard.cached_bytes = 0;
        }
    }

    /// Current live bytes held in the decoded static-mesh LRU cache.
    pub fn cached_bytes(&self) -> usize {
        self.cache
            .lock()
            .map(|g| g.cached_bytes)
            .unwrap_or_else(|e| e.into_inner().cached_bytes)
    }

    /// Return current LRU cache statistics and peak memory usage.
    pub fn cache_stats(&self) -> StaticMeshCacheStats {
        let guard = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        StaticMeshCacheStats {
            entry_count: self.entries.len(),
            cached_meshes: guard.map.len(),
            cached_bytes: guard.cached_bytes,
            max_cache_bytes: guard.max_cache_bytes,
            peak_cached_bytes: guard.peak_cached_bytes,
            hits: guard.hits,
            misses: guard.misses,
            evictions: guard.evictions,
        }
    }

    /// Fetch and decode a `StaticMesh` by `mesh_id` in O(1), backed by the bounded LRU cache.
    /// Disk I/O and zlib inflation run outside the cache mutex.
    pub fn get(&self, mesh_id: u32) -> Result<Arc<StaticMesh>> {
        {
            let mut guard = self.cache.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(hit) = guard.get(mesh_id) {
                return Ok(hit);
            }
            guard.misses += 1;
        }

        let meta = self.entries.get(mesh_id as usize).ok_or_else(|| {
            FormatError::NotFound(format!("static mesh_id {mesh_id} not in .obstm"))
        })?;

        let mut comp = vec![0u8; meta.compressed_len as usize];
        read_exact_at(&self.file, meta.offset, &mut comp)?;

        let uncomp_len = meta.uncompressed_len as usize;
        let mut raw = Vec::with_capacity(uncomp_len);
        let mut dec = Decompress::new(true);
        dec.decompress_vec(&comp, &mut raw, FlushDecompress::Finish)
            .map_err(|e| FormatError::InvalidData(format!(".obstm mesh {mesh_id} inflate failed: {e}")))?;

        let mut r = BinReader::new(&raw);
        let aabb = r.read_aabb()?;
        let mut batches = read_mesh_batches_quantized(&mut r)?;
        let (has_bhk, collision_tris) = if self.version >= 22 && r.remaining() >= 1 {
            read_static_collision(&mut r)?
        } else {
            (false, Vec::new())
        };
        if raw[r.pos()..].starts_with(b"SWAP") {
            r.read_slice(4)?;
            let count = r.read_u32()? as usize;
            if count > batches.len() {
                return Err(FormatError::InvalidData("too many SwapTexture nodes".into()));
            }
            for _ in 0..count {
                let index = r.read_u32()? as usize;
                let node = r.read_str()?;
                let batch = batches.get_mut(index).filter(|b| b.material.texture_target.is_none())
                    .ok_or_else(|| FormatError::InvalidData("invalid SwapTexture batch".into()))?;
                batch.material.texture_target = Some(Box::new(openbryo_world::TextureTarget {
                    reference: 0, node,
                }));
            }
        }
        motion::read(&raw[r.pos()..], &mut batches)?;
        let decoded = Arc::new(StaticMesh {
            aabb,
            batches,
            has_bhk,
            collision_tris,
        });

        let mut guard = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        Ok(guard.insert(mesh_id, decoded))
    }
}

fn write_static_collision(w: &mut BinWriter, has_bhk: bool, tris: &[StaticCollisionTri]) {
    w.write_bool(has_bhk);
    if !has_bhk {
        return;
    }
    w.write_u32(tris.len() as u32);
    if tris.is_empty() {
        return;
    }
    let mut pmin = [f32::INFINITY; 3];
    let mut pmax = [f32::NEG_INFINITY; 3];
    let mut all_finite = true;
    for t in tris {
        for v in t.verts {
            let a = v.to_array();
            for c in 0..3 {
                if !a[c].is_finite() {
                    all_finite = false;
                } else {
                    pmin[c] = pmin[c].min(a[c]);
                    pmax[c] = pmax[c].max(a[c]);
                }
            }
        }
    }
    let span = [pmax[0] - pmin[0], pmax[1] - pmin[1], pmax[2] - pmin[2]];
    let use_u16 = all_finite
        && pmin[0].is_finite()
        && span.iter().all(|&s| s.is_finite() && s <= 65535.0);
    w.write_bool(use_u16);
    if use_u16 {
        w.write_f32x3(pmin);
        w.write_f32x3(pmax);
        let q = |val: f32, mn: f32, sp: f32| -> u16 {
            if sp <= 1e-6 {
                0
            } else {
                (((val - mn) / sp) * 65535.0).round().clamp(0.0, 65535.0) as u16
            }
        };
        for t in tris {
            for v in t.verts {
                w.write_u16(q(v.x, pmin[0], span[0]));
                w.write_u16(q(v.y, pmin[1], span[1]));
                w.write_u16(q(v.z, pmin[2], span[2]));
            }
            w.write_u8(t.material);
        }
    } else {
        for t in tris {
            for v in t.verts {
                w.write_vec3(v);
            }
            w.write_u8(t.material);
        }
    }
}

fn read_static_collision(r: &mut BinReader<'_>) -> Result<(bool, Vec<StaticCollisionTri>)> {
    let has_bhk = r.read_bool()?;
    if !has_bhk {
        return Ok((false, Vec::new()));
    }
    let n = r.read_u32()? as usize;
    if n == 0 {
        return Ok((true, Vec::new()));
    }
    let use_u16 = r.read_bool()?;
    let mut out = Vec::with_capacity(n.min(262_144));
    if use_u16 {
        let pmin = r.read_f32x3()?;
        let pmax = r.read_f32x3()?;
        let step = [
            (pmax[0] - pmin[0]) / 65535.0,
            (pmax[1] - pmin[1]) / 65535.0,
            (pmax[2] - pmin[2]) / 65535.0,
        ];
        let bytes = r.read_slice(
            n.checked_mul(19)
                .ok_or_else(|| FormatError::InvalidData(".obstm collision len overflow".into()))?,
        )?;
        let dq = |q: u16, mn: f32, mx: f32, st: f32| -> f32 {
            if q == 65535 {
                mx
            } else {
                mn + (q as f32) * st
            }
        };
        for ch in bytes.chunks_exact(19) {
            let rv = |o: usize| {
                Vec3::new(
                    dq(u16::from_le_bytes([ch[o], ch[o + 1]]), pmin[0], pmax[0], step[0]),
                    dq(u16::from_le_bytes([ch[o + 2], ch[o + 3]]), pmin[1], pmax[1], step[1]),
                    dq(u16::from_le_bytes([ch[o + 4], ch[o + 5]]), pmin[2], pmax[2], step[2]),
                )
            };
            out.push(StaticCollisionTri {
                verts: [rv(0), rv(6), rv(12)],
                material: ch[18],
            });
        }
    } else {
        for _ in 0..n {
            let v0 = r.read_vec3()?;
            let v1 = r.read_vec3()?;
            let v2 = r.read_vec3()?;
            let material = r.read_u8()?;
            out.push(StaticCollisionTri {
                verts: [v0, v1, v2],
                material,
            });
        }
    }
    Ok((true, out))
}

#[cfg(unix)]
fn read_exact_at(file: &File, mut offset: u64, mut buf: &mut [u8]) -> std::io::Result<()> {
    use std::os::unix::fs::FileExt;
    while !buf.is_empty() {
        let n = file.read_at(buf, offset)?;
        if n == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "unexpected EOF in .obstm read_at",
            ));
        }
        offset += n as u64;
        buf = &mut buf[n..];
    }
    Ok(())
}

#[cfg(not(unix))]
fn read_exact_at(file: &File, offset: u64, buf: &mut [u8]) -> std::io::Result<()> {
    use std::io::Read;
    let mut cloned = file.try_clone()?;
    cloned.seek(SeekFrom::Start(offset))?;
    cloned.read_exact(buf)
}

#[cfg(test)]
mod tests {
    use super::*;
    use openbryo_formats::math::Vec3;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static TEST_SEQ: AtomicUsize = AtomicUsize::new(0);

    fn temp_obstm_path(tag: &str) -> PathBuf {
        let id = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!("openbryo_obstm_{tag}_{}_{id}.obstm", std::process::id()))
    }

    fn make_box_mesh(size: f32, uv_min: [f32; 2], uv_max: [f32; 2], subdivisions: usize) -> StaticMesh {
        let mut vertices = Vec::with_capacity(subdivisions * 3);
        let mut indices = Vec::with_capacity(subdivisions * 3);
        let mut aabb = Aabb::EMPTY;
        for i in 0..subdivisions {
            let t0 = i as f32 / subdivisions.max(1) as f32;
            let t1 = (i + 1) as f32 / subdivisions.max(1) as f32;
            let pts = [
                [t0 * size - size * 0.5, 0.0, t0 * size * 0.5],
                [t1 * size - size * 0.5, size * 0.25, t0 * size * 0.5],
                [t0 * size - size * 0.5, size * 0.5, t1 * size * 0.5],
            ];
            let uvs = [
                [uv_min[0] + (uv_max[0] - uv_min[0]) * t0, uv_min[1]],
                [uv_min[0] + (uv_max[0] - uv_min[0]) * t1, uv_max[1]],
                [uv_min[0] + (uv_max[0] - uv_min[0]) * t0, (uv_min[1] + uv_max[1]) * 0.5],
            ];
            let base = vertices.len() as u32;
            for k in 0..3 {
                aabb.expand(Vec3::from_array(pts[k]));
                vertices.push(Vertex {
                    pos: pts[k],
                    normal: [0.0, -0.6, 0.8],
                    uv: uvs[k],
                    color: [255, 255, 255, 255],
                });
                indices.push(base + k as u32);
            }
        }
        StaticMesh {
            aabb,
            batches: vec![MeshBatch {
                vertices,
                indices,
                texture_path: Some("textures\\architecture\\test_wall.dds".into()),
                alpha_mode: AlphaMode::Opaque,
                double_sided: false,
                unlit: false,
                layer: 0,
                aabb,
                max_draw_dist: 0.0,
                material: openbryo_world::MaterialProps::default(),
            }],
            has_bhk: false,
            collision_tris: Vec::new(),
        }
    }

    #[test]
    fn controlled_static_motion_roundtrips_alongside_swap_and_rejects_bad_indices() {
        use openbryo_formats::kf::{BoneTrack, KfClip};
        use openbryo_formats::math::Transform;
        use openbryo_formats::nif::motion::{MotionBinding, MotionNode, ObjectRig};
        let mut mesh = make_box_mesh(30., [0., 0.], [1., 1.], 2);
        let node = MotionNode { name: "root".into(), parent: None, bind: Transform::IDENTITY };
        let track = BoneTrack { trans_keys: vec![(0., Vec3::ZERO), (2., Vec3::Z)], ..Default::default() };
        let clip = KfClip { name: "Idle".into(), cycle_type: 0, frequency: 1., duration: 2.,
            tracks: HashMap::from([("root".into(), track)]), ..Default::default() };
        let rig = Arc::new(ObjectRig { nodes: vec![node], clips: vec![clip] });
        mesh.batches[0].material.motion = Some(Box::new(MotionBinding {
            rig, node: 0, placement: Transform::IDENTITY,
        }));
        mesh.batches[0].material.texture_target = Some(Box::new(openbryo_world::TextureTarget {
            node: "surface".into(), reference: 0,
        }));
        let mut writer = BinWriter::new();
        motion::write(&mut writer, &mesh.batches).unwrap();
        let mut tail = writer.into_bytes();
        let mut copy = mesh.batches.clone();
        copy[0].material.motion = None;
        assert!(motion::read(&tail[..tail.len()-1], &mut copy).is_err());
        let n = tail.len();
        tail[n-2..].copy_from_slice(&1u16.to_le_bytes());
        assert!(motion::read(&tail, &mut copy).is_err());
        assert!(copy[0].material.motion.is_none());
        let path = temp_obstm_path("controllers");
        write_static_mesh_pack(&path, &[("test.nif".into(), 0, mesh)]).unwrap();
        let loaded = StaticMeshPack::open(&path).unwrap().get(0).unwrap();
        let material = &loaded.batches[0].material;
        assert_eq!(material.texture_target.as_ref().unwrap().node, "surface");
        let m = material.motion.as_ref().unwrap();
        assert_eq!(m.sample(0, 3.).unwrap().translation.z, 0.5);
        assert!(m.sample(3, 1.).is_none());
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn obstm_roundtrip_quantized_positions_and_tiled_uvs() {
        let path = temp_obstm_path("rt");
        let mesh = make_box_mesh(1000.0, [-12.5, -6.25], [24.75, 18.5], 64);
        let written = write_static_mesh_pack(
            &path,
            &[("meshes\\architecture\\wall01.nif".into(), 0, mesh.clone())],
        )
        .unwrap();
        assert!(written > 64);

        let pack = StaticMeshPack::open(&path).unwrap();
        assert_eq!(pack.len(), 1);
        assert_eq!(pack.version(), PACK_SCHEMA_VERSION);
        let meta = pack.meta(0).unwrap();
        assert_eq!(meta.triangle_count, 64);
        assert_eq!(meta.opaque_triangle_count, 64);
        assert_eq!(meta.vertex_count, 192);

        let dec = pack.get(0).unwrap();
        let sb = &mesh.batches[0];
        let db = &dec.batches[0];
        assert_eq!(sb.vertices.len(), db.vertices.len());
        assert_eq!(sb.indices, db.indices);

        let mut max_pos_err = 0.0f32;
        let mut max_uv_err = 0.0f32;
        for (sv, dv) in sb.vertices.iter().zip(db.vertices.iter()) {
            for c in 0..3 {
                max_pos_err = max_pos_err.max((sv.pos[c] - dv.pos[c]).abs());
            }
            for c in 0..2 {
                max_uv_err = max_uv_err.max((sv.uv[c] - dv.uv[c]).abs());
            }
            assert_eq!(dv.color, [255, 255, 255, 255]);
        }
        assert!(
            max_pos_err < 0.05,
            "quantized position error {max_pos_err} exceeded 0.05"
        );
        assert!(
            max_uv_err < 0.002,
            "quantized tiled UV error {max_uv_err} exceeded 0.002"
        );

        let _ = fs::remove_file(&path);
    }

    #[test]
    fn obstm_lru_cache_evicts_strictly_under_byte_budget() {
        let path = temp_obstm_path("lru");
        let mut items = Vec::new();
        for i in 0..16 {
            items.push((
                format!("meshes\\rock_{i:02}.nif"),
                1u8,
                make_box_mesh(400.0 + i as f32 * 10.0, [0.0, 0.0], [4.0, 4.0], 200),
            ));
        }
        let one_bytes = items[0].2.approx_bytes();
        write_static_mesh_pack(&path, &items).unwrap();

        let budget = one_bytes * 4;
        let pack = StaticMeshPack::open_with_budget(&path, budget).unwrap();

        // Warm 4 meshes -> all fit, 0 evictions.
        for id in 0..4u32 {
            let _ = pack.get(id).unwrap();
        }
        let st = pack.cache_stats();
        assert_eq!(st.cached_meshes, 4);
        assert_eq!(st.evictions, 0);
        assert!(st.cached_bytes <= budget);

        // Touch mesh 0 (hit) so mesh 1 becomes LRU.
        let _ = pack.get(0).unwrap();
        assert_eq!(pack.cache_stats().hits, 1);

        // Load meshes 4..16 -> must evict oldest and stay strictly <= budget.
        for id in 4..16u32 {
            let _ = pack.get(id).unwrap();
            let cur = pack.cache_stats();
            assert!(
                cur.cached_bytes <= budget,
                "LRU cache {} exceeded budget {} after loading mesh {id}",
                cur.cached_bytes,
                budget
            );
        }
        let final_st = pack.cache_stats();
        assert_eq!(final_st.evictions, 12);
        assert_eq!(final_st.misses, 16);
        assert!(final_st.peak_cached_bytes <= budget);

        let _ = fs::remove_file(&path);
    }

    #[test]
    fn obstm_extreme_uv_span_falls_back_to_f32_losslessly() {
        let path = temp_obstm_path("extreme_uv");
        let mesh = make_box_mesh(100.0, [-500.25, 0.0], [1234.5, 999.75], 8);
        write_static_mesh_pack(&path, &[("meshes\\huge_uv.nif".into(), 0, mesh.clone())]).unwrap();

        let pack = StaticMeshPack::open(&path).unwrap();
        let dec = pack.get(0).unwrap();
        for (sv, dv) in mesh.batches[0].vertices.iter().zip(dec.batches[0].vertices.iter()) {
            assert_eq!(sv.uv, dv.uv);
        }
        let _ = fs::remove_file(&path);
    }
}
