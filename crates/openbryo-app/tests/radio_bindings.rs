//! Opt-in source checks for station ownership and talking-activator voice keys.
//! Read an existing archive and round-trip the source index entirely in memory.
use openbryo_formats::{bsa::Vfs, esm::EsmIndex};
use openbryo_gfx::audio::decode_audio_bytes_auto;
use openbryo_pack::{
    obidx::{decode_esm_index, encode_esm_index},
    runtime::PackedDataset,
};
use openbryo_world::music::RadioManager;
use std::path::PathBuf;

fn check_stations(esm: &EsmIndex, tracks: &[PathBuf]) {
    let mgr = RadioManager::from_esm(esm, tracks);
    // The authored identifiers are different enough that an editor ID prefix
    // cannot associate any of these stations with its actual radio quest.
    for (base, quest, songs) in [
        (0x000c_d126, 0x000c_d18a, 1),
        (0x0016_b46e, 0x0016_b66d, 6),
        (0x0016_b46d, 0x0016_b66c, 6),
        (0x0014_e8de, 0x0014_e8e2, 8),
        (0x0014_adba, 0x0014_adae, 0),
    ] {
        let station = mgr.station(base).expect("authored broadcast station");
        assert_eq!(station.quest_id, Some(quest), "station {base:08x}");
        assert_eq!(station.tracks.len(), songs, "station {base:08x}");
        assert!(station.transmitters.iter().all(|t| t.base_id == base));
    }
    let station = mgr.station(0x000c_d126).unwrap();
    assert_eq!(station.transmitters.len(), 2);
    let sound = &esm.sounds[&0x0016_9bed];
    let source = PathBuf::from(sound.filename.replace('\\', "/"));
    let mono = format!("{}_mono", source.file_stem().unwrap().to_str().unwrap());
    assert!(station.tracks[0]
        .file_stem()
        .unwrap()
        .to_str()
        .unwrap()
        .eq_ignore_ascii_case(&mono));
    assert_eq!(mgr.station(0x0014_adba).unwrap().dj_info_count, 8);
}

#[test]
#[ignore = "requires OPENBRYO_SOURCE_DATA and OPENBRYO_DATA with full base-game radio and voice files"]
fn real_station_subjects_and_exact_talking_activator_recordings() {
    let source = PathBuf::from(std::env::var_os("OPENBRYO_SOURCE_DATA").unwrap());
    let packed = PathBuf::from(std::env::var_os("OPENBRYO_DATA").unwrap());
    let dataset = PackedDataset::try_open(&packed).unwrap().unwrap();
    let voices = dataset.voices().unwrap();
    let archive_index = dataset.load_esm_index().unwrap();
    let raw = Vfs::open(&source).unwrap();
    let master = raw.find_plugin("FalloutNV.esm").unwrap();
    let original = EsmIndex::open_at_path(&master).unwrap();
    let restored = decode_esm_index(&encode_esm_index(&original), master).unwrap();
    let songs = packed.join("Sound/songs/radionv");
    let tracks: Vec<_> = std::fs::read_dir(songs)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| {
            p.extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("mp3"))
        })
        .collect();
    check_stations(&original, &tracks);
    check_stations(&restored, &tracks);
    // Legacy packs lack quest-wide CTDAs. Their TACT voice IDs remain available.
    if !archive_index.quests[&0x000c_d18a].conditions.is_empty() {
        check_stations(&archive_index, &tracks);
    }
    let mut manager = RadioManager::from_esm(&restored, &tracks);
    let mut pages = std::collections::HashSet::new();
    for _ in 0..8 {
        let line = manager
            .select_dj_line(0x0014_adba, &restored, &Default::default(), None)
            .unwrap();
        assert!(!line.text.trim().is_empty() && !line.text.starts_with('{'));
        assert!(pages.insert((line.info_id, line.response_num)));
        let (_, bytes) = voices
            .read_voice(&line.voice_type_edid, line.info_id, line.response_num)
            .unwrap()
            .unwrap();
        assert!(!decode_audio_bytes_auto(&bytes).unwrap().samples.is_empty());
    }
    let dialogue = original.dialogue();
    let mut checked = 0;
    for (base, expected) in [
        (0x000f_cd88, 1),
        (0x0016_3127, 5),
        (0x000f_627a, 5),
        (0x000e_a544, 2),
    ] {
        let vt = original.talking_activators[&base].voice_type_id.unwrap();
        let voice = &original.voice_types[&vt];
        for esm in [&original, &restored, &archive_index] {
            assert_eq!(
                esm.resolve_actor_voice_type(base, false),
                Some(voice.as_str())
            );
        }
        let mut count = 0;
        for &index in &dialogue.speaker_infos[&base] {
            let info = &dialogue.infos[index];
            assert_eq!(info.speaker_id, Some(base));
            for &number in &info.response_numbers {
                let path = raw
                    .find_voice_ogg_in_plugins(
                        &original.loaded_plugins,
                        voice,
                        info.form_id,
                        number,
                        None,
                    )
                    .unwrap();
                let (_, bytes) = voices
                    .read_voice(voice, info.form_id, number)
                    .unwrap()
                    .unwrap();
                assert!(raw.read(&path).unwrap() == bytes);
                assert!(!decode_audio_bytes_auto(&bytes).unwrap().samples.is_empty());
                count += 1;
            }
        }
        assert_eq!(count, expected);
        checked += count;
    }
    assert_eq!(checked, 13);
    println!("verified 5 station quest bindings, 8 DJ recordings and {checked} exact talking-activator recordings");
}

#[test]
fn dj_uses_station_identity_and_declared_voice_even_with_a_misleading_name() {
    use openbryo_formats::esm::{
        Condition, DialogueDatabase, DialogueInfo, DialogueTopic, QuestRecord, RadioTransmitter,
        TactRecord, CTDA_GET_IS_CREATURE, CTDA_GET_IS_ID, CTDA_GET_IS_VOICE_TYPE,
    };
    use openbryo_world::rpg::RpgState;
    use std::collections::HashMap;

    let subject = Condition {
        operator: 0,
        comp_val: 1.,
        func_id: CTDA_GET_IS_ID,
        param1: 120,
        param2: 0,
        run_on: 0,
        reference: 0,
    };
    let quest = QuestRecord {
        form_id: 10,
        edid: "Broadcast".into(),
        full_name: String::new(),
        flags: 0,
        priority: 0,
        script_id: None,
        conditions: vec![subject],
        stages: vec![],
        objectives: vec![],
    };
    let mut db = DialogueDatabase::default();
    db.topics.insert(
        11,
        DialogueTopic {
            form_id: 11,
            edid: "News".into(),
            full_name: String::new(),
            dialogue_type: 7,
            flags: 0,
        },
    );
    db.infos.push(DialogueInfo {
        form_id: 12,
        dial_id: 11,
        quest_id: 10,
        flags: 0,
        prev_info_id: None,
        prompt_override: None,
        responses: vec!["{quiet} Signal".into()],
        response_numbers: vec![5],
        response_sound_id: None,
        conditions: vec![
            subject,
            Condition {
                func_id: CTDA_GET_IS_VOICE_TYPE,
                param1: 140,
                ..subject
            },
            Condition {
                func_id: CTDA_GET_IS_CREATURE,
                param1: 0,
                comp_val: 0.,
                ..subject
            },
        ],
        linked_topics: vec![],
        follow_up_infos: vec![],
        add_topics: vec![],
        speaker_id: Some(120),
        result_scripts: vec![],
        end_scripts: vec![],
    });
    let mut esm = EsmIndex::from_parts(
        PathBuf::new(),
        HashMap::new(),
        HashMap::new(),
        HashMap::new(),
        HashMap::new(),
        HashMap::new(),
        HashMap::new(),
        HashMap::new(),
        HashMap::new(),
        HashMap::new(),
        HashMap::new(),
        HashMap::new(),
        HashMap::new(),
        HashMap::new(),
        HashMap::new(),
        HashMap::new(),
        HashMap::new(),
        HashMap::new(),
        HashMap::new(),
        HashMap::from([(10, quest)]),
        HashMap::new(),
        HashMap::new(),
        HashMap::new(),
        HashMap::new(),
        vec![],
        vec![],
        HashMap::new(),
        None,
        Some(db),
    );
    esm.voice_types.insert(140, "CreatureVoice".into());
    esm.voice_types.insert(141, "AlternateVoice".into());
    esm.talking_activators.insert(
        120,
        TactRecord {
            form_id: 120,
            edid: "Relay".into(),
            name: "Tower".into(),
            voice_type_id: Some(140),
            ..Default::default()
        },
    );
    esm.radio_transmitters.push(RadioTransmitter {
        base_id: 120,
        refr_id: 121,
        broadcast_type: 1,
        voice_type_id: Some(141),
        ..Default::default()
    });
    let rpg = RpgState::default();
    let mut manager = RadioManager::from_esm(&esm, &[]);
    let line = manager.select_dj_line(120, &esm, &rpg, None).unwrap();
    assert_eq!((line.info_id, line.response_num), (12, 5));
    assert_eq!(line.voice_type_edid, "CreatureVoice");
    assert_eq!(line.text, "Signal");
    esm.talking_activators.get_mut(&120).unwrap().voice_type_id = Some(141);
    let mut other = RadioManager::from_esm(&esm, &[]);
    assert!(other.select_dj_line(120, &esm, &rpg, None).is_none());
}
