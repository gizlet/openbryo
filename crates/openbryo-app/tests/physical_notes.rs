//! Isolated NOTE component tests. Use the authored containers, actor inventory,
//! quest scripts and dialogue operands without writing to data or campaign saves.
use openbryo_formats::{
    bsa::Vfs,
    esm::{eval_condition_with_esm, EsmIndex, CTDA_GET_HAS_NOTE},
};
use openbryo_pack::{obcell, runtime::PackedDataset};
use openbryo_world::{
    director::ScriptDirector,
    polish::{attempt_pickpocket_steal, build_pickpocket_rows, PickpocketMode, PickpocketOutcome},
    radiant::RadiantAiState,
    rpg::{evaluate_scene_cell_respawn, ActorRuntime, RpgState, StealthState},
    save::SaveData,
    scene::{load_scene, load_scene_for_packing, CellTarget, NifCache, Scene},
    script::{get_quest_var, ScriptContext, ScriptVm, BLOCK_GAME_MODE, PLAYER_REF_ID},
};

const JOURNAL: u32 = 0xfa299;
const QUEST: u32 = 0x110a63;
const CACHINO: u32 = 0x11118d;
const DESK: u32 = 0x11122c;

fn reload(esm: &EsmIndex, state: &RpgState) -> RpgState {
    let save = SaveData::from_runtime(
        "Gomorrah03",
        "WastelandNV",
        [0.; 3],
        0.,
        0.,
        true,
        12.,
        state,
    );
    SaveData::from_json(&save.to_json())
        .unwrap()
        .into_rpg_state(esm)
}

fn check_note_gates(esm: &EsmIndex, state: &RpgState, expected: bool) {
    let mut ctx =
        state.build_condition_context_for_actor(esm, 0x10c6f5, None, false, Some(0x10cc8f));
    ctx.speaker_ref_id = CACHINO;
    for id in [0x115e74, 0x1164ac, 0x113399] {
        let info = esm
            .dialogue()
            .infos
            .iter()
            .find(|i| i.form_id == id)
            .unwrap();
        let gate = info
            .conditions
            .iter()
            .find(|c| c.func_id == CTDA_GET_HAS_NOTE && c.param1 == JOURNAL)
            .unwrap();
        assert_eq!(
            eval_condition_with_esm(gate, &ctx, esm),
            Some(expected == (gate.comp_val == 1.))
        );
        if id != 0x113399 {
            assert_eq!(info.conditions_pass(&ctx, esm), expected);
        }
    }
}

fn take(esm: &EsmIndex, scene: &Scene, state: &mut RpgState, chest: u32, item: u32) {
    // The same stack transfer and OnAdd event as the container loot UI.
    let cont = scene
        .containers
        .iter()
        .find(|c| c.form_id == chest)
        .unwrap();
    state.record_container_looted(chest, scene.cell_form_id.unwrap(), cont.base_id);
    let list = state.ensure_container_initialized(cont);
    let offset = list
        .iter()
        .position(|it| it.form_id == item)
        .expect("missing authored item");
    let entry = list.remove(offset);
    assert_eq!(entry.count, 1);
    state.add_item(esm, entry.form_id, entry.count);
    let mut actors = ActorRuntime::from_scene_actors_with_esm(&scene.actors, esm, state);
    ScriptDirector::new().on_item_add(
        item,
        PLAYER_REF_ID,
        scene,
        esm,
        state,
        &mut RadiantAiState::new(scene, esm),
        &mut actors,
        cont.pos,
        12.,
    );
}

#[test]
#[ignore = "requires raw or packed OPENBRYO_DATA with original Gomorrah and Red Rock records"]
fn physical_journal_changes_the_original_quest_and_reply_conditions() {
    let data = std::path::PathBuf::from(std::env::var_os("OPENBRYO_DATA").unwrap());
    let ds = PackedDataset::try_open(&data).unwrap();
    let (esm, vfs) = match &ds {
        Some(ds) => (ds.load_esm_index().unwrap(), Vfs::empty()),
        None => {
            let vfs = Vfs::open(&data).unwrap();
            (
                EsmIndex::open(vfs.find_plugin("FalloutNV.esm").unwrap()).unwrap(),
                vfs,
            )
        }
    };
    let load = |cell: &str| {
        let target = CellTarget::Name(cell.into());
        if let Some(pack) = &ds {
            pack.try_load_scene("WastelandNV", &target)
                .unwrap()
                .unwrap()
        } else {
            load_scene(&vfs, &esm, "WastelandNV", &target, 0).unwrap()
        }
    };
    let floor = load("Gomorrah01");
    let room = load("Gomorrah03");
    let index = floor
        .actors
        .iter()
        .position(|a| a.form_id == CACHINO)
        .unwrap();
    let holder = &floor.actors[index];
    // Round-trip the raw packer's own cell metadata, without a legacy restore or shared geometry.
    if ds.is_none() {
        for (name, scene) in [("Gomorrah01", &floor), ("Gomorrah03", &room)] {
            let baked = load_scene_for_packing(
                &vfs,
                &esm,
                "WastelandNV",
                &CellTarget::Name(name.into()),
                0,
                &mut NifCache::new(),
            )
            .unwrap();
            let bytes = obcell::encode_scene_with_statics(&baked.scene, &[], None, &[]);
            let fresh = obcell::decode_scene(&bytes).unwrap();
            assert_eq!(fresh.containers.len(), scene.containers.len());
            for chest in &scene.containers {
                let actual = fresh
                    .containers
                    .iter()
                    .find(|c| c.form_id == chest.form_id)
                    .unwrap();
                assert_eq!(actual.initial_items, chest.initial_items);
            }
        }
        println!("Fresh packer output matched raw container stacks in both Gomorrah cells");
    }
    // An optional earned pre-loot save supplies the guards. The default variant
    // starts with only the objective displayed in a fresh component state.
    let save = std::env::var_os("OPENBRYO_CACHINO_SAVE");
    let mut state = if let Some(path) = &save {
        SaveData::read_from_file(path).unwrap().into_rpg_state(&esm)
    } else {
        let mut state = RpgState::new_game(&esm);
        state.displayed_objectives.insert((QUEST, 20));
        state
    };
    assert!(
        state.displayed_objectives.contains(&(QUEST, 20))
            && !state.completed_objectives.contains(&(QUEST, 20))
    );
    let rows = build_pickpocket_rows(
        &esm,
        &mut state,
        holder,
        PickpocketMode::Steal,
        StealthState::Hidden,
    );
    assert_eq!(
        rows.iter()
            .filter(|r| r.form_id == JOURNAL)
            .map(|r| r.count)
            .collect::<Vec<_>>(),
        [1]
    );
    for (cell, id, note) in [
        (&room, DESK, JOURNAL),
        (&room, 0x11bc82, 0x11d9cc),
        (&floor, 0x119461, 0x11945d),
    ] {
        let c = cell.containers.iter().find(|c| c.form_id == id).unwrap();
        assert_eq!(
            c.initial_items
                .iter()
                .filter(|x| x.0 == note)
                .copied()
                .collect::<Vec<_>>(),
            [(note, 1)]
        );
        assert!(!state.has_note(&esm, note));
    }
    let game = |s: &mut RpgState, script, owner| {
        ScriptVm::execute_script_record(
            &esm.scripts[&script],
            &esm,
            s,
            ScriptContext {
                owner_id: owner,
                self_ref_id: owner,
                current_cell_id: floor.cell_form_id,
                block_filter: Some(BLOCK_GAME_MODE),
                ..Default::default()
            },
        );
    };
    game(&mut state, 0x110a64, QUEST);
    assert!(!state.completed_objectives.contains(&(QUEST, 20)));
    check_note_gates(&esm, &state, false);
    if save.is_none() {
        // Isolate the transfer code with the real NPC row and a deterministic
        // success roll. This fixture does not certify reaching the actor in play.
        let mut pocket = state.clone();
        let mut actors = ActorRuntime::from_scene_actors_with_esm(&floor.actors, &esm, &pocket);
        let pos = actors[index].pos;
        let row = rows.iter().position(|it| it.form_id == JOURNAL).unwrap();
        let result = attempt_pickpocket_steal(
            index,
            row,
            StealthState::Hidden,
            pos,
            &esm,
            &floor,
            &mut actors,
            &mut pocket,
            Some(1),
        );
        assert!(
            matches!(
                result,
                PickpocketOutcome::SuccessSteal {
                    item_id: JOURNAL,
                    count: 1,
                    ..
                }
            ),
            "{result:?}"
        );
        ScriptDirector::new().on_item_add(
            JOURNAL,
            PLAYER_REF_ID,
            &floor,
            &esm,
            &mut pocket,
            &mut RadiantAiState::new(&floor, &esm),
            &mut actors,
            pos,
            12.,
        );
        let mut pocket = reload(&esm, &pocket);
        assert_eq!(pocket.item_count(JOURNAL), 1);
        assert!(!pocket.notes.contains(&JOURNAL));
        assert!(!pocket.actor_loot[&CACHINO]
            .iter()
            .any(|it| it.form_id == JOURNAL));
        game(&mut pocket, 0x110a64, QUEST);
        assert!(pocket.displayed_objectives.contains(&(QUEST, 30)));
        check_note_gates(&esm, &pocket, true);
    }
    take(&esm, &room, &mut state, DESK, JOURNAL);
    assert!(state.has_note(&esm, JOURNAL) && !state.notes.contains(&JOURNAL));
    let mut state = reload(&esm, &state);
    assert_eq!(state.item_count(JOURNAL), 1);
    assert!(!state.notes.contains(&JOURNAL));
    for (script, owner) in [(0x110a64, QUEST), (0x11c54b, CACHINO)] {
        let mut branch = state.clone();
        game(&mut branch, script, owner);
        assert!(branch.completed_objectives.contains(&(QUEST, 20)));
        assert!(branch.displayed_objectives.contains(&(QUEST, 30)));
        assert_eq!(
            get_quest_var(&esm, &branch, QUEST, "iJournalOnce"),
            Some(1.)
        );
        check_note_gates(&esm, &branch, true);
    }
    game(&mut state, 0x110a64, QUEST);
    // The handovers use Player.RemoveItem and unqualified RemoveNote.
    // Run the result fragments on the actual actors named by the INFOs.
    for (id, cell, speaker) in [
        (0x115e76, &floor, CACHINO),
        (0x11e521, &floor, 0x11267a),
        (0x11f964, &room, 0x112dc9),
        (0x11e51a, &floor, 0x11945e),
    ] {
        let mut branch = state.clone();
        let info = esm
            .dialogue()
            .infos
            .iter()
            .find(|i| i.form_id == id)
            .unwrap();
        // Nero's removal is after NEXT. The others act when speech begins.
        let fragments = if id == 0x11f964 {
            &info.end_scripts
        } else {
            &info.result_scripts
        };
        let removal = fragments
            .iter()
            .find(|s| s.refs.contains(&JOURNAL))
            .unwrap();
        let actor = cell.actors.iter().find(|a| a.form_id == speaker).unwrap();
        assert!(info.allows_speaker(actor.base_id));
        let ctx = ScriptContext {
            self_ref_id: speaker,
            self_base_id: actor.base_id,
            owner_id: speaker,
            current_cell_id: cell.cell_form_id,
            ..Default::default()
        };
        ScriptVm::execute_compiled(removal, &esm, &mut branch, &ctx);
        if id == 0x115e76 {
            assert_eq!(branch.caps, state.caps + 100);
        }
        assert_eq!(branch.item_count(JOURNAL), 0);
        assert!(!branch.has_note(&esm, JOURNAL));
        check_note_gates(&esm, &branch, false);
        if id == 0x11e51a {
            let end = info
                .end_scripts
                .iter()
                .find(|s| s.refs.contains(&JOURNAL))
                .unwrap();
            ScriptVm::execute_compiled(end, &esm, &mut branch, &ctx);
            assert!(branch.notes.contains(&JOURNAL));
            assert_eq!(branch.item_count(JOURNAL), 0);
        }
        let mut restored = reload(&esm, &branch);
        assert_eq!(restored.has_note(&esm, JOURNAL), id == 0x11e51a);
        let entered = load("Gomorrah03");
        let desk = entered
            .containers
            .iter()
            .find(|c| c.form_id == DESK)
            .unwrap();
        assert!(restored.ensure_container_initialized(desk).is_empty());
        let rules = restored.gmst;
        evaluate_scene_cell_respawn(&entered, &esm, &rules, &mut restored, 0.);
        evaluate_scene_cell_respawn(&entered, &esm, &rules, &mut restored, 10000.);
        assert!(restored.ensure_container_initialized(desk).is_empty());
    }
    // A separate handover must revoke only the murder tapes.
    let mut tapes = RpgState::new_game(&esm);
    take(&esm, &room, &mut tapes, 0x11bc82, 0x11d9cc);
    take(&esm, &floor, &mut tapes, 0x119461, 0x11945d);
    assert!(tapes.has_note(&esm, 0x11d9cc) && tapes.has_note(&esm, 0x11945d));
    assert!(!tapes.has_note(&esm, JOURNAL));
    let clanden = room.actors.iter().find(|a| a.form_id == 0x11267b).unwrap();
    let trade = esm
        .dialogue()
        .infos
        .iter()
        .find(|i| i.form_id == 0x1210b6)
        .unwrap();
    assert!(trade.allows_speaker(clanden.base_id));
    let ctx = ScriptContext {
        self_ref_id: clanden.form_id,
        self_base_id: clanden.base_id,
        owner_id: clanden.form_id,
        current_cell_id: room.cell_form_id,
        ..Default::default()
    };
    ScriptVm::execute_compiled(&trade.result_scripts[0], &esm, &mut tapes, &ctx);
    let tapes = reload(&esm, &tapes);
    assert!(!tapes.has_note(&esm, 0x11d9cc) && tapes.has_note(&esm, 0x11945d));
    assert_eq!(tapes.item_count(0x11d9cc), 0);

    // Karl's journal is a separate MISC whose OnAdd grants a NOTE.
    let cabin = load("4BRRCPapasCabin");
    let mut karl = RpgState::new_game(&esm);
    take(&esm, &cabin, &mut karl, 0x13e65c, 0x144eb6);
    assert!(!karl.has_note(&esm, 0x144eb6));
    assert!(karl.notes.contains(&0x144eb9));
    assert_eq!(karl.item_count(0x144eb9), 0);
    assert!(karl.remove_item(0x144eb6, 1));
    assert!(reload(&esm, &karl).has_note(&esm, 0x144eb9));
    assert!(!karl.has_note(&esm, JOURNAL));
    println!("Verified original desk, NPC pocket, two safes, two GameMode gates, five dialogue results and Karl's OnAdd");
}
