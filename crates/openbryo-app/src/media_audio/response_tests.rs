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

/// Compare the response keys in the original voice archive and installed
/// speech pack. A SOUN is a separately authored effect, never a voice or lip.
#[test]
#[ignore = "requires OPENBRYO_SOURCE_DATA and OPENBRYO_DATA containing a full standalone voice and sound pack"]
fn unrecorded_responses_keep_their_original_sound_fallbacks() {
    let raw = Vfs::open(std::env::var_os("OPENBRYO_SOURCE_DATA").unwrap()).unwrap();
    let data = PathBuf::from(std::env::var_os("OPENBRYO_DATA").unwrap());
    let ds = PackedDataset::try_open(&data).unwrap().unwrap();
    let esm = ds.load_esm_index().unwrap();
    let mut packed = Vfs::open(&data).unwrap();
    ds.attach_to_vfs(&mut packed);
    let folders: HashSet<_> = raw
        .list_with_prefix("sound\\voice\\", "")
        .iter()
        .filter_map(|p| p.split('\\').nth(3).map(str::to_owned))
        .collect();
    let source = raw.build_voice_lookup_map(&folders);
    assert!(!source.is_empty());
    let mut slots: HashMap<_, _> = esm
        .loaded_plugins
        .iter()
        .enumerate()
        .map(|(i, p)| (p.to_ascii_lowercase(), i as u32))
        .collect();
    slots.entry("falloutnv.esm".into()).or_insert(0);
    let keys: HashSet<_> = source
        .keys()
        .filter_map(|(plugin, _, id, number)| Some(((*slots.get(plugin)? << 24) | id, *number)))
        .collect();
    let voices = ds.voices().unwrap();
    let recorded: HashSet<_> = voices
        .keys()
        .map(|key| {
            let (_, rest) = key.split_once(':').unwrap();
            let (id, n) = rest.split_once(':').unwrap();
            (
                u32::from_str_radix(id, 16).unwrap(),
                n.parse::<u8>().unwrap(),
            )
        })
        .collect();
    let mut checked = HashSet::new();
    let mut sound_ids = HashSet::new();
    let mut source_missing = HashSet::new();
    let mut with_sound = 0;
    let mut unresolved = 0;
    let mut playable = 0;
    let mut mismatches = Vec::new();
    for info in &esm.dialogue().infos {
        for page in 0..info.responses.len() {
            let n = info
                .response_numbers
                .get(page)
                .copied()
                .filter(|n| *n != 0)
                .unwrap_or((page + 1).min(255) as u8);
            let key = (info.form_id, n);
            if !checked.insert(key) {
                continue;
            }
            if keys.contains(&key) {
                assert!(recorded.contains(&key), "lost source response {key:X?}");
                continue;
            }
            assert!(!recorded.contains(&key), "unexpected voice {key:X?}");
            let Some((number, sound)) = response_sound(info) else {
                continue;
            };
            assert_eq!(number, n);
            with_sound += 1;
            sound_ids.insert(sound);
            let available = |ds: Option<&PackedDataset>, vfs: &Vfs| {
                resolve_response_audio(
                    &esm,
                    ds,
                    vfs,
                    &mut AudioEngine::disabled(),
                    None,
                    info.form_id,
                    n,
                    None,
                    None,
                    None,
                    true,
                )
                .is_some_and(|(clip, lip)| {
                    assert!(lip.is_none());
                    !clip.samples.is_empty()
                })
            };
            let original = available(None, &raw);
            let installed = available(Some(&ds), &packed);
            if installed != original {
                let spec = esm
                    .sounds
                    .get(&sound)
                    .map(|s| s.filename.as_str())
                    .unwrap_or("");
                let raw_paths = raw.sound_variants(spec, usize::MAX);
                let packed_paths = packed.sound_variants(spec, usize::MAX);
                println!(
                    "MISMATCH SOUN {sound:08X} {spec:?} at {key:X?} raw={original} packed={installed}\n  raw paths={raw_paths:?}\n  packed paths={packed_paths:?}"
                );
                mismatches.push((key, sound, original, installed, raw_paths, packed_paths));
            }
            if original {
                playable += 1;
            } else {
                unresolved += 1;
                source_missing.insert(sound);
            }
        }
    }
    let unrecorded = checked.difference(&keys).count();
    println!(
        "unrecorded={unrecorded} single_page_sounds={with_sound} distinct_sounds={} playable={playable} unavailable={unresolved} missing_ids={:X?} mismatches={}",
        sound_ids.len(),
        source_missing,
        mismatches.len()
    );
    assert!(!sound_ids.is_empty() && playable > 0);
    assert_eq!(recorded.len() + unrecorded, checked.len());
    assert!(
        mismatches.is_empty(),
        "all raw/packed SOUN mismatches: {mismatches:?}"
    );
}
