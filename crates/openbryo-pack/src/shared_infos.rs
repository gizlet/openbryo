//! Optional shared DIAL memberships for standalone packs. Responses, scripts,
//! speaker lists and translations remain in the existing OBIDX exactly once.
use crate::binio::{BinReader, BinWriter};
use flate2::Crc;
use openbryo_formats::esm::{EsmIndex, SharedInfo};
use openbryo_formats::{FormatError, Result};
use std::collections::BTreeMap;
use std::path::Path;

pub const FILE_NAME: &str = "shared_infos.bin";
const MAGIC: &[u8; 8] = b"OBINF01\0";

fn invalid() -> FormatError {
    FormatError::InvalidData("invalid or mismatched shared_infos.bin".into())
}

// Bind the payload to the actual dialogue and its ordering, independent of
// translation, which never changes a topic, quest or INFO identity.
fn checksum(esm: &EsmIndex, payload: &[u8]) -> u32 {
    let mut crc = Crc::new();
    crc.update(payload);
    let db = esm.dialogue();
    let mut topics: Vec<_> = db.topics.keys().copied().collect();
    topics.sort_unstable();
    for topic in topics {
        crc.update(&topic.to_le_bytes());
    }
    for info in &db.infos {
        crc.update(&info.form_id.to_le_bytes());
        crc.update(&info.dial_id.to_le_bytes());
        crc.update(&info.quest_id.to_le_bytes());
    }
    crc.sum()
}

pub fn encode(esm: &EsmIndex) -> Result<Vec<u8>> {
    let mut writer = BinWriter::new();
    writer.write_bytes(MAGIC);
    let links = esm.dialogue().shared_infos();
    let count: usize = links.values().map(Vec::len).sum();
    writer.write_u32(u32::try_from(count).map_err(|_| invalid())?);
    for (&topic, entries) in links {
        for entry in entries {
            writer.write_u32(topic);
            writer.write_u32(entry.quest_id);
            writer.write_u32(entry.info_id);
            writer.write_i32(entry.index);
        }
    }
    let mut bytes = writer.into_bytes();
    bytes.extend_from_slice(&checksum(esm, &bytes).to_le_bytes());
    Ok(bytes)
}

pub fn apply(esm: &mut EsmIndex, bytes: &[u8]) -> Result<()> {
    let (payload, tail) = bytes.split_at(bytes.len().checked_sub(4).ok_or_else(invalid)?);
    let mut reader = BinReader::new(payload);
    if reader.read_slice(8)? != MAGIC {
        return Err(invalid());
    }
    let count = reader.read_u32()? as usize;
    if count.checked_mul(16) != Some(reader.remaining())
        || tail != checksum(esm, payload).to_le_bytes()
    {
        return Err(invalid());
    }
    let mut links = BTreeMap::<u32, Vec<SharedInfo>>::new();
    for _ in 0..count {
        let topic = reader.read_u32()?;
        links.entry(topic).or_default().push(SharedInfo {
            quest_id: reader.read_u32()?,
            info_id: reader.read_u32()?,
            index: reader.read_i32()?,
        });
    }
    esm.install_shared_infos(links)
}

pub fn load(esm: &mut EsmIndex, path: &Path) -> Result<()> {
    apply(esm, &std::fs::read(path)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::obidx::{decode_esm_index, encode_esm_index};
    use openbryo_formats::esm::{DialogueDatabase, DialogueInfo, DialogueTopic};
    use std::collections::HashMap;

    fn fixture(quest: u32) -> EsmIndex {
        let mut db = DialogueDatabase::default();
        for form_id in [100, 200] {
            db.topics.insert(
                form_id,
                DialogueTopic {
                    form_id,
                    edid: String::new(),
                    full_name: String::new(),
                    dialogue_type: 0,
                    flags: 0,
                },
            );
        }
        db.infos.push(DialogueInfo {
            form_id: 300,
            dial_id: 200,
            quest_id: quest,
            flags: 4,
            prev_info_id: None,
            prompt_override: None,
            responses: vec!["original".into()],
            response_numbers: vec![1],
            response_sound_id: None,
            conditions: vec![],
            linked_topics: vec![],
            follow_up_infos: vec![],
            add_topics: vec![],
            speaker_id: Some(5),
            result_scripts: vec![],
            end_scripts: vec![],
        });
        db.topic_infos.insert(200, vec![0]);
        db.speaker_infos.insert(5, vec![0]);
        EsmIndex::from_parts(
            Default::default(),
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
            HashMap::new(),
            HashMap::new(),
            vec![],
            vec![],
            HashMap::new(),
            None,
            Some(db),
        )
    }

    #[test]
    fn optional_shared_memberships_are_bound_to_their_index_and_applied_once() {
        let mut esm = fixture(7);
        let link = SharedInfo {
            quest_id: 7,
            info_id: 300,
            index: 1,
        };
        esm.install_shared_infos([(100, vec![link])].into())
            .unwrap();
        let index = encode_esm_index(&esm);
        let bytes = encode(&esm).unwrap();
        let mut packed = decode_esm_index(&index, Default::default()).unwrap();
        assert!(packed.dialogue().shared_infos().is_empty());
        assert!(!packed.dialogue().topic_infos.contains_key(&100));
        assert_eq!(packed.dialogue().topic_infos[&200], [0]);
        assert!(apply(&mut fixture(8), &bytes).is_err());
        for _ in 0..2 {
            apply(&mut packed, &bytes).unwrap();
            assert_eq!(packed.dialogue().topic_infos[&100], [0]);
            assert_eq!(packed.dialogue().speaker_infos[&5], [0]);
            assert_eq!(packed.dialogue().infos.len(), 1);
            assert_eq!(encode(&packed).unwrap(), bytes);
        }
        let mut corrupt = bytes.clone();
        corrupt[24] ^= 1;
        assert!(apply(&mut packed, &corrupt).is_err());
        assert!(apply(&mut packed, &bytes[..bytes.len() - 1]).is_err());
        for target in [300, 400] {
            let mut bad = bytes[..bytes.len() - 4].to_vec();
            bad[20..24].copy_from_slice(&(target as u32).to_le_bytes());
            if target == 300 {
                bad[12..16].copy_from_slice(&200u32.to_le_bytes());
            }
            bad.extend_from_slice(&checksum(&esm, &bad).to_le_bytes());
            assert!(apply(&mut packed, &bad).is_err());
        }
        assert!(packed
            .install_shared_infos([(100, vec![link, link])].into())
            .is_err());
        assert_eq!(
            packed.dialogue().shared_infos(),
            esm.dialogue().shared_infos()
        );
        assert_eq!(packed.dialogue().topic_infos[&100], [0]);
    }
}
