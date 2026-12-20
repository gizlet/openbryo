use super::*;
use openbryo_formats::esm::{DialogueDatabase, DialogueInfo, SoundRecord};
use std::fs;

fn index() -> EsmIndex {
    let mut db = DialogueDatabase::default();
    let info = DialogueInfo {
        form_id: 0x123,
        dial_id: 2,
        quest_id: 3,
        flags: 0,
        prev_info_id: None,
        prompt_override: None,
        responses: vec!["single".into()],
        response_numbers: vec![4],
        response_sound_id: Some(8),
        conditions: vec![],
        linked_topics: vec![],
        follow_up_infos: vec![],
        add_topics: vec![],
        speaker_id: None,
        result_scripts: vec![],
        end_scripts: vec![],
    };
    db.infos.push(info.clone());
    db.infos.push(DialogueInfo {
        form_id: 0x124,
        responses: vec!["first".into(), "second".into()],
        response_numbers: vec![4, 6],
        ..info.clone()
    });
    db.infos.push(DialogueInfo {
        form_id: 0x125,
        response_sound_id: None,
        ..info
    });
    let sound = SoundRecord {
        form_id: 8,
        filename: "sound\\fx\\tone.wav".into(),
        ..Default::default()
    };
    EsmIndex::from_parts(
        PathBuf::new(),
        HashMap::new(),
        HashMap::from([(8, sound)]),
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
        HashMap::new(),
        HashMap::new(),
        HashMap::new(),
        Vec::new(),
        Vec::new(),
        HashMap::new(),
        None,
        Some(db),
    )
}

fn wav(sample: i16) -> Vec<u8> {
    let mut data = b"RIFF\x24\x08\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x44\xac\0\0\x88\x58\x01\0\x02\0\x10\0data\0\x08\0\0".to_vec();
    data.extend(sample.to_le_bytes().repeat(1024));
    data
}

#[test]
fn real_voice_wins_and_only_unambiguous_missing_lines_use_effects_without_lips() {
    let esm = index();
    let dir = std::env::temp_dir().join(format!("openbryo-trdt-{}", std::process::id()));
    let voices = dir.join("sound/voice/falloutnv.esm/shared");
    fs::create_dir_all(&voices).unwrap();
    fs::create_dir_all(dir.join("sound/fx")).unwrap();
    fs::write(dir.join("sound/fx/tone.wav"), wav(700)).unwrap();
    fs::write(voices.join("hello_00000123_4.wav"), wav(3000)).unwrap();
    let vfs = Vfs::open(&dir).unwrap();
    let get = |vfs: &Vfs, vt: Option<&str>, id, number, lips| {
        resolve_response_audio(
            &esm,
            None,
            vfs,
            &mut AudioEngine::disabled(),
            vt,
            id,
            number,
            None,
            None,
            None,
            lips,
        )
    };
    let (voice, lip) = get(&vfs, Some("shared"), 0x123, 4, true).unwrap();
    assert_eq!(voice.samples[0], 3000);
    assert!(lip.is_some());
    assert!(get(&vfs, Some("shared"), 0x123, 4, false)
        .unwrap()
        .1
        .is_none());
    for vt in [Some("missing"), None] {
        let (fx, lip) = get(&vfs, vt, 0x123, 4, true).unwrap();
        assert_eq!(fx.samples[0], 700);
        assert!(lip.is_none());
        for (id, number) in [(0x123, 1), (0x124, 4), (0x124, 6), (0x125, 4)] {
            assert!(get(&vfs, vt, id, number, true).is_none());
        }
        assert!(get(&Vfs::empty(), vt, 0x123, 4, true).is_none());
    }
    fs::write(voices.join("hello_00000123_4.wav"), b"OggSbroken").unwrap();
    assert!(get(&vfs, Some("shared"), 0x123, 4, true).is_none());
    fs::remove_dir_all(dir).unwrap();
}

#[test]
#[ignore = "requires OPENBRYO_SOURCE_DATA and OPENBRYO_DATA containing original zero-frame replies"]
fn raw_and_legacy_packed_sound_replies_resolve_to_authored_audio() {
    let raw = Vfs::open(std::env::var_os("OPENBRYO_SOURCE_DATA").unwrap()).unwrap();
    let root = PathBuf::from(std::env::var_os("OPENBRYO_DATA").unwrap());
    let ds = PackedDataset::try_open(&root).unwrap().unwrap();
    let esm = ds.load_esm_index().unwrap();
    let mut packed = Vfs::open(&root).unwrap();
    ds.attach_to_vfs(&mut packed);
    let voices = ds.voices().unwrap();
    let mut checked = 0;
    for info in &esm.dialogue().infos {
        let Some((number, id)) = response_sound(info) else {
            continue;
        };
        for vt in esm.voice_types.values() {
            let Some((_, bytes)) = voices.read_voice(vt, info.form_id, number).unwrap() else {
                continue;
            };
            if !is_empty_vorbis(&bytes) {
                continue;
            }
            let (source, _) = read_voice_multi_plugin(
                &esm,
                None,
                &raw,
                vt,
                info.form_id,
                number,
                None,
                None,
                None,
            )
            .unwrap();
            assert!(bytes == source);
            assert!(!is_empty_vorbis(&bytes[..bytes.len() - 1]));
            let mut damaged = bytes.clone();
            *damaged.last_mut().unwrap() ^= 1;
            assert!(!is_empty_vorbis(&damaged));
            let spec = &esm.sounds[&id].filename;
            for (vfs, dataset, speaker) in [
                (&raw, None, Some(vt.as_str())),
                (&packed, Some(&ds), Some(vt.as_str())),
                (&packed, Some(&ds), None),
            ] {
                let (clip, lip) = resolve_response_audio(
                    &esm,
                    dataset,
                    vfs,
                    &mut AudioEngine::disabled(),
                    speaker,
                    info.form_id,
                    number,
                    None,
                    None,
                    None,
                    true,
                )
                .unwrap();
                assert!(lip.is_none());
                assert!(!clip.samples.is_empty());
                assert!(vfs.sound_variants(spec, usize::MAX).iter().any(|path| {
                    decode_audio_bytes_auto(&vfs.read(path).unwrap())
                        .unwrap()
                        .samples
                        == clip.samples
                }));
            }
            println!("{vt}:{:08x}:{number} verified source, packed and absent-voice fallback to SOUN {id:08x}", info.form_id);
            checked += 1;
        }
    }
    assert!(checked > 0, "fixture lacks original empty Vorbis replies");
}
