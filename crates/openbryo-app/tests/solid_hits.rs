//! Isolated contact test. Uses the actual placed geometry and raycaster,
//! not a controller playthrough. No active campaign or save is required.
use openbryo_formats::{bsa::Vfs, esm::EsmIndex, math::Vec3};
use openbryo_pack::runtime::PackedDataset;
use openbryo_world::{
    director::ScriptDirector,
    layer3::ObjectHit,
    radiant::RadiantAiState,
    rpg::{fire_hitscan_shot_with_esm, ActorRuntime, RpgState, ShotOutcome},
    scene::{load_scene, CellTarget},
    script::{get_quest_var, PLAYER_REF_ID},
};

#[test]
#[ignore = "requires raw or freshly baked OPENBRYO_DATA with destruction profiles"]
fn individual_surface_hits_drive_linked_object_scripts() {
    let root = std::path::PathBuf::from(std::env::var_os("OPENBRYO_DATA").unwrap());
    let cell = CellTarget::Name("SecuritronVault".into());
    let (esm, scene) = match PackedDataset::try_open(&root).unwrap() {
        Some(ds) => (
            ds.load_esm_index().unwrap(),
            ds.try_load_scene("WastelandNV", &cell).unwrap().unwrap(),
        ),
        None => {
            let vfs = Vfs::open(&root).unwrap();
            let esm = EsmIndex::open(vfs.find_plugin("FalloutNV.esm").unwrap()).unwrap();
            let scene = load_scene(&vfs, &esm, "WastelandNV", &cell, 0).unwrap();
            (esm, scene)
        }
    };
    let quest = esm.find_quest_by_edid("VMQ02").unwrap().form_id;
    let count = |s: &RpgState| get_quest_var(&esm, s, quest, "RegulatorsDestroyed").unwrap();
    let mut rpg = RpgState::new_game(&esm);
    let mut actors = ActorRuntime::from_scene_actors_with_esm(&scene.actors, &esm, &rpg);
    let mut ai = RadiantAiState::new(&scene, &esm);
    let mut director = ScriptDirector::new();
    let targets = [
        (0x1344e6, 0x1344ec),
        (0x1344ed, 0x1344cc),
        (0x1344c8, 0x12a391),
    ];
    for (i, (id, link)) in targets.into_iter().enumerate() {
        let device = scene.activators.iter().find(|a| a.form_id == id).unwrap();
        let profile = esm
            .destruction_profile(device.base_id)
            .expect("missing destruction data");
        assert_eq!(profile.health, 50);
        assert_eq!(count(&rpg), i as f32);
        assert!(rpg.is_ref_enabled(&esm, id));
        let center = device.aabb.center();
        let (origin, dir) = [
            Vec3::X,
            Vec3::Y,
            Vec3::Z,
            Vec3::X.scale(-1.),
            Vec3::Y.scale(-1.),
        ]
        .into_iter()
        .find_map(|dir| {
            let origin = center.sub(dir.scale(155.));
            let hit = scene.collider.raycast_surface(origin, dir, 230.)?;
            (hit.reference == Some(id)).then_some((origin, dir))
        })
        .expect("no clear shot at the original object");
        assert!(scene.collider.raycast_surface(origin, dir, 5.).is_none());
        let mut shots = 0;
        while !rpg.destroyed_refs.contains(&id) && shots < 12 {
            let shot = fire_hitscan_shot_with_esm(
                origin,
                dir,
                8.,
                230.,
                false,
                Some(&esm),
                &scene,
                &mut actors,
                &mut rpg,
            );
            let ShotOutcome::Miss {
                surface: Some(surface),
                damage,
                ..
            } = shot
            else {
                panic!("expected surface hit, got {shot:?}")
            };
            assert_eq!(surface.reference, Some(id));
            let hit = ObjectHit {
                reference: surface.reference.unwrap(),
                attacker: PLAYER_REF_ID,
                weapon: None,
                damage,
            };
            let event = director.on_object_hit(
                hit,
                &scene,
                &esm,
                &mut rpg,
                &mut ai,
                &mut actors,
                origin,
                12.,
            );
            assert!(event.unknown_opcodes.is_empty());
            shots += 1;
            if shots == 1 {
                assert!(!rpg.destroyed_refs.contains(&id));
            }
        }
        assert!(rpg.destroyed_refs.contains(&id));
        assert_eq!(shots, 4);
        assert_eq!(rpg.destruction_stages[&id], (27.5, 3));
        assert_eq!(count(&rpg), (i + 1) as f32);
        assert!(!rpg.is_ref_enabled(&esm, link));
        for &(other, _) in &targets[i + 1..] {
            assert!(!rpg.destruction_stages.contains_key(&other));
        }
        let before = rpg.destruction_stages[&id];
        let repeated = ObjectHit {
            reference: id,
            attacker: PLAYER_REF_ID,
            weapon: None,
            damage: 8.,
        };
        let event = director.on_object_hit(
            repeated,
            &scene,
            &esm,
            &mut rpg,
            &mut ai,
            &mut actors,
            origin,
            12.,
        );
        assert_eq!(event.blocks_executed, 0);
        assert_eq!(rpg.destruction_stages[&id], before);
        assert_eq!(count(&rpg), (i + 1) as f32);
        println!("surface {id:08X} -> linked {link:08X}, {shots} hits, damage/stage {before:?}");
    }
}
