//! Streaming/indexed Bethesda ESM/ESP parser (Fallout 3 / Fallout: New Vegas).

use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use flate2::read::ZlibDecoder;

use crate::{normalize_vfs_path, FormatError, Result};

const REC_FLAG_DELETED: u32 = 0x0000_0020;
const REC_FLAG_INITIALLY_DISABLED: u32 = 0x0000_0800;
const REC_FLAG_COMPRESSED: u32 = 0x0004_0000;

/// Base record types that can carry a `MODL` mesh (and optional `MODS` alternate textures).
const BASE_OBJECT_TYPES: &[[u8; 4]] = &[
    *b"STAT", *b"MSTT", *b"ACTI", *b"DOOR", *b"CONT", *b"FURN", *b"TREE", *b"LIGH", *b"MISC",
    *b"WEAP", *b"ARMO", *b"BOOK", *b"ALCH", *b"AMMO", *b"TERM", *b"NOTE", *b"KEYM", *b"TACT",
    *b"IDLM", *b"SCOL",
];

#[derive(Clone, Debug)]
pub struct AltTexture {
    pub node_name: String,
    pub txst_id: u32,
    pub index_3d: i32,
}

#[derive(Clone, Debug)]
pub struct BaseObject {
    pub form_id: u32,
    pub sig: [u8; 4],
    pub edid: String,
    pub full_name: String,
    pub model: Option<String>,
    pub alt_textures: Vec<AltTexture>,
    pub open_sound_id: Option<u32>,
    pub close_sound_id: Option<u32>,
}

#[derive(Clone, Debug)]
pub struct SoundRecord {
    pub form_id: u32,
    pub edid: String,
    /// Normalized VFS path or directory prefix under `sound\...`.
    pub filename: String,
}

#[derive(Clone, Debug)]
pub struct LightRecord {
    pub form_id: u32,
    pub edid: String,
    pub radius: f32,
    pub color: [f32; 3],
    pub flags: u32,
    pub falloff: f32,
    pub fade: f32,
}

impl LightRecord {
    pub fn is_off_by_default(&self) -> bool {
        (self.flags & 0x0020) != 0
    }

    pub fn is_flicker(&self) -> bool {
        (self.flags & (0x0008 | 0x0040 | 0x0080)) != 0
    }
}

#[derive(Clone, Debug)]
pub struct NpcRecord {
    pub form_id: u32,
    pub edid: String,
    pub full_name: String,
    pub is_female: bool,
    pub race_id: Option<u32>,
    pub template_id: Option<u32>,
    pub hair_id: Option<u32>,
    pub hair_color: Option<[u8; 3]>,
    pub eyes_id: Option<u32>,
    pub head_parts: Vec<u32>,
    pub skeleton_model: Option<String>,
    pub inventory: Vec<u32>,
}

#[derive(Clone, Debug)]
pub struct CreaRecord {
    pub form_id: u32,
    pub edid: String,
    pub full_name: String,
    pub skeleton_model: Option<String>,
    pub model_parts: Vec<String>,
    pub template_id: Option<u32>,
    pub base_scale: f32,
}

#[derive(Clone, Debug, Default)]
pub struct RaceGenderParts {
    pub head_model: Option<String>,
    pub head_tex: Option<String>,
    pub eye_left_model: Option<String>,
    pub eye_right_model: Option<String>,
    pub upper_body_model: Option<String>,
    pub upper_body_tex: Option<String>,
    pub left_hand_model: Option<String>,
    pub right_hand_model: Option<String>,
    pub hand_tex: Option<String>,
}

#[derive(Clone, Debug)]
pub struct RaceRecord {
    pub form_id: u32,
    pub edid: String,
    pub male: RaceGenderParts,
    pub female: RaceGenderParts,
}

#[derive(Clone, Debug)]
pub struct ArmorRecord {
    pub form_id: u32,
    pub edid: String,
    pub biped_flags: u32,
    pub male_model: Option<String>,
    pub female_model: Option<String>,
    pub male_alt_textures: Vec<AltTexture>,
    pub female_alt_textures: Vec<AltTexture>,
}

#[derive(Clone, Debug)]
pub struct HairRecord {
    pub form_id: u32,
    pub edid: String,
    pub model: Option<String>,
    pub texture: Option<String>,
}

#[derive(Clone, Debug)]
pub struct HeadPartRecord {
    pub form_id: u32,
    pub edid: String,
    pub model: Option<String>,
}

#[derive(Clone, Debug)]
pub struct EyesRecord {
    pub form_id: u32,
    pub edid: String,
    pub texture: Option<String>,
}

#[derive(Clone, Debug)]
pub struct LeveledItemRecord {
    pub form_id: u32,
    pub entries: Vec<u32>,
}

#[derive(Clone, Debug)]
pub struct TextureSet {
    pub form_id: u32,
    pub edid: String,
    pub diffuse: Option<String>,
}

#[derive(Clone, Debug)]
pub struct LandTexture {
    pub form_id: u32,
    pub edid: String,
    pub txst_id: Option<u32>,
    pub icon_fallback: Option<String>,
}

#[derive(Clone, Copy, Debug)]
pub struct CellLighting {
    pub ambient: [f32; 3],
    pub directional: [f32; 3],
    pub fog_color: [f32; 3],
    pub fog_near: f32,
    pub fog_far: f32,
}

impl Default for CellLighting {
    fn default() -> Self {
        Self {
            ambient: [0.35, 0.33, 0.30],
            directional: [0.75, 0.72, 0.65],
            fog_color: [0.15, 0.14, 0.12],
            fog_near: 200.0,
            fog_far: 8000.0,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct ByteSpan {
    pub offset: u64,
    pub len: u64,
}

#[derive(Clone, Debug)]
pub struct CellMeta {
    pub form_id: u32,
    pub edid: String,
    pub full_name: String,
    pub is_interior: bool,
    pub flags: u8,
    pub water_height: Option<f32>,
    pub grid: Option<(i32, i32)>,
    pub lighting: Option<CellLighting>,
    pub world_form_id: Option<u32>,
    pub child_grup: Option<ByteSpan>,
}

#[derive(Clone, Debug)]
pub struct WorldMeta {
    pub form_id: u32,
    pub edid: String,
    pub full_name: String,
    pub persistent_grup: Option<ByteSpan>,
    pub cells: Vec<CellMeta>,
    pub grid_index: HashMap<(i32, i32), usize>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DoorTeleport {
    pub dest_door_ref_id: u32,
    pub dest_pos: [f32; 3],
    pub dest_rot: [f32; 3],
    pub flags: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DoorOwner {
    Interior { cell_idx: usize },
    World { world_idx: usize },
}

#[derive(Clone, Debug)]
pub struct PlacedRef {
    pub form_id: u32,
    pub edid: String,
    pub base_id: u32,
    pub pos: [f32; 3],
    pub rot: [f32; 3],
    pub scale: f32,
    pub is_map_marker: bool,
    pub xtel: Option<DoorTeleport>,
}

#[derive(Clone, Debug)]
pub struct PlacedActor {
    pub form_id: u32,
    pub is_creature: bool,
    pub edid: String,
    pub base_id: u32,
    pub pos: [f32; 3],
    pub rot: [f32; 3],
    pub scale: f32,
}

#[derive(Clone, Debug)]
pub struct LandLayer {
    pub ltex_id: u32,
    pub quadrant: u8,
    pub layer: i16,
    /// `(pos, opacity)` entries from `VTXT` (`pos = local_y * 17 + local_x`). Empty for `BTXT`.
    pub weights: Vec<(u16, f32)>,
}

#[derive(Clone, Debug)]
pub struct LandData {
    pub form_id: u32,
    /// 33x33 decoded heights in world Z units (`heights[y * 33 + x]`).
    pub heights: Option<Vec<f32>>,
    /// 33x33 unit normals (`normals[y * 33 + x]`).
    pub normals: Option<Vec<[f32; 3]>>,
    /// 33x33 RGB vertex colors (`colors[y * 33 + x]`).
    pub colors: Option<Vec<[u8; 3]>>,
    /// Base textures (`BTXT`), typically up to 4 (one per quadrant 0..4).
    pub base_textures: Vec<LandLayer>,
    /// Alpha overlay textures (`ATXT` + `VTXT`).
    pub alpha_textures: Vec<LandLayer>,
}

#[derive(Clone, Debug, Default)]
pub struct CellContents {
    pub refrs: Vec<PlacedRef>,
    pub actors: Vec<PlacedActor>,
    pub land: Option<LandData>,
}

/// Indexed ESM file supporting fast on-demand loading of individual cells and persistent world refs.
pub struct EsmIndex {
    path: PathBuf,
    pub base_objects: HashMap<u32, BaseObject>,
    pub sounds: HashMap<u32, SoundRecord>,
    pub lights: HashMap<u32, LightRecord>,
    pub npcs: HashMap<u32, NpcRecord>,
    pub creatures: HashMap<u32, CreaRecord>,
    pub races: HashMap<u32, RaceRecord>,
    pub armors: HashMap<u32, ArmorRecord>,
    pub hairs: HashMap<u32, HairRecord>,
    pub head_parts: HashMap<u32, HeadPartRecord>,
    pub eyes: HashMap<u32, EyesRecord>,
    pub leveled_items: HashMap<u32, LeveledItemRecord>,
    pub texture_sets: HashMap<u32, TextureSet>,
    pub land_textures: HashMap<u32, LandTexture>,
    pub interior_cells: Vec<CellMeta>,
    pub worlds: Vec<WorldMeta>,
}

impl EsmIndex {
    pub fn open<P: AsRef<Path>>(path: P) -> Result<Self> {
        let path = path.as_ref().to_path_buf();
        let mut file = File::open(&path)?;
        let file_len = file.metadata()?.len();

        let mut base_objects = HashMap::new();
        let mut sounds = HashMap::new();
        let mut lights = HashMap::new();
        let mut npcs = HashMap::new();
        let mut creatures = HashMap::new();
        let mut races = HashMap::new();
        let mut armors = HashMap::new();
        let mut hairs = HashMap::new();
        let mut head_parts = HashMap::new();
        let mut eyes = HashMap::new();
        let mut leveled_items = HashMap::new();
        let mut texture_sets = HashMap::new();
        let mut land_textures = HashMap::new();
        let mut interior_cells = Vec::new();
        let mut worlds = Vec::new();

        let mut pos = 0u64;
        let mut hdr = [0u8; 24];
        while pos + 24 <= file_len {
            file.seek(SeekFrom::Start(pos))?;
            file.read_exact(&mut hdr)?;
            let sig: [u8; 4] = hdr[0..4].try_into().unwrap();
            if &sig == b"GRUP" {
                let group_size = u32_le(&hdr[4..8]) as u64;
                if group_size < 24 || pos + group_size > file_len {
                    return Err(FormatError::InvalidData(format!(
                        "invalid top-level GRUP size {group_size} at 0x{pos:x}"
                    )));
                }
                let label: [u8; 4] = hdr[8..12].try_into().unwrap();
                let group_end = pos + group_size;

                if BASE_OBJECT_TYPES.contains(&label) {
                    let data = read_span(&mut file, pos + 24, group_size - 24)?;
                    parse_base_objects_buf(&data, &mut base_objects)?;
                    if &label == b"LIGH" {
                        parse_lights_buf(&data, &mut lights)?;
                    } else if &label == b"ARMO" {
                        parse_armors_buf(&data, &mut armors)?;
                    }
                } else if &label == b"ARMA" {
                    let data = read_span(&mut file, pos + 24, group_size - 24)?;
                    parse_armors_buf(&data, &mut armors)?;
                } else if &label == b"SOUN" {
                    let data = read_span(&mut file, pos + 24, group_size - 24)?;
                    parse_sounds_buf(&data, &mut sounds)?;
                } else if &label == b"NPC_" {
                    let data = read_span(&mut file, pos + 24, group_size - 24)?;
                    parse_npcs_buf(&data, &mut npcs)?;
                } else if &label == b"CREA" {
                    let data = read_span(&mut file, pos + 24, group_size - 24)?;
                    parse_creatures_buf(&data, &mut creatures)?;
                } else if &label == b"RACE" {
                    let data = read_span(&mut file, pos + 24, group_size - 24)?;
                    parse_races_buf(&data, &mut races)?;
                } else if &label == b"HAIR" {
                    let data = read_span(&mut file, pos + 24, group_size - 24)?;
                    parse_hairs_buf(&data, &mut hairs)?;
                } else if &label == b"HDPT" {
                    let data = read_span(&mut file, pos + 24, group_size - 24)?;
                    parse_head_parts_buf(&data, &mut head_parts)?;
                } else if &label == b"EYES" {
                    let data = read_span(&mut file, pos + 24, group_size - 24)?;
                    parse_eyes_buf(&data, &mut eyes)?;
                } else if &label == b"LVLI" {
                    let data = read_span(&mut file, pos + 24, group_size - 24)?;
                    parse_leveled_items_buf(&data, &mut leveled_items)?;
                } else if &label == b"TXST" {
                    let data = read_span(&mut file, pos + 24, group_size - 24)?;
                    parse_txst_buf(&data, &mut texture_sets)?;
                } else if &label == b"LTEX" {
                    let data = read_span(&mut file, pos + 24, group_size - 24)?;
                    parse_ltex_buf(&data, &mut land_textures)?;
                } else if &label == b"CELL" {
                    index_cell_group(
                        &mut file,
                        pos + 24,
                        group_end,
                        None,
                        false,
                        &mut interior_cells,
                        None,
                    )?;
                } else if &label == b"WRLD" {
                    index_wrld_group(&mut file, pos + 24, group_end, &mut worlds)?;
                }
                pos = group_end;
            } else {
                let data_size = u32_le(&hdr[4..8]) as u64;
                pos = pos
                    .checked_add(24 + data_size)
                    .ok_or_else(|| FormatError::InvalidData("ESM record offset overflow".into()))?;
            }
        }

        Ok(Self {
            path,
            base_objects,
            sounds,
            lights,
            npcs,
            creatures,
            races,
            armors,
            hairs,
            head_parts,
            eyes,
            leveled_items,
            texture_sets,
            land_textures,
            interior_cells,
            worlds,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Resolve a `TXST` FormID into its normalized VFS texture path (`textures\...`).
    pub fn resolve_txst_diffuse(&self, txst_id: u32) -> Option<String> {
        let txst = self.texture_sets.get(&txst_id)?;
        let raw = txst.diffuse.as_deref()?;
        Some(ensure_textures_prefix(raw))
    }

    /// Resolve a `LTEX` FormID into its normalized VFS texture path (`textures\...`).
    pub fn resolve_ltex_diffuse(&self, ltex_id: u32) -> Option<String> {
        let ltex = self.land_textures.get(&ltex_id)?;
        if let Some(txst_id) = ltex.txst_id {
            if let Some(p) = self.resolve_txst_diffuse(txst_id) {
                return Some(p);
            }
        }
        ltex.icon_fallback
            .as_deref()
            .map(ensure_textures_prefix)
    }

    pub fn find_world(&self, edid: &str) -> Option<&WorldMeta> {
        self.worlds
            .iter()
            .find(|w| w.edid.eq_ignore_ascii_case(edid))
    }

    pub fn find_interior_cell(&self, edid: &str) -> Option<&CellMeta> {
        self.interior_cells
            .iter()
            .find(|c| c.edid.eq_ignore_ascii_case(edid))
    }

    pub fn find_exterior_cell_by_edid<'a>(
        &'a self,
        world_edid: &str,
        cell_edid: &str,
    ) -> Option<(&'a WorldMeta, &'a CellMeta)> {
        if let Some(world) = self.find_world(world_edid) {
            if let Some(cell) = world
                .cells
                .iter()
                .find(|c| c.edid.eq_ignore_ascii_case(cell_edid))
            {
                return Some((world, cell));
            }
        }
        for world in &self.worlds {
            if let Some(cell) = world
                .cells
                .iter()
                .find(|c| c.edid.eq_ignore_ascii_case(cell_edid))
            {
                return Some((world, cell));
            }
        }
        None
    }

    pub fn find_exterior_cell_by_grid<'a>(
        &'a self,
        world_edid: &str,
        gx: i32,
        gy: i32,
    ) -> Option<(&'a WorldMeta, &'a CellMeta)> {
        let world = self.find_world(world_edid)?;
        let &idx = world.grid_index.get(&(gx, gy))?;
        Some((world, &world.cells[idx]))
    }

    /// Load `REFR` and `LAND` records from a cell's child `GRUP` byte span.
    pub fn load_cell_contents(&self, span: ByteSpan) -> Result<CellContents> {
        let mut file = File::open(&self.path)?;
        let buf = read_span(&mut file, span.offset, span.len)?;
        let mut out = CellContents::default();
        parse_cell_children_buf(&buf, &mut out, None)?;
        Ok(out)
    }

    /// Load persistent `REFR`s and `ACHR`/`ACRE` actors for a worldspace within XY bounds.
    pub fn load_persistent_in_bounds(
        &self,
        world: &WorldMeta,
        min_x: f32,
        max_x: f32,
        min_y: f32,
        max_y: f32,
    ) -> Result<CellContents> {
        let Some(span) = world.persistent_grup else {
            return Ok(CellContents::default());
        };
        let mut file = File::open(&self.path)?;
        let buf = read_span(&mut file, span.offset, span.len)?;
        let mut out = CellContents::default();
        parse_cell_children_buf(&buf, &mut out, Some((min_x, max_x, min_y, max_y)))?;
        Ok(out)
    }

    /// Load persistent `REFR`s for a worldspace whose `(x, y)` falls within `[min_x, max_x] x [min_y, max_y]`.
    pub fn load_persistent_refrs_in_bounds(
        &self,
        world: &WorldMeta,
        min_x: f32,
        max_x: f32,
        min_y: f32,
        max_y: f32,
    ) -> Result<Vec<PlacedRef>> {
        Ok(self
            .load_persistent_in_bounds(world, min_x, max_x, min_y, max_y)?
            .refrs)
    }

    /// Resolve a set of destination door `REFR` FormIDs to their owning interior cell or worldspace.
    /// Uses fast header-only scans (no decompression/subrecord parsing) and exits early once all IDs are found.
    pub fn resolve_door_owners(&self, door_ref_ids: &[u32]) -> HashMap<u32, DoorOwner> {
        let mut found = HashMap::new();
        if door_ref_ids.is_empty() {
            return found;
        }
        let mut remaining: std::collections::HashSet<u32> = door_ref_ids.iter().copied().collect();
        let Ok(mut file) = File::open(&self.path) else {
            return found;
        };

        // 1. Check worldspace persistent groups first (almost all exterior doors live here).
        for (world_idx, world) in self.worlds.iter().enumerate() {
            if remaining.is_empty() {
                return found;
            }
            if let Some(span) = world.persistent_grup {
                scan_span_for_ref_ids(
                    &mut file,
                    span,
                    DoorOwner::World { world_idx },
                    &mut remaining,
                    &mut found,
                );
            }
        }

        // 2. Check interior cells.
        for (cell_idx, cell) in self.interior_cells.iter().enumerate() {
            if remaining.is_empty() {
                return found;
            }
            if let Some(span) = cell.child_grup {
                scan_span_for_ref_ids(
                    &mut file,
                    span,
                    DoorOwner::Interior { cell_idx },
                    &mut remaining,
                    &mut found,
                );
            }
        }

        // 3. Fallback: non-persistent exterior cell children (rare).
        if !remaining.is_empty() {
            for (world_idx, world) in self.worlds.iter().enumerate() {
                for cell in &world.cells {
                    if remaining.is_empty() {
                        return found;
                    }
                    if let Some(span) = cell.child_grup {
                        scan_span_for_ref_ids(
                            &mut file,
                            span,
                            DoorOwner::World { world_idx },
                            &mut remaining,
                            &mut found,
                        );
                    }
                }
            }
        }

        found
    }
}

pub fn ensure_sound_prefix(raw: &str) -> String {
    let norm = normalize_vfs_path(raw);
    if norm.starts_with("sound\\") {
        norm
    } else {
        format!("sound\\{norm}")
    }
}

pub fn ensure_textures_prefix(raw: &str) -> String {
    let norm = normalize_vfs_path(raw);
    if norm.starts_with("textures\\") {
        norm
    } else {
        format!("textures\\{norm}")
    }
}

pub fn ensure_meshes_prefix(raw: &str) -> String {
    let norm = normalize_vfs_path(raw);
    if norm.starts_with("meshes\\") {
        norm
    } else {
        format!("meshes\\{norm}")
    }
}

fn read_span(file: &mut File, offset: u64, len: u64) -> Result<Vec<u8>> {
    file.seek(SeekFrom::Start(offset))?;
    let mut buf = vec![0u8; len as usize];
    file.read_exact(&mut buf)?;
    Ok(buf)
}

fn index_cell_group(
    file: &mut File,
    mut pos: u64,
    end: u64,
    world_form_id: Option<u32>,
    is_world_root: bool,
    out_cells: &mut Vec<CellMeta>,
    mut persistent_out: Option<&mut Option<ByteSpan>>,
) -> Result<()> {
    let mut hdr = [0u8; 24];
    let mut last_cell_was_persistent = false;
    while pos + 24 <= end {
        file.seek(SeekFrom::Start(pos))?;
        file.read_exact(&mut hdr)?;
        let sig: [u8; 4] = hdr[0..4].try_into().unwrap();
        if &sig == b"GRUP" {
            let group_size = u32_le(&hdr[4..8]) as u64;
            if group_size < 24 || pos + group_size > end {
                break;
            }
            let gtype = u32_le(&hdr[12..16]);
            let group_end = pos + group_size;
            match gtype {
                2 | 3 | 4 | 5 => {
                    index_cell_group(
                        file,
                        pos + 24,
                        group_end,
                        world_form_id,
                        false,
                        out_cells,
                        None,
                    )?;
                }
                6 => {
                    let span = ByteSpan {
                        offset: pos + 24,
                        len: group_size - 24,
                    };
                    if last_cell_was_persistent {
                        if let Some(slot) = persistent_out.as_deref_mut() {
                            *slot = Some(span);
                        }
                    } else if let Some(last) = out_cells.last_mut() {
                        last.child_grup = Some(span);
                    }
                    last_cell_was_persistent = false;
                }
                _ => {}
            }
            pos = group_end;
        } else {
            let data_size = u32_le(&hdr[4..8]) as u64;
            let flags = u32_le(&hdr[8..12]);
            let form_id = u32_le(&hdr[12..16]);
            let rec_end = pos + 24 + data_size;
            if rec_end > end {
                break;
            }
            if &sig == b"CELL" {
                let raw = read_span(file, pos + 24, data_size)?;
                let body = maybe_decompress(flags, &raw)?;
                let meta = parse_cell_meta(form_id, world_form_id, &body);
                if is_world_root && persistent_out.is_some() {
                    last_cell_was_persistent = true;
                } else {
                    last_cell_was_persistent = false;
                    out_cells.push(meta);
                }
            }
            pos = rec_end;
        }
    }
    Ok(())
}

fn index_wrld_group(
    file: &mut File,
    mut pos: u64,
    end: u64,
    out_worlds: &mut Vec<WorldMeta>,
) -> Result<()> {
    let mut hdr = [0u8; 24];
    while pos + 24 <= end {
        file.seek(SeekFrom::Start(pos))?;
        file.read_exact(&mut hdr)?;
        let sig: [u8; 4] = hdr[0..4].try_into().unwrap();
        if &sig == b"GRUP" {
            let group_size = u32_le(&hdr[4..8]) as u64;
            if group_size < 24 || pos + group_size > end {
                break;
            }
            let gtype = u32_le(&hdr[12..16]);
            let group_end = pos + group_size;
            if gtype == 1 {
                if let Some(world) = out_worlds.last_mut() {
                    let wid = world.form_id;
                    index_cell_group(
                        file,
                        pos + 24,
                        group_end,
                        Some(wid),
                        true,
                        &mut world.cells,
                        Some(&mut world.persistent_grup),
                    )?;
                    for (idx, cell) in world.cells.iter().enumerate() {
                        if let Some(g) = cell.grid {
                            world.grid_index.insert(g, idx);
                        }
                    }
                }
            }
            pos = group_end;
        } else {
            let data_size = u32_le(&hdr[4..8]) as u64;
            let flags = u32_le(&hdr[8..12]);
            let form_id = u32_le(&hdr[12..16]);
            let rec_end = pos + 24 + data_size;
            if rec_end > end {
                break;
            }
            if &sig == b"WRLD" {
                let raw = read_span(file, pos + 24, data_size)?;
                let body = maybe_decompress(flags, &raw)?;
                let mut edid = String::new();
                let mut full_name = String::new();
                for (sub_sig, sub_data) in SubrecordIter::new(&body) {
                    match &sub_sig {
                        b"EDID" => edid = read_cstr(sub_data),
                        b"FULL" => full_name = read_cstr(sub_data),
                        _ => {}
                    }
                }
                out_worlds.push(WorldMeta {
                    form_id,
                    edid,
                    full_name,
                    persistent_grup: None,
                    cells: Vec::new(),
                    grid_index: HashMap::new(),
                });
            }
            pos = rec_end;
        }
    }
    Ok(())
}

fn parse_cell_meta(form_id: u32, world_form_id: Option<u32>, body: &[u8]) -> CellMeta {
    let mut edid = String::new();
    let mut full_name = String::new();
    let mut is_interior = world_form_id.is_none();
    let mut flags = if is_interior { 0x01u8 } else { 0u8 };
    let mut raw_water: Option<f32> = None;
    let mut grid = None;
    let mut lighting = None;

    for (sig, data) in SubrecordIter::new(body) {
        match &sig {
            b"EDID" => edid = read_cstr(data),
            b"FULL" => full_name = read_cstr(data),
            b"DATA" if !data.is_empty() => {
                flags = data[0];
                is_interior = (flags & 0x01) != 0;
            }
            b"XCLW" if data.len() >= 4 => {
                let h = f32_le(&data[0..4]);
                if h.is_finite() && h.abs() < 1e9 && h > -1e9 {
                    raw_water = Some(h);
                }
            }
            b"XCLC" if data.len() >= 8 => {
                let gx = i32_le(&data[0..4]);
                let gy = i32_le(&data[4..8]);
                grid = Some((gx, gy));
            }
            b"XCLL" if data.len() >= 20 => {
                let amb = [
                    data[0] as f32 / 255.0,
                    data[1] as f32 / 255.0,
                    data[2] as f32 / 255.0,
                ];
                let dir = [
                    data[4] as f32 / 255.0,
                    data[5] as f32 / 255.0,
                    data[6] as f32 / 255.0,
                ];
                let fog = [
                    data[8] as f32 / 255.0,
                    data[9] as f32 / 255.0,
                    data[10] as f32 / 255.0,
                ];
                let fog_near = f32_le(&data[12..16]);
                let fog_far = f32_le(&data[16..20]);
                lighting = Some(CellLighting {
                    ambient: amb,
                    directional: dir,
                    fog_color: fog,
                    fog_near,
                    fog_far,
                });
            }
            _ => {}
        }
    }

    let water_height = if (flags & 0x02) != 0 {
        raw_water
    } else {
        None
    };

    CellMeta {
        form_id,
        edid,
        full_name,
        is_interior,
        flags,
        water_height,
        grid,
        lighting,
        world_form_id,
        child_grup: None,
    }
}

fn parse_base_objects_buf(buf: &[u8], out: &mut HashMap<u32, BaseObject>) -> Result<()> {
    let mut pos = 0usize;
    while pos + 24 <= buf.len() {
        let sig: [u8; 4] = buf[pos..pos + 4].try_into().unwrap();
        let size = u32_le(&buf[pos + 4..pos + 8]) as usize;
        if &sig == b"GRUP" {
            if size < 24 || pos + size > buf.len() {
                break;
            }
            parse_base_objects_buf(&buf[pos + 24..pos + size], out)?;
            pos += size;
            continue;
        }
        let flags = u32_le(&buf[pos + 8..pos + 12]);
        let form_id = u32_le(&buf[pos + 12..pos + 16]);
        if pos + 24 + size > buf.len() {
            break;
        }
        if (flags & REC_FLAG_DELETED) == 0 {
            let body = maybe_decompress(flags, &buf[pos + 24..pos + 24 + size])?;
            let mut edid = String::new();
            let mut full_name = String::new();
            let mut model = None;
            let mut alt_textures = Vec::new();
            let mut open_sound_id = None;
            let mut close_sound_id = None;
            for (sub_sig, sub_data) in SubrecordIter::new(&body) {
                match &sub_sig {
                    b"EDID" => edid = read_cstr(sub_data),
                    b"FULL" if full_name.is_empty() => full_name = read_cstr(sub_data),
                    b"MODL" if model.is_none() => {
                        let m = read_cstr(sub_data);
                        if !m.is_empty() {
                            model = Some(ensure_meshes_prefix(&m));
                        }
                    }
                    b"MODS" => {
                        parse_mods_subrecord(sub_data, &mut alt_textures);
                    }
                    b"SNAM" if &sig == b"DOOR" && sub_data.len() >= 4 => {
                        let id = u32_le(&sub_data[0..4]);
                        if id != 0 {
                            open_sound_id = Some(id);
                        }
                    }
                    b"ANAM" if &sig == b"DOOR" && sub_data.len() >= 4 => {
                        let id = u32_le(&sub_data[0..4]);
                        if id != 0 {
                            close_sound_id = Some(id);
                        }
                    }
                    _ => {}
                }
            }
            out.insert(
                form_id,
                BaseObject {
                    form_id,
                    sig,
                    edid,
                    full_name,
                    model,
                    alt_textures,
                    open_sound_id,
                    close_sound_id,
                },
            );
        }
        pos += 24 + size;
    }
    Ok(())
}

fn parse_sounds_buf(buf: &[u8], out: &mut HashMap<u32, SoundRecord>) -> Result<()> {
    walk_records(buf, |sig, flags, form_id, raw| {
        if &sig != b"SOUN" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let mut edid = String::new();
        let mut filename = String::new();
        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"EDID" => edid = read_cstr(sub_data),
                b"FNAM" => {
                    let s = read_cstr(sub_data);
                    if !s.is_empty() {
                        filename = ensure_sound_prefix(&s);
                    }
                }
                _ => {}
            }
        }
        if !filename.is_empty() {
            out.insert(
                form_id,
                SoundRecord {
                    form_id,
                    edid,
                    filename,
                },
            );
        }
        Ok(())
    })
}

fn parse_lights_buf(buf: &[u8], out: &mut HashMap<u32, LightRecord>) -> Result<()> {
    walk_records(buf, |sig, flags, form_id, raw| {
        if &sig != b"LIGH" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let mut edid = String::new();
        let mut radius = 0.0f32;
        let mut color = [1.0f32, 0.9, 0.75];
        let mut lflags = 0u32;
        let mut falloff = 1.0f32;
        let mut fade = 1.0f32;
        let mut has_data = false;
        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"EDID" => edid = read_cstr(sub_data),
                b"DATA" if sub_data.len() >= 16 => {
                    has_data = true;
                    radius = u32_le(&sub_data[4..8]) as f32;
                    color = [
                        sub_data[8] as f32 / 255.0,
                        sub_data[9] as f32 / 255.0,
                        sub_data[10] as f32 / 255.0,
                    ];
                    lflags = u32_le(&sub_data[12..16]);
                    if sub_data.len() >= 20 {
                        let f = f32_le(&sub_data[16..20]);
                        if f.is_finite() && f > 0.0 {
                            falloff = f;
                        }
                    }
                }
                b"FNAM" if sub_data.len() >= 4 => {
                    let f = f32_le(&sub_data[0..4]);
                    if f.is_finite() && f > 0.0 {
                        fade = f;
                    }
                }
                _ => {}
            }
        }
        if has_data {
            out.insert(
                form_id,
                LightRecord {
                    form_id,
                    edid,
                    radius,
                    color,
                    flags: lflags,
                    falloff,
                    fade,
                },
            );
        }
        Ok(())
    })
}

fn parse_npcs_buf(buf: &[u8], out: &mut HashMap<u32, NpcRecord>) -> Result<()> {
    walk_records(buf, |sig, flags, form_id, raw| {
        if &sig != b"NPC_" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let mut edid = String::new();
        let mut full_name = String::new();
        let mut is_female = false;
        let mut race_id = None;
        let mut template_id = None;
        let mut hair_id = None;
        let mut hair_color = None;
        let mut eyes_id = None;
        let mut head_parts = Vec::new();
        let mut skeleton_model = None;
        let mut inventory = Vec::new();

        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"EDID" => edid = read_cstr(sub_data),
                b"FULL" => full_name = read_cstr(sub_data),
                b"ACBS" if sub_data.len() >= 4 => {
                    is_female = (u32_le(&sub_data[0..4]) & 0x0001) != 0;
                }
                b"RNAM" if sub_data.len() >= 4 => {
                    let id = u32_le(&sub_data[0..4]);
                    if id != 0 {
                        race_id = Some(id);
                    }
                }
                b"TPLT" if sub_data.len() >= 4 => {
                    let id = u32_le(&sub_data[0..4]);
                    if id != 0 {
                        template_id = Some(id);
                    }
                }
                b"HNAM" if sub_data.len() >= 4 => {
                    let id = u32_le(&sub_data[0..4]);
                    if id != 0 {
                        hair_id = Some(id);
                    }
                }
                b"HCLR" if sub_data.len() >= 3 => {
                    hair_color = Some([sub_data[0], sub_data[1], sub_data[2]]);
                }
                b"ENAM" if sub_data.len() >= 4 => {
                    let id = u32_le(&sub_data[0..4]);
                    if id != 0 {
                        eyes_id = Some(id);
                    }
                }
                b"PNAM" if sub_data.len() >= 4 => {
                    let id = u32_le(&sub_data[0..4]);
                    if id != 0 {
                        head_parts.push(id);
                    }
                }
                b"MODL" if skeleton_model.is_none() => {
                    let s = read_cstr(sub_data);
                    if !s.is_empty() {
                        skeleton_model = Some(ensure_meshes_prefix(&s));
                    }
                }
                b"CNTO" if sub_data.len() >= 4 => {
                    let item_id = u32_le(&sub_data[0..4]);
                    if item_id != 0 {
                        inventory.push(item_id);
                    }
                }
                _ => {}
            }
        }
        out.insert(
            form_id,
            NpcRecord {
                form_id,
                edid,
                full_name,
                is_female,
                race_id,
                template_id,
                hair_id,
                hair_color,
                eyes_id,
                head_parts,
                skeleton_model,
                inventory,
            },
        );
        Ok(())
    })
}

fn parse_creatures_buf(buf: &[u8], out: &mut HashMap<u32, CreaRecord>) -> Result<()> {
    walk_records(buf, |sig, flags, form_id, raw| {
        if &sig != b"CREA" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let mut edid = String::new();
        let mut full_name = String::new();
        let mut skeleton_model = None;
        let mut model_parts = Vec::new();
        let mut template_id = None;
        let mut base_scale = 1.0f32;

        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"EDID" => edid = read_cstr(sub_data),
                b"FULL" => full_name = read_cstr(sub_data),
                b"MODL" if skeleton_model.is_none() => {
                    let s = read_cstr(sub_data);
                    if !s.is_empty() {
                        skeleton_model = Some(ensure_meshes_prefix(&s));
                    }
                }
                b"NIFZ" => {
                    for part in sub_data.split(|&b| b == 0) {
                        if !part.is_empty() {
                            model_parts.push(String::from_utf8_lossy(part).into_owned());
                        }
                    }
                }
                b"TPLT" if sub_data.len() >= 4 => {
                    let id = u32_le(&sub_data[0..4]);
                    if id != 0 {
                        template_id = Some(id);
                    }
                }
                b"BNAM" if sub_data.len() >= 4 => {
                    let sc = f32_le(&sub_data[0..4]);
                    if sc.is_finite() && sc > 0.05 && sc < 20.0 {
                        base_scale = sc;
                    }
                }
                _ => {}
            }
        }
        out.insert(
            form_id,
            CreaRecord {
                form_id,
                edid,
                full_name,
                skeleton_model,
                model_parts,
                template_id,
                base_scale,
            },
        );
        Ok(())
    })
}

fn parse_races_buf(buf: &[u8], out: &mut HashMap<u32, RaceRecord>) -> Result<()> {
    walk_records(buf, |sig, flags, form_id, raw| {
        if &sig != b"RACE" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let mut edid = String::new();
        let mut male = RaceGenderParts::default();
        let mut female = RaceGenderParts::default();
        // section: 0=none, 1=NAM0 (head), 2=NAM1 (body)
        let mut section = 0u8;
        let mut is_female = false;
        let mut cur_indx = u32::MAX;

        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"EDID" => edid = read_cstr(sub_data),
                b"NAM0" => {
                    section = 1;
                    cur_indx = u32::MAX;
                }
                b"NAM1" => {
                    section = 2;
                    cur_indx = u32::MAX;
                }
                b"MNAM" => {
                    is_female = false;
                    cur_indx = u32::MAX;
                }
                b"FNAM" => {
                    is_female = true;
                    cur_indx = u32::MAX;
                }
                b"INDX" if sub_data.len() >= 4 => {
                    cur_indx = u32_le(&sub_data[0..4]);
                }
                b"MODL" => {
                    let s = read_cstr(sub_data);
                    if s.is_empty() || !s.to_ascii_lowercase().ends_with(".nif") {
                        continue;
                    }
                    let path = ensure_meshes_prefix(&s);
                    let target = if is_female { &mut female } else { &mut male };
                    match (section, cur_indx) {
                        (1, 0) => target.head_model = Some(path),
                        (1, 6) => target.eye_left_model = Some(path),
                        (1, 7) => target.eye_right_model = Some(path),
                        (2, 0) => target.upper_body_model = Some(path),
                        (2, 1) => target.left_hand_model = Some(path),
                        (2, 2) => target.right_hand_model = Some(path),
                        _ => {}
                    }
                }
                b"ICON" => {
                    let s = read_cstr(sub_data);
                    if s.is_empty() || !s.to_ascii_lowercase().ends_with(".dds") {
                        continue;
                    }
                    let path = ensure_textures_prefix(&s);
                    let target = if is_female { &mut female } else { &mut male };
                    match (section, cur_indx) {
                        (1, 0) => target.head_tex = Some(path),
                        (2, 0) => target.upper_body_tex = Some(path),
                        (2, 1) | (2, 2) => {
                            if target.hand_tex.is_none() {
                                target.hand_tex = Some(path);
                            }
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }
        out.insert(
            form_id,
            RaceRecord {
                form_id,
                edid,
                male,
                female,
            },
        );
        Ok(())
    })
}

fn parse_armors_buf(buf: &[u8], out: &mut HashMap<u32, ArmorRecord>) -> Result<()> {
    walk_records(buf, |sig, flags, form_id, raw| {
        if (&sig != b"ARMO" && &sig != b"ARMA") || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let mut edid = String::new();
        let mut biped_flags = 0u32;
        let mut male_model = None;
        let mut female_model = None;
        let mut male_alt_textures = Vec::new();
        let mut female_alt_textures = Vec::new();

        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"EDID" => edid = read_cstr(sub_data),
                b"BMDT" if sub_data.len() >= 4 => biped_flags = u32_le(&sub_data[0..4]),
                b"MODL" if male_model.is_none() => {
                    let s = read_cstr(sub_data);
                    if !s.is_empty() {
                        male_model = Some(ensure_meshes_prefix(&s));
                    }
                }
                b"MOD3" if female_model.is_none() => {
                    let s = read_cstr(sub_data);
                    if !s.is_empty() {
                        female_model = Some(ensure_meshes_prefix(&s));
                    }
                }
                b"MODS" => parse_mods_subrecord(sub_data, &mut male_alt_textures),
                b"MO3S" => parse_mods_subrecord(sub_data, &mut female_alt_textures),
                _ => {}
            }
        }
        out.insert(
            form_id,
            ArmorRecord {
                form_id,
                edid,
                biped_flags,
                male_model,
                female_model,
                male_alt_textures,
                female_alt_textures,
            },
        );
        Ok(())
    })
}

fn parse_hairs_buf(buf: &[u8], out: &mut HashMap<u32, HairRecord>) -> Result<()> {
    walk_records(buf, |sig, flags, form_id, raw| {
        if &sig != b"HAIR" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let mut edid = String::new();
        let mut model = None;
        let mut texture = None;
        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"EDID" => edid = read_cstr(sub_data),
                b"MODL" if model.is_none() => {
                    let s = read_cstr(sub_data);
                    if !s.is_empty() {
                        model = Some(ensure_meshes_prefix(&s));
                    }
                }
                b"ICON" if texture.is_none() => {
                    let s = read_cstr(sub_data);
                    if !s.is_empty() {
                        texture = Some(ensure_textures_prefix(&s));
                    }
                }
                _ => {}
            }
        }
        out.insert(
            form_id,
            HairRecord {
                form_id,
                edid,
                model,
                texture,
            },
        );
        Ok(())
    })
}

fn parse_head_parts_buf(buf: &[u8], out: &mut HashMap<u32, HeadPartRecord>) -> Result<()> {
    walk_records(buf, |sig, flags, form_id, raw| {
        if &sig != b"HDPT" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let mut edid = String::new();
        let mut model = None;
        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"EDID" => edid = read_cstr(sub_data),
                b"MODL" if model.is_none() => {
                    let s = read_cstr(sub_data);
                    if !s.is_empty() {
                        model = Some(ensure_meshes_prefix(&s));
                    }
                }
                _ => {}
            }
        }
        out.insert(
            form_id,
            HeadPartRecord {
                form_id,
                edid,
                model,
            },
        );
        Ok(())
    })
}

fn parse_eyes_buf(buf: &[u8], out: &mut HashMap<u32, EyesRecord>) -> Result<()> {
    walk_records(buf, |sig, flags, form_id, raw| {
        if &sig != b"EYES" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let mut edid = String::new();
        let mut texture = None;
        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"EDID" => edid = read_cstr(sub_data),
                b"ICON" if texture.is_none() => {
                    let s = read_cstr(sub_data);
                    if !s.is_empty() {
                        texture = Some(ensure_textures_prefix(&s));
                    }
                }
                _ => {}
            }
        }
        out.insert(
            form_id,
            EyesRecord {
                form_id,
                edid,
                texture,
            },
        );
        Ok(())
    })
}

fn parse_leveled_items_buf(buf: &[u8], out: &mut HashMap<u32, LeveledItemRecord>) -> Result<()> {
    walk_records(buf, |sig, flags, form_id, raw| {
        if &sig != b"LVLI" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let mut entries = Vec::new();
        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            if &sub_sig == b"LVLO" && sub_data.len() >= 8 {
                let item_id = u32_le(&sub_data[4..8]);
                if item_id != 0 {
                    entries.push(item_id);
                }
            }
        }
        out.insert(form_id, LeveledItemRecord { form_id, entries });
        Ok(())
    })
}

fn walk_records<F>(buf: &[u8], mut f: F) -> Result<()>
where
    F: FnMut([u8; 4], u32, u32, &[u8]) -> Result<()>,
{
    fn inner<F>(buf: &[u8], f: &mut F) -> Result<()>
    where
        F: FnMut([u8; 4], u32, u32, &[u8]) -> Result<()>,
    {
        let mut pos = 0usize;
        while pos + 24 <= buf.len() {
            let sig: [u8; 4] = buf[pos..pos + 4].try_into().unwrap();
            let size = u32_le(&buf[pos + 4..pos + 8]) as usize;
            if &sig == b"GRUP" {
                if size < 24 || pos + size > buf.len() {
                    break;
                }
                inner(&buf[pos + 24..pos + size], f)?;
                pos += size;
                continue;
            }
            let flags = u32_le(&buf[pos + 8..pos + 12]);
            let form_id = u32_le(&buf[pos + 12..pos + 16]);
            if pos + 24 + size > buf.len() {
                break;
            }
            f(sig, flags, form_id, &buf[pos + 24..pos + 24 + size])?;
            pos += 24 + size;
        }
        Ok(())
    }
    inner(buf, &mut f)
}

fn scan_span_for_ref_ids(
    file: &mut File,
    span: ByteSpan,
    owner: DoorOwner,
    remaining: &mut std::collections::HashSet<u32>,
    found: &mut HashMap<u32, DoorOwner>,
) {
    let Ok(buf) = read_span(file, span.offset, span.len) else {
        return;
    };
    fn scan_buf(
        buf: &[u8],
        owner: DoorOwner,
        remaining: &mut std::collections::HashSet<u32>,
        found: &mut HashMap<u32, DoorOwner>,
    ) {
        let mut pos = 0usize;
        while pos + 24 <= buf.len() && !remaining.is_empty() {
            let sig: [u8; 4] = buf[pos..pos + 4].try_into().unwrap();
            let size = u32_le(&buf[pos + 4..pos + 8]) as usize;
            if &sig == b"GRUP" {
                if size < 24 || pos + size > buf.len() {
                    break;
                }
                scan_buf(&buf[pos + 24..pos + size], owner, remaining, found);
                pos += size;
                continue;
            }
            let form_id = u32_le(&buf[pos + 12..pos + 16]);
            if &sig == b"REFR" && remaining.remove(&form_id) {
                found.insert(form_id, owner);
            }
            if pos + 24 + size > buf.len() {
                break;
            }
            pos += 24 + size;
        }
    }
    scan_buf(&buf, owner, remaining, found);
}

fn parse_mods_subrecord(data: &[u8], out: &mut Vec<AltTexture>) {
    if data.len() < 4 {
        return;
    }
    let count = u32_le(&data[0..4]) as usize;
    let mut cur = 4usize;
    for _ in 0..count {
        if cur + 4 > data.len() {
            break;
        }
        let name_len = u32_le(&data[cur..cur + 4]) as usize;
        cur += 4;
        if cur + name_len + 8 > data.len() {
            break;
        }
        let node_name = String::from_utf8_lossy(&data[cur..cur + name_len])
            .trim_end_matches('\0')
            .to_string();
        cur += name_len;
        let txst_id = u32_le(&data[cur..cur + 4]);
        let index_3d = i32_le(&data[cur + 4..cur + 8]);
        cur += 8;
        out.push(AltTexture {
            node_name,
            txst_id,
            index_3d,
        });
    }
}

fn parse_txst_buf(buf: &[u8], out: &mut HashMap<u32, TextureSet>) -> Result<()> {
    let mut pos = 0usize;
    while pos + 24 <= buf.len() {
        let sig: [u8; 4] = buf[pos..pos + 4].try_into().unwrap();
        let size = u32_le(&buf[pos + 4..pos + 8]) as usize;
        if &sig == b"GRUP" {
            if size < 24 || pos + size > buf.len() {
                break;
            }
            parse_txst_buf(&buf[pos + 24..pos + size], out)?;
            pos += size;
            continue;
        }
        let flags = u32_le(&buf[pos + 8..pos + 12]);
        let form_id = u32_le(&buf[pos + 12..pos + 16]);
        if pos + 24 + size > buf.len() {
            break;
        }
        if &sig == b"TXST" && (flags & REC_FLAG_DELETED) == 0 {
            let body = maybe_decompress(flags, &buf[pos + 24..pos + 24 + size])?;
            let mut edid = String::new();
            let mut diffuse = None;
            for (sub_sig, sub_data) in SubrecordIter::new(&body) {
                match &sub_sig {
                    b"EDID" => edid = read_cstr(sub_data),
                    b"TX00" => {
                        let s = read_cstr(sub_data);
                        if !s.is_empty() {
                            diffuse = Some(s);
                        }
                    }
                    _ => {}
                }
            }
            out.insert(
                form_id,
                TextureSet {
                    form_id,
                    edid,
                    diffuse,
                },
            );
        }
        pos += 24 + size;
    }
    Ok(())
}

fn parse_ltex_buf(buf: &[u8], out: &mut HashMap<u32, LandTexture>) -> Result<()> {
    let mut pos = 0usize;
    while pos + 24 <= buf.len() {
        let sig: [u8; 4] = buf[pos..pos + 4].try_into().unwrap();
        let size = u32_le(&buf[pos + 4..pos + 8]) as usize;
        if &sig == b"GRUP" {
            if size < 24 || pos + size > buf.len() {
                break;
            }
            parse_ltex_buf(&buf[pos + 24..pos + size], out)?;
            pos += size;
            continue;
        }
        let flags = u32_le(&buf[pos + 8..pos + 12]);
        let form_id = u32_le(&buf[pos + 12..pos + 16]);
        if pos + 24 + size > buf.len() {
            break;
        }
        if &sig == b"LTEX" && (flags & REC_FLAG_DELETED) == 0 {
            let body = maybe_decompress(flags, &buf[pos + 24..pos + 24 + size])?;
            let mut edid = String::new();
            let mut txst_id = None;
            let mut icon_fallback = None;
            for (sub_sig, sub_data) in SubrecordIter::new(&body) {
                match &sub_sig {
                    b"EDID" => edid = read_cstr(sub_data),
                    b"TNAM" if sub_data.len() >= 4 => {
                        let id = u32_le(&sub_data[0..4]);
                        if id != 0 {
                            txst_id = Some(id);
                        }
                    }
                    b"ICON" => {
                        let s = read_cstr(sub_data);
                        if !s.is_empty() {
                            icon_fallback = Some(s);
                        }
                    }
                    _ => {}
                }
            }
            out.insert(
                form_id,
                LandTexture {
                    form_id,
                    edid,
                    txst_id,
                    icon_fallback,
                },
            );
        }
        pos += 24 + size;
    }
    Ok(())
}

fn parse_cell_children_buf(
    buf: &[u8],
    out: &mut CellContents,
    xy_bounds: Option<(f32, f32, f32, f32)>,
) -> Result<()> {
    let mut pos = 0usize;
    while pos + 24 <= buf.len() {
        let sig: [u8; 4] = buf[pos..pos + 4].try_into().unwrap();
        let size = u32_le(&buf[pos + 4..pos + 8]) as usize;
        if &sig == b"GRUP" {
            if size < 24 || pos + size > buf.len() {
                break;
            }
            parse_cell_children_buf(&buf[pos + 24..pos + size], out, xy_bounds)?;
            pos += size;
            continue;
        }
        let flags = u32_le(&buf[pos + 8..pos + 12]);
        let form_id = u32_le(&buf[pos + 12..pos + 16]);
        if pos + 24 + size > buf.len() {
            break;
        }
        if (flags & (REC_FLAG_DELETED | REC_FLAG_INITIALLY_DISABLED)) == 0 {
            match &sig {
                b"REFR" => {
                    let body = maybe_decompress(flags, &buf[pos + 24..pos + 24 + size])?;
                    if let Some(refr) = parse_refr(form_id, &body) {
                        let in_bounds = match xy_bounds {
                            Some((min_x, max_x, min_y, max_y)) => {
                                refr.pos[0] >= min_x
                                    && refr.pos[0] <= max_x
                                    && refr.pos[1] >= min_y
                                    && refr.pos[1] <= max_y
                            }
                            None => true,
                        };
                        if in_bounds {
                            out.refrs.push(refr);
                        }
                    }
                }
                b"ACHR" | b"ACRE" => {
                    let body = maybe_decompress(flags, &buf[pos + 24..pos + 24 + size])?;
                    if let Some(actor) = parse_actor_ref(form_id, &sig == b"ACRE", &body) {
                        let in_bounds = match xy_bounds {
                            Some((min_x, max_x, min_y, max_y)) => {
                                actor.pos[0] >= min_x
                                    && actor.pos[0] <= max_x
                                    && actor.pos[1] >= min_y
                                    && actor.pos[1] <= max_y
                            }
                            None => true,
                        };
                        if in_bounds {
                            out.actors.push(actor);
                        }
                    }
                }
                b"LAND" if xy_bounds.is_none() => {
                    let body = maybe_decompress(flags, &buf[pos + 24..pos + 24 + size])?;
                    out.land = Some(parse_land(form_id, &body));
                }
                _ => {}
            }
        }
        pos += 24 + size;
    }
    Ok(())
}

fn parse_refr(form_id: u32, body: &[u8]) -> Option<PlacedRef> {
    let mut edid = String::new();
    let mut base_id = None;
    let mut pos_rot = None;
    let mut scale = 1.0f32;
    let mut is_map_marker = false;
    let mut xtel = None;

    for (sig, data) in SubrecordIter::new(body) {
        match &sig {
            b"EDID" => edid = read_cstr(data),
            b"NAME" if data.len() >= 4 => base_id = Some(u32_le(&data[0..4])),
            b"DATA" if data.len() >= 24 => {
                pos_rot = Some((
                    [
                        f32_le(&data[0..4]),
                        f32_le(&data[4..8]),
                        f32_le(&data[8..12]),
                    ],
                    [
                        f32_le(&data[12..16]),
                        f32_le(&data[16..20]),
                        f32_le(&data[20..24]),
                    ],
                ));
            }
            b"XSCL" if data.len() >= 4 => {
                let s = f32_le(&data[0..4]);
                if s.is_finite() && s > 1e-4 {
                    scale = s;
                }
            }
            b"XMRK" => is_map_marker = true,
            b"XTEL" if data.len() >= 28 => {
                let dest_door_ref_id = u32_le(&data[0..4]);
                let dest_pos = [
                    f32_le(&data[4..8]),
                    f32_le(&data[8..12]),
                    f32_le(&data[12..16]),
                ];
                let dest_rot = [
                    f32_le(&data[16..20]),
                    f32_le(&data[20..24]),
                    f32_le(&data[24..28]),
                ];
                let flags = if data.len() >= 32 {
                    u32_le(&data[28..32])
                } else {
                    0
                };
                if dest_door_ref_id != 0
                    && dest_pos.iter().all(|v| v.is_finite())
                    && dest_rot.iter().all(|v| v.is_finite())
                {
                    xtel = Some(DoorTeleport {
                        dest_door_ref_id,
                        dest_pos,
                        dest_rot,
                        flags,
                    });
                }
            }
            _ => {}
        }
    }

    let base_id = base_id?;
    let (pos, rot) = pos_rot?;
    Some(PlacedRef {
        form_id,
        edid,
        base_id,
        pos,
        rot,
        scale,
        is_map_marker,
        xtel,
    })
}

fn parse_actor_ref(form_id: u32, is_creature: bool, body: &[u8]) -> Option<PlacedActor> {
    let mut edid = String::new();
    let mut base_id = None;
    let mut pos_rot = None;
    let mut scale = 1.0f32;

    for (sig, data) in SubrecordIter::new(body) {
        match &sig {
            b"EDID" => edid = read_cstr(data),
            b"NAME" if data.len() >= 4 => base_id = Some(u32_le(&data[0..4])),
            b"DATA" if data.len() >= 24 => {
                pos_rot = Some((
                    [
                        f32_le(&data[0..4]),
                        f32_le(&data[4..8]),
                        f32_le(&data[8..12]),
                    ],
                    [
                        f32_le(&data[12..16]),
                        f32_le(&data[16..20]),
                        f32_le(&data[20..24]),
                    ],
                ));
            }
            b"XSCL" if data.len() >= 4 => {
                let s = f32_le(&data[0..4]);
                if s.is_finite() && s > 0.05 && s < 20.0 {
                    scale = s;
                }
            }
            _ => {}
        }
    }

    let base_id = base_id?;
    let (pos, rot) = pos_rot?;
    Some(PlacedActor {
        form_id,
        is_creature,
        edid,
        base_id,
        pos,
        rot,
        scale,
    })
}

fn parse_land(form_id: u32, body: &[u8]) -> LandData {
    let mut heights = None;
    let mut normals = None;
    let mut colors = None;
    let mut base_textures = Vec::new();
    let mut alpha_textures: Vec<LandLayer> = Vec::new();

    for (sig, data) in SubrecordIter::new(body) {
        match &sig {
            b"VHGT" if data.len() >= 4 + 33 * 33 => {
                let base_offset = f32_le(&data[0..4]);
                let deltas = &data[4..4 + 33 * 33];
                let mut h = vec![0.0f32; 33 * 33];
                let mut row_acc = base_offset;
                for y in 0..33 {
                    row_acc += (deltas[y * 33] as i8) as f32;
                    h[y * 33] = row_acc * 8.0;
                    let mut col_acc = row_acc;
                    for x in 1..33 {
                        col_acc += (deltas[y * 33 + x] as i8) as f32;
                        h[y * 33 + x] = col_acc * 8.0;
                    }
                }
                heights = Some(h);
            }
            b"VNML" if data.len() >= 33 * 33 * 3 => {
                let mut n = Vec::with_capacity(33 * 33);
                for chunk in data[..33 * 33 * 3].chunks_exact(3) {
                    let nx = (chunk[0] as i8) as f32;
                    let ny = (chunk[1] as i8) as f32;
                    let nz = (chunk[2] as i8) as f32;
                    let len = (nx * nx + ny * ny + nz * nz).sqrt();
                    if len > 1e-4 {
                        n.push([nx / len, ny / len, nz / len]);
                    } else {
                        n.push([0.0, 0.0, 1.0]);
                    }
                }
                normals = Some(n);
            }
            b"VCLR" if data.len() >= 33 * 33 * 3 => {
                let mut c = Vec::with_capacity(33 * 33);
                for chunk in data[..33 * 33 * 3].chunks_exact(3) {
                    c.push([chunk[0], chunk[1], chunk[2]]);
                }
                colors = Some(c);
            }
            b"BTXT" if data.len() >= 8 => {
                base_textures.push(LandLayer {
                    ltex_id: u32_le(&data[0..4]),
                    quadrant: data[4],
                    layer: i16::from_le_bytes([data[6], data[7]]),
                    weights: Vec::new(),
                });
            }
            b"ATXT" if data.len() >= 8 => {
                alpha_textures.push(LandLayer {
                    ltex_id: u32_le(&data[0..4]),
                    quadrant: data[4],
                    layer: i16::from_le_bytes([data[6], data[7]]),
                    weights: Vec::new(),
                });
            }
            b"VTXT" => {
                if let Some(last) = alpha_textures.last_mut() {
                    for chunk in data.chunks_exact(8) {
                        let pos = u16::from_le_bytes([chunk[0], chunk[1]]);
                        let opacity = f32_le(&chunk[4..8]);
                        if pos < 17 * 17 && opacity.is_finite() {
                            last.weights.push((pos, opacity.clamp(0.0, 1.0)));
                        }
                    }
                }
            }
            _ => {}
        }
    }

    LandData {
        form_id,
        heights,
        normals,
        colors,
        base_textures,
        alpha_textures,
    }
}

fn maybe_decompress<'a>(flags: u32, raw: &'a [u8]) -> Result<std::borrow::Cow<'a, [u8]>> {
    if (flags & REC_FLAG_COMPRESSED) == 0 {
        return Ok(std::borrow::Cow::Borrowed(raw));
    }
    if raw.len() < 4 {
        return Err(FormatError::InvalidData(
            "compressed ESM record shorter than 4 bytes".into(),
        ));
    }
    let uncomp_len = u32_le(&raw[0..4]) as usize;
    let mut dec = ZlibDecoder::new(&raw[4..]);
    let mut out = Vec::with_capacity(uncomp_len.min(32 * 1024 * 1024));
    dec.read_to_end(&mut out)?;
    Ok(std::borrow::Cow::Owned(out))
}

struct SubrecordIter<'a> {
    buf: &'a [u8],
    pos: usize,
    pending_xxxx_len: Option<usize>,
}

impl<'a> SubrecordIter<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self {
            buf,
            pos: 0,
            pending_xxxx_len: None,
        }
    }
}

impl<'a> Iterator for SubrecordIter<'a> {
    type Item = ([u8; 4], &'a [u8]);

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if self.pos + 6 > self.buf.len() {
                return None;
            }
            let sig: [u8; 4] = self.buf[self.pos..self.pos + 4].try_into().unwrap();
            let raw_len = u16::from_le_bytes([self.buf[self.pos + 4], self.buf[self.pos + 5]]) as usize;
            self.pos += 6;
            let len = self.pending_xxxx_len.take().unwrap_or(raw_len);
            if self.pos + len > self.buf.len() {
                return None;
            }
            let payload = &self.buf[self.pos..self.pos + len];
            self.pos += len;
            if &sig == b"XXXX" && payload.len() >= 4 {
                self.pending_xxxx_len = Some(u32_le(&payload[0..4]) as usize);
                continue;
            }
            return Some((sig, payload));
        }
    }
}

fn read_cstr(data: &[u8]) -> String {
    let end = data.iter().position(|&b| b == 0).unwrap_or(data.len());
    String::from_utf8_lossy(&data[..end]).into_owned()
}

#[inline]
fn u32_le(b: &[u8]) -> u32 {
    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

#[inline]
fn i32_le(b: &[u8]) -> i32 {
    i32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

#[inline]
fn f32_le(b: &[u8]) -> f32 {
    f32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::ZlibEncoder;
    use flate2::Compression;
    use std::io::Write;

    fn sub(sig: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(sig);
        out.extend_from_slice(&(data.len() as u16).to_le_bytes());
        out.extend_from_slice(data);
        out
    }

    fn rec(sig: &[u8; 4], flags: u32, form_id: u32, body: &[u8]) -> Vec<u8> {
        let payload = if (flags & REC_FLAG_COMPRESSED) != 0 {
            let mut p = Vec::new();
            p.extend_from_slice(&(body.len() as u32).to_le_bytes());
            let mut enc = ZlibEncoder::new(Vec::new(), Compression::fast());
            enc.write_all(body).unwrap();
            p.extend_from_slice(&enc.finish().unwrap());
            p
        } else {
            body.to_vec()
        };
        let mut out = Vec::new();
        out.extend_from_slice(sig);
        out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        out.extend_from_slice(&flags.to_le_bytes());
        out.extend_from_slice(&form_id.to_le_bytes());
        out.extend_from_slice(&0u64.to_le_bytes());
        out.extend_from_slice(&payload);
        out
    }

    fn grup(label: &[u8; 4], gtype: u32, children: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(b"GRUP");
        out.extend_from_slice(&((24 + children.len()) as u32).to_le_bytes());
        out.extend_from_slice(label);
        out.extend_from_slice(&gtype.to_le_bytes());
        out.extend_from_slice(&0u64.to_le_bytes());
        out.extend_from_slice(children);
        out
    }

    #[test]
    fn esm_roundtrip_base_land_and_persistent_refr() {
        let mut esm_bytes = Vec::new();
        // TES4 header
        esm_bytes.extend_from_slice(&rec(b"TES4", 0, 0, &[]));
        // TXST
        let txst_body = [sub(b"EDID", b"DirtTXST\0"), sub(b"TX00", b"landscape\\dirt.dds\0")].concat();
        esm_bytes.extend_from_slice(&grup(b"TXST", 0, &rec(b"TXST", 0, 0x100, &txst_body)));
        // LTEX
        let ltex_body = [sub(b"EDID", b"DirtLTEX\0"), sub(b"TNAM", &0x100u32.to_le_bytes())].concat();
        esm_bytes.extend_from_slice(&grup(b"LTEX", 0, &rec(b"LTEX", 0, 0x200, &ltex_body)));
        // STAT
        let stat_body = [sub(b"EDID", b"HouseStat\0"), sub(b"MODL", b"architecture\\house.nif\0")].concat();
        esm_bytes.extend_from_slice(&grup(b"STAT", 0, &rec(b"STAT", 0, 0x300, &stat_body)));

        // WRLD with persistent REFR + exterior cell (-1, 0) containing compressed LAND + REFR
        let mut refr_data = Vec::new();
        for f in [-2000.0f32, 1000.0, 50.0, 0.0, 0.0, 1.5] {
            refr_data.extend_from_slice(&f.to_le_bytes());
        }
        let persist_refr_body = [sub(b"NAME", &0x300u32.to_le_bytes()), sub(b"DATA", &refr_data)].concat();
        let persist_cell = rec(b"CELL", 0, 0x401, &sub(b"DATA", &[0u8]));
        let persist_children = grup(&0x401u32.to_le_bytes(), 6, &grup(&0x401u32.to_le_bytes(), 8, &rec(b"REFR", 0, 0x501, &persist_refr_body)));

        // Compressed LAND with flat base height 10.0 -> world Z = 80.0
        let mut vhgt = Vec::new();
        vhgt.extend_from_slice(&10.0f32.to_le_bytes());
        vhgt.extend_from_slice(&[0u8; 33 * 33 + 3]);
        let mut btxt = Vec::new();
        btxt.extend_from_slice(&0x200u32.to_le_bytes());
        btxt.extend_from_slice(&[0u8, 0, 0, 0]);
        let land_body = [sub(b"VHGT", &vhgt), sub(b"BTXT", &btxt)].concat();
        let land_rec = rec(b"LAND", REC_FLAG_COMPRESSED, 0x601, &land_body);

        let mut ext_cell_body = sub(b"EDID", b"TestTown\0");
        ext_cell_body.extend_from_slice(&sub(b"DATA", &[0u8]));
        ext_cell_body.extend_from_slice(&sub(b"XCLC", &[(-1i32).to_le_bytes(), 0i32.to_le_bytes()].concat()));
        let ext_cell = rec(b"CELL", 0, 0x402, &ext_cell_body);
        let ext_children = grup(&0x402u32.to_le_bytes(), 6, &grup(&0x402u32.to_le_bytes(), 9, &land_rec));
        let subblock = grup(&0u32.to_le_bytes(), 5, &[ext_cell, ext_children].concat());
        let block = grup(&0u32.to_le_bytes(), 4, &subblock);

        let wrld_rec = rec(b"WRLD", 0, 0x400, &sub(b"EDID", b"TestWorld\0"));
        let wrld_children = grup(&0x400u32.to_le_bytes(), 1, &[persist_cell, persist_children, block].concat());
        esm_bytes.extend_from_slice(&grup(b"WRLD", 0, &[wrld_rec, wrld_children].concat()));

        let tmp = std::env::temp_dir().join(format!("openbryo_esm_test_{}.tmp", std::process::id()));
        std::fs::write(&tmp, &esm_bytes).unwrap();

        let esm = EsmIndex::open(&tmp).unwrap();
        assert_eq!(
            esm.resolve_ltex_diffuse(0x200).as_deref(),
            Some("textures\\landscape\\dirt.dds")
        );
        assert_eq!(
            esm.base_objects.get(&0x300).unwrap().model.as_deref(),
            Some("meshes\\architecture\\house.nif")
        );
        let (world, cell) = esm.find_exterior_cell_by_edid("TestWorld", "TestTown").unwrap();
        assert_eq!(cell.grid, Some((-1, 0)));

        let contents = esm.load_cell_contents(cell.child_grup.unwrap()).unwrap();
        let land = contents.land.unwrap();
        assert_eq!(land.heights.as_ref().unwrap()[0], 80.0);
        assert_eq!(land.base_textures[0].ltex_id, 0x200);

        let persist = esm
            .load_persistent_refrs_in_bounds(world, -4096.0, 0.0, 0.0, 4096.0)
            .unwrap();
        assert_eq!(persist.len(), 1);
        assert_eq!(persist[0].base_id, 0x300);

        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn esm_parses_xtel_ligh_water_and_actors() {
        let mut esm_bytes = Vec::new();
        esm_bytes.extend_from_slice(&rec(b"TES4", 0, 0, &[]));

        // SOUN
        let soun_body = [sub(b"EDID", b"DoorOpenSfx\0"), sub(b"FNAM", b"fx\\drs\\open.wav\0")].concat();
        esm_bytes.extend_from_slice(&grup(b"SOUN", 0, &rec(b"SOUN", 0, 0x10, &soun_body)));

        // DOOR with FULL and SNAM
        let door_body = [
            sub(b"EDID", b"FrontDoor\0"),
            sub(b"FULL", b"Wooden Door\0"),
            sub(b"MODL", b"architecture\\door.nif\0"),
            sub(b"SNAM", &0x10u32.to_le_bytes()),
        ]
        .concat();
        esm_bytes.extend_from_slice(&grup(b"DOOR", 0, &rec(b"DOOR", 0, 0x20, &door_body)));

        // LIGH with DATA + FNAM
        let mut ldata = Vec::new();
        ldata.extend_from_slice(&(-1i32).to_le_bytes()); // time
        ldata.extend_from_slice(&350u32.to_le_bytes()); // radius
        ldata.extend_from_slice(&[255u8, 200, 120, 0]); // rgba
        ldata.extend_from_slice(&0x0008u32.to_le_bytes()); // flicker flag
        ldata.extend_from_slice(&1.5f32.to_le_bytes()); // falloff
        ldata.extend_from_slice(&90.0f32.to_le_bytes()); // fov
        let ligh_body = [
            sub(b"EDID", b"WarmLamp\0"),
            sub(b"DATA", &ldata),
            sub(b"FNAM", &1.75f32.to_le_bytes()),
        ]
        .concat();
        esm_bytes.extend_from_slice(&grup(b"LIGH", 0, &rec(b"LIGH", 0, 0x30, &ligh_body)));

        // RACE
        let race_body = [
            sub(b"EDID", b"HumanRace\0"),
            sub(b"NAM0", &[]),
            sub(b"MNAM", &[]),
            sub(b"INDX", &0u32.to_le_bytes()),
            sub(b"MODL", b"characters\\head\\head.nif\0"),
            sub(b"ICON", b"characters\\male\\head.dds\0"),
            sub(b"NAM1", &[]),
            sub(b"MNAM", &[]),
            sub(b"INDX", &0u32.to_le_bytes()),
            sub(b"MODL", b"characters\\_male\\upper.nif\0"),
        ]
        .concat();
        esm_bytes.extend_from_slice(&grup(b"RACE", 0, &rec(b"RACE", 0, 0x40, &race_body)));

        // ARMO
        let armo_body = [
            sub(b"EDID", b"Jacket\0"),
            sub(b"BMDT", &[0x04, 0, 0, 0, 0, 0, 0, 0]),
            sub(b"MODL", b"armor\\jacket_m.nif\0"),
            sub(b"MOD3", b"armor\\jacket_f.nif\0"),
        ]
        .concat();
        esm_bytes.extend_from_slice(&grup(b"ARMO", 0, &rec(b"ARMO", 0, 0x50, &armo_body)));

        // NPC_
        let mut cnto = Vec::new();
        cnto.extend_from_slice(&0x50u32.to_le_bytes());
        cnto.extend_from_slice(&1i32.to_le_bytes());
        let npc_body = [
            sub(b"EDID", b"DocNpc\0"),
            sub(b"FULL", b"Doc Test\0"),
            sub(b"ACBS", &0u32.to_le_bytes()),
            sub(b"RNAM", &0x40u32.to_le_bytes()),
            sub(b"CNTO", &cnto),
        ]
        .concat();
        esm_bytes.extend_from_slice(&grup(b"NPC_", 0, &rec(b"NPC_", 0, 0x60, &npc_body)));

        // CREA
        let crea_body = [
            sub(b"EDID", b"BotCrea\0"),
            sub(b"FULL", b"Victor Bot\0"),
            sub(b"MODL", b"creatures\\bot\\skeleton.nif\0"),
            sub(b"NIFZ", b"bot.nif\0screen.nif\0"),
        ]
        .concat();
        esm_bytes.extend_from_slice(&grup(b"CREA", 0, &rec(b"CREA", 0, 0x70, &crea_body)));

        // Interior CELL with water flag (0x03), XCLW=128.0, XTEL door (0x801 -> 0x901), ACHR, ACRE
        let mut xtel = Vec::new();
        xtel.extend_from_slice(&0x901u32.to_le_bytes());
        for f in [100.0f32, 200.0, 300.0, 0.0, 0.0, 1.57] {
            xtel.extend_from_slice(&f.to_le_bytes());
        }
        xtel.extend_from_slice(&0u32.to_le_bytes());
        let pos_bytes = |x: f32, y: f32, z: f32| -> Vec<u8> {
            [x, y, z, 0.0, 0.0, 0.0]
                .iter()
                .flat_map(|v| v.to_le_bytes())
                .collect()
        };
        let door_refr = rec(
            b"REFR",
            0,
            0x801,
            &[
                sub(b"NAME", &0x20u32.to_le_bytes()),
                sub(b"DATA", &pos_bytes(10.0, 20.0, 30.0)),
                sub(b"XTEL", &xtel),
            ]
            .concat(),
        );
        let achr_rec = rec(
            b"ACHR",
            0,
            0x802,
            &[
                sub(b"NAME", &0x60u32.to_le_bytes()),
                sub(b"DATA", &pos_bytes(50.0, 60.0, 0.0)),
            ]
            .concat(),
        );
        let acre_rec = rec(
            b"ACRE",
            0,
            0x803,
            &[
                sub(b"NAME", &0x70u32.to_le_bytes()),
                sub(b"DATA", &pos_bytes(80.0, 90.0, 0.0)),
            ]
            .concat(),
        );

        let int_cell_body = [
            sub(b"EDID", b"TestHouse\0"),
            sub(b"FULL", b"Test House\0"),
            sub(b"DATA", &[0x03u8]),
            sub(b"XCLW", &128.0f32.to_le_bytes()),
        ]
        .concat();
        let int_cell = rec(b"CELL", 0, 0x800, &int_cell_body);
        let int_children = grup(
            &0x800u32.to_le_bytes(),
            6,
            &grup(&0x800u32.to_le_bytes(), 8, &[door_refr, achr_rec, acre_rec].concat()),
        );
        esm_bytes.extend_from_slice(&grup(b"CELL", 0, &[int_cell, int_children].concat()));

        // WRLD with persistent destination door 0x901
        let ext_door_refr = rec(
            b"REFR",
            0,
            0x901,
            &[
                sub(b"NAME", &0x20u32.to_le_bytes()),
                sub(b"DATA", &pos_bytes(100.0, 200.0, 300.0)),
            ]
            .concat(),
        );
        let persist_cell = rec(b"CELL", 0, 0x902, &sub(b"DATA", &[0u8]));
        let persist_children = grup(
            &0x902u32.to_le_bytes(),
            6,
            &grup(&0x902u32.to_le_bytes(), 8, &ext_door_refr),
        );
        let wrld_rec = rec(
            b"WRLD",
            0,
            0x900,
            &[sub(b"EDID", b"Mojave\0"), sub(b"FULL", b"Mojave Wasteland\0")].concat(),
        );
        let wrld_children = grup(&0x900u32.to_le_bytes(), 1, &[persist_cell, persist_children].concat());
        esm_bytes.extend_from_slice(&grup(b"WRLD", 0, &[wrld_rec, wrld_children].concat()));

        let tmp = std::env::temp_dir().join(format!("openbryo_esm_m2_test_{}.tmp", std::process::id()));
        std::fs::write(&tmp, &esm_bytes).unwrap();
        let esm = EsmIndex::open(&tmp).unwrap();

        assert_eq!(esm.sounds.get(&0x10).unwrap().filename, "sound\\fx\\drs\\open.wav");
        assert_eq!(esm.base_objects.get(&0x20).unwrap().full_name, "Wooden Door");
        assert_eq!(esm.base_objects.get(&0x20).unwrap().open_sound_id, Some(0x10));

        let light = esm.lights.get(&0x30).unwrap();
        assert_eq!(light.radius, 350.0);
        assert!(light.is_flicker());
        assert!((light.fade - 1.75).abs() < 1e-4);

        assert_eq!(esm.races.get(&0x40).unwrap().male.head_model.as_deref(), Some("meshes\\characters\\head\\head.nif"));
        assert_eq!(esm.armors.get(&0x50).unwrap().biped_flags, 0x04);
        assert_eq!(esm.npcs.get(&0x60).unwrap().full_name, "Doc Test");
        assert_eq!(esm.creatures.get(&0x70).unwrap().model_parts, vec!["bot.nif", "screen.nif"]);

        let house = esm.find_interior_cell("TestHouse").unwrap();
        assert_eq!(house.full_name, "Test House");
        assert_eq!(house.water_height, Some(128.0));

        let contents = esm.load_cell_contents(house.child_grup.unwrap()).unwrap();
        assert_eq!(contents.refrs.len(), 1);
        let xtel_parsed = contents.refrs[0].xtel.unwrap();
        assert_eq!(xtel_parsed.dest_door_ref_id, 0x901);
        assert_eq!(xtel_parsed.dest_pos, [100.0, 200.0, 300.0]);
        assert_eq!(contents.actors.len(), 2);
        assert!(!contents.actors[0].is_creature);
        assert!(contents.actors[1].is_creature);

        let owners = esm.resolve_door_owners(&[0x901, 0x801]);
        assert_eq!(owners.get(&0x901), Some(&DoorOwner::World { world_idx: 0 }));
        assert_eq!(owners.get(&0x801), Some(&DoorOwner::Interior { cell_idx: 0 }));

        let _ = std::fs::remove_file(&tmp);
    }
}
