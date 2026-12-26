//! Milestone M7b end-to-end verification (`--test-m7b`).
//!
//! Validates full-map Pack v25 inventory, `XTEL` door connectivity, cross-cell `NAVI`/`NAVM`
//! pathing, all 436 quests, split-mount `.gzla` `Vfs`/audio/radio/music/`Credits.txt` & v25
//! metadata, O(1) packed lookup performance, full-map `WorldStreamer` cruise + 10-world switching
//! under the 256 MiB budget (including `lod_bytes`, `statics_lru_bytes`, `index_bytes`), and
//! Pack v25 roundtrip integrity.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Instant;

use openbryo_formats::bsa::Vfs;
use openbryo_formats::esm::{
    DoorOwner, EsmIndex, NoteRecord, NpcRecord, TerminalMenuItem, TerminalRecord,
};
use openbryo_formats::lod::WorldLodCatalog;
use openbryo_formats::math::Vec3;
use openbryo_pack::gzla::{
    verify_gzla_archive, GZLA_MAX_ASSETS, GZLA_MAX_ENTRIES, GZLA_MAX_PART_BYTES,
    GZLA_MAX_SPLIT_UNPACKED_BYTES,
};
use openbryo_pack::obidx::{decode_esm_index, encode_esm_index};
use openbryo_pack::runtime::{find_file_case_insensitive, PackedDataset};
use openbryo_pack::PACK_SCHEMA_VERSION;
use openbryo_world::lod::WorldLodManager;
use openbryo_world::music::{MusicCatalog, RadioManager};
use openbryo_world::navmesh::{NavMeshGraph, NaviGraph};
use openbryo_world::portal::CellPortalGraph;
use openbryo_world::rpg::RpgState;
use openbryo_world::scene::{CellTarget, NifCache};
use openbryo_world::streaming::{CellChunk, WorldStreamer, STREAMING_MEMORY_BUDGET_BYTES};

use crate::{effective_data_roots, find_mojave_radio_mp3s_in_roots};

const PLAYABLE_WORLDS_EXPECTED: &[&str] = &[
    "WastelandNV",
    "FreesideWorld",
    "FreesideNorthWorld",
    "TheStripWorldNew",
    "Lucky38World",
    "TheFortWorld",
    "BoulderCityWorld",
    "GamorrahWorld",
    "FreesideFortWorld",
    "GreenhouseWorld01",
    "WastelandNVmini",
];

#[cfg(unix)]
pub(crate) fn peak_rss_mib() -> f64 {
    #[repr(C)]
    struct Timeval {
        tv_sec: i64,
        tv_usec: i64,
    }
    #[repr(C)]
    struct Rusage {
        ru_utime: Timeval,
        ru_stime: Timeval,
        ru_maxrss: i64,
        ru_ixrss: i64,
        ru_idrss: i64,
        ru_isrss: i64,
        ru_minflt: i64,
        ru_majflt: i64,
        ru_nswap: i64,
        ru_inblock: i64,
        ru_oublock: i64,
        ru_msgsnd: i64,
        ru_msgrcv: i64,
        ru_nsignals: i64,
        ru_nvcsw: i64,
        ru_nivcsw: i64,
    }
    extern "C" {
        fn getrusage(who: i32, usage: *mut Rusage) -> i32;
    }
    let mut ru = std::mem::MaybeUninit::<Rusage>::zeroed();
    let rc = unsafe { getrusage(0, ru.as_mut_ptr()) };
    if rc != 0 {
        return 0.0;
    }
    let ru = unsafe { ru.assume_init() };
    #[cfg(target_os = "macos")]
    {
        ru.ru_maxrss as f64 / (1024.0 * 1024.0)
    }
    #[cfg(not(target_os = "macos"))]
    {
        ru.ru_maxrss as f64 / 1024.0
    }
}

#[cfg(not(unix))]
pub(crate) fn peak_rss_mib() -> f64 {
    0.0
}

fn check_lookup_budget(index_ms: f64, worst_actor_ms: f64) -> Result<(), String> {
    if !(0.0..50.0).contains(&index_ms) || !(0.0..50.0).contains(&worst_actor_ms) {
        return Err(format!(
            "lookup budget exceeded: index batch={index_ms:.2} ms, slowest actor={worst_actor_ms:.2} ms (each must be < 50 ms)"
        ));
    }
    Ok(())
}

#[test]
fn actor_lookup_must_meet_its_own_budget() {
    assert!(check_lookup_budget(0.76, 245.39).is_err());
    assert!(check_lookup_budget(0.09, 263.58).is_err());
    assert!(check_lookup_budget(50.0, 0.1).is_err());
    assert!(check_lookup_budget(1.0, 50.0).is_err());
    assert!(check_lookup_budget(1.0, f64::NAN).is_err());
    assert!(check_lookup_budget(2.0, 49.0).is_ok());
}

pub fn run_test_m7b(
    packed: Option<&PackedDataset>,
    vfs: &Vfs,
    esm: &EsmIndex,
    data_dir: &Path,
) -> Result<(), String> {
    let mode_tag = if packed.is_some() { "PACKED" } else { "RAW" };
    println!("=== Milestone M7b Full-Map Verification ({mode_tag}) ===");
    let t_all = Instant::now();
    let roots = effective_data_roots(data_dir, packed);
    let root_refs: Vec<&Path> = roots.iter().map(PathBuf::as_path).collect();

    // -------------------------------------------------------------------------
    // 1. World / cell inventory & World LOD
    // -------------------------------------------------------------------------
    let mut all_worlds: Vec<_> = esm.worlds.iter().collect();
    all_worlds.sort_by(|a, b| a.edid.cmp(&b.edid));
    let mut playable_names = Vec::new();
    let mut expected_pop_ext = 0usize;
    println!("  ESM WRLD inventory ({} total):", all_worlds.len());
    for w in &all_worlds {
        let pop = w
            .cells
            .iter()
            .filter(|c| c.grid.is_some() && c.is_populated_or_unknown())
            .count();
        let playable = w.is_playable_worldspace();
        if playable {
            playable_names.push(w.edid.clone());
            expected_pop_ext += pop;
        }
        println!(
            "    {:<24} playable={:<5} total_cells={:>5} populated={:>4}",
            w.edid,
            playable,
            w.cells.len(),
            pop
        );
    }
    if esm.worlds.len() < 14 {
        return Err(format!("expected >= 14 WRLD records, got {}", esm.worlds.len()));
    }
    if playable_names.len() != 11 {
        return Err(format!(
            "expected 11 playable worldspaces, got {} ({:?})",
            playable_names.len(),
            playable_names
        ));
    }
    for &req in PLAYABLE_WORLDS_EXPECTED {
        if !playable_names.iter().any(|w| w.eq_ignore_ascii_case(req)) {
            return Err(format!("missing expected playable worldspace '{req}'"));
        }
    }
    for &req_int in &["GSDocMitchellHouse", "Endgame", "LegateCampTent"] {
        if esm.find_interior_cell(req_int).is_none() {
            return Err(format!("missing expected interior cell '{req_int}' in ESM"));
        }
    }

    if let Some(ds) = packed {
        let packed_ints = ds.manifest().cells.iter().filter(|c| c.is_interior).count();
        let packed_exts = ds.manifest().cells.iter().filter(|c| !c.is_interior).count();
        if packed_ints != esm.interior_cells.len() {
            return Err(format!(
                "packed interior count {packed_ints} != ESM interior count {}",
                esm.interior_cells.len()
            ));
        }
        if packed_exts < expected_pop_ext {
            return Err(format!(
                "packed exterior count {packed_exts} < expected populated exterior count {expected_pop_ext}"
            ));
        }
        for &req_int in &["GSDocMitchellHouse", "Endgame", "LegateCampTent"] {
            if ds
                .find_cell_for_target("WastelandNV", &CellTarget::Name(req_int.into()))
                .is_none()
            {
                return Err(format!("packed dataset missing interior '{req_int}'"));
            }
        }
        for &req_w in PLAYABLE_WORLDS_EXPECTED {
            if !ds.has_individual_tiles(req_w) {
                return Err(format!("packed dataset has no 1x1 exterior tiles for '{req_w}'"));
            }
        }
        let lod = ds
            .world_lod()
            .ok_or("packed dataset missing world_lod.oblod")?;
        if !lod.has_world("WastelandNV") {
            return Err("world_lod.oblod missing WastelandNV".into());
        }
        println!(
            "[PASS 1/8] Inventory: {} WRLD ({} playable), {} interiors + {} exteriors packed (expected >= {}), world_lod.oblod={} tiles ({:.2} MiB)",
            esm.worlds.len(),
            playable_names.len(),
            packed_ints,
            packed_exts,
            expected_pop_ext,
            ds.manifest().lod_tile_count,
            ds.manifest().lod_bytes as f64 / (1024.0 * 1024.0),
        );
    } else {
        println!(
            "[PASS 1/8] Inventory (raw): {} WRLD ({} playable), {} interiors, {} populated exterior cells",
            esm.worlds.len(),
            playable_names.len(),
            esm.interior_cells.len(),
            expected_pop_ext
        );
    }

    // -------------------------------------------------------------------------
    // 2. XTEL door connectivity
    // -------------------------------------------------------------------------
    let portal_graph = CellPortalGraph::from_esm(esm);
    let mut xtel_total = 0usize;
    let mut xtel_esm_ok = 0usize;
    let mut xtel_vanilla_missing_owner = 0usize;
    let mut xtel_non_playable_dest = 0usize;
    let mut xtel_empty_ext_dest = 0usize;
    let mut xtel_packed_broken: Vec<String> = Vec::new();
    for dp in &esm.door_portals {
        xtel_total += 1;
        let Some(dest_owner) = esm.door_owners.get(&dp.dest_door_ref_id) else {
            xtel_vanilla_missing_owner += 1;
            continue;
        };
        match *dest_owner {
            DoorOwner::Interior { cell_idx } => {
                let Some(cm) = esm.interior_cells.get(cell_idx) else {
                    xtel_vanilla_missing_owner += 1;
                    continue;
                };
                xtel_esm_ok += 1;
                if let Some(ds) = packed {
                    if ds
                        .find_cell_for_door(&openbryo_world::scene::DoorCellTarget::Interior {
                            edid: cm.edid.clone(),
                        })
                        .is_none()
                    {
                        xtel_packed_broken.push(format!(
                            "0x{:08X} -> int '{}' (idx={cell_idx})",
                            dp.door_ref_id, cm.edid
                        ));
                    }
                }
            }
            DoorOwner::World { world_idx } => {
                let Some(wm) = esm.worlds.get(world_idx) else {
                    xtel_vanilla_missing_owner += 1;
                    continue;
                };
                let gx = (dp.dest_pos[0] / 4096.0).floor() as i32;
                let gy = (dp.dest_pos[1] / 4096.0).floor() as i32;
                if !wm.is_playable_worldspace() {
                    xtel_non_playable_dest += 1;
                    continue;
                }
                let cell_populated = wm
                    .cells
                    .iter()
                    .find(|c| c.grid == Some((gx, gy)))
                    .map(|c| c.is_populated_or_unknown())
                    .unwrap_or(false);
                xtel_esm_ok += 1;
                if let Some(ds) = packed {
                    if ds
                        .find_cell_for_door(&openbryo_world::scene::DoorCellTarget::Exterior {
                            world_edid: wm.edid.clone(),
                            gx,
                            gy,
                        })
                        .is_none()
                    {
                        if !cell_populated {
                            xtel_empty_ext_dest += 1;
                        } else {
                            xtel_packed_broken.push(format!(
                                "0x{:08X} -> ext {} ({gx},{gy})",
                                dp.door_ref_id, wm.edid
                            ));
                        }
                    }
                }
            }
        }
    }
    if xtel_total < 1000 {
        return Err(format!("expected >= 1000 XTEL door portals, got {xtel_total}"));
    }
    if !xtel_packed_broken.is_empty() {
        return Err(format!(
            "{} XTEL door portal(s) failed to resolve in packed index (first 10: {:?})",
            xtel_packed_broken.len(),
            &xtel_packed_broken[..xtel_packed_broken.len().min(10)]
        ));
    }
    println!(
        "[PASS 2/8] XTEL door connectivity: {} portals (resolved={}, vanilla_dangling={}, non_playable={}, empty_ext_dest={}, packed_broken=0; CellPortalGraph nodes={} edges={})",
        xtel_total,
        xtel_esm_ok,
        xtel_vanilla_missing_owner,
        xtel_non_playable_dest,
        xtel_empty_ext_dest,
        portal_graph.node_count(),
        portal_graph.edge_count(),
    );

    // -------------------------------------------------------------------------
    // 3. Cross-cell pathing (NaviGraph BFS + NavMeshGraph A*)
    // -------------------------------------------------------------------------
    let navi = NaviGraph::from_esm(esm);
    if navi.infos.is_empty() || navi.conns.is_empty() {
        return Err(format!(
            "NaviGraph empty (infos={}, conns={})",
            navi.infos.len(),
            navi.conns.len()
        ));
    }
    // Find a multi-hop exterior/world navmesh route and a door-crossing navmesh route.
    let world_ids: HashSet<u32> = esm.worlds.iter().map(|w| w.form_id).collect();
    let mut ext_route_len = 0usize;
    'outer_ext: for (&nm_a, cn_a) in &navi.conns {
        let Some(info_a) = navi.infos.get(&nm_a) else {
            continue;
        };
        if !world_ids.contains(&info_a.location_id) {
            continue;
        }
        for &nm_b in cn_a.preferred.iter().chain(cn_a.connected.iter()) {
            if nm_b == nm_a {
                continue;
            }
            if let Some(cn_b) = navi.conns.get(&nm_b) {
                for &nm_c in cn_b.preferred.iter().chain(cn_b.connected.iter()) {
                    if nm_c != nm_a && nm_c != nm_b {
                        if let Some(route) = navi.find_navmesh_route(nm_a, nm_c) {
                            if route.len() >= 3 {
                                ext_route_len = route.len();
                                break 'outer_ext;
                            }
                        }
                    }
                }
            }
        }
    }
    if ext_route_len < 3 {
        // Fall back to regular connected/preferred pairs across any two NAVMs.
        for (&nm_a, cn_a) in &navi.conns {
            for &nm_b in cn_a.connected.iter().chain(cn_a.preferred.iter()) {
                if nm_b != nm_a {
                    if let Some(route) = navi.find_navmesh_route(nm_a, nm_b) {
                        if route.len() >= 2 {
                            ext_route_len = route.len();
                            break;
                        }
                    }
                }
            }
            if ext_route_len >= 2 {
                break;
            }
        }
    }
    if ext_route_len < 2 {
        return Err("NaviGraph failed to find any multi-navmesh BFS route".into());
    }

    let mut door_to_nm: HashMap<u32, u32> = HashMap::new();
    for (&nm_id, cn) in &navi.conns {
        for &d in &cn.doors {
            if d != 0 {
                door_to_nm.entry(d).or_insert(nm_id);
            }
        }
    }
    let mut door_route_len = 0usize;
    for dp in &esm.door_portals {
        if let (Some(&nm_a), Some(&nm_b)) = (
            door_to_nm.get(&dp.door_ref_id),
            door_to_nm.get(&dp.dest_door_ref_id),
        ) {
            if nm_a != nm_b {
                if let Some(route) = navi.find_navmesh_route(nm_a, nm_b) {
                    if route.len() >= 2 {
                        door_route_len = route.len();
                        break;
                    }
                }
            }
        }
    }
    if door_route_len < 2 {
        return Err("NaviGraph failed to route across any paired XTEL interior/exterior door".into());
    }

    let mut cache = NifCache::new();
    let check_cell_astar = |label: &str, world: &str, target: CellTarget, cache: &mut NifCache| -> Result<(usize, usize), String> {
        let sc = crate::load_scene_any(packed, vfs, esm, world, &target, 0, cache)
            .map_err(|e| format!("failed loading {label} for NavMesh A*: {e}"))?;
        let graph = NavMeshGraph::from_records(&sc.navmeshes);
        if graph.is_empty() || graph.triangle_count() < 2 {
            return Err(format!("{label} NavMeshGraph empty (tris={})", graph.triangle_count()));
        }
        // Pick two well-separated vertices (trying several pairs across navmesh triangles).
        let mut path_len = 0usize;
        'nm_search: for nm in &sc.navmeshes {
            if nm.vertices.len() < 4 || nm.triangles.len() < 2 {
                continue;
            }
            let n = nm.triangles.len();
            let a_tri = nm.triangles[0];
            let a = Vec3::from_array(nm.vertices[a_tri.verts[0] as usize]);
            for target_idx in [n / 2, n / 4, n.saturating_sub(1), 1] {
                if target_idx >= n {
                    continue;
                }
                let b_tri = nm.triangles[target_idx];
                let b = Vec3::from_array(nm.vertices[b_tri.verts[0] as usize]);
                let (dx, dy, dz) = (a.x - b.x, a.y - b.y, a.z - b.z);
                if dx * dx + dy * dy + dz * dz < 1.0 {
                    continue;
                }
                let p = graph.find_path(a, b);
                if !p.is_empty() {
                    path_len = p.len();
                    break 'nm_search;
                }
            }
        }
        if path_len == 0 {
            return Err(format!("{label} NavMeshGraph A* returned empty path"));
        }
        Ok((graph.triangle_count(), path_len))
    };
    let (gs_tris, gs_plen) =
        check_cell_astar("GSDocMitchellHouse", "WastelandNV", CellTarget::Name("GSDocMitchellHouse".into()), &mut cache)?;
    let (strip_tris, strip_plen) =
        check_cell_astar("TheStripWorldNew(0,1)", "TheStripWorldNew", CellTarget::Grid(0, 1), &mut cache)?;
    println!(
        "[PASS 3/8] Cross-cell pathing: NaviGraph (infos={}, conns={}, ext_hops={}, door_hops={}), A* Doc={} tris ({} pts), Strip={} tris ({} pts)",
        navi.infos.len(),
        navi.conns.len(),
        ext_route_len,
        door_route_len,
        gs_tris,
        gs_plen,
        strip_tris,
        strip_plen,
    );

    // -------------------------------------------------------------------------
    // 4. All 436 quests integrity
    // -------------------------------------------------------------------------
    let mut total_stages = 0usize;
    let mut total_objectives = 0usize;
    let mut quests_with_script = 0usize;
    let mut missing_quest_scripts = 0usize;
    for (&fid, q) in &esm.quests {
        if fid == 0 || q.form_id != fid {
            return Err(format!("invalid quest form_id mismatch: key=0x{fid:08X} rec=0x{:08X}", q.form_id));
        }
        total_stages += q.stages.len();
        total_objectives += q.objectives.len();
        if let Some(sid) = q.script_id {
            quests_with_script += 1;
            if !esm.scripts.contains_key(&sid) {
                missing_quest_scripts += 1;
            }
        }
        for st in &q.stages {
            let _ = (st.index, st.entries.len(), st.result_scripts().count());
        }
        for obj in &q.objectives {
            let _ = (obj.index, obj.text.len(), obj.target_refs.len(), obj.target_conditions.len());
        }
    }
    if esm.quests.len() < 436 {
        return Err(format!("expected >= 436 quests, got {}", esm.quests.len()));
    }
    println!(
        "[PASS 4/8] Quests integrity: {} quests (stages={}, objectives={}, scripts={}, missing_script_refs={})",
        esm.quests.len(),
        total_stages,
        total_objectives,
        quests_with_script,
        missing_quest_scripts,
    );

    // -------------------------------------------------------------------------
    // 5. Split-mount VFS, audio, radio, music, Credits.txt & Pack v25 metadata
    // -------------------------------------------------------------------------
    if let Some(ds) = packed {
        for extra in ds.extra_data_dirs() {
            if let Some(name) = extra.file_name().and_then(|n| n.to_str()) {
                let bogus_sfx = format!("{name}\\sound\\");
                let bogus_mus = format!("{name}\\music\\");
                if !vfs.list_with_prefix(&bogus_sfx, "").is_empty()
                    || !vfs.list_with_prefix(&bogus_mus, "").is_empty()
                {
                    return Err(format!(
                        "VFS indexed bogus shard-prefixed keys under '{name}\\'"
                    ));
                }
            }
        }
    }
    for sfx_key in [
        "sound\\fx\\ui\\pipboy\\ui_pipboy_select.wav",
        "sound\\fx\\drs\\drs_woodlight_01_open.wav",
        "sound\\fx\\ui\\menu\\ui_menu_ok.wav",
    ] {
        let bytes = vfs
            .read(sfx_key)
            .map_err(|e| format!("SFX VFS read failed for '{sfx_key}': {e}"))?;
        if bytes.len() < 44 {
            return Err(format!("SFX '{sfx_key}' too short ({} bytes)", bytes.len()));
        }
    }
    let pipboy_sfx_list = vfs.list_with_prefix("sound\\fx\\ui\\pipboy\\", ".wav");
    if pipboy_sfx_list.is_empty() {
        return Err("VFS list_with_prefix returned 0 Pip-Boy .wav files".into());
    }
    let music_cat = MusicCatalog::scan_dirs(&roots);
    if music_cat.is_empty() {
        return Err(format!("MusicCatalog::scan_dirs found 0 tracks across {:?}", roots));
    }
    if music_cat.len() > 250 {
        return Err(format!(
            "MusicCatalog::scan_dirs double-counted tracks ({} > 250) across {:?}",
            music_cat.len(),
            roots
        ));
    }
    let radio_tracks = find_mojave_radio_mp3s_in_roots(&roots);
    if radio_tracks.len() < 10 {
        return Err(format!(
            "expected >= 10 radio tracks across {:?}, found {}",
            roots,
            radio_tracks.len()
        ));
    }
    let radio_mgr = RadioManager::from_esm(esm, &radio_tracks);
    let station_edids: Vec<String> = radio_mgr
        .all_stations()
        .iter()
        .map(|s| format!("{}(tracks={},dj={})", s.edid, s.tracks.len(), s.dj_info_count))
        .collect();
    if radio_mgr.all_stations().len() < 3 {
        return Err(format!("expected >= 3 radio stations, got {:?}", station_edids));
    }

    let mut voice_summary = String::from("raw");
    if let Some(ds) = packed {
        let vpack = ds.voices().ok_or("packed dataset missing voices.obvox")?;
        let dialogue = esm.dialogue();
        let vcg01_id = esm
            .quests
            .values()
            .find(|q| q.edid.eq_ignore_ascii_case("VCG01"))
            .map(|q| q.form_id)
            .ok_or("VCG01 quest missing")?;
        let mut vcg01_keys: HashSet<String> = HashSet::new();
        for info in &dialogue.infos {
            if info.quest_id != vcg01_id {
                continue;
            }
            for r_idx in 0..info.responses.len().max(1) {
                let rnum = info
                    .response_numbers
                    .get(r_idx)
                    .copied()
                    .filter(|&n| n > 0)
                    .unwrap_or((r_idx + 1) as u8);
                let suffix = format!(":{:08x}:{}", info.form_id, rnum);
                vcg01_keys.insert(suffix);
            }
        }
        let mut doc_cnt = 0usize;
        let mut victor_cnt = 0usize;
        let mut rnv_cnt = 0usize;
        let mut narrator_cnt = 0usize;
        let mut matched_vcg01_suffixes: HashSet<String> = HashSet::new();
        for k in vpack.keys() {
            if k.starts_with("maleuniquedocmitchell:") {
                doc_cnt += 1;
            } else if k.starts_with("robotvictor:") || k.starts_with("maleuniquevictor:") {
                victor_cnt += 1;
            } else if k.starts_with("maleuniquemrnewvegas:") {
                rnv_cnt += 1;
            } else if k.starts_with("maleuniquenarrator:") {
                narrator_cnt += 1;
            }
            if let Some(pos) = k.find(':') {
                let suf = &k[pos..];
                if vcg01_keys.contains(suf) {
                    matched_vcg01_suffixes.insert(suf.to_string());
                }
            }
        }
        let vcg01_hits = matched_vcg01_suffixes.len();
        if doc_cnt == 0 || victor_cnt == 0 || rnv_cnt == 0 || narrator_cnt == 0 {
            return Err(format!(
                "missing expected voice types in voices.obvox (doc={doc_cnt}, victor={victor_cnt}, rnv={rnv_cnt}, narrator={narrator_cnt})"
            ));
        }
        voice_summary = format!(
            "total={} (shards={}, vcg01={vcg01_hits}/{}, doc={doc_cnt}, victor={victor_cnt}, rnv={rnv_cnt}, narrator={narrator_cnt})",
            vpack.len(),
            vpack.shard_count(),
            vcg01_keys.len(),
        );
    }

    if esm.notes.len() != 894 {
        return Err(format!("expected 894 NOTE records (Pack v25), got {}", esm.notes.len()));
    }
    let repair_npcs: Vec<_> = esm
        .npcs
        .values()
        .filter(|n| n.offers_repair() && n.repair_skill > 0)
        .collect();
    if repair_npcs.is_empty() {
        return Err("no NPC with offers_repair() && repair_skill > 0 (Pack v25 gap)".into());
    }
    let major_knight_skill = esm
        .npcs
        .values()
        .find(|n| n.edid.to_ascii_lowercase().contains("majorknight"))
        .map(|n| n.repair_skill)
        .unwrap_or(0);
    let term_scripts = esm
        .terminals
        .values()
        .flat_map(|t| t.items.iter())
        .filter(|it| !it.result_script.is_empty())
        .count();
    if term_scripts == 0 {
        return Err("no TerminalMenuItem.result_script populated (Pack v25 gap)".into());
    }
    let credits_path = find_file_case_insensitive(&root_refs, "Credits.txt")
        .ok_or_else(|| format!("Credits.txt not found across {:?}", roots))?;
    let credits_len = std::fs::metadata(&credits_path)
        .map(|m| m.len())
        .unwrap_or(0);
    if credits_len < 1024 {
        return Err(format!("Credits.txt too small ({credits_len} bytes)"));
    }
    println!(
        "[PASS 5/8] Split-mount & v25: roots={}, pipboy_sfx={} (sfx_archive={}), music={} tracks, radio={} tracks, stations={:?}, voices={}, notes={}, repair_npcs={} (MajorKnight={}), term_scripts={}, Credits.txt={} B",
        roots.len(),
        pipboy_sfx_list.len(),
        packed.and_then(PackedDataset::sfx).map(|s| s.len()).unwrap_or(0),
        music_cat.len(),
        radio_tracks.len(),
        station_edids,
        voice_summary,
        esm.notes.len(),
        repair_npcs.len(),
        major_knight_skill,
        term_scripts,
        credits_len,
    );

    // -------------------------------------------------------------------------
    // 6. O(1) lookup performance
    // -------------------------------------------------------------------------
    let mut lookup_budget = Ok(());
    if let Some(ds) = packed {
        if !ds.has_actor_cell_index() {
            return Err("packed dataset missing actor_cells.bin index".into());
        }
        let sample_grids = [
            (-16, -5), (-15, -6), (-10, 0), (0, 0), (5, 5), (-18, -10), (10, -4), (-12, 8), (2, -12), (99, 99),
        ];
        let t_lookup = Instant::now();
        let mut tile_hits = 0usize;
        let mut cell_hits = 0usize;
        for i in 0..100usize {
            let (gx, gy) = sample_grids[i % sample_grids.len()];
            if ds.find_exterior_tile("WastelandNV", gx, gy).is_some() {
                tile_hits += 1;
            }
            let target = match i % 4 {
                0 => CellTarget::Name("GSDocMitchellHouse".into()),
                1 => CellTarget::Name("Endgame".into()),
                2 => CellTarget::Name("LegateCampTent".into()),
                _ => CellTarget::Grid(gx, gy),
            };
            if let Some(e) = ds.find_cell_for_target("WastelandNV", &target) {
                let _ = ds.resolve_pack_file(&format!("cells/{}.obcell", e.key));
                cell_hits += 1;
            }
        }
        let lookup_ms = t_lookup.elapsed().as_secs_f64() * 1000.0;

        let t_miss = Instant::now();
        for i in 0..100u32 {
            if ds
                .find_actor_instance_in_packed_cells(esm, 0xFEFF_0000 + i, 0xFEFF_1000 + i)
                .is_some()
            {
                return Err("unexpected actor hit for bogus FormID".into());
            }
        }
        let miss_ms = t_miss.elapsed().as_secs_f64() * 1000.0;

        // A HashMap's first persistent reference changes per process and may be a
        // cut actor. Sample indexed refs deterministically, spanning small to large
        // cells, and include the opening actor. Disable the base-template fallback
        // so an unrelated instance with the requested ID pasted on cannot pass.
        let mut samples: Vec<_> = esm.persistent_actors.values()
            .filter(|a| !a.is_creature && a.ref_id != 0 && a.base_id != 0)
            .filter_map(|a| ds.indexed_actor_cell(a.ref_id)
                .map(|cell| (cell.byte_len, a.ref_id, a.base_id)))
            .collect();
        samples.sort_unstable();
        let doc = samples.iter().find(|(_, _, base)| {
            esm.npcs.get(base).is_some_and(|n| n.edid.eq_ignore_ascii_case("DocMitchell"))
        }).copied().ok_or("opening NPC missing from persistent actor index")?;
        let mut targets = vec![doc];
        for i in 0..=8 {
            let sample = samples[i * (samples.len() - 1) / 8];
            if !targets.contains(&sample) {
                targets.push(sample);
            }
        }
        let static_accesses = || ds.statics().map(|s| {
            let stats = s.cache_stats();
            (stats.hits, stats.misses)
        });
        let before = static_accesses();
        let mut hits_ms = Vec::new();
        for &(bytes, id, base) in &targets {
            let t_hit = Instant::now();
            let hit = ds.find_actor_instance_in_packed_cells(esm, id, 0)
                .ok_or_else(|| format!("indexed actor {id:08X} could not be decoded"))?;
            let ms = t_hit.elapsed().as_secs_f64() * 1000.0;
            if hit.form_id != id || hit.base_id != base {
                return Err(format!("wrong actor for {id:08X}/{base:08X}: {:08X}/{:08X}", hit.form_id, hit.base_id));
            }
            println!("  actor lookup ref={id:08X} cell_bytes={bytes} elapsed_ms={ms:.3}");
            hits_ms.push(ms);
        }
        if before != static_accesses() {
            return Err("actor lookup accessed unrelated static geometry".into());
        }
        hits_ms.sort_by(f64::total_cmp);
        let worst = hits_ms[hits_ms.len() - 1];
        let median = hits_ms[hits_ms.len() / 2];
        let total_o1_ms = lookup_ms + miss_ms;
        // A slow legacy cell must fail the command, but still exercise streaming and decoding.
        lookup_budget = check_lookup_budget(total_o1_ms, worst);
        let verdict = if lookup_budget.is_ok() { "PASS" } else { "FAIL" };
        println!(
            "[{verdict} 6/8] 100 tile/cell/file lookups={lookup_ms:.2} ms (tile_hits={tile_hits}, cell_hits={cell_hits}), 100 actor misses={miss_ms:.2} ms, {} exact hits median={median:.2} ms max={worst:.2} ms (limit < 50 ms)",
            hits_ms.len(),
        );
    } else {
        println!("[SKIP 6/8] Lookup performance requires packed data");
    }

    // -------------------------------------------------------------------------
    // 7. Full-map WorldStreamer cruise & 10-world switch
    // -------------------------------------------------------------------------
    if let Some(ds) = packed {
        let rpg = RpgState::new_game(esm);
        let mut lod_mgr = WorldLodManager::default();
        let lod_pack = ds.world_lod();
        let index_bytes = ds.manifest().index_bytes as usize;
        let mut touched_shards: HashSet<String> = HashSet::new();
        let mut record_shard = |world: &str, gx: i32, gy: i32| {
            if let Some(e) = ds.find_exterior_tile(world, gx, gy) {
                let p = ds.resolve_pack_file(&format!("cells/{}.obcell", e.key));
                if let Ok(rel) = p.strip_prefix(data_dir) {
                    if let Some(first) = rel.components().next() {
                        touched_shards.insert(first.as_os_str().to_string_lossy().into_owned());
                    }
                }
            }
        };

        let mut nif_cache = NifCache::new();
        let waypoints = [
            ("Goodsprings", (-16, -5)),
            ("Primm", (-16, -15)),
            ("Novac", (1, -11)),
            ("BoulderCity", (11, -3)),
            ("NewVegas", (0, 6)),
            ("HooverDam", (21, -2)),
            ("LakeMead", (16, 8)),
        ];
        // Snap each waypoint to its nearest actually-packed tile in WastelandNV.
        let wnv_grids = ds.exterior_tile_grids("WastelandNV");
        let nearest = |grids: &[(i32, i32)], (tx, ty): (i32, i32)| -> (i32, i32) {
            grids
                .iter()
                .copied()
                .min_by_key(|&(gx, gy)| (gx - tx).abs() + (gy - ty).abs())
                .unwrap_or((tx, ty))
        };
        let start = nearest(&wnv_grids, waypoints[0].1);
        let (mut streamer, _) = WorldStreamer::open_with_tile_loader(
            esm,
            "WastelandNV",
            start.0,
            start.1,
            1,
            &mut nif_cache,
            0,
            |tx, ty| {
                record_shard("WastelandNV", tx, ty);
                Ok(ds
                    .load_exterior_tile_filtered("WastelandNV", tx, ty, |rid| {
                        rpg.is_ref_enabled(esm, rid)
                    })?
                    .map(|sc| CellChunk::from_tile_scene((tx, ty), sc)))
            },
        )
        .map_err(|e| format!("WorldStreamer::open_with_tile_loader failed: {e}"))?;
        streamer.record_index_bytes(index_bytes);

        let sync_lod_and_budget = |streamer: &mut WorldStreamer, lod_mgr: &mut WorldLodManager, world: &str, gx: i32, gy: i32| {
            if let Some(lp) = lod_pack {
                let w_low = world.to_ascii_lowercase();
                if lod_mgr.world_edid() != w_low {
                    let cat = if lp.has_world(&w_low) {
                        lp.to_catalog(&w_low)
                    } else {
                        WorldLodCatalog::new(&w_low)
                    };
                    lod_mgr.switch_catalog(cat);
                }
                let active: HashSet<(i32, i32)> = HashSet::new();
                let _ = lod_mgr.update_with_loader((gx, gy), &active, |k| {
                    lp.read_tile_mesh(&w_low, k).ok().flatten()
                });
                streamer.record_lod_bytes(lod_mgr.stats.memory_bytes);
            }
            if let Some(st) = ds.statics() {
                streamer.record_statics_lru_bytes(st.cached_bytes());
            }
        };
        sync_lod_and_budget(&mut streamer, &mut lod_mgr, "WastelandNV", start.0, start.1);

        for &(_lbl, wp) in &waypoints[1..] {
            let g = nearest(&wnv_grids, wp);
            let pos = Vec3::new(g.0 as f32 * 4096.0 + 2048.0, g.1 as f32 * 4096.0 + 2048.0, 0.0);
            let _ = streamer
                .update_for_player_with_loader(pos, &mut nif_cache, 0, |tx, ty| {
                    record_shard("WastelandNV", tx, ty);
                    Ok(ds
                        .load_exterior_tile_filtered("WastelandNV", tx, ty, |rid| {
                            rpg.is_ref_enabled(esm, rid)
                        })?
                        .map(|sc| CellChunk::from_tile_scene((tx, ty), sc)))
                })
                .map_err(|e| format!("cruise step {g:?} failed: {e}"))?;
            sync_lod_and_budget(&mut streamer, &mut lod_mgr, "WastelandNV", g.0, g.1);
        }

        // Switch across ALL 11 playable worlds.
        for &w_edid in PLAYABLE_WORLDS_EXPECTED {
            let grids = ds.exterior_tile_grids(w_edid);
            let center = grids[grids.len() / 2];
            let _ = streamer
                .switch_world_with_loader(
                    esm,
                    w_edid,
                    center.0,
                    center.1,
                    1,
                    &mut nif_cache,
                    0,
                    |tx, ty| {
                        record_shard(w_edid, tx, ty);
                        Ok(ds
                            .load_exterior_tile_filtered(w_edid, tx, ty, |rid| {
                                rpg.is_ref_enabled(esm, rid)
                            })?
                            .map(|sc| CellChunk::from_tile_scene((tx, ty), sc)))
                    },
                )
                .map_err(|e| format!("world switch to '{w_edid}' failed: {e}"))?;
            sync_lod_and_budget(&mut streamer, &mut lod_mgr, w_edid, center.0, center.1);
        }

        let stats = streamer.budget_stats();
        let rss_mib = peak_rss_mib();
        if stats.evicted_tiles == 0 {
            return Err("WorldStreamer evicted_tiles == 0 after full-map cruise".into());
        }
        if stats.peak_total_bytes > STREAMING_MEMORY_BUDGET_BYTES {
            return Err(format!(
                "WorldStreamer peak_total_bytes {:.2} MiB exceeded 256 MiB budget (lod={:.2}, statics_lru={:.2}, index={:.2})",
                stats.peak_total_mib(),
                stats.lod_bytes as f64 / (1024.0 * 1024.0),
                stats.statics_lru_bytes as f64 / (1024.0 * 1024.0),
                stats.index_bytes as f64 / (1024.0 * 1024.0),
            ));
        }
        let mut shards_sorted: Vec<_> = touched_shards.into_iter().collect();
        shards_sorted.sort();
        println!(
            "[PASS 7/8] Streaming cruise + 10-world switch: evicted_tiles={}, peak_total={:.2} MiB (<= 256 MiB; lod={:.2}, peak_lod={:.2}, statics_lru={:.2}, index={:.2} MiB), shards={:?}, peak_rss={:.1} MiB",
            stats.evicted_tiles,
            stats.peak_total_mib(),
            stats.lod_bytes as f64 / (1024.0 * 1024.0),
            lod_mgr.stats.peak_memory_bytes as f64 / (1024.0 * 1024.0),
            stats.statics_lru_bytes as f64 / (1024.0 * 1024.0),
            stats.index_bytes as f64 / (1024.0 * 1024.0),
            shards_sorted,
            rss_mib,
        );
    } else {
        println!("[SKIP 7/8] Streaming cruise requires packed data");
    }

    // -------------------------------------------------------------------------
    // 8. Pack v25 schema header & in-memory roundtrip
    // -------------------------------------------------------------------------
    if PACK_SCHEMA_VERSION < 25 {
        return Err(format!("expected PACK_SCHEMA_VERSION >= 25, got {PACK_SCHEMA_VERSION}"));
    }
    if let Some(ds) = packed {
        if ds.manifest().version < 25 {
            return Err(format!("expected packed manifest version >= 25, got {}", ds.manifest().version));
        }
    }
    let mut synth = EsmIndex::from_parts(
        std::path::PathBuf::new(),
        HashMap::new(), HashMap::new(), HashMap::new(), HashMap::new(), HashMap::new(),
        HashMap::new(), HashMap::new(), HashMap::new(), HashMap::new(), HashMap::new(),
        HashMap::new(), HashMap::new(), HashMap::new(), HashMap::new(), HashMap::new(),
        HashMap::new(), HashMap::new(), HashMap::new(), HashMap::new(), HashMap::new(),
        HashMap::new(), HashMap::new(), HashMap::new(),
        Vec::new(), Vec::new(), HashMap::new(), None, None,
    );
    synth.npcs.insert(
        1,
        NpcRecord {
            form_id: 1, edid: "Mech".into(), full_name: "Mech".into(), is_female: false,
            acbs_flags: 0, level: 5, base_health: 100, aggression: 0, services: 0x0002_0000,
            race_id: None, voice_type_id: None, template_id: None, hair_id: None,
            hair_color: None, eyes_id: None, head_parts: Vec::new(), skeleton_model: None,
            inventory: Vec::new(), item_counts: Vec::new(), factions: Vec::new(),
            packages: Vec::new(), script_id: None, combat_style_id: None, class_id: None,
            starts_dead: false, repair_skill: 85,
            fggs: None, fgga: None, fgts: None,
            stats: Default::default(),
        },
    );
    synth.terminals.insert(
        2,
        TerminalRecord {
            form_id: 2, edid: "Term".into(), full_name: "Term".into(), desc: String::new(),
            difficulty: 0, flags: 2,
            items: vec![TerminalMenuItem {
                label: "Open".into(), result_text: "OK".into(), note_id: None,
                flags: 1, item_id: Some(3), sub_menu_id: Some(4), result_script: vec![1, 2, 3, 4],
                ..Default::default()
            }],
        },
    );
    synth.notes.insert(
        3,
        NoteRecord {
            form_id: 3, edid: "N1".into(), full_name: "便签".into(), note_type: 1, text: "内容".into(), tnam_form_id: None,
        },
    );
    let enc = encode_esm_index(&synth);
    let dec = decode_esm_index(&enc, std::path::PathBuf::new())
        .map_err(|e| format!("v25 roundtrip decode failed: {e}"))?;
    if dec.npcs[&1].repair_skill != 85
        || dec.terminals[&2].items[0].result_script != vec![1, 2, 3, 4]
        || dec.notes[&3].text != "内容"
    {
        return Err("Pack v25 roundtrip lost fields".into());
    }
    // If running against an extracted split-mount next to a `gzla/` directory (e.g. `.../mounted/Data`
    // with `.../gzla/*.gzla`), verify every `.gzla` archive via `verify_gzla_archive`.
    let mut gzla_verified_note = String::new();
    let gzla_dir_cand = data_dir
        .parent()
        .and_then(Path::parent)
        .map(|p| p.join("gzla"))
        .filter(|p| p.is_dir())
        .or_else(|| data_dir.parent().map(|p| p.join("gzla")).filter(|p| p.is_dir()));
    if let Some(gdir) = gzla_dir_cand {
        let mut gzla_files: Vec<PathBuf> = std::fs::read_dir(&gdir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.is_file()
                    && p.extension()
                        .and_then(|e| e.to_str())
                        .map(|e| e.eq_ignore_ascii_case("gzla"))
                        .unwrap_or(false)
            })
            .collect();
        gzla_files.sort();
        if !gzla_files.is_empty() {
            if gzla_files.len() > GZLA_MAX_ASSETS {
                return Err(format!(
                    "gzla dir has {} parts (> {GZLA_MAX_ASSETS})",
                    gzla_files.len()
                ));
            }
            let mut sum_entries = 0usize;
            let mut sum_unpacked = 0u64;
            for gf in &gzla_files {
                let rep = verify_gzla_archive(gf)
                    .map_err(|e| format!("verify_gzla_archive({}) failed: {e}", gf.display()))?;
                if rep.size > GZLA_MAX_PART_BYTES {
                    return Err(format!(
                        "{} size {} exceeds 2 GiB",
                        gf.display(),
                        rep.size
                    ));
                }
                sum_entries += rep.entry_count;
                sum_unpacked += rep.unpacked_bytes;
            }
            if sum_entries > GZLA_MAX_ENTRIES {
                return Err(format!("total gzla entries {sum_entries} > {GZLA_MAX_ENTRIES}"));
            }
            if sum_unpacked > GZLA_MAX_SPLIT_UNPACKED_BYTES {
                return Err(format!(
                    "total gzla unpacked {sum_unpacked} > {GZLA_MAX_SPLIT_UNPACKED_BYTES}"
                ));
            }
            gzla_verified_note = format!(
                ", verify_gzla_archive={}/{} OK (entries={sum_entries}, unpacked={:.2} MiB)",
                gzla_files.len(),
                gzla_files.len(),
                sum_unpacked as f64 / (1024.0 * 1024.0)
            );
        }
    }
    println!(
        "[PASS 8/8] Pack v{PACK_SCHEMA_VERSION} roundtrip verified{gzla_verified_note} (total elapsed {:.2}s, peak_rss={:.1} MiB)",
        t_all.elapsed().as_secs_f64(),
        peak_rss_mib(),
    );
    lookup_budget
}
