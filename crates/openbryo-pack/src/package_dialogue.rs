//! Optional FNV dialogue package metadata. The published OBIDX layout is unchanged.
use crate::binio::{BinReader, BinWriter};
use flate2::Crc;
use openbryo_formats::esm::{EsmIndex, PackageDialogue, PACK_TYPE_DIALOGUE};
use openbryo_formats::{FormatError, Result};
use std::collections::HashMap;
use std::path::Path;

pub const FILE_NAME: &str = "package_dialogue.bin";
const MAGIC: &[u8; 8] = b"OBPKD01\0";
const ROW: usize = 20;
const OVERHEAD: usize = 8 + 4 + 4;

fn invalid() -> FormatError {
    FormatError::InvalidData("invalid or mismatched package_dialogue.bin".into())
}

// Include each package's actual placement and target from OBIDX in the checksum.
// Translated strings do not affect identity.
fn check(esm: &EsmIndex, id: u32, data: PackageDialogue, crc: &mut Crc) -> Result<()> {
    let p = esm.packages.get(&id).ok_or_else(invalid)?;
    if id == 0
        || p.package_type != PACK_TYPE_DIALOGUE
        || !(0.0..=360.0).contains(&data.fov)
        || data
            .topic
            .is_some_and(|t| t == 0 || !esm.dialogue().topics.contains_key(&t))
    {
        return Err(invalid());
    }
    for n in [
        p.location.map_or(-1, |l| l.loc_type) as u32,
        p.location.map_or(0, |l| l.loc_id),
        p.location.map_or(0, |l| l.radius) as u32,
        p.target.map_or(-1, |t| t.target_type) as u32,
        p.target.map_or(0, |t| t.target_id),
        p.target.map_or(0, |t| t.count_or_dist) as u32,
    ] {
        crc.update(&n.to_le_bytes());
    }
    Ok(())
}

pub fn encode(esm: &EsmIndex) -> Result<Vec<u8>> {
    let mut ids: Vec<_> = esm.package_dialogues.keys().copied().collect();
    ids.sort_unstable();
    let mut crc = Crc::new();
    let mut w = BinWriter::with_capacity(OVERHEAD + ROW * ids.len());
    w.write_bytes(MAGIC);
    w.write_u32(ids.len() as u32);
    for id in ids {
        let data = esm.package_dialogues[&id];
        check(esm, id, data, &mut crc)?;
        w.write_u32(id);
        w.write_f32(data.fov);
        w.write_u32(data.topic.unwrap_or(0));
        w.write_u32(data.flags);
        w.write_u32(u32::from(data.say_to));
    }
    let mut bytes = w.into_bytes();
    crc.update(&bytes);
    bytes.extend_from_slice(&crc.sum().to_le_bytes());
    Ok(bytes)
}

pub fn load(esm: &mut EsmIndex, path: &Path) -> Result<()> {
    let max_rows = esm
        .packages
        .values()
        .filter(|p| p.package_type == PACK_TYPE_DIALOGUE)
        .count();
    if std::fs::metadata(path)?.len() > (OVERHEAD + ROW * max_rows) as u64 {
        return Err(invalid());
    }
    let bytes = std::fs::read(path)?;
    let mut r = BinReader::new(&bytes);
    if r.read_slice(8)? != MAGIC {
        return Err(invalid());
    }
    let count = r.read_u32()? as usize;
    if count > max_rows || bytes.len() != OVERHEAD + ROW * count {
        return Err(invalid());
    }
    let mut entries = HashMap::with_capacity(count);
    let mut crc = Crc::new();
    for _ in 0..count {
        let id = r.read_u32()?;
        let fov = r.read_f32()?;
        let topic = Some(r.read_u32()?).filter(|&id| id != 0);
        let flags = r.read_u32()?;
        let kind = r.read_u32()?;
        let data = PackageDialogue {
            fov,
            topic,
            flags,
            say_to: kind == 1,
        };
        check(esm, id, data, &mut crc)?;
        if kind > 1 || entries.insert(id, data).is_some() {
            return Err(invalid());
        }
    }
    crc.update(&bytes[..bytes.len() - 4]);
    if r.read_u32()? != crc.sum() {
        return Err(invalid());
    }
    esm.package_dialogues = entries;
    Ok(())
}
