//! A component fixture for Hidden Valley. Supply a real prior save before
//! first entry. The caller cannot set the admission state inside this check.
use super::*;

use super::door_state_tests::load_fixture;

#[test]
#[ignore = "requires OPENBRYO_DATA and OPENBRYO_BEFORE_VALLEY_SAVE with no active Hidden Valley assignment"]
fn unassigned_first_visit_leaves_the_guard_disabled() {
    check_admission("OPENBRYO_BEFORE_VALLEY_SAVE", false);
}

#[test]
#[ignore = "requires OPENBRYO_DATA and OPENBRYO_VALLEY_SAVE with a live Hidden Valley assignment"]
fn assigned_first_visit_calls_the_guard_and_relocks_the_door() {
    check_admission("OPENBRYO_VALLEY_SAVE", true);
}

fn check_admission(key: &str, assigned: bool) {
    const FIRST: u32 = 0xe27f6;
    const GUARD: u32 = 0xa41b4;
    const INTERCOM: u32 = 0xe27fc;
    let (file, before, save, pack, esm, vfs) = load_fixture(key);
    let mut state = save.into_rpg_state(&esm);
    let live = |id, i| {
        state.displayed_objectives.contains(&(id, i))
            && !state.completed_objectives.contains(&(id, i))
    };
    let asked = [
        ("VMQHouse5", 60),
        ("VMQ02", 70),
        ("VMQ05", 50),
        ("VMQYesMan02", 100),
    ]
    .into_iter()
    .any(|(name, i)| live(esm.find_quest_by_edid(name).unwrap().form_id, i));
    assert_eq!(asked, assigned, "Wrong source save for this check");
    assert_eq!(state.quest_stage(0x15d79d), 0);
    assert!(!state.is_ref_enabled(&esm, GUARD));
    assert!(!state.destroyed_refs.contains(&INTERCOM));
    let cell = DoorCellTarget::Interior {
        edid: "HiddenValleyBunker1".into(),
    };
    let (scene, _) = load_door_and_streamer_filtered(
        pack.as_ref(),
        &vfs,
        &esm,
        &cell,
        0,
        &mut NifCache::new(),
        Some(&state),
    )
    .unwrap();
    let door = scene
        .swing_doors
        .iter()
        .find(|d| d.refr_form_id == FIRST)
        .unwrap();
    assert_eq!(door.base_id, 0x171b7d);
    assert_eq!(state.lock_state(FIRST, door.lock), (255, true));
    let volume = scene
        .triggers
        .iter()
        .find(|t| t.form_id == 0xe27fa)
        .unwrap();
    let outside = scene
        .doors
        .iter()
        .find(|d| d.form_id == 0xacd7e)
        .unwrap()
        .pos;
    assert!(!volume.contains_actor(outside));
    let mut actors = ActorRuntime::from_scene_actors_with_esm(&scene.actors, &esm, &state);
    let mut ai = RadiantAiState::new(&scene, &esm);
    let mut dir = ScriptDirector::new();
    dir.on_enter_cell(
        &scene,
        &esm,
        &mut state,
        &mut ai,
        &mut actors,
        outside,
        save.hour,
    );
    assert!(state.effective_lock(FIRST, door.lock).is_none());
    assert!(!state.is_ref_enabled(&esm, GUARD));
    dir.step(
        1. / 30.,
        save.hour,
        volume.pos,
        &scene,
        &esm,
        &mut state,
        &mut ai,
        &mut actors,
    );
    assert_eq!(state.is_ref_enabled(&esm, GUARD), asked);
    assert_eq!(state.destroyed_refs.contains(&INTERCOM), asked);
    assert_eq!(state.effective_lock(FIRST, door.lock).is_some(), asked);
    println!(
        "First door unlocked by original OnLoad. Admission requested={asked}, guard enabled={}",
        state.is_ref_enabled(&esm, GUARD)
    );
    assert_eq!(std::fs::read(file).unwrap(), before);
}

/// The approach crosses a real swinging gate. Exercise its prompt and physical
/// clearance independently of the long walk to the valley.
#[test]
#[ignore = "requires OPENBRYO_DATA and OPENBRYO_VALLEY_SAVE before first entering Hidden Valley"]
fn the_road_gate_opens_at_the_reticle_before_the_player_can_cross() {
    const GATE: u32 = 0xaf86d;
    let (file, original, save, pack, esm, vfs) = load_fixture("OPENBRYO_VALLEY_SAVE");
    let mut state = save.into_rpg_state(&esm);
    let (mut scene, _) = load_scene_and_streamer_filtered(
        pack.as_ref(),
        &vfs,
        &esm,
        "WastelandNV",
        &CellTarget::Grid(-6, -3),
        1,
        &mut NifCache::new(),
        Some(&state),
    )
    .unwrap();
    let index = scene
        .swing_doors
        .iter()
        .position(|g| g.refr_form_id == GATE)
        .unwrap();
    let gate = &scene.swing_doors[index];
    assert!(!gate.is_open && state.is_ref_enabled(&esm, GATE));
    assert!(state.effective_lock(GATE, gate.lock).is_none());
    assert!(esm.resolve_object_script(gate.base_id).is_none());
    let center = gate.aabb.center();
    // The gate lies diagonally across the road. Sliding along the closed
    // leaf can carry the player east of its center without ever crossing it.
    let normal = Vec3::new(gate.rot_z.sin(), gate.rot_z.cos(), 0.);
    let side = |pos: Vec3| pos.sub(center).dot(normal);
    let mut player = PlayerController::spawn_grounded(
        Vec3::new(center.x - 146., center.y, gate.pos.z),
        90.,
        0.,
        true,
        true,
        &scene.collider,
    );
    let direction = center.sub(player.eye_pos());
    player.pitch_deg = direction
        .z
        .atan2(direction.x.hypot(direction.y))
        .to_degrees();
    let actors = ActorRuntime::from_scene_actors_with_esm(&scene.actors, &esm, &state);
    let hit = compute_look_hit_filtered(
        &camera_from_player(&player, &scene, 70.),
        &scene,
        &actors,
        &state.picked_up_refs,
        |id| state.is_ref_enabled(&esm, id) && !state.destroyed_refs.contains(&id),
    );
    assert!(
        matches!(hit, LookHit::SwingDoor(i) if i == index),
        "{hit:?}"
    );
    assert!(side(player.foot_pos) < -100.);
    assert_eq!(
        hit.activation_target(&scene, &esm),
        Some((GATE, gate.base_id))
    );
    let forward = MoveInput {
        forward: 1.,
        ..Default::default()
    };
    for _ in 0..45 {
        player.step(1. / 30., forward, false, &scene.collider);
    }
    assert!(
        side(player.foot_pos) < 0.,
        "closed gate must block passage at {:?}",
        player.foot_pos
    );
    scene.swing_doors[index].set_player_open(&mut state, true);
    for _ in 0..90 {
        advance_swing_doors(&mut scene, &esm, &state, &actors, player.foot_pos, 1. / 30.);
        if scene.swing_doors[index].open_progress > 0.35 {
            break;
        }
    }
    assert!(scene.swing_doors[index].open_progress > 0.35);
    for _ in 0..45 {
        player.step(1. / 30., forward, false, &scene.collider);
    }
    assert!(
        side(player.foot_pos) > 140.,
        "player stopped at {:?}",
        player.foot_pos
    );
    assert_eq!(std::fs::read(file).unwrap(), original);
}
