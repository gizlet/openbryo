//! Isolated dialogue component fixture. Enter VMS29 at stage 10, use the
//! real menu choices in each speaker's home cell and let the selected PACK
//! move the King. Travel and controller input are outside this check.
//! OPENBRYO_KING_SAVE adds a read-only replay from a real QOBJ 10 arrival.
use openbryo_formats::{
    bsa::Vfs,
    esm::{EsmIndex, PackageDialogue},
    math::Vec3,
};
use openbryo_pack::runtime::PackedDataset;
use openbryo_world::{
    director::ScriptDirector,
    radiant::RadiantAiState,
    rpg::{ActorRuntime, DialogueSession, RpgState},
    save::SaveData,
    scene::{load_scene, CellTarget, Scene},
    script::{run_quest_stage, SayKind, SayRequest, ScriptExecReport},
};
use std::{collections::HashMap, env, path::Path};

const KING: u32 = 0x10d8e0;
const QUEST: u32 = 0x11f95b;
const OFFER: u32 = 0x156420;

fn menu(esm: &EsmIndex, rpg: &mut RpgState, speaker: u32, cell: u32, hour: f32) -> DialogueSession {
    let actor = &esm.npcs[&esm.persistent_actors[&speaker].base_id];
    DialogueSession::start_interactive(
        esm,
        rpg,
        speaker,
        actor.form_id,
        &actor.full_name,
        actor.race_id,
        false,
        Some(cell),
        hour,
    )
    .0
}

// Only take a choice actually offered, including automatic TCFU continuations.
fn choose(
    esm: &EsmIndex,
    rpg: &mut RpgState,
    mut session: DialogueSession,
    topics: &[u32],
    hour: f32,
) -> ScriptExecReport {
    let mut topics = topics.iter().copied();
    for _ in 0..12 {
        while session.advance_page() {}
        let next = if session.choices.iter().any(|c| c.is_continue_followup) { None } else { topics.next() };
        session.selected = session
            .choices
            .iter()
            .position(|choice| match next {
                Some(topic) => choice.dial_id == topic,
                None => choice.is_continue_followup || choice.is_goodbye,
            })
            .unwrap_or_else(|| {
                panic!(
                    "missing dialogue choice {next:x?} on {:x?}, offered {:x?}",
                    session.current_info_id,
                    session.choices.iter().map(|c| (c.dial_id, c.info_form_id)).collect::<Vec<_>>()
                )
            });
        let result = session.choose_selected_with_scripts(esm, rpg, hour);
        if result.closed {
            assert!(topics.next().is_none());
            return result.script_report;
        }
    }
    panic!("dialogue failed to close");
}

fn offer(data: &Path) -> HashMap<u32, PackageDialogue> {
    let target = CellTarget::Name("FreesideKingsHouse".into());
    let pack = PackedDataset::try_open(data).unwrap();
    println!("Checking {} PKDD", if pack.is_some() { "packed" } else { "raw" });
    let (esm, scene) = if let Some(p) = pack {
        (p.load_esm_index().unwrap(), p.try_load_scene("WastelandNV", &target).unwrap().unwrap())
    } else {
        let vfs = Vfs::open(data).unwrap();
        let esm = EsmIndex::open(vfs.find_plugin("FalloutNV.esm").unwrap()).unwrap();
        let scene = load_scene(&vfs, &esm, "WastelandNV", &target, 1).unwrap();
        (esm, scene)
    };
    // The stage door is under a balcony. A step sideways off a triangle at
    // the entrance must not route the visitor onto the floor 320 units above.
    let graph = openbryo_world::navmesh::NavMeshGraph::from_records(&scene.navmeshes);
    for (x, y, z) in [(-19.7, -2713.7, 448.), (13.52, -2726., 448.), (13.52, -2726., 768.)] {
        let pos = Vec3::new(x, y, z);
        let (_, projected) = graph.find_nearest_triangle(pos).unwrap();
        assert!((projected.z - z).abs() <= 1., "wrong floor at {pos:?}: {projected:?}");
    }
    assert_eq!(
        esm.package_dialogues[&OFFER],
        PackageDialogue { fov: 100.0, topic: Some(0x1563ed), flags: 0, say_to: false }
    );
    let mut fixture = RpgState::default();
    run_quest_stage(&esm, &mut fixture, QUEST, 10);
    check_offer(&esm, &scene, fixture, 12.0, None);
    if let Some(path) = env::var_os("OPENBRYO_KING_SAVE") {
        let save = SaveData::from_json(&std::fs::read_to_string(path).unwrap()).unwrap();
        assert!(save.cell_spec.eq_ignore_ascii_case(&scene.name));
        let earned = save.into_rpg_state(&esm);
        assert_eq!(earned.quest_stage(QUEST), 10);
        assert!(earned.displayed_objectives.contains(&(QUEST, 10)));
        assert!(!earned.completed_objectives.contains(&(QUEST, 10)));
        assert!([41, 51, 70].iter().all(|&n| !earned.displayed_objectives.contains(&(QUEST, n))));
        check_offer(&esm, &scene, earned, save.hour, Some(Vec3::from_array(save.pos)));
    }
    esm.package_dialogues
}

fn check_offer(esm: &EsmIndex, scene: &Scene, mut rpg: RpgState, hour: f32, arrival: Option<Vec3>) {
    let hsu = menu(esm, &mut rpg.clone(), 0x0eea78, 0x0f4025, hour);
    assert!(!hsu.choices.iter().any(|c| c.dial_id == 0x1563f1));
    for (speaker, cell, topics, expected) in [
        (KING, 0x10e03b, &[0x13b14b, 0x11360a][..], 41),
        (0x116840, 0x113c66, &[0x12057f, 0x120561, 0x12055d, 0x12055a], 51),
        (0x0eea78, 0x0f4025, &[0x1563f1, 0x1563f0], 70),
    ] {
        assert!(!rpg.displayed_objectives.contains(&(QUEST, 70)));
        let session = menu(esm, &mut rpg, speaker, cell, hour);
        choose(esm, &mut rpg, session, topics, hour);
        assert!(rpg.displayed_objectives.contains(&(QUEST, expected)));
    }
    let i = scene.actors.iter().position(|a| a.form_id == KING).unwrap();
    let marker = scene.markers.iter().find(|m| m.form_id == 0x1558cf).unwrap().pos;
    let mut actors = ActorRuntime::from_scene_actors_with_esm(&scene.actors, esm, &rpg);
    let mut ai = RadiantAiState::new(scene, esm);
    let mut dir = ScriptDirector::new();
    let far = arrival.unwrap_or_else(|| marker.sub(Vec3::Y.scale(1100.0)));
    let near = marker.sub(Vec3::Y.scale(590.0));
    dir.on_enter_cell(scene, esm, &mut rpg, &mut ai, &mut actors, far, hour);
    let mut opened = None;
    for frame in 0..240 {
        let player = if frame < 140 { far } else { near };
        let ev = ai.step(0.05, hour, player, true, None, scene, esm, &rpg, &mut actors);
        dir.apply_radiant_events(&ev, scene, esm, &mut rpg, &mut ai, &mut actors, player, hour);
        dir.step(0.05, hour, player, scene, esm, &mut rpg, &mut ai, &mut actors);
        assert_eq!(ai.actor_snapshot(i).unwrap().active_pack_id, Some(OFFER));
        if let Some((idx, session, _)) =
            dir.take_force_greet_dialogue(scene, esm, &mut rpg, &mut ai, &mut actors, player, hour)
        {
            if idx != i {
                continue;
            }
            assert!(frame >= 140 && actors[i].pos.sub(marker).length() <= 36.0);
            assert!(opened.replace(session).is_none(), "duplicate package dialogue");
        }
    }
    let mut session = opened.expect("marker did not open the offer");
    assert_eq!(session.speaker_ref_id, KING);
    assert_eq!(session.current_voice_line(), Some((QUEST, 0x1563ed, 0x1563fa, 1)));
    assert!(session.advance_page());
    assert_eq!(session.current_voice_line(), Some((QUEST, 0x1563ed, 0x1563fa, 2)));
    assert!(!session.has_more_pages());
    assert_eq!(session.choices.iter().map(|c| c.dial_id).collect::<Vec<_>>(), [0x1563ec, 0x1563eb, 0x1563ea]);
    let end = choose(esm, &mut rpg, session, &[0x1563eb], hour);
    assert_eq!(
        end.say_requests,
        [SayRequest {
            kind: SayKind::SayTo,
            speaker_ref_id: 0x10e0ce,
            target_ref_id: Some(KING),
            topic_id: 0x1563e9,
        }]
    );
    let start = if arrival.is_some() { "earned QOBJ 10 save" } else { "stage 10 fixture" };
    println!("{start} VMS29 package {OFFER:x} reached 1558cf, opened 1563fa with two pages and three choices, and requested 1563e9");
}

#[test]
#[ignore = "requires OPENBRYO_DATA pointing to raw Data or a standalone pack with PKDD"]
fn king_offer_uses_the_authored_topic_and_listener() {
    let data = env::var_os("OPENBRYO_DATA").expect("set OPENBRYO_DATA");
    let dialogue = offer(Path::new(&data));
    if let Some(source) = env::var_os("OPENBRYO_SOURCE_DATA") {
        assert!(dialogue == offer(Path::new(&source)), "source and packed PKDD differ");
    }
}

/// Run 65 reaches these saves after the first door script added the package and
/// its Say Once introduction played. An older save can still have a pending
/// override. Its next valid conversation must consume that invocation, even if
/// the player immediately closes the menu and the exterior window is rebuilt.
#[test]
#[ignore = "requires OPENBRYO_REGIS_SAVE and sibling .bak plus OPENBRYO_DATA and OPENBRYO_SOURCE_DATA"]
fn scripted_greeting_finishes_across_streaming_and_save_restore() {
    let file = std::path::PathBuf::from(env::var_os("OPENBRYO_REGIS_SAVE").unwrap());
    let backup = file.with_extension("json.bak");
    let snapshots = [backup, file].map(|p| {
        let original = std::fs::read_to_string(&p).unwrap();
        let save = SaveData::from_json(&original).unwrap();
        (p, original, save)
    });
    for source in ["OPENBRYO_SOURCE_DATA", "OPENBRYO_DATA"] {
        let root = std::path::PathBuf::from(env::var_os(source).unwrap());
        let pack = PackedDataset::try_open(&root).unwrap();
        let vfs = if pack.is_none() { Some(Vfs::open(&root).unwrap()) } else { None };
        let esm = if let Some(p) = &pack { p.load_esm_index().unwrap() } else {
            EsmIndex::open(vfs.as_ref().unwrap().find_plugin("FalloutNV.esm").unwrap()).unwrap()
        };
        for (path, original, save) in &snapshots {
            replay_regis(&esm, vfs.as_ref(), pack.as_ref(), save);
            assert_eq!(&std::fs::read_to_string(path).unwrap(), original);
        }
    }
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
        let result = dir.on_activate(door.form_id, door.activation_base(esm).unwrap(), PLAYER_REF_ID,
            &home, esm, &mut rpg, &mut ai, &mut live, Vec3::from_array(save.pos), hour);
        assert!(!result.activation_consumed && result.unknown_opcodes.is_empty());
        door.dest_pos
    } else { Vec3::from_array(save.pos) };
    let mut cache = NifCache::new();
    let (mut streamer, mut scene) = match pack {
        Some(p) => p.open_exterior_window_filtered(esm, WORLD, (-18, 17), 1, &mut cache,
            |id| rpg.is_ref_enabled(esm, id)).unwrap(),
        None => WorldStreamer::open(vfs.unwrap(), esm, WORLD, -18, 17, 1, &mut cache).unwrap(),
    };
    let reconcile = |scene: &mut Scene, rpg: &RpgState, templates: &mut ActorTemplateCache| {
        reconcile_scene_actors(scene, esm, rpg, templates, vfs,
            |id, base| pack.and_then(|p| p.find_actor_instance_in_packed_cells(esm, id, base)));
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
                Some(p) => streamer.update_for_player_with_loader(point, &mut cache, 0,
                    |x, y| p.load_exterior_chunk_filtered(WORLD, x, y, |id| rpg.is_ref_enabled(esm, id))),
                None => streamer.update_for_player(point, vfs.unwrap(), esm, &mut cache),
            }.unwrap();
            let mut next = next.unwrap();
            rpg.world_actors.capture_exterior_walkers(&scene, &live, esm);
            templates.absorb_scene(&scene);
            reconcile(&mut next, &rpg, &mut templates);
            live = WorldStreamer::preserve_actor_runtimes(&live, &next, &rpg);
            sync_actor_enable_states(&next, esm, &rpg, &mut live);
            scene = next;
            ai = RadiantAiState::new(&scene, esm);
            if crossing == 2 {
                let save = SaveData::from_runtime("-18,17", WORLD, point.to_array(), 0.0, 0.0, true, hour, &rpg);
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
            if let Some((_, session, _)) = dir.take_force_greet_dialogue(
                &scene, esm, &mut rpg, &mut ai, &mut live, point, hour,
            ) {
                if session.speaker_ref_id != ID { continue; }
                opened += 1;
                assert_eq!(opened, 1, "scripted greeting restarted at crossing {crossing}");
                assert_eq!(session.current_info_id, Some(0x144665));
                assert_eq!(session.choices.iter().map(|c| c.dial_id).collect::<Vec<_>>(), [0x144634, 0x144633]);
                if !from_inside { choose(esm, &mut rpg, session, &[0x144634, 0x14463a], hour); }
            }
        }
        assert_eq!(opened, 1, "original pending greeting must be available");
    }
    assert!(!rpg.script_locals.contains_key(&(ID, 0xff10)));
    assert_ne!(rpg.world_actors.get(ID).and_then(|p| p.active_pack_id), Some(PACK));
    println!("Regis packed={} before_journal={from_inside} accepted once, four crossings and a save restore", pack.is_some());
}
