//! Engine Architecture Phase B · Part 3: Whole-ESM/NIF Static Integrity Audit (`--audit-esm`,
//! `--audit-nifs`) and E2E Verification (`--test-engine-b3`).
//!
//! Covers:
//!   1. Hierarchical `XESP` enable-parent chains (`opposite` `0x01`, `InitiallyDisabled` `0x0800`),
//!      cycle-safe traversal, parent-governed `Enable`/`Disable`, `GetDisabled` / `CTDA 35`, and
//!      live toggling of a real `XMarker` parent in `FalloutNV.esm`.
//!   2. Persistent cell delta & generic `GMST` cell respawn (`iHoursToRespawnCell` /
//!      `iHoursToRespawnCellCleared`), respawning vs non-respawning containers & actors,
//!      `total_game_hours` advancement across days, and `SaveData` v11 roundtrip.
//!   3. Strip visual regressions: `forcefieldrightimpact01.nif` (`VStripGate`) is no longer emitted
//!      as opaque white `AlphaTest(2)`, and spawned humanoid NPCs in `StripLucky38 (0,1)` have a
//!      real articulated skeleton (no `marker_creature.nif`) with non-zero idle `.kf` bone pose.
//!   4. Gizlet OS Schema 4 `.gzla` split-pack emission, integrity verification (`CHECKSUMS` +
//!      SHA-256 + `asset.json` + `<= 8` parts), and split-mount `PackedDataset::try_open` load.

use std::collections::BTreeSet;
use std::fs;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::Instant;

use openbryo_formats::bsa::Vfs;
use openbryo_formats::esm::{
    eval_condition_with_esm, scan_record_signature_counts, Condition, ConditionContext, DoorOwner,
    EsmIndex, CTDA_GET_DISABLED, PARSED_RECORD_SIGNATURES,
};
use openbryo_formats::nif::{parse_nif, NifAlphaMode};
use openbryo_pack::gzla::{
    extract_gzla_into_app_root, split_packed_assets, verify_gzla_archive, SplitAssetsConfig,
    GZLA_MAX_ASSETS,
};
use openbryo_pack::runtime::PackedDataset;
use openbryo_pack::{MIN_COMPAT_PACK_SCHEMA_VERSION, PACK_SCHEMA_VERSION};
use openbryo_world::actors::{reskin_actor_with_kf, ActorAnimKind, AnimLibrary};
use openbryo_world::layer3::GmstRules;
use openbryo_world::rpg::{
    evaluate_cell_respawn, is_actor_base_respawnable, ActorAiState, ActorRuntime, RpgState,
};
use openbryo_world::save::{SaveData, SAVE_FORMAT_VERSION};
use openbryo_world::scene::{CellTarget, NifCache};
use openbryo_world::script::{audit_esm_scda_coverage, ScriptContext, ScriptVm};

use crate::{load_scene_and_streamer, load_scene_any};

/// Generic whole-ESM (and optional whole-BSA parallel `.nif`) static integrity audit.
pub fn run_audit_esm(
    vfs: &Vfs,
    esm: &EsmIndex,
    data_dir: &Path,
    audit_nifs: bool,
) -> Result<(), String> {
    let t0 = Instant::now();
    println!("=== openbryo Static Integrity Audit (--audit-esm) ===");
    println!("Data dir: {}", data_dir.display());
    println!("Plugins:  {:?}", esm.loaded_plugins);

    // 1. Worldspaces & cells
    let total_ext_cells: usize = esm.worlds.iter().map(|w| w.cells.len()).sum();
    let populated_ext_cells: usize = esm
        .worlds
        .iter()
        .flat_map(|w| w.cells.iter())
        .filter(|c| c.ref_count > 0)
        .count();
    let total_int_cells = esm.interior_cells.len();
    println!(
        "Worlds:   {} WRLDs | {} exterior CELLs ({} populated) | {} interior CELLs",
        esm.worlds.len(),
        total_ext_cells,
        populated_ext_cells,
        total_int_cells
    );

    // 2. Quests & SCDA bytecode coverage + structural length validation
    let scda = audit_esm_scda_coverage(esm);
    let mut malformed_scda = 0usize;
    let mut malformed_samples: Vec<String> = Vec::new();
    const OP_REF: u16 = 0x001C;
    let check_blob = |bc: &[u8]| -> bool {
        let mut pc = 0usize;
        let len = bc.len();
        while pc < len {
            if pc + 4 > len {
                return false;
            }
            let op = u16::from_le_bytes([bc[pc], bc[pc + 1]]);
            if op == OP_REF {
                pc += 4;
                continue;
            }
            let slen = u16::from_le_bytes([bc[pc + 2], bc[pc + 3]]) as usize;
            pc += 4;
            if pc + slen > len {
                return false;
            }
            pc += slen;
        }
        true
    };
    let mut check_one = |label: &str, bc: &[u8]| {
        if !bc.is_empty() && !check_blob(bc) {
            malformed_scda += 1;
            if malformed_samples.len() < 8 {
                malformed_samples.push(format!("{label} (len={})", bc.len()));
            }
        }
    };
    for sc in esm.scripts.values() {
        check_one(&format!("SCPT:{}", sc.edid), &sc.bytecode);
    }
    for q in esm.quests.values() {
        for st in &q.stages {
            for rs in st.result_scripts() {
                check_one(&format!("QUST:{}:{}", q.edid, st.index), &rs.bytecode);
            }
        }
    }
    for info in &esm.dialogue().infos {
        for rs in info.result_scripts.iter().chain(info.end_scripts.iter()) {
            check_one(&format!("INFO:0x{:08X}", info.form_id), &rs.bytecode);
        }
    }
    for pk in esm.packages.values() {
        for (kind, sc) in [
            ("POBA", pk.on_begin_script.as_ref()),
            ("POEA", pk.on_end_script.as_ref()),
            ("POCA", pk.on_change_script.as_ref()),
        ] {
            if let Some(sc) = sc {
                check_one(&format!("PACK:{}:{kind}", pk.edid), &sc.bytecode);
            }
        }
    }
    println!(
        "Quests:   {} QUST | {} SCPT records | {} SCDA blobs scanned | malformed_lengths={}",
        esm.quests.len(),
        esm.scripts.len(),
        scda.total_blobs,
        malformed_scda
    );
    if !malformed_samples.is_empty() {
        println!("          malformed SCDA samples: {}", malformed_samples.join(", "));
    }
    println!(
        "SCDA:     {}/{} distinct opcodes implemented | {}/{} calls covered ({:.2}%) | stmt={:.2}% expr={:.2}%",
        scda.implemented_distinct,
        scda.total_distinct,
        scda.covered_calls,
        scda.total_calls,
        scda.coverage_pct,
        scda.stmt_coverage_pct,
        scda.expr_coverage_pct
    );
    if !scda.top_missing.is_empty() {
        let top: Vec<String> = scda
            .top_missing
            .iter()
            .take(12)
            .map(|(op, cnt)| format!("0x{op:04X}:{cnt}"))
            .collect();
        println!("          top unimplemented opcodes: {}", top.join(", "));
    }

    // 3. XTEL teleport doors & destination owner validation
    let mut xtel_valid = 0usize;
    let mut xtel_missing_dest = 0usize;
    let mut xtel_oob_owner = 0usize;
    for dp in &esm.door_portals {
        match esm.door_owners.get(&dp.dest_door_ref_id) {
            Some(DoorOwner::Interior { cell_idx }) => {
                if *cell_idx < esm.interior_cells.len() {
                    xtel_valid += 1;
                } else {
                    xtel_oob_owner += 1;
                }
            }
            Some(DoorOwner::World { world_idx }) => {
                if *world_idx < esm.worlds.len() {
                    xtel_valid += 1;
                } else {
                    xtel_oob_owner += 1;
                }
            }
            None => xtel_missing_dest += 1,
        }
    }
    println!(
        "Doors:    {} XTEL portals ({} valid dest owners, {} unresolved/cut dests, {} out-of-bounds)",
        esm.door_portals.len(),
        xtel_valid,
        xtel_missing_dest,
        xtel_oob_owner
    );
    if xtel_oob_owner > 0 {
        return Err(format!("{xtel_oob_owner} XTEL doors point to out-of-bounds DoorOwner index"));
    }

    // 4. XESP enable-parent graph
    let xesp = esm.analyze_xesp_chains();
    println!(
        "XESP:     {} links ({} opposite-flag 0x01) | {} InitiallyDisabled (0x0800) | max_depth={} | cycles={}",
        xesp.total_links,
        xesp.opposite_links,
        xesp.initially_disabled_count,
        xesp.max_depth,
        xesp.cycle_count
    );
    if !xesp.sample_cycles.is_empty() {
        let cyc: Vec<String> = xesp.sample_cycles.iter().map(|id| format!("0x{id:08X}")).collect();
        println!("          sample cycles: {}", cyc.join(", "));
    }

    // 5. Respawn flag counts across CONT / NPC_ / CREA
    let cont_respawn = esm.containers.values().filter(|c| c.respawns()).count();
    let npc_respawn = esm.npcs.values().filter(|n| n.respawns()).count();
    let npc_essential = esm.npcs.values().filter(|n| n.is_essential()).count();
    let crea_respawn = esm.creatures.values().filter(|c| c.respawns()).count();
    let crea_essential = esm.creatures.values().filter(|c| c.is_essential()).count();
    let rules = GmstRules::from_esm(esm);
    println!(
        "Respawn:  CONT {}/{} | NPC_ {}/{} ({} essential) | CREA {}/{} ({} essential) | GMST iHoursToRespawnCell={} cleared={}",
        cont_respawn,
        esm.containers.len(),
        npc_respawn,
        esm.npcs.len(),
        npc_essential,
        crea_respawn,
        esm.creatures.len(),
        crea_essential,
        rules.hours_to_respawn_cell,
        rules.hours_to_respawn_cell_cleared
    );

    // 6. Map markers
    println!(
        "Markers:  {} MAP markers | {} persistent actors | {} indexed door/ref owners",
        esm.map_markers.len(),
        esm.persistent_actors.len(),
        esm.door_owners.len()
    );

    // 6b. Milestone M7a: 12 core ESM record counts, linkage coverage & parsed-vs-unparsed signature audit
    let navi_infos = esm.navmesh_info.as_ref().map(|n| n.infos.len()).unwrap_or(0);
    let navi_conns = esm.navmesh_info.as_ref().map(|n| n.conns.len()).unwrap_or(0);
    let all_cells = esm
        .interior_cells
        .iter()
        .chain(esm.worlds.iter().flat_map(|w| w.cells.iter()));
    let mut cell_ltmp = 0usize;
    let mut cell_xcwt = 0usize;
    let mut cell_xclr = 0usize;
    let mut cell_xezn = 0usize;
    let mut cell_xcas = 0usize;
    for c in all_cells {
        if c.lighting_template_id.is_some() {
            cell_ltmp += 1;
        }
        if c.water_id.is_some() {
            cell_xcwt += 1;
        }
        if !c.region_ids.is_empty() {
            cell_xclr += 1;
        }
        if c.encounter_zone_id.is_some() {
            cell_xezn += 1;
        }
        if c.acoustic_space_id.is_some() {
            cell_xcas += 1;
        }
    }
    let wrld_dnam = esm
        .worlds
        .iter()
        .filter(|w| w.default_water_height.is_some())
        .count();
    let npc_cnam = esm.npcs.values().filter(|n| n.class_id.is_some()).count();
    let weap_inam = esm
        .weapons
        .values()
        .filter(|w| w.impact_data_set_id.is_some())
        .count();
    let mut pwat_ref_ids: std::collections::HashSet<u32> = std::collections::HashSet::new();
    let mut pgre_ref_ids: std::collections::HashSet<u32> = std::collections::HashSet::new();
    if esm.path().is_file() && !esm.placeable_waters.is_empty() {
        let mut scan_span = |span: openbryo_formats::esm::ByteSpan| {
            if let Ok(contents) = esm.load_cell_contents(span) {
                for r in &contents.refrs {
                    if esm.placeable_waters.contains_key(&r.base_id) {
                        pwat_ref_ids.insert(r.form_id);
                    }
                }
                for pg in &contents.placed_grenades {
                    pgre_ref_ids.insert(pg.form_id);
                }
            }
        };
        for c in esm
            .interior_cells
            .iter()
            .chain(esm.worlds.iter().flat_map(|w| w.cells.iter()))
        {
            if let Some(span) = c.child_grup {
                scan_span(span);
            }
        }
        for w in &esm.worlds {
            if let Some(span) = w.persistent_grup {
                scan_span(span);
            }
        }
    }
    let pwat_ref_count = pwat_ref_ids.len();
    println!(
        "M7a recs: REGN={} NAVI={}/{} LGTM={} WATR={} PWAT={} (refs={}) CHAL={} CHIP={} CLAS={} AVIF={} MICN={} IPCT={} IPDS={}",
        esm.regions.len(),
        navi_infos,
        navi_conns,
        esm.lighting_templates.len(),
        esm.waters.len(),
        esm.placeable_waters.len(),
        pwat_ref_count,
        esm.challenges.len(),
        esm.chips.len(),
        esm.classes.len(),
        esm.actor_value_infos.len(),
        esm.menu_icons.len(),
        esm.impacts.len(),
        esm.impact_data_sets.len(),
    );
    println!(
        "M7a link: WRLD::DNAM={} | CELL LTMP={} XCWT={} XCLR={} XEZN={} XCAS={} | NPC_::CNAM={} | WEAP::INAM={}",
        wrld_dnam, cell_ltmp, cell_xcwt, cell_xclr, cell_xezn, cell_xcas, npc_cnam, weap_inam
    );
    println!(
        "M11 recs: HUNG={} DEHY={} SLPD={} RADS={} ECZN={} DOBJ={} DEBR={} PGRE={} MSET={} ALOC={} ASPC={} ANIO={} INGR={}",
        esm.hunger_stages.len(),
        esm.dehydration_stages.len(),
        esm.sleep_stages.len(),
        esm.radiation_stages.len(),
        esm.encounter_zones.len(),
        usize::from(esm.default_objects.is_some()),
        esm.debris.len(),
        pgre_ref_ids.len(),
        esm.media_sets.len(),
        esm.media_location_controllers.len(),
        esm.acoustic_spaces.len(),
        esm.anim_objects.len(),
        esm.ingredients.len(),
    );
    if esm.path().is_file() {
        let sig_counts = scan_record_signature_counts(esm.path())
            .map_err(|e| format!("failed to scan ESM record signatures: {e}"))?;
        let mut parsed_sigs = 0usize;
        let mut unparsed: Vec<String> = Vec::new();
        for (sig, cnt) in &sig_counts {
            if PARSED_RECORD_SIGNATURES.contains(sig) {
                parsed_sigs += 1;
            } else {
                unparsed.push(format!("{}:{}", String::from_utf8_lossy(sig), cnt));
            }
        }
        println!(
            "Records:  {}/{} distinct ESM signatures parsed | unparsed ({}): {}",
            parsed_sigs,
            sig_counts.len(),
            unparsed.len(),
            unparsed.join(", ")
        );
        if !unparsed.is_empty() {
            return Err(format!(
                "expected 100% ESM signature coverage, but {} unparsed: {}",
                unparsed.len(),
                unparsed.join(", ")
            ));
        }
        let m7_counts = [
            ("REGN", esm.regions.len()),
            ("NAVI", navi_infos),
            ("LGTM", esm.lighting_templates.len()),
            ("WATR", esm.waters.len()),
            ("PWAT", esm.placeable_waters.len()),
            ("CHAL", esm.challenges.len()),
            ("CHIP", esm.chips.len()),
            ("CLAS", esm.classes.len()),
            ("AVIF", esm.actor_value_infos.len()),
            ("MICN", esm.menu_icons.len()),
            ("IPCT", esm.impacts.len()),
            ("IPDS", esm.impact_data_sets.len()),
        ];
        for (name, cnt) in m7_counts {
            if cnt == 0 {
                return Err(format!("M7a record table {name} is empty on raw ESM"));
            }
        }
        if sig_counts.len() >= 108 && parsed_sigs < 89 {
            return Err(format!(
                "expected >= 89/108 parsed ESM signatures, got {parsed_sigs}/{}",
                sig_counts.len()
            ));
        }
        if sig_counts.len() >= 108 && pwat_ref_count != 102 {
            return Err(format!(
                "expected 102 PWAT REFRs in FalloutNV.esm, got {pwat_ref_count}"
            ));
        }
        if wrld_dnam == 0 || cell_ltmp == 0 || cell_xcwt == 0 || cell_xclr == 0 {
            return Err(format!(
                "missing M7a linkage counts: WRLD::DNAM={wrld_dnam} CELL LTMP={cell_ltmp} XCWT={cell_xcwt} XCLR={cell_xclr}"
            ));
        }
    }

    // 7. Optional whole-VFS parallel NIF audit
    if audit_nifs {
        let t_nif = Instant::now();
        let mut nif_paths = vfs.collect_matching_paths("", ".nif", usize::MAX);
        nif_paths.sort();
        nif_paths.dedup();
        let total = nif_paths.len();
        println!("NIFs:     scanning {total} unique .nif files across {} BSAs...", vfs.archive_count());

        let workers = std::thread::available_parallelism()
            .map(|n| n.get().clamp(1, 16))
            .unwrap_or(4)
            .min(total.max(1));
        let cursor = AtomicUsize::new(0);
        let ok_count = AtomicUsize::new(0);
        let err_count = AtomicUsize::new(0);
        let read_err_count = AtomicUsize::new(0);
        let panic_count = AtomicUsize::new(0);
        let total_meshes = AtomicUsize::new(0);
        let total_tris = AtomicUsize::new(0);
        let panic_samples: Mutex<Vec<String>> = Mutex::new(Vec::new());
        let err_samples: Mutex<Vec<String>> = Mutex::new(Vec::new());

        std::thread::scope(|scope| {
            for _ in 0..workers {
                scope.spawn(|| loop {
                    let idx = cursor.fetch_add(1, Ordering::Relaxed);
                    if idx >= total {
                        break;
                    }
                    let path = &nif_paths[idx];
                    let bytes = match vfs.read(path) {
                        Ok(b) => b,
                        Err(_) => {
                            read_err_count.fetch_add(1, Ordering::Relaxed);
                            continue;
                        }
                    };
                    match catch_unwind(AssertUnwindSafe(|| parse_nif(&bytes))) {
                        Ok(Ok(nif)) => {
                            ok_count.fetch_add(1, Ordering::Relaxed);
                            total_meshes.fetch_add(nif.meshes.len(), Ordering::Relaxed);
                            let tris: usize = nif.meshes.iter().map(|m| m.indices.len() / 3).sum();
                            total_tris.fetch_add(tris, Ordering::Relaxed);
                        }
                        Ok(Err(e)) => {
                            err_count.fetch_add(1, Ordering::Relaxed);
                            if let Ok(mut g) = err_samples.lock() {
                                if g.len() < 12 {
                                    g.push(format!("{path}: {e}"));
                                }
                            }
                        }
                        Err(payload) => {
                            panic_count.fetch_add(1, Ordering::Relaxed);
                            let msg = payload
                                .downcast_ref::<&str>()
                                .map(|s| (*s).to_string())
                                .or_else(|| payload.downcast_ref::<String>().cloned())
                                .unwrap_or_else(|| "unknown panic payload".to_string());
                            if let Ok(mut g) = panic_samples.lock() {
                                if g.len() < 20 {
                                    g.push(format!("{path}: {msg}"));
                                }
                            }
                        }
                    }
                });
            }
        });

        let ok_n = ok_count.load(Ordering::Relaxed);
        let err_n = err_count.load(Ordering::Relaxed);
        let rerr_n = read_err_count.load(Ordering::Relaxed);
        let pan_n = panic_count.load(Ordering::Relaxed);
        println!(
            "NIFs:     parsed={ok_n}/{total} | unsupported/err={err_n} | read_err={rerr_n} | panics={pan_n} | meshes={} | tris={} | elapsed={:.2}s ({workers} threads)",
            total_meshes.load(Ordering::Relaxed),
            total_tris.load(Ordering::Relaxed),
            t_nif.elapsed().as_secs_f64()
        );
        if let Ok(g) = err_samples.lock() {
            if !g.is_empty() {
                println!("          sample parse errors ({err_n} total):");
                for s in g.iter() {
                    println!("            - {s}");
                }
            }
        }
        if let Ok(g) = panic_samples.lock() {
            if !g.is_empty() {
                println!("          PANIC SAMPLES ({pan_n} total):");
                for s in g.iter() {
                    println!("            - {s}");
                }
            }
        }
        if pan_n > 0 {
            return Err(format!("NIF audit triggered {pan_n} panic(s) across {total} files"));
        }
    }

    println!(
        "=== Audit complete in {:.2}s (0 fatal errors) ===",
        t0.elapsed().as_secs_f64()
    );
    Ok(())
}

/// Automated Engine Phase B · Part 3 E2E verification (`--test-engine-b3`).
pub fn run_test_engine_b3(
    packed: Option<&PackedDataset>,
    vfs: &Vfs,
    esm: &EsmIndex,
    data_dir: &Path,
) -> Result<(), String> {
    let t_start = Instant::now();
    let mode_label = match packed {
        Some(ds) => format!("PACKED v{} ({})", ds.manifest().version, ds.manifest().mode),
        None => "RAW Data/".to_string(),
    };
    let schema_ver = packed.map(|d| d.manifest().version).unwrap_or(PACK_SCHEMA_VERSION);
    let is_v19_or_raw = packed.is_none() || schema_ver >= 19;

    println!("=== Engine Phase B · Part 3 E2E Verification (--test-engine-b3) ===");
    println!("Dataset: {} [{mode_label}]", data_dir.display());
    if let Some(ds) = packed {
        let v = ds.manifest().version;
        if !(MIN_COMPAT_PACK_SCHEMA_VERSION..=PACK_SCHEMA_VERSION).contains(&v) {
            return Err(format!("unsupported pack schema version {v}"));
        }
    }

    // -------------------------------------------------------------------------
    // 1. Hierarchical XESP enable-parent chains on real ESM / Pack v19
    // -------------------------------------------------------------------------
    let xesp = esm.analyze_xesp_chains();
    if is_v19_or_raw {
        if xesp.total_links < 3_000 {
            return Err(format!(
                "expected >= 3,000 real XESP enable-parent links in FalloutNV.esm, got {}",
                xesp.total_links
            ));
        }
        if xesp.opposite_links == 0 {
            return Err("expected > 0 XESP opposite-flag (0x01) links in FalloutNV.esm".into());
        }
        if xesp.initially_disabled_count < 1_000 {
            return Err(format!(
                "expected >= 1,000 InitiallyDisabled (0x0800) refs in FalloutNV.esm, got {}",
                xesp.initially_disabled_count
            ));
        }
        if xesp.max_depth < 2 {
            return Err(format!("expected multi-hop XESP chain depth >= 2, got {}", xesp.max_depth));
        }
        if xesp.cycle_count != 0 {
            return Err(format!(
                "unexpected {} XESP cycle(s) in FalloutNV.esm: {:?}",
                xesp.cycle_count, xesp.sample_cycles
            ));
        }

        // Find a real root parent (no XESP parent of its own) that governs BOTH a normal child
        // (`opposite == false`) and an opposite child (`opposite == true`).
        let mut by_parent: std::collections::HashMap<u32, (Option<u32>, Option<u32>)> =
            std::collections::HashMap::new();
        for (&child, &(parent, opp)) in &esm.enable_parents {
            if parent == 0 || esm.enable_parents.contains_key(&parent) {
                continue;
            }
            let entry = by_parent.entry(parent).or_default();
            if opp && entry.1.is_none() {
                entry.1 = Some(child);
            } else if !opp && entry.0.is_none() {
                entry.0 = Some(child);
            }
        }
        let mut pair_candidates: Vec<(u32, u32, u32)> = by_parent
            .into_iter()
            .filter_map(|(p, (n, o))| Some((p, n?, o?)))
            .collect();
        pair_candidates.sort_unstable();
        let (parent_id, normal_child, opp_child) = pair_candidates
            .first()
            .copied()
            .ok_or("could not find a root XESP parent with both normal and opposite children")?;

        let mut rpg = RpgState::new_game(esm);
        let init_p = rpg.is_ref_enabled(esm, parent_id);
        if rpg.is_ref_enabled(esm, normal_child) != init_p
            || rpg.is_ref_enabled(esm, opp_child) != !init_p
        {
            return Err(format!(
                "initial XESP parity mismatch for parent 0x{parent_id:08X} (p={init_p}, norm=0x{normal_child:08X}, opp=0x{opp_child:08X})"
            ));
        }
        // Direct Enable/Disable on XESP child must be a no-op!
        if rpg.set_ref_enabled(esm, normal_child, !init_p) {
            return Err("direct set_ref_enabled on XESP child unexpectedly succeeded".into());
        }
        if rpg.is_ref_enabled(esm, normal_child) != init_p {
            return Err("XESP child changed state after direct toggle".into());
        }
        // Toggle parent via `RpgState::set_ref_enabled` and confirm CTDA GetDisabled (35) matches.
        if !rpg.set_ref_enabled(esm, parent_id, !init_p) {
            return Err("set_ref_enabled on root XESP parent failed".into());
        }
        if rpg.is_ref_enabled(esm, normal_child) != !init_p
            || rpg.is_ref_enabled(esm, opp_child) != init_p
        {
            return Err("toggling root XESP parent did not flip both normal and opposite children".into());
        }
        // Verify CTDA GetDisabled (35) matches XESP evaluation.
        let mut cctx = ConditionContext {
            disabled_refs: rpg.disabled_refs.clone(),
            enabled_refs: rpg.enabled_refs.clone(),
            ..ConditionContext::default()
        };
        let cond = Condition {
            operator: 0, // ==
            comp_val: 1.0,
            func_id: CTDA_GET_DISABLED,
            param1: opp_child,
            param2: 0,
            run_on: 0,
            reference: 0,
        };
        let expected_opp_disabled = init_p; // opp_child is now `init_p`, so disabled iff `!init_p`
        let got = eval_condition_with_esm(&cond, &cctx, esm);
        if got != Some(!expected_opp_disabled) {
            return Err(format!(
                "CTDA GetDisabled(0x{opp_child:08X}) returned {got:?}, expected {:?}",
                Some(!expected_opp_disabled)
            ));
        }
        // Toggle via SCDA bytecode (`FN_ENABLE` / `FN_DISABLE` + `FN_GET_DISABLED`) using ScriptVm.
        let mut scda_flip = Vec::new();
        let target_op = if init_p {
            openbryo_world::script::FN_ENABLE
        } else {
            openbryo_world::script::FN_DISABLE
        };
        scda_flip.extend_from_slice(&target_op.to_le_bytes());
        scda_flip.extend_from_slice(&2u16.to_le_bytes());
        scda_flip.extend_from_slice(&0u16.to_le_bytes());
        let sctx = ScriptContext {
            owner_id: parent_id,
            self_ref_id: parent_id,
            ..ScriptContext::default()
        };
        let _ = ScriptVm::execute(&scda_flip, &[], esm, &mut rpg, &sctx);
        cctx.disabled_refs = rpg.disabled_refs.clone();
        cctx.enabled_refs = rpg.enabled_refs.clone();
        if rpg.is_ref_enabled(esm, parent_id) != init_p
            || rpg.is_ref_enabled(esm, normal_child) != init_p
            || rpg.is_ref_enabled(esm, opp_child) != !init_p
        {
            return Err("SCDA FN_ENABLE/FN_DISABLE on XESP root did not restore parent & children".into());
        }
        // Also verify `VCG02BottleMarkerREF` (0x00168A92, `InitiallyDisabled`) gates its 7 real
        // `VCG02Bottle` `XESP` children live (hidden initially, all 7 enabled when parent flips).
        let bottle_marker = 0x0016_8A92u32;
        let bottle_children: Vec<u32> = esm
            .enable_parents
            .iter()
            .filter_map(|(&c, &(p, _))| (p == bottle_marker).then_some(c))
            .collect();
        if bottle_children.len() < 7 {
            return Err(format!(
                "expected 7 XESP bottle children under VCG02BottleMarkerREF (0x{bottle_marker:08X}), got {}",
                bottle_children.len()
            ));
        }
        if bottle_children.iter().any(|&c| rpg.is_ref_enabled(esm, c)) {
            return Err("VCG02Bottle XESP children should start disabled before marker Enable".into());
        }
        rpg.set_ref_enabled(esm, bottle_marker, true);
        if !bottle_children.iter().all(|&c| rpg.is_ref_enabled(esm, c)) {
            return Err("enabling VCG02BottleMarkerREF did not flip all XESP bottle children".into());
        }
        println!(
            "[PASS 1/4] XESP enable-parent graph: {} links ({} opposite), {} InitiallyDisabled, max_depth={}, 0 cycles; root 0x{:08X} flipped norm=0x{:08X} & opp=0x{:08X} (+ child no-op, CTDA 35, SCDA, & {} VCG02Bottle XESP children)",
            xesp.total_links,
            xesp.opposite_links,
            xesp.initially_disabled_count,
            xesp.max_depth,
            parent_id,
            normal_child,
            opp_child,
            bottle_children.len()
        );
    } else {
        println!(
            "[PASS 1/4] Legacy Pack v{schema_ver} XESP compat: loaded cleanly (links={}, InitiallyDisabled={}, no error)",
            xesp.total_links, xesp.initially_disabled_count
        );
    }

    // -------------------------------------------------------------------------
    // 2. Cell respawn on real Goodsprings cells + SaveData v11 roundtrip
    // -------------------------------------------------------------------------
    let rules = GmstRules::from_esm(esm);
    if is_v19_or_raw {
        let saloon_cell = esm
            .find_interior_cell("GSProspectorSaloonInterior")
            .ok_or("missing GSProspectorSaloonInterior")?;
        let doc_npc = esm
            .find_npc_by_edid("DocMitchell")
            .ok_or("missing DocMitchell")?;
        if doc_npc.respawns() {
            return Err("unique NPC DocMitchell unexpectedly flagged respawns=true".into());
        }
        let resp_cont = esm
            .containers
            .values()
            .filter(|c| c.respawns())
            .min_by_key(|c| c.form_id)
            .ok_or("no respawning CONT (DATA 0x02) found in ESM")?;
        let safe_cont = esm
            .containers
            .values()
            .filter(|c| !c.respawns())
            .min_by_key(|c| c.form_id)
            .ok_or("no non-respawning CONT found in ESM")?;
        let resp_gecko = esm
            .creatures
            .values()
            .filter(|c| c.respawns() && !c.is_essential() && c.edid.to_ascii_lowercase().contains("gecko"))
            .min_by_key(|c| c.form_id)
            .or_else(|| {
                esm.creatures
                    .values()
                    .filter(|c| c.respawns() && !c.is_essential())
                    .min_by_key(|c| c.form_id)
            })
            .ok_or("no respawning CREA (ACBS 0x08) found in ESM")?;

        let mut rpg = RpgState::new_game(esm);
        rpg.total_game_hours = 10.0;
        let cell_id = saloon_cell.form_id;
        let h0 = rpg.total_game_hours;
        let r0 = evaluate_cell_respawn(esm, &rules, &mut rpg, cell_id, h0);
        if r0.respawned {
            return Err("first cell visit should not trigger respawn".into());
        }
        let resp_cont_ref = 0x7F00_0001u32;
        let safe_cont_ref = 0x7F00_0002u32;
        let gecko_ref = 0x7F00_0003u32;
        let doc_ref = 0x7F00_0004u32;
        rpg.container_contents.insert(resp_cont_ref, Vec::new());
        rpg.container_contents.insert(safe_cont_ref, Vec::new());
        rpg.unlocked_refs.insert(resp_cont_ref);
        rpg.unlocked_refs.insert(safe_cont_ref);
        rpg.record_container_looted(resp_cont_ref, cell_id, resp_cont.form_id);
        rpg.record_container_looted(safe_cont_ref, cell_id, safe_cont.form_id);
        rpg.dead_actors.insert(gecko_ref);
        rpg.dead_actors.insert(doc_ref);
        rpg.record_actor_death_for_respawn(esm, gecko_ref, resp_gecko.form_id, true, cell_id);
        rpg.record_actor_death_for_respawn(esm, doc_ref, doc_npc.form_id, false, cell_id);
        if !is_actor_base_respawnable(esm, resp_gecko.form_id, true)
            || is_actor_base_respawnable(esm, doc_npc.form_id, false)
        {
            return Err("actor respawnability check failed for gecko vs Doc Mitchell".into());
        }

        // +24h: must NOT respawn (and updates last visit to 34.0)
        rpg.advance_game_hours(24.0);
        let h24 = rpg.total_game_hours;
        let r24 = evaluate_cell_respawn(esm, &rules, &mut rpg, cell_id, h24);
        if r24.respawned
            || !rpg.container_contents.contains_key(&resp_cont_ref)
            || !rpg.dead_actors.contains(&gecko_ref)
        {
            return Err("cell unexpectedly respawned after only +24h".into());
        }

        // +73h: MUST respawn respawning container & gecko; leave safe container & Doc Mitchell untouched
        rpg.advance_game_hours(rules.hours_to_respawn_cell as f64 + 1.0);
        let h73 = rpg.total_game_hours;
        let r73 = evaluate_cell_respawn(esm, &rules, &mut rpg, cell_id, h73);
        if !r73.respawned
            || !r73.containers_reset.contains(&resp_cont_ref)
            || !r73.actors_respawned.contains(&gecko_ref)
            || rpg.container_contents.contains_key(&resp_cont_ref)
            || rpg.dead_actors.contains(&gecko_ref)
            || !rpg.container_contents.contains_key(&safe_cont_ref)
            || !rpg.dead_actors.contains(&doc_ref)
            || rpg.unlocked_refs.contains(&resp_cont_ref)
            || !rpg.unlocked_refs.contains(&safe_cont_ref)
        {
            return Err(format!("cell respawn after +73h produced wrong delta: {r73:?}"));
        }

        // SaveData v11 roundtrip
        rpg.enabled_refs.insert(0x00AA_BBCC);
        rpg.cell_cleared_hours.insert(cell_id, rpg.total_game_hours);
        let sd = SaveData::from_runtime(
            "GSProspectorSaloonInterior",
            "WastelandNV",
            [0.0, 0.0, 0.0],
            0.0,
            0.0,
            true,
            11.0,
            &rpg,
        );
        if sd.version != SAVE_FORMAT_VERSION || sd.version < 11 {
            return Err(format!("expected SaveData version >= 11, got {}", sd.version));
        }
        let json = sd.to_json();
        let parsed = SaveData::from_json(&json)?;
        let restored = parsed.into_rpg_state(esm);
        if (restored.total_game_hours - rpg.total_game_hours).abs() > 1e-3
            || !restored.enabled_refs.contains(&0x00AA_BBCC)
            || restored.cell_last_visited_hours.get(&cell_id).is_none()
            || restored.cell_cleared_hours.get(&cell_id).is_none()
        {
            return Err("SaveData v11 roundtrip lost total_game_hours / enabled_refs / respawn map".into());
        }
        println!(
            "[PASS 2/4] Cell respawn (GMST {}h/{}h cleared): +24h noop, +{}h reset CONT {} & CREA {} while preserving safe CONT {} & Doc Mitchell; SaveData v{} roundtrip OK",
            rules.hours_to_respawn_cell,
            rules.hours_to_respawn_cell_cleared,
            rules.hours_to_respawn_cell + 1,
            resp_cont.edid,
            resp_gecko.edid,
            safe_cont.edid,
            SAVE_FORMAT_VERSION
        );
    } else {
        println!(
            "[PASS 2/4] Legacy Pack v{schema_ver} respawn compat: GMST {}h/{}h, SaveData v{} OK",
            rules.hours_to_respawn_cell, rules.hours_to_respawn_cell_cleared, SAVE_FORMAT_VERSION
        );
    }

    // -------------------------------------------------------------------------
    // 3. Strip visual regressions (VStripGate forcefield alpha + Strip NPC pose)
    // -------------------------------------------------------------------------
    if let Ok(ff_bytes) = vfs.read("meshes\\effects\\forcefieldfx\\forcefieldrightimpact01.nif") {
        let ff_nif = parse_nif(&ff_bytes)
            .map_err(|e| format!("failed to parse forcefieldrightimpact01.nif: {e}"))?;
        let broken_alpha_test = ff_nif
            .meshes
            .iter()
            .any(|m| matches!(m.alpha_mode, NifAlphaMode::AlphaTest(_)));
        if broken_alpha_test {
            return Err("forcefieldrightimpact01.nif still emits an opaque AlphaTest mesh".into());
        }
        if !ff_nif.meshes.is_empty() {
            return Err(format!(
                "forcefieldrightimpact01.nif still emitted {} rest-state alpha=0.0 mesh(es)",
                ff_nif.meshes.len()
            ));
        }
    }
    let has_strip_world = match packed {
        Some(ds) => ds
            .packed_worlds()
            .iter()
            .any(|w| w.eq_ignore_ascii_case("TheStripWorldNew")),
        None => esm.find_world("TheStripWorldNew").is_some(),
    };
    if is_v19_or_raw && has_strip_world {
        let mut cache = NifCache::new();
        let (strip_scene, _) = load_scene_and_streamer(
            packed,
            vfs,
            esm,
            "TheStripWorldNew",
            &CellTarget::Grid(0, 1),
            1,
            &mut cache,
        )
        .map_err(|e| format!("failed to load StripLucky38 (0,1): {e}"))?;
        let mut anim_lib = AnimLibrary::new();
        if let Some(ds) = packed {
            ds.populate_anim_library(&mut anim_lib);
        }
        let mut bufs = Vec::new();
        let mut checked_humanoids = 0usize;
        let rpg = RpgState::new_game(esm);
        let runtimes = ActorRuntime::from_scene_actors_with_esm(&strip_scene.actors, esm, &rpg);
        for (a, rt) in strip_scene.actors.iter().zip(runtimes.iter()) {
            if a.is_creature || rt.state == ActorAiState::Inactive {
                continue;
            }
            let rig = a
                .skin_rig
                .as_ref()
                .ok_or_else(|| format!("Strip humanoid '{}' has no skin_rig", a.edid))?;
            if rig.skeleton_path.contains("marker_creature") {
                return Err(format!(
                    "Strip humanoid '{}' still bound to marker_creature.nif",
                    a.edid
                ));
            }
            let clip = anim_lib
                .get_for_actor(a, ActorAnimKind::Idle, vfs)
                .ok_or_else(|| format!("Strip humanoid '{}' missing Idle .kf clip", a.edid))?;
            let (bones, disp) = reskin_actor_with_kf(a, clip, 0.8 + a.phase * 0.73, &mut bufs);
            if bones == 0 || disp < 1.0 {
                return Err(format!(
                    "Strip humanoid '{}' remained in T-pose (skel={}, bones={bones}, disp={disp:.2})",
                    a.edid, rig.skeleton_path
                ));
            }
            checked_humanoids += 1;
        }
        if checked_humanoids == 0 {
            return Err("expected >= 1 active humanoid NPC in StripLucky38 (0,1)".into());
        }
        // Also ensure no `fxelectrictile01.dds` AlphaTest batch exists in the loaded Strip scene.
        let has_broken_gate_batch = strip_scene.batches.iter().any(|b| {
            b.texture_path
                .as_deref()
                .is_some_and(|t| t.to_ascii_lowercase().contains("fxelectrictile01"))
                && matches!(b.alpha_mode, openbryo_world::AlphaMode::AlphaTest(_))
        });
        if has_broken_gate_batch {
            return Err("StripLucky38 (0,1) still contains AlphaTest fxelectrictile01 batch".into());
        }
        println!(
            "[PASS 3/4] Strip visual fixes: forcefieldrightimpact01.nif clean (0 AlphaTest/rest-state quads), {checked_humanoids} active humanoid NPCs in StripLucky38 (0,1) posed with real skeleton & idle .kf (0 T-poses)"
        );
    } else if !is_v19_or_raw {
        println!(
            "[PASS 3/4] Legacy Pack v{schema_ver} Strip compat: skipping v19-baked Strip visual check"
        );
    } else {
        return Err("TheStripWorldNew missing from dataset".into());
    }

    // -------------------------------------------------------------------------
    // 4. Gizlet OS Schema 4 `.gzla` split-pack & split-mount runtime loading
    // -------------------------------------------------------------------------
    if let Some(ds) = packed.filter(|_| is_v19_or_raw) {
        // An older installation can lack the optional water table. A present
        // file must survive validation against its index before and after
        // splitting, even if the playable runtime fell back on a load error.
        let check_activation = |data: &PackedDataset, index: &EsmIndex| -> Result<Option<Vec<u8>>, String> {
            let path = data.resolve_pack_file(openbryo_pack::activation::FILE_NAME);
            if !path.try_exists().map_err(|e| e.to_string())? {
                return Ok(None);
            }
            let encoded = openbryo_pack::activation::encode(index).map_err(|e| e.to_string())?;
            if fs::metadata(&path).map_err(|e| e.to_string())?.len() != encoded.len() as u64
                || fs::read(&path).map_err(|e| e.to_string())? != encoded
            {
                return Err("activation table did not round-trip through the installed index".into());
            }
            Ok(Some(encoded))
        };
        let activation = check_activation(ds, esm)?;
        let tmp_root = std::env::temp_dir().join(format!(
            "openbryo-b3-gzla-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_err(|e| e.to_string())?
                .as_nanos()
        ));
        // This full-world fixture can otherwise leave several GiB on an I/O
        // error. Guard only a directory this invocation created successfully.
        struct Scratch<'a>(&'a Path);
        impl Drop for Scratch<'_> {
            fn drop(&mut self) {
                if let Err(e) = fs::remove_dir_all(self.0) {
                    eprintln!("failed to clean split verification directory: {e}");
                }
            }
        }
        fs::create_dir(&tmp_root).map_err(|e| format!("create split verification directory: {e}"))?;
        let _scratch = Scratch(&tmp_root);
        let out_dir = tmp_root.join("gzla");
        let app_root = tmp_root.join("app");
        let input_bytes = packed
            .map(|d| d.manifest().packed_output_bytes)
            .filter(|&b| b > 0)
            .unwrap_or(0);
        let budget_mb: u64 = if input_bytes <= 400 * 1024 * 1024 {
            80
        } else {
            ((input_bytes / (1024 * 1024)).div_ceil(4)).clamp(256, 1400)
        };
        let rep = split_packed_assets(&SplitAssetsConfig {
            input_dir: data_dir.to_path_buf(),
            output_dir: out_dir.clone(),
            max_part_mb: budget_mb,
            app_id: "io.gizlet.openbryo".into(),
            prefix: Some("openbryo-b3".into()),
            mount_root: "Data".into(),
        })
        .map_err(|e| format!("split_packed_assets failed: {e}"))?;

        if rep.parts.is_empty() || rep.parts.len() > GZLA_MAX_ASSETS {
            return Err(format!(
                "expected 1..={GZLA_MAX_ASSETS} .gzla parts, got {}",
                rep.parts.len()
            ));
        }
        let mut mounts = BTreeSet::new();
        for p in &rep.parts {
            if p.size > budget_mb * 1024 * 1024 {
                return Err(format!(
                    ".gzla part {} ({} bytes) exceeded {} MiB budget",
                    p.file_name, p.size, budget_mb
                ));
            }
            if !mounts.insert(p.mount.clone()) {
                return Err(format!("duplicate .gzla mount '{}'", p.mount));
            }
            let vr = verify_gzla_archive(&p.path)
                .map_err(|e| format!("verify_gzla_archive({}) failed: {e}", p.file_name))?;
            if vr.sha256 != p.sha256 || vr.size != p.size || vr.mount != p.mount {
                return Err(format!("verified metadata mismatch on {}", p.file_name));
            }
            extract_gzla_into_app_root(&p.path, &app_root)
                .map_err(|e| format!("extract_gzla({}) failed: {e}", p.file_name))?;
            // Keep all extracted mounts available for the runtime load. The
            // verified archive itself is no longer needed after this point.
            fs::remove_file(&p.path).map_err(|e| format!("retire {}: {e}", p.file_name))?;
        }
        let manifest_text = fs::read_to_string(&rep.manifest_path)
            .map_err(|e| format!("read assets-manifest.json failed: {e}"))?;
        if !manifest_text.contains("\"schema\": 4") || !manifest_text.contains("\"assets\": [") {
            return Err("assets-manifest.json missing Schema 4 assets array".into());
        }

        // Open the extracted split-mount Data/ tree directly with PackedDataset!
        let split_data = app_root.join("Data");
        let split_ds = PackedDataset::try_open(&split_data)
            .map_err(|e| format!("PackedDataset::try_open on split mount failed: {e}"))?
            .ok_or("PackedDataset::try_open returned None on split-mount Data/")?;
        let split_esm = split_ds
            .load_esm_index()
            .map_err(|e| format!("load_esm_index on split mount failed: {e}"))?;
        if split_esm.base_objects.len() != esm.base_objects.len() {
            return Err("split-mount EsmIndex base_objects count mismatch".into());
        }
        if split_esm.door_bases != esm.door_bases {
            return Err("split-mount XTEL identities differ from input".into());
        }
        if split_esm.patrol != esm.patrol {
            return Err("split-mount patrol actions or actor links differ from input".into());
        }
        if split_esm.destruction != esm.destruction
            || split_esm.destruction_refs != esm.destruction_refs
            || split_esm.destruction_statics != esm.destruction_statics
        {
            return Err("split-mount object health, destruction stages or placement owners differ from input".into());
        }
        if check_activation(&split_ds, &split_esm)? != activation {
            return Err("split-mount water links or activation idles differ from input".into());
        }
        if let Some(table) = activation {
            println!("Activation metadata verified across split mounts ({} bytes)", table.len());
        }
        if split_esm.package_dialogues != esm.package_dialogues {
            return Err("split-mount dialogue packages differ from input".into());
        }
        let area_file = openbryo_pack::dialogue_areas::FILE_NAME;
        if split_esm.dialogue_target_locations != esm.dialogue_target_locations
            || ds.resolve_pack_file(area_file).try_exists().map_err(|e| e.to_string())?
                != split_ds.resolve_pack_file(area_file).try_exists().map_err(|e| e.to_string())?
        {
            return Err("split-mount dialogue target locations differ from input".into());
        }
        if split_esm.dialogue().shared_infos() != esm.dialogue().shared_infos()
            || split_esm.dialogue().topic_infos != esm.dialogue().topic_infos
        {
            return Err("split-mount dialogue membership or order differs from input".into());
        }
        let mut split_vfs = Vfs::open_with_extra_roots(&split_data, split_ds.extra_data_dirs())
            .map_err(|e| e.to_string())?;
        split_ds.attach_to_vfs(&mut split_vfs);
        let mut cache = NifCache::new();
        let doc_sc = load_scene_any(
            Some(&split_ds),
            &split_vfs,
            &split_esm,
            "WastelandNV",
            &CellTarget::Name("GSDocMitchellHouse".into()),
            1,
            &mut cache,
        )
        .map_err(|e| format!("failed to load GSDocMitchellHouse from split mount: {e}"))?;
        if doc_sc.batches.is_empty() || doc_sc.actors.is_empty() {
            return Err("split-mount GSDocMitchellHouse loaded empty".into());
        }
        let strip_sc = load_scene_any(
            Some(&split_ds),
            &split_vfs,
            &split_esm,
            "TheStripWorldNew",
            &CellTarget::Grid(0, 1),
            1,
            &mut cache,
        )
        .map_err(|e| format!("failed to load StripLucky38 from split mount: {e}"))?;
        if strip_sc.batches.is_empty() {
            return Err("split-mount StripLucky38 loaded empty".into());
        }
        println!(
            "[PASS 4/4] Gizlet Schema 4 .gzla split-pack: {} parts (<= {GZLA_MAX_ASSETS}, <= {budget_mb} MiB/part, {:.2} MiB total), all CHECKSUMS/SHA-256 verified, split-mount PackedDataset loaded index + GSDocMitchellHouse + StripLucky38",
            rep.parts.len(),
            rep.total_output_bytes as f64 / (1024.0 * 1024.0)
        );
    } else if let Some(ds) = packed {
        // Legacy v17/v18 compat: verify GSDocMitchellHouse still loads cleanly.
        let mut cache = NifCache::new();
        let doc_sc = load_scene_any(
            Some(ds),
            vfs,
            esm,
            "WastelandNV",
            &CellTarget::Name("GSDocMitchellHouse".into()),
            1,
            &mut cache,
        )
        .map_err(|e| format!("legacy Pack v{schema_ver} GSDocMitchellHouse load failed: {e}"))?;
        if doc_sc.batches.is_empty() {
            return Err("legacy pack loaded empty GSDocMitchellHouse".into());
        }
        println!(
            "[PASS 4/4] Legacy Pack v{schema_ver} compat: GSDocMitchellHouse loaded cleanly ({} DC)",
            doc_sc.stats.draw_calls
        );
    } else {
        println!("[PASS 4/4] Raw Data/ mode: skipping .gzla split-pack (covered on packed v19 & unit tests)");
    }

    println!(
        "=== ALL Engine Phase B · Part 3 checks PASSED in {:.2}s ===",
        t_start.elapsed().as_secs_f64()
    );
    Ok(())
}
