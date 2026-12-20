//! Isolated dialogue and script timing on a real return from the lower floor.
//! Starting a menu here only checks the offered replies, not player travel.
use openbryo_formats::esm::EsmIndex;
use openbryo_pack::runtime::PackedDataset;
use openbryo_world::{
    rpg::{DialogueSession, RpgState, Skill},
    save::SaveData,
    script::get_quest_var,
};
use std::{env, fs, path::PathBuf};

const QUEST: u32 = 0x110a63;
const CACHINO: u32 = 0x11118d;

fn offered(menu: &DialogueSession, info: u32) -> bool {
    menu.choices.iter().any(|c| c.info_form_id == Some(info))
}

#[test]
#[ignore = "requires OPENBRYO_DATA and an earned OPENBRYO_GOMORRAH_REPORT_SAVE before reporting 62"]
fn cachino_offers_the_earned_meeting_role_after_his_end_scripts() {
    let path = |name| PathBuf::from(env::var_os(name).unwrap());
    let data = path("OPENBRYO_DATA");
    let esm = match PackedDataset::try_open(&data).unwrap() {
        Some(pack) => pack.load_esm_index().unwrap(),
        None => EsmIndex::open(data.join("FalloutNV.esm")).unwrap(),
    };
    let file = path("OPENBRYO_GOMORRAH_REPORT_SAVE");
    let original = fs::read_to_string(&file).unwrap();
    let save = SaveData::from_json(&original).unwrap();
    assert_eq!(save.cell_spec, "Gomorrah01");
    let cell = esm.find_interior_cell(&save.cell_spec).unwrap().form_id;
    let mut state = save.into_rpg_state(&esm);
    let var = |r: &RpgState, name| get_quest_var(&esm, r, QUEST, name).unwrap();
    assert_eq!(state.quest_stage(QUEST), 10);
    assert!(state.completed_objectives.contains(&(QUEST, 57)));
    assert!(state.displayed_objectives.contains(&(QUEST, 62)));
    assert!(!state.completed_objectives.contains(&(QUEST, 62)));
    assert_eq!(var(&state, "iThermiteCount"), 4.);
    assert_eq!(var(&state, "iTroikeThermite"), 3.);
    assert_eq!(var(&state, "iBossesReady"), 0.);
    assert!(state.skill(Skill::Speech) >= 80);
    assert!(state.is_ref_enabled(&esm, CACHINO) && !state.dead_actors.contains(&CACHINO));
    let actor = &esm.persistent_actors[&CACHINO];
    let talk = |r: &mut RpgState| {
        let (menu, report) = DialogueSession::start_interactive(
            &esm,
            r,
            CACHINO,
            actor.base_id,
            &actor.edid,
            esm.npcs[&actor.base_id].race_id,
            actor.is_creature,
            Some(cell),
            save.hour,
        );
        assert!(report.unknown_opcodes.is_empty());
        menu
    };
    let choose = |r: &mut RpgState, menu: &mut DialogueSession, info: Option<u32>| {
        while menu.advance_page() {}
        menu.selected = menu
            .choices
            .iter()
            .position(|c| match info {
                Some(id) => c.info_form_id == Some(id),
                None => c.is_goodbye,
            })
            .unwrap_or_else(|| panic!("Missing {info:X?} after {:X?}", menu.current_info_id));
        let result = menu.choose_selected_with_scripts(&esm, r, save.hour);
        assert_eq!(result.closed, info.is_none());
        assert!(result.script_report.unknown_opcodes.is_empty());
        result.skill_check_passed
    };

    let mut report = talk(&mut state);
    choose(&mut state, &mut report, Some(0x11bc73));
    assert!(!offered(&report, 0x11bc69));
    assert!(!state.completed_objectives.contains(&(QUEST, 62)));
    choose(&mut state, &mut report, None);
    assert!(state.completed_objectives.contains(&(QUEST, 62)));
    assert_eq!(var(&state, "iBossesReady"), 1.);

    let mut meeting = talk(&mut state);
    choose(&mut state, &mut meeting, Some(0x11bc69));
    choose(&mut state, &mut meeting, Some(0x11c21f));
    assert_eq!(state.quest_stage(QUEST), 20);
    assert!(choose(&mut state, &mut meeting, Some(0x11c222)));
    assert_eq!(var(&state, "iCachinoBosses"), 0.);
    assert!(offered(&meeting, 0x11c229) && !offered(&meeting, 0x11c22a));
    choose(&mut state, &mut meeting, Some(0x11c21e));
    assert_eq!(var(&state, "iCachinoBosses"), 1.);
    assert!(!offered(&meeting, 0x11c229) && offered(&meeting, 0x11c22a));
    choose(&mut state, &mut meeting, Some(0x11c22a));
    choose(&mut state, &mut meeting, None);
    assert_eq!(var(&state, "iBossesReady"), 2.);
    assert!(state.displayed_objectives.contains(&(QUEST, 66)));
    assert!(!state.displayed_objectives.contains(&(QUEST, 64)));
    assert_eq!(original, fs::read_to_string(&file).unwrap());
}
