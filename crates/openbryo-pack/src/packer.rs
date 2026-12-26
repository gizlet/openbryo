//! End-to-end offline handheld asset baking pipeline (`openbryo pack`).

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::Instant;

use openbryo_formats::bsa::Vfs;
use openbryo_formats::dds::decode_dds;
use openbryo_formats::esm::{discover_plugins_txt, EsmIndex};
use openbryo_formats::kf::{parse_kf, KfClip};
use openbryo_formats::lip::parse_fnv_lip;
use openbryo_formats::lod::{load_lod_tile_from_vfs, LodTileKind, WorldLodCatalog};
use openbryo_formats::math::{Aabb, Vec3};
use openbryo_formats::nif::{
    is_solid_world_layer, parse_nif, parse_nif_with_skeleton, NifAlphaMode, NifLoadOptions,
};
use openbryo_formats::{normalize_vfs_path, FormatError, Result};
use openbryo_world::actors::ActorAnimKind;
use openbryo_world::scene::{
    build_local_nif_batches, load_scene_for_packing, CellTarget, NifCache, Scene, SceneBuildOutput,
};
use openbryo_world::{AlphaMode, MaterialKey, MaterialProps, MeshBatch, Vertex};

use crate::etc2::{encode_etc2_mipchain, EncodedEtc2Texture, Etc2Format};
use crate::manifest::{PackManifest, PackedCellEntry};
use crate::obanim::write_anim_pack;
use crate::obcell::write_scene_file_with_statics;
use crate::obfp::write_fp_nif_pack;
use crate::obidx::write_esm_index_file;
use crate::oblod::{write_lod_pack, LodPackWorldInput};
use crate::obmsh::{write_mesh_pack, PackedMesh};
use crate::obstm::{
    StaticCollisionTri, StaticMesh, StaticMeshInstance, StaticMeshWriter, WorldItemMeshRef,
};
use crate::obtex::{write_texture_pack_sharded, DEFAULT_TEX_SHARD_BYTES};
use crate::obvid::{is_ffmpeg_available, try_transcode_intro_video, ObvidReader};
use crate::obvox::{
    is_empty_vorbis, make_voice_pack_key, response_sound, LipPackWriter, VoiceFormat, VoicePack,
    VoicePackWriter,
};
use crate::optimize::{
    compute_rebatch_bucket, optimize_local_static_batch, optimize_scene, OptimizeConfig, RebatchKey,
};
use crate::runtime::write_actor_cell_index;
use crate::{PACK_DIR_NAME, PACK_SCHEMA_VERSION};

pub const DEFAULT_PACK_CELLS: &[&str] = &[
    "GSDocMitchellHouse",
    "GSProspectorSaloonInterior",
    "GSGeneralStore",
    "GSGasStation",
    "GSSchoolHouse",
    "GSShackVictorInt",
    "Goodsprings",
    "GoodspringsSource",
];

/// Southern Mojave Main Quest Highway interior cells (`--preset mojave-route`):
/// Goodsprings -> Primm -> Mojave Outpost -> Nipton -> Novac.
pub const MOJAVE_ROUTE_INTERIOR_CELLS: &[&str] = &[
    // Goodsprings (6 interiors)
    "GSDocMitchellHouse",
    "GSProspectorSaloonInterior",
    "GSGeneralStore",
    "GSGasStation",
    "GSSchoolHouse",
    "GSShackVictorInt",
    // Primm (3 interiors: ED-E in Nash Residence, Deputy Beagle in Bison Steve, Johnson Nash in Vikki & Vance)
    "PrimmNashResidence",
    "BisonSteve01",
    "VikkiAndVance",
    // Mojave Outpost (2 interiors: Cass in Barracks, Major Knight & Ranger Jackson in HQ)
    "MojaveOutpostBarracks01",
    "MojaveOutpostHQ01",
    // Nipton (1 interior: Town Hall)
    "NiptonTownHallInterior",
    // Novac (3 interiors: Dinky Gift Shop + stairs to Mouth, Motel Lobby, Craig Boone's Room)
    "NovacGiftShop",
    "NovacMotelLobby",
    "NovacBoonesRoom",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PackPreset {
    /// Default fast Chapter-1 Goodsprings region pack (~118 MiB standalone).
    Goodsprings,
    /// Southern Mojave Main Quest Highway: Goodsprings -> Primm -> Mojave Outpost -> Nipton -> Novac
    /// packed as individual 1×1 streaming exterior tiles (`tile_wastelandnv_<gx>_<gy>.obcell`) + 15 interiors.
    MojaveRoute,
    /// Full-worldspace generic exterior tile + interior enumerator (use `--dry-run` to inspect plan).
    MojaveAll,
    /// Multi-worldspace full enumerator: every playable non-test `WRLD` (populated exterior tiles)
    /// plus all interior cells (use `--dry-run` to inspect plan).
    AllWorlds,
}

impl PackPreset {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Goodsprings => "goodsprings",
            Self::MojaveRoute => "mojave-route",
            Self::MojaveAll => "mojave-all",
            Self::AllWorlds => "all-worlds",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "goodsprings" | "ch1" => Some(Self::Goodsprings),
            "mojave-route" | "mojave_route" | "route" => Some(Self::MojaveRoute),
            "mojave-all" | "mojave_all" | "all" => Some(Self::MojaveAll),
            "all-worlds" | "all_worlds" | "allworlds" => Some(Self::AllWorlds),
            _ => None,
        }
    }
}

/// Filtering options controlling exterior 1×1 tile selection in [`enumerate_preset_plan_with_options`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PackPlanOptions {
    /// When `Some(true)`, keep only exterior cells containing at least one `REFR`/`ACHR`/`ACRE`
    /// (skipping empty outer-border terrain already rendered by `world_lod.oblod`).
    /// When `Some(false)`, include all exterior cells in the worldspace/preset.
    /// When `None`, defaults to `true` for `PackPreset::MojaveAll` and `false` otherwise.
    pub populated_only: Option<bool>,
    /// Optional inclusive exterior cell grid bounds `(min_x, max_x, min_y, max_y)`.
    pub bounds: Option<(i32, i32, i32, i32)>,
}

/// Per-worldspace exterior 1×1 tile plan entry inside a multi-world [`PackPlan`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorldTilePlan {
    pub world_edid: String,
    pub exterior_tiles: Vec<(i32, i32)>,
    pub total_candidates: usize,
    pub populated_count: usize,
    pub skipped_empty: usize,
    pub skipped_out_of_bounds: usize,
    pub is_primary: bool,
}

/// Deterministic cell & 1×1 exterior tile plan computed from an `EsmIndex` and `PackPreset`.
#[derive(Clone, Debug, Default)]
pub struct PackPlan {
    pub preset: String,
    /// Ordered list of worldspace EDIDs targeted by this plan (primary world first).
    pub worlds: Vec<String>,
    /// Per-worldspace exterior 1×1 tile plans (one entry per planned worldspace).
    pub world_plans: Vec<WorldTilePlan>,
    pub interior_cells: Vec<String>,
    /// Legacy radius-N exterior specs (used by `--preset goodsprings` when `--per-tile` is false).
    pub legacy_exterior_specs: Vec<String>,
    /// Individual 1×1 exterior tiles of the primary worldspace (`tile_<world>_<gx>_<gy>.obcell`,
    /// `radius = 0`) kept for backward compatibility with single-world callers.
    pub exterior_tiles: Vec<(i32, i32)>,
    /// Resolved town hub coordinates along the route `(grid, marker_label)`.
    pub hub_grids: Vec<((i32, i32), String)>,
    /// Total candidate exterior tiles before `bounds` / `populated_only` filtering (across all worlds).
    pub total_exterior_candidates: usize,
    /// Candidate exterior tiles that are populated (or have unknown ref count on legacy v13–v16 `obidx`).
    pub populated_exterior_count: usize,
    /// Candidate exterior tiles skipped because they contained zero `REFR`/`ACHR`/`ACRE` records.
    pub skipped_empty_exterior: usize,
    /// Candidate exterior tiles skipped because they fell outside `--bounds`.
    pub skipped_out_of_bounds: usize,
    /// Effective `populated_only` filter setting applied to this plan.
    pub populated_only: bool,
    /// Effective `--bounds` filter applied to this plan, if any.
    pub bounds: Option<(i32, i32, i32, i32)>,
}

impl PackPlan {
    /// Total planned 1×1 exterior tiles across all worldspaces in this plan.
    pub fn total_exterior_tiles(&self) -> usize {
        if self.world_plans.is_empty() {
            self.exterior_tiles.len()
        } else {
            self.world_plans.iter().map(|wp| wp.exterior_tiles.len()).sum()
        }
    }
}

/// Bresenham integer grid line connecting two exterior cell coordinates `(x0, y0) -> (x1, y1)`.
pub fn bresenham_grid_line(a: (i32, i32), b: (i32, i32)) -> Vec<(i32, i32)> {
    let (mut x0, mut y0) = a;
    let (x1, y1) = b;
    let dx = (x1 - x0).abs();
    let dy = (y1 - y0).abs();
    let sx = if x0 < x1 { 1 } else { -1 };
    let sy = if y0 < y1 { 1 } else { -1 };
    let mut err = dx - dy;
    let mut pts = Vec::new();
    loop {
        pts.push((x0, y0));
        if x0 == x1 && y0 == y1 {
            break;
        }
        let e2 = 2 * err;
        if e2 > -dy {
            err -= dy;
            x0 += sx;
        }
        if e2 < dx {
            err += dx;
            y0 += sy;
        }
    }
    pts
}

/// Compute the deterministic `PackPlan` (interiors + 1×1 exterior tiles) for a `PackPreset`
/// directly from real ESM `MapMarkerRecord` positions and `WorldMeta::grid_index` (including
/// empty exterior cells for legacy compatibility; use [`enumerate_preset_plan_with_options`] for
/// populated-only and `--bounds` filtering).
pub fn enumerate_preset_plan(
    esm: &EsmIndex,
    world_edid: &str,
    preset: PackPreset,
    per_tile: bool,
) -> PackPlan {
    enumerate_preset_plan_with_options(
        esm,
        world_edid,
        preset,
        per_tile,
        PackPlanOptions {
            populated_only: Some(false),
            bounds: None,
        },
    )
}

/// Compute the deterministic `PackPlan` with optional populated-only and `--bounds` exterior filtering.
///
/// With `PackPlanOptions::default()`, `PackPreset::MojaveAll` defaults to `populated_only = true`
/// while curated presets (`Goodsprings`, `MojaveRoute`) default to `populated_only = false`.
pub fn enumerate_preset_plan_with_options(
    esm: &EsmIndex,
    world_edid: &str,
    preset: PackPreset,
    per_tile: bool,
    opts: PackPlanOptions,
) -> PackPlan {
    let mut plan = match preset {
        PackPreset::Goodsprings => {
            let mut interiors = Vec::new();
            let mut legacy_ext = Vec::new();
            let mut ext_tiles = Vec::new();
            for &spec in DEFAULT_PACK_CELLS {
                if esm.find_interior_cell(spec).is_some() {
                    interiors.push(spec.to_string());
                } else if per_tile {
                    if let Some((_, cell)) = esm.find_exterior_cell_by_edid(world_edid, spec) {
                        if let Some((cx, cy)) = cell.grid {
                            for dy in -1..=1 {
                                for dx in -1..=1 {
                                    ext_tiles.push((cx + dx, cy + dy));
                                }
                            }
                        }
                    }
                } else {
                    legacy_ext.push(spec.to_string());
                }
            }
            ext_tiles.sort_unstable();
            ext_tiles.dedup();
            PackPlan {
                preset: preset.as_str().to_string(),
                interior_cells: interiors,
                legacy_exterior_specs: legacy_ext,
                exterior_tiles: ext_tiles,
                ..Default::default()
            }
        }
        PackPreset::MojaveRoute => {
            let interiors: Vec<String> = MOJAVE_ROUTE_INTERIOR_CELLS
                .iter()
                .filter(|edid| esm.find_interior_cell(edid).is_some())
                .map(|s| s.to_string())
                .collect();

            // Dynamically resolve Southern Mojave Main Quest Highway hubs directly from real ESM
            // MapMarker coordinates (Goodsprings -> Goodsprings Source -> Primm -> Mojave Outpost -> Nipton -> Novac).
            let hub_queries: &[(u32, &str, &str)] = &[
                (0x000C_DF51, "Goodsprings", "Goodsprings"),
                (0x000E_3938, "Goodsprings Source", "GoodspringsSource"),
                (0x000C_DF46, "PrimmMapMarker", "PrimmCentral"),
                (0x000C_DF4F, "MojaveOutpostMapMarker", "MojaveOutpost"),
                (0x000C_DF13, "NiptonMapMarker", "Nipton"),
                (0x0009_289B, "NovacMapMarker", "Novac"),
            ];

            let mut hub_grids: Vec<((i32, i32), String)> = Vec::new();
            for &(marker_fid, marker_query, fallback_cell_edid) in hub_queries {
                if let Some(mm) = esm
                    .find_map_marker_by_id(marker_fid)
                    .or_else(|| esm.find_map_marker_by_edid_or_name(marker_query))
                {
                    let label = if !mm.full_name.is_empty() {
                        mm.full_name.clone()
                    } else if !mm.edid.is_empty() {
                        mm.edid.clone()
                    } else {
                        marker_query.to_string()
                    };
                    hub_grids.push((mm.grid(), label));
                } else if let Some((_, cell)) =
                    esm.find_exterior_cell_by_edid(world_edid, fallback_cell_edid)
                {
                    if let Some(g) = cell.grid {
                        hub_grids.push((g, fallback_cell_edid.to_string()));
                    }
                }
            }

            let mut tile_set: HashSet<(i32, i32)> = HashSet::new();
            // 1-tile-wide corridor connecting consecutive Southern Mojave highway hubs
            for win in hub_grids.windows(2) {
                for p in bresenham_grid_line(win[0].0, win[1].0) {
                    tile_set.insert(p);
                }
            }
            // Radius-1 (3×3) town hub footprint around every town hub so buildings/landmarks are complete
            for &((cx, cy), _) in &hub_grids {
                for dy in -1..=1 {
                    for dx in -1..=1 {
                        tile_set.insert((cx + dx, cy + dy));
                    }
                }
            }
            // Ensure Novac Dinky the T-Rex south tile (novac_gx, novac_gy - 1) also has radius 1 coverage
            if let Some(&((nx, ny), _)) = hub_grids.last() {
                for dy in -1..=1 {
                    for dx in -1..=1 {
                        tile_set.insert((nx + dx, ny - 1 + dy));
                    }
                }
            }

            // Filter strictly to exterior grid cells present in the target worldspace
            let mut exterior_tiles: Vec<(i32, i32)> = if let Some(w) = esm.find_world(world_edid) {
                tile_set
                    .into_iter()
                    .filter(|g| w.grid_index.contains_key(g))
                    .collect()
            } else {
                tile_set.into_iter().collect()
            };
            exterior_tiles.sort_unstable();

            PackPlan {
                preset: preset.as_str().to_string(),
                interior_cells: interiors,
                exterior_tiles,
                hub_grids,
                ..Default::default()
            }
        }
        PackPreset::MojaveAll | PackPreset::AllWorlds => {
            let mut interiors: Vec<String> = esm
                .interior_cells
                .iter()
                .filter(|c| !c.edid.is_empty())
                .map(|c| c.edid.clone())
                .collect();
            interiors.sort_unstable();
            interiors.dedup();

            let mut exterior_tiles: Vec<(i32, i32)> = if let Some(w) = esm.find_world(world_edid) {
                w.grid_index.keys().copied().collect()
            } else {
                Vec::new()
            };
            exterior_tiles.sort_unstable();

            let hub_grids: Vec<((i32, i32), String)> = esm
                .map_markers_in_world(world_edid)
                .map(|m| {
                    let lbl = if !m.full_name.is_empty() {
                        m.full_name.clone()
                    } else {
                        m.edid.clone()
                    };
                    (m.grid(), lbl)
                })
                .collect();

            PackPlan {
                preset: preset.as_str().to_string(),
                interior_cells: interiors,
                exterior_tiles,
                hub_grids,
                ..Default::default()
            }
        }
    };

    let populated_only = opts
        .populated_only
        .unwrap_or(matches!(preset, PackPreset::MojaveAll | PackPreset::AllWorlds));
    let world = esm.find_world(world_edid);
    plan.total_exterior_candidates = plan.exterior_tiles.len();
    plan.populated_only = populated_only;
    plan.bounds = opts.bounds;

    let mut populated_total = 0usize;
    let mut skipped_bounds = 0usize;
    let mut skipped_empty = 0usize;
    let mut kept = Vec::with_capacity(plan.exterior_tiles.len());

    for g in plan.exterior_tiles.drain(..) {
        let is_pop = world
            .and_then(|w| w.grid_index.get(&g).map(|&i| w.cells[i].is_populated_or_unknown()))
            .unwrap_or(true);
        if is_pop {
            populated_total += 1;
        }
        if let Some((min_x, max_x, min_y, max_y)) = opts.bounds {
            if g.0 < min_x || g.0 > max_x || g.1 < min_y || g.1 > max_y {
                skipped_bounds += 1;
                continue;
            }
        }
        if populated_only && !is_pop {
            skipped_empty += 1;
            continue;
        }
        kept.push(g);
    }
    plan.exterior_tiles = kept;
    plan.populated_exterior_count = populated_total;
    plan.skipped_out_of_bounds = skipped_bounds;
    plan.skipped_empty_exterior = skipped_empty;
    let canonical_world = world
        .map(|w| w.edid.clone())
        .unwrap_or_else(|| world_edid.to_string());
    if !canonical_world.is_empty() {
        plan.worlds = vec![canonical_world.clone()];
        plan.world_plans = vec![WorldTilePlan {
            world_edid: canonical_world,
            exterior_tiles: plan.exterior_tiles.clone(),
            total_candidates: plan.total_exterior_candidates,
            populated_count: plan.populated_exterior_count,
            skipped_empty: plan.skipped_empty_exterior,
            skipped_out_of_bounds: plan.skipped_out_of_bounds,
            is_primary: true,
        }];
    }
    plan
}

/// Compute a deterministic multi-worldspace `PackPlan` across `worlds`.
///
/// - When `all_worlds` is `true` or `preset == PackPreset::AllWorlds`, automatically enumerates
///   all playable non-test worldspaces from [`EsmIndex::playable_worlds`].
/// - The primary worldspace (index 0) uses `preset` + `opts` (including `--bounds`).
/// - Secondary/child worldspaces enumerate their own populated 1×1 exterior tiles (defaulting
///   `populated_only = true`, omitting primary-world `--bounds` which are in the primary world's
///   coordinate grid).
pub fn enumerate_multi_world_plan(
    esm: &EsmIndex,
    worlds: &[String],
    all_worlds: bool,
    preset: PackPreset,
    per_tile: bool,
    opts: PackPlanOptions,
) -> PackPlan {
    let mut resolved_worlds: Vec<String> = Vec::new();
    let push_unique = |list: &mut Vec<String>, candidate: &str| {
        let trimmed = candidate.trim();
        if trimmed.is_empty() {
            return;
        }
        let canonical = esm
            .find_world(trimmed)
            .map(|w| w.edid.clone())
            .unwrap_or_else(|| trimmed.to_string());
        if !list.iter().any(|w| w.eq_ignore_ascii_case(&canonical)) {
            list.push(canonical);
        }
    };

    if all_worlds || preset == PackPreset::AllWorlds {
        for w in esm.playable_worlds() {
            push_unique(&mut resolved_worlds, &w.edid);
        }
    } else {
        for w in worlds {
            push_unique(&mut resolved_worlds, w);
        }
    }
    if resolved_worlds.is_empty() {
        let def = esm.default_world_edid();
        if !def.is_empty() {
            resolved_worlds.push(def.to_string());
        }
    }

    if resolved_worlds.is_empty() {
        return enumerate_preset_plan_with_options(esm, "", preset, per_tile, opts);
    }

    let primary_edid = resolved_worlds[0].clone();
    let primary_is_root = esm
        .find_world(&primary_edid)
        .map(|w| w.parent_world_id.is_none())
        .unwrap_or(true);
    let primary_preset = if preset == PackPreset::AllWorlds {
        PackPreset::AllWorlds
    } else if preset == PackPreset::MojaveRoute && !primary_is_root && resolved_worlds.len() == 1 {
        PackPreset::MojaveAll
    } else {
        preset
    };
    let mut combined = enumerate_preset_plan_with_options(
        esm,
        &primary_edid,
        primary_preset,
        per_tile || resolved_worlds.len() > 1,
        opts,
    );
    if resolved_worlds.len() <= 1 {
        return combined;
    }

    combined.preset = if all_worlds && preset == PackPreset::MojaveAll {
        "all-worlds".to_string()
    } else {
        preset.as_str().to_string()
    };

    let secondary_opts = PackPlanOptions {
        populated_only: Some(opts.populated_only.unwrap_or(true)),
        bounds: None,
    };

    for sec_edid in resolved_worlds.iter().skip(1) {
        let Some(world) = esm.find_world(sec_edid) else {
            continue;
        };
        let mut candidates: Vec<(i32, i32)> = world.grid_index.keys().copied().collect();
        candidates.sort_unstable();
        let total_candidates = candidates.len();
        let pop_only = secondary_opts.populated_only.unwrap_or(true);
        let mut populated_count = 0usize;
        let mut skipped_empty = 0usize;
        let mut kept = Vec::new();
        for g in candidates {
            let is_pop = world
                .grid_index
                .get(&g)
                .map(|&i| world.cells[i].is_populated_or_unknown())
                .unwrap_or(true);
            if is_pop {
                populated_count += 1;
            }
            if pop_only && !is_pop {
                skipped_empty += 1;
                continue;
            }
            kept.push(g);
        }
        combined.worlds.push(world.edid.clone());
        combined.total_exterior_candidates += total_candidates;
        combined.populated_exterior_count += populated_count;
        combined.skipped_empty_exterior += skipped_empty;
        combined.world_plans.push(WorldTilePlan {
            world_edid: world.edid.clone(),
            exterior_tiles: kept,
            total_candidates,
            populated_count,
            skipped_empty,
            skipped_out_of_bounds: 0,
            is_primary: false,
        });
    }
    combined
}

/// Original Fallout: New Vegas front-end, Main Title, Intro Slide, and Loading Screen textures
/// packed into `textures.obtex` so standalone handheld builds display authentic FNV artwork.
pub const FRONTEND_BACKDROP_TEXTURES: &[&str] = &[
    "textures\\interface\\main\\main_background.dds",
    "textures\\interface\\loading\\loading_desktop01.dds",
    "textures\\interface\\loading\\loading_desktop02.dds",
    "textures\\interface\\loading\\loading_desktop03.dds",
    "textures\\interface\\loading\\loading_desktop04.dds",
    "textures\\interface\\loading\\loading_desktop05.dds",
    "textures\\interface\\loading\\loading_desktop06.dds",
    "textures\\clutter\\endslidestart\\endscrn_gs01.dds",
    "textures\\interface\\icons\\message icons\\glow_message_vaultboy_goodsprings.dds",
    "textures\\interface\\icons\\message icons\\glow_message_vaultboy_strip.dds",
    "textures\\interface\\icons\\message icons\\glow_message_vaultboy_ncr.dds",
    "textures\\interface\\icons\\message icons\\glow_message_vaultboy_legion.dds",
    "textures\\interface\\icons\\message icons\\glow_message_vaultboy_wasteland.dds",
    "textures\\interface\\icons\\message icons\\glow_message_vaultboy_powder_gang.dds",
];

fn loading_textures(esm: &EsmIndex) -> HashSet<String> {
    esm.loading_screens
        .iter()
        .map(|r| normalize_vfs_path(&r.icon))
        .filter(|p| !p.is_empty())
        .collect()
}

fn is_fullscreen_backdrop_tex(norm_path: &str) -> bool {
    norm_path.starts_with("textures\\interface\\main\\main_background")
        || norm_path.starts_with("textures\\interface\\loading\\loading_")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PackMode {
    /// Writes `.openbryo/` + hardlinks/copies minimal fallback runtime files (`FalloutNV.esm`,
    /// `Fallout - Sound.bsa`, ambient music, plus optional other BSAs if `include_bsa`).
    Hybrid,
    /// Writes ONLY `.openbryo/` + extracted referenced `.wav` SFX + ambient `.mp3` music (zero
    /// `.bsa` and zero `.esm` files!) for minimum handheld storage footprint.
    Standalone,
}

impl PackMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Hybrid => "hybrid",
            Self::Standalone => "standalone",
        }
    }
}

/// Optional background `Data/Music/` inclusion mode for `openbryo pack --include-music`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum MusicPackMode {
    /// Default: keep existing lean pack size (only front-end `MainTitle` + ambient baseline).
    #[default]
    None,
    /// Curated compact subset (`~4–5 MiB`) spanning explore, town, dungeon, and battle.
    Compact,
    /// Copy/hardlink all `.mp3`/`.ogg` tracks under `Data/Music/`.
    All,
}

impl MusicPackMode {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "none" | "off" => Some(Self::None),
            "compact" | "curated" => Some(Self::Compact),
            "all" | "full" => Some(Self::All),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Compact => "compact",
            Self::All => "all",
        }
    }
}

/// Optional `Data/Video/` inclusion mode for `openbryo pack --include-videos`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum VideoPackMode {
    /// Skip transcoding all videos.
    None,
    /// Transcode only the intro video (`--intro-video` or `<input>/Video/FNVIntro.bik`).
    #[default]
    Intro,
    /// Include `.obvid`, `.bik` and `.bk2` inputs from `<input>/Video/` with SRT sidecars.
    All,
}

impl VideoPackMode {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "none" | "off" => Some(Self::None),
            "intro" => Some(Self::Intro),
            "all" | "full" => Some(Self::All),
            _ => None,
        }
    }
}

/// Optional radio soundtrack bundling mode for `openbryo pack --radio-mode`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum RadioPackMode {
    /// Copy 3 curated Mojave radio `_mono.mp3` tracks (~6.8 MiB).
    #[default]
    Compact,
    /// Copy all unique `_mono.mp3` tracks beneath `Data/Sound/songs/`.
    All,
}

impl RadioPackMode {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "compact" | "curated" => Some(Self::Compact),
            "all" | "full" => Some(Self::All),
            _ => None,
        }
    }
}

/// Optional exterior World LOD baking mode for `openbryo pack --include-lod`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum LodPackMode {
    /// Skip baking `world_lod.oblod` (runtime falls back to procedural horizon skyline).
    None,
    /// Lean handheld default (`~4–12 MiB`): world-wide `level32`/`level16`/`level8` terrain plus
    /// nearby `level4` terrain & landmark `blocks/` with quantized vertices & 64/128px ETC2 diffuse.
    #[default]
    Standard,
    /// High-coverage archive: all `level4..=32` terrain (128px ETC2) plus wider `level4` blocks.
    High,
}

impl LodPackMode {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "none" | "off" => Some(Self::None),
            "standard" | "compact" | "default" => Some(Self::Standard),
            "high" | "all" | "full" => Some(Self::High),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Standard => "standard",
            Self::High => "high",
        }
    }
}

/// Optional PBR auxiliary texture packing mode (`--pbr-maps none|glow|all`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum PbrMapsMode {
    /// Pack diffuse maps only (smallest handheld pack).
    None,
    /// Pack diffuse + glow maps (`*_g.dds`) so Strip neon signs & Pip-Boy glow in packed mode.
    #[default]
    Glow,
    /// Pack diffuse + glow + normal (`*_n.dds`) + env mask maps for Desktop-tier packed playback.
    All,
}

impl PbrMapsMode {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "none" | "off" => Some(Self::None),
            "glow" | "default" => Some(Self::Glow),
            "all" | "full" => Some(Self::All),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Glow => "glow",
            Self::All => "all",
        }
    }
}

#[derive(Clone, Debug)]
pub struct PackConfig {
    pub input: PathBuf,
    pub output: PathBuf,
    pub world: String,
    /// Optional explicit multi-worldspace EDID list (`--worlds A,B,C`). Overrides `world` when non-empty.
    pub worlds: Vec<String>,
    /// Auto-discover and pack all playable non-test worldspaces (`--all-worlds` or `--preset all-worlds`).
    pub all_worlds: bool,
    pub cells: Vec<String>,
    /// Optional extra cells/interiors appended to the preset plan without disabling the preset (`--extra-cells`).
    pub extra_cells: Vec<String>,
    pub radius: i32,
    pub max_tex: u32,
    pub lod_ratio: f32,
    pub mode: PackMode,
    pub include_bsa: bool,
    /// Optional `Data/Music/` bundling mode (`none` default, `compact`/`curated`, or `all`).
    pub include_music: MusicPackMode,
    /// Optional exterior World LOD baking mode (`standard` default, `none`, or `high`).
    pub include_lod: LodPackMode,
    /// Optional explicit intro video path (defaults to `<input>/Video/FNVIntro.bik` when present).
    pub intro_video: Option<PathBuf>,
    /// Optional video transcoding mode (`None` preserves default: intro when `--intro-video` or `Video/FNVIntro.bik` exists).
    pub include_videos: Option<VideoPackMode>,
    /// Optional voice-pack payload budget in MiB (`Some(0)` = unlimited up to 1.5 GiB guard; `None` = 26 MiB Goodsprings / 34 MiB default).
    pub voice_budget_mb: Option<u32>,
    /// Radio track bundling mode (`compact` = 3 tracks, `all` = all unique `_mono.mp3` tracks).
    pub radio_mode: RadioPackMode,
    /// Optional master `.esm` path overriding `<input>/FalloutNV.esm` while still loading all BSAs,
    /// Music, Sound, and Textures from `<input>` (e.g. a localized UTF-8 Simplified Chinese ESM).
    pub esm_override: Option<PathBuf>,
    /// Optional ordered `.esp` plugin overlay files applied on top of `FalloutNV.esm` before baking.
    pub plugins: Vec<PathBuf>,
    /// High-level world preset (`goodsprings`, `mojave-route`, `mojave-all`).
    pub preset: PackPreset,
    /// Explicit `--cells` override disables automatic preset cell expansion.
    pub custom_cells: bool,
    /// Bake exterior cells as individual 1×1 streaming tiles (`tile_<world>_<gx>_<gy>.obcell`).
    pub per_tile: bool,
    /// Optional exterior populated-cell filter (`None` defaults to `true` for `mojave-all`, `false` otherwise).
    pub populated_only: Option<bool>,
    /// Optional inclusive exterior grid bounds `(min_x, max_x, min_y, max_y)`.
    pub bounds: Option<(i32, i32, i32, i32)>,
    /// Enumerate preset plan and print counts without writing packed output files.
    pub dry_run: bool,
    /// Optional override for per-world LOD `level4` block tile cap (`--max-lod-blocks`).
    pub max_lod_blocks: Option<usize>,
    /// Continue packing remaining cells when an individual cell fails instead of aborting.
    pub continue_on_cell_error: bool,
    /// Optional standalone SFX archive mode: `Some(true)` writes `.openbryo/sfx.obvox`,
    /// `Some(false)` extracts loose WAVs, `None` defaults to `true` for `mojave-all`/`all-worlds`.
    pub pack_sfx: Option<bool>,
    /// Optional max byte size (MiB) per voice, SFX, lip or texture shard.
    pub max_archive_mb: Option<u32>,
    /// Optional auxiliary PBR map packing mode (`--pbr-maps none|glow|all`, default `glow`).
    pub pbr_maps: PbrMapsMode,
    /// Optional max dimension for world auxiliary PBR maps (`_n/_g/_m`, `--max-pbr-tex`, default `512`).
    /// Close-up weapons, actors, and 1st-person hands/Pip-Boy retain full `max_tex`.
    pub max_pbr_tex: Option<u32>,
}

impl PackConfig {
    pub fn with_defaults(input: PathBuf, output: PathBuf) -> Self {
        Self {
            input,
            output,
            world: String::new(),
            worlds: Vec::new(),
            all_worlds: false,
            cells: DEFAULT_PACK_CELLS.iter().map(|s| s.to_string()).collect(),
            extra_cells: Vec::new(),
            radius: 1,
            max_tex: 512,
            lod_ratio: 0.65,
            mode: PackMode::Hybrid,
            include_bsa: false,
            include_music: MusicPackMode::None,
            include_lod: LodPackMode::Standard,
            intro_video: None,
            include_videos: None,
            voice_budget_mb: None,
            radio_mode: RadioPackMode::Compact,
            esm_override: None,
            plugins: Vec::new(),
            preset: PackPreset::Goodsprings,
            custom_cells: false,
            per_tile: false,
            populated_only: None,
            bounds: None,
            dry_run: false,
            max_lod_blocks: None,
            continue_on_cell_error: false,
            pack_sfx: None,
            max_archive_mb: None,
            pbr_maps: PbrMapsMode::Glow,
            max_pbr_tex: None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct PackReport {
    pub manifest: PackManifest,
    pub raw_dds_bytes: u64,
    pub decoded_rgba_bytes: u64,
    pub etc2_rgb8_count: usize,
    pub etc2_rgba8_count: usize,
    pub textures_missing: usize,
    pub sfx_extracted: usize,
    pub sfx_packed: bool,
    pub sfx_bytes: u64,
    pub failed_cells: Vec<String>,
    pub elapsed_secs: f64,
    pub esm_index_secs: f64,
    pub cells_secs: f64,
    pub textures_secs: f64,
}

/// Run the full `openbryo pack` offline optimization pipeline.
pub fn run_pack(cfg: &PackConfig) -> Result<PackReport> {
    let t_total = Instant::now();

    let mut vfs = Vfs::open(&cfg.input)?;
    let esm_path = if let Some(ov) = cfg.esm_override.as_ref() {
        let resolved = if ov.is_file() {
            ov.clone()
        } else {
            let rel = cfg.input.join(ov);
            if rel.is_file() {
                rel
            } else {
                ov.clone()
            }
        };
        if !resolved.is_file() {
            return Err(FormatError::NotFound(format!(
                "--esm override file not found: {}",
                resolved.display()
            )));
        }
        resolved
    } else {
        vfs.find_plugin("FalloutNV.esm")
            .or_else(|| {
                fs::read_dir(&cfg.input)
                    .ok()?
                    .flatten()
                    .map(|e| e.path())
                    .find(|p| {
                        p.extension()
                            .and_then(|e| e.to_str())
                            .map(|e| e.eq_ignore_ascii_case("esm"))
                            .unwrap_or(false)
                    })
            })
            .ok_or_else(|| {
                FormatError::NotFound(format!(
                    "no .esm master file found in {}",
                    cfg.input.display()
                ))
            })?
    };
    let plugin_name = esm_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("FalloutNV.esm")
        .to_string();

    let raw_input_bytes = dir_size_bytes(&cfg.input);

    let pack_dir = cfg.output.join(PACK_DIR_NAME);
    let cells_dir = pack_dir.join("cells");

    // 1. Index ESM + apply auto-discovered `plugins.txt` and explicit `--plugin` `.esp` overlays
    //    BEFORE serializing `index.obidx` and baking `.obcell` scenes so standalone handheld builds
    //    bake translations/mods with ZERO runtime `.esp` files needed!
    let t_idx = Instant::now();
    let mut esm = EsmIndex::open_at_path(&esm_path)?;
    let mut ordered_plugins = discover_plugins_txt(&cfg.input);
    let mut seen_plugins: HashSet<String> = ordered_plugins
        .iter()
        .filter_map(|p| p.file_name().and_then(|n| n.to_str()).map(|s| s.to_ascii_lowercase()))
        .collect();
    for p in &cfg.plugins {
        let resolved = if p.is_file() {
            p.clone()
        } else {
            let rel = cfg.input.join(p);
            if rel.is_file() { rel } else { p.clone() }
        };
        let key = resolved
            .file_name()
            .and_then(|n| n.to_str())
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_default();
        if key.is_empty() || seen_plugins.insert(key) {
            ordered_plugins.push(resolved);
        }
    }
    let ordered_plugins = openbryo_formats::esm::sort_plugins_load_order(&ordered_plugins);
    for plugin_path in &ordered_plugins {
        let rep = esm.apply_plugin(plugin_path)?;
        println!(
            "Applied plugin [0x{:02X}]: {} ({} records, {} DIAL, {} INFO, {} cells, {} deleted)",
            rep.plugin_slot,
            rep.plugin_name,
            rep.records_applied,
            rep.dialogue_topics_applied,
            rep.dialogue_infos_applied,
            rep.cells_updated,
            rep.records_deleted
        );
    }
    vfs.prioritize_bsas_for_plugins(&esm.loaded_plugins);
    let _ = esm.dialogue(); // populate full DIAL/INFO database before writing

    // Resolve target worldspaces & concrete cell/tile plan from preset (unless user supplied explicit `--cells`).
    let requested_worlds: Vec<String> = if !cfg.worlds.is_empty() {
        cfg.worlds.clone()
    } else if !cfg.world.trim().is_empty() {
        vec![cfg.world.trim().to_string()]
    } else {
        let def = esm.default_world_edid();
        if def.is_empty() {
            Vec::new()
        } else {
            vec![def.to_string()]
        }
    };
    let primary_world = if cfg.all_worlds || cfg.preset == PackPreset::AllWorlds {
        esm.playable_worlds()
            .first()
            .map(|w| w.edid.clone())
            .unwrap_or_else(|| esm.default_world_edid().to_string())
    } else {
        requested_worlds
            .first()
            .and_then(|w| esm.find_world(w).map(|wm| wm.edid.clone()).or_else(|| Some(w.clone())))
            .unwrap_or_else(|| esm.default_world_edid().to_string())
    };
    let is_multi_world =
        cfg.all_worlds || cfg.preset == PackPreset::AllWorlds || requested_worlds.len() > 1;
    let eff_per_tile = cfg.per_tile || is_multi_world;

    let mut plan = if cfg.custom_cells && !is_multi_world {
        PackPlan {
            preset: "custom".to_string(),
            worlds: if primary_world.is_empty() {
                Vec::new()
            } else {
                vec![primary_world.clone()]
            },
            legacy_exterior_specs: cfg.cells.clone(),
            populated_only: cfg.populated_only.unwrap_or(false),
            bounds: cfg.bounds,
            ..Default::default()
        }
    } else if cfg.preset == PackPreset::Goodsprings && !eff_per_tile {
        PackPlan {
            preset: cfg.preset.as_str().to_string(),
            worlds: if primary_world.is_empty() {
                Vec::new()
            } else {
                vec![primary_world.clone()]
            },
            legacy_exterior_specs: cfg.cells.clone(),
            populated_only: cfg.populated_only.unwrap_or(false),
            bounds: cfg.bounds,
            ..Default::default()
        }
    } else {
        enumerate_multi_world_plan(
            &esm,
            &requested_worlds,
            cfg.all_worlds,
            cfg.preset,
            eff_per_tile,
            PackPlanOptions {
                populated_only: cfg.populated_only,
                bounds: cfg.bounds,
            },
        )
    };
    if cfg.custom_cells && is_multi_world {
        for spec in &cfg.cells {
            if !plan.interior_cells.iter().any(|c| c.eq_ignore_ascii_case(spec))
                && !plan.legacy_exterior_specs.iter().any(|c| c.eq_ignore_ascii_case(spec))
            {
                plan.legacy_exterior_specs.push(spec.clone());
            }
        }
    }
    for spec in &cfg.extra_cells {
        if !plan.interior_cells.iter().any(|c| c.eq_ignore_ascii_case(spec))
            && !plan.legacy_exterior_specs.iter().any(|c| c.eq_ignore_ascii_case(spec))
        {
            if esm.find_interior_cell(spec).is_some() {
                plan.interior_cells.push(spec.clone());
            } else {
                plan.legacy_exterior_specs.push(spec.clone());
            }
        }
    }

    let full_world =
        cfg.all_worlds || matches!(cfg.preset, PackPreset::AllWorlds | PackPreset::MojaveAll);
    let max_sfx_variants = if cfg.radio_mode == RadioPackMode::All || full_world {
        3
    } else {
        1
    };
    const MAX_VOICE_ARCHIVE_BYTES: usize = 1536 * 1024 * 1024;
    let voice_budget = match cfg.voice_budget_mb {
        Some(0) => MAX_VOICE_ARCHIVE_BYTES,
        Some(mb) => (mb as usize)
            .saturating_mul(1024 * 1024)
            .min(MAX_VOICE_ARCHIVE_BYTES),
        None => {
            if cfg.preset == PackPreset::Goodsprings {
                26 * 1024 * 1024
            } else {
                34 * 1024 * 1024
            }
        }
    };

    if cfg.dry_run {
        let total_ext_tiles = plan.total_exterior_tiles();
        let skipped_pct = if plan.total_exterior_candidates > 0 {
            (plan.skipped_empty_exterior as f64 / plan.total_exterior_candidates as f64) * 100.0
        } else {
            0.0
        };
        let bounds_str = match plan.bounds {
            Some((x0, x1, y0, y1)) => format!("x={x0}..={x1},y={y0}..={y1}"),
            None => "all".to_string(),
        };
        let worlds_label = if plan.worlds.is_empty() {
            primary_world.clone()
        } else {
            plan.worlds.join(",")
        };
        let marker_total: usize = if plan.worlds.is_empty() {
            esm.map_markers_in_world(&primary_world).count()
        } else {
            plan.worlds
                .iter()
                .map(|w| esm.map_markers_in_world(w).count())
                .sum()
        };
        println!(
            "Dry-run pack plan (preset='{}', worlds='{}' [{}], populated_only={}, bounds={}): {} interiors, {} 1x1 exterior tiles (total={} populated={} skipped_empty={} [{:.1}%] skipped_bounds={}), {} legacy cells, {} map markers",
            plan.preset,
            worlds_label,
            plan.worlds.len(),
            plan.populated_only,
            bounds_str,
            plan.interior_cells.len(),
            total_ext_tiles,
            plan.total_exterior_candidates,
            plan.populated_exterior_count,
            plan.skipped_empty_exterior,
            skipped_pct,
            plan.skipped_out_of_bounds,
            plan.legacy_exterior_specs.len(),
            marker_total,
        );
        if plan.world_plans.len() > 1 {
            for wp in &plan.world_plans {
                println!(
                    "  World {:<22}: {:>4} tiles planned (total={:>5}, populated={:>4}, skipped_empty={:>5})",
                    wp.world_edid,
                    wp.exterior_tiles.len(),
                    wp.total_candidates,
                    wp.populated_count,
                    wp.skipped_empty,
                );
            }
        }
        if cfg.all_worlds || cfg.preset == PackPreset::AllWorlds {
            println!("  All ESM worldspaces ({}):", esm.worlds.len());
            let mut all_w: Vec<_> = esm.worlds.iter().collect();
            all_w.sort_by(|a, b| a.edid.cmp(&b.edid));
            for w in all_w {
                let pop = w
                    .cells
                    .iter()
                    .filter(|c| c.grid.is_some() && c.is_populated_or_unknown())
                    .count();
                println!(
                    "    {:<24} playable={:<5} cells={:>5} populated={:>4} parent={:?}",
                    w.edid,
                    w.is_playable_worldspace(),
                    w.cells.len(),
                    pop,
                    w.parent_world_id.map(|id| format!("0x{id:08X}")),
                );
            }
        }
        // Empirical Pack v17/v18 estimates calibrated on mojave-route (shared statics.obstm + ETC2).
        let cell_total = plan.interior_cells.len() + total_ext_tiles;
        let est_cells_mib = plan.interior_cells.len() as f64 * 0.50
            + total_ext_tiles as f64 * 0.085
            + plan.legacy_exterior_specs.len() as f64 * 0.35;
        let est_statics_mib = if cell_total <= 120 {
            15.0
        } else {
            (15.0 + ((cell_total - 120) as f64).sqrt() * 2.2).min(160.0)
        };
        let est_tex_mib = if cell_total <= 120 {
            15.0
        } else {
            (15.0 + ((cell_total - 120) as f64).sqrt() * 2.8).min(220.0)
        };
        println!("[media] source inventory before selection, decoding or budget limits");
        let candidates = scene_voice_candidates(&vfs, &esm, &HashSet::new(), true);
        let voice_bytes: u64 = candidates
            .iter()
            .filter_map(|c| vfs.payload_size(&c.path))
            .sum();
        let mut sfx = HashSet::new();
        if full_world && cfg.mode == PackMode::Standalone {
            collect_world_sfx(&vfs, &esm, max_sfx_variants, &mut sfx);
        }
        let fx_bytes: u64 = sfx.iter().filter_map(|p| vfs.payload_size(p)).sum();
        let mib = |n: u64| n as f64 / (1024.0 * 1024.0);
        println!("[media] matched voice payload={:.1} MiB budget={:.1} MiB, full-world SOUN files={} ({:.1} MiB)",
            mib(voice_bytes), mib(voice_budget as u64), sfx.len(), mib(fx_bytes));
        let screens = loading_textures(&esm);
        println!(
            "[media] DDS paths={} distinct LSCR artwork={}/{} KF paths={} loose video inputs={}",
            vfs.list_with_prefix("textures\\", ".dds").len(),
            screens.iter().filter(|p| vfs.exists(p)).count(),
            screens.len(),
            vfs.list_with_prefix("meshes\\", ".kf").len(),
            video_inputs(&cfg.input)?.len()
        );
        let est_fixed_mib =
            14.6 + 1.8 + 2.0 + 11.5 + mib(voice_bytes.min(voice_budget as u64) + fx_bytes);
        println!(
            "Estimated Pack v{} standalone subset (excludes music, radio, movies and lip tracks): ~{:.0} MiB (cells ~{:.0} MiB + statics.obstm ~{:.0} MiB + textures ~{:.0} MiB + index/lod/audio ~{:.0} MiB)",
            PACK_SCHEMA_VERSION,
            est_cells_mib + est_statics_mib + est_tex_mib + est_fixed_mib,
            est_cells_mib,
            est_statics_mib,
            est_tex_mib,
            est_fixed_mib,
        );
        let max_hubs_print = 20usize;
        for (g, lbl) in plan.hub_grids.iter().take(max_hubs_print) {
            println!("  Hub ({:>3},{:>3}): {}", g.0, g.1, lbl);
        }
        if plan.hub_grids.len() > max_hubs_print {
            println!(
                "  ... and {} more map markers",
                plan.hub_grids.len() - max_hubs_print
            );
        }
        let manifest = PackManifest {
            version: PACK_SCHEMA_VERSION,
            source_plugin: plugin_name,
            mode: cfg.mode.as_str().to_string(),
            max_tex: cfg.max_tex,
            tex_format: "etc2".to_string(),
            lod_ratio: cfg.lod_ratio,
            radius: cfg.radius,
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
            loading_screen_count: esm.loading_screens.len(),
            frontend_music_count: 0,
            music_count: 0,
            raw_input_bytes,
            packed_output_bytes: 0,
            worlds: plan.worlds.clone(),
            loaded_plugins: esm.loaded_plugins.clone(),
            cells: Vec::new(),
        };
        return Ok(PackReport {
            manifest,
            raw_dds_bytes: 0,
            decoded_rgba_bytes: 0,
            etc2_rgb8_count: 0,
            etc2_rgba8_count: 0,
            textures_missing: 0,
            sfx_extracted: 0,
            sfx_packed: false,
            sfx_bytes: 0,
            failed_cells: Vec::new(),
            elapsed_secs: t_total.elapsed().as_secs_f64(),
            esm_index_secs: t_idx.elapsed().as_secs_f64(),
            cells_secs: 0.0,
            textures_secs: 0.0,
        });
    }

    fs::create_dir_all(&cells_dir)?;

    fs::write(pack_dir.join(crate::shared_infos::FILE_NAME), crate::shared_infos::encode(&esm)?)?;
    let index_bytes = write_esm_index_file(&esm, pack_dir.join("index.obidx"))? as u64;
    fs::write(pack_dir.join(crate::door_bases::FILE_NAME), crate::door_bases::encode(&esm)?)?;
    fs::write(pack_dir.join(crate::destruction::FILE_NAME), crate::destruction::encode(&esm)?)?;
    fs::write(pack_dir.join(crate::patrol::FILE_NAME), crate::patrol::encode(&esm)?)?;
    fs::write(pack_dir.join(crate::package_dialogue::FILE_NAME), crate::package_dialogue::encode(&esm)?)?;
    fs::write(pack_dir.join(crate::dialogue_areas::FILE_NAME), crate::dialogue_areas::encode(&esm)?)?;
    fs::write(pack_dir.join(crate::activation::FILE_NAME), crate::activation::encode(&esm)?)?;
    let esm_index_secs = t_idx.elapsed().as_secs_f64();

    // 2. Build, deduplicate shared static NIFs into `statics.obstm`, optimize unique batches,
    //    and write every requested cell `.obcell` v17 (both interiors / legacy radius-N specs
    //    AND individual 1×1 exterior streaming tiles).
    let t_cells = Instant::now();
    let total_planned = plan.interior_cells.len()
        + plan.legacy_exterior_specs.len()
        + plan.total_exterior_tiles();
    let mut packed_cells = Vec::with_capacity(total_planned);
    let mut needed_textures: HashSet<String> = HashSet::new();
    let mut needed_sfx: HashSet<String> = HashSet::new();
    let mut needed_weapon_ids: HashSet<u32> = HashSet::new();
    let mut needed_armor_ids: HashSet<u32> = HashSet::new();
    let mut needed_kf_paths: HashSet<String> = HashSet::new();
    let mut packed_speakers: HashSet<(u32, bool)> = HashSet::new();
    let mut actor_cell_entries: Vec<(u32, u32, String)> = Vec::new();
    let mut seen_cell_keys: HashSet<String> = HashSet::new();
    let mut failed_cells: Vec<String> = Vec::new();
    let mut shared_nif_cache = NifCache::new();
    let script_textures = shared_nif_cache.script_textures(&esm);
    needed_textures.extend(script_textures.paths.iter().cloned());
    let mut static_registry = StaticMeshRegistry::create(pack_dir.join("statics.obstm"), script_textures)?;
    let mut total_static_instances = 0usize;
    let verbose_progress = total_planned >= 25;
    let trim_nif_cache = |cache: &mut NifCache| {
        if cache.approx_bytes() > 64 * 1024 * 1024 {
            cache.enforce_byte_budget(32 * 1024 * 1024);
        }
    };

    // 2a. Bake interior cells & legacy cell specs (reusing a bounded NifCache across cells)
    let int_specs: Vec<&String> = plan
        .interior_cells
        .iter()
        .chain(plan.legacy_exterior_specs.iter())
        .collect();
    let int_total = int_specs.len();
    for (int_idx, spec) in int_specs.into_iter().enumerate() {
        let target = CellTarget::parse(spec);
        let (cell_key, edid, is_interior, resolved_world, grid) =
            match resolve_cell_identity(&esm, &primary_world, &target) {
                Ok(v) => v,
                Err(e) if cfg.continue_on_cell_error => {
                    eprintln!("warning: skipping unresolved cell '{spec}': {e}");
                    failed_cells.push(format!("{spec}: {e}"));
                    continue;
                }
                Err(e) => return Err(e),
            };
        if !seen_cell_keys.insert(cell_key.clone()) {
            continue;
        }

        trim_nif_cache(&mut shared_nif_cache);
        let built = match load_scene_for_packing(
            &vfs,
            &esm,
            &resolved_world,
            &target,
            cfg.radius,
            &mut shared_nif_cache,
        ) {
            Ok(b) => b,
            Err(e) if cfg.continue_on_cell_error => {
                eprintln!("warning: skipping failed cell '{cell_key}': {e}");
                failed_cells.push(format!("{cell_key}: {e}"));
                continue;
            }
            Err(e) => return Err(e),
        };
        for a in &built.scene.actors {
            if a.form_id != 0 || a.base_id != 0 {
                actor_cell_entries.push((a.form_id, a.base_id, cell_key.clone()));
            }
        }
        let cell_file = cells_dir.join(format!("{cell_key}.obcell"));
        let baked = match bake_and_write_instanced_cell(
            built,
            cfg.lod_ratio,
            cfg.pbr_maps,
            &vfs,
            &esm,
            &mut shared_nif_cache,
            &mut static_registry,
            &mut needed_textures,
            &mut needed_sfx,
            &mut needed_weapon_ids,
            &mut needed_armor_ids,
            &mut needed_kf_paths,
            &mut packed_speakers,
            &cell_file,
        ) {
            Ok(b) => b,
            Err(e) if cfg.continue_on_cell_error => {
                eprintln!("warning: skipping failed bake '{cell_key}': {e}");
                failed_cells.push(format!("{cell_key}: {e}"));
                continue;
            }
            Err(e) => return Err(e),
        };
        total_static_instances += baked.instance_count;

        packed_cells.push(PackedCellEntry {
            key: cell_key,
            edid,
            display_name: baked.display_name,
            is_interior,
            world_edid: if is_interior {
                String::new()
            } else {
                resolved_world
            },
            grid,
            radius: if is_interior { 0 } else { cfg.radius },
            draw_calls_before: baked.draw_calls_before,
            draw_calls_after: baked.draw_calls_after,
            triangles_before: baked.triangles_before,
            triangles_after: baked.triangles_after,
            byte_len: baked.byte_len,
        });
        let done = int_idx + 1;
        if verbose_progress && (done % 25 == 0 || done == int_total) {
            let elapsed = t_cells.elapsed().as_secs_f64();
            let eta = if done > 0 {
                elapsed * (int_total.saturating_sub(done) as f64) / (done as f64)
            } else {
                0.0
            };
            println!(
                "  [interiors {done}/{int_total}] elapsed={elapsed:.1}s eta={eta:.1}s statics={} tex={}",
                static_registry.writer.len(),
                needed_textures.len(),
            );
            let _ = std::io::stdout().flush();
        }
    }

    // 2b. Bake individual 1×1 exterior streaming tiles (`tile_<world>_<gx>_<gy>.obcell`, radius=0)
    //     across ALL planned worldspaces, sharing one `static_registry` (`statics.obstm`), one
    //     texture/mesh/voice/lip set, and a bounded `NifCache` so shared NIFs parse & deduplicate once!
    let ext_total = plan.total_exterior_tiles();
    let mut ext_done = 0usize;
    let t_ext = Instant::now();
    for wp in &plan.world_plans {
        if wp.exterior_tiles.is_empty() {
            continue;
        }
        let world_key = sanitize_key(&wp.world_edid);
        for &(gx, gy) in &wp.exterior_tiles {
            ext_done += 1;
            let cell_key = format!("tile_{}_{}_{}", world_key, gx, gy);
            if !seen_cell_keys.insert(cell_key.clone()) {
                continue;
            }
            let target = CellTarget::Grid(gx, gy);
            let edid = esm
                .find_exterior_cell_by_grid(&wp.world_edid, gx, gy)
                .map(|(_, c)| {
                    if !c.edid.is_empty() {
                        c.edid.clone()
                    } else {
                        format!("{gx},{gy}")
                    }
                })
                .unwrap_or_else(|| format!("{gx},{gy}"));

            trim_nif_cache(&mut shared_nif_cache);
            let built = match load_scene_for_packing(
                &vfs,
                &esm,
                &wp.world_edid,
                &target,
                0,
                &mut shared_nif_cache,
            ) {
                Ok(b) => b,
                Err(e) if cfg.continue_on_cell_error => {
                    eprintln!("warning: skipping failed tile '{cell_key}': {e}");
                    failed_cells.push(format!("{cell_key}: {e}"));
                    continue;
                }
                Err(e) => return Err(e),
            };
            for a in &built.scene.actors {
                if a.form_id != 0 || a.base_id != 0 {
                    actor_cell_entries.push((a.form_id, a.base_id, cell_key.clone()));
                }
            }
            let cell_file = cells_dir.join(format!("{cell_key}.obcell"));
            let baked = match bake_and_write_instanced_cell(
                built,
                cfg.lod_ratio,
                cfg.pbr_maps,
                &vfs,
                &esm,
                &mut shared_nif_cache,
                &mut static_registry,
                &mut needed_textures,
                &mut needed_sfx,
                &mut needed_weapon_ids,
                &mut needed_armor_ids,
                &mut needed_kf_paths,
                &mut packed_speakers,
                &cell_file,
            ) {
                Ok(b) => b,
                Err(e) if cfg.continue_on_cell_error => {
                    eprintln!("warning: skipping failed tile bake '{cell_key}': {e}");
                    failed_cells.push(format!("{cell_key}: {e}"));
                    continue;
                }
                Err(e) => return Err(e),
            };
            total_static_instances += baked.instance_count;

            packed_cells.push(PackedCellEntry {
                key: cell_key,
                edid,
                display_name: baked.display_name,
                is_interior: false,
                world_edid: wp.world_edid.clone(),
                grid: Some((gx, gy)),
                radius: 0,
                draw_calls_before: baked.draw_calls_before,
                draw_calls_after: baked.draw_calls_after,
                triangles_before: baked.triangles_before,
                triangles_after: baked.triangles_after,
                byte_len: baked.byte_len,
            });
            if verbose_progress && (ext_done % 200 == 0 || ext_done == ext_total) {
                let elapsed = t_ext.elapsed().as_secs_f64();
                let eta = if ext_done > 0 {
                    elapsed * (ext_total.saturating_sub(ext_done) as f64) / (ext_done as f64)
                } else {
                    0.0
                };
                println!(
                    "  [exteriors {ext_done}/{ext_total}] world={} elapsed={elapsed:.1}s eta={eta:.1}s statics={} tex={}",
                    wp.world_edid,
                    static_registry.writer.len(),
                    needed_textures.len(),
                );
                let _ = std::io::stdout().flush();
            }
        }
    }
    drop(shared_nif_cache);
    let _actor_idx_bytes =
        write_actor_cell_index(pack_dir.join("actor_cells.bin"), &actor_cell_entries)?;
    let (static_mesh_count, statics_bytes) = static_registry.finish()?;
    let cells_secs = t_cells.elapsed().as_secs_f64();

    // 3. Collect and bake starter + scene weapon viewmodel meshes into `meshes.obmsh`.
    for starter_edid in [
        "WeapNV9mmPistol",
        "Weap10mmPistol",
        "WeapNVVarmintRifle",
        "WeapNVDynamite",
        "WeapNVCowboyRepeater",
        "WeapNVSingleShotgun",
    ] {
        if let Some(w) = esm.find_weapon_by_edid(starter_edid) {
            needed_weapon_ids.insert(w.form_id);
        }
    }
    // Ensure key Goodsprings + Mojave Route speakers & companions are included in `voices.obvox`.
    for npc_edid in [
        "DocMitchell",
        "GSSunnySmiles",
        "GSTrudy",
        "GSEasyPete",
        "GSChet",
        "GSRingo",
        "GSJoeCobb",
    ] {
        if let Some(npc) = esm.find_npc_by_edid(npc_edid) {
            packed_speakers.insert((npc.form_id, false));
        }
    }
    if cfg.preset != PackPreset::Goodsprings {
        for npc_edid in [
            "PrimmJohnsonNash",
            "PrimmDeputyBeagle",
            "vMORangerGhost",
            "vMOMajorKnight",
            "vMORRangerJackson",
            "RoseofSharonCassidy",
            "VLegionaryVulpesInculta",
            "CraigBoone",
            "CliffBriscoe",
            "MannyVargas",
            "JeannieMayCrawford",
        ] {
            if let Some(npc) = esm.find_npc_by_edid(npc_edid) {
                packed_speakers.insert((npc.form_id, false));
            }
        }
        if let Some(ede) = esm
            .creatures
            .values()
            .find(|c| c.edid.eq_ignore_ascii_case("NVCompanionEdE"))
        {
            packed_speakers.insert((ede.form_id, true));
        }
    }
    let mut packed_meshes: Vec<PackedMesh> = Vec::new();
    let mut seen_mesh_paths: HashSet<String> = HashSet::new();
    let mut sorted_weapon_ids: Vec<u32> = needed_weapon_ids.iter().copied().collect();
    sorted_weapon_ids.sort_unstable();
    for wid in &sorted_weapon_ids {
        let Some(weap) = esm.weapons.get(wid) else {
            continue;
        };
        if let Some(sid) = weap.fire_sound_id {
            if let Some(soun) = esm.sounds.get(&sid) {
                add_sound_path(&vfs, &soun.filename, max_sfx_variants, &mut needed_sfx);
            }
        }
        if let Some(sid) = weap.dry_fire_sound_id {
            if let Some(soun) = esm.sounds.get(&sid) {
                add_sound_path(&vfs, &soun.filename, max_sfx_variants, &mut needed_sfx);
            }
        }
        if let Some(sid) = weap.equip_sound_id {
            if let Some(soun) = esm.sounds.get(&sid) {
                add_sound_path(&vfs, &soun.filename, max_sfx_variants, &mut needed_sfx);
            }
        }
        if let Some(model_path) = weap.model.as_deref() {
            let norm = normalize_vfs_path(model_path);
            if seen_mesh_paths.insert(norm.clone()) {
                if let Some(pm) = bake_viewmodel_mesh(&vfs, &norm, cfg.pbr_maps, &mut needed_textures)
                {
                    packed_meshes.push(pm);
                }
            }
        }
        // Pack optional `WEAP::WNAM` 1st-person static viewmodel mesh when present.
        if let Some(stat_id) = weap.first_person_model_id {
            if let Some(fp_path) = esm.base_objects.get(&stat_id).and_then(|b| b.model.as_deref()) {
                let fp_norm = normalize_vfs_path(fp_path);
                if !fp_norm.is_empty() && seen_mesh_paths.insert(fp_norm.clone()) {
                    if let Some(pm) =
                        bake_viewmodel_mesh(&vfs, &fp_norm, cfg.pbr_maps, &mut needed_textures)
                    {
                        packed_meshes.push(pm);
                    }
                }
            }
        }
    }
    // Pack 1st-person hand meshes into `meshes.obmsh` (keep compact).
    for fp_hand in [
        "meshes\\characters\\_male\\lefthand1st.nif",
        "meshes\\characters\\_male\\righthand1st.nif",
    ] {
        let norm = normalize_vfs_path(fp_hand);
        if seen_mesh_paths.insert(norm.clone()) {
            if let Some(pm) = bake_viewmodel_mesh(&vfs, &norm, cfg.pbr_maps, &mut needed_textures) {
                packed_meshes.push(pm);
            }
        }
    }
    // Pack unique `BPTD::NAM1` + `DEBR` gore gib NIF meshes (capped at 64, compact footprint)
    // so standalone packs render authentic Bethesda physical dismemberment gibs with zero BSAs.
    {
        let mut gore_paths: Vec<String> = Vec::new();
        for bptd in esm.body_part_datas.values() {
            for part in &bptd.parts {
                if let Some(ref m) = part.replacement_model {
                    let norm = normalize_vfs_path(m);
                    if !norm.is_empty() && norm.ends_with(".nif") {
                        gore_paths.push(norm);
                    }
                }
            }
        }
        for debr in esm.debris.values() {
            for entry in &debr.models {
                let norm = normalize_vfs_path(&entry.model);
                if !norm.is_empty() && norm.ends_with(".nif") {
                    gore_paths.push(norm);
                }
            }
        }
        gore_paths.sort();
        gore_paths.dedup();
        let mut gore_packed = 0usize;
        for norm in gore_paths {
            if gore_packed >= 64 {
                break;
            }
            if !seen_mesh_paths.insert(norm.clone()) {
                continue;
            }
            if let Some(pm) = bake_viewmodel_mesh(&vfs, &norm, cfg.pbr_maps, &mut needed_textures) {
                packed_meshes.push(pm);
                gore_packed += 1;
            }
        }
    }
    let mesh_count = packed_meshes.len();
    let meshes_bytes = write_mesh_pack(pack_dir.join("meshes.obmsh"), packed_meshes)? as u64;

    // 3a-fp. Pack compact zlib-compressed 1st-person raw NIF archive (`fp_nifs.obfp`) containing
    // `_1stperson/skeleton.nif`, male/female hands + Pip-Boy glove, `pipboyarm{,female}.nif`,
    // bare upperbody, and referenced `ARMO`/`ARMA` 1st-person outfit/glove NIFs (+ their textures).
    for a in esm.armors.values() {
        let low = a.edid.to_ascii_lowercase();
        if cfg.all_worlds
            || cfg.preset == PackPreset::AllWorlds
            || low.contains("vault21")
            || low.contains("vaultsuit")
            || low == "armorleather"
            || low.contains("leatherarmor")
        {
            if (a.biped_flags & ((1 << 2) | (1 << 3) | (1 << 4))) != 0 {
                needed_armor_ids.insert(a.form_id);
            }
        }
    }
    if let Some(player_npc) = esm.npcs.get(&0x0000_0007) {
        for &iid in &player_npc.inventory {
            if esm.armors.contains_key(&iid) {
                needed_armor_ids.insert(iid);
            }
        }
    }
    // Expand referenced armors with their `BIPL` `ARMA` glove entries.
    let mut expanded_armor_ids: Vec<u32> = needed_armor_ids.iter().copied().collect();
    for aid in &needed_armor_ids {
        if let Some(bipl_id) = esm.armors.get(aid).and_then(|a| a.biped_model_list_id) {
            if let Some(fl) = esm.form_lists.get(&bipl_id) {
                for &entry_id in &fl.entries {
                    if esm.armors.contains_key(&entry_id) {
                        expanded_armor_ids.push(entry_id);
                    }
                }
            }
        }
    }
    expanded_armor_ids.sort_unstable();
    expanded_armor_ids.dedup();

    let mut fp_nif_paths: HashSet<String> = [
        "meshes\\characters\\_1stperson\\skeleton.nif",
        "meshes\\characters\\_male\\lefthand1st.nif",
        "meshes\\characters\\_male\\righthand1st.nif",
        "meshes\\characters\\_male\\femalelefthand1st.nif",
        "meshes\\characters\\_male\\femalerighthand1st.nif",
        "meshes\\characters\\_male\\lefthandpipboyglove1st.nif",
        "meshes\\characters\\_male\\femalelefthandpipboyglove1st.nif",
        "meshes\\pipboy3000\\pipboyarm.nif",
        "meshes\\pipboy3000\\pipboyarmfemale.nif",
        "meshes\\characters\\_male\\upperbody.nif",
        "meshes\\characters\\_male\\femaleupperbody.nif",
    ]
    .into_iter()
    .map(normalize_vfs_path)
    .collect();
    for race in esm.races.values() {
        for parts in [&race.male, &race.female] {
            if let Some(m) = parts.upper_body_model.as_deref() {
                fp_nif_paths.insert(normalize_vfs_path(m));
            }
            if let Some(t) = parts.upper_body_tex.as_deref() {
                needed_textures.insert(normalize_vfs_path(t));
            }
            if let Some(t) = parts.hand_tex.as_deref() {
                needed_textures.insert(normalize_vfs_path(t));
            }
        }
    }
    for aid in &expanded_armor_ids {
        let Some(armor) = esm.armors.get(aid) else {
            continue;
        };
        if let Some(m) = armor.male_model.as_deref() {
            fp_nif_paths.insert(normalize_vfs_path(m));
        }
        if let Some(m) = armor.female_model.as_deref() {
            fp_nif_paths.insert(normalize_vfs_path(m));
        }
        for alt in armor
            .male_alt_textures
            .iter()
            .chain(armor.female_alt_textures.iter())
        {
            if let Some(resolved) = esm.resolve_txst_diffuse(alt.txst_id) {
                needed_textures.insert(normalize_vfs_path(&resolved));
            }
            if let Some(txst) = esm.texture_sets.get(&alt.txst_id) {
                if matches!(cfg.pbr_maps, PbrMapsMode::Glow | PbrMapsMode::All) {
                    if let Some(g) = txst.glow_map.as_deref() {
                        needed_textures.insert(normalize_vfs_path(g));
                    }
                }
                if matches!(cfg.pbr_maps, PbrMapsMode::All) {
                    if let Some(n) = txst.normal_map.as_deref() {
                        needed_textures.insert(normalize_vfs_path(n));
                    }
                    if let Some(m) = txst.env_mask.as_deref() {
                        needed_textures.insert(normalize_vfs_path(m));
                    }
                }
            }
        }
    }
    let mut fp_nif_entries: Vec<(String, Vec<u8>)> = Vec::new();
    let mut sorted_fp_paths: Vec<String> = fp_nif_paths.into_iter().collect();
    sorted_fp_paths.sort_unstable();
    for norm in sorted_fp_paths {
        let Ok(raw) = vfs.read(&norm) else {
            continue;
        };
        if norm.ends_with(".nif") && !norm.ends_with("skeleton.nif") {
            if let Ok(parsed) = parse_nif_with_skeleton(&raw, None, NifLoadOptions::default()) {
                for m in &parsed.meshes {
                    if let Some(tp) = m.diffuse_texture.as_deref() {
                        needed_textures.insert(normalize_vfs_path(tp));
                    }
                    collect_material_textures(
                        &MaterialProps::from_nif_mesh(m),
                        cfg.pbr_maps,
                        &mut needed_textures,
                    );
                }
            }
        }
        fp_nif_entries.push((norm, raw));
    }
    // Include core FaceGen `.egm` & `.tri` head morph archives in `fp_nifs.obfp` so standalone
    // packs retain full bind-pose FaceGen morphing and `.tri` lip-sync without raw BSAs.
    for fg_path in [
        "meshes\\characters\\head\\headhuman.egm",
        "meshes\\characters\\head\\headfemale.egm",
        "meshes\\characters\\head\\headold.egm",
        "meshes\\characters\\head\\headghoul.egm",
        "meshes\\characters\\head\\headhuman.tri",
        "meshes\\characters\\head\\headfemale.tri",
        "meshes\\characters\\head\\headold.tri",
        "meshes\\characters\\head\\headghoul.tri",
    ] {
        let norm = normalize_vfs_path(fg_path);
        if let Ok(raw) = vfs.read(&norm) {
            fp_nif_entries.push((norm, raw));
        }
    }
    if !fp_nif_entries.is_empty() {
        let _fp_bytes = write_fp_nif_pack(pack_dir.join("fp_nifs.obfp"), fp_nif_entries)?;
    }

    // 3b. Bake referenced `.kf` skeletal animation clips into `anims.obanim`.
    // Humanoid locomotion, sit/sleep/work, swim, sneak, combat, and core 1st-person weapon clips.
    for baseline in [
        "meshes\\characters\\_male\\locomotion\\mtidle.kf",
        "meshes\\characters\\_male\\locomotion\\male\\mtforward.kf",
        "meshes\\characters\\_male\\locomotion\\female\\mtforward.kf",
        "meshes\\characters\\_male\\locomotion\\male\\mtfastforward.kf",
        "meshes\\characters\\_male\\locomotion\\female\\mtfastforward.kf",
        "meshes\\characters\\_male\\locomotion\\male\\mtbackward.kf",
        "meshes\\characters\\_male\\locomotion\\female\\mtbackward.kf",
        "meshes\\characters\\_male\\locomotion\\male\\mtleft.kf",
        "meshes\\characters\\_male\\locomotion\\female\\mtleft.kf",
        "meshes\\characters\\_male\\locomotion\\male\\mtright.kf",
        "meshes\\characters\\_male\\locomotion\\female\\mtright.kf",
        "meshes\\characters\\_male\\locomotion\\sneakmtidle.kf",
        "meshes\\characters\\_male\\locomotion\\sneakmtforward.kf",
        "meshes\\characters\\_male\\locomotion\\swimmtidle.kf",
        "meshes\\characters\\_male\\locomotion\\swimmtforward.kf",
        "meshes\\characters\\_male\\locomotion\\mtjumpstart.kf",
        "meshes\\characters\\_male\\idleanims\\sitchairrelaxa.kf",
        "meshes\\characters\\_male\\idleanims\\sitchairleanbacka.kf",
        "meshes\\characters\\_male\\idleanims\\dynamicidle_sleep.kf",
        "meshes\\characters\\_male\\idleanims\\useopenterminalstanding.kf",
        "meshes\\characters\\_male\\h2hattackleft_a.kf",
        "meshes\\characters\\_male\\h2hequip.kf",
        "meshes\\characters\\_male\\1hpequip.kf",
        "meshes\\characters\\_male\\1hpholster.kf",
        "meshes\\characters\\_male\\1hpattackright.kf",
        "meshes\\characters\\_male\\1hpreloada.kf",
        "meshes\\characters\\_male\\1hpaim.kf",
        "meshes\\characters\\_male\\2haattackright.kf",
        "meshes\\characters\\_male\\2hrattackright.kf",
        "meshes\\characters\\_male\\2hrreloada.kf",
        "meshes\\characters\\_male\\2hraim.kf",
        "meshes\\characters\\_male\\2hrequip.kf",
        "meshes\\characters\\_male\\1hmattackright.kf",
        "meshes\\characters\\_male\\2hmattackright.kf",
        "meshes\\characters\\_male\\idleanims\\mt_hittorso.kf",
        "meshes\\characters\\_male\\idleanims\\mt_hithead.kf",
        "meshes\\characters\\_male\\idleanims\\mt_knockdownfaceup.kf",
        "meshes\\characters\\_male\\idleanims\\mt_knockdownfacedown.kf",
        "meshes\\characters\\_1stperson\\h2haim.kf",
        "meshes\\characters\\_1stperson\\h2hequip.kf",
        "meshes\\characters\\_1stperson\\h2hholster.kf",
        "meshes\\characters\\_1stperson\\h2hattackright.kf",
        "meshes\\characters\\_1stperson\\h2hattackleft.kf",
        "meshes\\characters\\_1stperson\\1hmaim.kf",
        "meshes\\characters\\_1stperson\\1hmequip.kf",
        "meshes\\characters\\_1stperson\\1hmholster.kf",
        "meshes\\characters\\_1stperson\\1hmattackright.kf",
        "meshes\\characters\\_1stperson\\1hmattackleft.kf",
        "meshes\\characters\\_1stperson\\locomotion\\1hmforward.kf",
        "meshes\\characters\\_1stperson\\2hmaim.kf",
        "meshes\\characters\\_1stperson\\2hmequip.kf",
        "meshes\\characters\\_1stperson\\2hmholster.kf",
        "meshes\\characters\\_1stperson\\2hmattackright.kf",
        "meshes\\characters\\_1stperson\\2haaim.kf",
        "meshes\\characters\\_1stperson\\2haaimis.kf",
        "meshes\\characters\\_1stperson\\2haequip.kf",
        "meshes\\characters\\_1stperson\\2haholster.kf",
        "meshes\\characters\\_1stperson\\2haattackright.kf",
        "meshes\\characters\\_1stperson\\2hareloada.kf",
        "meshes\\characters\\_1stperson\\1gtaim.kf",
        "meshes\\characters\\_1stperson\\1gtequip.kf",
        "meshes\\characters\\_1stperson\\1gtholster.kf",
        "meshes\\characters\\_1stperson\\1gtattackthrow.kf",
        "meshes\\characters\\_1stperson\\1hpaim.kf",
        "meshes\\characters\\_1stperson\\1hpaimis.kf",
        "meshes\\characters\\_1stperson\\1hpequip.kf",
        "meshes\\characters\\_1stperson\\1hpholster.kf",
        "meshes\\characters\\_1stperson\\1hpattackright.kf",
        "meshes\\characters\\_1stperson\\1hpreloada.kf",
        "meshes\\characters\\_1stperson\\1hpreloadl.kf",
        "meshes\\characters\\_1stperson\\locomotion\\1hpforward.kf",
        "meshes\\characters\\_1stperson\\2hraim.kf",
        "meshes\\characters\\_1stperson\\2hraimis.kf",
        "meshes\\characters\\_1stperson\\2hrequip.kf",
        "meshes\\characters\\_1stperson\\2hrholster.kf",
        "meshes\\characters\\_1stperson\\2hrattackright.kf",
        "meshes\\characters\\_1stperson\\2hrreloada.kf",
        "meshes\\characters\\_1stperson\\2hhaim.kf",
        "meshes\\characters\\_1stperson\\2hhequip.kf",
        "meshes\\characters\\_1stperson\\2hhholster.kf",
        "meshes\\characters\\_1stperson\\2hlaim.kf",
        "meshes\\characters\\_1stperson\\2hlequip.kf",
        "meshes\\characters\\_1stperson\\2hlholster.kf",
        "meshes\\characters\\_1stperson\\locomotion\\mtforward.kf",
    ] {
        let norm = normalize_vfs_path(baseline);
        if vfs.exists(&norm) {
            needed_kf_paths.insert(norm);
        }
    }

    // Core 8 creature families baseline + ESM-driven discovery across CREA skeletons, KFFZ & CSCR.
    let mut creature_skel_paths: HashSet<String> = [
        "meshes\\creatures\\nvgecko\\skeleton.nif",
        "meshes\\creatures\\nvsecuritron\\skeleton.nif",
        "meshes\\creatures\\deathclaw\\skeleton.nif",
        "meshes\\creatures\\radscorpion\\skeleton.nif",
        "meshes\\creatures\\ghoul\\skeleton.nif",
        "meshes\\creatures\\smspinebreaker\\skeleton.nif",
        "meshes\\creatures\\dog\\skeleton.nif",
        "meshes\\creatures\\eyebot\\skeleton.nif",
    ]
    .into_iter()
    .map(normalize_vfs_path)
    .collect();
    let mut creature_kffz: Vec<(String, String)> = Vec::new();
    let mut crea_ids_to_scan: Vec<u32> = esm.creatures.keys().copied().collect();
    for lvlc in esm.leveled_creatures.values() {
        for &eid in &lvlc.entries {
            if let Some(cid) = esm.resolve_leveled_creature(eid, 3) {
                crea_ids_to_scan.push(cid);
            }
        }
    }
    crea_ids_to_scan.sort_unstable();
    crea_ids_to_scan.dedup();
    for cid in crea_ids_to_scan {
        if let Some(crea) = esm.creatures.get(&cid) {
            if let Some(ref sm) = crea.skeleton_model {
                let norm = normalize_vfs_path(sm);
                if !norm.is_empty() && !norm.contains("marker_") {
                    if let Some(pos) = norm.rfind('\\') {
                        let dir = norm[..pos].to_string();
                        for kf in esm.resolve_creature_kffz(cid) {
                            creature_kffz.push((dir.clone(), kf));
                        }
                    }
                    creature_skel_paths.insert(norm);
                }
            }
        }
    }
    use openbryo_world::actors::{resolve_actor_kf_candidates, ActorAnimKind};
    for skel in &creature_skel_paths {
        for kind in [
            ActorAnimKind::Idle,
            ActorAnimKind::Walk,
            ActorAnimKind::Run,
            ActorAnimKind::Attack,
            ActorAnimKind::RangedAttack,
            ActorAnimKind::HitFlinch,
            ActorAnimKind::Death,
        ] {
            for cand in resolve_actor_kf_candidates(skel, true, false, kind) {
                let norm = normalize_vfs_path(&cand);
                if vfs.exists(&norm) {
                    needed_kf_paths.insert(norm);
                    break;
                }
            }
        }
    }
    // Include explicit KFFZ entries for combat/idle/death clips (bounded cleanly for lite packs).
    let is_lite = cfg.preset == PackPreset::Goodsprings;
    let kffz_cap = if is_lite { 120usize } else { 800usize };
    let mut kffz_added = 0usize;
    creature_kffz.sort();
    creature_kffz.dedup();
    for (dir, kf) in creature_kffz {
        if kffz_added >= kffz_cap {
            break;
        }
        let low = kf.to_ascii_lowercase();
        if low.contains("hurt") || low.contains("down") && !low.contains("knockdown") || low.contains("up") && !low.contains("getup") {
            continue;
        }
        for cand in [
            format!("{dir}\\{low}"),
            format!("{dir}\\locomotion\\{low}"),
            format!("{dir}\\idleanims\\{low}"),
        ] {
            let norm = normalize_vfs_path(&cand);
            if vfs.exists(&norm) {
                if needed_kf_paths.insert(norm) {
                    kffz_added += 1;
                }
                break;
            }
        }
    }
    // Include referenced `IDLE.MODL` `.kf` clips (bounded cleanly for lite packs, full for all-worlds).
    let idle_cap = if is_lite { 160usize } else { usize::MAX };
    let mut idle_added = 0usize;
    let mut idle_keys: Vec<u32> = esm.idles.keys().copied().collect();
    idle_keys.sort_unstable();
    for iid in idle_keys {
        if idle_added >= idle_cap {
            break;
        }
        if let Some(kp) = esm.idles[&iid].kf_path.as_deref() {
            let norm = normalize_vfs_path(kp);
            if norm.ends_with(".kf") && vfs.exists(&norm) && needed_kf_paths.insert(norm) {
                idle_added += 1;
            }
        }
    }
    let mut kf_sorted: Vec<String> = needed_kf_paths.into_iter().collect();
    kf_sorted.sort_unstable();
    let mut packed_anims: Vec<(String, KfClip)> = Vec::new();
    let requested_anims = kf_sorted.len();
    for kf_path in kf_sorted {
        if let Ok(raw) = vfs.read(&kf_path) {
            if let Ok(clip) = parse_kf(&raw) {
                if !clip.tracks.is_empty() {
                    packed_anims.push((kf_path, clip));
                }
            }
        }
    }
    let anim_count = packed_anims.len();
    println!(
        "[KF] requested={requested_anims} written={anim_count} unreadable or empty={}",
        requested_anims - anim_count
    );
    let anims_bytes = write_anim_pack(pack_dir.join("anims.obanim"), &packed_anims)? as u64;

    // Archive size limit for voice, effects and texture shards.
    let max_archive_bytes = cfg
        .max_archive_mb
        .filter(|&mb| mb > 0)
        .map(|mb| (mb as u64).saturating_mul(1024 * 1024));
    // 3c. Optionally bake quantized multi-world exterior World LOD archive (`world_lod.oblod`).
    let mut packed_world_names: Vec<String> = Vec::new();
    let mut anchors_by_world: HashMap<String, Vec<(i32, i32)>> = HashMap::new();
    for c in &packed_cells {
        if !c.is_interior && !c.world_edid.trim().is_empty() {
            let w_low = c.world_edid.trim().to_ascii_lowercase();
            if !packed_world_names
                .iter()
                .any(|w| w.eq_ignore_ascii_case(&c.world_edid))
            {
                packed_world_names.push(c.world_edid.clone());
            }
            if let Some(g) = c.grid {
                anchors_by_world.entry(w_low).or_default().push(g);
            }
        }
    }
    if packed_world_names.is_empty() && !primary_world.is_empty() {
        packed_world_names.push(primary_world.clone());
    }
    packed_world_names.sort_unstable();
    let (lod_tile_count, lod_bytes) = if cfg.include_lod != LodPackMode::None {
        pack_multi_world_lod(
            &vfs,
            &esm,
            &packed_world_names,
            &anchors_by_world,
            cfg.include_lod,
            cfg.max_lod_blocks,
            &pack_dir.join("world_lod.oblod"),
        )?
    } else {
        (0, 0)
    };

    // LSCR is a list of text records. Count unique artwork separately and submit missing
    // references to the same diagnostics as scene textures.
    let screens = loading_textures(&esm);
    needed_textures.extend(screens.iter().cloned());
    for &ui_tex in FRONTEND_BACKDROP_TEXTURES {
        let norm = normalize_vfs_path(ui_tex);
        if vfs.exists(&norm) {
            needed_textures.insert(norm);
        }
    }
    for icon in esm
        .menu_icons
        .values()
        .map(|r| &r.icon)
        .chain(esm.chips.values().map(|r| &r.icon))
    {
        if !icon.is_empty() {
            needed_textures.insert(normalize_vfs_path(icon));
        }
    }

    // 4. Parallel-decode DDS & encode full mip-chained ETC2 RGB8 / RGBA8 EAC textures.
    let t_tex = Instant::now();
    let mut tex_paths: Vec<String> = needed_textures.into_iter().collect();
    tex_paths.sort_unstable();

    let workers = std::thread::available_parallelism()
        .map(|n| n.get().clamp(1, 12))
        .unwrap_or(4)
        .min(tex_paths.len().max(1));

    struct TexJobOut {
        path: String,
        raw_dds_len: u64,
        decoded_rgba_len: u64,
        encoded: Result<EncodedEtc2Texture>,
        source_dim: u32,
    }

    let world_pbr_cap = cfg.max_pbr_tex.unwrap_or(512).min(cfg.max_tex);
    let process_one = |p: &str| -> TexJobOut {
        let failed = |raw_dds_len, err| TexJobOut {
            path: p.to_string(),
            raw_dds_len,
            decoded_rgba_len: 0,
            encoded: Err(err),
            source_dim: 0,
        };
        let raw = match vfs.read(p) {
            Ok(raw) => raw,
            Err(err) => return failed(0, err),
        };
        let raw_len = raw.len() as u64;
        let is_backdrop = is_fullscreen_backdrop_tex(p) || screens.contains(p);
        let eff_max_tex = if is_backdrop {
            cfg.max_tex.max(1024)
        } else if is_world_aux_pbr_tex(p) {
            world_pbr_cap
        } else {
            cfg.max_tex
        };
        let img = match decode_dds(&raw, eff_max_tex) {
            Ok(img) => img,
            Err(err) => return failed(raw_len, err),
        };
        // DDS height and width precede the mip chain at offsets 12 and 16.
        let source_dim = u32::from_le_bytes(raw[12..16].try_into().unwrap())
            .max(u32::from_le_bytes(raw[16..20].try_into().unwrap()));
        let rgba_len = (img.width as u64) * (img.height as u64) * 4;
        // Fullscreen UI backdrops are composited opaque with our own vignette scrim, so RGB8_ETC2
        // keeps them razor-sharp at 1024x512 for half the size (~349 KiB each).
        let encode_alpha = if is_backdrop { false } else { img.has_alpha };
        let enc = encode_etc2_mipchain(&img.rgba, img.width, img.height, encode_alpha);
        TexJobOut {
            path: p.to_string(),
            raw_dds_len: raw_len,
            decoded_rgba_len: rgba_len,
            encoded: Ok(enc),
            source_dim,
        }
    };

    let tex_results: Vec<TexJobOut> = if workers <= 1 || tex_paths.len() < 4 {
        tex_paths.iter().map(|p| process_one(p)).collect()
    } else {
        let chunk_size = tex_paths.len().div_ceil(workers);
        std::thread::scope(|s| {
            let mut handles = Vec::with_capacity(workers);
            for chunk in tex_paths.chunks(chunk_size) {
                handles.push(s.spawn(move || {
                    chunk.iter().map(|p| process_one(p)).collect::<Vec<_>>()
                }));
            }
            let mut merged = Vec::with_capacity(tex_paths.len());
            for h in handles {
                merged.extend(h.join().expect("DDS worker panicked"));
            }
            merged
        })
    };

    let mut raw_dds_bytes = 0u64;
    let mut decoded_rgba_bytes = 0u64;
    let mut etc2_rgb8_count = 0usize;
    let mut etc2_rgba8_count = 0usize;
    let mut textures_missing = 0usize;
    let mut unreadable = 0usize;
    let mut small_sources = 0usize;
    let mut packed_screens = 0usize;
    let mut encoded_entries: Vec<(String, EncodedEtc2Texture)> =
        Vec::with_capacity(tex_results.len());

    for r in tex_results {
        raw_dds_bytes += r.raw_dds_len;
        decoded_rgba_bytes += r.decoded_rgba_len;
        match r.encoded {
            Ok(enc) => {
                small_sources += usize::from(r.source_dim <= 128);
                packed_screens += usize::from(screens.contains(&r.path));
                match enc.format {
                    Etc2Format::Rgb8 => etc2_rgb8_count += 1,
                    Etc2Format::Rgba8Eac => etc2_rgba8_count += 1,
                }
                encoded_entries.push((r.path, enc));
            }
            Err(err) => {
                textures_missing += 1;
                unreadable += usize::from(!matches!(err, FormatError::NotFound(_)));
                if textures_missing <= 8 {
                    eprintln!("[DDS] {}: {err}", r.path);
                }
            }
        }
    }

    let texture_count = encoded_entries.len();
    println!("[DDS] requested={} written={texture_count} missing={} read/decode failures={unreadable} source <=128={small_sources} LSCR artwork={packed_screens}/{}",
        tex_paths.len(), textures_missing - unreadable, screens.len());
    let tex_shard_limit = max_archive_bytes.unwrap_or(DEFAULT_TEX_SHARD_BYTES);
    let (textures_bytes_sz, _tex_shards) = write_texture_pack_sharded(
        pack_dir.join("textures.obtex"),
        encoded_entries,
        Some(tex_shard_limit),
    )?;
    let textures_bytes = textures_bytes_sz as u64;
    let textures_secs = t_tex.elapsed().as_secs_f64();

    // 5. Copy/hardlink runtime audio (ambient + front-end themes + Mojave Music Radio) and optional hybrid fallback files.
    copy_ambient_music(&cfg.input, &cfg.output)?;
    let frontend_music_count = copy_frontend_music(&cfg.input, &cfg.output)?;
    let music_count = copy_music_tracks(&cfg.input, &cfg.output, cfg.include_music)?;
    let radio_count = copy_mojave_radio_tracks(&cfg.input, &cfg.output, cfg.radio_mode)?;

    let mut sfx_extracted = 0usize;
    let mut sfx_packed = false;
    let mut sfx_bytes = 0u64;
    let mut sfx_shards = Vec::new();
    match cfg.mode {
        PackMode::Standalone => {
            // Copy Credits.txt (and CreditsWacky.txt when present) for Ending/Credits overlay parity.
            for cred in ["Credits.txt", "CreditsWacky.txt"] {
                if let Some(src) = find_case_insensitive_file(&cfg.input, cred) {
                    hardlink_or_copy(&src, &cfg.output.join(cred))?;
                }
            }
            // Add standard UI/Pip-Boy/V.A.T.S./Level-Up/footstep/combat/weapon SFX used by openbryo-app.
            for sfx_spec in [
                "sound\\fx\\drs\\drs_woodlight_01_open.wav",
                "sound\\fx\\fst\\wood\\run\\left\\fst_wood_run_01.wav",
                "sound\\fx\\fst\\dirt\\walk\\left\\fst_dirt_walk_01.wav",
                "sound\\fx\\ui\\items\\generic\\ui_items_generic_up_01.wav",
                "sound\\fx\\wpn\\pistol_9mm\\fire_2d\\",
                "sound\\fx\\wpn\\pistol_9mm\\reload\\",
                "sound\\fx\\wpn\\pistol_10mm\\wpn_pistol10mm_firedry.wav",
                "sound\\fx\\ui\\health\\ui_health_chems_wearoff.wav",
                "sound\\fx\\ui\\lockpicking\\",
                "sound\\fx\\ui\\items\\bottlecaps\\",
                "sound\\fx\\phy\\impact\\flesh\\",
                // Iconic Pip-Boy, UI, V.A.T.S., Level-Up, Quest, Stimpak, Radio SFX:
                "sound\\fx\\ui\\pipboy\\ui_pipboy_access_up.wav",
                "sound\\fx\\ui\\pipboy\\ui_pipboy_access_down.wav",
                "sound\\fx\\ui\\pipboy\\ui_pipboy_tab.wav",
                "sound\\fx\\ui\\pipboy\\ui_pipboy_select.wav",
                "sound\\fx\\ui\\pipboy\\ui_pipboy_highlight.wav",
                "sound\\fx\\ui\\pipboy\\ui_pipboy_tuner.wav",
                "sound\\fx\\ui\\pipboy\\static\\ui_static_c_01.wav",
                "sound\\fx\\ui\\menu\\ui_menu_ok.wav",
                "sound\\fx\\ui\\menu\\ui_menu_cancel.wav",
                "sound\\fx\\ui\\menu\\ui_menu_prevnext.wav",
                "sound\\fx\\ui\\vats\\ui_vats_enter.wav",
                "sound\\fx\\ui\\vats\\ui_vats_exit.wav",
                "sound\\fx\\ui\\vats\\ui_vats_move.wav",
                "sound\\fx\\ui\\vats\\ui_vats_selecttarget.wav",
                "sound\\fx\\ui\\vats\\ui_vats_selecttargetpart.wav",
                "sound\\fx\\ui\\vats\\ui_vats_cancel.wav",
                "sound\\fx\\ui\\ui_levelup.wav",
                "sound\\fx\\ui\\popup\\ui_popup_experienceup.wav",
                "sound\\fx\\ui\\popup\\ui_popup_questcomplete.wav",
                "sound\\fx\\ui\\popup\\ui_popup_questupdate.wav",
                "sound\\fx\\npc\\human\\using\\stimpak\\npc_human_using_stimpak.wav",
                "sound\\fx\\obj\\obj_radioknobturn_on.wav",
                "sound\\fx\\obj\\obj_radioknobturn_off.wav",
                // Phase B SFX: Dynamite explosion & throw, bottle glass shatter, ROBCO terminal hacking, rifle fire:
                "sound\\fx\\fx\\explosion\\grenade\\frag\\high\\fx_explosion_grenade_frag_high_01.wav",
                "sound\\fx\\wpn\\dynamite\\wpn_dynamite_throw.wav",
                "sound\\fx\\wpn\\dynamite\\wpn_dynam_fuse.wav",
                "sound\\fx\\fx\\bullet\\impact\\glass\\fx_bullet_impact_glass_01.wav",
                "sound\\fx\\ui\\hacking\\ui_hacking_passgood.wav",
                "sound\\fx\\ui\\hacking\\ui_hacking_passbad.wav",
                "sound\\fx\\ui\\hacking\\char\\enter\\ui_hacking_charenter_01.wav",
                "sound\\fx\\ui\\hacking\\char\\single\\ui_hacking_charsingle_01.wav",
                "sound\\fx\\obj\\obj_computerterminal_forward.wav",
                "sound\\fx\\wpn\\riflevarmint\\fire_2d\\wpn_varmintriflefire2d_01.wav",
            ] {
                add_sound_path(&vfs, sfx_spec, max_sfx_variants, &mut needed_sfx);
            }
            if full_world {
                collect_world_sfx(&vfs, &esm, max_sfx_variants, &mut needed_sfx);
            } else {
                // Compact standalone packs still need authored sound-only replies.
                // Radio songs are selected by the separate radio bundler.
                for info in &esm.dialogue().infos {
                    if let Some(sound) = response_sound(info).and_then(|(_, id)| esm.sounds.get(&id)) {
                        if sound.filename.starts_with("sound\\fx\\") {
                            add_sound_path(&vfs, &sound.filename, max_sfx_variants, &mut needed_sfx);
                        }
                    }
                }
            }
            let mut sfx_list: Vec<String> = needed_sfx.into_iter().collect();
            sfx_list.sort_unstable();
            let requested = sfx_list.len();
            let mut archive = if cfg.pack_sfx.unwrap_or(full_world) {
                Some(AudioShards::create(
                    pack_dir.join("sfx.obvox"),
                    max_archive_bytes,
                )?)
            } else {
                None
            };
            for rel in sfx_list {
                let Ok(bytes) = vfs.read(&rel) else {
                    eprintln!("[SFX] unreadable {rel}");
                    continue;
                };
                if let Some(sw) = &mut archive {
                    sw.push(&rel, VoiceFormat::from_path(&rel), &bytes)?;
                } else {
                    let dest = cfg.output.join(rel.replace('\\', "/"));
                    if let Some(parent) = dest.parent() {
                        fs::create_dir_all(parent)?;
                    }
                    fs::write(&dest, bytes)?;
                }
                sfx_extracted += 1;
            }
            if let Some(sw) = archive {
                sfx_packed = true;
                sfx_shards.extend((0..=sw.index).map(|i| shard_archive_path(&sw.base, i)));
                sfx_bytes = sw.finish()?;
            }
            println!(
                "[SFX] selected={requested} written={sfx_extracted} unreadable={}",
                requested - sfx_extracted
            );
        }
        PackMode::Hybrid => {
            // Hardlink (with copy fallback) base master, Fallout - Sound.bsa, and any loaded DLC Sound BSAs.
            hardlink_or_copy(&esm_path, &cfg.output.join(&plugin_name))?;
            if let Some(sound_bsa) = vfs.find_plugin("Fallout - Sound.bsa") {
                hardlink_or_copy(&sound_bsa, &cfg.output.join("Fallout - Sound.bsa"))?;
            }
            for loaded in esm.loaded_plugins.iter().skip(1) {
                let stem = Path::new(loaded)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("");
                if stem.is_empty() {
                    continue;
                }
                for cand in [
                    format!("{stem} - Sounds.bsa"),
                    format!("{stem} - Sound.bsa"),
                ] {
                    if let Some(src) = vfs.find_plugin(&cand) {
                        if let Some(fname) = src.file_name() {
                            let dest = cfg.output.join(fname);
                            if !dest.exists() {
                                hardlink_or_copy(&src, &dest)?;
                            }
                        }
                    }
                }
            }
            if cfg.include_bsa {
                for entry in fs::read_dir(&cfg.input)? {
                    let entry = entry?;
                    let p = entry.path();
                    if !p.is_file() {
                        continue;
                    }
                    let is_bsa = p
                        .extension()
                        .and_then(|e| e.to_str())
                        .map(|e| e.eq_ignore_ascii_case("bsa"))
                        .unwrap_or(false);
                    if is_bsa {
                        if let Some(fname) = p.file_name() {
                            let dest = cfg.output.join(fname);
                            if !dest.exists() {
                                hardlink_or_copy(&p, &dest)?;
                            }
                        }
                    }
                }
            }
        }
    }

    // Verify fallback audio in the finished output, including any shard limits,
    // before removing a placeholder and its paired lip from the voice plan.
    let mut candidates = scene_voice_candidates(
        &vfs,
        &esm,
        &packed_speakers,
        full_world || cfg.voice_budget_mb == Some(0),
    );
    let omitted = omit_sound_placeholders(&vfs, &esm, &mut candidates, || {
        if sfx_shards.is_empty() {
            Vfs::open(&cfg.output)
        } else {
            let mut fx = Vfs::empty();
            fx.push_extra_archive(std::sync::Arc::new(VoicePack::open_many(&sfx_shards)?));
            Ok(fx)
        }
    })?;
    println!("[voices] zero-sample placeholders with playable SOUN omitted={omitted}");
    let (voice_count, voices_bytes, lip_count, lips_bytes) = pack_scene_voices(
        &vfs,
        candidates,
        &pack_dir.join("voices.obvox"),
        &pack_dir.join("voices.oblip"),
        voice_budget,
        max_archive_bytes,
        verbose_progress,
    )?;

    let intro_video_bytes = pack_videos(cfg, &pack_dir)?;

    // 6. Write final `pack.json` manifest (including accurate packed output size).
    let mut manifest = PackManifest {
        version: PACK_SCHEMA_VERSION,
        source_plugin: plugin_name,
        mode: cfg.mode.as_str().to_string(),
        max_tex: cfg.max_tex,
        tex_format: "etc2".to_string(),
        lod_ratio: cfg.lod_ratio,
        radius: cfg.radius,
        index_bytes,
        textures_bytes,
        meshes_bytes,
        statics_bytes,
        anims_bytes,
        voices_bytes,
        lips_bytes,
        lod_bytes,
        intro_video_bytes,
        texture_count,
        mesh_count,
        static_mesh_count,
        static_instance_count: total_static_instances,
        anim_count,
        voice_count,
        lip_count,
        lod_tile_count,
        radio_count,
        loading_screen_count: esm.loading_screens.len(),
        frontend_music_count,
        music_count,
        raw_input_bytes,
        packed_output_bytes: 0,
        worlds: packed_world_names,
        loaded_plugins: esm.loaded_plugins.clone(),
        cells: packed_cells,
    };
    let manifest_path = pack_dir.join("pack.json");
    // The size field counts its own decimal digits. Account for an older
    // manifest on a repeated bake and write the final manifest only once.
    let previous = fs::metadata(&manifest_path).map_or(0, |m| m.len());
    let other_files = dir_size_bytes(&cfg.output).saturating_sub(previous);
    manifest.packed_output_bytes = total_with_size_field(other_files + manifest.to_json().len() as u64 - 1);
    manifest.write_to_file(&manifest_path)?;

    Ok(PackReport {
        manifest,
        raw_dds_bytes,
        decoded_rgba_bytes,
        etc2_rgb8_count,
        etc2_rgba8_count,
        textures_missing,
        sfx_extracted,
        sfx_packed,
        sfx_bytes,
        failed_cells,
        elapsed_secs: t_total.elapsed().as_secs_f64(),
        esm_index_secs,
        cells_secs,
        textures_secs,
    })
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct StaticMeshKey {
    model_path: String,
    alt_textures: Vec<(u16, String)>,
    lod_bucket: u8,
}

#[derive(Clone)]
struct RegisteredBatchSpec {
    texture: Option<String>,
    alpha_mode: AlphaMode,
    double_sided: bool,
    unlit: bool,
    layer: i16,
    material_key: MaterialKey,
}

#[derive(Clone)]
struct RegisteredStaticMesh {
    mesh_id: u32,
    triangle_count: usize,
    batch_specs: Vec<RegisteredBatchSpec>,
}

struct StaticMeshRegistry {
    script_textures: std::sync::Arc<openbryo_world::script::ScriptTextures>,
    writer: StaticMeshWriter,
    map: HashMap<StaticMeshKey, Option<RegisteredStaticMesh>>,
}

impl StaticMeshRegistry {
    fn create<P: AsRef<Path>>(
        path: P, script_textures: std::sync::Arc<openbryo_world::script::ScriptTextures>,
    ) -> Result<Self> {
        Ok(Self {
            script_textures,
            writer: StaticMeshWriter::create(path)?,
            map: HashMap::new(),
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn register(
        &mut self,
        vfs: &Vfs,
        nif_cache: &mut NifCache,
        model_path: &str,
        alt_textures: &[(u16, String)],
        lod_bucket: u8,
        lod_ratio: f32,
        pbr_maps: PbrMapsMode,
        needed_textures: &mut HashSet<String>,
    ) -> Result<Option<&RegisteredStaticMesh>> {
        let key = StaticMeshKey {
            model_path: model_path.to_string(),
            alt_textures: alt_textures.to_vec(),
            lod_bucket,
        };
        if !self.map.contains_key(&key) {
            let parsed_fallback;
            let nif_opt = if let Some(cached) = nif_cache.get(model_path) {
                cached.as_ref()
            } else {
                parsed_fallback = vfs
                    .read(model_path)
                    .ok()
                    .and_then(|bytes| parse_nif(&bytes).ok());
                parsed_fallback.as_ref()
            };
            let entry = if let Some(nif) = nif_opt {
                let has_bhk = nif.has_bhk;
                let collision_tris: Vec<StaticCollisionTri> = if has_bhk {
                    nif.collisions
                        .iter()
                        .filter(|c| is_solid_world_layer(c.layer))
                        .map(|c| StaticCollisionTri {
                            verts: c.verts,
                            material: c.material,
                        })
                        .collect()
                } else {
                    Vec::new()
                };
                let (orig_aabb, mut batches) = build_local_nif_batches(nif, alt_textures, &self.script_textures);
                let local_diag = if orig_aabb.is_valid() {
                    orig_aabb.max.sub(orig_aabb.min).length()
                } else {
                    0.0
                };
                for b in &mut batches {
                    optimize_local_static_batch(b, lod_bucket, lod_ratio, local_diag);
                }
                batches.retain(|b| !b.vertices.is_empty() && !b.indices.is_empty());
                if batches.is_empty() && collision_tris.is_empty() {
                    None
                } else {
                    let mut union_aabb = Aabb::EMPTY;
                    let mut specs = Vec::with_capacity(batches.len());
                    let mut tri_count = 0usize;
                    for b in &batches {
                        union_aabb.merge(b.aabb);
                        tri_count += b.indices.len() / 3;
                        if let Some(tp) = &b.texture_path {
                            needed_textures.insert(normalize_vfs_path(tp));
                        }
                        collect_material_textures(&b.material, pbr_maps, needed_textures);
                        specs.push(RegisteredBatchSpec {
                            texture: b.texture_path.clone(),
                            alpha_mode: b.alpha_mode,
                            double_sided: b.double_sided,
                            unlit: b.unlit,
                            layer: b.layer,
                            material_key: b.material.key(),
                        });
                    }
                    if !union_aabb.is_valid() {
                        for ct in &collision_tris {
                            for &v in &ct.verts {
                                union_aabb.expand(v);
                            }
                        }
                    }
                    let label = if alt_textures.is_empty() {
                        model_path.to_string()
                    } else {
                        format!("{model_path}#alt={}", alt_textures.len())
                    };
                    let mesh_id = self.writer.push_mesh(
                        label,
                        lod_bucket,
                        &StaticMesh {
                            aabb: union_aabb,
                            batches,
                            has_bhk,
                            collision_tris,
                        },
                    )?;
                    Some(RegisteredStaticMesh {
                        mesh_id,
                        triangle_count: tri_count,
                        batch_specs: specs,
                    })
                }
            } else {
                None
            };
            self.map.insert(key.clone(), entry);
        }
        Ok(self.map.get(&key).and_then(|o| o.as_ref()))
    }

    fn finish(self) -> Result<(usize, u64)> {
        let count = self.writer.len();
        let bytes = self.writer.finish()? as u64;
        Ok((count, bytes))
    }
}

struct BakedCellSummary {
    display_name: String,
    draw_calls_before: usize,
    draw_calls_after: usize,
    triangles_before: usize,
    triangles_after: usize,
    byte_len: u64,
    instance_count: usize,
}

#[allow(clippy::too_many_arguments)]
fn bake_and_write_instanced_cell(
    mut built: SceneBuildOutput,
    lod_ratio: f32,
    pbr_maps: PbrMapsMode,
    vfs: &Vfs,
    esm: &EsmIndex,
    nif_cache: &mut NifCache,
    registry: &mut StaticMeshRegistry,
    needed_textures: &mut HashSet<String>,
    needed_sfx: &mut HashSet<String>,
    needed_weapon_ids: &mut HashSet<u32>,
    needed_armor_ids: &mut HashSet<u32>,
    needed_kf_paths: &mut HashSet<String>,
    packed_speakers: &mut HashSet<(u32, bool)>,
    cell_file: &Path,
) -> Result<BakedCellSummary> {
    let opt = optimize_scene(&mut built.scene, OptimizeConfig { lod_ratio });
    let is_interior = built.scene.is_interior;

    let mut rebatch_keys: HashSet<RebatchKey> = HashSet::with_capacity(built.scene.batches.len() + 64);
    for b in &built.scene.batches {
        if b.indices.is_empty() || b.vertices.is_empty() {
            continue;
        }
        let is_prop_tier = !is_interior && b.max_draw_dist > 0.0;
        let (bx, by) =
            compute_rebatch_bucket(b.aabb.center(), is_interior, is_prop_tier, b.alpha_mode, b.layer);
        rebatch_keys.insert(RebatchKey {
            bucket_x: bx,
            bucket_y: by,
            is_prop_tier,
            texture: b.texture_path.clone(),
            alpha_mode: b.alpha_mode,
            double_sided: b.double_sided,
            unlit: b.unlit,
            layer: b.layer,
            material_key: b.material.key(),
        });
    }

    let mut static_instances = Vec::with_capacity(built.static_placements.len());
    let mut inst_tris_after = 0usize;
    for p in &built.static_placements {
        let lod_bucket = if is_interior {
            0
        } else if p.lod_tier > 0 {
            2
        } else {
            1
        };
        let Some(reg) = registry.register(
            vfs,
            nif_cache,
            &p.model_path,
            &p.alt_textures,
            lod_bucket,
            lod_ratio,
            pbr_maps,
            needed_textures,
        )? else {
            continue;
        };
        if !p.initially_disabled {
            let inst_anchor = Vec3::from_array(p.pos);
            let is_prop_tier = !is_interior && p.lod_tier > 0;
            for spec in &reg.batch_specs {
                let (bx, by) = compute_rebatch_bucket(
                    inst_anchor,
                    is_interior,
                    is_prop_tier,
                    spec.alpha_mode,
                    spec.layer,
                );
                rebatch_keys.insert(RebatchKey {
                    bucket_x: bx,
                    bucket_y: by,
                    is_prop_tier,
                    texture: spec.texture.clone(),
                    alpha_mode: spec.alpha_mode,
                    double_sided: spec.double_sided,
                    unlit: spec.unlit,
                    layer: spec.layer,
                    material_key: {
                        let mut key = spec.material_key.clone();
                        if let Some(target) = &mut key.texture_target { target.reference = p.refr_form_id; }
                        key
                    },
                });
            }
            inst_tris_after += reg.triangle_count;
        }
        static_instances.push(StaticMeshInstance {
            mesh_id: reg.mesh_id,
            refr_form_id: p.refr_form_id,
            pos: p.pos,
            rot: p.rot,
            scale: p.scale,
            lod_tier: p.lod_tier,
            collidable: p.collidable,
            initially_disabled: p.initially_disabled,
        });
    }

    let mut item_mesh_refs: HashMap<u32, WorldItemMeshRef> =
        HashMap::with_capacity(built.item_placements.len());
    let mut item_merged_dc: HashMap<u32, usize> =
        HashMap::with_capacity(built.item_placements.len());
    for ip in &built.item_placements {
        if let Some(reg) = registry.register(
            vfs,
            nif_cache,
            &ip.model_path,
            &ip.alt_textures,
            0,
            lod_ratio,
            pbr_maps,
            needed_textures,
        )? {
            item_merged_dc.insert(ip.refr_form_id, reg.batch_specs.len());
            item_mesh_refs.insert(
                ip.refr_form_id,
                WorldItemMeshRef {
                    mesh_id: reg.mesh_id,
                    rot: ip.rot,
                    scale: ip.scale,
                    max_draw_dist: ip.max_draw_dist,
                },
            );
        }
    }

    collect_scene_assets(
        &built.scene,
        esm,
        vfs,
        pbr_maps,
        needed_textures,
        needed_sfx,
        needed_weapon_ids,
        needed_armor_ids,
        needed_kf_paths,
        packed_speakers,
    );

    let dynamic_dc: usize = built.scene.actors.iter().map(|a| a.batches.len()).sum::<usize>()
        + built
            .scene
            .world_items
            .iter()
            .map(|i| item_merged_dc.get(&i.form_id).copied().unwrap_or(i.batches.len()))
            .sum::<usize>();
    let draw_calls_before = opt.draw_calls_before + built.raw_static_draw_calls;
    let draw_calls_after = rebatch_keys.len() + dynamic_dc;
    let triangles_before = opt.triangles_before + built.raw_static_triangles;
    let triangles_after = opt.triangles_after + inst_tris_after;
    built.scene.stats.draw_calls = draw_calls_after;
    built.scene.stats.total_triangles = triangles_after;

    // 100% of emit_refr collider triangles are reconstructed from `static_instances` on load.
    let byte_len = write_scene_file_with_statics(
        &built.scene,
        &static_instances,
        Some(&item_mesh_refs),
        &[],
        cell_file,
    )? as u64;

    Ok(BakedCellSummary {
        display_name: built.scene.display_name,
        draw_calls_before,
        draw_calls_after,
        triangles_before,
        triangles_after,
        byte_len,
        instance_count: static_instances.len(),
    })
}

fn resolve_cell_identity(
    esm: &EsmIndex,
    world_edid: &str,
    target: &CellTarget,
) -> Result<(String, String, bool, String, Option<(i32, i32)>)> {
    match target {
        CellTarget::Name(name) => {
            if let Some(cell) = esm.find_interior_cell(name) {
                let key = sanitize_key(&cell.edid);
                return Ok((key, cell.edid.clone(), true, String::new(), None));
            }
            if let Some((world, cell)) = esm.find_exterior_cell_by_edid(world_edid, name) {
                let (gx, gy) = cell.grid.ok_or_else(|| {
                    FormatError::InvalidData(format!("exterior cell '{name}' has no grid"))
                })?;
                let key = format!("ext_{}_{}_{}", sanitize_key(&world.edid), gx, gy);
                let edid = if !cell.edid.is_empty() {
                    cell.edid.clone()
                } else {
                    name.clone()
                };
                return Ok((key, edid, false, world.edid.clone(), Some((gx, gy))));
            }
            Err(FormatError::NotFound(format!(
                "cell '{name}' not found in ESM"
            )))
        }
        CellTarget::Grid(gx, gy) => {
            let (world, cell) = esm
                .find_exterior_cell_by_grid(world_edid, *gx, *gy)
                .ok_or_else(|| {
                    FormatError::NotFound(format!(
                        "exterior cell ({gx},{gy}) not found in '{world_edid}'"
                    ))
                })?;
            let key = format!("ext_{}_{}_{}", sanitize_key(&world.edid), gx, gy);
            let edid = if !cell.edid.is_empty() {
                cell.edid.clone()
            } else {
                format!("{gx},{gy}")
            };
            Ok((key, edid, false, world.edid.clone(), Some((*gx, *gy))))
        }
    }
}

fn sanitize_key(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect()
}

/// Returns `true` for world-space auxiliary PBR maps (`_n/_g/_m/_e`) that can safely be capped at
/// `--max-pbr-tex` (default `512`) while hero close-up assets (weapons, characters, armor, Pip-Boy)
/// keep full `--max-tex` resolution.
fn is_world_aux_pbr_tex(norm_path: &str) -> bool {
    let low = norm_path.to_ascii_lowercase();
    let is_aux = low.ends_with("_n.dds")
        || low.ends_with("_g.dds")
        || low.ends_with("_m.dds")
        || low.ends_with("_e.dds");
    if !is_aux {
        return false;
    }
    let is_hero = low.starts_with("textures\\weapons\\")
        || low.starts_with("textures\\characters\\")
        || low.starts_with("textures\\armor\\")
        || low.starts_with("textures\\pipboy3000\\");
    !is_hero
}

fn collect_material_textures(
    mat: &MaterialProps,
    pbr_maps: PbrMapsMode,
    textures: &mut HashSet<String>,
) {
    if matches!(pbr_maps, PbrMapsMode::Glow | PbrMapsMode::All) {
        if let Some(p) = &mat.glow_map {
            textures.insert(normalize_vfs_path(p));
        }
    }
    if matches!(pbr_maps, PbrMapsMode::All) {
        if let Some(p) = &mat.normal_map {
            textures.insert(normalize_vfs_path(p));
        }
        if let Some(p) = &mat.env_mask {
            textures.insert(normalize_vfs_path(p));
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn collect_scene_assets(
    scene: &Scene,
    esm: &EsmIndex,
    vfs: &Vfs,
    pbr_maps: PbrMapsMode,
    textures: &mut HashSet<String>,
    sfx: &mut HashSet<String>,
    weapon_ids: &mut HashSet<u32>,
    armor_ids: &mut HashSet<u32>,
    kf_paths: &mut HashSet<String>,
    speakers: &mut HashSet<(u32, bool)>,
) {
    for b in &scene.batches {
        if let Some(p) = &b.texture_path {
            textures.insert(normalize_vfs_path(p));
        }
        collect_material_textures(&b.material, pbr_maps, textures);
    }
    for emitter in &scene.sound_emitters {
        if let Some(sound) = esm.sounds.get(&emitter.sound_id) {
            add_sound_path(vfs, &sound.filename, 1, sfx);
        }
    }
    for sd in &scene.swing_doors {
        if let Some(p) = &sd.open_sound_path {
            sfx.insert(normalize_vfs_path(p));
        }
        if let Some(p) = &sd.close_sound_path {
            sfx.insert(normalize_vfs_path(p));
        }
        for part in &sd.parts {
            for b in &part.batches {
                if let Some(p) = &b.texture_path {
                    textures.insert(normalize_vfs_path(p));
                }
                collect_material_textures(&b.material, pbr_maps, textures);
            }
        }
    }
    for a in &scene.actors {
        speakers.insert((a.base_id, a.is_creature));
        if let Some(rig) = &a.skin_rig {
            let weapon = a.equipped_weapon_id.map(|wid| esm.weapon_anim_prefix(wid));
            let kffz = if a.is_creature {
                esm.resolve_creature_kffz(a.base_id)
            } else {
                Vec::new()
            };
            for kind in [
                ActorAnimKind::Idle,
                ActorAnimKind::Walk,
                ActorAnimKind::Run,
                ActorAnimKind::SneakIdle,
                ActorAnimKind::SneakWalk,
                ActorAnimKind::Sit,
                ActorAnimKind::Sleep,
                ActorAnimKind::Work,
                ActorAnimKind::GetUp,
                ActorAnimKind::Equip,
                ActorAnimKind::Unequip,
                ActorAnimKind::Reload,
                ActorAnimKind::Aim,
                ActorAnimKind::Attack,
                ActorAnimKind::RangedAttack,
                ActorAnimKind::HitFlinch,
                ActorAnimKind::Death,
            ] {
                for cand in openbryo_world::actors::resolve_actor_kf_candidates_ex(
                    &rig.skeleton_path,
                    a.is_creature,
                    a.is_female,
                    kind,
                    weapon,
                    &kffz,
                    &[],
                ) {
                    let norm = normalize_vfs_path(&cand);
                    if vfs.exists(&norm) {
                        kf_paths.insert(norm);
                        break;
                    }
                }
            }
        }
        for b in &a.batches {
            if let Some(p) = &b.texture_path {
                textures.insert(normalize_vfs_path(p));
            }
            collect_material_textures(&b.material, pbr_maps, textures);
        }
        for &(fid, _) in &a.loot_items {
            if esm.weapons.contains_key(&fid) {
                weapon_ids.insert(fid);
            } else if esm.armors.contains_key(&fid) {
                armor_ids.insert(fid);
            }
        }
    }
    for it in &scene.world_items {
        if esm.weapons.contains_key(&it.base_id) {
            weapon_ids.insert(it.base_id);
        } else if esm.armors.contains_key(&it.base_id) {
            armor_ids.insert(it.base_id);
        }
        for b in &it.batches {
            if let Some(p) = &b.texture_path {
                textures.insert(normalize_vfs_path(p));
            }
            collect_material_textures(&b.material, pbr_maps, textures);
        }
    }
    for tb in &scene.target_bottles {
        for b in &tb.batches {
            if let Some(p) = &b.texture_path {
                textures.insert(normalize_vfs_path(p));
            }
            collect_material_textures(&b.material, pbr_maps, textures);
        }
    }
    for d in &scene.doors {
        if let Some(p) = &d.open_sound_path {
            sfx.insert(normalize_vfs_path(p));
        }
    }
    for c in &scene.containers {
        if let Some(p) = &c.open_sound_path {
            sfx.insert(normalize_vfs_path(p));
        }
        for &(fid, _) in &c.initial_items {
            if esm.weapons.contains_key(&fid) {
                weapon_ids.insert(fid);
            } else if esm.armors.contains_key(&fid) {
                armor_ids.insert(fid);
            }
        }
    }
}

fn bake_viewmodel_mesh(
    vfs: &Vfs,
    norm_path: &str,
    pbr_maps: PbrMapsMode,
    needed_textures: &mut HashSet<String>,
) -> Option<PackedMesh> {
    let bytes = vfs.read(norm_path).ok()?;
    let nif = parse_nif_with_skeleton(
        &bytes,
        None,
        NifLoadOptions {
            skip_gore_caps: false,
            ..Default::default()
        },
    )
    .ok()?;

    let mut batches = Vec::new();
    let mut aabb = Aabb::EMPTY;
    for mesh in &nif.meshes {
        if mesh.positions.is_empty() || mesh.indices.is_empty() {
            continue;
        }
        let nlow = mesh.node_name.to_ascii_lowercase();
        if nlow.contains("projectile") || nlow.contains("muzzle") || nlow.contains("shell") {
            continue;
        }
        let tex_path = mesh.diffuse_texture.as_deref().map(normalize_vfs_path);
        if let Some(tp) = &tex_path {
            needed_textures.insert(tp.clone());
        }
        let alpha_mode = match mesh.alpha_mode {
            NifAlphaMode::Opaque => AlphaMode::Opaque,
            NifAlphaMode::AlphaTest(t) => AlphaMode::AlphaTest(t),
            NifAlphaMode::AlphaBlend => AlphaMode::AlphaBlend,
            NifAlphaMode::Additive => AlphaMode::Additive,
        };
        let mut verts = Vec::with_capacity(mesh.positions.len());
        let mut sub_aabb = Aabb::EMPTY;
        for i in 0..mesh.positions.len() {
            let p = mesh.positions[i];
            aabb.expand(p);
            sub_aabb.expand(p);
            verts.push(Vertex {
                pos: p.to_array(),
                normal: mesh.normals[i].to_array(),
                uv: mesh.uvs[i].to_array(),
                color: mesh.colors[i],
            });
        }
        let material = MaterialProps::from_nif_mesh(mesh);
        collect_material_textures(&material, pbr_maps, needed_textures);
        batches.push(MeshBatch {
            vertices: verts,
            indices: mesh.indices.clone(),
            texture_path: tex_path,
            alpha_mode,
            double_sided: mesh.double_sided,
            unlit: mesh.unlit,
            layer: 0,
            aabb: sub_aabb,
            max_draw_dist: 0.0,
            material,
        });
    }

    if batches.is_empty() || !aabb.is_valid() {
        return None;
    }
    Some(PackedMesh {
        path: norm_path.to_string(),
        aabb,
        batches,
        sighting_node: nif.sighting_node,
        projectile_node: nif.projectile_node,
        shell_casing_node: nif.shell_casing_node,
    })
}

fn add_sound_path(vfs: &Vfs, spec: &str, max_variants: usize, out: &mut HashSet<String>) {
    out.extend(vfs.sound_variants(spec, max_variants));
}

/// Placed emitters, region beds, impacts and script-driven sounds can reference any
/// SOUN. The songs directory is handled separately by the radio bundler.
fn collect_world_sfx(vfs: &Vfs, esm: &EsmIndex, limit: usize, out: &mut HashSet<String>) {
    let mut specs: Vec<_> = esm
        .sounds
        .values()
        .map(|s| s.filename.as_str())
        .filter(|p| p.starts_with("sound\\fx\\"))
        .collect();
    specs.sort_unstable();
    specs.dedup();
    let mut missing = Vec::new();
    let mut alternate = 0;
    for &spec in &specs {
        let found = vfs.sound_variants(spec, limit);
        if found.is_empty() {
            missing.push(spec);
        } else if spec.ends_with(".wav") && found[0] != spec {
            alternate += 1;
        }
        out.extend(found);
    }
    println!("[SOUN] unique FX specs={} resolved={} alternate codec={alternate} unresolved={} (up to {limit} variants)",
        specs.len(), specs.len() - missing.len(), missing.len());
    for spec in missing.iter().take(5) {
        eprintln!("[SOUN] unresolved {spec}");
    }
}

fn copy_ambient_music(input_dir: &Path, output_dir: &Path) -> Result<()> {
    let rel = "Music/LOC/DesertExploration/mus_LOC_DesExpl_Day_1Low.mp3";
    if let Some(src) = find_case_insensitive_file(input_dir, rel) {
        let dest = output_dir.join(rel);
        hardlink_or_copy(&src, &dest)?;
    }
    Ok(())
}

/// Copy front-end special music tracks (`MainTitle.mp3` and `mus_endgameslideshow.mp3`)
/// into `<output>/Music/Special/`.
fn copy_frontend_music(input_dir: &Path, output_dir: &Path) -> Result<usize> {
    let mut copied = 0usize;
    for rel in [
        "Music/Special/MainTitle.mp3",
        "Music/Special/mus_endgameslideshow.mp3",
    ] {
        if let Some(src) = find_case_insensitive_file(input_dir, rel) {
            let dest = output_dir.join(rel);
            hardlink_or_copy(&src, &dest)?;
            copied += 1;
        }
    }
    Ok(copied)
}

/// Copy optional dynamic `Data/Music/` tracks according to [`MusicPackMode`].
fn copy_music_tracks(input_dir: &Path, output_dir: &Path, mode: MusicPackMode) -> Result<usize> {
    match mode {
        MusicPackMode::None => Ok(0),
        MusicPackMode::Compact => {
            // Curated compact subset (~3–6 MiB) covering battle, settlement, exploration, and dungeon.
            const MAX_BYTES: u64 = 6 * 1024 * 1024;
            let curated = [
                "Music/BTTL/Good1/mus_BTTL_Lp_Good1_Rural_Perc.mp3",
                "Music/BTTL/Good1/mus_BTTL_Lp_Good1_Rural_Full.mp3",
                "Music/LOC/DesertSettlement/mus_LOC_DesSttl_Day_1Low.mp3",
                "Music/LOC/DesertSettlement/mus_LOC_DesSttl_Night_1Low.mp3",
                "Music/DNGN/Dungeon1/mus_DNGN_One_1Low.mp3",
                "Music/LOC/DesertExploration/mus_LOC_DesExpl_Day_1Low.mp3",
            ];
            let mut copied = 0usize;
            let mut total = 0u64;
            for rel in curated {
                if let Some(src) = find_case_insensitive_file(input_dir, rel) {
                    let sz = src.metadata().map(|m| m.len()).unwrap_or(0);
                    if total + sz > MAX_BYTES && copied > 0 {
                        continue;
                    }
                    let dest = output_dir.join(rel);
                    hardlink_or_copy(&src, &dest)?;
                    total += sz;
                    copied += 1;
                }
            }
            Ok(copied)
        }
        MusicPackMode::All => {
            let Some(music_root) = find_case_insensitive_dir(input_dir, "Music") else {
                return Ok(0);
            };
            let mut copied = 0usize;
            let mut stack = vec![(music_root, PathBuf::from("Music"))];
            while let Some((dir, rel_dir)) = stack.pop() {
                let Ok(rd) = fs::read_dir(&dir) else {
                    continue;
                };
                for entry in rd.flatten() {
                    let p = entry.path();
                    let name = entry.file_name();
                    if p.is_dir() {
                        stack.push((p, rel_dir.join(&name)));
                    } else if p.is_file() {
                        let is_audio = p
                            .extension()
                            .and_then(|e| e.to_str())
                            .map(|e| {
                                e.eq_ignore_ascii_case("mp3") || e.eq_ignore_ascii_case("ogg")
                            })
                            .unwrap_or(false);
                        if is_audio {
                            let dest = output_dir.join(&rel_dir).join(&name);
                            hardlink_or_copy(&p, &dest)?;
                            copied += 1;
                        }
                    }
                }
            }
            Ok(copied)
        }
    }
}

/// Copy Mojave radio `_mono.mp3` tracks (`compact` = 3 tracks ~6.8 MiB; `all` = all unique `_mono.mp3` across `Sound/songs/`).
fn copy_mojave_radio_tracks(input_dir: &Path, output_dir: &Path, mode: RadioPackMode) -> Result<usize> {
    if mode == RadioPackMode::All {
        let mut copied = 0usize;
        if let Some(songs_root) = find_case_insensitive_dir(input_dir, "Sound/songs") {
            let mut seen_names: HashSet<String> = HashSet::new();
            let mut stack = vec![(songs_root, PathBuf::from("Sound/songs"))];
            while let Some((dir, rel_dir)) = stack.pop() {
                let mut entries: Vec<PathBuf> = fs::read_dir(&dir)
                    .into_iter()
                    .flatten()
                    .flatten()
                    .map(|e| e.path())
                    .collect();
                entries.sort();
                for p in entries {
                    let Some(fname) = p.file_name().and_then(|n| n.to_str()) else {
                        continue;
                    };
                    if p.is_dir() {
                        stack.push((p.clone(), rel_dir.join(fname)));
                        continue;
                    }
                    let low = fname.to_ascii_lowercase();
                    if !(low.ends_with("_mono.mp3") || low.ends_with("_mono.ogg")) {
                        continue;
                    }
                    if seen_names.insert(low) {
                        let dest = output_dir.join(&rel_dir).join(fname);
                        hardlink_or_copy(&p, &dest)?;
                        copied += 1;
                    }
                }
            }
        }
        return Ok(copied);
    }
    let preferred = [
        "Sound/songs/radionv/MUS_Big_Iron_mono.mp3",
        "Sound/songs/radionv/MUS_Jingle_Jangle_Jingle_mono.mp3",
        "Sound/songs/radionv/MUS_Heartaches_by_the_Number_mono.mp3",
        "Sound/songs/radionv/MUS_Lone_Star_mono.mp3",
        "Sound/songs/radionv/MUS_Aint_That_A_Kick_In_the_Head_mono.mp3",
    ];
    let mut copied = 0usize;
    for rel in preferred {
        if copied >= 3 {
            break;
        }
        if let Some(src) = find_case_insensitive_file(input_dir, rel) {
            let dest = output_dir.join(rel);
            hardlink_or_copy(&src, &dest)?;
            copied += 1;
        }
    }
    if copied == 0 {
        // Fallback: first 3 mono/any mp3 files in Sound/songs/radionv/
        if let Some(dir) = find_case_insensitive_dir(input_dir, "Sound/songs/radionv") {
            let mut candidates: Vec<PathBuf> = fs::read_dir(&dir)
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| e.path())
                .filter(|p| {
                    p.is_file()
                        && p.extension()
                            .and_then(|e| e.to_str())
                            .map(|e| e.eq_ignore_ascii_case("mp3"))
                            .unwrap_or(false)
                })
                .collect();
            candidates.sort();
            for src in candidates.into_iter().take(3) {
                if let Some(fname) = src.file_name() {
                    let dest = output_dir.join("Sound/songs/radionv").join(fname);
                    hardlink_or_copy(&src, &dest)?;
                    copied += 1;
                }
            }
        }
    }
    Ok(copied)
}

/// Match the runtime's case-insensitive video stems. A preconverted file can be used
/// without ffmpeg, including on hosts without a Bink decoder.
fn video_inputs(root: &Path) -> Result<std::collections::BTreeMap<String, PathBuf>> {
    let mut inputs = std::collections::BTreeMap::new();
    let Some(dir) = find_case_insensitive_dir(root, "Video") else {
        return Ok(inputs);
    };
    let mut paths = Vec::new();
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        if path.is_file() && matches!(ext.as_str(), "bik" | "bk2" | "obvid") {
            paths.push((ext != "obvid", path));
        }
    }
    paths.sort();
    for (_, path) in paths {
        if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
            inputs.entry(stem.to_ascii_lowercase()).or_insert(path);
        }
    }
    Ok(inputs)
}

fn pack_videos(cfg: &PackConfig, pack_dir: &Path) -> Result<u64> {
    let mode = cfg.include_videos.unwrap_or(VideoPackMode::Intro);
    if mode == VideoPackMode::None {
        println!("[video] disabled by --include-videos none");
        return Ok(0);
    }
    let inputs = video_inputs(&cfg.input)?;
    let intro = cfg
        .intro_video
        .as_ref()
        .filter(|p| {
            if p.is_file() {
                return true;
            }
            eprintln!("[video] missing explicit intro {}", p.display());
            false
        })
        .or_else(|| {
            ["fnvintro", "intro", "falloutintrovgo"]
                .iter()
                .find_map(|s| inputs.get(*s))
        });
    if intro.is_none() {
        println!(
            "[video] no intro input found, loose movie stems={}",
            inputs.len()
        );
    }
    let mut jobs = Vec::new();
    if let Some(src) = intro {
        jobs.push((src, pack_dir.join("intro.obvid"), true));
    }
    if mode == VideoPackMode::All {
        for (stem, path) in &inputs {
            jobs.push((
                path,
                pack_dir.join("videos").join(format!("{stem}.obvid")),
                false,
            ));
        }
    }
    let mut intro_bytes = 0;
    let mut written = 0;
    let mut sidecars = 0;
    for (src, dest, is_intro) in &jobs {
        let ready = src
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("obvid"));
        let result = if !is_intro && intro_bytes > 0 && Some(*src) == intro {
            hardlink_or_copy(&pack_dir.join("intro.obvid"), dest)?;
            Ok(Some(intro_bytes))
        } else if ready {
            match ObvidReader::open(src) {
                Ok(reader) if reader.frame_count() > 0 => {
                    hardlink_or_copy(src, dest)?;
                    Ok(Some(src.metadata()?.len()))
                }
                Err(err) => Err(err),
                _ => Ok(None),
            }
        } else if !is_ffmpeg_available() {
            Err(FormatError::Unsupported("ffmpeg unavailable".into()))
        } else {
            // A previous run may have hardlinked a preconverted source here.
            if dest.is_file() {
                fs::remove_file(dest)?;
            }
            let fallback = is_intro.then_some("Music/Special/mus_endgameslideshow.mp3");
            try_transcode_intro_video(src, dest, fallback)
        };
        match result {
            Ok(Some(bytes)) => {
                written += 1;
                if *is_intro {
                    intro_bytes = bytes;
                }
                if let (Some(parent), Some(stem)) =
                    (src.parent(), src.file_stem().and_then(|s| s.to_str()))
                {
                    for suffix in ["srt", "en.srt", "zh.srt"] {
                        if let Some(sub) =
                            find_case_insensitive_file(parent, &format!("{stem}.{suffix}"))
                        {
                            hardlink_or_copy(&sub, &dest.with_extension(suffix))?;
                            sidecars += 1;
                        }
                    }
                }
            }
            Ok(None) => eprintln!("[video] no frames from {}", src.display()),
            Err(err) => eprintln!("[video] failed {}: {err}", src.display()),
        }
    }
    println!(
        "[video] output files={written}/{} subtitle files={sidecars}",
        jobs.len()
    );
    Ok(intro_bytes)
}

fn find_case_insensitive_dir(root: &Path, rel: &str) -> Option<PathBuf> {
    let mut cur = root.to_path_buf();
    for seg in rel.split('/') {
        if seg.is_empty() {
            continue;
        }
        let direct = cur.join(seg);
        if direct.is_dir() {
            cur = direct;
            continue;
        }
        let found = fs::read_dir(&cur)
            .ok()?
            .flatten()
            .map(|e| e.path())
            .find(|p| {
                p.is_dir()
                    && p.file_name()
                        .and_then(|n| n.to_str())
                        .map(|n| n.eq_ignore_ascii_case(seg))
                        .unwrap_or(false)
            })?;
        cur = found;
    }
    Some(cur)
}

fn find_case_insensitive_file(root: &Path, rel: &str) -> Option<PathBuf> {
    let direct = root.join(rel);
    if direct.is_file() {
        return Some(direct);
    }
    let parts: Vec<&str> = rel.split('/').filter(|s| !s.is_empty()).collect();
    let (fname, dirs) = parts.split_last()?;
    let dir = if dirs.is_empty() {
        root.to_path_buf()
    } else {
        find_case_insensitive_dir(root, &dirs.join("/"))?
    };
    fs::read_dir(&dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .find(|p| {
            p.is_file()
                && p.file_name()
                    .and_then(|n| n.to_str())
                    .map(|n| n.eq_ignore_ascii_case(fname))
                    .unwrap_or(false)
        })
}

/// Audio shards use the original OBVOX directory and the same suffix as voice packs.
struct AudioShards {
    base: PathBuf,
    cap: Option<u64>,
    writer: VoicePackWriter,
    directory_bytes: u64,
    index: usize,
    finished_bytes: u64,
}

impl AudioShards {
    fn create(base: PathBuf, cap: Option<u64>) -> Result<Self> {
        let writer = VoicePackWriter::create(&base)?;
        Ok(Self {
            base,
            cap,
            writer,
            directory_bytes: 0,
            index: 0,
            finished_bytes: 0,
        })
    }

    fn push(&mut self, key: &str, fmt: VoiceFormat, bytes: &[u8]) -> Result<bool> {
        // Include the key length, offset, payload size, codec and worst-case alignment.
        let row = key.len() as u64 + 4 + 8 + 4 + 1;
        let next =
            self.writer.payload_bytes() + 7 + bytes.len() as u64 + self.directory_bytes + row;
        if self.cap.is_some_and(|cap| next > cap) && !self.writer.is_empty() {
            self.index += 1;
            let writer = VoicePackWriter::create(shard_archive_path(&self.base, self.index))?;
            self.finished_bytes += std::mem::replace(&mut self.writer, writer).finish()?.1;
            self.directory_bytes = 0;
        }
        let added = self.writer.push(key, fmt, bytes)?;
        if added {
            self.directory_bytes += row;
        }
        Ok(added)
    }

    fn finish(self) -> Result<u64> {
        let bytes = self.finished_bytes + self.writer.finish()?.1;
        remove_stale_audio_shards(&self.base, self.index + 1)?;
        Ok(bytes)
    }
}

// A smaller repack must not pick up recordings from the previous, larger pack.
fn remove_stale_audio_shards(base: &Path, mut index: usize) -> Result<()> {
    while shard_archive_path(base, index).is_file() {
        fs::remove_file(shard_archive_path(base, index))?;
        index += 1;
    }
    Ok(())
}

fn shard_archive_path(base_path: &Path, shard_idx: usize) -> PathBuf {
    if shard_idx == 0 {
        return base_path.to_path_buf();
    }
    let stem = base_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("voices");
    let ext = base_path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("obvox");
    // Use `voices.2.obvox` dot notation so `game-kit-pack`'s `.openbryo/voices.` prefix routes all
    // shards into the `voices` .gzla bucket.
    base_path.with_file_name(format!("{stem}.{}.{ext}", shard_idx + 1))
}

#[derive(Clone, Eq, PartialEq, Ord, PartialOrd)]
struct VoiceCandidate {
    priority: u8,
    vt: String,
    id: u32,
    number: u8,
    path: String,
}

impl VoiceCandidate {
    fn same_line(&self, other: &Self) -> bool {
        self.id == other.id && self.vt == other.vt
    }
}

/// Join the archive directory to loaded INFO responses. A voice may be shared by many
/// actors or selected entirely through conditions, with no entry in `speaker_infos`.
fn scene_voice_candidates(
    vfs: &Vfs,
    esm: &EsmIndex,
    packed_speakers: &HashSet<(u32, bool)>,
    include_all_types: bool,
) -> Vec<VoiceCandidate> {
    let dialogue = esm.dialogue();

    // Resolve voice types for all packed speakers.
    let mut speaker_vts: Vec<(u32, String)> = Vec::new();
    let mut vt_set: HashSet<String> = HashSet::new();
    for &(base_id, is_creature) in packed_speakers {
        if let Some(vt) = esm.resolve_actor_voice_type(base_id, is_creature) {
            let vt_low = vt.to_ascii_lowercase();
            vt_set.insert(vt_low.clone());
            speaker_vts.push((base_id, vt_low));
        }
    }
    // Always include narrator & radio DJ voice types so ending slides and radio stations have clips.
    for extra_vt in [
        "maleuniquenarrator",
        "maleuniquemrnewvegas",
        "creatureuniquetabitha",
    ] {
        vt_set.insert(extra_vt.to_string());
    }
    for tx in &esm.radio_transmitters {
        if let Some(vid) = tx.voice_type_id {
            if let Some(vt) = esm.voice_types.get(&vid) {
                vt_set.insert(vt.to_ascii_lowercase());
            }
        }
    }
    if include_all_types {
        vt_set.extend(esm.voice_types.values().map(|vt| vt.to_ascii_lowercase()));
    }
    let mut speaker_matches = HashSet::new();
    for (base, vt) in &speaker_vts {
        if let Some(indices) = dialogue.speaker_infos.get(base) {
            for &idx in indices {
                speaker_matches.insert((dialogue.infos[idx].form_id, vt.as_str()));
            }
        }
    }
    let mut slots = HashMap::new();
    for (slot, plugin) in esm.loaded_plugins.iter().enumerate() {
        slots.insert(plugin.to_ascii_lowercase(), slot as u32);
    }
    // A localized master supplied by --esm may have a different filename.
    slots.entry("falloutnv.esm".to_string()).or_insert(0);
    let mut responses = HashMap::new();
    for info in &dialogue.infos {
        for i in 0..info.responses.len() {
            let number = info
                .response_numbers
                .get(i)
                .copied()
                .filter(|&n| n > 0)
                .unwrap_or((i + 1).min(255) as u8);
            responses.insert((info.form_id, number), info);
        }
    }
    let voice_map = vfs.build_voice_lookup_map(&vt_set);
    let indexed = voice_map.len();
    let mut matched = HashSet::new();
    let mut candidates = Vec::new();
    for ((plugin, vt, local, number), path) in voice_map {
        let Some(&slot) = slots.get(&plugin) else {
            continue;
        };
        let id = (slot << 24) | local;
        let Some(info) = responses.get(&(id, number)) else {
            continue;
        };
        matched.insert((id, number));
        let topic = dialogue.topics.get(&info.dial_id);
        let q = esm
            .quests
            .get(&info.quest_id)
            .map(|q| q.edid.to_ascii_lowercase())
            .unwrap_or_default();
        // Retain compact pack priorities. The remaining tiers now fill unused budget
        // with matching shared, scripted, combat and ambient lines, in stable order.
        let priority = if q == "vcg00" || q.starts_with("vcg01") || vt == "maleuniquedocmitchell" {
            0
        } else if q.starts_with("vcg02")
            || q.starts_with("vcg03")
            || q.starts_with("vms16")
            || q.starts_with("vfreeformg")
            || q.starts_with("vgs")
            || q.starts_with("gs")
            || q.contains("goodsprings")
        {
            1
        } else if topic.is_some_and(|t| t.edid.eq_ignore_ascii_case("GREETING"))
            && speaker_matches.contains(&(id, vt.as_str()))
        {
            2
        } else if topic.is_some_and(|t| t.dialogue_type == 7)
            || q.starts_with("vending")
            || q.starts_with("vdialogueendgame")
        {
            3
        } else if topic.is_some_and(|t| t.edid.eq_ignore_ascii_case("HELLO")) {
            4
        } else if speaker_matches.contains(&(id, vt.as_str())) {
            5
        } else if topic.is_some_and(|t| t.dialogue_type <= 1) {
            6
        } else {
            7
        };
        candidates.push(VoiceCandidate {
            priority,
            vt,
            id,
            number,
            path,
        });
    }
    candidates.sort_unstable();
    candidates.dedup_by(|a, b| a.same_line(b) && a.number == b.number);
    // Retain the compact pack's six early HELLO slots per voice type, then let
    // remaining barks use spare capacity after speaker-specific conversations.
    let mut hello_count = HashMap::new();
    for line in candidates.chunk_by_mut(VoiceCandidate::same_line) {
        if line[0].priority == 4 {
            let count = hello_count.entry(line[0].vt.clone()).or_insert(0);
            *count += 1;
            if *count > 6 {
                for clip in line {
                    clip.priority = 7;
                }
            }
        }
    }
    candidates.sort_unstable();
    if include_all_types {
        let mut unresolved: Vec<_> = responses.keys().filter(|&k| !matched.contains(k)).collect();
        unresolved.sort_unstable();
        println!("[voices] loaded INFO responses={} matched={} without matching recording={} (includes unvoiced text)",
            responses.len(), matched.len(), unresolved.len());
        for (id, n) in unresolved.iter().take(5) {
            println!("[voices] unresolved INFO {id:08x}:{n}");
        }
    }
    println!(
        "[voices] voice types={} indexed keys={indexed} matched clips={} paired lip files={}",
        vt_set.len(),
        candidates.len(),
        candidates
            .iter()
            .filter(|c| vfs.find_paired_lip(&c.path).is_some())
            .count()
    );
    candidates
}

/// Only inspect voice payloads with an unambiguous authored sound. Keep errors
/// and undecodable files in the archive so the full decode audit still sees them.
fn omit_sound_placeholders(
    source: &Vfs,
    esm: &EsmIndex,
    candidates: &mut Vec<VoiceCandidate>,
    open_output: impl FnOnce() -> Result<Vfs>,
) -> Result<usize> {
    let sounds: HashMap<_, _> = esm
        .dialogue()
        .infos
        .iter()
        .filter_map(|info| {
            let (number, id) = response_sound(info)?;
            Some(((info.form_id, number), &esm.sounds.get(&id)?.filename))
        })
        .collect();
    let mut placeholders = Vec::new();
    for (index, clip) in candidates.iter().enumerate() {
        let Some(spec) = sounds.get(&(clip.id, clip.number)) else {
            continue;
        };
        if source
            .read(&clip.path)
            .is_ok_and(|bytes| is_empty_vorbis(&bytes))
        {
            placeholders.push((index, *spec));
        }
    }
    if placeholders.is_empty() {
        return Ok(0);
    }
    let output = open_output()?;
    let mut omitted = 0;
    for (index, spec) in placeholders.into_iter().rev() {
        if output.sound_variants(spec, usize::MAX).iter().any(|path| {
            output.read(path).is_ok_and(|bytes| {
                game_kit_host::audio::decode_audio_auto(&bytes)
                    .is_ok_and(|clip| !clip.samples.is_empty())
            })
        }) {
            candidates.remove(index);
            omitted += 1;
        }
    }
    Ok(omitted)
}

fn pack_scene_voices(
    vfs: &Vfs,
    candidates: Vec<VoiceCandidate>,
    out_path: &Path,
    lip_out_path: &Path,
    voice_budget_bytes: usize,
    max_archive_bytes: Option<u64>,
    verbose_progress: bool,
) -> Result<(usize, u64, usize, u64)> {
    let total_candidates = candidates.len();
    let t_vox = Instant::now();
    if verbose_progress {
        println!(
            "  [voices] streaming up to {total_candidates} candidates (budget={:.1} MiB)...",
            voice_budget_bytes as f64 / (1024.0 * 1024.0),
        );
        let _ = std::io::stdout().flush();
    }

    let mut vox_writer = AudioShards::create(out_path.to_path_buf(), max_archive_bytes)?;
    let mut vox_count = 0usize;
    let mut total_payload_bytes = 0usize;
    let mut budget_skips = 0usize;
    let mut read_errors = 0usize;
    let mut missing_lips = 0usize;

    let mut lip_shard_idx = 0usize;
    let mut lip_writer: Option<LipPackWriter> = None;
    let mut lip_count = 0usize;
    let mut lips_bytes_written = 0u64;

    // Consecutive keys share the same voice type and INFO. Budget all its available
    // responses together so a size cap cannot cut the audio midway through a reply.
    let mut processed = 0;
    for line in candidates.chunk_by(VoiceCandidate::same_line) {
        processed += line.len();
        let remaining = voice_budget_bytes - total_payload_bytes;
        let bytes = line
            .iter()
            .filter_map(|clip| vfs.payload_size(&clip.path))
            .sum::<u64>();
        if remaining == 0 || bytes > remaining as u64 {
            budget_skips += line.len();
            continue;
        }
        for clip in line {
            let vfs_path = &clip.path;
            let key = make_voice_pack_key(&clip.vt, clip.id, clip.number);
            let raw = match vfs.read(vfs_path) {
                Ok(raw) if !raw.is_empty() => raw,
                _ => {
                    read_errors += 1;
                    if read_errors <= 5 {
                        eprintln!("[voices] empty or unreadable {vfs_path}");
                    }
                    continue;
                }
            };
            if raw.len() > voice_budget_bytes - total_payload_bytes {
                budget_skips += 1;
                continue;
            }
            let fmt = VoiceFormat::from_path(vfs_path);
            if vox_writer.push(&key, fmt, &raw)? {
                total_payload_bytes += raw.len();
                vox_count += 1;
            }
            if let Some(lip_path) = vfs.find_paired_lip(vfs_path) {
                match vfs.read(&lip_path).and_then(|raw| parse_fnv_lip(&raw)) {
                    Ok(track) if !track.samples.is_empty() => {
                        let encoded = track.encode_compact();
                        if let (Some(cap), Some(lw)) = (max_archive_bytes, &lip_writer) {
                            let est_table = (lw.len() as u64 + 1) * 56 + 64 * 1024;
                            if !lw.is_empty()
                                && lw.payload_bytes() + encoded.len() as u64 + est_table > cap
                            {
                                lips_bytes_written += lip_writer.take().unwrap().finish()?.1;
                                lip_shard_idx += 1;
                            }
                        }
                        if lip_writer.is_none() {
                            lip_writer = Some(LipPackWriter::create(shard_archive_path(
                                lip_out_path,
                                lip_shard_idx,
                            ))?);
                        }
                        if lip_writer.as_mut().unwrap().push(&key, &encoded)? {
                            lip_count += 1;
                        }
                    }
                    _ if vox_count - lip_count - missing_lips <= 5 => {
                        eprintln!("[lips] unreadable or invalid {lip_path}")
                    }
                    _ => {}
                }
            } else {
                missing_lips += 1;
            }
        }
        if verbose_progress && (processed % 5000 < line.len() || processed == total_candidates) {
            println!(
                "  [voices {}/{total_candidates}] kept={vox_count} ({:.1} MiB) lips={lip_count} elapsed={:.1}s",
                processed,
                total_payload_bytes as f64 / (1024.0 * 1024.0),
                t_vox.elapsed().as_secs_f64(),
            );
            let _ = std::io::stdout().flush();
        }
    }

    println!("[voices] selected={total_candidates} written={vox_count} over budget={budget_skips} empty/unreadable={read_errors}");
    println!(
        "[lips] written={lip_count} no pair={missing_lips} invalid/unreadable={}",
        vox_count - lip_count - missing_lips
    );
    let vox_bytes_written = vox_writer.finish()?;
    if let Some(lw) = lip_writer {
        let (_, last_lb) = lw.finish()?;
        lips_bytes_written += last_lb;
    }
    remove_stale_audio_shards(
        lip_out_path,
        if lip_count > 0 { lip_shard_idx + 1 } else { 0 },
    )?;
    Ok((vox_count, vox_bytes_written, lip_count, lips_bytes_written))
}

fn pack_multi_world_lod(
    vfs: &Vfs,
    esm: &EsmIndex,
    world_edids: &[String],
    anchors_by_world: &HashMap<String, Vec<(i32, i32)>>,
    mode: LodPackMode,
    max_lod_blocks_override: Option<usize>,
    out_path: &Path,
) -> Result<(usize, u64)> {
    if mode == LodPackMode::None || world_edids.is_empty() {
        return Ok((0, 0));
    }

    // Collect every distinct LOD worldspace (including WNAM parent fallback when a child
    // worldspace sets PNAM use-LOD or has no LOD NIFs of its own).
    let mut lod_worlds: Vec<(String, Vec<(i32, i32)>, bool)> = Vec::new();
    let mut seen_lod: HashMap<String, usize> = HashMap::new();
    let mut add_lod_world = |w_edid: &str, anchors: Vec<(i32, i32)>, is_small: bool| {
        let low = w_edid.trim().to_ascii_lowercase();
        if low.is_empty() {
            return;
        }
        if let Some(&idx) = seen_lod.get(&low) {
            lod_worlds[idx].1.extend(anchors);
            lod_worlds[idx].2 &= is_small;
        } else {
            let idx = lod_worlds.len();
            seen_lod.insert(low.clone(), idx);
            lod_worlds.push((low, anchors, is_small));
        }
    };

    for w_edid in world_edids {
        let low = w_edid.trim().to_ascii_lowercase();
        let anchors = anchors_by_world.get(&low).cloned().unwrap_or_default();
        let is_small = esm
            .find_world(w_edid)
            .map(|w| w.is_small_world() || w.parent_world_id.is_some())
            .unwrap_or(false);
        if let Some(wm) = esm.find_world(w_edid) {
            let designated = esm.resolve_world_lod_source(wm);
            if designated.form_id == wm.form_id && !WorldLodCatalog::discover_from_vfs(vfs, &wm.edid).is_empty() {
                add_lod_world(&wm.edid, anchors, is_small);
            } else if let Some(src) = esm.resolve_world_lod_source_with(wm, |cand| {
                !WorldLodCatalog::discover_from_vfs(vfs, &cand.edid).is_empty()
            }) {
                let mapped: Vec<(i32, i32)> = anchors
                    .into_iter()
                    .filter_map(|(gx, gy)| {
                        let xy = [gx as f32 * 4096.0, gy as f32 * 4096.0];
                        esm.project_world_pos_to_ancestor(wm, src.form_id, xy)
                            .map(|p| ((p[0] / 4096.0).floor() as i32, (p[1] / 4096.0).floor() as i32))
                    })
                    .collect();
                add_lod_world(&src.edid, mapped, src.is_small_world() || src.parent_world_id.is_some());
            }
        } else if !WorldLodCatalog::discover_from_vfs(vfs, w_edid).is_empty() {
            add_lod_world(w_edid, anchors, is_small);
        }
    }

    let mut world_inputs: Vec<LodPackWorldInput> = Vec::new();
    let mut meshes: Vec<(String, openbryo_formats::lod::LodMeshData)> = Vec::new();
    let mut tex_reqs: Vec<(String, u32)> = Vec::new();

    for (w_low, anchors, is_small) in lod_worlds {
        let catalog = WorldLodCatalog::discover_from_vfs(vfs, &w_low);
        if catalog.is_empty() {
            continue;
        }
        let eff_anchors: Vec<(i32, i32)> = if anchors.is_empty() {
            if is_small {
                vec![(0, 0)]
            } else {
                vec![(-17, 0)]
            }
        } else {
            anchors
        };
        let min_dist_to_tile = |gx: i32, gy: i32, level: u32| -> i32 {
            let x0 = gx;
            let y0 = gy;
            let x1 = gx + (level as i32) - 1;
            let y1 = gy + (level as i32) - 1;
            eff_anchors
                .iter()
                .map(|&(ax, ay)| {
                    let dx = if ax < x0 {
                        x0 - ax
                    } else if ax > x1 {
                        ax - x1
                    } else {
                        0
                    };
                    let dy = if ay < y0 {
                        y0 - ay
                    } else if ay > y1 {
                        ay - y1
                    } else {
                        0
                    };
                    dx.max(dy)
                })
                .min()
                .unwrap_or(i32::MAX)
        };

        let (l4_radius, block_radius, default_max_blocks, tex_dim_far, tex_dim_near) =
            match (mode, is_small) {
                (LodPackMode::None, _) => continue,
                (LodPackMode::Standard, false) => (20i32, 10i32, 16usize, 128u32, 64u32),
                (LodPackMode::Standard, true) => (8i32, 6i32, 8usize, 64u32, 64u32),
                (LodPackMode::High, false) => (i32::MAX, 32i32, 64usize, 128u32, 128u32),
                (LodPackMode::High, true) => (i32::MAX, 16i32, 24usize, 128u32, 64u32),
            };
        let max_blocks = max_lod_blocks_override.unwrap_or(default_max_blocks);

        let mut chosen_entries: Vec<&openbryo_formats::lod::LodTileEntry> = Vec::new();
        let mut block_candidates: Vec<(i32, &openbryo_formats::lod::LodTileEntry)> = Vec::new();
        for entry in catalog.tiles.values() {
            let k = entry.key;
            let dist = min_dist_to_tile(k.gx, k.gy, k.level);
            match k.kind {
                LodTileKind::Terrain => {
                    if k.level >= 8 || dist <= l4_radius {
                        chosen_entries.push(entry);
                    }
                }
                LodTileKind::Blocks => {
                    if k.level == 4 && dist <= block_radius {
                        block_candidates.push((dist, entry));
                    }
                }
            }
        }
        block_candidates.sort_unstable_by_key(|(d, e)| (*d, e.key));
        for (_, entry) in block_candidates.into_iter().take(max_blocks) {
            chosen_entries.push(entry);
        }
        chosen_entries.sort_unstable_by_key(|e| e.key);

        let before_count = meshes.len();
        for entry in &chosen_entries {
            if let Ok(mesh) = load_lod_tile_from_vfs(vfs, entry) {
                if let Some(dp) = &mesh.diffuse_path {
                    let dim = if entry.key.kind == LodTileKind::Blocks || entry.key.level >= 16 {
                        tex_dim_far
                    } else {
                        tex_dim_near
                    };
                    tex_reqs.push((normalize_vfs_path(dp), dim));
                }
                meshes.push((catalog.world_edid.clone(), mesh));
            }
        }
        if meshes.len() > before_count {
            world_inputs.push(LodPackWorldInput {
                world_edid: catalog.world_edid.clone(),
                settings: catalog.settings,
                buildings_diffuse: catalog.buildings_diffuse.clone(),
            });
        }
    }

    if meshes.is_empty() {
        return Ok((0, 0));
    }

    // Deduplicate textures across ALL packed worldspaces keeping the highest requested dimension.
    tex_reqs.sort_unstable_by(|a, b| a.0.cmp(&b.0).then_with(|| b.1.cmp(&a.1)));
    tex_reqs.dedup_by(|a, b| a.0 == b.0);

    let mut encoded_textures: Vec<(String, EncodedEtc2Texture)> = Vec::with_capacity(tex_reqs.len());
    for (tex_path, dim) in tex_reqs {
        if let Ok(raw) = vfs.read(&tex_path) {
            if let Ok(img) = decode_dds(&raw, dim) {
                let enc = encode_etc2_mipchain(&img.rgba, img.width, img.height, false);
                encoded_textures.push((tex_path, enc));
            }
        }
    }

    let tile_count = meshes.len();
    let written = write_lod_pack(out_path, &world_inputs, &meshes, &encoded_textures)? as u64;
    Ok((tile_count, written))
}

fn hardlink_or_copy(src: &Path, dest: &Path) -> Result<()> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    if dest.exists() {
        let _ = fs::remove_file(dest);
    }
    if fs::hard_link(src, dest).is_ok() {
        return Ok(());
    }
    fs::copy(src, dest)?;
    Ok(())
}

fn total_with_size_field(bytes_except_digits: u64) -> u64 {
    let mut total = bytes_except_digits + 1;
    loop {
        let next = bytes_except_digits + u64::from(total.ilog10()) + 1;
        if next == total {
            return total;
        }
        total = next;
    }
}

pub fn dir_size_bytes(dir: &Path) -> u64 {
    let mut total = 0u64;
    let Ok(rd) = fs::read_dir(dir) else {
        return 0;
    };
    for entry in rd.flatten() {
        let p = entry.path();
        if p.is_dir() {
            total += dir_size_bytes(&p);
        } else if let Ok(meta) = entry.metadata() {
            total += meta.len();
        }
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::PackedDataset;

    fn sub(sig: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(sig);
        out.extend_from_slice(&(data.len() as u16).to_le_bytes());
        out.extend_from_slice(data);
        out
    }

    fn rec(sig: &[u8; 4], form_id: u32, body: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(sig);
        out.extend_from_slice(&(body.len() as u32).to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&form_id.to_le_bytes());
        out.extend_from_slice(&0u64.to_le_bytes());
        out.extend_from_slice(body);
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
    #[ignore = "requires OPENBRYO_SOURCE_DATA and OPENBRYO_DATA with matching voice/SFX data"]
    fn only_verified_sound_placeholders_leave_the_voice_and_lip_plan() {
        let raw = Vfs::open(std::env::var_os("OPENBRYO_SOURCE_DATA").unwrap()).unwrap();
        let root = PathBuf::from(std::env::var_os("OPENBRYO_DATA").unwrap());
        let pack = PackedDataset::try_open(root).unwrap().unwrap();
        let esm = pack.load_esm_index().unwrap();
        let mut candidates = scene_voice_candidates(&raw, &esm, &HashSet::new(), true);
        let original = candidates.len();
        let lips = |clips: &[VoiceCandidate]| {
            clips
                .iter()
                .filter(|c| raw.find_paired_lip(&c.path).is_some())
                .count()
        };
        let original_lips = lips(&candidates);
        // A source sound alone is insufficient. It must survive the chosen pack.
        assert_eq!(
            omit_sound_placeholders(&raw, &esm, &mut candidates, || Ok(Vfs::empty())).unwrap(),
            0
        );
        let omitted = omit_sound_placeholders(&raw, &esm, &mut candidates, || {
            let mut fx = Vfs::empty();
            pack.attach_to_vfs(&mut fx);
            Ok(fx)
        })
        .unwrap();
        assert!(omitted > 0, "fixture lacks playable sound-only replies");
        assert_eq!(candidates.len() + omitted, original);
        println!("verified placeholders={omitted}, planned voices {original} -> {}, paired lips {original_lips} -> {}", candidates.len(), lips(&candidates));
        assert_eq!(
            omit_sound_placeholders(&raw, &esm, &mut candidates, || panic!(
                "no more empty replies"
            ))
            .unwrap(),
            0
        );
    }

    #[test]
    fn full_voice_plan_matches_shared_responses_and_respects_the_budget() {
        use crate::obvox::VoicePack;
        let root = std::env::temp_dir().join(format!("openbryo_shared_{}", std::process::id()));
        let input = root.join("data");
        let vt = input.join("sound/voice/base.esm/shared");
        fs::create_dir_all(&vt).unwrap();
        let topic = rec(b"DIAL", 10, &sub(b"EDID", b"topic\0"));
        let mut body = Vec::new();
        for number in [1, 4] {
            let mut trdt = [0; 20];
            trdt[12] = number;
            body.extend(sub(b"TRDT", &trdt));
            body.extend(sub(b"NAM1", b"test\0"));
        }
        let group = grup(&10u32.to_le_bytes(), 7, &rec(b"INFO", 11, &body));
        let master = input.join("base.esm");
        fs::write(
            &master,
            [
                rec(b"TES4", 0, &[]),
                grup(b"VTYP", 0, &rec(b"VTYP", 9, &sub(b"EDID", b"Shared\0"))),
                grup(b"DIAL", 0, &[topic, group].concat()),
            ]
            .concat(),
        )
        .unwrap();
        for number in [1, 2, 4] {
            fs::write(vt.join(format!("prefix_0000000b_{number}.ogg")), b"OggS").unwrap();
        }
        fs::write(vt.join("prefix_0000000b_4.lip"), b"invalid").unwrap();
        let esm = EsmIndex::open(master).unwrap();
        let vfs = Vfs::open(&input).unwrap();
        let candidates = scene_voice_candidates(&vfs, &esm, &HashSet::new(), true);
        assert_eq!(candidates.len(), 2);
        let vox = root.join("voices.obvox");
        let lips = root.join("voices.oblip");
        let pack = |budget| {
            pack_scene_voices(
                &vfs,
                candidates.clone(),
                &vox,
                &lips,
                budget,
                Some(75),
                false,
            )
            .unwrap()
        };
        let (count, _, tracks, _) = pack(8);
        assert_eq!((count, tracks), (2, 0));
        let shard = shard_archive_path(&vox, 1);
        let reader = VoicePack::open_many(&[&vox, &shard]).unwrap();
        assert!(reader.contains_voice("Shared", 11, 1));
        assert!(!reader.contains_voice("Shared", 11, 2));
        assert!(reader.contains_voice("Shared", 11, 4));
        drop(reader);
        assert_eq!(
            pack(5).0,
            0,
            "a budget for one of two clips must not split the line"
        );
        assert_eq!(pack(3).0, 0);
        assert!(!shard.exists());
        assert!(VoicePack::open(&vox).unwrap().is_empty());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn preconverted_video_keeps_localized_subtitles_and_intro_alias() {
        use crate::obvid::{ObvidAudioKind, ObvidWriter};
        let root = std::env::temp_dir().join(format!("openbryo_movie_{}", std::process::id()));
        let dir = root.join("data/vIdEo");
        let movie = dir.join("Intro.OBVID");
        let mut writer =
            ObvidWriter::create(&movie, 2, 2, 12, 1, ObvidAudioKind::None, String::new()).unwrap();
        writer.push_rgb24_frame(&[0; 12]).unwrap();
        let bytes = writer.finish(None).unwrap();
        fs::write(dir.join("intro.ZH.SRT"), b"test").unwrap();
        fs::write(dir.join("intro.bik"), b"invalid").unwrap();
        let mut cfg = PackConfig::with_defaults(root.join("data"), root.join("out"));
        cfg.include_videos = Some(VideoPackMode::All);
        assert_eq!(pack_videos(&cfg, &cfg.output).unwrap(), bytes);
        for stem in ["intro", "videos/intro"] {
            let path = cfg.output.join(stem);
            assert_eq!(
                ObvidReader::open(path.with_extension("obvid"))
                    .unwrap()
                    .frame_count(),
                1
            );
            assert_eq!(fs::read(path.with_extension("zh.srt")).unwrap(), b"test");
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn pack_total_includes_its_own_decimal_digits() {
        for (base, expected) in [(0, 1), (9, 11), (98, 101), (4_119_350_062, 4_119_350_072)] {
            assert_eq!(total_with_size_field(base), expected);
        }
    }

    #[test]
    fn pack_standalone_v9_bakes_gb18030_chinese_esp_plugin_overrides() {
        let to_gbk = |s: &str| -> Vec<u8> {
            let mut v = encoding_rs::GB18030.encode(s).0.into_owned();
            v.push(0);
            v
        };

        let root = std::env::temp_dir().join(format!(
            "openbryo_pack_esp_zh_test_{}",
            std::process::id()
        ));
        let in_dir = root.join("raw");
        let out_dir = root.join("packed");
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&in_dir).unwrap();

        // Synthetic FalloutNV.esm with 1 interior cell, Doc Mitchell, 9mm Pistol, VCG01, DIAL/INFO, MESG
        let mut esm = Vec::new();
        esm.extend_from_slice(&rec(b"TES4", 0, &[]));
        esm.extend_from_slice(&grup(
            b"NPC_",
            0,
            &rec(
                b"NPC_",
                0x0010_4C0C,
                &[sub(b"EDID", b"DocMitchell\0"), sub(b"FULL", b"Doc Mitchell\0")].concat(),
            ),
        ));
        esm.extend_from_slice(&grup(
            b"WEAP",
            0,
            &rec(
                b"WEAP",
                0x000E_3778,
                &[sub(b"EDID", b"WeapNV9mmPistol\0"), sub(b"FULL", b"9mm Pistol\0")].concat(),
            ),
        ));
        esm.extend_from_slice(&grup(
            b"QUST",
            0,
            &rec(
                b"QUST",
                0x0010_4C1C,
                &[
                    sub(b"EDID", b"VCG01\0"),
                    sub(b"FULL", b"Ain't That a Kick in the Head\0"),
                    sub(b"QOBJ", &10i32.to_le_bytes()),
                    sub(b"NNAM", b"Talk to Doc Mitchell.\0"),
                ]
                .concat(),
            ),
        ));
        let mut ctda_doc = vec![0u8; 24];
        ctda_doc[4..8].copy_from_slice(&1.0f32.to_le_bytes());
        ctda_doc[8..10].copy_from_slice(&72u16.to_le_bytes()); // GetIsID
        ctda_doc[12..16].copy_from_slice(&0x0010_4C0Cu32.to_le_bytes());
        let dial_rec = rec(
            b"DIAL",
            0x0010_5000,
            &[sub(b"EDID", b"GREETING\0"), sub(b"FULL", b"Greeting\0"), sub(b"DATA", &[0, 2])].concat(),
        );
        let info_rec = rec(
            b"INFO",
            0x0010_5001,
            &[
                sub(b"QSTI", &0x0010_4C1Cu32.to_le_bytes()),
                sub(b"NAM1", b"Easy now, you're awake.\0"),
                sub(b"CTDA", &ctda_doc),
            ]
            .concat(),
        );
        esm.extend_from_slice(&grup(
            b"DIAL",
            0,
            &[dial_rec, grup(&0x0010_5000u32.to_le_bytes(), 7, &info_rec)].concat(),
        ));
        esm.extend_from_slice(&grup(
            b"MESG",
            0,
            &rec(
                b"MESG",
                0x0010_6000,
                &[
                    sub(b"EDID", b"VCG01PipBoyMsg\0"),
                    sub(b"FULL", b"Pip-Boy 3000\0"),
                    sub(b"DESC", b"Added Pip-Boy 3000.\0"),
                    sub(b"DNAM", &1u32.to_le_bytes()),
                ]
                .concat(),
            ),
        ));
        let cell_rec = rec(
            b"CELL",
            0x0010_4C00,
            &[
                sub(b"EDID", b"GSDocMitchellHouse\0"),
                sub(b"FULL", b"Doc Mitchell's House\0"),
                sub(b"DATA", &[0x01u8]),
            ]
            .concat(),
        );
        let cell_children = grup(&0x0010_4C00u32.to_le_bytes(), 6, &grup(&0x0010_4C00u32.to_le_bytes(), 8, &[]));
        esm.extend_from_slice(&grup(b"CELL", 0, &[cell_rec, cell_children].concat()));
        fs::write(in_dir.join("FalloutNV.esm"), &esm).unwrap();

        // Synthetic GB18030 Chinese `.esp` translation patch
        let mut esp = Vec::new();
        esp.extend_from_slice(&rec(b"TES4", 0, &sub(b"MAST", b"FalloutNV.esm\0")));
        esp.extend_from_slice(&grup(
            b"NPC_",
            0,
            &rec(b"NPC_", 0x0010_4C0C, &sub(b"FULL", &to_gbk("米切尔医生"))),
        ));
        esp.extend_from_slice(&grup(
            b"WEAP",
            0,
            &rec(b"WEAP", 0x000E_3778, &sub(b"FULL", &to_gbk("9毫米手枪"))),
        ));
        esp.extend_from_slice(&grup(
            b"QUST",
            0,
            &rec(
                b"QUST",
                0x0010_4C1C,
                &[
                    sub(b"FULL", &to_gbk("当头一棒")),
                    sub(b"QOBJ", &10i32.to_le_bytes()),
                    sub(b"NNAM", &to_gbk("与米切尔医生交谈。")),
                ]
                .concat(),
            ),
        ));
        let dial_zh = rec(b"DIAL", 0x0010_5000, &sub(b"FULL", &to_gbk("问候")));
        let info_zh = rec(b"INFO", 0x0010_5001, &sub(b"NAM1", &to_gbk("放轻松，你终于醒了。")));
        esp.extend_from_slice(&grup(
            b"DIAL",
            0,
            &[dial_zh, grup(&0x0010_5000u32.to_le_bytes(), 7, &info_zh)].concat(),
        ));
        esp.extend_from_slice(&grup(
            b"MESG",
            0,
            &rec(
                b"MESG",
                0x0010_6000,
                &[
                    sub(b"FULL", &to_gbk("哔哔小子 3000")),
                    sub(b"DESC", &to_gbk("已获得哔哔小子 3000。")),
                ]
                .concat(),
            ),
        ));
        esp.extend_from_slice(&grup(
            b"CELL",
            0,
            &rec(b"CELL", 0x0010_4C00, &sub(b"FULL", &to_gbk("米切尔医生的家"))),
        ));
        let esp_path = root.join("FNV_ZH_Synthetic.esp");
        fs::write(&esp_path, &esp).unwrap();

        let mut cfg = PackConfig::with_defaults(in_dir.clone(), out_dir.clone());
        cfg.mode = PackMode::Standalone;
        cfg.cells = vec!["GSDocMitchellHouse".to_string()];
        cfg.plugins = vec![esp_path];

        let report = run_pack(&cfg).unwrap();
        assert_eq!(report.manifest.version, crate::PACK_SCHEMA_VERSION);
        assert_eq!(report.manifest.packed_output_bytes, dir_size_bytes(&cfg.output));
        assert!(!out_dir.join("FalloutNV.esm").exists());
        assert!(!out_dir.join("FNV_ZH_Synthetic.esp").exists());

        // Verify .obcell on disk starts with OBC9 zlib header
        let cell_key = &report.manifest.cells[0].key;
        let cell_bytes = fs::read(out_dir.join(format!(".openbryo/cells/{cell_key}.obcell"))).unwrap();
        assert_eq!(&cell_bytes[0..4], b"OBC9");

        // Reopen Standalone PackedData v9 and confirm ALL Chinese .esp overrides survived!
        let ds = PackedDataset::try_open(&out_dir).unwrap().unwrap();
        let packed_esm = ds.load_esm_index().unwrap();
        assert_eq!(packed_esm.npcs[&0x0010_4C0C].full_name, "米切尔医生");
        assert_eq!(packed_esm.weapons[&0x000E_3778].full_name, "9毫米手枪");
        assert_eq!(packed_esm.quests[&0x0010_4C1C].full_name, "当头一棒");
        assert_eq!(packed_esm.dialogue().infos[0].responses[0], "放轻松，你终于醒了。");
        assert_eq!(packed_esm.messages[&0x0010_6000].title, "哔哔小子 3000");

        let packed_scene = ds
            .try_load_scene("WastelandNV", &CellTarget::Name("GSDocMitchellHouse".into()))
            .unwrap()
            .unwrap();
        assert_eq!(packed_scene.display_name, "米切尔医生的家");

        // Also verify `--esm <OVERRIDE.esm>` replaces `<input>/FalloutNV.esm` while still using `<input>`!
        let zh_esm_path = root.join("zh_override.esm");
        let mut zh_esm = Vec::new();
        zh_esm.extend_from_slice(&rec(b"TES4", 0, &[]));
        zh_esm.extend_from_slice(&grup(
            b"NPC_",
            0,
            &rec(
                b"NPC_",
                0x0010_4C0C,
                &[
                    sub(b"EDID", b"DocMitchell\0"),
                    sub(b"FULL", "米切尔医生\0".as_bytes()),
                ]
                .concat(),
            ),
        ));
        zh_esm.extend_from_slice(&grup(
            b"WEAP",
            0,
            &rec(
                b"WEAP",
                0x000E_3778,
                &[
                    sub(b"EDID", b"WeapNV9mmPistol\0"),
                    sub(b"FULL", "9毫米手枪\0".as_bytes()),
                ]
                .concat(),
            ),
        ));
        zh_esm.extend_from_slice(&grup(
            b"CELL",
            0,
            &rec(
                b"CELL",
                0x0010_4C00,
                &[
                    sub(b"EDID", b"GSDocMitchellHouse\0"),
                    sub(b"FULL", "米切尔诊所\0".as_bytes()),
                    sub(b"DATA", &[1u8]),
                ]
                .concat(),
            ),
        ));
        fs::write(&zh_esm_path, &zh_esm).unwrap();

        let out_dir_ov = root.join("PackedOutOverride");
        let mut cfg_ov = PackConfig::with_defaults(in_dir.clone(), out_dir_ov.clone());
        cfg_ov.mode = PackMode::Standalone;
        cfg_ov.cells = vec!["GSDocMitchellHouse".to_string()];
        cfg_ov.esm_override = Some(zh_esm_path);
        let _rep_ov = run_pack(&cfg_ov).unwrap();
        let ds_ov = PackedDataset::try_open(&out_dir_ov).unwrap().unwrap();
        let esm_ov = ds_ov.load_esm_index().unwrap();
        assert_eq!(esm_ov.npcs[&0x0010_4C0C].full_name, "米切尔医生");
        assert_eq!(esm_ov.weapons[&0x000E_3778].full_name, "9毫米手枪");
        let scene_ov = ds_ov
            .try_load_scene("WastelandNV", &CellTarget::Name("GSDocMitchellHouse".into()))
            .unwrap()
            .unwrap();
        assert_eq!(scene_ov.display_name, "米切尔诊所");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn pack_v13_presets_and_per_tile_exterior_roundtrip() {
        let root = std::env::temp_dir().join(format!(
            "openbryo_pack_v13_tiles_{}",
            std::process::id()
        ));
        let in_dir = root.join("raw");
        let out_dir = root.join("packed");
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&in_dir).unwrap();

        // Synthetic ESM with WastelandNV + 3 map markers + 3×3 exterior cells + 1 interior
        let mut esm = Vec::new();
        esm.extend_from_slice(&rec(b"TES4", 0, &[]));
        let int_cell = rec(
            b"CELL",
            0x000D_70E2,
            &[
                sub(b"EDID", b"PrimmNashResidence\0"),
                sub(b"FULL", "纳什住宅\0".as_bytes()),
                sub(b"DATA", &[0x01u8]),
            ]
            .concat(),
        );
        esm.extend_from_slice(&grup(b"CELL", 0, &int_cell));

        let mk_marker = |fid: u32, edid: &str, full: &str, gx: i32, gy: i32| -> Vec<u8> {
            let mut d = [0u8; 24];
            d[0..4].copy_from_slice(&((gx as f32 + 0.5) * 4096.0).to_le_bytes());
            d[4..8].copy_from_slice(&((gy as f32 + 0.5) * 4096.0).to_le_bytes());
            d[8..12].copy_from_slice(&6000.0f32.to_le_bytes());
            rec(
                b"REFR",
                fid,
                &[
                    sub(b"EDID", format!("{edid}\0").as_bytes()),
                    sub(b"NAME", &0x0000_0010u32.to_le_bytes()),
                    sub(b"XMRK", &[]),
                    sub(b"FNAM", &[0x03u8]),
                    sub(b"FULL", format!("{full}\0").as_bytes()),
                    sub(b"TNAM", &1u16.to_le_bytes()),
                    sub(b"DATA", &d),
                ]
                .concat(),
            )
        };
        let p_refrs = [
            mk_marker(0x000C_DF51, "Goodsprings", "好泉镇", -18, 0),
            mk_marker(0x000C_DF46, "PrimmMapMarker", "普里姆", -17, -1),
        ]
        .concat();
        let p_cell = rec(b"CELL", 0x000D_A727, &sub(b"DATA", &[0u8]));
        let p_g6 = grup(
            &0x000D_A727u32.to_le_bytes(),
            6,
            &grup(&0x000D_A727u32.to_le_bytes(), 8, &p_refrs),
        );
        let mut ext_cells_bytes = Vec::new();
        let mut cid = 0x000E_0001u32;
        for gy in -2i32..=1 {
            for gx in -19i32..=-16 {
                let mut xclc = [0u8; 12];
                xclc[0..4].copy_from_slice(&gx.to_le_bytes());
                xclc[4..8].copy_from_slice(&gy.to_le_bytes());
                let ed = if gx == -18 && gy == 0 {
                    "Goodsprings\0".as_bytes()
                } else {
                    b"\0"
                };
                let c_rec = rec(
                    b"CELL",
                    cid,
                    &[sub(b"EDID", ed), sub(b"XCLC", &xclc)].concat(),
                );
                let c_g6 = grup(
                    &cid.to_le_bytes(),
                    6,
                    &grup(&cid.to_le_bytes(), 9, &[]),
                );
                ext_cells_bytes.extend_from_slice(&c_rec);
                ext_cells_bytes.extend_from_slice(&c_g6);
                cid += 1;
            }
        }
        let wrld = rec(
            b"WRLD",
            0x000D_A726,
            &[sub(b"EDID", b"WastelandNV\0"), sub(b"FULL", b"Mojave\0")].concat(),
        );
        let wrld_ch = grup(
            &0x000D_A726u32.to_le_bytes(),
            1,
            &[p_cell, p_g6, grup(&[0, 0, 0, 0], 4, &ext_cells_bytes)].concat(),
        );
        esm.extend_from_slice(&grup(b"WRLD", 0, &[wrld, wrld_ch].concat()));
        fs::write(in_dir.join("FalloutNV.esm"), &esm).unwrap();

        let esm_idx = EsmIndex::open_at_path(in_dir.join("FalloutNV.esm")).unwrap();
        let plan_route = enumerate_preset_plan(&esm_idx, "WastelandNV", PackPreset::MojaveRoute, true);
        assert_eq!(plan_route.interior_cells, vec!["PrimmNashResidence"]);
        assert!(plan_route.exterior_tiles.contains(&(-18, 0)));
        assert!(plan_route.exterior_tiles.contains(&(-17, -1)));

        let plan_all = enumerate_preset_plan(&esm_idx, "WastelandNV", PackPreset::MojaveAll, true);
        assert_eq!(plan_all.exterior_tiles.len(), 16);
        assert_eq!(plan_all.interior_cells.len(), 1);

        let mut cfg = PackConfig::with_defaults(in_dir.clone(), out_dir.clone());
        cfg.mode = PackMode::Standalone;
        cfg.preset = PackPreset::MojaveRoute;
        cfg.per_tile = true;
        let rep = run_pack(&cfg).unwrap();
        assert_eq!(rep.manifest.version, crate::PACK_SCHEMA_VERSION);

        let ds = PackedDataset::try_open(&out_dir).unwrap().unwrap();
        assert!(ds.has_individual_tiles("WastelandNV"));
        assert!(ds.find_exterior_tile("WastelandNV", -18, 0).is_some());
        assert!(out_dir
            .join(".openbryo/cells/tile_wastelandnv_-18_0.obcell")
            .is_file());
        let tile = ds.load_exterior_tile("WastelandNV", -18, 0).unwrap().unwrap();
        assert!(!tile.is_interior);

        let loaded_esm = ds.load_esm_index().unwrap();
        assert_eq!(loaded_esm.map_markers.len(), 2);
        assert_eq!(loaded_esm.map_markers[1].full_name, "普里姆");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn pack_plan_populated_only_and_bounds_filtering() {
        let root = std::env::temp_dir().join(format!(
            "openbryo_pack_plan_filter_test_{}",
            std::process::id()
        ));
        let in_dir = root.join("raw");
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&in_dir).unwrap();

        let make_refr = |fid: u32, x: f32, y: f32| -> Vec<u8> {
            let mut data = Vec::new();
            for v in [x, y, 0.0f32, 0.0, 0.0, 0.0] {
                data.extend_from_slice(&v.to_le_bytes());
            }
            rec(
                b"REFR",
                fid,
                &[sub(b"NAME", &0x0001_0001u32.to_le_bytes()), sub(b"DATA", &data)].concat(),
            )
        };

        let mut esm = Vec::new();
        esm.extend_from_slice(&rec(b"TES4", 0, &[]));
        esm.extend_from_slice(&grup(
            b"STAT",
            0,
            &rec(b"STAT", 0x0001_0001, &sub(b"EDID", b"TestRock\0")),
        ));

        // 1 persistent REFR located inside grid (-16, 0)
        let pers_refr = make_refr(0x0002_0001, -15.5 * 4096.0, 0.5 * 4096.0);
        let p_cell = rec(b"CELL", 0x0005_0001, &[]);
        let p_g6 = grup(
            &0x0005_0001u32.to_le_bytes(),
            6,
            &grup(&0x0005_0001u32.to_le_bytes(), 8, &pers_refr),
        );

        // 4x4 exterior grid: x in -19..=-16, y in -2..=1 (16 cells total)
        // Populate 3 cells via local temp REFRs: (-18,0), (-18,-1), (-17,-1)
        let local_pop = [(-18, 0), (-18, -1), (-17, -1)];
        let mut ext_cells = Vec::new();
        let mut cid = 0x0006_0000u32;
        let mut rfid = 0x0007_0000u32;
        for gy in -2..=1i32 {
            for gx in -19..=-16i32 {
                let xclc = [gx.to_le_bytes(), gy.to_le_bytes()].concat();
                let c_rec = rec(b"CELL", cid, &sub(b"XCLC", &xclc));
                let temp_children = if local_pop.contains(&(gx, gy)) {
                    rfid += 1;
                    make_refr(rfid, (gx as f32 + 0.5) * 4096.0, (gy as f32 + 0.5) * 4096.0)
                } else {
                    // Empty border cell containing only a LAND record
                    rec(b"LAND", cid + 0x1000, &[])
                };
                let c_g6 = grup(
                    &cid.to_le_bytes(),
                    6,
                    &grup(&cid.to_le_bytes(), 9, &temp_children),
                );
                ext_cells.extend_from_slice(&c_rec);
                ext_cells.extend_from_slice(&c_g6);
                cid += 1;
            }
        }
        let wrld = rec(b"WRLD", 0x000D_A726, &sub(b"EDID", b"WastelandNV\0"));
        let wrld_ch = grup(
            &0x000D_A726u32.to_le_bytes(),
            1,
            &[p_cell, p_g6, grup(&[0, 0, 0, 0], 4, &ext_cells)].concat(),
        );
        esm.extend_from_slice(&grup(b"WRLD", 0, &[wrld, wrld_ch].concat()));
        let esm_path = in_dir.join("FalloutNV.esm");
        fs::write(&esm_path, &esm).unwrap();

        let idx = EsmIndex::open_at_path(&esm_path).unwrap();
        let w = idx.find_world("WastelandNV").unwrap();
        assert_eq!(w.cells.len(), 16);
        assert_eq!(w.cells[w.grid_index[&(-18, 0)]].ref_count, 1);
        assert_eq!(w.cells[w.grid_index[&(-16, 0)]].ref_count, 1);
        assert_eq!(w.cells[w.grid_index[&(-19, -2)]].ref_count, 0);

        // Default mojave-all enables populated-only (4 of 16 kept, 12 empty skipped).
        let plan_pop = enumerate_preset_plan_with_options(
            &idx,
            "WastelandNV",
            PackPreset::MojaveAll,
            true,
            PackPlanOptions::default(),
        );
        assert!(plan_pop.populated_only);
        assert_eq!(plan_pop.total_exterior_candidates, 16);
        assert_eq!(plan_pop.populated_exterior_count, 4);
        assert_eq!(plan_pop.skipped_empty_exterior, 12);
        assert_eq!(
            plan_pop.exterior_tiles,
            vec![(-18, -1), (-18, 0), (-17, -1), (-16, 0)]
        );

        // --include-empty restores all 16.
        let plan_all = enumerate_preset_plan_with_options(
            &idx,
            "WastelandNV",
            PackPreset::MojaveAll,
            true,
            PackPlanOptions {
                populated_only: Some(false),
                bounds: None,
            },
        );
        assert_eq!(plan_all.exterior_tiles.len(), 16);
        assert_eq!(plan_all.skipped_empty_exterior, 0);

        // --bounds clips cleanly both with populated-only and with include-empty.
        let plan_bounds_pop = enumerate_preset_plan_with_options(
            &idx,
            "WastelandNV",
            PackPreset::MojaveAll,
            true,
            PackPlanOptions {
                populated_only: None,
                bounds: Some((-18, -17, -1, 0)),
            },
        );
        assert_eq!(plan_bounds_pop.skipped_out_of_bounds, 12);
        assert_eq!(plan_bounds_pop.skipped_empty_exterior, 1);
        assert_eq!(
            plan_bounds_pop.exterior_tiles,
            vec![(-18, -1), (-18, 0), (-17, -1)]
        );

        // Verify obidx v17 persists ref_count faithfully.
        let obidx_bytes = crate::obidx::encode_esm_index(&idx);
        let dec_idx = crate::obidx::decode_esm_index(&obidx_bytes, esm_path).unwrap();
        let plan_from_obidx = enumerate_preset_plan_with_options(
            &dec_idx,
            "WastelandNV",
            PackPreset::MojaveAll,
            true,
            PackPlanOptions::default(),
        );
        assert_eq!(plan_from_obidx.exterior_tiles, plan_pop.exterior_tiles);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn multi_world_plan_all_worlds_excludes_test_and_empty_tiles() {
        let root = std::env::temp_dir().join(format!("openbryo_mw_plan_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let make_cell = |fid: u32, gx: i32, gy: i32, pop: bool| -> Vec<u8> {
            let mut xclc = Vec::new();
            xclc.extend_from_slice(&gx.to_le_bytes());
            xclc.extend_from_slice(&gy.to_le_bytes());
            xclc.extend_from_slice(&0u32.to_le_bytes());
            let mut out = rec(b"CELL", fid, &sub(b"XCLC", &xclc));
            if pop {
                let r = rec(b"REFR", fid + 0x100, &sub(b"NAME", &1u32.to_le_bytes()));
                out.extend_from_slice(&grup(&fid.to_le_bytes(), 6, &grup(&fid.to_le_bytes(), 9, &r)));
            }
            out
        };
        let mut esm = rec(b"TES4", 0, &[]);
        let wrlds = [
            rec(b"WRLD", 0x10, &sub(b"EDID", b"MainWorld\0")),
            grup(&0x10u32.to_le_bytes(), 1, &grup(&[0, 0, 0, 0], 4, &[make_cell(0x100, 0, 0, true), make_cell(0x101, 1, 0, true), make_cell(0x102, 2, 0, false)].concat())),
            rec(b"WRLD", 0x20, &[sub(b"EDID", b"CityWorld\0"), sub(b"WNAM", &0x10u32.to_le_bytes()), sub(b"DATA", &[1])].concat()),
            grup(&0x20u32.to_le_bytes(), 1, &grup(&[0, 0, 0, 0], 4, &[make_cell(0x200, 0, 0, true), make_cell(0x201, 0, 1, false)].concat())),
            rec(b"WRLD", 0x30, &sub(b"EDID", b"TestMap01\0")),
            grup(&0x30u32.to_le_bytes(), 1, &grup(&[0, 0, 0, 0], 4, &make_cell(0x300, 0, 0, true))),
            rec(b"WRLD", 0x40, &sub(b"EDID", b"FXDummyWorld\0")),
            grup(&0x40u32.to_le_bytes(), 1, &grup(&[0, 0, 0, 0], 4, &make_cell(0x400, 0, 0, true))),
            rec(b"WRLD", 0x50, &[sub(b"EDID", b"MainWorldmini\0"), sub(b"WNAM", &0x10u32.to_le_bytes()), sub(b"DATA", &[1])].concat()),
            grup(&0x50u32.to_le_bytes(), 1, &grup(&[0, 0, 0, 0], 4, &make_cell(0x500, 0, 0, true))),
        ]
        .concat();
        esm.extend_from_slice(&grup(b"WRLD", 0, &wrlds));
        let esm_path = root.join("mw.esm");
        fs::write(&esm_path, &esm).unwrap();
        let idx = EsmIndex::open_at_path(&esm_path).unwrap();

        let plan = enumerate_multi_world_plan(&idx, &[], true, PackPreset::AllWorlds, true, PackPlanOptions::default());
        assert_eq!(plan.worlds, vec!["MainWorld".to_string(), "CityWorld".to_string(), "MainWorldmini".to_string()]);
        assert_eq!(plan.total_exterior_tiles(), 4); // 2 in MainWorld + 1 in CityWorld + 1 in MainWorldmini
        assert_eq!(plan.skipped_empty_exterior, 2);

        let _ = fs::remove_dir_all(&root);
    }
}
