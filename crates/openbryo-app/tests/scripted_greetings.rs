//! Read-only replays of script-granted dialogue on earned saves. Both the
//! original raw data and a standalone pack with PKDD must exercise the same
//! behavior. Streaming and menu callbacks are tested independently of travel.
use openbryo_formats::{bsa::Vfs, esm::EsmIndex, math::Vec3};
use openbryo_pack::runtime::PackedDataset;
use openbryo_world::{
    director::ScriptDirector,
    radiant::RadiantAiState,
    rpg::{ActorRuntime, DialogueSession, RpgState},
    save::SaveData,
    scene::{load_scene, CellTarget, Scene},
    script::ScriptExecReport,
};
use std::{env, path::PathBuf};

fn datasets(mut check: impl FnMut(&EsmIndex, Option<&Vfs>, Option<&PackedDataset>)) {
    let source = PathBuf::from(env::var_os("OPENBRYO_SOURCE_DATA").unwrap());
    let vfs = Vfs::open(&source).unwrap();
    check(
        &EsmIndex::open(vfs.find_plugin("FalloutNV.esm").unwrap()).unwrap(),
        Some(&vfs),
        None,
    );
    let root = PathBuf::from(env::var_os("OPENBRYO_DATA").unwrap());
    let pack = PackedDataset::try_open(&root).unwrap().expect("standalone pack");
    check(&pack.load_esm_index().unwrap(), None, Some(&pack));
}

fn choose(
    esm: &EsmIndex,
    rpg: &mut RpgState,
    mut menu: DialogueSession,
    topics: &[u32],
    hour: f32,
) -> ScriptExecReport {
    let mut report = ScriptExecReport::default();
    for topic in topics.iter().copied().map(Some).chain([None]) {
        while menu.advance_page() {}
        menu.selected = menu
            .choices
            .iter()
            .position(|row| match topic {
                Some(id) => row.dial_id == id,
                None => row.is_goodbye,
            })
            .expect("expected an offered reply");
        let result = menu.choose_selected_with_scripts(esm, rpg, hour);
        report.merge(result.script_report);
        assert_eq!(result.closed, topic.is_none());
    }
    assert!(report.unknown_opcodes.is_empty());
    report
}

/// Run 65 reaches these saves after the first door script added the package and
/// its Say Once introduction played. An older save can still have a pending
/// override. Its next valid conversation must consume that invocation, even if
/// the player immediately closes the menu and the exterior window is rebuilt.
#[test]
#[ignore = "requires OPENBRYO_REGIS_SAVE and sibling .bak plus OPENBRYO_DATA and OPENBRYO_SOURCE_DATA"]
fn scripted_greeting_finishes_across_streaming_and_save_restore() {
    let file = PathBuf::from(env::var_os("OPENBRYO_REGIS_SAVE").unwrap());
    let backup = file.with_extension("json.bak");
    let snapshots = [backup, file].map(|p| {
        let original = std::fs::read_to_string(&p).unwrap();
        let save = SaveData::from_json(&original).unwrap();
        (p, original, save)
    });
    assert!(snapshots[0].2.cell_spec.eq_ignore_ascii_case("4BRRCPapasCabin"));
    assert!(!snapshots[1].2.cell_spec.eq_ignore_ascii_case("4BRRCPapasCabin"));
    datasets(|esm, vfs, pack| {
        for (path, original, save) in &snapshots {
            replay_regis(esm, vfs, pack, save);
            assert_eq!(&std::fs::read_to_string(path).unwrap(), original);
        }
    });
}

fn replay_regis(esm: &EsmIndex, vfs: Option<&Vfs>, pack: Option<&PackedDataset>, save: &SaveData) {
    use openbryo_world::{
        portal::{reconcile_scene_actors, sync_reconciled_runtimes, ActorTemplateCache},
        rpg::sync_actor_enable_states,
        scene::NifCache,
        script::{get_quest_var, PLAYER_REF_ID},
        streaming::WorldStreamer,
    };
    const ID: u32 = 0x140e73;
    const PACK: u32 = 0x144673;
    const WORLD: &str = "WastelandNV";
    let mut rpg = save.into_rpg_state(esm);
    let hour = save.hour;
    assert_eq!(get_quest_var(esm, &rpg, 0x140c3a, "RegisCaesarTalk"), Some(2.0));
    assert!(rpg.said_infos.contains(&0x144663));
    assert_eq!(rpg.world_actors.get(ID).unwrap().active_pack_id, Some(PACK));
    assert_eq!(rpg.script_locals[&(ID, 0xff10)], PACK as f32);
    assert_eq!(esm.package_dialogues[&PACK].topic, Some(0x142a94));
    let mut dir = ScriptDirector::new();
    let mut templates = ActorTemplateCache::new();
    let cabin = CellTarget::Name("4BRRCPapasCabin".into());
    let home = match pack {
        Some(p) => p.try_load_scene(WORLD, &cabin).unwrap().unwrap(),
        None => load_scene(vfs.unwrap(), esm, WORLD, &cabin, 0).unwrap(),
    };
    templates.absorb_scene(&home);
    let from_inside = save.cell_spec.eq_ignore_ascii_case("4BRRCPapasCabin");
    let landing = if from_inside {
        let door = home.doors.iter().find(|d| d.form_id == 0x13e603).unwrap();
        let mut live = ActorRuntime::from_scene_actors_with_esm(&home.actors, esm, &rpg);
        let mut ai = RadiantAiState::new(&home, esm);
        let result = dir.on_activate(
            door.form_id,
            door.activation_base(esm).unwrap(),
            PLAYER_REF_ID,
            &home,
            esm,
            &mut rpg,
            &mut ai,
            &mut live,
            Vec3::from_array(save.pos),
            hour,
        );
        assert!(!result.activation_consumed && result.unknown_opcodes.is_empty());
        door.dest_pos
    } else {
        Vec3::from_array(save.pos)
    };
    let mut cache = NifCache::new();
    let (mut streamer, mut scene) = match pack {
        Some(p) => p
            .open_exterior_window_filtered(esm, WORLD, (-18, 17), 1, &mut cache, |id| {
                rpg.is_ref_enabled(esm, id)
            })
            .unwrap(),
        None => WorldStreamer::open(vfs.unwrap(), esm, WORLD, -18, 17, 1, &mut cache).unwrap(),
    };
    let reconcile = |scene: &mut Scene, rpg: &RpgState, templates: &mut ActorTemplateCache| {
        reconcile_scene_actors(scene, esm, rpg, templates, vfs, |id, base| {
            pack.and_then(|p| p.find_actor_instance_in_packed_cells(esm, id, base))
        });
        assert!(scene.actors.iter().any(|a| a.form_id == ID));
    };
    reconcile(&mut scene, &rpg, &mut templates);
    let mut live = ActorRuntime::from_scene_actors_with_esm(&scene.actors, esm, &rpg);
    let mut ai = RadiantAiState::new(&scene, esm);
    sync_reconciled_runtimes(&scene, &rpg, &mut live, &mut ai);
    dir.on_enter_cell(&scene, esm, &mut rpg, &mut ai, &mut live, landing, hour);
    let mut opened = 0;
    let west = Vec3::new(-73729.8, 71739.2, 6144.0);
    let east = Vec3::new(-73727.9, 71739.2, 6144.0);
    for (crossing, point) in [landing, west, east, west, east].into_iter().enumerate() {
        if crossing > 0 {
            let (_, next) = match pack {
                Some(p) => streamer.update_for_player_with_loader(point, &mut cache, 0, |x, y| {
                    p.load_exterior_chunk_filtered(WORLD, x, y, |id| rpg.is_ref_enabled(esm, id))
                }),
                None => streamer.update_for_player(point, vfs.unwrap(), esm, &mut cache),
            }
            .unwrap();
            let mut next = next.unwrap();
            rpg.world_actors.capture_exterior_walkers(&scene, &live, esm);
            templates.absorb_scene(&scene);
            reconcile(&mut next, &rpg, &mut templates);
            live = WorldStreamer::preserve_actor_runtimes(&live, &next, &rpg);
            sync_actor_enable_states(&next, esm, &rpg, &mut live);
            scene = next;
            ai = RadiantAiState::new(&scene, esm);
            if crossing == 2 {
                let save =
                    SaveData::from_runtime("-18,17", WORLD, point.to_array(), 0.0, 0.0, true, hour, &rpg);
                rpg = SaveData::from_json(&save.to_json()).unwrap().into_rpg_state(esm);
                dir = ScriptDirector::new();
                sync_reconciled_runtimes(&scene, &rpg, &mut live, &mut ai);
                dir.on_enter_cell(&scene, esm, &mut rpg, &mut ai, &mut live, point, hour);
            }
        }
        for _ in 0..25 {
            let events = ai.step(0.05, hour, point, true, None, &scene, esm, &rpg, &mut live);
            dir.apply_radiant_events(&events, &scene, esm, &mut rpg, &mut ai, &mut live, point, hour);
            dir.step(0.05, hour, point, &scene, esm, &mut rpg, &mut ai, &mut live);
            if let Some((_, mut session, _)) =
                dir.take_force_greet_dialogue(&scene, esm, &mut rpg, &mut ai, &mut live, point, hour)
            {
                if session.speaker_ref_id != ID {
                    continue;
                }
                opened += 1;
                assert_eq!(opened, 1, "scripted greeting restarted at crossing {crossing}");
                assert_eq!(session.current_info_id, Some(0x144665));
                assert!(rpg.talked_to_npcs.contains(&ID));
                assert_eq!(
                    session.choices.iter().map(|c| c.dial_id).collect::<Vec<_>>(),
                    [0x144634, 0x144633]
                );
                let closed = if from_inside {
                    session.flush_end_scripts(esm, &mut rpg, hour)
                } else {
                    choose(esm, &mut rpg, session, &[0x144634, 0x14463a], hour)
                };
                dir.ingest_external_report(closed, &scene, esm, &mut rpg, &mut ai, &mut live, point, hour);
            }
        }
        assert_eq!(opened, 1, "original pending greeting must be available");
    }
    assert!(!rpg.script_locals.contains_key(&(ID, 0xff10)));
    assert_ne!(
        rpg.world_actors.get(ID).and_then(|p| p.active_pack_id),
        Some(PACK)
    );
    println!(
        "Regis packed={} before_journal={from_inside} accepted once, four crossings and a save restore",
        pack.is_some()
    );
}

/// The old casino save has a leftover script package but no active elevator
/// request. After accepting that greeting, a new OnActivate must be able to
/// grant the same PACK and run Victor's actual MenuMode and GameMode blocks.
#[test]
#[ignore = "requires OPENBRYO_VICTOR_SAVE plus OPENBRYO_DATA and OPENBRYO_SOURCE_DATA"]
fn victor_accepts_a_fresh_elevator_request_after_a_prior_scripted_greeting() {
    use openbryo_world::{portal::sync_reconciled_runtimes, script::PLAYER_REF_ID};
    const ID: u32 = 0x15725f;
    const PACK: u32 = 0x17b670;
    const MENU: u32 = 0x157263;
    let file = env::var_os("OPENBRYO_VICTOR_SAVE").unwrap();
    let original = std::fs::read_to_string(&file).unwrap();
    let save = SaveData::from_json(&original).unwrap();
    let target = CellTarget::Name(save.cell_spec.clone());
    datasets(|esm, vfs, pack| {
        let scene = match pack {
            Some(p) => p.try_load_scene("WastelandNV", &target).unwrap().unwrap(),
            None => load_scene(vfs.unwrap(), esm, "WastelandNV", &target, 0).unwrap(),
        };
        let mut rpg = save.into_rpg_state(esm);
        let hour = save.hour;
        let i = scene.actors.iter().position(|a| a.form_id == ID).unwrap();
        let mut live = ActorRuntime::from_scene_actors_with_esm(&scene.actors, esm, &rpg);
        let mut ai = RadiantAiState::new(&scene, &esm);
        let mut dir = ScriptDirector::new();
        sync_reconciled_runtimes(&scene, &rpg, &mut live, &mut ai);
        dir.on_enter_cell(
            &scene,
            esm,
            &mut rpg,
            &mut ai,
            &mut live,
            Vec3::from_array(save.pos),
            hour,
        );
        let point = Vec3::new(1143.754, -2634.8054, 7616.071);
        for fresh in [false, true] {
            assert_eq!(rpg.script_locals[&(ID, 2)], 0.0);
            if fresh {
                assert!(!rpg.script_locals.contains_key(&(ID, 0xff10)));
                let out = dir.on_activate(
                    ID,
                    scene.actors[i].base_id,
                    PLAYER_REF_ID,
                    &scene,
                    esm,
                    &mut rpg,
                    &mut ai,
                    &mut live,
                    point,
                    hour,
                );
                assert!(out.unknown_opcodes.is_empty() && out.activation_consumed);
                assert_eq!(rpg.script_locals[&(ID, 2)], 1.0);
            }
            assert_eq!(rpg.script_locals[&(ID, 0xff10)], PACK as f32);
            let mut menu = None;
            for _ in 0..150 {
                let ev = ai.step(0.05, hour, point, true, None, &scene, esm, &rpg, &mut live);
                dir.apply_radiant_events(&ev, &scene, esm, &mut rpg, &mut ai, &mut live, point, hour);
                dir.step(0.05, hour, point, &scene, esm, &mut rpg, &mut ai, &mut live);
                if let Some((idx, session, _)) =
                    dir.take_force_greet_dialogue(&scene, esm, &mut rpg, &mut ai, &mut live, point, hour)
                {
                    if idx == i {
                        menu = Some(session);
                        break;
                    }
                }
            }
            let menu = menu.expect("Victor's GREETING package did not open");
            assert_eq!(menu.current_dial_id, 0xc8);
            assert!(rpg.talked_to_npcs.contains(&ID));
            assert!(!rpg.script_locals.contains_key(&(ID, 0xff10)));
            let closed = choose(esm, &mut rpg, menu, &[], hour);
            dir.ingest_external_report(closed, &scene, esm, &mut rpg, &mut ai, &mut live, point, hour);
            dir.dispatch_menu_mode(1009, 0.05, &scene, esm, &mut rpg, &mut ai, &mut live, point, hour);
            assert_eq!(rpg.script_locals[&(ID, 2)], if fresh { 2.0 } else { 0.0 });
        }
        for _ in 0..8 {
            dir.step(0.05, hour, point, &scene, esm, &mut rpg, &mut ai, &mut live);
        }
        assert!(dir.pending_mesg_queue.contains(&(MENU, Some(ID))));
        assert_eq!(rpg.script_locals[&(ID, 2)], 0.0);
        println!("Victor packed={} accepted two requests, fresh OnActivate ran MenuMode 1009 and opened MESG {MENU:x}", pack.is_some());
    });
    assert_eq!(std::fs::read_to_string(file).unwrap(), original);
}
