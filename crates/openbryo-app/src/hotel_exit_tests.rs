use super::door_state_tests::load_fixture;
use super::*;

// The two interior hotel doors share an OnActivate script. It returns the
// equipment checked at entry before handing the physical XTEL to the app.
// Use a fresh in-memory load for each door. This test ends before travel.
#[test]
#[ignore = "requires OPENBRYO_DATA and OPENBRYO_GOMORRAH_REPORT_SAVE with actual checked weapons"]
fn both_hotel_exits_return_the_original_confiscated_stacks() {
    use openbryo_world::script::get_quest_var;
    const QUEST: u32 = 0x10c721;
    const CHECKROOM: u32 = 0x12795c;
    const MEETING: u32 = 0x11c23e;
    let (file, before, save, pack, esm, vfs) = load_fixture("OPENBRYO_GOMORRAH_REPORT_SAVE");
    assert_eq!(save.cell_spec, "Gomorrah01");
    let entered = |state: &RpgState| get_quest_var(&esm, state, QUEST, "iInGomorrah");
    let initial = save.into_rpg_state(&esm);
    assert!(matches!(entered(&initial), Some(1.0 | 2.0)));
    assert!(initial.displayed_objectives.contains(&(0x110a63, 62)));
    assert!(!initial.completed_objectives.contains(&(0x110a63, 62)));
    let mut cache = NifCache::new();
    let (scene, _) = load_door_and_streamer_filtered(
        pack.as_ref(),
        &vfs,
        &esm,
        &DoorCellTarget::Interior {
            edid: save.cell_spec.clone(),
        },
        0,
        &mut cache,
        Some(&initial),
    )
    .unwrap();
    for (source, dest) in [(0x11a987, 0x13bb1d), (0x10ec63, 0x13bb08)] {
        let mut state = initial.clone();
        let mut actors = ActorRuntime::from_scene_actors_with_esm(&scene.actors, &esm, &state);
        let mut ai = RadiantAiState::new(&scene, &esm);
        let mut director = ScriptDirector::new();
        let door = scene.doors.iter().find(|d| d.form_id == source).unwrap();
        assert_eq!(door.dest_door_ref_id, dest);
        assert!(
            matches!(&door.dest_target, Some(DoorCellTarget::Exterior { world_edid, .. }) if world_edid == "TheStripWorldNew")
        );
        // The saved landing from the lower lobby can sit below the vestibule.
        // Sample the floor beside this door and aim from the player's eye.
        let mut player = PlayerController::spawn_grounded(
            Vec3::new(door.pos.x + 96., door.pos.y, door.pos.z),
            0.,
            0.,
            true,
            true,
            &scene.collider,
        );
        assert!(player.grounded);
        let pos = player.foot_pos;
        let to_door = door.aabb.center().sub(player.eye_pos());
        player.yaw_deg = to_door.x.atan2(to_door.y).to_degrees();
        player.pitch_deg = to_door.z.atan2(to_door.x.hypot(to_door.y)).to_degrees();
        director.on_enter_cell(
            &scene,
            &esm,
            &mut state,
            &mut ai,
            &mut actors,
            pos,
            save.hour,
        );
        director.refresh_world_snapshot(&scene, &esm, &mut state, &ai, &actors, pos, true);
        let cam = camera_from_player(&player, &scene, 70.);
        let hit = compute_look_hit_filtered(&cam, &scene, &actors, &state.picked_up_refs, |id| {
            !state.destroyed_refs.contains(&id) && state.is_ref_enabled(&esm, id)
        });
        let (id, base) = hit
            .activation_target(&scene, &esm)
            .unwrap_or_else(|| panic!("No prompt for {source:08X} from {pos:?}, hit {hit:?}"));
        assert_eq!((id, base), (source, 0x12795a));
        assert!(state.effective_lock(id, door.lock).is_none());
        let mut expected = std::collections::BTreeMap::new();
        for item in &state.container_contents[&CHECKROOM] {
            assert!(item.count > 0 && esm.weapons.contains_key(&item.form_id));
            *expected
                .entry(item.form_id)
                .or_insert_with(|| state.item_count(item.form_id)) += item.count;
        }
        assert!(!expected.is_empty());
        let office = state.container_contents.get(&MEETING).cloned();
        let event = director.on_activate(
            id,
            base,
            PLAYER_REF_ID,
            &scene,
            &esm,
            &mut state,
            &mut ai,
            &mut actors,
            pos,
            save.hour,
        );
        assert!(
            event.unknown_opcodes.is_empty(),
            "{:X?}",
            event.unknown_opcodes
        );
        assert!(!event.activation_consumed && event.player_teleport.is_none());
        assert!(director.take_player_door(&scene, &esm, &state).is_none());
        assert_eq!(entered(&state), Some(0.));
        assert_eq!(get_quest_var(&esm, &state, QUEST, "bGunsAllowed"), Some(0.));
        assert!(state.container_contents[&CHECKROOM].is_empty());
        assert_eq!(state.container_contents.get(&MEETING), office.as_ref());
        for (&item, &count) in &expected {
            assert_eq!(state.item_count(item), count);
        }
        // The 2 s GameMode cleanup concerns the guard and followers. It must
        // not queue a second exit or transfer the player's weapons twice.
        let script = &esm.scripts[&esm.resolve_object_script(base).unwrap()];
        let pending = script.find_var_index("bActivate").unwrap();
        assert_eq!(state.script_locals[&(id, pending)], 1.);
        for _ in 0..75 {
            let tick = director.step(
                1. / 30.,
                save.hour,
                pos,
                &scene,
                &esm,
                &mut state,
                &mut ai,
                &mut actors,
            );
            assert!(tick.player_teleport.is_none());
            assert!(director.take_player_door(&scene, &esm, &state).is_none());
        }
        assert_eq!(state.script_locals[&(id, pending)], 0.);
        assert!(state.container_contents[&CHECKROOM].is_empty());
        for (&item, &count) in &expected {
            assert_eq!(state.item_count(item), count);
        }
        println!("[fixture] hotel door {id:08X} → {dest:08X} returned {expected:X?} before XTEL");
    }
    assert_eq!(before, std::fs::read(file).unwrap());
}
