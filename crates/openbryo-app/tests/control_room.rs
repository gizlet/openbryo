//! Isolated terminal and timer check. Start with an earned pre-elevator save,
//! load the control room directly and select only rows offered by that terminal.
//! Navigation and continuous route evidence are checked separately.
use openbryo_formats::{bsa::Vfs, esm::EsmIndex};
use openbryo_pack::runtime::PackedDataset;
use openbryo_world::{
    director::ScriptDirector,
    gameplay::TerminalHackSession,
    radiant::RadiantAiState,
    rpg::ActorRuntime,
    save::SaveData,
    scene::{load_scene, CellTarget},
    script::get_quest_var,
};
use std::{env, fs, path::PathBuf};

const PANEL: u32 = 0x14b271;
const SUBJECT: u32 = 0x14b095;
const TIMER: u32 = 0x17a66d;
const UNSEAL: u32 = 0x15c1a5;
const DISCONNECT: u32 = 0x15c1bc;
const NEUTRALIZED: u32 = 0x136fce;

#[test]
#[ignore = "requires OPENBRYO_DATA and OPENBRYO_CONTROL_SAVE with an active control-room objective"]
fn control_room_offers_follow_the_actor_and_the_quest_timer() {
    let file = PathBuf::from(env::var_os("OPENBRYO_CONTROL_SAVE").unwrap());
    let bytes = fs::read(&file).unwrap();
    let save = SaveData::from_json(std::str::from_utf8(&bytes).unwrap()).unwrap();
    let root = PathBuf::from(env::var_os("OPENBRYO_DATA").unwrap());
    let target = CellTarget::Name("Lucky38ControlRoom".into());
    let (esm, scene) = if let Some(pack) = PackedDataset::try_open(&root).unwrap() {
        (
            pack.load_esm_index().unwrap(),
            pack.try_load_scene("WastelandNV", &target)
                .unwrap()
                .unwrap(),
        )
    } else {
        let vfs = Vfs::open(&root).unwrap();
        let esm = EsmIndex::open(vfs.find_plugin("FalloutNV.esm").unwrap()).unwrap();
        let scene = load_scene(&vfs, &esm, "WastelandNV", &target, 0).unwrap();
        (esm, scene)
    };
    let mut rpg = save.into_rpg_state(&esm);
    let (quest, objective) = [(0x129d14, 10), (0x157321, 50), (0x136166, 40)]
        .into_iter()
        .find(|key| {
            rpg.displayed_objectives.contains(key) && !rpg.completed_objectives.contains(key)
        })
        .expect("an earned request to access the control room");
    let term = scene.terminals.iter().find(|t| t.form_id == PANEL).unwrap();
    let mut actors = ActorRuntime::from_scene_actors_with_esm(&scene.actors, &esm, &rpg);
    let mut ai = RadiantAiState::new(&scene, &esm);
    let mut director = ScriptDirector::new();
    let hour = save.hour;
    director.on_enter_cell(&scene, &esm, &mut rpg, &mut ai, &mut actors, term.pos, hour);
    let state_slot = esm.scripts[&0x144627].find_var_index("HouseState").unwrap();
    let actor_state = (SUBJECT, state_slot);
    assert_eq!(
        rpg.script_locals.get(&actor_state),
        Some(&1.),
        "actor OnLoad"
    );
    let mut session = TerminalHackSession::open(term, &esm, &rpg, scene.cell_form_id);
    assert!(session.unlocked);
    let offered = |s: &TerminalHackSession| {
        s.entry_indices
            .iter()
            .filter_map(|&i| esm.terminals[&s.menu_id].items[i].sub_menu_id)
            .collect::<Vec<_>>()
    };
    assert_eq!(offered(&session), [UNSEAL]);
    for page in [UNSEAL, DISCONNECT] {
        session.selected_entry = offered(&session).iter().position(|&id| id == page).unwrap();
        for next in [false, true] {
            if next {
                assert_eq!(session.menu_id, page);
                assert_eq!(session.entry_indices, [0], "confirmation page {page:08X}");
                assert_eq!(session.selected_entry, 0);
            }
            let out = director
                .activate_terminal_entry(
                    &mut session,
                    &scene,
                    &esm,
                    &mut rpg,
                    &mut ai,
                    &mut actors,
                    term.pos,
                    hour,
                )
                .expect("visible entry");
            assert!(out.unknown_opcodes.is_empty(), "{:X?}", out.unknown_opcodes);
        }
        if page == UNSEAL {
            assert_eq!(rpg.script_locals.get(&actor_state), Some(&0.));
            assert_eq!(rpg.get_global(&esm, NEUTRALIZED), 0.);
            assert_eq!(get_quest_var(&esm, &rpg, TIMER, "open"), Some(0.));
            assert!(session.back(&esm, &rpg, scene.cell_form_id));
            assert!(!offered(&session).contains(&DISCONNECT));
            for _ in 0..72 {
                director.step(
                    0.25,
                    hour,
                    term.pos,
                    &scene,
                    &esm,
                    &mut rpg,
                    &mut ai,
                    &mut actors,
                );
            }
            assert_eq!(get_quest_var(&esm, &rpg, TIMER, "open"), Some(1.));
            session.refresh_menu(&esm, &rpg, scene.cell_form_id);
            assert!(offered(&session).contains(&DISCONNECT));
        }
    }
    assert_eq!(rpg.script_locals.get(&actor_state), Some(&2.));
    assert_eq!(rpg.get_global(&esm, NEUTRALIZED), 1.);
    assert!(!rpg.dead_actors.contains(&SUBJECT));
    assert!(rpg.completed_objectives.contains(&(quest, objective)));
    assert_eq!(fs::read(&file).unwrap(), bytes);
    println!("Control room {quest:08X}/{objective}: actor load, unseal, timed menu and disconnect verified");
}
