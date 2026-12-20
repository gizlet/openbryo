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
