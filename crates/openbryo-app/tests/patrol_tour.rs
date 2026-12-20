//! Isolated component evidence for dialogue, Radiant AI and script callbacks.
//! This starts from a read-only museum arrival save and does not certify a controller route.
//! Set OPENBRYO_MUSEUM_SAVE and OPENBRYO_DATA (raw Data or standalone pack).
//! With a pack, also set OPENBRYO_SOURCE_DATA to run both and compare the patrol indexes.

use openbryo_formats::{
    bsa::Vfs,
    esm::{EsmIndex, PatrolData},
    math::Vec3,
};
use openbryo_gfx::audio::decode_audio_bytes_auto;
use openbryo_pack::runtime::PackedDataset;
use openbryo_world::{
    director::ScriptDirector,
    radiant::RadiantAiState,
    rpg::{ActorRuntime, DialogueSession, RpgState},
    save::SaveData,
    scene::{load_scene, CellTarget},
    script::PLAYER_REF_ID,
};
use std::{
    env, fs,
    path::{Path, PathBuf},
};

const PETE: u32 = 0x0ff26c;
const PATROL: u32 = 0x107db9;
const BOOMERS: u32 = 0x0ffae8;
const STOPS: [u32; 4] = [0x107daf, 0x107db0, 0x107db3, 0x107db6];
// (arrival number, DIAL, INFO). The optional mural 04 marker has no incoming link on this tour.
const LINES: [(usize, u32, u32); 9] = [
    (1, 0x107470, 0x107473),
    (2, 0x10746f, 0x107479),
    (2, 0x10746e, 0x107475),
    (3, 0x10746c, 0x107478),
    (3, 0x10746b, 0x107474),
    (3, 0x10746a, 0x10747a),
    (4, 0x107469, 0x107477),
    (4, 0x107468, 0x107472),
    (4, 0x107467, 0x107476),
];

fn story(rpg: &RpgState) -> [f32; 3] {
    // VFreeformNellis.iPeteLecture, iOralTradition and iHeardStory.
    [34, 20, 60].map(|slot| rpg.script_locals.get(&(0x0fed44, slot)).copied().unwrap_or_default())
}

fn tour(data: &Path, save: &SaveData) -> (bool, PatrolData) {
    let pack = PackedDataset::try_open(data).unwrap();
    let target = CellTarget::parse(&save.cell_spec);
    let (esm, scene, vfs) = if let Some(p) = &pack {
        (p.load_esm_index().unwrap(), p.try_load_scene(&save.world_edid, &target).unwrap().unwrap(), Vfs::empty())
    } else {
        let vfs = Vfs::open(data).unwrap();
        let esm = EsmIndex::open(vfs.find_plugin("FalloutNV.esm").unwrap()).unwrap();
        let scene = load_scene(&vfs, &esm, &save.world_edid, &target, 1).unwrap();
        (esm, scene, vfs)
    };
    assert_eq!(scene.cell_form_id, Some(0x106499));
    assert_eq!(esm.patrol.repeatable.get(&PATROL), Some(&false), "missing patrol data");
    let mut rpg = save.into_rpg_state(&esm);
    let (pos, hour) = (Vec3::from_array(save.pos), save.hour);
    let mut actors = ActorRuntime::from_scene_actors_with_esm(&scene.actors, &esm, &rpg);
    let mut ai = RadiantAiState::new(&scene, &esm);
    let mut dir = ScriptDirector::new();
    dir.on_enter_cell(&scene, &esm, &mut rpg, &mut ai, &mut actors, pos, hour);
    let i = scene.actors.iter().position(|a| a.form_id == PETE).expect("Pete in museum");
    let actor = &scene.actors[i];
    assert_eq!(actor.base_id, 0x0fed41);
    assert_eq!(story(&rpg), [0.0; 3]);
    let fame = rpg.reputations[&BOOMERS];
    let (mut menu, greeting) = DialogueSession::start_interactive(
        &esm,
        &mut rpg,
        PETE,
        actor.base_id,
        &actor.name,
        actor.race_id,
        actor.is_creature,
        scene.cell_form_id,
        hour,
    );
    dir.ingest_external_report(greeting, &scene, &esm, &mut rpg, &mut ai, &mut actors, pos, hour);
    for info in [Some(0x10785d), Some(0x10784c), None] {
        while menu.has_more_pages() {
            menu.choose_selected_with_scripts(&esm, &mut rpg, hour);
        }
        menu.selected = menu
            .choices
            .iter()
            .position(|c| c.info_form_id == info && c.is_goodbye == info.is_none())
            .unwrap_or_else(|| panic!("missing museum choice {info:x?}"));
        let result = menu.choose_selected_with_scripts(&esm, &mut rpg, hour);
        assert_eq!(result.closed, info.is_none());
        dir.ingest_external_report(result.script_report, &scene, &esm, &mut rpg, &mut ai, &mut actors, pos, hour);
    }
    assert_eq!(story(&rpg), [1.0, 1.0, 0.0]);
    let mut reached = Vec::new();
    let mut lines = Vec::new();
    let mut speaking_until = 0.0;
    let mut completed = None;
    let mut resumed = false;
    const DT: f32 = 1.0 / 30.0;
    for frame in 0..3600 {
        let now = frame as f32 * DT;
        let before = actors[i].pos;
        let held = rpg.script_locals.get(&(PETE, 0xff16)) == Some(&1.0);
        let events = ai.step(DT, hour, pos, true, None, &scene, &esm, &rpg, &mut actors);
        if held {
            assert_eq!(actors[i].pos, before, "moved while restrained");
        }
        let package = ai.actor_snapshot(i).unwrap().active_pack_id;
        if completed.is_none() {
            assert_eq!(package, Some(PATROL));
        }
        for stop in events.patrol_arrivals.iter().filter(|a| a.actor_ref_id == PETE) {
            assert_eq!(stop.actor_base_id, actor.base_id);
            assert!(now + 0.001 >= speaking_until, "left a mural before the voice finished");
            reached.push(stop.marker_ref_id);
        }
        let mut out = dir.apply_radiant_events(&events, &scene, &esm, &mut rpg, &mut ai, &mut actors, pos, hour);
        out.merge(dir.step(DT, hour, pos, &scene, &esm, &mut rpg, &mut ai, &mut actors));
        for line in out.speech_starts.iter().filter(|line| line.speaker_ref_id == PETE) {
            assert_eq!(line.target_ref_id, Some(PLAYER_REF_ID));
            assert_eq!(line.response_num, 1);
            assert_eq!(rpg.script_locals[&(PETE, 0xff16)], 1.0);
            assert!(now + 0.001 >= speaking_until, "overlapping lines");
            let voice = line.voice_type.as_deref().unwrap();
            let bytes = if let Some(p) = &pack {
                p.voices().unwrap().read_voice(voice, line.info_form_id, 1).unwrap().unwrap().1
            } else {
                let path =
                    vfs.find_voice_ogg_in_plugins(&esm.loaded_plugins, voice, line.info_form_id, 1, None).unwrap();
                vfs.read(&path).unwrap()
            };
            let seconds = decode_audio_bytes_auto(&bytes).unwrap().duration_secs();
            assert!(seconds > 0.0);
            // Match the app's dispatch_scene_speech padding after decoded audio.
            speaking_until = now + seconds + 0.15;
            dir.sync_speech_audio(line.info_form_id, 1, seconds + 0.15);
            lines.push((reached.len(), line.topic_id, line.info_form_id));
        }
        if let Some(end) = completed {
            if now >= end + 3.0 {
                assert_eq!(package, Some(0x025754), "resume sandbox");
                resumed = true;
                break;
            }
        } else if story(&rpg)[0] == 0.0 {
            assert!(now + 0.001 >= speaking_until, "early completion");
            completed = Some(now);
        }
    }
    assert_eq!(reached, STOPS);
    assert_eq!(lines, LINES);
    assert!(resumed, "the final callback did not return Pete to sandbox");
    assert_eq!(story(&rpg), [0.0, 2.0, 1.0]);
    for slot in [2, 0xff16] {
        assert_eq!(rpg.script_locals[&(PETE, slot)], 0.0);
    }
    assert_eq!(rpg.reputations[&BOOMERS], (fame.0 + 1.0, fame.1));
    let kind = if pack.is_some() { "packed" } else { "raw" };
    println!(
        "{kind} museum component {reached:x?} completed in {:.2}s with {} voices",
        completed.unwrap(),
        lines.len()
    );
    (pack.is_some(), esm.patrol)
}

#[test]
#[ignore = "requires OPENBRYO_MUSEUM_SAVE and OPENBRYO_DATA with museum and voice assets"]
fn museum_patrol_follows_linked_markers_and_finishes_the_story() {
    let file = env::var_os("OPENBRYO_MUSEUM_SAVE").expect("set OPENBRYO_MUSEUM_SAVE");
    let save = SaveData::from_json(&fs::read_to_string(file).unwrap()).unwrap();
    let data = PathBuf::from(env::var_os("OPENBRYO_DATA").expect("set OPENBRYO_DATA"));
    let (packed, patrol) = tour(&data, &save);
    if let Some(source) = env::var_os("OPENBRYO_SOURCE_DATA").filter(|_| packed) {
        let (is_pack, original) = tour(Path::new(&source), &save);
        assert!(!is_pack, "OPENBRYO_SOURCE_DATA must refer to raw Data");
        assert!(patrol == original, "patrol actions, actor links or repeat flags differ");
    }
}
