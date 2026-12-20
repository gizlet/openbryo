//! Isolated conversation, save and quest-script checks at the casino entrance.
use openbryo_formats::{
    bsa::Vfs,
    esm::{eval_condition_with_esm, EsmIndex, CTDA_GET_TALKED_TO_PC},
    math::Vec3,
};
use openbryo_pack::runtime::PackedDataset;
use openbryo_world::{
    director::ScriptDirector,
    radiant::RadiantAiState,
    rpg::{ActorRuntime, DialogueSession, RpgState},
    save::SaveData,
    scene::{load_scene, CellTarget, Scene},
    script::{get_quest_var, ScriptContext, ScriptVm, BLOCK_GAME_MODE},
};
use std::{env, fs, path::PathBuf};

const STORY: u32 = 0x157322;
const GUARD: u32 = 0x127956;
const DESK: u32 = 0x127954;

#[test]
#[ignore = "requires OPENBRYO_DATA and OPENBRYO_SIDE_BETS_SAVE at first entry to Gomorrah"]
fn side_bets_recognizes_the_guard_across_save_restore() {
    let path = |name| PathBuf::from(env::var_os(name).unwrap());
    let data = path("OPENBRYO_DATA");
    let pack = PackedDataset::try_open(&data).unwrap();
    let esm = match &pack {
        Some(pack) => pack.load_esm_index().unwrap(),
        None => EsmIndex::open(data.join("FalloutNV.esm")).unwrap(),
    };
    let file = path("OPENBRYO_SIDE_BETS_SAVE");
    let text = fs::read_to_string(&file).unwrap();
    let save = SaveData::from_json(&text).unwrap();
    assert_eq!(save.cell_spec, "Gomorrah01");
    let target = CellTarget::Name(save.cell_spec.clone());
    let scene = match &pack {
        Some(pack) => pack
            .try_load_scene(&save.world_edid, &target)
            .unwrap()
            .unwrap(),
        None => load_scene(
            &Vfs::open(&data).unwrap(),
            &esm,
            &save.world_edid,
            &target,
            0,
        )
        .unwrap(),
    };
    let cell = scene.cell_form_id.unwrap();
    let quest = &esm.quests[&STORY];
    let script = &esm.scripts[&quest.script_id.unwrap()];
    let marker = quest.objectives.iter().find(|o| o.index == 60).unwrap();
    assert_eq!(marker.target_refs, [DESK]);
    let condition = esm
        .dialogue()
        .infos
        .iter()
        .find(|i| i.form_id == 0x157c18)
        .unwrap()
        .conditions
        .iter()
        .find(|c| c.func_id == CTDA_GET_TALKED_TO_PC)
        .unwrap();
    assert_eq!(condition.reference, GUARD);
    let met = |r: &RpgState| {
        let ctx = r.build_condition_context(0, None, false, None);
        eval_condition_with_esm(condition, &ctx, &esm)
    };
    let tick = |r: &mut RpgState| {
        let ctx = ScriptContext {
            owner_id: STORY,
            self_ref_id: STORY,
            self_base_id: STORY,
            current_cell_id: Some(cell),
            is_interior: true,
            current_hour: save.hour,
            block_filter: Some(BLOCK_GAME_MODE),
            seconds_passed: 0.25,
            ..Default::default()
        };
        let result = ScriptVm::execute_script_record(script, &esm, r, ctx);
        assert!(result.unknown_opcodes.is_empty());
    };
    for speaker in [DESK, GUARD] {
        let mut state = save.into_rpg_state(&esm);
        assert!(state.displayed_objectives.contains(&(STORY, 60)));
        assert!(!state.completed_objectives.contains(&(STORY, 60)));
        assert_eq!(met(&state), Some(false));
        tick(&mut state);
        assert!(!state.displayed_objectives.contains(&(STORY, 62)));
        if speaker == GUARD {
            accept_entrance_greeting(&esm, &scene, &save, &mut state);
        } else {
            let desk = scene.actors.iter().find(|a| a.form_id == DESK).unwrap();
            let (menu, result) = DialogueSession::start_interactive(
                &esm,
                &mut state,
                DESK,
                desk.base_id,
                &desk.name,
                desk.race_id,
                desk.is_creature,
                Some(cell),
                save.hour,
            );
            assert!(menu.current_info_id.is_some() && result.unknown_opcodes.is_empty());
        }
        assert!(state.talked_to_npcs.contains(&speaker));
        assert_eq!(met(&state), Some(speaker == GUARD));
        assert!(!state.displayed_objectives.contains(&(STORY, 62)));
        let snapshot = SaveData::from_runtime(
            &save.cell_spec,
            &save.world_edid,
            save.pos,
            save.yaw_deg,
            save.pitch_deg,
            save.walk_mode,
            save.hour,
            &state,
        );
        let mut restored = SaveData::from_json(&snapshot.to_json())
            .unwrap()
            .into_rpg_state(&esm);
        assert_eq!(restored.talked_to_npcs, state.talked_to_npcs);
        assert_eq!(met(&restored), Some(speaker == GUARD));
        for _ in 0..2 {
            tick(&mut restored);
            assert_eq!(
                restored.completed_objectives.contains(&(STORY, 60)),
                speaker == GUARD
            );
            assert_eq!(
                restored.displayed_objectives.contains(&(STORY, 62)),
                speaker == GUARD
            );
            assert_eq!(
                get_quest_var(&esm, &restored, STORY, "iOmertaState"),
                Some(if speaker == GUARD { 1. } else { 0. })
            );
            assert!(!restored.completed_objectives.contains(&(STORY, 62)));
        }
    }
    assert_eq!(text, fs::read_to_string(file).unwrap());
}

// The guard initiates a package dialogue with its own topic on entry.
fn accept_entrance_greeting(esm: &EsmIndex, scene: &Scene, save: &SaveData, rpg: &mut RpgState) {
    let mut director = ScriptDirector::new();
    let mut actors = ActorRuntime::from_scene_actors_with_esm(&scene.actors, esm, rpg);
    let mut ai = RadiantAiState::new(scene, esm);
    let point = Vec3::from_array(save.pos);
    let hour = save.hour;
    director.on_enter_cell(scene, esm, rpg, &mut ai, &mut actors, point, hour);
    director.refresh_world_snapshot(scene, esm, rpg, &ai, &actors, point, true);
    for _ in 0..90 {
        let dt = 1. / 30.;
        let events = ai.step(dt, hour, point, true, None, scene, esm, rpg, &mut actors);
        director.apply_radiant_events(&events, scene, esm, rpg, &mut ai, &mut actors, point, hour);
        director.step(dt, hour, point, scene, esm, rpg, &mut ai, &mut actors);
        assert!(!rpg.talked_to_npcs.contains(&GUARD));
        if let Some((_, menu, out)) =
            director.take_force_greet_dialogue(scene, esm, rpg, &mut ai, &mut actors, point, hour)
        {
            assert_eq!(menu.speaker_ref_id, GUARD);
            assert!(out.unknown_opcodes.is_empty());
            assert!(menu
                .choices
                .iter()
                .any(|c| c.info_form_id == Some(0x12793f)));
            return;
        }
    }
    panic!("the entrance package never greeted the player");
}
