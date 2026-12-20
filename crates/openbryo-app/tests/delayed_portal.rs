//! Check the original delayed casino exit without issuing a second activation.
//! The scene, weapons and quest state come from an unmodified arrival save.
use openbryo_formats::{bsa::Vfs, esm::EsmIndex, math::Vec3};
use openbryo_pack::runtime::PackedDataset;
use openbryo_world::{
    director::ScriptDirector,
    radiant::RadiantAiState,
    rpg::ActorRuntime,
    save::SaveData,
    scene::{load_scene, CellTarget},
    script::{get_quest_var, ScriptContext, ScriptVm, PLAYER_REF_ID},
};
use std::{env, fs, path::PathBuf};

#[test]
#[ignore = "requires OPENBRYO_DATA and OPENBRYO_ULTRA_LUXE_SAVE from the casino before the frisk"]
fn the_original_quest_returns_the_weapons_then_activates_one_exit() {
    const EXIT: u32 = 0x1182e5;
    const TIMER: u32 = 0x168a86;
    const LOCKER: u32 = 0x16569c;
    const GREETER: u32 = 0x163466;
    const STORY: u32 = 0x10d2c6;
    let path = |name| PathBuf::from(env::var_os(name).unwrap());
    let data = path("OPENBRYO_DATA");
    let file = path("OPENBRYO_ULTRA_LUXE_SAVE");
    let original = fs::read_to_string(&file).unwrap();
    let save = SaveData::from_json(&original).unwrap();
    assert_eq!(save.cell_spec, "ULCasino");
    let cell = CellTarget::Name(save.cell_spec.clone());
    let (esm, scene) = match PackedDataset::try_open(&data).unwrap() {
        Some(p) => (
            p.load_esm_index().unwrap(),
            p.try_load_scene(&save.world_edid, &cell).unwrap().unwrap(),
        ),
        None => {
            let esm = EsmIndex::open(data.join("FalloutNV.esm")).unwrap();
            let scene =
                load_scene(&Vfs::open(&data).unwrap(), &esm, &save.world_edid, &cell, 0).unwrap();
            (esm, scene)
        }
    };
    let door = scene.doors.iter().find(|d| d.form_id == EXIT).unwrap();
    let base = door.activation_base(&esm).unwrap();
    assert_eq!(base, 0x165691);
    let mut state = save.into_rpg_state(&esm);
    let weapon = state.equipped_weapon.expect("a weapon to place in custody");
    let before = state.item_count(weapon);
    assert!(before > 0 && state.effective_lock(EXIT, door.lock).is_none());
    let mut director = ScriptDirector::new();
    let mut actors = ActorRuntime::from_scene_actors_with_esm(&scene.actors, &esm, &state);
    let mut ai = RadiantAiState::new(&scene, &esm);
    let hour = save.hour;
    let pos = Vec3::from_array(save.pos);
    director.on_enter_cell(&scene, &esm, &mut state, &mut ai, &mut actors, pos, hour);
    director.refresh_world_snapshot(&scene, &esm, &mut state, &ai, &actors, pos, true);
    assert_eq!(
        get_quest_var(&esm, &state, STORY, "bPlayerFrisked"),
        Some(0.)
    );
    // Execute the earned route's normal surrender reply in isolation.
    let info = esm
        .dialogue()
        .infos
        .iter()
        .find(|i| i.form_id == 0x1602f6)
        .unwrap();
    let actor = scene.actors.iter().find(|a| a.form_id == GREETER).unwrap();
    let ctx = ScriptContext {
        owner_id: info.form_id,
        self_ref_id: GREETER,
        self_base_id: actor.base_id,
        current_hour: hour,
        current_cell_id: scene.cell_form_id,
        is_interior: true,
        ..Default::default()
    };
    for script in info.result_scripts.iter().chain(&info.end_scripts) {
        let report = ScriptVm::execute_compiled(script, &esm, &mut state, &ctx);
        let out = director.ingest_external_report(
            report,
            &scene,
            &esm,
            &mut state,
            &mut ai,
            &mut actors,
            pos,
            hour,
        );
        assert!(
            out.unknown_opcodes.is_empty(),
            "frisk {:?}",
            out.unknown_opcodes
        );
    }
    assert_eq!(
        get_quest_var(&esm, &state, STORY, "bPlayerFrisked"),
        Some(1.)
    );
    assert_eq!(state.item_count(weapon), 0);
    let held = state.container_contents[&LOCKER].clone();
    assert!(held
        .iter()
        .any(|i| i.form_id == weapon && i.count == before));
    let expected: Vec<_> = held
        .iter()
        .map(|i| (i.form_id, state.item_count(i.form_id) + i.count))
        .collect();
    let event = director.on_activate(
        EXIT,
        base,
        PLAYER_REF_ID,
        &scene,
        &esm,
        &mut state,
        &mut ai,
        &mut actors,
        pos,
        hour,
    );
    assert!(event.activation_consumed && event.player_teleport.is_none());
    assert!(
        event.unknown_opcodes.is_empty(),
        "exit {:?}",
        event.unknown_opcodes
    );
    assert_eq!(get_quest_var(&esm, &state, TIMER, "nEvent"), Some(10.));
    assert_eq!(get_quest_var(&esm, &state, TIMER, "fTimer"), Some(0.3));
    let timer = &esm.scripts[&esm.quests[&TIMER].script_id.unwrap()];
    assert_eq!(
        state
            .script_ref_locals
            .get(&(TIMER, timer.find_var_index("rRef").unwrap())),
        Some(&EXIT)
    );
    assert!(director.take_player_door(&scene, &esm, &state).is_none());
    assert_eq!(state.item_count(weapon), before);
    assert!(state
        .container_contents
        .get(&LOCKER)
        .is_none_or(|items| items.is_empty()));
    let mut requests = vec![];
    for frame in 1..=75 {
        let out = director.step(
            1. / 30.,
            hour,
            pos,
            &scene,
            &esm,
            &mut state,
            &mut ai,
            &mut actors,
        );
        assert!(out.player_teleport.is_none());
        if let Some(i) = director.take_player_door(&scene, &esm, &state) {
            assert!(frame >= 9);
            assert_eq!(scene.doors[i].form_id, EXIT);
            assert_eq!(scene.doors[i].dest_door_ref_id, 0x13babd);
            assert!(director.take_player_door(&scene, &esm, &state).is_none());
            assert_eq!(
                get_quest_var(&esm, &state, STORY, "bPlayerFrisked"),
                Some(0.)
            );
            assert_eq!(get_quest_var(&esm, &state, TIMER, "nEvent"), Some(0.));
            assert!(state.stopped_quests.contains(&TIMER));
            for &(id, n) in &expected {
                assert_eq!(state.item_count(id), n);
            }
            requests.push(frame);
        }
    }
    assert_eq!(requests.len(), 1, "door requests at {requests:?}");
    println!(
        "{} weapon stacks returned, one original exit requested at tick {}",
        held.len(),
        requests[0]
    );
    assert_eq!(original, fs::read_to_string(file).unwrap());
}
