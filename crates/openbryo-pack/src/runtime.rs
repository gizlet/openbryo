//! Runtime auto-detection and zero-overhead loader for packed `.openbryo/` datasets.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use openbryo_formats::esm::EsmIndex;
use openbryo_formats::Result;
use openbryo_world::actors::AnimLibrary;
use openbryo_world::scene::{CellTarget, DoorCellTarget, Scene};

use crate::manifest::{PackManifest, PackedCellEntry};
use crate::obanim::AnimPack;
use crate::obcell::{
    inspect_scene_instances, read_scene_file_with_statics, read_scene_file_with_statics_filtered,
    SceneInstanceInspection,
};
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

/// Handle to an opened `<data_dir>/.openbryo/` packed dataset (including Gizlet Schema 4
/// split-mount layouts where parts live under `<data_dir>/<part>/.openbryo/`).
pub struct PackedDataset {
    data_dir: PathBuf,
    pack_dir: PathBuf,
    extra_pack_dirs: Vec<PathBuf>,
    extra_data_dirs: Vec<PathBuf>,
    manifest: PackManifest,
    textures: Option<TexturePack>,
    meshes_path: Option<PathBuf>,
    meshes: OnceLock<Option<MeshPack>>,
    statics: Option<StaticMeshPack>,
    anims_path: Option<PathBuf>,
    anims: OnceLock<Option<AnimPack>>,
    voices: Option<VoicePack>,
    lips: Option<LipPack>,
    world_lod: Option<LodPack>,
}

impl PackedDataset {
    /// Automatically detect and open `<data_dir>/.openbryo/pack.json` (or a split-mount
    /// `<data_dir>/<part>/.openbryo/pack.json` produced by `openbryo split-assets`).
    /// Returns `Ok(None)` when `<data_dir>` is a standard raw Bethesda `Data/` directory.
    pub fn try_open<P: AsRef<Path>>(data_dir: P) -> Result<Option<Self>> {
        let data_dir = data_dir.as_ref().to_path_buf();
        let primary_pack_dir = data_dir.join(PACK_DIR_NAME);
        let mut extra_pack_dirs: Vec<PathBuf> = Vec::new();
        let mut extra_data_dirs: Vec<PathBuf> = Vec::new();
        if let Ok(rd) = fs::read_dir(&data_dir) {
            let mut subdirs: Vec<PathBuf> = rd
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_dir())
                .collect();
            subdirs.sort();
            for sub in subdirs {
                let candidate_pack = sub.join(PACK_DIR_NAME);
                if candidate_pack.is_dir() && candidate_pack != primary_pack_dir {
                    extra_pack_dirs.push(candidate_pack);
                    extra_data_dirs.push(sub);
                } else if sub.join("Music").is_dir() || sub.join("Sound").is_dir() {
                    extra_data_dirs.push(sub);
                }
            }
        }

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

        let locate = |rel: &str| -> Option<PathBuf> {
            let p = pack_dir.join(rel);
            if p.is_file() {
                return Some(p);
            }
            extra_pack_dirs
                .iter()
                .map(|d| d.join(rel))
                .find(|c| c.is_file())
        };

        let textures = match locate("textures.obtex") {
            Some(p) => Some(TexturePack::open(&p)?),
            None => None,
        };
        let meshes_path = locate("meshes.obmsh");
        let statics = match locate("statics.obstm") {
            Some(p) => Some(StaticMeshPack::open(&p)?),
            None => None,
        };
        let anims_path = locate("anims.obanim");
        let voices = match locate("voices.obvox") {
            Some(p) => Some(VoicePack::open(&p)?),
            None => None,
        };
        let lips = match locate("voices.oblip") {
            Some(p) => Some(LipPack::open(&p)?),
            None => None,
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
            textures,
            meshes_path,
            meshes: OnceLock::new(),
            statics,
            anims_path,
            anims: OnceLock::new(),
            voices,
            lips,
            world_lod,
        }))
    }

    /// Lightweight helper that opens only `textures.obtex` (header + TOC) without loading
    /// `pack.json`, `index.obidx`, or any companion archive, enabling instant splash artwork.
    pub fn try_open_textures<P: AsRef<Path>>(data_dir: P) -> Option<TexturePack> {
        let data_dir = data_dir.as_ref();
        let primary = data_dir.join(PACK_DIR_NAME).join("textures.obtex");
        if primary.is_file() {
            if let Ok(tp) = TexturePack::open(&primary) {
                return Some(tp);
            }
        }
        let mut subdirs: Vec<PathBuf> = fs::read_dir(data_dir)
            .ok()?
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        subdirs.sort();
        for sub in subdirs {
            let cand = sub.join(PACK_DIR_NAME).join("textures.obtex");
            if cand.is_file() {
                if let Ok(tp) = TexturePack::open(&cand) {
                    return Some(tp);
                }
            }
        }
        None
    }

    /// Resolve a relative file path inside `.openbryo/` across the primary pack dir and any
    /// mounted split-asset companion directories.
    pub fn resolve_pack_file(&self, rel: &str) -> PathBuf {
        let primary = self.pack_dir.join(rel);
        if primary.is_file() {
            return primary;
        }
        for d in &self.extra_pack_dirs {
            let cand = d.join(rel);
            if cand.is_file() {
                return cand;
            }
        }
        primary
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
        read_esm_index_file(&idx_path, fallback_esm)
    }

    /// Look up a pre-baked cell entry matching `target` in `world_edid`.
    pub fn find_cell_for_target(
        &self,
        world_edid: &str,
        target: &CellTarget,
    ) -> Option<&PackedCellEntry> {
        match target {
            CellTarget::Name(name) => {
                let alias = if name.eq_ignore_ascii_case("GSVictorsShack") {
                    "GSShackVictorInt"
                } else {
                    name.as_str()
                };
                let matches_name = |c: &&PackedCellEntry| {
                    c.edid.eq_ignore_ascii_case(name)
                        || c.edid.eq_ignore_ascii_case(alias)
                        || c.key.eq_ignore_ascii_case(name)
                        || c.key.eq_ignore_ascii_case(alias)
                        || c.display_name.eq_ignore_ascii_case(name)
                };
                self.manifest
                    .cells
                    .iter()
                    .find(|c| c.is_interior && matches_name(c))
                    .or_else(|| {
                        if !world_edid.is_empty() {
                            self.manifest.cells.iter().find(|c| {
                                !c.is_interior
                                    && c.world_edid.eq_ignore_ascii_case(world_edid)
                                    && matches_name(c)
                            })
                        } else {
                            None
                        }
                    })
                    .or_else(|| self.manifest.cells.iter().find(matches_name))
            }
            CellTarget::Grid(gx, gy) => self.find_exterior_cell(world_edid, *gx, *gy),
        }
    }

    /// Look up a pre-baked cell entry matching a `DoorCellTarget`.
    pub fn find_cell_for_door(&self, target: &DoorCellTarget) -> Option<&PackedCellEntry> {
        match target {
            DoorCellTarget::Interior { edid } => self
                .manifest
                .cells
                .iter()
                .find(|c| c.is_interior && c.edid.eq_ignore_ascii_case(edid)),
            DoorCellTarget::Exterior { world_edid, gx, gy } => {
                self.find_exterior_cell(world_edid, *gx, *gy)
            }
        }
    }

    /// Returns `true` when this packed dataset contains individual 1×1 exterior tiles
    /// (`tile_<world>_<gx>_<gy>.obcell`, `radius == 0`) suitable for dynamic `WorldStreamer` streaming.
    pub fn has_individual_tiles(&self, world_edid: &str) -> bool {
        self.manifest.cells.iter().any(|c| {
            !c.is_interior
                && c.radius == 0
                && c.grid.is_some()
                && c.world_edid.eq_ignore_ascii_case(world_edid)
        })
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

    /// Look up an exact individual 1×1 exterior tile (`tile_<world>_<gx>_<gy>.obcell`) for streaming.
    pub fn find_exterior_tile(&self, world_edid: &str, gx: i32, gy: i32) -> Option<&PackedCellEntry> {
        self.manifest.cells.iter().find(|c| {
            !c.is_interior
                && c.radius == 0
                && c.world_edid.eq_ignore_ascii_case(world_edid)
                && c.grid == Some((gx, gy))
        })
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

    fn find_exterior_cell(&self, world_edid: &str, gx: i32, gy: i32) -> Option<&PackedCellEntry> {
        // 1. Exact center-grid match (preferring 1×1 tile if exact match exists)
        if let Some(exact) = self.manifest.cells.iter().find(|c| {
            !c.is_interior
                && c.world_edid.eq_ignore_ascii_case(world_edid)
                && c.grid == Some((gx, gy))
        }) {
            return Some(exact);
        }
        // 2. Covered within an already-packed exterior region's loaded radius (e.g. door exits on
        //    adjacent grid cell within a packed town's legacy 3×3 neighborhood).
        let mut best: Option<(i32, &PackedCellEntry)> = None;
        for c in &self.manifest.cells {
            if c.is_interior || !c.world_edid.eq_ignore_ascii_case(world_edid) {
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
        read_scene_file_with_statics(&cell_path, self.statics.as_ref())
    }

    /// Load a pre-baked `Scene` while filtering v17+ `StaticMeshInstance` entries through `is_enabled`.
    pub fn load_scene_entry_filtered<F: Fn(u32) -> bool>(
        &self,
        entry: &PackedCellEntry,
        is_enabled: F,
    ) -> Result<Scene> {
        let cell_path = self.resolve_pack_file(&format!("cells/{}.obcell", entry.key));
        read_scene_file_with_statics_filtered(&cell_path, self.statics.as_ref(), is_enabled)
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

    /// Find and extract a pre-baked `ActorInstance` by `actor_ref_id` (or `base_id` fallback)
    /// from its home packed `.obcell` (or any packed cell) for standalone cross-cell spawning!
    pub fn find_actor_instance_in_packed_cells(
        &self,
        esm: &EsmIndex,
        actor_ref_id: u32,
        base_id: u32,
    ) -> Option<openbryo_world::actors::ActorInstance> {
        let mut preferred_keys: Vec<&PackedCellEntry> = Vec::new();
        if let Some(meta) = esm.persistent_actors.get(&actor_ref_id) {
            match meta.home_owner {
                openbryo_formats::esm::DoorOwner::Interior { cell_idx } => {
                    if let Some(cm) = esm.interior_cells.get(cell_idx) {
                        if let Some(e) = self.manifest.cells.iter().find(|c| {
                            c.is_interior && c.edid.eq_ignore_ascii_case(&cm.edid)
                        }) {
                            preferred_keys.push(e);
                        }
                    }
                }
                openbryo_formats::esm::DoorOwner::World { world_idx } => {
                    if let Some(wm) = esm.worlds.get(world_idx) {
                        let gx = (meta.home_pos[0] / 4096.0).floor() as i32;
                        let gy = (meta.home_pos[1] / 4096.0).floor() as i32;
                        if let Some(e) = self.find_exterior_cell(&wm.edid, gx, gy) {
                            preferred_keys.push(e);
                        }
                    }
                }
            }
        }
        // Check preferred home cell first, then scan remaining packed cells cleanly.
        for entry in preferred_keys
            .into_iter()
            .chain(self.manifest.cells.iter())
        {
            if let Ok(sc) = self.load_scene_entry(entry) {
                if let Some(a) = sc.actors.into_iter().find(|a| a.form_id == actor_ref_id) {
                    return Some(a);
                }
            }
        }
        if base_id != 0 {
            for entry in &self.manifest.cells {
                if let Ok(sc) = self.load_scene_entry(entry) {
                    if let Some(mut a) = sc.actors.into_iter().find(|a| a.base_id == base_id) {
                        a.form_id = actor_ref_id;
                        return Some(a);
                    }
                }
            }
            // Generic creature-skeleton fallback: if an active variant creature (e.g. repaired
            // `NVCompanionEdE` whose home is HooverDam) shares the exact same skeleton path as
            // another packed creature variant (e.g. `NVCompanionEdEDdisabled` in PrimmNashResidence),
            // clone its rigged visual batches and update identity metadata cleanly!
            if let Some(crea) = esm.creatures.get(&base_id) {
                if let Some(target_skel) = crea.skeleton_model.as_deref() {
                    let target_skel_low = target_skel.replace('/', "\\").to_ascii_lowercase();
                    for entry in &self.manifest.cells {
                        if let Ok(sc) = self.load_scene_entry(entry) {
                            if let Some(mut a) = sc.actors.into_iter().find(|a| {
                                a.is_creature
                                    && a.skin_rig
                                        .as_ref()
                                        .map(|r| {
                                            r.skeleton_path
                                                .replace('/', "\\")
                                                .to_ascii_lowercase()
                                                == target_skel_low
                                        })
                                        .unwrap_or(false)
                            }) {
                                a.form_id = actor_ref_id;
                                a.base_id = base_id;
                                if !crea.full_name.is_empty() {
                                    a.name = crea.full_name.clone();
                                }
                                a.edid = crea.edid.clone();
                                a.max_hp = (crea.health as f32).max(80.0);
                                a.attack_damage = (crea.attack_damage as f32).max(12.0);
                                return Some(a);
                            }
                        }
                    }
                }
            }
        }
        None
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
            cells: Vec::new(),
        };
        manifest.write_to_file(core_pack.join("pack.json")).unwrap();
        let esm = EsmIndex::from_parts(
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
        );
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

        let _ = fs::remove_dir_all(&tmp);
    }
}
