//! Isolated script component, separate from continuous campaign acceptance.
//! Execute the original stage-10 QSDT in a private copy of each supplied
//! save. Real OnLoad, trigger, dialogue and menu handlers
//! must produce all subsequent effects. No stage or fixture is used by play.
use super::*;
use openbryo_world::script::{get_quest_var, run_quest_stage};

const HOUSE: u32 = 0x154234;
const INDEPENDENT: u32 = 0x154233;
const MR_HOUSE: u32 = 0x1264c5;
const YES_MAN: u32 = 0x1164fa;
const FORT_RESULT: u32 = 0x132f3c;
const EAST: u32 = 0x153fb3;
const WEST: u32 = 0x153fc7;

fn check(esm: &EsmIndex, scene: &Scene, west: &Scene, quest: u32, mut state: RpgState) {
    let upgraded = state.get_global(esm, FORT_RESULT) == 1.;
    let (actor, greeting, branch) = match (quest, upgraded) {
        (HOUSE, _) => (MR_HOUSE, 0x1554d8, 20),
        (INDEPENDENT, true) => (YES_MAN, 0x1554d6, 20),
        (INDEPENDENT, false) => (YES_MAN, 0x15e496, 25),
        _ => unreachable!(),
    };
    let mut dir = ScriptDirector::new();
    let start = scene
        .doors
        .iter()
        .find(|d| d.form_id == 0x133881)
        .unwrap()
        .pos;
    let entry = scene
        .triggers
        .iter()
        .find(|t| t.form_id == 0x15423c)
        .unwrap()
        .pos;
    assert!(!state.displayed_objectives.contains(&(quest, 10)));
    assert_eq!(state.talking_activator_actor(PANEL), None);
    let setup = run_quest_stage(esm, &mut state, quest, 10);
    let mut actors = ActorRuntime::from_scene_actors_with_esm(&scene.actors, esm, &state);
    let mut ai = RadiantAiState::new(scene, esm);
    dir.ingest_external_report(
        setup,
        scene,
        esm,
        &mut state,
        &mut ai,
        &mut actors,
        start,
        12.,
    );
    assert_eq!(state.talking_activator_actor(PANEL), Some(actor));
    assert!(state.displayed_objectives.contains(&(quest, 10)));
    assert!(!state.completed_objectives.contains(&(quest, 10)));
    let cam = camera_at_panel(scene, &state, esm);
    dir.on_enter_cell(scene, esm, &mut state, &mut ai, &mut actors, start, 12.);
    assert!(state.destroyed_refs.contains(&PANEL));
    assert!(!ray(scene, &state, esm, &cam));
    dir.step(
        1. / 30.,
        12.,
        entry,
        scene,
        esm,
        &mut state,
        &mut ai,
        &mut actors,
    );
    assert!(!state.destroyed_refs.contains(&PANEL));
    assert!(ray(scene, &state, esm, &cam));
    let cmd = dir.on_activate(
        PANEL,
        BASE,
        PLAYER_REF_ID,
        scene,
        esm,
        &mut state,
        &mut ai,
        &mut actors,
        entry,
        12.,
    );
    assert!(cmd.activation_consumed);
    assert_eq!(dir.pending_talking_activator, None);
    assert_eq!(dir.pop_pending_mesg(), Some(0x1554e2));
    let m = build_mesg_from_esm(esm, 0x1554e2, UiLang::En, &state, scene.cell_form_id);
    let row = m
        .button_indices
        .iter()
        .position(|&i| i == 1)
        .expect("No install command offered");
    assert_eq!(m.buttons[row], esm.messages[&0x1554e2].buttons[1]);
    dir.notify_mesg_button(m.button_indices[row]);
    dir.step(
        1. / 30.,
        12.,
        entry,
        scene,
        esm,
        &mut state,
        &mut ai,
        &mut actors,
    );
    assert_eq!(
        get_quest_var(esm, &state, INDEPENDENT, "bOverrideChipInstalled"),
        Some(1.)
    );
    assert!(!dir.has_unconsumed_button_press());
    let (mut session, begin) = dir
        .take_talking_activator_dialogue(scene, esm, &mut state, 12.)
        .expect("Original panel greeting did not open");
    assert_eq!(session.talking_activator_ref, Some(PANEL));
    assert_eq!(session.speaker_ref_id, actor);
    assert_eq!(session.current_info_id, Some(greeting));
    dir.ingest_external_report(
        begin,
        scene,
        esm,
        &mut state,
        &mut ai,
        &mut actors,
        entry,
        12.,
    );
    let mut chose_east = false;
    let mut closed = false;
    for _ in 0..32 {
        println!(
            "[fixture] quest={quest:08X} actor={actor:08X} greeting={:X?} choices={:X?}",
            session.current_info_id,
            session
                .choices
                .iter()
                .filter_map(|c| c.info_form_id)
                .collect::<Vec<_>>()
        );
        if !session.has_more_pages() {
            let east = quest == INDEPENDENT && upgraded && !chose_east;
            if east {
                assert_eq!(session.current_info_id, Some(0x1554d6));
                assert!(session
                    .choices
                    .iter()
                    .any(|c| c.info_form_id == Some(0x179154)));
                session.selected = session
                    .choices
                    .iter()
                    .position(|c| c.info_form_id == Some(0x179155))
                    .expect("No upgraded eastern option");
                chose_east = true;
            } else if let Some(i) = session.choices.iter().position(|c| c.is_goodbye) {
                session.selected = i;
            }
        }
        let turn = session.choose_selected_with_scripts(esm, &mut state, 12.);
        dir.ingest_external_report(
            turn.script_report,
            scene,
            esm,
            &mut state,
            &mut ai,
            &mut actors,
            entry,
            12.,
        );
        if turn.closed {
            closed = true;
            break;
        }
    }
    assert!(closed);
    dir.sample_dialogue(&mut state, None);
    assert!(dir
        .take_talking_activator_dialogue(scene, esm, &mut state, 12.)
        .is_none());
    assert!(state.destroyed_refs.contains(&PANEL));
    assert!(!ray(scene, &state, esm, &cam));
    assert_eq!(chose_east, quest == INDEPENDENT && upgraded);
    assert_eq!(state.quest_stage(quest), branch);
    assert!(state.completed_objectives.contains(&(quest, 10)));
    assert!(state
        .displayed_objectives
        .contains(&(quest, i32::from(branch))));
    assert!(!state
        .displayed_objectives
        .contains(&(quest, if branch == 20 { 25 } else { 20 })));
    if quest == HOUSE {
        assert!(state.has_note(esm, 0x15ecab));
    }
    let (switch, base, menu, flag) = if branch == 20 {
        (EAST, 0x153fb2, 0x153fb5, "bSecuritronVaultActive")
    } else {
        (WEST, 0x153fc6, 0x153fc8, "bGeneratorsDestroyed")
    };
    let scene = if switch == EAST {
        assert!(state.unlocked_refs.contains(&0x153fb9));
        scene
    } else {
        actors = ActorRuntime::from_scene_actors_with_esm(&west.actors, esm, &state);
        ai = RadiantAiState::new(west, esm);
        dir.on_enter_cell(
            west,
            esm,
            &mut state,
            &mut ai,
            &mut actors,
            west.default_camera.pos,
            12.,
        );
        west
    };
    assert!(state.is_ref_enabled(esm, switch) && !state.destroyed_refs.contains(&switch));
    let pos = scene
        .activators
        .iter()
        .find(|a| a.form_id == switch && a.base_id == base)
        .unwrap()
        .pos;
    dir.on_activate(
        switch,
        base,
        PLAYER_REF_ID,
        scene,
        esm,
        &mut state,
        &mut ai,
        &mut actors,
        pos,
        12.,
    );
    assert_eq!(dir.pop_pending_mesg(), Some(menu));
    let m = build_mesg_from_esm(esm, menu, UiLang::En, &state, scene.cell_form_id);
    let i = m.button_indices.iter().position(|&i| i == 1).unwrap();
    assert_eq!(m.buttons[i], esm.messages[&menu].buttons[1]);
    dir.notify_mesg_button(m.button_indices[i]);
    dir.step(
        1. / 30.,
        12.,
        pos,
        scene,
        esm,
        &mut state,
        &mut ai,
        &mut actors,
    );
    assert_eq!(get_quest_var(esm, &state, INDEPENDENT, flag), Some(1.));
    assert!(state.destroyed_refs.contains(&switch));
    assert!(state.unlocked_refs.contains(&0x133899));
    assert!(state
        .completed_objectives
        .contains(&(quest, i32::from(branch))));
    assert!(state.displayed_objectives.contains(&(quest, 30)));
    assert_eq!(state.quest_stage(quest), 30);
    println!("[fixture] isolated quest={quest:08X} upgrade={upgraded} greeting={greeting:08X} branch={branch} stage={}",state.quest_stage(quest));
}

#[test]
#[ignore = "isolated script fixture requires OPENBRYO_DATA and three original route saves, see ACCEPTANCE"]
fn original_panel_choices_and_interactive_greetings_are_faction_specific() {
    let (esm, scene, _) = fixture();
    let root = PathBuf::from(std::env::var_os("OPENBRYO_DATA").unwrap());
    let pack = PackedDataset::try_open(&root).unwrap();
    let vfs = if pack.is_some() {
        Vfs::empty()
    } else {
        Vfs::open(&root).unwrap()
    };
    let west = load_scene_any(
        pack.as_ref(),
        &vfs,
        &esm,
        "WastelandNV",
        &CellTarget::Name("HooverDamIntPowerPlant01".into()),
        0,
        &mut NifCache::new(),
    )
    .unwrap();
    let packed = decode_scene(&encode_scene(&scene)).unwrap();
    let west_packed = decode_scene(&encode_scene(&west)).unwrap();
    for (source, quest, fort) in [
        ("OPENBRYO_HOUSE_SAVE", HOUSE, 1.),
        ("OPENBRYO_INDEPENDENT_SAVE", INDEPENDENT, 1.),
        ("OPENBRYO_PRE_UPGRADE_SAVE", INDEPENDENT, 0.),
    ] {
        let file = PathBuf::from(std::env::var_os(source).unwrap());
        let before = std::fs::read(&file).unwrap();
        let save = SaveData::from_json(std::str::from_utf8(&before).unwrap()).unwrap();
        let initial = save.into_rpg_state(&esm);
        assert_eq!(initial.get_global(&esm, FORT_RESULT), fort);
        let origin = if quest == HOUSE {
            "VMQHouse3"
        } else {
            "VMQYesMan01"
        };
        assert!(
            initial.quests.iter().any(|q| q.edid == origin),
            "Wrong route for {source}"
        );
        for (current, alternate) in [(&scene, &west), (&packed, &west_packed)] {
            check(&esm, current, alternate, quest, initial.clone());
        }
        assert_eq!(std::fs::read(file).unwrap(), before);
    }
}
