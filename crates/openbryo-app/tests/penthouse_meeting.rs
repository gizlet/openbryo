//! Earned-save replay through the native lift, scene script, NPC packages and
//! INFO callbacks. Original scripts and ordinary movement drive each transition.
//! The pre-handoff and earlier earned saves are both read only.
use openbryo_formats::{bsa::Vfs, esm::EsmIndex, math::Vec3};
use openbryo_pack::runtime::PackedDataset;
use openbryo_world::{
    director::{DirectorTickOutput, SceneSpeechStartEvent, ScriptDirector},
    physics::{MoveInput, PlayerController},
    portal::{reconcile_scene_actors, sync_reconciled_runtimes, ActorTemplateCache},
    radiant::RadiantAiState,
    rpg::{sync_actor_enable_states, ActorRuntime, RpgState},
    save::SaveData,
    scene::{load_door_destination, load_scene, CellTarget, DoorCellTarget, NifCache},
    script::{get_quest_var, PLAYER_REF_ID},
    streaming::WorldStreamer,
};
use std::{env, fs, path::PathBuf};

const WORLD: &str = "Lucky38World";
const QUEST: u32 = 0x157321;
const OWNER: u32 = 0x175dbd;
const MOBILE: u32 = 0x1164fa;
const MAINFRAME: u32 = 0x16a21e;
const CHIP: u32 = 0x1164fb;
const GREET: u32 = 0x1763c5;
const STEP: f32 = 1. / 30.;

fn lift(
    esm: &EsmIndex,
    pack: Option<&PackedDataset>,
    vfs: Option<&Vfs>,
    save: &SaveData,
    state: &mut RpgState,
    dir: &mut ScriptDirector,
) -> Vec3 {
    assert_eq!(save.cell_spec, "Lucky38CasinoFloor01");
    let target = CellTarget::Name(save.cell_spec.clone());
    let scene = match pack {
        Some(p) => p.try_load_scene(&save.world_edid, &target).unwrap().unwrap(),
        None => load_scene(vfs.unwrap(), esm, &save.world_edid, &target, 0).unwrap(),
    };
    assert!(!scene.triggers.iter().any(|t| t.form_id == OWNER));
    let mut live = ActorRuntime::from_scene_actors_with_esm(&scene.actors, esm, state);
    let mut ai = RadiantAiState::new(&scene, esm);
    let pos = Vec3::from_array(save.pos);
    dir.on_enter_cell(&scene, esm, state, &mut ai, &mut live, pos, save.hour);
    dir.refresh_world_snapshot(&scene, esm, state, &ai, &live, pos, true);
    assert!(!state.script_locals.keys().any(|&(id, _)| id == OWNER));
    assert!(!dir.controls_disabled());
    let door = scene.doors.iter().find(|d| d.form_id == 0x116a5b).unwrap();
    let out = dir.on_activate(
        door.form_id,
        door.activation_base(esm).unwrap(),
        PLAYER_REF_ID,
        &scene,
        esm,
        state,
        &mut ai,
        &mut live,
        pos,
        save.hour,
    );
    assert!(out.activation_consumed && out.player_teleport.is_none());
    let msg = dir.pop_pending_mesg().unwrap();
    assert_eq!(msg, 0x116a54);
    let ctx = state.build_condition_context(7, None, false, scene.cell_form_id);
    let buttons = esm.messages[&msg].visible_button_indices(esm, &ctx);
    assert!(buttons.contains(&1));
    dir.notify_mesg_button(1);
    let event = dir.step(STEP, save.hour, pos, &scene, esm, state, &mut ai, &mut live);
    assert_eq!(event.player_move_target, Some(0x116a55));
    let (target, dest, ..) = event.player_teleport.unwrap();
    assert_eq!(target, DoorCellTarget::Exterior { world_edid: WORLD.into(), gx: -1, gy: 1 });
    assert_eq!(dest.to_array(), esm.persistent_positions[&0x116a55]);
    dest
}

fn replay(
    esm: &EsmIndex,
    pack: Option<&PackedDataset>,
    vfs: Option<&Vfs>,
    save: &SaveData,
    meeting: bool,
) {
    let mut state = save.into_rpg_state(esm);
    let hour = save.hour;
    let mut dir = ScriptDirector::new();
    let var = |s: &RpgState, name: &str| get_quest_var(esm, s, QUEST, name).unwrap();
    let sc = &esm.scripts[&0x175d8d];
    let owner = |s: &RpgState, name: &str| {
        s.script_locals.get(&(OWNER, sc.find_var_index(name).unwrap())).copied().unwrap_or(0.)
    };
    let greeting =
        |s: &RpgState, id| s.script_locals.get(&(id, 0xff10)).copied() == Some(GREET as f32);
    assert!(!state.completed_objectives.contains(&(QUEST, 60)));
    assert_eq!(state.displayed_objectives.contains(&(QUEST, 60)), meeting);
    assert!(!greeting(&state, MOBILE) && !greeting(&state, MAINFRAME));
    let mut pos = if meeting {
        assert_eq!(state.item_count(CHIP), 1);
        assert_eq!(var(&state, "YesManL38"), 1.);
        assert_eq!(state.world_actors.get(MOBILE).unwrap().world_edid, WORLD);
        lift(esm, pack, vfs, save, &mut state, &mut dir)
    } else {
        assert_eq!(save.world_edid, WORLD);
        assert!(state.displayed_objectives.contains(&(QUEST, 50)));
        Vec3::from_array(save.pos)
    };
    let mut cache = NifCache::new();
    let (_, mut scene) = match pack {
        Some(p) => p
            .open_exterior_window_filtered(esm, WORLD, (-1, 1), 1, &mut cache, |id| {
                state.is_ref_enabled(esm, id)
            })
            .unwrap(),
        None => WorldStreamer::open(vfs.unwrap(), esm, WORLD, -1, 1, 1, &mut cache).unwrap(),
    };
    reconcile_scene_actors(
        &mut scene,
        esm,
        &state,
        &mut ActorTemplateCache::new(),
        vfs,
        |id, base| pack.and_then(|p| p.find_actor_instance_in_packed_cells(esm, id, base)),
    );
    let mut actors = ActorRuntime::from_scene_actors_with_esm(&scene.actors, esm, &state);
    let mut ai = RadiantAiState::new(&scene, esm);
    sync_reconciled_runtimes(&scene, &state, &mut actors, &mut ai);
    sync_actor_enable_states(&scene, esm, &state, &mut actors);
    let trigger = scene.triggers.iter().find(|t| t.form_id == OWNER).unwrap();
    assert_eq!(trigger.script_id, sc.form_id);
    assert!(esm.base_objects[&trigger.base_id].model.is_none());
    assert!(!trigger.contains_actor(pos));
    let entry = dir.on_enter_cell(&scene, esm, &mut state, &mut ai, &mut actors, pos, hour);
    assert!(entry.unknown_opcodes.is_empty());
    if !meeting {
        // Same loaded script, earlier earned visit. Its own quest guard denies setup.
        for _ in 0..28 {
            let tick = dir.step(0.25, hour, pos, &scene, esm, &mut state, &mut ai, &mut actors);
            assert!(tick.player_move_target.is_none());
            assert!(!dir.controls_disabled() && !greeting(&state, MOBILE));
        }
        assert_eq!(owner(&state, "iAction"), 0.);
        return;
    }
    let mobile = scene.actors.iter().position(|a| a.form_id == MOBILE).unwrap();
    assert_eq!(actors[mobile].pos.to_array(), esm.persistent_positions[&0x166304]);
    assert!(dir.player_controls.movement_disabled);
    assert_eq!(owner(&state, "iAction"), 2.);
    assert_eq!(owner(&state, "fTimer"), 0.);
    let mut moves = 0;
    let mut sounds = 0;
    let mut packages = Vec::new();
    let mut offers = Vec::new();
    let mut patrol = Vec::new();
    let mut at_terminal = false;
    for frame in 1..=850 {
        let events = ai.step(STEP, hour, pos, false, None, &scene, esm, &state, &mut actors);
        patrol.extend(
            events
                .patrol_arrivals
                .iter()
                .filter(|p| p.actor_ref_id == MOBILE)
                .map(|p| p.marker_ref_id),
        );
        for offer in events.dialogue_packages.iter().filter(|ev| ev.pack_id == GREET) {
            packages.push(offer.actor_form_id);
            assert!(greeting(&state, offer.actor_form_id));
            assert!(!greeting(
                &state,
                if offer.actor_form_id == MOBILE { MAINFRAME } else { MOBILE }
            ));
        }
        let rad = dir.apply_radiant_events(
            &events,
            &scene,
            esm,
            &mut state,
            &mut ai,
            &mut actors,
            pos,
            hour,
        );
        let mut out = dir.step(STEP, hour, pos, &scene, esm, &mut state, &mut ai, &mut actors);
        out.merge(rad);
        assert!(out.player_teleport.is_none());
        if let Some(dest) = out.player_moved_to {
            assert_eq!(out.player_move_target, Some(0x156bde));
            assert!((2.0..2.3).contains(&owner(&state, "fTimer")));
            moves += 1;
            pos = PlayerController::spawn_grounded(
                dest,
                out.marker_yaw_deg(&scene).unwrap_or(save.yaw_deg),
                0.,
                true,
                true,
                &scene.collider,
            )
            .foot_pos;
        }
        for _ in out.sounds.iter().filter(|s| s.sound_id == 0x179415) {
            assert!((9.0..9.3).contains(&owner(&state, "fTimer")));
            sounds += 1;
        }
        if ai.actor_snapshot(mobile).unwrap().active_pack_id == Some(0x16a220) {
            assert_eq!(var(&state, "bUploaded"), 1.);
            at_terminal = true;
        }
        if offers.is_empty() {
            assert_eq!(var(&state, "bUploaded"), 0.);
            assert!(!state.completed_objectives.contains(&(QUEST, 60)));
            if owner(&state, "fTimer") < 6. {
                assert!(!greeting(&state, MOBILE));
            }
        }
        if let Some((_, mut menu, begin)) =
            dir.take_force_greet_dialogue(&scene, esm, &mut state, &mut ai, &mut actors, pos, hour)
        {
            let speaker = menu.speaker_ref_id;
            assert!(begin.unknown_opcodes.is_empty());
            assert_eq!(menu.current_dial_id, 0xc8);
            assert!(!greeting(&state, speaker));
            let info = menu.current_info_id.unwrap();
            offers.push((speaker, info));
            println!(
                "packed={} frame={frame} actor={speaker:08X} INFO={info:08X} lock={} chip={}",
                pack.is_some(),
                dir.controls_disabled(),
                state.item_count(CHIP)
            );
            if speaker == MOBILE {
                assert_eq!(info, 0x1588da);
                assert!(owner(&state, "fTimer") >= 6.);
                assert!(
                    dir.controls_disabled() && state.completed_objectives.contains(&(QUEST, 60))
                );
                assert_eq!(state.item_count(CHIP), 1);
                assert_eq!(var(&state, "bUploaded"), 0.);
            } else {
                assert_eq!((speaker, info), (MAINFRAME, 0x158263));
                assert_eq!(state.item_count(CHIP), 0);
                assert!(
                    state.completed_objectives.contains(&(QUEST, 70)) && !dir.controls_disabled()
                );
                assert_eq!(owner(&state, "iAction"), 4.);
                assert_eq!(owner(&state, "bYesManMainframe"), 1.);
            }
            // 158263 only completes the upload objective. On this earned route
            // the unupgraded network selects 1588E8 through the sole Continue row.
            let complete =
                |s: &RpgState| s.quests.iter().any(|q| q.quest_id == QUEST && q.completed);
            assert!(!complete(&state));
            for follow in [true, false] {
                if follow && speaker == MOBILE {
                    continue;
                }
                while menu.advance_page() {}
                assert_eq!(menu.choices.len(), 1);
                assert_eq!(menu.choices[0].is_continue_followup, follow);
                assert_eq!(menu.choices[0].is_goodbye, !follow);
                let result = menu.choose_selected_with_scripts(esm, &mut state, hour);
                assert_eq!(result.closed, !follow);
                assert!(result.script_report.unknown_opcodes.is_empty());
                dir.ingest_external_report(
                    result.script_report,
                    &scene,
                    esm,
                    &mut state,
                    &mut ai,
                    &mut actors,
                    pos,
                    hour,
                );
                if follow {
                    assert_eq!(state.get_global(esm, 0x120f2f), 0.);
                    assert_eq!(menu.current_info_id, Some(0x1588e8));
                    assert_eq!(state.quest_stage(QUEST), 70);
                    assert_eq!(state.item_count(CHIP), 1);
                }
            }
            assert!(!complete(&state));
            assert_eq!(var(&state, "bUploaded"), 1.);
            if speaker == MOBILE {
                assert_eq!(var(&state, "bMoveToTerminal"), 1.);
                assert!(state.displayed_objectives.contains(&(QUEST, 70)));
                assert_eq!(state.quest_stage(QUEST), 70);
                assert_eq!(state.item_count(CHIP), 0);
            } else {
                assert_eq!(state.item_count(CHIP), 1);
                break;
            }
        }
    }
    assert_eq!((moves, sounds), (1, 1));
    assert!(at_terminal);
    assert_eq!(patrol, [0x16a21f, 0x17aaf1, 0x166304]);
    assert_eq!(packages, [MOBILE, MAINFRAME]);
    assert_eq!(offers, [(MOBILE, 0x1588da), (MAINFRAME, 0x158263)]);
    assert_eq!(state.quest_stage(QUEST), 75);
    assert!(state.displayed_objectives.contains(&(QUEST, 30)));
    assert_eq!(owner(&state, "iCount"), 1.);
    // The original scene timer moves the player to the demonstration.
    let mut travel = None;
    for _ in 0..110 {
        let out = dir.step(STEP, hour, pos, &scene, esm, &mut state, &mut ai, &mut actors);
        if out.player_teleport.is_some() {
            travel = Some(out);
            break;
        }
    }
    let teleport = travel.expect("basement MoveTo");
    assert_eq!(owner(&state, "iAction"), 5.);
    assert!(!dir.controls_disabled());
    let returned = demo(esm, pack, vfs, teleport, &mut dir, &mut state, hour);
    // Re-enter after the demonstration. The original OnLoad retires this owner.
    dir.on_enter_cell(&scene, esm, &mut state, &mut ai, &mut actors, returned, hour);
    assert!(!state.is_ref_enabled(esm, OWNER));
    assert!(!dir.controls_disabled() && !greeting(&state, MOBILE) && !greeting(&state, MAINFRAME));
}

// Match dispatch_scene_speech's timing with the actual recordings, keeping the
// test independent of an audio device and the desktop event loop.
fn voice_duration(
    esm: &EsmIndex,
    pack: Option<&PackedDataset>,
    vfs: Option<&Vfs>,
    line: &SceneSpeechStartEvent,
) -> f32 {
    let vt = line.voice_type.as_deref().unwrap();
    let (id, n) = (line.info_form_id, line.response_num);
    let bytes = if let Some(pack) = pack {
        pack.voices().unwrap().read_voice(vt, id, n).unwrap().unwrap().1
    } else {
        let vfs = vfs.unwrap();
        let path = vfs.find_voice_ogg_in_plugins(&esm.loaded_plugins, vt, id, n, None).unwrap();
        vfs.read(&path).unwrap()
    };
    let secs = openbryo_gfx::audio::decode_audio_bytes_auto(&bytes).unwrap().duration_secs();
    assert!(secs > 0.);
    secs + 0.15
}

fn demo(
    esm: &EsmIndex,
    pack: Option<&PackedDataset>,
    vfs: Option<&Vfs>,
    teleport: DirectorTickOutput,
    dir: &mut ScriptDirector,
    state: &mut RpgState,
    hour: f32,
) -> Vec3 {
    let (target, landing, ..) = teleport.player_teleport.as_ref().unwrap();
    assert_eq!(teleport.player_move_target, Some(0x122623));
    assert_eq!(target, &DoorCellTarget::Interior { edid: "Lucky38BasementFloorB2".into() });
    let mut basement = match pack {
        Some(p) => p.try_load_door_destination(target).unwrap().unwrap(),
        None => load_door_destination(vfs.unwrap(), esm, target, 0).unwrap(),
    };
    reconcile_scene_actors(
        &mut basement,
        esm,
        state,
        &mut ActorTemplateCache::new(),
        vfs,
        |id, base| pack.and_then(|p| p.find_actor_instance_in_packed_cells(esm, id, base)),
    );
    let mut bots = ActorRuntime::from_scene_actors_with_esm(&basement.actors, esm, state);
    let mut basement_ai = RadiantAiState::new(&basement, esm);
    sync_reconciled_runtimes(&basement, state, &mut bots, &mut basement_ai);
    sync_actor_enable_states(&basement, esm, state, &mut bots);
    let mut player = PlayerController::spawn_grounded(
        *landing,
        teleport.marker_yaw_deg(&basement).unwrap(),
        0.,
        true,
        true,
        &basement.collider,
    );
    let gate = basement.triggers.iter().find(|t| t.form_id == 0x122c2d).unwrap();
    assert_eq!(gate.script_id, 0x1285cc);
    assert!(basement.triggers.iter().any(|t| t.form_id == 0x174561 && t.script_id == 0x122808));
    assert!(!gate.contains_actor(player.foot_pos));
    dir.on_enter_cell(&basement, esm, state, &mut basement_ai, &mut bots, player.foot_pos, hour);
    let demo = |s: &RpgState, name: &str| {
        s.script_locals
            .get(&(0x174561, esm.scripts[&0x122808].find_var_index(name).unwrap()))
            .copied()
            .unwrap_or(0.)
    };
    let mut entered = false;
    let mut lines = Vec::new();
    let mut returned = None;
    let mut observed_stage_80 = false;
    let mut finished_at = None;
    let mut duration = 0.;
    for frame in 1..=6000 {
        if !entered {
            assert!(frame < 180, "trigger not reached by walking from the landing");
            assert_eq!(demo(state, "runtimer"), 0.);
            assert_eq!(state.get_global(esm, 0x120f2f), 0.);
            player.step(
                STEP,
                MoveInput { forward: 1., ..Default::default() },
                true,
                &basement.collider,
            );
            entered = gate.contains_actor(player.foot_pos);
            if entered {
                println!(
                    "Entered {0:08X} at frame {frame} from the actual lift marker",
                    gate.form_id
                );
            }
        }
        let pos = player.foot_pos;
        let ev = basement_ai.step(STEP, hour, pos, false, None, &basement, esm, state, &mut bots);
        let rad = dir.apply_radiant_events(
            &ev,
            &basement,
            esm,
            state,
            &mut basement_ai,
            &mut bots,
            pos,
            hour,
        );
        let mut out = dir.step(STEP, hour, pos, &basement, esm, state, &mut basement_ai, &mut bots);
        out.merge(rad);
        if entered {
            assert_eq!(demo(state, "runtimer"), 1.);
            assert_eq!(state.get_global(esm, 0x120f2f), 1.);
        }
        if !observed_stage_80 && state.quest_stage(QUEST) == 80 {
            observed_stage_80 = true;
            assert_eq!(demo(state, "Slide"), 5.);
            assert!(state.completed_objectives.contains(&(QUEST, 30)));
            assert!(state.displayed_objectives.contains(&(QUEST, 34)));
            println!("Stage 80 at frame {frame}");
        }
        for line in out.speech_starts.iter().filter(|line| line.topic_id == 0x160705) {
            assert_eq!(line.speaker_ref_id, 0x171b45);
            assert_eq!(line.target_ref_id, Some(line.speaker_ref_id));
            assert_eq!(line.response_num, 1);
            assert!(state.quest_stage(QUEST) < 100);
            let seconds = voice_duration(esm, pack, vfs, line);
            dir.sync_speech_audio(line.info_form_id, line.response_num, seconds);
            lines.push(line.info_form_id);
            duration += seconds;
            println!("@{frame} INFO {:08X} duration={seconds:.3}", line.info_form_id);
        }
        assert!(out.unknown_opcodes.is_empty(), "frame {frame} {:x?}", out.unknown_opcodes);
        if state.quest_stage(QUEST) == 100 && finished_at.is_none() {
            assert_eq!(lines.last(), Some(&0x160732));
            assert!(!dir.is_talking(0x171b45));
            finished_at = Some(frame);
            println!("Stage 100 at frame {frame}");
        }
        if let Some((dest, point, ..)) = &out.player_teleport {
            assert!(finished_at.is_some_and(|done| done < frame));
            assert_eq!(dest, &DoorCellTarget::Exterior { world_edid: WORLD.into(), gx: -1, gy: 1 });
            assert_eq!(out.player_move_target, Some(0x156bde));
            assert_eq!(point.to_array(), esm.persistent_positions[&0x156bde]);
            println!(
                "Returned from basement frame={frame} duration={duration:.3} stage={}",
                state.quest_stage(QUEST)
            );
            returned = Some(*point);
            break;
        }
    }
    assert!(entered && observed_stage_80);
    assert_eq!(lines, (0x160724..=0x160732).collect::<Vec<_>>());
    assert_eq!(state.quest_stage(QUEST), 100);
    assert!(state.quests.iter().any(|q| q.quest_id == QUEST && q.completed));
    assert!(state.completed_objectives.contains(&(QUEST, 34)));
    assert_eq!(demo(state, "bDemoFinished"), 1.);
    returned.expect("authored return after the demonstration")
}

#[test]
#[ignore = "requires voiced OPENBRYO_DATA, OPENBRYO_TOWER_SAVE and OPENBRYO_TOWER_PREVIOUS (earned objective 60 and 50 visits)"]
fn earned_lift_and_two_greetings_start_the_recorded_demonstration_and_return() {
    let root = PathBuf::from(env::var_os("OPENBRYO_DATA").unwrap());
    let pack = PackedDataset::try_open(&root).unwrap();
    let (esm, vfs) = if let Some(ref ds) = pack {
        (ds.load_esm_index().unwrap(), None)
    } else {
        let vfs = Vfs::open(&root).unwrap();
        (EsmIndex::open(vfs.find_plugin("FalloutNV.esm").unwrap()).unwrap(), Some(vfs))
    };
    for (key, meeting) in [("OPENBRYO_TOWER_PREVIOUS", false), ("OPENBRYO_TOWER_SAVE", true)] {
        let file = PathBuf::from(env::var_os(key).unwrap());
        let before = fs::read(&file).unwrap();
        let save = SaveData::from_json(std::str::from_utf8(&before).unwrap()).unwrap();
        replay(&esm, pack.as_ref(), vfs.as_ref(), &save, meeting);
        assert_eq!(fs::read(file).unwrap(), before);
    }
}
