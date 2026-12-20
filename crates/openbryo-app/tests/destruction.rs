//! Isolated component fixture for the original vault regulator scripts, with no
//! simulated travel, scripted quest advancement or controller-route claim.
use openbryo_formats::{
    bsa::Vfs,
    esm::{DestructionStage, EsmIndex},
};
use openbryo_pack::runtime::PackedDataset;
use openbryo_world::{
    director::ScriptDirector,
    radiant::RadiantAiState,
    rpg::{ActorRuntime, RpgState},
    save::SaveData,
    scene::{load_scene, CellTarget, Scene},
    script::{get_quest_var, ScriptContext, ScriptVm, BLOCK_ON_DESTRUCTION_STAGE_CHANGE, FN_DAMAGE_OBJECT},
};
use std::{env, path::Path};
const REGS: [(u32, u32); 3] = [(0x1344e6, 0x1344ec), (0x1344ed, 0x1344cc), (0x1344c8, 0x12a391)];
const BASE: u32 = 0x1344ca;
fn count(esm: &EsmIndex, rpg: &RpgState) -> f32 {
    get_quest_var(esm, rpg, 0x129d14, "RegulatorsDestroyed").unwrap()
}

// Three authored objectives point to the same regulators in different orders.
// The compass and the controller must agree on each placement, including the
// first lookup after restoring a save before the next physics step.
fn check_markers(esm: &EsmIndex, rpg: &RpgState, scene: &Scene, destroyed: usize) {
    for (name, index) in [("VMQ02", 5), ("VMQ02", 6), ("VMQ04", 10)] {
        let quest = esm.find_quest_by_edid(name).unwrap();
        let obj = quest.objectives.iter().find(|o| o.index == index).unwrap();
        let expected: Vec<_> = obj.target_refs.iter().copied()
            .filter(|id| REGS[destroyed..].iter().any(|(r, _)| id == r)).collect();
        assert_eq!(expected.len(), REGS.len() - destroyed);
        assert_eq!(rpg.eligible_quest_targets(esm, obj, scene.cell_form_id), expected, "{name} {index}");
    }
}

fn exercise(esm: &EsmIndex, scene: &Scene) {
    let p = esm.destruction_profile(BASE).unwrap();
    assert_eq!(p.health, 50);
    assert_eq!(p.stages.iter().map(|s| s.health_percent).collect::<Vec<_>>(), [95, 80, 45, 0]);
    assert_eq!(p.stages[2].flags, DestructionStage::CAP_DAMAGE | DestructionStage::DESTROY);
    assert_eq!(p.stages[2].explosion_id, Some(0x177aff));
    let mut rpg = RpgState::default();
    let mut dir = ScriptDirector::new();
    let mut ai = RadiantAiState::new(scene, esm);
    let mut live = ActorRuntime::from_scene_actors_with_esm(&scene.actors, esm, &rpg);
    let pos = scene.activators.iter().find(|a| a.form_id == REGS[0].0).unwrap().pos;
    dir.on_enter_cell(scene, esm, &mut rpg, &mut ai, &mut live, pos, 12.0);
    assert_eq!(count(esm, &rpg), 0.0);
    check_markers(esm, &rpg, scene, 0);
    for (i, (id, link)) in REGS.into_iter().enumerate() {
        assert_eq!(esm.destruction_refs[&id].base_id, BASE);
        assert_eq!(esm.destruction_refs[&id].linked_ref_id, Some(link));
        assert!(scene.activators.iter().any(|a| a.form_id == id && a.base_id == BASE));
        assert!(!rpg.disabled_refs.contains(&link));
        if i == 0 {
            for (amount, loss, stage) in [(2.0, 2.0, 0), (0.5, 2.5, 1), (7.5, 10.0, 2)] {
                dir.on_destruction_damage(id, BASE, amount, scene, esm, &mut rpg, &mut ai, &mut live, pos, 12.0);
                assert_eq!(rpg.destruction_stages[&id], (loss, stage));
                check_markers(esm, &rpg, scene, 0);
                assert_eq!(count(esm, &rpg), 0.0);
            }
            let save = SaveData::from_runtime(
                "SecuritronVault",
                "WastelandNV",
                pos.to_array(),
                0.0,
                0.0,
                true,
                12.0,
                &rpg,
            );
            rpg = SaveData::from_json(&save.to_json()).unwrap().into_rpg_state(esm);
            dir = ScriptDirector::new();
            for _ in 0..14 {
                dir.step(0.25, 12.0, pos, scene, esm, &mut rpg, &mut ai, &mut live);
            }
        } else if i == 1 {
            // An explicit SCRO target from a different script owner must retain the exact placed ID.
            let mut code = vec![0x1c, 0, 1, 0];
            code.extend(FN_DAMAGE_OBJECT.to_le_bytes());
            code.extend([7, 0, 1, 0, b'n', 50, 0, 0, 0]);
            let report = ScriptVm::execute(&code, &[id], esm, &mut rpg, &ScriptContext::default());
            assert_eq!(report.destruction_stage_changes, [(id, BASE, 3)]);
            dir.ingest_external_report(report, scene, esm, &mut rpg, &mut ai, &mut live, pos, 12.0);
        } else {
            for _ in 0..4 {
                dir.on_destruction_damage(id, BASE, 8.0, scene, esm, &mut rpg, &mut ai, &mut live, pos, 12.0);
            }
        }
        assert_eq!(rpg.destruction_stages[&id], (27.5, 3));
        check_markers(esm, &rpg, scene, i + 1);
        let save = SaveData::from_runtime("SecuritronVault", "WastelandNV", pos.to_array(), 0., 0., true, 12., &rpg);
        let restored = SaveData::from_json(&save.to_json()).unwrap().into_rpg_state(esm);
        check_markers(esm, &restored, scene, i + 1);
        assert_eq!(rpg.script_ref_locals[&(id, 6)], id);
        assert_eq!(rpg.script_ref_locals[&(id, 2)], link);
        assert_eq!(rpg.script_locals[&(id, 7 + i as u16)], 1.0);
        assert!(rpg.disabled_refs.contains(&link));
        assert!(rpg.destroyed_refs.contains(&id));
        assert_eq!(count(esm, &rpg), (i + 1) as f32);
        let before = dir.block_type_counts[&BLOCK_ON_DESTRUCTION_STAGE_CHANGE];
        dir.on_destruction_damage(id, BASE, 200.0, scene, esm, &mut rpg, &mut ai, &mut live, pos, 12.0);
        assert_eq!(dir.block_type_counts[&BLOCK_ON_DESTRUCTION_STAGE_CHANGE], before);
        for _ in 0..12 {
            dir.step(0.25, 12.0, pos, scene, esm, &mut rpg, &mut ai, &mut live);
        }
        assert_eq!(rpg.destruction_stages[&id], (50.0, 4));
        check_markers(esm, &rpg, scene, i + 1);
        assert_eq!(dir.block_type_counts[&BLOCK_ON_DESTRUCTION_STAGE_CHANGE], before + 1);
        assert_eq!(count(esm, &rpg), (i + 1) as f32);
    }
    println!("Three placed regulators reached stages 3 and 4, disabled their corresponding linked arcs and incremented the quest counter once each");
}

#[test]
#[ignore = "requires OPENBRYO_SOURCE_DATA and OPENBRYO_DATA including destruction.bin"]
fn vault_destruction_profiles_and_scripts_match_the_source() {
    let source = env::var_os("OPENBRYO_SOURCE_DATA").unwrap();
    let data = env::var_os("OPENBRYO_DATA").unwrap();
    let vfs = Vfs::open(Path::new(&source)).unwrap();
    let raw = EsmIndex::open(vfs.find_plugin("FalloutNV.esm").unwrap()).unwrap();
    let pack = PackedDataset::try_open(data).unwrap().unwrap();
    let idx = pack.load_esm_index().unwrap();
    assert!(raw.destruction == idx.destruction && raw.destruction_refs == idx.destruction_refs);
    let target = CellTarget::Name("SecuritronVault".into());
    exercise(&raw, &load_scene(&vfs, &raw, "WastelandNV", &target, 1).unwrap());
    exercise(&idx, &pack.try_load_scene("WastelandNV", &target).unwrap().unwrap());
}

/// Cars in the temporary child group need an exact triangle tag in both raw
/// scene assembly and packed instancing. StreetCleaner01 keeps burning past
/// its Destroy cap, including a later stage without a repeated Destroy flag.
#[test]
#[ignore = "requires OPENBRYO_SOURCE_DATA and OPENBRYO_DATA with OBDST02"]
fn temporary_vehicles_take_surface_damage_and_burn_only_while_loaded() {
    use openbryo_world::{
        layer3::ObjectHit,
        rpg::{fire_hitscan_shot_with_esm, ShotOutcome},
        script::PLAYER_REF_ID,
    };
    let source = env::var_os("OPENBRYO_SOURCE_DATA").unwrap();
    let data = env::var_os("OPENBRYO_DATA").unwrap();
    let vfs = Vfs::open(Path::new(&source)).unwrap();
    let raw = EsmIndex::open(vfs.find_plugin("FalloutNV.esm").unwrap()).unwrap();
    let pack = PackedDataset::try_open(data).unwrap().unwrap();
    let idx = pack.load_esm_index().unwrap();
    assert_eq!(raw.destruction_statics, idx.destruction_statics);
    for (id, base, cell, grid, health, shot_damage) in [
        (0xff4fa, 0x14e78, 0xdac7d, (-6, 9), 325, 40.0),
        (0x157c91, 0x20058, 0xdde3b, (8, 4), 200, 200.0),
    ] {
        let target = CellTarget::Grid(grid.0, grid.1);
        for (esm, mut scene) in [
            (&raw, load_scene(&vfs, &raw, "WastelandNV", &target, 0).unwrap()),
            (&idx, pack.try_load_scene("WastelandNV", &target).unwrap().unwrap()),
        ] {
            let row = esm.destruction_statics[&id];
            assert_eq!((row.base_id, row.cell_id), (base, cell));
            assert_eq!(scene.cell_form_id, Some(row.cell_id));
            assert!(!esm.destruction_refs.contains_key(&id));
            assert_eq!(esm.destruction_profile(row.base_id).unwrap().health, health);
            let mut rpg = RpgState::default();
            let mut dir = ScriptDirector::new();
            let mut ai = RadiantAiState::new(&scene, esm);
            let mut actors = ActorRuntime::from_scene_actors_with_esm(&scene.actors, esm, &rpg);
            let (origin, direction) = scene.collider.raw_triangles().iter()
                .filter(|t| t.refr_form_id == id)
                .find_map(|tri| {
                    let center = tri.v0.add(tri.v1).add(tri.v2).scale(1.0 / 3.0);
                    let origin = center.add(tri.normal.scale(100.0));
                    let direction = tri.normal.scale(-1.0);
                    let surface = scene.collider.raycast_surface(origin, direction, 130.0)?;
                    (surface.reference == Some(id)).then_some((origin, direction))
                }).expect("no actual vehicle collision");
            let shot = fire_hitscan_shot_with_esm(origin, direction, shot_damage, 130.0, false, Some(esm),
                &scene, &mut actors, &mut rpg);
            let ShotOutcome::Miss { surface: Some(surface), damage, .. } = shot else { panic!("{shot:?}") };
            let hit = ObjectHit { reference: surface.reference.unwrap(), attacker: PLAYER_REF_ID, weapon: None, damage };
            assert_eq!(hit.reference, id);
            let out = dir.on_object_hit(hit, &scene, esm, &mut rpg, &mut ai, &mut actors, origin, 12.0);
            assert_eq!(out.blocks_executed, 0);
            let initial = rpg.destruction_stages[&id];
            assert_eq!(initial, if id == 0xff4fa { (40.0, 2) } else { (70.0, 2) });
            let geometry = std::mem::take(&mut scene.collider);
            dir.step(0.25, 12.0, origin, &scene, esm, &mut rpg, &mut ai, &mut actors);
            assert_eq!(rpg.destruction_stages[&id], initial);
            scene.collider = geometry;
            if id == 0xff4fa {
                dir.step(0.25, 12.0, origin, &scene, esm, &mut rpg, &mut ai, &mut actors);
                assert_eq!(rpg.destruction_stages[&id], (40.5, 2));
            } else {
                assert!(rpg.destroyed_refs.contains(&id));
                scene.collider.set_ref_disabled(id, true);
                for (ticks, expected) in [(200, (120.0, 3)), (320, (200.0, 4)), (1, (200.0, 4))] {
                    for _ in 0..ticks {
                        dir.step(0.25, 12.0, origin, &scene, esm, &mut rpg, &mut ai, &mut actors);
                    }
                    assert_eq!(rpg.destruction_stages[&id], expected);
                }
            }
            println!("Vehicle {id:08X} {initial:?} -> {:?} with no damage while unloaded", rpg.destruction_stages[&id]);
        }
    }
}
