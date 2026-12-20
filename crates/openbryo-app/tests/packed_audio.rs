//! Opt-in full archive decode. Requires a local standalone pack with voice, lip and SFX data.
use openbryo_gfx::audio::decode_audio_bytes_auto;
use openbryo_pack::{obvox::VoicePack, runtime::PackedDataset};
use std::collections::HashSet;
use std::path::PathBuf;

fn voice_key(key: &str) -> Option<(&str, u32, u8)> {
    let (speaker, line) = key.split_once(':')?;
    let (info, number) = line.split_once(':')?;
    let number = number.parse().ok()?;
    if speaker.is_empty() || info.len() != 8 || number == 0 {
        return None;
    }
    Some((speaker, u32::from_str_radix(info, 16).ok()?, number))
}

#[test]
fn voice_identity_preserves_plugin_and_response_number() {
    assert_eq!(
        voice_key("voice:03123456:7"),
        Some(("voice", 0x03123456, 7))
    );
    for bad in [
        "",
        "v:12:3",
        "v:00000001:0",
        "v:00000001:256",
        ":12345678:1",
    ] {
        assert_eq!(voice_key(bad), None);
    }
}

fn decode_all(label: &str, archive: &VoicePack) -> usize {
    let mut keys: Vec<_> = archive.keys().collect();
    keys.sort_unstable();
    assert!(!keys.is_empty());
    // Unix archives support offset reads. Keep one reader on cursor-based backends.
    let workers = if cfg!(unix) { 2 } else { 1 };
    let (mut failures, mut frames) = (0, 0u64);
    std::thread::scope(|scope| {
        let mut jobs = Vec::new();
        for chunk in keys.chunks(keys.len().div_ceil(workers)) {
            jobs.push(scope.spawn(move || {
                let (mut failed, mut frames) = (0, 0u64);
                for &key in chunk {
                    let result = archive
                        .read_key(key)
                        .map_err(|e| e.to_string())
                        .and_then(|entry| entry.ok_or_else(|| "missing payload".to_string()))
                        .and_then(|(_, data)| decode_audio_bytes_auto(&data))
                        .and_then(|clip| {
                            let samples = clip.samples.len();
                            if samples == 0 || samples % 2 != 0 {
                                Err(format!("invalid stereo length {samples}"))
                            } else {
                                Ok((samples / 2) as u64)
                            }
                        });
                    match result {
                        Ok(count) => frames += count,
                        Err(error) => {
                            if failed < 10 {
                                eprintln!("{label} {key} failed to decode ({error})");
                            }
                            failed += 1;
                        }
                    }
                }
                (failed, frames)
            }));
        }
        for job in jobs {
            let (n, count) = job.join().expect("audio decoder panicked");
            failures += n;
            frames += count;
        }
    });
    println!(
        "{label} indexed={} decoded={} failed={failures} stereo_frames={frames}",
        keys.len(),
        keys.len() - failures
    );
    failures
}

#[test]
#[ignore = "requires OPENBRYO_DATA pointing to a full pack, decodes every audio payload"]
fn every_packed_response_lip_and_sound_decodes() {
    let data = PathBuf::from(std::env::var_os("OPENBRYO_DATA").expect("set OPENBRYO_DATA"));
    let pack = PackedDataset::try_open(&data)
        .unwrap()
        .expect("missing standalone pack");
    let esm = pack.load_esm_index().unwrap();
    let voices = pack.voices().expect("missing voices");
    let lips = pack.lips().expect("missing lip tracks");
    let sfx = pack.sfx().expect("missing sound effects");
    assert_eq!(voices.len(), pack.manifest().voice_count);
    assert_eq!(lips.len(), pack.manifest().lip_count);
    assert!(!lips.is_empty());
    let mut responses = HashSet::new();
    for info in &esm.dialogue().infos {
        for (i, _) in info.responses.iter().enumerate() {
            let n = info
                .response_numbers
                .get(i)
                .copied()
                .filter(|&n| n != 0)
                .unwrap_or((i + 1).min(255) as u8);
            responses.insert((info.form_id, n));
        }
    }
    let mut recorded = HashSet::new();
    let mut tracks = 0;
    for key in voices.keys() {
        let (speaker, id, n) = voice_key(key).unwrap_or_else(|| panic!("invalid voice key {key}"));
        assert!(responses.contains(&(id, n)), "voice has no response {key}");
        recorded.insert((id, n));
        if let Some(track) = lips
            .read_lip(speaker, id, n)
            .unwrap_or_else(|e| panic!("{key} {e}"))
        {
            assert!(
                track.duration.is_finite() && track.duration > 0.0 && !track.samples.is_empty(),
                "invalid lip track {key}"
            );
            tracks += 1;
        }
    }
    println!(
        "responses={} recorded={} no_recording={} lip_tracks={} voices_without_lips={}",
        responses.len(),
        recorded.len(),
        responses.len() - recorded.len(),
        tracks,
        voices.len() - tracks
    );
    assert_eq!(tracks, lips.len(), "orphaned lip tracks");
    let failed = decode_all("effects", sfx) + decode_all("voices", voices);
    assert_eq!(failed, 0, "audio payloads failed to decode");
}
