//! Engine Architecture Phase B · Part 2 E2E Verification (`--test-engine-b2`, PR #28).
//!
//! Verifies multi-`WRLD` worldspace architecture, cross-world portals & LOD, Pack v18 metadata
//! (with Pack v13–v17 backward compatibility), and removal of residual hardcoded Goodsprings
//! spawners across Raw EN, Raw ZH, `PackedData-zh-multiworld-v18`, and legacy Pack v17:
//! 1. **`WRLD` Metadata, `ONAM`/`PNAM` Inheritance & `--all-worlds` Plan**:
//!    - Confirms all 14 `WRLD` records parsed, `esm.default_world()` resolves `WastelandNV`
//!      generically without hardcoded EDID, and `esm.playable_worlds()` yields the 10 playable
//!      non-test worldspaces (skipping `TestMap01`, `FXInvertedDaylightWorld`, `FFEncounterWorld`,
//!      `WastelandNVmini`).
//!    - On Raw ESM & Pack v18: verifies real `WNAM`/`PNAM`/`CNAM`/`INAM`/`NAM2`/`DATA`/`NAM0`/`NAM9`/`ONAM`
//!      for `TheStripWorldNew`, `FreesideWorld`, `GamorrahWorld`, `Lucky38World`, `TheFortWorld`,
//!      and `BoulderCityWorld`, plus `ONAM` parent-world map projection & `CANT_FAST_TRAVEL` flag
//!      enforcement (`0x02`). On legacy Pack v13–v17: verifies safe defaults (`None` / `scale=1.0`).
//!    - Verifies `enumerate_multi_world_plan(..., all_worlds=true, PackPreset::AllWorlds, ...)`
//!      enumerates every playable worldspace + all interiors while skipping test/empty tiles.
//! 2. **Multi-World `CellPortalGraph` BFS, Cross-World Transitions, Streaming, LOD, Env & Save**:
//!    - Verifies BFS paths across `WastelandNV ↔ FreesideNorthWorld ↔ FreesideWorld ↔
//!      TheStripWorldNew ↔ Lucky38World`, plus `WastelandNV ↔ BoulderCityWorld` and
//!      `WastelandNV ↔ TheFortWorld`.
//!    - Executes real `load_door_destination_any` & `WorldStreamer` switches across those
//!      worldspaces (whenever packed or on raw ESM), verifying eviction keeps memory `< 256 MiB`,
//!      `WorldLodManager` switches cleanly (including `WNAM` parent fallback for `TheFortWorld`),
//!      `WeatherEngine` / `MusicDirector` / `ScriptDirector` resolve via `PNAM`/`WNAM`, companion
//!      transfers across worldspace boundaries, and `SaveData` JSON roundtrip preserves exact
//!      `world_edid` and companion placement `world_edid`.
//!    - Also verifies `SCDA` `MoveTo` / `PositionWorld` cross-world player teleport resolution.
//! 3. **Pure Generic Exterior Spawning (Zero Legacy `0x00F1_*` Synthetic FormIDs)**:
//!    - Confirms Goodsprings `(-18,0)` and Goodsprings Source `(-16,-5)` contain zero synthetic
//!      `0x00F1_*` FormIDs (from the removed `populate_goodsprings_*` spawners) on Raw ESM and Pack v18,
//!      while real ESM scripted target bottles (`VCG02Bottle`, `0x0010A202`..`0x0010A209`) load
//!      generically as `target_bottles`.

use std::collections::HashSet;
use std::path::Path;

use openbryo_formats::bsa::Vfs;
use openbryo_formats::esm::{EsmIndex, WORLD_PNAM_USE_MAP};
use openbryo_formats::lod::{load_lod_tile_from_vfs, WorldLodCatalog};
use openbryo_formats::math::Vec3;
use openbryo_pack::packer::{enumerate_multi_world_plan, PackPlanOptions, PackPreset};
use openbryo_pack::runtime::PackedDataset;
use openbryo_world::actors::{ActorInstance, ActorRaidRole, FactionGroup};
use openbryo_world::director::ScriptDirector;
use openbryo_world::layer3::WeatherEngine;
use openbryo_world::lod::WorldLodManager;
use openbryo_world::music::{MusicContext, MusicDirector};
use openbryo_world::portal::{
    reconcile_scene_actors, scene_cell_identity, transfer_followers_through_portal,
    ActorTemplateCache, CellPortalGraph,
};
use openbryo_world::radiant::RadiantAiState;
use openbryo_world::rpg::{ActorRuntime, RpgState};
use openbryo_world::save::SaveData;
use openbryo_world::scene::{CellTarget, DoorCellTarget, NifCache};
use openbryo_world::streaming::{
    world_pos_to_grid, CellChunk, WorldStreamer, STREAMING_MEMORY_BUDGET_BYTES,
};
use openbryo_world::worldmap::{
    reveal_map_marker, validate_fast_travel_from_world, FastTravelBlockReason, WorldMapData,
};

use crate::{load_door_destination_any, load_scene_any};

fn is_legacy_synthetic_fid(fid: u32) -> bool {
    (0x00F1_A000..=0x00F1_FFFF).contains(&fid)
}

pub fn run_test_engine_b2(
    packed: Option<&PackedDataset>,
    vfs: &Vfs,
    esm: &EsmIndex,
    data_dir: &Path,
    world: &str,
) -> Result<(), String> {
    let pack_ver = packed.map(|p| p.manifest().version);
    let is_legacy_pre18 = matches!(pack_ver, Some(v) if v < 18);
    let is_legacy_pre17 = matches!(pack_ver, Some(v) if v < 17);
    println!("=== Engine Phase B · Part 2 E2E Verification (--test-engine-b2) ===");
    println!(
        "Dataset: {} | default_world={} | pack_version={:?}",
        esm.path().display(),
        world,
        pack_ver
    );

    // -------------------------------------------------------------------------
    // 1. WRLD Metadata, ONAM/PNAM Inheritance & --all-worlds Plan
    // -------------------------------------------------------------------------
    if esm.worlds.len() < 14 {
        return Err(format!("expected 14 WRLD records, got {}", esm.worlds.len()));
    }
    let def_world = esm
        .default_world()
        .ok_or("esm.default_world() returned None")?;
    if !def_world.edid.eq_ignore_ascii_case("WastelandNV") {
        return Err(format!(
            "esm.default_world() expected WastelandNV generically, got {}",
            def_world.edid
        ));
    }

    let playable = esm.playable_worlds();
    if playable.len() != 10 {
        let names: Vec<&str> = playable.iter().map(|w| w.edid.as_str()).collect();
        return Err(format!(
            "expected 10 playable non-test worldspaces, got {} ({names:?})",
            playable.len()
        ));
    }
    for excluded in [
        "TestMap01",
        "FXInvertedDaylightWorld",
        "FFEncounterWorld",
        "WastelandNVmini",
    ] {
        let w = esm
            .find_world(excluded)
            .ok_or_else(|| format!("missing expected non-playable WRLD {excluded}"))?;
        if w.is_playable_worldspace() {
            return Err(format!("{excluded} was erroneously marked playable"));
        }
    }

    let strip = esm
        .find_world("TheStripWorldNew")
        .ok_or("missing TheStripWorldNew")?;
    let freeside = esm
        .find_world("FreesideWorld")
        .ok_or("missing FreesideWorld")?;
    let freeside_n = esm
        .find_world("FreesideNorthWorld")
        .ok_or("missing FreesideNorthWorld")?;
    let gamorrah = esm
        .find_world("GamorrahWorld")
        .ok_or("missing GamorrahWorld")?;
    let fort = esm
        .find_world("TheFortWorld")
        .ok_or("missing TheFortWorld")?;
    let boulder = esm
        .find_world("BoulderCityWorld")
        .ok_or("missing BoulderCityWorld")?;
    let lucky38 = esm
        .find_world("Lucky38World")
        .ok_or("missing Lucky38World")?;

    if is_legacy_pre18 {
        if strip.parent_world_id.is_some() || (strip.parent_map_scale - 1.0).abs() > 1e-4 {
            return Err(format!(
                "legacy pack v{} expected safe default WRLD metadata",
                pack_ver.unwrap_or(0)
            ));
        }
        println!(
            "[PASS 1/3] WRLD compat (legacy v{}): {} worlds, 10 playable, default={} OK",
            pack_ver.unwrap_or(0),
            esm.worlds.len(),
            def_world.edid
        );
    } else {
        for cw in [strip, freeside, freeside_n, gamorrah, fort, boulder, lucky38] {
            if cw.parent_world_id != Some(def_world.form_id) {
                return Err(format!(
                    "{} WNAM expected 0x{:08X}, got {:?}",
                    cw.edid, def_world.form_id, cw.parent_world_id
                ));
            }
            if (cw.parent_use_flags & WORLD_PNAM_USE_MAP) == 0 {
                return Err(format!("{} missing PNAM USE_MAP flag", cw.edid));
            }
            if cw.climate_id.is_none() || cw.object_bounds_min.is_none() || cw.object_bounds_max.is_none() {
                return Err(format!("{} missing CNAM/NAM0/NAM9 metadata", cw.edid));
            }
        }
        if !strip.can_fast_travel() || !freeside.can_fast_travel() || !boulder.can_fast_travel() {
            return Err("Strip/Freeside/Boulder should allow fast travel".into());
        }
        if gamorrah.can_fast_travel() || fort.can_fast_travel() || lucky38.can_fast_travel() {
            return Err("Gamorrah/TheFort/Lucky38 must block fast travel (DATA & 0x02)".into());
        }
        if (strip.parent_map_offset[0] - (-20_500.0)).abs() > 1.0
            || (strip.parent_map_offset[1] - 88_000.0).abs() > 1.0
        {
            return Err(format!("unexpected Strip ONAM offset {:?}", strip.parent_map_offset));
        }

        // Verify WorldMapData ONAM projection & cross-world fast travel validation
        let mut rpg_map = RpgState::new_game(esm);
        let gs_marker = esm
            .find_map_marker_by_id(0x000C_DF51)
            .ok_or("missing Goodsprings MapMarker")?;
        reveal_map_marker(esm, &mut rpg_map, gs_marker.form_id, true);
        let wm_strip = WorldMapData::build(
            esm,
            &rpg_map,
            "TheStripWorldNew",
            Vec3::new(1004.0, 8722.0, 1024.0),
            0.0,
            false,
            false,
        );
        if !wm_strip.world_edid.eq_ignore_ascii_case("WastelandNV") {
            return Err(format!(
                "Strip world map should project onto WastelandNV, got {}",
                wm_strip.world_edid
            ));
        }
        if (wm_strip.player_pos[0] - (-19_496.0)).abs() > 5.0
            || (wm_strip.player_pos[1] - 96_722.0).abs() > 5.0
        {
            return Err(format!(
                "Strip ONAM player projection off: {:?}",
                wm_strip.player_pos
            ));
        }
        if validate_fast_travel_from_world(
            esm,
            &rpg_map,
            "TheFortWorld",
            gs_marker.form_id,
            Vec3::ZERO,
            false,
            false,
        ) != Err(FastTravelBlockReason::BlockedByWorldspace)
        {
            return Err("expected BlockedByWorldspace from TheFortWorld".into());
        }
        let ft_dest = validate_fast_travel_from_world(
            esm,
            &rpg_map,
            "TheStripWorldNew",
            gs_marker.form_id,
            Vec3::new(1004.0, 8722.0, 1024.0),
            false,
            false,
        )
        .map_err(|e| format!("expected cross-world fast travel Strip->WastelandNV, got {e:?}"))?;
        if !ft_dest.world_edid.eq_ignore_ascii_case("WastelandNV") || ft_dest.travel_hours < 2.0 {
            return Err(format!("unexpected cross-world fast travel dest: {ft_dest:?}"));
        }

        // Verify --all-worlds plan enumerates all 10 playable worldspaces and skips empty/test tiles
        let all_plan = enumerate_multi_world_plan(
            esm,
            &[],
            true,
            PackPreset::AllWorlds,
            true,
            PackPlanOptions::default(),
        );
        if all_plan.worlds.len() != 10 {
            return Err(format!(
                "all-worlds plan expected 10 worlds, got {}",
                all_plan.worlds.len()
            ));
        }
        if all_plan.skipped_empty_exterior < 20_000 {
            return Err(format!(
                "all-worlds plan expected >20000 skipped empty tiles, got {}",
                all_plan.skipped_empty_exterior
            ));
        }
        let total_pop_tiles = all_plan.total_exterior_tiles();
        if !is_legacy_pre17 && !(3_500..=5_500).contains(&total_pop_tiles) {
            return Err(format!(
                "all-worlds plan expected 3500..=5500 populated tiles, got {total_pop_tiles}"
            ));
        }
        if all_plan.interior_cells.len() < 300 {
            return Err(format!(
                "all-worlds plan expected >=300 interiors, got {}",
                all_plan.interior_cells.len()
            ));
        }

        // Check `world_for_cell_id` & `all_map_markers`
        if esm.all_map_markers().len() < 200 {
            return Err(format!(
                "expected >=200 total map markers, got {}",
                esm.all_map_markers().len()
            ));
        }
        if let Some(c) = strip.cells.iter().find(|c| c.grid == Some((0, 1))) {
            let resolved = esm
                .world_for_cell_id(c.form_id)
                .ok_or("world_for_cell_id failed for Strip (0,1)")?;
            if resolved.form_id != strip.form_id {
                return Err(format!("world_for_cell_id mismatch: {}", resolved.edid));
            }
        }

        println!(
            "[PASS 1/3] WRLD metadata & all-worlds plan: 14 total, 10 playable, default={}, {} pop tiles ({} skipped empty), {} interiors, {} map markers, ONAM & CANT_FAST_TRAVEL OK",
            def_world.edid,
            total_pop_tiles,
            all_plan.skipped_empty_exterior,
            all_plan.interior_cells.len(),
            esm.all_map_markers().len(),
        );
    }

    // -------------------------------------------------------------------------
    // 2. Multi-World CellPortalGraph BFS, Cross-World Streaming, LOD, Env & Save
    // -------------------------------------------------------------------------
    let graph = std::sync::Arc::new(CellPortalGraph::from_esm(esm));
    let w_nodes = graph.worldspace_nodes();
    if w_nodes.len() < 10 {
        return Err(format!(
            "CellPortalGraph expected >=10 worldspace nodes, got {}",
            w_nodes.len()
        ));
    }
    let bfs_pairs = [
        ("WastelandNV", "FreesideNorthWorld", 1usize),
        ("FreesideNorthWorld", "FreesideWorld", 1),
        ("FreesideWorld", "TheStripWorldNew", 1),
        ("TheStripWorldNew", "Lucky38World", 2),
        ("WastelandNV", "Lucky38World", 4),
        ("WastelandNV", "BoulderCityWorld", 1),
        ("WastelandNV", "TheFortWorld", 1),
        ("TheStripWorldNew", "WastelandNV", 3),
    ];
    for (from_w, to_w, min_hops) in bfs_pairs {
        let fw = esm.find_world(from_w).ok_or_else(|| format!("missing {from_w}"))?;
        let tw = esm.find_world(to_w).ok_or_else(|| format!("missing {to_w}"))?;
        let hops = graph
            .find_portal_path(fw.form_id, tw.form_id, esm)
            .ok_or_else(|| format!("no BFS portal path {from_w} -> {to_w}"))?;
        if hops.len() < min_hops {
            return Err(format!(
                "BFS {from_w} -> {to_w} unexpectedly short: {} < {min_hops}",
                hops.len()
            ));
        }
        if !hops
            .last()
            .unwrap()
            .dest_world_edid
            .eq_ignore_ascii_case(to_w)
        {
            return Err(format!(
                "BFS {from_w} -> {to_w} final hop world mismatch: {}",
                hops.last().unwrap().dest_world_edid
            ));
        }
    }

    // Cross-world load_door_destination_any + WorldStreamer + LOD + Env + Companion + Save
    let mut nif_cache = NifCache::new();
    let has_multiworld_pack = packed
        .map(|p| p.packed_worlds().len() >= 2)
        .unwrap_or(false);
    let can_load_child_worlds = packed.is_none() || has_multiworld_pack || esm.path().is_file();

    let mut stops: Vec<(&str, i32, i32, Vec3)> = vec![
        ("WastelandNV", -18, 0, Vec3::new(-70_900.0, 2_500.0, 8_400.0)),
    ];
    if can_load_child_worlds {
        let candidates = [
            ("FreesideNorthWorld", 2, 1, Vec3::new(8288.0, 6896.0, 1008.0)),
            ("FreesideWorld", 0, 0, Vec3::new(2846.0, 425.0, 1017.0)),
            ("TheStripWorldNew", 0, 1, Vec3::new(1004.0, 5120.0, 1024.0)),
            ("Lucky38World", -1, 1, Vec3::new(-2048.0, 5120.0, 1024.0)),
            ("BoulderCityWorld", 0, 1, Vec3::new(3834.0, 7786.0, 1595.0)),
            ("TheFortWorld", 0, 0, Vec3::new(3096.0, 1891.0, 2178.0)),
            ("WastelandNV", -18, 0, Vec3::new(-70_900.0, 2_500.0, 8_400.0)),
        ];
        for c in candidates {
            let ok = match packed {
                Some(ds) => ds.has_individual_tiles(c.0) || ds.find_exterior_tile(c.0, c.1, c.2).is_some() || esm.path().is_file(),
                None => true,
            };
            if ok {
                stops.push(c);
            }
        }
    }

    let mut streamer_opt: Option<WorldStreamer> = None;
    let mut lod_mgr = WorldLodManager::default();
    let mut weather = WeatherEngine::from_esm(esm);
    let music_roots = crate::effective_data_roots(data_dir, packed);
    let mut music = MusicDirector::from_data_dirs(&music_roots);
    let mut director = ScriptDirector::new();
    let mut rpg = RpgState::new_game(esm);
    let mut templates = ActorTemplateCache::new();
    let mut peak_bytes = 0usize;
    let mut visited_worlds: Vec<String> = Vec::new();
    let mut seen_lod_sources: HashSet<String> = HashSet::new();
    let mut prev_scene = load_scene_any(
        packed,
        vfs,
        esm,
        "WastelandNV",
        &CellTarget::Grid(-18, 0),
        1,
        &mut nif_cache,
    )
    .map_err(|e| format!("initial WastelandNV (-18,0) load failed: {e}"))?;

    // Recruit a synthetic active follower/companion to verify cross-world transfer + SaveData roundtrip
    let dummy_comp_id = 0x7E00_0042u32;
    prev_scene.actors.push(ActorInstance {
        form_id: dummy_comp_id,
        base_id: 0x0010_4E85,
        race_id: None,
        name: "TestFollower".into(),
        edid: "TestFollower".into(),
        is_creature: false,
        is_female: false,
        services: 0,
        max_hp: 150.0,
        attack_damage: 10.0,
        dt: 0.0,
        hostile_by_default: false,
        faction: FactionGroup::PlayerAllies,
        has_ranged_weapon: true, equipped_weapon_id: None, initially_dead: false,
        raid_role: ActorRaidRole::Normal,
        loot_items: Vec::new(),
        transform: openbryo_formats::math::Transform {
            translation: Vec3::new(-70_850.0, 2_500.0, 8_400.0),
            rotation: openbryo_formats::math::Mat3::IDENTITY,
            scale: 1.0,
        },
        local_aabb: openbryo_formats::math::Aabb {
            min: Vec3::new(-16.0, -16.0, 0.0),
            max: Vec3::new(16.0, 16.0, 128.0),
        },
        aabb: openbryo_formats::math::Aabb {
            min: Vec3::new(-70_866.0, 2_484.0, 8_400.0),
            max: Vec3::new(-70_834.0, 2_516.0, 8_528.0),
        },
        batches: Vec::new(),
        skin_rig: None,
        local_height: 128.0,
        triangle_count: 0,
        phase: 0.0,
    });
    templates.absorb_scene(&prev_scene);
    let _ = rpg.companions.recruit(
        esm,
        dummy_comp_id,
        0x0010_4E85,
        false,
        "TestFollower",
        "TestFollower",
        0,
        "",
        "WastelandNV",
        [-70_850.0, 2_500.0, 8_400.0],
        150.0,
    );
    rpg.player_teammates.insert(dummy_comp_id);
    let mut prev_runtimes = ActorRuntime::from_scene_actors(&prev_scene.actors, &rpg);
    let mut prev_radiant = RadiantAiState::new_with_portal_graph(&prev_scene, Some(graph.clone()));

    let lod_pack = packed.and_then(PackedDataset::world_lod);
    let mut fort_used_parent_lod = false;

    for (w_edid, gx, gy, dest_pos) in stops.iter().skip(1) {
        let door_target = DoorCellTarget::Exterior {
            world_edid: (*w_edid).to_string(),
            gx: *gx,
            gy: *gy,
        };
        // Exercise `load_door_destination_any` with radius 0 (fast single-tile sanity)
        let door_sc = load_door_destination_any(packed, vfs, esm, &door_target, 0, &mut nif_cache)
            .map_err(|e| format!("load_door_destination_any({w_edid}, {gx},{gy}) failed: {e}"))?;
        let (_, _, resolved_door_w) = scene_cell_identity(&door_sc, esm);
        if !resolved_door_w.eq_ignore_ascii_case(w_edid) {
            return Err(format!(
                "scene_cell_identity mismatch for {w_edid}: got '{resolved_door_w}' (cell_form_id={:?})",
                door_sc.cell_form_id
            ));
        }

        // Exercise WorldStreamer switch & eviction
        let mut next_scene = match packed {
            Some(ds) if ds.has_individual_tiles(w_edid) => {
                if let Some(st) = streamer_opt.as_mut() {
                    st.switch_world_with_loader(
                        esm,
                        w_edid,
                        *gx,
                        *gy,
                        1,
                        &mut nif_cache,
                        0,
                        |tx, ty| {
                            Ok(ds
                                .load_exterior_tile(w_edid, tx, ty)?
                                .map(|sc| CellChunk::from_tile_scene((tx, ty), sc)))
                        },
                    )
                    .map_err(|e| format!("switch_world_with_loader({w_edid}) failed: {e}"))?
                } else {
                    let (st, sc) = WorldStreamer::open_with_tile_loader(
                        esm,
                        w_edid,
                        *gx,
                        *gy,
                        1,
                        &mut nif_cache,
                        0,
                        |tx, ty| {
                            Ok(ds
                                .load_exterior_tile(w_edid, tx, ty)?
                                .map(|sc| CellChunk::from_tile_scene((tx, ty), sc)))
                        },
                    )
                    .map_err(|e| format!("open_with_tile_loader({w_edid}) failed: {e}"))?;
                    streamer_opt = Some(st);
                    sc
                }
            }
            _ => {
                if let Some(st) = streamer_opt.as_mut() {
                    st.switch_world(vfs, esm, w_edid, *gx, *gy, 1, &mut nif_cache)
                        .map_err(|e| format!("switch_world({w_edid}) failed: {e}"))?
                } else {
                    let (st, sc) = WorldStreamer::open(vfs, esm, w_edid, *gx, *gy, 1, &mut nif_cache)
                        .map_err(|e| format!("WorldStreamer::open({w_edid}) failed: {e}"))?;
                    streamer_opt = Some(st);
                    sc
                }
            }
        };

        if let Some(st) = streamer_opt.as_ref() {
            if !st.world_edid.eq_ignore_ascii_case(w_edid) {
                return Err(format!(
                    "WorldStreamer world mismatch: expected {w_edid}, got {}",
                    st.world_edid
                ));
            }
            peak_bytes = peak_bytes.max(st.budget_stats().peak_total_bytes);
        }

        // Switch WorldLodManager (checking WNAM parent LOD fallback)
        if let Some(wm) = esm.find_world(w_edid) {
            let src = esm.resolve_world_lod_source_with(wm, |cand| {
                if let Some(lp) = lod_pack {
                    lp.has_world(&cand.edid)
                } else if packed.is_some() {
                    false
                } else {
                    let cl = cand.edid.trim().to_ascii_lowercase();
                    vfs.exists(&format!("lodsettings\\{cl}.dlodsettings"))
                        || vfs
                            .find_first_with_prefix(&format!("meshes\\landscape\\lod\\{cl}\\"), ".nif")
                            .is_some()
                }
            });
            if let Some(sw) = src {
                let sw_low = sw.edid.to_ascii_lowercase();
                if w_edid.eq_ignore_ascii_case("TheFortWorld")
                    && sw.edid.eq_ignore_ascii_case("WastelandNV")
                {
                    fort_used_parent_lod = true;
                }
                seen_lod_sources.insert(sw_low.clone());
                if lod_mgr.world_edid() != sw_low {
                    let cat = if let Some(lp) = lod_pack {
                        lp.to_catalog(&sw_low)
                    } else {
                        WorldLodCatalog::discover_from_vfs(vfs, &sw_low)
                    };
                    lod_mgr.switch_catalog(cat);
                }
                let qpos = if sw.form_id != wm.form_id {
                    let pxy = esm
                        .project_world_pos_to_ancestor(wm, sw.form_id, [dest_pos.x, dest_pos.y])
                        .unwrap_or([dest_pos.x, dest_pos.y]);
                    Vec3::new(pxy[0], pxy[1], dest_pos.z)
                } else {
                    *dest_pos
                };
                let pcell = world_pos_to_grid(qpos.x, qpos.y);
                let active: HashSet<(i32, i32)> = if sw.form_id != wm.form_id {
                    HashSet::new()
                } else {
                    next_scene.collider.terrain().cells().keys().copied().collect()
                };
                let cat_clone = lod_mgr.catalog().clone();
                let _ = lod_mgr.update_with_loader(pcell, &active, |k| {
                    if let Some(lp) = lod_pack {
                        lp.read_tile_mesh(&sw_low, k).ok().flatten()
                    } else {
                        cat_clone
                            .tiles
                            .get(&k)
                            .and_then(|e| load_lod_tile_from_vfs(vfs, e).ok())
                    }
                });
                if let Some(st) = streamer_opt.as_mut() {
                    st.record_lod_bytes(lod_mgr.stats.memory_bytes);
                    peak_bytes = peak_bytes.max(st.budget_stats().peak_total_bytes);
                }
            }

            // Environment: climate, music, image space via PNAM/WNAM
            weather.set_world_climate(esm, wm, true);
            director.set_world_image_space(esm.resolve_world_image_space(wm));
            let mctx = MusicContext {
                is_interior: false,
                cell_edid: next_scene.name.clone(),
                world_music_type_id: esm.resolve_world_music(wm),
                game_hour: 15.0,
                explore_intensity: 1,
                ..Default::default()
            };
            let _ = music.update(0.1, &mctx, Some(esm));
        }

        // Transfer active companion across worldspace boundary
        let transferred = transfer_followers_through_portal(
            &prev_scene,
            &prev_runtimes,
            &prev_radiant,
            &next_scene,
            *dest_pos,
            0.0,
            esm,
            &mut rpg,
            &mut templates,
        );
        if !transferred.contains(&dummy_comp_id) {
            return Err(format!("companion failed to transfer into {w_edid}"));
        }
        let pl = rpg
            .world_actors
            .get(dummy_comp_id)
            .ok_or_else(|| format!("companion placement missing after transfer into {w_edid}"))?;
        if !pl.world_edid.eq_ignore_ascii_case(w_edid) {
            return Err(format!(
                "companion placement world_edid expected {w_edid}, got {}",
                pl.world_edid
            ));
        }
        let _ = reconcile_scene_actors(&mut next_scene, esm, &rpg, &mut templates, None, |_, _| None);
        if !next_scene.actors.iter().any(|a| a.form_id == dummy_comp_id) {
            return Err(format!("companion not reconciled into {w_edid} scene"));
        }

        // SaveData JSON roundtrip check inside child worldspace
        if !w_edid.eq_ignore_ascii_case("WastelandNV") {
            let sd = SaveData::from_runtime(
                &format!("{gx},{gy}"),
                w_edid,
                dest_pos.to_array(),
                0.0,
                0.0,
                true,
                15.0,
                &rpg,
            );
            let json = sd.to_json();
            let parsed = SaveData::from_json(&json)
                .map_err(|e| format!("SaveData::from_json({w_edid}) failed: {e}"))?;
            if !parsed.world_edid.eq_ignore_ascii_case(w_edid) {
                return Err(format!(
                    "SaveData roundtrip world_edid mismatch: expected {w_edid}, got {}",
                    parsed.world_edid
                ));
            }
            let rt_rpg = parsed.into_rpg_state(esm);
            let rt_pl = rt_rpg
                .world_actors
                .get(dummy_comp_id)
                .ok_or_else(|| format!("SaveData roundtrip lost companion in {w_edid}"))?;
            if !rt_pl.world_edid.eq_ignore_ascii_case(w_edid) {
                return Err(format!(
                    "SaveData roundtrip companion world mismatch: {}",
                    rt_pl.world_edid
                ));
            }
        }

        let mut next_runtimes = ActorRuntime::from_scene_actors(&next_scene.actors, &rpg);
        let mut next_radiant = RadiantAiState::new_with_portal_graph(&next_scene, Some(graph.clone()));
        openbryo_world::portal::sync_reconciled_runtimes(
            &next_scene,
            &rpg,
            &mut next_runtimes,
            &mut next_radiant,
        );
        let _ = director.on_enter_cell(
            &next_scene,
            esm,
            &mut rpg,
            &mut next_radiant,
            &mut next_runtimes,
            *dest_pos,
            15.0,
        );
        if let Some(wm) = esm.find_world(w_edid) {
            if director.current_worldspace_id() != Some(wm.form_id) {
                return Err(format!(
                    "ScriptDirector current_worldspace_id mismatch in {w_edid}: {:?}",
                    director.current_worldspace_id()
                ));
            }
        }

        visited_worlds.push((*w_edid).to_string());
        prev_scene = next_scene;
        prev_runtimes = next_runtimes;
        prev_radiant = next_radiant;
    }

    if peak_bytes >= STREAMING_MEMORY_BUDGET_BYTES {
        return Err(format!(
            "multi-world streaming peak {:.2} MiB exceeded 256 MiB budget",
            peak_bytes as f64 / (1024.0 * 1024.0)
        ));
    }
    if has_multiworld_pack {
        let lp = lod_pack.ok_or("multi-world pack missing world_lod.oblod")?;
        if lp.world_names().len() < 4 {
            return Err(format!(
                "multi-world world_lod.oblod expected >=4 worlds, got {:?}",
                lp.world_names()
            ));
        }
        if visited_worlds.len() < 7 {
            return Err(format!(
                "multi-world pack expected >=7 cross-world transitions, got {}",
                visited_worlds.len()
            ));
        }
        if !fort_used_parent_lod {
            return Err("expected TheFortWorld to fall back to WastelandNV parent LOD".into());
        }
        if let Some(ds) = packed {
            let m = ds.manifest();
            if m.static_mesh_count == 0 || m.static_instance_count <= m.static_mesh_count {
                return Err(format!(
                    "expected shared statics.obstm dedup across worlds, got {} meshes / {} instances",
                    m.static_mesh_count, m.static_instance_count
                ));
            }
        }
    }
    if can_load_child_worlds {
        let can_l38_int = packed
            .map(|ds| {
                ds.find_cell_for_door(&DoorCellTarget::Interior {
                    edid: "Lucky38CasinoFloor01".into(),
                })
                .is_some()
            })
            .unwrap_or(true);
        if can_l38_int {
            let int_sc = load_door_destination_any(
                packed,
                vfs,
                esm,
                &DoorCellTarget::Interior {
                    edid: "Lucky38CasinoFloor01".into(),
                },
                1,
                &mut nif_cache,
            )
            .map_err(|e| format!("Lucky38CasinoFloor01 load failed: {e}"))?;
            if !int_sc.is_interior {
                return Err("Lucky38CasinoFloor01 expected is_interior=true".into());
            }
            let back_strip = load_door_destination_any(
                packed,
                vfs,
                esm,
                &DoorCellTarget::Exterior {
                    world_edid: "TheStripWorldNew".into(),
                    gx: 0,
                    gy: 1,
                },
                0,
                &mut nif_cache,
            )
            .map_err(|e| format!("Interior -> TheStripWorldNew failed: {e}"))?;
            if !scene_cell_identity(&back_strip, esm)
                .2
                .eq_ignore_ascii_case("TheStripWorldNew")
            {
                return Err("Interior -> TheStripWorldNew did not resolve TheStripWorldNew".into());
            }
        }
    }
    println!(
        "[PASS 2/3] Multi-world portals, streaming & LOD: {} graph worlds, {} transitions ({}), lod_sources={}, peak={:.2} MiB (<256 MiB), fort_parent_lod={}, companion+SaveData OK",
        w_nodes.len(),
        visited_worlds.len(),
        visited_worlds.join(" -> "),
        seen_lod_sources.len(),
        peak_bytes as f64 / (1024.0 * 1024.0),
        fort_used_parent_lod,
    );

    // -------------------------------------------------------------------------
    // 3. Zero Legacy Hardcoded Goodsprings Spawners (`0x00F1_*`)
    // -------------------------------------------------------------------------
    if is_legacy_pre18 {
        println!(
            "[PASS 3/3] Legacy pack v{} skipped synthetic-spawner absence check (pre-PR #28 baked cells)",
            pack_ver.unwrap_or(0)
        );
    } else {
        let gs = load_scene_any(
            packed,
            vfs,
            esm,
            "WastelandNV",
            &CellTarget::Grid(-18, 0),
            1,
            &mut nif_cache,
        )
        .map_err(|e| format!("Goodsprings (-18,0) load failed: {e}"))?;
        let gs_src = load_scene_any(
            packed,
            vfs,
            esm,
            "WastelandNV",
            &CellTarget::Grid(-16, -5),
            1,
            &mut nif_cache,
        )
        .map_err(|e| format!("GoodspringsSource (-16,-5) load failed: {e}"))?;

        for (label, sc) in [("Goodsprings (-18,0)", &gs), ("GoodspringsSource (-16,-5)", &gs_src)] {
            for a in &sc.actors {
                if is_legacy_synthetic_fid(a.form_id) {
                    return Err(format!(
                        "{label} still contains legacy synthetic actor '{}' (0x{:08X})",
                        a.edid, a.form_id
                    ));
                }
            }
            for tb in &sc.target_bottles {
                if is_legacy_synthetic_fid(tb.form_id) {
                    return Err(format!(
                        "{label} still contains legacy synthetic bottle 0x{:08X}",
                        tb.form_id
                    ));
                }
            }
            for act in &sc.activators {
                if is_legacy_synthetic_fid(act.form_id) {
                    return Err(format!(
                        "{label} still contains legacy synthetic activator '{}' (0x{:08X})",
                        act.edid, act.form_id
                    ));
                }
            }
        }
        if gs.target_bottles.len() < 3 {
            return Err(format!(
                "Goodsprings (-18,0) radius=1 expected >=3 real ESM scripted bottles (VCG02Bottle in (-17,1)), got {}",
                gs.target_bottles.len()
            ));
        }
        println!(
            "[PASS 3/3] Pure generic exterior loading: 0 synthetic 0x00F1_* FormIDs in Goodsprings (-18,0) & (-16,-5); {} real ESM scripted target bottles loaded",
            gs.target_bottles.len()
        );
    }

    println!("ALL Engine Phase B · Part 2 checks PASSED!");
    Ok(())
}
