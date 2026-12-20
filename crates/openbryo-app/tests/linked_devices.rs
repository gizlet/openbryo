//! Isolated exercise of the actual scripts and the production tile loader. This
//! loads the two tiles directly. A supplied save is only read and never updated.
use openbryo_formats::{bsa::Vfs, esm::EsmIndex, math::Vec3};
use openbryo_pack::runtime::PackedDataset;
use openbryo_world::{
    combat::PlayerAttack,
    director::ScriptDirector,
    radiant::RadiantAiState,
    rpg::{ActorRuntime, RpgState, StealthMovementKind},
    save::SaveData,
    scene::{load_scene, CellTarget, Scene},
    script::{get_quest_var, PLAYER_REF_ID},
};

#[test]
#[ignore = "requires raw or fully baked OPENBRYO_DATA with both original device placements"]
fn two_linked_placements_and_one_shore_fire() {
    let root = std::path::PathBuf::from(std::env::var_os("OPENBRYO_DATA").unwrap());
    let ds = PackedDataset::try_open(&root).unwrap();
    let esm = match &ds {
        Some(pack) => pack.load_esm_index().unwrap(),
        None => EsmIndex::open(root.join("FalloutNV.esm")).unwrap(),
    };
    let quest = esm.find_quest_by_edid("VMS15").unwrap().form_id;
    let saved = std::env::var_os("OPENBRYO_BALLAST_SAVE")
        .map(|file| SaveData::read_from_file(file).unwrap());
    let mut state = saved
        .as_ref()
        .map_or_else(|| RpgState::new_game(&esm), |s| s.into_rpg_state(&esm));
    let weapon = 0x14c068;
    let load = |x, y, state: &RpgState| -> Scene {
        match &ds {
            Some(pack) => pack
                .load_exterior_tile_filtered("WastelandNV", x, y, |id| {
                    state.is_ref_enabled(&esm, id)
                })
                .unwrap()
                .unwrap(),
            None => load_scene(
                &Vfs::open(&root).unwrap(),
                &esm,
                "WastelandNV",
                &CellTarget::Grid(x, y),
                0,
            )
            .unwrap(),
        }
    };
    let lake = load(18, 14, &state);
    let mut ai = RadiantAiState::new(&lake, &esm);
    let mut director = ScriptDirector::new();
    let mut actors = ActorRuntime::from_scene_actors_with_esm(&lake.actors, &esm, &state);
    let pairs = [(0x10063a, 0x107037), (0x100637, 0x107036)];
    let item = 0x100634;
    let placement = |id| {
        lake.activators
            .iter()
            .find(|a| a.form_id == id)
            .expect("rebuild data with scripted activators")
    };
    let pos = placement(pairs[0].0).pos;
    if saved.is_some() {
        assert!(state.displayed_objectives.contains(&(quest, 40)));
        assert!(!state.completed_objectives.contains(&(quest, 40)));
        assert_eq!(state.item_count(item), 2);
        assert_eq!(state.item_count(weapon), 1);
        println!("Verified supplied pre-deployment objective and both stored items");
    } else {
        // Step without an item to verify that entry and the objective alone
        // do not enable the placement. The save-backed variant starts ready.
        director.step(
            0.25,
            12.0,
            pos,
            &lake,
            &esm,
            &mut state,
            &mut ai,
            &mut actors,
        );
        state.displayed_objectives.insert((quest, 40));
        director.step(
            0.25,
            12.0,
            pos,
            &lake,
            &esm,
            &mut state,
            &mut ai,
            &mut actors,
        );
    }
    for (from, to) in pairs {
        assert_eq!(
            lake.markers
                .iter()
                .find(|m| m.form_id == from)
                .unwrap()
                .linked_ref_id,
            Some(to)
        );
        for id in [from, to] {
            assert!(!state.is_ref_enabled(&esm, id));
            assert!(
                lake.batches
                    .iter()
                    .any(|b| b.material.visibility_ref == id && !b.vertices.is_empty()),
                "missing geometry for {id:08x}"
            );
        }
    }
    if saved.is_none() {
        state.add_item(&esm, item, 2);
        state.add_item(&esm, weapon, 1);
    }
    director.step(
        0.25,
        12.0,
        pos,
        &lake,
        &esm,
        &mut state,
        &mut ai,
        &mut actors,
    );
    for (index, (id, linked)) in pairs.into_iter().enumerate() {
        let act = placement(id);
        for &button in if index == 0 { &[1, 0][..] } else { &[0][..] } {
            assert!(state.is_ref_enabled(&esm, id));
            assert!(!state.is_ref_enabled(&esm, linked));
            let count = state.item_count(item);
            director.on_activate(
                id,
                act.base_id,
                PLAYER_REF_ID,
                &lake,
                &esm,
                &mut state,
                &mut ai,
                &mut actors,
                act.pos,
                12.0,
            );
            assert_eq!(director.pop_pending_mesg(), Some(0x10063d));
            director.notify_mesg_button(button);
            director.step(
                0.25,
                12.0,
                act.pos,
                &lake,
                &esm,
                &mut state,
                &mut ai,
                &mut actors,
            );
            assert_eq!(state.item_count(item), count - u32::from(button == 0));
            assert_eq!(state.is_ref_enabled(&esm, linked), button == 0);
            assert_eq!(state.is_ref_enabled(&esm, id), button != 0);
            assert_eq!(
                state.completed_objectives.contains(&(quest, 40)),
                index == 1
            );
            assert_eq!(
                state.displayed_objectives.contains(&(quest, 45)),
                index == 1
            );
        }
    }
    let snapshot = SaveData::from_runtime(
        "18,14",
        "WastelandNV",
        pos.to_array(),
        0.,
        0.,
        true,
        12.,
        &state,
    );
    let mut state = SaveData::from_json(&snapshot.to_json())
        .unwrap()
        .into_rpg_state(&esm);
    assert_eq!(state.item_count(item), 0);
    assert!(state.completed_objectives.contains(&(quest, 40)));
    assert!(state.displayed_objectives.contains(&(quest, 45)));
    for (id, linked) in pairs {
        assert!(!state.is_ref_enabled(&esm, id));
        assert!(state.is_ref_enabled(&esm, linked));
    }
    let shore = load(16, 16, &state);
    let mut ai = RadiantAiState::new(&shore, &esm);
    let mut actors = ActorRuntime::from_scene_actors_with_esm(&shore.actors, &esm, &state);
    let trigger = shore
        .triggers
        .iter()
        .find(|t| t.form_id == 0x14f513)
        .unwrap();
    let panel = shore
        .activators
        .iter()
        .find(|a| a.form_id == 0x10063c)
        .unwrap();
    let outside = trigger.pos.add(Vec3::new(2000., 0., 0.));
    director.on_enter_cell(
        &shore,
        &esm,
        &mut state,
        &mut ai,
        &mut actors,
        outside,
        12.0,
    );
    assert_eq!(state.item_count(weapon), 1);
    state.equip_or_use(&esm, weapon);
    assert_eq!(state.equipped_weapon, Some(weapon));
    let attack = PlayerAttack::equipped(&esm, &state, false, StealthMovementKind::Still);
    assert_eq!(attack.pellets, 0);
    for pos in [outside, trigger.pos, outside, trigger.pos] {
        director.step(
            0.25,
            12.0,
            pos,
            &shore,
            &esm,
            &mut state,
            &mut ai,
            &mut actors,
        );
        let inside = trigger.contains_actor(pos);
        assert_eq!(
            get_quest_var(&esm, &state, quest, "bAtLocation"),
            Some(if inside { 1.0 } else { 0.0 })
        );
        if inside && !state.completed_objectives.contains(&(quest, 45)) {
            let direct = director.on_activate(
                panel.form_id,
                panel.base_id,
                PLAYER_REF_ID,
                &shore,
                &esm,
                &mut state,
                &mut ai,
                &mut actors,
                pos,
                12.0,
            );
            assert!(
                direct.activation_consumed && !state.completed_objectives.contains(&(quest, 45))
            );
            continue;
        }
        director
            .commit_player_attack(
                attack,
                &shore,
                &esm,
                &mut state,
                &mut ai,
                &mut actors,
                pos,
                12.0,
            )
            .unwrap();
        assert!(!state.completed_objectives.contains(&(quest, 45)));
    }
    const MODEL: u32 = 0x105868;
    assert!(!state.is_ref_enabled(&esm, MODEL));
    let animated: Vec<_> = shore
        .batches
        .iter()
        .filter(|batch| batch.material.visibility_ref == MODEL)
        .collect();
    assert!(
        !animated.is_empty(),
        "rebuild the shore tile and its controlled model"
    );
    assert!(animated.iter().all(|batch| batch.material.motion.is_some()));
    assert_ne!(state.script_locals.get(&(weapon, 1)), Some(&1.0));
    assert_ne!(state.script_locals.get(&(panel.form_id, 2)), Some(&1.0));
    for shot in 0..2 {
        let event = director
            .commit_player_attack(
                attack,
                &shore,
                &esm,
                &mut state,
                &mut ai,
                &mut actors,
                trigger.pos,
                12.0,
            )
            .unwrap();
        // The first shot enters OnFire and the panel's OnActivate. A second
        // trigger pull must finish in OnFire without dispatching the panel again.
        assert!(event.unknown_opcodes.is_empty());
        assert_eq!(event.blocks_executed, if shot == 0 { 2 } else { 1 });
        assert_eq!(state.script_locals.get(&(weapon, 1)), Some(&1.0));
        assert_eq!(state.script_locals.get(&(panel.form_id, 2)), Some(&1.0));
        assert!(state.completed_objectives.contains(&(quest, 45)));
        assert!(state.displayed_objectives.contains(&(quest, 50)));
        assert_eq!(
            get_quest_var(&esm, &state, quest, "PlaneFloated"),
            Some(1.0)
        );
        assert_eq!(state.quest_stage(quest), 40);
    }
    // Continue the actual activation. No manual Enable or PlayGroup call.
    assert!(state.is_ref_enabled(&esm, MODEL));
    let mut sounds = 0;
    let mut rise = 0.0_f32;
    for _ in 0..48 {
        let tick = director.step(
            0.25,
            12.,
            trigger.pos,
            &shore,
            &esm,
            &mut state,
            &mut ai,
            &mut actors,
        );
        for sound in tick.sounds.iter().filter(|s| s.sound_id == 0x10904c) {
            assert!(sound.is_3d && sound.emitter_ref_id == Some(MODEL) && sound.pos.is_some());
            sounds += 1;
        }
        let &(group, elapsed) = director.object_groups.get(&MODEL).expect("model group");
        if group != 3 {
            continue;
        }
        for batch in &animated {
            let binding = batch.material.motion.as_ref().unwrap();
            let center = batch.aabb.center();
            let before = binding.sample(group, 0.).unwrap().transform_point(center);
            let now = binding
                .sample(group, elapsed)
                .unwrap()
                .transform_point(center);
            assert!(now.to_array().iter().all(|axis| axis.is_finite()));
            rise = rise.max(now.z - before.z);
        }
    }
    assert_eq!(sounds, 1);
    assert!(
        rise > 1000.,
        "the controlled model did not rise, max delta {rise}"
    );
    println!("Two linked placements, decline, save, shore enter/leave and guarded OnFire passed. {} moving batches, rise={rise:.1}, one spatial sound", animated.len());
}
