//! Runtime auto-detection and zero-overhead loader for packed `.openbryo/` datasets.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use openbryo_formats::bsa::Vfs;
use openbryo_formats::esm::EsmIndex;
use openbryo_formats::{FormatError, Result};
use openbryo_world::actors::AnimLibrary;
use openbryo_world::scene::{CellTarget, DoorCellTarget, NifCache, Scene};
use openbryo_world::streaming::{diff_streaming_window, CellChunk, WorldStreamer};

use crate::binio::{BinReader, BinWriter};
use crate::manifest::{PackManifest, PackedCellEntry};
use crate::obanim::AnimPack;
use crate::obcell::{
    inspect_scene_instances, read_scene_file_with_statics, read_scene_file_with_statics_filtered,
    SceneInstanceInspection,
};
use crate::obfp::FirstPersonNifPack;
use crate::obidx::read_esm_index_file;
use crate::oblod::LodPack;
use crate::obmsh::MeshPack;
use crate::obstm::StaticMeshPack;
use crate::obtex::TexturePack;
use crate::obvox::{LipPack, VoicePack};
use crate::PACK_DIR_NAME;

/// Case-insensitive multi-root relative file lookup (fixes Linux case sensitivity for
/// `.obvid` `ExternalPath` audio, `Credits.txt`, `Video/`, etc.).
pub fn find_file_case_insensitive(roots: &[&Path], rel_path: &str) -> Option<PathBuf> {
    let norm = rel_path.trim().replace('\\', "/");
    let segs: Vec<&str> = norm
        .split('/')
        .filter(|s| !s.is_empty() && *s != ".")
        .collect();
    if segs.is_empty() {
        return None;
    }
    for root in roots {
        if !root.is_dir() {
            continue;
        }
        let direct = root.join(&norm);
        if direct.is_file() {
            return Some(direct);
        }
        let mut cur = (*root).to_path_buf();
        let mut ok = true;
        for (i, seg) in segs.iter().enumerate() {
            let is_last = i + 1 == segs.len();
            let direct_seg = cur.join(seg);
            if (is_last && direct_seg.is_file()) || (!is_last && direct_seg.is_dir()) {
                cur = direct_seg;
                continue;
            }
            let found = fs::read_dir(&cur).ok().and_then(|rd| {
                rd.flatten().map(|e| e.path()).find(|p| {
                    let kind_ok = if is_last { p.is_file() } else { p.is_dir() };
                    kind_ok
                        && p.file_name()
                            .and_then(|n| n.to_str())
                            .map(|n| n.eq_ignore_ascii_case(seg))
                            .unwrap_or(false)
                })
            });
            if let Some(next) = found {
                cur = next;
            } else {
                ok = false;
                break;
            }
        }
        if ok && cur.is_file() {
            return Some(cur);
        }
    }
    None
}

/// Normalize a requested Bink/video filename to its lowercase stem (stripping directory and `.bik`/`.obvid`).
pub fn normalize_video_stem(filename: &str) -> String {
    let norm = filename.trim().replace('\\', "/");
    let base = norm.rsplit('/').next().unwrap_or(&norm);
    let low = base.to_ascii_lowercase();
    low.strip_suffix(".obvid")
        .or_else(|| low.strip_suffix(".bik"))
        .or_else(|| low.strip_suffix(".bk2"))
        .unwrap_or(&low)
        .to_string()
}

const ACTOR_CELLS_MAGIC: &[u8; 8] = b"OBACM01\0";
const ACTOR_CELLS_VERSION: u32 = 1;
const LEGACY_ACTOR_SCAN_LIMIT: usize = 16;

/// Write `.openbryo/actor_cells.bin` mapping `(ref_id, base_id) -> cell_key` for O(1) standalone
/// cross-cell actor spawning without scanning thousands of `.obcell` files.
pub fn write_actor_cell_index<P: AsRef<Path>>(
    path: P,
    entries: &[(u32, u32, String)],
) -> Result<usize> {
    let mut key_to_idx: HashMap<&str, u32> = HashMap::new();
    let mut cell_keys: Vec<&str> = Vec::new();
    let mut rows: Vec<(u32, u32, u32)> = Vec::with_capacity(entries.len());
    for (ref_id, base_id, cell_key) in entries {
        let idx = if let Some(&i) = key_to_idx.get(cell_key.as_str()) {
            i
        } else {
            let i = cell_keys.len() as u32;
            key_to_idx.insert(cell_key.as_str(), i);
            cell_keys.push(cell_key.as_str());
            i
        };
        rows.push((*ref_id, *base_id, idx));
    }
    rows.sort_unstable();
    rows.dedup();

    let mut w = BinWriter::with_capacity(16 + cell_keys.len() * 32 + rows.len() * 12);
    w.write_bytes(ACTOR_CELLS_MAGIC);
    w.write_u32(ACTOR_CELLS_VERSION);
    w.write_u32(cell_keys.len() as u32);
    for k in &cell_keys {
        let b = k.as_bytes();
        let len = b.len().min(u16::MAX as usize);
        w.write_u16(len as u16);
        w.write_bytes(&b[..len]);
    }
    w.write_u32(rows.len() as u32);
    for (ref_id, base_id, cell_idx) in &rows {
        w.write_u32(*ref_id);
        w.write_u32(*base_id);
        w.write_u32(*cell_idx);
    }
    let bytes = w.into_bytes();
    if let Some(parent) = path.as_ref().parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path.as_ref(), &bytes)?;
    Ok(bytes.len())
}

fn read_actor_cell_index(
    path: &Path,
    cell_by_key_lower: &HashMap<String, usize>,
) -> Result<(HashMap<u32, usize>, HashMap<u32, Vec<usize>>)> {
    let bytes = fs::read(path)?;
    if bytes.len() < 16 {
        return Err(FormatError::InvalidData("truncated actor_cells.bin".into()));
    }
    let mut r = BinReader::new(&bytes);
    let magic = r.read_array::<8>()?;
    if &magic != ACTOR_CELLS_MAGIC {
        return Err(FormatError::InvalidData("bad actor_cells.bin magic".into()));
    }
    let version = r.read_u32()?;
    if version != ACTOR_CELLS_VERSION {
        return Err(FormatError::Unsupported(format!(
            "unsupported actor_cells.bin version {version}"
        )));
    }
    let key_count = r.read_u32()? as usize;
    let mut resolved_keys: Vec<Option<usize>> = Vec::with_capacity(key_count.min(65_536));
    for _ in 0..key_count {
        let klen = r.read_u16()? as usize;
        let kb = r.read_slice(klen)?;
        let ks = std::str::from_utf8(kb)
            .map_err(|_| FormatError::InvalidData("non-utf8 key in actor_cells.bin".into()))?;
        resolved_keys.push(cell_by_key_lower.get(&ks.to_ascii_lowercase()).copied());
    }
    let row_count = r.read_u32()? as usize;
    let mut ref_to_cell: HashMap<u32, usize> = HashMap::with_capacity(row_count.min(65_536));
    let mut base_to_cells: HashMap<u32, Vec<usize>> = HashMap::new();
    for _ in 0..row_count {
        let ref_id = r.read_u32()?;
        let base_id = r.read_u32()?;
        let kidx = r.read_u32()? as usize;
        let Some(Some(manifest_idx)) = resolved_keys.get(kidx).copied() else {
            continue;
        };
        if ref_id != 0 {
            ref_to_cell.entry(ref_id).or_insert(manifest_idx);
        }
        if base_id != 0 {
            let list = base_to_cells.entry(base_id).or_default();
            if !list.contains(&manifest_idx) {
                list.push(manifest_idx);
            }
        }
    }
    Ok((ref_to_cell, base_to_cells))
}

fn has_child_entry_ci(dir: &Path, names: &[&str], want_dir: bool) -> bool {
    let Ok(rd) = fs::read_dir(dir) else {
        return false;
    };
    for ent in rd.flatten() {
        let p = ent.path();
        if (want_dir && !p.is_dir()) || (!want_dir && !p.is_file()) {
            continue;
        }
        if let Some(n) = p.file_name().and_then(|s| s.to_str()) {
            if names.iter().any(|cand| n.eq_ignore_ascii_case(cand)) {
                return true;
            }
        }
    }
    false
}

/// Detect 1-level split-mount `.gzla` shard directories beneath `data_dir`.
/// Returns `(extra_pack_dirs, extra_data_dirs)` in deterministic sorted order.
pub fn discover_split_dirs(data_dir: &Path) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let primary_pack_dir = data_dir.join(PACK_DIR_NAME);
    let mut extra_pack_dirs = Vec::new();
    let mut extra_data_dirs = Vec::new();
    let Ok(rd) = fs::read_dir(data_dir) else {
        return (extra_pack_dirs, extra_data_dirs);
    };
    let mut subdirs: Vec<PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    subdirs.sort();
    for sub in subdirs {
        let Some(name) = sub.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name.starts_with('.') {
            continue;
        }
        let candidate_pack = sub.join(PACK_DIR_NAME);
        if candidate_pack.is_dir() && candidate_pack != primary_pack_dir {
            extra_pack_dirs.push(candidate_pack);
            extra_data_dirs.push(sub);
        } else if sub.join("asset.json").is_file()
            || has_child_entry_ci(
                &sub,
                &["Music", "Sound", "Video", "Textures", "Meshes"],
                true,
            )
            || has_child_entry_ci(&sub, &["Credits.txt", "CreditsWacky.txt"], false)
        {
            extra_data_dirs.push(sub);
        }
    }
    (extra_pack_dirs, extra_data_dirs)
}

fn scan_pack_dir_into(root: &Path, map: &mut HashMap<String, PathBuf>) {
    for sub in ["", "cells", "videos"] {
        let dir = if sub.is_empty() {
            root.to_path_buf()
        } else {
            root.join(sub)
        };
        let Ok(rd) = fs::read_dir(&dir) else {
            continue;
        };
        for ent in rd.flatten() {
            let p = ent.path();
            if !p.is_file() {
                continue;
            }
            let Some(fname) = p.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let rel = if sub.is_empty() {
                fname.to_ascii_lowercase()
            } else {
                format!("{sub}/{}", fname.to_ascii_lowercase())
            };
            map.entry(rel).or_insert(p);
        }
    }
}

fn collect_sharded_archives(
    pack_file_map: &HashMap<String, PathBuf>,
    stem: &str,
    ext: &str,
) -> Vec<PathBuf> {
    let exact = format!("{stem}.{ext}");
    let mut numbered: Vec<(u32, String, PathBuf)> = Vec::new();
    let mut primary: Option<PathBuf> = None;
    for (rel, path) in pack_file_map {
        if rel.contains('/') {
            continue;
        }
        if rel == &exact {
            primary = Some(path.clone());
            continue;
        }
        let Some(without_ext) = rel.strip_suffix(&format!(".{ext}")) else {
            continue;
        };
        let suffix = without_ext
            .strip_prefix(&format!("{stem}-"))
            .or_else(|| without_ext.strip_prefix(&format!("{stem}.")));
        if let Some(suf) = suffix {
            if let Ok(num) = suf.parse::<u32>() {
                numbered.push((num, rel.clone(), path.clone()));
            }
        }
    }
    numbered.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    let mut out = Vec::with_capacity(usize::from(primary.is_some()) + numbered.len());
    if let Some(p) = primary {
        out.push(p);
    }
    out.extend(numbered.into_iter().map(|(_, _, p)| p));
    out
}

/// Decode only the requested tiles. Keep the caller working and bound concurrent
/// inflations, including on hosts with many cores. Completion order is immaterial
/// because the streamer takes ownership by coordinate in its usual grid order.
fn decode_window<T: Send>(
    grids: &[(i32, i32)],
    workers: usize,
    decode: impl Fn((i32, i32)) -> Result<T> + Sync,
) -> Result<HashMap<(i32, i32), T>> {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let next = AtomicUsize::new(0);
    let run = || {
        let mut tiles = Vec::new();
        while let Some(&grid) = grids.get(next.fetch_add(1, Ordering::Relaxed)) {
            tiles.push((grid, decode(grid)?));
        }
        Ok::<_, FormatError>(tiles)
    };
    std::thread::scope(|scope| {
        let handles: Vec<_> = (1..workers.min(grids.len()))
            .filter_map(|_| std::thread::Builder::new().spawn_scoped(scope, &run).ok())
            .collect();
        let mut tiles = HashMap::with_capacity(grids.len());
        tiles.extend(run()?);
        for handle in handles {
            tiles.extend(handle.join().expect("tile decoder panicked")?);
        }
        Ok(tiles)
    })
}

/// Handle to an opened `<data_dir>/.openbryo/` packed dataset (including Gizlet Schema 4
/// split-mount layouts where parts live under `<data_dir>/<part>/.openbryo/`).
pub struct PackedDataset {
    data_dir: PathBuf,
    pack_dir: PathBuf,
    extra_pack_dirs: Vec<PathBuf>,
    extra_data_dirs: Vec<PathBuf>,
    manifest: PackManifest,
    pack_file_map: HashMap<String, PathBuf>,
    /// Older baked cells omitted NOTE items from CONT. Recover only directly
    /// authored defaults from the loaded index, never from save-state inventories.
    container_notes: OnceLock<HashMap<u32, Vec<(u32, u32)>>>,
    interior_by_edid_lower: HashMap<String, usize>,
    interior_by_name_lower: HashMap<String, usize>,
    cell_by_key_lower: HashMap<String, usize>,
    exterior_by_world_name_lower: HashMap<(String, String), usize>,
    any_by_name_lower: HashMap<String, usize>,
    exterior_by_coord: HashMap<(String, i32, i32), usize>,
    exterior_tile_by_coord: HashMap<(String, i32, i32), usize>,
    legacy_exterior_indices: Vec<usize>,
    has_tiles_worlds: HashSet<String>,
    has_actor_cell_index: bool,
    actor_ref_to_cell: HashMap<u32, usize>,
    actor_base_to_cells: HashMap<u32, Vec<usize>>,
    textures: Option<TexturePack>,
    meshes_path: Option<PathBuf>,
    meshes: OnceLock<Option<MeshPack>>,
    fp_nifs_path: Option<PathBuf>,
    fp_nifs: OnceLock<Option<FirstPersonNifPack>>,
    statics: Option<StaticMeshPack>,
    anims_path: Option<PathBuf>,
    anims: OnceLock<Option<AnimPack>>,
    voices: Option<VoicePack>,
    lips: Option<LipPack>,
    sfx: Option<Arc<VoicePack>>,
    world_lod: Option<LodPack>,
}

impl PackedDataset {
    /// Lightweight 1-level scan returning `[data_dir, ...split_mount_shard_dirs]` without opening
    /// any archives (useful during pre-boot splash music discovery or test harnesses).
    pub fn discover_data_roots<P: AsRef<Path>>(data_dir: P) -> Vec<PathBuf> {
        let root = data_dir.as_ref().to_path_buf();
        let (_, extras) = discover_split_dirs(&root);
        let mut out = Vec::with_capacity(1 + extras.len());
        out.push(root);
        out.extend(extras);
        out
    }

    /// Automatically detect and open `<data_dir>/.openbryo/pack.json` (or a split-mount
    /// `<data_dir>/<part>/.openbryo/pack.json` produced by `openbryo split-assets`).
    /// Returns `Ok(None)` when `<data_dir>` is a standard raw Bethesda `Data/` directory.
    pub fn try_open<P: AsRef<Path>>(data_dir: P) -> Result<Option<Self>> {
        let data_dir = data_dir.as_ref().to_path_buf();
        let primary_pack_dir = data_dir.join(PACK_DIR_NAME);
        let (mut extra_pack_dirs, extra_data_dirs) = discover_split_dirs(&data_dir);

        let pack_dir = if primary_pack_dir.join("pack.json").is_file() {
            primary_pack_dir
        } else if let Some(pos) = extra_pack_dirs
            .iter()
            .position(|d| d.join("pack.json").is_file())
        {
            extra_pack_dirs.remove(pos)
        } else {
            return Ok(None);
        };
        let manifest = PackManifest::read_from_file(pack_dir.join("pack.json"))?;

        // Pre-scan `.openbryo/`, `.openbryo/cells/`, `.openbryo/videos/` across all pack dirs once.
        let mut pack_file_map: HashMap<String, PathBuf> = HashMap::new();
        scan_pack_dir_into(&pack_dir, &mut pack_file_map);
        for d in &extra_pack_dirs {
            scan_pack_dir_into(d, &mut pack_file_map);
        }

        // Build O(1) cell lookup indices from manifest.
        let cell_n = manifest.cells.len();
        let mut interior_by_edid_lower = HashMap::with_capacity(cell_n / 8 + 16);
        let mut interior_by_name_lower = HashMap::with_capacity(cell_n / 4 + 32);
        let mut cell_by_key_lower = HashMap::with_capacity(cell_n);
        let mut exterior_by_world_name_lower = HashMap::with_capacity(cell_n / 4 + 32);
        let mut any_by_name_lower = HashMap::with_capacity(cell_n * 2);
        let mut exterior_by_coord: HashMap<(String, i32, i32), usize> =
            HashMap::with_capacity(cell_n);
        let mut exterior_tile_by_coord: HashMap<(String, i32, i32), usize> =
            HashMap::with_capacity(cell_n);
        let mut legacy_exterior_indices = Vec::new();
        let mut has_tiles_worlds = HashSet::new();

        for (idx, c) in manifest.cells.iter().enumerate() {
            let key_low = c.key.to_ascii_lowercase();
            let edid_low = c.edid.to_ascii_lowercase();
            let disp_low = c.display_name.to_ascii_lowercase();
            cell_by_key_lower.entry(key_low.clone()).or_insert(idx);
            if !edid_low.is_empty() {
                any_by_name_lower.entry(edid_low.clone()).or_insert(idx);
            }
            if !key_low.is_empty() {
                any_by_name_lower.entry(key_low.clone()).or_insert(idx);
            }
            if !disp_low.is_empty() {
                any_by_name_lower.entry(disp_low.clone()).or_insert(idx);
            }
            if c.is_interior {
                if !edid_low.is_empty() {
                    interior_by_edid_lower.entry(edid_low.clone()).or_insert(idx);
                    interior_by_name_lower.entry(edid_low).or_insert(idx);
                }
                if !key_low.is_empty() {
                    interior_by_name_lower.entry(key_low).or_insert(idx);
                }
                if !disp_low.is_empty() {
                    interior_by_name_lower.entry(disp_low).or_insert(idx);
                }
            } else {
                let w_low = c.world_edid.to_ascii_lowercase();
                if !w_low.is_empty() {
                    if !edid_low.is_empty() {
                        exterior_by_world_name_lower
                            .entry((w_low.clone(), edid_low))
                            .or_insert(idx);
                    }
                    if !key_low.is_empty() {
                        exterior_by_world_name_lower
                            .entry((w_low.clone(), key_low))
                            .or_insert(idx);
                    }
                    if !disp_low.is_empty() {
                        exterior_by_world_name_lower
                            .entry((w_low.clone(), disp_low))
                            .or_insert(idx);
                    }
                }
                if let Some((gx, gy)) = c.grid {
                    let coord_key = (w_low.clone(), gx, gy);
                    if c.radius == 0 {
                        exterior_tile_by_coord.entry(coord_key.clone()).or_insert(idx);
                        // Prefer 1×1 tile over legacy radius>0 entry on exact coordinate match.
                        exterior_by_coord
                            .entry(coord_key)
                            .and_modify(|existing| {
                                if manifest.cells[*existing].radius != 0 {
                                    *existing = idx;
                                }
                            })
                            .or_insert(idx);
                        if !w_low.is_empty() {
                            has_tiles_worlds.insert(w_low);
                        }
                    } else {
                        exterior_by_coord.entry(coord_key).or_insert(idx);
                        legacy_exterior_indices.push(idx);
                    }
                }
            }
        }

        let (has_actor_cell_index, actor_ref_to_cell, actor_base_to_cells) =
            if let Some(p) = pack_file_map.get("actor_cells.bin") {
                match read_actor_cell_index(p, &cell_by_key_lower) {
                    Ok((rm, bm)) => (true, rm, bm),
                    Err(e) => {
                        eprintln!("warning: ignoring invalid {}: {e}", p.display());
                        (false, HashMap::new(), HashMap::new())
                    }
                }
            } else {
                (false, HashMap::new(), HashMap::new())
            };

        let locate = |rel: &str| -> Option<PathBuf> {
            let norm = rel.replace('\\', "/").to_ascii_lowercase();
            pack_file_map.get(&norm).cloned().or_else(|| {
                let p = pack_dir.join(rel);
                if p.is_file() {
                    Some(p)
                } else {
                    extra_pack_dirs.iter().map(|d| d.join(rel)).find(|c| c.is_file())
                }
            })
        };

        let tex_paths = collect_sharded_archives(&pack_file_map, "textures", "obtex");
        let textures = if tex_paths.is_empty() {
            None
        } else {
            Some(TexturePack::open_many(&tex_paths)?)
        };
        let meshes_path = locate("meshes.obmsh");
        let fp_nifs_path = locate("fp_nifs.obfp");
        let statics = match locate("statics.obstm") {
            Some(p) => Some(StaticMeshPack::open(&p)?),
            None => None,
        };
        let anims_path = locate("anims.obanim");
        let voice_paths = collect_sharded_archives(&pack_file_map, "voices", "obvox");
        let voices = if voice_paths.is_empty() {
            None
        } else {
            Some(VoicePack::open_many(&voice_paths)?)
        };
        let lip_paths = collect_sharded_archives(&pack_file_map, "voices", "oblip");
        let lips = if lip_paths.is_empty() {
            None
        } else {
            Some(LipPack::open_many(&lip_paths)?)
        };
        let mut sfx_paths = collect_sharded_archives(&pack_file_map, "sfx", "obvox");
        if sfx_paths.is_empty() {
            sfx_paths.extend(locate("voices.sfx.obvox"));
        }
        let sfx = if sfx_paths.is_empty() {
            None
        } else {
            Some(Arc::new(VoicePack::open_many(&sfx_paths)?))
        };
        let world_lod = match locate("world_lod.oblod") {
            Some(p) => Some(LodPack::open(&p)?),
            None => None,
        };

        Ok(Some(Self {
            data_dir,
            pack_dir,
            extra_pack_dirs,
            extra_data_dirs,
            manifest,
            pack_file_map,
            container_notes: OnceLock::new(),
            interior_by_edid_lower,
            interior_by_name_lower,
            cell_by_key_lower,
            exterior_by_world_name_lower,
            any_by_name_lower,
            exterior_by_coord,
            exterior_tile_by_coord,
            legacy_exterior_indices,
            has_tiles_worlds,
            has_actor_cell_index,
            actor_ref_to_cell,
            actor_base_to_cells,
            textures,
            meshes_path,
            meshes: OnceLock::new(),
            fp_nifs_path,
            fp_nifs: OnceLock::new(),
            statics,
            anims_path,
            anims: OnceLock::new(),
            voices,
            lips,
            sfx,
            world_lod,
        }))
    }

    /// Lightweight helper that opens only `textures*.obtex` (header + TOC) without loading
    /// `pack.json`, `index.obidx`, or any companion archive, enabling instant splash artwork.
    pub fn try_open_textures<P: AsRef<Path>>(data_dir: P) -> Option<TexturePack> {
        let data_dir = data_dir.as_ref();
        let mut pack_file_map: HashMap<String, PathBuf> = HashMap::new();
        let primary_pack = data_dir.join(PACK_DIR_NAME);
        if primary_pack.is_dir() {
            scan_pack_dir_into(&primary_pack, &mut pack_file_map);
        }
        let (extra_pack_dirs, _) = discover_split_dirs(data_dir);
        for d in &extra_pack_dirs {
            scan_pack_dir_into(d, &mut pack_file_map);
        }
        let tex_paths = collect_sharded_archives(&pack_file_map, "textures", "obtex");
        if tex_paths.is_empty() {
            return None;
        }
        TexturePack::open_many(&tex_paths).ok()
    }

    /// Resolve a relative file path inside `.openbryo/` in O(1) across the primary pack dir and any
    /// mounted split-asset companion directories using the pre-scanned `pack_file_map`.
    pub fn resolve_pack_file(&self, rel: &str) -> PathBuf {
        let norm = rel.replace('\\', "/").to_ascii_lowercase();
        if let Some(found) = self.pack_file_map.get(&norm) {
            return found.clone();
        }
        self.pack_dir.join(rel)
    }

    /// Resolve a data-root relative file/directory (e.g. `Music`, `Sound`) across `data_dir`
    /// and any split-mount companion directories.
    pub fn resolve_data_path(&self, rel: &str) -> Option<PathBuf> {
        let primary = self.data_dir.join(rel);
        if primary.exists() {
            return Some(primary);
        }
        self.extra_data_dirs
            .iter()
            .map(|d| d.join(rel))
            .find(|c| c.exists())
    }

    /// Extra 1-level split-mount companion data directories discovered beneath `data_dir`.
    pub fn extra_data_dirs(&self) -> &[PathBuf] {
        &self.extra_data_dirs
    }

    pub fn manifest(&self) -> &PackManifest {
        &self.manifest
    }

    /// Return all exterior worldspace EDIDs present in this packed dataset.
    pub fn packed_worlds(&self) -> Vec<String> {
        if !self.manifest.worlds.is_empty() {
            return self.manifest.worlds.clone();
        }
        let mut out = Vec::new();
        for c in &self.manifest.cells {
            if !c.is_interior && !c.world_edid.is_empty() && !out.iter().any(|w: &String| w.eq_ignore_ascii_case(&c.world_edid)) {
                out.push(c.world_edid.clone());
            }
        }
        out.sort_unstable();
        out
    }

    pub fn pack_dir(&self) -> &Path {
        &self.pack_dir
    }

    pub fn textures(&self) -> Option<&TexturePack> {
        self.textures.as_ref()
    }

    pub fn meshes(&self) -> Option<&MeshPack> {
        self.meshes
            .get_or_init(|| {
                let p = self.meshes_path.as_ref()?;
                match MeshPack::open(p) {
                    Ok(m) => Some(m),
                    Err(e) => {
                        eprintln!("warning: failed to load {}: {e}", p.display());
                        None
                    }
                }
            })
            .as_ref()
    }

    pub fn fp_nifs(&self) -> Option<&FirstPersonNifPack> {
        self.fp_nifs
            .get_or_init(|| {
                let p = self.fp_nifs_path.as_ref()?;
                match FirstPersonNifPack::open(p) {
                    Ok(m) => Some(m),
                    Err(e) => {
                        eprintln!("warning: failed to load {}: {e}", p.display());
                        None
                    }
                }
            })
            .as_ref()
    }

    /// Read a packed 1st-person raw NIF from `fp_nifs.obfp` (if present in this pack).
    pub fn read_fp_nif(&self, vfs_path: &str) -> Option<Vec<u8>> {
        self.fp_nifs()?.get_bytes(vfs_path)
    }

    pub fn statics(&self) -> Option<&StaticMeshPack> {
        self.statics.as_ref()
    }

    pub fn anims(&self) -> Option<&AnimPack> {
        self.anims
            .get_or_init(|| {
                let p = self.anims_path.as_ref()?;
                match AnimPack::open(p) {
                    Ok(a) => Some(a),
                    Err(e) => {
                        eprintln!("warning: failed to load {}: {e}", p.display());
                        None
                    }
                }
            })
            .as_ref()
    }

    pub fn voices(&self) -> Option<&VoicePack> {
        self.voices.as_ref()
    }

    pub fn lips(&self) -> Option<&LipPack> {
        self.lips.as_ref()
    }

    pub fn sfx(&self) -> Option<&VoicePack> {
        self.sfx.as_deref()
    }

    /// Attach optional packed SFX archive (`.openbryo/sfx.obvox`) into a `Vfs` instance so all
    /// standard `vfs.exists` / `vfs.read` / `vfs.list_with_prefix` calls resolve packed SFX.
    pub fn attach_to_vfs(&self, vfs: &mut Vfs) {
        if let Some(sfx) = &self.sfx {
            let cloned: Arc<VoicePack> = Arc::clone(sfx);
            vfs.push_extra_archive(cloned);
        }
    }

    pub fn has_actor_cell_index(&self) -> bool {
        self.has_actor_cell_index
    }

    pub fn world_lod(&self) -> Option<&LodPack> {
        self.world_lod.as_ref()
    }

    /// Return `intro.obvid` if an optional packed intro video is present.
    pub fn intro_video_path(&self) -> Option<PathBuf> {
        self.video_path("FNVIntro.bik")
    }

    /// Resolve a packed `.obvid` cutscene video across `self.pack_dir` and all `self.extra_pack_dirs`.
    /// Checks `videos/<stem_lower>.obvid` first, then falls back to `intro.obvid` for intro stems.
    pub fn video_path(&self, filename: &str) -> Option<PathBuf> {
        let stem = normalize_video_stem(filename);
        if stem.is_empty() {
            return None;
        }
        let mut roots: Vec<&Path> = Vec::with_capacity(1 + self.extra_pack_dirs.len());
        roots.push(self.pack_dir.as_path());
        for d in &self.extra_pack_dirs {
            roots.push(d.as_path());
        }
        let rel = format!("videos/{stem}.obvid");
        if let Some(found) = find_file_case_insensitive(&roots, &rel) {
            return Some(found);
        }
        if matches!(stem.as_str(), "fnvintro" | "intro" | "falloutintrovgo") {
            if let Some(found) = find_file_case_insensitive(&roots, "intro.obvid") {
                return Some(found);
            }
        }
        None
    }

    /// Return all data roots (`self.data_dir` plus split-mount companion `self.extra_data_dirs`).
    pub fn data_roots(&self) -> Vec<&Path> {
        let mut roots = Vec::with_capacity(1 + self.extra_data_dirs.len());
        roots.push(self.data_dir.as_path());
        for d in &self.extra_data_dirs {
            roots.push(d.as_path());
        }
        roots
    }

    pub fn populate_anim_library(&self, lib: &mut AnimLibrary) {
        if let Some(a) = self.anims() {
            a.populate_library(lib);
        }
    }

    /// Load the pre-baked `EsmIndex` + embedded `DialogueDatabase` from `index.obidx`.
    /// Points `esm.path` to `<data_dir>/<source_plugin>` so unbaked cells still fall back cleanly
    /// when the source `.esm` is present.
    pub fn load_esm_index(&self) -> Result<EsmIndex> {
        let idx_path = self.resolve_pack_file("index.obidx");
        let fallback_esm = self.data_dir.join(&self.manifest.source_plugin);
        let mut esm = read_esm_index_file(&idx_path, fallback_esm)?;
        if let Some(path) = self.pack_file_map.get(crate::shared_infos::FILE_NAME) {
            crate::shared_infos::load(&mut esm, path)?;
        }
        if let Some(path) = self.pack_file_map.get(crate::door_bases::FILE_NAME) {
            crate::door_bases::load(&mut esm, path)?;
        }
        if let Some(path) = self.pack_file_map.get(crate::destruction::FILE_NAME) {
            crate::destruction::load(&mut esm, path)?;
        }
        if let Some(path) = self.pack_file_map.get(crate::patrol::FILE_NAME) {
            crate::patrol::load(&mut esm, path)?;
        }
        if let Some(path) = self.pack_file_map.get(crate::package_dialogue::FILE_NAME) {
            crate::package_dialogue::load(&mut esm, path)?;
        }
        if let Some(path) = self.pack_file_map.get(crate::dialogue_areas::FILE_NAME) {
            crate::dialogue_areas::load(&mut esm, path)?;
        }
        if let Some(path) = self.pack_file_map.get(crate::activation::FILE_NAME) {
            if let Err(error) = crate::activation::load(&mut esm, path) {
                eprintln!("Water activation unavailable for {} ({error})", path.display());
            }
        }
        self.container_notes.get_or_init(|| {
            let mut defaults = HashMap::new();
            for (&base, cont) in &esm.containers {
                for &(id, count) in &cont.items {
                    if count <= 0 || !esm.is_note(id) { continue; }
                    let rows: &mut Vec<(u32, u32)> = defaults.entry(base).or_default();
                    let qty = count.min(50) as u32;
                    if let Some((_, n)) = rows.iter_mut().find(|(item, _)| *item == id) {
                        *n = n.saturating_add(qty);
                    } else {
                        rows.push((id, qty));
                    }
                }
            }
            defaults
        });
        Ok(esm)
    }

    fn restore_container_notes(&self, containers: &mut [openbryo_world::scene::ContainerInstance]) {
        let Some(defaults) = self.container_notes.get() else { return };
        for c in containers {
            let Some(notes) = defaults.get(&c.base_id) else { continue };
            for &(id, count) in notes {
                if !c.initial_items.iter().any(|&(item, _)| item == id) {
                    c.initial_items.push((id, count));
                }
            }
        }
    }

    /// Look up a pre-baked cell entry matching `target` in `world_edid` in O(1).
    pub fn find_cell_for_target(
        &self,
        world_edid: &str,
        target: &CellTarget,
    ) -> Option<&PackedCellEntry> {
        match target {
            CellTarget::Name(name) => {
                let name_low = name.to_ascii_lowercase();
                let alias_low = if name_low == "gsvictorsshack" {
                    Some("gsshackvictorint")
                } else {
                    None
                };
                if let Some(&idx) = self
                    .interior_by_name_lower
                    .get(&name_low)
                    .or_else(|| alias_low.and_then(|a| self.interior_by_name_lower.get(a)))
                {
                    return Some(&self.manifest.cells[idx]);
                }
                if !world_edid.is_empty() {
                    let w_low = world_edid.to_ascii_lowercase();
                    if let Some(&idx) = self
                        .exterior_by_world_name_lower
                        .get(&(w_low.clone(), name_low.clone()))
                        .or_else(|| {
                            alias_low.and_then(|a| {
                                self.exterior_by_world_name_lower
                                    .get(&(w_low, a.to_string()))
                            })
                        })
                    {
                        return Some(&self.manifest.cells[idx]);
                    }
                }
                self.any_by_name_lower
                    .get(&name_low)
                    .or_else(|| alias_low.and_then(|a| self.any_by_name_lower.get(a)))
                    .or_else(|| self.cell_by_key_lower.get(&name_low))
                    .map(|&idx| &self.manifest.cells[idx])
            }
            CellTarget::Grid(gx, gy) => self.find_exterior_cell(world_edid, *gx, *gy),
        }
    }

    /// Look up a pre-baked cell entry matching a `DoorCellTarget` in O(1).
    pub fn find_cell_for_door(&self, target: &DoorCellTarget) -> Option<&PackedCellEntry> {
        match target {
            DoorCellTarget::Interior { edid } => self
                .interior_by_edid_lower
                .get(&edid.to_ascii_lowercase())
                .map(|&idx| &self.manifest.cells[idx]),
            DoorCellTarget::Exterior { world_edid, gx, gy } => {
                self.find_exterior_cell(world_edid, *gx, *gy)
            }
        }
    }

    /// Returns `true` when this packed dataset contains individual 1×1 exterior tiles
    /// (`tile_<world>_<gx>_<gy>.obcell`, `radius == 0`) suitable for dynamic `WorldStreamer` streaming.
    pub fn has_individual_tiles(&self, world_edid: &str) -> bool {
        self.has_tiles_worlds
            .contains(&world_edid.to_ascii_lowercase())
    }

    /// Return all individual 1×1 exterior tile grid coordinates packed for `world_edid`.
    pub fn exterior_tile_grids(&self, world_edid: &str) -> Vec<(i32, i32)> {
        let mut out: Vec<(i32, i32)> = self
            .manifest
            .cells
            .iter()
            .filter_map(|c| {
                if !c.is_interior
                    && c.radius == 0
                    && c.world_edid.eq_ignore_ascii_case(world_edid)
                {
                    c.grid
                } else {
                    None
                }
            })
            .collect();
        out.sort_unstable();
        out.dedup();
        out
    }

    /// Look up an exact individual 1×1 exterior tile (`tile_<world>_<gx>_<gy>.obcell`) in O(1).
    pub fn find_exterior_tile(&self, world_edid: &str, gx: i32, gy: i32) -> Option<&PackedCellEntry> {
        self.exterior_tile_by_coord
            .get(&(world_edid.to_ascii_lowercase(), gx, gy))
            .map(|&idx| &self.manifest.cells[idx])
    }

    /// Load a single 1×1 exterior tile `Scene` (`tile_<world>_<gx>_<gy>.obcell`), returning
    /// `Ok(None)` if that tile is not packed.
    pub fn load_exterior_tile(&self, world_edid: &str, gx: i32, gy: i32) -> Result<Option<Scene>> {
        let Some(entry) = self.find_exterior_tile(world_edid, gx, gy) else {
            return Ok(None);
        };
        Ok(Some(self.load_scene_entry(entry)?))
    }

    /// Load a single 1×1 exterior tile `Scene` with `XESP` / `Disable` static instance filtering.
    pub fn load_exterior_tile_filtered<F: Fn(u32) -> bool>(
        &self,
        world_edid: &str,
        gx: i32,
        gy: i32,
        is_enabled: F,
    ) -> Result<Option<Scene>> {
        let Some(entry) = self.find_exterior_tile(world_edid, gx, gy) else {
            return Ok(None);
        };
        Ok(Some(self.load_scene_entry_filtered(entry, is_enabled)?))
    }

    /// Decode directly to a streamable chunk. Collision indexing and draw
    /// statistics belong to the assembled window, not its individual pieces.
    pub fn load_exterior_chunk_filtered(
        &self,
        world_edid: &str,
        gx: i32,
        gy: i32,
        is_enabled: impl Fn(u32) -> bool,
    ) -> Result<Option<CellChunk>> {
        let Some(entry) = self.find_exterior_tile(world_edid, gx, gy) else {
            return Ok(None);
        };
        let path = self.resolve_pack_file(&format!("cells/{}.obcell", entry.key));
        let bytes = fs::read(path)?;
        let mut chunk = crate::obcell::decode_chunk(&bytes, self.statics.as_ref(), &is_enabled, (gx, gy))?;
        self.restore_container_notes(&mut chunk.containers);
        Ok(Some(chunk))
    }

    /// Open the requested exterior window, decoding the largest packed cells
    /// first. Only the independent CPU tile reads can run concurrently. Keep the
    /// non-Unix fallback serial because cloned static archive handles share a cursor.
    pub fn open_exterior_window_filtered(
        &self,
        esm: &EsmIndex,
        world_edid: &str,
        center: (i32, i32),
        radius: i32,
        nif_cache: &mut NifCache,
        is_enabled: impl Fn(u32) -> bool + Sync,
    ) -> Result<(WorldStreamer, Scene)> {
        let workers = if cfg!(unix) {
            std::thread::available_parallelism().map_or(1, |n| n.get().min(3))
        } else {
            1
        };
        let (_, mut grids) = diff_streaming_window(&HashSet::new(), center, radius);
        grids.sort_by_cached_key(|&(x, y)| {
            std::cmp::Reverse(self.find_exterior_tile(world_edid, x, y).map(|e| e.byte_len))
        });
        let mut tiles = decode_window(&grids, workers, |(x, y)| {
            self.load_exterior_chunk_filtered(world_edid, x, y, &is_enabled)
        })?;
        WorldStreamer::open_with_tile_loader(
            esm,
            world_edid,
            center.0,
            center.1,
            radius,
            nif_cache,
            0,
            |x, y| Ok(tiles.remove(&(x, y)).flatten()),
        )
    }

    fn find_exterior_cell(&self, world_edid: &str, gx: i32, gy: i32) -> Option<&PackedCellEntry> {
        let w_low = world_edid.to_ascii_lowercase();
        // 1. O(1) exact center-grid match (preferring 1×1 tile if both exact and legacy exist).
        if let Some(&idx) = self.exterior_by_coord.get(&(w_low.clone(), gx, gy)) {
            return Some(&self.manifest.cells[idx]);
        }
        // 2. Covered within an already-packed legacy radius>0 exterior region (O(0) on 1×1 tile packs).
        let mut best: Option<(i32, &PackedCellEntry)> = None;
        for &idx in &self.legacy_exterior_indices {
            let c = &self.manifest.cells[idx];
            if !c.world_edid.eq_ignore_ascii_case(&w_low) {
                continue;
            }
            if let Some((cx, cy)) = c.grid {
                let dx = (gx - cx).abs();
                let dy = (gy - cy).abs();
                if dx <= c.radius && dy <= c.radius {
                    let dist = dx + dy;
                    if best.map(|(bd, _)| dist < bd).unwrap_or(true) {
                        best = Some((dist, c));
                    }
                }
            }
        }
        best.map(|(_, c)| c)
    }

    /// Load a pre-baked `Scene` from `cells/<entry.key>.obcell` (resolving Pack v17+ static mesh
    /// instances from `statics.obstm` when present, or decoding v13–v16 cells directly).
    pub fn load_scene_entry(&self, entry: &PackedCellEntry) -> Result<Scene> {
        let cell_path = self.resolve_pack_file(&format!("cells/{}.obcell", entry.key));
        let mut scene = read_scene_file_with_statics(&cell_path, self.statics.as_ref())?;
        self.restore_container_notes(&mut scene.containers);
        Ok(scene)
    }

    /// Load a pre-baked `Scene` while filtering v17+ `StaticMeshInstance` entries through `is_enabled`.
    pub fn load_scene_entry_filtered<F: Fn(u32) -> bool>(
        &self,
        entry: &PackedCellEntry,
        is_enabled: F,
    ) -> Result<Scene> {
        let cell_path = self.resolve_pack_file(&format!("cells/{}.obcell", entry.key));
        let mut scene = read_scene_file_with_statics_filtered(&cell_path, self.statics.as_ref(), is_enabled)?;
        self.restore_container_notes(&mut scene.containers);
        Ok(scene)
    }

    /// Inspect schema version & static mesh instance records of a packed cell without decoding geometry.
    pub fn inspect_scene_instances(&self, entry: &PackedCellEntry) -> Result<SceneInstanceInspection> {
        let cell_path = self.resolve_pack_file(&format!("cells/{}.obcell", entry.key));
        let bytes = std::fs::read(&cell_path)?;
        inspect_scene_instances(&bytes)
    }

    /// Try to load a pre-baked `Scene` for `target`, returning `Ok(None)` if not packed.
    pub fn try_load_scene(
        &self,
        world_edid: &str,
        target: &CellTarget,
    ) -> Result<Option<Scene>> {
        let Some(entry) = self.find_cell_for_target(world_edid, target) else {
            return Ok(None);
        };
        Ok(Some(self.load_scene_entry(entry)?))
    }

    /// Try to load a pre-baked `Scene` for a door destination, returning `Ok(None)` if not packed.
    pub fn try_load_door_destination(&self, target: &DoorCellTarget) -> Result<Option<Scene>> {
        let Some(entry) = self.find_cell_for_door(target) else {
            return Ok(None);
        };
        Ok(Some(self.load_scene_entry(entry)?))
    }

    fn actors_for_lookup(&self, idx: usize) -> Result<Vec<openbryo_world::actors::ActorInstance>> {
        let entry = &self.manifest.cells[idx];
        let path = self.resolve_pack_file(&format!("cells/{}.obcell", entry.key));
        crate::obcell::decode_scene_actors(&fs::read(path)?)
    }

    /// Return the exact indexed cell, without decoding the actor or falling back to a template.
    pub fn indexed_actor_cell(&self, id: u32) -> Option<&PackedCellEntry> {
        self.actor_ref_to_cell.get(&id).and_then(|&i| self.manifest.cells.get(i))
    }

    /// Find and extract a pre-baked `ActorInstance` by `actor_ref_id` (or `base_id` fallback)
    /// using the O(1) `actor_cells.bin` index (never scanning all manifest cells on full-map packs).
    /// On legacy packs lacking `actor_cells.bin`, checks `home_owner` plus at most 16 nearest cells.
    pub fn find_actor_instance_in_packed_cells(
        &self,
        esm: &EsmIndex,
        actor_ref_id: u32,
        base_id: u32,
    ) -> Option<openbryo_world::actors::ActorInstance> {
        let mut ref_candidates: Vec<usize> = Vec::new();
        let push_unique = |list: &mut Vec<usize>, idx: usize| {
            if !list.contains(&idx) {
                list.push(idx);
            }
        };

        if let Some(&idx) = self.actor_ref_to_cell.get(&actor_ref_id) {
            push_unique(&mut ref_candidates, idx);
        }

        let mut home_ext_hint: Option<(String, i32, i32)> = None;
        if let Some(meta) = esm.persistent_actors.get(&actor_ref_id) {
            match meta.home_owner {
                openbryo_formats::esm::DoorOwner::Interior { cell_idx } => {
                    if let Some(cm) = esm.interior_cells.get(cell_idx) {
                        if let Some(&idx) = self
                            .interior_by_edid_lower
                            .get(&cm.edid.to_ascii_lowercase())
                        {
                            push_unique(&mut ref_candidates, idx);
                        }
                    }
                }
                openbryo_formats::esm::DoorOwner::World { world_idx } => {
                    if let Some(wm) = esm.worlds.get(world_idx) {
                        let gx = (meta.home_pos[0] / 4096.0).floor() as i32;
                        let gy = (meta.home_pos[1] / 4096.0).floor() as i32;
                        home_ext_hint = Some((wm.edid.to_ascii_lowercase(), gx, gy));
                        if let Some(e) = self.find_exterior_cell(&wm.edid, gx, gy) {
                            if let Some(&idx) = self.cell_by_key_lower.get(&e.key.to_ascii_lowercase()) {
                                push_unique(&mut ref_candidates, idx);
                            }
                        }
                    }
                }
            }
        }

        let mut checked_ref: HashSet<usize> = HashSet::new();
        for idx in ref_candidates {
            if !checked_ref.insert(idx) {
                continue;
            }
            let cell = &self.manifest.cells[idx];
            let path = self.resolve_pack_file(&format!("cells/{}.obcell", cell.key));
            if let Ok(Some(actor)) = crate::obcell::read_cell_actor(&path, actor_ref_id, false) {
                return Some(actor);
            }
        }

        if self.has_actor_cell_index {
            if base_id != 0 {
                if let Some(cells) = self.actor_base_to_cells.get(&base_id) {
                    for &idx in cells.iter().take(4) {
                        let cell = &self.manifest.cells[idx];
                        let path = self.resolve_pack_file(&format!("cells/{}.obcell", cell.key));
                        if let Ok(Some(mut actor)) = crate::obcell::read_cell_actor(&path, base_id, true) {
                            actor.form_id = actor_ref_id;
                            return Some(actor);
                        }
                    }
                }
                if let Some(crea) = esm.creatures.get(&base_id) {
                    if let Some(target_skel) = crea.skeleton_model.as_deref() {
                        let target_skel_low = target_skel.replace('/', "\\").to_ascii_lowercase();
                        // Hash map order varies across runs. Prefer the same visual parts,
                        // then the cheapest cell and a stable actor ID for a repeatable replay.
                        let mut candidates = Vec::new();
                        for (&other_id, other) in &esm.creatures {
                            if other_id == base_id || !other.skeleton_model.as_ref().is_some_and(|s|
                                s.replace('/', "\\").eq_ignore_ascii_case(&target_skel_low)) {
                                continue;
                            }
                            if let Some(cells) = self.actor_base_to_cells.get(&other_id) {
                                for &idx in cells {
                                    candidates.push((other.model_parts != crea.model_parts,
                                        self.manifest.cells[idx].byte_len, other_id, idx));
                                }
                            }
                        }
                        candidates.sort_unstable();
                        for (_, _, other_id, idx) in candidates.into_iter().take(4) {
                            let cell = &self.manifest.cells[idx];
                            let path = self.resolve_pack_file(&format!("cells/{}.obcell", cell.key));
                            if let Ok(Some(model)) = crate::obcell::read_cell_actor(&path, other_id, true) {
                                if let Some(actor) = openbryo_world::actors::creature_from_geometry(
                                    esm, actor_ref_id, base_id, model,
                                ) {
                                    return Some(actor);
                                }
                            }
                        }
                    }
                }
            }
            return None;
        }

        // Legacy fallback (packs without `actor_cells.bin`): inspect at most 16 bounded cells,
        // prioritizing exterior cells nearest `home_ext_hint` when known.
        let mut legacy_order: Vec<(i64, usize)> = (0..self.manifest.cells.len())
            .filter(|i| !checked_ref.contains(i))
            .map(|i| {
                let c = &self.manifest.cells[i];
                let score = match (&home_ext_hint, c.is_interior, c.grid) {
                    (Some((hw, hgx, hgy)), false, Some((gx, gy)))
                        if c.world_edid.eq_ignore_ascii_case(hw) =>
                    {
                        ((gx - *hgx).abs() as i64) + ((gy - *hgy).abs() as i64)
                    }
                    _ => i64::MAX / 2 + i as i64,
                };
                (score, i)
            })
            .collect();
        legacy_order.sort_unstable();
        let remaining_budget = LEGACY_ACTOR_SCAN_LIMIT.saturating_sub(checked_ref.len());
        let scan_indices: Vec<usize> = legacy_order
            .into_iter()
            .take(remaining_budget)
            .map(|(_, i)| i)
            .collect();

        let mut base_match: Option<openbryo_world::actors::ActorInstance> = None;
        let target_skel_low = if base_id != 0 {
            esm.creatures
                .get(&base_id)
                .and_then(|c| c.skeleton_model.as_deref())
                .map(|s| s.replace('/', "\\").to_ascii_lowercase())
        } else {
            None
        };
        let mut skel_match: Option<openbryo_world::actors::ActorInstance> = None;
        for idx in scan_indices {
            if let Ok(actors) = self.actors_for_lookup(idx) {
                for a in actors {
                    if a.form_id == actor_ref_id {
                        return Some(a);
                    }
                    if base_id != 0 && base_match.is_none() && a.base_id == base_id {
                        let mut m = a.clone();
                        m.form_id = actor_ref_id;
                        base_match = Some(m);
                    }
                    if let Some(ref ts) = target_skel_low {
                        if skel_match.is_none()
                            && a.is_creature
                            && a.skin_rig
                                .as_ref()
                                .map(|r| r.skeleton_path.replace('/', "\\").eq_ignore_ascii_case(ts))
                                .unwrap_or(false)
                        {
                            skel_match = openbryo_world::actors::creature_from_geometry(
                                esm, actor_ref_id, base_id, a,
                            );
                        }
                    }
                }
            }
        }
        base_match.or(skel_match)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::time::{SystemTime, UNIX_EPOCH};

    use openbryo_formats::esm::EsmIndex;

    use crate::manifest::PackManifest;
    use crate::obidx::write_esm_index_file;
    use crate::{PACK_DIR_NAME, PACK_SCHEMA_VERSION};

    #[test]
    #[ignore = "requires full standalone OPENBRYO_DATA"]
    fn streaming_chunks_match_complete_tiles_in_the_supplied_world() {
        use openbryo_world::rpg::RpgState;
        let ds = PackedDataset::try_open(std::env::var_os("OPENBRYO_DATA").unwrap())
            .unwrap()
            .unwrap();
        let esm = ds.load_esm_index().unwrap();
        let state = RpgState::new_game(&esm);
        let enabled = |id| state.is_ref_enabled(&esm, id);
        let world = "WastelandNV";
        for center in [(-18, 0), (18, 14), (16, 16)] {
            let mut cache = NifCache::new();
            let (_, expected) = WorldStreamer::open_with_tile_loader(
                &esm,
                world,
                center.0,
                center.1,
                1,
                &mut cache,
                0,
                |x, y| {
                    Ok(ds
                        .load_exterior_tile_filtered(world, x, y, enabled)?
                        .map(|scene| CellChunk::from_tile_scene((x, y), scene)))
                },
            )
            .unwrap();
            let (_, actual) = ds
                .open_exterior_window_filtered(&esm, world, center, 1, &mut cache, enabled)
                .unwrap();
            assert_eq!(
                actual.collider.terrain().cells(),
                expected.collider.terrain().cells()
            );
            assert_eq!(actual.collider.raw_grid(), expected.collider.raw_grid());
            assert_eq!(
                actual.collider.large_triangle_count(),
                expected.collider.large_triangle_count()
            );
            assert_eq!(actual.collider.min_z(), expected.collider.min_z());
            assert_eq!(
                actual.collider.triangle_count(),
                expected.collider.triangle_count()
            );
            for (a, b) in actual
                .collider
                .raw_triangles()
                .iter()
                .zip(expected.collider.raw_triangles())
            {
                assert_eq!(
                    (a.v0, a.v1, a.v2, a.havok_material, a.refr_form_id),
                    (b.v0, b.v1, b.v2, b.havok_material, b.refr_form_id)
                );
            }
            assert_eq!(actual.stats.total_vertices, expected.stats.total_vertices);
            assert_eq!(actual.stats.draw_calls, expected.stats.draw_calls);
            assert_eq!(actual.stats.total_triangles, expected.stats.total_triangles);
            assert!(actual
                .actors
                .iter()
                .map(|a| a.form_id)
                .eq(expected.actors.iter().map(|a| a.form_id)));
            assert!(actual
                .activators
                .iter()
                .map(|a| a.form_id)
                .eq(expected.activators.iter().map(|a| a.form_id)));
            println!(
                "{center:?}: {} cells, {} collision triangles, {} draws, {} actors",
                actual.stats.cells_loaded,
                actual.collider.triangle_count(),
                actual.stats.draw_calls,
                actual.actors.len()
            );
        }
    }

    #[test]
    fn parallel_windows_load_each_requested_grid_once_and_propagate_errors() {
        let (_, grids) = diff_streaming_window(&HashSet::new(), (-8, 4), 1);
        for workers in [1, 3] {
            let seen = std::sync::Mutex::new(HashSet::new());
            let mut tiles = decode_window(&grids, workers, |grid| {
                assert!(seen.lock().unwrap().insert(grid));
                Ok((grid != (-8, 3)).then_some(grid))
            })
            .unwrap();
            assert_eq!(tiles.len(), 9);
            for &key in &grids {
                assert_eq!(tiles.remove(&key).unwrap(), (key != (-8, 3)).then_some(key));
            }
            let bad = decode_window(&grids, workers, |grid| {
                if grid == (-9, 5) {
                    return Err(FormatError::InvalidData("bad tile".into()));
                }
                Ok(grid)
            });
            assert!(matches!(bad, Err(FormatError::InvalidData(_))));
        }
    }

    fn empty_index() -> EsmIndex {
        EsmIndex::from_parts(
            PathBuf::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            Vec::new(),
            Vec::new(),
            HashMap::new(),
            None,
            None,
        )
    }

    #[test]
    fn omitted_container_notes_restore_once_in_tiles_and_respect_saved_loot_and_reset_flags() {
        use openbryo_formats::{esm::{ContRecord, NoteRecord, CONT_FLAG_RESPAWN}, math::Vec3};
        use openbryo_world::{rpg::{evaluate_scene_cell_respawn, RpgState}, save::SaveData, scene::ContainerInstance};

        let mut esm = empty_index();
        for form_id in [71, 72, 73, 74] {
            esm.notes.insert(form_id, NoteRecord { form_id, ..Default::default() });
        }
        let mut tile = crate::obcell::tests::fixture_scene();
        tile.is_interior = false;
        for (base_id, flags) in [(51, 0), (52, CONT_FLAG_RESPAWN), (53, CONT_FLAG_RESPAWN)] {
            esm.containers.insert(base_id, ContRecord {
                form_id: base_id, edid: String::new(), full_name: String::new(), model: None,
                items: vec![(71, 1), (71, 2), (72, 0), (73, -1), (74, 2), (75, 1)],
                open_sound_id: None, flags,
            });
            // Simulate an old baked cell missing a NOTE, retaining another existing
            // stack, and a non-NOTE item that must never be synthesized.
            tile.containers.push(ContainerInstance {
                form_id: base_id + 10, base_id, name: "Box".into(), pos: Vec3::ZERO,
                aabb: tile.batches[0].aabb, open_sound_path: None, lock: None, owner_id: None,
                initial_items: vec![(15, 7), (74, 1)],
            });
        }
        let tmp = std::env::temp_dir().join(format!(
            "openbryo-runtime-notes-{}", SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()
        ));
        let root = tmp.join(PACK_DIR_NAME);
        fs::create_dir_all(root.join("cells")).unwrap();
        fs::write(root.join("pack.json"), format!(
            r#"{{"version":{},"cells":[{{"key":"tile","world_edid":"Test","grid":[0,0],"radius":0}}]}}"#,
            PACK_SCHEMA_VERSION,
        )).unwrap();
        write_esm_index_file(&esm, root.join("index.obidx")).unwrap();
        fs::write(root.join("cells/tile.obcell"), crate::obcell::encode_scene(&tile)).unwrap();
        let ds = PackedDataset::try_open(&tmp).unwrap().unwrap();
        let esm = ds.load_esm_index().unwrap();
        fs::remove_file(root.join("index.obidx")).unwrap(); // No per-cell index reads.
        let first = ds.load_exterior_tile("Test", 0, 0).unwrap().unwrap();
        let mut rpg = RpgState::default();
        assert_eq!(first.containers.len(), 3);
        for c in &first.containers {
            assert_eq!(c.initial_items, [(15, 7), (74, 1), (71, 3)]);
            rpg.record_container_looted(c.form_id, first.cell_form_id.unwrap(), c.base_id);
            let loot = rpg.ensure_container_initialized(c);
            let note = loot.remove(2);
            rpg.add_item(&esm, note.form_id, note.count);
        }
        rpg.disabled_refs.insert(63);
        let save = SaveData::from_runtime("Test", "Test", [0.; 3], 0., 0., false, 12., &rpg);
        let mut rpg = SaveData::from_json(&save.to_json()).unwrap().into_rpg_state(&esm);
        let chunk = ds.load_exterior_chunk_filtered("Test", 0, 0, |_| true).unwrap().unwrap();
        let reentered = ds.load_exterior_tile_filtered("Test", 0, 0, |_| true).unwrap().unwrap();
        for loaded in [&chunk.containers, &reentered.containers] {
            assert_eq!(loaded.len(), 3);
            for c in loaded {
                assert_eq!(c.initial_items, [(15, 7), (74, 1), (71, 3)]);
                assert!(!rpg.ensure_container_initialized(c).iter().any(|item| item.form_id == 71));
            }
        }
        let rules = rpg.gmst;
        evaluate_scene_cell_respawn(&reentered, &esm, &rules, &mut rpg, 0.);
        let report = evaluate_scene_cell_respawn(&reentered, &esm, &rules, &mut rpg, 10000.);
        assert_eq!(report.containers_reset, [62]);
        for c in &chunk.containers {
            let restored = rpg.ensure_container_initialized(c).iter().find(|item| item.form_id == 71);
            assert_eq!(restored.map(|item| item.count), (c.form_id == 62).then_some(3));
        }
        assert_eq!(rpg.item_count(71), 9);
        assert!(rpg.has_note(&esm, 71) && !rpg.notes.contains(&71));
        fs::remove_dir_all(tmp).unwrap();
    }

    #[test]
    fn destruction_sidecar_requires_matching_bases_and_rejects_corruption_atomically() {
        use openbryo_formats::esm::{BaseObject, DestructionPlacement, DestructionProfile, DestructionStage, DoorOwner};
        let mut esm = empty_index();
        assert!(esm.destruction_profile(101).is_none());
        esm.base_objects.insert(101, BaseObject {
            form_id: 101, sig: *b"ACTI", edid: String::new(), full_name: String::new(), desc: String::new(),
            model: None, alt_textures: vec![], open_sound_id: None, close_sound_id: None,
            script_id: Some(301), furn_marker_flags: 0,
        });
        esm.destruction.insert(101, DestructionProfile { health: 20, flags: 1, stages: vec![DestructionStage {
            health_percent: 50, damage_stage: 4, flags: 0x05, self_damage_per_second: 1,
            replacement_model: Some("object.nif".into()), model_data: vec![4, 9], ..Default::default()
        }] });
        esm.door_owners.insert(201, DoorOwner::Interior { cell_idx: 0 });
        esm.destruction_refs.insert(201, DestructionPlacement { base_id: 101, linked_ref_id: Some(202) });
        let bytes = crate::destruction::encode(&esm).unwrap();
        let profiles = std::mem::take(&mut esm.destruction);
        let refs = std::mem::take(&mut esm.destruction_refs);
        assert!(crate::destruction::apply(&mut esm, &bytes[..bytes.len()-1]).is_err());
        for offset in [0, 8, 12, 18, 22, 25, bytes.len() - 5, bytes.len() - 1] {
            let mut bad = bytes.clone();
            bad[offset] ^= 1;
            assert!(crate::destruction::apply(&mut esm, &bad).is_err());
            assert!(esm.destruction.is_empty() && esm.destruction_refs.is_empty());
        }
        crate::destruction::apply(&mut esm, &bytes).unwrap();
        assert_eq!(crate::destruction::encode(&esm).unwrap(), bytes);
        esm.base_objects.get_mut(&101).unwrap().script_id = None;
        assert!(crate::destruction::apply(&mut esm, &bytes).is_err());
        assert_eq!(esm.destruction, profiles);
        assert_eq!(esm.destruction_refs, refs);
    }

    #[test]
    fn destruction_statics_bind_cells_and_models_without_widening_persistent_lookups() {
        use crate::destruction::{apply, encode};
        use openbryo_formats::esm::{BaseObject, CellMeta, DestructionProfile, DestructionStage, DestructionStatic, DoorOwner};
        let mut esm = empty_index();
        esm.interior_cells.push(CellMeta {
            form_id: 1, edid: "Room".into(), full_name: String::new(), is_interior: true, flags: 1,
            water_height: None, grid: None, lighting: None, world_form_id: None, child_grup: None,
            overlay_child_grups: vec![], owner_id: None, owner_rank: None, music_type_id: None,
            lighting_template_id: None, inherit_flags: 0, water_id: None, region_ids: vec![],
            image_space_id: None, encounter_zone_id: None, acoustic_space_id: None, ref_count: 1,
        });
        esm.base_objects.insert(101, BaseObject {
            form_id: 101, sig: *b"MSTT", edid: String::new(), full_name: String::new(), desc: String::new(),
            model: Some("fixture.nif".into()), alt_textures: vec![], open_sound_id: None, close_sound_id: None,
            script_id: None, furn_marker_flags: 0,
        });
        esm.destruction.insert(101, DestructionProfile { health: 10, flags: 0, stages: vec![
            DestructionStage { health_percent: 90, self_damage_per_second: 2, ..Default::default() },
            DestructionStage { index: 1, flags: DestructionStage::DESTROY, ..Default::default() },
        ] });
        let row = DestructionStatic { base_id: 101, cell_id: 1 };
        let legacy = encode(&esm).unwrap();
        esm.destruction_statics.insert(201, row);
        let bytes = encode(&esm).unwrap();
        assert_eq!(bytes.len(), legacy.len() + 16);
        apply(&mut esm, &legacy).unwrap();
        assert!(esm.destruction_statics.is_empty());
        for offset in [bytes.len()-20, bytes.len()-16, bytes.len()-12, bytes.len()-8] {
            let mut bad = bytes.clone();
            bad[offset..offset+4].copy_from_slice(&u32::MAX.to_le_bytes());
            assert!(apply(&mut esm, &bad).is_err());
            assert!(esm.destruction_statics.is_empty());
        }
        esm.base_objects.get_mut(&101).unwrap().model = Some("other.nif".into());
        assert!(apply(&mut esm, &bytes).is_err());
        esm.base_objects.get_mut(&101).unwrap().model = Some("fixture.nif".into());
        esm.interior_cells[0].form_id = 2;
        assert!(apply(&mut esm, &bytes).is_err());
        esm.interior_cells[0].form_id = 1;
        esm.door_owners.insert(201, DoorOwner::Interior { cell_idx: 0 });
        assert!(apply(&mut esm, &bytes).is_err());
        esm.door_owners.remove(&201);
        assert!(esm.destruction_statics.is_empty());
        apply(&mut esm, &bytes).unwrap();
        assert_eq!(esm.destruction_statics[&201], row);
        assert!(esm.destruction_refs.is_empty());
        assert_eq!(bytes, encode(&esm).unwrap());
    }

    #[test]
    #[ignore = "requires OPENBRYO_SOURCE_DATA, OPENBRYO_LOCALIZED_ESM and a v35 OPENBRYO_DATA"]
    fn original_dialogue_areas_match_both_masters_and_standalone_index() {
        use crate::{dialogue_areas as areas, obidx, package_dialogue};
        use openbryo_formats::esm::PACK_TYPE_DIALOGUE;
        let env = |key| PathBuf::from(std::env::var_os(key).unwrap());
        let tmp = std::env::temp_dir().join(format!("obpla-{}.bin", std::process::id()));
        let ds = PackedDataset::try_open(env("OPENBRYO_DATA")).unwrap().unwrap();
        let mut packed = ds.load_esm_index().unwrap();
        let pkdd = fs::read(ds.resolve_pack_file(package_dialogue::FILE_NAME)).unwrap();
        let package_fields = |esm: &EsmIndex| esm.packages.iter()
            .filter(|(_, p)| p.package_type == PACK_TYPE_DIALOGUE)
            .map(|(&id, p)| (id, (p.location, p.target))).collect::<HashMap<_, _>>();
        let mut expected = None;
        for path in [env("OPENBRYO_SOURCE_DATA").join("FalloutNV.esm"), env("OPENBRYO_LOCALIZED_ESM")] {
            let mut esm = EsmIndex::open(&path).unwrap();
            let table = areas::encode(&esm).unwrap();
            if let Some(first) = &expected { assert_eq!(first, &table); }
            if ds.resolve_pack_file(areas::FILE_NAME).is_file() {
                assert_eq!(areas::encode(&packed).unwrap(), table);
            }
            assert_eq!(esm.dialogue_target_locations.len(), 94);
            assert_eq!(package_dialogue::encode(&esm).unwrap(), pkdd);
            let packages = package_fields(&esm);
            assert_eq!(packages.len(), 332);
            let fields = std::mem::take(&mut esm.dialogue_target_locations);
            let core = obidx::encode_esm_index(&esm);
            esm.dialogue_target_locations = fields.clone();
            assert!(obidx::encode_esm_index(&esm) == core);
            drop(esm);
            let mut decoded = obidx::decode_esm_index(&core, path).unwrap();
            assert!(decoded.dialogue_target_locations.is_empty());
            fs::write(&tmp, &table).unwrap();
            for index in [&mut decoded, &mut packed] {
                areas::load(index, &tmp).unwrap();
                assert_eq!(index.dialogue_target_locations, fields);
                assert_eq!(package_fields(index), packages);
                assert_eq!(areas::encode(index).unwrap(), table);
            }
            assert_eq!(package_dialogue::encode(&packed).unwrap(), pkdd);
            expected = Some(table);
        }
        fs::remove_file(tmp).unwrap();
    }

    #[test]
    fn optional_dialogue_areas_round_trip_split_mounts_and_check_pack_identity() {
        use crate::{dialogue_areas as areas, gzla, obidx, package_dialogue};
        use openbryo_formats::esm::{PackageDialogue, PackageLocation, PackageRecord, PackageTarget,
            PACK_TYPE_DIALOGUE, PACK_TYPE_EAT};
        let tmp = std::env::temp_dir().join(format!("areas-{}-{}", std::process::id(),
            SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
        let input = tmp.join("input");
        let core = input.join(PACK_DIR_NAME);
        fs::create_dir_all(&core).unwrap();
        let mut esm = empty_index();
        let loc = |loc_type, loc_id, radius| PackageLocation { loc_type, loc_id, radius };
        esm.door_owners.insert(41, openbryo_formats::esm::DoorOwner::Interior { cell_idx: 0 });
        for id in [501, 502, 503] {
            esm.packages.insert(id, PackageRecord {
                form_id: id, edid: format!("Package{id}"), flags: 0,
                package_type: if id == 503 { PACK_TYPE_EAT } else { PACK_TYPE_DIALOGUE },
                location: Some(loc(0, 91, 0)), target: Some(PackageTarget {
                    target_type: 0, target_id: 20, count_or_dist: 300,
                }), schedule: Default::default(), conditions: vec![], on_begin_script: None,
                on_end_script: None, on_change_script: None,
            });
        }
        esm.package_dialogues.insert(501, PackageDialogue { fov: 10., topic: None, flags: 256, say_to: false });
        let legacy = obidx::encode_esm_index(&esm);
        let pkdd = package_dialogue::encode(&esm).unwrap();
        esm.dialogue_target_locations.extend([(502, loc(2, 0, 512)), (501, loc(0, 41, 0))]);
        let bytes = areas::encode(&esm).unwrap();
        assert_eq!(bytes.len(), 20 + 2 * 16);
        assert_eq!(&bytes[12..16], &501u32.to_le_bytes());
        assert_eq!(legacy, obidx::encode_esm_index(&esm));
        assert_eq!(pkdd, package_dialogue::encode(&esm).unwrap());
        fs::write(core.join("pack.json"), format!(r#"{{"version":{},"cells":[]}}"#, PACK_SCHEMA_VERSION)).unwrap();
        fs::write(core.join("index.obidx"), legacy).unwrap();
        fs::write(core.join(package_dialogue::FILE_NAME), pkdd).unwrap();
        let open = |dir: &Path| PackedDataset::try_open(dir).unwrap().unwrap().load_esm_index();
        let old = open(&input).unwrap();
        assert!(old.dialogue_target_locations.is_empty());
        assert_eq!(old.package_dialogues, esm.package_dialogues);
        assert_eq!(old.packages[&501].location, Some(loc(0, 91, 0)));
        let file = core.join(areas::FILE_NAME);
        fs::write(&file, &bytes).unwrap();
        let mut loaded = open(&input).unwrap();
        assert_eq!(loaded.dialogue_target_locations, esm.dialogue_target_locations);
        assert_eq!(areas::encode(&loaded).unwrap(), bytes);
        // Exercise real archive collection and extraction with a tiny metadata-only pack.
        let split = gzla::split_packed_assets(&gzla::SplitAssetsConfig {
            input_dir: input.clone(), output_dir: tmp.join("parts"), max_part_mb: 80,
            ..Default::default()
        }).unwrap();
        let app = tmp.join("app");
        for part in split.parts { gzla::extract_gzla_into_app_root(&part.path, &app).unwrap(); }
        let restored = open(&app.join("Data")).unwrap();
        assert_eq!(restored.dialogue_target_locations, esm.dialogue_target_locations);
        assert_eq!(restored.package_dialogues, esm.package_dialogues);
        let shard = input.join("secondary").join(PACK_DIR_NAME);
        fs::create_dir_all(&shard).unwrap();
        let relocated = shard.join(areas::FILE_NAME);
        fs::rename(&file, &relocated).unwrap();
        assert_eq!(open(&input).unwrap().dialogue_target_locations, esm.dialogue_target_locations);
        // Keep a prior table intact on any rejection, including late failures.
        let changed = |esm: &mut EsmIndex| {
            assert!(areas::load(esm, &relocated).is_err());
            assert_eq!(esm.dialogue_target_locations, loaded.dialogue_target_locations);
        };
        esm.packages.get_mut(&501).unwrap().location.as_mut().unwrap().loc_id += 1;
        changed(&mut esm);
        esm.packages.get_mut(&501).unwrap().location.as_mut().unwrap().loc_id -= 1;
        esm.packages.get_mut(&502).unwrap().target.as_mut().unwrap().count_or_dist -= 1;
        changed(&mut esm);
        esm.packages.get_mut(&502).unwrap().target.as_mut().unwrap().count_or_dist += 1;
        esm.door_owners.remove(&41);
        changed(&mut esm);
        assert!(areas::encode(&esm).is_err());
        for bad in [loc(0, 0, 0), loc(1, 41, 0), loc(4, 91, 0), loc(7, 2, 0), loc(2, 0, -1)] {
            esm.dialogue_target_locations.insert(501, bad);
            assert!(areas::encode(&esm).is_err());
        }
        let corrupt = |offset: usize, value: u32| {
            let mut row = bytes.clone();
            row[offset..offset+4].copy_from_slice(&value.to_le_bytes());
            let n = row.len();
            let mut crc = flate2::Crc::new();
            crc.update(&row[..n-4]);
            row[n-4..].copy_from_slice(&crc.sum().to_le_bytes());
            row
        };
        let mut damaged = bytes.clone();
        damaged[24] ^= 1;
        for bad in [bytes[..11].to_vec(), bytes[..bytes.len()-1].to_vec(), [bytes.clone(), vec![0]].concat(),
            damaged, corrupt(4, 2), corrupt(8, u32::MAX), corrupt(12, 0), corrupt(16, 9),
            corrupt(20, 91), corrupt(24, u32::MAX), corrupt(28, 501), corrupt(28, 503), corrupt(28, 777),
            corrupt(bytes.len()-8, 0)] {
            fs::write(&relocated, bad).unwrap();
            let previous = loaded.dialogue_target_locations.clone();
            assert!(areas::load(&mut loaded, &relocated).is_err());
            assert_eq!(loaded.dialogue_target_locations, previous);
            assert!(open(&input).is_err());
        }
        fs::remove_dir_all(tmp).unwrap();
    }

    #[test]
    fn package_dialogue_sidecar_checks_target_identity_and_bounds_before_install() {
        use openbryo_formats::esm::{PackageDialogue, PackageRecord, PackageTarget, PACK_TYPE_DIALOGUE};
        let mut esm = empty_index();
        esm.packages.insert(501, PackageRecord {
            form_id: 501, edid: String::new(), package_type: PACK_TYPE_DIALOGUE, flags: 0,
            location: None, target: Some(PackageTarget { target_type: 0, target_id: 20, count_or_dist: 750 }),
            schedule: Default::default(), conditions: vec![], on_begin_script: None, on_end_script: None,
            on_change_script: None,
        });
        esm.package_dialogues.insert(501, PackageDialogue { fov: 100.0, topic: None, flags: 0x100, say_to: false });
        let bytes = crate::package_dialogue::encode(&esm).unwrap();
        let file = std::env::temp_dir().join(format!("openbryo-pkdd-{}.bin", std::process::id()));
        let expected = std::mem::take(&mut esm.package_dialogues);
        for offset in [0, 8, 12, 16, 20, 28, bytes.len() - 1] {
            let mut bad = bytes.clone();
            bad[offset] ^= 1;
            fs::write(&file, bad).unwrap();
            assert!(crate::package_dialogue::load(&mut esm, &file).is_err());
            assert!(esm.package_dialogues.is_empty());
        }
        for size in [bytes.len() - 1, bytes.len() + 1] {
            fs::write(&file, vec![0; size]).unwrap();
            assert!(crate::package_dialogue::load(&mut esm, &file).is_err());
        }
        fs::write(&file, &bytes).unwrap();
        crate::package_dialogue::load(&mut esm, &file).unwrap();
        assert_eq!(esm.package_dialogues, expected);
        esm.packages.get_mut(&501).unwrap().target.as_mut().unwrap().target_id += 1;
        assert!(crate::package_dialogue::load(&mut esm, &file).is_err());
        assert_eq!(esm.package_dialogues, expected);
        fs::remove_file(file).unwrap();
    }

    #[test]
    fn patrol_sidecar_preserves_reference_slots_and_rejects_incomplete_or_mismatched_data() {
        use openbryo_formats::esm::{CompiledScript, PackageLocation, PackageRecord, PatrolAction,
            PACK_TYPE_PATROL, SCRV_REF_TAG};
        let mut esm = empty_index();
        esm.packages.insert(44, PackageRecord {
            form_id: 44, edid: String::new(), flags: 0, package_type: PACK_TYPE_PATROL,
            schedule: Default::default(), location: Some(PackageLocation { loc_type: 0, loc_id: 87, radius: 0 }),
            target: None, conditions: vec![], on_begin_script: None, on_end_script: None, on_change_script: None,
        });
        esm.patrol.repeatable.insert(44, false);
        esm.patrol.actor_links.insert(96, 87);
        esm.patrol.actions.insert(87, PatrolAction {
            script: Some(CompiledScript { bytecode: vec![0x33, 0x10, 0, 0], refs: vec![0, SCRV_REF_TAG | 3, 0x0500_0003] }),
            idle: Some(90), topic: None,
        });
        esm.patrol.actions.insert(88, PatrolAction { topic: Some(100), ..Default::default() });
        let bytes = crate::patrol::encode(&esm).unwrap();
        let expected = std::mem::take(&mut esm.patrol);
        let file = std::env::temp_dir().join(format!("openbryo-patrol-{}.bin", std::process::id()));
        for offset in [0, 12, bytes.len() - 6, bytes.len() - 1] {
            let mut bad = bytes.clone();
            bad[offset] ^= 1;
            fs::write(&file, bad).unwrap();
            assert!(crate::patrol::load(&mut esm, &file).is_err());
            assert!(esm.patrol.actions.is_empty() && esm.patrol.repeatable.is_empty());
        }
        fs::write(&file, &bytes[..bytes.len() - 1]).unwrap();
        assert!(crate::patrol::load(&mut esm, &file).is_err());
        fs::write(&file, &bytes).unwrap();
        crate::patrol::load(&mut esm, &file).unwrap();
        assert_eq!(esm.patrol, expected);
        assert_eq!(crate::patrol::encode(&esm).unwrap(), bytes);
        esm.packages.get_mut(&44).unwrap().location.as_mut().unwrap().loc_id += 1;
        assert!(crate::patrol::load(&mut esm, &file).is_err());
        assert_eq!(esm.patrol, expected);
        fs::remove_file(file).unwrap();
    }

    #[test]
    fn door_bases_validate_every_portal_and_resolve_localized_activation() {
        use openbryo_formats::esm::{BaseObject, DoorOwner, DoorPortalRecord};
        use openbryo_formats::math::{Aabb, Vec3};
        use openbryo_world::scene::DoorInstance;
        let mut esm = empty_index();
        let base = |form_id| BaseObject {
            form_id, sig: *b"DOOR", edid: String::new(), full_name: "门".into(),
            desc: String::new(), model: None, alt_textures: vec![], open_sound_id: None,
            close_sound_id: None, script_id: Some(form_id + 10), furn_marker_flags: 0,
        };
        let mut door = DoorInstance {
            form_id: 302, name: "门".into(), pos: Vec3::ZERO, aabb: Aabb::EMPTY,
            dest_door_ref_id: 301, dest_pos: Vec3::ZERO, dest_rot: [0.0; 3],
            dest_target: None, dest_cell_name: String::new(), open_sound_path: None,
            lock: None, owner_id: None,
        };
        // Old packs without the sidecar retain their unique-label fallback.
        esm.base_objects.insert(101, base(101));
        assert_eq!(door.activation_base(&esm), Some(101));
        esm.base_objects.insert(102, base(102));
        assert_eq!(door.activation_base(&esm), None);
        for (reference, target, base) in [(302, 301, 102), (301, 302, 101)] {
            let owner = DoorOwner::Interior { cell_idx: 0 };
            esm.door_owners.insert(reference, owner);
            esm.door_bases.insert(reference, base);
            esm.door_portals.push(DoorPortalRecord {
                door_ref_id: reference, source_owner: owner, source_pos: [0.0; 3],
                dest_door_ref_id: target, dest_pos: [0.0; 3], dest_rot: [0.0; 3], flags: 0,
            });
        }
        let bytes = crate::door_bases::encode(&esm).unwrap();
        esm.door_portals.reverse();
        assert_eq!(bytes, crate::door_bases::encode(&esm).unwrap());
        let file = std::env::temp_dir().join(format!("openbryo-door-index-{}.bin", std::process::id()));
        esm.door_bases.clear();
        assert!(crate::door_bases::encode(&esm).is_err());
        for offset in [0, 8, 12, 16, 20, 24, bytes.len() - 1] {
            let mut bad = bytes.clone();
            bad[offset] ^= 1;
            fs::write(&file, bad).unwrap();
            assert!(crate::door_bases::load(&mut esm, &file).is_err());
            assert!(esm.door_bases.is_empty());
        }
        fs::write(&file, &bytes[..bytes.len() - 1]).unwrap();
        assert!(crate::door_bases::load(&mut esm, &file).is_err());
        fs::write(&file, bytes).unwrap();
        esm.door_portals[0].dest_door_ref_id = 303;
        assert!(crate::door_bases::load(&mut esm, &file).is_err());
        esm.door_portals[0].dest_door_ref_id = 302;
        esm.base_objects.get_mut(&102).unwrap().sig = *b"STAT";
        assert!(crate::door_bases::load(&mut esm, &file).is_err());
        esm.base_objects.get_mut(&102).unwrap().sig = *b"DOOR";
        crate::door_bases::load(&mut esm, &file).unwrap();
        fs::remove_file(file).unwrap();
        door.name = "Different translation".into();
        assert_eq!(door.activation_base(&esm), Some(102));
        assert_eq!(esm.resolve_object_script(door.activation_base(&esm).unwrap()), Some(112));
        door.form_id = 301;
        assert_eq!(door.activation_base(&esm), Some(101));
    }

    #[test]
    fn optional_activation_table_binds_to_obidx_across_split_mounts() {
        use crate::{activation, obidx::encode_esm_index};
        use openbryo_formats::esm::{BaseObject, Condition, IdleRecord, CTDA_GET_USED_ITEM_ACTIVATE, CTDA_IS_WATER_OBJECT};
        let mut esm = empty_index();
        for id in [9, 10] {
            esm.base_objects.insert(id, BaseObject {
                form_id: id, sig: *b"ACTI", edid: "Switch".into(), full_name: String::new(), desc: String::new(),
                model: None, alt_textures: vec![], open_sound_id: None, close_sound_id: None,
                script_id: None, furn_marker_flags: 0,
            });
        }
        for (id, parent) in [(41, None), (42, Some(41)), (43, Some(42))] {
            esm.idles.insert(id, IdleRecord { form_id: id, edid: format!("Node{id}"),
                kf_path: Some("test.kf".into()), anim_flags: 0, loop_min: 0, loop_max: 0,
                parent_id: parent, prev_sibling_id: None });
        }
        let core_bytes = encode_esm_index(&esm);
        let guard = |func_id| Condition { operator: 0, comp_val: 1.0, func_id,
            param1: 0, param2: 0, run_on: 0, reference: 0 };
        esm.activation.activators.extend([(9, None), (10, None)]);
        esm.activation.idle_conditions.extend([(41, vec![guard(CTDA_GET_USED_ITEM_ACTIVATE)]),
            (42, vec![guard(CTDA_IS_WATER_OBJECT)]), (43, vec![])]);
        let candidate = activation::encode(&esm).unwrap();
        assert_eq!(encode_esm_index(&esm), core_bytes);
        let tmp = std::env::temp_dir().join(format!("activation-pack-{}", std::process::id()));
        let core = tmp.join("core").join(PACK_DIR_NAME);
        let shard = tmp.join("metadata").join(PACK_DIR_NAME);
        fs::create_dir_all(&core).unwrap();
        fs::create_dir_all(&shard).unwrap();
        fs::write(core.join("pack.json"), format!(r#"{{"version":{},"cells":[]}}"#, PACK_SCHEMA_VERSION)).unwrap();
        fs::write(core.join("index.obidx"), core_bytes).unwrap();
        let open = || PackedDataset::try_open(&tmp).unwrap().unwrap().load_esm_index().unwrap();
        assert!(open().activation.activators.is_empty());
        let path = shard.join(activation::FILE_NAME);
        fs::write(&path, &candidate).unwrap();
        let mut loaded = open();
        assert_eq!(loaded.activation.activators, esm.activation.activators);
        assert_eq!(loaded.activation.idle_conditions, esm.activation.idle_conditions);
        assert_eq!(activation::encode(&loaded).unwrap(), candidate);
        loaded.idles.get_mut(&43).unwrap().parent_id = Some(41);
        assert!(activation::load(&mut loaded, &path).is_err());
        assert!(loaded.activation.activators.is_empty());
        let changed = |offset: usize, value: u32| {
            let mut b = candidate.clone();
            b[offset..offset+4].copy_from_slice(&value.to_le_bytes());
            b
        };
        let mut newer = candidate.clone();
        newer[6] = b'2';
        for bad in [newer, candidate[..7].to_vec(), candidate[..candidate.len()-1].to_vec(),
            changed(4, 2), changed(8, u32::MAX), changed(12, u32::MAX), changed(16, 0),
            changed(20, 999), changed(24, 9), changed(36, u32::MAX), changed(41, 0x7fc0_0000),
            changed(candidate.len()-4, 0), [candidate.clone(), vec![0]].concat(), vec![0; 1024*1024+1]] {
            fs::write(&path, &bad).unwrap();
            let disabled = open();
            assert!(disabled.activation.activators.is_empty());
            assert!(disabled.activation.idle_conditions.is_empty());
            assert_eq!(disabled.base_objects.len(), 2);
            assert_eq!(disabled.idles.len(), 3);
        }
        fs::remove_dir_all(tmp).unwrap();
    }

    #[test]
    fn try_open_discovers_split_mount_gizla_layout() {
        let tmp = std::env::temp_dir().join(format!(
            "openbryo-runtime-split-{}",
            SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()
        ));
        let core_pack = tmp.join("core").join(PACK_DIR_NAME);
        let cells_pack = tmp.join("cells-1").join(PACK_DIR_NAME).join("cells");
        let music_dir = tmp.join("music").join("Music");
        fs::create_dir_all(&core_pack).unwrap();
        fs::create_dir_all(&cells_pack).unwrap();
        fs::create_dir_all(&music_dir).unwrap();

        let manifest = PackManifest {
            version: PACK_SCHEMA_VERSION,
            source_plugin: "Test.esm".into(),
            mode: "standalone".into(),
            max_tex: 512,
            tex_format: "etc2".into(),
            lod_ratio: 0.65,
            radius: 1,
            index_bytes: 0,
            textures_bytes: 0,
            meshes_bytes: 0,
            statics_bytes: 0,
            anims_bytes: 0,
            voices_bytes: 0,
            lips_bytes: 0,
            lod_bytes: 0,
            intro_video_bytes: 0,
            texture_count: 0,
            mesh_count: 0,
            static_mesh_count: 0,
            static_instance_count: 0,
            anim_count: 0,
            voice_count: 0,
            lip_count: 0,
            lod_tile_count: 0,
            radio_count: 0,
            loading_screen_count: 0,
            frontend_music_count: 0,
            music_count: 0,
            raw_input_bytes: 0,
            packed_output_bytes: 0,
            worlds: Vec::new(),
            loaded_plugins: vec!["Test.esm".into()],
            cells: Vec::new(),
        };
        manifest.write_to_file(core_pack.join("pack.json")).unwrap();
        let esm = empty_index();
        write_esm_index_file(&esm, core_pack.join("index.obidx")).unwrap();
        let dummy_cell = cells_pack.join("tile_demo.obcell");
        fs::write(&dummy_cell, b"dummy").unwrap();
        fs::write(music_dir.join("theme.mp3"), b"mp3").unwrap();

        let ds = PackedDataset::try_open(&tmp)
            .expect("try_open")
            .expect("detected split pack");
        assert_eq!(ds.manifest().version, PACK_SCHEMA_VERSION);
        assert_eq!(ds.resolve_pack_file("cells/tile_demo.obcell"), dummy_cell);
        assert!(ds.resolve_data_path("Music/theme.mp3").is_some());
        let loaded = ds.load_esm_index().expect("load split obidx");
        assert!(loaded.base_objects.is_empty());
        // An absent sidecar is legacy-compatible. Corruption in a core shard
        // must be surfaced even if the cell data is on a different mount.
        let doors = core_pack.join(crate::door_bases::FILE_NAME);
        fs::write(&doors, b"truncated").unwrap();
        let broken = PackedDataset::try_open(&tmp).unwrap().unwrap();
        assert!(broken.load_esm_index().is_err());
        fs::write(doors, crate::door_bases::encode(&esm).unwrap()).unwrap();
        assert!(broken.load_esm_index().unwrap().door_bases.is_empty());
        assert!(loaded.patrol.actions.is_empty());
        let patrol = core_pack.join(crate::patrol::FILE_NAME);
        fs::write(&patrol, b"truncated").unwrap();
        let ds = PackedDataset::try_open(&tmp).unwrap().unwrap();
        assert!(ds.load_esm_index().is_err());
        let mut esm = esm;
        esm.patrol.actor_links.insert(9, 10);
        fs::write(patrol, crate::patrol::encode(&esm).unwrap()).unwrap();
        assert_eq!(ds.load_esm_index().unwrap().patrol, esm.patrol);

        // Verify shard-only Credits.txt + Sound/ + sfx.obvox + sharded voices + actor_cells.bin + VFS key hygiene.
        let voices_sfx = tmp.join("voices").join("Sound").join("fx").join("ui");
        fs::create_dir_all(&voices_sfx).unwrap();
        fs::write(voices_sfx.join("ping.wav"), b"RIFFPING").unwrap();
        fs::write(tmp.join("core").join("Credits.txt"), b"Staff\n").unwrap();
        let credits_only = tmp.join("meta_only");
        fs::create_dir_all(&credits_only).unwrap();
        fs::write(credits_only.join("asset.json"), b"{}").unwrap();
        fs::write(credits_only.join("note.txt"), b"ok").unwrap();
        crate::obvox::write_voice_pack(
            core_pack.join("sfx.obvox"),
            vec![("sound\\fx\\ui\\packed.wav".into(), crate::obvox::VoiceFormat::Wav, b"RIFFPK".to_vec())],
        )
        .unwrap();
        crate::obvox::write_voice_pack(
            core_pack.join("sfx.2.obvox"),
            vec![(
                "sound\\fx\\ui\\extra.ogg".into(),
                crate::obvox::VoiceFormat::OggVorbis,
                b"OggS".to_vec(),
            )],
        )
        .unwrap();
        write_actor_cell_index(
            core_pack.join("actor_cells.bin"),
            &[(0x0010_0001, 0x0010_0002, "tile_demo".into())],
        )
        .unwrap();

        let ds2 = PackedDataset::try_open(&tmp).unwrap().unwrap();
        assert!(ds2.has_actor_cell_index());
        assert!(ds2.resolve_data_path("Credits.txt").is_some());
        assert!(ds2.resolve_data_path("note.txt").is_some());
        let mut vfs = Vfs::open_with_extra_roots(&tmp, ds2.extra_data_dirs()).unwrap();
        assert!(vfs.sound_variants("sound/fx/ui/extra", 1).is_empty());
        ds2.attach_to_vfs(&mut vfs);
        assert_eq!(
            vfs.sound_variants("sound/fx/ui/extra", 1),
            ["sound\\fx\\ui\\extra.ogg"]
        );
        assert_eq!(vfs.read("sound/fx/ui/extra.ogg").unwrap(), b"OggS");
        assert!(vfs.exists("sound\\fx\\ui\\ping.wav"));
        assert!(!vfs.exists("voices\\sound\\fx\\ui\\ping.wav"));
        assert!(vfs.exists("sound\\fx\\ui\\packed.wav"));
        assert_eq!(vfs.read("sound\\fx\\ui\\packed.wav").unwrap(), b"RIFFPK");
        assert_eq!(vfs.list_with_prefix("sound\\fx\\ui\\", ".wav").len(), 2);

        let _ = fs::remove_dir_all(&tmp);
    }
}
