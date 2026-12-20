//! Optional destruction profiles for standalone packs, independent of the cell schema.
use crate::binio::{BinReader, BinWriter};
use flate2::Crc;
use openbryo_formats::esm::{DestructionPlacement, DestructionProfile, DestructionStage, EsmIndex};
use openbryo_formats::{FormatError, Result};
use std::{collections::HashMap, path::Path};

pub const FILE_NAME: &str = "destruction.bin";
const MAGIC: &[u8; 8] = b"OBDST01\0";
// A corrupt companion must not consume the handheld's entire memory budget.
const MAX_BYTES: usize = 16 * 1024 * 1024;

fn invalid() -> FormatError {
    FormatError::InvalidData("invalid or mismatched destruction.bin".into())
}

fn sorted<T>(map: &HashMap<u32, T>) -> Vec<(u32, &T)> {
    let mut rows: Vec<_> = map.iter().map(|(&id, row)| (id, row)).collect();
    rows.sort_unstable_by_key(|row| row.0);
    rows
}

// A profile must belong to the same base record type and SCRI as in OBIDX.
fn bind(esm: &EsmIndex, id: u32, crc: &mut Crc) -> Result<()> {
    if id == 0 {
        return Err(invalid());
    }
    crc.update(&esm.destruction_signature(id).ok_or_else(invalid)?);
    crc.update(&esm.resolve_object_script(id).unwrap_or_default().to_le_bytes());
    Ok(())
}

pub fn encode(esm: &EsmIndex) -> Result<Vec<u8>> {
    let mut w = BinWriter::new();
    let mut crc = Crc::new();
    w.write_bytes(MAGIC);
    w.write_u32(esm.destruction.len() as u32);
    for (id, profile) in sorted(&esm.destruction) {
        bind(esm, id, &mut crc)?;
        if !profile.is_valid() {
            return Err(invalid());
        }
        w.write_u32(id);
        w.write_i32(profile.health);
        w.write_u8(profile.flags);
        w.write_u8(profile.stages.len() as u8);
        for row in &profile.stages {
            w.write_bytes(&[row.health_percent, row.index, row.damage_stage, row.flags]);
            w.write_i32(row.self_damage_per_second);
            w.write_u32(row.explosion_id.unwrap_or_default());
            w.write_u32(row.debris_id.unwrap_or_default());
            w.write_i32(row.debris_count);
            w.write_opt_str(row.replacement_model.as_deref());
            w.write_u32(row.model_data.len() as u32);
            w.write_bytes(&row.model_data);
        }
    }
    w.write_u32(esm.destruction_refs.len() as u32);
    for (id, placed) in sorted(&esm.destruction_refs) {
        if id == 0
            || !esm.door_owners.contains_key(&id)
            || !esm.destruction.contains_key(&placed.base_id)
            || placed.linked_ref_id == Some(0)
        {
            return Err(invalid());
        }
        w.write_u32(id);
        w.write_u32(placed.base_id);
        w.write_u32(placed.linked_ref_id.unwrap_or_default());
    }
    let mut bytes = w.into_bytes();
    crc.update(&bytes);
    bytes.extend_from_slice(&crc.sum().to_le_bytes());
    if bytes.len() > MAX_BYTES {
        return Err(invalid());
    }
    Ok(bytes)
}

/// Install only after complete structural, identity and checksum validation.
pub fn apply(esm: &mut EsmIndex, bytes: &[u8]) -> Result<()> {
    if !(20..=MAX_BYTES).contains(&bytes.len()) {
        return Err(invalid());
    }
    let (payload, tail) = bytes.split_at(bytes.len() - 4);
    let mut r = BinReader::new(payload);
    if r.read_slice(8)? != MAGIC {
        return Err(invalid());
    }
    let mut crc = Crc::new();
    let count = r.read_u32()? as usize;
    if count > r.remaining() / 10 {
        return Err(invalid());
    }
    let mut profiles = HashMap::new();
    let opt_id = |id| (id != 0).then_some(id);
    for _ in 0..count {
        let id = r.read_u32()?;
        bind(esm, id, &mut crc)?;
        let health = r.read_i32()?;
        let flags = r.read_u8()?;
        let n = r.read_u8()? as usize;
        if n > r.remaining() / 25 {
            return Err(invalid());
        }
        let mut stages = Vec::with_capacity(n);
        for _ in 0..n {
            let [health_percent, index, damage_stage, flags] = r.read_array::<4>()?;
            let self_damage_per_second = r.read_i32()?;
            let explosion_id = opt_id(r.read_u32()?);
            let debris_id = opt_id(r.read_u32()?);
            let debris_count = r.read_i32()?;
            let replacement_model = r.read_opt_str()?;
            let len = r.read_u32()? as usize;
            stages.push(DestructionStage {
                health_percent,
                index,
                damage_stage,
                flags,
                self_damage_per_second,
                explosion_id,
                debris_id,
                debris_count,
                replacement_model,
                model_data: r.read_slice(len)?.to_vec(),
            });
        }
        let profile = DestructionProfile { health, flags, stages };
        if !profile.is_valid() || profiles.insert(id, profile).is_some() {
            return Err(invalid());
        }
    }
    let count = r.read_u32()? as usize;
    if count > esm.door_owners.len() || count.checked_mul(12) != Some(r.remaining()) {
        return Err(invalid());
    }
    let mut placements = HashMap::with_capacity(count);
    for _ in 0..count {
        let id = r.read_u32()?;
        let base_id = r.read_u32()?;
        let linked_ref_id = opt_id(r.read_u32()?);
        if id == 0
            || !esm.door_owners.contains_key(&id)
            || !profiles.contains_key(&base_id)
            || placements.insert(id, DestructionPlacement { base_id, linked_ref_id }).is_some()
        {
            return Err(invalid());
        }
    }
    crc.update(payload);
    if tail != crc.sum().to_le_bytes() {
        return Err(invalid());
    }
    esm.destruction = profiles;
    esm.destruction_refs = placements;
    Ok(())
}

pub fn load(esm: &mut EsmIndex, path: &Path) -> Result<()> {
    if std::fs::metadata(path)?.len() > MAX_BYTES as u64 {
        return Err(invalid());
    }
    apply(esm, &std::fs::read(path)?)
}
