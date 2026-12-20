//! Isolated dialogue results after the private terminal. No travel or campaign
//! completion is inferred from the read-only save fixtures.
use openbryo_formats::esm::EsmIndex;
use openbryo_pack::runtime::PackedDataset;
use openbryo_world::{
    rpg::{DialogueSession, RpgState},
    save::SaveData,
    script::get_quest_var,
};
use std::{env, fs, path::PathBuf};

const LEGION: u32 = 0x129d14;
const CAESAR: u32 = 0x121ff0;
const INDEPENDENT: u32 = 0x157321;
const ROBOT: u32 = 0x1164fa;
const MARJORIE: u32 = 0x10d4f1;
const MORTIMER: u32 = 0x10d4f2;

fn talk(esm: &EsmIndex, rpg: &mut RpgState, who: u32, hour: f32) -> DialogueSession {
    let actor = &esm.persistent_actors[&who];
    let cell = match who {
        CAESAR => {
            esm.find_exterior_cell_by_edid("TheFortWorld", "TheFortSummit")
                .unwrap()
                .1
                .form_id
        }
        ROBOT => rpg.world_actors.get(who).expect("mobile Yes Man").cell_id,
        MARJORIE | MORTIMER => esm.find_interior_cell("ULCasino").unwrap().form_id,
        _ => unreachable!(),
    };
    assert!(rpg.is_ref_enabled(esm, who) && !rpg.dead_actors.contains(&who));
    let (menu, result) = DialogueSession::start_interactive(
        esm,
        rpg,
        who,
        actor.base_id,
        &actor.edid,
        esm.npcs.get(&actor.base_id).and_then(|npc| npc.race_id),
        actor.is_creature,
        Some(cell),
        hour,
    );
    assert!(result.unknown_opcodes.is_empty());
    menu
}

fn choose(
    esm: &EsmIndex,
    rpg: &mut RpgState,
    menu: &mut DialogueSession,
    hour: f32,
    info: Option<u32>,
) {
    while menu.advance_page() {}
    menu.selected = menu
        .choices
        .iter()
        .position(|row| match info {
            Some(id) => row.info_form_id == Some(id),
            None => row.is_goodbye,
        })
        .unwrap_or_else(|| panic!("missing {info:X?} after {:X?}", menu.current_info_id));
    let result = menu.choose_selected_with_scripts(esm, rpg, hour);
    assert_eq!(result.closed, info.is_none());
    assert!(result.script_report.unknown_opcodes.is_empty());
}

fn follow(esm: &EsmIndex, rpg: &mut RpgState, menu: &mut DialogueSession, hour: f32) {
    while menu.advance_page() {}
    menu.selected = menu
        .choices
        .iter()
        .position(|c| c.is_continue_followup)
        .unwrap();
    let result = menu.choose_selected_with_scripts(esm, rpg, hour);
    assert!(!result.closed && result.script_report.unknown_opcodes.is_empty());
}

fn legion(esm: &EsmIndex, rpg: &mut RpgState, hour: f32) {
    let briefing = |r: &RpgState| get_quest_var(esm, r, 0x1227a1, "BoomerQuest");
    assert_eq!(rpg.quest_stage(LEGION), 15);
    assert!(rpg.displayed_objectives.contains(&(LEGION, 15)));
    assert!(!rpg.completed_objectives.contains(&(LEGION, 15)));
    assert_eq!(briefing(rpg), Some(0.));
    let mut menu = talk(esm, rpg, CAESAR, hour);
    assert_eq!(menu.current_info_id, Some(0x152a17));
    assert!(rpg.completed_objectives.contains(&(LEGION, 15)));
    follow(esm, rpg, &mut menu, hour);
    assert_eq!(menu.current_info_id, Some(0x132f57));
    assert!(!menu
        .choices
        .iter()
        .any(|c| c.info_form_id == Some(0x144c17)));
    assert_eq!(briefing(rpg), Some(0.));
    choose(esm, rpg, &mut menu, hour, None);
    assert_eq!(rpg.quest_stage(LEGION), 20);
    assert!(rpg.displayed_objectives.contains(&(LEGION, 20)));
    assert_eq!(briefing(rpg), Some(1.));
    let mut menu = talk(esm, rpg, CAESAR, hour);
    assert_eq!(menu.current_info_id, Some(0x144616));
    choose(esm, rpg, &mut menu, hour, Some(0x144c17));
    choose(esm, rpg, &mut menu, hour, None);
    assert_eq!(briefing(rpg), Some(2.));
    assert!(!rpg.completed_objectives.contains(&(LEGION, 20)));
    assert!(!rpg.displayed_objectives.contains(&(LEGION, 25)));
}

fn independent(esm: &EsmIndex, rpg: &mut RpgState, hour: f32) {
    let moving = |r: &RpgState| get_quest_var(esm, r, INDEPENDENT, "YesManL38");
    assert!(rpg.item_count(0x1164fb) > 0);
    for i in [36, 50] {
        assert!(rpg.completed_objectives.contains(&(INDEPENDENT, i)));
    }
    assert!(rpg.said_infos.contains(&0x15826b));
    assert_eq!(moving(rpg), Some(0.));
    assert!(!rpg.displayed_objectives.contains(&(INDEPENDENT, 60)));
    let mut menu = talk(esm, rpg, ROBOT, hour);
    assert_eq!(menu.current_info_id, Some(0x1164f2));
    assert!(menu
        .choices
        .iter()
        .any(|row| row.info_form_id == Some(0x161196)));
    assert!(!menu
        .choices
        .iter()
        .any(|row| row.info_form_id == Some(0x15826b)));
    choose(esm, rpg, &mut menu, hour, Some(0x158270));
    choose(esm, rpg, &mut menu, hour, None);
    assert_eq!(moving(rpg), Some(1.));
    assert!(rpg.displayed_objectives.contains(&(INDEPENDENT, 60)));
    assert!(!rpg.completed_objectives.contains(&(INDEPENDENT, 60)));
    assert!(!rpg.displayed_objectives.contains(&(INDEPENDENT, 70)));
}

#[test]
#[ignore = "requires two earned post-disconnect saves, a raw source, translated master and standalone pack"]
fn both_reports_require_their_own_offered_answers() {
    let path = |name| PathBuf::from(env::var_os(name).unwrap());
    for source in [
        "OPENBRYO_SOURCE_DATA",
        "OPENBRYO_LOCALIZED_ESM",
        "OPENBRYO_DATA",
    ] {
        let root = path(source);
        let esm = match source {
            "OPENBRYO_SOURCE_DATA" => EsmIndex::open(root.join("FalloutNV.esm")).unwrap(),
            "OPENBRYO_LOCALIZED_ESM" => EsmIndex::open(root).unwrap(),
            _ => PackedDataset::try_open(root)
                .unwrap()
                .expect("both_reports requires OPENBRYO_DATA to point to a standalone pack")
                .load_esm_index()
                .unwrap(),
        };
        for name in ["OPENBRYO_LEGION_REPORT_SAVE", "OPENBRYO_YESMAN_REPORT_SAVE"] {
            let file = path(name);
            let input = fs::read_to_string(&file).unwrap();
            let save = SaveData::from_json(&input).unwrap();
            assert_eq!(save.cell_spec, "Lucky38ControlRoom");
            let mut rpg = save.into_rpg_state(&esm);
            assert_eq!(rpg.get_global(&esm, 0x136fce), 1.);
            if name == "OPENBRYO_LEGION_REPORT_SAVE" {
                legion(&esm, &mut rpg, save.hour);
            } else {
                independent(&esm, &mut rpg, save.hour);
            }
            assert_eq!(input, fs::read_to_string(&file).unwrap());
            println!("{source} {name} confirmed");
        }
    }
}

#[test]
#[ignore = "requires OPENBRYO_DATA and OPENBRYO_WHITE_GLOVE_SAVE with an earned Legion objective 40"]
fn white_glove_refusal_opens_the_bunker_assignment_in_the_report_conversation() {
    let path = |key| PathBuf::from(env::var_os(key).unwrap());
    let root = path("OPENBRYO_DATA");
    let esm = match PackedDataset::try_open(&root).unwrap() {
        Some(p) => p.load_esm_index().unwrap(),
        None => EsmIndex::open(root.join("FalloutNV.esm")).unwrap(),
    };
    let file = path("OPENBRYO_WHITE_GLOVE_SAVE");
    let text = fs::read_to_string(&file).unwrap();
    let save = SaveData::from_json(&text).unwrap();
    let mut state = save.into_rpg_state(&esm);
    let hour = save.hour;
    let live = |s: &RpgState, task| {
        s.displayed_objectives.contains(&(LEGION, task))
            && !s.completed_objectives.contains(&(LEGION, task))
    };
    let refused = |s: &RpgState| get_quest_var(&esm, s, 0x10d2c6, "bCanReportWGSRejection");
    let key = 0xa41ae;
    let before = state.item_count(key);
    assert!(state.completed_objectives.contains(&(LEGION, 25)));
    assert!(live(&state, 40) && !live(&state, 60));
    assert_eq!(refused(&state), Some(0.));
    let mut first = talk(&esm, &mut state, MARJORIE, hour);
    choose(&esm, &mut state, &mut first, hour, Some(0x140e2c));
    choose(&esm, &mut state, &mut first, hour, None);
    assert!(!live(&state, 40) && live(&state, 41) && !live(&state, 60));
    let mut second = talk(&esm, &mut state, MORTIMER, hour);
    choose(&esm, &mut state, &mut second, hour, Some(0x125ad9));
    choose(&esm, &mut state, &mut second, hour, None);
    assert!(!live(&state, 41) && live(&state, 60) && !live(&state, 55));
    assert_eq!(refused(&state), Some(1.));
    assert_eq!(state.item_count(key), before);

    let mut report = talk(&esm, &mut state, CAESAR, hour);
    assert_eq!(report.current_info_id, Some(0x144619));
    choose(&esm, &mut state, &mut report, hour, Some(0x16458c));
    follow(&esm, &mut state, &mut report, hour);
    assert_eq!(report.current_info_id, Some(0x164597));
    choose(&esm, &mut state, &mut report, hour, Some(0x1529d4));
    assert!(live(&state, 60));
    assert_eq!(state.item_count(key), before);
    follow(&esm, &mut state, &mut report, hour);
    assert_eq!(report.current_info_id, Some(0x14461a));
    assert!(state.completed_objectives.contains(&(LEGION, 60)));
    assert_eq!(get_quest_var(&esm, &state, LEGION, "ResolvedWGS"), Some(1.));
    assert_eq!(get_quest_var(&esm, &state, 0x1227a1, "WGSQuest"), Some(3.));
    assert!(!state.displayed_objectives.contains(&(LEGION, 70)));
    choose(&esm, &mut state, &mut report, hour, Some(0x164581));
    assert_eq!(state.item_count(key), before + 1);
    choose(&esm, &mut state, &mut report, hour, Some(0x16459b));
    choose(&esm, &mut state, &mut report, hour, None);
    assert_eq!(get_quest_var(&esm, &state, 0x1227a1, "BoSQuest"), Some(2.));
    assert_eq!(state.quest_stage(LEGION), 70);
    assert!(live(&state, 70));
    assert_eq!(state.item_count(key), before + 1);
    assert_eq!(text, fs::read_to_string(&file).unwrap());
}
