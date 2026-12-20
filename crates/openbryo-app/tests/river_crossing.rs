//! Component check only. Read an earned invitation save, load the departure tile
//! directly and select the actual offered dialogue. The quest chooses the arrival.
use openbryo_formats::{bsa::Vfs, esm::EsmIndex, math::Vec3};
use openbryo_pack::runtime::PackedDataset;
use openbryo_world::{
    director::ScriptDirector,
    radiant::RadiantAiState,
    rpg::{ActorRuntime, DialogueSession, RpgState},
    save::SaveData,
    scene::{load_scene, CellTarget, DoorCellTarget, NifCache},
    streaming::world_pos_to_grid,
};
use std::{env, fs, path::PathBuf};

const FERRYMAN: u32 = 0x12fcb4;
const VESSEL: u32 = 0x130b9b;
const LANDING: u32 = 0x129539;

#[test]
#[ignore = "requires OPENBRYO_DATA and a real OPENBRYO_FERRY_SAVE after accepting the invitation"]
fn board_at_the_cove_and_enter_the_fort() {
    let data = PathBuf::from(env::var_os("OPENBRYO_DATA").unwrap());
    let save_path = PathBuf::from(env::var_os("OPENBRYO_FERRY_SAVE").unwrap());
    let bytes = fs::read(&save_path).unwrap();
    let save = SaveData::from_json(std::str::from_utf8(&bytes).unwrap()).unwrap();
    let pack = PackedDataset::try_open(&data).unwrap();
    let (esm, vfs) = if let Some(ds) = &pack {
        (ds.load_esm_index().unwrap(), Vfs::empty())
    } else {
        let vfs = Vfs::open(&data).unwrap();
        (
            EsmIndex::open(vfs.find_plugin("FalloutNV.esm").unwrap()).unwrap(),
            vfs,
        )
    };
    let mut state = save.into_rpg_state(&esm);
    let story = esm.find_quest_by_edid("VMQ02").unwrap().form_id;
    let travel = esm.find_quest_by_edid("vCCmovetothefort").unwrap().form_id;
    assert!(state.displayed_objectives.contains(&(story, 1)));
    assert!(!state.completed_objectives.contains(&(story, 1)));
    assert!(!state.is_ref_enabled(&esm, VESSEL));
    let load = |pos: Vec3, state: &RpgState| {
        let world = "WastelandNV";
        let grid = world_pos_to_grid(pos.x, pos.y);
        match &pack {
            Some(ds) => {
                ds.open_exterior_window_filtered(&esm, world, grid, 1, &mut NifCache::new(), |id| {
                    state.is_ref_enabled(&esm, id)
                })
                .unwrap()
                .1
            }
            None => load_scene(&vfs, &esm, world, &CellTarget::Grid(grid.0, grid.1), 1).unwrap(),
        }
    };
    let start = Vec3::from_array(esm.persistent_actors[&FERRYMAN].home_pos);
    let scene = load(start, &state);
    let actor = scene
        .actors
        .iter()
        .find(|a| a.form_id == FERRYMAN)
        .expect("ferryman at departure");
    let hour = save.hour;
    let mut actors = ActorRuntime::from_scene_actors_with_esm(&scene.actors, &esm, &state);
    let mut ai = RadiantAiState::new(&scene, &esm);
    let mut dir = ScriptDirector::new();
    dir.on_enter_cell(&scene, &esm, &mut state, &mut ai, &mut actors, start, hour);
    let (mut menu, greeting) = DialogueSession::start_interactive(
        &esm,
        &mut state,
        FERRYMAN,
        actor.base_id,
        &actor.name,
        actor.race_id,
        actor.is_creature,
        scene.cell_form_id,
        hour,
    );
    dir.ingest_external_report(
        greeting,
        &scene,
        &esm,
        &mut state,
        &mut ai,
        &mut actors,
        start,
        hour,
    );
    let mut boarded = false;
    for _ in 0..16 {
        if !menu.has_more_pages() {
            let button = menu.choices.iter().position(|c| {
                if boarded {
                    c.is_goodbye
                } else {
                    c.info_form_id == Some(0x133030)
                }
            });
            menu.selected = button.unwrap_or_else(|| {
                panic!(
                    "greeting {:x?} boarding={boarded} offers {:x?}",
                    menu.current_info_id,
                    menu.choices
                        .iter()
                        .map(|c| c.info_form_id)
                        .collect::<Vec<_>>()
                )
            });
            boarded = true;
        }
        let result = menu.choose_selected_with_scripts(&esm, &mut state, hour);
        dir.ingest_external_report(
            result.script_report,
            &scene,
            &esm,
            &mut state,
            &mut ai,
            &mut actors,
            start,
            hour,
        );
        if result.closed {
            break;
        }
    }
    assert!(boarded);
    let mut arrival = None;
    for _ in 0..40 {
        let tick = dir.step(
            0.25,
            hour,
            start,
            &scene,
            &esm,
            &mut state,
            &mut ai,
            &mut actors,
        );
        if let Some((destination, pos, ..)) = tick.player_teleport {
            assert_eq!(tick.player_move_target, Some(LANDING));
            assert!(
                matches!(destination, DoorCellTarget::Exterior{world_edid,gx,gy} if world_edid=="WastelandNV" && (gx,gy)==world_pos_to_grid(pos.x,pos.y))
            );
            arrival = Some(pos);
            break;
        }
    }
    let pos = arrival.expect("ferry quest did not request its authored crossing");
    assert_eq!(pos.to_array(), esm.persistent_positions[&LANDING]);
    assert!(state.stopped_quests.contains(&travel));
    assert!(state.is_ref_enabled(&esm, VESSEL));
    let script = esm.resolve_object_script(actor.base_id).unwrap();
    for name in ["iGate", "iTripCounter"] {
        let slot = esm.scripts[&script].find_var_index(name).unwrap();
        assert_eq!(state.script_locals.get(&(FERRYMAN, slot)), Some(&1.0));
    }
    let fort = load(pos, &state);
    let mut actors = ActorRuntime::from_scene_actors_with_esm(&fort.actors, &esm, &state);
    let mut ai = RadiantAiState::new(&fort, &esm);
    assert!(fort
        .triggers
        .iter()
        .any(|t| t.script_id == 0x131f99 && t.contains_actor(pos)));
    dir.on_enter_cell(&fort, &esm, &mut state, &mut ai, &mut actors, pos, hour);
    for _ in 0..8 {
        let tick = dir.step(
            0.25,
            hour,
            pos,
            &fort,
            &esm,
            &mut state,
            &mut ai,
            &mut actors,
        );
        assert!(tick.player_teleport.is_none());
    }
    assert!(state.completed_objectives.contains(&(story, 1)));
    assert!(state.displayed_objectives.contains(&(story, 2)));
    assert!(state.completed_stages.contains(&(story, 2)));
    assert!(fs::read(save_path).unwrap() == bytes);
    println!("Offered outward trip, exact landing, single crossing and arrival objective verified");
}
